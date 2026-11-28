using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>Present devices by instance ID; Disable sets Code 22 and Enable clears it, as cfgmgr32 does.</summary>
internal sealed class FakeDeviceControl : IDeviceControl
{
    internal sealed class FakeDevice(string instanceId, string[] hardwareIds, Guid classGuid)
    {
        public string InstanceId { get; } = instanceId;
        public string[] HardwareIds { get; } = hardwareIds;
        public Guid ClassGuid { get; } = classGuid;
        public uint? Problem { get; set; }
    }

    public List<FakeDevice> Devices { get; } = [];

    /// <summary>Thrown by Disable and Enable, as cfgmgr32's CR_ACCESS_DENIED without admin turns out.</summary>
    public Exception? Failure { get; set; }

    /// <summary>Disable and Enable return success but change nothing, as when a driver vetoes.</summary>
    public bool Ignore { get; set; }

    public int Disables { get; private set; }

    public int Enables { get; private set; }

    public FakeDevice Add(string instanceId, Guid classGuid, params string[] hardwareIds)
    {
        var device = new FakeDevice(instanceId, hardwareIds, classGuid);
        Devices.Add(device);
        return device;
    }

    public IReadOnlyList<DeviceNodeState> Find(string hardwareId, Guid classGuid) =>
        [.. Devices.Where(d => d.ClassGuid == classGuid && d.HardwareIds.Contains(hardwareId, StringComparer.OrdinalIgnoreCase))
            .Select(d => new DeviceNodeState(d.InstanceId, d.Problem))];

    public void Disable(string instanceId)
    {
        Disables++;
        Change(instanceId, DeviceNodeState.DisabledProblem);
    }

    public void Enable(string instanceId)
    {
        Enables++;
        Change(instanceId, null);
    }

    private void Change(string instanceId, uint? problem)
    {
        if (Failure is { } failure)
            throw failure;
        var device = Devices.SingleOrDefault(d => d.InstanceId.Equals(instanceId, StringComparison.OrdinalIgnoreCase))
            ?? throw new InvalidOperationException($"{instanceId} isn't present.");
        if (!Ignore)
            device.Problem = problem;
    }

    public IEnumerable<string> Dump() => Devices.Select(d => $"device {d.InstanceId} {d.ClassGuid} problem={d.Problem?.ToString() ?? "none"}");
}
