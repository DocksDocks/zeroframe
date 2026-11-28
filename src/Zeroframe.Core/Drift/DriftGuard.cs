using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Drift;

/// <summary>Where DriftGuard runs, which decides whose per-user changes it reads.</summary>
/// <param name="InService">Zeroframe's service (LocalSystem), which reads the console user's profile under HKEY_USERS.</param>
/// <param name="UserSid">The service's console user, null while nobody is signed in at the console; or the app's own user.</param>
public sealed record DriftScope(bool InService, string? UserSid)
{
    public static DriftScope Service(string? consoleUserSid) => new(true, consoleUserSid);

    /// <summary>The elevated app or CLI, as the signed-in user: their HKCU is their own.</summary>
    public static DriftScope App(string userSid) => new(false, userSid);
}

public enum DriftRunOutcome
{
    Done,
    /// <summary>Another run holds the change lease (an apply, an undo, the pause test): this cycle is skipped.</summary>
    Busy,
    /// <summary>A game session is open: DriftGuard waits until it ends.</summary>
    SessionOpen,
    /// <summary>A game started, or the caller cancelled, between two changes: what was done stays, and the rest waits for the next run.</summary>
    Cancelled,
}

/// <param name="Findings">What was found changed back, or couldn't be checked, in the order it was looked at.</param>
/// <param name="PolicyChanged">The users whose policies were made again, whose tray tells Windows the policy changed.</param>
/// <param name="RestartExplorer">A change made again is one Explorer reads only when it starts (<see cref="ExplorerRestart.ReadAtStart"/>):
/// the app offers to restart Explorer, and the tray says to sign out. DriftGuard itself never restarts anything.</param>
public sealed record DriftRun(DriftTrigger Trigger, DriftRunOutcome Outcome, IReadOnlyList<DriftFinding> Findings, IReadOnlySet<string> PolicyChanged,
    bool RestartExplorer = false)
{
    public IEnumerable<DriftFinding> Reapplied => Findings.Where(f => f.Action == DriftAction.Reapplied);

    public IEnumerable<DriftFinding> Reported => Findings.Where(f => f.Action != DriftAction.Reapplied);
}

