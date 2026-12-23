using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class ChecklistTests
{
    private static readonly ChecklistCatalog Catalog = ChecklistCatalog.LoadEmbedded();
    private static readonly TweakCatalog Tweaks = TweakCatalog.LoadEmbedded();
    private static readonly DateTimeOffset Now = new(2026, 10, 27, 20, 0, 0, TimeSpan.Zero);

    private sealed class Clock : TimeProvider
    {
        public override DateTimeOffset GetUtcNow() => Now;

        public override TimeZoneInfo LocalTimeZone => TimeZoneInfo.Utc;
    }

    /// <summary>The PC <see cref="FakeChecklistSources"/> describes, with its registry, power plan, services and VALORANT files.</summary>
    private sealed class TestPc : IDisposable
    {
        public const string Account = "e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420";
        private static readonly Guid PciExpress = new("501a4d13-42af-4429-9fd1-a8218c268e20");
        private static readonly Guid LinkState = new("ee12f906-d277-404b-b6da-e5fa1a576df5");

        public FakePlatform Platform { get; } = new();
        public FakeChecklistSources Sources { get; } = new();
        public TempFolder Valorant { get; } = new();

        public TestPc()
        {
            Platform.Registry.Set(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled", RegValue.Dword(1));
            Platform.Registry.Set(RegHive.HKLM, @"SYSTEM\CurrentControlSet\Control\Session Manager", "DisableWpbtExecution", RegValue.Dword(1));
            Platform.Power.AddScheme(PowerSchemes.Balanced);
            Platform.Power.Active = PowerSchemes.Balanced;
            Platform.Power.Write(PowerSchemes.Balanced, PciExpress, LinkState, ac: true, 0);
            Platform.PciDevices.Devices.Add(new PciDevice(FakeChecklistSources.Gpu, "NVIDIA GeForce RTX 4070", 0x0300, PciInterruptSupport.Msi,
                "oem5.inf 32.0.16.1088", MsiSupported: 1, MsiKeys.Properties, Messages: 1, Lines: [], Problem: null));
            Platform.NetAdapters.Properties.Add(new("Ethernet", "*SpeedDuplex", "0", ["0", "1", "2", "3", "4", "6"]));
            Platform.Services.State["NvContainerLocalSystem"] = new(ServiceStart.Disabled, Running: false);
            Platform.Services.State["NVDisplay.ContainerLocalSystem"] = new(ServiceStart.Disabled, Running: false);
            var vsync = NvidiaSettings.Find("VSYNCMODE")!;
            Platform.Nvidia.Global.Shipped[vsync.Id] = vsync.Parse("PASSIVE")!.Value;
            Valorant.Write(@"WindowsClient\GameUserSettings.ini",
                "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=0\r\nbUseVSync=False\r\n");
            Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=2");
            Sources.Events.Add(new("Tcpip", 4266, Now.AddDays(-6)));
        }

        /// <summary>Rewrites the account's synced settings file with these lines.</summary>
        public void Synced(params string[] lines) =>
            Valorant.Write($@"{Account}-br\Windows\RiotUserSettings.ini", "[Settings]\r\n" + string.Join("\r\n", lines) + "\r\n");

        /// <summary>The checklist's rows; the embedded ones unless a test gives others.</summary>
        public ChecklistCatalog Checklist { get; set; } = Catalog;

        /// <summary>VALORANT with its settings folder, the only game this PC has.</summary>
        public IReadOnlyList<GameSettingsFolder> Games => [new(ValorantModule.Instance, Valorant.Root)];

        public ChecklistReport Build(params string[] done) => BuildFrom(Valorant.Root, done);

        public ChecklistReport BuildWithoutProfile(params string[] done) => BuildFrom(Path.Combine(Valorant.Root, "missing"), done);

        /// <summary>The account Zeroframe runs as when it isn't the signed-in user's; null as usual.</summary>
        public OtherAccount? RunsAs { get; set; }

        private ChecklistReport BuildFrom(string root, string[] done) =>
            new ChecklistBuilder(Platform.Context, Sources, Checklist, [new(ValorantModule.Instance, root)], new Clock()) { OtherAccount = RunsAs }
                .Build(done.ToHashSet(StringComparer.Ordinal));

        public ChecklistItem Item(string id) => Build().Items.Single(i => i.Id == id);

        public void Dispose() => Valorant.Dispose();
    }

    private static void AssertItem(ChecklistItem item, ChecklistStatus status, string? detected)
    {
        Assert.Equal(status, item.Status);
        Assert.Equal(detected, item.Detected);
    }

    private static void AssertOmitted(IReadOnlyList<ChecklistItem> items, params string[] ids) =>
        Assert.All(ids, id => Assert.DoesNotContain(items, i => i.Id == id));

    [Fact]
    public void The_embedded_checklist_is_valid_and_every_row_has_a_check_core_or_a_games()
    {
        using var pc = new TestPc();
        var core = new ChecklistBuilder(pc.Platform.Context, pc.Sources, Catalog, []).CheckedIds;
        var checkedIds = new ChecklistBuilder(pc.Platform.Context, pc.Sources, Catalog, pc.Games).CheckedIds;

        Assert.Empty(Catalog.Validate());
        // A core check needs written text; a game's setting rows may have only the game's.
        Assert.Empty(core.Except(Catalog.Entries.Select(e => e.Id)));
        Assert.Empty(Catalog.Entries.Select(e => e.Id).Except(checkedIds));
        // Rows show the title alone, so it stays short.
        Assert.Empty(Catalog.Entries.Where(e => e.Title.Split(' ').Length is < 2 or > 6).Select(e => e.Id));
    }

    [Fact]
    public void VALORANTs_module_writes_and_checks_its_rows_and_the_NVIDIA_rows_that_read_its_settings()
    {
        using var pc = new TestPc();
        string[] owned = ["valorant.multithreaded-rendering", "valorant.network-buffering", "nvidia.vsync", "nvidia.low-latency"];
        var core = new ChecklistBuilder(pc.Platform.Context, pc.Sources, Catalog, []).CheckedIds;
        var resources = typeof(ChecklistCatalog).Assembly.GetManifestResourceNames();
        using var file = typeof(ChecklistCatalog).Assembly.GetManifestResourceStream("Zeroframe.Checklist.valorant.checklist.json")!;

        Assert.Equal(owned, JsonSerializer.Deserialize<ChecklistEntry[]>(file, ZeroframeJson.Options)!.Select(e => e.Id));
        Assert.DoesNotContain("Zeroframe.Checklist.game.json", resources);
        Assert.Contains("Zeroframe.Checklist.network.json", resources);
        Assert.Empty(core.Intersect(owned));
        Assert.Subset(ValorantModule.Instance.Settings.Checklist.Ids.ToHashSet(), owned.ToHashSet());
    }

    [Fact]
    public void Every_row_states_the_facts_it_applies_under()
    {
        Assert.All(Catalog.Entries, e => Assert.NotNull(e.AppliesWhen));
        Assert.Equal([Facts.CpuAmd], Catalog.Find("bios.cppc")!.AppliesWhen!);
        Assert.All(Catalog.Entries.Where(e => e.Id.StartsWith("nvidia.", StringComparison.Ordinal)),
            e => Assert.Contains(Facts.GpuNvidia, e.AppliesWhen!));
        var settings = ValorantModule.Instance.Settings.Fact;
        Assert.Equal("game.valorant.settings", settings);
        Assert.All(new[] { "nvidia.vsync", "nvidia.low-latency", "valorant.multithreaded-rendering", "valorant.network-buffering" },
            id => Assert.Contains(settings, Catalog.Find(id)!.AppliesWhen!));
        // Setup's tweaks need the game installed; a row needs only the settings it reads.
        Assert.DoesNotContain(Catalog.Entries, e => e.AppliesWhen!.Contains(ValorantModule.Instance.Detection.Fact));
    }

    [Fact]
    public void Validate_refuses_a_row_without_appliesWhen_or_with_an_unknown_fact()
    {
        var smt = Catalog.Find("bios.smt")!;
        ChecklistEntry[] entries =
        [
            smt with { AppliesWhen = null },
            smt with { Id = "bios.smt-intel", AppliesWhen = ["cpu.risc-v"] },
            smt with { Id = "bios.smt-desktop", AppliesWhen = ["!" + Facts.Laptop, "game.valorant.settings"] },
        ];

        Assert.Equal(
        [
            "bios.smt: appliesWhen is required: the facts the row needs, or [] for every PC",
            "bios.smt-intel: unknown fact \"cpu.risc-v\" in appliesWhen",
        ], new ChecklistCatalog(entries).Validate());
    }

    [Fact]
    public void NVIDIA_rows_need_an_NVIDIA_card_whatever_the_NVIDIA_sources_report()
    {
        using var pc = new TestPc();
        Assert.Contains(pc.Build().Items, i => i.Section == "nvidia");

        pc.Platform.Facts.Remove(Facts.GpuNvidia);

        Assert.DoesNotContain(pc.Build().Items, i => i.Section == "nvidia");
    }

    [Fact]
    public void The_report_names_each_game_whose_settings_rows_it_holds()
    {
        using var pc = new TestPc();
        var report = pc.Build();

        Assert.Equal([new ChecklistGame("valorant", "VALORANT", "e5d3f550-br")], report.Games);
        Assert.Contains(report.Items, i => i.Section == "valorant");
        Assert.Empty(pc.BuildWithoutProfile().Games);
    }

    [Fact]
    public void Each_rows_section_is_a_core_section_or_a_games_id()
    {
        using var pc = new TestPc();
        string[] known = [.. ChecklistCatalog.CoreSections, .. GameModules.All.Select(m => m.Id)];

        Assert.Equal(["bios", "monitor", "nvidia", "network"], ChecklistCatalog.CoreSections);
        Assert.All(pc.Build().Items, i => Assert.Contains(i.Section, known));
        Assert.All(Catalog.Entries, e => Assert.Contains(e.Section, known));
    }

    [Theory]
    [InlineData("mouse")]
    [InlineData("keyboard")]
    [InlineData("storage")]
    public void Validate_refuses_a_section_that_is_neither_core_nor_a_game(string section)
    {
        var entry = Catalog.Find("monitor.refresh")! with { Id = $"{section}.port", Section = section };

        Assert.Equal([$"{section}.port: unknown section \"{section}\""], new ChecklistCatalog([entry]).Validate());
    }

    [Fact]
    public void A_game_modules_rows_take_its_id_as_their_section()
    {
        var entry = Catalog.Find("monitor.refresh")! with { Id = "example-game.setting", Section = "example-game" };
        IGameModule[] modules = [ValorantModule.Instance, new GameModuleTests.ExampleGame("example-game")];

        Assert.Empty(new ChecklistCatalog([entry]).Validate(modules));
        Assert.Equal(["example-game.setting: unknown section \"example-game\""], new ChecklistCatalog([entry]).Validate());
    }

    [Theory]
    [InlineData("bios")]
    [InlineData("network")]
    public void A_game_module_cant_take_a_core_section(string id) =>
        Assert.Equal([$"{id}: a core name, never a game module's id"],
            ChecklistCatalog.ModuleRefusals([ValorantModule.Instance, new GameModuleTests.ExampleGame(id)]));

    [Fact]
    public void VALORANT_takes_its_own_section() => Assert.Empty(ChecklistCatalog.ModuleRefusals(GameModules.All));

    [Fact]
    public void CPPC_shows_only_on_an_AMD_CPU_whatever_Windows_reports()
    {
        using var pc = new TestPc();
        pc.Platform.Facts.Remove(Facts.CpuAmd);
        pc.Platform.Facts.Add(Facts.CpuIntel);

        AssertOmitted(pc.Build().Items, "bios.cppc");
    }

    [Fact]
    public void A_row_whose_facts_dont_hold_is_left_out_before_its_check()
    {
        using var pc = new TestPc();
        pc.Sources.Cpu = pc.Sources.Cpu with { Cores = 8, LogicalProcessors = 16 };
        Assert.Contains(pc.Build().Items, i => i.Id == "bios.smt");

        pc.Checklist = new ChecklistCatalog([.. Catalog.Entries.Select(e => e.Id == "bios.smt" ? e with { AppliesWhen = [Facts.Laptop] } : e)]);

        AssertOmitted(pc.Build().Items, "bios.smt");
    }

    [Theory]
    [InlineData("IVRS")]
    [InlineData("DMAR")]
    public void The_IOMMU_row_reads_either_table_whoever_made_the_CPU(string table)
    {
        using var pc = new TestPc();
        pc.Platform.Facts.ExceptWith([Facts.CpuAmd, Facts.CpuIntel]);
        pc.Sources.Tables.Remove("IVRS");
        pc.Sources.Tables.Add(table);

        AssertItem(pc.Item("bios.iommu"), ChecklistStatus.Ok, $"{table} table present");
    }

    [Fact]
    public void Without_game_settings_no_row_that_reads_them_shows()
    {
        using var pc = new TestPc();

        var items = pc.BuildWithoutProfile().Items;

        Assert.DoesNotContain(items, i => i.Id.StartsWith("valorant.", StringComparison.Ordinal));
        AssertOmitted(items, "nvidia.vsync", "nvidia.low-latency");
        Assert.Contains(items, i => i.Id == "nvidia.scaling");
    }

    /// <summary>
    /// Overclocking: memory profiles (XMP, EXPO, DOCP), fabric clocks, Precision Boost Overdrive, per-core curves, memory
    /// timings and voltages. Zeroframe recommends none of them, in the checklist or in a tweak.
    /// </summary>
    public static TheoryData<string> OverclockTerms => new()
    {
        "AMD Overclocking", "Curve Optimizer", "Precision Boost Overdrive", "PBO", "tRFC", "voltage",
        "XMP", "EXPO", "DOCP", "FCLK", "memory profile", "overclock", "overclocking",
    };

    /// <summary>Whether the text holds the term as a whole word or phrase, ignoring case: "EXPO" is not in "export".</summary>
    internal static bool Mentions(string text, string term) =>
        Regex.IsMatch(text, $@"(?<![\p{{L}}\p{{N}}]){Regex.Escape(term)}(?![\p{{L}}\p{{N}}])",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    [Theory]
    [MemberData(nameof(OverclockTerms))]
    public void No_row_overclocks(string term)
    {
        Assert.Empty(Catalog.Entries
            .Where(e => new[] { e.Title, e.Why }.Concat(e.Steps).Any(t => Mentions(t, term)))
            .Select(e => e.Id));
    }

    [Fact]
    public void A_supported_PC_shows_detected_rows_instead_of_manual_tasks()
    {
        using var pc = new TestPc();
        var report = pc.Build();
        var items = report.Items.ToDictionary(i => i.Id);

        Assert.All(new[]
        {
            "bios.cstates", "bios.cppc", "bios.csm", "bios.ftpm", "bios.secure-boot",
            "bios.iommu", "bios.svm", "bios.aspm", "bios.app-center", "monitor.refresh",
            "nvidia.vsync", "nvidia.low-latency",
            "nvidia.scaling", "valorant.nvidia-reflex", "valorant.vsync", "valorant.display-mode",
            "network.wired", "network.link-speed", "network.link-errors",
        }, id => Assert.Equal(ChecklistStatus.Ok, items[id].Status));
        Assert.Equal(ChecklistStatus.Action, items["bios.version"].Status);
        Assert.Equal(new PortHistory(RecentCount: 1, MonthCount: 1, Latest: Now.AddDays(-6)), report.PortHistory);
        Assert.DoesNotContain("network.port-exhaustion", items.Keys);

        Assert.All(items.Values, i => Assert.False(string.IsNullOrWhiteSpace(i.Detected)));
        AssertOmitted(report.Items, "bios.revision", "bios.rebar", "bios.xmp", "bios.fclk", "bios.psu-idle", "bios.power-down",
            "bios.spread-spectrum", "bios.onboard-devices", "monitor.displayport", "monitor.adaptive-sync", "monitor.response",
            "monitor.black-stabilizer", "mouse.port", "keyboard.port", "nvidia.color");
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void Retired_rows_stay_out_with_or_without_a_game_profile(bool hasProfile)
    {
        using var pc = new TestPc();
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=2",
            "EAresIntSettingName::TextureQuality=1", "EAresIntSettingName::DetailQuality=99",
            "EAresBoolSettingName::LimitFramerateAlways=True", "EAresFloatSettingName::MaxFramerateAlways=400.000000",
            "EAresBoolSettingName::EnableInstabilityIndicators=False",
            "EAresIntSettingName::PlayerPerfShowNetworkRtt=0", "EAresIntSettingName::PlayerPerfShowPacketLossPercentage=0");
        string[] retiredIds =
        [
            "valorant.fps-limit", "valorant.instability-indicators", "valorant.network-stats",
            "mouse.firmware", "mouse.polling", "mouse.onboard-memory", "mouse.dpi-lod",
            "keyboard.firmware", "keyboard.polling", "keyboard.onboard-memory",
            "network.sqm", "network.bufferbloat-test",
            "drivers.nvidia-minimal", "drivers.chipset", "drivers.psp-security",
        ];

        var report = hasProfile ? pc.Build(retiredIds) : pc.BuildWithoutProfile(retiredIds);

        AssertOmitted(report.Items, retiredIds);
        Assert.DoesNotContain(report.Items, i => i.Id.StartsWith("drivers.", StringComparison.Ordinal));
        AssertItem(Assert.Single(report.Items, i => i.Id == "network.wired"),
            ChecklistStatus.Ok, "Wired: Realtek Gaming GbE Family Controller");
        if (hasProfile)
        {
            Assert.Equal(["valorant"], report.Games.Select(g => g.Id));
            AssertItem(Assert.Single(report.Items, i => i.Id == "valorant.texture-quality"), ChecklistStatus.Action, "Medium");
            AssertOmitted(report.Items, "valorant.material-quality", "valorant.detail-quality",
                "valorant.anti-aliasing", "valorant.network-buffering");
        }
        else
        {
            Assert.Empty(report.Games);
            Assert.DoesNotContain(report.Items, i => i.Section == "valorant");
            AssertOmitted(report.Items, "nvidia.low-latency", "nvidia.vsync");
        }
    }

    [Fact]
    public void Rows_Zeroframe_sets_name_a_tweak_that_setup_applies()
    {
        using var pc = new TestPc();
        var setup = SelectionResolver.Resolve(Tweaks, new Selection()).Tweaks.Select(t => t.Id).ToHashSet();
        var items = pc.Build().Items;

        Assert.All(new[] { "bios.app-center", "valorant.display-mode", "valorant.vsync" },
            id => Assert.Contains(items, i => i.Id == id && i.Tweak is not null));
        Assert.All(items.Where(i => i.Tweak is not null), i =>
        {
            Assert.Contains(i.Tweak!, setup);
            Assert.True(Facts.Holds(Tweaks.Find(i.Tweak!)!.AppliesWhen, pc.Platform.Facts));
            Assert.StartsWith("Zeroframe's setup", i.Steps[0]);
            // The user reads the tweak's title, never its id.
            Assert.Contains($"\"{Tweaks.Find(i.Tweak!)!.Title}\"", i.Steps[0]);
            Assert.DoesNotContain(i.Tweak!, i.Steps[0]);
        });

        // When the check finds it unset, the note says how to set it rather than asking the user.
        pc.Platform.Power.Write(pc.Platform.Power.Active, new("501a4d13-42af-4429-9fd1-a8218c268e20"), new("ee12f906-d277-404b-b6da-e5fa1a576df5"), ac: true, 1);
        pc.Valorant.Write(@"WindowsClient\GameUserSettings.ini", "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=True\r\nFullscreenMode=1\r\n");
        var unset = pc.Build().Items.ToDictionary(i => i.Id);
        Assert.Equal("Run Zeroframe's setup to set it, or apply \"In-game VSync off\" on its own.", unset["valorant.vsync"].Note);
        Assert.Equal("Run Zeroframe's setup to set it, or apply \"Fullscreen display mode\" on its own.", unset["valorant.display-mode"].Note);
        AssertItem(unset["nvidia.vsync"], ChecklistStatus.Action, "Use 3D app setting, but VALORANT's V-Sync is on");
        Assert.Null(unset["nvidia.vsync"].Tweak);
        Assert.DoesNotContain("setup", string.Join(" ", unset["nvidia.vsync"].Steps), StringComparison.OrdinalIgnoreCase);
        // Zeroframe leaves the link policy to the user: the row reads the active plan and gives only the steps by hand.
        AssertItem(unset["bios.aspm"], ChecklistStatus.Action, "Moderate power savings");
        Assert.Equal("Change it by hand in the active power plan only if you prefer responsiveness to power savings.", unset["bios.aspm"].Note);
        Assert.Null(unset["bios.aspm"].Tweak);
        Assert.DoesNotContain("setup", string.Join(" ", unset["bios.aspm"].Steps), StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Rows_whose_tweak_doesnt_apply_here_give_manual_steps_without_setup()
    {
        using var pc = new TestPc();
        pc.Platform.Facts.Remove(Facts.Desktop);
        pc.Platform.Facts.Add(Facts.Laptop);
        // VALORANT's settings files outlive the game; Setup's game tweaks need the Vanguard service (app.valorant).
        pc.Platform.Facts.Remove(ValorantModule.Instance.Detection.Fact);
        pc.Platform.Power.Write(pc.Platform.Power.Active, new("501a4d13-42af-4429-9fd1-a8218c268e20"), new("ee12f906-d277-404b-b6da-e5fa1a576df5"), ac: true, 2);
        pc.Valorant.Write(@"WindowsClient\GameUserSettings.ini", "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=True\r\nFullscreenMode=1\r\n");

        var report = pc.Build();
        var items = report.Items.ToDictionary(i => i.Id);

        AssertItem(items["bios.aspm"], ChecklistStatus.Action, "Maximum power savings");
        Assert.Equal("Change it by hand in the active power plan only if you prefer responsiveness to power savings.", items["bios.aspm"].Note);
        AssertItem(items["valorant.display-mode"], ChecklistStatus.Action, "Windowed fullscreen");
        Assert.Equal("Set it to Fullscreen.", items["valorant.display-mode"].Note);
        Assert.Equal("In VALORANT: Settings > Video > General > Display mode > Fullscreen.", Assert.Single(items["valorant.display-mode"].Steps));
        AssertItem(items["valorant.vsync"], ChecklistStatus.Action, "On");
        Assert.Equal("Set it to Off.", items["valorant.vsync"].Note);
        Assert.All(new[] { "bios.aspm", "valorant.display-mode", "valorant.vsync" }, id =>
        {
            Assert.Null(items[id].Tweak);
            Assert.DoesNotContain("setup", string.Join(" ", items[id].Steps), StringComparison.OrdinalIgnoreCase);
        });
        // The WPBT block applies to every PC.
        Assert.Equal("ads.firmware-app-installs", items["bios.app-center"].Tweak);
        var html = ChecklistHtml.Render(report, "PC");
        Assert.Equal(report.Items.Count(i => i.Tweak is not null), html.Split("Zeroframe can set this").Length - 1);
    }

    [Fact]
    public void Running_as_another_account_reads_no_game_settings_and_keeps_machine_setup()
    {
        using var pc = new TestPc();
        pc.Platform.Power.Write(pc.Platform.Power.Active, new("501a4d13-42af-4429-9fd1-a8218c268e20"), new("ee12f906-d277-404b-b6da-e5fa1a576df5"), ac: true, 1);
        AssertItem(pc.Item("nvidia.vsync"), ChecklistStatus.Ok, "Use 3D app setting, and VALORANT's V-Sync is off");
        // UAC asked an administrator: %LOCALAPPDATA% is theirs then, so the game settings there aren't the player's.
        pc.RunsAs = new OtherAccount(@"PC\admin", @"PC\player");

        var report = pc.Build("valorant.vsync");
        var items = report.Items.ToDictionary(i => i.Id);

        Assert.Empty(report.Games);
        Assert.DoesNotContain(report.Items, i => i.Section == "valorant");
        // So do the driver rows that compare with the game's settings.
        AssertOmitted(report.Items, "nvidia.vsync", "nvidia.low-latency");
        Assert.DoesNotContain(report.Items, i => i.Done);
        // Machine settings apply as usual.
        AssertItem(items["bios.aspm"], ChecklistStatus.Action, "Moderate power savings");
        Assert.Equal("ads.firmware-app-installs", items["bios.app-center"].Tweak);
    }

    [Fact]
    public void Items_come_in_section_order_and_carry_only_marks_for_visible_rows()
    {
        using var pc = new TestPc();
        var report = pc.Build("bios.version", "network.link-speed", "network.sqm");

        Assert.Equal(["bios", "monitor", "nvidia", "valorant", "network"], report.Items.Select(i => i.Section).Distinct());
        Assert.Equal(["bios.version", "network.link-speed"], report.Items.Where(i => i.Done).Select(i => i.Id));
        Assert.Equal("e5d3f550-br", Assert.Single(report.Games).Account);
        Assert.Equal(Now, report.Taken);
    }

    [Theory]
    // Older than a release that fixed a known flaw: change it.
    [InlineData("F20g", "2025-03-11", ChecklistStatus.Action, "F20g from 2025-03-11, rev 1.0/1.1/1.2, needs F22d or newer")]
    [InlineData("FB", "2022-11-18", ChecklistStatus.Action, "FB from 2022-11-18, rev 1.3, needs FHd or newer")]
    // Every known fix, and recent.
    [InlineData("F22d", "2026-08-18", ChecklistStatus.Ok, "F22d from 2026-08-18, rev 1.0/1.1/1.2")]
    [InlineData("F23", "2026-10-01", ChecklistStatus.Ok, "F23 from 2026-10-01, rev 1.0/1.1/1.2")]
    [InlineData("FHd", "2026-08-18", ChecklistStatus.Ok, "FHd from 2026-08-18, rev 1.3")]
    [InlineData("FI", "2026-10-01", ChecklistStatus.Ok, "FI from 2026-10-01, rev 1.3")]
    [InlineData("FA1", "2026-09-11", ChecklistStatus.Ok, "FA1 from 2026-09-11, rev 1.5")]
    // An older release still has the known fixes; age alone doesn't establish a missing fix.
    [InlineData("F23", "2026-04-01", ChecklistStatus.Ok, "F23 from 2026-04-01, rev 1.0/1.1/1.2")]
    public void The_BIOS_version_is_checked_against_known_fixes(string version, string built, ChecklistStatus status, string detected)
    {
        using var pc = new TestPc();
        pc.Sources.FirmwareState = pc.Sources.FirmwareState with { BiosVersion = version, BiosDate = DateOnly.Parse(built, CultureInfo.InvariantCulture) };

        var item = pc.Item("bios.version");

        AssertItem(item, status, detected);
        Assert.DoesNotContain("latest", item.Note ?? "", StringComparison.OrdinalIgnoreCase);
        if (status == ChecklistStatus.Action)
            Assert.Contains(item.Sources, s => item.Note!.EndsWith(s.Url, StringComparison.Ordinal));
    }

    [Fact]
    public void An_old_BIOS_names_the_fixes_it_lacks_with_their_CVEs_and_bulletins()
    {
        using var pc = new TestPc();
        const string support = "https://www.gigabyte.com/Motherboard/B550M-AORUS-ELITE-rev-10-11-12/support#support-dl-bios";

        var item = pc.Item("bios.version");

        Assert.Equal("F19 predates the fixes for the Sinkclose SMM flaw CVE-2023-31315 (F20d), the microcode signature flaw "
            + "CVE-2024-36347 (F20g), the TPM 2.0 out-of-bounds read CVE-2025-2884 (F21) and AMD's fTPM errata CVE-2026-6726 (F22d). "
            + $"Get the newest BIOS for rev 1.0/1.1/1.2 from the PC maker's page: {support}",
            item.Note);
        var urls = item.Sources.Select(s => s.Url).ToList();
        Assert.Contains(support, urls);
        Assert.All(new[] { "amd-sb-7014", "amd-sb-7033", "amd-sb-4011", "amd-sb-7064" },
            bulletin => Assert.Contains(urls, url => url.EndsWith($"/{bulletin}.html", StringComparison.Ordinal)));
        // The row's own text names no maker: the board, its pages and its fixes come from the data.
        var entry = Catalog.Find("bios.version")!;
        Assert.DoesNotContain("Gigabyte", string.Join(" ", [entry.Why, .. entry.Steps, .. entry.Sources.Select(s => s.Label)]));
    }

    [Fact]
    public void Another_PC_omits_unknown_hardware_and_keeps_portable_detected_checks()
    {
        using var pc = new TestPc();
        pc.Sources.FirmwareState = new("1.40", null, "ASUSTeK COMPUTER INC.", "PRIME B660M-A D4");
        pc.Platform.Facts.ExceptWith([Facts.CpuAmd, Facts.GpuNvidia, ValorantModule.Instance.Detection.Fact]);
        pc.Platform.Facts.UnionWith([Facts.CpuIntel, Facts.GpuAmd]);
        pc.Sources.Cpu = pc.Sources.Cpu with { Name = "Intel Core i5-12400F", Cores = 6, LogicalProcessors = 12 };
        pc.Sources.Tables.Remove("IVRS");
        pc.Sources.Tables.Add("DMAR");
        pc.Sources.Tables.Remove("WPBT");
        pc.Platform.PciDevices.Devices[0] = pc.Platform.PciDevices.Devices[0] with
        {
            InstanceId = @"PCI\VEN_1002&DEV_67DF&SUBSYS_00000000&REV_E7\4&1&0&0019",
            Name = "AMD Radeon RX 480",
        };
        pc.Sources.Screens[0] = pc.Sources.Screens[0] with { Name = "Generic HDMI display", Connection = "HDMI" };
        pc.Sources.NvidiaState = null;
        pc.Sources.Installed.Clear();
        pc.Platform.Nvidia.Available = false;

        var report = pc.BuildWithoutProfile();
        var items = report.Items.ToDictionary(i => i.Id);

        AssertOmitted(report.Items, "bios.revision", "bios.version", "bios.cppc", "bios.psu-idle",
            "bios.onboard-devices", "monitor.displayport", "monitor.adaptive-sync", "mouse.port", "keyboard.port");
        Assert.DoesNotContain(report.Items, i => i.Section is "nvidia" or "valorant");
        Assert.Empty(report.Games);
        AssertItem(items["bios.ftpm"], ChecklistStatus.Ok, "TPM 2.0");
        AssertItem(items["bios.iommu"], ChecklistStatus.Ok, "DMAR table present");
        AssertItem(items["bios.aspm"], ChecklistStatus.Ok, "Off in the active power plan");
        AssertItem(items["network.link-speed"], ChecklistStatus.Ok, "1 Gbps, full duplex");
    }

    [Fact]
    public void An_unrecognized_BIOS_line_does_not_give_revision_or_update_advice()
    {
        using var pc = new TestPc();
        pc.Sources.FirmwareState = pc.Sources.FirmwareState with { BiosVersion = "X9" };

        AssertOmitted(pc.Build().Items, "bios.revision", "bios.version");
    }

    [Fact]
    public void Resizable_BAR_never_shows_whatever_card_memory_and_board_the_PC_reports()
    {
        // Windows reports assigned memory ranges, not which is the framebuffer BAR or whether it was resized.
        using var pc = new TestPc();

        AssertOmitted(pc.Build().Items, "bios.rebar");
        pc.Sources.Adapters[0] = pc.Sources.Adapters[0] with { DedicatedBytes = 24UL << 30 };
        AssertOmitted(pc.Build().Items, "bios.rebar");
        pc.Sources.FirmwareState = new("1.40", null, "ASUSTeK COMPUTER INC.", "PRIME B660M-A D4");
        pc.Platform.PciDevices.Devices[0] = pc.Platform.PciDevices.Devices[0] with
        {
            InstanceId = @"PCI\VEN_1002&DEV_73BF&SUBSYS_00000000&REV_C1\4&1&0&0019",
        };
        AssertOmitted(pc.Build().Items, "bios.rebar");
    }

    [Fact]
    public void CPPC_and_idle_rows_need_the_windows_processor_power_report()
    {
        using var pc = new TestPc();
        AssertItem(pc.Item("bios.cppc"), ChecklistStatus.Ok, "Windows reports ACPI CPPC");

        pc.Sources.Power.Clear();
        AssertOmitted(pc.Build().Items, "bios.cppc", "bios.cstates");
    }

    [Fact]
    public void Restart_and_hardware_error_events_do_not_establish_the_PSU_idle_setting()
    {
        using var pc = new TestPc();
        AssertOmitted(pc.Build().Items, "bios.psu-idle");

        pc.Sources.Events.Add(new("Microsoft-Windows-WHEA-Logger", 19, Now.AddDays(-3)));
        pc.Sources.Events.Add(new("Microsoft-Windows-Kernel-Power", 41, Now.AddDays(-2)));
        AssertOmitted(pc.Build().Items, "bios.psu-idle");
    }

    [Theory]
    [InlineData("secure-boot-off", "bios.secure-boot", "Off")]
    [InlineData("legacy-boot", "bios.csm", "Legacy BIOS boot")]
    [InlineData("legacy-boot", "bios.secure-boot", "Not available: legacy BIOS boot")]
    [InlineData("tpm-1.2", "bios.ftpm", "TPM 1")]
    [InlineData("svm-off", "bios.svm", "Off")]
    public void Reported_firmware_incompatibilities_are_flagged(string state, string id, string detected)
    {
        using var pc = new TestPc();
        pc.Sources.FirmwareState = new("1.40", null, "ASUSTeK COMPUTER INC.", "PRIME B660M-A D4");
        switch (state)
        {
            case "secure-boot-off":
                pc.Platform.Registry.Set(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled", RegValue.Dword(0));
                break;
            case "legacy-boot":
                pc.Platform.Registry.Delete(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled");
                pc.Sources.Boot = BootFirmware.Bios;
                break;
            case "tpm-1.2":
                pc.Sources.Tpm = 1;
                break;
            case "svm-off":
                pc.Sources.Cpu = pc.Sources.Cpu with { VirtualizationEnabled = false, HypervisorPresent = false };
                break;
        }

        var item = pc.Item(id);

        AssertItem(item, ChecklistStatus.Action, detected);
        if (state == "legacy-boot")
            Assert.Contains("Convert Windows' disk to GPT first", item.Note);
    }

    [Fact]
    public void Virtualization_false_without_cpu_capability_evidence_is_omitted()
    {
        using var pc = new TestPc();
        pc.Sources.Cpu = new("Unidentified processor", 4, 4,
            VirtualizationEnabled: false, HypervisorPresent: false, VirtualMachine: false);

        AssertOmitted(pc.Build().Items, "bios.svm");
    }

    [Fact]
    public void Missing_firmware_values_are_not_reported_as_disabled_settings()
    {
        using var pc = new TestPc();
        pc.Platform.Registry.Delete(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled");
        pc.Sources.Tpm = null;
        pc.Sources.Tables.Remove("IVRS");

        AssertOmitted(pc.Build().Items, "bios.secure-boot", "bios.ftpm", "bios.iommu");
    }

    [Theory]
    [InlineData(6, 6, false)]
    [InlineData(2, 4, true)]
    [InlineData(8, 16, true)]
    public void SMT_is_not_classified_from_core_count_alone(int cores, int threads, bool active)
    {
        using var pc = new TestPc();
        pc.Sources.Cpu = pc.Sources.Cpu with { Name = "Unidentified AMD processor", Cores = cores, LogicalProcessors = threads };

        var items = pc.Build().Items;
        if (active)
            AssertItem(Assert.Single(items, i => i.Id == "bios.smt"), ChecklistStatus.Ok, $"SMT on: {cores} cores, {threads} threads");
        else
            AssertOmitted(items, "bios.smt");
    }

    [Fact]
    public void A_monitor_model_gets_no_connection_or_GSync_row_without_NVIDIA_VRR_evidence()
    {
        using var pc = new TestPc();
        pc.Sources.Screens[0] = pc.Sources.Screens[0] with { Name = "Test Display", Connection = "HDMI" };

        // NVIDIA reports VRR neither possible nor requested on this link: nothing says the monitor could do more.
        AssertOmitted(pc.Build().Items, "monitor.displayport", "nvidia.gsync");

        pc.Sources.NvidiaState = pc.Sources.NvidiaState! with { VrrPossible = true };
        AssertItem(pc.Item("nvidia.gsync"), ChecklistStatus.Ok, @"Test Display (\\.\DISPLAY1): G-SYNC not requested");
        AssertOmitted(pc.Build().Items, "monitor.displayport");
    }

    [Fact]
    public void Desktop_resolution_is_compared_to_the_preferred_mode_independently_of_game_settings()
    {
        using var pc = new TestPc();
        var desktop = pc.Sources.Screens[0];
        var preferred = pc.Item("nvidia.scaling");
        Assert.Equal(ChecklistStatus.Ok, preferred.Status);
        Assert.Contains("1920x1080", preferred.Detected);

        pc.Sources.Screens[0] = desktop with { Width = 1280, Height = 960 };
        var different = pc.Item("nvidia.scaling");
        Assert.Equal(ChecklistStatus.Action, different.Status);
        Assert.Contains("1280x960", different.Detected);
        Assert.Contains("1920x1080", different.Detected);

        pc.Sources.Screens[0] = desktop;
        pc.Valorant.Write(@"WindowsClient\GameUserSettings.ini",
            "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=0\r\nbUseVSync=False\r\nResolutionSizeX=1280\r\nResolutionSizeY=960\r\n");
        var withGameResolution = pc.Item("nvidia.scaling");
        Assert.Equal(preferred.Status, withGameResolution.Status);
        Assert.Equal(preferred.Detected, withGameResolution.Detected);

        pc.Sources.Screens[0] = desktop with { NativeWidth = 0, NativeHeight = 0 };
        AssertOmitted(pc.Build().Items, "nvidia.scaling");
    }

    [Fact]
    public void Container_service_state_does_not_establish_overlay_or_replay_settings()
    {
        using var pc = new TestPc();
        AssertOmitted(pc.Build().Items, "nvidia.overlay", "nvidia.instant-replay");

        pc.Platform.Services.State["NvContainerLocalSystem"] = new(ServiceStart.Automatic, Running: false);
        AssertOmitted(pc.Build().Items, "nvidia.overlay", "nvidia.instant-replay");
    }

    [Fact]
    public void An_absent_NVIDIA_app_does_not_create_overlay_or_replay_tasks()
    {
        using var pc = new TestPc();
        pc.Sources.Installed.RemoveAll(p => p.Key.EndsWith("Display.NvApp", StringComparison.Ordinal));

        var items = pc.Build().Items;

        AssertOmitted(items, "nvidia.overlay", "nvidia.instant-replay");
        Assert.Contains(items, i => i.Id == "nvidia.scaling" && i.Status == ChecklistStatus.Ok);
    }

    [Fact]
    public void A_running_overlay_is_flagged_without_inferring_replay_settings()
    {
        using var pc = new TestPc();
        pc.Platform.Processes.Running.Add("NVIDIA Overlay");
        AssertItem(pc.Item("nvidia.overlay"), ChecklistStatus.Action, "Overlay running");
        AssertOmitted(pc.Build().Items, "nvidia.instant-replay");
    }

    [Fact]
    public void Overlay_skips_installed_programs_when_overlay_is_not_running_and_link_speed_uses_direct_reader()
    {
        using var pc = new TestPc();
        // Platform.NetAdapters has *SpeedDuplex = "0" (auto), while the direct reader returns "6" (forced).
        var reader = new DirectSpeedSources(pc.Sources, new NetAdapterProperty("Ethernet", "*SpeedDuplex", "6", ["0", "6"]));

        var report = new ChecklistBuilder(pc.Platform.Context, reader, Catalog, pc.Games, new Clock())
            .Build(new HashSet<string>(StringComparer.Ordinal));

        Assert.Equal(0, reader.ProgramsCalls);
        Assert.Equal(1, reader.SpeedDuplexCalls);
        AssertItem(Assert.Single(report.Items, i => i.Id == "network.link-speed"), ChecklistStatus.Action, "1 Gbps, full duplex");
        Assert.Same(ChecklistCatalog.LoadEmbedded(), ChecklistCatalog.LoadEmbedded());
    }

    private sealed class DirectSpeedSources(IChecklistSources inner, NetAdapterProperty? speedDuplex) : IChecklistSources, ISpeedDuplexReader
    {
        public int ProgramsCalls { get; private set; }
        public int SpeedDuplexCalls { get; private set; }

        public FirmwareInfo Firmware() => inner.Firmware();
        public BootFirmware BootFirmware() => inner.BootFirmware();
        public IReadOnlySet<string> AcpiTables() => inner.AcpiTables();
        public byte[]? AcpiTable(string signature) => inner.AcpiTable(signature);
        public int? TpmVersion() => inner.TpmVersion();
        public IReadOnlyList<MemoryModule> Memory() => inner.Memory();
        public ProcessorInfo Processor() => inner.Processor();
        public IReadOnlyList<CpuPowerInfo> ProcessorPower() => inner.ProcessorPower();
        public IReadOnlyList<DisplayInfo> Displays() => inner.Displays();
        public ChecklistDisplay? DesktopDisplay() => inner.DesktopDisplay();
        public DisplayRefreshRates? DisplayRefresh(string device) => inner.DisplayRefresh(device);
        public IReadOnlyList<GpuMemory> GraphicsAdapters() => inner.GraphicsAdapters();
        public NvidiaDisplayInfo? NvidiaDisplay(string device) => inner.NvidiaDisplay(device);
        public NvidiaDriverInfo? NvidiaDriver() => inner.NvidiaDriver();
        public IReadOnlyList<InstalledProgram> Programs() { ProgramsCalls++; return inner.Programs(); }
        public NetworkLink? DefaultRoute() => inner.DefaultRoute();
        public IReadOnlyList<LoggedEvent> SystemEvents(string provider, IReadOnlyCollection<int> ids, TimeSpan within) => inner.SystemEvents(provider, ids, within);
        public NetAdapterProperty? SpeedDuplex(string adapter) { SpeedDuplexCalls++; return speedDuplex; }
    }

    [Fact]
    public void Display_VRR_does_not_classify_an_explicit_VALORANT_V_Sync_override()
    {
        using var pc = new TestPc();
        var vsync = NvidiaSettings.Find("VSYNCMODE")!;
        pc.Platform.Nvidia.Global.User[vsync.Id] = vsync.Parse("FORCEON")!.Value;
        pc.Valorant.Write(@"WindowsClient\GameUserSettings.ini",
            "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=1\r\nbUseVSync=False\r\n");
        pc.Sources.Screens[0] = pc.Sources.Screens[0] with { Primary = true };
        pc.Sources.Screens.Add(pc.Sources.Screens[0] with { Name = "Other screen", Device = @"\\.\DISPLAY2", Primary = false });
        var report = pc.Build();
        // Neither possible nor requested: the driver gives nothing to check.
        AssertOmitted(report.Items, "nvidia.vsync", "nvidia.gsync");

        pc.Sources.NvidiaState = pc.Sources.NvidiaState! with { VrrRequested = true, VrrPossible = true };
        var withVrr = pc.Build();
        AssertOmitted(withVrr.Items, "nvidia.vsync");
        AssertItem(Assert.Single(withVrr.Items, i => i.Id == "nvidia.gsync"), ChecklistStatus.Ok,
            @"Test Display (\\.\DISPLAY1): G-SYNC requested; VRR available");

        pc.Sources.NvidiaState = pc.Sources.NvidiaState with { VrrPossible = false };
        AssertItem(pc.Item("nvidia.gsync"), ChecklistStatus.Action,
            @"Test Display (\\.\DISPLAY1): G-SYNC requested, VRR unavailable on this link");

        pc.Sources.NvidiaState = null;
        AssertOmitted(pc.Build().Items, "nvidia.gsync", "nvidia.vsync");
    }

    [Theory]
    [InlineData("")]
    [InlineData("bUseVSync=Unreadable\r\n")]
    public void Driver_V_Sync_forced_off_does_not_need_the_games_V_Sync_value(string gameVsync)
    {
        using var pc = new TestPc();
        pc.Valorant.Write(@"WindowsClient\GameUserSettings.ini",
            $"[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=0\r\n{gameVsync}");
        pc.Sources.NvidiaState = null;
        var vsync = NvidiaSettings.Find("VSYNCMODE")!;
        AssertOmitted(pc.Build().Items, "nvidia.vsync", "valorant.vsync");

        pc.Platform.Nvidia.Global.User[vsync.Id] = vsync.Parse("FORCEOFF")!.Value;
        var forcedOff = pc.Item("nvidia.vsync");
        AssertItem(forcedOff, ChecklistStatus.Ok, "Off (driver override)");
        Assert.Null(forcedOff.Tweak);
        AssertOmitted(pc.BuildWithoutProfile().Items, "nvidia.vsync");
    }

    [Theory]
    [InlineData(null)]
    [InlineData(0u)]
    [InlineData(2u)]
    public void The_firmware_program_row_shows_only_a_Windows_block(uint? value)
    {
        using var pc = new TestPc();
        const string sessionManager = @"SYSTEM\CurrentControlSet\Control\Session Manager";
        const string block = "DisableWpbtExecution";
        const string tweak = "ads.firmware-app-installs";
        AssertItem(pc.Item("bios.app-center"), ChecklistStatus.Ok, "WPBT present; blocked by Windows");

        // Nothing on the PC ties wpbbin.exe to the table's current program, so without the block nothing supports advice.
        if (value is { } set)
            pc.Platform.Registry.Set(RegHive.HKLM, sessionManager, block, RegValue.Dword(set));
        else
            pc.Platform.Registry.Delete(RegHive.HKLM, sessionManager, block);
        AssertOmitted(pc.Build().Items, "bios.app-center");

        new RegistryHandler(pc.Platform.Context).Apply(Tweaks.Find(tweak)!.Operations.OfType<RegistryOp>().Single());
        var blocked = pc.Item("bios.app-center");
        AssertItem(blocked, ChecklistStatus.Ok, "WPBT present; blocked by Windows");
        Assert.Equal(tweak, blocked.Tweak);
        Assert.Contains("anti-theft", string.Join(" ", blocked.Steps), StringComparison.Ordinal);

        // The Windows block alone does not establish that the PC publishes a WPBT.
        pc.Sources.Tables.Remove("WPBT");
        AssertOmitted(pc.Build().Items, "bios.app-center");
    }

    [Fact]
    public void Zeroframes_V_Sync_tweak_undoes_a_global_override_for_VALORANT()
    {
        using var pc = new TestPc();
        pc.Platform.Nvidia.Global.User[0x00A879CF] = 0x47814940;
        var op = Tweaks.Find("nvidia.valorant-vsync-app")!.Operations.OfType<NvidiaSettingOp>().Single();

        pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("VALORANT") { Apps = { op.App! } });
        IOperationHandler handler = new NvidiaSettingHandler(pc.Platform.Context);
        ((IRecordingHandler)handler).Apply(op, handler.Capture(op));

        AssertItem(pc.Item("nvidia.vsync"), ChecklistStatus.Ok, "Use 3D app setting, and VALORANT's V-Sync is off");
        Assert.Equal(0x47814940u, pc.Platform.Nvidia.Global.User[0x00A879CF]);
    }

    [Fact]
    public void With_Reflex_off_the_check_uses_the_reported_driver_queue_limit()
    {
        using var pc = new TestPc();
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=0");
        var preRendered = NvidiaSettings.Find("PRERENDERLIMIT")!.Id;
        AssertOmitted(pc.Build().Items, "nvidia.low-latency");
        AssertItem(pc.Item("valorant.nvidia-reflex"), ChecklistStatus.Action, "Off");

        pc.Platform.Nvidia.Global.Shipped[preRendered] = 0;
        var defaultQueue = pc.Item("nvidia.low-latency");
        AssertItem(defaultQueue, ChecklistStatus.Action, "Reflex Off, app-controlled driver queue");

        var profile = new FakeNvidia.FakeProfile("VALORANT") { Apps = { "VALORANT-Win64-Shipping.exe" }, User = { [preRendered] = 1 } };
        pc.Platform.Nvidia.Profiles.Add(profile);
        var oneFrame = pc.Item("nvidia.low-latency");
        AssertItem(oneFrame, ChecklistStatus.Ok, "Reflex Off, driver queue limit: 1 frame");

        profile.User[preRendered] = 2;
        AssertOmitted(pc.Build().Items, "nvidia.low-latency");
    }

    [Theory]
    [InlineData("off by a user value in a game profile")]
    [InlineData("off in a game profile named with control characters")]
    [InlineData("off with a healthy size in a game profile")]
    [InlineData("small size in the global profile")]
    [InlineData("unlimited size in the global profile")]
    [InlineData("size without a driver default")]
    [InlineData("unlimited size without a driver default")]
    [InlineData("nothing stored")]
    public void Nvidia_cache_row_shows_stored_values(string state)
    {
        const string id = "nvidia.shader-cache";
        using var pc = new TestPc();
        var cache = NvidiaSettings.Find("PS_SHADERDISKCACHE")!;
        var size = NvidiaSettings.Find("PS_SHADERDISKCACHE_MAX_SIZE")!;
        var off = cache.Parse("OFF")!.Value;
        // No supported game uses this profile, so its value is in the chain of no game.
        pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Tool") { Apps = { "tool.exe" }, User = { [cache.Id] = off } });
        switch (state)
        {
            case "off by a user value in a game profile":
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Valorant", predefined: true)
                {
                    Apps = { "VALORANT-Win64-Shipping.exe", "VALORANT.exe" },
                    User = { [cache.Id] = off },
                });
                break;
            case "off in a game profile named with control characters":
                // The driver gives the name, here with a terminal command (ESC) and a line feed.
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Valorant\u001B[2J\nInjected")
                {
                    Apps = { "VALORANT-Win64-Shipping.exe" },
                    User = { [cache.Id] = off },
                });
                break;
            case "off with a healthy size in a game profile":
                // A size limit above the driver default is no problem.
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Valorant", predefined: true)
                {
                    Apps = { "VALORANT-Win64-Shipping.exe", "VALORANT.exe" },
                    User = { [cache.Id] = off, [size.Id] = 0x8000 },
                });
                break;
            case "small size in the global profile":
                pc.Platform.Nvidia.Global.User[size.Id] = 256;
                break;
            case "unlimited size in the global profile":
                pc.Platform.Nvidia.Global.User[size.Id] = size.Parse("MAX")!.Value;
                break;
            case "size without a driver default":
                // A driver before R495 does not know the size limit, so it gives no default to compare with.
                pc.Platform.Nvidia.Defaults.Remove(size.Id);
                pc.Platform.Nvidia.Global.User[size.Id] = 256;
                break;
            case "unlimited size without a driver default":
                pc.Platform.Nvidia.Defaults.Remove(size.Id);
                pc.Platform.Nvidia.Global.User[size.Id] = size.Parse("MAX")!.Value;
                break;
            case "nothing stored":
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var rows = pc.Build().Items.Where(i => i.Id == id).ToList();

        // The row reads only the driver settings, so the settings files of a game do not change it.
        Assert.Equal(rows.Select(Shown), pc.BuildWithoutProfile().Items.Where(i => i.Id == id).Select(Shown));
        switch (state)
        {
            case "off by a user value in a game profile":
                var game = Assert.Single(rows);
                AssertItem(game, ChecklistStatus.Action, "Profile \"Valorant\" of VALORANT: Shader Cache = Off (driver default: On)");
                Assert.Contains("Shader Cache is off", game.Note);
                Assert.Contains(NvidiaAudit.PerGameStatement, game.Note);
                break;
            case "off in a game profile named with control characters":
                var named = Assert.Single(rows);
                AssertItem(named, ChecklistStatus.Action, "Profile \"Valorant\\u001B[2J\\u000AInjected\" of VALORANT: Shader Cache = Off (driver default: On)");
                NvidiaAuditTests.AssertOneLine(named.Note);
                break;
            case "off with a healthy size in a game profile":
                // The value line shows both values, and the note names only the value to change.
                var healthy = Assert.Single(rows);
                AssertItem(healthy, ChecklistStatus.Action,
                    "Profile \"Valorant\" of VALORANT: Shader Cache = Off (driver default: On), Shader disk cache maximum size = 32768 MB (driver default: 16 GB)");
                Assert.Contains("Change only these values: Shader Cache = Off in the profile \"Valorant\" of VALORANT.", healthy.Note);
                Assert.DoesNotContain("32768 MB", healthy.Note);
                break;
            case "small size in the global profile":
                var small = Assert.Single(rows);
                AssertItem(small, ChecklistStatus.Action,
                    "Global profile \"Base Profile\": Shader disk cache maximum size = 256 MB (driver default: 16 GB)");
                Assert.Contains("below the driver default", small.Note);
                Assert.DoesNotContain(NvidiaAudit.PerGameStatement, small.Note);
                break;
            case "unlimited size in the global profile":
                AssertItem(Assert.Single(rows), ChecklistStatus.Ok,
                    "Global profile \"Base Profile\": Shader disk cache maximum size = Unlimited (driver default: 16 GB)");
                break;
            case "size without a driver default":
                // The comparison is not possible, so the row does not say that the size is not below the default, and the note
                // names no change: it asks to check the limit.
                var uncompared = Assert.Single(rows);
                AssertItem(uncompared, ChecklistStatus.Action, "Global profile \"Base Profile\": Shader disk cache maximum size = 256 MB (no driver default)");
                Assert.Equal("The driver gives no default for Shader disk cache maximum size, so the check cannot tell if a size limit is below the default. "
                    + "Check each size limit without a driver default against the needs of the games that you play: "
                    + "Shader disk cache maximum size = 256 MB in the global profile \"Base Profile\".",
                    uncompared.Note);
                Assert.DoesNotContain("Change", uncompared.Note);
                break;
            case "unlimited size without a driver default":
                // Unlimited is below no default, so the missing default leaves nothing to check.
                var unlimited = Assert.Single(rows);
                AssertItem(unlimited, ChecklistStatus.Ok, "Global profile \"Base Profile\": Shader disk cache maximum size = Unlimited");
                Assert.DoesNotContain("no default", unlimited.Note);
                break;
            default:
                // The row applies to this PC, so only the driver settings leave it out.
                var entry = Catalog.Find(id);
                Assert.NotNull(entry);
                Assert.True(Facts.Holds(entry.AppliesWhen!, pc.Platform.Facts));
                Assert.Empty(rows);
                break;
        }

        static (ChecklistStatus, string?, string?) Shown(ChecklistItem item) => (item.Status, item.Detected, item.Note);
    }

    [Theory]
    [InlineData("selected global preset")]
    [InlineData("ambiguous lookup")]
    [InlineData("qualified binding")]
    public void VALORANT_rows_use_the_shared_lookup(string state)
    {
        const string game = "VALORANT-Win64-Shipping.exe";
        using var pc = new TestPc();
        // With Reflex off, the low latency row reads the queue limit of the driver.
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=0");
        var vsync = NvidiaSettings.Find("VSYNCMODE")!;
        var forceOff = vsync.Parse("FORCEOFF")!.Value;
        var preRendered = NvidiaSettings.Find("PRERENDERLIMIT")!.Id;
        // The base profile has a value for each row: Use the 3D application setting (TestPc) and a queue limit of 1.
        pc.Platform.Nvidia.Global.User[preRendered] = 1;
        switch (state)
        {
            case "selected global preset":
                // No profile lists the game, so the preset supplies its values before the base profile.
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Preset", predefined: true)
                {
                    IsSelectedGlobal = true,
                    User = { [vsync.Id] = forceOff },
                });
                break;
            case "ambiguous lookup":
                // Two installations, each with a path in a different profile.
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Valorant")
                {
                    Programs = { new NvidiaProgram(@"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\" + game) },
                    User = { [vsync.Id] = forceOff, [preRendered] = 1 },
                });
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Copy") { Programs = { new NvidiaProgram(@"D:\Games\" + game) } });
                break;
            case "qualified binding":
                // The only program entry of the game has a condition.
                pc.Platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Valorant")
                {
                    Apps = { game },
                    Qualified = true,
                    User = { [vsync.Id] = forceOff, [preRendered] = 1 },
                });
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var items = pc.Build().Items;

        if (state == "selected global preset")
        {
            AssertItem(Assert.Single(items, i => i.Id == "nvidia.vsync"), ChecklistStatus.Ok, "Off (driver override)");
            AssertItem(Assert.Single(items, i => i.Id == "nvidia.low-latency"), ChecklistStatus.Ok, "Reflex Off, driver queue limit: 1 frame");
        }
        else
        {
            // The driver settings do not establish the profile of the game: no value, also not the value of the global profile.
            AssertOmitted(items, "nvidia.vsync", "nvidia.low-latency");
        }
    }

    [Fact]
    public void One_checklist_build_reads_the_Nvidia_driver_once()
    {
        using var pc = new TestPc();
        // With Reflex off, the low latency row reads the queue limit of the driver.
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=0");
        pc.Platform.Nvidia.Global.User[NvidiaSettings.Find("PRERENDERLIMIT")!.Id] = 1;
        // A small size limit in the global profile, so that the shader cache row reads the driver too.
        pc.Platform.Nvidia.Global.User[NvidiaSettings.Find("PS_SHADERDISKCACHE_MAX_SIZE")!.Id] = 256;
        var before = pc.Platform.Nvidia.Snapshots;

        var items = pc.Build().Items;

        Assert.Contains(items, i => i.Id == "nvidia.shader-cache");
        Assert.Contains(items, i => i.Id == "nvidia.low-latency");
        Assert.Equal(before + 1, pc.Platform.Nvidia.Snapshots);
    }

    [Fact]
    public void Informational_game_results_are_omitted_and_cannot_be_marked()
    {
        using var pc = new TestPc();
        // FXAA is informational in the game report: Zeroframe has no recommendation for or against it.
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=2", "EAresIntSettingName::AntiAliasing=4");
        var account = ValorantSettings.Accounts(pc.Valorant.Root).Single();
        Assert.Equal((CheckStatus.Info, "FXAA"), ValorantSettings.Check(account, new HashSet<string> { Facts.GpuNvidia }, cpuThreads: 8)
            .Where(c => c.Setting == "Anti-aliasing").Select(c => (c.Status, c.Current)).Single());

        var unmarked = pc.Build();
        var marked = pc.Build("valorant.anti-aliasing");

        AssertOmitted(unmarked.Items, "valorant.anti-aliasing");
        AssertOmitted(marked.Items, "valorant.anti-aliasing");
        Assert.DoesNotContain(marked.Items, i => i.Done);
        Assert.Equal(unmarked.Counts, marked.Counts);

        pc.Synced("EAresIntSettingName::AntiAliasing=2");
        AssertItem(pc.Item("valorant.anti-aliasing"), ChecklistStatus.Action, "MSAA 4x");
    }

    [Theory]
    [InlineData("False", ChecklistStatus.Action, "Off")]
    [InlineData("True", ChecklistStatus.Ok, "On")]
    public void Multithreaded_rendering_is_checked_when_the_PC_meets_Riots_minimum(string recorded, ChecklistStatus status, string detected)
    {
        using var pc = new TestPc();
        // The game's default, when the file leaves the key out, is not a recorded value.
        AssertOmitted(pc.Build().Items, "valorant.multithreaded-rendering");
        pc.Synced($"EAresBoolSettingName::MultithreadedRenderingEnabled={recorded}");

        var item = pc.Item("valorant.multithreaded-rendering");

        AssertItem(item, status, detected);
        Assert.Contains("This PC meets Riot's minimum for it: 8 logical processors, 16 GB of RAM and 11.7 GB of dedicated video memory.", item.Note);
        Assert.Null(item.Tweak);
        Assert.Contains(item.Sources, s => s.Url.Contains("support.riotgames.com", StringComparison.Ordinal));

        // Whichever adapter the game uses meets it when every one does.
        pc.Sources.Adapters.Add(new("Contoso Graphics", 4UL << 30));
        Assert.Contains("at least 4 GB of dedicated video memory on every graphics adapter", pc.Item("valorant.multithreaded-rendering").Note);
    }

    [Theory]
    [InlineData("six logical processors")]
    [InlineData("no processor reading")]
    [InlineData("4 GB of RAM")]
    [InlineData("no RAM reading")]
    [InlineData("a 1 GB card")]
    [InlineData("no graphics adapter")]
    [InlineData("no graphics reading")]
    [InlineData("a second adapter below the minimum")]
    public void Multithreaded_rendering_is_omitted_without_every_minimum(string reading)
    {
        using var pc = new TestPc();
        pc.Synced("EAresIntSettingName::NvidiaReflexLowLatencySetting=2", "EAresBoolSettingName::MultithreadedRenderingEnabled=False");
        Assert.Single(pc.Build().Items, i => i.Id == "valorant.multithreaded-rendering");
        var sources = pc.Sources;
        switch (reading)
        {
            case "six logical processors":
                sources.Cpu = sources.Cpu with { Cores = 6, LogicalProcessors = 6 };
                break;
            case "no processor reading":
                sources.Failures[nameof(IChecklistSources.Processor)] = new InvalidOperationException("WMI is broken.");
                break;
            case "4 GB of RAM":
                sources.Modules.Clear();
                sources.Modules.Add(new(4UL << 30));
                break;
            case "no RAM reading":
                sources.Modules.Clear();
                break;
            case "a 1 GB card":
                sources.Adapters[0] = sources.Adapters[0] with { DedicatedBytes = 1UL << 30 };
                break;
            case "no graphics adapter":
                sources.Adapters.Clear();
                break;
            case "no graphics reading":
                sources.Failures[nameof(IChecklistSources.GraphicsAdapters)] = new COMException("DXGI is unavailable.");
                break;
            case "a second adapter below the minimum":
                // The game may render on either, and nothing here says which.
                sources.Adapters.Add(new("Contoso Integrated Graphics", 512 * FakeChecklistSources.Mib));
                break;
        }

        var report = pc.Build("valorant.multithreaded-rendering");

        AssertOmitted(report.Items, "valorant.multithreaded-rendering");
        Assert.DoesNotContain(report.Items, i => i.Done);
        AssertItem(Assert.Single(report.Items, i => i.Id == "valorant.nvidia-reflex"), ChecklistStatus.Ok, "On + Boost");
    }

    [Theory]
    [InlineData(1u)]
    [InlineData(9u)]
    public void A_connected_physical_Wi_Fi_route_is_reported_without_Ethernet_checks(uint medium)
    {
        using var pc = new TestPc();
        var wifi = pc.Sources.Route! with { Name = "Wi-Fi", Medium = medium, Description = "Intel AX211" };
        pc.Sources.Route = wifi;
        var items = pc.Build().Items;
        var connection = Assert.Single(items, i => i.Id == "network.wired");
        Assert.Equal(ChecklistStatus.Action, connection.Status);
        Assert.Contains("Wi-Fi", connection.Detected);
        Assert.Contains(wifi.Description, connection.Detected);
        AssertOmitted(items, "network.link-speed", "network.link-errors");

        pc.Sources.Route = wifi with { Connected = false };
        AssertOmitted(pc.Build().Items, "network.wired", "network.link-speed", "network.link-errors");
    }

    [Theory]
    [InlineData(0u)]
    [InlineData(14u)]
    public void A_virtual_default_route_does_not_establish_the_physical_link(uint medium)
    {
        using var pc = new TestPc();
        // A virtual adapter can report its own link statistics even when the physical link is unknown.
        pc.Sources.Route = pc.Sources.Route! with { Name = "VPN", Description = "VPN tunnel", Medium = medium, Hardware = false };

        AssertOmitted(pc.Build().Items, "network.wired", "network.link-speed", "network.link-errors");
    }

    [Fact]
    public void Ethernet_flags_forced_speed_or_half_duplex_not_a_low_speed_alone()
    {
        using var pc = new TestPc();
        var wired = pc.Sources.Route!;
        var automatic = pc.Item("network.link-speed");
        Assert.Equal(ChecklistStatus.Ok, automatic.Status);
        Assert.Contains("1 Gbps", automatic.Detected);

        pc.Platform.NetAdapters.Set(wired.Name, "*SpeedDuplex", "6");
        var forced = pc.Item("network.link-speed");
        Assert.Equal(ChecklistStatus.Action, forced.Status);
        Assert.Contains("1 Gbps", forced.Detected);
        Assert.Contains("full duplex", forced.Detected);

        pc.Platform.NetAdapters.Set(wired.Name, "*SpeedDuplex", "0");
        var slower = wired with { ReceiveBitsPerSecond = 100_000_000, TransmitBitsPerSecond = 100_000_000 };
        pc.Sources.Route = slower;
        var fullDuplex = pc.Item("network.link-speed");
        Assert.Equal(ChecklistStatus.Ok, fullDuplex.Status);
        Assert.Contains("100 Mbps", fullDuplex.Detected);
        Assert.Contains("full duplex", fullDuplex.Detected);

        pc.Sources.Route = slower with { Duplex = LinkDuplex.Half };
        var halfDuplex = pc.Item("network.link-speed");
        Assert.Equal(ChecklistStatus.Action, halfDuplex.Status);
        Assert.Contains("100 Mbps", halfDuplex.Detected);
        Assert.Contains("half duplex", halfDuplex.Detected);
    }

    [Fact]
    public void Failed_probes_omit_dependent_rows_and_keep_independent_results()
    {
        using var pc = new TestPc();
        pc.Sources.Failures[nameof(IChecklistSources.Processor)] = new InvalidOperationException("WMI is broken.");
        pc.Sources.Failures[nameof(IChecklistSources.DefaultRoute)] = new UnauthorizedAccessException();

        var report = pc.Build();
        var items = report.Items.ToDictionary(i => i.Id);

        AssertOmitted(report.Items, "bios.smt", "bios.svm", "network.wired", "network.link-speed", "network.link-errors");
        AssertItem(items["bios.ftpm"], ChecklistStatus.Ok, "TPM 2.0");
        AssertItem(items["bios.aspm"], ChecklistStatus.Ok, "Off in the active power plan");
        AssertItem(items["valorant.vsync"], ChecklistStatus.Ok, "Off");
    }

    [Fact]
    public void Unreadable_synced_game_settings_do_not_hide_readable_display_settings()
    {
        using var pc = new TestPc();
        // "Café" in ANSI: neither UTF-8 nor UTF-16.
        File.WriteAllBytes(Path.Combine(pc.Valorant.Root, $@"{TestPc.Account}-br\Windows\RiotUserSettings.ini"),
            [.. "[Settings]\r\nName=Caf"u8, 0xE9, 0x0D, 0x0A]);

        var report = pc.Build();
        var items = report.Items;

        AssertOmitted(items, "valorant.nvidia-reflex", "valorant.texture-quality", "nvidia.low-latency");
        AssertItem(Assert.Single(items, i => i.Id == "valorant.vsync"), ChecklistStatus.Ok, "Off");
        AssertItem(Assert.Single(items, i => i.Id == "valorant.display-mode"), ChecklistStatus.Ok, "Fullscreen");
        AssertItem(Assert.Single(items, i => i.Id == "bios.ftpm"), ChecklistStatus.Ok, "TPM 2.0");
    }

    [Fact]
    public void An_unreadable_account_order_file_omits_game_rows_only_when_it_has_to_pick_an_account()
    {
        using var pc = new TestPc();
        // RiotLocalMachine.ini says which account signed in last; "Café" in ANSI is neither UTF-8 nor UTF-16.
        File.WriteAllBytes(pc.Valorant.Track(@"WindowsClient\RiotLocalMachine.ini"), [.. "[UserInfo]\r\nLastKnownUser=Caf"u8, 0xE9, 0x0D, 0x0A]);

        // One account folder needs no order.
        var one = pc.Build();
        Assert.Equal("e5d3f550-br", Assert.Single(one.Games).Account);
        AssertItem(Assert.Single(one.Items, i => i.Id == "valorant.nvidia-reflex"), ChecklistStatus.Ok, "On + Boost");
        AssertItem(Assert.Single(one.Items, i => i.Id == "valorant.vsync"), ChecklistStatus.Ok, "Off");

        // With two, which one signed in last is unknown, so no account's settings are checked.
        pc.Valorant.Write(@"0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d-na\Windows\RiotUserSettings.ini", "[Settings]\r\nEAresIntSettingName::NvidiaReflexLowLatencySetting=0\r\n");
        var two = pc.Build();
        Assert.Empty(two.Games);
        Assert.DoesNotContain(two.Items, i => i.Section == "valorant");
        AssertItem(Assert.Single(two.Items, i => i.Id == "bios.ftpm"), ChecklistStatus.Ok, "TPM 2.0");
    }

    [Theory]
    [InlineData("NVIDIA Reflex", "nvidia-reflex")]
    [InlineData("Anti-aliasing", "anti-aliasing")]
    [InlineData("UI quality", "ui-quality")]
    public void Game_settings_get_ids_from_their_names(string setting, string slug) =>
        Assert.Equal(slug, ChecklistBuilder.Slug(setting));

    [Fact]
    public void The_web_page_lists_every_item_and_escapes_text()
    {
        using var pc = new TestPc();
        var report = pc.Build();

        var html = ChecklistHtml.Render(report, "PC <test>");

        Assert.StartsWith("<!doctype html>", html);
        Assert.Contains("Checklist for PC &lt;test&gt;", html);
        Assert.All(report.Items, i => Assert.Contains($"<code>{i.Id}</code>", html));
        Assert.DoesNotContain("<script", html, StringComparison.OrdinalIgnoreCase);
        Assert.Contains(" &gt; ", html);
        Assert.Contains("""<span class="tag">Zeroframe can set this</span>""", html);
        Assert.Contains("Checked 2026-10-27 20:00 · VALORANT account e5d3f550-br</p>", html);
        Assert.Contains("""<h2 id="s-valorant">VALORANT</h2>""", html);
    }

    [Fact]
    public void Every_text_on_the_web_page_is_escaped()
    {
        // Device names, EDID names and VALORANT's .ini values end up on the page.
        const string markup = "<b>x</b>";
        var item = new ChecklistItem("t.item", "t", markup, ChecklistStatus.Action, markup, markup, Done: false,
            Optional: false, markup, [markup], [new Source(markup, "https://example.com/?a=<b>")]);

        var html = ChecklistHtml.Render(new ChecklistReport([item], [new ChecklistGame("t", markup, markup)], Now, PortHistory: null), markup);

        Assert.DoesNotContain("<b>", html);
        Assert.Contains("&lt;b&gt;x&lt;/b&gt;", html);
        Assert.Contains("href=\"https://example.com/?a=&lt;b&gt;\"", html);
    }

    [Theory]
    [InlineData("bios.aspm", true)]
    [InlineData("bios.version", false)]
    public void A_marked_action_moves_to_disputed_and_its_HTML_control_stays_open(string id, bool optional)
    {
        using var pc = new TestPc();
        // Maximum power savings in the active plan: an optional row to change.
        pc.Platform.Power.Write(pc.Platform.Power.Active, new("501a4d13-42af-4429-9fd1-a8218c268e20"), new("ee12f906-d277-404b-b6da-e5fa1a576df5"), ac: true, 2);
        var unmarked = pc.Build();
        var report = pc.Build(id, "network.sqm");

        var marked = Assert.Single(report.Items, i => i.Done);
        Assert.Equal(id, marked.Id);
        Assert.Equal(optional, marked.Optional);
        Assert.Equal(ChecklistStatus.Action, marked.Status);
        var counts = unmarked.Counts;
        Assert.Equal(counts with
        {
            ToChange = counts.ToChange - (optional ? 0 : 1),
            Optional = counts.Optional - (optional ? 1 : 0),
            Disputed = counts.Disputed + 1,
        }, report.Counts);

        var html = ChecklistHtml.Render(report, "PC");
        var markedCard = DetailsCard(html, id);
        var unmarkedCard = DetailsCard(ChecklistHtml.Render(unmarked, "PC"), id);
        Assert.StartsWith("<details class=\"item action\" open>", markedCard);
        Assert.StartsWith("<details class=\"item action\" open>", unmarkedCard);
        Assert.NotEqual(unmarkedCard.Split("</summary>", 2)[0], markedCard.Split("</summary>", 2)[0]);
        Assert.Equal(unmarkedCard.Split("<p class=\"note\">").Length + 1, markedCard.Split("<p class=\"note\">").Length);
        Assert.StartsWith("<details class=\"item ok\">", DetailsCard(html, "bios.ftpm"));
        // The value can come from Windows, a device or the game's settings file: the page names the check, not a source.
        Assert.Contains("<li><strong>1</strong> marked done, but the check still found a value to change</li>", html);
        Assert.Contains("<p class=\"note\">Marked done, but the check still found the value above.</p>", markedCard);
        Assert.DoesNotContain("Windows disagrees", html);
        Assert.DoesNotContain("Windows still", html);

        static string DetailsCard(string document, string itemId)
        {
            var marker = $"<code>{itemId}</code>";
            Assert.Contains(marker, document);
            var item = document.IndexOf(marker, StringComparison.Ordinal);
            var start = document.LastIndexOf("<details", item, StringComparison.Ordinal);
            var end = document.IndexOf("</details>", item, StringComparison.Ordinal);
            return document[start..end];
        }
    }
}
