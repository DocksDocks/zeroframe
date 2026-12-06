using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

public enum OpStatus { Satisfied, Pending, NotApplicable, Unknown }

/// <summary>The live state of one operation: whether it is already in effect, and how to show it.</summary>
public sealed record OpEvaluation(OpStatus Status, string Current, string Target, string? Note = null)
{
    public static OpEvaluation NotApplicable(string reason) => new(OpStatus.NotApplicable, "-", "-", reason);
    public static OpEvaluation Unknown(string reason) => new(OpStatus.Unknown, "?", "-", reason);
    public static OpEvaluation Of(bool satisfied, string current, string target, string? note = null) =>
        new(satisfied ? OpStatus.Satisfied : OpStatus.Pending, current, target, note);
}

public interface IOperationHandler
{
    Type OperationType { get; }
    string Describe(Operation op);
    OpEvaluation Evaluate(Operation op);
    /// <summary>
    /// Records the exact prior state that <see cref="Restore"/> needs. Called right before <see cref="Apply"/>;
    /// throwing here refuses the change before it is journaled.
    /// </summary>
    JsonNode? Capture(Operation op);
    void Apply(Operation op);
    void Restore(Operation op, JsonNode? snapshot);
}

/// <summary>
/// The change can't be made now for a reason outside Zeroframe. Thrown by Capture, before anything is journaled, or by a
/// recording handler's Apply that changed nothing, for the tweak's first change: the engine rolls that entry back. The
/// tweak is skipped, not failed; a later run tries again.
/// </summary>
public sealed class OperationSkippedException(string reason) : Exception(reason);

/// <param name="Snapshot">What to journal in place of Capture's snapshot, e.g. what the change installed.</param>
/// <param name="RestartNeeded">The change takes effect after a restart of Windows, whatever the tweak says.</param>
public sealed record AppliedChange(JsonNode? Snapshot, bool RestartNeeded);

/// <param name="Kept">Why undo left the change in place on purpose; null when it was undone.</param>
/// <param name="Snapshot">What to journal in place of the entry's snapshot, e.g. that undo kept the change; null leaves it.</param>
public sealed record RestoreOutcome(bool RestartNeeded = false, string? Kept = null, JsonNode? Snapshot = null);

/// <summary>
/// A handler whose Apply needs Capture's snapshot and returns the one to journal instead (what it made), and whose
/// Restore may keep a change on purpose or need a restart. The engine calls these in place of
/// <see cref="IOperationHandler.Apply"/> and <see cref="IOperationHandler.Restore"/>.
/// </summary>
public interface IRecordingHandler
{
    AppliedChange Apply(Operation op, JsonNode? captured);

    /// <summary>
    /// Restores the prior state. Use <paramref name="checkpoint"/> to persist decisions that undo must not
    /// reconsider after it starts changing the PC.
    /// </summary>
    RestoreOutcome Restore(Operation op, JsonNode? snapshot, RestoreCheckpoint checkpoint);
}

/// <summary>
/// A recording handler that journals an operation inside its own writing session when the operation asks for it, because its
/// change is correct only while the PC is as a scan saw it (<see cref="NvidiaSettingOp.Replaces"/>). For such an operation the
/// engine saves no entry before Apply. Apply calls the journal step in the session that writes: after the session found the
/// PC as Capture recorded it, and before the write. A refusal before that step, or a save in it that fails, leaves no entry;
/// a failure after it keeps the entry, as for every other change. Every other operation is journaled before its Apply, as for
/// any recording handler.
/// </summary>
public interface IJournalsInWritingSession : IRecordingHandler
{
    /// <summary>The operation asks for its entry inside the writing session of its Apply.</summary>
    bool JournalsInSession(Operation op);

    /// <summary>
    /// Makes the change as <see cref="IRecordingHandler.Apply"/> does, and calls <paramref name="journal"/> one time in the
    /// session that writes, after the checks of that session and before its write. It changes nothing without that call: an
    /// Apply that returns without it made no change.
    /// </summary>
    /// <param name="journal">
    /// Saves the entry of the operation with Capture's snapshot; the entry joins the rollback only once it is saved. When it
    /// throws, nothing is written.
    /// </param>
    AppliedChange Apply(Operation op, JsonNode? captured, Action journal);
}

