using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;

namespace Zeroframe.Core.Tests;

/// <summary>What "zeroframe valorant" reports and says to do about the settings it flags; nothing here reads or changes the PC.</summary>
public class CliValorantReportTests
{
    private const string SetupLine = "Zeroframe sets display mode and VSync: close VALORANT and the Riot Client, then run zeroframe setup as admin.";
    private const string DisplayModePath = "  In VALORANT: Settings > Video > General > Display mode > Fullscreen.";
    private const string VsyncPath = "  In VALORANT: Settings > Video > Graphics quality > VSync > Off.";

    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private static readonly IGameReport Report = ValorantModule.Instance.Settings.Report;

    /// <summary>The two display settings Zeroframe's user-scoped valorant tweaks set, both off what the report recommends.</summary>
    private static readonly SettingCheck[] Changed =
    [
        new("Display mode", CheckStatus.Change, "Windowed fullscreen", "Fullscreen", "Video > General", "valorant.fullscreen"),
        new("VSync", CheckStatus.Change, "On", "Off", "Video > Graphics quality", "valorant.vsync-off"),
    ];

    private static HashSet<string> PcFacts(bool vanguard) =>
        vanguard
            ? new(StringComparer.Ordinal) { Facts.Desktop, ValorantModule.Instance.Detection.Fact }
            : new(StringComparer.Ordinal) { Facts.Desktop };

    [Fact]
    public void Setup_is_named_where_it_sets_the_game_settings()
    {
        var lines = ValorantReport.Advice(Changed, Catalog, PcFacts(vanguard: true), otherAccount: null);

        Assert.Contains(SetupLine, lines);
        Assert.DoesNotContain(lines, l => l.Contains("In VALORANT:", StringComparison.Ordinal));
    }

    [Fact]
    public void Without_Vanguard_the_report_gives_the_in_game_path_instead_of_setup()
    {
        // Settings files outlive the game; Setup's game tweaks need the Vanguard service (app.valorant).
        var lines = ValorantReport.Advice(Changed, Catalog, PcFacts(vanguard: false), otherAccount: null);

        Assert.DoesNotContain(lines, l => l.Contains("setup as admin", StringComparison.Ordinal));
        Assert.Equal(["Zeroframe's setup doesn't set these on this PC, so change them in game:", DisplayModePath, VsyncPath], lines);
    }

    [Fact]
    public void As_another_account_the_report_says_whose_settings_it_reads_and_names_no_setup()
    {
        using var valorant = new TempFolder();
        valorant.Write(@"WindowsClient\GameUserSettings.ini", "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=1\r\nbUseVSync=True\r\n");
        valorant.Write(@"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini", "[Settings]\r\nEAresIntSettingName::TextureQuality=1\r\n");
        valorant.Write(@"0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d-na\Windows\RiotUserSettings.ini", "[Settings]\r\nEAresIntSettingName::TextureQuality=0\r\n");
        var asPlayer = Report.Lines(valorant.Root, "0a1b2c3d", PcFacts(vanguard: true), Catalog, null);
        Assert.StartsWith("VALORANT settings, account 0a1b2c3d-na", asPlayer[0]);
        Assert.Contains(SetupLine, asPlayer);
        // %LOCALAPPDATA% is the administrator's then: the report reads it and says so. Setup as them leaves user tweaks out.
        var other = new OtherAccount(@"PC\admin", @"PC\player");

        var lines = Report.Lines(valorant.Root, "0a1b2c3d", PcFacts(vanguard: true), Catalog, other);

        Assert.Equal(@"These are the VALORANT settings of PC\admin, the account Zeroframe runs as, not of PC\player.", lines[0]);
        Assert.StartsWith("VALORANT settings, account 0a1b2c3d-na", lines[1]);
        Assert.Equal(asPlayer.Where(l => l.StartsWith("  ", StringComparison.Ordinal)).Take(4), lines.Where(l => l.StartsWith("  ", StringComparison.Ordinal)).Take(4));
        Assert.DoesNotContain(lines, l => l.Contains("setup as admin", StringComparison.Ordinal));
        Assert.Equal([@"Zeroframe's setup leaves these out while it runs as PC\admin, so change them in game:", DisplayModePath, VsyncPath],
            lines.SkipWhile(l => !l.StartsWith("Zeroframe's setup", StringComparison.Ordinal)).Take(3));
    }

