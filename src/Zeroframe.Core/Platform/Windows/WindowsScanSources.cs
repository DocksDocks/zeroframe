using System.Diagnostics;
using System.Globalization;
using System.Management;
using System.Security;
using System.ServiceProcess;
using Microsoft.Win32;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Platform.Windows;

public sealed class WindowsScanSources : IScanSources
{
    // {current}: the well-known alias for the running OS's boot entry.
    private const string CurrentBootEntry = "{fa926493-6f1c-4193-a414-58f0b2456d1e}";

    private sealed record BootRow(uint Type, bool? Boolean, string? Integer);

    public IReadOnlyDictionary<string, string> SystemMitigations() =>
        PowerShellRunner.RunJson<Dictionary<string, string>>("""
            $m = Get-ProcessMitigation -System
            ConvertTo-Json -Compress -InputObject @{
              'Cfg.Enable' = "$($m.Cfg.Enable)"; 'Dep.Enable' = "$($m.Dep.Enable)";
              'Aslr.BottomUp' = "$($m.Aslr.BottomUp)"; 'Aslr.HighEntropy' = "$($m.Aslr.HighEntropy)";
              'Sehop.Enable' = "$($m.Sehop.Enable)"; 'Heap.TerminateOnError' = "$($m.Heap.TerminateOnError)" }
            """);

    public IReadOnlyDictionary<string, string> TcpAutoTuning()
    {
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        // Disabled is enum value 0, so test for null rather than truthiness.
        foreach (var (name, level) in Wmi.Query(@"root\StandardCimv2",
            "SELECT SettingName, AutoTuningLevelLocal FROM MSFT_NetTCPSetting",
            static o => (Name: o["SettingName"] as string, Level: o["AutoTuningLevelLocal"])))
        {
            if (name is not null && level is not null)
                map[name] = FormatAutoTuningLevel(Convert.ToByte(level, CultureInfo.InvariantCulture));
        }
        return map;
    }

    // NetTCPSetting.AutoTuningLevelLocal enum from MSFT_NetTCPSetting.cdxml.
    internal static string FormatAutoTuningLevel(byte value) => value switch
    {
        0 => "Disabled",
        1 => "HighlyRestricted",
        2 => "Restricted",
        3 => "Normal",
        4 => "Experimental",
        _ => value.ToString(CultureInfo.InvariantCulture),
    };

    public IReadOnlyList<BootElement> BootElements(IReadOnlyCollection<uint> types)
    {
        // WMI BCD provider (root\WMI BcdStore), so nothing depends on bcdedit's localized output.
        // GetElement fails or returns false for an element that isn't set; both mean "not set".
        var list = string.Join(", ", types.Select(t => "0x" + t.ToString("X8", CultureInfo.InvariantCulture)));
        var rows = PowerShellRunner.RunJson<BootRow[]>($$"""
            $open = Invoke-CimMethod -Namespace root\WMI -ClassName BcdStore -MethodName OpenStore -Arguments @{ File = '' }
            if (-not $open.ReturnValue) { throw 'Could not open the boot configuration.' }
            $entry = Invoke-CimMethod -InputObject $open.Store -MethodName OpenObject -Arguments @{ Id = '{{CurrentBootEntry}}' }
            if (-not $entry.ReturnValue) { throw 'Could not open the current boot entry.' }
            $rows = @(foreach ($type in @({{list}})) {
              try { $result = Invoke-CimMethod -InputObject $entry.Object -MethodName GetElement -Arguments @{ Type = [uint32]$type } } catch { continue }
              if ($result.ReturnValue -and $result.Element) {
                $integer = $result.Element.Integer
                @{ type = [uint32]$type; boolean = $result.Element.Boolean; integer = $(if ($null -ne $integer) { "$integer" } else { $null }) }
              }
            })
            ConvertTo-Json -Compress -InputObject $rows
            """);
        return rows.Select(r => new BootElement(
                r.Type,
                r.Boolean,
                ulong.TryParse(r.Integer, NumberStyles.Integer, CultureInfo.InvariantCulture, out var n) ? n : null))
            .ToList();
    }

    public TpmInfo? Tpm() =>
        Wmi.Query(@"root\cimv2\security\microsofttpm",
            "SELECT SpecVersion, IsEnabled_InitialValue, IsActivated_InitialValue FROM Win32_Tpm",
            static o => new TpmInfo(
                o["SpecVersion"] as string ?? "",
                o["IsEnabled_InitialValue"] is true,
                o["IsActivated_InitialValue"] is true))
            .FirstOrDefault();

