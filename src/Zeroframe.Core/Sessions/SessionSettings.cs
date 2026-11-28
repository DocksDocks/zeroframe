namespace Zeroframe.Core.Sessions;

/// <summary>The monitor the <see cref="SessionCatalog.Monitor"/> action turns off, as the tray finds it again.</summary>
/// <param name="Match">The monitor's EDID id, e.g. "DELA103".</param>
public sealed record MonitorChoice(string Match, string Name);

/// <summary>One game's switches.</summary>
public sealed record GameSessionSettings
{
    /// <summary>The user's choice per action id; an action missing here has its default.</summary>
    public IReadOnlyDictionary<string, bool> Actions { get; init; } = new Dictionary<string, bool>();
}

/// <summary>
/// What game sessions do, saved under <see cref="Storage.SettingsStore.SessionsKey"/> by the elevated App or CLI only. Games
/// are keyed by their exe; anything missing has its default.
/// </summary>
public sealed record SessionSettings
{
    public const int CurrentVersion = 1;

    public int Version { get; init; } = CurrentVersion;

    public IReadOnlyDictionary<string, GameSessionSettings> Games { get; init; } = new Dictionary<string, GameSessionSettings>();

    /// <summary>The second monitor, once the user picked it; the monitor action can't be on without one.</summary>
    public MonitorChoice? Monitor { get; init; }

    /// <summary>The user's choice for an action of a game, or null when they made none.</summary>
    public bool? Choice(GameDefinition game, string actionId) => For(game) is { } chosen && chosen.Actions.TryGetValue(actionId, out var on) ? on : null;

    private GameSessionSettings? For(GameDefinition game) =>
        Games.FirstOrDefault(g => g.Key.Equals(game.Exe, StringComparison.OrdinalIgnoreCase)).Value;

    /// <summary>
    /// These settings with an action of a game switched on or off. Switching off always works; an action that isn't
    /// available (<see cref="SessionPlan.Resolve"/>) can't be switched on.
    /// </summary>
    /// <exception cref="ArgumentException">The action isn't one of the catalog's.</exception>
    /// <exception cref="InvalidOperationException">Switching on an action that isn't available, with the reason.</exception>
    public SessionSettings WithAction(SessionCatalog catalog, GameDefinition game, string actionId, bool on, SessionContext context)
    {
        var action = catalog.Action(actionId) ?? throw new ArgumentException($"\"{actionId}\" isn't a game session action.", nameof(actionId));
        if (on && SessionPlan.Unavailable(action, this, context) is { } reason)
            throw new InvalidOperationException(reason);
        var games = Games.Where(g => !g.Key.Equals(game.Exe, StringComparison.OrdinalIgnoreCase))
            .ToDictionary(g => g.Key, g => g.Value, StringComparer.OrdinalIgnoreCase);
        var actions = new Dictionary<string, bool>(For(game)?.Actions ?? new Dictionary<string, bool>(), StringComparer.Ordinal)
        {
            [actionId] = on,
        };
        games[game.Exe] = new GameSessionSettings { Actions = actions };
        return this with { Games = games };
    }
}

public enum UpdatePauseTestResult { Pass, Fail, Inconclusive, Stuck }

/// <summary>Windows' PausedQualityStatus or PausedFeatureStatus (0 not paused, 1 paused, 2 expired) at each step of the test; null when unread.</summary>
public sealed record PauseStatusReadings(int? Before, int? During, int? After);

/// <summary>
/// The outcome of the Windows Update pause test on this PC, saved under <see cref="Storage.SettingsStore.UpdatePauseTestKey"/>.
/// The session's pause can be switched on only after a <see cref="UpdatePauseTestResult.Pass"/> on the Windows build running now.
/// </summary>
/// <param name="CurrentBuild">Windows' CurrentBuild when tested: a feature update means testing again; a monthly update (UBR) doesn't.</param>
/// <param name="ValueType">The registry type the test wrote the pause dates with, e.g. "REG_SZ".</param>
public sealed record UpdatePauseTest(DateTimeOffset At, int CurrentBuild, int Ubr, string Edition, UpdatePauseTestResult Result,
    PauseStatusReadings Quality, PauseStatusReadings Feature, int WaitedSeconds, string ValueType)
{
    public bool PassedOn(int currentBuild) => Result == UpdatePauseTestResult.Pass && CurrentBuild == currentBuild;
}

