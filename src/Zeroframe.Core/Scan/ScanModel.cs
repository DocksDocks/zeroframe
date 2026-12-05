using Zeroframe.Core.Model;

namespace Zeroframe.Core.Scan;

/// <summary>How bad a finding is: it hurts, it can stop VALORANT's anti-cheat, or it simply does nothing.</summary>
public enum Severity { Harmful, VanguardRisk, Placebo }

/// <summary>
/// A known-bad or pointless setting found on the machine.
/// </summary>
/// <param name="Id">Stable rule id, e.g. "network-throttling".</param>
/// <param name="Current">What the machine has now, e.g. "NetworkThrottlingIndex = 0xFFFFFFFF".</param>
/// <param name="Expected">The Windows default it should go back to.</param>
/// <param name="Fix">An undoable tweak that restores the default; null when only the user can fix it.</param>
/// <param name="Instructions">What to do by hand when there is no automatic fix.</param>
public sealed record ScanFinding(
    string Id,
    string Title,
    Severity Severity,
    string Current,
    string Expected,
    string Explanation,
    Tweak? Fix,
    string? Instructions,
    Source[] Sources);

/// <param name="Skipped">Checks that couldn't run, with the reason (usually "needs admin").</param>
public sealed record ScanResult(IReadOnlyList<ScanFinding> Findings, IReadOnlyList<string> Skipped)
{
    /// <summary>The fix tweaks of the findings Zeroframe can fix itself, which setup applies; the others are the user's.</summary>
    public IReadOnlyList<Tweak> Fixes => Findings.Select(f => f.Fix).OfType<Tweak>().ToList();
}

/// <summary>A boot configuration element set on the running OS's boot entry.</summary>
public sealed record BootElement(uint Type, bool? Boolean, ulong? Integer);

/// <param name="SpecVersion">TCG spec version as Win32_Tpm reports it, e.g. "2.0, 0, 1.59".</param>
public sealed record TpmInfo(string SpecVersion, bool Enabled, bool Activated);

/// <param name="Inf">An INF the service's Owners value names: the published name ("oem12.inf", or an inbox one such as
/// "usbport.inf") or a driver store folder ("x.inf_amd64_0123456789abcdef"), without the "!" Windows sometimes adds.</param>
/// <param name="Installed">The INF or driver store folder is still on the PC.</param>
public sealed record DriverOwner(string Inf, bool Installed);

/// <summary>A kernel driver's service entry.</summary>
/// <param name="Name">Service name, e.g. "nvlddmkm".</param>
/// <param name="File">Full path of the .sys file the service loads.</param>
/// <param name="Company">CompanyName from the file's version resource; null when the file has none.</param>
/// <param name="Version">File version, e.g. "1.2.0.1".</param>
/// <param name="Start">How the service starts: Boot, System, Automatic, Manual or Disabled.</param>
/// <param name="Owners">The INF packages that installed it; empty when a program installed the service itself.</param>
public sealed record DriverInfo(
    string Name,
    string DisplayName,
    string File,
    bool FileExists,
    string? Company,
    string? Version,
    bool Running,
    string Start,
    IReadOnlyList<DriverOwner> Owners);

/// <summary>An installed service that is not a driver, as the service manager lists it for this account.</summary>
/// <param name="Name">The service name, e.g. "NVDisplay.ContainerLocalSystem".</param>
/// <param name="DisplayName">The name that Services shows, e.g. "NVIDIA Display Container LS".</param>
/// <param name="Start">The start type in the registry key of the service; null when that read fails.</param>
public sealed record ServiceInfo(string Name, string DisplayName, ServiceStart? Start);

/// <summary>A filter driver stacked on a device, or on every device of a class.</summary>
/// <param name="Device">Device name, e.g. "Contoso Receiver (USB\VID_FFF0&amp;PID_0001)", or "every mouse" for a class filter.</param>
/// <param name="Service">The filter's driver service name.</param>
/// <param name="Upper">Upper filter (above the device's driver) rather than lower.</param>
public sealed record DeviceFilter(string Device, string Service, bool Upper);

/// <summary>An installed network filter, protocol or client, e.g. "ms_tcpip".</summary>
/// <param name="Inf">The INF that installed it; "oemNN.inf" for anything from outside Windows.</param>
public sealed record NetworkComponent(string Id, string? Inf, string? Service);

