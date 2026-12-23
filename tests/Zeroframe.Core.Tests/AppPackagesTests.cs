using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class AppPackagesTests : IDisposable
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private readonly Lazy<TempDatabase> _db = new(() => new TempDatabase());

    public void Dispose()
    {
        if (_db.IsValueCreated)
            _db.Value.Dispose();
    }

    [Fact]
    public void Another_installed_package_is_a_tweak_rated_as_Win11Debloat_rates_it()
    {
        var spotify = Catalog.Find("apps.package.SpotifyAB.SpotifyMusic")!;
        var unrated = Catalog.Find("apps.package.Contoso.Notes")!;
        // Win11Debloat's unsafe apps are all kept or in the catalog, but a package whose name holds one's id rates unsafe too.
        Assert.All(KnownApps.All.Where(a => a.Rating == AppRating.Unsafe), a => Assert.Null(Catalog.Find(AppPackages.Id(a.AppId))));
        var risky = Catalog.Find("apps.package.Microsoft.Xbox.TCUI.Preview")!;

        Assert.Equal("apps", spotify.Category);
        Assert.Equal("Remove Spotify", spotify.Title);
        Assert.Equal((Evidence.Recommended, Tier.Moderate), (spotify.Evidence, spotify.Tier));
        Assert.Equal("SpotifyAB.SpotifyMusic", Assert.IsType<AppxRemoveOp>(Assert.Single(spotify.Operations)).Name);
        Assert.Contains(KnownApps.Source, spotify.Sources);
        // Never a default: only picking one includes it.
        Assert.Empty(spotify.Profiles);

        Assert.Equal("Remove Contoso.Notes", unrated.Title);
        Assert.Equal((Evidence.Situational, Tier.Moderate), (unrated.Evidence, unrated.Tier));
        Assert.DoesNotContain(KnownApps.Source, unrated.Sources);
        Assert.Contains("doesn't rate it", unrated.EvidenceNote);

        Assert.Equal((Evidence.Harmful, Tier.Expert), (risky.Evidence, risky.Tier));
    }

    [Theory]
    [InlineData("apps.package.ab")]
    [InlineData("apps.package.Contoso_Notes")]
    [InlineData("apps.package.Contoso.Notes.")]
    [InlineData("apps.package.Contoso.NotesNotesNotesNotesNotesNotesNotesNotesNot")]
    [InlineData("apps.Package.Contoso.Notes")]
    [InlineData("apps.package.Microsoft.WindowsStore")]
    [InlineData("apps.package.Microsoft.VCLibs.140.00")]
    [InlineData("apps.package.Microsoft.LanguageExperiencePacken-US")]
    // The Windows App SDK runtime's 1.0 Main package and a DDLM one, as Microsoft's sample output names them.
    [InlineData("apps.package.MicrosoftCorporationII.WindowsAppRuntime.Main.1.0")]
    [InlineData("apps.package.Microsoft.WinAppRuntime.DDLM.0.318.928.0-x6")]
    [InlineData("apps.package.Clipchamp.Clipchamp")]
    [InlineData("apps.package.clipchamp.clipchamp")]
    public void Ids_that_name_no_package_or_a_kept_or_catalog_one_are_no_tweak(string id)
    {
        Assert.Null(Catalog.Find(id));
    }

    [Fact]
    public void Catalog_ids_cant_take_the_package_prefix()
    {
        var tweak = Catalog.Find("apps.clipchamp")! with { Id = "apps.package.clipchamp" };

        Assert.Contains(new TweakCatalog([tweak]).Validate(), e => e.Contains("name installed app packages"));
    }

    [Fact]
    public void Win11Debloat_ratings_match_its_app_ids_as_wildcards_without_case()
    {
        Assert.Equal(160, KnownApps.All.Count);
        Assert.All(KnownApps.All, a => Assert.True(AppPackages.IsPackageName(a.AppId), a.AppId));
        // Each id finds its own entry, so no two share one.
        Assert.All(KnownApps.All, a => Assert.Same(a, KnownApps.Find(a.AppId)));
        Assert.Equal(AppRating.Safe, KnownApps.Find("spotifyab.spotifymusic")?.Rating);
        // Win11Debloat removes *Id*, so a longer name matches too.
        Assert.Equal("Paint 3D", KnownApps.Find("Microsoft.MSPaint")?.Name);
        Assert.Equal("Spotify", KnownApps.Find("SpotifyAB.SpotifyMusic.Beta")?.Name);
        Assert.Null(KnownApps.Find("Contoso.Notes"));
    }

    [Fact]
    public void Each_lock_says_why_the_package_stays()
    {
        Assert.Equal("Other apps run on it", AppPackages.Lock(FakeAppx.Package("Contoso.Runtime", framework: true)));
        Assert.Equal("Part of Windows", AppPackages.Lock(FakeAppx.Package("Contoso.Shell", systemSigned: true)));
        Assert.Equal("Part of Windows", AppPackages.Lock(FakeAppx.Package("Contoso.Settings", nonRemovable: true)));
        Assert.Equal("Removed apps come back through it", AppPackages.Lock(FakeAppx.Package("Microsoft.WindowsStore")));
        Assert.Equal("Windows' display language", AppPackages.Lock(FakeAppx.Package("Microsoft.LanguageExperiencePackpt-BR")));
        Assert.Equal("On Zeroframe's keep list", AppPackages.Lock(FakeAppx.Package("Microsoft.VCLibs.140.00", framework: true)));
        Assert.Null(AppPackages.Lock(FakeAppx.Package("Contoso.Notes")));
    }

    [Fact]
    public void Windows_names_an_app_only_when_Win11Debloat_doesnt()
    {
        var unrated = Catalog.Find("apps.package.Contoso.Notes")!;

        Assert.Equal("Remove Contoso Notes", AppPackages.Named(unrated, "Contoso Notes").Title);
        Assert.Equal("Remove Contoso.Notes", AppPackages.Named(unrated, " ").Title);
        Assert.Equal("Remove Spotify", AppPackages.Named(Catalog.Find("apps.package.SpotifyAB.SpotifyMusic")!, "Spotify Music").Title);
        Assert.Same(Catalog.Find("apps.clipchamp"), AppPackages.Named(Catalog.Find("apps.clipchamp")!, "Microsoft Clipchamp"));
    }

    [Fact]
    public void Only_a_package_Windows_lists_and_Zeroframe_may_remove_can_be_picked()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(FakeAppx.Package("Contoso.Notes"));
        fake.Appx.Installed.Add(FakeAppx.Package("Contoso.Runtime", framework: true));
        fake.Appx.Provisioned.Add(FakeAppx.Provisioning("Contoso.Trial"));

        Assert.Null(AppPackages.Unpickable(fake.Appx, "Contoso.Notes"));
        Assert.Null(AppPackages.Unpickable(fake.Appx, "Contoso.Trial"));
        Assert.Equal("Zeroframe doesn't remove Contoso.Runtime. Other apps run on it.", AppPackages.Unpickable(fake.Appx, "Contoso.Runtime"));
        Assert.Equal("Windows doesn't list Contoso.Missing on this PC.", AppPackages.Unpickable(fake.Appx, "Contoso.Missing"));
        Assert.StartsWith("Zeroframe doesn't remove", AppPackages.Unpickable(fake.Appx, "Microsoft.LanguageExperiencePacken-US"));
    }

    [Fact]
    public void Windows_gives_a_package_its_own_casing()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(FakeAppx.Package("SpotifyAB.SpotifyMusic"));
        fake.Appx.Provisioned.Add(FakeAppx.Provisioning("Contoso.Trial"));

        Assert.Equal("SpotifyAB.SpotifyMusic", AppPackages.ListedName(fake.Appx, "spotifyab.spotifymusic"));
        Assert.Equal("Contoso.Trial", AppPackages.ListedName(fake.Appx, "CONTOSO.TRIAL"));
        Assert.Null(AppPackages.ListedName(fake.Appx, "Contoso.Missing"));
    }

    [Fact]
    public void A_package_id_in_another_casing_is_the_same_pick()
    {
        const string typed = "apps.package.spotifyab.spotifymusic", listed = "apps.package.SpotifyAB.SpotifyMusic";
        // As an older version saved a pick typed in lowercase.
        var saved = new Selection { Profiles = [], Include = ["apps.clipchamp", typed, "apps.package.Contoso.Notes"] };

        Assert.True(AppPackages.IdComparer.Equals(typed, listed));
        Assert.False(AppPackages.IdComparer.Equals("apps.paint", "apps.Paint"));
        // Picked again as Windows names it, it takes that name where it stands; dropped in either casing, it goes.
        Assert.Equal(["apps.clipchamp", listed, "apps.package.Contoso.Notes"], SelectionEditor.Modify(saved, Catalog, [listed], []).Include);
        var dropped = SelectionEditor.Modify(saved, Catalog, [], [listed]);
        Assert.Equal(["apps.clipchamp", "apps.package.Contoso.Notes"], dropped.Include);
        Assert.Equal([listed], dropped.Exclude);
        var again = SelectionEditor.Modify(dropped, Catalog, [typed], []);
        Assert.Equal(["apps.clipchamp", "apps.package.Contoso.Notes", typed], again.Include);
        Assert.Empty(again.Exclude);
        // Saved in both casings, it's one removal; excluded in either, none.
        var both = SelectionResolver.Resolve(Catalog, new Selection { Profiles = [], Include = [typed, listed] });
        Assert.Equal([typed], both.Tweaks.Select(t => t.Id));
        Assert.Empty(SelectionResolver.Resolve(Catalog, new Selection { Profiles = [], Include = [typed], Exclude = [listed] }).Tweaks);
        Assert.Empty(SelectionEditor.TakeBack(new Selection { Include = [typed] }, new SelectionEdit([listed], [])).Include);
    }

    [Fact]
    public void Removing_another_package_takes_it_from_every_user_and_the_image_and_undo_brings_it_back()
    {
        var fake = new FakePlatform();
        fake.Registry.CreateKey(RegHive.HKLM, AppxRemoveHandler.DeprovisionedRoot);
        fake.Appx.Installed.Add(FakeAppx.Package("Contoso.Notes", displayName: "Contoso Notes"));
        fake.Appx.Provisioned.Add(FakeAppx.Provisioning("Contoso.Notes"));
        var journal = new SqliteJournalStore(_db.Value.Database);
        var engine = new TweakEngine(fake.Context, journal);
        var tweak = Catalog.Find("apps.package.Contoso.Notes")!;
        var marker = AppxRemoveHandler.MarkerKey("Contoso.Notes_8wekyb3d8bbwe");

        var result = engine.Apply([tweak], new ApplyOptions());

        Assert.Null(Assert.Single(result.Tweaks).Error);
        Assert.Empty(fake.Appx.Installed);
        Assert.Empty(fake.Appx.Provisioned);
        Assert.True(fake.Registry.KeyExists(RegHive.HKLM, marker));
        Assert.Equal(TweakState.Applied, engine.Evaluate(tweak).State);
        // The undo snapshot keeps Windows' name, so History can name an app that is gone.
        var batch = journal.Load(result.BatchId!)!;
        Assert.Equal("Contoso Notes", AppPackages.RemovedName(Assert.Single(batch.Entries)));

        Assert.Empty(engine.Revert(batch).Errors);
        Assert.Equal("Contoso.Notes", Assert.Single(fake.Appx.Installed).Name);
        Assert.False(fake.Registry.KeyExists(RegHive.HKLM, marker));
    }

    [Fact]
    public void A_package_others_run_on_or_that_is_part_of_Windows_is_never_removed()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(FakeAppx.Package("Contoso.Runtime", framework: true));
        fake.Appx.Installed.Add(FakeAppx.Package("Contoso.Shell", systemSigned: true));
        var engine = new TweakEngine(fake.Context, new SqliteJournalStore(_db.Value.Database));
        Tweak[] tweaks = [Catalog.Find("apps.package.Contoso.Runtime")!, Catalog.Find("apps.package.Contoso.Shell")!];

        var reports = tweaks.Select(engine.Evaluate).ToList();
        var result = engine.Apply(tweaks, new ApplyOptions());

        Assert.Equal(["Other apps run on it", "Part of Windows"], reports.Select(r => r.StateReason));
        Assert.All(reports, r => Assert.Equal(TweakState.NotApplicable, r.State));
        Assert.Null(result.BatchId);
        Assert.Equal(2, fake.Appx.Installed.Count);
    }

    /// <summary>Edge's package as Get-AppxPackage lists it on Microsoft Q&amp;A: Developer-signed and removable, so only the keep list locks it.</summary>
    private static AppxPackage EdgeStable() => FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge");

    [Fact]
    public void Edge_is_no_package_tweak_and_a_pick_of_it_says_why()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(EdgeStable());

        Assert.Null(Catalog.Find("apps.package.Microsoft.MicrosoftEdge.Stable"));
        Assert.Null(Catalog.Find("apps.package.microsoft.microsoftedge.stable"));
        Assert.Null(Catalog.Find("apps.package.Microsoft.MicrosoftEdge"));
        // The catalog's block of Edge's reinstall went too: with Edge never removed, nothing is left to keep away.
        Assert.Null(Catalog.Find("apps.edge"));
        Assert.Equal("Widgets and web apps need it", AppPackages.Lock(EdgeStable()));
        Assert.Equal("Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.",
            AppPackages.Unpickable(fake.Appx, "Microsoft.MicrosoftEdge.Stable"));
    }

    [Fact]
    public void A_hand_built_Edge_removal_is_not_applicable_and_leaves_Edge_installed()
    {
        var fake = new FakePlatform();
        fake.Registry.CreateKey(RegHive.HKLM, AppxRemoveHandler.DeprovisionedRoot);
        fake.Appx.Installed.Add(EdgeStable());
        fake.Appx.Provisioned.Add(FakeAppx.Provisioning("Microsoft.MicrosoftEdge.Stable"));
        var engine = new TweakEngine(fake.Context, new SqliteJournalStore(_db.Value.Database));
        // As an earlier version made it for a pick of Edge, whatever the id came from.
        var edge = new Tweak
        {
            Id = "apps.package.Microsoft.MicrosoftEdge.Stable", Category = "apps", Title = "Remove Microsoft Edge",
            Description = "Microsoft.MicrosoftEdge.Stable", Evidence = Evidence.Situational, Tier = Tier.Moderate, Profiles = [],
            EvidenceNote = "Win11Debloat doesn't rate it.", UndoNote = "Re-registers the app if its files remain.",
            Operations = [new AppxRemoveOp { Name = "Microsoft.MicrosoftEdge.Stable" }],
        };

        var report = engine.Evaluate(edge);
        var result = engine.Apply([edge], new ApplyOptions());

        Assert.Equal((TweakState.NotApplicable, "Widgets and web apps need it"), (report.State, report.StateReason));
        Assert.Null(result.BatchId);
        Assert.Equal("Microsoft.MicrosoftEdge.Stable", Assert.Single(fake.Appx.Installed).Name);
        Assert.Single(fake.Appx.Provisioned);
        Assert.False(fake.Registry.KeyExists(RegHive.HKLM, AppxRemoveHandler.MarkerKey("Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe")));
    }

    [Fact]
    public void Picked_packages_resolve_after_the_catalog_in_the_order_they_were_picked()
    {
        var selection = new Selection
        {
            Profiles = [],
            Include = ["apps.package.Zeta.Notes", "apps.package.Alpha.Notes", "apps.clipchamp", "apps.package.Beta.Notes", "apps.package.Bad_Name"],
            Exclude = ["apps.package.Beta.Notes"],
        };

        var resolved = SelectionResolver.Resolve(Catalog, selection);

        Assert.Equal(["apps.clipchamp", "apps.package.Zeta.Notes", "apps.package.Alpha.Notes"], resolved.Tweaks.Select(t => t.Id));
        Assert.Contains(resolved.Warnings, w => w.Contains("apps.package.Bad_Name"));
        // Saved again, the picks stay: they are tweaks this version has.
        var edited = SelectionEditor.Modify(selection, Catalog, ["apps.package.Gamma.Notes"], []);
        Assert.Equal(["apps.package.Zeta.Notes", "apps.package.Alpha.Notes", "apps.clipchamp", "apps.package.Beta.Notes", "apps.package.Gamma.Notes"],
            edited.Include);
        Assert.Equal(["apps.package.Beta.Notes"], edited.Exclude);
    }
}
