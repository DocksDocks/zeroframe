using System.Text.Json;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Catalog;

/// <summary>
/// Which tweaks to apply: every Safe-tier tweak in the chosen profiles, plus explicit includes,
/// minus explicit excludes. This is also the format of an exported profile file.
/// </summary>
public sealed record Selection
{
    /// <summary>
    /// The version this Zeroframe writes, and a new selection's; <see cref="SelectionEditor.Upgrade"/> reads the older ones.
    /// The CLI reads a profile file without one as version 1, as version 1 read it.
    /// </summary>
    public const int CurrentVersion = 3;

    public int Version { get; init; } = CurrentVersion;
    public string[] Profiles { get; init; } = ["debloat", "competitive"];
    public string[] Include { get; init; } = [];
    public string[] Exclude { get; init; } = [];

    /// <summary>
    /// Excluded tweaks that are out only because a tweak they need was left out, each with the excludes it needs: picking
    /// those again brings it back (<see cref="SelectionEditor.Back"/>). A tweak excluded on purpose, such as a feature setup
    /// was told to keep or a tweak undone by name, has no entry, so only a pick of its own brings it back. An entry stays
    /// while its tweak is picked again, so taking that pick back leaves it out for the same reason, when a tweak it needs
    /// goes back out with it (<see cref="SelectionEditor.TakeBack"/>).
    /// </summary>
    public IReadOnlyDictionary<string, string[]> BackWith { get; init; } = new Dictionary<string, string[]>(StringComparer.Ordinal);
}

/// <param name="Tweaks">Selected tweaks, dependencies first, otherwise in catalog order; app packages the catalog doesn't have
/// last, in the order they were picked.</param>
/// <param name="AddedDependencies">Tweaks pulled in because a selected tweak depends on them.</param>
/// <param name="Warnings">Ids this catalog doesn't have, which are skipped (a saved selection can outlive a renamed tweak), and
/// app packages Zeroframe keeps, with why (an earlier version could save a pick of Microsoft Edge).</param>
/// <param name="LeftOut">Defaults left out because they need an excluded tweak, which the app and the CLI each word with their next step.</param>
public sealed record ResolvedSelection(IReadOnlyList<Tweak> Tweaks, IReadOnlyList<string> AddedDependencies, IReadOnlyList<string> Errors,
    IReadOnlyList<string> Warnings, IReadOnlyList<LeftOutDefaults> LeftOut);

/// <summary>Defaults the selection leaves out because they need <paramref name="Need"/>, which it excludes.</summary>
/// <param name="Need">The excluded tweak, which they need directly or through another; selecting it brings them all back.</param>
/// <param name="Tweaks">The defaults left out, in catalog order.</param>
public sealed record LeftOutDefaults(Tweak Need, IReadOnlyList<Tweak> Tweaks)
{
    /// <summary>By title, e.g. "Leaves out Offline maps service off: it needs Remove Maps, which your selection leaves out."</summary>
    public string Reason
    {
        get
        {
            var titles = Tweaks.Select(t => t.Title).ToList();
            var list = titles.Count == 1 ? titles[0] : string.Join(", ", titles.Take(titles.Count - 1)) + " and " + titles[^1];
            return $"Leaves out {list}: {(titles.Count == 1 ? "it needs" : "they need")} {Need.Title}, which your selection leaves out.";
        }
    }

    /// <summary>What selecting the need brings back, itself included: "both", or "them all".</summary>
    public string All => Tweaks.Count == 1 ? "both" : "them all";
}