/// <summary>
/// DriftGuard: finds changes of the user's tweaks that something changed back (Windows Update, another tool, the user), and
/// makes again only the safe, documented machine kinds and the user's policies (the user's decisions Q4/Q5); everything else
/// is only reported. It reads the journal's changes still in effect and evaluates the exact operation journaled. A change is
/// made again with the same handler, with no new batch and no new snapshot, so a later undo still puts back what was there
/// before Zeroframe. It never installs, never makes a change the catalog no longer has as journaled, and never fights: a
/// tweak the user said to stop keeping, or one changed back again within a week of being made again, is only reported.
/// </summary>
/// <param name="gate">The service's gate, shared with the game session coordinator, which takes it from DriftGuard between two
/// changes when a game starts; null in the app.</param>
/// <param name="handlers">The handlers for a platform (the service's own, or one user's profile); the default set when null.</param>
public sealed class DriftGuard(TweakCatalog catalog, PlatformContext platform, IJournalStore journal, IDriftStore store, ChangeLease lease,
    EngineGate? gate = null, TimeProvider? time = null, Action<string>? log = null, Func<PlatformContext, HandlerSet>? handlers = null,
    IChangeLog? changeLog = null)
{
    /// <summary>A change made again that is changed back again within this time is contested (<see cref="HoldReason.Contested"/>).</summary>
    public static readonly TimeSpan ContestedWithin = TimeSpan.FromDays(7);

    /// <summary>Findings last seen longer ago than this are deleted at each run (critique L7).</summary>
    public static readonly TimeSpan KeepFindings = TimeSpan.FromDays(90);

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Func<PlatformContext, HandlerSet> _handlers = handlers ?? (p => HandlerSet.CreateDefault(p, time));

    /// <summary>Test hook: runs right before an entry's status is read again ahead of making it again.</summary>
    internal Action<string, JournalEntry>? BeforeReapply { get; set; }

    internal const string ChangedInThisVersion = "Changed in this version of Zeroframe; apply it again from the app.";
    internal const string TakesRestart = "Takes a restart of Windows; apply it again from the app.";
    internal const string ScanFix = "A scan's fix; scan again in the app to fix it.";
    internal const string OnlyShown = "Zeroframe only shows this change; Fix in the app makes it again.";
    internal const string UserPreference = "Your own setting; Fix in the app makes it again.";
    internal const string NotLinked = "Made by an older Zeroframe that didn't record whose account; open Zeroframe's app to link it.";
    internal const string NotRead = "The Default user's profile is read only when you apply a tweak.";
    internal const string Contested = "Changed back again within a week of being made again; Zeroframe stopped keeping it.";
    internal const string ExplorerAtStart = "Explorer reads it only when it starts: sign out and back in, or restart Explorer from the app, to see it.";

    public DriftRun Run(DriftTrigger trigger, DriftScope scope, CancellationToken cancellation = default)
    {
        var findings = new List<DriftFinding>();
        var policyChanged = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var restartExplorer = false;
        DriftRun Result(DriftRunOutcome outcome) => new(trigger, outcome, findings, policyChanged, restartExplorer);

        ChangeLeaseOwner owner;
        switch (lease.TryAcquire(new LeaseRequest(scope.InService ? "service" : "app", LeasePurpose.Drift, [])))
        {
            case LeaseResult.Acquired acquired:
                owner = acquired.Owner;
                break;
            case LeaseResult.SessionOpen:
                log?.Invoke("DriftGuard: a game session is open; waiting for it to end.");
                return Result(DriftRunOutcome.SessionOpen);
            default:
                log?.Invoke("DriftGuard: another change is running; skipped.");
                return Result(DriftRunOutcome.Busy);
        }

        IDisposable? held = null;
        try
        {
            var yield = cancellation;
            try
            {
                if (gate is not null)
                    held = gate.EnterYielding(cancellation, out yield);
            }
            catch (OperationCanceledException)
            {
                return Result(DriftRunOutcome.Cancelled);
            }
            var renewed = _time.GetUtcNow();
            var outcome = Check(trigger, scope, findings, policyChanged, ref restartExplorer, yield, () =>
            {
                if (_time.GetUtcNow() - renewed < ChangeLease.RenewEvery)
                    return true;
                renewed = _time.GetUtcNow();
                return owner.Renew();
            });
            if (outcome == DriftRunOutcome.Done)
                store.Prune(_time.GetUtcNow() - KeepFindings);
            return Result(outcome);
        }
        finally
        {
            try
            {
                held?.Dispose();
            }
            finally
            {
                owner.Dispose();
            }
        }
    }

    private DriftRunOutcome Check(DriftTrigger trigger, DriftScope scope, List<DriftFinding> findings, HashSet<string> policyChanged,
        ref bool restartExplorer, CancellationToken yield, Func<bool> renew)
    {
        var machine = _handlers(platform);
        HandlerSet? user = null;
        var changeLogAvailable = changeLog is not null;
        var holds = store.Holds().ToDictionary(h => h.TweakId, h => h.Reason, StringComparer.Ordinal);
        // Newest batch first; what a newer change of the same target set is what the user has now. A power setting's AC and DC
        // are targets of their own, so an older change keeps the side no newer one set.
        var seen = new HashSet<string>(StringComparer.Ordinal);
        foreach (var summary in journal.List().Where(b => b.Active > 0))
        {
            JournalBatch? batch;
            try
            {
                batch = journal.Load(summary.Id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                // A batch a newer Zeroframe wrote, with a kind this one lacks: left to that version.
                continue;
            }
            if (batch is null)
                continue;
            foreach (var entry in batch.Entries.Where(e => e.Status == EntryStatus.Applied))
            {
                if (yield.IsCancellationRequested || !renew())
                    return DriftRunOutcome.Cancelled;
                // Seen only once this run reads it: another account's newer batch of the same HKCU value is that account's,
                // and leaves this user's own older one to be read.
                var route = DriftRouting.Route(entry.Operation);
                if (Reader(scope, batch, route, machine, ref user) is not { } reader || SelectionResolver.Untaken(entry.Operation, seen) is not { } op)
                    continue;
                seen.UnionWith(SelectionResolver.Targets(op));
                if (Look(trigger, batch, entry, op, route, reader, holds) is not { } look)
                    continue;
                var (finding, set) = look;
                int? errorCode = null;
                if (finding.Action == DriftAction.Reapplied && !Reapply(batch, entry, op, set!, ref finding, out errorCode))
                    continue;
                if (finding.Action == DriftAction.Reapplied && DriftRouting.Route(entry.Operation) == DriftRoute.ReapplyUserPolicy && scope.UserSid is { } sid)
                    policyChanged.Add(sid);
                if (finding.Action == DriftAction.Reapplied && ExplorerRestart.ReadAtStart(entry.Operation))
                {
                    finding = finding with { Detail = ExplorerAtStart };
                    restartExplorer = true;
                }
                // The physical result is final even if persisting the finding or its hold subsequently fails.
                WriteChange(batch, finding, errorCode, ref changeLogAvailable);
                // Held once: a hold's since is when Zeroframe stopped keeping the tweak, not the last run that found it.
                if (finding.Action == DriftAction.Contested && holds.TryAdd(entry.TweakId, HoldReason.Contested))
                    store.Hold(entry.TweakId, HoldReason.Contested, _time.GetUtcNow());
                store.Record(finding, _time.GetUtcNow());
                findings.Add(finding);
                log?.Invoke($"DriftGuard: {entry.Description}: {finding.Action} (found {finding.Found})");
            }
        }
        return DriftRunOutcome.Done;
    }

    private void WriteChange(JournalBatch batch, DriftFinding finding, int? errorCode, ref bool available)
    {
        if (!available || changeLog is not { } sink)
            return;
        var (outcome, message) = finding.Action switch
        {
            DriftAction.Reapplied => (ChangeOutcome.Succeeded, ChangeMessage.DriftReapplied),
            DriftAction.Failed => (ChangeOutcome.Failed, ChangeMessage.DriftFailed),
            DriftAction.KeptByUser or DriftAction.Contested => (ChangeOutcome.Kept, ChangeMessage.DriftKept),
            DriftAction.Reported or DriftAction.NotChecked => (ChangeOutcome.Skipped, ChangeMessage.DriftSkipped),
            _ => throw new ArgumentOutOfRangeException(nameof(finding)),
        };
        var change = new ChangeEvent(batch.Id, batch.Kind, ChangeRunKind.DriftRestore, ChangeEventKind.Drift,
            outcome, finding.TweakId, new ChangeDiagnostic(message, errorCode), null);
        try
        {
            available = sink.TryWrite(in change) == ChangeWriteStatus.Written;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            available = false;
        }
    }

    /// <summary>
    /// Whether this run reads the batch's change, and with which handlers: null when it isn't DriftGuard's to read here
    /// (another account's per-user change, the user's preferences in the service, or a profile not loaded).
    /// </summary>
    /// <param name="Unlinked">A per-user change of a batch with no SID yet, read by the account that made it.</param>
    private (HandlerSet Set, bool Unlinked)? Reader(DriftScope scope, JournalBatch batch, DriftRoute route, HandlerSet machine, ref HandlerSet? user)
    {
        if (route is not (DriftRoute.ReapplyUserPolicy or DriftRoute.UserPreference))
            return (machine, false);
        // The service reads only the console user's profile, and only their policies: their preferences are the app's.
        if (scope.InService && route == DriftRoute.UserPreference)
            return null;
        var unlinked = false;
        if (batch.UserSid is null)
        {
            // Until the app links it to an account (SqliteJournalStore.AdoptUser), only the account that made it reads it.
            if (scope.InService || !string.Equals(batch.User, Environment.UserName, StringComparison.OrdinalIgnoreCase))
                return null;
            unlinked = true;
        }
        else if (!string.Equals(batch.UserSid, scope.UserSid, StringComparison.OrdinalIgnoreCase))
        {
            return null;
        }
        if (!scope.InService)
            return (machine, unlinked);
        var hive = new UserHiveRegistry(platform.Registry, scope.UserSid!);
        if (!hive.IsLoaded)
            return null;
        return (user ??= _handlers(platform with { Registry = hive }), unlinked);
    }

    /// <summary>
    /// What to do about one change this run reads (<see cref="Reader"/>): null when it is in place. A finding of
    /// <see cref="DriftAction.Reapplied"/> is the decision to make it again, with the handlers to make it with.
    /// </summary>
    /// <param name="op">The part of the entry's operation no newer change took (<see cref="SelectionResolver.Untaken"/>).</param>
    private (DriftFinding Finding, HandlerSet? Handlers)? Look(DriftTrigger trigger, JournalBatch batch, JournalEntry entry, Operation op,
        DriftRoute route, (HandlerSet Set, bool Unlinked) reader, Dictionary<string, HoldReason> holds)
    {
        DriftFinding Finding(DriftAction action, string found, string? detail) =>
            new(trigger, entry.TweakId, batch.Id, entry.Seq, entry.OpIndex, found, action, detail);

        if (route == DriftRoute.NotChecked)
            return (Finding(DriftAction.NotChecked, "-", NotRead), null);
        var (set, unlinked) = reader;

        if (Guardrails.Check(op) is { } blocked)
            return (Finding(DriftAction.Reported, "-", "Blocked: " + blocked), null);
        OpEvaluation evaluation;
        try
        {
            evaluation = set.For(op).Evaluate(op);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            evaluation = OpEvaluation.Unknown(e.Message);
        }
        switch (evaluation.Status)
        {
            case OpStatus.Satisfied:
                return null;
            case OpStatus.NotApplicable or OpStatus.Unknown:
                return (Finding(DriftAction.Reported, evaluation.Current, evaluation.Note ?? "Can't check it now."), null);
        }

        var found = evaluation.Current;
        if (holds.TryGetValue(entry.TweakId, out var reason))
            return reason == HoldReason.User ? (Finding(DriftAction.KeptByUser, found, null), null) : (Finding(DriftAction.Contested, found, Contested), null);
        if (route == DriftRoute.Report)
            return (Finding(DriftAction.Reported, found, OnlyShown), null);
        if (route == DriftRoute.UserPreference)
            return (Finding(DriftAction.Reported, found, UserPreference), null);
        if (unlinked)
            return (Finding(DriftAction.Reported, found, NotLinked), null);
        if (entry.TweakId.StartsWith(Scanner.FixPrefix, StringComparison.Ordinal))
            return (Finding(DriftAction.Reported, found, ScanFix), null);
        // Only what the current catalog still makes, exactly as journaled: a change this version makes differently waits for
        // the user to apply it again.
        var tweak = catalog.Find(entry.TweakId);
        if (tweak is null || entry.OpIndex >= tweak.Operations.Length
            || SelectionResolver.Key(tweak.Operations[entry.OpIndex]) != SelectionResolver.Key(entry.Operation))
            return (Finding(DriftAction.Reported, found, ChangedInThisVersion), null);
        // E.g. Memory integrity: a security setting the user may have turned off on purpose, and that needs a restart.
        if (tweak.RequiresReboot)
            return (Finding(DriftAction.Reported, found, TakesRestart), null);
        if (store.ReappliedSince(batch.Id, entry.Seq, _time.GetUtcNow() - ContestedWithin))
            return (Finding(DriftAction.Contested, found, Contested), null);
        return (Finding(DriftAction.Reapplied, found, null), set);
    }

    /// <summary>
    /// Makes the change again with the handler that made it, only the part <paramref name="op"/> no newer change took. False
    /// when it is no longer in effect: an undo since the run started took it back (critique H3), and that undo stays.
    /// </summary>
    private bool Reapply(JournalBatch batch, JournalEntry entry, Operation op, HandlerSet set, ref DriftFinding finding, out int? errorCode)
    {
        errorCode = null;
        BeforeReapply?.Invoke(batch.Id, entry);
        if (journal.Load(batch.Id)?.Entries.FirstOrDefault(e => e.Seq == entry.Seq) is not { Status: EntryStatus.Applied })
            return false;
        var handler = set.For(op);
        // Never an install, and never a recording handler, whose Apply journals what it made, unless it makes the change again
        // as journaled (the power plan, with its token): the others are all report-only kinds.
        if (op is IInstallOperation || handler is IRecordingHandler and not IReplayableHandler)
        {
            finding = finding with { Action = DriftAction.Reported, Detail = OnlyShown };
            return true;
        }
        try
        {
            if (handler is IReplayableHandler replayable)
                replayable.Replay(op, entry.Snapshot);
            else
                handler.Apply(op);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            finding = finding with { Action = DriftAction.Failed, Detail = e.Message };
            errorCode = e.HResult;
        }
        return true;
    }
}
