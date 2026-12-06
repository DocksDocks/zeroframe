using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>Scanner inputs at their Windows defaults, ready for a test to break one.</summary>
internal sealed class FakeScanSources : IScanSources
{
    public Dictionary<string, string> Mitigations { get; } = new(StringComparer.Ordinal)
    {
        ["Cfg.Enable"] = "NOTSET", ["Dep.Enable"] = "NOTSET", ["Aslr.BottomUp"] = "NOTSET",
        ["Aslr.HighEntropy"] = "NOTSET", ["Sehop.Enable"] = "NOTSET", ["Heap.TerminateOnError"] = "NOTSET",
    };

    public Dictionary<string, string> AutoTuning { get; } = new(StringComparer.Ordinal)
    {
        ["Internet"] = "Normal", ["InternetCustom"] = "Normal", ["Datacenter"] = "Normal",
    };

    /// <summary>Only what a default install sets: hypervisorlaunchtype Auto.</summary>
    public List<BootElement> Boot { get; } = [new(Scanner.HypervisorLaunchType, null, 1)];

    public TpmInfo? TpmState { get; set; } = new("2.0, 0, 1.59", Enabled: true, Activated: true);

    /// <summary>Windows drivers only; tests add the ones they need with <see cref="Driver"/>.</summary>
    public List<DriverInfo> DriverList { get; } =
    [
        Driver("ACPI", owner: "acpi.inf", company: "Microsoft Corporation", start: "Boot"),
        Driver("mouclass", owner: "msmouse.inf", company: "Microsoft Corporation"),
    ];

    /// <summary>Installed services that are not drivers; none until a test adds them.</summary>
    public List<ServiceInfo> ServiceList { get; } = [];

    /// <summary>Files <see cref="WindowsSigned"/> reports as signed by Windows.</summary>
    public HashSet<string> SignedByWindows { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Every list of files <see cref="WindowsSigned"/> was asked about.</summary>
    public List<string[]> SignatureChecks { get; } = [];

    /// <summary>The Windows default class filters.</summary>
    public List<DeviceFilter> Filters { get; } = [new("every mouse", "mouclass", Upper: true)];

    public List<NetworkComponent> Network { get; } = [new("ms_tcpip", "nettcpip.inf", "Tcpip"), new("ms_pacer", "netpacer.inf", "Psched")];

    /// <summary>A wired adapter carrying internet traffic, with Windows' own bindings; null: nothing routes there.</summary>
    public AdapterBindings? Adapter { get; set; } = new("Ethernet", "Realtek Gaming GbE Family Controller",
    [
        new("ms_tcpip", "Internet Protocol Version 4 (TCP/IPv4)", "Transport", Enabled: true),
        new("ms_pacer", "QoS Packet Scheduler", "Filter", Enabled: true),
    ]);

    /// <summary>A 240 Hz monitor running at 240 Hz.</summary>
    public List<DisplayInfo> Screens { get; } = [new("LG ULTRAGEAR", @"\\.\DISPLAY1", "DisplayPort", 1920, 1080, 240.0, 240)];

    /// <summary>Off, as on a PC that never turned it on.</summary>
    public bool? MemoryIntegrity { get; set; } = false;

    /// <summary>When Windows last started.</summary>
    public DateTimeOffset Started { get; set; } = new(2026, 10, 28, 10, 0, 0, TimeSpan.Zero);

    /// <summary>When HKLM keys were last written (null: missing); any other key a day before <see cref="Started"/>.</summary>
    public Dictionary<string, DateTimeOffset?> Written { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Thrown by <see cref="SystemMitigations"/>, to test a check that fails.</summary>
    public Exception? MitigationsFailure { get; set; }

    /// <summary>Thrown by <see cref="BootElements"/>.</summary>
    public Exception? BootFailure { get; set; }

    /// <summary>Thrown by <see cref="Services"/>, as when the service manager refuses the list to this account.</summary>
    public Exception? ServicesFailure { get; set; }

    public int BootReads { get; private set; }

    public IReadOnlyDictionary<string, string> SystemMitigations() => MitigationsFailure is null ? Mitigations : throw MitigationsFailure;

    public IReadOnlyDictionary<string, string> TcpAutoTuning() => AutoTuning;

    public IReadOnlyList<BootElement> BootElements(IReadOnlyCollection<uint> types)
    {
        BootReads++;
        return BootFailure is null ? Boot.Where(e => types.Contains(e.Type)).ToList() : throw BootFailure;
    }

    public TpmInfo? Tpm() => TpmState;

    public IReadOnlyList<DriverInfo> Drivers() => DriverList;

    public IReadOnlyList<ServiceInfo> Services() => ServicesFailure is null ? ServiceList : throw ServicesFailure;

    public IReadOnlySet<string> WindowsSigned(IReadOnlyCollection<string> files)
    {
        SignatureChecks.Add([.. files]);
        return files.Where(SignedByWindows.Contains).ToHashSet(StringComparer.OrdinalIgnoreCase);
    }

    public IReadOnlyList<DeviceFilter> InputFilters() => Filters;

    public IReadOnlyList<NetworkComponent> NetworkComponents() => Network;

    public AdapterBindings? InternetAdapterBindings() => Adapter;

    public IReadOnlyList<DisplayInfo> Displays() => Screens;

    public bool? MemoryIntegrityRunning() => MemoryIntegrity;

    public DateTimeOffset LastBoot() => Started;

    public DateTimeOffset? KeyWritten(string path) => Written.TryGetValue(path, out var at) ? at : Started.AddDays(-1);

    /// <summary>A driver in System32\drivers. <paramref name="owner"/> is an installed INF unless it starts with "-" (removed).</summary>
    public static DriverInfo Driver(
        string name, string? owner = null, string? company = null, bool running = true, bool fileExists = true,
        string? version = "1.0.0.0", string start = "Manual", string? file = null) =>
        new(name, name, file ?? $@"C:\Windows\System32\drivers\{name}.sys", fileExists, company, version, running, start,
            owner is null ? [] : [new DriverOwner(owner.TrimStart('-'), Installed: !owner.StartsWith('-'))]);
}
