using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Turns a device off and on through the configuration manager, as Device Manager's Disable and Enable do, but never
/// across a restart. Listing works without admin; disabling and enabling need it.
/// </summary>
public sealed class WindowsDeviceControl : IDeviceControl
{
    /// <summary>
    /// The flags every disable passes: no dialog when it fails, and never CM_DISABLE_PERSIST, so Windows enables the device
    /// again at the next restart (https://learn.microsoft.com/en-us/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_disable_devnode).
    /// </summary>
    internal const uint DisableFlags = CmDisableUiNotOk;

    public IReadOnlyList<DeviceNodeState> Find(string hardwareId, Guid classGuid)
    {
        var found = new List<DeviceNodeState>();
        foreach (var id in DevNodes.PresentDevices(classGuid))
        {
            // Gone between the list and now.
            if (DevNodes.Locate(id) is not { } node)
                continue;
            if (DevNodes.ReadStrings(node, DevNodes.HardwareIds).Contains(hardwareId, StringComparer.OrdinalIgnoreCase))
                found.Add(new DeviceNodeState(id, DevNodes.Problem(node)));
        }
        return found;
    }

    public void Disable(string instanceId) =>
        DevNodes.Check(CM_Disable_DevNode(Require(instanceId), DisableFlags), $"turn off {instanceId}");

    public void Enable(string instanceId) =>
        DevNodes.Check(CM_Enable_DevNode(Require(instanceId), 0), $"turn on {instanceId}");

    private static uint Require(string instanceId) =>
        DevNodes.Locate(instanceId) ?? throw new InvalidOperationException($"{instanceId} isn't present.");
}
