using System.Globalization;
using System.Security;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Scan;

/// <summary>
/// Finds settings that popular tweak tools apply but that hurt, endanger VALORANT's anti-cheat, or do
/// nothing. Each finding comes with an undoable fix tweak where Zeroframe can restore the default
/// itself, or with instructions when the change belongs to the user (boot options, BIOS, exploit protection).
/// The findings of <see cref="Severity.VanguardRisk"/> are game policy: what stops a game's anti-cheat stays in core
/// with Guardrails' game policy, never in a game module.
/// </summary>
/// <param name="appliedAsPrinted">
/// The caller prints each finding with its fix and applies the fixes of this scan alone, as <c>zeroframe scan</c> does. Only
/// such a scan gives the fixes that write the driver profile of a game: setup's short list can hide a fix, and the app gives
/// the steps by hand.
/// </param>
public sealed class Scanner(PlatformContext platform, IScanSources sources, bool appliedAsPrinted = false)
{
    /// <summary>Starts the id of every fix tweak, which no selection ever includes.</summary>
    public const string FixPrefix = TweakPrefixes.Scan;

    private readonly bool _appliedAsPrinted = appliedAsPrinted;

    // Boot element types. Microsoft's BcdOSLoaderElementTypes / BcdLibraryElementTypes list A2, A6, F0,
    // 16000048 and 16000049; A4 and A5 come from Geoff Chappell's element table.
    internal const uint UsePlatformClock = 0x260000A2;
    internal const uint UsePlatformTick = 0x260000A4;
    internal const uint DisableDynamicTick = 0x260000A5;
    internal const uint TscSyncPolicy = 0x250000A6;
    internal const uint HypervisorLaunchType = 0x250000F0;
    internal const uint NoIntegrityChecks = 0x16000048;
    internal const uint TestSigning = 0x16000049;

    internal const string Mmcss = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
    internal const string PriorityControl = @"SYSTEM\CurrentControlSet\Control\PriorityControl";
    internal const string MemoryManagement = @"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
    internal const string Tcpip6 = @"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters";
    /// <summary>Holds UEFISecureBootEnabled: 1 on, 0 off; absent on a legacy BIOS boot.</summary>
    public const string SecureBootState = @"SYSTEM\CurrentControlSet\Control\SecureBoot\State";
    internal const string DeviceGuard = @"SYSTEM\CurrentControlSet\Control\DeviceGuard";
    internal const string Hvci = DeviceGuard + @"\Scenarios\HypervisorEnforcedCodeIntegrity";
    internal static readonly Guid ProcessorSubgroup = PowerSettings.ProcessorSubgroup;
    internal static readonly Guid IdleDisable = PowerSettings.IdleDisable;

    /// <summary>Offload keywords whose "0" means disabled (Microsoft's enumeration keyword table).</summary>
    internal static readonly string[] OffloadKeywords =
    [
        "*RSS", "*IPChecksumOffloadIPv4", "*TCPChecksumOffloadIPv4", "*TCPChecksumOffloadIPv6",
        "*UDPChecksumOffloadIPv4", "*UDPChecksumOffloadIPv6", "*TCPUDPChecksumOffloadIPv4",
        "*TCPUDPChecksumOffloadIPv6", "*LsoV2IPv4", "*LsoV2IPv6",
    ];

    private static readonly Source MmcssDoc = new("Microsoft: Multimedia Class Scheduler Service", "https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service");
    private static readonly Source ThrottlingResearch = new("djdallmann GamingPCSetup: NetworkThrottlingIndex (NDIS DPC latency)", "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md");
    private static readonly Source PriorityDoc = new("Microsoft: Win32PrioritySeparation", "https://learn.microsoft.com/en-us/previous-versions/cc976120(v=technet.10)");
    private static readonly Source SystemCacheDoc = new("Microsoft: Understanding memory and the file system cache (LargeSystemCache)", "https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938576(v=technet.10)");
    private static readonly Source SystemCacheDefaults = new("Microsoft: LargeSystemCache option (client 0, server 1)", "https://learn.microsoft.com/en-us/archive/blogs/sankim/largesystemcache");
    private static readonly Source PagefileDoc =new("Microsoft: How to determine the appropriate page file size", "https://learn.microsoft.com/en-us/troubleshoot/windows-client/performance/how-to-determine-the-appropriate-page-file-size-for-64-bit-versions-of-windows");
    private static readonly Source SpeculationDoc = new("Microsoft KB4073119: speculative execution mitigations", "https://support.microsoft.com/en-us/topic/windows-client-guidance-for-it-pros-to-protect-against-silicon-based-microarchitectural-and-speculative-execution-side-channel-vulnerabilities-35820a8a-ae13-1299-88cc-357f104f5b11");
    private static readonly Source PowerDoc = new("Microsoft: Processor power management options", "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/configure-processor-power-management-options");
    private static readonly Source BoostDoc = new("Microsoft: PERFBOOSTMODE", "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-perfboostmode");
    private static readonly Source MaxStateDoc = new("Microsoft: MaxPerformance (maximum processor state)", "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-maxperformance");
    private static readonly Source MaxFrequencyDoc = new("Microsoft: MaxFrequency", "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-maxfrequency");
    private static readonly Source EfficiencyClassDoc = new("Microsoft: PROCESSOR_RELATIONSHIP (EfficiencyClass)", "https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-processor_relationship");
    private static readonly Source Ipv6Doc = new("Microsoft: Configure IPv6 in Windows", "https://learn.microsoft.com/en-us/troubleshoot/windows-server/networking/configure-ipv6-in-windows");
    private static readonly Source OffloadDoc = new("Microsoft: Network enumeration keywords", "https://learn.microsoft.com/en-us/windows-hardware/drivers/network/enumeration-keywords");
    private static readonly Source DuplexDoc = new("Cisco: Ethernet half/full duplex auto-negotiation", "https://www.cisco.com/c/en/us/support/docs/lan-switching/ethernet/10561-3.html");
    private static readonly Source TcpDoc = new("Microsoft: Set-NetTCPSetting (AutoTuningLevelLocal)", "https://learn.microsoft.com/en-us/powershell/module/nettcpip/set-nettcpsetting");
    private static readonly Source BcdDoc = new("Microsoft: BCDEdit /set", "https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/bcdedit--set");
    private static readonly Source BitLockerBcdDoc = new("Microsoft: BCD settings and BitLocker", "https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/bcd-settings-and-bitlocker");
    private static readonly Source ExploitDoc = new("Microsoft: Customize exploit protection", "https://learn.microsoft.com/en-us/defender-endpoint/customize-exploit-protection");
    private static readonly Source Van9001 = new("Riot: VAN 9001 (TPM 2.0)", "https://support.riotgames.com/riot/client/error-van-9001");
    private static readonly Source Van9002 = new("Riot: VAN 9002 (Control Flow Guard)", "https://support.riotgames.com/riot/client/error-van-9002");
    private static readonly Source Van9003 = new("Riot: VAN 9003 (Secure Boot)", "https://support.riotgames.com/riot/client/error-van-9003");
    private static readonly Source VanRestriction = new("Riot: VAN RESTRICTION", "https://support.riotgames.com/en-us/riot/penalties/error-van-restriction");
    private static readonly Source MemoryIntegrityDoc = new("Microsoft: Enable memory integrity", "https://learn.microsoft.com/en-us/windows/security/hardware-security/enable-virtualization-based-protection-of-code-integrity");
    private static readonly Source CoreIsolationDoc = new("Microsoft: Device protection in Windows Security", "https://support.microsoft.com/en-us/windows/device-protection-in-windows-security-afa11526-de57-b1c5-599f-3a4c6a61c5e2");
    private static readonly Source RefreshDoc = new("Microsoft: Change the refresh rate on your monitor in Windows", "https://support.microsoft.com/en-us/windows/change-your-screen-refresh-rate-c8ea729e-0678-015c-c415-f806f04aae5a");

