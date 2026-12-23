using System.Security;
using System.Security.Principal;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

public static class WindowsPlatform
{
    // SMBIOS chassis types: portable, laptop, notebook, hand held, sub notebook, tablet, convertible, detachable.
    private static readonly ushort[] PortableChassis = [8, 9, 10, 11, 14, 30, 31, 32];

    public static bool IsElevated()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator);
    }

    public static PlatformContext Create() => Create(null);

    /// <summary>
    /// New components throughout: the app and adapter lists are cached per instance, so a long-running caller takes a
    /// context per unit of work to see changes made outside Zeroframe. Only the Windows Update agent is the process's one.
    /// </summary>
    /// <param name="facts">
    /// Facts detected earlier, which skips the WMI queries; detected again when null. G-SYNC is read again either way: the
    /// user switches it in the NVIDIA app while Zeroframe runs.
    /// </param>
    /// <param name="appxTiming">Optional diagnostic sink for the combined cold Appx inventory read.</param>
    public static PlatformContext Create(IReadOnlySet<string>? facts, Action<string>? appxTiming = null) =>
        Create(facts, GsyncOnGameScreen, appxTiming);

    /// <param name="gsyncOnGameScreen">Reads whether G-SYNC is on now, null when the driver can't say; tests pass their own.</param>
    internal static PlatformContext Create(IReadOnlySet<string>? facts, Func<bool?> gsyncOnGameScreen, Action<string>? appxTiming = null)
    {
        var elevated = IsElevated();
        var registry = new WindowsRegistry();
        return new PlatformContext(
            elevated,
            WithGsync(facts ?? DetectFacts(registry), gsyncOnGameScreen),
            registry,
            new WindowsServices(registry),
            new WindowsScheduledTasks(),
            new WindowsAppx(elevated, appxTiming),
            new WindowsOptionalFeatures(),
            new WindowsPower(registry),
            new WindowsNetAdapters(),
            new WindowsDevicePower(),
            new WindowsRestorePoints(registry),
            new WindowsPointer(),
            new WindowsQosPolicies(),
            new WindowsMemoryAgent(),
            new FileIniFiles(),
            new WindowsProcesses(),
            new WindowsNvidiaProfiles(),
            new WindowsPciDevices(),
            new WindowsDisplayModes(),
            new WindowsFirewallRules(),
            new WindowsDefenderExclusions(elevated),
            new WindowsOneDriveSetup(registry),
            new WindowsShell(),
            new WindowsDeviceDrivers(),
            WindowsUpdateAgent.Shared,
            new WindowsDriverCatalog(),
            new WindowsManagement(),
            new WindowsDeviceControl(),
            new WindowsRegistryBackups());
    }

    /// <summary>What Zeroframe's service reads to run game sessions: process traces, this boot of Windows and the console's user.</summary>
    public static Sessions.SessionPlatform CreateSessionPlatform(IRegistry registry) =>
        new(new WindowsProcessEvents(), new WindowsBootInfo(registry), new WindowsConsoleUser());

    /// <summary>
    /// Detects hardware facts from PCI vendor IDs and WMI fields that aren't localized, and asks each game module whether its
    /// game is installed. G-SYNC, a setting rather than hardware, is added by <see cref="Create(IReadOnlySet{string})"/>.
    /// </summary>
    public static IReadOnlySet<string> DetectFacts(IRegistry registry)
    {
        var facts = new HashSet<string>(StringComparer.Ordinal);

        foreach (var id in Wmi.Query(@"root\cimv2", "SELECT PNPDeviceID FROM Win32_VideoController", static o => o["PNPDeviceID"] as string ?? ""))
        {
            if (id.Contains("VEN_10DE", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.GpuNvidia);
            if (id.Contains("VEN_1002", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.GpuAmd);
            if (id.Contains("VEN_8086", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.GpuIntel);
        }

        foreach (var manufacturer in Wmi.Query(@"root\cimv2", "SELECT Manufacturer FROM Win32_Processor", static o => o["Manufacturer"] as string ?? ""))
        {
            if (manufacturer.Contains("AMD", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.CpuAmd);
            if (manufacturer.Contains("Intel", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.CpuIntel);
        }

        foreach (var id in Wmi.Query(@"root\cimv2", "SELECT PNPDeviceID FROM Win32_NetworkAdapter WHERE PhysicalAdapter = TRUE", static o => o["PNPDeviceID"] as string ?? ""))
        {
            if (id.Contains("VEN_10EC", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.NicRealtek);
            if (id.Contains("VEN_8086", StringComparison.OrdinalIgnoreCase)) facts.Add(Facts.NicIntel);
        }

        // SMBIOS chassis type decides; Win32_Battery alone would count a desktop's USB UPS as a laptop battery.
        var chassis = Wmi.Query(@"root\cimv2", "SELECT ChassisTypes FROM Win32_SystemEnclosure", static e => e["ChassisTypes"] as ushort[] ?? [])
            .SelectMany(static c => c)
            .ToList();
        var laptop = chassis.Count > 0
            ? chassis.Any(type => PortableChassis.Contains(type))
            : Wmi.Query(@"root\cimv2", "SELECT Name FROM Win32_Battery", static _ => true).Count > 0;
        facts.Add(laptop ? Facts.Laptop : Facts.Desktop);

        var edition = registry.Get(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID")?.ToNative() as string ?? "";
        facts.Add(edition switch
        {
            _ when edition.StartsWith("Core", StringComparison.OrdinalIgnoreCase) => Facts.EditionHome,
            _ when edition.StartsWith("Professional", StringComparison.OrdinalIgnoreCase) => Facts.EditionPro,
            _ => Facts.EditionEnterprise,
        });

        facts.UnionWith(GameModules.InstalledFacts(registry));

        try
        {
            if (PrinterInstalled(registry))
                facts.Add(Facts.PrinterInstalled);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or SecurityException)
        {
            // Can't tell, so the spooler stays.
            facts.Add(Facts.PrinterInstalled);
        }

        return facts;
    }

    // Each printer is a subkey here. Microsoft's troubleshooting guide names the SYSTEM key; with the spooler disabled
    // only the SOFTWARE one exists, so both are read.
    private static readonly string[] PrinterKeys =
        [@"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Print\Printers", @"SYSTEM\CurrentControlSet\Control\Print\Printers"];

    // Ports that print nothing on paper: "portprompt:" asks for a file name (Add-Printer docs), and Microsoft calls NUL a
    // virtual port whose jobs go nowhere (Troubleshooting scenarios for printing).
    private static readonly string[] FilePorts = ["PORTPROMPT:", "NUL", "NUL:"];

    /// <summary>
    /// A printer other than Print to PDF and the XPS Document Writer is installed, or connected for the signed-in account
    /// (a subkey of HKCU\Printers\Connections each). A printer without a port, or on a port not listed here, counts.
    /// </summary>
    internal static bool PrinterInstalled(IRegistry registry) =>
        PrinterKeys.Any(root => registry.SubKeyNames(RegHive.HKLM, root).Any(printer =>
            registry.Get(RegHive.HKLM, $@"{root}\{printer}", "Port")?.ToNative() is not string port
            || !FilePorts.Contains(port.Trim(), StringComparer.OrdinalIgnoreCase)))
        || registry.SubKeyNames(RegHive.HKCU, @"Printers\Connections").Count > 0;

    /// <summary>
    /// The facts with <see cref="Facts.NvidiaGsync"/> and <see cref="Facts.NvidiaGsyncUnknown"/> as G-SYNC is now; the same
    /// set when they hold already.
    /// </summary>
    private static IReadOnlySet<string> WithGsync(IReadOnlySet<string> facts, Func<bool?> gsyncOnGameScreen)
    {
        var gsync = facts.Contains(Facts.GpuNvidia) ? gsyncOnGameScreen() : false;
        var now = new[] { (Fact: Facts.NvidiaGsync, Holds: gsync == true), (Fact: Facts.NvidiaGsyncUnknown, Holds: gsync is null) };
        if (now.All(f => f.Holds == facts.Contains(f.Fact)))
            return facts;
        var updated = new HashSet<string>(facts, StringComparer.Ordinal);
        foreach (var (fact, holds) in now)
        {
            if (holds)
                updated.Add(fact);
            else
                updated.Remove(fact);
        }
        return updated;
    }

    /// <summary>
    /// Setup checks the fastest nonvirtual display for requested and available G-SYNC. This does not identify the display a game uses.
    /// False when NVAPI can't map that screen to a display of its own, as when no NVIDIA GPU drives it; null when the driver
    /// can't say (no NVAPI, no VRR call before R525, no real screen, or a failed VRR call).
    /// </summary>
    private static bool? GsyncOnGameScreen()
    {
        try
        {
            if (WindowsDisplays.Read().Where(d => !d.Virtual).MaxBy(d => d.MaxRefreshHz) is not { } screen)
                return null;
            lock (NvApi.Gate)
            {
                if (NvApi.Load() is not { } api)
                    return null;
                if (api.DisplayId(screen.Device) is not { } id)
                    return false;
                return api.Vrr(id) is { } vrr ? vrr is { Requested: true, Possible: true } : null;
            }
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }
}