public static class SelectionResolver
{
    public static ResolvedSelection Resolve(TweakCatalog catalog, Selection selection)
    {
        var errors = new List<string>();
        foreach (var p in selection.Profiles.Where(p => !TweakCatalog.KnownProfiles.Contains(p)))
            errors.Add($"Unknown profile \"{p}\". Profiles: {string.Join(", ", TweakCatalog.KnownProfiles)}.");
        var warnings = Skipped(catalog, selection);

        // A package picked twice in two casings is one pick, and excluding it in either casing drops it.
        var excluded = selection.Exclude.ToHashSet(AppPackages.IdComparer);
        var chosen = new HashSet<string>(AppPackages.IdComparer);
        foreach (var t in catalog.Tweaks)
        {
            if (t.Tier == Tier.Safe && t.Profiles.Intersect(selection.Profiles).Any())
                chosen.Add(t.Id);
        }
        var included = selection.Include.Where(id => catalog.Find(id) is not null).ToHashSet(AppPackages.IdComparer);
        chosen.UnionWith(included);
        chosen.ExceptWith(excluded);

        // A default that needs an excluded tweak goes too: a saved selection outlives the catalog, which can make a
        // tweak a default after its dependency was excluded. Only an include is an error.
        Tweak? ExcludedNeed(Tweak t, HashSet<string> seen)
        {
            foreach (var dependency in t.DependsOn.Select(catalog.Find).OfType<Tweak>().Where(d => seen.Add(d.Id)))
            {
                if (excluded.Contains(dependency.Id))
                    return dependency;
                if (ExcludedNeed(dependency, seen) is { } need)
                    return need;
            }
            return null;
        }
        var leftOut = new List<(Tweak Need, Tweak Tweak)>();
        if (excluded.Count > 0)
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);
            foreach (var t in catalog.Tweaks)
            {
                if (t.DependsOn.Length == 0 || !chosen.Contains(t.Id) || included.Contains(t.Id))
                    continue;
                seen.Clear();
                if (ExcludedNeed(t, seen) is { } need)
                {
                    chosen.Remove(t.Id);
                    leftOut.Add((need, t));
                }
            }
        }

        var added = new List<string>();
        var ordered = new List<Tweak>();
        var visited = new HashSet<string>(AppPackages.IdComparer);

        void Visit(Tweak t, string? requiredBy)
        {
            if (!visited.Add(t.Id))
                return;
            if (requiredBy is not null && !chosen.Contains(t.Id))
            {
                if (excluded.Contains(t.Id))
                {
                    errors.Add($"{requiredBy} needs {t.Id}, which is excluded.");
                    return;
                }
                added.Add(t.Id);
            }
            foreach (var dependency in t.DependsOn.Select(catalog.Find).OfType<Tweak>())
                Visit(dependency, t.Id);
            ordered.Add(t);
        }

        foreach (var t in catalog.Tweaks.Where(t => chosen.Contains(t.Id)))
            Visit(t, null);
        // Then the app packages the catalog doesn't have, in the order they were picked.
        foreach (var id in selection.Include.Where(id => chosen.Contains(id) && AppPackages.Package(id) is not null))
            Visit(catalog.Find(id)!, null);

        return new ResolvedSelection(ordered, added, errors, warnings,
            [.. leftOut.GroupBy(l => l.Need.Id, StringComparer.Ordinal).Select(g => new LeftOutDefaults(g.First().Need, [.. g.Select(l => l.Tweak)]))]);
    }

    /// <summary>
    /// A note for each id the selection names that this catalog has no tweak for, which resolving skips: an app package
    /// Zeroframe keeps says why. A save drops these ids (<see cref="SelectionEditor.Clean"/>), so a CLI command that writes
    /// over the saved selection takes the notes from it first.
    /// </summary>
    public static IReadOnlyList<string> Skipped(TweakCatalog catalog, Selection selection) =>
        [.. selection.Include.Concat(selection.Exclude)
            .Where(id => catalog.Find(id) is null)
            .Select(id => $"Skipped \"{id}\": {AppPackages.Kept(id) ?? "this version has no tweak with that id."}")];

    /// <summary>
    /// The scan's fixes setup runs with the selection: not one whose every change a selected tweak makes already (the slow
    /// refresh fix and graphics.highest-refresh-rate are one change), or an excluded tweak would make. Changes compare
    /// whole, not by target.
    /// </summary>
    public static IReadOnlyList<Tweak> SetupFixes(TweakCatalog catalog, Selection selection, ResolvedSelection resolved, IEnumerable<Tweak> fixes)
    {
        var covered = resolved.Tweaks.Concat(selection.Exclude.Select(catalog.Find).OfType<Tweak>())
            .SelectMany(t => t.Operations)
            .Select(Key)
            .ToHashSet(StringComparer.Ordinal);
        return [.. fixes.Where(f => !f.Operations.All(op => covered.Contains(Key(op))))];
    }

    /// <summary>
    /// The tweaks setup asks about that the selection doesn't answer yet, in catalog order. An include answers "remove
    /// the feature", an exclude "keep it"; until then setup leaves the tweak out, as it does any Moderate one.
    /// </summary>
    public static IReadOnlyList<Tweak> Unanswered(TweakCatalog catalog, Selection selection)
    {
        var answered = selection.Include.Concat(selection.Exclude).ToHashSet(StringComparer.Ordinal);
        return catalog.Tweaks.Where(t => t.AskInSetup && !answered.Contains(t.Id)).ToList();
    }

    /// <summary>
    /// Changes still in effect that the selection no longer makes, which setup leaves as they are: every change of a tweak
    /// it doesn't include (left out, no longer a default of its profile, or gone from the catalog), and changes a selected
    /// tweak no longer makes since it was applied. A change whose targets a selected tweak all still sets, with another value
    /// or wording, isn't one: setup sets those targets again. That covers a change that moved to a new tweak when its tweak
    /// was split. A power setting's change on AC and DC is one while the tweak sets only AC now: nothing sets its DC value
    /// again. Scanner fixes never belong to a selection, so they aren't listed. A selected tweak's changes for accounts
    /// created later are still its own, whether or not this run makes them. A selected tweak that no longer applies to this
    /// PC (its <see cref="Tweak.AppliesWhen"/> fails on <paramref name="facts"/>, say a plan made desktop-only after a laptop
    /// applied it) counts as not selected: setup skips it, so nothing would ever list its changes.
    /// </summary>
    public static IReadOnlyList<LeftInEffect> Leftovers(IEnumerable<AppliedTweak> applied, ResolvedSelection resolved, IReadOnlySet<string> facts)
    {
        var applies = resolved.Tweaks.Where(t => Facts.Holds(t.AppliesWhen, facts)).ToList();
        // A package removed under one casing of its id is still selected under another.
        var chosen = applies.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);
        var inapplicable = resolved.Tweaks.Where(t => !Facts.Holds(t.AppliesWhen, facts)).Select(t => t.Id).ToHashSet(AppPackages.IdComparer);
        // A target never depends on the value set, so the copies' commands start from any value, not the Default user's.
        var current = applies.SelectMany(t => t.Operations.Concat(NewUsers.Replay(t, _ => RegValue.Dword(0)))).SelectMany(Targets)
            .ToHashSet(StringComparer.Ordinal);
        var left = new List<LeftInEffect>();
        foreach (var a in applied.Where(a => !a.TweakId.StartsWith(TweakPrefixes.Scan, StringComparison.Ordinal)))
        {
            if (!chosen.Contains(a.TweakId))
            {
                left.Add(new LeftInEffect(a.TweakId, Selected: false, a.Entries, NoLongerApplies: inapplicable.Contains(a.TweakId)));
                continue;
            }
            var dropped = a.Entries.Where(e => !Targets(e.Operation).All(current.Contains)).ToList();
            if (dropped.Count > 0)
                left.Add(new LeftInEffect(a.TweakId, Selected: true, dropped));
        }
        return left;
    }

    /// <summary>
    /// What an operation changes, without the value it sets or its wording: two operations with a target in common replace
    /// each other there. A power setting's AC and DC values are a target each, so an operation that sets one side leaves the
    /// other to whatever set it last; every other kind has one target.
    /// </summary>
    internal static IReadOnlyList<string> Targets(Operation op) => op switch
    {
        PowerSettingOp p => [.. PowerSides(p).Select(s => s.Target)],
        _ => [Target(op)],
    };

    /// <summary>
    /// The part of <paramref name="op"/> whose <see cref="Targets"/> aren't in <paramref name="taken"/>, or null when every
    /// one is: a power setting without the sides already taken, any other operation whole.
    /// </summary>
    internal static Operation? Untaken(Operation op, IReadOnlySet<string> taken) => op switch
    {
        PowerSettingOp p => PowerSides(p).Where(s => !taken.Contains(s.Target)).ToList() switch
        {
            [] => null,
            var left => p with { Ac = left.Any(s => s.Ac) ? p.Ac : null, Dc = left.Any(s => !s.Ac) ? p.Dc : null },
        },
        _ => taken.Contains(Target(op)) ? null : op,
    };

    private static IEnumerable<(bool Ac, string Target)> PowerSides(PowerSettingOp p)
    {
        if (p.Ac is not null)
            yield return (true, $"powerSetting|{p.Scheme}|{p.Subgroup}|{p.Setting}|AC");
        if (p.Dc is not null)
            yield return (false, $"powerSetting|{p.Scheme}|{p.Subgroup}|{p.Setting}|DC");
    }

    /// <summary>The one target of an operation that isn't a power setting. A kind that isn't listed compares whole.</summary>
    private static string Target(Operation op) => op switch
    {
        RegistryOp r => $"registry|{r.Hive}|{Fold(r.Path)}|{Fold(r.Name)}",
        // Undo restores only the bits it touched, so other bits are another target.
        RegistryFlagsOp f => $"registryFlags|{f.Hive}|{Fold(f.Path)}|{Fold(f.Name)}|{(f.Clear | f.Set):X8}",
        ServiceOp s => $"service|{Fold(s.Name)}",
        // A game session's stop changes the service a ServiceOp sets, so they share a target.
        ServiceStopOp s => $"service|{Fold(s.Name)}",
        PnpDeviceOp d => $"pnpDevice|{Fold(d.HardwareId)}",
        ScheduledTaskOp t => $"scheduledTask|{Fold(t.Path)}",
        AppxRemoveOp a => $"appxRemove|{Fold(a.Name)}",
        OptionalFeatureOp o => $"optionalFeature|{Fold(o.Name)}",
        PowerPlanOp p => $"powerPlan|{p.Scheme}",
        NetAdapterPropertyOp n => $"netAdapterProperty|{Fold(n.Adapter ?? "")}|{Fold(n.Keyword)}",
        SettingsPageVisibilityOp s => $"settingsPageVisibility|{Fold(s.Token)}",
        DirectXGlobalSettingOp d => $"directxGlobalSetting|{Fold(d.Name)}",
        PointerOp p => $"pointer|{p.Acceleration is not null}|{p.Speed is not null}",
        QosPolicyOp q => $"qosPolicy|{Fold(q.Name)}",
        FirewallRuleOp f => $"firewallRule|{Fold(f.Name)}",
        IniOp i => $"ini|{Fold(i.Path)}|{Fold(i.Section)}|{Fold(i.Key)}",
        NvidiaSettingOp n => $"nvidiaSetting|{Fold(n.App ?? "")}|{n.Setting}",
        DriverUpdateOp d => $"driverUpdate|{Fold(d.Driver)}",
        PowerActiveOp or DevicePowerOp or MsiModeOp or MemoryAgentOp or DisplayRefreshOp => op.GetType().Name,
        _ => Key(op),
    };

    // Registry paths, file paths and Windows names compare without case.
    private static string Fold(string text) => text.ToUpperInvariant();

    /// <summary>The whole operation as the journal stores it, so an unchanged operation compares equal.</summary>
    internal static string Key(Operation op) => JsonSerializer.Serialize(op, ZeroframeJson.CompactOptions);
}