    // Shader Cache (PS_SHADERDISKCACHE) and its two values, as Zeroframe's list of NVIDIA settings has them.
    private static readonly NvidiaSetting ShaderCache = NvidiaSettings.Find("PS_SHADERDISKCACHE")!;
    private static readonly NvidiaValue CacheOn = ShaderCache.Values.Single(v => v.Name == "ON");
    private static readonly NvidiaValue CacheOff = ShaderCache.Values.Single(v => v.Name == "OFF");
    private const string CacheLimit = "a limit that is large enough for the games that you play and not larger than your free disk space";

    private sealed record Rule(string Name, bool NeedsAdmin, bool CanFix, Func<IEnumerable<ScanFinding>> Check);

    private IReadOnlyList<BootElement>? _boot;
    private IReadOnlyList<DriverInfo>? _drivers;

    public ScanResult Run() => RunRules(Rules(_appliedAsPrinted));

    /// <summary>
    /// Returns the exact same fix tweaks as <see cref="Run"/>'s <see cref="ScanResult.Fixes"/> while running only
    /// fix-capable rules, skipping manual-only PowerShell, WMI, driver, boot and NVAPI checks.
    /// </summary>
    public IReadOnlyList<Tweak> RunFixes(bool appliedAsPrinted = false)
    {
        var withNvidiaFixes = appliedAsPrinted || _appliedAsPrinted;
        return RunRules(Rules(withNvidiaFixes).Where(r => r.CanFix)).Fixes;
    }

    private ScanResult RunRules(IEnumerable<Rule> rules)
    {
        _boot = null;
        _drivers = null;
        var findings = new List<ScanFinding>();
        var skipped = new List<string>();
        foreach (var rule in rules)
        {
            if (rule.NeedsAdmin && !platform.IsElevated)
            {
                skipped.Add($"{rule.Name}: needs admin");
                continue;
            }
            try
            {
                // ToList so a rule that fails halfway reports nothing rather than half its findings.
                findings.AddRange(rule.Check().ToList());
            }
            catch (Exception e) when (e is UnauthorizedAccessException or SecurityException)
            {
                skipped.Add($"{rule.Name}: needs admin");
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                skipped.Add($"{rule.Name}: {e.Message}");
            }
        }
        return new ScanResult(findings.OrderBy(f => f.Severity).ToList(), skipped);
    }

    private IEnumerable<Rule> Rules(bool withNvidiaFixes) =>
    [
        new("Network throttling", NeedsAdmin: false, CanFix: true, NetworkThrottling),
        new("Multimedia scheduler", NeedsAdmin: false, CanFix: true, SystemResponsiveness),
        new("CPU priority split", NeedsAdmin: false, CanFix: true, PrioritySeparation),
        new("Page file", NeedsAdmin: false, CanFix: false, PageFile),
        new("System cache", NeedsAdmin: false, CanFix: true, LargeSystemCache),
        new("CPU security mitigations", NeedsAdmin: false, CanFix: true, SpeculationMitigations),
        new("CPU idle states", NeedsAdmin: false, CanFix: true, IdleStates),
        new("Processor boost", NeedsAdmin: false, CanFix: true, BoostDisabled),
        new("Maximum processor state", NeedsAdmin: false, CanFix: true, MaxStateCapped),
        new("Maximum processor frequency", NeedsAdmin: false, CanFix: false, MaxFrequencyCapped),
        new("IPv6", NeedsAdmin: false, CanFix: true, Ipv6),
        new("Network card offloads", NeedsAdmin: false, CanFix: true, Offloads),
        new("Network card speed", NeedsAdmin: false, CanFix: true, SpeedDuplex),
        new("TCP auto-tuning", NeedsAdmin: false, CanFix: false, AutoTuning),
        new("Exploit protection", NeedsAdmin: false, CanFix: false, ExploitProtection),
        new("Secure Boot", NeedsAdmin: false, CanFix: false, SecureBoot),
        new("Memory integrity", NeedsAdmin: false, CanFix: false, MemoryIntegrity),
        new("Drivers Vanguard rejects", NeedsAdmin: false, CanFix: false, VanguardDrivers),
        new("Vulnerable drivers", NeedsAdmin: false, CanFix: false, VulnerableDrivers),
        new("Refresh rate", NeedsAdmin: false, CanFix: true, RefreshRate),
        new("NVIDIA driver profiles", NeedsAdmin: false, CanFix: withNvidiaFixes, () => NvidiaProfiles(withNvidiaFixes)),
        new("Boot timer options", NeedsAdmin: true, CanFix: false, BootTimers),
        new("Boot signing options", NeedsAdmin: true, CanFix: false, BootSigning),
        new("TPM", NeedsAdmin: true, CanFix: false, Tpm),
    ];

    private IEnumerable<ScanFinding> NetworkThrottling()
    {
        if (Dword(Mmcss, "NetworkThrottlingIndex") is not 0xFFFFFFFF)
            yield break;
        yield return new ScanFinding(
            "network-throttling", "Network throttling turned off", Severity.Harmful,
            "NetworkThrottlingIndex = 0xFFFFFFFF", "10",
            "A popular tweak that measurably raises the network driver's (NDIS) DPC latency instead of lowering it.",
            Fix("network-throttling", "Network throttling back to 10", reboot: false,
                SetDword(Mmcss, "NetworkThrottlingIndex", 10)),
            null, [ThrottlingResearch]);
    }

