using System.Buffers.Binary;
using System.Collections.Concurrent;
using System.ComponentModel;
using System.Diagnostics.Eventing.Reader;
using System.Globalization;
using System.Management;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Scan;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The checklist's reads include WMI, firmware tables, display configuration, DXGI's adapter list, NVAPI, the Uninstall keys
/// and the System log. Nothing here writes, needs admin or opens another process. Each read is cached for the instance's
/// lifetime (System log queries aside), since several items look at the same thing: make a new instance to read again.
/// </summary>
public sealed class WindowsChecklistSources : IChecklistSources, ISpeedDuplexReader
{
    private const string Cimv2 = @"root\cimv2";
    private const string StandardCimv2 = @"root\StandardCimv2";
    private const string UninstallKey = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    private const string ProcessorPowerProvider = "Microsoft-Windows-Kernel-Processor-Power";
    private const int ProcessorPowerEvent = 55;

    // NDIS_STATISTICS_FLAGS for directed/multicast/broadcast frames and errors from ntddndis.h.
    private const uint ReceiveFramesCounted = 0x007;
    private const uint SendFramesCounted = 0x1C0;
    private const uint ReceiveErrorsCounted = 0x020;
    private const uint SendErrorsCounted = 0x400;

    // Event 55's fields, read by name: CPU Number within processor Group, IdleStateCount, PerformanceImplementation (3 = ACPI CPPC).
    private static readonly string[] PowerFields = ["Group", "Number", "IdleStateCount", "PerformanceImplementation"];

    // What boards leave in SMBIOS strings the maker didn't fill in.
    private static readonly string[] Placeholders = ["Default string", "To be filled by O.E.M."];

    private readonly Lazy<FirmwareInfo> _firmware = new(ReadFirmware);
    private readonly Lazy<BootFirmware> _bootFirmware = new(ReadBootFirmware);
    private readonly Lazy<IReadOnlySet<string>> _acpiTables = new(ReadAcpiTables);
    private readonly ConcurrentDictionary<string, byte[]> _acpiTable = new(StringComparer.Ordinal);
    private readonly Lazy<int?> _tpmVersion = new(ReadTpmVersion);
    private readonly Lazy<IReadOnlyList<MemoryModule>> _memory = new(ReadMemory);
    private readonly Lazy<ProcessorInfo> _processor = new(ReadProcessor);
    private readonly Lazy<IReadOnlyList<CpuPowerInfo>> _processorPower = new(ReadProcessorPower);
    private readonly Lazy<IReadOnlyList<DisplayInfo>> _displays = new(WindowsDisplays.Read);
    private readonly Lazy<ChecklistDisplay?> _desktopDisplay = new(ReadDesktopDisplay);
    private readonly Lazy<DisplayRefreshRates?> _displayRefresh;
    private readonly Lazy<IReadOnlyList<GpuMemory>> _graphicsAdapters = new(ReadGraphicsAdapters);
    private readonly Lazy<NvApi?> _nvApi = new(NvApi.Load);
    private readonly Lazy<NvidiaDisplayInfo?> _nvidiaDisplay;
    private readonly Lazy<NvidiaDriverInfo?> _nvidiaDriver;
    private readonly Lazy<IReadOnlyList<InstalledProgram>> _programs = new(ReadPrograms);
    private readonly Lazy<NetworkLink?> _defaultRoute = new(ReadDefaultRoute);
    private readonly ConcurrentDictionary<string, NetAdapterProperty?> _speedDuplex = new(StringComparer.OrdinalIgnoreCase);

    public WindowsChecklistSources()
    {
        _displayRefresh = new(ReadDisplayRefresh);
        _nvidiaDisplay = new(ReadNvidiaDisplay);
        _nvidiaDriver = new(ReadNvidiaDriver);
    }

    public FirmwareInfo Firmware() => _firmware.Value;

    public BootFirmware BootFirmware() => _bootFirmware.Value;

    public IReadOnlySet<string> AcpiTables() => _acpiTables.Value;

    public byte[]? AcpiTable(string signature)
    {
        if (signature.Length != 4 || !Ascii.IsValid(signature))
            throw new ArgumentException($"An ACPI table signature is four ASCII characters, not \"{signature}\".", nameof(signature));
        if (!AcpiTables().Contains(signature))
            return null;
        // A copy, so a caller can't change what the next one reads.
        return _acpiTable.GetOrAdd(signature, ReadAcpiTable).AsSpan().ToArray();
    }

