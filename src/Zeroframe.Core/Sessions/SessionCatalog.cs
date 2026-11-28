using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Sessions;

/// <summary>Who makes an action's change: Zeroframe's service (machine changes), or the tray in the user's own session (displays).</summary>
public enum SessionActionRunner { Service, Tray }

/// <param name="Key">The game's part of its session tweaks' ids: its module's id, e.g. "valorant".</param>
/// <param name="Exe">The process image name whose start opens a session. Never a launcher or anti-cheat process.</param>
public sealed record GameDefinition(string Key, string Exe, string DisplayName)
{
    /// <summary>The game's launcher and anti-cheat processes (<see cref="GameSession.NeverOpen"/>): no game starts on one.</summary>
    public IReadOnlyList<string> NeverOpen { get; init; } = [];

    /// <summary>The actions on for this game until the user says otherwise (<see cref="GameSession.DefaultActions"/>).</summary>
    public IReadOnlyList<string> DefaultActions { get; init; } = [];
}

/// <param name="Order">Actions apply in this order and are undone in reverse.</param>
/// <param name="Ops">What the service changes; none for an action the tray makes.</param>
public sealed record SessionActionDefinition(string Id, string Title, string Description, SessionActionRunner Runs, int Order,
    Operation[] Ops);

/// <summary>
/// The games that open a game session and the actions one can take, each a change made while the game runs and undone when it
/// closes. They never join <see cref="TweakCatalog"/>: a session turns them into <see cref="TweakScope.Session"/> tweaks of its
/// own (<see cref="Tweaks"/>).
/// </summary>
public sealed partial class SessionCatalog(IReadOnlyList<GameDefinition> games, IReadOnlyList<SessionActionDefinition> actions)
{
    public const string PowerPlan = "power-plan";
    public const string Tailscale = "tailscale";
    public const string ParsecService = "parsec-service";
    public const string ParsecDisplay = "parsec-display";
    public const string Monitor = "monitor";
    public const string UpdatePause = "update-pause";

    /// <summary>The Zeroframe power plan, the scheme <c>power.plan-always</c> keeps active (a test reads it from power.json).</summary>
    public static readonly Guid ZeroframePlan = new("56728049-b47c-47c3-9afb-a2fcb3bffa3a");

    /// <summary>The catalog tweak that keeps <see cref="ZeroframePlan"/> on all the time; while it is in effect the session's plan action rests.</summary>
    public const string PlanAlwaysTweak = "power.plan-always";

    /// <summary>
    /// How much of a process name the start and stop traces are matched on: the traces' ProcessName can be cut short, so a
    /// longer name is matched by its first characters and confirmed in a process snapshot.
    /// </summary>
    public const int MatchLength = 15;

    private static readonly SessionActionDefinition[] AllActions =
    [
        new(PowerPlan, "Zeroframe power plan", "Switches to the Zeroframe plan while you play.", SessionActionRunner.Service, 1,
            [new PowerActiveOp { Scheme = ZeroframePlan }]),
        new(Tailscale, "Tailscale off", "Stops the Tailscale VPN service while you play.", SessionActionRunner.Service, 2,
            [new ServiceStopOp { Name = "Tailscale" }]),
        new(ParsecService, "Parsec off", "Stops the Parsec service while you play.", SessionActionRunner.Service, 3,
            [new ServiceStopOp { Name = "Parsec" }]),
        new(ParsecDisplay, "Parsec's virtual display off", "Turns off Parsec's virtual display adapter while you play, until the next restart at most.",
            SessionActionRunner.Service, 4, [new PnpDeviceOp { HardwareId = @"Root\Parsec\VDA", ClassGuid = Guardrails.DisplayClass }]),
        new(Monitor, "Second monitor off", "Turns off your second monitor while you play, and on again when the game closes.",
            SessionActionRunner.Tray, 5, []),
        new(UpdatePause, "Windows Update paused", "Pauses Windows Update while you play, with the Group Policy pause dates.",
            SessionActionRunner.Service, 6, [new UpdatePauseOp()]),
    ];