public static class SelectionEditor
{
    /// <summary>
    /// Tweaks that took over part of an older one, with the first selection version that knows them. A selection saved
    /// before kept the moved change out by excluding the old tweak.
    /// </summary>
    internal static readonly IReadOnlyList<(int Since, string New, string Old)> Splits =
    [
        (2, "ai.recall-user", "ai.recall"),
        (2, "ai.copilot-button", "ai.copilot"),
        (2, "gamebar.capture-policy", "gamebar.capture-off"),
        (2, "telemetry.diagnostic-data-setting", "telemetry.diagnostic-data"),
        (2, "telemetry.advertising-id-policy", "telemetry.advertising-id"),
        (2, "update.no-peer-sharing-setting", "update.no-peer-sharing"),
        (2, "ads.suggestions-policy", "ads.windows-suggestions"),
        (3, "ai.click-to-do-user", "ai.click-to-do"),
        (3, "ai.copilot-user", "ai.copilot"),
        (3, "ads.consumer-features-user", "ads.consumer-features"),
        (3, "ads.search-web-user", "ads.search-web"),
    ];

    /// <summary>
    /// A saved selection or profile file of an older version, in this version's terms: a tweak split from one it excludes
    /// is excluded too, unless it names the new tweak itself. Otherwise excluding Recall to keep it would now delete its
    /// snapshots. Saving the result writes the current version, which Upgrade leaves as it is.
    /// </summary>
    public static Selection Upgrade(Selection selection)
    {
        if (selection.Version >= Selection.CurrentVersion)
            return selection;
        var named = selection.Include.Concat(selection.Exclude).ToHashSet(StringComparer.Ordinal);
        var excluded = selection.Exclude.ToHashSet(StringComparer.Ordinal);
        return selection with
        {
            Version = Selection.CurrentVersion,
            Exclude = [.. selection.Exclude, .. Splits.Where(s => s.Since > selection.Version && excluded.Contains(s.Old) && !named.Contains(s.New)).Select(s => s.New)],
        };
    }

