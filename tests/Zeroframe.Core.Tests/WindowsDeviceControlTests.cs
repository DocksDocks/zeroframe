using Zeroframe.Core.Catalog;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

/// <summary>Reads this PC's devices; nothing here turns a device off or on, and it needs no admin.</summary>
public class WindowsDeviceControlTests
{
    [Fact]
    public void Find_returns_nothing_for_an_id_no_device_has()
    {
        var control = new WindowsDeviceControl();

        Assert.Empty(control.Find(@"Root\Zeroframe\NoSuchDevice", Guardrails.DisplayClass));
    }

    [Fact]
    public void Find_reads_the_devices_of_a_class_by_one_of_their_hardware_ids()
    {
        // Every present display adapter lists hardware IDs; finding one by its own first ID returns it.
        var ids = DevNodes.PresentDevices(Guardrails.DisplayClass);
        foreach (var id in ids)
        {
            if (DevNodes.Locate(id) is not { } node || DevNodes.ReadStrings(node, DevNodes.HardwareIds) is not [var first, ..])
                continue;
            Assert.Contains(new WindowsDeviceControl().Find(first, Guardrails.DisplayClass), d => d.InstanceId.Equals(id, StringComparison.OrdinalIgnoreCase));
        }
    }
}
