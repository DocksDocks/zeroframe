using System.Management;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

internal static class Wmi
{
    public static List<ManagementObject> Query(string scope, string query)
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(new ManagementScope(scope), new ObjectQuery(query));
            return searcher.Get().Cast<ManagementObject>().ToList();
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
    }

    public static string Escape(string value) => value.Replace(@"\", @"\\").Replace("'", @"\'");
}

/// <summary>Reads features through WMI (works unelevated); changes them with the DISM cmdlets.</summary>
public sealed class WindowsOptionalFeatures : IOptionalFeatures
{
    public FeatureState Get(string name)
    {
        var rows = Wmi.Query(@"root\cimv2", $"SELECT InstallState FROM Win32_OptionalFeature WHERE Name = '{Wmi.Escape(name)}'");
        var row = rows.FirstOrDefault();
        return row is null ? FeatureState.Absent : ReadInstallState(row["InstallState"] as uint?);
    }

    internal static FeatureState ReadInstallState(uint? state) => state switch
    {
        1 => FeatureState.Enabled,
        2 => FeatureState.Disabled,
        3 => FeatureState.Absent,
        _ => FeatureState.Unknown,
    };

    public void Set(string name, bool enabled) => PowerShellRunner.Run(enabled
        ? $"Enable-WindowsOptionalFeature -Online -FeatureName {PowerShellRunner.Quote(name)} -All -NoRestart | Out-Null"
        : $"Disable-WindowsOptionalFeature -Online -FeatureName {PowerShellRunner.Quote(name)} -NoRestart | Out-Null",
        TimeSpan.FromMinutes(10));
}

/// <summary>
/// "Allow the computer to turn off this device to save power", through root\wmi MSPower_DeviceEnable.
/// This is the same WMI set request Device Manager's Power Management tab sends.
/// </summary>
public sealed class WindowsDevicePower : IDevicePower
{
    public IReadOnlyList<DevicePowerEntry> List() =>
        Wmi.Query(@"root\wmi", "SELECT InstanceName, Enable FROM MSPower_DeviceEnable")
            .Select(o => new DevicePowerEntry((string)o["InstanceName"], (bool)o["Enable"]))
            .ToList();

    public void Set(string instanceName, bool enabled)
    {
        var match = Wmi.Query(@"root\wmi", $"SELECT * FROM MSPower_DeviceEnable WHERE InstanceName = '{Wmi.Escape(instanceName)}'")
            .FirstOrDefault() ?? throw new InvalidOperationException($"Device {instanceName} not found.");
        match["Enable"] = enabled;
        try
        {
            match.Put();
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
    }
}

public sealed class WindowsRestorePoints(IRegistry registry) : IRestorePoints
{
    private const string SettingsKey = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore";
    private const string Frequency = "SystemRestorePointCreationFrequency";
    private const uint ModifySettings = 12;
    private const uint BeginSystemChange = 100;

    public void Create(string description)
    {
        // Windows silently skips the point if one exists from the last 24 hours, unless the frequency is 0.
        var previous = registry.Get(RegHive.HKLM, SettingsKey, Frequency);
        registry.Set(RegHive.HKLM, SettingsKey, Frequency, RegValue.Dword(0));
        try
        {
            using var restore = new ManagementClass(new ManagementScope(@"\\.\root\default"), new ManagementPath("SystemRestore"), null);
            using var input = restore.GetMethodParameters("CreateRestorePoint");
            input["Description"] = description;
            input["RestorePointType"] = ModifySettings;
            input["EventType"] = BeginSystemChange;
            using var output = restore.InvokeMethod("CreateRestorePoint", input, null);
            var result = Convert.ToUInt32(output["ReturnValue"]);
            if (result != 0)
                throw new InvalidOperationException(
                    $"System Restore returned 0x{result:X8}. Turn on System Protection for drive C: (Create a restore point → Configure) and try again.");
        }
        finally
        {
            if (previous is null)
                registry.Delete(RegHive.HKLM, SettingsKey, Frequency);
            else
                registry.Set(RegHive.HKLM, SettingsKey, Frequency, previous);
        }
    }
}