    /// <summary>
    /// Tweaks split from <paramref name="ids"/> whose change one of them made in <paramref name="entries"/>: a version from
    /// before the split journaled it under the old tweak, so undoing those entries undoes the new tweak's part too, and the
    /// new tweak goes where the old one goes. Otherwise undoing a run that applied ai.recall again from Optimize would leave
    /// ai.recall-user to delete Recall's snapshots at the next setup.
    /// </summary>
    public static IReadOnlyList<string> SplitOff(TweakCatalog catalog, IReadOnlyCollection<string> ids, IEnumerable<JournalEntry> entries)
    {
        var made = entries.Where(e => e.Status != EntryStatus.RolledBack && ids.Contains(e.TweakId))
            .SelectMany(e => SelectionResolver.Targets(e.Operation).Select(target => $"{e.TweakId}|{target}"))
            .ToHashSet(StringComparer.Ordinal);
        return [.. Splits.Where(s => !ids.Contains(s.New) && catalog.Find(s.New) is { } split
                && split.Operations.SelectMany(SelectionResolver.Targets).Any(target => made.Contains($"{s.Old}|{target}")))
            .Select(s => s.New)];
    }

    /// <summary>
    /// The selection without the ids this catalog has no tweak for, and the <see cref="Selection.BackWith"/> entries of those:
    /// a tweak renamed or retired since an older version saved it, or an app package Zeroframe keeps, such as the pick of
    /// Microsoft Edge earlier versions saved. Every save of a selection or profile file writes this. The notes about such
    /// ids (<see cref="SelectionResolver.Skipped"/>) show only where a selection is resolved for the user: the CLI's plan,
    /// apply, setup and select (and before a CLI command writes over the saved one), export-profile, and the app's
    /// setup.preview. The app's other saves (picks, plan.apply, undo) drop them without one.
    /// </summary>
    public static Selection Clean(Selection selection, TweakCatalog catalog)
    {
        bool Known(string id) => catalog.Find(id) is not null;
        return selection with
        {
            Include = [.. selection.Include.Where(Known)],
            Exclude = [.. selection.Exclude.Where(Known)],
            BackWith = selection.BackWith.Where(b => Known(b.Key)).ToDictionary(StringComparer.Ordinal),
        };
    }

