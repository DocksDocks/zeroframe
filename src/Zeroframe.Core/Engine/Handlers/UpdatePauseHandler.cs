using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Existed">The value was there when the session started: someone else's pause, which is never touched.</param>
/// <param name="Written">The date Zeroframe wrote; null when it wrote nothing to this value.</param>
/// <param name="Planned">
/// The date Capture chose for an absent value, so an apply killed before it journaled what it wrote is still undone: a value
/// that holds it is ours. Null for one that existed, and once Apply found the value set by someone else.
/// </param>
public sealed record PauseValue(string Name, bool Existed, string? Written, string? Planned = null);

/// <param name="Ancestor">When the policy key didn't exist, its deepest ancestor that did, so undo removes the keys it made.</param>
public sealed record UpdatePauseSnapshot(PauseValue[] Values, string? Ancestor);

/// <summary>
/// Pauses Windows Update for a game session with the Group Policy start dates the Policy CSP documents
/// (PauseQualityUpdatesStartTime, PauseFeatureUpdatesStartTime: a string, yyyy-mm-dd; Windows pauses for 35 days from it).
/// Only values that are absent are written, with the local date Capture read, and the journal keeps what was written: a pause
/// set before is never overwritten, a second batch or midnight never writes again, and undo deletes only a value that still
/// holds the date written, or the date planned when the apply died before the journal said what it wrote. Each date written
/// is a registry write of its own (<see cref="IReportsRegistryWrites"/>), named by its value. https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-update#pausequalityupdatesstarttime
/// </summary>
public sealed class UpdatePauseHandler(PlatformContext platform, TimeProvider time)
    : OperationHandler<UpdatePauseOp, UpdatePauseSnapshot>(platform), IRecordingHandler, IOwnershipCheck, IReportsRegistryWrites
{
    internal const string PolicyKey = @"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
    internal const string QualityValue = "PauseQualityUpdatesStartTime";
    internal const string FeatureValue = "PauseFeatureUpdatesStartTime";

    private const string NeedsSnapshot = "The Windows Update pause needs its snapshot: the engine makes and undoes it as a recording handler.";

    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    private IRegistry Registry => Platform.Registry;

    /// <summary>The values the operation writes, quality updates' first.</summary>
    internal static IReadOnlyList<string> Values(UpdatePauseOp op) =>
        [.. new[] { (op.Quality, QualityValue), (op.Feature, FeatureValue) }.Where(v => v.Item1).Select(v => v.Item2)];

    public override string Describe(UpdatePauseOp op) =>
        $"Windows Update: {(op.Quality && op.Feature ? "quality and feature updates" : op.Quality ? "quality updates" : "feature updates")} paused for the game session";

    /// <summary>In place while every value is set, to any date: a pause someone else set already pauses, and is left as it is.</summary>
    public override OpEvaluation Evaluate(UpdatePauseOp op)
    {
        var names = Values(op);
        if (names.Count == 0)
            return OpEvaluation.NotApplicable("Nothing to pause");
        var current = names.Select(n => (Name: n, Value: Registry.Get(RegHive.HKLM, PolicyKey, n))).ToList();
        return OpEvaluation.Of(current.All(c => c.Value is not null),
            string.Join(", ", current.Select(c => $"{c.Name} = {c.Value?.Display() ?? "(absent)"}")), "paused from today");
    }

    /// <summary>
    /// What is there, and the date to write where nothing is: journaled before Apply writes it, so undo knows the value is
    /// ours even when the process dies before the journal records what was written.
    /// </summary>
    public override UpdatePauseSnapshot Capture(UpdatePauseOp op)
    {
        // The CSP's format, in the PC's own time zone: the pause starts today where the user is.
        var today = time.GetLocalNow().ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
        return new(
            [.. Values(op).Select(n => Registry.Get(RegHive.HKLM, PolicyKey, n) is null ? new PauseValue(n, false, null, today) : new PauseValue(n, true, null))],
            Registry.KeyExists(RegHive.HKLM, PolicyKey) ? null : DeepestExistingAncestor());
    }

    public override void Apply(UpdatePauseOp op) => throw new InvalidOperationException(NeedsSnapshot);

    public override void Restore(UpdatePauseOp op, UpdatePauseSnapshot snapshot) => throw new InvalidOperationException(NeedsSnapshot);

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured)
    {
        var s = Read(captured);
        var values = s.Values.ToList();
        for (var i = 0; i < values.Count; i++)
        {
            // Capture's date, not the clock's: midnight between the two doesn't change what the journal planned.
            if (values[i].Planned is not { } planned)
                continue;
            if (Registry.Get(RegHive.HKLM, PolicyKey, values[i].Name) is not null)
            {
                // Set by someone since Capture: theirs, so undo leaves it.
                values[i] = values[i] with { Planned = null };
                continue;
            }
            try
            {
                Registry.Set(RegHive.HKLM, PolicyKey, values[i].Name, RegValue.String(planned));
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // What was written so far, so the rollback deletes it.
                throw new RecordedFailureException(e.Message, Write(s with { Values = [.. values] }));
            }
            values[i] = values[i] with { Written = planned };
            _writes?.Wrote(values[i].Name);
        }
        return new AppliedChange(Write(s with { Values = [.. values] }), RestartNeeded: false);
    }

    /// <summary>
    /// Deletes each value that still holds the date Zeroframe wrote, then the keys it made; a value someone changed since is
    /// left, and said so. A value a Pending entry only planned, which an apply may have written before it died, is deleted
    /// when it holds the planned date and otherwise left quietly: nothing says it was ever written.
    /// </summary>
    RestoreOutcome IRecordingHandler.Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
    {
        var s = Read(snapshot);
        var changed = new List<string>();
        foreach (var value in s.Values)
        {
            if (Ours(value) is not { } date)
                continue;
            switch (Registry.Get(RegHive.HKLM, PolicyKey, value.Name))
            {
                case null:
                    break;
                case var current when Holds(current, date):
                    Registry.Delete(RegHive.HKLM, PolicyKey, value.Name);
                    break;
                default:
                    if (value.Written is not null)
                        changed.Add(value.Name);
                    break;
            }
            // Deleted, gone already, or someone's date since: Zeroframe's is no longer in effect.
            _writes?.Undid(value.Name);
        }
        // The keys the pause made: taken back once they are deleted, or left to what else they hold.
        if (s.Ancestor is { } ancestor)
            RegistryHandler.PruneCreatedKeys(Registry, RegHive.HKLM, PolicyKey, ancestor);
        foreach (var value in s.Values)
            _writes?.Undid(RegistryWrites.KeysOf(value.Name));
        return changed.Count == 0 ? new RestoreOutcome() : new RestoreOutcome(Kept: $"{string.Join(" and ", changed)} changed since; left as it is.");
    }

    /// <summary>Ours while any value still holds the date Zeroframe wrote, whatever today is.</summary>
    public bool IsStillOurs(Operation op, JsonNode? snapshot) =>
        Read(snapshot).Values.Any(v => Ours(v) is { } date && Registry.Get(RegHive.HKLM, PolicyKey, v.Name) is { } current && Holds(current, date));

    /// <summary>The date that marks the value as Zeroframe's: the one written, or, until Apply says what it wrote, the one planned.</summary>
    private static string? Ours(PauseValue value) => value.Written ?? (value.Existed ? null : value.Planned);

    private static bool Holds(RegValue current, string written) =>
        current.Kind == RegKind.String && current.ToNative() is string text && text == written;

    private string DeepestExistingAncestor()
    {
        for (var current = Parent(PolicyKey); current.Length > 0; current = Parent(current))
        {
            if (Registry.KeyExists(RegHive.HKLM, current))
                return current;
        }
        return "";
    }

    private static string Parent(string path) => path.LastIndexOf('\\') is var i and >= 0 ? path[..i] : "";

    private static UpdatePauseSnapshot Read(JsonNode? snapshot) =>
        snapshot.Deserialize<UpdatePauseSnapshot>(ZeroframeJson.Options)
        ?? throw new InvalidOperationException("The Windows Update pause's journal entry has no snapshot.");

    private static JsonNode? Write(UpdatePauseSnapshot snapshot) => JsonSerializer.SerializeToNode(snapshot, ZeroframeJson.Options);
}
