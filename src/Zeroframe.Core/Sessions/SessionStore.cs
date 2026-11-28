using System.Text.Json.Nodes;

namespace Zeroframe.Core.Sessions;

/// <summary>Why a game session ended.</summary>
public enum SessionEndReason
{
    /// <summary>The last game closed, and the session's changes were undone.</summary>
    GameExited,
    /// <summary>Zeroframe's service was stopped (services.msc, an update or the uninstall) and undid them first.</summary>
    ServiceStopped,
    /// <summary>The service found the session at its start with the game gone (a crash, a kill or a restart of Windows) and undid it.</summary>
    Replayed,
    /// <summary>The elevated app undid what a session left on while the service wasn't running.</summary>
    UndoneByApp,
    /// <summary>Uninstalling Zeroframe undid what a session left on.</summary>
    Uninstall,
}

/// <summary>One game process of a session.</summary>
/// <param name="Created">When it started, which with the pid names it: Windows reuses pids.</param>
public sealed record SessionGame(string Exe, uint Pid, DateTimeOffset Created, DateTimeOffset StartedAt, DateTimeOffset? EndedAt = null);

/// <param name="BootTime">When Windows had last started as the session began: a session from another boot is over.</param>
/// <param name="Console">The console's session (Windows session id) the game ran in.</param>
public sealed record SessionRow(string Id, DateTimeOffset StartedAt, DateTimeOffset BootTime, uint Console)
{
    /// <summary>The resource keys its actions hold (<see cref="SessionResources"/>).</summary>
    public IReadOnlySet<string> Claims { get; init; } = new HashSet<string>(StringComparer.Ordinal);
    public DateTimeOffset? EndedAt { get; init; }
    public SessionEndReason? EndReason { get; init; }
    /// <summary>Windows shut down with the session open, and its changes were left for the next start to undo.</summary>
    public bool InterruptedByShutdown { get; init; }
    /// <summary>What the tray last reported about its own changes (the monitor), for the log.</summary>
    public JsonNode? Tray { get; init; }
    public IReadOnlyList<SessionGame> Games { get; init; } = [];
}

/// <param name="Opened">The session row exists; false when undo everything runs, which defers the whole session.</param>
/// <param name="Deferred">Actions left for later because a running change holds one of their keys; retried until it ends.</param>
public sealed record SessionOpening(bool Opened, IReadOnlySet<string> Deferred);

/// <summary>
/// Game sessions as Zeroframe's service records them. Opening a session and claiming more actions read the change lease in the
/// same transaction (<see cref="Storage.ChangeLease"/>), so a session never takes a key a running change holds.
/// </summary>
public interface ISessionStore
{
    /// <summary>
    /// Records the session with the keys of the actions it takes now: those whose keys a live lease holds are deferred, and
    /// under undo everything's lease the session doesn't open at all.
    /// </summary>
    /// <param name="actionKeys">Each action id the session wants, with the keys it changes (none for the tray's own).</param>
    SessionOpening Open(SessionRow row, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys);

    /// <summary>Adds actions to an open session as <see cref="Open"/> does; returns the ids it claimed, the others stay deferred.</summary>
    IReadOnlySet<string> Claim(string sessionId, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys);

    void AddGame(string sessionId, SessionGame game);

    void EndGame(string sessionId, uint pid, DateTimeOffset created, DateTimeOffset at);

    /// <summary>Ends the session: its claims no longer hold anything.</summary>
    void Close(string sessionId, SessionEndReason reason, DateTimeOffset at);

    void MarkInterrupted(string sessionId);

    void SetTray(string sessionId, JsonNode tray);

    /// <summary>The sessions not ended yet, oldest first, with their games.</summary>
    IReadOnlyList<SessionRow> OpenSessions();

    SessionRow? Load(string sessionId);
}
