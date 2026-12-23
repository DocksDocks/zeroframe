using System.Security;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text.Json;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Engine;

public enum TweakState { Applied, NotApplied, Partial, NotApplicable, Unknown }

public sealed record OpReport(int Index, Operation Operation, string Description, OpEvaluation Evaluation)
{
    /// <summary>A change for accounts created later (<see cref="NewUsers.Replay"/>), listed after the tweak's own.</summary>
    public bool ForNewAccounts { get; init; }
}

public sealed record TweakReport(Tweak Tweak, TweakState State, IReadOnlyList<OpReport> Ops, string? Reason = null)
{
    public IEnumerable<OpReport> Pending => Ops.Where(o => o.Evaluation.Status == OpStatus.Pending);

    public bool HasWork => State is TweakState.NotApplied or TweakState.Partial;

    /// <summary>
    /// Why the changes for accounts created later can't be made, e.g. "Another program has the Default user's profile open";
    /// null when they can or weren't asked for. They are left out of <see cref="Ops"/> then, so the state is the tweak's own.
    /// </summary>
    public string? NewAccountsProblem { get; init; }

    /// <summary>
    /// Applying it takes a restart of Windows: it changes the signed-in account or the PC, not only the Default user's
    /// profile, which Windows reads when it creates an account.
    /// </summary>
    public bool NeedsRestart => HasWork && Tweak.RequiresReboot && Pending.Any(o => !o.ForNewAccounts);

    /// <summary>Why the state is unknown or doesn't apply, e.g. "Needs admin to read"; null for the other states.</summary>
    public string? StateReason => Reason ?? State switch
    {
        TweakState.Unknown => Ops.FirstOrDefault(o => o.Evaluation.Status == OpStatus.Unknown)?.Evaluation.Note,
        TweakState.NotApplicable => Ops.FirstOrDefault(o => o.Evaluation.Status == OpStatus.NotApplicable)?.Evaluation.Note,
        _ => null,
    };
}

public sealed record ApplyOptions
{
    public bool CreateRestorePoint { get; init; } = true;
    /// <summary>Stop before changing anything when the restore point can't be created.</summary>
    public bool RequireRestorePoint { get; init; } = true;
    /// <summary>The batch id, so a caller can name the run before it starts (see <see cref="TweakEngine.NewBatchId"/>); a new one when null.</summary>
    public string? BatchId { get; init; }
    /// <summary>Saved with the batch: what the run added to the saved selection, which undoing the whole batch takes back.</summary>
    public SelectionEdit? Selection { get; init; }
    /// <summary>Receives each step on the applying thread, as it happens.</summary>
    public IProgress<ApplyStep>? Progress { get; init; }
    /// <summary>
    /// Also make user tweaks' registry changes for accounts created later: in the Default user's profile, or from its RunOnce
    /// key at their first sign-in (<see cref="Engine.NewUsers.Replay"/>).
    /// </summary>
    public bool NewUsers { get; init; }
    /// <summary>
    /// The run may download and install software (<see cref="IInstallOperation"/>): only after an interactive confirmation
    /// that listed the installs. Zeroframe's service and DriftGuard never set it, and without it those tweaks are skipped.
    /// </summary>
    public bool AllowInstalls { get; init; }
    /// <summary>Who makes the batch, and so who undoes it: History and undo everything list only <see cref="BatchKind.Tweaks"/>.</summary>
    public BatchKind Kind { get; init; } = BatchKind.Tweaks;
    /// <summary>The game session a <see cref="BatchKind.Session"/> batch belongs to: required for that kind, refused for the others.</summary>
    public string? SessionId { get; init; }
    /// <summary>The SID of the account whose profile the per-user changes go to; this process's account when null.</summary>
    public string? UserSid { get; init; }
    /// <summary>The confirmed caller workflow, retained in diagnostics without changing batch ownership.</summary>
    public ChangeRunKind RunKind { get; init; } = ChangeRunKind.Apply;
}

public sealed record RevertOptions
{
    /// <summary>These tweaks' changes and their same-batch dependents for Tweaks batches; every change when null.</summary>
    public IReadOnlySet<string>? TweakIds { get; init; }
    /// <summary>
    /// Undo a game session's or the Windows Update pause test's batch: only Zeroframe's service, the test itself and the
    /// cleanup of what they left pass it. Without it, such a batch is refused.
    /// </summary>
    public bool SessionUndo { get; init; }
    /// <summary>
    /// Leave a change someone made since as it is: a game session's undo puts back only what is still its own, so a service
    /// the user started or a plan they picked during the game stays. Such a change counts as undone, with a note, in
    /// <see cref="RevertResult.Kept"/>.
    /// </summary>
    public bool SkipChanged { get; init; }
    /// <summary>
    /// Stop undoing at this time (a shutdown gives only seconds): the changes not reached stay as they are, still to undo,
    /// counted in <see cref="RevertResult.NotReached"/>.
    /// </summary>
    public DateTimeOffset? Deadline { get; init; }
    public ChangeRunKind RunKind { get; init; } = ChangeRunKind.Revert;
    /// <summary>An existing session id or one global undo invocation's correlation; not a replacement batch id.</summary>
    public string? RunId { get; init; }
}

public enum TweakStepStatus { Running, Done, Failed, Skipped }

/// <summary>Progress of an apply run.</summary>
public abstract record ApplyStep(string BatchId);

/// <summary>A restore point is being made; the tweaks follow once it exists.</summary>
public sealed record RestorePointStep(string BatchId) : ApplyStep(BatchId);

/// <param name="Index">Position among all the tweaks passed to Apply, including those with nothing to do.</param>
/// <param name="Message">Why the tweak was skipped or failed, or what it didn't make for new accounts; null otherwise.</param>
/// <param name="Changed">For a finished tweak, its changes in effect; for a failed one, those its rollback couldn't undo.</param>
public sealed record TweakStep(string BatchId, int Index, int Total, string TweakId, TweakStepStatus Status, string? Message, int Changed = 0)
    : ApplyStep(BatchId)
{
    /// <summary>The finished tweak's changes take effect after a restart (<see cref="TweakApplyResult.RebootNeeded"/>).</summary>
    public bool RebootNeeded { get; init; }

    /// <summary>
    /// For a skipped tweak, its state when the run skipped it: Applied for a tweak that was already in place. Null for the
    /// other steps.
    /// </summary>
    public TweakState? State { get; init; }
}

/// <param name="Changed">Changes in effect; for a failed tweak, the ones its rollback couldn't undo or left in place on purpose.</param>
public sealed record TweakApplyResult(string TweakId, int Changed, string? Error)
{
    /// <summary>
    /// Changes of a failed tweak its rollback left in place on purpose, each "{description}: {why}"
    /// (<see cref="RestoreOutcome.Kept"/>): counted in <see cref="Changed"/>, but nothing is left to undo of them.
    /// </summary>
    public IReadOnlyList<string> Kept { get; init; } = [];

    /// <summary>What wasn't made for accounts created later, and why, as a sentence; the tweak's own changes are made.</summary>
    public string? Warning { get; init; }

    /// <summary>
    /// It made changes of its own that take effect after a restart. Never for its copies for new accounts alone: Windows reads
    /// the Default user's profile when it creates an account, not when it starts.
    /// </summary>
    public bool RebootNeeded { get; init; }

    /// <summary>
    /// Why it was left alone (<see cref="OperationSkippedException"/>); nothing was changed. A change journaled before it
    /// found it can't be made stays in the journal, rolled back.
    /// </summary>
    public string? Skipped { get; init; }
}

public sealed record ApplyResult(string? BatchId, IReadOnlyList<TweakApplyResult> Tweaks, string? RestorePointError, bool RebootNeeded)
{
    public bool Aborted => BatchId is null && RestorePointError is not null;

    /// <summary>The run changed settings Explorer reads only when it starts, and Windows needs no restart (<see cref="ExplorerRestart.Needed"/>).</summary>
    public bool RestartExplorer { get; init; }

    /// <summary>
    /// Tweaks a driver this run installed or took back may have reset (<see cref="AllowedDriver.Recheck"/>): in effect from
    /// before, now with changes to make again, and not checked again by this run after the driver changed.
    /// </summary>
    public IReadOnlyList<string> Recheck { get; init; } = [];
}

/// <param name="Restored">Changes undone; those undo kept on purpose aren't counted.</param>
public sealed record RevertResult(int Restored, IReadOnlyList<string> Errors)
{
    /// <summary>The undo put back settings Explorer reads only when it starts (<see cref="ExplorerRestart.ReadAtStart"/>).</summary>
    public bool RestartExplorer { get; init; }

    /// <summary>Changes undo left in place on purpose, each "{description}: {why}" (<see cref="RestoreOutcome.Kept"/>).</summary>
    public IReadOnlyList<string> Kept { get; init; } = [];

