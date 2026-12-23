using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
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
        if (exclude.Count > 0)
            Resolve(saved);
        var (updated, leftOut, back) = SelectionEditor.Choose(saved, Catalog, include, exclude);
        Resolve(updated);
        SaveSelection(updated);
        return (leftOut, back);
    }

    private List<string> Titles(IEnumerable<string> ids) => ids.Select(id => Catalog.Find(id)!.Title).ToList();

    /// <summary>Leaves undone tweaks out of setup, with the selected tweaks that need them; those of them setup chose until now.</summary>
    /// <param name="batch">The batch they were undone from, which names the app packages they removed.</param>
    private List<LeftOutTweak> LeaveOut(IReadOnlyCollection<string> ids, JournalBatch batch) =>
        [.. RevertSelection.LeaveOut(Catalog, Settings, ids, batch)
            .Select(t => new LeftOutTweak(t.Id, t.Title, t.Category, t.BackWith))];
}