    private IEnumerable<ScanFinding> SystemResponsiveness()
    {
        if (Dword(Mmcss, "SystemResponsiveness") is not { } value || value is >= 10 and < 100)
            yield break;
        var fix = Fix("system-responsiveness", "SystemResponsiveness back to 20", reboot: false, SetDword(Mmcss, "SystemResponsiveness", 20));
        if (value == 100)
        {
            yield return new ScanFinding(
                "system-responsiveness", "Multimedia scheduler turned off", Severity.Harmful,
                "SystemResponsiveness = 100", "20",
                "A value of 100 disables MMCSS, the scheduler that keeps audio and game threads on time.",
                fix, null, [MmcssDoc]);
        }
        else
        {
            yield return new ScanFinding(
                "system-responsiveness", "SystemResponsiveness tweak does nothing", Severity.Placebo,
                $"SystemResponsiveness = {value}", "20",
                "Windows clamps values below 10 or above 100 to 20, so this setting has no effect.",
                fix, null, [MmcssDoc]);
        }
    }

    private IEnumerable<ScanFinding> PrioritySeparation()
    {
        // 2 is the default; 0x26 and 0x18 are what Windows' own Programs / Background services options write.
        if (Dword(PriorityControl, "Win32PrioritySeparation") is not { } value || value is 0x2 or 0x26 or 0x18)
            yield break;
        yield return new ScanFinding(
            "priority-separation", "Custom CPU priority split", Severity.Placebo,
            $"Win32PrioritySeparation = 0x{value:X}", "0x2",
            "Changes how CPU time is split between the active window and background work. No measured gain for games.",
            Fix("priority-separation", "CPU priority split back to default", reboot: false, SetDword(PriorityControl, "Win32PrioritySeparation", 2)),
            null, [PriorityDoc]);
    }

    private IEnumerable<ScanFinding> PageFile()
    {
        var files = platform.Registry.Get(RegHive.HKLM, MemoryManagement, "PagingFiles")?.ToNative() switch
        {
            string[] multi => multi,
            string single => [single],
            _ => [],
        };
        if (files.Any(f => !string.IsNullOrWhiteSpace(f)))
            yield break;
        yield return new ScanFinding(
            "page-file-off", "No page file", Severity.Harmful,
            "No page file on any drive", "System managed",
            "Without one, Windows can't write a crash dump and the commit limit drops below your RAM size.",
            null,
            "System Properties > Advanced > Performance Settings > Advanced > Virtual memory > Change: tick \"Automatically manage paging file size for all drives\", then restart.",
            [PagefileDoc]);
    }

    private IEnumerable<ScanFinding> LargeSystemCache()
    {
        // Microsoft: client Windows defaults to 0 and server Windows to 1 (build 26300 has 0); 0 "favors the working sets of
        // processes over the working set of the file system cache", 1 is for file sharing.
        if (Dword(MemoryManagement, "LargeSystemCache") is not 1)
            yield break;
        yield return new ScanFinding(
            "large-system-cache", "Large system cache on", Severity.Harmful,
            "LargeSystemCache = 1", "0",
            "A file server setting: Windows favours the file cache's memory over programs'. 0, the default on a PC, favours programs.",
            Fix("large-system-cache", "System cache back to default", reboot: true, SetDword(MemoryManagement, "LargeSystemCache", 0)),
            null, [SystemCacheDoc, SystemCacheDefaults]);
    }

    private IEnumerable<ScanFinding> SpeculationMitigations()
    {
        // Bit 1 disables the Spectre variant 2 mitigation and bit 2 Meltdown's; enabling values (0, 8, 64, 72...) leave both clear.
        if (Dword(MemoryManagement, "FeatureSettingsOverride") is not { } value || (value & 3) == 0)
            yield break;
        yield return new ScanFinding(
            "speculation-mitigations-off", "CPU security mitigations off", Severity.Harmful,
            $"FeatureSettingsOverride = {value}", "Not set (Windows defaults)",
            "Turns off Windows' protection against Spectre variant 2 and/or Meltdown.",
            Fix("speculation-mitigations-off", "CPU security mitigations back on", reboot: true,
                DeleteValue(MemoryManagement, "FeatureSettingsOverride"),
                DeleteValue(MemoryManagement, "FeatureSettingsOverrideMask")),
            null, [SpeculationDoc]);
    }

    private IEnumerable<ScanFinding> IdleStates()
    {
        var scheme = platform.Power.GetActive();
        var ac = platform.Power.Read(scheme, ProcessorSubgroup, IdleDisable, ac: true);
        var dc = platform.Power.Read(scheme, ProcessorSubgroup, IdleDisable, ac: false);
        static bool Disabled(uint v) => v == 1;
        if (ac != 1 && dc != 1)
            yield break;
        yield return new ScanFinding(
            "idle-disabled", "CPU idle states off", Severity.Harmful,
            $"Processor idle disable = 1 in the active power plan ({scheme})", "0",
            "Stops cores entering idle states, so they run hot all the time and leave less headroom for boost clocks.",
            Fix("idle-disabled", "CPU idle states back on", reboot: false,
                ProcessorFix(scheme, IdleDisable, "Processor idle disable", ac, dc, Disabled, 0)),
            null, [PowerDoc]);
    }

    /// <summary>
    /// One processor setting of the active plan: AC always, DC only on a desktop, where it runs on battery at most from a
    /// UPS. On a laptop a lower DC value is a fair choice for battery life and heat. Only the plan's base value is read, not
    /// the per-profile or QoS overrides Learn's processor power management page also lists.
    /// </summary>
    private (Guid Scheme, uint? Ac, uint? Dc) ActiveProcessorSetting(Guid setting)
    {
        var scheme = platform.Power.GetActive();
        var (ac, dc) = ProcessorSetting(scheme, setting);
        return (scheme, ac, dc);
    }

    private (uint? Ac, uint? Dc) ProcessorSetting(Guid scheme, Guid setting) =>
        (platform.Power.Read(scheme, ProcessorSubgroup, setting, ac: true),
            platform.Facts.Contains(Facts.Desktop) ? platform.Power.Read(scheme, ProcessorSubgroup, setting, ac: false) : null);