    public IReadOnlyList<DriverInfo> Drivers()
    {
        var windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        using var services = Registry.LocalMachine.OpenSubKey(ServicesKey) ?? throw new InvalidOperationException("Can't read the service list.");
        var drivers = new List<DriverInfo>();
        foreach (var device in ServiceController.GetDevices())
        {
            using (device)
            using (var key = OpenOrNull(services, device.ServiceName))
            {
                // A key Windows locks down (or one removed since the listing) is left out rather than failing the rest.
                if (key is null)
                    continue;
                var file = DriverPath(key.GetValue("ImagePath", null, RegistryValueOptions.DoNotExpandEnvironmentNames) as string, device.ServiceName, windows);
                var exists = File.Exists(file);
                var info = exists ? VersionInfo(file) : null;
                // "*" (seen next to NVIDIA's oem INF) names no package. Removed VirtualBox drivers kept their
                // driver store folder names with a leading "!", so it is dropped and the folder checked instead.
                var owners = (key.GetValue("Owners") as string[] ?? [])
                    .Select(o => o.Trim().TrimStart('!'))
                    .Where(o => o.Length > 0 && o != "*")
                    .Select(o => new DriverOwner(o, PackageExists(o, windows)))
                    .ToList();
                drivers.Add(new DriverInfo(
                    device.ServiceName, device.DisplayName, file, exists,
                    info?.CompanyName?.Trim() is { Length: > 0 } company ? company : null,
                    info is not null && (info.FileMajorPart > 0 || info.FileMinorPart > 0)
                        ? $"{info.FileMajorPart}.{info.FileMinorPart}.{info.FileBuildPart}.{info.FilePrivatePart}"
                        : null,
                    device.Status is not ServiceControllerStatus.Stopped,
                    StartType(device),
                    owners));
            }
        }
        return drivers;
    }

    /// <summary>The subkey, or null when it is missing or Windows denies reading it.</summary>
    internal static RegistryKey? OpenOrNull(RegistryKey parent, string name)
    {
        try
        {
            return parent.OpenSubKey(name);
        }
        catch (SecurityException)
        {
            return null;
        }
    }

    // StartType opens the service for its configuration, which a service's own permissions can deny.
    private static string StartType(ServiceController device)
    {
        try
        {
            return device.StartType.ToString();
        }
        catch (InvalidOperationException)
        {
            return "Unknown";
        }
    }

    public IReadOnlyList<ServiceInfo> Services()
    {
        var controllers = ServiceController.GetServices();
        var installed = new List<(string Name, string DisplayName)>(controllers.Length);
        try
        {
            foreach (var service in controllers)
                installed.Add((service.ServiceName, service.DisplayName));
        }
        finally
        {
            foreach (var service in controllers)
                service.Dispose();
        }
        return Services(installed, new WindowsRegistry());
    }

    internal static IReadOnlyList<ServiceInfo> Services(IEnumerable<(string Name, string DisplayName)> installed, IRegistry registry)
    {
        var services = new List<ServiceInfo>();
        foreach (var (name, displayName) in installed)
            services.Add(new ServiceInfo(name, displayName, StartOrNull(registry, name)));
        return services;
    }

    // A key that Windows locks, or a key removed after the listing, gives no start type and does not stop the other reads.
    private static ServiceStart? StartOrNull(IRegistry registry, string name)
    {
        try
        {
            return WindowsServices.TryReadStart(registry, name, out var start) ? start : null;
        }
        catch (Exception e) when (e is SecurityException or UnauthorizedAccessException or IOException)
        {
            return null;
        }
    }

    public IReadOnlySet<string> WindowsSigned(IReadOnlyCollection<string> files)
    {
        if (files.Count == 0)
            return new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        // Inbox drivers are signed through Windows' catalogs, which only WinVerifyTrust's catalog lookup (here via the cmdlet) checks.
        var list = string.Join(", ", files.Select(PowerShellRunner.Quote));
        var signed = PowerShellRunner.RunJson<string[]>($$"""
            # A file that can't be read (gone since it was listed) just counts as not signed by Windows.
            $paths = @(Get-AuthenticodeSignature -LiteralPath @({{list}}) -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Valid' -and $_.IsOSBinary } | ForEach-Object { $_.Path })
            ConvertTo-Json -Compress -InputObject $paths
            """);
        return signed.ToHashSet(StringComparer.OrdinalIgnoreCase);
    }