/// <summary>A filter, protocol, client or service bound to a network adapter, as Get-NetAdapterBinding -AllBindings lists it.</summary>
/// <param name="ComponentId">The component's ID, e.g. "ms_pacer".</param>
/// <param name="Kind">ComponentClassName: Filter, Transport (a protocol), Client or Service.</param>
/// <param name="Enabled">Ticked in the adapter's properties (hidden bindings have no box, but can still be off).</param>
public sealed record NetworkBinding(string ComponentId, string DisplayName, string Kind, bool Enabled);

/// <summary>A network adapter and everything bound to it.</summary>
/// <param name="Name">The adapter's name in Windows, e.g. "Ethernet".</param>
/// <param name="Description">Its interface description, e.g. "Realtek Gaming GbE Family Controller".</param>
public sealed record AdapterBindings(string Name, string Description, IReadOnlyList<NetworkBinding> Bindings);

/// <summary>A monitor on the desktop.</summary>
/// <param name="Name">The monitor's own name from its EDID, e.g. "Contoso 27Q".</param>
/// <param name="Device">Windows' name for the screen, e.g. \\.\DISPLAY1.</param>
/// <param name="Connection">DisplayPort, HDMI, DVI, Internal, Virtual...</param>
/// <param name="RefreshHz">The exact rate it runs at, e.g. 239.757.</param>
/// <param name="MaxRefreshHz">The highest rate Windows offers at this resolution.</param>
/// <param name="NativeWidth">The width of the monitor's preferred mode, i.e. the panel's native resolution, turned like the desktop; 0 when unknown.</param>
/// <param name="NativeHeight">The height of that mode; 0 when unknown.</param>
/// <param name="Primary">The main display: its desktop starts at (0, 0).</param>
public sealed record DisplayInfo(string Name, string Device, string Connection, int Width, int Height, double RefreshHz, int MaxRefreshHz, int NativeWidth = 0, int NativeHeight = 0, bool Primary = false)
{
    /// <summary>Indirect or software displays (Parsec, Miracast, USB adapters) aren't where games are played.</summary>
    public bool Virtual => IsVirtual(Connection);

    public static bool IsVirtual(string connection) => connection is "Virtual" or "Indirect" or "Miracast";
}

/// <summary>Read-only sources only the scanner needs. Everything else comes from <see cref="Platform.PlatformContext"/>.</summary>
public interface IScanSources
{
    /// <summary>System-wide exploit protection: "Cfg.Enable" and the like → ON, OFF or NOTSET (Windows default).</summary>
    IReadOnlyDictionary<string, string> SystemMitigations();

    /// <summary>TCP setting template → AutoTuningLevelLocal (Normal, Disabled, ...).</summary>
    IReadOnlyDictionary<string, string> TcpAutoTuning();

    /// <summary>Which of <paramref name="types"/> are set on the running OS's boot entry. Needs admin.</summary>
    IReadOnlyList<BootElement> BootElements(IReadOnlyCollection<uint> types);

    /// <summary>The TPM, or null when the PC has none. Needs admin.</summary>
    TpmInfo? Tpm();

    /// <summary>Every kernel driver service, loaded or not.</summary>
    IReadOnlyList<DriverInfo> Drivers();

    /// <summary>
    /// The installed services that are not drivers, each with its display name and start type. The service manager does
    /// not list a service that this account cannot query.
    /// </summary>
    IReadOnlyList<ServiceInfo> Services();

    /// <summary>Which of these files carry Windows' own signature. Slow (about 150 ms a file), so callers pass only the files they can't place otherwise.</summary>
    IReadOnlySet<string> WindowsSigned(IReadOnlyCollection<string> files);

    /// <summary>Filters on mouse, keyboard, HID and USB devices, class-wide and per device, under every enumerator.</summary>
    IReadOnlyList<DeviceFilter> InputFilters();

    /// <summary>Installed network filters, protocols and clients.</summary>
    IReadOnlyList<NetworkComponent> NetworkComponents();

    /// <summary>The adapter Windows sends internet traffic through (its best route to a public address), with every binding, hidden ones too; null when nothing routes there or Windows lists no adapter for that route.</summary>
    AdapterBindings? InternetAdapterBindings();

    /// <summary>Monitors on the desktop.</summary>
    IReadOnlyList<DisplayInfo> Displays();

    /// <summary>Whether Memory integrity runs now: Win32_DeviceGuard's SecurityServicesRunning holds 2. Null when Windows doesn't say.</summary>
    bool? MemoryIntegrityRunning();

    /// <summary>When Windows last started from a full boot (Win32_OperatingSystem.LastBootUpTime).</summary>
    DateTimeOffset LastBoot();

    /// <summary>When an HKLM key or one of its values was last written; null when the key is missing.</summary>
    DateTimeOffset? KeyWritten(string path);
}