    public int? TpmVersion() => _tpmVersion.Value;

    public IReadOnlyList<MemoryModule> Memory() => _memory.Value;

    public ProcessorInfo Processor() => _processor.Value;

    public IReadOnlyList<CpuPowerInfo> ProcessorPower() => _processorPower.Value;

    public IReadOnlyList<DisplayInfo> Displays() => _displays.Value;

    public ChecklistDisplay? DesktopDisplay() => _desktopDisplay.Value;

    public DisplayRefreshRates? DisplayRefresh(string device) => IsDesktopSource(device) ? _displayRefresh.Value : null;

    public IReadOnlyList<GpuMemory> GraphicsAdapters() => _graphicsAdapters.Value;

    public NvidiaDisplayInfo? NvidiaDisplay(string device) => IsDesktopSource(device) ? _nvidiaDisplay.Value : null;

    public NvidiaDriverInfo? NvidiaDriver() => _nvidiaDriver.Value;

    public IReadOnlyList<InstalledProgram> Programs() => _programs.Value;

    public NetworkLink? DefaultRoute() => _defaultRoute.Value;

    public NetAdapterProperty? SpeedDuplex(string adapter) => _speedDuplex.GetOrAdd(adapter, ReadSpeedDuplex);

    public IReadOnlyList<LoggedEvent> SystemEvents(string provider, IReadOnlyCollection<int> ids, TimeSpan within)
    {
        var now = DateTime.UtcNow;
        var since = within >= now - DateTime.MinValue ? DateTime.MinValue : now - within;
        var events = new List<LoggedEvent>();
        foreach (var record in ReadSystemLog(provider, ids, since))
        {
            using (record)
            {
                if (record.TimeCreated is { } time)
                    events.Add(new LoggedEvent(record.ProviderName ?? provider, record.Id, new DateTimeOffset(time)));
            }
        }
        OrderByEventTime(events);
        return events;
    }

    internal static void OrderByEventTime(List<LoggedEvent> events)
    {
        // Windows returns record order. A clock correction can put timestamps out of order.
        for (int i = 1; i < events.Count; i++)
        {
            if (events[i - 1].Time >= events[i].Time) continue;
            events.Sort(static (a, b) => b.Time.CompareTo(a.Time));
            break;
        }
    }