    public IReadOnlyList<DeviceFilter> InputFilters() => InputFilters(new WindowsRegistry());

    /// <summary>
    /// The input classes' filters, then each device's: every device on the USB and HID enumerators, and under the others
    /// (ROOT, SWD, or a vendor's own bus driver's) each device of an input class.
    /// </summary>
    internal static IReadOnlyList<DeviceFilter> InputFilters(IRegistry registry)
    {
        var filters = new List<DeviceFilter>();
        foreach (var (name, guid) in InputClasses)
            AddFilters(filters, registry, $@"{ClassKey}\{guid}", $"every {name}");
        foreach (var enumerator in SubKeysOrNone(registry, EnumKey))
        {
            var everyDevice = enumerator.Equals("USB", StringComparison.OrdinalIgnoreCase) || enumerator.Equals("HID", StringComparison.OrdinalIgnoreCase);
            foreach (var deviceId in SubKeysOrNone(registry, $@"{EnumKey}\{enumerator}"))
            {
                foreach (var instanceId in SubKeysOrNone(registry, $@"{EnumKey}\{enumerator}\{deviceId}"))
                {
                    var instance = $@"{EnumKey}\{enumerator}\{deviceId}\{instanceId}";
                    try
                    {
                        var setupClass = Text(registry, instance, "ClassGUID");
                        if (!everyDevice && !InputClasses.Any(c => c.Guid.Equals(setupClass, StringComparison.OrdinalIgnoreCase)))
                            continue;
                        // DeviceDesc reads like "@input.inf,%hid_device%;USB Input Device": the text after the last ';' is the name.
                        var label = Text(registry, instance, "FriendlyName") ?? Text(registry, instance, "DeviceDesc")?.Split(';')[^1];
                        AddFilters(filters, registry, instance, $"{label ?? deviceId} ({enumerator}\\{deviceId})");
                    }
                    catch (SecurityException)
                    {
                        // A key Windows locks down is left out rather than failing the rest.
                    }
                }
            }
        }
        return filters;
    }

    // A key Windows locks down has nothing to walk, as one removed since the listing.
    private static IReadOnlyList<string> SubKeysOrNone(IRegistry registry, string path)
    {
        try
        {
            return registry.SubKeyNames(RegHive.HKLM, path);
        }
        catch (SecurityException)
        {
            return [];
        }
    }

    private static string? Text(IRegistry registry, string path, string name) => registry.Get(RegHive.HKLM, path, name)?.ToNative() as string;

    public IReadOnlyList<NetworkComponent> NetworkComponents()
    {
        var components = new List<NetworkComponent>();
        foreach (var guid in NetworkClasses)
        {
            using var classKey = Registry.LocalMachine.OpenSubKey($@"{NetworkKey}\{guid}");
            foreach (var id in classKey?.GetSubKeyNames() ?? [])
            {
                using var key = OpenOrNull(classKey!, id);
                if (key?.GetValue("ComponentId") is not string componentId)
                    continue;
                using var ndi = OpenOrNull(key, "Ndi");
                components.Add(new NetworkComponent(componentId, key.GetValue("InfPath") as string, ndi?.GetValue("Service") as string));
            }
        }
        return components;
    }

    public AdapterBindings? InternetAdapterBindings()
    {
        if (WindowsChecklistSources.InternetInterface() is not { } index)
            return null;
        var adapters = Wmi.Query(@"root\StandardCimv2",
            $"SELECT Name, InterfaceDescription FROM MSFT_NetAdapter WHERE InterfaceIndex = {index}",
            static o => (Name: o["Name"] as string ?? "", Description: o["InterfaceDescription"] as string ?? ""),
            Wmi.Context(("IncludeHidden", true)));
        if (adapters.Count == 0)
            return null;
        var adapter = adapters[0];
        // IncludeHidden + AllBindings match Get-NetAdapterBinding -AllBindings -IncludeHidden, which includes the hidden
        // bindings (WFP and NDIS capture filters, say) that the adapter's Networking tab leaves out.
        var bindings = Wmi.Query(@"root\StandardCimv2",
            $"SELECT ComponentID, DisplayName, ComponentClassName, Enabled FROM MSFT_NetAdapterBindingSettingData WHERE InterfaceDescription = '{Wmi.Escape(adapter.Description)}'",
            static o => new NetworkBinding(
                o["ComponentID"] as string ?? "",
                o["DisplayName"] as string ?? "",
                o["ComponentClassName"] as string ?? "",
                o["Enabled"] is true),
            Wmi.Context(("IncludeHidden", true), ("AllBindings", true)));
        return new AdapterBindings(adapter.Name, adapter.Description, bindings);
    }

