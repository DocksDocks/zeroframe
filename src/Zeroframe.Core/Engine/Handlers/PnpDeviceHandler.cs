using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="WasEnabled">On when the session started, so the session turned it off and turns it on again.</param>
public sealed record DeviceWas(string InstanceId, bool WasEnabled);

public sealed record PnpDeviceSnapshot(DeviceWas[] Devices);

/// <summary>
/// Turns a device off for a game session, as Device Manager's Disable does but only until Windows restarts, and on again
/// after. Each change is checked: Windows must report the device disabled (Code 22), and then no longer disabled.
/// </summary>
public sealed class PnpDeviceHandler(PlatformContext platform) : OperationHandler<PnpDeviceOp, PnpDeviceSnapshot>(platform), IOwnershipCheck
{
    public override string Describe(PnpDeviceOp op) => $"Device {op.HardwareId}: off for the game session";

    public override OpEvaluation Evaluate(PnpDeviceOp op)
    {
        var devices = Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid);
        if (devices.Count == 0)
            return OpEvaluation.NotApplicable("Not on this PC");
        var on = devices.Count(d => !d.Disabled);
        return OpEvaluation.Of(on == 0, on == 0 ? "off" : $"{on} of {devices.Count} on", "off");
    }

    public override PnpDeviceSnapshot Capture(PnpDeviceOp op) =>
        new([.. Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid).Select(d => new DeviceWas(d.InstanceId, !d.Disabled))]);

    public override void Apply(PnpDeviceOp op)
    {
        var turnedOff = new List<string>();
        foreach (var device in Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid).Where(d => !d.Disabled))
        {
            Platform.DeviceControl.Disable(device.InstanceId);
            turnedOff.Add(device.InstanceId);
        }
        // CR_SUCCESS alone isn't proof: a driver can veto, and the device stays on.
        var still = Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid).Where(d => turnedOff.Contains(d.InstanceId) && !d.Disabled).ToList();
        if (still.Count > 0)
            throw new InvalidOperationException($"Windows didn't turn off {string.Join(", ", still.Select(d => d.InstanceId))}.");
    }

    /// <summary>
    /// Turns on each device that was on and that is still disabled; one gone since, or turned on already, is left as it is.
    /// </summary>
    public override void Restore(PnpDeviceOp op, PnpDeviceSnapshot snapshot)
    {
        var turnedOn = new List<string>();
        foreach (var device in StillOff(op, snapshot))
        {
            Platform.DeviceControl.Enable(device.InstanceId);
            turnedOn.Add(device.InstanceId);
        }
        var still = Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid).Where(d => turnedOn.Contains(d.InstanceId) && d.Disabled).ToList();
        if (still.Count > 0)
            throw new InvalidOperationException($"Windows didn't turn on {string.Join(", ", still.Select(d => d.InstanceId))} again.");
    }

    /// <summary>
    /// Ours while any device the session turned off is still off: Evaluate's "all off" would keep the whole change when the
    /// user turns one of several back on, and leave the others off. Restore turns on only those, so the user's stays as is.
    /// </summary>
    public bool IsStillOurs(Operation op, JsonNode? snapshot) =>
        StillOff((PnpDeviceOp)op, snapshot.Deserialize<PnpDeviceSnapshot>(ZeroframeJson.Options)
            ?? throw new InvalidOperationException("The device's journal entry has no snapshot.")).Any();

    /// <summary>The present devices that were on when the session started and are off now.</summary>
    private IEnumerable<DeviceNodeState> StillOff(PnpDeviceOp op, PnpDeviceSnapshot snapshot)
    {
        var wasOn = snapshot.Devices.Where(d => d.WasEnabled).Select(d => d.InstanceId).ToHashSet(StringComparer.OrdinalIgnoreCase);
        return Platform.DeviceControl.Find(op.HardwareId, op.ClassGuid).Where(d => d.Disabled && wasOn.Contains(d.InstanceId));
    }
}