    /// <param name="Class">The processor power efficiency class the setting is for: 0 for the one without a suffix.</param>
    private sealed record ClassSetting(int Class, Guid Setting, uint? Ac, uint? Dc)
    {
        public bool Has(Func<uint, bool> bad) => Ac is { } ac && bad(ac) || Dc is { } dc && bad(dc);
    }

    /// <summary>
    /// A processor setting of the active plan and its variants for efficiency classes 1 and 2 (<paramref name="byClass"/>,
    /// indexed by class), each read as <see cref="ActiveProcessorSetting"/> reads one. A class 1 or 2 setting this PC lacks
    /// is skipped; a missing class 0 setting still fails the rule, so the scan lists it as skipped.
    /// </summary>
    private (Guid Scheme, List<ClassSetting> Classes) ActiveClassSettings(Guid[] byClass)
    {
        var scheme = platform.Power.GetActive();
        var classes = new List<ClassSetting>();
        for (var c = 0; c < byClass.Length; c++)
        {
            try
            {
                var (ac, dc) = ProcessorSetting(scheme, byClass[c]);
                classes.Add(new(c, byClass[c], ac, dc));
            }
            catch (PowerSettingMissingException) when (c > 0)
            {
                // No such class on this PC, so nothing of it to cap.
            }
        }
        return (scheme, classes);
    }

    /// <summary>"Maximum processor state (%)" for class 0, "Maximum processor state for efficiency class 1 (%)" for class 1.</summary>
    private static string ClassLabel(string what, string unit, int @class) =>
        @class == 0 ? $"{what} ({unit})" : $"{what} for efficiency class {@class} ({unit})";

    /// <summary>powercfg's alias for a class's variant: PROCFREQMAX, PROCFREQMAX1, PROCFREQMAX2.</summary>
    private static string ClassAlias(string alias, int @class) =>
        @class == 0 ? alias : alias + @class.ToString(CultureInfo.InvariantCulture);

    /// <summary>What the finding says about efficiency classes, with its source, when it names one.</summary>
    private static (string Note, Source[] Sources) Classes(List<ClassSetting> flagged, Source doc) =>
        flagged.Any(c => c.Class > 0)
            ? (" On a hybrid CPU, efficiency class 0 holds its most efficient cores and a higher class faster ones.", [doc, EfficiencyClassDoc])
            : ("", [doc]);

    /// <summary>
    /// The fix for the AC and DC values <paramref name="bad"/> flags. A side it doesn't flag is left out, so neither the fix
    /// nor its undo writes it: undo would otherwise put back the value it had at the fix over a change made there since.
    /// </summary>
    private static PowerSettingOp ProcessorFix(Guid scheme, Guid setting, string label, uint? ac, uint? dc, Func<uint, bool> bad, uint good) => new()
    {
        Scheme = scheme, Subgroup = ProcessorSubgroup, Setting = setting, Label = label,
        Ac = ac is { } a && bad(a) ? good : null,
        Dc = dc is { } d && bad(d) ? good : null,
    };

    private static string Flagged(string what, uint? ac, uint? dc, Func<uint, bool> bad) =>
        string.Join(", ", new[] { ("AC", ac), ("DC", dc) }.Where(v => v.Item2 is { } x && bad(x)).Select(v => $"{what} = {v.Item2} on {v.Item1}"));

    private IEnumerable<ScanFinding> BoostDisabled()
    {
        var (scheme, ac, dc) = ActiveProcessorSetting(PowerSettings.BoostMode);
        static bool Off(uint v) => v == 0;
        if (ac is not 0 && dc is not 0)
            yield break;
        yield return new ScanFinding(
            "boost-disabled", "Processor boost off", Severity.Harmful,
            $"{Flagged("Processor performance boost mode", ac, dc, Off)} in the active power plan ({scheme})", "2 (Aggressive, or Enabled under autonomous CPPC)",
            "Boost mode 0 is Disabled on every kind of processor, so cores never go above their base clock. Only the plan's base value is checked.",
            Fix("boost-disabled", "Processor boost back on", reboot: false,
                ProcessorFix(scheme, PowerSettings.BoostMode, "Processor performance boost mode", ac, dc, Off, 2)),
            null, [BoostDoc]);
    }

    private IEnumerable<ScanFinding> MaxStateCapped()
    {
        var (scheme, classes) = ActiveClassSettings(PowerSettings.MaxStates);
        static bool Capped(uint v) => v < 100;
        static string Label(int @class) => ClassLabel("Maximum processor state", "%", @class);
        var capped = classes.Where(c => c.Has(Capped)).ToList();
        if (capped.Count == 0)
            yield break;
        var (note, docs) = Classes(capped, MaxStateDoc);
        yield return new ScanFinding(
            "max-state-capped", "Processor state capped", Severity.Harmful,
            $"{string.Join(", ", capped.Select(c => Flagged(Label(c.Class), c.Ac, c.Dc, Capped)))} in the active power plan ({scheme})", "100",
            $"Caps the cores below their full performance, boost included.{note} Only the plan's base value is checked.",
            Fix("max-state-capped", "Full processor state back", reboot: false,
                [.. capped.Select(c => ProcessorFix(scheme, c.Setting, Label(c.Class), c.Ac, c.Dc, Capped, 100))]),
            null, docs);
    }

    // Learn gives MaxFrequency a range of 100-64000 MHz and says nothing of 0, which High performance and Balanced ship. A
    // cap above the CPU's boost clock changes nothing, and Zeroframe can't read that clock, so the user decides.
    private IEnumerable<ScanFinding> MaxFrequencyCapped()
    {
        var (scheme, classes) = ActiveClassSettings(PowerSettings.MaxFrequencies);
        static bool Set(uint v) => v != 0;
        var capped = classes.Where(c => c.Has(Set)).ToList();
        if (capped.Count == 0)
            yield break;
        var commands = capped
            .SelectMany(c => new[] { ("/setacvalueindex", c.Ac), ("/setdcvalueindex", c.Dc) }
                .Where(v => v.Item2 is { } x && Set(x))
                .Select(v => $"powercfg {v.Item1} SCHEME_CURRENT SUB_PROCESSOR {ClassAlias("PROCFREQMAX", c.Class)} 0"))
            .Append("powercfg /setactive SCHEME_CURRENT");
        var (note, docs) = Classes(capped, MaxFrequencyDoc);
        yield return new ScanFinding(
            "max-frequency-capped", "Processor frequency capped", Severity.Harmful,
            $"{string.Join(", ", capped.Select(c => Flagged(ClassLabel("Maximum processor frequency", "MHz", c.Class), c.Ac, c.Dc, Set)))} in the active power plan ({scheme})",
            "0, as High performance and Balanced ship (Learn doesn't say what 0 means)",
            $"A cap in MHz on the cores. It slows the CPU only when it is below the CPU's boost clock, which Windows doesn't report, so Zeroframe leaves it to you.{note} Only the plan's base value is checked.",
            null,
            "If the cap is below your CPU's boost clock, remove it: run each in an administrator terminal:"
                + string.Concat(commands.Select(c => "\n  " + c)),
            docs);
    }

