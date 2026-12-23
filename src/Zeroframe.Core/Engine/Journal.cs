using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Engine;

/// <summary><see cref="RolledBack"/>: undone by its own tweak's rollback during the apply, so it was never in effect for the user.</summary>
public enum EntryStatus { Pending, Applied, Failed, Reverted, RevertFailed, RolledBack }

/// <summary>
/// One mutation and the state it replaced. Saved with status Pending before the change runs,
/// so a crash mid-apply still leaves enough to undo it.
/// </summary>
public sealed class JournalEntry
{
    /// <summary>Position within the batch; undo runs in descending order.</summary>
    public required int Seq { get; init; }
    public required string TweakId { get; init; }
    public required int OpIndex { get; init; }
    public required string Description { get; init; }
    /// <summary>The exact operation that ran, so undo doesn't depend on the current catalog.</summary>
    public required Operation Operation { get; init; }
    /// <summary>Capture's; a recording handler replaces it with what its change made (<see cref="IRecordingHandler"/>).</summary>
    public JsonNode? Snapshot { get; set; }
    public required DateTimeOffset At { get; init; }
    public EntryStatus Status { get; set; }
    public string? Error { get; set; }

    public bool NeedsUndo => Status is EntryStatus.Pending or EntryStatus.Applied or EntryStatus.RevertFailed;
}

/// <summary>Who made a batch, and so who undoes it.</summary>
public enum BatchKind
{
    /// <summary>Tweaks the user applied from the app or the CLI, and scanner fixes: History, undo and setup's leftovers.</summary>
    Tweaks,
    /// <summary>A game session's changes, which Zeroframe's service undoes when the game closes.</summary>
    Session,
    /// <summary>The Windows Update pause test, which undoes itself when it ends.</summary>
    Probe,
}

public sealed class JournalBatch
{
    public required string Id { get; init; }
    public required DateTimeOffset CreatedAt { get; init; }
    public required string Machine { get; init; }
    public required string User { get; init; }
    public string? RestorePoint { get; set; }
    /// <summary>What the run added to the saved selection; null when it added nothing, and in batches older versions wrote.</summary>
    public SelectionEdit? Selection { get; init; }
    /// <summary><see cref="BatchKind.Tweaks"/> in batches older versions wrote.</summary>
    public BatchKind Kind { get; init; }
    /// <summary>The game session a <see cref="BatchKind.Session"/> batch belongs to; null for the other kinds.</summary>
    public string? SessionId { get; init; }
    /// <summary>
    /// The SID of the account that made the batch, whose profile its per-user changes are in; null in batches older versions
    /// wrote, which name the account only by <see cref="User"/>.
    /// </summary>
    public string? UserSid { get; init; }
    public List<JournalEntry> Entries { get; init; } = [];
}

/// <param name="Entries">Entries that took effect: those a failing tweak rolled back itself aren't counted.</param>
/// <param name="Active">Entries still in effect (applied, pending, or whose undo failed).</param>
public sealed record BatchSummary(string Id, DateTimeOffset CreatedAt, string? RestorePoint, int Entries, int Active, int Failed);

public interface IJournalStore
{
    void CreateBatch(JournalBatch batch);
    /// <summary>Inserts the entry, or updates its status, error and snapshot when it already exists.</summary>
    void SaveEntry(string batchId, JournalEntry entry);
    JournalBatch? Load(string id);
    /// <summary>
    /// The <see cref="BatchKind.Tweaks"/> batches, newest first: History, undo everything and setup never see a game
    /// session's changes, which Zeroframe's service undoes.
    /// </summary>
    IReadOnlyList<BatchSummary> List();

    /// <summary>The batches of one kind, newest first; with <paramref name="sessionId"/>, only that session's.</summary>
    IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null) => kind == BatchKind.Tweaks && sessionId is null ? List() : [];

    /// <summary>
    /// What the open game sessions hold, as the resource keys of their actions: a change of the app's or the CLI's that
    /// touches one of these waits until the game closes. Empty for a store without sessions.
    /// </summary>
    IReadOnlySet<string> SessionClaims() => new HashSet<string>(StringComparer.Ordinal);

    /// <summary>
    /// False for a store that doesn't read the journal (the CLI's without admin, the app's for reading tweaks while the database
    /// won't open): its empty lists don't mean Zeroframe made nothing.
    /// </summary>
    bool CanRead => true;
}

/// <summary>
/// A journal that refuses writes. Wraps <paramref name="store"/> to preserve <see cref="CanRead"/> (for checks such as
/// <see cref="TweakEngine.MadeElsewhere"/>) without risking mutations; <see cref="Empty"/> has no backing store.
/// </summary>
public sealed class ReadOnlyJournal(IJournalStore? store = null) : IJournalStore
{
    public static readonly ReadOnlyJournal Empty = new();

    public void CreateBatch(JournalBatch batch) => throw new InvalidOperationException("This engine only reads state.");

    public void SaveEntry(string batchId, JournalEntry entry) => throw new InvalidOperationException("This engine only reads state.");

    public JournalBatch? Load(string id) => store?.Load(id);

    public IReadOnlyList<BatchSummary> List() => store?.List() ?? [];

    public IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null) => store?.ListOf(kind, sessionId) ?? [];

    public IReadOnlySet<string> SessionClaims() => store?.SessionClaims() ?? EmptyClaims;

    public bool CanRead => store?.CanRead ?? false;

    private static readonly HashSet<string> EmptyClaims = new(StringComparer.Ordinal);
}

/// <summary>A tweak with changes still in effect.</summary>
/// <param name="Batches">The batches holding them, newest first.</param>
/// <param name="Entries">The changes, newest batch first.</param>
public sealed record AppliedTweak(string TweakId, IReadOnlyList<string> Batches, IReadOnlyList<JournalEntry> Entries);

public static class JournalStoreExtensions
{
    /// <summary>Every tweak with changes still in effect, in the order of its newest batch; batches that can't be read are skipped.</summary>
    public static IReadOnlyList<AppliedTweak> InEffect(this IJournalStore store) => store.InEffect(out _);

    /// <param name="unreadable">Batches skipped because they can't be read, such as one a newer Zeroframe wrote with an operation kind this one lacks.</param>
    public static IReadOnlyList<AppliedTweak> InEffect(this IJournalStore store, out IReadOnlyList<string> unreadable)
    {
        var applied = new List<AppliedTweak>();
        var skipped = new List<string>();
        unreadable = skipped;
        var byId = new Dictionary<string, (List<string> Batches, List<JournalEntry> Entries)>(StringComparer.Ordinal);
        foreach (var summary in store.List().Where(b => b.Active > 0))
        {
            JournalBatch? batch;
            try
            {
                batch = store.Load(summary.Id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                skipped.Add(summary.Id);
                continue;
            }
            foreach (var entry in batch?.Entries.Where(e => e.NeedsUndo) ?? [])
            {
                if (!byId.TryGetValue(entry.TweakId, out var tweak))
                {
                    byId[entry.TweakId] = tweak = ([], []);
                    applied.Add(new AppliedTweak(entry.TweakId, tweak.Batches, tweak.Entries));
                }
                if (!tweak.Batches.Contains(summary.Id))
                    tweak.Batches.Add(summary.Id);
                tweak.Entries.Add(entry);
            }
        }
        return applied;
    }
}
