using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Tests;

public class ValorantSettingsTests
{
    private const string Main = "e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420";
    private const string Second = "739f8cca-ccb3-5621-b37f-6bd74958b3c8";

    /// <summary>A PC with an NVIDIA card, where every setting applies.</summary>
    private static readonly IReadOnlySet<string> Nvidia = new HashSet<string>(StringComparer.Ordinal) { Facts.GpuNvidia };

    [Fact]
    public void Reports_each_setting_against_the_competitive_value()
    {
        using var temp = new TempFolder();
        // The shared display file is the live one; the account's copy is older.
        temp.Write(@"WindowsClient\GameUserSettings.ini",
            "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=True\r\nResolutionSizeX=1920\r\nResolutionSizeY=1080\r\nFullscreenMode=1\r\n");
        temp.Write($@"{Main}-br\WindowsClient\GameUserSettings.ini",
            "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=False\r\nResolutionSizeX=1280\r\nResolutionSizeY=720\r\n");
        temp.Write($@"{Main}-br\Windows\RiotUserSettings.ini",
            "[Settings]\r\nEAresIntSettingName::MaterialQuality=1\r\nEAresIntSettingName::TextureQuality=0\r\n"
            + "EAresBoolSettingName::DisableDistortion=True\r\nEAresIntSettingName::NvidiaReflexLowLatencySetting=2\r\n"
            + "EAresBoolSettingName::LimitFramerateAlways=True\r\nEAresFloatSettingName::MaxFramerateAlways=400\r\n"
            + "EAresIntSettingName::AntiAliasing=2\r\nEAresBoolSettingName::ImproveClarity=True\r\nEAresIntSettingName::NetworkSmoothing=1\r\n");

        var account = Assert.Single(ValorantSettings.Accounts(temp.Root));
        var checks = ValorantSettings.Check(account, Nvidia, cpuThreads: 8).ToDictionary(c => c.Setting);

        Assert.Equal("e5d3f550-br", account.ShortName);
        Assert.Equal((CheckStatus.Change, "Windowed fullscreen"), (checks["Display mode"].Status, checks["Display mode"].Current));
        Assert.Equal("valorant.fullscreen", checks["Display mode"].Tweak);
        Assert.Equal((CheckStatus.Change, "On"), (checks["VSync"].Status, checks["VSync"].Current));
        Assert.Equal("1920x1080", checks["Resolution"].Current);
        Assert.Equal((CheckStatus.Change, "Medium"), (checks["Material quality"].Status, checks["Material quality"].Current));
        Assert.Equal(CheckStatus.Good, checks["Texture quality"].Status);
        Assert.Equal((CheckStatus.Unknown, "game default"), (checks["Detail quality"].Status, checks["Detail quality"].Current));
        Assert.Equal((CheckStatus.Change, "On"), (checks["Improve clarity"].Status, checks["Improve clarity"].Current));
        Assert.Equal((CheckStatus.Good, "Off (default)"), (checks["Experimental sharpening"].Status, checks["Experimental sharpening"].Current));
        Assert.Equal((CheckStatus.Good, "On (default)"), (checks["Multithreaded rendering"].Status, checks["Multithreaded rendering"].Current));
        Assert.Equal((CheckStatus.Change, "Moderate"), (checks["Network buffering"].Status, checks["Network buffering"].Current));
        Assert.Equal((CheckStatus.Good, "Off"), (checks["Distortion"].Status, checks["Distortion"].Current));
        Assert.Equal((CheckStatus.Good, "On + Boost"), (checks["NVIDIA Reflex"].Status, checks["NVIDIA Reflex"].Current));
        Assert.Equal("capped at 400", checks["FPS limit"].Current);
        Assert.Equal((CheckStatus.Change, "MSAA 4x"), (checks["Anti-aliasing"].Status, checks["Anti-aliasing"].Current));
        Assert.Equal("On", checks["Multithreaded rendering"].Recommended);
    }

    [Fact]
    public void Settings_missing_from_the_files_show_the_game_defaults()
    {
        using var temp = new TempFolder();
        temp.Write($@"{Main}-br\WindowsClient\GameUserSettings.ini", "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=False\r\n");
        temp.Write($@"{Main}-br\Windows\RiotUserSettings.ini", "[Settings]\r\nEAresIntSettingName::AntiAliasing=0\r\n");

        var checks = ValorantSettings.Check(ValorantSettings.Accounts(temp.Root)[0], Nvidia, cpuThreads: 8).ToDictionary(c => c.Setting);

        Assert.Equal((CheckStatus.Good, "Fullscreen (default)"), (checks["Display mode"].Status, checks["Display mode"].Current));
        Assert.Equal((CheckStatus.Good, "Minimum (default)"), (checks["Network buffering"].Status, checks["Network buffering"].Current));
        Assert.Equal((CheckStatus.Good, "None"), (checks["Anti-aliasing"].Status, checks["Anti-aliasing"].Current));
    }