    /// <summary>
    /// The sessions of <paramref name="modules"/> that have one, in registry order, each keyed by its module's id, and every
    /// action.
    /// </summary>
    /// <exception cref="InvalidDataException">A module's id can't be a session key (<see cref="ModuleRefusals"/>).</exception>
    public static SessionCatalog For(IReadOnlyList<IGameModule> modules)
    {
        if (ModuleRefusals(modules) is { Count: > 0 } refusals)
            throw new InvalidDataException("Game sessions are invalid:\n" + string.Join("\n", refusals));
        return new(
            [
                .. modules.Select(m => m.Session is { } session
                    ? new GameDefinition(m.Id, session.Exe, m.Name) { NeverOpen = session.NeverOpen, DefaultActions = session.DefaultActions }
                    : null).OfType<GameDefinition>(),
            ],
            AllActions);
    }

    /// <summary>
    /// The pause test's key (<see cref="PauseTestTweakId"/>): a session tweak id names it where a game's key goes, so no game
    /// takes it.
    /// </summary>
    private const string PauseTestKey = "test";

    private static readonly IReadOnlySet<string> ReservedKeys = new HashSet<string>(StringComparer.Ordinal) { PauseTestKey };

    /// <summary>
    /// Why the sessions of <paramref name="modules"/> can't take their ids as keys (<see cref="GameModules.Refusals(IReadOnlyList{IGameModule}, IReadOnlySet{string})"/>).
    /// </summary>
    public static IReadOnlyList<string> ModuleRefusals(IReadOnlyList<IGameModule> modules) =>
        GameModules.Refusals([.. modules.Where(m => m.Session is not null)], ReservedKeys);

    /// <summary>
    /// The game modules' sessions (<see cref="GameModules.All"/>) and every action. Declared after the fields
    /// <see cref="For"/> reads, which static initialization sets in order.
    /// </summary>
    public static SessionCatalog Default { get; } = For(GameModules.All);

    public IReadOnlyList<GameDefinition> Games { get; } = games;

    /// <summary>The actions in the order they apply.</summary>
    public IReadOnlyList<SessionActionDefinition> Actions { get; } = [.. actions.OrderBy(a => a.Order)];

    /// <summary>The game whose key or exe this is, ignoring case; null when it isn't one.</summary>
    public GameDefinition? Game(string keyOrExe) => Games.FirstOrDefault(g =>
        g.Key.Equals(keyOrExe, StringComparison.OrdinalIgnoreCase) || g.Exe.Equals(keyOrExe, StringComparison.OrdinalIgnoreCase));

    public SessionActionDefinition? Action(string id) => Actions.FirstOrDefault(a => a.Id == id);

    /// <summary>The tweak id of an action for a game: <c>session.&lt;game&gt;.&lt;action&gt;</c>.</summary>
    public static string TweakId(GameDefinition game, SessionActionDefinition action) => $"{TweakCatalog.SessionPrefix}{game.Key}.{action.Id}";

    /// <summary>
    /// The session tweaks of <paramref name="actionIds"/> for <paramref name="game"/>, in apply order: one per action the
    /// service makes (the tray's have none).
    /// </summary>
    /// <exception cref="ArgumentException">An id isn't an action of this catalog.</exception>
    public IReadOnlyList<Tweak> Tweaks(GameDefinition game, IEnumerable<string> actionIds)
    {
        var ids = actionIds.ToHashSet(StringComparer.Ordinal);
        if (ids.FirstOrDefault(id => Action(id) is null) is { } unknown)
            throw new ArgumentException($"\"{unknown}\" isn't a game session action.", nameof(actionIds));
        return [.. Actions.Where(a => ids.Contains(a.Id) && a.Runs == SessionActionRunner.Service).Select(a => SessionTweak(TweakId(game, a), a))];
    }

    /// <summary>The tweak id of the Windows Update pause test's change, the session's own pause.</summary>
    public const string PauseTestTweakId = $"{TweakCatalog.SessionPrefix}{PauseTestKey}.{UpdatePause}";

    /// <summary>What the Windows Update pause test applies: exactly the operation a session's pause makes.</summary>
    public Tweak PauseTestTweak() => SessionTweak(PauseTestTweakId,
        Action(UpdatePause) ?? throw new InvalidOperationException("The session catalog has no Windows Update pause."));

