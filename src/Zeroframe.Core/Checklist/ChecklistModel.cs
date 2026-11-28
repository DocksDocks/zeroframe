using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Checklist;

/// <summary>Ok: no change needed. Action: a detected setting to change.</summary>
public enum ChecklistStatus { Ok, Action }

/// <summary>
/// An item's text, from Checklist/*.json or a game module's &lt;id&gt;.checklist.json: something to set in the BIOS, on a
/// device or in an app.
/// </summary>
/// <param name="Why">One or two sentences: what it changes and how strong the evidence is.</param>
/// <param name="Steps">What to do by hand, in order, with exact menu paths. The checklist puts Setup's step first where <paramref name="Tweak"/> applies.</param>
/// <param name="Optional">Nice to have: neither latency nor VALORANT depends on it.</param>
/// <param name="Tweak">The tweak Zeroframe's setup sets this with, so the check confirms it rather than asking the user.</param>
/// <param name="AppliesWhen">
/// The facts the row needs, in a tweak's <c>appliesWhen</c> language: <see cref="Catalog.Facts.Known"/> and the game modules'
/// settings facts (<see cref="Games.GameSettings.Fact"/>), "!" negating one. Empty for every PC; required, so the check never
/// runs where the row doesn't apply.
/// </param>
public sealed record ChecklistEntry(
    string Id,
    string Section,
    string Title,
    string Why,
    string[] Steps,
    Source[] Sources,
    bool Optional = false,
    string? Tweak = null,
    string[]? AppliesWhen = null);

/// <summary>What the check found for an item, read from Windows, a device or the game's settings file.</summary>
/// <param name="Detected">The value read, e.g. "F19 from 2024-03-22, rev 1.0, needs F22d or newer".</param>
/// <param name="Note">Why the status is what it is, when the value alone doesn't say.</param>
/// <param name="Sources">Links for this reading, after the entry's own: the pages of the data the check compared with.</param>
public sealed record ChecklistFinding(ChecklistStatus Status, string? Detected, string? Note = null, IReadOnlyList<Source>? Sources = null);

/// <summary>One line of the checklist.</summary>
/// <param name="Section">A core section (<see cref="ChecklistCatalog.CoreSections"/>) or a game module's id.</param>
/// <param name="Done">The user ticked it.</param>
/// <param name="Tweak">The tweak Zeroframe's setup sets this with; null when it is the user's to do, as where the tweak doesn't apply.</param>
public sealed record ChecklistItem(
    string Id,
    string Section,
    string Title,
    ChecklistStatus Status,
    string? Detected,
    string? Note,
    bool Done,
    bool Optional,
    string Why,
    IReadOnlyList<string> Steps,
    IReadOnlyList<Source> Sources,
    string? Tweak = null);

/// <summary>Port exhaustion events recorded in the local Windows System log, not a current diagnosis.</summary>
/// <param name="RecentCount">Matches in the last seven days.</param>
/// <param name="MonthCount">Matches in the last thirty days, including the recent matches.</param>
/// <param name="Latest">The latest matching timestamp in UTC, or null if no events matched.</param>
public sealed record PortHistory(int RecentCount, int MonthCount, DateTimeOffset? Latest);

/// <summary>A game whose settings rows the report holds: the section named <paramref name="Id"/>.</summary>
/// <param name="Name">The game's name, the heading of its section.</param>
/// <param name="Account">The game account those rows read, as the game names its settings folder.</param>
public sealed record ChecklistGame(string Id, string Name, string Account);

/// <param name="Items">By section in <see cref="ChecklistCatalog.Sections"/>' order, each in its files' order (<see cref="ChecklistCatalog.Entries"/>); a game's in the order its settings are checked.</param>
/// <param name="Games">The games whose rows <paramref name="Items"/> holds, in section order; empty when it holds none.</param>
/// <param name="PortHistory">Read-only history, separate from checklist tasks; null when the System log could not be read.</param>
public sealed record ChecklistReport(
    IReadOnlyList<ChecklistItem> Items, IReadOnlyList<ChecklistGame> Games, DateTimeOffset Taken, PortHistory? PortHistory)
{
    public ChecklistCounts Counts => ChecklistCounts.Of(Items);
}