    private static FirmwareInfo ReadFirmware()
    {
        var bios = Wmi.Query(Cimv2, "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS",
                static o => (Version: Smbios(o["SMBIOSBIOSVersion"]), ReleaseDate: o["ReleaseDate"] as string))
            .FirstOrDefault();
        var board = Wmi.Query(Cimv2, "SELECT Manufacturer, Product FROM Win32_BaseBoard",
                static o => (Maker: Smbios(o["Manufacturer"]), Product: Smbios(o["Product"])))
            .FirstOrDefault();
        // ReleaseDate is a CIM datetime (yyyyMMddHHmmss.ffffff+zzz) WMI builds from the SMBIOS date, which has no time
        // or zone: converting it to local time would shift the day, so the date is taken as written.
        var date = bios.ReleaseDate is { Length: >= 8 } text
            && DateOnly.TryParseExact(text[..8], "yyyyMMdd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var day)
                ? day
                : (DateOnly?)null;
        return new FirmwareInfo(bios.Version, date, board.Maker, board.Product);
    }

    private static BootFirmware ReadBootFirmware()
    {
        if (!GetFirmwareType(out var type))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't read the firmware type.");
        return type switch
        {
            FirmwareTypeUefi => Checklist.BootFirmware.Uefi,
            FirmwareTypeBios => Checklist.BootFirmware.Bios,
            _ => Checklist.BootFirmware.Unknown,
        };
    }

    private static unsafe IReadOnlySet<string> ReadAcpiTables()
    {
        var tables = new HashSet<string>(StringComparer.Ordinal);
        var size = EnumSystemFirmwareTables(AcpiTableProvider, null, 0);
        if (size == 0)
        {
            var error = Marshal.GetLastPInvokeError();
            return error == 0 ? tables : throw new Win32Exception(error, "Can't list the ACPI tables.");
        }
        var buffer = new byte[size];
        uint written;
        fixed (byte* p = buffer)
            written = EnumSystemFirmwareTables(AcpiTableProvider, p, size);
        // Tables are fixed at boot, so the size can't grow in between.
        if (written == 0 || written > size)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't list the ACPI tables.");
        // Each ID is a DWORD whose bytes are the table's signature; tables listed more than once (SSDT) count once.
        for (var i = 0; i + 4 <= written; i += 4)
            tables.Add(Encoding.ASCII.GetString(buffer, i, 4));
        return tables;
    }

    /// <summary>The first table with the signature (Windows returns only that one when there are several).</summary>
    private static unsafe byte[] ReadAcpiTable(string signature)
    {
        var id = BinaryPrimitives.ReadUInt32LittleEndian(Encoding.ASCII.GetBytes(signature));
        var size = GetSystemFirmwareTable(AcpiTableProvider, id, null, 0);
        if (size == 0)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Can't read the ACPI {signature} table.");
        var table = new byte[size];
        uint written;
        fixed (byte* p = table)
            written = GetSystemFirmwareTable(AcpiTableProvider, id, p, size);
        if (written == 0 || written > size)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Can't read the ACPI {signature} table.");
        return written == size ? table : table[..(int)written];
    }

    private static unsafe int? ReadTpmVersion()
    {
        // Microsoft's page says to set structVersion, but Windows overwrites it with 1 whatever is passed.
        var info = new TpmDeviceInfo { StructVersion = 1 };
        var result = Tbsi_GetDeviceInfo((uint)sizeof(TpmDeviceInfo), ref info);
        if (result == TbsTpmNotFound)
            return null;
        if (result != TbsSuccess)
            throw new InvalidOperationException($"Windows' TPM service couldn't describe the TPM (TBS error 0x{result:X8}).");
        return info.TpmVersion switch
        {
            TpmVersion20 => 2,
            TpmVersion12 => 1,
            _ => null, // TPM_VERSION_UNKNOWN
        };
    }

    private static IReadOnlyList<MemoryModule> ReadMemory() =>
        Wmi.Query(Cimv2, "SELECT Capacity FROM Win32_PhysicalMemory",
            static module => new MemoryModule(ULong(module["Capacity"])));

    private static ProcessorInfo ReadProcessor()
    {
        var sockets = Wmi.Query(Cimv2,
            "SELECT Name, NumberOfCores, NumberOfLogicalProcessors, VirtualizationFirmwareEnabled, VMMonitorModeExtensions FROM Win32_Processor",
            static s => (
                Name: Trimmed(s["Name"]),
                Cores: (int)UInt(s["NumberOfCores"]),
                Logical: (int)UInt(s["NumberOfLogicalProcessors"]),
                Virtualization: s["VirtualizationFirmwareEnabled"] as bool?,
                Extensions: s["VMMonitorModeExtensions"] as bool?));
        var system = Wmi.Query(Cimv2, "SELECT HypervisorPresent, Manufacturer, Model FROM Win32_ComputerSystem",
                static s => (Hypervisor: s["HypervisorPresent"] is true, Maker: Trimmed(s["Manufacturer"]), Model: Trimmed(s["Model"])))
            .FirstOrDefault();
        var virtualization = sockets.Select(s => s.Virtualization).ToList();
        return new ProcessorInfo(
            sockets.Select(s => s.Name).FirstOrDefault(n => n is not null) ?? "",
            sockets.Sum(s => s.Cores),
            sockets.Sum(s => s.Logical),
            // One socket whose firmware says no decides; yes needs every socket to say so.
            virtualization.Contains(false) ? false : virtualization.Count > 0 && virtualization.All(v => v == true) ? true : null,
            system.Hypervisor,
            IsVirtualMachine(system.Maker, system.Model))
        {
            VirtualizationSupported = sockets.Count > 0 && sockets.All(s => s.Extensions is true) ? true
                : sockets.Any(s => s.Extensions is false) ? false : null,
        };
    }

    /// <summary>Whether Win32_ComputerSystem's maker and model are those a hypervisor gives its virtual machines.</summary>
    internal static bool IsVirtualMachine(string? maker, string? model)
    {
        static bool Has(string? text, string part) => text?.Contains(part, StringComparison.OrdinalIgnoreCase) == true;
        return (Has(maker, "Microsoft") && Has(model, "Virtual Machine")) // Hyper-V
            || Has(maker, "VMware") || Has(model, "VMware")
            || Has(maker, "innotek") || Has(model, "VirtualBox")
            || Has(maker, "QEMU") || Has(model, "QEMU")
            || model?.StartsWith("KVM", StringComparison.OrdinalIgnoreCase) == true
            || string.Equals(maker, "Xen", StringComparison.OrdinalIgnoreCase) || Has(model, "HVM domU")
            || Has(maker, "Parallels") || Has(model, "Parallels");
    }

    private static IReadOnlyList<CpuPowerInfo> ReadProcessorPower()
    {
        // Windows logs event 55 for each logical CPU as it starts it (and again on resume). The minute of slack keeps
        // this boot's events when the clock was corrected after they were written. The uptime counts sleep, or a PC that
        // slept would seem to have started later than its boot's events.
        var boot = DateTime.UtcNow - TimeSpan.FromMilliseconds((long)GetTickCount64()) - TimeSpan.FromMinutes(1);
        using var selector = new EventLogPropertySelector(PowerFields.Select(f => $"Event/EventData/Data[@Name='{f}']"));
        var newest = new Dictionary<(int Group, int Number), (int IdleStates, bool Cppc)>();
        foreach (var record in ReadSystemLog(ProcessorPowerProvider, [ProcessorPowerEvent], boot))
        {
            using (record)
            {
                var values = ((EventLogRecord)record).GetPropertyValues(selector);
                // Another version of the event, without these fields.
                if (values.Count != PowerFields.Length || values.Any(v => v is null))
                    continue;
                // Newest first, so the first event for a CPU is the one to keep.
                newest.TryAdd((Int(values[0]), Int(values[1])), (Int(values[2]), Int(values[3]) == 3));
            }
        }
        // Windows numbers logical CPUs across processor groups: group 1's first comes after all of group 0's.
        var groupStart = newest.Keys.Select(k => k.Group).Distinct()
            .ToDictionary(group => group, group => Enumerable.Range(0, group).Sum(g => (int)GetActiveProcessorCount((ushort)g)));
        return newest
            .OrderBy(e => e.Key.Group).ThenBy(e => e.Key.Number)
            .Select(e => new CpuPowerInfo(groupStart[e.Key.Group] + e.Key.Number, e.Value.IdleStates, e.Value.Cppc))
            .ToList();
    }

    private static ChecklistDisplay? ReadDesktopDisplay()
    {
        var (paths, modes) = WindowsDisplays.Query(QdcOnlyActivePaths | QdcVirtualModeAware);
        foreach (var path in RefreshCandidates(paths, modes))
        {
            var source = modes[SourceModeIndex(path)].SourceMode;
            // The source at (0, 0) is primary even when the remaining candidates are only on secondary displays.
            if (source is { PositionX: 0, PositionY: 0 })
                return WindowsDisplays.ReadChecklistTarget(path, source);
        }
        return null;
    }

    private bool IsDesktopSource(string device) =>
        DesktopDisplay() is { } display && display.Device.Equals(device, StringComparison.OrdinalIgnoreCase);

    private DisplayRefreshRates? ReadDisplayRefresh()
    {
        if (DesktopDisplay() is not { } display || !TryReadRefreshMode(display.Device, EnumCurrentSettings, out var current)
            || current.PelsWidth != display.Width || current.PelsHeight != display.Height)
            return null;
        return CompareRefreshRates(current, EnumerateRefreshModes(display.Device)) is { } rates
            ? new DisplayRefreshRates(rates.CurrentHz, rates.MaxHz)
            : null;
    }

    internal static IEnumerable<DisplayConfigPathInfo> RefreshCandidates(DisplayConfigPathInfo[] paths, DisplayConfigModeInfo[] modes)
    {
        var sources = new Dictionary<(uint Low, int High, uint Id), int>();
        var targets = new Dictionary<(uint Low, int High, uint Id), int>();
        var positions = new Dictionary<(int X, int Y), int>();
        // Hardware clones share a source. Virtual clones can have distinct sources at the same desktop position.
        // An unavailable target can still be part of the active topology, so count it before checking availability.
        foreach (var path in paths)
        {
            if ((path.Flags & DisplayPathActive) == 0)
                continue;
            var source = path.SourceInfo;
            var target = path.TargetInfo;
            var sourceKey = (source.AdapterId.LowPart, source.AdapterId.HighPart, source.Id);
            var targetKey = (target.AdapterId.LowPart, target.AdapterId.HighPart, target.Id);
            sources[sourceKey] = sources.GetValueOrDefault(sourceKey) + 1;
            targets[targetKey] = targets.GetValueOrDefault(targetKey) + 1;
            if (WindowsDisplays.Lookup(modes, SourceModeIndex(path), ModeInfoTypeSource) is not { } mode
                || (mode.AdapterId.LowPart, mode.AdapterId.HighPart, mode.Id) != sourceKey)
            {
                // Without every active path's position we can't rule out a virtual clone.
                yield break;
            }
            var position = (mode.SourceMode.PositionX, mode.SourceMode.PositionY);
            positions[position] = positions.GetValueOrDefault(position) + 1;
        }

        foreach (var path in paths)
        {
            if ((path.Flags & DisplayPathActive) == 0 || path.TargetInfo.TargetAvailable == 0)
                continue;
            var source = path.SourceInfo;
            var target = path.TargetInfo;
            var mode = modes[SourceModeIndex(path)].SourceMode;
            if (sources[(source.AdapterId.LowPart, source.AdapterId.HighPart, source.Id)] == 1
                && targets[(target.AdapterId.LowPart, target.AdapterId.HighPart, target.Id)] == 1
                && positions[(mode.PositionX, mode.PositionY)] == 1)
                yield return path;
        }
    }

    private static uint SourceModeIndex(in DisplayConfigPathInfo path)
    {
        if ((path.Flags & DisplayPathSupportsVirtualMode) == 0)
            return path.SourceInfo.ModeInfoIdx;
        // QDC_VIRTUAL_MODE_AWARE: sourceModeInfoIdx is the upper half of the union, above cloneGroupId.
        var index = path.SourceInfo.ModeInfoIdx >> 16;
        return index == ushort.MaxValue ? ModeIdxInvalid : index;
    }

    private static unsafe bool TryReadRefreshMode(string device, uint index, out DevMode mode)
    {
        mode = new DevMode { Size = (ushort)sizeof(DevMode) };
        // No EDS_RAWMODE or EDS_ROTATEDMODE: only compatible modes in the current orientation.
        fixed (DevMode* result = &mode)
            return EnumDisplaySettingsEx(device, index, result, 0);
    }

    private static IEnumerable<DevMode> EnumerateRefreshModes(string device)
    {
        for (uint index = 0; TryReadRefreshMode(device, index, out var mode); index++)
            yield return mode;
    }

    internal static (uint CurrentHz, uint MaxHz)? CompareRefreshRates(DevMode current, IEnumerable<DevMode> modes)
    {
        const uint shapeFields = DmPelsWidth | DmPelsHeight | DmBitsPerPel | DmDisplayFlags;
        if ((KnownModeShape(current) & shapeFields) != shapeFields || ExplicitRefreshRate(current) == 0)
            return null;

        uint maxHz = 0, incompleteMaxHz = 0;
        foreach (var mode in modes)
        {
            var shape = KnownModeShape(mode);
            if (((shape & DmPelsWidth) != 0 && mode.PelsWidth != current.PelsWidth)
                || ((shape & DmPelsHeight) != 0 && mode.PelsHeight != current.PelsHeight)
                || ((shape & DmBitsPerPel) != 0 && mode.BitsPerPel != current.BitsPerPel)
                || ((shape & DmDisplayFlags) != 0 && ((mode.DisplayFlags ^ current.DisplayFlags) & DmInterlaced) != 0))
                continue;

            // An unfinished candidate can only be ignored if another field proves it cannot raise the maximum.
            var hz = ExplicitRefreshRate(mode);
            if (hz == 0)
                return null;
            if ((shape & shapeFields) == shapeFields)
                maxHz = Math.Max(maxHz, hz);
            else
                incompleteMaxHz = Math.Max(incompleteMaxHz, hz);
        }
        return maxHz >= current.DisplayFrequency && maxHz >= incompleteMaxHz ? (current.DisplayFrequency, maxHz) : null;
    }

    private static uint KnownModeShape(in DevMode mode)
    {
        var fields = mode.Fields;
        if (mode.PelsWidth == 0)
            fields &= ~DmPelsWidth;
        if (mode.PelsHeight == 0)
            fields &= ~DmPelsHeight;
        if (mode.BitsPerPel == 0)
            fields &= ~DmBitsPerPel;
        return fields;
    }

    // DEVMODE uses 0 and 1 for the hardware default, not an explicit frequency.
    private static uint ExplicitRefreshRate(in DevMode mode) =>
        (mode.Fields & DmDisplayFrequency) != 0 && mode.DisplayFrequency > 1 ? mode.DisplayFrequency : 0;

    /// <summary>
    /// DXGI's adapters: CreateDXGIFactory1, then IDXGIFactory1::EnumAdapters1 until DXGI_ERROR_NOT_FOUND and
    /// IDXGIAdapter1::GetDesc1 for each. A factory only lists adapters; it creates no device.
    /// </summary>
    private static unsafe IReadOnlyList<GpuMemory> ReadGraphicsAdapters()
    {
        var iid = IidDxgiFactory1;
        nint factory;
        Marshal.ThrowExceptionForHR(CreateDXGIFactory1(&iid, &factory));
        try
        {
            var enumAdapters = (delegate* unmanaged[Stdcall]<nint, uint, nint*, int>)Slot(factory, DxgiFactory1EnumAdapters1);
            var adapters = new List<GpuMemory>();
            for (uint index = 0; ; index++)
            {
                nint adapter;
                var result = enumAdapters(factory, index, &adapter);
                if (result == DxgiErrorNotFound)
                    return adapters;
                Marshal.ThrowExceptionForHR(result);
                try
                {
                    DxgiAdapterDesc1 desc;
                    var getDesc = (delegate* unmanaged[Stdcall]<nint, DxgiAdapterDesc1*, int>)Slot(adapter, DxgiAdapter1GetDesc1);
                    Marshal.ThrowExceptionForHR(getDesc(adapter, &desc));
                    if (HardwareAdapter(desc) is { } gpu)
                        adapters.Add(gpu);
                }
                finally
                {
                    Release(adapter);
                }
            }
        }
        finally
        {
            Release(factory);
        }
    }

    /// <summary>A hardware adapter's name and dedicated video memory; null for DXGI's software renderer (DXGI_ADAPTER_FLAG_SOFTWARE).</summary>
    internal static unsafe GpuMemory? HardwareAdapter(DxgiAdapterDesc1 desc)
    {
        if ((desc.Flags & DxgiAdapterFlagSoftware) != 0)
            return null;
        var name = new ReadOnlySpan<char>(desc.Description, 128);
        var end = name.IndexOf('\0');
        return new GpuMemory((end < 0 ? name : name[..end]).Trim().ToString(), desc.DedicatedVideoMemory);
    }

    private static unsafe void* Slot(nint comObject, int slot) => (*(void***)comObject)[slot];

    private static unsafe void Release(nint comObject) => ((delegate* unmanaged[Stdcall]<nint, uint>)Slot(comObject, ComRelease))(comObject);

    private NvidiaDisplayInfo? ReadNvidiaDisplay()
    {
        if (DesktopDisplay() is not { } display)
            return null;
        lock (NvApi.Gate)
        {
            return _nvApi.Value is { } api && api.DisplayId(display.Device) is { } id && api.Vrr(id) is { } vrr
                ? new NvidiaDisplayInfo(vrr.Possible, vrr.Requested)
                : null;
        }
    }

    // 61088 is 610.88.
    private NvidiaDriverInfo? ReadNvidiaDriver()
    {
        (uint Version, string Branch)? read;
        lock (NvApi.Gate)
            read = _nvApi.Value?.DriverVersion();
        return read is { } driver
            ? new NvidiaDriverInfo(string.Create(CultureInfo.InvariantCulture, $"{driver.Version / 100}.{driver.Version % 100:D2}"), driver.Branch)
            : null;
    }

    private static IReadOnlyList<InstalledProgram> ReadPrograms()
    {
        var programs = new List<InstalledProgram>();
        // 64-bit programs, 32-bit ones (WOW6432Node) and the current user's own installs.
        foreach (var (hive, view) in new[] { (RegistryHive.LocalMachine, RegistryView.Registry64), (RegistryHive.LocalMachine, RegistryView.Registry32), (RegistryHive.CurrentUser, RegistryView.Registry64) })
        {
            using var root = RegistryKey.OpenBaseKey(hive, view);
            using var uninstall = WindowsScanSources.OpenOrNull(root, UninstallKey);
            foreach (var name in uninstall?.GetSubKeyNames() ?? [])
            {
                using var key = WindowsScanSources.OpenOrNull(uninstall!, name);
                if (key is not null)
                    programs.Add(new InstalledProgram(name, Trimmed(key.GetValue("DisplayName")), Trimmed(key.GetValue("DisplayVersion"))));
            }
        }
        return programs;
    }

    // Documentation addresses (RFC 5737 TEST-NET-3, RFC 3849): public, so the lookup follows whatever carries internet
    // traffic, and no real service has a route of its own.
    private static readonly IPAddress PublicIPv4 = IPAddress.Parse("203.0.113.1");
    private static readonly IPAddress PublicIPv6 = IPAddress.Parse("2001:db8::1");

    /// <summary>
    /// The interface index of the routing table's answer for a public address rather than the 0.0.0.0/0 route's owner, so
    /// a VPN that takes 0.0.0.0/1 and 128.0.0.0/1 (OpenVPN's def1) counts like one that takes the whole range. IPv4 first;
    /// IPv6 decides only when IPv4 has no route. Null when nothing routes to the internet.
    /// </summary>
    internal static uint? InternetInterface() => BestInterface(PublicIPv4) ?? BestInterface(PublicIPv6);

    private static NetworkLink? ReadDefaultRoute()
    {
        if (InternetInterface() is not { } index)
            return null;
        var alias = Wmi.Query(StandardCimv2, $"SELECT InterfaceAlias FROM MSFT_NetIPInterface WHERE InterfaceIndex = {index}",
                static i => Trimmed(i["InterfaceAlias"]))
            .FirstOrDefault(a => a is not null) ?? $"Interface {index}";
        var adapters = Wmi.Query(StandardCimv2,
            "SELECT Name, InterfaceDescription, InstanceID, NdisPhysicalMedium, HardwareInterface, Virtual, MediaConnectState, ReceiveLinkSpeed, TransmitLinkSpeed, MediaDuplexState "
            + $"FROM MSFT_NetAdapter WHERE InterfaceIndex = {index}",
            static o => (
                Name: Trimmed(o["Name"]),
                Description: Trimmed(o["InterfaceDescription"]),
                InstanceId: Trimmed(o["InstanceID"]),
                Medium: UInt(o["NdisPhysicalMedium"]),
                Hardware: o["HardwareInterface"] is true && o["Virtual"] is not true,
                Connected: UInt(o["MediaConnectState"]) == 1,
                Receive: ULong(o["ReceiveLinkSpeed"]),
                Transmit: ULong(o["TransmitLinkSpeed"]),
                Duplex: UInt(o["MediaDuplexState"])));
        // A route through something NetAdapter doesn't list (some VPN and tunnel interfaces).
        if (adapters.Count == 0)
            return new NetworkLink(alias, "", 0, false, true, 0, 0, LinkDuplex.Unknown, null);
        var adapter = adapters[0];
        return new NetworkLink(
            adapter.Name ?? alias,
            adapter.Description ?? "",
            adapter.Medium,
            adapter.Hardware,
            adapter.Connected,
            adapter.Receive,
            adapter.Transmit,
            // NET_IF_MEDIA_DUPLEX_STATE.
            adapter.Duplex switch
            {
                1 => LinkDuplex.Half,
                2 => LinkDuplex.Full,
                _ => LinkDuplex.Unknown,
            },
            adapter.InstanceId is { } instance ? Counters(instance) : null);
    }

    private static NetAdapterProperty? ReadSpeedDuplex(string adapter)
    {
        try
        {
            return Wmi.Query(StandardCimv2,
                $"SELECT RegistryValue, ValidRegistryValues, DefaultRegistryValue FROM MSFT_NetAdapterAdvancedPropertySettingData WHERE Name = '{Wmi.Escape(adapter)}' AND RegistryKeyword = '*SpeedDuplex'",
                o => new NetAdapterProperty(
                    adapter,
                    "*SpeedDuplex",
                    JoinRegistryValue(o["RegistryValue"]),
                    o["ValidRegistryValues"] as string[] ?? [],
                    JoinRegistryValue(o["DefaultRegistryValue"]),
                    null),
                Wmi.Context(("AllProperties", true)))
                .FirstOrDefault();
        }
        catch (Exception e) when (e is ManagementException or COMException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    private static string? JoinRegistryValue(object? value) => value switch
    {
        string[] items when items.Length > 0 => string.Join(",", items) is { Length: > 0 } joined ? joined : null,
        string text when text.Length > 0 => text,
        _ => null,
    };

    /// <summary>The interface index Windows would send traffic to <paramref name="address"/> through; null when nothing routes there.</summary>
    private static unsafe uint? BestInterface(IPAddress address)
    {
        // SocketAddress lays the address out as the platform's sockaddr_in or sockaddr_in6.
        var socketAddress = new IPEndPoint(address, 0).Serialize();
        uint index;
        uint error;
        fixed (byte* destination = socketAddress.Buffer.Span)
            error = GetBestInterfaceEx(destination, out index);
        return error == 0 ? index : null;
    }

    /// <summary>Null without supported counters; a failed statistics read does not hide the route or link state.</summary>
    private static LinkCounters? Counters(string adapterInstance)
    {
        try
        {
            return Wmi.Query<LinkCounters?>(StandardCimv2,
                "SELECT SupportedStatistics, ReceivedPacketErrors, OutboundPacketErrors, ReceivedUnicastPackets, ReceivedMulticastPackets, ReceivedBroadcastPackets, "
                + $"SentUnicastPackets, SentMulticastPackets, SentBroadcastPackets FROM MSFT_NetAdapterStatisticsSettingData WHERE InstanceID = '{Wmi.Escape(adapterInstance)}'",
                static stats =>
                {
                    const uint required = ReceiveFramesCounted | SendFramesCounted | ReceiveErrorsCounted | SendErrorsCounted;
                    if ((UInt(stats["SupportedStatistics"]) & required) != required
                        || stats["ReceivedPacketErrors"] is not { } receiveErrors || stats["OutboundPacketErrors"] is not { } sendErrors
                        || stats["ReceivedUnicastPackets"] is not { } receivedUnicast || stats["ReceivedMulticastPackets"] is not { } receivedMulticast
                        || stats["ReceivedBroadcastPackets"] is not { } receivedBroadcast
                        || stats["SentUnicastPackets"] is not { } sentUnicast || stats["SentMulticastPackets"] is not { } sentMulticast
                        || stats["SentBroadcastPackets"] is not { } sentBroadcast)
                        return null;
                    return new LinkCounters(
                        ULong(receiveErrors), ULong(sendErrors),
                        (UInt128)ULong(receivedUnicast) + ULong(receivedMulticast) + ULong(receivedBroadcast),
                        (UInt128)ULong(sentUnicast) + ULong(sentMulticast) + ULong(sentBroadcast));
                })
                .FirstOrDefault();
        }
        catch (Exception e) when (e is ManagementException or COMException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    /// <summary>System log events from one provider since <paramref name="sinceUtc"/>, newest first. The caller disposes each.</summary>
    private static IEnumerable<EventRecord> ReadSystemLog(string provider, IReadOnlyCollection<int> ids, DateTime sinceUtc)
    {
        var query = new EventLogQuery("System", PathType.LogName, SystemLogFilter(provider, ids, sinceUtc)) { ReverseDirection = true };
        using var reader = new EventLogReader(query);
        while (reader.ReadEvent() is { } record)
            yield return record;
    }

    /// <summary>The event log's XPath filter for one provider's events (any of <paramref name="ids"/>, or all when empty) since a UTC time.</summary>
    internal static string SystemLogFilter(string provider, IReadOnlyCollection<int> ids, DateTime sinceUtc)
    {
        // An XPath 1.0 string literal can't hold its own quote.
        if (provider.Length == 0 || provider.Contains('\''))
            throw new ArgumentException($"Not an event provider name: {provider}", nameof(provider));
        if (ids.Any(id => id is < 0 or > ushort.MaxValue))
            throw new ArgumentOutOfRangeException(nameof(ids), "Event IDs run from 0 to 65535.");
        var conditions = new List<string> { $"Provider[@Name='{provider}']" };
        if (ids.Count > 0)
            conditions.Add("(" + string.Join(" or ", ids.Select(id => "EventID=" + id.ToString(CultureInfo.InvariantCulture))) + ")");
        conditions.Add($"TimeCreated[@SystemTime>='{sinceUtc.ToString("yyyy-MM-dd'T'HH:mm:ss.fff'Z'", CultureInfo.InvariantCulture)}']");
        return $"*[System[{string.Join(" and ", conditions)}]]";
    }

    private static string? Trimmed(object? value) => (value as string)?.Trim() is { Length: > 0 } text ? text : null;

    private static string? Smbios(object? value) =>
        Trimmed(value) is { } text && !Placeholders.Contains(text, StringComparer.OrdinalIgnoreCase) ? text : null;

    private static uint UInt(object? value) => value is null ? 0 : Convert.ToUInt32(value, CultureInfo.InvariantCulture);

    private static ulong ULong(object? value) => value is null ? 0 : Convert.ToUInt64(value, CultureInfo.InvariantCulture);

    private static int Int(object? value) => Convert.ToInt32(value, CultureInfo.InvariantCulture);
}
