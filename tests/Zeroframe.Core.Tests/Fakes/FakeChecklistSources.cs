using Zeroframe.Core.Checklist;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>
/// Synthetic checklist fixture; published hardware models and firmware versions exercise the catalog matchers.
/// </summary>
internal sealed class FakeChecklistSources : IChecklistSources
{
    public const ulong Mib = 1UL << 20;
    public const string Gpu = @"PCI\VEN_10DE&DEV_2786&SUBSYS_51361462&REV_A1\4&00000000&0&0001";

    public FirmwareInfo FirmwareState { get; set; } = new("F19", new DateOnly(2024, 3, 22), "Gigabyte Technology Co., Ltd.", "B550M AORUS ELITE");

    public BootFirmware Boot { get; set; } = Checklist.BootFirmware.Uefi;

    public HashSet<string> Tables { get; } = new(StringComparer.Ordinal) { "FACP", "APIC", "IVRS", "HPET", "TPM2", "WPBT" };

    /// <summary>A FADT whose IAPC_BOOT_ARCH leaves ASPM to Windows.</summary>
    public Dictionary<string, byte[]> TableBytes { get; } = new(StringComparer.Ordinal) { ["FACP"] = Fadt(0x0001) };

    public int? Tpm { get; set; } = 2;

    public List<MemoryModule> Modules { get; } = [new(8UL << 30), new(8UL << 30)];

    public ProcessorInfo Cpu { get; set; } = new("AMD Ryzen 7 5800X3D 8-Core Processor", 8, 8, VirtualizationEnabled: true, HypervisorPresent: true, VirtualMachine: false)
    {
        VirtualizationSupported = true,
    };

    /// <summary>Two idle states and CPPC on every logical CPU.</summary>
    public List<CpuPowerInfo> Power { get; } = Enumerable.Range(0, 8).Select(i => new CpuPowerInfo(i, 2, true)).ToList();

    public List<DisplayInfo> Screens { get; } = [new("Test Display", @"\\.\DISPLAY1", "DisplayPort", 1920, 1080, 240.001, 240, 1920, 1080, Primary: true)];

    public Dictionary<string, DisplayRefreshRates> RefreshRates { get; } = new(StringComparer.OrdinalIgnoreCase)
    {
        [@"\\.\DISPLAY1"] = new(240, 240),
    };

    /// <summary>The graphics card alone, with 12 GB of dedicated video memory.</summary>
    public List<GpuMemory> Adapters { get; } = [new("NVIDIA GeForce RTX 4070", 12_010 * Mib)];

    public NvidiaDisplayInfo? NvidiaState { get; set; } = new(VrrPossible: false, VrrRequested: false);

    public NvidiaDriverInfo? Driver { get; set; } = new("610.88", "r610_85");

    public List<InstalledProgram> Installed { get; } =
    [
        new("{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.Driver", "NVIDIA Graphics Driver 610.88", "610.88"),
        new("{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp", "NVIDIA App 11.0.8.299", "11.0.8.299"),
        new("{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.PhysX", "NVIDIA PhysX System Software 9.26.0703", "9.26.0703"),
    ];

    public NetworkLink? Route { get; set; } = new("Ethernet", "Realtek Gaming GbE Family Controller", Medium: 14, Hardware: true, Connected: true,
        1_000_000_000, 1_000_000_000, LinkDuplex.Full, new(0, 0, Received: 3_000_000, Sent: 2_000_000));

    public List<LoggedEvent> Events { get; } = [];

    /// <summary>The time <see cref="SystemEvents"/> counts back from.</summary>
    public DateTimeOffset Now { get; set; } = new(2026, 10, 27, 20, 0, 0, TimeSpan.Zero);

    /// <summary>Methods that throw, by name, to test a read that fails.</summary>
    public Dictionary<string, Exception> Failures { get; } = new(StringComparer.Ordinal);

    public FirmwareInfo Firmware() => Read(nameof(Firmware), FirmwareState);

    public BootFirmware BootFirmware() => Read(nameof(BootFirmware), Boot);

    public IReadOnlySet<string> AcpiTables() => Read(nameof(AcpiTables), Tables);

    public byte[]? AcpiTable(string signature) => Read(nameof(AcpiTable), Tables.Contains(signature) ? TableBytes.GetValueOrDefault(signature) : null);

    public int? TpmVersion() => Read(nameof(TpmVersion), Tpm);

    public IReadOnlyList<MemoryModule> Memory() => Read(nameof(Memory), Modules);

    public ProcessorInfo Processor() => Read(nameof(Processor), Cpu);

    public IReadOnlyList<CpuPowerInfo> ProcessorPower() => Read(nameof(ProcessorPower), Power);

    public IReadOnlyList<DisplayInfo> Displays() => Read(nameof(Displays), Screens);

    public ChecklistDisplay? DesktopDisplay()
    {
        var primary = Screens.Where(s => s.Primary).Take(2).ToArray();
        if (primary is not [{ Virtual: false } screen]
            || Screens.Count(s => s.Device.Equals(screen.Device, StringComparison.OrdinalIgnoreCase)) != 1)
            return Read<ChecklistDisplay?>(nameof(DesktopDisplay), null);
        return Read<ChecklistDisplay?>(nameof(DesktopDisplay), new(screen.Device, screen.Name, screen.Connection,
            (uint)screen.Width, (uint)screen.Height, (uint)screen.NativeWidth, (uint)screen.NativeHeight));
    }

    public DisplayRefreshRates? DisplayRefresh(string device) => Read<DisplayRefreshRates?>(nameof(DisplayRefresh),
        RefreshRates.TryGetValue(device, out var rates) && Screens.Count(s => s.Device.Equals(device, StringComparison.OrdinalIgnoreCase)) == 1
            ? rates : null);

    public IReadOnlyList<GpuMemory> GraphicsAdapters() => Read(nameof(GraphicsAdapters), Adapters);

    public NvidiaDisplayInfo? NvidiaDisplay(string device) => Read(nameof(NvidiaDisplay), Screens.Any(s => s.Device == device) ? NvidiaState : null);

    public NvidiaDriverInfo? NvidiaDriver() => Read(nameof(NvidiaDriver), Driver);

    public IReadOnlyList<InstalledProgram> Programs() => Read(nameof(Programs), Installed);

    public NetworkLink? DefaultRoute() => Read(nameof(DefaultRoute), Route);

    public IReadOnlyList<LoggedEvent> SystemEvents(string provider, IReadOnlyCollection<int> ids, TimeSpan within) =>
        Read(nameof(SystemEvents), Events
            .Where(e => e.Provider == provider && (ids.Count == 0 || ids.Contains(e.Id)) && Now - e.Time <= within)
            .OrderByDescending(e => e.Time)
            .ToList());

    private T Read<T>(string method, T value) => Failures.TryGetValue(method, out var failure) ? throw failure : value;

    /// <summary>A FADT long enough to hold IAPC_BOOT_ARCH at offset 109.</summary>
    public static byte[] Fadt(ushort bootArchitecture)
    {
        var table = new byte[276];
        "FACP"u8.CopyTo(table);
        BitConverter.TryWriteBytes(table.AsSpan(109), bootArchitecture);
        return table;
    }
}