    [Fact]
    public void Reflex_is_only_checked_with_an_NVIDIA_card_and_multithreading_needs_8_threads()
    {
        using var temp = new TempFolder();
        temp.Write($@"{Main}-br\Windows\RiotUserSettings.ini", "[Settings]\r\nEAresIntSettingName::NvidiaReflexLowLatencySetting=2\r\n");
        var account = ValorantSettings.Accounts(temp.Root)[0];

        var checks = ValorantSettings.Check(account, new HashSet<string>(StringComparer.Ordinal) { Facts.GpuAmd }, cpuThreads: 4);

        Assert.DoesNotContain(checks, c => c.Setting == "NVIDIA Reflex");
        Assert.StartsWith("Off", checks.Single(c => c.Setting == "Multithreaded rendering").Recommended);
        var reflex = Assert.Single(ValorantSettings.Check(account, Nvidia, cpuThreads: 8), c => c.Setting == "NVIDIA Reflex");
        Assert.Equal([Facts.GpuNvidia], reflex.AppliesWhen);
        Assert.All(ValorantSettings.Check(account, Nvidia, cpuThreads: 8).Where(c => c.Setting != "NVIDIA Reflex"), c => Assert.Empty(c.AppliesWhen));
    }

    [Theory]
    [InlineData("", CheckStatus.Unknown, "game default", CheckStatus.Unknown, "game default")]
    [InlineData("EAresBoolSettingName::EnableInstabilityIndicators=False\r\nEAresIntSettingName::PlayerPerfShowNetworkRtt=0\r\n",
        CheckStatus.Change, "Off", CheckStatus.Change, "Network RTT hidden")]
    [InlineData("EAresBoolSettingName::EnableInstabilityIndicators=True\r\nEAresIntSettingName::PlayerPerfShowNetworkRtt=3\r\n"
        + "EAresIntSettingName::PlayerPerfShowPacketLossPercentage=1\r\n",
        CheckStatus.Good, "On", CheckStatus.Good, "Network RTT and Packet Loss shown")]
    [InlineData("EAresIntSettingName::PlayerPerfShowNetworkRtt=1\r\n", CheckStatus.Unknown, "game default",
        CheckStatus.Unknown, "Network RTT shown, Packet Loss not in the file")]
    public void Network_problem_icons_and_stats_should_show(string lines, CheckStatus indicators, string indicatorsNow, CheckStatus stats, string statsNow)
    {
        using var temp = new TempFolder();
        temp.Write($@"{Main}-br\Windows\RiotUserSettings.ini", "[Settings]\r\n" + lines);

        var checks = ValorantSettings.Check(ValorantSettings.Accounts(temp.Root)[0], Nvidia, cpuThreads: 8).ToDictionary(c => c.Setting);

        Assert.Equal((indicators, indicatorsNow), (checks["Instability indicators"].Status, checks["Instability indicators"].Current));
        Assert.Equal((stats, statsNow), (checks["Network stats"].Status, checks["Network stats"].Current));
    }

    [Fact]
    public void The_account_that_signed_in_last_comes_first()
    {
        using var temp = new TempFolder();
        var main = temp.Write($@"{Main}-br\WindowsClient\GameUserSettings.ini", "");
        var second = temp.Write($@"{Second}-na\WindowsClient\GameUserSettings.ini", "");
        File.SetLastWriteTime(main, DateTime.Now.AddDays(-3));
        File.SetLastWriteTime(second, DateTime.Now);
        temp.Write(@"WindowsClient\RiotLocalMachine.ini", $"[UserInfo]\r\nLastKnownUser={Main}\r\n");
        temp.Write(@"docks-A3FE\Windows\RiotUserSettings.ini", "");
        temp.Write(@"CrashReportClient\UECC-1\CrashReportClient.ini", "");

        var accounts = ValorantSettings.Accounts(temp.Root);

        Assert.Equal(new[] { "e5d3f550-br", "739f8cca-na" }, accounts.Select(a => a.ShortName));
    }

    [Fact]
    public void Diff_lists_added_changed_and_removed_keys()
    {
        using var temp = new TempFolder();
        const string file = @"x-br\Windows\RiotUserSettings.ini";
        temp.Write(file, "[Settings]\r\nKeep=1\r\nChange=1\r\nRemove=1\r\n");
        temp.Write(@"CrashReportClient\UECC-1\CrashReportClient.ini", "[A]\r\nB=1\r\n");
        // Saved and read back, as "valorant capture" and "valorant diff" do.
        var report = ValorantModule.Instance.Settings.Report;
        var before = JsonSerializer.Deserialize<GameCapture>(
            JsonSerializer.Serialize(report.Capture(temp.Root), ZeroframeJson.Options), ZeroframeJson.Options)!;
        temp.Write(file, "[Settings]\r\nkeep=1\r\nChange=2\r\nAdd=1\r\n");

        var changes = GameCapture.Diff(before, report.Capture(temp.Root));

        Assert.Equal(
            new[]
            {
                new IniChange(file, "[Settings] Add", null, "1"),
                new IniChange(file, "[Settings] Change", "1", "2"),
                new IniChange(file, "[Settings] Remove", "1", null),
            },
            changes);
    }
}
