using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Previous">Adapter name → value before the change.</param>
public sealed record NetAdapterPropertySnapshot(Dictionary<string, string?> Previous);

/// <summary>Each adapter the change sets is a registry write of its own (<see cref="IReportsRegistryWrites"/>), named by the adapter.</summary>
public sealed class NetAdapterPropertyHandler(PlatformContext platform)
    : OperationHandler<NetAdapterPropertyOp, NetAdapterPropertySnapshot>(platform), IReportsRegistryWrites
{
    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    public override string Describe(NetAdapterPropertyOp op) =>
        $"Network adapter property {op.Keyword} = {op.Value}" + (op.Adapter is null ? "" : $" on {op.Adapter}");

    public override OpEvaluation Evaluate(NetAdapterPropertyOp op)
    {
        var targets = Targets(Platform.NetAdapters, op);
        if (targets.Count == 0)
            return OpEvaluation.NotApplicable("No adapter supports this setting");
        var current = string.Join(", ", targets.Select(p => $"{p.Adapter}: {p.Value ?? "(unset)"}"));
        return OpEvaluation.Of(targets.All(p => p.Value == op.Value), current, op.Value);
    }

    public override NetAdapterPropertySnapshot Capture(NetAdapterPropertyOp op) =>
        new(Targets(Platform.NetAdapters, op).ToDictionary(p => p.Adapter, p => p.Value));

    public override void Apply(NetAdapterPropertyOp op)
    {
        foreach (var property in Changed(Platform.NetAdapters, op))
        {
            Platform.NetAdapters.Set(property.Adapter, op.Keyword, op.Value);
            _writes?.Wrote(property.Adapter);
            // Undo can only write the driver's default where no value was (Restore).
            if (property.Value is null)
                _writes?.Inexact(property.Adapter);
        }
    }

    public override void Restore(NetAdapterPropertyOp op, NetAdapterPropertySnapshot snapshot)
    {
        var present = Platform.NetAdapters.Get(op.Keyword).ToDictionary(p => p.Adapter);
        foreach (var (adapter, previous) in snapshot.Previous)
        {
            if (!present.TryGetValue(adapter, out var property))
                continue;
            // An unset value meant the driver used its default. Older journals recorded unset as "".
            if (string.IsNullOrEmpty(previous))
            {
                // Unset again, as it was.
                if (property.Value is null)
                    _writes?.Undid(adapter);
                // Windows' adapter settings only set a value: the driver's default written in its place isn't the absence
                // Zeroframe's value replaced, so the registry backup keeps its line, whose import deletes the value.
                else if (property.Default is { } fallback && property.Value != fallback)
                    Platform.NetAdapters.Set(adapter, op.Keyword, fallback);
                continue;
            }
            if (property.Value != previous)
                Platform.NetAdapters.Set(adapter, op.Keyword, previous);
            _writes?.Undid(adapter);
        }
    }

    /// <summary>Adapters that expose the keyword and accept the target value.</summary>
    internal static List<NetAdapterProperty> Targets(INetAdapters adapters, NetAdapterPropertyOp op) =>
        adapters.Get(op.Keyword)
            .Where(p => op.Adapter is null || p.Adapter.Equals(op.Adapter, StringComparison.OrdinalIgnoreCase))
            .Where(p => p.ValidValues.Count == 0 || p.ValidValues.Contains(op.Value))
            .ToList();

    /// <summary>The adapters Apply sets the value on: those that take it and don't have it already.</summary>
    internal static IEnumerable<NetAdapterProperty> Changed(INetAdapters adapters, NetAdapterPropertyOp op) =>
        Targets(adapters, op).Where(p => p.Value != op.Value);
}

/// <param name="Enabled">Devices that were allowed to power off.</param>
public sealed record DevicePowerSnapshot(string[] Enabled);

public sealed class DevicePowerHandler(PlatformContext platform) : OperationHandler<DevicePowerOp, DevicePowerSnapshot>(platform)
{
    public override string Describe(DevicePowerOp op) => "Clear \"Allow the computer to turn off this device\" on all devices";

    public override OpEvaluation Evaluate(DevicePowerOp op)
    {
        var devices = Platform.DevicePower.List();
        if (devices.Count == 0)
            return OpEvaluation.NotApplicable("No device exposes the setting");
        var enabled = devices.Count(d => d.Enabled);
        return OpEvaluation.Of(enabled == 0, $"{enabled} of {devices.Count} devices can power off", "0 devices can power off");
    }

    public override DevicePowerSnapshot Capture(DevicePowerOp op) =>
        new(Platform.DevicePower.List().Where(d => d.Enabled).Select(d => d.InstanceName).ToArray());

    public override void Apply(DevicePowerOp op)
    {
        foreach (var device in Platform.DevicePower.List().Where(d => d.Enabled))
            Platform.DevicePower.Set(device.InstanceName, enabled: false);
    }

    public override void Restore(DevicePowerOp op, DevicePowerSnapshot snapshot)
    {
        var present = Platform.DevicePower.List().Select(d => d.InstanceName).ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var instance in snapshot.Enabled.Where(present.Contains))
            Platform.DevicePower.Set(instance, enabled: true);
    }
}

/// <param name="MsiSupported">The value before the change; null when absent.</param>
/// <param name="Keys">The deepest MSI key that existed, so undo deletes only the keys the change created.</param>
public sealed record MsiDeviceState(string InstanceId, uint? MsiSupported, MsiKeys Keys);

/// <param name="At">When the snapshot was taken, just before the change.</param>
public sealed record MsiModeSnapshot(MsiDeviceState[] Devices, DateTimeOffset At);