/// <summary>Lets a recording handler durably replace its current entry's snapshot before changing the PC.</summary>
public readonly struct RestoreCheckpoint
{
    private readonly IJournalStore? _journal;
    private readonly string _batchId;
    private readonly JournalEntry _entry;

    internal RestoreCheckpoint(IJournalStore journal, string batchId, JournalEntry entry)
    {
        _journal = journal;
        _batchId = batchId;
        _entry = entry;
    }

    /// <summary>Saves the snapshot without changing the entry's status. A failed save leaves the prior snapshot in memory and throws.</summary>
    public void Save(JsonNode snapshot)
    {
        if (_journal is null)
            throw new InvalidOperationException("The restore checkpoint is not bound to a journal entry.");

        var previous = _entry.Snapshot;
        _entry.Snapshot = snapshot;
        try
        {
            _journal.SaveEntry(_batchId, _entry);
        }
        catch
        {
            _entry.Snapshot = previous;
            throw;
        }
    }
}

/// <summary>
/// A recording handler whose change DriftGuard may make again: Replay makes it as the journaled snapshot says, which stays
/// true of what it makes, so the journal is left as it is.
/// </summary>
public interface IReplayableHandler
{
    void Replay(Operation op, JsonNode? snapshot);
}

/// <summary>
/// A handler that knows whether its change is still the one it made, for a game session's undo, which leaves a value someone
/// changed during the session as it is. Without it, the change is still ours while Evaluate reads it as in place; a handler
/// whose target isn't a constant (a date written once) says itself.
/// </summary>
public interface IOwnershipCheck
{
    bool IsStillOurs(Operation op, JsonNode? snapshot);
}

/// <summary>
/// The registry writes one change made in a run, by target (a device, an adapter, a value or an app's marker key, as the
/// registry backup names them; <see cref="Whole"/> for a change with one), and which of them an undo took back. The registry
/// backup holds the prior value of each write still in effect (<see cref="RegistryBackup"/>), whatever became of the change,
/// and notes each key a written target made while the key is there.
/// </summary>
public sealed class RegistryWrites
{
    /// <summary>The target of a change that has only one: written when its Apply returns, taken back when its Restore does.</summary>
    public const string Whole = "";

    /// <summary>Not a target: the change as a whole, as a note about it, in the backup while any of its writes is in effect.</summary>
    public const string Any = "*";

    /// <summary>
    /// The keys a write made, as a target of their own: an undo deletes them after it puts the value back, a step that can
    /// fail with the value back, so it reports them taken back (<see cref="Undid"/>) once that step is done, or finds them in
    /// use by someone else's value. The registry backup notes them in a block of their own.
    /// </summary>
    public static string KeysOf(string target) => target + "|keys";

