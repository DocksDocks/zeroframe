using System.Management;
using Zeroframe.Core.Model;
using EnumerationOptions = System.Management.EnumerationOptions;

namespace Zeroframe.Core.Platform.Windows;

internal static class Wmi
{
    public static List<ManagementObject> Query(string scope, string query)
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(new ManagementScope(scope), new ObjectQuery(query));
            using var results = searcher.Get();
            return results.Cast<ManagementObject>().ToList();
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
    }

    public static List<T> Query<T>(string scope, string query, Func<ManagementObject, T> map) =>
        Query(scope, query, map, options: null);

    public static List<T> Query<T>(string scope, string query, Func<ManagementObject, T> map, EnumerationOptions? options)
    {
        try
        {
            using var searcher = options is null
                ? new ManagementObjectSearcher(new ManagementScope(scope), new ObjectQuery(query))
                : new ManagementObjectSearcher(new ManagementScope(scope), new ObjectQuery(query), options);
            using var results = searcher.Get();
            var items = new List<T>();
            foreach (var obj in results)
            {
                using var item = (ManagementObject)obj;
                items.Add(map(item));
            }
            return items;
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
    }

    public static EnumerationOptions Context(params (string Name, object Value)[] entries)
    {
        var options = new EnumerationOptions();
        foreach (var (name, value) in entries)
            options.Context.Add(name, value);
        return options;
    }

    public static string Escape(string value) => value.Replace(@"\", @"\\").Replace("'", @"\'");
}

/// <summary>Reads features through WMI (works unelevated); changes them with the DISM cmdlets.</summary>
public sealed class WindowsOptionalFeatures : IOptionalFeatures
{
    public FeatureState Get(string name)
    {
        var rows = Wmi.Query(@"root\cimv2",
            $"SELECT InstallState FROM Win32_OptionalFeature WHERE Name = '{Wmi.Escape(name)}'",
            static o => ReadInstallState(o["InstallState"] as uint?));
        return rows.Count == 0 ? FeatureState.Absent : rows[0];
    }

    internal static FeatureState ReadInstallState(uint? state) => state switch
    {
        1 => FeatureState.Enabled,
        2 => FeatureState.Disabled,
        3 => FeatureState.Absent,
        _ => FeatureState.Unknown,
    };

    public void Set(string name, bool enabled) =>
        PowerShellRunner.Run(enabled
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
    private IReadOnlyList<DevicePowerEntry>? _entries;

    public IReadOnlyList<DevicePowerEntry> List() =>
        _entries ??= Wmi.Query(@"root\wmi", "SELECT InstanceName, Enable FROM MSPower_DeviceEnable",
            static o => new DevicePowerEntry((string)o["InstanceName"], (bool)o["Enable"]));

    public void Set(string instanceName, bool enabled)
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(
                new ManagementScope(@"root\wmi"),
                new ObjectQuery($"SELECT * FROM MSPower_DeviceEnable WHERE InstanceName = '{Wmi.Escape(instanceName)}'"));
            using var results = searcher.Get();
            var found = false;
            foreach (var obj in results)
            {
                using var match = (ManagementObject)obj;
                if (!found)
                {
                    match["Enable"] = enabled;
                    match.Put();
                    found = true;
                }
            }
            if (!found)
                throw new InvalidOperationException($"Device {instanceName} not found.");
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
        finally
        {
            _entries = null;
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