/// <summary>The checklist's summary, the same in the CLI and on the web page.</summary>
/// <param name="ToChange">The check found a value to change, on an item that matters.</param>
/// <param name="Optional">The same, on an optional item.</param>
/// <param name="Disputed">Marked done, but the check still finds a value to change (after a BIOS flash, say).</param>
/// <param name="Fine">Fine, or marked done with nothing to dispute.</param>
public sealed record ChecklistCounts(int ToChange, int Optional, int Disputed, int Fine)
{
    public static ChecklistCounts Of(IReadOnlyCollection<ChecklistItem> items)
    {
        var toChange = 0;
        var optional = 0;
        var disputed = 0;
        foreach (var item in items)
        {
            if (item.Status != ChecklistStatus.Action)
                continue;
            if (item.Done)
                disputed++;
            else if (item.Optional)
                optional++;
            else
                toChange++;
        }
        return new(toChange, optional, disputed, items.Count - toChange - optional - disputed);
    }
}

/// <summary>BIOS and board strings from SMBIOS.</summary>
/// <param name="BiosVersion">Win32_BIOS.SMBIOSBIOSVersion, e.g. "1.40".</param>
/// <param name="BoardProduct">Win32_BaseBoard.Product, e.g. "X1 Board".</param>
public sealed record FirmwareInfo(string? BiosVersion, DateOnly? BiosDate, string? BoardMaker, string? BoardProduct);

public enum BootFirmware { Unknown, Bios, Uefi }

/// <summary>The capacity of one installed RAM module.</summary>
public readonly record struct MemoryModule(ulong Bytes);

/// <param name="VirtualizationEnabled">The firmware turned on AMD-V or VT-x (Win32_Processor.VirtualizationFirmwareEnabled); null when Windows doesn't say.</param>
/// <param name="HypervisorPresent">A hypervisor runs, such as Windows' own when Memory integrity is on (Win32_ComputerSystem.HypervisorPresent).</param>
/// <param name="VirtualMachine">This Windows itself runs inside a virtual machine.</param>
public sealed record ProcessorInfo(string Name, int Cores, int LogicalProcessors, bool? VirtualizationEnabled, bool HypervisorPresent, bool VirtualMachine)
{
    /// <summary>Whether the processors support AMD-V or VT-x (Win32_Processor.VMMonitorModeExtensions); null without a definitive reading.</summary>
    public bool? VirtualizationSupported { get; init; }
}

/// <summary>What the firmware told Windows about one logical CPU at boot (Kernel-Processor-Power event 55).</summary>
/// <param name="IdleStates">ACPI idle (C) states offered (IdleStateCount).</param>
/// <param name="Cppc">Performance is set through ACPI CPPC (PerformanceImplementation 3).</param>
public sealed record CpuPowerInfo(int Cpu, int IdleStates, bool Cppc);

/// <summary>The NVIDIA driver's variable-refresh settings for one display (NVAPI).</summary>
/// <param name="VrrPossible">The monitor and link can do G-SYNC now (NV_GET_VRR_INFO bIsVRRPossible): false when the monitor's Adaptive-Sync is off.</param>
/// <param name="VrrRequested">G-SYNC is turned on for the display (bIsVRRRequested).</param>
public sealed record NvidiaDisplayInfo(bool VrrPossible, bool VrrRequested);

/// <param name="Version">e.g. "610.88".</param>
/// <param name="Branch">e.g. "r610_85".</param>
public sealed record NvidiaDriverInfo(string Version, string Branch);

/// <summary>An entry under the Uninstall keys (Settings > Apps > Installed apps).</summary>
/// <param name="Key">The Uninstall subkey's name, e.g. "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.PhysX".</param>
public sealed record InstalledProgram(string Key, string? Name, string? Version);

public enum LinkDuplex { Unknown, Half, Full }

/// <summary>Cumulative Ethernet adapter errors and successful packet counts.</summary>
public sealed record LinkCounters(ulong ReceiveErrors, ulong SendErrors, UInt128 Received, UInt128 Sent);