    private IEnumerable<ScanFinding> Ipv6()
    {
        // Bit 0x10 turns IPv6 off on every non-tunnel adapter (0xFF sets it too). Tunnel-only bits are a
        // supported setup and 0x20 only prefers IPv4, so neither is flagged on its own.
        if (Dword(Tcpip6, "DisabledComponents") is not { } value || (value & 0x10) == 0)
            yield break;
        var preferIpv4 = (value & 0x20) != 0;
        yield return new ScanFinding(
            "ipv6-disabled", "IPv6 turned off", Severity.Harmful,
            $"DisabledComponents = 0x{value:X}", preferIpv4 ? "0x20 (prefer IPv4)" : "Not set",
            "Microsoft advises against disabling IPv6 because parts of Windows rely on it. To favour IPv4, 0x20 (prefer IPv4) is the supported setting.",
            Fix("ipv6-disabled", "IPv6 back on", reboot: true,
                preferIpv4 ? SetDword(Tcpip6, "DisabledComponents", 0x20) : DeleteValue(Tcpip6, "DisabledComponents")),
            null, [Ipv6Doc]);
    }

    private IEnumerable<ScanFinding> Offloads()
    {
        var off = OffloadKeywords
            .SelectMany(platform.NetAdapters.Get)
            .Where(p => p.Value == "0" && p.Default is { } d && d != "0")
            .ToList();
        if (off.Count == 0)
            yield break;
        // One op per adapter: drivers have their own defaults, and adapters that weren't flagged stay as they are.
        var ops = off
            .Select(p => (Operation)new NetAdapterPropertyOp { Adapter = p.Adapter, Keyword = p.Keyword, Value = p.Default! })
            .ToArray();
        yield return new ScanFinding(
            "offloads-off", "Network card offloads turned off", Severity.Harmful,
            string.Join(", ", off.Select(p => $"{p.Adapter}: {p.Keyword} = 0")), "Driver defaults",
            "Moves checksum, segmentation and receive work from the network card onto the CPU; with RSS off, onto a single core.",
            Fix("offloads-off", "Network card offloads back to driver defaults", reboot: false, ops),
            null, [OffloadDoc]);
    }

    private IEnumerable<ScanFinding> SpeedDuplex()
    {
        // 0 is Auto Negotiation, the default in Microsoft's enumeration keyword table. Zeroframe never forces a speed;
        // putting auto-negotiation back is the opposite. A driver that doesn't offer 0 has nothing to go back to.
        var forced = platform.NetAdapters.Get("*SpeedDuplex")
            .Where(p => p.Value is not (null or "0") && (p.ValidValues.Count == 0 || p.ValidValues.Contains("0")))
            .ToList();
        if (forced.Count == 0)
            yield break;
        var ops = forced
            .Select(p => (Operation)new NetAdapterPropertyOp { Adapter = p.Adapter, Keyword = p.Keyword, Value = "0" })
            .ToArray();
        yield return new ScanFinding(
            "speed-duplex-forced", "Network card speed forced", Severity.Harmful,
            string.Join(", ", forced.Select(p => $"{p.Adapter}: {p.Keyword} = {p.Value}")), "Auto Negotiation",
            "A forced speed turns off auto-negotiation, so a router port left on auto can't detect the duplex: one end runs half duplex and the link loses packets.",
            Fix("speed-duplex-forced", "Speed & Duplex back to Auto Negotiation", reboot: false, ops),
            null, [OffloadDoc, DuplexDoc]);
    }

    private IEnumerable<ScanFinding> AutoTuning()
    {
        var disabled = sources.TcpAutoTuning()
            .Where(t => t.Value.Equals("Disabled", StringComparison.OrdinalIgnoreCase))
            .Select(t => t.Key)
            .ToList();
        if (disabled.Count == 0)
            yield break;
        yield return new ScanFinding(
            "autotuning-off", "TCP auto-tuning off", Severity.Harmful,
            $"Receive window auto-tuning disabled ({string.Join(", ", disabled)})", "Normal",
            "Stops the TCP receive window from growing, which caps download speed on fast or distant connections.",
            null,
            "In an admin terminal: netsh interface tcp set global autotuninglevel=normal",
            [TcpDoc]);
    }

    private IEnumerable<ScanFinding> ExploitProtection()
    {
        // NOTSET is Windows' default; only an explicit OFF is a weakened setting. Mandatory ASLR
        // (ForceRelocateImages) is off by default, so it isn't checked.
        var names = new Dictionary<string, string>
        {
            ["Cfg.Enable"] = "Control flow guard (CFG)",
            ["Dep.Enable"] = "Data Execution Prevention (DEP)",
            ["Aslr.BottomUp"] = "Bottom-up ASLR",
            ["Aslr.HighEntropy"] = "High-entropy ASLR",
            ["Sehop.Enable"] = "Validate exception chains (SEHOP)",
            ["Heap.TerminateOnError"] = "Validate heap integrity",
        };
        var mitigations = sources.SystemMitigations();
        var off = names.Where(n => mitigations.TryGetValue(n.Key, out var v) && v.Equals("OFF", StringComparison.OrdinalIgnoreCase))
            .Select(n => n.Value)
            .ToList();
        if (off.Count == 0)
            yield break;
        // Riot's VAN 9002: "This build of Vanguard requires Control Flow Guard (CFG) to be enabled in system exploit
        // protection settings". Its fix sets the other system settings back to Use default too.
        var cfgOff = off.Contains(names["Cfg.Enable"]);
        yield return new ScanFinding(
            "exploit-protection-off", "Exploit protection weakened", cfgOff ? Severity.VanguardRisk : Severity.Harmful,
            $"Turned off system-wide: {string.Join(", ", off)}", "Use default",
            cfgOff
                ? "These protections stop memory-corruption exploits in every app, and Vanguard won't run with Control Flow Guard off (error VAN 9002)."
                : "These protections stop memory-corruption exploits in every app. Riot's fix for Vanguard error VAN 9002 sets them back to Use default too.",
            null,
            "Windows Security > App & browser control > Exploit protection settings > System settings: set each listed item to \"Use default\".\n"
                + "Under Program settings, remove any entry for Riot Vanguard or a Riot game, then restart.",
            [ExploitDoc, Van9002]);
    }

