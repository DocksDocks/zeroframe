using System.Text;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>Read-only device node helpers over the configuration manager (cfgmgr32).</summary>
internal static class DevNodes
{
    // Property keys from devpkey.h.
    private static readonly Guid NameProperties = new("b725f130-47ef-101a-a5f1-02608c9eebac");
    private static readonly Guid DriverProperties = new("a8b865dd-2e3d-4094-ad97-e593a70c75d6");
    private static readonly Guid DeviceProperties = new("a45c254e-df1c-4efd-8020-67d146a850e0");
    internal static readonly DevPropKey Name = new() { FmtId = NameProperties, Pid = 10 };
    /// <summary>DEVPKEY_Device_DriverDate, a FILETIME at midnight UTC of the INF's DriverVer date.</summary>
    internal static readonly DevPropKey DriverDate = new() { FmtId = DriverProperties, Pid = 2 };
    internal static readonly DevPropKey DriverVersion = new() { FmtId = DriverProperties, Pid = 3 };
    internal static readonly DevPropKey DriverInfPath = new() { FmtId = DriverProperties, Pid = 5 };
    /// <summary>DEVPKEY_Device_DriverProvider: the Provider directive of the driver's INF, e.g. "Advanced Micro Devices Inc.".</summary>
    internal static readonly DevPropKey DriverProvider = new() { FmtId = DriverProperties, Pid = 9 };
    internal static readonly DevPropKey HardwareIds = new() { FmtId = DeviceProperties, Pid = 3 };
    internal static readonly DevPropKey CompatibleIds = new() { FmtId = DeviceProperties, Pid = 4 };
    /// <summary>DEVPKEY_Device_Class and DEVPKEY_Device_ClassGuid: the setup class the driver's INF names.</summary>
    internal static readonly DevPropKey Class = new() { FmtId = DeviceProperties, Pid = 9 };
    internal static readonly DevPropKey ClassGuid = new() { FmtId = DeviceProperties, Pid = 10 };

    /// <summary>Instance IDs of the present devices one enumerator ("PCI", "USB", "ACPI") lists.</summary>
    internal static List<string> PresentDevices(string enumerator) =>
        PresentDevices(enumerator, CmGetIdListFilterEnumerator, $"list {enumerator} devices");

    /// <summary>Instance IDs of the present devices of one setup class.</summary>
    internal static List<string> PresentDevices(Guid classGuid) =>
        PresentDevices(classGuid.ToString("B"), CmGetIdListFilterClass, $"list the devices of class {classGuid:B}");

    private static unsafe List<string> PresentDevices(string filter, uint by, string action)
    {
        var flags = by | CmGetIdListFilterPresent;
        while (true)
        {
            Check(CM_Get_Device_ID_List_Size(out var length, filter, flags), action);
            var buffer = new char[length];
            uint cr;
            fixed (char* chars = buffer)
                cr = CM_Get_Device_ID_List(filter, chars, length, flags);
            // A device arrived between the two calls.
            if (cr == CrBufferSmall)
                continue;
            Check(cr, action);
            return new string(buffer).Split('\0', StringSplitOptions.RemoveEmptyEntries).ToList();
        }
    }

    /// <summary>The device node; with <paramref name="unplugged"/>, also one that is installed but not present.</summary>
    internal static uint? Locate(string instanceId, bool unplugged = false) =>
        CM_Locate_DevNode(out var node, instanceId, unplugged ? CmLocateDevNodePhantom : CmLocateDevNodeNormal) switch
        {
            CrSuccess => node,
            CrNoSuchDevNode => null,
            var cr => throw Failure(cr, $"find {instanceId}"),
        };

    internal static string? ReadString(uint node, in DevPropKey key) =>
        Property(node, key, DevPropTypeString) is { } data && Encoding.Unicode.GetString(data).TrimEnd('\0') is { Length: > 0 } text ? text : null;

