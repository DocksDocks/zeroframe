using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;

namespace Zeroframe.Host;

internal sealed partial class HostMethods
{
    /// <summary>The saved selection, in this version's terms; null when none is saved.</summary>
    private Selection? SavedSelection() =>
        Stored<Selection>(SettingsStore.SelectionKey, "Your saved selection") is { } saved ? SelectionEditor.Upgrade(saved) : null;

    /// <summary>
    /// Saves the selection, as every method that changes it does: without the ids this version has no tweak for, such as an
    /// earlier version's pick of Microsoft Edge (<see cref="SelectionEditor.Clean"/>).
    /// </summary>
    private void SaveSelection(Selection selection) => Settings.Set(SettingsStore.SelectionKey, SelectionEditor.Clean(selection, Catalog));

    /// <summary>The saved selection, or the default when there is none or the database needs admin, with a warning saying so.</summary>
    private (Selection Selection, string? Warning) LoadSelection()
    {
        if (!_services.Elevated)
            return (new Selection(), "Showing the default selection: run Zeroframe as administrator to use yours.");
        return (SavedSelection() ?? new Selection(), null);
    }

    /// <summary>The tweaks the selection leaves out: its excludes, and the defaults that need one of them.</summary>
    private HashSet<string> LeftOut(Selection selection) =>
        selection.Exclude.Concat(SelectionResolver.Resolve(Catalog, selection).LeftOut.SelectMany(l => l.Tweaks).Select(t => t.Id))
            .ToHashSet(StringComparer.Ordinal);