/// <summary>The network adapter carrying internet traffic (MSFT_NetAdapter).</summary>
/// <param name="Name">The adapter's name in Windows, e.g. "Ethernet".</param>
/// <param name="Medium">NdisPhysicalMedium: 14 = Ethernet (802.3), 9 = Wi-Fi (native 802.11), 1 = wireless LAN, 0 = unspecified (VPNs and other virtual adapters).</param>
/// <param name="Hardware">A physical adapter: HardwareInterface and not Virtual.</param>
/// <param name="Counters">Null without supported error and successful packet counters.</param>
public sealed record NetworkLink(
    string Name,
    string Description,
    uint Medium,
    bool Hardware,
    bool Connected,
    ulong ReceiveBitsPerSecond,
    ulong TransmitBitsPerSecond,
    LinkDuplex Duplex,
    LinkCounters? Counters);

/// <summary>A System log event: which one and when.</summary>
public sealed record LoggedEvent(string Provider, int Id, DateTimeOffset Time);

/// <summary>
/// An available, uncloned physical target on the primary desktop source. The preferred dimensions, if known, are
/// rotated to match the desktop. The driver may not provide a monitor name.
/// </summary>
public sealed record ChecklistDisplay(string Device, string? Name, string Connection, uint Width, uint Height, uint NativeWidth, uint NativeHeight)
{
    public string Label => Name is null ? Device : $"{Name} ({Device})";
}

/// <summary>Current and highest enumerated rates for the same desktop source mode, not panel capabilities.</summary>
public readonly record struct DisplayRefreshRates(uint CurrentHz, uint MaxHz);

/// <summary>A hardware graphics adapter and its dedicated video memory (DXGI_ADAPTER_DESC1.DedicatedVideoMemory).</summary>
/// <param name="Name">The adapter's description, e.g. "Contoso Graphics 8".</param>
public sealed record GpuMemory(string Name, ulong DedicatedBytes);

/// <summary>
/// Read-only sources only the checklist needs; the rest comes from <see cref="Platform.PlatformContext"/>. None needs admin.
/// Implementations may cache, since several items read the same thing.
/// </summary>
public interface IChecklistSources
{
    FirmwareInfo Firmware();

    /// <summary>UEFI or legacy BIOS boot (GetFirmwareType).</summary>
    BootFirmware BootFirmware();

    /// <summary>Signatures of the ACPI tables the firmware publishes, e.g. "FACP", "IVRS", "WPBT".</summary>
    IReadOnlySet<string> AcpiTables();

    /// <summary>One ACPI table, header included; null when the firmware has none with that signature.</summary>
    byte[]? AcpiTable(string signature);

    /// <summary>The TPM's major version (2 for TPM 2.0) as Windows' TPM service reports it; null without a TPM.</summary>
    int? TpmVersion();

    IReadOnlyList<MemoryModule> Memory();

    ProcessorInfo Processor();

    /// <summary>Each logical CPU's power report from the newest boot; empty when Windows logged none since it started.</summary>
    IReadOnlyList<CpuPowerInfo> ProcessorPower();

    /// <summary>Desktop display summaries for System Info, not checklist target evidence.</summary>
    IReadOnlyList<DisplayInfo> Displays();

    /// <summary>The verified target for the primary desktop source, or null when its identity is not established.</summary>
    ChecklistDisplay? DesktopDisplay();

    /// <summary>Comparable rates for a GDI source with one available, uncloned target; null without that evidence.</summary>
    DisplayRefreshRates? DisplayRefresh(string device);

    /// <summary>Every hardware graphics adapter DXGI lists, its software renderer left out; empty when it lists none.</summary>
    IReadOnlyList<GpuMemory> GraphicsAdapters();

    /// <summary>The NVIDIA driver's output settings for a screen such as \\.\DISPLAY1; null when no NVIDIA GPU drives it.</summary>
    NvidiaDisplayInfo? NvidiaDisplay(string device);

    /// <summary>Null without an NVIDIA driver.</summary>
    NvidiaDriverInfo? NvidiaDriver();

    /// <summary>Installed programs, for every user and the current one.</summary>
    IReadOnlyList<InstalledProgram> Programs();

    /// <summary>The adapter Windows sends internet traffic through (its best route to a public address); null when nothing routes there.</summary>
    NetworkLink? DefaultRoute();

    /// <summary>System log events from one provider in the last <paramref name="within"/>, newest first; every ID when <paramref name="ids"/> is empty.</summary>
    IReadOnlyList<LoggedEvent> SystemEvents(string provider, IReadOnlyCollection<int> ids, TimeSpan within);
}