/// <summary>What decides whether an action is available, read when a session starts and when the user changes a switch.</summary>
/// <param name="Test">The update pause test's last outcome on this PC; null when never run.</param>
/// <param name="CurrentBuild">Windows' CurrentBuild now.</param>
/// <param name="InEffect">The ids of the catalog tweaks in effect.</param>
public sealed record SessionContext(UpdatePauseTest? Test, int CurrentBuild, IReadOnlySet<string> InEffect);

/// <param name="Enabled">The user's switch, or its default.</param>
/// <param name="Available">It can run on this PC now; when not, <paramref name="Note"/> says why.</param>
/// <param name="Note">Why it isn't available, or what to know before switching it on; null when nothing.</param>
public sealed record ActionState(string Id, bool Enabled, bool Available, string? Note)
{
    /// <summary>A session takes it.</summary>
    public bool Effective => Enabled && Available;
}

/// <summary>What a game's session does on this PC now.</summary>
public static class SessionPlan
{
    public const string AlwaysOn = "Always on";
    public const string NoMonitor = "No second monitor";
    public const string TryFirst = "Try it in one session first";
    public const string TestFirst = "Test it on this PC first";
    public const string TestFailed = "Windows didn't pause updates in the test on this PC";
    public const string TestInconclusive = "The test on this PC was inconclusive: test it again";
    public const string TestStuck = "Updates stayed paused after the test: resume them in Settings, then test again";
    public const string TestAgain = "Windows was updated since the test: test it again";

    /// <summary>Every action of the catalog for <paramref name="game"/>, in apply order.</summary>
    public static IReadOnlyList<ActionState> Resolve(SessionCatalog catalog, GameDefinition game, SessionSettings? settings, SessionContext context)
    {
        settings ??= new SessionSettings();
        return
        [
            .. catalog.Actions.Select(a =>
            {
                var enabled = settings.Choice(game, a.Id) ?? game.DefaultActions.Contains(a.Id);
                var unavailable = Unavailable(a, settings, context);
                return new ActionState(a.Id, enabled, unavailable is null, unavailable ?? (a.Id == SessionCatalog.ParsecDisplay ? TryFirst : null));
            }),
        ];
    }

    /// <summary>The ids of the actions a session of <paramref name="game"/> takes; none means the game starts no session.</summary>
    public static IReadOnlyList<string> Effective(SessionCatalog catalog, GameDefinition game, SessionSettings? settings, SessionContext context) =>
        [.. Resolve(catalog, game, settings, context).Where(a => a.Effective).Select(a => a.Id)];

    /// <summary>Why the action can't run on this PC now; null when it can.</summary>
    internal static string? Unavailable(SessionActionDefinition action, SessionSettings settings, SessionContext context) => action.Id switch
    {
        // The plan is on all the time already (the user's choice): the session has nothing to switch, nor to switch back.
        SessionCatalog.PowerPlan when context.InEffect.Contains(SessionCatalog.PlanAlwaysTweak) => AlwaysOn,
        SessionCatalog.Monitor when settings.Monitor is null => NoMonitor,
        SessionCatalog.UpdatePause => context.Test switch
        {
            null => TestFirst,
            { Result: UpdatePauseTestResult.Fail } => TestFailed,
            { Result: UpdatePauseTestResult.Inconclusive } => TestInconclusive,
            // Windows paused, and the undo didn't end it: the pause is still on, and the user resumes it in Settings.
            { Result: UpdatePauseTestResult.Stuck } => TestStuck,
            var test when !test.PassedOn(context.CurrentBuild) => TestAgain,
            _ => null,
        },
        _ => null,
    };
}