    /// <summary>A REG_MULTI_SZ-style list such as the compatible IDs; empty when the device has none.</summary>
    internal static string[] ReadStrings(uint node, in DevPropKey key) =>
        Property(node, key, DevPropTypeStringList) is { } data
            ? Encoding.Unicode.GetString(data).Split('\0', StringSplitOptions.RemoveEmptyEntries)
            : [];

    internal static uint? ReadUInt32(uint node, in DevPropKey key) =>
        Property(node, key, DevPropTypeUint32) is { Length: >= 4 } data ? BitConverter.ToUInt32(data) : null;

    internal static DateTimeOffset? ReadFileTime(uint node, in DevPropKey key) =>
        Property(node, key, DevPropTypeFileTime) is { Length: >= 8 } data ? DateTimeOffset.FromFileTime(BitConverter.ToInt64(data)) : null;

    internal static Guid? ReadGuid(uint node, in DevPropKey key) =>
        Property(node, key, DevPropTypeGuid) is { Length: >= 16 } data ? new Guid(data.AsSpan(0, 16)) : null;

    /// <summary>Device Manager's problem code (CM_PROB_*), or null when the device works (or isn't present).</summary>
    internal static uint? Problem(uint node) =>
        CM_Get_DevNode_Status(out var status, out var problem, node, 0) == CrSuccess && (status & DnHasProblem) != 0 ? problem : null;

    /// <summary>The property's bytes, or null when the device doesn't have it (or has it as another type).</summary>
    internal static unsafe byte[]? Property(uint node, in DevPropKey key, uint type)
    {
        uint size = 0;
        var cr = CM_Get_DevNode_Property(node, key, out _, null, ref size, 0);
        // CR_SUCCESS with no buffer means an empty value.
        if (cr is CrNoSuchValue or CrNoSuchDevNode or CrSuccess)
            return null;
        if (cr != CrBufferSmall)
            throw Failure(cr, "read a device property");
        var data = new byte[size];
        uint actual;
        fixed (byte* buffer = data)
            cr = CM_Get_DevNode_Property(node, key, out actual, buffer, ref size, 0);
        if (cr is CrNoSuchValue or CrNoSuchDevNode)
            return null;
        Check(cr, "read a device property");
        return actual == type ? data : null;
    }

    /// <summary>
    /// The data of each resource of one type (ResType_*) Windows assigned the device, in its allocated configuration;
    /// empty when nothing is assigned (a bridge without that resource, or a device that hasn't started).
    /// </summary>
    internal static unsafe List<byte[]> Resources(uint node, uint resourceType, string action)
    {
        var cr = CM_Get_First_Log_Conf(out var config, node, AllocLogConf);
        if (cr is CrNoMoreLogConf or CrNoSuchDevNode)
            return [];
        Check(cr, action);
        var resources = new List<byte[]>();
        var current = config;
        try
        {
            while (CM_Get_Next_Res_Des(out var next, current, resourceType, 0, 0) is var result && result != CrNoMoreResDes)
            {
                Check(result, action);
                if (current != config)
                    CM_Free_Res_Des_Handle(current);
                current = next;
                Check(CM_Get_Res_Des_Data_Size(out var size, current, 0), action);
                var data = new byte[size];
                if (size > 0)
                {
                    fixed (byte* buffer = data)
                        Check(CM_Get_Res_Des_Data(current, buffer, size, 0), action);
                }
                resources.Add(data);
            }
        }
        finally
        {
            if (current != config)
                CM_Free_Res_Des_Handle(current);
            CM_Free_Log_Conf_Handle(config);
        }
        return resources;
    }

    internal static void Check(uint cr, string action)
    {
        if (cr != CrSuccess)
            throw Failure(cr, action);
    }

    internal static Exception Failure(uint cr, string action) => cr == CrAccessDenied
        ? new UnauthorizedAccessException($"Windows refused to {action}: that needs admin.")
        : new InvalidOperationException($"Couldn't {action} (CONFIGRET 0x{cr:X2}).");
}
