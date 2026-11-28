using System.Text.Json.Nodes;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Sessions;

/// <summary>Why Zeroframe's service stops: by itself (services.msc, an update, the uninstall), or because Windows shuts down.</summary>
public enum ServiceStopReason { Stop, Shutdown }

/// <summary>
/// Game sessions, as a state machine Zeroframe's service drives: a game of <see cref="SessionCatalog"/> starts in the console's
/// session → its actions are made as one session batch → it closes → after <see cref="Grace"/> with no game left, they are
/// undone, newest batch first, leaving what someone changed meanwhile. Inputs are the events below and a <see cref="Tick"/>
/// each second; time comes from the <see cref="TimeProvider"/>, so tests drive it by hand.
/// <para>
/// One session covers every game running: a second game adds the actions it wants that aren't on yet as a further batch, and
/// nothing is undone until the last one closes. Actions whose keys a running change of the app's holds wait (deferred) and
/// are retried. Events arriving while the coordinator works, from another thread or from a callback, wait for it (L1).
/// Every engine run goes through <see cref="EngineGate"/>, which a starting game takes from DriftGuard.
/// </para>
/// <para>
/// At the service's start, <see cref="Recover"/> replays what an earlier run left: a session from another boot of Windows, or
/// whose games are gone, is undone; one whose game still runs (the service crashed mid-game) is adopted.
/// </para>
/// Games are seen only passively: process traces and Toolhelp snapshots by name, never a handle to a game process.
/// </summary>
public sealed class SessionCoordinator(SessionCatalog catalog, TweakEngine engine, ISessionStore store, ITrayLink tray,
    SessionPlatform platform, ISessionInputs inputs, EngineGate gate, ChangeLease lease, TimeProvider? time = null, Action<string>? log = null,
    IChangeLog? changeLog = null)
{
    /// <summary>How far a session's recorded boot time may be from Windows' own before the session counts as from another boot.</summary>
    public static readonly TimeSpan BootTolerance = TimeSpan.FromSeconds(60);
    /// <summary>
    /// What undoing gets at a shutdown with Fast Startup on, inside the 20 s Windows gives services: what isn't reached stays in
    /// the journal for the next start.
    /// </summary>
    public static readonly TimeSpan ShutdownBudget = TimeSpan.FromSeconds(12);

    /// <summary>How long after the last game closes the session waits, so a game that restarts itself (a patch, a crash) keeps it.</summary>
    public static readonly TimeSpan Grace = TimeSpan.FromSeconds(15);
    /// <summary>How long the tray gets to put its changes back before the service undoes its own.</summary>
    public static readonly TimeSpan TrayWait = TimeSpan.FromSeconds(5);
    /// <summary>How often an open session checks its games are still running (a stop trace may be missed) and retries deferred actions.</summary>
    public static readonly TimeSpan ActivePoll = TimeSpan.FromSeconds(5);
    /// <summary>
    /// How often, with no session, a snapshot looks for a game the traces missed (M7), and what a pause test or a session
    /// left on is undone.
    /// </summary>
    public static readonly TimeSpan IdlePoll = TimeSpan.FromSeconds(60);

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Lock _sync = new();
    private readonly Queue<Action> _queued = new();
    private bool _busy;
    private bool _changeLogUnavailable;
    private SessionPhase _phase = SessionPhase.Idle;
    private Live? _live;
    // Games seen while undo everything ran, which defers a whole session: opened once it ends.
    private readonly List<(GameDefinition Game, uint Pid, DateTimeOffset Created)> _waiting = [];
    private DateTimeOffset _lastIdlePoll = DateTimeOffset.MinValue;

    private sealed record RunningGame(GameDefinition Game, uint Pid, DateTimeOffset Created);

    /// <summary>The open session in memory: its games, what it took, what waits, and each action's state.</summary>
    private sealed class Live(string id, DateTimeOffset startedAt)
    {
        public string Id { get; } = id;
        public DateTimeOffset StartedAt { get; } = startedAt;
        public List<RunningGame> Games { get; } = [];
        /// <summary>Actions made (or found in place) in this session: never made twice.</summary>
        public HashSet<string> Taken { get; } = new(StringComparer.Ordinal);
        /// <summary>Actions waiting for a change of Zeroframe's to end, with the game that asked.</summary>
        public Dictionary<string, GameDefinition> Deferred { get; } = new(StringComparer.Ordinal);
        public Dictionary<string, SessionStep> Steps { get; } = new(StringComparer.Ordinal);
        public bool TrayActions { get; set; }
        public DateTimeOffset? GraceUntil { get; set; }
        public DateTimeOffset LastPoll { get; set; }
    }

    public SessionPhase Phase
    {
        get
        {
            lock (_sync)
                return _phase;
        }
    }

    /// <summary>The open session; null when none.</summary>
    public SessionStatus? Status
    {
        get
        {
            lock (_sync)
            {
                return _live is null ? null : new SessionStatus(_live.Id, _live.StartedAt, _phase, [.. _live.Games.Select(g => g.Game.Exe)],
                    [.. catalog.Actions.Where(a => _live.Steps.ContainsKey(a.Id)).Select(a => _live.Steps[a.Id])]);
            }
        }
    }

    /// <summary>The image names the process traces watch.</summary>
    public IReadOnlyList<string> Watched => [.. catalog.Games.Select(g => g.Exe)];

    /// <summary>The last error an event's handling hit; the coordinator logs it and goes on.</summary>
    public Exception? LastError { get; private set; }

    public void GameStarted(ProcessEvent e) => Run(() => OnStarted(e));

    public void GameStopped(ProcessEvent e) => Run(() => OnStopped(e));

    public void Tick() => Run(OnTick);

    /// <summary>The tray reported one of its actions: kept with the session and passed on. A report about an action the service runs is ignored.</summary>
    public void TrayReport(TrayStepReport report) => Run(() =>
    {
        if (_live?.Id != report.SessionId || catalog.Action(report.ActionId) is not { Runs: SessionActionRunner.Tray })
            return;
        KeepTray(report.SessionId, report);
        Step(report.ActionId, report.Outcome switch
        {
            TrayOutcome.Applied => SessionStepState.Active,
            TrayOutcome.Skipped => SessionStepState.Skipped,
            TrayOutcome.Restored => SessionStepState.Restored,
            TrayOutcome.LeftAsIs => SessionStepState.LeftAsIs,
            _ => SessionStepState.Failed,
        }, report.Detail);
    });

    /// <summary>
    /// Another user took the console (a switch or a sign-out): the service's changes stay until the last game closes; the
    /// tray of the session that left puts its own back.
    /// </summary>
    public void ConsoleUserChanged() => Run(() => log?.Invoke("The console's user changed; the session's changes stay until the game closes."));

    /// <summary>
    /// Zeroframe's service is stopping. A stop (services.msc, an update, the uninstall) undoes the open session now, the tray
    /// first. A shutdown of Windows with Fast Startup on undoes what it can in <see cref="ShutdownBudget"/>, since the
    /// hibernated kernel keeps a stopped service and a device turned off; with it off, nothing: the session is marked
    /// interrupted, and the next start replays it (a full restart brings Tailscale and Parsec's display back by itself, but
    /// not the power plan or the update pause). Either way, what isn't undone stays in the journal for <see cref="Recover"/>.
    /// </summary>
    public void ServiceStopping(ServiceStopReason reason = ServiceStopReason.Stop) => Run(() =>
    {
        if (_live is not { } live)
            return;
        if (reason == ServiceStopReason.Stop)
        {
            EndSession(SessionEndReason.ServiceStopped);
            return;
        }
        _phase = SessionPhase.Reverting;
        var finished = false;
        var undo = new SessionUndoSummary();
        if (platform.Boot.FastStartupEnabled)
        {
            undo = RevertSession(live.Id, _time.GetUtcNow() + ShutdownBudget);
            finished = undo.NotReached == 0;
        }
        if (finished)
        {
            store.Close(live.Id, SessionEndReason.ServiceStopped, _time.GetUtcNow());
            WriteSession(live.Id, ChangeEventKind.SessionEnded, ChangeRunKind.SessionEnd, undo.Outcome, undo.Message);
        }
        else
        {
            store.MarkInterrupted(live.Id);
            WriteSession(live.Id, ChangeEventKind.SessionInterrupted, ChangeRunKind.SessionEnd,
                ChangeOutcome.Interrupted, ChangeMessage.SessionInterrupted);
            log?.Invoke($"Windows is shutting down: game session {live.Id} is left for the next start to undo.");
        }
        _live = null;
        _phase = SessionPhase.Idle;
    });

    /// <summary>
    /// The service starts: sessions an earlier run left are undone when Windows restarted since (their boot time differs by
    /// more than <see cref="BootTolerance"/>) or none of their games runs, and adopted when one does. Session batches whose
    /// session ended with changes still on, and pause-test batches no live test holds, are undone too. Then a game already
    /// running starts a session.
    /// </summary>
    public void Recover() => Run(() =>
    {
        _phase = SessionPhase.Recovering;
        var boot = platform.Boot.LastBootUpTime;
        var running = Running();
        foreach (var row in store.OpenSessions())
        {
            var sameBoot = (row.BootTime - boot).Duration() <= BootTolerance;
            var games = row.Games.Where(g => g.EndedAt is null
                && running.Any(p => p.Pid == g.Pid && p.Name.Equals(g.Exe, StringComparison.OrdinalIgnoreCase))).ToList();
            if (sameBoot && games.Count > 0 && _live is null)
            {
                Adopt(row, games);
                continue;
            }
            log?.Invoke($"Game session {row.Id} was left open ({(sameBoot ? "its game is gone" : "Windows restarted since")}); undoing it.");
            var undo = RevertSession(row.Id, deadline: null);
            store.Close(row.Id, SessionEndReason.Replayed, _time.GetUtcNow());
            WriteSession(row.Id, ChangeEventKind.SessionEnded, ChangeRunKind.SessionEnd, undo.Outcome, undo.Message);
            ToTray(() => tray.SessionEnded(row.Id, SessionEndReason.Replayed));
        }

        UndoOrphans();

        _phase = _live is null ? SessionPhase.Idle : SessionPhase.Active;
        _lastIdlePoll = _time.GetUtcNow();
        FindRunning();
    });

    /// <summary>
    /// Windows woke from sleep: games that are gone end, so a session with none left goes to its grace (also after a resume
    /// from a Fast Startup shutdown). A change Windows undid meanwhile is shown as such and never made again; the session's
    /// undo leaves it as it is.
    /// </summary>
    public void Resumed() => Run(() =>
    {
        if (_live is not { } live)
        {
            FindRunning();
            return;
        }
        var running = Running();
        foreach (var game in live.Games.Where(g => !running.Any(p => p.Pid == g.Pid)).ToList())
            End(game);
        foreach (var summary in engine.Journal.ListOf(BatchKind.Session, live.Id))
        {
            foreach (var entry in engine.Journal.Load(summary.Id)?.Entries.Where(e => e.Status == EntryStatus.Applied) ?? [])
            {
                if (catalog.TweakFor(entry.TweakId) is { } tweak && catalog.ActionOf(entry.TweakId) is { } action
                    && engine.Evaluate(tweak with { Operations = [entry.Operation] }).State == TweakState.NotApplied)
                    Step(action.Id, SessionStepState.Restored, "Windows undid it while the PC slept; left as it is.");
            }
        }
    });

    /// <summary>
    /// Undoes session batches with changes still on that aren't the open session's (an undo that failed, or one a crash left),
    /// and pause-test batches no running test holds (the test's process was killed, or Windows restarted mid-test).
    /// </summary>
    private void UndoOrphans()
    {
        var testRunning = SessionLeftovers.TestRunning(lease, platform.Boot);
        var orphans = engine.Journal.ListOf(BatchKind.Session).Where(b => b.Active > 0)
            .Concat(testRunning ? [] : engine.Journal.ListOf(BatchKind.Probe).Where(b => b.Active > 0));
        foreach (var summary in orphans.ToList())
        {
            if (engine.Journal.Load(summary.Id) is not { } batch || (batch.SessionId is { } id && id == _live?.Id))
                continue;
            log?.Invoke($"Undoing what {(batch.Kind == BatchKind.Probe ? "a Windows Update pause test" : "a game session")} left on ({batch.Id}).");
            Revert(batch, deadline: null);
        }
    }

    /// <summary>
    /// <see cref="UndoOrphans"/> while no session is open, under the change lease, so a pause test can't start between the
    /// check and the undo; skipped while another change holds it, saying which, and tried at the next idle poll.
    /// </summary>
    private void UndoOrphansIdle()
    {
        var journal = engine.Journal;
        if (!journal.ListOf(BatchKind.Session).Concat(journal.ListOf(BatchKind.Probe)).Any(b => b.Active > 0))
            return;
        var result = lease.TryAcquire(new LeaseRequest("service", LeasePurpose.Revert, []));
        if (result is not LeaseResult.Acquired { Owner: var owner })
        {
            if (result is LeaseResult.Busy busy)
                log?.Invoke($"What a game session or test left on waits: another Zeroframe change ({busy.Purpose}) holds the change lease; trying again at the next idle poll.");
            return;
        }
        try
        {
            UndoOrphans();
        }
        finally
        {
            owner.Dispose();
        }
    }

    /// <summary>Takes over a session a crashed run of the service left, whose game still runs: nothing is undone or made again.</summary>
    private void Adopt(SessionRow row, IReadOnlyList<SessionGame> games)
    {
        var now = _time.GetUtcNow();
        var live = new Live(row.Id, row.StartedAt) { LastPoll = now };
        foreach (var game in games)
        {
            if (catalog.Game(game.Exe) is { } definition)
                live.Games.Add(new RunningGame(definition, game.Pid, game.Created));
        }
        // What it took: every action whose keys it claims, and the tray's when the tray reported one.
        foreach (var action in catalog.Actions)
        {
            var keys = SessionResources.Keys(action.Ops);
            if ((keys.Count > 0 && keys.All(row.Claims.Contains)) || row.Tray?[action.Id] is not null)
                live.Taken.Add(action.Id);
        }
        live.TrayActions = catalog.Actions.Any(a => a.Runs == SessionActionRunner.Tray && live.Taken.Contains(a.Id));
        _live = live;
        WriteSession(row.Id, ChangeEventKind.SessionRecovered, ChangeRunKind.SessionStart, ChangeOutcome.Adopted, ChangeMessage.SessionAdopted);
        log?.Invoke($"Game session {row.Id} still has its game running; carrying on with it.");
    }

    private void Run(Action handle)
    {
        lock (_sync)
        {
            if (_busy)
            {
                _queued.Enqueue(handle);
                return;
            }
            _busy = true;
            try
            {
                for (var next = handle; next is not null; next = _queued.TryDequeue(out var queued) ? queued : null)
                {
                    try
                    {
                        _changeLogUnavailable = false;
                        next();
                    }
                    catch (Exception e) when (e is not OutOfMemoryException)
                    {
                        LastError = e;
                        log?.Invoke($"Game session: {e.Message}");
                        if (_phase is SessionPhase.Applying or SessionPhase.Reverting)
                            _phase = _live is null ? SessionPhase.Idle : SessionPhase.Active;
                    }
                }
            }
            finally
            {
                _busy = false;
            }
        }
    }

    private void OnStarted(ProcessEvent e)
    {
        // Only the console's games: another user's session, signed in in the background, isn't the player at this screen.
        if (platform.Console.ConsoleSessionId() is not { } console || e.SessionId != console)
        {
            log?.Invoke($"{e.Name} ({e.Pid}) started outside the console's session; no game session.");
            return;
        }
        if (Identify(e.Name, e.Pid) is { } game)
            StartGame(game, e.Pid, e.At);
    }

    /// <summary>
    /// The catalog game a trace's name is: the exe itself, or its first <see cref="SessionCatalog.MatchLength"/> characters
    /// when the trace cut it, confirmed by the pid in a snapshot of the full name.
    /// </summary>
    private GameDefinition? Identify(string name, uint pid)
    {
        if (catalog.Games.FirstOrDefault(g => g.Exe.Equals(name, StringComparison.OrdinalIgnoreCase)) is { } exact)
            return exact;
        var cut = catalog.Games.FirstOrDefault(g => g.Exe.Length > SessionCatalog.MatchLength
            && SessionCatalog.MatchPrefix(g.Exe).Equals(name, StringComparison.OrdinalIgnoreCase));
        return cut is not null && platform.Processes.Snapshot(new HashSet<string> { cut.Exe }).Any(p => p.Pid == pid) ? cut : null;
    }

    private void StartGame(GameDefinition game, uint pid, DateTimeOffset created)
    {
        // A pid already tracked is that game, whatever start time it came with: a snapshot's stand-in (now) differs from the
        // trace's own, and a trace handled after a snapshot found its process would otherwise add it twice.
        if (_live?.Games.Any(g => g.Pid == pid) == true)
            return;
        var effective = SessionPlan.Effective(catalog, game, inputs.Settings(), inputs.Context());
        if (effective.Count == 0)
        {
            log?.Invoke($"{game.DisplayName} started; none of its session actions is on.");
            return;
        }
        if (_live is null)
            Open(game, pid, created, effective);
        else
            Join(game, pid, created, effective);
    }

    private void Open(GameDefinition game, uint pid, DateTimeOffset created, IReadOnlyList<string> effective)
    {
        var now = _time.GetUtcNow();
        var row = new SessionRow(TweakEngine.NewBatchId(_time), now, platform.Boot.LastBootUpTime, platform.Console.ConsoleSessionId() ?? 0);
        SessionOpening opening;
        using (gate.Enter())
            opening = store.Open(row, Keys(effective));
        if (!opening.Opened)
        {
            log?.Invoke($"{game.DisplayName} started while Zeroframe undoes everything; the session starts once that ends.");
            _waiting.Add((game, pid, created));
            return;
        }
        store.AddGame(row.Id, new SessionGame(game.Exe, pid, created, now));
        _live = new Live(row.Id, now) { LastPoll = now };
        _live.Games.Add(new RunningGame(game, pid, created));
        WriteSession(row.Id, ChangeEventKind.SessionStarted, ChangeRunKind.SessionStart, ChangeOutcome.Succeeded, ChangeMessage.SessionStarted);
        log?.Invoke($"{game.DisplayName} started: game session {row.Id}.");
        Defer(game, opening.Deferred);
        Take(game, [.. effective.Where(a => !opening.Deferred.Contains(a))]);
        _phase = SessionPhase.Active;
    }

    private void Join(GameDefinition game, uint pid, DateTimeOffset created, IReadOnlyList<string> effective)
    {
        var live = _live!;
        store.AddGame(live.Id, new SessionGame(game.Exe, pid, created, _time.GetUtcNow()));
        live.Games.Add(new RunningGame(game, pid, created));
        live.GraceUntil = null;
        _phase = SessionPhase.Active;
        var extra = effective.Where(a => !live.Taken.Contains(a) && !live.Deferred.ContainsKey(a)).ToList();
        if (extra.Count == 0)
            return;
        IReadOnlySet<string> claimed;
        using (gate.Enter())
            claimed = store.Claim(live.Id, Keys(extra));
        Defer(game, [.. extra.Where(a => !claimed.Contains(a))]);
        Take(game, [.. extra.Where(claimed.Contains)]);
        _phase = SessionPhase.Active;
    }

    private void Defer(GameDefinition game, IEnumerable<string> actions)
    {
        foreach (var action in actions)
        {
            _live!.Deferred[action] = game;
            Step(action, SessionStepState.Deferred, "Waiting for another change of Zeroframe's to finish");
        }
    }

    /// <summary>Makes the actions for the session: the tray's are sent to it first, then the service's are applied as one batch.</summary>
    private void Take(GameDefinition game, IReadOnlyList<string> actions)
    {
        if (actions.Count == 0)
            return;
        var live = _live!;
        _phase = SessionPhase.Applying;
        live.Taken.UnionWith(actions);
        var trayActions = actions.Select(catalog.Action).OfType<SessionActionDefinition>().Where(a => a.Runs == SessionActionRunner.Tray)
            .Select(a => new TrayAction(a.Id, a.Id == SessionCatalog.Monitor ? inputs.Settings()?.Monitor?.Match : null)).ToList();
        if (trayActions.Count > 0)
        {
            live.TrayActions = true;
            foreach (var a in trayActions)
                Step(a.ActionId, SessionStepState.Applying);
            ToTray(() => tray.SessionStarted(live.Id, trayActions));
        }

        var tweaks = catalog.Tweaks(game, actions);
        if (tweaks.Count > 0)
        {
            using (gate.Enter())
            {
                engine.Apply(tweaks, new ApplyOptions
                {
                    Kind = BatchKind.Session, SessionId = live.Id, RunKind = ChangeRunKind.SessionStart,
                    CreateRestorePoint = false, RequireRestorePoint = false, AllowInstalls = false,
                    Progress = new Steps(catalog, Step),
                }, log);
            }
        }
        _phase = SessionPhase.Active;
    }

    /// <summary>The engine's steps as the session's: each tweak is one action.</summary>
    private sealed class Steps(SessionCatalog catalog, Action<string, SessionStepState, string?> report) : IProgress<ApplyStep>
    {
        public void Report(ApplyStep value)
        {
            if (value is not TweakStep step || catalog.ActionOf(step.TweakId) is not { } action)
                return;
            report(action.Id, step.Status switch
            {
                TweakStepStatus.Running => SessionStepState.Applying,
                TweakStepStatus.Done => SessionStepState.Active,
                TweakStepStatus.Failed => SessionStepState.Failed,
                // Already as the session wants it is in place too; anything else couldn't be made.
                _ when step.Message == "Already in place." => SessionStepState.Active,
                _ => SessionStepState.Skipped,
            }, step.Message);
        }
    }

    private void Step(string actionId, SessionStepState state, string? note = null)
    {
        if (_live is not { } live)
            return;
        var step = new SessionStep(actionId, state, note);
        live.Steps[actionId] = step;
        ToTray(() => tray.SessionChanged(live.Id, step));
    }

    private void OnStopped(ProcessEvent e)
    {
        if (_live?.Games.FirstOrDefault(g => g.Pid == e.Pid && Names(g.Game, e.Name)) is { } game)
            End(game);
    }

    private static bool Names(GameDefinition game, string name) =>
        game.Exe.Equals(name, StringComparison.OrdinalIgnoreCase) || SessionCatalog.MatchPrefix(game.Exe).Equals(name, StringComparison.OrdinalIgnoreCase);

    private void End(RunningGame game)
    {
        var live = _live!;
        var now = _time.GetUtcNow();
        store.EndGame(live.Id, game.Pid, game.Created, now);
        live.Games.Remove(game);
        log?.Invoke($"{game.Game.DisplayName} closed.");
        if (live.Games.Count == 0)
        {
            live.GraceUntil = now + Grace;
            _phase = SessionPhase.Grace;
        }
    }

    private void OnTick()
    {
        var now = _time.GetUtcNow();
        if (_live is null)
        {
            if (_waiting.Count > 0)
            {
                var waiting = _waiting.ToList();
                _waiting.Clear();
                foreach (var (game, pid, created) in waiting.Where(w => Running().Any(p => p.Pid == w.Pid)))
                    StartGame(game, pid, created);
            }
            if (_live is null && now - _lastIdlePoll >= IdlePoll)
            {
                _lastIdlePoll = now;
                // What a test killed mid-way or a failed undo left on doesn't wait for the service's next start.
                UndoOrphansIdle();
                FindRunning();
            }
            return;
        }

        var live = _live;
        if (now - live.LastPoll >= ActivePoll)
        {
            live.LastPoll = now;
            // A stop trace missed (the watcher was down): the snapshot no longer lists the game.
            var running = Running();
            foreach (var game in live.Games.Where(g => !running.Any(p => p.Pid == g.Pid && p.Name.Equals(g.Game.Exe, StringComparison.OrdinalIgnoreCase))).ToList())
                End(game);
            ClaimDeferred();
        }
        if (_phase == SessionPhase.Grace && live.GraceUntil is { } until && now >= until)
        {
            // Checked again with a snapshot: a game that restarted without a trace keeps the session.
            FindRunning();
            if (_phase == SessionPhase.Grace)
                EndSession(SessionEndReason.GameExited);
        }
    }

    /// <summary>
    /// Takes the deferred actions whose keys are free now. Each is checked again first, as at a session's start: what decides
    /// it may have changed while it waited (the pause test that held its keys recorded a failure, say), and one no longer on
    /// is dropped.
    /// </summary>
    private void ClaimDeferred()
    {
        var live = _live!;
        if (live.Deferred.Count == 0)
            return;
        var settings = inputs.Settings();
        var context = inputs.Context();
        foreach (var byGame in live.Deferred.GroupBy(d => d.Value).ToList())
        {
            var states = SessionPlan.Resolve(catalog, byGame.Key, settings, context).ToDictionary(a => a.Id, StringComparer.Ordinal);
            var wanted = new List<string>();
            foreach (var action in byGame.Select(d => d.Key))
            {
                if (states.GetValueOrDefault(action) is { Effective: true })
                {
                    wanted.Add(action);
                    continue;
                }
                live.Deferred.Remove(action);
                Step(action, SessionStepState.Skipped, states.GetValueOrDefault(action) is { Available: false, Note: { } why }
                    ? why : "Switched off while it waited.");
            }
            if (wanted.Count == 0)
                continue;
            IReadOnlySet<string> claimed;
            using (gate.Enter())
                claimed = store.Claim(live.Id, Keys(wanted));
            if (claimed.Count == 0)
                continue;
            foreach (var action in claimed)
                live.Deferred.Remove(action);
            Take(byGame.Key, [.. claimed]);
        }
    }

    /// <summary>
    /// Starts or joins a session for each catalog game a snapshot lists that isn't tracked yet: one the traces missed, or one
    /// running before the service. A snapshot has no session ids, so only while the console's is the one session signed in
    /// (L4); its start time is unknown, so now stands in.
    /// </summary>
    private void FindRunning()
    {
        var untracked = Running().Where(p => _live?.Games.Any(g => g.Pid == p.Pid) != true).ToList();
        if (untracked.Count == 0)
            return;
        var console = platform.Console.ConsoleSessionId();
        if (console is null || platform.Console.SignedInSessions() is not [var only] || only != console)
        {
            log?.Invoke("A game runs, but more than one user is signed in: waiting for its start trace.");
            return;
        }
        foreach (var process in untracked)
        {
            if (catalog.Game(process.Name) is { } game)
                StartGame(game, process.Pid, _time.GetUtcNow());
        }
    }

    private IReadOnlyList<RunningProcess> Running()
    {
        try
        {
            return platform.Processes.Snapshot(Watched.ToHashSet(StringComparer.OrdinalIgnoreCase));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"Can't list the games running: {e.Message}");
            // As if every tracked game still ran: nothing is ended on a failed read.
            return [.. _live?.Games.Select(g => new RunningProcess(g.Game.Exe, g.Pid)) ?? []];
        }
    }

    /// <summary>
    /// The tray puts its changes back, then the session's batches are undone newest first, and the session ends. When
    /// something throws before the session is closed, it goes back to its grace, so a later tick undoes it again; once it is
    /// closed, it is over whatever follows.
    /// </summary>
    private void EndSession(SessionEndReason reason)
    {
        var live = _live!;
        _phase = SessionPhase.Reverting;
        var closed = false;
        try
        {
            if (live.TrayActions)
            {
                // A silent tray doesn't hold the undo: it puts its changes back from its own file later.
                TrayStepReport? report = null;
                ToTray(() => report = tray.SessionEnding(live.Id, TrayWait));
                if (report is not null)
                    KeepTray(live.Id, report);
                else
                    log?.Invoke($"The tray didn't answer within {TrayWait.TotalSeconds:0} s; going on.");
            }
            var undo = RevertSession(live.Id, deadline: null);
            store.Close(live.Id, reason, _time.GetUtcNow());
            closed = true;
            WriteSession(live.Id, ChangeEventKind.SessionEnded, ChangeRunKind.SessionEnd, undo.Outcome, undo.Message);
            ToTray(() => tray.SessionEnded(live.Id, reason));
            log?.Invoke($"Game session {live.Id} ended ({reason}).");
        }
        finally
        {
            if (closed)
            {
                _live = null;
                _phase = SessionPhase.Idle;
            }
            else
            {
                live.GraceUntil = _time.GetUtcNow() + Grace;
                _phase = SessionPhase.Grace;
            }
        }
    }

    /// <summary>A message to the tray: one that fails (its pipe broke) is logged, and never stops an engine run or an undo.</summary>
    private void ToTray(Action send)
    {
        try
        {
            send();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"Can't reach the tray: {e.Message}");
        }
    }

    /// <summary>Keeps the tray's report with the session, for the log: a failed write never stops the undo.</summary>
    private void KeepTray(string sessionId, TrayStepReport report)
    {
        try
        {
            store.SetTray(sessionId, Json(report));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"Can't keep the tray's report: {e.Message}");
        }
    }

    /// <summary>Undoes every batch of the session, newest first, retaining completeness separately from the shutdown deadline.</summary>
    private SessionUndoSummary RevertSession(string sessionId, DateTimeOffset? deadline)
    {
        var undo = new SessionUndoSummary();
        foreach (var summary in engine.Journal.ListOf(BatchKind.Session, sessionId).Where(b => b.Active > 0))
        {
            if (engine.Journal.Load(summary.Id) is { } batch)
                undo.Add(Revert(batch, deadline));
        }
        return undo;
    }

    /// <summary>Undoes one session or test batch, leaving what someone changed since.</summary>
    private RevertResult Revert(JournalBatch batch, DateTimeOffset? deadline)
    {
        RevertResult result;
        using (gate.Enter())
            result = engine.Revert(batch, new RevertOptions
            {
                SessionUndo = true, SkipChanged = true, Deadline = deadline,
                RunKind = batch.Kind == BatchKind.Probe ? ChangeRunKind.Probe : ChangeRunKind.SessionEnd,
                RunId = batch.SessionId,
            }, log);
        foreach (var error in result.Errors)
            log?.Invoke($"  Undo failed, left for the next start: {error}");
        return result;
    }

    private void WriteSession(string sessionId, ChangeEventKind kind, ChangeRunKind runKind, ChangeOutcome outcome, ChangeMessage message)
    {
        if (changeLog is null || _changeLogUnavailable)
            return;
        var value = new ChangeEvent(null, BatchKind.Session, runKind, kind, outcome, null, new ChangeDiagnostic(message), null, sessionId);
        try
        {
            _changeLogUnavailable = changeLog.TryWrite(in value) != ChangeWriteStatus.Written;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            _changeLogUnavailable = true;
        }
    }

    private IReadOnlyDictionary<string, IReadOnlySet<string>> Keys(IReadOnlyList<string> actions) =>
        actions.ToDictionary(a => a, a => SessionResources.Keys(catalog.Action(a)?.Ops ?? []), StringComparer.Ordinal);

    private JsonNode Json(TrayStepReport report) => new JsonObject
    {
        [report.ActionId] = new JsonObject
        {
            ["outcome"] = Camel(report.Outcome),
            ["detail"] = report.Detail,
            ["at"] = _time.GetUtcNow().ToString("O", System.Globalization.CultureInfo.InvariantCulture),
        },
    };

    private static string Camel(TrayOutcome outcome) => System.Text.Json.JsonNamingPolicy.CamelCase.ConvertName(outcome.ToString());
}