    /// <summary>
    /// Adds and drops tweaks, and replaces the profiles when <paramref name="profiles"/> has any. The ids and profiles must
    /// exist; ids an older version saved that this catalog no longer has are dropped (<see cref="Clean"/>).
    /// </summary>
    /// <param name="exclude">Tweaks left out on purpose, which only a pick of their own brings back.</param>
    /// <param name="leftOut">Tweaks left out too because they need one of <paramref name="exclude"/>, each with those it needs:
    /// picking them again brings it back (<see cref="Back"/>).</param>
    public static Selection Modify(Selection selection, TweakCatalog catalog, IReadOnlyCollection<string> include,
        IReadOnlyCollection<string> exclude, IReadOnlyCollection<string>? profiles = null, IReadOnlyDictionary<string, string[]>? leftOut = null)
    {
        selection = Clean(selection, catalog);
        leftOut ??= new Dictionary<string, string[]>();
        string[] excluded = [.. exclude, .. leftOut.Keys];
        var backWith = selection.BackWith.Where(b => !exclude.Contains(b.Key)).ToDictionary(StringComparer.Ordinal);
        foreach (var (id, needs) in leftOut)
            backWith[id] = needs;
        // A package id compares without case: a new pick replaces one saved in another casing where it stands, and dropping
        // it in any casing drops it.
        var ids = AppPackages.IdComparer;
        string[] Edit(IEnumerable<string> saved, IReadOnlyCollection<string> dropped, IReadOnlyCollection<string> added) =>
            [.. saved.Where(id => !dropped.Contains(id, ids)).Select(id => added.FirstOrDefault(a => ids.Equals(a, id)) ?? id).Union(added, ids)];
        return selection with
        {
            Profiles = profiles is { Count: > 0 } ? [.. profiles.Distinct()] : selection.Profiles,
            Include = Edit(selection.Include, excluded, include),
            Exclude = Edit(selection.Exclude, include, excluded),
            BackWith = backWith,
        };
    }

    /// <summary>
    /// The excluded tweaks that picking <paramref name="include"/> brings back: those out only because they need one of
    /// them (<see cref="Selection.BackWith"/>), once nothing else they need stays excluded. A tweak excluded on purpose, such as
    /// a feature setup was told to keep, stays out.
    /// </summary>
    public static IReadOnlyList<string> Back(Selection selection, IReadOnlyCollection<string> include)
    {
        var excluded = selection.Exclude.Except(include).ToHashSet(StringComparer.Ordinal);
        return [.. selection.Exclude.Where(id => excluded.Contains(id) && selection.BackWith.TryGetValue(id, out var needs)
            && needs.Any(include.Contains) && !needs.Any(excluded.Contains))];
    }

