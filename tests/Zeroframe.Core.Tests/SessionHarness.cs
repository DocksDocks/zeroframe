using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// A game session coordinator on fakes and a real database: this PC as the session sees it (Tailscale running, Parsec's
/// service disabled, its virtual display on, no pause dates).
/// </summary>
internal sealed class SessionHarness : IDisposable
{
    public const string Valorant = "VALORANT-Win64-Shipping.exe";
    public const string Lol = "League of Legends.exe";

    public TempDatabase Db { get; } = new();
    public FakeClock Clock { get; } = new();
    public FakePlatform Fake { get; } = new();
    public FakeSessionPlatform Session { get; } = new();
    public FakeTrayLink Tray { get; } = new();
    public EngineGate Gate { get; } = new();
    public SqliteJournalStore Journal { get; }
    public SqliteSessionStore Store { get; }
    /// <summary>The store as the coordinator has it: <see cref="Store"/>, with writes a test can make fail.</summary>
    public FlakySessionStore Flaky { get; }
    public SettingsStore Settings { get; }
    public ChangeLease Lease { get; }
    public TweakEngine Engine { get; }
    public List<string> Log { get; } = [];
    public FakeDeviceControl.FakeDevice ParsecDisplay { get; }
    public SessionCoordinator Coordinator { get; private set; }

    private readonly IChangeLog? _changeLog;
    private readonly SessionCatalog _catalog;

    /// <param name="catalog">The games and actions; <see cref="SessionCatalog.Default"/> unless a test gives others.</param>
    public SessionHarness(IChangeLog? changeLog = null, SessionCatalog? catalog = null)
    {
        _changeLog = changeLog;
        _catalog = catalog ?? SessionCatalog.Default;
        Journal = new SqliteJournalStore(Db.Database);
        Store = new SqliteSessionStore(Db.Database, Clock);
        Flaky = new FlakySessionStore(Store);
        Settings = new SettingsStore(Db.Database);
        Lease = new ChangeLease(Db.Database, Clock);
        Engine = new TweakEngine(Fake.Context, Journal, time: Clock, changeLog: changeLog);
        Fake.Services.State["Tailscale"] = new ServiceState(ServiceStart.Automatic, Running: true);
        Fake.Services.State["Parsec"] = new ServiceState(ServiceStart.Disabled, Running: false);
        ParsecDisplay = Fake.DeviceControl.Add(@"ROOT\DISPLAY\0000", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        Fake.Registry.CreateKey(RegHive.HKLM, UpdatePauseHandler.PolicyKey);
        Coordinator = NewCoordinator();
    }

    /// <summary>A coordinator as a restarted service has it: nothing in memory, the same database and PC.</summary>
    public SessionCoordinator NewCoordinator() => Coordinator = new SessionCoordinator(_catalog, Engine, Flaky, Tray,
        Session.Context, new StoredSessionInputs(Settings, Session.Boot), Gate, Lease, Clock, Log.Add, changeLog: _changeLog);

    public void Dispose() => Db.Dispose();

    /// <summary>The user's switches for a game, the others at their defaults.</summary>
    public void Choose(string exe, params (string Action, bool On)[] choices)
    {
        var current = Settings.Get<SessionSettings>(SettingsStore.SessionsKey) ?? new SessionSettings();
        var games = current.Games.ToDictionary(g => g.Key, g => g.Value, StringComparer.OrdinalIgnoreCase);
        var actions = new Dictionary<string, bool>(games.GetValueOrDefault(exe)?.Actions ?? new Dictionary<string, bool>());
        foreach (var (action, on) in choices)
            actions[action] = on;
        games[exe] = new GameSessionSettings { Actions = actions };
        Settings.Set(SettingsStore.SessionsKey, current with { Games = games });
    }

    public void SetMonitor() => Settings.Set(SettingsStore.SessionsKey,
        (Settings.Get<SessionSettings>(SettingsStore.SessionsKey) ?? new SessionSettings()) with { Monitor = new MonitorChoice("DELA103", "DELL AW2518HF") });

    public ProcessEvent Start(string exe, uint pid, uint session = 1, string? traceName = null)
    {
        var e = Session.Processes.Start(exe, pid, session, Clock.GetUtcNow(), traceName);
        Coordinator.GameStarted(e);
        return e;
    }

    public void Stop(string exe, uint pid, uint session = 1)
    {
        var e = Session.Processes.Stop(exe, pid, session, Clock.GetUtcNow());
        Coordinator.GameStopped(e);
    }

    /// <summary>Moves the clock a second at a time, ticking each second as the service does.</summary>
    public void Wait(TimeSpan span)
    {
        for (var passed = TimeSpan.Zero; passed < span; passed += TimeSpan.FromSeconds(1))
        {
            Clock.Advance(TimeSpan.FromSeconds(1));
            Coordinator.Tick();
        }
    }

    public IReadOnlyList<JournalBatch> SessionBatches() =>
        [.. Journal.ListOf(BatchKind.Session).Select(b => Journal.Load(b.Id)!).OrderBy(b => b.CreatedAt).ThenBy(b => b.Id, StringComparer.Ordinal)];

    public bool TailscaleRunning => Fake.Services.State["Tailscale"].Running;

    public bool ParsecRunning => Fake.Services.State["Parsec"].Running;

    /// <summary>Parsec's service started by hand: a session that stops it has a second change, made after Tailscale's.</summary>
    public void RunParsec() => Fake.Services.State["Parsec"] = new ServiceState(ServiceStart.Manual, Running: true);

    /// <summary>What the <see cref="SessionCatalog.ParsecDisplay"/> action claims while a session holds it.</summary>
    public const string ParsecDisplayKey = @"pnpDevice|ROOT\PARSEC\VDA";

    public bool ParsecDisplayOn => ParsecDisplay.Problem is null;
}

/// <summary>The tray as the service sees it: every message kept, and an answer to the end of a session a test picks.</summary>
internal sealed class FakeTrayLink : ITrayLink
{
    public List<string> Messages { get; } = [];

