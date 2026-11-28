using System.ComponentModel;
using System.Runtime.InteropServices;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// MDM enrollment (mdmregistration), Microsoft Entra join and domain join (netapi32), as Windows reports them. Reads only,
/// and only the yes or no: never the user's name, the tenant, the domain's name or the join's certificate.
/// </summary>
public sealed class WindowsManagement : IManagement
{
    public bool EnrolledInMdm()
    {
        var hr = IsDeviceRegisteredWithManagement(out var registered, 0, 0);
        return hr == 0 ? registered : throw Marshal.GetExceptionForHR(hr) ?? new InvalidOperationException($"IsDeviceRegisteredWithManagement failed (0x{hr:X8}).");
    }

    public bool JoinedToEntra()
    {
        var hr = NetGetAadJoinInformation(null, out var info);
        try
        {
            // Learn documents S_OK only; a PC joined to nothing here returned S_FALSE with no information.
            if (hr < 0)
                throw Marshal.GetExceptionForHR(hr) ?? new InvalidOperationException($"NetGetAadJoinInformation failed (0x{hr:X8}).");
            return info != 0 && Marshal.ReadInt32(info) == DeviceJoin;
        }
        finally
        {
            if (info != 0)
                NetFreeAadJoinInformation(info);
        }
    }

    public bool JoinedToDomain()
    {
        var error = NetGetJoinInformation(null, out var name, out var status);
        try
        {
            return error == 0 ? status == DomainJoin : throw new Win32Exception((int)error, "Can't read whether this PC is joined to a domain.");
        }
        finally
        {
            if (name != 0)
                _ = NetApiBufferFree(name);
        }
    }
}
