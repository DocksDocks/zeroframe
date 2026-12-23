using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Engine;

/// <summary>A tweak setup leaves out after undo, with where to pick it again.</summary>
/// <param name="Category">"apps" for an app, picked again on the Apps screen; any other tweak is applied again on its own,
/// unless it comes back with another.</param>
/// <param name="BackWith">The listed tweak it needs, by id: selecting or applying it again brings this one back into setup too.
/// Null for a tweak picked again on its own.</param>
public sealed record LeftOutTweakInfo(string Id, string Title, string Category, string? BackWith);

/// <summary>Selection updates shared by the app host and CLI when undoing tweaks or batches.</summary>
public static class RevertSelection
{
    /// <summary>The batch's distinct tweak ids, excluding entries rolled back during apply.</summary>
    public static HashSet<string> BatchTweaks(JournalBatch batch) =>
        batch.Entries.Where(e => e.Status != EntryStatus.RolledBack)
            .Select(e => e.TweakId)
            .ToHashSet(AppPackages.IdComparer);

    /// <summary>The batch's tweaks whose every change was undone already; read before the next undo changes that.</summary>
    public static HashSet<string> Undone(JournalBatch batch) =>
        batch.Entries.Where(e => e.Status != EntryStatus.RolledBack)
            .GroupBy(e => e.TweakId, AppPackages.IdComparer)
            .Where(g => g.All(e => e.Status == EntryStatus.Reverted))
            .Select(g => g.Key)
            .ToHashSet(AppPackages.IdComparer);

    /// <summary>Tweaks still in effect due to a different account or possible overlap with newer journal entries.</summary>
    public static HashSet<string> Elsewhere(RevertResult result) =>
        result.OtherAccounts.Select(c => c.TweakId).Concat(result.BlockedByNewerBatches).ToHashSet(AppPackages.IdComparer);

    /// <summary>Tweaks with changes still in effect from runs after the batch; batches that can't be read are skipped.</summary>
    public static HashSet<string> AppliedSince(IJournalStore store, string batchId)
    {
        var later = store.List().TakeWhile(b => b.Id != batchId).Select(b => b.Id).ToHashSet(StringComparer.Ordinal);
        return store.InEffect().Where(t => t.Batches.Any(later.Contains)).Select(t => t.TweakId).ToHashSet(AppPackages.IdComparer);
    }

    /// <summary>A tweak's title in History: one that removed another app package names it as Windows did, which the undo snapshots keep.</summary>
    public static string Title(TweakCatalog catalog, Tweak tweak, IEnumerable<JournalEntry> entries)
    {
        _ = catalog;
        return AppPackages.Named(tweak, entries.Where(e => AppPackages.IdComparer.Equals(e.TweakId, tweak.Id)).Select(AppPackages.RemovedName).FirstOrDefault(n => n is not null)).Title;
    }

    /// <summary>
    /// Takes what an undone run added to the saved selection back out, so setup doesn't make its changes again: defaults
    /// stay defaults, and setup asks about its choices again. A tweak picked since that needs one the run took out of
    /// the excludes keeps it out of them. A selection this version can't read stays as it is, so the undo still finishes.
    /// </summary>
    /// <param name="undoneBefore">Tweaks of the batch an earlier undo took out of effect, which stay as they are: undoing one alone
    /// left it out already, and it may have been picked again since, by a later run or after a retried undo. So do the
    /// tweaks a later run still has in effect: picking one this run had brought back changed nothing in the selection, so
    /// only this run's edit holds it.</param>
    /// <param name="elsewhere">Tweaks this undo left in effect for another account or because a newer batch touches their settings
    /// (<see cref="Elsewhere"/>), which stay too.</param>
    public static void TakeBack(TweakCatalog catalog, IJournalStore store, SettingsStore settings, JournalBatch batch,
        IReadOnlySet<string> undoneBefore, IReadOnlySet<string> elsewhere)
    {
        if (batch.Selection is not { } recorded)
            return;
        var kept = AppliedSince(store, batch.Id);
        kept.UnionWith(undoneBefore);
        kept.UnionWith(elsewhere);
        var edit = new SelectionEdit([.. recorded.Included.Except(kept, AppPackages.IdComparer)],
            [.. recorded.Unexcluded.Except(kept, AppPackages.IdComparer)]);
        Selection? saved;
        try
        {
            saved = settings.Get<Selection>(SettingsStore.SelectionKey) is { } loaded ? SelectionEditor.Upgrade(loaded) : null;
        }
        catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
        {
            return;
        }
        if (saved is null)
            return;
        // A run from before a split made the new tweak's change under the old one, so it goes back out with the old one,
        // unless it's picked on its own.
        var split = SelectionEditor.SplitOff(catalog, edit.Unexcluded, batch.Entries)
            .Where(id => !saved.Include.Contains(id, AppPackages.IdComparer) && !kept.Contains(id));
        edit = edit with { Unexcluded = [.. edit.Unexcluded, .. split] };
        var updated = SelectionEditor.TakeBack(saved, edit);
        if (SelectionResolver.Resolve(catalog, updated).Errors.Count > 0)
            updated = SelectionEditor.TakeBack(saved, edit with { Unexcluded = [] });
        settings.Set(SettingsStore.SelectionKey, SelectionEditor.Clean(updated, catalog));
    }

    /// <summary>
    /// Leaves undone tweaks out of setup, with the selected tweaks that need them; those of them setup chose until now. A
    /// selection this version can't read or resolve stays as it is, so the undo still finishes.
    /// </summary>
    /// <param name="batch">The batch they were undone from, which names the app packages they removed.</param>
    public static List<LeftOutTweakInfo> LeaveOut(TweakCatalog catalog, SettingsStore settings, IReadOnlyCollection<string> ids,
        JournalBatch batch)
    {
        // Undoing a tweak from before a split undid the new tweak's change with it.
        ids = [.. ids.Distinct(AppPackages.IdComparer), .. SelectionEditor.SplitOff(catalog, ids, batch.Entries)];
        Selection? loaded;
        try
        {
            loaded = settings.Get<Selection>(SettingsStore.SelectionKey);
        }
        catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
        {
            return [];
        }
        var saved = loaded is not null ? SelectionEditor.Upgrade(loaded) : new Selection();
        var resolved = SelectionResolver.Resolve(catalog, saved);
        var chosen = resolved.Tweaks.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);
        var drop = ids.Where(chosen.Contains).ToList();
        // One that leaving another out left out already is out on purpose now, so picking that other again leaves it out.
        var recorded = ids.Where(id => !chosen.Contains(id) && saved.BackWith.ContainsKey(id)).ToList();
        if (drop.Count + recorded.Count == 0)
            return [];
        if (resolved.Errors.Count > 0)
            return [];
        // Selecting an app again, or applying a tweak again, brings back what leaving it out left out (Back), so those need
        // no step of their own. An undone tweak does, even one that needs another undone with it.
        var (updated, leftOut, _) = SelectionEditor.Choose(saved, catalog, [], [.. drop, .. recorded]);
        var updatedResolved = SelectionResolver.Resolve(catalog, updated);
        if (updatedResolved.Errors.Count > 0)
            return [];
        settings.Set(SettingsStore.SelectionKey, SelectionEditor.Clean(updated, catalog));
        return [.. drop.Concat(leftOut.Keys).Select(id => catalog.Find(id)!)
            .Select(t => new LeftOutTweakInfo(t.Id, Title(catalog, t, batch.Entries), t.Category, leftOut.TryGetValue(t.Id, out var needs) ? needs[0] : null))];
    }
}