    private static Tweak SessionTweak(string id, SessionActionDefinition a) => new()
    {
        Id = id, Category = "session", Title = a.Title, Description = a.Description,
        Evidence = Evidence.Situational, Tier = Tier.Safe, Scope = TweakScope.Session, Profiles = [],
        EvidenceNote = a.Description, UndoNote = "Undone when the game closes; a change you made meanwhile stays.",
        Operations = a.Ops,
    };

    /// <summary>The session tweak an id names (<c>session.&lt;game&gt;.&lt;action&gt;</c>, or the pause test's); null for another id.</summary>
    public Tweak? TweakFor(string tweakId)
    {
        if (tweakId == PauseTestTweakId)
            return PauseTestTweak();
        var parts = tweakId.StartsWith(TweakCatalog.SessionPrefix, StringComparison.Ordinal) ? tweakId[TweakCatalog.SessionPrefix.Length..].Split('.') : [];
        return parts is [var key, var action] && Game(key) is { } game && Action(action) is { Runs: SessionActionRunner.Service } a
            ? SessionTweak(TweakId(game, a), a)
            : null;
    }

    /// <summary>The action a session tweak id names (<c>session.&lt;game&gt;.&lt;action&gt;</c>); null for another id.</summary>
    public SessionActionDefinition? ActionOf(string tweakId) =>
        tweakId.StartsWith(TweakCatalog.SessionPrefix, StringComparison.Ordinal) && tweakId.LastIndexOf('.') is var dot and > 0
            ? Action(tweakId[(dot + 1)..])
            : null;

    /// <summary>
    /// What the process traces match <paramref name="exe"/> on: its first <see cref="MatchLength"/> characters, or all of it
    /// when shorter.
    /// </summary>
    public static string MatchPrefix(string exe) => exe.Length > MatchLength ? exe[..MatchLength] : exe;

    /// <summary>Checks every rule a session game and action must satisfy. Returns one message per problem.</summary>
    public IReadOnlyList<string> Validate()
    {
        var errors = new List<string>(GameModules.Refusals([.. Games.Select(g => g.Key)], ReservedKeys));
        foreach (var exe in Games.GroupBy(g => g.Exe, StringComparer.OrdinalIgnoreCase).Where(g => g.Count() > 1).Select(g => g.Key))
            errors.Add($"{exe}: two games start on it");
        var neverOpen = Games.SelectMany(g => g.NeverOpen).ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var g in Games)
        {
            if (!g.Exe.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || g.Exe.IndexOfAny(['\\', '/']) >= 0)
                errors.Add($"{g.Key}: a game starts on a process image name, e.g. game.exe");
            if (neverOpen.Contains(g.Exe))
                errors.Add($"{g.Key}: {g.Exe} is a launcher or anti-cheat process, never a game");
            foreach (var id in g.DefaultActions.Where(id => Action(id) is null))
                errors.Add($"{g.Key}: \"{id}\" isn't a session action to turn on by default");
        }

        foreach (var id in Actions.GroupBy(a => a.Id, StringComparer.Ordinal).Where(g => g.Count() > 1).Select(g => g.Key))
            errors.Add($"{id}: duplicate action");
        foreach (var order in Actions.GroupBy(a => a.Order).Where(g => g.Count() > 1).Select(g => g.Key))
            errors.Add($"order {order}: two actions share it");
        foreach (var a in Actions)
        {
            void Error(string message) => errors.Add($"{a.Id}: {message}");

            if (!ActionPattern().IsMatch(a.Id))
                Error("an action's id is lowercase words with dashes");
            if (a.Runs == SessionActionRunner.Tray && a.Ops.Length > 0)
                Error("the tray's changes aren't operations of the service");
            if (a.Runs == SessionActionRunner.Service && a.Ops.Length == 0)
                Error("the service's action needs an operation");
            foreach (var (op, index) in a.Ops.Select((op, i) => (op, i)))
            {
                // A session's own changes, and the plan switch the catalog's power plan already makes.
                if (!TweakCatalog.SessionOnly(op) && op is not PowerActiveOp)
                    Error($"operation {index}: a game session makes only its own changes and switches the power plan");
                if (Guardrails.Check(op) is { } reason)
                    Error($"operation {index}: {reason}");
            }
        }
        return errors;
    }

    [GeneratedRegex("^[a-z0-9]+(-[a-z0-9]+)*$")]
    private static partial Regex ActionPattern();
}
