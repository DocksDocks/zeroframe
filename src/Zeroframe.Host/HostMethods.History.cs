using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;

namespace Zeroframe.Host;

internal sealed partial class HostMethods
{
    private IReadOnlyList<HistoryBatch> ListHistory()
    {
        var store = new SqliteJournalStore(Database);
        return ListHistory(store, Catalog, _services.Backups);
    }

    internal static IReadOnlyList<HistoryBatch> ListHistory(IJournalStore store, TweakCatalog catalog, TweakEngine engine) =>
        ListHistory(store, catalog, engine.BackupFolder);

    internal static IReadOnlyList<HistoryBatch> ListHistory(IJournalStore store, TweakCatalog catalog, IRegistryBackups backups) =>
        ListHistory(store, catalog, id => backups.Find(id, RegistryBackup.FileName));

    private static IReadOnlyList<HistoryBatch> ListHistory(IJournalStore store, TweakCatalog catalog, Func<string, string?> backupFolder)
    {
        var batches = new List<HistoryBatch>();
        foreach (var summary in store.List())
        {
            JournalBatch? batch;
            try
            {
                batch = store.Load(summary.Id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                batch = null;
            }
            // A readable batch's display and confirmation token describe exactly the same loaded entries, even when
            // another writer changed it after List. Failed entries count; apply's own rolled-back entries do not.
            var entries = batch?.Entries.Where(e => e.Status != EntryStatus.RolledBack).ToList();
            var changes = entries?.Count ?? summary.Entries;
            if (changes == 0)
                continue;
            var active = entries?.Count(e => e.NeedsUndo) ?? summary.Active;
            var failed = entries?.Count(e => e.Status is EntryStatus.Failed or EntryStatus.RevertFailed) ?? summary.Failed;
            var status = active == 0 ? HistoryStatus.Reverted : active == changes ? HistoryStatus.Applied : HistoryStatus.Partial;
            var tweaks = (entries ?? [])
                .GroupBy(e => e.TweakId, StringComparer.Ordinal)
                .Select(g => new HistoryTweak(g.Key,
                    catalog.Find(g.Key) is { } tweak ? Title(tweak, g) : g.First().Description,
                    g.Count(),
                    g.Count(e => e.NeedsUndo),
                    g.Count(e => e.Status == EntryStatus.RevertFailed),
                    g.Any(DriverUpdateHandler.StaysOnUndo),
                    g.Count(DriverUpdateHandler.KeptOnUndo),
                    TweakEngine.DependentUndoIds(catalog, batch!, new HashSet<string>([g.Key], StringComparer.Ordinal))))
                .ToList();
            batches.Add(new HistoryBatch(batch?.Id ?? summary.Id, batch?.CreatedAt ?? summary.CreatedAt,
                (batch is null ? summary.RestorePoint : batch.RestorePoint) is not null, status,
                changes, active, failed, batch is not null, tweaks, batch is null ? null : LastEntry(batch), backupFolder(summary.Id)));
        }
        return batches;
    }

    private static int LastEntry(JournalBatch batch) => batch.Entries.Count == 0 ? -1 : batch.Entries.Max(e => e.Seq);

    private static RpcException HistoryChanged() =>
        new("historyChanged", "The undo history changed after confirmation. Refresh History and try again.");

    private static void RequireExtent(JournalBatch batch, int lastEntry)
    {
        if (LastEntry(batch) != lastEntry)
            throw HistoryChanged();
    }

    private static void RequireBatchExtent(string batchId, int? lastEntry)
    {
        if (string.IsNullOrWhiteSpace(batchId) || lastEntry < -1)
            throw new RpcException("invalidParams", "Undo needs a batch id and a valid confirmed history extent.");
    }

    private static JournalBatch ConfirmedBatch(SqliteJournalStore store, string batchId, int lastEntry)
    {
        var batch = Load(store, batchId) ?? throw new RpcException("notFound", $"Zeroframe has no batch \"{batchId}\".");
        if (TweakEngine.RevertRefusal(batch) is { } refusal)
            throw new RpcException("invalidParams", refusal);
        RequireExtent(batch, lastEntry);
        return batch;
    }

    private IReadOnlyList<RevertDependent> Dependents(JournalBatch batch, IReadOnlyList<string> ids) =>
        [.. ids.Select(id => new RevertDependent(id,
            Catalog.Find(id) is { } tweak ? Title(tweak, batch.Entries)
                : batch.Entries.First(e => e.TweakId == id).Description))];

    /// <summary>A tweak's title in History: one that removed another app package names it as Windows did, which the undo snapshots keep.</summary>
    private static string Title(Tweak tweak, IEnumerable<JournalEntry> entries) =>
        AppPackages.Named(tweak, entries.Where(e => e.TweakId == tweak.Id).Select(AppPackages.RemovedName).FirstOrDefault(n => n is not null)).Title;

    private Task<RevertSummary> RevertBatch(RevertParams p)
    {
        RequireBatchExtent(p.BatchId, p.LastEntry);
        if (p.TweakIds is not null)
            RequireIds(p.TweakIds, "Pick at least one tweak to undo.");
        return RunUndo(p.BatchId, p.TweakIds, () =>
        {
            var store = new SqliteJournalStore(Database);
            var batch = ConfirmedBatch(store, p.BatchId, p.LastEntry);
            var only = p.TweakIds?.ToHashSet(StringComparer.Ordinal);
            var platform = _services.Platform();
            HashSet<string>? expanded = null;
            if (only is not null)
            {
                expanded = new HashSet<string>(only, StringComparer.Ordinal);
                expanded.UnionWith(TweakEngine.DependentUndoIds(Catalog, batch, only));
            }
            using var hold = Hold(() => LeaseHold.Revert(Database, LeaseHolder,
                batch.Entries.Where(e => e.NeedsUndo && (expanded is null || expanded.Contains(e.TweakId))), _services.Time));
            // A concurrent apply may have appended entries before acquisition. Never restore beyond the confirmed
            // scope or continue under the old resource set; ordinary undo of existing entries may safely shrink it.
            batch = ConfirmedBatch(store, p.BatchId, p.LastEntry);
            var undoneBefore = Undone(batch);
            var result = ChangeEngine(platform, hold.Journal(store)).Revert(batch, new RevertOptions { TweakIds = only });
            // Undoing a tweak by name, or a batch of that one tweak, says the user doesn't want it: setup leaves it out rather than
            // make the change again. Undoing a run of several tweaks only rolls that run back, with what it added to the selection.
            // A tweak whose change stays for another account to undo is still in effect, so its place in the selection stays too.
            var elsewhere = Elsewhere(result);
            IReadOnlyCollection<string> undone = only ?? [.. batch.Entries.Where(e => e.Status != EntryStatus.RolledBack).Select(e => e.TweakId).Distinct()];
            var leftOut = only is not null || undone.Count == 1 ? LeaveOut([.. undone.Where(id => !elsewhere.Contains(id))], batch) : [];
            if (only is null)
                TakeBack(store, batch, undoneBefore, elsewhere);
            return new RevertSummary(result.Restored, [.. result.Errors.Select(hold.ExplainUndo)], leftOut,
                result.RestartExplorer ? ExplorerRestart.Run(platform) : null, result.Kept, [.. result.OtherAccounts.Select(c => c.Text)], result.RebootNeeded,
                Dependents(batch, result.SucceededDependents), Dependents(batch, result.FailedDependents));
        });
    }

    /// <summary>Tweaks still in effect due to a different account or possible overlap with newer journal entries.</summary>
    private static HashSet<string> Elsewhere(RevertResult result) =>
        result.OtherAccounts.Select(c => c.TweakId).Concat(result.BlockedByNewerBatches).ToHashSet(StringComparer.Ordinal);

    /// <summary>The batch's tweaks whose every change was undone already; read before the next undo changes that.</summary>
    private static HashSet<string> Undone(JournalBatch batch) =>
        batch.Entries.Where(e => e.Status != EntryStatus.RolledBack)
            .GroupBy(e => e.TweakId, StringComparer.Ordinal)
            .Where(g => g.All(e => e.Status == EntryStatus.Reverted))
            .Select(g => g.Key)
            .ToHashSet(StringComparer.Ordinal);

    /// <summary>Preflights the entire current active set under one global lease before restoring any snapshot.</summary>
    private Task<RevertSummary> RevertAll(RevertAllParams p)
    {
        if (p.Batches is null)
            throw new RpcException("invalidParams", "Undo everything needs the confirmed history batches.");
        var confirmed = new Dictionary<string, int?>(StringComparer.Ordinal);
        foreach (var extent in p.Batches)
        {
            if (extent is null)
                throw new RpcException("invalidParams", "Undo everything has an invalid batch extent.");
            RequireBatchExtent(extent.BatchId, extent.LastEntry);
            if (!confirmed.TryAdd(extent.BatchId, extent.LastEntry))
                throw new RpcException("invalidParams", "Undo everything must not repeat a batch id.");
        }
        return RunUndo(null, null, () =>
        {
            using var hold = Hold(() => LeaseHold.RevertAll(Database, LeaseHolder, _services.Time));
            var store = new SqliteJournalStore(Database);
            var batches = new List<JournalBatch>();
            var errors = new List<string>();
            foreach (var summary in store.List().Where(b => b.Active > 0))
            {
                if (!confirmed.TryGetValue(summary.Id, out var extent))
                    throw HistoryChanged();
                JournalBatch? batch;
                try
                {
                    batch = Load(store, summary.Id);
                }
                catch (RpcException e) when (e.Code == "storage")
                {
                    if (extent is not null)
                        throw HistoryChanged();
                    errors.Add(e.Message);
                    continue;
                }
                // A confirmed batch may now be absent or fully undone, but nothing newly active may join this undo.
                if (batch is null || !batch.Entries.Any(e => e.NeedsUndo))
                    continue;
                if (extent is null)
                    throw HistoryChanged();
                RequireExtent(batch, extent.Value);
                if (TweakEngine.RevertRefusal(batch) is { } refusal)
                    throw new RpcException("invalidParams", refusal);
                batches.Add(batch);
            }
            var options = new RevertOptions { RunId = Guid.NewGuid().ToString("N") };
            var platform = _services.Platform();
            var engine = ChangeEngine(platform, hold.Journal(store));
            var restored = 0;
            var kept = new List<string>();
            var otherAccounts = new List<string>();
            var restartExplorer = false;
            var restartWindows = false;
            // List already orders newest first. Restore only these prevalidated loaded snapshots.
            foreach (var batch in batches)
            {
                var undoneBefore = Undone(batch);
                var result = engine.Revert(batch, options);
                TakeBack(store, batch, undoneBefore, Elsewhere(result));
                restored += result.Restored;
                errors.AddRange(result.Errors.Select(hold.ExplainUndo));
                kept.AddRange(result.Kept);
                otherAccounts.AddRange(result.OtherAccounts.Select(c => c.Text));
                restartExplorer |= result.RestartExplorer;
                restartWindows |= result.RebootNeeded;
            }
            return new RevertSummary(restored, errors, [], restartExplorer ? ExplorerRestart.Run(platform) : null,
                kept, otherAccounts, restartWindows, [], []);
        });
    }

    private static JournalBatch? Load(SqliteJournalStore store, string id)
    {
        try
        {
            return store.Load(id);
        }
        catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
        {
            throw new RpcException("storage", $"Batch {id} can't be read here: another Zeroframe version may have written it.");
        }
    }

    /// <summary>
    /// An undo, which finishes before it replies. changes.status reports it from when it starts until the next one, and
    /// undo.finished says how it ended, for a page that loaded again meanwhile and so waits for no reply.
    /// </summary>
    /// <param name="batchId">The batch it undoes; null for every batch.</param>
    /// <param name="tweakIds">Only these tweaks of the batch; null for all of them.</param>
    private async Task<RevertSummary> RunUndo(string? batchId, IReadOnlyList<string>? tweakIds, Func<RevertSummary> work)
    {
        RequireAdmin();
        BeginChange();
        var undo = new UndoStatus(batchId, tweakIds, true, null, null);
        lock (_statusGate)
            _undo = undo;
        try
        {
            var summary = await Run(work);
            undo = undo with { Running = false, Summary = summary };
            return summary;
        }
        catch (Exception e)
        {
            // Out of memory too: the app goes on after it (App.OnDispatcherUnhandledException), so the undo must still end.
            undo = undo with { Running = false, Error = RpcDispatcher.ErrorOf(e) };
            throw;
        }
        finally
        {
            EndChange();
            lock (_statusGate)
                _undo = undo;
            _publish(RpcContract.UndoFinishedEvent, undo);
        }
    }
}
