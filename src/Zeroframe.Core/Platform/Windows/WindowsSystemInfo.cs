using System.Globalization;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

/// <param name="Caption">e.g. "Windows 11 Pro". The registry's ProductName still says "Windows 10" on Windows 11, so this comes from WMI.</param>
/// <param name="DisplayVersion">e.g. "26H2"; null when Windows doesn't say.</param>
/// <param name="Build">Build and revision, e.g. "26300.9711"; null when Windows doesn't say.</param>
public sealed record OsInfo(string Caption, string? DisplayVersion, string? Build);

/// <param name="Driver">The driver version Windows reports, e.g. "32.0.16.1088"; null when it has none.</param>
/// <param name="InstanceId">PCI device instance ID, e.g. PCI\VEN_10DE&amp;DEV_2786&amp;...</param>
public sealed record GpuInfo(string Name, string? Driver, string InstanceId);

/// <summary>What the app's overview shows about Windows itself. Nothing here needs admin.</summary>
public static class WindowsSystemInfo
{
    private const string CurrentVersion = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    public static OsInfo Os(IRegistry registry)
    {
        var caption = Wmi.Query(@"root\cimv2", "SELECT Caption FROM Win32_OperatingSystem", static o => o["Caption"] as string)
            .FirstOrDefault(c => !string.IsNullOrWhiteSpace(c)) ?? "Windows";
        caption = caption.Trim();
        if (caption.StartsWith("Microsoft ", StringComparison.OrdinalIgnoreCase))
            caption = caption["Microsoft ".Length..];

        string? Value(string name) => registry.Get(RegHive.HKLM, CurrentVersion, name)?.ToNative() switch
        {
            string s when s.Length > 0 => s,
            uint i => i.ToString(CultureInfo.InvariantCulture),
            _ => null,
        };
        var build = Value("CurrentBuild") is { } number
            ? Value("UBR") is { } revision ? $"{number}.{revision}" : number
            : null;
        return new OsInfo(caption, Value("DisplayVersion"), build);
    }

    /// <summary>Graphics cards on the PCI bus; virtual adapters, such as Parsec's, are left out.</summary>
    public static IReadOnlyList<GpuInfo> Gpus() =>
        Wmi.Query(@"root\cimv2", "SELECT Name, DriverVersion, PNPDeviceID FROM Win32_VideoController",
                static g => (Name: g["Name"] as string, Driver: g["DriverVersion"] as string, Id: g["PNPDeviceID"] as string ?? ""))
            .Where(g => g.Id.StartsWith(@"PCI\", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrWhiteSpace(g.Name))
            .Select(g => new GpuInfo(g.Name!.Trim(), string.IsNullOrWhiteSpace(g.Driver) ? null : g.Driver, g.Id))
            .ToList();

    /// <summary>
    /// Whether Memory integrity (HVCI) runs now: Win32_DeviceGuard's SecurityServicesRunning holds 2. The registry only says
    /// whether it is configured, which takes a restart. Null when Windows doesn't say.
    /// </summary>
    public static bool? MemoryIntegrityRunning() =>
        Wmi.Query(@"root\Microsoft\Windows\DeviceGuard", "SELECT SecurityServicesRunning FROM Win32_DeviceGuard",
                static o => o["SecurityServicesRunning"] is uint[] running ? running.Contains(2u) : (bool?)null)
            .FirstOrDefault();
}