    public IReadOnlyList<DisplayInfo> Displays() => WindowsDisplays.Read();

    public bool? MemoryIntegrityRunning() => WindowsSystemInfo.MemoryIntegrityRunning();

    public DateTimeOffset LastBoot() =>
        Wmi.Query(@"root\cimv2", "SELECT LastBootUpTime FROM Win32_OperatingSystem", static o => o["LastBootUpTime"] as string)
            .FirstOrDefault(t => !string.IsNullOrWhiteSpace(t)) is { } text
            // A DMTF datetime, converted to this PC's time zone.
            ? new DateTimeOffset(ManagementDateTimeConverter.ToDateTime(text))
            : throw new InvalidOperationException("Windows didn't say when it last started.");

    public DateTimeOffset? KeyWritten(string path)
    {
        using var key = Registry.LocalMachine.OpenSubKey(path);
        if (key is null)
            return null;
        var error = NativeMethods.RegQueryInfoKey(key.Handle.DangerousGetHandle(), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, out var written);
        return error == 0
            ? DateTimeOffset.FromFileTime(written)
            : throw new InvalidOperationException($"Couldn't read when the registry key {path} was written (error {error}).");
    }

    private const string ServicesKey = @"SYSTEM\CurrentControlSet\Services";
    private const string ClassKey = @"SYSTEM\CurrentControlSet\Control\Class";
    private const string EnumKey = @"SYSTEM\CurrentControlSet\Enum";
    private const string NetworkKey = @"SYSTEM\CurrentControlSet\Control\Network";

    // Device setup classes from devguid.h.
    private static readonly (string Name, string Guid)[] InputClasses =
    [
        ("mouse", "{4d36e96f-e325-11ce-bfc1-08002be10318}"),
        ("keyboard", "{4d36e96b-e325-11ce-bfc1-08002be10318}"),
        ("HID device", "{745a17a0-74d3-11d0-b6fe-00a0c90f57da}"),
        ("USB controller and hub", "{36fc9e60-c465-11cf-8056-444553540000}"),
    ];

    // Network services (filters), transports (protocols) and clients.
    private static readonly string[] NetworkClasses =
    [
        "{4d36e974-e325-11ce-bfc1-08002be10318}",
        "{4d36e975-e325-11ce-bfc1-08002be10318}",
        "{4d36e973-e325-11ce-bfc1-08002be10318}",
    ];

    private static void AddFilters(List<DeviceFilter> filters, IRegistry registry, string key, string device)
    {
        foreach (var (value, upper) in new[] { ("UpperFilters", true), ("LowerFilters", false) })
        {
            foreach (var service in registry.Get(RegHive.HKLM, key, value)?.ToNative() as string[] ?? [])
            {
                if (!string.IsNullOrWhiteSpace(service))
                    filters.Add(new DeviceFilter(device, service.Trim(), upper));
            }
        }
    }

    /// <summary>The full path of a service's driver file, from its ImagePath in any of the forms Windows accepts.</summary>
    internal static string DriverPath(string? imagePath, string service, string windows)
    {
        var path = string.IsNullOrWhiteSpace(imagePath) ? $@"System32\drivers\{service}.sys" : imagePath.Trim().Trim('"');
        if (path.StartsWith(@"\??\", StringComparison.Ordinal))
            path = path[4..];
        if (path.StartsWith(@"\SystemRoot\", StringComparison.OrdinalIgnoreCase))
            path = path[@"\SystemRoot\".Length..];
        path = Environment.ExpandEnvironmentVariables(path);
        // Relative paths (system32\drivers\x.sys) are relative to the Windows folder.
        if (!Path.IsPathRooted(path))
            return Path.Combine(windows, path);
        try
        {
            return Path.GetFullPath(path);
        }
        catch (ArgumentException)
        {
            return path; // an embedded NUL: File.Exists then says false
        }
    }

    private static FileVersionInfo? VersionInfo(string file)
    {
        try
        {
            return FileVersionInfo.GetVersionInfo(file);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    // Owners name a published INF (in %windir%\INF) or a driver store folder.
    private static bool PackageExists(string owner, string windows) =>
        owner.EndsWith(".inf", StringComparison.OrdinalIgnoreCase)
            ? File.Exists(Path.Combine(windows, "INF", owner))
            : Directory.Exists(Path.Combine(windows, @"System32\DriverStore\FileRepository", owner));
}