    private IEnumerable<ScanFinding> SecureBoot()
    {
        if (Dword(SecureBootState, "UEFISecureBootEnabled") is not 0)
            yield break;
        yield return new ScanFinding(
            "secure-boot-off", "Secure Boot off", Severity.VanguardRisk,
            "UEFISecureBootEnabled = 0", "On",
            "Vanguard requires Secure Boot (error VAN 9003).",
            null,
            "Turn on Secure Boot in the BIOS. It usually needs CSM (legacy boot support) turned off first.",
            [Van9003]);
    }

    private IEnumerable<ScanFinding> MemoryIntegrity()
    {
        // Windows starts Memory integrity only at a full boot, which a restart always is (a Fast startup shutdown hibernates
        // the kernel instead). So it isn't running until Windows restarts after the setting was written, by Zeroframe or by
        // Windows Security; only after that restart does "not running" mean it failed to start.
        if (Dword(Hvci, "Enabled") is not 1 || sources.MemoryIntegrityRunning() is not false)
            yield break;
        // The key's write time moves with any of its values. Windows writes its boot-time status to Scenarios\KeyGuard\Status
        // (seen on build 26300), not here. No slack: a restart takes far longer than either clock's error.
        if (sources.KeyWritten(Hvci) is not { } written || written >= sources.LastBoot())
            yield break;
        yield return new ScanFinding(
            "memory-integrity-not-running", "Memory integrity didn't start", Severity.VanguardRisk,
            "Turned on, not running after a restart", "Running",
            "Windows didn't start it at the last restart: an incompatible driver, or CPU virtualization off in the BIOS, stops it. Vanguard can require it before VALORANT launches (VAN: RESTRICTION).",
            null,
            "Open Windows Security > Device security > Core isolation details. It names any incompatible driver.\n"
                + "Get an updated driver from the device's maker, or remove the device or app that uses it, then restart.\n"
                + "If it names none, check that CPU virtualization (SVM Mode on AMD, VT-x on Intel) is on in the BIOS.\n"
                + "Can't fix it? Undo \"Memory integrity on\" in History, which also leaves it out of setup.\n"
                + "In a terminal: zeroframe revert --all --tweak security.memory-integrity, then zeroframe select --exclude security.memory-integrity",
            [MemoryIntegrityDoc, CoreIsolationDoc, VanRestriction]);
    }

    /// <summary>
    /// The loaded drivers Riot lists as not meeting Vanguard's requirements (<see cref="DriverProblem.BlocksVanguard"/>):
    /// game policy, kept in core.
    /// </summary>
    private IEnumerable<ScanFinding> VanguardDrivers()
    {
        // Only loaded ones: an installed driver Windows doesn't load (no matching hardware) can't trip Vanguard.
        var found = Known(DriverProblem.BlocksVanguard).Where(x => x.Driver.Running).ToList();
        if (found.Count == 0)
            yield break;
        yield return new ScanFinding(
            "vanguard-oem-driver", "Driver Vanguard won't run with", Severity.VanguardRisk,
            string.Join(", ", found.Select(x => $"{Path.GetFileName(x.Driver.File)} ({x.Known.What})")), "Microsoft's or a newer vendor driver",
            "Riot lists these drivers as not meeting Vanguard's security requirements, so VALORANT stops with VAN: Incompatible OEM driver.",
            null,
            string.Join("\n", found.Select(x => $"{Path.GetFileName(x.Driver.File)}: {x.Known.FixFor(x.Driver)}")),
            [.. found.SelectMany(x => x.Known.Sources).Distinct()]);
    }

    private IEnumerable<ScanFinding> VulnerableDrivers()
    {
        // Loaded or not: any admin program can start an installed driver, and malware looks for exactly these.
        var found = Known(DriverProblem.Vulnerable).Where(x => x.Driver.FileExists).ToList();
        if (found.Count == 0)
            yield break;
        yield return new ScanFinding(
            "vulnerable-driver", "Driver with a known security hole", Severity.Harmful,
            string.Join(", ", found.Select(x => $"{Path.GetFileName(x.Driver.File)} ({(x.Driver.Running ? "running" : "installed")})")), "Not installed",
            string.Join(" ", found.Select(x => x.Known.Issue).Distinct()),
            null,
            string.Join("\n", found.Select(x => $"{Path.GetFileName(x.Driver.File)}: {x.Known.FixFor(x.Driver)}")),
            [.. found.SelectMany(x => x.Known.Sources).Distinct()]);
    }