    /// <summary>
    /// Undoes <paramref name="edit"/>: what it included leaves the selection, and what it took out of the excludes goes back.
    /// One that goes back keeps its <see cref="Selection.BackWith"/> entry only while a tweak it needs is excluded too. An
    /// entry written while the edit's pick held would otherwise bring back a tweak the user had excluded, such as a feature
    /// setup was told to keep, once that need is picked again.
    /// </summary>
    public static Selection TakeBack(Selection selection, SelectionEdit edit)
    {
        string[] exclude = [.. selection.Exclude.Union(edit.Unexcluded, AppPackages.IdComparer)];
        return selection with
        {
            Include = [.. selection.Include.Except(edit.Included, AppPackages.IdComparer)],
            Exclude = exclude,
            BackWith = selection.BackWith
                .Where(b => !edit.Unexcluded.Contains(b.Key, AppPackages.IdComparer) || b.Value.Any(need => exclude.Contains(need, AppPackages.IdComparer)))
                .ToDictionary(StringComparer.Ordinal),
        };
    }

    /// <summary>The selected tweaks that need <paramref name="id"/>, directly or through another, so leaving it out leaves them out too.</summary>
    public static IReadOnlyList<string> Dependents(ResolvedSelection resolved, string id)
    {
        var found = new List<string>();
        var seen = new HashSet<string>(StringComparer.Ordinal) { id };
        var queue = new Queue<string>([id]);
        while (queue.TryDequeue(out var needed))
        {
            foreach (var t in resolved.Tweaks)
            {
                if (t.DependsOn.Contains(needed, StringComparer.Ordinal) && seen.Add(t.Id))
                {
                    found.Add(t.Id);
                    queue.Enqueue(t.Id);
                }
            }
        }
        return found;
    }

    /// <summary>
    /// Applies <paramref name="include"/> and <paramref name="exclude"/> to <paramref name="saved"/>: excluding a tweak also
    /// leaves out the selected tweaks that need it, each with those of them it needs (<see cref="Selection.BackWith"/>), and
    /// including a tweak brings back those that leaving it out had left out (<see cref="Back"/>). Callers validate
    /// <see cref="SelectionResolver.Resolve"/> before saving.
    /// </summary>
    public static (Selection Updated, OrderedDictionary<string, string[]> LeftOut, IReadOnlyList<string> Back) Choose(
        Selection saved, TweakCatalog catalog, IReadOnlyCollection<string> include, IReadOnlyCollection<string> exclude)
    {
        var leftOut = new OrderedDictionary<string, string[]>(StringComparer.Ordinal);
        if (exclude.Count > 0)
        {
            var resolved = SelectionResolver.Resolve(catalog, saved);
            foreach (var need in exclude)
            {
                foreach (var dependent in Dependents(resolved, need).Except(exclude))
                    leftOut[dependent] = leftOut.TryGetValue(dependent, out var needs) ? [.. needs, need] : [need];
            }
        }
        var back = Back(saved, include);
        var updated = Modify(saved, catalog, [.. include, .. back], exclude, leftOut: leftOut);
        return (updated, leftOut, back);
    }
}

/// <summary>What a run added to the saved selection, so undoing the whole run takes it back.</summary>
/// <param name="Included">The ids the run added to the includes, with the app picks the Apps screen added for it.</param>
/// <param name="Unexcluded">Those of them it took out of the excludes.</param>
public sealed record SelectionEdit(string[] Included, string[] Unexcluded);

/// <summary>Changes setup no longer makes but leaves in effect.</summary>
/// <param name="Selected">The tweak is still selected and only these changes are no longer part of it.</param>
/// <param name="Entries">Every journal entry, for undo; one change can be in several batches.</param>
/// <param name="NoLongerApplies">The selection includes the tweak, but it no longer applies to this PC, so setup skips it.</param>
public sealed record LeftInEffect(string TweakId, bool Selected, IReadOnlyList<JournalEntry> Entries, bool NoLongerApplies = false)
{
    /// <summary>Each change once, from its newest batch, to list and count.</summary>
    public IReadOnlyList<JournalEntry> Changes => Entries.DistinctBy(e => SelectionResolver.Key(e.Operation)).ToList();
}