    private readonly HashSet<string> _written = new(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<string> _undone = new(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<string> _inexact = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>The change wrote the target in the registry.</summary>
    public void Wrote(string target) => _written.Add(target);

    /// <summary>
    /// No undo can put the target back exactly: it writes something else in its place, such as a driver's default where no
    /// value was. The registry backup is then the only record of what was there, and outlives a full undo.
    /// </summary>
    public void Inexact(string target) => _inexact.Add(target);

    public bool IsInexact(string target) => _inexact.Contains(target);

    /// <summary>
    /// The undo took the target's write back, as soon as it did: the value is as it was before the change, or someone else's
    /// since replaced Zeroframe's. Not when the undo wrote something else in its place, such as a default where no value was:
    /// an import of the prior value is still what puts it back.
    /// </summary>
    public void Undid(string target) => _undone.Add(target);

    /// <summary>An undo took the target's write back (<see cref="Undid"/>).</summary>
    public bool Undone(string target) => _undone.Contains(target);

    /// <summary>The change wrote the target (any target, for <see cref="Any"/>), whatever an undo did since.</summary>
    public bool Written(string target) => target == Any ? _written.Count > 0 : _written.Contains(target);

    /// <summary>The change wrote the target (any of its targets, for <see cref="Any"/>), and no undo took the write back.</summary>
    public bool InEffect(string target) =>
        target == Any ? _written.Any(t => !_undone.Contains(t)) : _written.Contains(target) && !_undone.Contains(target);
}

/// <summary>
/// A handler whose change writes the registry for several targets (devices, adapters, values, marker keys), or does more
/// after its one write, and says which it wrote and which its undo took back (<see cref="RegistryWrites"/>), by the names the
/// registry backup reads them by. The engine hands it the change's writes before each Apply and Restore it makes, and null
/// after: called otherwise (DriftGuard), it reports nothing. A handler without this counts as one write
/// (<see cref="RegistryWrites.Whole"/>), made when its Apply returns and taken back when its Restore does.
/// </summary>
public interface IReportsRegistryWrites
{
    void ReportTo(RegistryWrites? writes);
}

/// <summary>
/// Thrown by a recording handler after it changed something: from Apply, the engine journals Snapshot, then rolls back;
/// from Restore, it journals Snapshot for the next undo to go on from.
/// </summary>
public sealed class RecordedFailureException(string message, JsonNode? snapshot) : Exception(message)
{
    public JsonNode? Snapshot { get; } = snapshot;
}

/// <summary>
/// Typed base for handlers. <typeparamref name="TSnapshot"/> is serialized into the journal,
/// so it must round-trip through <see cref="ZeroframeJson.Options"/>.
/// </summary>
public abstract class OperationHandler<TOp, TSnapshot>(PlatformContext platform) : IOperationHandler
    where TOp : Operation
{
    protected PlatformContext Platform { get; } = platform;

    public Type OperationType => typeof(TOp);

    public abstract string Describe(TOp op);
    public abstract OpEvaluation Evaluate(TOp op);
    public abstract TSnapshot Capture(TOp op);
    public abstract void Apply(TOp op);
    public abstract void Restore(TOp op, TSnapshot snapshot);

    string IOperationHandler.Describe(Operation op) => Describe((TOp)op);

    OpEvaluation IOperationHandler.Evaluate(Operation op) => Evaluate((TOp)op);

    JsonNode? IOperationHandler.Capture(Operation op) =>
        JsonSerializer.SerializeToNode(Capture((TOp)op), ZeroframeJson.Options);

    void IOperationHandler.Apply(Operation op) => Apply((TOp)op);

    void IOperationHandler.Restore(Operation op, JsonNode? snapshot)
    {
        var typed = snapshot.Deserialize<TSnapshot>(ZeroframeJson.Options)
            ?? throw new InvalidOperationException($"Journal entry for {Describe((TOp)op)} has no snapshot.");
        Restore((TOp)op, typed);
    }
}

public sealed class HandlerSet
{
    private readonly Dictionary<Type, IOperationHandler> _handlers;

    public HandlerSet(IEnumerable<IOperationHandler> handlers) =>
        _handlers = handlers.ToDictionary(h => h.OperationType);

    /// <param name="time">The clock handlers that write a date read; the system's when null.</param>
    public static HandlerSet CreateDefault(PlatformContext platform, TimeProvider? time = null) => new(
    [
        new Handlers.RegistryHandler(platform),
        new Handlers.ServiceHandler(platform),
        new Handlers.ScheduledTaskHandler(platform),
        new Handlers.AppxRemoveHandler(platform),
        new Handlers.OptionalFeatureHandler(platform),
        new Handlers.PowerPlanHandler(platform),
        new Handlers.PowerSettingHandler(platform),
        new Handlers.PowerActiveHandler(platform),
        new Handlers.NetAdapterPropertyHandler(platform),
        new Handlers.DevicePowerHandler(platform),
        new Handlers.SettingsPageVisibilityHandler(platform),
        new Handlers.RegistryFlagsHandler(platform),
        new Handlers.DirectXGlobalSettingHandler(platform),
        new Handlers.PointerHandler(platform),
        new Handlers.QosPolicyHandler(platform),
        new Handlers.MemoryAgentHandler(platform),
        new Handlers.IniHandler(platform),
        new Handlers.NvidiaSettingHandler(platform),
        new Handlers.MsiModeHandler(platform),
        new Handlers.DisplayRefreshHandler(platform),
        new Handlers.HibernationHandler(platform),
        new Handlers.FirewallRuleHandler(platform),
        new Handlers.DefenderExclusionHandler(platform),
        new Handlers.OneDriveHandler(platform),
        new Handlers.DriverUpdateHandler(platform),
        new Handlers.ServiceStopHandler(platform),
        new Handlers.PnpDeviceHandler(platform),
        new Handlers.UpdatePauseHandler(platform, time ?? TimeProvider.System),
    ]);

    public IOperationHandler For(Operation op) =>
        _handlers.TryGetValue(op.GetType(), out var handler)
            ? handler
            : throw new InvalidOperationException($"No handler for operation kind {op.GetType().Name}.");

    public bool Handles(Type operationType) => _handlers.ContainsKey(operationType);
}