    private IEnumerable<ScanFinding> RefreshRate()
    {
        // More than 1 Hz below the top rate, so 239.76 Hz on a 240 Hz screen (the 1000/1001 timing many monitors also offer) isn't flagged.
        var slow = sources.Displays().Where(d => !d.Virtual && d.RefreshHz < d.MaxRefreshHz - 1).ToList();
        if (slow.Count == 0)
            yield break;
        yield return new ScanFinding(
            "refresh-below-max", "Monitor below its top refresh rate", Severity.Harmful,
            string.Join(", ", slow.Select(d => $"{d.Name} at {d.RefreshHz.ToString("0.##", CultureInfo.InvariantCulture)} Hz")),
            string.Join(", ", slow.Select(d => $"{d.MaxRefreshHz} Hz")),
            "Every frame waits for the screen: at 60 Hz a new image appears every 16.7 ms, at 240 Hz every 4.2 ms.",
            // The graphics.highest-refresh-rate tweak's change, waiting for every game module's processes the same way. It is
            // saved to the user's profile, so it runs in the user's session.
            Fix("refresh-below-max", "Every monitor at its top refresh rate", reboot: false, new DisplayRefreshOp { RequiresClosed = [.. GameModules.Processes] })
                with { Scope = TweakScope.User, Description = "Sets the top rate on offer" },
            null, [RefreshDoc]);
    }

    /// <summary>
    /// The driver profiles that the supported games use and that hold a shader cache value that NVIDIA's text ties to stutter
    /// (<see cref="NvidiaAudit.Problems"/>): one finding for each profile, with all its problems. Only a scan that its caller
    /// applies as printed has a fix, for Shader Cache Off alone (<see cref="CacheFix"/>); the other problems get steps.
    /// </summary>
    private IEnumerable<ScanFinding> NvidiaProfiles(bool withFixes)
    {
        if (!platform.Nvidia.IsAvailable())
            yield break;
        foreach (var profile in NvidiaAudit.Problems(NvidiaAudit.Read(platform.Nvidia, customized: false)))
        {
            var (fix, noFix) = withFixes ? CacheFix(profile) : default;
            // The fix sets Shader Cache back to On; the steps for a size limit stay.
            List<string> steps = [.. profile.Problems.Where(v => fix is null || v.Fault != NvidiaCacheFault.Off).Select(v => CacheStep(profile, v))];
            IEnumerable<string?> explanation = [.. profile.Problems.Select(v => v.Why).Distinct(), profile.Statement, noFix];
            yield return new ScanFinding(
                profile.FindingId, CacheTitle(profile), Severity.Harmful,
                $"{CacheProfile(profile)}: {string.Join(", ", profile.Problems.Select(v => $"{v.Setting} = {v.ValueText}"))}",
                string.Join(", ", profile.Problems.Select(CacheExpected)),
                string.Join(" ", explanation.OfType<string>()),
                fix,
                steps.Count == 0 ? null : string.Join("\n", steps),
                [NvidiaAudit.ControlPanelHelp]);
        }
    }

    /// <summary>
    /// The fix for Shader Cache Off in the profile of one game: On, the driver default. Only for a profile that the driver
    /// certifies for that game alone (<see cref="INvidiaProfiles.ReadApp"/>) and that holds the user value Off itself while
    /// the driver default is On; the operation holds that profile and that value, so it changes nothing that the scan did not
    /// see. No fix for every other profile. When the read that certifies the profile fails, there is no fix either, and
    /// <c>NoFix</c> is the sentence of the explanation that says why: the findings of the snapshot and their steps stay.
    /// </summary>
    private (Tweak? Fix, string? NoFix) CacheFix(NvidiaCacheProfile profile)
    {
        var on = new NvidiaTypedValue.Dword(CacheOn.Value);
        if (profile is not { Role: NvidiaProfileRole.Game, Games: [var game] }
            || !profile.Problems.Any(v => v.Fault == NvidiaCacheFault.Off && v.Default == on))
            return default;
        NvidiaAppSetting certified;
        try
        {
            certified = platform.Nvidia.ReadApp(game.Program, ShaderCache.Id);
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            // Any failure, as Run treats a rule: the profile is shared with another program or another check of the driver
            // failed (NvidiaProfileRefusedException), the driver asks for admin rights (UnauthorizedAccessException), or the
            // driver did not answer this second read. The reason can name a profile of the driver, so a control character in
            // it shows as its code.
            var reason = NvidiaAudit.Printable(error.Message);
            return (null, $"Zeroframe could not check the profile for an automatic fix: {(reason.EndsWith('.') ? reason : reason + ".")}");
        }
        if (certified.Target.Profile != profile.Profile || certified.UserValue != CacheOff.Value)
            return default;
        var op = new NvidiaSettingOp
        {
            App = game.Program, Setting = ShaderCache.Name, Value = CacheOn.Name,
            Replaces = new NvidiaReplacedValue(certified.Target, CacheOff.Name),
        };
        var fix = Fix(profile.FindingId, $"Shader Cache back to On for {game.Name}", reboot: false, op)
            with { Description = "Sets Shader Cache to On, the NVIDIA default" };
        return (fix, null);
    }

    private static string CacheTitle(NvidiaCacheProfile profile)
    {
        var what = profile.Problems.Any(v => v.Fault == NvidiaCacheFault.Off) ? "NVIDIA shader cache off"
            : profile.Problems.Any(v => v.Fault == NvidiaCacheFault.NoSize) ? "NVIDIA shader cache size 0"
            : "NVIDIA shader cache limit below the default";
        return profile.Role switch
        {
            NvidiaProfileRole.Global => what + " in the global profile",
            NvidiaProfileRole.Base => what + " in the base profile",
            _ => $"{what} for {string.Join(", ", profile.Games.Select(g => g.Name))}",
        };
    }

    /// <summary>
    /// The profile as the checklist names it, e.g. Profile "Valorant" of VALORANT. The name comes from the driver, so a control
    /// character in it shows as its code (<see cref="NvidiaAudit.Printable"/>).
    /// </summary>
    private static string CacheProfile(NvidiaCacheProfile profile)
    {
        var name = NvidiaAudit.Printable(profile.Profile);
        return profile.Role switch
        {
            NvidiaProfileRole.Global => $"Global profile \"{name}\"",
            NvidiaProfileRole.Base => $"Base profile \"{name}\" under the global preset",
            _ => $"Profile \"{name}\" of {string.Join(", ", profile.Games.Select(g => g.Name))}",
        };
    }

    /// <summary>
    /// The smallest value that passes the check: Shader Cache On for Off; for a size of 0 or a size below the default, at
    /// least the driver default when the default is positive, because a size above 0 but below it is a problem too, and
    /// otherwise a size limit above 0. A default of 0 is no size to expect, because a size of 0 is the problem.
    /// </summary>
    private static string CacheExpected(NvidiaCacheValue value) => value switch
    {
        { Fault: NvidiaCacheFault.Off } => $"{value.Setting} = {CacheOn.Label}",
        { Default: NvidiaTypedValue.Dword { Value: > 0 } } => $"{value.Setting} of at least {value.DefaultText} (the driver default)",
        _ => $"{value.Setting} above 0",
    };

    /// <summary>The steps by hand for one problem, on one line. They change only the value of that problem.</summary>
    private static string CacheStep(NvidiaCacheProfile profile, NvidiaCacheValue value)
    {
        var found = $"{value.Setting} = {value.ValueText} in the profile \"{NvidiaAudit.Printable(profile.Profile)}\": ";
        // As the steps of the checklist row: the NVIDIA Control Panel sets the size limit (Shader Cache Size) of the selected
        // global profile and of a program profile. NVIDIA Profile Inspector sets Shader Cache, the size limit of the base
        // profile under a preset, and the size limit of a game when the Control Panel does not show it: the Control Panel help
        // says that the features that appear depend on the graphics card and the application.
        if (value.Fault == NvidiaCacheFault.Off)
            return found + $"in NVIDIA Profile Inspector, open that profile and set {value.Setting} to {CacheOn.Label}.";
        var games = string.Join(" or ", profile.Games.Select(g => g.Name));
        return found + profile.Role switch
        {
            NvidiaProfileRole.Global => $"in the NVIDIA Control Panel, open Manage 3D settings > Global Settings and set Shader Cache Size to {CacheLimit}.",
            NvidiaProfileRole.Base => $"in NVIDIA Profile Inspector, open that profile and set {value.Setting} to {CacheLimit}.",
            _ => $"in the NVIDIA Control Panel, open Manage 3D settings > Program Settings, select {games}, and set Shader Cache Size to "
                + $"{CacheLimit}. If the Control Panel does not show Shader Cache Size for {games}, open that profile in NVIDIA Profile "
                + $"Inspector and set {value.Setting} to that limit.",
        };
    }

    private IEnumerable<(DriverInfo Driver, KnownDriver Known)> Known(DriverProblem problem) =>
        (_drivers ??= sources.Drivers())
            .Select(d => (Driver: d, Known: KnownDrivers.Find(d)))
            .Where(x => x.Known?.Problem == problem)
            .Select(x => (x.Driver, x.Known!));

    private IEnumerable<ScanFinding> BootTimers()
    {
        var boot = Boot();
        var set = new List<(string Name, string Text)>();
        if (Flag(boot, UsePlatformClock))
            set.Add(("useplatformclock", "useplatformclock = Yes"));
        if (Flag(boot, UsePlatformTick))
            set.Add(("useplatformtick", "useplatformtick = Yes"));
        if (Flag(boot, DisableDynamicTick))
            set.Add(("disabledynamictick", "disabledynamictick = Yes"));
        if (Number(boot, TscSyncPolicy) is { } policy and not 0)
            set.Add(("tscsyncpolicy", $"tscsyncpolicy = {(policy == 1 ? "Legacy" : "Enhanced")}"));
        if (set.Count > 0)
        {
            yield return new ScanFinding(
                "boot-debug-timers", "Debug timer options in boot config", Severity.Harmful,
                string.Join(", ", set.Select(s => s.Text)), "Not set",
                "Microsoft documents these boot options for debugging only; Windows picks the best timer source by itself.",
                null,
                "In an admin terminal, run each, then restart:" + string.Concat(set.Select(s => $"\n  bcdedit /deletevalue {{current}} {s.Name}")),
                [BcdDoc]);
        }

        // Turning the hypervisor off is a legitimate choice (some third-party hypervisors need it); it only
        // hurts when virtualization-based security or Memory Integrity is set to run.
        if (Number(boot, HypervisorLaunchType) is 0
            && (Dword(DeviceGuard, "EnableVirtualizationBasedSecurity") is 1 || Dword(Hvci, "Enabled") is 1))
        {
            yield return new ScanFinding(
                "hypervisor-off", "Hypervisor turned off at boot", Severity.Harmful,
                "hypervisorlaunchtype = Off while Memory Integrity or VBS is turned on", "Auto",
                "Memory Integrity and virtualization-based security are switched on but can't run without the hypervisor, so they are silently off.",
                null,
                "In an admin terminal: bcdedit /set {current} hypervisorlaunchtype auto, then restart.",
                [BcdDoc]);
        }
    }

    private IEnumerable<ScanFinding> BootSigning()
    {
        var boot = Boot();
        var commands = new List<string>();
        var current = new List<string>();
        if (Flag(boot, TestSigning))
        {
            current.Add("testsigning = Yes");
            commands.Add("bcdedit /set {current} testsigning off");
        }
        if (Flag(boot, NoIntegrityChecks))
        {
            current.Add("nointegritychecks = Yes");
            commands.Add("bcdedit /deletevalue {current} nointegritychecks");
        }
        if (current.Count == 0)
            yield break;
        yield return new ScanFinding(
            "unsigned-drivers-allowed", "Driver signature checks off", Severity.VanguardRisk,
            string.Join(", ", current), "Off",
            "Lets kernel drivers load without a valid signature.",
            null,
            "BitLocker checks these boot settings, so suspend BitLocker first if it's on (Manage BitLocker > Suspend protection). Then in an admin terminal, run each and restart:"
                + string.Concat(commands.Select(c => "\n  " + c)),
            [BcdDoc, BitLockerBcdDoc]);
    }

    private IEnumerable<ScanFinding> Tpm()
    {
        var tpm = sources.Tpm();
        string? problem = tpm switch
        {
            null => "No TPM found",
            { Enabled: false } or { Activated: false } => "TPM is turned off",
            _ when !tpm.SpecVersion.TrimStart().StartsWith("2.", StringComparison.Ordinal) => $"TPM version {tpm.SpecVersion.Split(',')[0].Trim()}",
            _ => null,
        };
        if (problem is null)
            yield break;
        yield return new ScanFinding(
            "tpm-missing", "No usable TPM 2.0", Severity.VanguardRisk,
            problem, "TPM 2.0, enabled",
            "Vanguard requires TPM 2.0 (error VAN 9001).",
            null,
            "Turn on the firmware TPM in the BIOS: fTPM on AMD boards, PTT on Intel boards.",
            [Van9001]);
    }

    private IReadOnlyList<BootElement> Boot() =>
        _boot ??= sources.BootElements([UsePlatformClock, UsePlatformTick, DisableDynamicTick, TscSyncPolicy, HypervisorLaunchType, NoIntegrityChecks, TestSigning]);

    private static bool Flag(IReadOnlyList<BootElement> boot, uint type) => boot.Any(e => e.Type == type && e.Boolean == true);

    private static ulong? Number(IReadOnlyList<BootElement> boot, uint type) => boot.FirstOrDefault(e => e.Type == type)?.Integer;

    private uint? Dword(string path, string name) => platform.Registry.Get(RegHive.HKLM, path, name)?.ToNative() switch
    {
        uint value => value,
        string text when uint.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var parsed) => parsed,
        _ => null,
    };

    private static RegistryOp SetDword(string path, string name, uint value) =>
        new() { Hive = RegHive.HKLM, Path = path, Name = name, Value = JsonSerializer.SerializeToElement(value) };

    private static RegistryOp DeleteValue(string path, string name) =>
        new() { Hive = RegHive.HKLM, Path = path, Name = name, Delete = true };

    private static Tweak Fix(string id, string title, bool reboot, params Operation[] operations) => new()
    {
        Id = FixPrefix + id,
        Category = "scan",
        Title = title,
        Description = "Restores the Windows default",
        Evidence = Evidence.Recommended,
        Tier = Tier.Safe,
        Profiles = [],
        RequiresReboot = reboot,
        EvidenceNote = "Undoes a setting the scanner found.",
        UndoNote = "Puts back the value that was there before.",
        Operations = operations,
    };
}