    /// <summary>Undoing a change takes a restart of Windows to finish.</summary>
    public bool RebootNeeded { get; init; }

    /// <summary>Changes left to undo because <see cref="RevertOptions.Deadline"/> came first; they stay in the journal.</summary>
    public int NotReached { get; init; }

    /// <summary>
    /// Changes left for another account to undo, still in effect and as they were in the journal: another account's own
    /// settings, or an app that would come back for the wrong one (<see cref="TweakEngine.Revert(JournalBatch, RevertOptions, Action{string}?)"/>).
    /// Not in <see cref="Errors"/>: undoing again from here can't help.
    /// </summary>
    public IReadOnlyList<OtherAccountChange> OtherAccounts { get; init; } = [];

    /// <summary>Tweaks still in effect because a newer batch may touch a setting their undo would change.</summary>
    public IReadOnlyList<string> BlockedByNewerBatches { get; init; } = [];

    /// <summary>Auto-added same-batch dependents with no selected changes left to undo, including changes kept on purpose.</summary>
    public IReadOnlyList<string> SucceededDependents { get; init; } = [];

    /// <summary>Auto-added same-batch dependents still needing undo after failures, account skips, session holds or a deadline.</summary>
    public IReadOnlyList<string> FailedDependents { get; init; } = [];
}

/// <summary>A change this undo leaves for another account (<see cref="RevertResult.OtherAccounts"/>).</summary>
/// <param name="Why">Whose it is, and where to undo it.</param>
public sealed record OtherAccountChange(string TweakId, string Description, string Why)
{
    /// <summary>"description: why", as <see cref="RevertResult.Errors"/> words its lines.</summary>
    public string Text => $"{Description}: {Why}";
}

public sealed partial class TweakEngine
{
    private readonly PlatformContext _platform;
    private readonly IJournalStore _journal;
    private readonly HandlerSet _handlers;
    private readonly TimeProvider _time;
    private readonly TweakCatalog? _catalog;
    private readonly IChangeLog? _changeLog;

    public TweakEngine(PlatformContext platform, IJournalStore journal, HandlerSet? handlers = null, TimeProvider? time = null,
        TweakCatalog? catalog = null, IChangeLog? changeLog = null)
    {
        _platform = platform;
        _journal = journal;
        _time = time ?? TimeProvider.System;
        _handlers = handlers ?? HandlerSet.CreateDefault(platform, _time);
        _catalog = catalog;
        _changeLog = changeLog;
    }

    private TweakCatalog Catalog => _catalog ?? TweakCatalog.LoadEmbedded();

    public IJournalStore Journal => _journal;

    /// <summary>
    /// Set when this process runs as another account than the signed-in user's (<see cref="Engine.OtherAccount"/>): user tweaks
    /// are skipped, each with its <see cref="OtherAccount.Message"/>, and so is the undo of an app's removal.
    /// </summary>
    public OtherAccount? OtherAccount { get; init; }

    /// <summary>
    /// The SID of the account whose profile this engine's per-user changes go to, and whose batches' per-user changes its undo
    /// puts back; this process's account when null. Tests name another.
    /// </summary>
    public string? ProfileSid { get; init; }

    /// <summary>
    /// The folder of the batch's registry backup (<see cref="RegistryBackup"/>) while it is in effect; null when it has none,
    /// as a game session's and the pause test's batches don't, or its file isn't there.
    /// </summary>
    public string? BackupFolder(string batchId) => _platform.Backups.Find(batchId, RegistryBackup.FileName);

    public string Describe(Operation op) => _handlers.For(op).Describe(op);

    public TweakReport Evaluate(Tweak tweak) => Evaluate(tweak, newUsers: false);

    /// <summary>
    /// Whether a run as <paramref name="otherAccount"/> (null: as the signed-in user) makes the tweak's changes on a PC with
    /// these facts when it has work: <see cref="Evaluate(Tweak, bool)"/> finds it applies, and Apply doesn't leave it out as the
    /// signed-in user's own settings (<see cref="Engine.OtherAccount.LeavesOut(Tweak)"/>). An app package also depends on what
    /// is installed, which only Evaluate reads.
    /// </summary>
    public static bool Makes(Tweak tweak, IReadOnlySet<string> facts, OtherAccount? otherAccount) =>
        AppliesTo(tweak, facts) && !(otherAccount is not null && Engine.OtherAccount.LeavesOut(tweak));

    private static bool AppliesTo(Tweak tweak, IReadOnlySet<string> facts) => Facts.Holds(tweak.AppliesWhen, facts);

    /// <param name="newUsers">Also the changes for accounts created later, after the tweak's own (<see cref="NewUsers.Replay"/>).</param>
    public TweakReport Evaluate(Tweak tweak, bool newUsers) =>
        EvaluateCore(tweak, newUsers, holdDefaultUser: true, cachedPowerPlans: null);

    /// <summary>
    /// Evaluates a batch of tweaks while holding the Default user hive once and reading active power-plan journal tokens
    /// at most once across the whole batch.
    /// </summary>
    public IReadOnlyList<TweakReport> EvaluateAll(IEnumerable<Tweak> tweaks, bool newUsers = false)
    {
        using var hold = _platform.Registry.Hold(RegHive.DefaultUser);
        var powerPlans = new Lazy<PowerPlanJournalTokens?>(LoadPowerPlanTokens);
        var reports = tweaks is ICollection<Tweak> collection ? new List<TweakReport>(collection.Count) : new List<TweakReport>();
        foreach (var tweak in tweaks)
            reports.Add(EvaluateCore(tweak, newUsers, holdDefaultUser: false, cachedPowerPlans: powerPlans));
        return reports;
    }

    private TweakReport EvaluateCore(Tweak tweak, bool newUsers, bool holdDefaultUser,
        Lazy<PowerPlanJournalTokens?>? cachedPowerPlans)
    {
        if (!AppliesTo(tweak, _platform.Facts))
            return new TweakReport(tweak, TweakState.NotApplicable, [], "Doesn't apply to this PC");
        if (AppPackages.Package(tweak.Id) is { } package && Locked(package) is { } locked)
            return new TweakReport(tweak, TweakState.NotApplicable, [], locked);

        using var hold = holdDefaultUser ? _platform.Registry.Hold(RegHive.DefaultUser) : null;
        var ops = tweak.Operations.Select((op, i) => Report(i, op)).ToList();
        for (var i = 0; i < ops.Count; i++)
        {
            if (ops[i] is { Operation: PowerPlanOp plan, Evaluation.Status: OpStatus.Satisfied } && !InJournal(plan, cachedPowerPlans))
                ops[i] = ops[i] with { Evaluation = ops[i].Evaluation with { Note = MadeElsewhere } };
        }
        string? problem = null;
        if (newUsers)
        {
            // An extra the tweak's own changes never wait for: when the Default user's profile can't be read, none is
            // listed, and the problem says why.
            try
            {
                var copies = NewUsers.Replay(tweak, _platform.Registry).Select((op, i) => Report(ops.Count + i, op) with { ForNewAccounts = true }).ToList();
                if (copies.FirstOrDefault(c => c.Evaluation.Status == OpStatus.Unknown) is { } unread)
                    problem = unread.Evaluation.Note ?? "Can't read the Default user's profile";
                else
                    ops.AddRange(copies);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // A command for the first sign-in starts from a value read there.
                problem = WhyUnread(e);
            }
        }
        return new TweakReport(tweak, Derive(ops), ops) { NewAccountsProblem = problem };
    }

    private OpReport Report(int index, Operation op) => new(index, op, _handlers.For(op).Describe(op), SafeEvaluate(op));

    /// <summary>
    /// The note on a Zeroframe power plan that no change in the journal made, by a journal lost since say: no undo deletes it
    /// (<see cref="Handlers.PowerPlanHandler"/>).
    /// </summary>
    public const string MadeElsewhere = "Made outside Zeroframe's history, so undo leaves it.";

    private readonly record struct PowerPlanJournalTokens(
        HashSet<(Guid Scheme, string? Token)> Tokens,
        HashSet<Guid> UnreadableSchemes);

    /// <summary>
    /// A change in effect made the Zeroframe plan there now: the token in its description is one the journal holds. A plan from
    /// before tokens has none, like its changes. True when the journal or the description can't be read.
    /// </summary>
    private bool InJournal(PowerPlanOp plan, Lazy<PowerPlanJournalTokens?>? cachedPowerPlans = null)
    {
        if (!_journal.CanRead)
            return true;
        try
        {
            var token = Handlers.PowerSchemes.TokenOf(_platform.Power.ReadDescription(plan.Scheme));
            var loaded = cachedPowerPlans is not null ? cachedPowerPlans.Value : LoadPowerPlanTokens();
            return loaded is null
                || loaded.Value.UnreadableSchemes.Contains(plan.Scheme)
                || loaded.Value.Tokens.Contains((plan.Scheme, token));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return true;
        }
    }

