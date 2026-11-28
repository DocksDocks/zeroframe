namespace Zeroframe.Core.Sessions;

/// <summary>An action the tray makes in the user's own session.</summary>
/// <param name="Match">For the monitor action, the monitor's EDID id (<see cref="MonitorChoice.Match"/>).</param>
public sealed record TrayAction(string ActionId, string? Match = null);

public enum TrayOutcome { Applied, Skipped, Restored, LeftAsIs, Failed }

/// <summary>What the tray says it did with one of its actions.</summary>
public sealed record TrayStepReport(string SessionId, string ActionId, TrayOutcome Outcome, string? Detail = null);

/// <summary>
/// The coordinator's line to the console user's tray (the pipe, in Zeroframe's service). Messages only: the tray acts on its
/// own display by its own settings, and nothing it answers changes the machine.
/// </summary>
public interface ITrayLink
{
    /// <summary>A session started: the tray makes these actions now.</summary>
    void SessionStarted(string sessionId, IReadOnlyList<TrayAction> actions);

    void SessionChanged(string sessionId, SessionStep step);

    /// <summary>
    /// The session is about to be undone: the tray puts its changes back first. Waits up to <paramref name="wait"/> for its
    /// report; null when it didn't answer, and it then puts them back from its own file later.
    /// </summary>
    TrayStepReport? SessionEnding(string sessionId, TimeSpan wait);

    void SessionEnded(string sessionId, SessionEndReason reason);
}
