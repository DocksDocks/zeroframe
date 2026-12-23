using System.Buffers;
using System.Globalization;
using System.Text;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class NvidiaAuditTests
{
    // Setting IDs and values from NvApiDriverSettings.h (github.com/NVIDIA/nvapi), except SILK Smoothness, which NVIDIA
    // Profile Inspector's Reference.xml lists.
    private const uint Vsync = 0x00A879CF;
    private const uint VsyncForceOff = 0x08416747;
    private const uint VsyncForceOn = 0x47814940;
    private const uint PreRenderLimit = 0x007BA09E;
    private const uint PowerMode = 0x1057EB71;
    private const uint PowerAdaptive = 0;
    private const uint PowerPreferMax = 1;
    private const uint MaxFrameRate = 0x10835002;
    private const uint Silk = 0x00987251;
    private const uint SilkUltra = 3;
    private const uint ShaderCache = 0x00198FFF;
    private const uint ShaderCacheOff = 0;
    private const uint CacheSize = 0x00AC8497;
    private const uint CacheSizeUnlimited = 0xFFFFFFFF;
    // PS_TEXFILTER_NO_NEG_LODBIAS: OFF 0, ON 1.
    private const uint NegativeLodBias = 0x0019BB68;

    private const string ValorantExe = "VALORANT-Win64-Shipping.exe";
    private const string RainbowSixExe = "RainbowSix.exe";
    private const string LeagueExe = "League of Legends.exe";
    private const string ControlPanelHelp = "https://www.nvidia.com/content/Control-Panel-Help/vLatest/en-us/mergedProjects/nv3d/Manage_3D_Settings_(reference).htm";

    private static readonly IReadOnlyList<Tweak> Tweaks = TweakCatalog.LoadEmbedded().Tweaks;

    [Fact]
    public void Report_lists_games_and_user_values()
    {
        var fake = new FakePlatform();
        fake.Nvidia.Global.User[Vsync] = VsyncForceOff;
        fake.Nvidia.Global.Shipped[PowerMode] = 2;
        var valorant = AddValorant(fake);
        valorant.Shipped[PreRenderLimit] = 1;
        valorant.User[MaxFrameRate] = 141;
        valorant.User[0x12345678] = 5;
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("League") { Apps = { LeagueExe }, User = { [PreRenderLimit] = 1 } });
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Tool") { Apps = { "tool.exe" }, User = { [PowerMode] = PowerPreferMax } });
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Program only") { Apps = { "other.exe" } });

        var report = Report(fake);

        Assert.Equal("610.88", report.DriverVersion);
        // The facts describe the fastest display. Without them, nothing says that G-SYNC is off.
        Assert.Equal("not reported as on", report.Gsync);
        // A value that NVIDIA ships is not a user value.
        Assert.Equal("Base Profile", report.Global.Name);
        Assert.Equal(new[] { "Vertical Sync = Off" }, Shown(report.Global));
        Assert.Null(report.Base);
        // Every supported game, also a game that no profile lists.
        Assert.Equal(new[] { "valorant", "r6", "lol" }, report.Games.Select(g => g.Game.Id));
        var game = Game(report, "valorant");
        Assert.Equal(ValorantExe, game.Game.Program);
        Assert.IsType<NvidiaLookup.Established>(game.Lookup);
        Assert.Equal("Valorant", game.Profile!.Name);
        Assert.False(game.Profile.Candidate);
        // A setting that Zeroframe never writes has its name. A setting that Zeroframe does not name shows its ID.
        Assert.Equal(new[] { "Max Frame Rate = 141 FPS", "0x12345678 = 0x00000005" }, Shown(game.Profile));
        var unlisted = Game(report, "r6");
        Assert.IsType<NvidiaLookup.Unlisted>(unlisted.Lookup);
        Assert.Null(unlisted.Profile);
        Assert.Equal(new[] { "Maximum pre-rendered frames = 1" }, Shown(Game(report, "lol").Profile!));
        // The other profiles with user values. A profile with only a program of its own has none.
        Assert.Equal(new[] { "Tool: Power management mode = Prefer maximum performance" },
            report.Others.SelectMany(p => Shown(p).Select(value => $"{p.Name}: {value}")));

        fake.Facts.Add(Facts.NvidiaGsync);
        Assert.Equal("on", Report(fake).Gsync);
        fake.Facts.Remove(Facts.NvidiaGsync);
        fake.Facts.Add(Facts.NvidiaGsyncUnknown);
        Assert.Equal("unknown", Report(fake).Gsync);

        // Under a selected global preset, the base profile follows the preset.
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Preset", predefined: true) { IsSelectedGlobal = true, User = { [Silk] = SilkUltra } });
        var underPreset = Report(fake);
        Assert.Equal("Preset", underPreset.Global.Name);
        Assert.Equal(new[] { "SILK Smoothness = Ultra" }, Shown(underPreset.Global));
        Assert.Equal("Base Profile", underPreset.Base!.Name);
        Assert.Equal(new[] { "Vertical Sync = Off" }, Shown(underPreset.Base));
        Assert.Equal(new[] { "Tool" }, underPreset.Others.Select(p => p.Name));
    }

    /// <summary>The report names the values of a setting that changes what a player sees as the NVIDIA Control Panel does.</summary>
    [Theory]
    [InlineData(0u, "Allow")]
    [InlineData(1u, "Clamp")]
    public void Negative_LOD_bias_values_have_the_Control_Panel_labels(uint value, string label)
    {
        var fake = new FakePlatform();
        fake.Nvidia.Global.User[NegativeLodBias] = value;

        Assert.Equal(new[] { $"Texture filtering - Negative LOD bias = {label}" }, Shown(Report(fake).Global));
    }

    [Fact]
    public void Effective_values_follow_the_chain()
    {
        var fake = new FakePlatform();
        var valorant = AddValorant(fake);
        var preset = new FakeNvidia.FakeProfile("Preset", predefined: true) { IsSelectedGlobal = true };
        fake.Nvidia.Profiles.Add(preset);
        // The first profile that stores a setting supplies it: the game's profile, the selected global profile, then the base profile.
        valorant.User[Vsync] = VsyncForceOff;
        preset.User[Vsync] = VsyncForceOn;
        preset.Shipped[PreRenderLimit] = 1;
        fake.Nvidia.Global.User[PreRenderLimit] = 3;
        fake.Nvidia.Global.User[PowerMode] = PowerPreferMax;
        // The default of the driver, not the 16 GB of NVIDIA's header.
        fake.Nvidia.Defaults[CacheSize] = new NvidiaTypedValue.Dword(0x2000);

        var snapshot = NvidiaAudit.Read(fake.Nvidia, customized: true);
        var game = Game(Report(fake, snapshot), "valorant");

        Assert.Equal(new NvidiaEffectiveValue("Off", NvidiaSettingSource.Profile, "Valorant", UserValue: true), Effective(game, Vsync));
        Assert.Equal(new NvidiaEffectiveValue("1", NvidiaSettingSource.Global, "Preset", UserValue: false), Effective(game, PreRenderLimit));
        Assert.Equal(new NvidiaEffectiveValue("Prefer maximum performance", NvidiaSettingSource.Base, "Base Profile", UserValue: true),
            Effective(game, PowerMode));
        Assert.Equal(new NvidiaEffectiveValue("8192 MB", NvidiaSettingSource.Default, null, UserValue: false), Effective(game, CacheSize));
        // No profile lists Rainbow Six Siege, so its chain starts at the selected global profile.
        Assert.Equal(new NvidiaEffectiveValue("On", NvidiaSettingSource.Global, "Preset", UserValue: true),
            Effective(Game(Report(fake, snapshot), "r6"), Vsync));
        // Other readers get the same values, but no driver default.
        Assert.Equal(new NvidiaSettingValue(VsyncForceOff, NvidiaSettingSource.Profile, UserValue: true), NvidiaAudit.EffectiveValue(snapshot, ValorantExe, Vsync));
        Assert.Equal(new NvidiaSettingValue(PowerPreferMax, NvidiaSettingSource.Base, UserValue: true), NvidiaAudit.EffectiveValue(snapshot, ValorantExe, PowerMode));
        Assert.Null(NvidiaAudit.EffectiveValue(snapshot, ValorantExe, CacheSize));
    }

    [Fact]
    public void Unknown_settings_get_no_default()
    {
        var fake = new FakePlatform();
        AddValorant(fake);
        // A driver before R495 does not know the size limit of the shader cache, though NVIDIA's header gives it a default.
        fake.Nvidia.Defaults.Remove(CacheSize);
        fake.Nvidia.Defaults.Remove(MaxFrameRate);
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("League") { Apps = { LeagueExe }, User = { [CacheSize] = 256 } });

        var snapshot = NvidiaAudit.Read(fake.Nvidia, customized: true);
        var report = Report(fake, snapshot);

        Assert.Null(Effective(Game(report, "valorant"), CacheSize));
        Assert.Null(Effective(Game(report, "valorant"), MaxFrameRate));
        Assert.Equal(new NvidiaEffectiveValue("256 MB", NvidiaSettingSource.Profile, "League", UserValue: true), Effective(Game(report, "lol"), CacheSize));
        // Without a default to compare with, a size is not small, but it is not compared either. The stored value still shows.
        Assert.Empty(NvidiaAudit.Problems(snapshot));
        var stored = Assert.Single(Assert.Single(NvidiaAudit.ShaderCache(snapshot)).Values);
        Assert.Equal("256 MB", stored.ValueText);
        Assert.Null(stored.DefaultText);
        Assert.Null(stored.Fault);
        Assert.True(stored.Uncompared);
    }

    [Fact]
    public void Key_settings_show_values_and_links()
    {
        var fake = new FakePlatform();
        var valorant = AddValorant(fake);
        // Values that guides often call wrong get no verdict.
        valorant.User[Vsync] = VsyncForceOn;
        valorant.User[MaxFrameRate] = 60;
        valorant.User[Silk] = SilkUltra;
        fake.Nvidia.Global.User[PowerMode] = PowerAdaptive;

        var report = Report(fake);
        var keys = Game(report, "valorant").KeySettings;

        Assert.Equal(new[]
        {
            "Vertical Sync", "Maximum pre-rendered frames", "Power management mode", "Max Frame Rate", "SILK Smoothness", "Shader Cache",
            "Shader disk cache maximum size",
        }, keys.Select(k => k.Setting));
        Assert.Equal(new NvidiaEffectiveValue?[]
        {
            new("On", NvidiaSettingSource.Profile, "Valorant", UserValue: true),
            new("Use the 3D application setting", NvidiaSettingSource.Default, null, UserValue: false),
            new("Adaptive", NvidiaSettingSource.Global, "Base Profile", UserValue: true),
            new("60 FPS", NvidiaSettingSource.Profile, "Valorant", UserValue: true),
            new("Ultra", NvidiaSettingSource.Profile, "Valorant", UserValue: true),
            new("On", NvidiaSettingSource.Default, null, UserValue: false),
            new("16 GB", NvidiaSettingSource.Default, null, UserValue: false),
        }, keys.Select(k => k.Effective));
        Assert.All(keys, k => Assert.Equal(ControlPanelHelp, k.Links[0].Url));
        Assert.Equal(new[]
        {
            "https://www.nvidia.com/en-us/geforce/guides/system-latency-optimization-guide/",
            "https://www.nvidia.com/en-gb/geforce/news/gamescom-2019-game-ready-driver "
                + "https://www.nvidia.com/en-us/geforce/news/geforce-rtx-4070-ti-super-rtx-video-hdr-game-ready-driver/",
            "https://www.nvidia.com/en-us/geforce/news/reflex-low-latency-platform/#prefer-maximum-performance "
                + "https://us.download.nvidia.com/Windows/610.88/610.88-win11-win10-release-notes.pdf",
            "https://www.nvidia.com/en-us/geforce/news/nvidia-geforce-ces-2020-game-ready-driver/#frame-rate-limiter",
            "", "", "",
        }, keys.Select(k => string.Join(" ", k.Links.Skip(1).Select(link => link.Url))));
        // Each Zeroframe tweak that sets the setting for the game's executable.
        Assert.Equal(new[] { "nvidia.valorant-vsync-app", "nvidia.valorant-low-latency-mode", "nvidia.valorant-max-power", "", "", "", "" },
            keys.Select(k => string.Join(" ", k.Tweaks.Select(t => t.Tweak.Id))));
        Assert.All(Game(report, "r6").KeySettings, k => Assert.Empty(k.Tweaks));
        // No verdict: none of these values is a problem.
        Assert.Empty(report.Problems);
    }

    [Theory]
    [InlineData("off by a user value in a game profile")]
    [InlineData("zero size in a game profile")]
    [InlineData("off by the value NVIDIA ships")]
    [InlineData("off in the global profile")]
    [InlineData("off in the base profile under a preset")]
    [InlineData("small size in the global profile")]
    [InlineData("unlimited size in the global profile")]
    [InlineData("nothing stored")]
    public void Cache_problems(string state)
    {
        var fake = new FakePlatform();
        var valorant = AddValorant(fake);
        // One profile that Rainbow Six Siege and League of Legends both use.
        var shared = new FakeNvidia.FakeProfile("Shared") { Apps = { RainbowSixExe, LeagueExe } };
        fake.Nvidia.Profiles.Add(shared);
        var global = fake.Nvidia.Global;
        string[] stored;
        switch (state)
        {
            case "off by a user value in a game profile":
                valorant.User[ShaderCache] = ShaderCacheOff;
                shared.User[ShaderCache] = ShaderCacheOff;
                stored =
                [
                    "nvidia-shader-cache-valorant [VALORANT-Win64-Shipping.exe] Valorant: Shader Cache = Off (default On), Off",
                    "nvidia-shader-cache-r6-lol [RainbowSix.exe, League of Legends.exe] Shared: Shader Cache = Off (default On), Off",
                ];
                break;
            case "zero size in a game profile":
                valorant.User[CacheSize] = 0;
                stored = ["nvidia-shader-cache-valorant [VALORANT-Win64-Shipping.exe] Valorant: Shader disk cache maximum size = 0 MB (default 16 GB), NoSize"];
                break;
            case "off by the value NVIDIA ships":
                valorant.Shipped[ShaderCache] = ShaderCacheOff;
                stored = [];
                break;
            case "off in the global profile":
                global.User[ShaderCache] = ShaderCacheOff;
                stored = ["nvidia-shader-cache-global [] Base Profile: Shader Cache = Off (default On), Off"];
                break;
            case "off in the base profile under a preset":
                fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Preset", predefined: true) { IsSelectedGlobal = true });
                global.User[ShaderCache] = ShaderCacheOff;
                stored = ["nvidia-shader-cache-base [] Base Profile: Shader Cache = Off (default On), Off"];
                break;
            case "small size in the global profile":
                global.User[CacheSize] = 256;
                stored = ["nvidia-shader-cache-global [] Base Profile: Shader disk cache maximum size = 256 MB (default 16 GB), SmallSize"];
                break;
            case "unlimited size in the global profile":
                global.User[CacheSize] = CacheSizeUnlimited;
                stored = ["nvidia-shader-cache-global [] Base Profile: Shader disk cache maximum size = Unlimited (default 16 GB), no problem"];
                break;
            case "nothing stored":
                stored = [];
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var snapshot = NvidiaAudit.Read(fake.Nvidia, customized: false);

        Assert.Equal(stored, NvidiaAudit.ShaderCache(snapshot).SelectMany(p => p.Values.Select(v =>
            $"{p.FindingId} [{string.Join(", ", p.Games.Select(g => g.Program))}] {p.Profile}: {v.Setting} = {v.ValueText} (default {v.DefaultText}), "
                + (v.Fault?.ToString() ?? "no problem"))));
        // One problem for each driver profile with a value that has a fault.
        var problems = NvidiaAudit.Problems(snapshot);
        Assert.Equal(stored.Where(s => !s.EndsWith("no problem", StringComparison.Ordinal)).Select(s => s[..s.IndexOf(' ', StringComparison.Ordinal)]).Distinct(),
            problems.Select(p => p.FindingId));
        foreach (var problem in problems)
        {
            if (problem.Role == NvidiaProfileRole.Game)
                Assert.Contains("NVIDIA does not document whether the driver reads a per-game", problem.Statement);
            else
                Assert.Null(problem.Statement);
        }
    }

    [Theory]
    [InlineData("qualified")]
    [InlineData("ambiguous")]
    [InlineData("a second binding elsewhere")]
    public void Uncertain_lookups_are_marked(string state)
    {
        var fake = new FakePlatform();
        var valorant = AddValorant(fake);
        valorant.User[ShaderCache] = ShaderCacheOff;
        valorant.User[Vsync] = VsyncForceOff;
        fake.Nvidia.Global.User[Vsync] = VsyncForceOn;
        switch (state)
        {
            case "qualified":
                // The only program entry of the game has a condition.
                valorant.Qualified = true;
                break;
            case "ambiguous":
                // Two installations, each with a path in a different profile.
                valorant.Apps.Remove(ValorantExe);
                valorant.Programs.Add(new NvidiaProgram(@"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\" + ValorantExe));
                fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Copy") { Programs = { new NvidiaProgram(@"D:\Games\" + ValorantExe) } });
                break;
            case "a second binding elsewhere":
                fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Copy") { Programs = { new NvidiaProgram(@"D:\Games\" + ValorantExe) } });
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var snapshot = NvidiaAudit.Read(fake.Nvidia, customized: true);
        var game = Game(Report(fake, snapshot), "valorant");

        Assert.IsNotType<NvidiaLookup.Established>(game.Lookup);
        switch (state)
        {
            case "qualified":
                // The report shows the candidate's values with the mark.
                Assert.Equal("Valorant", Assert.IsType<NvidiaLookup.Candidate>(game.Lookup).Profile.Name);
                Assert.True(game.Profile!.Candidate);
                Assert.Equal(new[] { "Shader Cache = Off", "Vertical Sync = Off" }, Shown(game.Profile));
                Assert.Equal(new NvidiaEffectiveValue("Off", NvidiaSettingSource.Profile, "Valorant", UserValue: true), Effective(game, Vsync));
                break;
            case "ambiguous":
                // No profile is known, so the global profile's values are not the game's either.
                Assert.IsType<NvidiaLookup.Ambiguous>(game.Lookup);
                Assert.Null(game.Profile);
                Assert.All(game.KeySettings, k => Assert.Null(k.Effective));
                break;
            default:
                // A profile that the report names for the game carries the mark.
                Assert.True(game.Profile is null || game.Profile.Candidate);
                break;
        }
        // An uncertain profile gives no problem, no value to other readers, and no change that a tweak can make.
        Assert.DoesNotContain(NvidiaAudit.Problems(snapshot), p => p.Role == NvidiaProfileRole.Game);
        Assert.Null(NvidiaAudit.EffectiveValue(snapshot, ValorantExe, Vsync));
        var tweaks = game.KeySettings.SelectMany(k => k.Tweaks).ToList();
        Assert.Equal(3, tweaks.Count);
        Assert.All(tweaks, t =>
        {
            Assert.Equal(NvidiaTweakState.CannotRun, t.State);
            Assert.Contains("NVIDIA profile for " + ValorantExe, t.Reason);
        });
    }

    [Theory]
    [InlineData("pending")]
    [InlineData("the game is running")]
    [InlineData("cannot run here")]
    [InlineData("counts the value as done")]
    public void Zeroframe_tweaks_show_their_state(string state)
    {
        var fake = new FakePlatform();
        var valorant = AddValorant(fake);
        switch (state)
        {
            case "pending":
                break;
            case "the game is running":
                fake.Processes.Running.Add("VALORANT-Win64-Shipping");
                break;
            case "cannot run here":
                // With G-SYNC on, the V-Sync tweak does not run, though its handler alone reads forced V-Sync as a change to make.
                fake.Facts.Add(Facts.NvidiaGsync);
                valorant.User[Vsync] = VsyncForceOn;
                break;
            case "counts the value as done":
                // The V-Sync tweak sets another value, but it counts Off as done.
                valorant.User[Vsync] = VsyncForceOff;
                valorant.User[PowerMode] = PowerPreferMax;
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var lines = Game(Report(fake), "valorant").KeySettings.SelectMany(k => k.Tweaks).ToDictionary(t => t.Tweak.Id);
        var vsync = lines["nvidia.valorant-vsync-app"];
        var power = lines["nvidia.valorant-max-power"];

        Assert.Equal("Use the application setting", vsync.Sets);
        Assert.Equal("Prefer maximum performance", power.Sets);
        switch (state)
        {
            case "pending":
                AssertLine(power, NvidiaTweakState.Pending, "pending", step: null, reason: null);
                break;
            case "the game is running":
                AssertLine(power, NvidiaTweakState.Pending, "pending", step: "Close VALORANT-Win64-Shipping.exe before applying.", reason: null);
                break;
            case "cannot run here":
                Assert.Equal(NvidiaTweakState.CannotRun, vsync.State);
                Assert.Equal("cannot run here", vsync.StateText);
                Assert.Contains("!nvidia.gsync", vsync.Reason);
                Assert.Null(vsync.Step);
                // The conditions of the power tweak hold.
                Assert.Equal(NvidiaTweakState.Pending, power.State);
                break;
            default:
                AssertLine(vsync, NvidiaTweakState.Done, "counts the current value as done", step: null, reason: null);
                AssertLine(power, NvidiaTweakState.Done, "counts the current value as done", step: null, reason: null);
                break;
        }
    }

    [Theory]
    [InlineData("delayed start")]
    [InlineData("unreadable start type")]
    [InlineData("another company")]
    public void Nvidia_services_show_their_start_type(string state)
    {
        var sources = new FakeScanSources();
        string[] expected;
        switch (state)
        {
            case "delayed start":
                sources.ServiceList.Add(new ServiceInfo("NVDisplay.ContainerLocalSystem", "NVIDIA Display Container LS", ServiceStart.AutomaticDelayed));
                expected = ["NVIDIA Display Container LS (NVDisplay.ContainerLocalSystem): Automatic (delayed start)"];
                break;
            case "unreadable start type":
                sources.ServiceList.Add(new ServiceInfo("NvContainerLocalSystem", "NVIDIA LocalSystem Container", null));
                expected = ["NVIDIA LocalSystem Container (NvContainerLocalSystem): start type unreadable"];
                break;
            case "another company":
                // Microsoft's Network Virtualization Service has a name that starts with "nv".
                sources.ServiceList.Add(new ServiceInfo("nvagent", "Network Virtualization Service", ServiceStart.Manual));
                sources.ServiceList.Add(new ServiceInfo("NVDisplay.ContainerLocalSystem", "NVIDIA Display Container LS", ServiceStart.Automatic));
                expected = ["NVIDIA Display Container LS (NVDisplay.ContainerLocalSystem): Automatic"];
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var fake = new FakePlatform();
        var report = Report(fake, NvidiaAudit.Read(fake.Nvidia, customized: true), sources.Services());

        Assert.Equal(expected, report.Services.Select(s => $"{s.DisplayName} ({s.Name}): {s.Start}"));
    }

    [Fact]
    public void Report_checklist_and_scan_show_the_same_Nvidia_problems()
    {
        var fake = new FakePlatform();
        // A problem of each kind: in the global profile, in VALORANT's profile, and in one profile that two games use.
        fake.Nvidia.Global.User[CacheSize] = 256;
        var valorant = AddValorant(fake);
        valorant.User[ShaderCache] = ShaderCacheOff;
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Shared") { Apps = { RainbowSixExe, LeagueExe }, User = { [CacheSize] = 0 } });
        // No problem: a value that NVIDIA ships, and a profile that no supported game uses.
        valorant.Shipped[CacheSize] = 0;
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Tool") { Apps = { "tool.exe" }, User = { [ShaderCache] = ShaderCacheOff } });

        var problems = Report(fake).Problems;
        var row = Assert.Single(new ChecklistBuilder(fake.Context, new FakeChecklistSources(), ChecklistCatalog.LoadEmbedded(), [])
            .Build(new HashSet<string>()).Items, i => i.Id == "nvidia.shader-cache");
        var findings = new Scanner(fake.Context, new FakeScanSources()).Run().Findings
            .Where(f => f.Id.StartsWith("nvidia-", StringComparison.Ordinal)).ToList();

        Assert.Equal(new[] { "nvidia-shader-cache-global", "nvidia-shader-cache-valorant", "nvidia-shader-cache-r6-lol" }, problems.Select(p => p.FindingId));
        Assert.Equal(problems.Select(p => p.FindingId), findings.Select(f => f.Id));
        Assert.Equal(ChecklistStatus.Action, row.Status);
        foreach (var problem in problems)
        {
            var finding = findings.Single(f => f.Id == problem.FindingId);
            Assert.Contains($"\"{problem.Profile}\"", finding.Current);
            Assert.Contains($"\"{problem.Profile}\"", row.Detected);
            foreach (var value in problem.Problems)
            {
                var shown = $"{value.Setting} = {value.ValueText}";
                Assert.Contains(shown, finding.Current);
                Assert.Contains(shown, row.Detected);
                Assert.Contains(value.Why!, finding.Explanation);
                Assert.Contains(value.Why!, row.Note);
            }
            Assert.Equal(problem.Statement is not null, finding.Explanation.Contains(NvidiaAudit.PerGameStatement, StringComparison.Ordinal));
        }
        Assert.DoesNotContain("\"Tool\"", row.Detected);
        Assert.DoesNotContain(findings, f => f.Current.Contains("\"Tool\"", StringComparison.Ordinal));
    }

    [Fact]
    public void Driver_text_becomes_one_line_of_printable_text()
    {
        (string Text, string Printable)[] texts =
        [
            // Text without control characters stays as it is, also outside ASCII and with surrogate pairs.
            ("Base Profile", "Base Profile"),
            ("Grüße ✓ \"quoted\" \\u001B 🎮", "Grüße ✓ \"quoted\" \\u001B 🎮"),
            // C0: NUL, a terminal command (ESC), tab, line feed and carriage return.
            ("a\0b", "a\\u0000b"),
            ("\u001B[2Jclear", "\\u001B[2Jclear"),
            ("one\ttwo\nthree\r", "one\\u0009two\\u000Athree\\u000D"),
            // DEL and C1, which a terminal can also read as a command (CSI).
            ("del\u007F", "del\\u007F"),
            ("c1\u0085\u009B31m", "c1\\u0085\\u009B31m"),
            // The line and paragraph separators, and a format character that turns the text around.
            ("line\u2028para\u2029", "line\\u2028para\\u2029"),
            ("exe.\u202Etxt", "exe.\\u202Etxt"),
            // Plane-14 / supplementary Cf surrogate pairs (invisible tag and shorthand format characters).
            ("tag\U000E0020end", "tag\\U000E0020end"),
            ("shorthand\U0001BCA0end", "shorthand\\U0001BCA0end"),
            // Unpaired high and low surrogates become \uXXXX rather than collapsing to U+FFFD.
            ("high\uD800end", "high\\uD800end"),
            ("tail\uD800", "tail\\uD800"),
            ("low\uDC00end", "low\\uDC00end"),
            ("reversed\uDC00\uD800end", "reversed\\uDC00\\uD800end"),
        ];

        Assert.All(texts, t =>
        {
            Assert.Equal(t.Printable, NvidiaAudit.Printable(t.Text));
            Assert.Equal(t.Text == t.Printable, NvidiaAudit.IsPrintable(t.Text));
            Assert.True(NvidiaAudit.IsPrintable(t.Printable));
            AssertOneLine(t.Printable);
        });
        Assert.True(NvidiaAudit.Escaped(new Rune(0x000E0020)));
        Assert.True(NvidiaAudit.Escaped(new Rune(0x0001BCA0)));
        Assert.False(NvidiaAudit.Escaped(new Rune(0x0001F3AE)));
    }

    /// <summary>
    /// The text can be one line of a report: it holds no control character, line or paragraph separator, format character
    /// (including supplementary Cf runes), or unpaired surrogate, which could end the line, add one, or send the terminal a
    /// command.
    /// </summary>
    internal static void AssertOneLine(string? text)
    {
        var remaining = (text ?? "").AsSpan();
        while (!remaining.IsEmpty)
        {
            var status = Rune.DecodeFromUtf16(remaining, out var rune, out var consumed);
            Assert.True(status == OperationStatus.Done, $"Unpaired surrogate U+{(int)remaining[0]:X4} in \"{text}\"");
            Assert.False(Rune.GetUnicodeCategory(rune) is UnicodeCategory.Control or UnicodeCategory.Format
                or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator,
                $"Unescaped character U+{rune.Value:X4} in \"{text}\"");
            remaining = remaining[consumed..];
        }
    }

    /// <summary>VALORANT's profile as driver 610.88 ships it: NVIDIA's profile lists the game and its stub.</summary>
    private static FakeNvidia.FakeProfile AddValorant(FakePlatform fake)
    {
        var profile = new FakeNvidia.FakeProfile("Valorant", predefined: true) { Apps = { ValorantExe, "VALORANT.exe" } };
        profile.PredefinedApplications.UnionWith(profile.Apps);
        fake.Nvidia.Profiles.Add(profile);
        return profile;
    }

    private static NvidiaReport Report(FakePlatform fake) => Report(fake, NvidiaAudit.Read(fake.Nvidia, customized: true));

    private static NvidiaReport Report(FakePlatform fake, NvidiaSnapshot snapshot, IReadOnlyList<ServiceInfo>? services = null) =>
        NvidiaAudit.Report(snapshot, fake.Facts, services ?? [], Tweaks, new NvidiaSettingHandler(fake.Context).Evaluate);

    private static NvidiaGame Game(NvidiaReport report, string id) => report.Games.Single(g => g.Game.Id == id);

    private static NvidiaEffectiveValue? Effective(NvidiaGame game, uint setting) => game.KeySettings.Single(k => k.Id == setting).Effective;

    private static string[] Shown(NvidiaProfileValues profile) => [.. profile.Values.Select(v => $"{v.Setting} = {v.Value}")];

    private static void AssertLine(NvidiaTweakLine line, NvidiaTweakState state, string text, string? step, string? reason)
    {
        Assert.Equal(state, line.State);
        Assert.Equal(text, line.StateText);
        Assert.Equal(step, line.Step);
        Assert.Equal(reason, line.Reason);
    }
}