/// <summary>Each device the change switches is a registry write of its own (<see cref="IReportsRegistryWrites"/>), named by its instance ID.</summary>
public sealed class MsiModeHandler(PlatformContext platform) : OperationHandler<MsiModeOp, MsiModeSnapshot>(platform), IReportsRegistryWrites
{
    /// <summary>How long after the snapshot the change may still write its keys. The engine applies it right after.</summary>
    private static readonly TimeSpan ApplyTime = TimeSpan.FromMinutes(1);

    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    public override string Describe(MsiModeOp op) => "MSI mode on for display, network, audio and USB devices whose driver never set it";

    public override OpEvaluation Evaluate(MsiModeOp op)
    {
        var devices = Platform.PciDevices.List().Select(d => (Device: d, InterruptAudit.Classify(d).Status)).ToList();
        // The devices the tweak covers: ones it could switch.
        var on = devices.Where(d => d.Status == MsiStatus.On && InterruptAudit.MsiCapable(d.Device)).ToList();
        var switchable = devices.Where(d => d.Status == MsiStatus.Switchable).Select(d => d.Device.Name).ToList();
        var driverOff = devices.Where(d => d.Status == MsiStatus.DriverOff).Select(d => d.Device.Name).ToList();
        // Ones the tweak would switch once they run again.
        var notRunning = devices
            .Where(d => d.Status == MsiStatus.NotRunning && InterruptAudit.Classify(d.Device with { Problem = null }).Status == MsiStatus.Switchable)
            .Select(d => d.Device.Name).ToList();
        // A driver that can't handle MSI leaves its device unable to start after the restart.
        var failing = on.Where(d => InterruptAudit.FailedWithMsi(d.Device)).Select(d => $"{d.Device.Name} (code {d.Device.Problem})").ToList();
        var notes = new List<string>();
        if (failing.Count > 0)
            notes.Add($"Not working with MSI set: {Names(failing)}. If this tweak set it, {InterruptAudit.UndoAdvice}");
        if (driverOff.Count > 0)
            notes.Add($"Left alone, because their driver turns MSI off: {Names(driverOff)}");
        if (notRunning.Count > 0)
            notes.Add($"Left alone while disabled or not working: {Names(notRunning)}");
        var note = notes.Count == 0 ? null : string.Join(". ", notes);
        var total = on.Count + switchable.Count;
        if (total == 0)
            return OpEvaluation.NotApplicable(note ?? "No display, network, audio or USB device supports MSI");
        var current = $"MSI set on {on.Count} of {total} devices" + (switchable.Count == 0 ? "" : $" (not on {Names(switchable)})");
        return OpEvaluation.Of(switchable.Count == 0, current, $"MSI set on {total} of {total} devices", note);
    }

    // A PC often has two devices of one name, such as the board's and the graphics card's HD Audio controllers.
    private static string Names(IEnumerable<string> names) =>
        string.Join(", ", names.GroupBy(n => n).Select(g => g.Count() > 1 ? $"{g.Key} ({g.Count()})" : g.Key));

    public override MsiModeSnapshot Capture(MsiModeOp op) =>
        new(Targets(Platform.PciDevices).Select(d => new MsiDeviceState(d.InstanceId, d.MsiSupported, d.Keys)).ToArray(), DateTimeOffset.UtcNow);

    public override void Apply(MsiModeOp op)
    {
        foreach (var device in Targets(Platform.PciDevices))
        {
            Platform.PciDevices.SetMsiSupported(device.InstanceId, 1);
            _writes?.Wrote(device.InstanceId);
        }
    }

    public override void Restore(MsiModeOp op, MsiModeSnapshot snapshot)
    {
        foreach (var state in snapshot.Devices)
        {
            // Driver updates and unplugging keep a device's settings, so Zeroframe's 1 comes off then too; line-based
            // interrupts are the fallback every driver must handle. The 1 is a driver's only when the device was
            // installed again since the change (a driver update or a reinstall) and the key was written after the
            // change too: that install wrote it, as Windows doesn't write the key when a device starts.
            var setting = Platform.PciDevices.GetMsiSupported(state.InstanceId);
            // When Windows doesn't say, the key's time alone decides.
            var installedSince = setting?.Installed is not { } installed || installed > snapshot.At;
            if (setting is { Value: 1 } && !(installedSince && setting.Written > snapshot.At + ApplyTime))
            {
                Platform.PciDevices.SetMsiSupported(state.InstanceId, state.MsiSupported);
            }
            // Someone's value since, or a new driver's: Zeroframe's 1 is gone, and the keys hold that value.
            else if (setting is not null)
            {
                _writes?.Undid(state.InstanceId);
                _writes?.Undid(RegistryWrites.KeysOf(state.InstanceId));
                continue;
            }
            // Zeroframe's 1 is gone, taken off now or already, say when an earlier undo stopped after removing it. Deleting
            // the keys it made is a step of its own, which can fail with the value gone: they are taken back once it is done,
            // or left to what else they hold.
            _writes?.Undid(state.InstanceId);
            // An uninstalled device took its keys with it.
            if (state.MsiSupported is null)
                Platform.PciDevices.DeleteEmptyKeys(state.InstanceId, state.Keys);
            _writes?.Undid(RegistryWrites.KeysOf(state.InstanceId));
        }
    }

    /// <summary>The devices the op switches: those whose driver never set MSISupported, and which may get it.</summary>
    internal static List<PciDevice> Targets(IPciDevices devices) =>
        devices.List().Where(d => InterruptAudit.Classify(d).Status == MsiStatus.Switchable).ToList();
}
