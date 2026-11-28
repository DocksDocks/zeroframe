using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class SelectionTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    [Fact]
    public void Default_selection_is_every_safe_tweak()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection());

        Assert.Empty(resolved.Errors);
        Assert.All(resolved.Tweaks, t => Assert.Equal(Tier.Safe, t.Tier));
        Assert.Equal(Catalog.Tweaks.Count(t => t.Tier == Tier.Safe), resolved.Tweaks.Count);
    }

    [Fact]
    public void The_default_creates_the_Zeroframe_plan_and_switches_it_on()
    {
        var ids = SelectionResolver.Resolve(Catalog, new Selection()).Tweaks.Select(t => t.Id).ToList();

        Assert.Contains("power.plan", ids);
        Assert.True(ids.IndexOf("power.plan") < ids.IndexOf("power.plan-always"));
    }

    [Fact]
    public void A_saved_selection_with_the_removed_Realtek_driver_loads_without_error()
    {
        // Setup installs only the security fix; earlier versions also offered the Realtek driver, and a saved selection may name it.
        string[][] defaults = [new Selection().Profiles, ["debloat"], ["competitive"]];
        foreach (var profiles in defaults)
            Assert.Contains("drivers.amd-psp", SelectionResolver.Resolve(Catalog, new Selection { Profiles = profiles }).Tweaks.Select(t => t.Id));
        Assert.Null(Catalog.Find("drivers.realtek-lan"));

        var saved = SelectionResolver.Resolve(Catalog, new Selection { Include = ["drivers.realtek-lan"] });

        Assert.Empty(saved.Errors);
        Assert.DoesNotContain(saved.Tweaks, t => t.Id == "drivers.realtek-lan");
        Assert.Equal(["Skipped \"drivers.realtek-lan\": this version has no tweak with that id."], saved.Warnings);
    }

    [Fact]
    public void Setup_asks_about_a_feature_until_the_selection_includes_or_excludes_it()
    {
        var asked = SelectionResolver.Unanswered(Catalog, new Selection()).Select(t => t.Id).ToList();
        var answered = SelectionResolver.Unanswered(Catalog, new Selection { Include = ["apps.xbox-app"], Exclude = ["apps.onedrive"] })
            .Select(t => t.Id).ToList();

        Assert.Equal(Catalog.Tweaks.Where(t => t.AskInSetup).Select(t => t.Id), asked);
        Assert.Equal(asked.Count - 2, answered.Count);
        Assert.DoesNotContain("apps.xbox-app", answered);
        Assert.DoesNotContain("apps.onedrive", answered);
        // Asked, so not applied until answered.
        Assert.DoesNotContain(SelectionResolver.Resolve(Catalog, new Selection()).Tweaks, t => t.AskInSetup);
    }

    [Fact]
    public void Includes_and_excludes_adjust_the_default()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection
        {
            Include = ["apps.xbox-app", "apps.onedrive", "apps.paint"],
            Exclude = ["security.memory-integrity"],
        });
        var ids = resolved.Tweaks.Select(t => t.Id).ToList();

        Assert.Empty(resolved.Errors);
        Assert.Contains("apps.xbox-app", ids);
        Assert.Contains("apps.onedrive", ids);
        Assert.Contains("apps.paint", ids);
        Assert.DoesNotContain("security.memory-integrity", ids);
        Assert.DoesNotContain("apps.xbox-components", ids);
    }

    [Fact]
    public void A_saved_Edge_pick_and_the_retired_Edge_block_are_skipped_with_a_note_and_dropped_when_saved()
    {
        // As an earlier version saved them: a pick of Edge's package and the catalog's block of Edge's reinstall.
        var saved = new Selection { Profiles = [], Include = ["apps.package.Microsoft.MicrosoftEdge.Stable", "apps.edge", "apps.onedrive"] };

        var resolved = SelectionResolver.Resolve(Catalog, saved);

        Assert.Empty(resolved.Errors);
        Assert.Equal(["apps.onedrive"], resolved.Tweaks.Select(t => t.Id));
        Assert.Equal(
        [
            "Skipped \"apps.package.Microsoft.MicrosoftEdge.Stable\": Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.",
            "Skipped \"apps.edge\": this version has no tweak with that id.",
        ], resolved.Warnings);
        Assert.Equal(["apps.onedrive"], SelectionEditor.Modify(saved, Catalog, [], []).Include);
    }

    [Fact]
    public void Dependencies_come_first_and_are_reported()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Profiles = ["competitive"], Include = ["services.maps-broker"] });
        var ids = resolved.Tweaks.Select(t => t.Id).ToList();

        Assert.Contains("apps.maps", resolved.AddedDependencies);
        Assert.True(ids.IndexOf("apps.maps") < ids.IndexOf("services.maps-broker"));
        Assert.True(ids.IndexOf("apps.gamebar") < ids.IndexOf("gamebar.protocol-popups"));
    }

    [Fact]
    public void Including_a_tweak_whose_dependency_is_excluded_is_an_error()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Profiles = [], Include = ["services.maps-broker"], Exclude = ["apps.maps"] });

        Assert.Contains(resolved.Errors, e => e.Contains("services.maps-broker needs apps.maps"));
    }

    [Fact]
    public void A_default_whose_dependency_is_excluded_is_left_out_with_a_warning()
    {
        // Saved before power.plan-always became a default, when excluding power.plan was valid.
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Exclude = ["power.plan"] });
        var ids = resolved.Tweaks.Select(t => t.Id).ToList();

        Assert.Empty(resolved.Errors);
        Assert.DoesNotContain("power.plan", ids);
        Assert.DoesNotContain("power.plan-always", ids);
        var left = Assert.Single(resolved.LeftOut);
        Assert.Equal("power.plan", left.Need.Id);
        Assert.Equal(["power.plan-always"], left.Tweaks.Select(t => t.Id));
        // By title: the app shows no tweak ids.
        Assert.Equal("Leaves out Zeroframe plan always on: it needs Zeroframe power plan, which your selection leaves out.", left.Reason);
        Assert.Empty(resolved.Warnings);
        // Through another default too.
        var maps = SelectionResolver.Resolve(Catalog, new Selection { Exclude = ["apps.maps"] });
        Assert.Empty(maps.Errors);
        Assert.DoesNotContain(maps.Tweaks, t => t.Id == "services.maps-broker");
        Assert.Equal(["services.maps-broker"], Assert.Single(maps.LeftOut).Tweaks.Select(t => t.Id));
    }

    [Fact]
    public void Setup_runs_no_scan_fix_whose_change_the_selection_makes_or_leaves_out()
    {
        var sources = new FakeScanSources();
        sources.Screens[0] = sources.Screens[0] with { RefreshHz = 60 };
        var fixes = new Scanner(new FakePlatform().Context, sources).Run().Fixes;
        Assert.Contains(fixes, f => f.Id == "scan.refresh-below-max");

        IReadOnlyList<Tweak> SetupFixes(Selection selection) =>
            SelectionResolver.SetupFixes(Catalog, selection, SelectionResolver.Resolve(Catalog, selection), fixes);

        // graphics.highest-refresh-rate makes the same change.
        Assert.DoesNotContain(SetupFixes(new Selection()), f => f.Id == "scan.refresh-below-max");
        Assert.DoesNotContain(SetupFixes(new Selection { Exclude = ["graphics.highest-refresh-rate"] }), f => f.Id == "scan.refresh-below-max");
        Assert.Contains(SetupFixes(new Selection { Profiles = ["debloat"] }), f => f.Id == "scan.refresh-below-max");
    }

    [Fact]
    public void Setup_runs_a_scan_fix_that_changes_more_than_the_selection_does()
    {
        // A guide turned idle states off on AC and DC in the active Zeroframe plan, where power.plan keeps only AC on.
        var plan = Catalog.Find("power.plan")!.Operations.OfType<PowerSettingOp>().Single(o => o.Setting == Scanner.IdleDisable);
        Assert.Null(plan.Dc);
        var fake = new FakePlatform();
        fake.Power.AddScheme(plan.Scheme);
        fake.Power.Active = plan.Scheme;
        foreach (var ac in new[] { true, false })
            fake.Power.Write(plan.Scheme, Scanner.ProcessorSubgroup, Scanner.IdleDisable, ac, 1);
        var fixes = new Scanner(fake.Context, new FakeScanSources()).Run().Fixes;

        IReadOnlyList<Tweak> SetupFixes(Selection selection) =>
            SelectionResolver.SetupFixes(Catalog, selection, SelectionResolver.Resolve(Catalog, selection), fixes);

        Assert.Contains(SetupFixes(new Selection()), f => f.Id == "scan.idle-disabled");
        Assert.Contains(SetupFixes(new Selection { Exclude = ["power.plan", "power.plan-always"] }), f => f.Id == "scan.idle-disabled");
    }

    [Fact]
    public void A_selection_saved_before_a_split_leaves_the_new_tweak_out_with_the_old_one()
    {
        Assert.All(SelectionEditor.Splits, s => Assert.Equal((Tier.Safe, Tier.Safe), (Catalog.Find(s.New)?.Tier, Catalog.Find(s.Old)?.Tier)));
        string[] olds = [.. SelectionEditor.Splits.Select(s => s.Old)];
        string[] news = [.. SelectionEditor.Splits.Select(s => s.New)];

        // Excluding ai.recall kept Recall's snapshots before ai.recall-user took that change over.
        var upgraded = SelectionEditor.Upgrade(new Selection { Version = 1, Exclude = olds });
        var chosen = SelectionResolver.Resolve(Catalog, upgraded).Tweaks.Select(t => t.Id).ToList();

        Assert.Equal(Selection.CurrentVersion, upgraded.Version);
        Assert.Equal([.. olds, .. news], upgraded.Exclude);
        Assert.Empty(chosen.Intersect(news));
        Assert.Same(upgraded, SelectionEditor.Upgrade(upgraded));
        // A new tweak the selection names itself stays as it is.
        var named = SelectionEditor.Upgrade(new Selection { Version = 1, Include = ["ai.recall-user"], Exclude = ["ai.recall"] });
        Assert.Equal(["ai.recall-user"], named.Include);
        Assert.Equal(["ai.recall"], named.Exclude);
        // This version's selection excludes only what it names.
        var current = new Selection { Exclude = olds };
        Assert.Same(current, SelectionEditor.Upgrade(current));
        var resolved = SelectionResolver.Resolve(Catalog, current).Tweaks.Select(t => t.Id).ToList();
        Assert.All(news, id => Assert.Contains(id, resolved));
    }

    [Fact]
    public void A_version_2_selection_leaves_the_user_part_of_a_tweak_split_for_the_service_out_with_it()
    {
        // Version 2 knew ai.recall-user, so excluding ai.recall there excludes only it; it didn't know ai.copilot-user.
        var upgraded = SelectionEditor.Upgrade(new Selection { Version = 2, Exclude = ["ai.recall", "ai.copilot", "ads.search-web"] });

        Assert.Equal(["ai.recall", "ai.copilot", "ads.search-web", "ai.copilot-user", "ads.search-web-user"], upgraded.Exclude);
        Assert.Equal(3, upgraded.Version);
        var chosen = SelectionResolver.Resolve(Catalog, upgraded).Tweaks.Select(t => t.Id).ToList();
        Assert.DoesNotContain("ai.copilot-user", chosen);
        Assert.Contains("ai.click-to-do-user", chosen);
        Assert.Contains("ai.recall-user", chosen);
    }

    [Fact]
    public void A_change_journaled_under_a_tweak_before_its_split_belongs_to_the_new_tweak_too()
    {
        var recall = Catalog.Find("ai.recall")!.Operations[0];
        var user = Catalog.Find("ai.recall-user")!.Operations[0];
        JournalEntry Entry(string tweakId, Operation op, EntryStatus status = EntryStatus.Reverted) => new()
        {
            Seq = 0, TweakId = tweakId, OpIndex = 0, Description = "d", Operation = op, At = DateTimeOffset.UnixEpoch, Status = status,
        };

        // Version 1's ai.recall also wrote the per-user value that ai.recall-user writes now.
        Assert.Equal(["ai.recall-user"], SelectionEditor.SplitOff(Catalog, ["ai.recall"], [Entry("ai.recall", recall), Entry("ai.recall", user)]));
        // Not this version's ai.recall, a change its own rollback undid, or another tweak's change.
        Assert.Empty(SelectionEditor.SplitOff(Catalog, ["ai.recall"], [Entry("ai.recall", recall), Entry("ai.recall-user", user)]));
        Assert.Empty(SelectionEditor.SplitOff(Catalog, ["ai.recall"], [Entry("ai.recall", user, EntryStatus.RolledBack)]));
        Assert.Empty(SelectionEditor.SplitOff(Catalog, ["ai.copilot"], [Entry("ai.recall", user)]));
    }

    [Fact]
    public void Taking_a_pick_back_keeps_why_a_tweak_was_out_only_while_what_it_needs_goes_out_too()
    {
        const string need = "power.fast-startup-off", dependent = "power.hibernation-off";
        var backWith = new Dictionary<string, string[]> { [dependent] = [need] };

        // A run brought both back: taking it back leaves the dependent out until the need is picked again.
        var both = SelectionEditor.TakeBack(new Selection { Include = [need, dependent], BackWith = backWith },
            new SelectionEdit([need, dependent], [need, dependent]));
        Assert.Equal([need], both.BackWith[dependent]);
        Assert.Equal([dependent], SelectionEditor.Back(both, [need]));

        // A run picked the dependent alone, kept in setup until then, while the need was in: it goes back out as kept.
        var alone = SelectionEditor.TakeBack(new Selection { Include = [need, dependent], BackWith = backWith },
            new SelectionEdit([dependent], [dependent]));
        Assert.Equal([dependent], alone.Exclude);
        Assert.Empty(alone.BackWith);
        // Leaving the need out and picking it again leaves the dependent kept.
        Assert.Empty(SelectionEditor.Back(SelectionEditor.Modify(alone, Catalog, [], [need]), [need]));
    }

    [Fact]
    public void Unknown_profiles_are_errors()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Profiles = ["turbo"] });

        Assert.Contains(resolved.Errors, e => e.Contains("turbo"));
    }

    [Fact]
    public void Unknown_ids_from_an_older_version_are_skipped_with_a_warning()
    {
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Include = ["apps.nope"], Exclude = ["apps.gone"] });

        Assert.Empty(resolved.Errors);
        Assert.Equal(2, resolved.Warnings.Count);
        Assert.Equal(Catalog.Tweaks.Count(t => t.Tier == Tier.Safe), resolved.Tweaks.Count);
    }
}