    private async Task<SelectionChange> AnswerSetup(SetupAnswerParams p)
    {
        RequireAdmin();
        RequireIds([.. p.Remove, .. p.Keep], "Answer at least one choice.");
        foreach (var id in p.Remove.Concat(p.Keep))
        {
            if (!Find(id).AskInSetup)
                throw new RpcException("invalidParams", $"{Find(id).Title} isn't one of setup's choices.");
        }
        if (p.Remove.Intersect(p.Keep, StringComparer.Ordinal).FirstOrDefault() is { } both)
            throw new RpcException("invalidParams", $"{Find(both).Title} can't be both kept and removed.");
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited.
            RequireIdle();
            return Choose([.. p.Remove.Distinct(StringComparer.Ordinal)], [.. p.Keep.Distinct(StringComparer.Ordinal)]);
        });
    }

    private async Task<SelectionChange> SelectApp(SetSelectedParams p)
    {
        RequireAdmin();
        var tweak = Find(p.TweakId);
        if (tweak.Category != "apps")
            throw new RpcException("invalidParams", $"{tweak.Title} isn't an app.");
        // Only a package Windows lists can be picked, and not one Zeroframe keeps; a pick of one that is gone can still go.
        var id = tweak.Id;
        if (p.Selected && AppPackages.Package(tweak.Id) is { } package)
        {
            var others = (await Evaluated()).Apps;
            var app = others?.FirstOrDefault(o => o.Name.Equals(package, StringComparison.OrdinalIgnoreCase))
                ?? throw new RpcException("notFound", $"Windows doesn't list {package} on this PC. Check the Apps screen again.");
            if (app.Kept is { } kept)
                throw new RpcException("invalidParams", $"Zeroframe doesn't remove {package}. {kept}.");
            // Saved under Windows' own name, as the Apps screen names it.
            id = AppPackages.Id(app.Name);
        }
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited, and plan.apply saves the selection too.
            RequireIdle();
            return p.Selected ? Choose([id], []) : Choose([], [id]);
        });
    }

    /// <summary>
    /// Puts a tweak the selection leaves out back in, changing nothing on the PC: Optimize offers it for an applied tweak,
    /// whose switch is locked. What it needs joins it, as applying it would, and so do the tweaks leaving it out left out.
    /// </summary>
    private async Task<SelectionChange> SelectTweak(IdParams p)
    {
        RequireAdmin();
        var tweak = Find(p.Id);
        if (tweak.Category == "apps")
            throw new RpcException("invalidParams", $"{tweak.Title} is an app: select it on the Apps screen.");
        var picks = ResolvePicks([tweak.Id]);
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited.
            RequireIdle();
            var before = Chosen(SavedSelection() ?? new Selection());
            List<string> added = [.. picks.Tweaks.Select(t => t.Id).Where(id => !before.Contains(id))];
            if (added.Count == 0)
                return new SelectionChange([], []);
            ChooseIds(added, []);
            var after = Chosen(SavedSelection()!);
            return new SelectionChange([], Titles(Catalog.Tweaks.Select(t => t.Id).Where(id => id != tweak.Id && after.Contains(id) && !before.Contains(id))));
        });
    }

    private HashSet<string> Chosen(Selection selection) =>
        SelectionResolver.Resolve(Catalog, selection).Tweaks.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);

    /// <summary>
    /// Saves picks in the selection. Leaving a tweak out leaves out the selected tweaks that need it; picking it brings back
    /// the ones that leaving it out had left out. Runs in the core lane.
    /// </summary>
    private SelectionChange Choose(IReadOnlyCollection<string> include, IReadOnlyCollection<string> exclude)
    {
        var (leftOut, back) = ChooseIds(include, exclude);
        return new SelectionChange(Titles(leftOut.Keys), Titles(back));
    }

    /// <summary>
    /// Choose, by id: the selected tweaks left out with the excludes, each with those of them it needs, which the selection
    /// keeps (<see cref="Selection.BackWith"/>), and those back with the includes.
    /// </summary>
    private (OrderedDictionary<string, string[]> LeftOut, IReadOnlyList<string> Back) ChooseIds(IReadOnlyCollection<string> include,
        IReadOnlyCollection<string> exclude)
    {
        var saved = SavedSelection() ?? new Selection();
        var leftOut = new OrderedDictionary<string, string[]>(StringComparer.Ordinal);
        if (exclude.Count > 0)
        {
            var resolved = Resolve(saved);
            foreach (var need in exclude)
            {
                foreach (var dependent in SelectionEditor.Dependents(resolved, need).Except(exclude))
                    leftOut[dependent] = leftOut.TryGetValue(dependent, out var needs) ? [.. needs, need] : [need];
            }
        }
        var back = SelectionEditor.Back(saved, include);
        var updated = SelectionEditor.Modify(saved, Catalog, [.. include, .. back], exclude, leftOut: leftOut);
        Resolve(updated);
        SaveSelection(updated);
        return (leftOut, back);
    }

    private List<string> Titles(IEnumerable<string> ids) => ids.Select(id => Catalog.Find(id)!.Title).ToList();

    /// <summary>
    /// Takes what an undone run added to the saved selection back out, so setup doesn't make its changes again: defaults
    /// stay defaults, and setup asks about its choices again. A tweak picked since that needs one the run took out of
    /// the excludes keeps it out of them. A selection this version can't read stays as it is, so the undo still finishes.
    /// </summary>
    /// <param name="undone">Tweaks of the batch an earlier undo took out of effect, which stay as they are: undoing one alone
    /// left it out already, and it may have been picked again since, by a later run or after a retried undo. So do the
    /// tweaks a later run still has in effect: picking one this run had brought back changed nothing in the selection, so
    /// only this run's edit holds it.</param>
    /// <param name="elsewhere">Tweaks this undo left in effect for another account or because a newer batch touches their settings (<see cref="Elsewhere"/>), which
    /// stay too.</param>
    private void TakeBack(SqliteJournalStore store, JournalBatch batch, IReadOnlySet<string> undone, IReadOnlySet<string> elsewhere)
    {
        if (batch.Selection is not { } recorded)
            return;
        var kept = AppliedSince(store, batch.Id);
        kept.UnionWith(undone);
        kept.UnionWith(elsewhere);
        var edit = new SelectionEdit([.. recorded.Included.Except(kept)], [.. recorded.Unexcluded.Except(kept)]);
        Selection? saved;
        try
        {
            saved = SavedSelection();
        }
        catch (RpcException e) when (e.Code == "storage")
        {
            return;
        }
        if (saved is null)
            return;
        // A run from before a split made the new tweak's change under the old one, so it goes back out with the old one,
        // unless it's picked on its own.
        var split = SelectionEditor.SplitOff(Catalog, edit.Unexcluded, batch.Entries).Where(id => !saved.Include.Contains(id) && !kept.Contains(id));
        edit = edit with { Unexcluded = [.. edit.Unexcluded, .. split] };
        var updated = SelectionEditor.TakeBack(saved, edit);
        if (SelectionResolver.Resolve(Catalog, updated).Errors.Count > 0)
            updated = SelectionEditor.TakeBack(saved, edit with { Unexcluded = [] });
        SaveSelection(updated);
    }

    /// <summary>Tweaks with changes still in effect from runs after the batch; batches that can't be read are skipped.</summary>
    private static HashSet<string> AppliedSince(SqliteJournalStore store, string batchId)
    {
        var later = store.List().TakeWhile(b => b.Id != batchId).Select(b => b.Id).ToHashSet(StringComparer.Ordinal);
        return store.InEffect().Where(t => t.Batches.Any(later.Contains)).Select(t => t.TweakId).ToHashSet(StringComparer.Ordinal);
    }

    /// <summary>Leaves undone tweaks out of setup, with the selected tweaks that need them; those of them setup chose until now.</summary>
    /// <param name="batch">The batch they were undone from, which names the app packages they removed.</param>
    private List<LeftOutTweak> LeaveOut(IReadOnlyCollection<string> ids, JournalBatch batch)
    {
        // Undoing a tweak from before a split undid the new tweak's change with it.
        ids = [.. ids, .. SelectionEditor.SplitOff(Catalog, ids, batch.Entries)];
        var saved = SavedSelection() ?? new Selection();
        var chosen = Chosen(saved);
        var drop = ids.Where(chosen.Contains).ToList();
        // One that leaving another out left out already is out on purpose now, so picking that other again leaves it out.
        var recorded = ids.Where(id => !chosen.Contains(id) && saved.BackWith.ContainsKey(id)).ToList();
        if (drop.Count + recorded.Count == 0)
            return [];
        // Selecting an app again, or applying a tweak again, brings back what leaving it out left out (Back), so those need
        // no step of their own. An undone tweak does, even one that needs another undone with it.
        var leftOut = ChooseIds([], [.. drop, .. recorded]).LeftOut;
        return [.. drop.Concat(leftOut.Keys).Select(id => Catalog.Find(id)!)
            .Select(t => new LeftOutTweak(t.Id, Title(t, batch.Entries), t.Category, leftOut.TryGetValue(t.Id, out var needs) ? needs[0] : null))];
    }
}