    public List<SessionStep> Steps { get; } = [];

    /// <summary>What the tray answers to <see cref="SessionEnding"/>; null is silence.</summary>
    public Func<string, TrayStepReport?> Ending { get; set; } = id => new TrayStepReport(id, SessionCatalog.Monitor, TrayOutcome.Restored);

    /// <summary>Runs when a session starts, before the service makes its changes.</summary>
    public Action<string>? OnStarted { get; set; }

    /// <summary>Thrown by every message after it is kept, as a pipe write to a tray that just went away.</summary>
    public Exception? Broken { get; set; }

    public void SessionStarted(string sessionId, IReadOnlyList<TrayAction> actions)
    {
        Keep($"started {string.Join(",", actions.Select(a => $"{a.ActionId}:{a.Match}"))}");
        OnStarted?.Invoke(sessionId);
    }

    public void SessionChanged(string sessionId, SessionStep step)
    {
        Steps.Add(step);
        if (Broken is not null)
            throw Broken;
    }

    public TrayStepReport? SessionEnding(string sessionId, TimeSpan wait)
    {
        Keep("ending");
        return Ending(sessionId);
    }

    public void SessionEnded(string sessionId, SessionEndReason reason) => Keep($"ended {reason}");

    private void Keep(string message)
    {
        Messages.Add(message);
        if (Broken is not null)
            throw Broken;
    }
}

/// <summary>A session store whose writes a test can make fail once, as SQLite does with a locked or full disk.</summary>
internal sealed class FlakySessionStore(ISessionStore inner) : ISessionStore
{
    /// <summary>The next <see cref="Close"/> throws this, then it is cleared.</summary>
    public Exception? CloseFailure { get; set; }

    public SessionOpening Open(SessionRow row, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys) => inner.Open(row, actionKeys);

    public IReadOnlySet<string> Claim(string sessionId, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys) => inner.Claim(sessionId, actionKeys);

    public void AddGame(string sessionId, SessionGame game) => inner.AddGame(sessionId, game);

    public void EndGame(string sessionId, uint pid, DateTimeOffset created, DateTimeOffset at) => inner.EndGame(sessionId, pid, created, at);

    public void Close(string sessionId, SessionEndReason reason, DateTimeOffset at)
    {
        if (CloseFailure is { } failure)
        {
            CloseFailure = null;
            throw failure;
        }
        inner.Close(sessionId, reason, at);
    }

    public void MarkInterrupted(string sessionId) => inner.MarkInterrupted(sessionId);

    public void SetTray(string sessionId, System.Text.Json.Nodes.JsonNode tray) => inner.SetTray(sessionId, tray);

    public IReadOnlyList<SessionRow> OpenSessions() => inner.OpenSessions();

    public SessionRow? Load(string sessionId) => inner.Load(sessionId);
}
