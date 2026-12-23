using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ScannerTests : IDisposable
{
    private readonly Lazy<TempDatabase> _db = new(() => new TempDatabase());
    private SqliteJournalStore? _journal;

    private SqliteJournalStore Journal => _journal ??= new SqliteJournalStore(_db.Value.Database);

    public void Dispose()
    {
        if (_db.IsValueCreated)
            _db.Value.Dispose();
    }

    /// <summary>A gigabit Realtek adapter's *SpeedDuplex options: auto-negotiation, then 10 and 100 Mbps half and full, then 1 Gbps full.</summary>
    private static readonly string[] SpeedDuplexValues = ["0", "1", "2", "3", "4", "6"];

    /// <summary>The values a default Windows install has for everything the scanner reads.</summary>
    private static FakePlatform Clean()
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(10));
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "SystemResponsiveness", RegValue.Dword(20));
        fake.Registry.Set(RegHive.HKLM, Scanner.PriorityControl, "Win32PrioritySeparation", RegValue.Dword(2));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "PagingFiles", RegValue.MultiString([@"?:\pagefile.sys"]));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "LargeSystemCache", RegValue.Dword(0));
        fake.Registry.Set(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled", RegValue.Dword(1));
        fake.Registry.CreateKey(RegHive.HKLM, Scanner.Tcpip6);
        fake.Power.AddScheme(PowerSchemes.Balanced);
        fake.Power.Active = PowerSchemes.Balanced;
        foreach (var ac in new[] { true, false })
            fake.Power.Write(PowerSchemes.Balanced, Scanner.ProcessorSubgroup, Scanner.IdleDisable, ac, 0);
        foreach (var keyword in Scanner.OffloadKeywords)
            fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet", keyword, "1", ["0", "1"], Default: "1"));
        fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet", "*SpeedDuplex", "0", SpeedDuplexValues, Default: "0"));
        return fake;
    }

    /// <param name="appliedAsPrinted">As zeroframe scan, which prints each fix and applies the fixes of that scan.</param>
    private static ScanResult Scan(FakePlatform fake, FakeScanSources? sources = null, bool elevated = true, bool appliedAsPrinted = false) =>
        new Scanner(fake.Context with { IsElevated = elevated }, sources ?? new FakeScanSources(), appliedAsPrinted).Run();

    private static string[] Ids(ScanResult result) => result.Findings.Select(f => f.Id).Order(StringComparer.Ordinal).ToArray();

    [Fact]
    public void A_default_install_has_no_findings()
    {
        var result = Scan(Clean());

        Assert.Empty(result.Findings);
        Assert.Empty(result.Skipped);
    }

    [Fact]
    public void Fixes_restore_the_defaults_and_undo_brings_the_tweaks_back()
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "SystemResponsiveness", RegValue.Dword(100));
        fake.Registry.Set(RegHive.HKLM, Scanner.PriorityControl, "Win32PrioritySeparation", RegValue.Dword(0x16));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "FeatureSettingsOverride", RegValue.Dword(3));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "FeatureSettingsOverrideMask", RegValue.Dword(3));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "LargeSystemCache", RegValue.Dword(1));
        fake.Registry.Set(RegHive.HKLM, Scanner.Tcpip6, "DisabledComponents", RegValue.Dword(0xFF));
        fake.Power.Write(PowerSchemes.Balanced, Scanner.ProcessorSubgroup, Scanner.IdleDisable, ac: true, 1);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.BoostMode, ac: true, 0);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxState, ac: false, 80);
        fake.NetAdapters.Set("Ethernet", "*RSS", "0");
        fake.NetAdapters.Set("Ethernet", "*LsoV2IPv4", "0");
        fake.NetAdapters.Set("Ethernet", "*SpeedDuplex", "4");
        var before = fake.Dump();

        var found = Scan(fake);

        string[] expected =
        [
            "boost-disabled", "idle-disabled", "ipv6-disabled", "large-system-cache", "max-state-capped", "network-throttling",
            "offloads-off", "priority-separation", "speculation-mitigations-off", "speed-duplex-forced", "system-responsiveness",
        ];
        Assert.Equal(expected, Ids(found));
        Assert.All(found.Findings, f => Assert.NotNull(f.Fix));
        // A power fix under the wrong subgroup would read as "this PC doesn't have this setting" on every PC.
        Assert.All(found.Findings.SelectMany(f => f.Fix!.Operations).OfType<PowerSettingOp>(),
            p => Assert.Null(PowerSettings.SubgroupProblem(p.Subgroup, p.Setting)));
        // Each sets only the sides flagged, so undo can't put back a value over a change made on the other since.
        Assert.Equal(
            new (Guid, uint?, uint?)[] { (Scanner.IdleDisable, 0, null), (PowerSettings.BoostMode, 2, null), (PowerSettings.MaxState, null, 100) },
            found.Findings.SelectMany(f => f.Fix!.Operations).OfType<PowerSettingOp>().Select(p => (p.Setting, p.Ac, p.Dc)));
        Assert.Equal(Severity.Placebo, found.Findings[^1].Severity);

        var engine = new TweakEngine(fake.Context, Journal);
        var applied = engine.Apply(found.Findings.Select(f => f.Fix!).ToList(), new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.True(applied.RebootNeeded);
        Assert.Empty(Scan(fake).Findings);
        Assert.Equal("1", fake.NetAdapters.Get("*RSS").Single().Value);
        Assert.Equal("0", fake.NetAdapters.Get("*SpeedDuplex").Single().Value);
        // 0xFF includes the prefer-IPv4 bit, which the fix keeps.
        Assert.Equal(0x20u, fake.Registry.Get(RegHive.HKLM, Scanner.Tcpip6, "DisabledComponents")?.ToNative());
        // Only what was flagged changes: boost on AC, the maximum state on DC.
        Assert.Equal(2u, fake.Power.Read(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.BoostMode, ac: true));
        Assert.Equal(100u, fake.Power.Read(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxState, ac: false));

        var batch = Journal.Load(applied.BatchId!);
        Assert.NotNull(batch);
        var reverted = engine.Revert(batch);
        Assert.Empty(reverted.Errors);
        Assert.Equal(before, fake.Dump());
        Assert.Equal(expected, Ids(Scan(fake)));
    }

    [Fact]
    public void A_laptop_s_lower_battery_values_are_its_own_choice()
    {
        var fake = Clean();
        fake.Facts.Remove(Facts.Desktop);
        fake.Facts.Add(Facts.Laptop);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.BoostMode, ac: false, 0);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxState, ac: false, 70);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequency, ac: false, 2000);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxStates[1], ac: false, 70);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequencies[2], ac: false, 2000);

        Assert.Empty(Scan(fake).Findings);

        // On AC they are flagged there too, and the fix leaves the battery values alone.
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxState, ac: true, 90);
        var fix = Assert.Single(Scan(fake).Findings).Fix!;
        Assert.Equal(new PowerSettingOp
        {
            Scheme = PowerSchemes.Balanced, Subgroup = PowerSettings.ProcessorSubgroup, Setting = PowerSettings.MaxState,
            Label = "Maximum processor state (%)", Ac = 100,
        }, Assert.Single(fix.Operations));
    }

    [Fact]
    public void A_frequency_cap_is_left_to_the_user()
    {
        var fake = Clean();
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequency, ac: true, 3000);

        var finding = Assert.Single(Scan(fake).Findings);

        Assert.Equal("max-frequency-capped", finding.Id);
        Assert.Null(finding.Fix);
        Assert.Contains("PROCFREQMAX 0", finding.Instructions);
        Assert.Contains("3000", finding.Current);
    }

    [Fact]
    public void A_capped_efficiency_class_is_fixed_alone_and_undo_brings_the_cap_back()
    {
        var fake = Clean();
        var class1 = PowerSettings.MaxStates[1];
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, class1, ac: true, 50);
        var before = fake.Dump();

        var finding = Assert.Single(Scan(fake).Findings);

        Assert.Equal(("max-state-capped", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Equal($"Maximum processor state for efficiency class 1 (%) = 50 on AC in the active power plan ({PowerSchemes.Balanced})", finding.Current);
        var op = Assert.IsType<PowerSettingOp>(Assert.Single(finding.Fix!.Operations));
        Assert.Equal(new PowerSettingOp
        {
            Scheme = PowerSchemes.Balanced, Subgroup = PowerSettings.ProcessorSubgroup, Setting = class1,
            Label = "Maximum processor state for efficiency class 1 (%)", Ac = 100,
        }, op);
        Assert.Null(PowerSettings.SubgroupProblem(op.Subgroup, op.Setting));

        var engine = new TweakEngine(fake.Context, Journal);
        var applied = engine.Apply([finding.Fix!], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Empty(Scan(fake).Findings);
        // Only that class's AC value changed: the other classes and DC keep theirs.
        Assert.Equal(
            new[] { $"power {PowerSchemes.Balanced} {PowerSettings.ProcessorSubgroup} {class1} ac=True = 100" },
            fake.Dump().Split(Environment.NewLine).Except(before.Split(Environment.NewLine)));

        Assert.Empty(engine.Revert(Journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
        Assert.Equal(new[] { "max-state-capped" }, Ids(Scan(fake)));
    }

    [Theory]
    [InlineData(0, false, true)]
    [InlineData(1, false, true)]
    [InlineData(2, false, true)]
    [InlineData(1, true, false)]
    public void Undoing_a_fix_leaves_the_side_it_didnt_change_as_the_user_set_it(int @class, bool cappedOnAc, bool desktop)
    {
        var fake = Clean();
        if (!desktop)
        {
            fake.Facts.Remove(Facts.Desktop);
            fake.Facts.Add(Facts.Laptop);
        }
        var setting = PowerSettings.MaxStates[@class];
        uint? Read(bool ac) => fake.Power.Read(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, setting, ac);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, setting, cappedOnAc, 50);
        var engine = new TweakEngine(fake.Context, Journal);

        var applied = engine.Apply([Assert.Single(Scan(fake).Findings).Fix!], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal((100u, 100u), (Read(cappedOnAc), Read(!cappedOnAc)));
        // The user lowers the side the fix found nothing on, a fair choice for that side.
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, setting, !cappedOnAc, 80);

        Assert.Empty(engine.Revert(Journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal((50u, 80u), (Read(cappedOnAc), Read(!cappedOnAc)));
    }

    [Fact]
    public void A_frequency_cap_on_an_efficiency_class_is_reported_with_its_alias()
    {
        var fake = Clean();
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequencies[2], ac: false, 2000);

        var finding = Assert.Single(Scan(fake).Findings);

        Assert.Equal(("max-frequency-capped", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Null(finding.Fix);
        Assert.Equal($"Maximum processor frequency for efficiency class 2 (MHz) = 2000 on DC in the active power plan ({PowerSchemes.Balanced})", finding.Current);
        Assert.Contains("powercfg /setdcvalueindex SCHEME_CURRENT SUB_PROCESSOR PROCFREQMAX2 0", finding.Instructions);
        Assert.DoesNotContain("PROCFREQMAX 0", finding.Instructions);
        Assert.DoesNotContain("/setacvalueindex", finding.Instructions);
    }

    [Fact]
    public void An_efficiency_class_the_PC_lacks_is_skipped()
    {
        var fake = Clean();
        fake.Power.Missing.Add((PowerSettings.ProcessorSubgroup, PowerSettings.MaxStates[2]));
        fake.Power.Missing.Add((PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequencies[1]));
        fake.Power.Missing.Add((PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequencies[2]));
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxStates[1], ac: true, 50);

        var result = Scan(fake);

        Assert.Empty(result.Skipped);
        var finding = Assert.Single(result.Findings);
        Assert.Equal(PowerSettings.MaxStates[1], Assert.IsType<PowerSettingOp>(Assert.Single(finding.Fix!.Operations)).Setting);
    }

    [Fact]
    public void Settings_only_the_user_can_change_come_with_instructions()
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "PagingFiles", RegValue.MultiString([""]));
        fake.Registry.Set(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled", RegValue.Dword(0));
        fake.Registry.Set(RegHive.HKLM, Scanner.Hvci, "Enabled", RegValue.Dword(1));
        var sources = new FakeScanSources { TpmState = null };
        sources.Mitigations["Cfg.Enable"] = "OFF";
        sources.AutoTuning["Internet"] = "Disabled";
        sources.Boot.Clear();
        sources.Boot.Add(new BootElement(Scanner.UsePlatformClock, true, null));
        sources.Boot.Add(new BootElement(Scanner.TestSigning, true, null));
        sources.Boot.Add(new BootElement(Scanner.HypervisorLaunchType, null, 0));

        var result = Scan(fake, sources);

        Assert.Equal(
            new[]
            {
                "autotuning-off", "boot-debug-timers", "exploit-protection-off", "hypervisor-off", "memory-integrity-not-running",
                "page-file-off", "secure-boot-off", "tpm-missing", "unsigned-drivers-allowed",
            },
            Ids(result));
        Assert.All(result.Findings, f =>
        {
            Assert.Null(f.Fix);
            Assert.False(string.IsNullOrWhiteSpace(f.Instructions));
            Assert.NotEmpty(f.Sources);
        });
        Assert.Contains("bcdedit /deletevalue {current} useplatformclock", result.Findings.Single(f => f.Id == "boot-debug-timers").Instructions);
        Assert.Equal(1, sources.BootReads);
    }

    [Fact]
    public void Admin_only_checks_are_skipped_without_admin()
    {
        var sources = new FakeScanSources { TpmState = null };

        var result = Scan(Clean(), sources, elevated: false);

        Assert.Empty(result.Findings);
        Assert.Equal(new[] { "Boot timer options: needs admin", "Boot signing options: needs admin", "TPM: needs admin" }, result.Skipped);
        Assert.Equal(0, sources.BootReads);
    }

    [Fact]
    public void A_check_that_fails_is_reported_and_the_rest_still_run()
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        var sources = new FakeScanSources { MitigationsFailure = new InvalidOperationException("cmdlet missing") };

        var result = Scan(fake, sources);

        Assert.Equal(new[] { "network-throttling" }, Ids(result));
        Assert.Equal(new[] { "Exploit protection: cmdlet missing" }, result.Skipped);
    }

    [Theory]
    [InlineData(0u, Severity.Placebo)]
    [InlineData(9u, Severity.Placebo)]
    [InlineData(100u, Severity.Harmful)]
    [InlineData(150u, Severity.Placebo)]
    public void System_responsiveness_outside_the_valid_range_is_flagged(uint value, Severity severity)
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "SystemResponsiveness", RegValue.Dword(value));

        Assert.Equal(severity, Scan(fake).Findings.Single().Severity);
    }

    [Theory]
    [InlineData(0u, 0u)]
    [InlineData(8u, 0x20u)]
    [InlineData(72u, 0x01u)]
    [InlineData(64u, 0x21u)]
    public void Supported_mitigation_and_ipv6_values_are_not_flagged(uint featureSettingsOverride, uint disabledComponents)
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "FeatureSettingsOverride", RegValue.Dword(featureSettingsOverride));
        fake.Registry.Set(RegHive.HKLM, Scanner.Tcpip6, "DisabledComponents", RegValue.Dword(disabledComponents));

        Assert.Empty(Scan(fake).Findings);
    }

    [Theory]
    [InlineData(0x26u)]
    [InlineData(0x18u)]
    public void Values_windows_writes_itself_are_not_flagged(uint prioritySeparation)
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.PriorityControl, "Win32PrioritySeparation", RegValue.Dword(prioritySeparation));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "PagingFiles", RegValue.String(@"C:\pagefile.sys 0 0"));

        Assert.Empty(Scan(fake).Findings);
    }

    [Fact]
    public void Offload_fixes_use_each_adapters_own_default_and_leave_the_rest_alone()
    {
        var fake = Clean();
        void Put(string adapter, string keyword, string value, string @default)
        {
            fake.NetAdapters.Properties.RemoveAll(p => p.Adapter == adapter && p.Keyword == keyword);
            fake.NetAdapters.Properties.Add(new NetAdapterProperty(adapter, keyword, value, ["0", "1", "2", "3"], @default));
        }
        Put("Ethernet", "*UDPChecksumOffloadIPv4", "0", "3");
        Put("Ethernet", "*TCPChecksumOffloadIPv4", "0", "3");
        Put("Ethernet", "*LsoV2IPv4", "0", "1");
        Put("Ethernet 2", "*UDPChecksumOffloadIPv4", "0", "1");
        // Not findings: a user's Rx-only choice, and off because that driver's default is off.
        Put("Ethernet 2", "*TCPChecksumOffloadIPv4", "2", "3");
        Put("Ethernet 2", "*LsoV2IPv4", "0", "0");

        var finding = Assert.Single(Scan(fake).Findings);
        var applied = new TweakEngine(fake.Context, Journal).Apply([finding.Fix!], new ApplyOptions());

        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        string? Value(string adapter, string keyword) => fake.NetAdapters.Get(keyword).Single(p => p.Adapter == adapter).Value;
        Assert.Equal("3", Value("Ethernet", "*UDPChecksumOffloadIPv4"));
        Assert.Equal("3", Value("Ethernet", "*TCPChecksumOffloadIPv4"));
        Assert.Equal("1", Value("Ethernet", "*LsoV2IPv4"));
        Assert.Equal("1", Value("Ethernet 2", "*UDPChecksumOffloadIPv4"));
        Assert.Equal("2", Value("Ethernet 2", "*TCPChecksumOffloadIPv4"));
        Assert.Equal("0", Value("Ethernet 2", "*LsoV2IPv4"));
    }

    [Fact]
    public void A_forced_speed_goes_back_to_auto_negotiation_on_that_adapter_only()
    {
        var fake = Clean();
        fake.NetAdapters.Set("Ethernet", "*SpeedDuplex", "6");
        // Not findings: auto-negotiation, a value the driver never set, and a driver that offers only one speed.
        fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet 2", "*SpeedDuplex", "0", SpeedDuplexValues, Default: "0"));
        fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet 3", "*SpeedDuplex", null, SpeedDuplexValues, Default: "0"));
        fake.NetAdapters.Properties.Add(new NetAdapterProperty("Fiber", "*SpeedDuplex", "7", ["7"], Default: "7"));

        var finding = Assert.Single(Scan(fake).Findings);

        Assert.Equal(("speed-duplex-forced", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Equal("Ethernet: *SpeedDuplex = 6", finding.Current);
        var op = Assert.IsType<NetAdapterPropertyOp>(Assert.Single(finding.Fix!.Operations));
        Assert.Equal(("Ethernet", "0"), (op.Adapter, op.Value));

        var engine = new TweakEngine(fake.Context, Journal);
        var applied = engine.Apply([finding.Fix!], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        string? Value(string adapter) => fake.NetAdapters.Get("*SpeedDuplex").Single(p => p.Adapter == adapter).Value;
        Assert.Equal(("0", "0", (string?)null, "7"), (Value("Ethernet"), Value("Ethernet 2"), Value("Ethernet 3"), Value("Fiber")));

        Assert.Empty(engine.Revert(Journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal("6", Value("Ethernet"));
    }

    [Theory]
    [InlineData("Cfg.Enable", Severity.VanguardRisk)]
    [InlineData("Dep.Enable", Severity.Harmful)]
    [InlineData("Heap.TerminateOnError", Severity.Harmful)]
    public void Control_flow_guard_off_is_a_vanguard_risk_and_other_exploit_protections_harmful(string mitigation, Severity severity)
    {
        var sources = new FakeScanSources();
        sources.Mitigations[mitigation] = "OFF";

        var finding = Assert.Single(Scan(Clean(), sources).Findings);

        Assert.Equal(("exploit-protection-off", severity), (finding.Id, finding.Severity));
        Assert.Contains(finding.Sources, s => s.Url.EndsWith("error-van-9002", StringComparison.Ordinal));
        Assert.Contains("Program settings", finding.Instructions);
    }

    [Fact]
    public void Hypervisor_off_is_only_flagged_when_memory_integrity_needs_it()
    {
        var fake = Clean();
        var sources = new FakeScanSources();
        sources.Boot.Clear();
        sources.Boot.Add(new BootElement(Scanner.HypervisorLaunchType, null, 0));

        Assert.Empty(Scan(fake, sources).Findings);

        fake.Registry.Set(RegHive.HKLM, Scanner.DeviceGuard, "EnableVirtualizationBasedSecurity", RegValue.Dword(1));
        Assert.Equal(new[] { "hypervisor-off" }, Ids(Scan(fake, sources)));
    }

    [Fact]
    public void Memory_integrity_is_flagged_only_when_it_didnt_start_at_a_restart_after_it_was_turned_on()
    {
        var fake = Clean();
        fake.Registry.Set(RegHive.HKLM, Scanner.Hvci, "Enabled", RegValue.Dword(1));
        var sources = new FakeScanSources();

        // Turned on since Windows started: it starts at the next restart.
        sources.Written[Scanner.Hvci] = sources.Started.AddMinutes(30);
        Assert.Empty(Scan(fake, sources).Findings);

        // Turned on, then Windows restarted right away, and it still doesn't run.
        sources.Written[Scanner.Hvci] = sources.Started.AddSeconds(-20);
        var finding = Assert.Single(Scan(fake, sources).Findings);
        Assert.Equal(("memory-integrity-not-running", Severity.VanguardRisk), (finding.Id, finding.Severity));
        // Never an automatic fix: setup applies every one, and turning Memory integrity off is the user's call.
        Assert.Null(finding.Fix);
        Assert.Contains("Core isolation details", finding.Instructions);
        var tweak = TweakCatalog.LoadEmbedded().Find("security.memory-integrity");
        Assert.NotNull(tweak);
        Assert.Contains($"Undo \"{tweak.Title}\" in History", finding.Instructions);
        Assert.Contains($"--tweak {tweak.Id}", finding.Instructions);

        // Running, Windows doesn't say, or turned off again.
        sources.MemoryIntegrity = true;
        Assert.Empty(Scan(fake, sources).Findings);
        sources.MemoryIntegrity = null;
        Assert.Empty(Scan(fake, sources).Findings);
        sources.MemoryIntegrity = false;
        fake.Registry.Set(RegHive.HKLM, Scanner.Hvci, "Enabled", RegValue.Dword(0));
        Assert.Empty(Scan(fake, sources).Findings);
    }

    [Theory]
    [InlineData("1.2, 2, 3", true, true, "TPM version 1.2")]
    [InlineData("2.0, 0, 1.59", false, true, "TPM is turned off")]
    [InlineData("2.0, 0, 1.59", true, false, "TPM is turned off")]
    public void An_old_or_disabled_tpm_is_flagged(string version, bool enabled, bool activated, string current)
    {
        var sources = new FakeScanSources { TpmState = new TpmInfo(version, enabled, activated) };

        var finding = Assert.Single(Scan(Clean(), sources).Findings);

        Assert.Equal("tpm-missing", finding.Id);
        Assert.Equal(current, finding.Current);
    }

    [Fact]
    public void Drivers_vanguard_rejects_are_flagged_only_while_loaded()
    {
        var sources = new FakeScanSources();
        sources.DriverList.Add(FakeScanSources.Driver("secnvme", owner: "oem3.inf", company: "Samsung Electronics"));
        sources.DriverList.Add(FakeScanSources.Driver("iaStorVD", owner: "oem4.inf", running: false));

        var finding = Assert.Single(Scan(Clean(), sources).Findings);

        Assert.Equal(("vanguard-oem-driver", Severity.VanguardRisk), (finding.Id, finding.Severity));
        Assert.Equal("secnvme.sys (third-party NVMe storage driver)", finding.Current);
        Assert.Contains("NVM Express Controller", finding.Instructions);
        Assert.Null(finding.Fix);
    }

    [Theory]
    [InlineData("3.4.1.0", true)]
    [InlineData("3.5.0.0", false)]
    [InlineData(null, true)]
    public void Mediatek_wifi_drivers_before_3_5_are_flagged(string? version, bool flagged)
    {
        var sources = new FakeScanSources();
        sources.DriverList.Add(FakeScanSources.Driver("mtkwl6ex", owner: "oem5.inf", version: version));

        Assert.Equal(flagged ? new[] { "vanguard-oem-driver" } : [], Ids(Scan(Clean(), sources)));
    }

    [Fact]
    public void WinRing0_is_flagged_even_when_not_loaded()
    {
        var sources = new FakeScanSources();
        sources.DriverList.Add(FakeScanSources.Driver("R0FanControl", running: false, file: @"C:\Program Files\Fan Control\WinRing0x64.sys"));
        // GIGABYTE's fixed drivers can't be told apart by version, so they're only in the driver report.
        sources.DriverList.Add(FakeScanSources.Driver("gdrv3", company: "GIGA-BYTE TECHNOLOGY CO., LTD."));

        var finding = Assert.Single(Scan(Clean(), sources).Findings);

        Assert.Equal(("vulnerable-driver", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Equal("WinRing0x64.sys (installed)", finding.Current);
        Assert.Contains(@"sc.exe delete R0FanControl, restart, then delete C:\Program Files\Fan Control\WinRing0x64.sys", finding.Instructions);
    }

    [Fact]
    public void MSI_Afterburners_driver_is_flagged_with_the_winget_command_that_removes_it()
    {
        var sources = new FakeScanSources();
        sources.DriverList.Add(FakeScanSources.Driver("RTCore64", company: "Micro-Star Int'l Co., Ltd.", file: @"C:\Program Files (x86)\MSI Afterburner\RTCore64.sys"));

        var finding = Assert.Single(Scan(Clean(), sources).Findings);

        Assert.Equal(("vulnerable-driver", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Equal("RTCore64.sys (running)", finding.Current);
        Assert.Contains("CVE-2019-16098", finding.Explanation);
        Assert.Contains("winget uninstall --id Guru3D.Afterburner --exact", finding.Instructions);
        Assert.Contains(finding.Sources, s => s.Url.EndsWith("CVE-2019-16098", StringComparison.Ordinal));
    }

    [Theory]
    [InlineData(60.0, 240, true)]
    [InlineData(120.0, 144, true)]
    [InlineData(239.757, 240, false)]
    [InlineData(143.998, 144, false)]
    public void A_monitor_below_its_top_rate_is_flagged(double hz, int max, bool flagged)
    {
        var sources = new FakeScanSources();
        sources.Screens[0] = sources.Screens[0] with { RefreshHz = hz, MaxRefreshHz = max };
        // A virtual screen (Parsec, Miracast) is never where the game runs.
        sources.Screens.Add(new DisplayInfo("ParsecVDA", @"\\.\DISPLAY2", "Virtual", 1920, 1080, 60, 240));

        var result = Scan(Clean(), sources);

        Assert.Equal(flagged ? new[] { "refresh-below-max" } : [], Ids(result));
        if (flagged)
        {
            Assert.Equal(FormattableString.Invariant($"LG ULTRAGEAR at {hz:0.##} Hz"), result.Findings[0].Current);
            Assert.Equal($"{max} Hz", result.Findings[0].Expected);
            var fix = result.Findings[0].Fix;
            Assert.NotNull(fix);
            Assert.Equal(TweakScope.User, fix.Scope);
            // It waits for every game module's processes, as the graphics.highest-refresh-rate tweak does.
            var op = Assert.IsType<DisplayRefreshOp>(Assert.Single(fix.Operations));
            Assert.Equal(GameModules.All.SelectMany(m => m.Processes).Distinct(StringComparer.OrdinalIgnoreCase), op.RequiresClosed);
            var tweak = TweakCatalog.LoadEmbedded().Find("graphics.highest-refresh-rate")!;
            Assert.Equal(Assert.IsType<DisplayRefreshOp>(Assert.Single(tweak.Operations)).RequiresClosed, op.RequiresClosed);
        }
    }

    [Theory]
    [InlineData("RainbowSix")]
    [InlineData("League of Legends")]
    public void The_refresh_fix_waits_while_a_session_only_game_runs(string process)
    {
        var sources = new FakeScanSources();
        sources.Screens[0] = sources.Screens[0] with { RefreshHz = 60, MaxRefreshHz = 240 };
        var fake = Clean();
        fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 240]);
        fake.Processes.Running.Add(process);

        var op = Assert.IsType<DisplayRefreshOp>(Assert.Single(Scan(fake, sources).Findings.Single(f => f.Id == "refresh-below-max").Fix!.Operations));

        Assert.Equal($"Close {process} before applying.", new DisplayRefreshHandler(fake.Context).Evaluate(op).Note);
    }

    [Fact]
    public void The_refresh_fix_sets_the_top_rate_and_undo_puts_the_old_one_back()
    {
        var fake = Clean();
        fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 144, 240]);
        var sources = new FakeScanSources();
        sources.Screens[0] = sources.Screens[0] with { RefreshHz = 60, MaxRefreshHz = 240 };
        var before = fake.Dump();
        var engine = new TweakEngine(fake.Context, Journal);

        var applied = engine.Apply([Scan(fake, sources).Findings.Single().Fix!], new ApplyOptions());

        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal(240u, fake.Displays.Screens.Single().Hz);
        Assert.Empty(engine.Revert(Journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Access_denied_reads_as_needs_admin_and_a_boot_failure_skips_both_boot_checks()
    {
        var sources = new FakeScanSources
        {
            MitigationsFailure = new UnauthorizedAccessException("Access denied"),
            BootFailure = new InvalidOperationException("Could not open the boot configuration."),
        };

        var result = Scan(Clean(), sources);

        Assert.Empty(result.Findings);
        Assert.Equal(
            new[]
            {
                "Exploit protection: needs admin",
                "Boot timer options: Could not open the boot configuration.",
                "Boot signing options: Could not open the boot configuration.",
            },
            result.Skipped);
    }

    // NvApiDriverSettings.h: Shader Cache (PS_SHADERDISKCACHE) OFF 0, ON 1, and its size limit (PS_SHADERDISKCACHE_MAX_SIZE) in MB.
    private const uint ShaderCache = 0x00198FFF;
    private const uint CacheOff = 0;
    private const uint CacheOn = 1;
    private const uint CacheSize = 0x00AC8497;
    private const string ValorantExe = "VALORANT-Win64-Shipping.exe";
    private const string RainbowSixExe = "RainbowSix.exe";
    private const string LeagueExe = "League of Legends.exe";

    /// <summary>VALORANT's profile as driver 610.88 ships it: NVIDIA's profile lists the game and its stub.</summary>
    private static FakeNvidia.FakeProfile AddValorant(FakePlatform fake)
    {
        var profile = new FakeNvidia.FakeProfile("Valorant", predefined: true) { Apps = { ValorantExe, "VALORANT.exe" } };
        profile.PredefinedApplications.UnionWith(profile.Apps);
        fake.Nvidia.Profiles.Add(profile);
        return profile;
    }

    /// <summary>A profile that someone made for these programs.</summary>
    private static FakeNvidia.FakeProfile AddProfile(FakePlatform fake, string name, params string[] programs)
    {
        var profile = new FakeNvidia.FakeProfile(name);
        profile.Apps.UnionWith(programs);
        fake.Nvidia.Profiles.Add(profile);
        return profile;
    }

    [Fact]
    public void Nvidia_cache_off_in_a_game_profile_is_fixed_and_undone()
    {
        var fake = Clean();
        var valorant = AddValorant(fake);
        valorant.User[ShaderCache] = CacheOff;
        // A size limit above the driver default is no problem.
        valorant.User[CacheSize] = 0x8000;
        var before = fake.Dump();

        var finding = Assert.Single(Scan(fake, appliedAsPrinted: true).Findings);

        Assert.Equal(("nvidia-shader-cache-valorant", Severity.Harmful), (finding.Id, finding.Severity));
        Assert.Contains("Shader Cache = Off", finding.Current);
        Assert.Contains(NvidiaAudit.PerGameStatement, finding.Explanation);
        var fix = finding.Fix;
        Assert.NotNull(fix);
        Assert.Equal(Scanner.FixPrefix + finding.Id, fix.Id);
        // NVIDIA's default, only in the profile that the driver certified for the game, and only while it holds the Off that the scan saw.
        var op = Assert.IsType<NvidiaSettingOp>(Assert.Single(fix.Operations));
        Assert.Equal((ValorantExe, "PS_SHADERDISKCACHE", "ON"), (op.App, op.Setting, op.Value));
        Assert.Equal(new NvidiaReplacedValue(fake.Nvidia.ReadApp(ValorantExe, ShaderCache).Target, "OFF"), op.Replaces);

        var engine = new TweakEngine(fake.Context, Journal);
        var applied = engine.Apply([fix], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        // Only Shader Cache changed: the size limit stays.
        Assert.Equal(new[] { $"nvidia Valorant user {ShaderCache:X8} = {CacheOn}" },
            fake.Dump().Split(Environment.NewLine).Except(before.Split(Environment.NewLine)));
        Assert.Empty(Scan(fake, appliedAsPrinted: true).Findings);

        Assert.Empty(engine.Revert(Journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
        Assert.Equal(new[] { "nvidia-shader-cache-valorant" }, Ids(Scan(fake, appliedAsPrinted: true)));
    }

    [Fact]
    public void Each_game_gets_its_own_Nvidia_cache_fix()
    {
        var fake = Clean();
        var valorant = AddValorant(fake);
        var siege = AddProfile(fake, "Rainbow Six Siege", RainbowSixExe);
        var league = AddProfile(fake, "League of Legends", LeagueExe);
        foreach (var profile in new[] { valorant, siege, league })
            profile.User[ShaderCache] = CacheOff;

        var found = Scan(fake, appliedAsPrinted: true);

        Assert.Equal(new[] { "nvidia-shader-cache-lol", "nvidia-shader-cache-r6", "nvidia-shader-cache-valorant" }, Ids(found));
        // Each fix names its own game and the profile that the driver certified for that game.
        foreach (var (id, program) in new[] { ("valorant", ValorantExe), ("r6", RainbowSixExe), ("lol", LeagueExe) })
        {
            var fix = found.Findings.Single(f => f.Id == "nvidia-shader-cache-" + id).Fix;
            Assert.NotNull(fix);
            var op = Assert.IsType<NvidiaSettingOp>(Assert.Single(fix.Operations));
            Assert.Equal(program, op.App);
            Assert.Equal(fake.Nvidia.ReadApp(program, ShaderCache).Target, op.Replaces?.Target);
        }

        // The fix of one game leaves the profiles of the others as they are.
        var applied = new TweakEngine(fake.Context, Journal).Apply([found.Findings.Single(f => f.Id == "nvidia-shader-cache-r6").Fix!], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal((CacheOff, CacheOn, CacheOff), (valorant.User[ShaderCache], siege.User[ShaderCache], league.User[ShaderCache]));
        Assert.Equal(new[] { "nvidia-shader-cache-lol", "nvidia-shader-cache-valorant" }, Ids(Scan(fake, appliedAsPrinted: true)));
    }

    [Fact]
    public void Nvidia_cache_findings_have_one_id_per_profile()
    {
        var fake = Clean();
        // Two problems in VALORANT's profile, one profile that two games use, and a global preset over the base profile.
        var valorant = AddValorant(fake);
        valorant.User[ShaderCache] = CacheOff;
        valorant.User[CacheSize] = 0;
        AddProfile(fake, "Shared", RainbowSixExe, LeagueExe).User[ShaderCache] = CacheOff;
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Preset", predefined: true) { IsSelectedGlobal = true, User = { [CacheSize] = 256 } });
        fake.Nvidia.Global.User[ShaderCache] = CacheOff;
        // No supported game uses this profile.
        AddProfile(fake, "Tool", "tool.exe").User[ShaderCache] = CacheOff;

        var findings = Scan(fake, appliedAsPrinted: true).Findings;

        Assert.Equal(new[] { "nvidia-shader-cache-base", "nvidia-shader-cache-global", "nvidia-shader-cache-r6-lol", "nvidia-shader-cache-valorant" },
            findings.Select(f => f.Id).Order(StringComparer.Ordinal));
        Assert.All(findings, f => Assert.Equal(Severity.Harmful, f.Severity));
        // One finding holds all the problems of its profile.
        var game = findings.Single(f => f.Id == "nvidia-shader-cache-valorant");
        Assert.Contains("Shader Cache = Off", game.Current);
        Assert.Contains("Shader disk cache maximum size = 0 MB", game.Current);

        // A second entry of the game in another profile: the database does not establish the profile of VALORANT now, so no
        // finding names it.
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Copy") { Programs = { new NvidiaProgram(@"D:\Games\" + ValorantExe) } });
        Assert.Equal(new[] { "nvidia-shader-cache-base", "nvidia-shader-cache-global", "nvidia-shader-cache-r6-lol" },
            Ids(Scan(fake, appliedAsPrinted: true)));
    }

    [Fact]
    public void Nvidia_cache_fix_needs_a_scan_applied_as_printed()
    {
        var fake = Clean();
        AddValorant(fake).User[ShaderCache] = CacheOff;

        // Setup and the app scan without the option: the finding comes with steps by hand.
        var unprinted = Assert.Single(Scan(fake).Findings);
        Assert.Equal("nvidia-shader-cache-valorant", unprinted.Id);
        Assert.Null(unprinted.Fix);
        Assert.Contains("Shader Cache", unprinted.Instructions);
        Assert.Contains("\"Valorant\"", unprinted.Instructions);
        // zeroframe scan prints each fix and applies the fixes of that scan.
        Assert.NotNull(Assert.Single(Scan(fake, appliedAsPrinted: true).Findings).Fix);
    }

    [Fact]
    public void Nvidia_findings_show_a_profile_name_on_one_line()
    {
        var fake = Clean();
        // The driver gives the name, here with a terminal command (ESC) and a line feed.
        var profile = AddProfile(fake, "Valorant\u001B[2J\nInjected", ValorantExe);
        profile.User[ShaderCache] = CacheOff;
        profile.User[CacheSize] = 0;

        var finding = Assert.Single(Scan(fake).Findings);

        Assert.StartsWith("Profile \"Valorant\\u001B[2J\\u000AInjected\" of VALORANT: ", finding.Current);
        Assert.All(new[] { finding.Title, finding.Current, finding.Expected, finding.Explanation }, NvidiaAuditTests.AssertOneLine);
        // One line for the step of each problem, and no other line.
        var steps = finding.Instructions!.Split('\n');
        Assert.Equal(2, steps.Length);
        Assert.All(steps, step => Assert.Contains("\"Valorant\\u001B[2J\\u000AInjected\"", step));
        Assert.All(steps, NvidiaAuditTests.AssertOneLine);
        // The fix names the profile as the driver does.
        var fix = Assert.Single(Scan(fake, appliedAsPrinted: true).Findings).Fix;
        Assert.Equal(profile.Name, Assert.IsType<NvidiaSettingOp>(Assert.Single(fix!.Operations)).Replaces?.Target.Profile);
    }

    [Theory]
    [InlineData("driver error")]
    [InlineData("admin rights")]
    [InlineData("name that NVAPI cannot take")]
    public void Nvidia_findings_stay_when_the_certification_of_a_fix_fails(string failure)
    {
        var fake = Clean();
        fake.Nvidia.Global.User[CacheSize] = 256;
        AddValorant(fake).User[ShaderCache] = CacheOff;
        // The read that certifies the profile of the game for the fix fails after the snapshot.
        Exception error;
        string reason;
        switch (failure)
        {
            case "driver error":
                // NVAPI opens no session.
                error = new InvalidOperationException("Cannot open the NVIDIA driver settings: NVAPI_ERROR (NVAPI status -1).");
                reason = error.Message;
                break;
            case "admin rights":
                // NVAPI_INVALID_USER_PRIVILEGE, as NvApi.Check reports it.
                error = new UnauthorizedAccessException("Can't verify NVIDIA profile bindings: the NVIDIA driver asks for admin rights.");
                reason = error.Message;
                break;
            case "name that NVAPI cannot take":
                // The driver gave the name, here with a terminal command (ESC) and a line feed.
                error = new ArgumentException("Not a valid NVIDIA profile or program name: Valorant\u001B[2J\nInjected");
                reason = "Not a valid NVIDIA profile or program name: Valorant\\u001B[2J\\u000AInjected.";
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(failure));
        }
        var reads = 0;
        fake.Nvidia.ReadingApp = _ =>
        {
            reads++;
            throw error;
        };

        var result = Scan(fake, appliedAsPrinted: true);

        Assert.Equal(1, reads);
        Assert.Empty(result.Skipped);
        Assert.Equal(new[] { "nvidia-shader-cache-global", "nvidia-shader-cache-valorant" }, Ids(result));
        // Without the fix, the finding of the game gives the step for Off, and its explanation says why it has no fix.
        var game = result.Findings.Single(f => f.Id == "nvidia-shader-cache-valorant");
        Assert.Null(game.Fix);
        Assert.Contains("set Shader Cache to On", game.Instructions);
        Assert.EndsWith($" Zeroframe could not check the profile for an automatic fix: {reason}", game.Explanation);
        NvidiaAuditTests.AssertOneLine(game.Explanation);
        // A global profile never gets the fix, so its finding has no such sentence.
        Assert.DoesNotContain("automatic fix", result.Findings.Single(f => f.Id == "nvidia-shader-cache-global").Explanation);
    }

    [Theory]
    [InlineData("Shader Cache Off", "Shader Cache = On")]
    [InlineData("size 0 and a driver default of 16 GB", "Shader disk cache maximum size of at least 16 GB (the driver default)")]
    [InlineData("size 0 and a driver default of 0", "Shader disk cache maximum size above 0")]
    [InlineData("size below the driver default", "Shader disk cache maximum size of at least 16 GB (the driver default)")]
    public void Nvidia_cache_findings_expect_a_value_without_the_problem(string state, string expected)
    {
        var fake = Clean();
        var global = fake.Nvidia.Global;
        switch (state)
        {
            case "Shader Cache Off":
                global.User[ShaderCache] = CacheOff;
                break;
            case "size 0 and a driver default of 16 GB":
                // A size above 0 but below the default would get a finding again, so the default is the value to expect.
                global.User[CacheSize] = 0;
                break;
            case "size 0 and a driver default of 0":
                // A size of 0 is the problem, so the default of 0 is not the value to expect.
                fake.Nvidia.Defaults[CacheSize] = new NvidiaTypedValue.Dword(0);
                global.User[CacheSize] = 0;
                break;
            case "size below the driver default":
                global.User[CacheSize] = 256;
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        Assert.Equal(expected, Assert.Single(Scan(fake).Findings).Expected);
    }

    [Theory]
    [InlineData("global profile")]
    [InlineData("shared profile")]
    [InlineData("cache size zero")]
    [InlineData("driver default not on")]
    public void Nvidia_cache_off_without_a_fix_gets_steps(string state)
    {
        var fake = Clean();
        var valorant = AddValorant(fake);
        string[] ids;
        switch (state)
        {
            case "global profile":
                fake.Nvidia.Global.User[ShaderCache] = CacheOff;
                ids = ["nvidia-shader-cache-global"];
                break;
            case "shared profile":
                // A program that is not a game shares the profile of VALORANT, and two games share one profile.
                valorant.Apps.Add("tool.exe");
                valorant.User[ShaderCache] = CacheOff;
                AddProfile(fake, "Shared", RainbowSixExe, LeagueExe).User[ShaderCache] = CacheOff;
                ids = ["nvidia-shader-cache-r6-lol", "nvidia-shader-cache-valorant"];
                break;
            case "cache size zero":
                valorant.User[CacheSize] = 0;
                ids = ["nvidia-shader-cache-valorant"];
                break;
            case "driver default not on":
                valorant.User[ShaderCache] = CacheOff;
                fake.Nvidia.Defaults[ShaderCache] = new NvidiaTypedValue.Dword(CacheOff);
                ids = ["nvidia-shader-cache-valorant"];
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }

        var result = Scan(fake, appliedAsPrinted: true);

        Assert.Equal(ids, Ids(result));
        Assert.All(result.Findings, f =>
        {
            Assert.Equal(Severity.Harmful, f.Severity);
            Assert.Null(f.Fix);
            Assert.Contains("Shader Cache", f.Instructions);
            Assert.Contains(NvidiaAudit.ControlPanelHelp, f.Sources);
            // Only the profile of a game carries the statement on per-game values.
            Assert.Equal(f.Id != "nvidia-shader-cache-global", f.Explanation.Contains(NvidiaAudit.PerGameStatement, StringComparison.Ordinal));
        });
    }

    [Fact]
    public void Nvidia_values_that_NVIDIA_ships_are_not_findings()
    {
        var fake = Clean();
        var valorant = AddValorant(fake);
        valorant.Shipped[ShaderCache] = CacheOff;
        valorant.Shipped[CacheSize] = 0;
        fake.Nvidia.Global.Shipped[CacheSize] = 256;
        // A user value that keeps the cache on is no problem either.
        fake.Nvidia.Global.User[ShaderCache] = CacheOn;

        Assert.Empty(Scan(fake, appliedAsPrinted: true).Findings);
    }

    [Fact]
    public void Nvidia_small_cache_gets_instructions()
    {
        var fake = Clean();
        fake.Nvidia.Global.User[CacheSize] = 256;
        var valorant = AddValorant(fake);
        valorant.User[ShaderCache] = CacheOff;
        valorant.User[CacheSize] = 1024;

        var findings = Scan(fake, appliedAsPrinted: true).Findings;

        // A size below the driver default is a risk only when the cache is full: steps by hand, no fix.
        var global = findings.Single(f => f.Id == "nvidia-shader-cache-global");
        Assert.Null(global.Fix);
        Assert.Contains("Shader disk cache maximum size = 256 MB", global.Current);
        Assert.Contains("only when the cache is full", global.Explanation);
        Assert.Contains("Shader Cache Size", global.Instructions);
        // The fix of the game's profile sets Shader Cache back to On and keeps the steps for its size limit, with NVIDIA Profile
        // Inspector for a Control Panel that does not show Shader Cache Size for the game.
        var game = findings.Single(f => f.Id == "nvidia-shader-cache-valorant");
        Assert.NotNull(game.Fix);
        var sizeStep = Assert.Single(game.Instructions!.Split('\n'));
        Assert.Contains("Shader Cache Size", sizeStep);
        Assert.Contains("NVIDIA Profile Inspector", sizeStep);
        var applied = new TweakEngine(fake.Context, Journal).Apply([game.Fix], new ApplyOptions());
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal((CacheOn, 1024u), (valorant.User[ShaderCache], valorant.User[CacheSize]));
        var left = Scan(fake, appliedAsPrinted: true).Findings.Single(f => f.Id == "nvidia-shader-cache-valorant");
        Assert.Null(left.Fix);
        Assert.Contains("Shader disk cache maximum size = 1024 MB", left.Current);
        Assert.Contains("Shader Cache Size", left.Instructions);
    }

    [Fact]
    public void RunFixes_matches_Run_fixes_and_skips_manual_only_sources()
    {
        var fake = Clean();
        // Fixable findings across Harmful and Placebo severities, plus display and NVIDIA.
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        fake.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "SystemResponsiveness", RegValue.Dword(5));
        fake.Registry.Set(RegHive.HKLM, Scanner.PriorityControl, "Win32PrioritySeparation", RegValue.Dword(0x16));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "LargeSystemCache", RegValue.Dword(1));
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "FeatureSettingsOverride", RegValue.Dword(3));
        fake.Registry.Set(RegHive.HKLM, Scanner.Tcpip6, "DisabledComponents", RegValue.Dword(0xFF));
        fake.Power.Write(PowerSchemes.Balanced, Scanner.ProcessorSubgroup, Scanner.IdleDisable, ac: true, 1);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.BoostMode, ac: true, 0);
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxState, ac: false, 80);
        fake.NetAdapters.Set("Ethernet", "*RSS", "0");
        fake.NetAdapters.Set("Ethernet", "*SpeedDuplex", "4");
        AddValorant(fake).User[ShaderCache] = CacheOff;
        // Manual-only findings that Run() reports but RunFixes() must never inspect.
        fake.Registry.Set(RegHive.HKLM, Scanner.MemoryManagement, "PagingFiles", RegValue.MultiString([""]));
        fake.Registry.Set(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled", RegValue.Dword(0));
        fake.Registry.Set(RegHive.HKLM, Scanner.Hvci, "Enabled", RegValue.Dword(1));
        fake.Power.Write(PowerSchemes.Balanced, PowerSettings.ProcessorSubgroup, PowerSettings.MaxFrequency, ac: true, 3000);

        var sources = new FakeScanSources { TpmState = null };
        sources.Screens[0] = sources.Screens[0] with { RefreshHz = 60, MaxRefreshHz = 240 };
        sources.Mitigations["Cfg.Enable"] = "OFF";
        sources.AutoTuning["Internet"] = "Disabled";
        sources.Boot.Clear();
        sources.Boot.Add(new BootElement(Scanner.UsePlatformClock, true, null));
        sources.Boot.Add(new BootElement(Scanner.TestSigning, true, null));
        sources.DriverList.Add(FakeScanSources.Driver("secnvme", owner: "oem3.inf", company: "Samsung Electronics"));

        var spy = new SpyScanSources(sources);
        var fast = new Scanner(fake.Context, spy).RunFixes();
        var full = new Scanner(fake.Context, sources).Run().Fixes;

        Assert.Equal(full.Select(t => t.Id), fast.Select(t => t.Id));
        Assert.Equal(full.SelectMany(t => t.Operations).Select(SelectionResolver.Key),
            fast.SelectMany(t => t.Operations).Select(SelectionResolver.Key));
        Assert.Equal(["Displays"], spy.Calls);

        var printedSpy = new SpyScanSources(sources);
        var fastPrinted = new Scanner(fake.Context, printedSpy).RunFixes(appliedAsPrinted: true);
        var fullPrinted = new Scanner(fake.Context, sources, appliedAsPrinted: true).Run().Fixes;

        Assert.Equal(fullPrinted.Select(t => t.Id), fastPrinted.Select(t => t.Id));
        Assert.Equal(fullPrinted.SelectMany(t => t.Operations).Select(SelectionResolver.Key),
            fastPrinted.SelectMany(t => t.Operations).Select(SelectionResolver.Key));
        Assert.Contains(fastPrinted, t => t.Id == Scanner.FixPrefix + "nvidia-shader-cache-valorant");
        Assert.Equal(["Displays"], printedSpy.Calls);
    }

    private sealed class SpyScanSources(FakeScanSources inner) : IScanSources
    {
        public List<string> Calls { get; } = [];

        private T Record<T>(string name, Func<T> call)
        {
            Calls.Add(name);
            return call();
        }

        public IReadOnlyDictionary<string, string> SystemMitigations() => Record(nameof(SystemMitigations), inner.SystemMitigations);
        public IReadOnlyDictionary<string, string> TcpAutoTuning() => Record(nameof(TcpAutoTuning), inner.TcpAutoTuning);
        public IReadOnlyList<BootElement> BootElements(IReadOnlyCollection<uint> types) => Record(nameof(BootElements), () => inner.BootElements(types));
        public TpmInfo? Tpm() => Record(nameof(Tpm), inner.Tpm);
        public IReadOnlyList<DriverInfo> Drivers() => Record(nameof(Drivers), inner.Drivers);
        public IReadOnlyList<ServiceInfo> Services() => Record(nameof(Services), inner.Services);
        public IReadOnlySet<string> WindowsSigned(IReadOnlyCollection<string> files) => Record(nameof(WindowsSigned), () => inner.WindowsSigned(files));
        public IReadOnlyList<DeviceFilter> InputFilters() => Record(nameof(InputFilters), inner.InputFilters);
        public IReadOnlyList<NetworkComponent> NetworkComponents() => Record(nameof(NetworkComponents), inner.NetworkComponents);
        public AdapterBindings? InternetAdapterBindings() => Record(nameof(InternetAdapterBindings), inner.InternetAdapterBindings);
        public IReadOnlyList<DisplayInfo> Displays() => Record(nameof(Displays), inner.Displays);
        public bool? MemoryIntegrityRunning() => Record(nameof(MemoryIntegrityRunning), inner.MemoryIntegrityRunning);
        public DateTimeOffset LastBoot() => Record(nameof(LastBoot), inner.LastBoot);
        public DateTimeOffset? KeyWritten(string path) => Record(nameof(KeyWritten), () => inner.KeyWritten(path));
    }
}
