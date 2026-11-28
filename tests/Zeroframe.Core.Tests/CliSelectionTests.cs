using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>How the CLI reads and edits a selection; nothing here changes the PC.</summary>
public class CliSelectionTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    [Fact]
    public void A_profile_file_of_an_older_version_reads_as_it_was_meant()
    {
        using var folder = new TempFolder();
        var old = folder.Write("old.json", """{ "version": 1, "profiles": ["debloat"], "exclude": ["ai.recall"] }""");
        var current = folder.Write("current.json", """{ "version": 2, "exclude": ["ai.recall"] }""");
        var newer = folder.Write("newer.json", """{ "version": 4 }""");

        var upgraded = Commands.ReadProfile(old);

        Assert.Equal(Selection.CurrentVersion, upgraded.Version);
        Assert.Equal(["ai.recall", "ai.recall-user"], upgraded.Exclude);
        Assert.Equal(["ai.recall"], Commands.ReadProfile(current).Exclude);
        var e = Assert.Throws<UsageException>(() => Commands.ReadProfile(newer));
        Assert.Equal($"{newer} has profile version 4; this Zeroframe reads versions 1 to 3.", e.Message);
    }

    [Fact]
    public void A_profile_file_without_a_version_reads_as_version_1()
    {
        using var folder = new TempFolder();
        var bare = folder.Write("bare.json", """{ "exclude": ["ai.recall"] }""");
        var cased = folder.Write("cased.json", """{ "Version": 2, "exclude": ["ai.recall"] }""");
        var empty = folder.Write("empty.json", "null");

        var upgraded = Commands.ReadProfile(bare);

        // Version 1 read this file as its own: excluding Recall kept its snapshots, which ai.recall-user now deletes.
        Assert.Equal(["ai.recall", "ai.recall-user"], upgraded.Exclude);
        Assert.Equal(Selection.CurrentVersion, upgraded.Version);
        Assert.Equal(["ai.recall"], Commands.ReadProfile(cased).Exclude);
        Assert.Equal($"{empty} is empty.", Assert.Throws<UsageException>(() => Commands.ReadProfile(empty)).Message);
    }

    [Fact]
    public void A_package_picked_in_any_casing_is_saved_as_Windows_names_it()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(FakeAppx.Package("SpotifyAB.SpotifyMusic"));
        Selection Modify(Selection selection, params string[] args) => Commands.Modify(selection, CommandLine.Parse(["select", .. args]), Catalog, () => fake.Appx);

        var picked = Modify(new Selection(), "--include", "apps.package.spotifyab.spotifymusic");

        Assert.Equal(["apps.package.SpotifyAB.SpotifyMusic"], picked.Include);
        // The Apps screen's id is the same, and dropping the pick in any casing drops it.
        Assert.Empty(Modify(picked, "--exclude", "apps.package.SPOTIFYAB.SPOTIFYMUSIC").Include);
        Assert.Equal("Windows doesn't list Contoso.Missing on this PC.",
            Assert.Throws<UsageException>(() => Modify(new Selection(), "--include", "apps.package.Contoso.Missing")).Message);
        // Nothing reads the packages for a line that picks none.
        Assert.Equal(["apps.maps"], Commands.Modify(new Selection(), CommandLine.Parse(["select", "--include", "apps.maps"]), Catalog,
            () => throw new InvalidOperationException("Read the packages.")).Include);
    }

    [Fact]
    public void Including_Edge_is_refused_with_why_Zeroframe_keeps_it()
    {
        var fake = new FakePlatform();
        // Developer-signed and removable, as Windows lists Edge's package: only the keep list stops the pick.
        fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge"));
        string Refusal(string id) => Assert.Throws<UsageException>(() =>
            Commands.Modify(new Selection(), CommandLine.Parse(["select", "--include", id]), Catalog, () => fake.Appx)).Message;

        Assert.Equal("Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.",
            Refusal("apps.package.Microsoft.MicrosoftEdge.Stable"));
        Assert.Equal("Zeroframe doesn't remove microsoft.microsoftedge.stable. Widgets and web apps need it.",
            Refusal("apps.package.microsoft.microsoftedge.stable"));
        Assert.Equal("Unknown tweak \"apps.edge\". List them with \"zeroframe list\".", Refusal("apps.edge"));
    }
}
