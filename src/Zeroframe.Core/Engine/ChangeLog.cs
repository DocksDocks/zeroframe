namespace Zeroframe.Core.Engine;

/// <summary>A best-effort diagnostic sink. The undo journal, not this log, determines what needs restoration.</summary>
public interface IChangeLog
{
    ChangeWriteStatus TryWrite(in ChangeEvent value);
}

public enum ChangeProcess { Cli, App, Service }
public enum ChangeRunKind { Setup, Apply, Revert, ScanFix, SessionStart, SessionEnd, Probe, DriftRestore }
public enum ChangeEventKind
{
    Apply, Tweak, Revert, RestorePoint, EngineException,
    SessionStarted, SessionEnded, SessionRecovered, SessionInterrupted, Drift,
}
public enum ChangeOutcome { Succeeded, Skipped, Failed, Partial, Aborted, Kept, Cancelled, Adopted, Interrupted }
public enum ChangeWriteStatus { Written, Unavailable, UnsafePath, TimedOut }

/// <summary>Authored diagnostic categories only; there is deliberately no raw message or exception parameter.</summary>
public enum ChangeMessage
{
    Completed, TweakFailed, TweakSkipped, TweakWarning,
    RestorePointCreated, RestorePointFailed, RestorePointSkipped,
    ApplyAborted, ApplyPartial, RevertPartial, RevertKept, RevertCompletedWithKeeps, StateMayBePartial,
    SessionStarted, SessionAdopted, SessionEnded, SessionPartial, SessionKept, SessionEndedWithKeeps,
    SessionInterrupted, ProbeCleanupFailed,
    DriftReapplied, DriftFailed, DriftKept, DriftSkipped,
}

public readonly record struct ChangeDiagnostic(ChangeMessage Message, int? ErrorCode = null);

/// <summary>
/// A terminal diagnostic outcome without operation values, snapshots or personal details. BatchId can identify an
/// attempted batch that was never persisted. RunId correlates only a session or one global undo invocation.
/// </summary>
public readonly record struct ChangeEvent(
    string? BatchId,
    BatchKind? BatchKind,
    ChangeRunKind RunKind,
    ChangeEventKind Event,
    ChangeOutcome Status,
    string? TweakId,
    ChangeDiagnostic Diagnostic,
    TimeSpan? Duration,
    string? RunId = null);