    [Fact]
    public void As_another_account_an_empty_profile_says_whose_was_searched()
    {
        using var valorant = new TempFolder();
        Assert.Equal(["No VALORANT settings found. Start VALORANT and sign in once."],
            Report.Lines(valorant.Root, null, PcFacts(vanguard: true), Catalog, null));
        // Starting the game as the player wouldn't put settings in the administrator's profile.
        var other = new OtherAccount(@"PC\admin", @"PC\player");

        var lines = Report.Lines(valorant.Root, null, PcFacts(vanguard: true), Catalog, other);

        Assert.Equal([@"No VALORANT settings in the profile of PC\admin, the account Zeroframe runs as, not of PC\player. For PC\player's, run zeroframe valorant in a terminal that isn't elevated, as PC\player."], lines);
    }

    [Fact]
    public void As_another_account_a_missing_account_names_the_profile_searched()
    {
        using var valorant = new TempFolder();
        valorant.Write(@"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini", "[Settings]\r\n");
        Assert.Equal("No account \"0a1b2c3d\". Accounts: e5d3f550-br.", Assert.Throws<UnknownAccountException>(() =>
            Report.Lines(valorant.Root, "0a1b2c3d", PcFacts(vanguard: true), Catalog, null)).Message);
        var other = new OtherAccount(@"PC\admin", @"PC\player");

        var error = Assert.Throws<UnknownAccountException>(() => Report.Lines(valorant.Root, "0a1b2c3d", PcFacts(vanguard: true), Catalog, other));

        Assert.Equal(@"No account ""0a1b2c3d"" in the VALORANT settings of PC\admin, the account Zeroframe runs as, not of PC\player. Accounts there: e5d3f550-br. For PC\player's, run zeroframe valorant in a terminal that isn't elevated, as PC\player.", error.Message);
    }

    [Fact]
    public void An_unreadable_account_order_file_matters_to_the_report_only_with_several_accounts()
    {
        using var valorant = new TempFolder();
        valorant.Write(@"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini", "[Settings]\r\n");
        valorant.Write(@"WindowsClient\GameUserSettings.ini", "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=0\r\n");
        // RiotLocalMachine.ini orders the accounts; "Café" in ANSI is neither UTF-8 nor UTF-16.
        File.WriteAllBytes(valorant.Track(@"WindowsClient\RiotLocalMachine.ini"), [.. "[UserInfo]\r\nLastKnownUser=Caf"u8, 0xE9, 0x0D, 0x0A]);

        Assert.StartsWith("VALORANT settings, account e5d3f550-br", Report.Lines(valorant.Root, null, PcFacts(vanguard: true), Catalog, null)[0]);

        // Which of two signed in last is unknown: the report stops as it did before.
        valorant.Write(@"0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d-na\Windows\RiotUserSettings.ini", "[Settings]\r\n");
        Assert.Throws<InvalidDataException>(() => Report.Lines(valorant.Root, null, PcFacts(vanguard: true), Catalog, null));
    }

    [Fact]
    public void Settings_that_follow_the_Riot_account_keep_their_own_advice()
    {
        SettingCheck[] synced = [new("Bloom", CheckStatus.Change, "On", "Off", "Video > Graphics quality")];

        var lines = ValorantReport.Advice(synced, Catalog, PcFacts(vanguard: false), new OtherAccount(@"PC\admin", @"PC\player"));

        Assert.Equal(["! settings follow your Riot account, so change them in game: Zeroframe only reads that file."], lines);
    }
}
