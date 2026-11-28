using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Sessions;

/// <param name="Restored">Changes undone.</param>
/// <param name="Errors">Changes whose undo failed: still in the journal, for a later try.</param>
/// <param name="Kept">Changes someone made since, left as they are.</param>
/// <param name="Refused">Why nothing was undone (another change is running); null when the undo ran.</param>
public sealed record LeftoverUndo(int Restored, IReadOnlyList<string> Errors, IReadOnlyList<string> Kept, string? Refused = null);

/// <summary>
/// What game sessions and the Windows Update pause test left on with nobody to undo it: Zeroframe's service died for good (M2)
/// or is being uninstalled (H2), or the test crashed. The elevated app, the CLI and the uninstall find these and undo them in
/// their own process, with the same engine.
/// </summary>
/// <param name="Sessions">Game sessions never ended. Only the service ends a live one: callers that find the service running
/// leave these to it.</param>
/// <param name="Batches">Session and pause-test batches with changes still on, newest first; a test still running
/// (<see cref="TestRunning"/>) isn't listed.</param>
public sealed record SessionLeftovers(IReadOnlyList<SessionRow> Sessions, IReadOnlyList<BatchSummary> Batches)
{
    /// <summary>The Windows service that runs game sessions; when it starts, it undoes what they left on.</summary>
    public const string ServiceName = "Zeroframe";

    public bool Any => Sessions.Count > 0 || Batches.Count > 0;

    public static SessionLeftovers Find(IJournalStore journal, ISessionStore sessions, ChangeLease lease, IBootInfo boot)
    {
        var testRunning = TestRunning(lease, boot);
        var batches = journal.ListOf(BatchKind.Session)
            .Concat(testRunning ? [] : journal.ListOf(BatchKind.Probe))
            .Where(b => b.Active > 0)
            .OrderByDescending(b => b.CreatedAt).ThenByDescending(b => b.Id, StringComparer.Ordinal)
            .ToList();
        return new SessionLeftovers(sessions.OpenSessions(), batches);
    }

    /// <summary>
    /// A pause test holds the change lease now. A lease last renewed before Windows started is a test the restart ended: it no
    /// longer runs, whatever its expiry says. Windows' start is read only while a test's lease is live.
    /// </summary>
    public static bool TestRunning(ChangeLease lease, IBootInfo boot) =>
        lease.Current() is { Purpose: LeasePurpose.Probe } held && held.ExpiresAt - ChangeLease.Expiry >= boot.LastBootUpTime;

    /// <summary>
    /// Undoes every batch found, newest first, leaving a value someone changed since as it is, then ends each session with
    /// nothing left on as <paramref name="reason"/>. Holds the change lease meanwhile; refused while another change runs.
    /// </summary>
    public LeftoverUndo UndoAll(TweakEngine engine, ISessionStore sessions, ChangeLease lease, SessionEndReason reason, TimeProvider? time = null,
        Action<string>? log = null, IChangeLog? changeLog = null)
    {
        if (lease.TryAcquire(new LeaseRequest("leftovers", LeasePurpose.Revert, [])) is not LeaseResult.Acquired { Owner: var owner })
            return new LeftoverUndo(0, [], [], LeaseHold.Busy);
        try
        {
            var restored = 0;
            var errors = new List<string>();
            var kept = new List<string>();
            Dictionary<string, SessionUndoSummary>? sessionUndo = changeLog is null ? null : new(StringComparer.Ordinal);
            var changeLogUnavailable = false;
            foreach (var summary in Batches)
            {
                if (engine.Journal.Load(summary.Id) is not { } batch)
                    continue;
                log?.Invoke($"Undoing {(batch.Kind == BatchKind.Probe ? "the Windows Update pause test" : "game session")} batch {batch.Id}");
                var result = engine.Revert(batch, new RevertOptions
                {
                    SessionUndo = true, SkipChanged = true,
                    RunKind = batch.Kind == BatchKind.Probe ? ChangeRunKind.Probe : ChangeRunKind.SessionEnd,
                    RunId = batch.SessionId,
                }, log);
                restored += result.Restored;
                errors.AddRange(result.Errors);
                kept.AddRange(result.Kept);
                if (sessionUndo is not null && batch.Kind == BatchKind.Session && batch.SessionId is { } id)
                {
                    sessionUndo.TryGetValue(id, out var undo);
                    undo.Add(result);
                    sessionUndo[id] = undo;
                }
                owner.Renew();
            }
            var now = (time ?? TimeProvider.System).GetUtcNow();
            foreach (var session in Sessions)
            {
                if (engine.Journal.ListOf(BatchKind.Session, session.Id).All(b => b.Active == 0))
                {
                    sessions.Close(session.Id, reason, now);
                    if (sessionUndo is not null)
                        WriteSession(changeLog!, ref changeLogUnavailable, session.Id, sessionUndo.GetValueOrDefault(session.Id));
                }
            }
            return new LeftoverUndo(restored, errors, kept);
        }
        finally
        {
            owner.Dispose();
        }
    }

    private static void WriteSession(IChangeLog changeLog, ref bool unavailable, string sessionId, SessionUndoSummary undo)
    {
        if (unavailable)
            return;
        var value = new ChangeEvent(null, BatchKind.Session, ChangeRunKind.SessionEnd, ChangeEventKind.SessionEnded,
            undo.Outcome, null, new ChangeDiagnostic(undo.Message), null, sessionId);
        try
        {
            unavailable = changeLog.TryWrite(in value) != ChangeWriteStatus.Written;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            unavailable = true;
        }
    }
}

/// <summary>Count-only closure diagnostics; deadline remainder stays separate from restoration completeness.</summary>
internal struct SessionUndoSummary
{
    private bool _restored;
    private bool _kept;
    private bool _partial;

    internal int NotReached { get; private set; }

    internal void Add(RevertResult result)
    {
        _restored |= result.Restored > 0;
        _kept |= result.Kept.Count > 0;
        _partial |= result.Errors.Count > 0 || result.OtherAccounts.Count > 0 || result.FailedDependents.Count > 0 || result.NotReached > 0;
        NotReached += result.NotReached;
    }

    internal readonly ChangeOutcome Outcome => _partial ? ChangeOutcome.Partial
        : _kept && !_restored ? ChangeOutcome.Kept : ChangeOutcome.Succeeded;

    internal readonly ChangeMessage Message => Outcome switch
    {
        ChangeOutcome.Partial => ChangeMessage.SessionPartial,
        ChangeOutcome.Kept => ChangeMessage.SessionKept,
        _ when _kept => ChangeMessage.SessionEndedWithKeeps,
        _ => ChangeMessage.SessionEnded,
    };
}