    private PowerPlanJournalTokens? LoadPowerPlanTokens()
    {
        if (!_journal.CanRead)
            return null;
        try
        {
            var tokens = new HashSet<(Guid Scheme, string? Token)>();
            var unreadable = new HashSet<Guid>();
            foreach (var entry in _journal.InEffect().SelectMany(t => t.Entries))
            {
                if (entry.Operation is not PowerPlanOp made)
                    continue;
                try
                {
                    tokens.Add((made.Scheme, entry.Snapshot.Deserialize<Handlers.PowerPlanSnapshot>(ZeroframeJson.Options)?.Token));
                }
                catch (JsonException)
                {
                    unreadable.Add(made.Scheme);
                }
            }
            return new PowerPlanJournalTokens(tokens, unreadable);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    /// <summary>
    /// Why an app package the catalog doesn't have stays, wherever its id came from: a framework, part of Windows or kept.
    /// Null when it may go, and when it can't be read, which its operation then reports.
    /// </summary>
    private string? Locked(string package)
    {
        try
        {
            return _platform.Appx.GetInstalled(package).Select(AppPackages.Lock).FirstOrDefault(reason => reason is not null);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    private OpEvaluation SafeEvaluate(Operation op)
    {
        if (Guardrails.Check(op) is { } reason)
            return OpEvaluation.NotApplicable("Blocked: " + reason);
        try
        {
            return _handlers.For(op).Evaluate(op);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return OpEvaluation.Unknown(WhyUnread(e));
        }
    }

    /// <summary>Why reading failed, as a report says it.</summary>
    private string WhyUnread(Exception e) => e switch
    {
        // Elevated, but policy took the privilege from this account (Local Security Policy's user rights).
        PrivilegeNotHeldException p when _platform.IsElevated =>
            $"This account doesn't hold {p.PrivilegeName}, which an administrator grants in Local Security Policy",
        UnauthorizedAccessException or SecurityException => "Needs admin to read",
        _ => e.Message,
    };

    internal static TweakState Derive(IReadOnlyList<OpReport> ops)
    {
        var relevant = ops.Where(o => o.Evaluation.Status != OpStatus.NotApplicable).ToList();
        if (relevant.Count == 0)
            return TweakState.NotApplicable;
        if (relevant.Any(o => o.Evaluation.Status == OpStatus.Unknown))
            return TweakState.Unknown;
        if (relevant.All(o => o.Evaluation.Status == OpStatus.Satisfied))
            return TweakState.Applied;
        return relevant.All(o => o.Evaluation.Status == OpStatus.Pending) ? TweakState.NotApplied : TweakState.Partial;
    }

    /// <summary>
    /// Applies every pending operation of the given tweaks as one journaled batch. A tweak that
    /// fails partway is rolled back on its own; the others still apply.
    /// </summary>
    public ApplyResult Apply(IReadOnlyList<Tweak> tweaks, ApplyOptions options, Action<string>? log = null)
    {
        var batchId = options.BatchId ?? NewBatchId();
        if (!BatchIdFormat().IsMatch(batchId))
            throw new ArgumentException($"\"{batchId}\" isn't a batch id.", nameof(options));
        if ((options.Kind == BatchKind.Session) != (options.SessionId is not null))
            throw new ArgumentException(options.Kind == BatchKind.Session ? "A game session's batch needs its session id." : "Only a game session's batch has a session id.",
                nameof(options));
        var hasWork = false;
        var anyTweakFailed = false;
        var changeLogUnavailable = false;
        long? applyStarted = null;
        void Emit(ChangeEventKind kind, ChangeOutcome outcome, ChangeMessage message, long? started, string? tweakId = null, int? errorCode = null) =>
            WriteChange(ref changeLogUnavailable, batchId, options.Kind, options.RunKind, options.SessionId,
                kind, outcome, message, started, tweakId, errorCode);
        try
        {
            ApplyResult applied;
            // The Default user's profile, once loaded, stays loaded for the whole run.
            using (_platform.Registry.Hold(RegHive.DefaultUser))
            {
                var reports = EvaluateAll(tweaks, options.NewUsers).ToList();
                void Report(int index, TweakStepStatus status, string? message, int changed = 0, bool rebootNeeded = false) =>
                    options.Progress?.Report(new TweakStep(batchId, index, reports.Count, reports[index].Tweak.Id, status, message, changed)
                    {
                        RebootNeeded = rebootNeeded,
                        State = status == TweakStepStatus.Skipped ? reports[index].State : null,
                    });

                // What an open game session holds stays as the session set it until the game closes: its undo would otherwise put
                // the old value back over the user's change. Only the user's own runs wait; a session's batches are the holder.
                var claims = options.Kind == BatchKind.Tweaks ? _journal.SessionClaims() : NoClaims;
                // Why a tweak is left alone, whatever it has to do: a game session holds it, or it would change another account's profile.
                string? LeftAlone(TweakReport report) =>
                    Held(report, claims) ? SessionHolds
                    : OtherAccount is { } other && Engine.OtherAccount.LeavesOut(report) ? (report.Ops.Any(o => o.ForNewAccounts) ? other.WithNewAccounts : other.Message)
                    : null;
                var todo = reports.Where(r => r.HasWork && LeftAlone(r) is null).ToList();
                if (todo.Count == 0)
                {
                    var held = new List<TweakApplyResult>();
                    for (var i = 0; i < reports.Count; i++)
                    {
                        var alone = LeftAlone(reports[i]);
                        if (alone is not null)
                            held.Add(new TweakApplyResult(reports[i].Tweak.Id, 0, null) { Skipped = alone });
                        Report(i, TweakStepStatus.Skipped, alone ?? SkipReason(reports[i]));
                    }
                    return new ApplyResult(null, held, null, false);
                }

                // Read-only evaluation and the no-work progress above must never start diagnostic I/O.
                hasWork = true;
                applyStarted = ChangeTimestamp(ref changeLogUnavailable);
                var batch = new JournalBatch
                {
                    Id = batchId,
                    CreatedAt = _time.GetUtcNow(),
                    Machine = Environment.MachineName,
                    User = Environment.UserName,
                    Selection = options.Selection,
                    Kind = options.Kind,
                    SessionId = options.SessionId,
                    UserSid = options.UserSid ?? ProfileSid ?? CurrentUserSid(),
                };

                string? restorePointError = null;
                var restorePointStarted = ChangeTimestamp(ref changeLogUnavailable);
                if (options.CreateRestorePoint)
                {
                    log?.Invoke("Creating a restore point...");
                    options.Progress?.Report(new RestorePointStep(batchId));
                    try
                    {
                        _platform.RestorePoints.Create($"Zeroframe {batch.Id}");
                        batch.RestorePoint = $"Zeroframe {batch.Id}";
                    }
                    catch (Exception e) when (e is not OutOfMemoryException)
                    {
                        restorePointError = e.Message;
                        Emit(ChangeEventKind.RestorePoint, ChangeOutcome.Failed, ChangeMessage.RestorePointFailed, restorePointStarted, errorCode: e.HResult);
                        if (options.RequireRestorePoint)
                        {
                            Emit(ChangeEventKind.Apply, ChangeOutcome.Aborted, ChangeMessage.ApplyAborted, applyStarted);
                            return new ApplyResult(null, [], restorePointError, false);
                        }
                    }
                    if (restorePointError is null)
                        Emit(ChangeEventKind.RestorePoint, ChangeOutcome.Succeeded, ChangeMessage.RestorePointCreated, restorePointStarted);
                }
                else
                {
                    Emit(ChangeEventKind.RestorePoint, ChangeOutcome.Skipped, ChangeMessage.RestorePointSkipped, restorePointStarted);
                }

                _journal.CreateBatch(batch);
                // After the restore point and before the first change, what the run's registry changes replace, read now and
                // kept in memory: the file is written once the run is over (WriteBackup), so no file exists while it runs. Only
                // the user's own runs: a game session's batch and the pause test's run unattended and undo themselves
                // (RegistryBackup). Only elevated, so never in a folder a standard user can write.
                var backup = options.Kind == BatchKind.Tweaks && _platform.IsElevated ? ReadBackup(todo, log) : null;
                // What each change of the run wrote in the registry, and what its rollback took back: what the backup holds.
                var writes = new Dictionary<JournalEntry, RegistryWrites>();
                var results = new List<TweakApplyResult>();
                var failed = new HashSet<string>(StringComparer.Ordinal);
                // Once a driver changed, what was read before it may be stale: a new driver brings its own settings.
                var driverChanged = false;
                var recheck = new List<string>();
                var checkedAgain = new HashSet<string>(StringComparer.Ordinal);
                for (var i = 0; i < reports.Count; i++)
                {
                    var tweakStarted = ChangeTimestamp(ref changeLogUnavailable);
                    if (driverChanged)
                    {
                        reports[i] = Evaluate(reports[i].Tweak, options.NewUsers);
                        checkedAgain.Add(reports[i].Tweak.Id);
                    }
                    var report = reports[i];
                    if (LeftAlone(report) is { } alone)
                    {
                        failed.Add(report.Tweak.Id);
                        results.Add(new TweakApplyResult(report.Tweak.Id, 0, null) { Skipped = alone });
                        Emit(ChangeEventKind.Tweak, ChangeOutcome.Skipped, ChangeMessage.TweakSkipped, tweakStarted, report.Tweak.Id);
                        Report(i, TweakStepStatus.Skipped, alone);
                        continue;
                    }
                    if (!report.HasWork)
                    {
                        Emit(ChangeEventKind.Tweak, ChangeOutcome.Skipped, ChangeMessage.TweakSkipped, tweakStarted, report.Tweak.Id);
                        Report(i, TweakStepStatus.Skipped, SkipReason(report));
                        continue;
                    }
                    // Selections list dependencies first, so a failed one is known before the tweaks that need it.
                    if (report.Tweak.DependsOn.FirstOrDefault(failed.Contains) is { } dependency)
                    {
                        var why = results.Any(r => r.TweakId == dependency && r.Skipped is not null) ? "was skipped" : "failed";
                        var skipped = new TweakApplyResult(report.Tweak.Id, 0, $"Skipped because {dependency} {why}.");
                        failed.Add(report.Tweak.Id);
                        results.Add(skipped);
                        anyTweakFailed = true;
                        Emit(ChangeEventKind.Tweak, ChangeOutcome.Skipped, ChangeMessage.TweakSkipped, tweakStarted, report.Tweak.Id);
                        Report(i, TweakStepStatus.Skipped, skipped.Error);
                        continue;
                    }
                    log?.Invoke($"{report.Tweak.Id}: {report.Tweak.Title}");
                    Report(i, TweakStepStatus.Running, null);
                    var journaled = batch.Entries.Count;
                    var result = ApplyTweak(report, batch, options, writes, log, out var errorCode);
                    results.Add(result);
                    // Journaled, so the driver may have changed, even if it was taken back; not when it was skipped, which left the
                    // device on its driver.
                    if (result.Skipped is null && batch.Entries.Count > journaled && report.Tweak.Operations.Any(o => o is IInstallOperation))
                    {
                        driverChanged = true;
                        recheck.AddRange(report.Tweak.Operations.OfType<DriverUpdateOp>()
                            .Select(d => DriverUpdates.Find(d.Driver)).OfType<AllowedDriver>().SelectMany(d => d.Recheck));
                    }
                    // Left alone for now, so the tweaks that need it aren't made either.
                    if (result.Skipped is { } reason)
                    {
                        failed.Add(report.Tweak.Id);
                        Emit(ChangeEventKind.Tweak, ChangeOutcome.Skipped, ChangeMessage.TweakSkipped, tweakStarted, report.Tweak.Id);
                        Report(i, TweakStepStatus.Skipped, reason);
                        continue;
                    }
                    if (result.Error is not null)
                    {
                        failed.Add(report.Tweak.Id);
                        anyTweakFailed = true;
                    }
                    // ApplyTweak has finished its rollback and journal writes before a terminal diagnostic is emitted.
                    Emit(ChangeEventKind.Tweak, result.Error is null ? ChangeOutcome.Succeeded : ChangeOutcome.Failed,
                        result.Error is not null ? ChangeMessage.TweakFailed : result.Warning is not null ? ChangeMessage.TweakWarning : ChangeMessage.Completed,
                        tweakStarted, report.Tweak.Id, errorCode);
                    // A failed tweak's step counts what is left to undo; what its rollback kept on purpose, it names.
                    Report(i, result.Error is null ? TweakStepStatus.Done : TweakStepStatus.Failed,
                        result.Kept.Count > 0 ? $"{result.Error} {string.Join(" ", result.Kept.Select(k => $"Kept: {Sentence(k)}"))}" : result.Error ?? result.Warning,
                        result.Changed - result.Kept.Count, result.RebootNeeded);
                }

                if (backup is not null)
                    WriteBackup(batch, backup, writes, log);

                var rebootNeeded = results.Any(r => r.RebootNeeded);
                applied = new ApplyResult(batch.Id, results, restorePointError, rebootNeeded)
                {
                    RestartExplorer = ExplorerRestart.Needed(batch.Entries.Where(e => e.Status == EntryStatus.Applied).Select(e => e.Operation), rebootNeeded),
                    Recheck = Reset([.. recheck.Distinct(StringComparer.Ordinal).Where(id => !checkedAgain.Contains(id))]),
                };
            }
            Emit(ChangeEventKind.Apply, anyTweakFailed ? ChangeOutcome.Partial : ChangeOutcome.Succeeded,
                anyTweakFailed ? ChangeMessage.ApplyPartial : ChangeMessage.Completed, applyStarted);
            return applied;
        }
        catch (Exception exception) when (hasWork && OrdinaryChangeLogFailure(exception))
        {
            Emit(ChangeEventKind.EngineException, ChangeOutcome.Failed, ChangeMessage.StateMayBePartial, applyStarted, errorCode: exception.HResult);
            throw;
        }
    }

    /// <summary>
    /// Of these tweaks, those with a change in effect that has to be made again: a driver change reset it. They aren't
    /// applied again here, since the run didn't select them, or made them before the driver changed.
    /// </summary>
    private IReadOnlyList<string> Reset(IReadOnlyList<string> ids)
    {
        if (ids.Count == 0)
            return [];
        var undone = _journal.InEffect()
            .Where(a => ids.Contains(a.TweakId) && a.Entries.Any(e => SafeEvaluate(e.Operation).Status == OpStatus.Pending))
            .Select(a => a.TweakId)
            .ToHashSet(StringComparer.Ordinal);
        return [.. ids.Where(undone.Contains)];
    }

    /// <summary>Why a tweak with nothing to do is left alone, as one sentence, and what it can't make for new accounts.</summary>
    private static string SkipReason(TweakReport report) => report.State switch
    {
        TweakState.Applied => "Already in place.",
        TweakState.Unknown => $"Can't check: {Sentence(report.StateReason ?? "no reason given")}",
        _ => Sentence(report.StateReason ?? "Doesn't apply to this PC"),
    } + (NotForNewAccounts(report.NewAccountsProblem) is { } warning ? " " + warning : "");

    private static string Sentence(string text) => text.EndsWith('.') ? text : text + ".";

    private const string InstallsNeedConfirming = "Installs run only when you apply from Zeroframe's app or the CLI and confirm them.";

    internal const string SessionHolds = "Close the game first: a game session is using this.";

    private const string SessionUndoneByService = "A game session's changes are undone by Zeroframe's service when the game closes.";

    private const string ProbeUndoneByItself = "The Windows Update pause test undoes its own change when it ends.";

    private static readonly IReadOnlySet<string> NoClaims = new HashSet<string>(StringComparer.Ordinal);

    /// <summary>
    /// A game session holds one of the tweak's changes: one it would make or has in effect, since the session's undo would
    /// put the old value back over it. A change that doesn't apply to this PC holds nothing.
    /// </summary>
    private static bool Held(TweakReport report, IReadOnlySet<string> claims) =>
        claims.Count > 0 && report.Ops.Any(o => o.Evaluation.Status != OpStatus.NotApplicable && claims.Overlaps(SessionResources.Keys(o.Operation)));

    private static string? NotForNewAccounts(string? problem) => problem is null ? null : $"Not made for new accounts: {Sentence(problem)}";

    /// <summary>
    /// Makes the report's pending changes: the tweak's own, rolled back together when one fails, then those for accounts
    /// created later. Those are an extra: when one fails, only they are rolled back, and the result warns.
    /// </summary>
    private TweakApplyResult ApplyTweak(TweakReport report, JournalBatch batch, ApplyOptions options, Dictionary<JournalEntry, RegistryWrites> writes,
        Action<string>? log, out int? errorCode)
    {
        var firstEntry = batch.Entries.Count;
        var (failure, restart) = ApplyOps(report.Tweak, report.Ops.Where(o => !o.ForNewAccounts), batch, options, writes, log);
        errorCode = failure?.HResult;
        // A skip only while nothing was made: before anything was journaled, or by the tweak's first change, which found
        // once journaled that it can't be made. Once a change is made, stopping is a failure that rolls it back.
        if (failure is OperationSkippedException && batch.Entries.Count == firstEntry)
        {
            log?.Invoke($"  Skipped: {failure.Message}");
            return new TweakApplyResult(report.Tweak.Id, 0, null) { Skipped = failure.Message };
        }
        if (failure is not null)
        {
            var unmade = failure is OperationSkippedException && batch.Entries.Count == firstEntry + 1 && batch.Entries[firstEntry].Status == EntryStatus.Pending;
            if (!unmade)
                log?.Invoke($"  Failed: {failure.Message}. Undoing this tweak.");
            var (left, kept, rollbackRestart) = RollBack(batch, firstEntry, writes);
            if (unmade && left == 0)
            {
                log?.Invoke($"  Skipped: {failure.Message}");
                return new TweakApplyResult(report.Tweak.Id, 0, null) { Skipped = failure.Message, RebootNeeded = rollbackRestart };
            }
            return new TweakApplyResult(report.Tweak.Id, left, failure.Message) { Kept = kept, RebootNeeded = rollbackRestart };
        }

        var problem = report.NewAccountsProblem;
        var firstCopy = batch.Entries.Count;
        if (ApplyOps(report.Tweak, report.Ops.Where(o => o.ForNewAccounts), batch, options, writes, log).Failure is { } copyFailure)
        {
            log?.Invoke($"  {NotForNewAccounts(copyFailure.Message)} Undoing those changes.");
            RollBack(batch, firstCopy, writes);
            problem = copyFailure.Message;
            errorCode = copyFailure.HResult;
        }
        return new TweakApplyResult(report.Tweak.Id, batch.Entries.Skip(firstEntry).Count(e => e.NeedsUndo), null)
        {
            Warning = NotForNewAccounts(problem),
            // The entries before the copies' are the tweak's own changes; a recording handler may report a restart for one.
            RebootNeeded = (report.Tweak.RequiresReboot && firstCopy > firstEntry) || restart,
        };
    }

    /// <summary>
    /// Makes each pending change, journaled before it is made: before its Apply, or, for an operation that asks for it, in the
    /// handler's writing session before the write (<see cref="IJournalsInWritingSession"/>).
    /// </summary>
    /// <param name="writes">Receives each change's registry writes (<see cref="RegistryWrites"/>), for the registry backup.</param>
    /// <returns>
    /// The error that stopped it, saved on the change it stopped, or null when every change was made; and whether a change
    /// made reported that it takes a restart (<see cref="AppliedChange.RestartNeeded"/>).
    /// </returns>
    private (Exception? Failure, bool RestartNeeded) ApplyOps(Tweak tweak, IEnumerable<OpReport> ops, JournalBatch batch, ApplyOptions options,
        Dictionary<JournalEntry, RegistryWrites> writes, Action<string>? log)
    {
        JournalEntry? current = null;
        var restart = false;
        try
        {
            foreach (var (index, op, _, _) in ops)
            {
                if (Guardrails.Check(op) is { } reason)
                    throw new InvalidOperationException(reason);
                var handler = _handlers.For(op);
                var evaluation = handler.Evaluate(op);
                if (evaluation.Status != OpStatus.Pending)
                {
                    // A change that is right only while the PC is as a scan saw it fails, with the reason, when the PC changed
                    // after the run's first check, such as while the restore point was made: the user asked for that change,
                    // so the run does not end with nothing done and no word.
                    if (evaluation.Status is OpStatus.NotApplicable or OpStatus.Unknown
                        && handler is IJournalsInWritingSession scanned && scanned.JournalsInSession(op))
                        throw new InvalidOperationException(evaluation.Note ?? "The PC changed after the scan.");
                    continue;
                }
                // The service and DriftGuard never install; nothing is journaled, and the next confirmed run makes it.
                if (op is IInstallOperation && !options.AllowInstalls)
                    throw new OperationSkippedException(InstallsNeedConfirming);

                var entry = new JournalEntry
                {
                    Seq = batch.Entries.Count,
                    TweakId = tweak.Id,
                    OpIndex = index,
                    Description = handler.Describe(op),
                    Operation = op,
                    Snapshot = handler.Capture(op),
                    At = _time.GetUtcNow(),
                    Status = EntryStatus.Pending,
                };
                var entryWrites = new RegistryWrites();
                void AddToJournal()
                {
                    batch.Entries.Add(entry);
                    current = entry;
                    _journal.SaveEntry(batch.Id, entry);
                    writes[entry] = entryWrites;
                }
                // An operation that asks for it gets its entry in the writing session, after that session found the PC as
                // Capture recorded it. That entry joins the batch, and so the rollback, only once it is saved: a save that
                // fails leaves no entry whose undo could take another program's later change for this one.
                void AddSavedToJournal()
                {
                    _journal.SaveEntry(batch.Id, entry);
                    batch.Entries.Add(entry);
                    current = entry;
                    writes[entry] = entryWrites;
                }
                var inSession = handler is IJournalsInWritingSession session && session.JournalsInSession(op) ? session : null;
                if (inSession is null)
                    AddToJournal();

                log?.Invoke("  " + entry.Description);
                var reporter = handler as IReportsRegistryWrites;
                reporter?.ReportTo(entryWrites);
                try
                {
                    if (handler is IRecordingHandler recording)
                    {
                        var made = inSession is null ? recording.Apply(op, entry.Snapshot) : inSession.Apply(op, entry.Snapshot, AddSavedToJournal);
                        entry.Snapshot = made.Snapshot;
                        restart |= made.RestartNeeded;
                    }
                    else
                    {
                        handler.Apply(op);
                    }
                }
                finally
                {
                    reporter?.ReportTo(null);
                }
                // The writing session returned without its journal step, so it changed nothing.
                if (current is null)
                    continue;
                // A change with one target wrote it when Apply returned.
                if (reporter is null)
                    entryWrites.Wrote(RegistryWrites.Whole);
                current.Status = EntryStatus.Applied;
                _journal.SaveEntry(batch.Id, current);
                current = null;
            }
            return (null, restart);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            if (current is not null)
            {
                // What the change made before it failed, so the rollback undoes that.
                if (e is RecordedFailureException recorded)
                    current.Snapshot = recorded.Snapshot;
                current.Error = e.Message;
                _journal.SaveEntry(batch.Id, current);
            }
            return (e, restart);
        }
    }

    /// <summary>Undoes the batch's changes from <paramref name="first"/> on, newest first, after a failure.</summary>
    /// <returns>
    /// The changes left in effect: those whose undo failed, and those it kept on purpose. Each failed one stays in the journal
    /// for a later revert, and counts: that includes the failing one, which may have made part of its change (one operation
    /// can change several devices). A change refused before it was journaled has no entry. Then the kept ones, as
    /// <see cref="RevertResult.Kept"/> words them, and whether finishing the rollback takes a restart.
    /// </returns>
    private (int Left, IReadOnlyList<string> Kept, bool RestartNeeded) RollBack(JournalBatch batch, int first, IReadOnlyDictionary<JournalEntry, RegistryWrites> writes)
    {
        var entries = batch.Entries.Skip(first).Reverse().ToList();
        var kept = new List<string>();
        var (_, restart, _) = RestoreEntries(batch, entries, [], kept, undoneAs: EntryStatus.RolledBack, writes: writes);
        return (entries.Count(entry => entry.Status == EntryStatus.RevertFailed) + kept.Count, kept, restart);
    }

    /// <summary>
    /// Same-batch dependents automatically included in targeted Tweaks undo, each with a change still needing undo.
    /// Traverses catalog dependencies even through tweaks without entries. Whole-batch, Session and Probe undo add none.
    /// </summary>
    public IReadOnlyList<string> DependentUndoIds(JournalBatch batch, IReadOnlySet<string>? requestedIds) =>
        requestedIds is null or { Count: 0 } ? [] : DependentUndoIds(Catalog, batch, requestedIds);

    /// <summary>
    /// Same-batch dependents automatically included in targeted Tweaks undo, each with a change still needing undo,
    /// resolved from <paramref name="catalog"/>'s cached reverse dependency map.
    /// </summary>
    public static IReadOnlyList<string> DependentUndoIds(TweakCatalog catalog, JournalBatch batch, IReadOnlyCollection<string> tweakIds)
    {
        if (batch.Kind != BatchKind.Tweaks || tweakIds.Count == 0)
            return [];
        var dependentIds = TransitiveDependents(catalog.Dependents, tweakIds);
        if (dependentIds.Count == 0)
            return [];
        return batch.Entries.Where(entry => entry.NeedsUndo && dependentIds.Contains(entry.TweakId))
            .Select(entry => entry.TweakId).Distinct(StringComparer.Ordinal).ToList();
    }

    private static HashSet<string> TransitiveDependents(IReadOnlyDictionary<string, IReadOnlyList<string>> dependents,
        IEnumerable<string> requestedIds)
    {
        var reached = new HashSet<string>(requestedIds, StringComparer.Ordinal);
        var pending = new Queue<string>(reached);
        while (pending.TryDequeue(out var id))
        {
            if (!dependents.TryGetValue(id, out var next))
                continue;
            foreach (var dependent in next)
            {
                if (reached.Add(dependent))
                    pending.Enqueue(dependent);
            }
        }
        reached.ExceptWith(requestedIds);
        return reached;
    }

    private List<JournalEntry> OrderDependentUndo(List<JournalEntry> entries,
        out Dictionary<string, IReadOnlyList<JournalEntry>>? dependentEntries)
    {
        if (entries.Count < 2)
        {
            dependentEntries = null;
            return entries;
        }
        var byId = entries.GroupBy(entry => entry.TweakId, StringComparer.Ordinal)
            .ToDictionary(group => group.Key, group => group.ToList(), StringComparer.Ordinal);
        if (byId.Count < 2)
        {
            dependentEntries = null;
            return entries;
        }

        var dependentsMap = Catalog.Dependents;
        var memo = new Dictionary<string, HashSet<string>>(StringComparer.Ordinal);
        HashSet<string> TransitiveFor(string root)
        {
            if (memo.TryGetValue(root, out var cached))
                return cached;
            var reached = new HashSet<string>(StringComparer.Ordinal);
            var pending = new Queue<string>();
            if (dependentsMap.TryGetValue(root, out var direct))
            {
                foreach (var d in direct)
                {
                    if (d != root && reached.Add(d))
                        pending.Enqueue(d);
                }
            }
            while (pending.TryDequeue(out var current))
            {
                if (memo.TryGetValue(current, out var sub))
                {
                    foreach (var d in sub)
                    {
                        if (d != root)
                            reached.Add(d);
                    }
                    continue;
                }
                if (!dependentsMap.TryGetValue(current, out var next))
                    continue;
                foreach (var d in next)
                {
                    if (d != root && reached.Add(d))
                        pending.Enqueue(d);
                }
            }
            memo[root] = reached;
            return reached;
        }

        var dependencies = new Dictionary<string, IReadOnlyList<JournalEntry>>(StringComparer.Ordinal);
        foreach (var id in byId.Keys)
        {
            var selected = new List<JournalEntry>();
            foreach (var dependent in TransitiveFor(id))
            {
                if (byId.TryGetValue(dependent, out var changes))
                    selected.AddRange(changes);
            }
            if (selected.Count > 0)
                dependencies.Add(id, selected);
        }
        dependentEntries = dependencies;
        if (dependencies.Count == 0)
            return entries;

        var ordered = new List<JournalEntry>(entries.Count);
        var visited = new HashSet<string>(StringComparer.Ordinal);
        void Visit(string id)
        {
            if (!visited.Add(id))
                return;
            if (dependencies.TryGetValue(id, out var changes))
            {
                foreach (var change in changes)
                    Visit(change.TweakId);
            }
            ordered.AddRange(byId[id]);
        }
        foreach (var entry in entries)
            Visit(entry.TweakId);
        return ordered;
    }

    /// <summary>Undoes a batch's changes, automatically including same-batch dependents for targeted Tweaks undo.</summary>
    public RevertResult Revert(JournalBatch batch, IReadOnlySet<string>? tweakIds = null, Action<string>? log = null) =>
        Revert(batch, new RevertOptions { TweakIds = tweakIds }, log);

    /// <summary>
    /// Undoes a batch in reverse order, restoring dependents first for targeted Tweaks undo. A game session's batch and the pause test's are undone only with
    /// <see cref="RevertOptions.SessionUndo"/>; a change of the user's that an open game session holds fails until the game
    /// closes, and stays to undo. A per-user change is put back only in the profile of the account that made the batch, and
    /// an app's removal isn't undone while Zeroframe runs as another account than the signed-in user's: both stay in effect,
    /// for the right account to undo (<see cref="RevertResult.OtherAccounts"/>).
    /// </summary>
    public RevertResult Revert(JournalBatch batch, RevertOptions options, Action<string>? log = null)
    {
        if (!options.SessionUndo && RevertRefusal(batch) is { } refusal)
            throw new InvalidOperationException(refusal);
        var dependentIds = DependentUndoIds(batch, options.TweakIds);
        var targetIds = options.TweakIds;
        if (targetIds is not null && dependentIds.Count > 0)
        {
            var expanded = new HashSet<string>(targetIds, StringComparer.Ordinal);
            expanded.UnionWith(dependentIds);
            targetIds = expanded;
        }
        var entries = Enumerable.Reverse(batch.Entries)
            .Where(e => e.NeedsUndo && (targetIds is null || targetIds.Contains(e.TweakId)))
            .ToList();
        Dictionary<string, IReadOnlyList<JournalEntry>>? dependentEntries = null;
        if (batch.Kind == BatchKind.Tweaks && options.TweakIds is not null)
            entries = OrderDependentUndo(entries, out dependentEntries);
        var changeLogUnavailable = false;
        var started = entries.Count == 0 ? null : ChangeTimestamp(ref changeLogUnavailable);
        try
        {
            RevertResult reverted;
            // What this undo puts back of each change, for the registry backup (UpdateBackup).
            var undone = entries.ToDictionary(entry => entry, _ => new RegistryWrites());
            using (_platform.Registry.Hold(RegHive.DefaultUser))
            {
                var errors = new List<string>();
                var kept = new List<string>();
                var otherAccounts = new List<OtherAccountChange>();
                var blocked = new HashSet<string>(StringComparer.Ordinal);
                var newer = batch.Kind == BatchKind.Tweaks && entries.Count > 0
                    ? ActiveUndoHistory.Read(_journal, batch.Id)
                    : null;
                var claims = batch.Kind == BatchKind.Tweaks ? _journal.SessionClaims() : NoClaims;
                var (restored, restart, notReached) = RestoreEntries(batch, entries, errors, kept, log, claims: claims,
                    skipChanged: options.SkipChanged, deadline: options.Deadline, otherAccounts: otherAccounts,
                    dependentEntries: dependentEntries, writes: undone, newer: newer, blocked: blocked);
                List<string>? succeededDependents = null;
                List<string>? failedDependents = null;
                foreach (var id in dependentIds)
                {
                    if (entries.Any(entry => entry.TweakId == id && entry.NeedsUndo))
                        (failedDependents ??= []).Add(id);
                    else
                        (succeededDependents ??= []).Add(id);
                }
                reverted = new RevertResult(restored, errors)
                {
                    RestartExplorer = entries.Any(e => e.Status == EntryStatus.Reverted && ExplorerRestart.ReadAtStart(e.Operation)),
                    Kept = kept,
                    RebootNeeded = restart,
                    NotReached = notReached,
                    OtherAccounts = otherAccounts,
                    BlockedByNewerBatches = [.. blocked],
                    SucceededDependents = succeededDependents is null ? [] : succeededDependents,
                    FailedDependents = failedDependents is null ? [] : failedDependents,
                };
            }
            // The batch's registry backup, brought up to date (a game session's or the pause test's has none).
            if (batch.Kind == BatchKind.Tweaks)
                UpdateBackup(batch, undone, log);
            if (entries.Count > 0)
            {
                var partial = reverted.Errors.Count > 0 || reverted.OtherAccounts.Count > 0 || reverted.NotReached > 0 || reverted.FailedDependents.Count > 0;
                var keptOnly = reverted.Restored == 0 && reverted.Kept.Count > 0;
                WriteChange(ref changeLogUnavailable, batch.Id, batch.Kind, options.RunKind, options.RunId, ChangeEventKind.Revert,
                    partial ? ChangeOutcome.Partial : keptOnly ? ChangeOutcome.Kept : ChangeOutcome.Succeeded,
                    partial ? ChangeMessage.RevertPartial
                        : reverted.Kept.Count == 0 ? ChangeMessage.Completed
                        : keptOnly ? ChangeMessage.RevertKept : ChangeMessage.RevertCompletedWithKeeps,
                    started);
            }
            return reverted;
        }
        catch (Exception exception) when (entries.Count > 0 && OrdinaryChangeLogFailure(exception))
        {
            WriteChange(ref changeLogUnavailable, batch.Id, batch.Kind, options.RunKind, options.RunId, ChangeEventKind.EngineException,
                ChangeOutcome.Failed, ChangeMessage.StateMayBePartial, started, errorCode: exception.HResult);
            throw;
        }
    }

    /// <summary>
    /// What the tweaks' pending changes are about to replace in the registry (<see cref="RegistryBackup"/>), read before the
    /// first of them; null when it can't be read. An extra beside the journal, which undo runs from: a failure stops nothing,
    /// and the log says why.
    /// </summary>
    private RegistryBackup.Snapshot? ReadBackup(IReadOnlyList<TweakReport> todo, Action<string>? log)
    {
        try
        {
            return RegistryBackup.Read(todo, _platform);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"Couldn't read the registry values for the backup, so this run has none: {Sentence(e.Message)} Undo works from the undo history as usual.");
            return null;
        }
    }

    /// <summary>
    /// Once the run is over, writes the backup of what its registry writes still in effect replaced: each target a change
    /// wrote and no rollback took back, whatever became of the change, as a failed one's that its rollback couldn't put back;
    /// nothing for a target never written, or put back, whose value an import must not overwrite. A key a written target
    /// made is noted while it is there. What a rolled-back change left, and a write no undo puts back exactly, are marked
    /// (<see cref="RegistryBackup.Unresolved"/>), so a full undo keeps the file. Nothing is written when none of that is
    /// left; a write of the file that fails leaves no file and no folder, and the log says so.
    /// </summary>
    private void WriteBackup(JournalBatch batch, RegistryBackup.Snapshot snapshot, IReadOnlyDictionary<JournalEntry, RegistryWrites> writes,
        Action<string>? log)
    {
        var byKey = new Dictionary<(string TweakId, int OpIndex), RegistryBackup.ChangeWrites>();
        foreach (var entry in batch.Entries)
        {
            if (writes.TryGetValue(entry, out var w))
                byKey.TryAdd((entry.TweakId, entry.OpIndex), new RegistryBackup.ChangeWrites(w, entry.Status == EntryStatus.Applied));
        }
        RegistryBackup.ChangeWrites? Writes(string tweakId, int opIndex) => byKey.GetValueOrDefault((tweakId, opIndex));
        try
        {
            if (snapshot.Text(batch.Id, Writes) is not { } text)
                return;
            var folder = _platform.Backups.Write(batch.Id, RegistryBackup.FileName, RegFile.Encode(text));
            log?.Invoke($"Registry backup: {folder}");
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"Couldn't write the registry backup, so this run has none: {Sentence(e.Message)} Undo works from the undo history as usual.");
        }
    }

    /// <summary>
    /// Brings the batch's registry backup up to date after an undo of its changes (<see cref="RegistryBackup.AfterUndo"/>): a
    /// marked block whose write this undo put back exactly goes, and once nothing of the batch is in effect, so does all that
    /// is unmarked, which the undo put back: an import of it would overwrite what happened since. What is left is the only
    /// record of what undo couldn't put back exactly, which History keeps showing; a file with nothing left goes. One that
    /// can't be cut down is deleted, so no line an import mustn't apply stays; one that can't be read or deleted stays. The
    /// log says which.
    /// </summary>
    /// <param name="undone">What this undo put back of each change it undid (<see cref="RegistryWrites.Undone"/>).</param>
    private void UpdateBackup(JournalBatch batch, IReadOnlyDictionary<JournalEntry, RegistryWrites> undone, Action<string>? log)
    {
        var full = !batch.Entries.Any(e => e.NeedsUndo);
        var byKey = new Dictionary<(string TweakId, int OpIndex), List<RegistryWrites>>();
        foreach (var (entry, entryWrites) in undone)
        {
            var key = (entry.TweakId, entry.OpIndex);
            if (!byKey.TryGetValue(key, out var list))
                byKey.Add(key, list = []);
            list.Add(entryWrites);
        }
        // Put back exactly: a write the handler reported taken back, also when a later step of its change failed.
        bool PutBack(string tweakId, int opIndex, string target) =>
            byKey.TryGetValue((tweakId, opIndex), out var list) && list.Any(w => w.Undone(target));
        try
        {
            var file = _platform.Backups.Read(batch.Id, RegistryBackup.FileName);
            if (file is not null && RegistryBackup.AfterUndo(file, PutBack, full) is { } kept)
            {
                try
                {
                    if (!kept.AsSpan().SequenceEqual(file))
                    {
                        _platform.Backups.Replace(batch.Id, RegistryBackup.FileName, kept);
                        if (!full)
                            log?.Invoke($"  Took out of the registry backup of batch {batch.Id} what this undo put back.");
                    }
                    if (full)
                        log?.Invoke($"  Kept the registry backup of batch {batch.Id}, cut down to what undo couldn't put back exactly.");
                    return;
                }
                catch (Exception e) when (e is not OutOfMemoryException)
                {
                    log?.Invoke($"  Couldn't cut the registry backup of batch {batch.Id} down to what undo couldn't put back exactly, so it goes: {Sentence(e.Message)}");
                }
            }
            // Nothing left of it, or, after a full undo, what a write that died left.
            if (file is not null || full)
                _platform.Backups.Remove(batch.Id, RegistryBackup.FileName);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            log?.Invoke($"  Couldn't delete the registry backup of batch {batch.Id}: {Sentence(e.Message)}");
        }
    }

    private long? ChangeTimestamp(ref bool unavailable)
    {
        if (_changeLog is null || unavailable)
            return null;
        try
        {
            return _time.GetTimestamp();
        }
        catch (Exception exception) when (OrdinaryChangeLogFailure(exception))
        {
            unavailable = true;
            return null;
        }
    }

    private void WriteChange(ref bool unavailable, string batchId, BatchKind batchKind, ChangeRunKind runKind, string? runId,
        ChangeEventKind kind, ChangeOutcome outcome, ChangeMessage message, long? started, string? tweakId = null, int? errorCode = null)
    {
        if (_changeLog is null || unavailable)
            return;
        try
        {
            var value = new ChangeEvent(batchId, batchKind, runKind, kind, outcome, tweakId, new ChangeDiagnostic(message, errorCode),
                started is { } timestamp ? _time.GetElapsedTime(timestamp) : null, runId);
            unavailable = _changeLog.TryWrite(in value) != ChangeWriteStatus.Written;
        }
        catch (Exception exception) when (OrdinaryChangeLogFailure(exception))
        {
            // Suppression belongs to this mutation, not the engine instance. Never recursively log a sink failure.
            unavailable = true;
        }
    }

    private static bool OrdinaryChangeLogFailure(Exception exception) =>
        exception is not OutOfMemoryException and not StackOverflowException and not AccessViolationException;

    /// <summary>
    /// Why the app and the CLI don't undo <paramref name="batch"/>: a game session's or the pause test's, which undo
    /// themselves. Null for the user's own.
    /// </summary>
    public static string? RevertRefusal(JournalBatch batch) => batch.Kind switch
    {
        BatchKind.Session => SessionUndoneByService,
        BatchKind.Probe => ProbeUndoneByItself,
        _ => null,
    };

    internal const string ChangedSince = "Changed during the session; left as it is.";

    /// <param name="kept">Receives the changes undo left in place on purpose (<see cref="RestoreOutcome.Kept"/>).</param>
    /// <param name="undoneAs">The status of an entry undone without error: a rollback during the apply isn't an undo the user made.</param>
    /// <param name="claims">What open game sessions hold: an entry that changed one of these fails, to be undone after the game closes.</param>
    /// <param name="skipChanged">Leave a change that is no longer ours as it is (<see cref="RevertOptions.SkipChanged"/>).</param>
    /// <param name="deadline">Touch no entry from this time on (<see cref="RevertOptions.Deadline"/>).</param>
    /// <param name="otherAccounts">
    /// Receives the changes this undo leaves for another account (<see cref="ForAnotherAccount"/>), untouched in the journal. A
    /// rollback passes none: it undoes what the same run made here a moment ago.
    /// </param>
    /// <param name="dependentEntries">Selected transitive dependent changes that must finish before a prerequisite is restored; targeted Tweaks undo only.</param>
    /// <param name="writes">
    /// Receives what this undo puts back of each change (<see cref="RegistryWrites.Undid"/>), for the registry backup: a
    /// rollback's, into the writes of the run, and a revert's, to bring the file up to date (UpdateBackup).
    /// </param>
    /// <param name="newer">Active newer changes to protect for ordinary Tweaks undo; not used by rollback.</param>
    /// <param name="blocked">Receives tweak IDs left in effect because of a newer change.</param>
    /// <returns>
    /// The changes undone, not counting those kept, whether finishing the undo takes a restart, and the changes the deadline
    /// left to undo.
    /// </returns>
    private (int Restored, bool RestartNeeded, int NotReached) RestoreEntries(JournalBatch batch, IReadOnlyList<JournalEntry> entries,
        List<string> errors, List<string> kept, Action<string>? log = null, EntryStatus undoneAs = EntryStatus.Reverted,
        IReadOnlySet<string>? claims = null, bool skipChanged = false, DateTimeOffset? deadline = null,
        List<OtherAccountChange>? otherAccounts = null,
        IReadOnlyDictionary<string, IReadOnlyList<JournalEntry>>? dependentEntries = null,
        IReadOnlyDictionary<JournalEntry, RegistryWrites>? writes = null,
        ActiveUndoHistory? newer = null, HashSet<string>? blocked = null)
    {
        var restored = 0;
        var restart = false;
        var toUndo = entries.Where(e => e.NeedsUndo).ToList();
        var madeHere = otherAccounts is null || MadeHere(batch);
        for (var i = 0; i < toUndo.Count; i++)
        {
            var entry = toUndo[i];
            if (deadline is { } end && _time.GetUtcNow() >= end)
            {
                // Untouched and still in the journal as they were: the next start's replay finishes them.
                log?.Invoke($"  Stopped: {toUndo.Count - i} change(s) left to undo");
                return (restored, restart, toUndo.Count - i);
            }
            if (otherAccounts is not null && ForAnotherAccount(batch, entry, madeHere) is { } whose)
            {
                // Still in effect, and still applied in the journal: DriftGuard keeps it in place, and the right account's
                // undo finds it.
                log?.Invoke($"  Left {entry.Description}: {whose}");
                otherAccounts.Add(new OtherAccountChange(entry.TweakId, entry.Description, whose));
                continue;
            }
            var blockedDependency = blocked is { Count: > 0 } && dependentEntries is not null &&
                dependentEntries.TryGetValue(entry.TweakId, out var dependencies)
                ? dependencies.FirstOrDefault(change => change.NeedsUndo && blocked.Contains(change.TweakId))
                : null;
            var blocker = blockedDependency is not null
                ? $"Undo {blockedDependency.TweakId} first: a newer batch still blocks its undo."
                : newer?.Blocker(entry.Operation);
            if (blocker is not null)
            {
                var message = $"{entry.Description}: {blocker}";
                log?.Invoke("  Left " + message);
                errors.Add(message);
                blocked?.Add(entry.TweakId);
                continue;
            }
            log?.Invoke("  Undo " + entry.Description);
            try
            {
                if (dependentEntries is not null && dependentEntries.TryGetValue(entry.TweakId, out var dependents) &&
                    dependents.FirstOrDefault(change => change.NeedsUndo) is { } dependent)
                    throw new InvalidOperationException($"Undo {dependent.TweakId} first: its changes still need undo.");
                if (claims is { Count: > 0 } && claims.Overlaps(SessionResources.Keys(entry.Operation)))
                    throw new InvalidOperationException(SessionHolds);
                // Journal files are trusted only when admin-owned; this is a second line of defence. An app's removal is
                // undone even when the keep list has gained its package since (Guardrails.CheckUndo).
                if (Guardrails.CheckUndo(entry.Operation) is { } reason)
                    throw new InvalidOperationException(reason);
                var handler = _handlers.For(entry.Operation);
                if (skipChanged && entry.Status == EntryStatus.Applied && !IsStillOurs(handler, entry))
                {
                    // Someone changed it during the session: theirs now, so nothing is put back and nothing is left to undo.
                    log?.Invoke("  Kept " + entry.Description);
                    entry.Status = EntryStatus.Reverted;
                    entry.Error = ChangedSince;
                    kept.Add($"{entry.Description}: {ChangedSince}");
                    _journal.SaveEntry(batch.Id, entry);
                    continue;
                }
                var entryWrites = writes?.GetValueOrDefault(entry);
                var reporter = handler as IReportsRegistryWrites;
                reporter?.ReportTo(entryWrites);
                RestoreOutcome outcome;
                try
                {
                    if (handler is IRecordingHandler recording)
                    {
                        outcome = recording.Restore(entry.Operation, entry.Snapshot, new RestoreCheckpoint(_journal, batch.Id, entry));
                    }
                    else
                    {
                        handler.Restore(entry.Operation, entry.Snapshot);
                        outcome = new RestoreOutcome();
                    }
                }
                finally
                {
                    reporter?.ReportTo(null);
                }
                // A change with one target took its write back when Restore returned without keeping it, and the keys it made
                // with it.
                if (reporter is null && outcome.Kept is null)
                {
                    entryWrites?.Undid(RegistryWrites.Whole);
                    entryWrites?.Undid(RegistryWrites.KeysOf(RegistryWrites.Whole));
                }
                restart |= outcome.RestartNeeded;
                if (outcome.Snapshot is { } snapshot)
                    entry.Snapshot = snapshot;
                if (outcome.Kept is { } why)
                {
                    // Left in place on purpose: nothing is left to undo, but nothing was put back either. So it was in effect,
                    // also when a rollback keeps it, and the error of the apply it rolls back stays with it.
                    log?.Invoke("  Kept " + entry.Description);
                    if (undoneAs == EntryStatus.Reverted)
                        entry.Error = null;
                    entry.Status = EntryStatus.Reverted;
                    kept.Add($"{entry.Description}: {why}");
                }
                else
                {
                    entry.Status = undoneAs;
                    restored++;
                }
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // What the undo did before it failed, so the retry goes on from there.
                if (e is RecordedFailureException recorded)
                    entry.Snapshot = recorded.Snapshot;
                entry.Status = EntryStatus.RevertFailed;
                entry.Error = e.Message;
                errors.Add($"{entry.Description}: {e.Message}");
            }
            _journal.SaveEntry(batch.Id, entry);
        }
        return (restored, restart, 0);
    }

    /// <summary>
    /// The entry's change is still the one it made: the handler says (<see cref="IOwnershipCheck"/>), or Evaluate still
    /// reads it as in place. A state Evaluate can't read counts as ours, so the undo goes on and the handler's own checks
    /// decide. Only an Applied entry is asked: a Pending one's change, or a failed undo's, may be half made, so it is undone.
    /// </summary>
    private static bool IsStillOurs(IOperationHandler handler, JournalEntry entry) => handler is IOwnershipCheck ownership
        ? ownership.IsStillOurs(entry.Operation, entry.Snapshot)
        : handler.Evaluate(entry.Operation).Status is OpStatus.Satisfied or OpStatus.Unknown;

    /// <summary>
    /// Why this undo leaves the entry for another account; null when it may undo it. A per-user change is in the profile of
    /// the account that made the batch: undone from another account, that one's settings would get the old value, and the
    /// change would stay in the batch's. And Windows registers a removed app again only for the account that asks, so while
    /// Zeroframe runs as another account than the signed-in user's, the app would come back for the wrong one.
    /// </summary>
    /// <param name="madeHere">The batch is this engine's account's (<see cref="MadeHere"/>).</param>
    private string? ForAnotherAccount(JournalBatch batch, JournalEntry entry, bool madeHere)
    {
        if (!madeHere && TweakCatalog.PerUser(entry.Operation))
            return $"It changed {batch.User}'s own settings, and Zeroframe runs as {Environment.UserName}: undo it while Zeroframe runs as {batch.User}.";
        return entry.Operation is AppxRemoveOp && OtherAccount is { } other ? other.AppMessage : null;
    }

    /// <summary>The batch was made by the account whose profile this engine's per-user changes go to (<see cref="ProfileSid"/>).</summary>
    private bool MadeHere(JournalBatch batch) => batch.UserSid is { } sid
        ? string.Equals(sid, ProfileSid ?? CurrentUserSid(), StringComparison.OrdinalIgnoreCase)
        // Older batches name only the account until the app or the CLI links them to a SID (SqliteJournalStore.AdoptUser),
        // as DriftGuard reads them.
        : string.Equals(batch.User, Environment.UserName, StringComparison.OrdinalIgnoreCase);

    private static string? CurrentUserSid()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return identity.User?.Value;
    }

    private string NewBatchId() => NewBatchId(_time);

    /// <summary>
    /// A new batch id: the UTC time, so ids sort by time, and eight random hex digits, e.g. "20261028-142501-3fa9c27e". Two
    /// batches of the same second, as a game session's first and its follow-up can be, share an id 1 time in 4 billion; with
    /// the four digits of older versions it was 1 in 65 536, and the second batch's insert failed (batch.id is the key).
    /// </summary>
    public static string NewBatchId(TimeProvider time) =>
        $"{time.GetUtcNow():yyyyMMdd-HHmmss}-{RandomNumberGenerator.GetHexString(8, lowercase: true)}";

    /// <summary>A name of a batch this or an older version made: nothing that could name another folder.</summary>
    internal static bool IsBatchId(string id) => BatchIdFormat().IsMatch(id);

    // Older versions' ids have four hex digits.
    [GeneratedRegex(@"^\d{8}-\d{6}-(?:[0-9a-f]{4}|[0-9a-f]{8})$")]
    private static partial Regex BatchIdFormat();
}
