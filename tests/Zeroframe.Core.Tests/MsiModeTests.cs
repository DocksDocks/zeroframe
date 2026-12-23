using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class MsiModeTests
{
    private static readonly MsiModeOp Op = new();
    private const PciInterruptSupport LineAndMsi = PciInterruptSupport.LineBased | PciInterruptSupport.Msi;

    [Fact]
    public void Only_display_network_audio_and_usb_devices_whose_driver_never_chose_are_switched()
    {
        var fake = new FakePlatform();
        var gpu = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        var usb = fake.PciDevices.Add("USB", 0x0C03, PciInterruptSupport.MsiX, keys: MsiKeys.InterruptManagement);
        fake.PciDevices.Add("HD Audio", 0x0403, LineAndMsi, msiSupported: 0, keys: MsiKeys.Properties);
        fake.PciDevices.Add("NVMe", 0x0108, PciInterruptSupport.MsiX);
        fake.PciDevices.Add("Root port", 0x0604, PciInterruptSupport.None);
        fake.PciDevices.Add("Security processor", 0x1080, PciInterruptSupport.MsiX);
        fake.PciDevices.Add("Old sound card", 0x0401, PciInterruptSupport.LineBased);
        fake.PciDevices.Add("No driver", 0x0200, LineAndMsi, driver: null);
        fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi, msiSupported: 1, keys: MsiKeys.Properties);
        IOperationHandler handler = new MsiModeHandler(fake.Context);
        var before = fake.Dump();

        var evaluation = handler.Evaluate(Op);
        Assert.Equal(OpStatus.Pending, evaluation.Status);
        Assert.Equal("MSI set on 1 of 3 devices (not on GPU, USB)", evaluation.Current);
        Assert.Equal("Left alone, because their driver turns MSI off: HD Audio", evaluation.Note);
        var snapshot = Roundtrip(handler.Capture(Op));
        handler.Apply(Op);

        var switched = fake.PciDevices.Devices.Where(d => d.MsiSupported == 1).Select(d => d.Name).Order();
        Assert.Equal(new[] { "GPU", "NIC", "USB" }, switched);
        Assert.Equal(MsiKeys.Properties, fake.PciDevices.Devices.Single(d => d.InstanceId == gpu.InstanceId).Keys);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(Op).Status);

        handler.Restore(Op, snapshot);

        Assert.Equal(before, fake.Dump());
        Assert.Equal(MsiKeys.InterruptManagement, fake.PciDevices.Devices.Single(d => d.InstanceId == usb.InstanceId).Keys);
    }

    [Fact]
    public void Undo_keeps_keys_that_gained_other_contents_since()
    {
        var fake = new FakePlatform();
        var gpu = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        var nic = fake.PciDevices.Add("NIC", 0x0200, LineAndMsi);
        IOperationHandler handler = new MsiModeHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        handler.Apply(Op);

        // At the next start Windows adds Affinity Policy under Interrupt Management; a tool sets the NIC's MessageNumberLimit.
        fake.PciDevices.OtherSubKeys.Add(gpu.InstanceId);
        fake.PciDevices.OtherValues.Add(nic.InstanceId);
        handler.Restore(Op, snapshot);

        Assert.Equal((null, MsiKeys.InterruptManagement), (fake.PciDevices.Get(gpu.InstanceId).MsiSupported, fake.PciDevices.Get(gpu.InstanceId).Keys));
        Assert.Equal((null, MsiKeys.Properties), (fake.PciDevices.Get(nic.InstanceId).MsiSupported, fake.PciDevices.Get(nic.InstanceId).Keys));
    }

    [Fact]
    public void Undo_removes_zeroframes_value_after_a_driver_update_and_on_an_unplugged_device_but_not_a_new_drivers()
    {
        var fake = new FakePlatform();
        var updated = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        var unplugged = fake.PciDevices.Add("Dock NIC", 0x0200, LineAndMsi);
        var changed = fake.PciDevices.Add("Wi-Fi", 0x0280, LineAndMsi);
        var uninstalled = fake.PciDevices.Add("Sound card", 0x0403, LineAndMsi);
        var rewritten = fake.PciDevices.Add("NIC", 0x0200, LineAndMsi);
        IOperationHandler handler = new MsiModeHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        handler.Apply(Op);

        // A driver update keeps the device's settings, and so does unplugging it. Someone sets the Wi-Fi card back to 0;
        // the sound card is uninstalled, which deletes its keys. An hour later the NIC gets a driver whose INF writes
        // MSISupported=1 itself.
        var later = DateTimeOffset.UtcNow.AddHours(1);
        fake.PciDevices.InstallDriver(updated.InstanceId, "driver.inf 2.0", later);
        fake.PciDevices.Unplug(unplugged.InstanceId);
        fake.PciDevices.SetMsiSupported(changed.InstanceId, 0);
        fake.PciDevices.Devices.RemoveAll(d => d.InstanceId == uninstalled.InstanceId);
        fake.PciDevices.InstallDriver(rewritten.InstanceId, "nic.inf 2.0", later, msiSupported: 1);
        handler.Restore(Op, snapshot);

        Assert.Equal((null, MsiKeys.HardwareKey), (fake.PciDevices.Get(updated.InstanceId).MsiSupported, fake.PciDevices.Get(updated.InstanceId).Keys));
        Assert.Equal((null, MsiKeys.HardwareKey), (fake.PciDevices.Get(unplugged.InstanceId).MsiSupported, fake.PciDevices.Get(unplugged.InstanceId).Keys));
        Assert.Contains(fake.PciDevices.Unplugged, d => d.InstanceId == unplugged.InstanceId);
        Assert.Equal(0u, fake.PciDevices.Get(changed.InstanceId).MsiSupported);
        Assert.Equal((1u, MsiKeys.Properties), (fake.PciDevices.Get(rewritten.InstanceId).MsiSupported, fake.PciDevices.Get(rewritten.InstanceId).Keys));
    }

    [Fact]
    public void Undo_removes_zeroframes_value_until_the_device_is_installed_again_and_finishes_an_interrupted_undo()
    {
        var fake = new FakePlatform();
        var rewritten = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        var interrupted = fake.PciDevices.Add("NIC", 0x0200, LineAndMsi);
        var reinstalled = fake.PciDevices.Add("Wi-Fi", 0x0280, LineAndMsi);
        IOperationHandler handler = new MsiModeHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        handler.Apply(Op);

        // The GPU's key is written again a week later without an install (a late write, or Windows copying settings), so
        // its time no longer says who wrote the 1. An earlier undo removed the NIC's value and stopped before deleting its
        // keys. The Wi-Fi card is uninstalled and installed again, and an hour later another tool sets MSISupported=1.
        var later = DateTimeOffset.UtcNow.AddHours(1);
        fake.PciDevices.Rewrite(rewritten.InstanceId, DateTimeOffset.UtcNow.AddDays(7));
        fake.PciDevices.SetMsiSupported(interrupted.InstanceId, null);
        fake.PciDevices.Reinstall(reinstalled.InstanceId, later);
        fake.PciDevices.SetMsiSupported(reinstalled.InstanceId, 1);
        fake.PciDevices.Rewrite(reinstalled.InstanceId, later.AddHours(1));
        handler.Restore(Op, snapshot);

        Assert.Equal((null, MsiKeys.HardwareKey), (fake.PciDevices.Get(rewritten.InstanceId).MsiSupported, fake.PciDevices.Get(rewritten.InstanceId).Keys));
        Assert.Equal((null, MsiKeys.HardwareKey), (fake.PciDevices.Get(interrupted.InstanceId).MsiSupported, fake.PciDevices.Get(interrupted.InstanceId).Keys));
        Assert.Equal((1u, MsiKeys.Properties), (fake.PciDevices.Get(reinstalled.InstanceId).MsiSupported, fake.PciDevices.Get(reinstalled.InstanceId).Keys));
    }

    [Fact]
    public void Without_an_install_date_the_keys_time_alone_decides()
    {
        var fake = new FakePlatform();
        var kept = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        var removed = fake.PciDevices.Add("NIC", 0x0200, LineAndMsi);
        fake.PciDevices.NoInstallDate.UnionWith([kept.InstanceId, removed.InstanceId]);
        IOperationHandler handler = new MsiModeHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        handler.Apply(Op);

        // An hour later the GPU gets a driver whose INF writes MSISupported=1; the NIC's key keeps Zeroframe's write time.
        fake.PciDevices.InstallDriver(kept.InstanceId, "gpu.inf 2.0", DateTimeOffset.UtcNow.AddHours(1), msiSupported: 1);
        handler.Restore(Op, snapshot);

        Assert.Equal(1u, fake.PciDevices.Get(kept.InstanceId).MsiSupported);
        Assert.Equal((null, MsiKeys.HardwareKey), (fake.PciDevices.Get(removed.InstanceId).MsiSupported, fake.PciDevices.Get(removed.InstanceId).Keys));
    }

    [Fact]
    public void Devices_that_are_not_running_are_reported_and_never_switched()
    {
        var fake = new FakePlatform();
        var gpu = fake.PciDevices.Add("GPU", 0x0300, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties, problem: 10);
        fake.PciDevices.Devices[0] = gpu with { Messages = 0 };
        // Its INF set MSISupported=1 on hardware without MSI, so the tweak can't have switched it.
        fake.PciDevices.Add("Old NIC", 0x0200, PciInterruptSupport.LineBased, msiSupported: 1, keys: MsiKeys.Properties, problem: 10);
        // Someone disabled the board's network card, a sound card and an HD Audio controller. Windows couldn't start the
        // Wi-Fi card before any change; the USB controller and the dock's NIC wait for a restart after a driver update.
        fake.PciDevices.Add("Onboard NIC", 0x0200, LineAndMsi, problem: InterruptAudit.DisabledProblem);
        fake.PciDevices.Add("Sound card", 0x0403, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties, problem: InterruptAudit.DisabledProblem);
        fake.PciDevices.Add("HD Audio", 0x0403, LineAndMsi, msiSupported: 0, keys: MsiKeys.Properties, problem: InterruptAudit.DisabledProblem);
        fake.PciDevices.Add("Wi-Fi", 0x0280, LineAndMsi, problem: 10);
        fake.PciDevices.Add("USB", 0x0C03, PciInterruptSupport.MsiX, msiSupported: 1, keys: MsiKeys.Properties, problem: 14);
        fake.PciDevices.Add("Dock NIC", 0x0200, LineAndMsi, problem: 14);
        // A second GPU lost its driver (code 28), a Thunderbolt NIC is blocked by DMA protection (55), and an NVMe drive
        // fails: none of that is MSI's doing, and storage is never switched.
        fake.PciDevices.Add("Second GPU", 0x0300, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties, problem: 28);
        fake.PciDevices.Add("Thunderbolt NIC", 0x0200, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties, problem: 55);
        fake.PciDevices.Add("NVMe", 0x0108, PciInterruptSupport.MsiX, problem: 10);
        var handler = new MsiModeHandler(fake.Context);

        var audit = InterruptAudit.Run(fake.PciDevices.List()).ToDictionary(a => a.Device.Name);
        var evaluation = handler.Evaluate(Op);

        Assert.Equal((MsiStatus.On, true), (audit["GPU"].Status, InterruptAudit.FailedWithMsi(audit["GPU"].Device)));
        Assert.Equal((MsiStatus.On, false), (audit["Sound card"].Status, InterruptAudit.Failing(audit["Sound card"].Device)));
        Assert.Equal((MsiStatus.On, false), (audit["USB"].Status, InterruptAudit.Failing(audit["USB"].Device)));
        Assert.Equal((MsiStatus.NotRunning, "It's disabled in Device Manager."), (audit["Onboard NIC"].Status, audit["Onboard NIC"].Why));
        Assert.Equal((MsiStatus.NotRunning, "It isn't working (Device Manager code 10), so it's left alone."), (audit["Wi-Fi"].Status, audit["Wi-Fi"].Why));
        Assert.Equal((MsiStatus.NotRunning, "It isn't running now (Device Manager code 14), so it's left alone."), (audit["Dock NIC"].Status, audit["Dock NIC"].Why));
        Assert.Equal(
            $"It isn't working (Device Manager code 10). If devices.msi-mode switched it to MSI, {InterruptAudit.UndoAdvice}.",
            InterruptAudit.Verdict(audit["GPU"]));
        Assert.Equal("It isn't working (Device Manager code 10).", InterruptAudit.Verdict(audit["Old NIC"]));
        Assert.Equal("It isn't working (Device Manager code 28).", InterruptAudit.Verdict(audit["Second GPU"]));
        Assert.Equal("It isn't running now (Device Manager code 55).", InterruptAudit.Verdict(audit["Thunderbolt NIC"]));
        Assert.Equal("It's disabled in Device Manager.", InterruptAudit.Verdict(audit["Sound card"]));
        Assert.Equal((OpStatus.Satisfied, "MSI set on 5 of 5 devices"), (evaluation.Status, evaluation.Current));
        Assert.Equal(
            "Not working with MSI set: GPU (code 10). If this tweak set it, undo it (zeroframe revert --all --tweak devices.msi-mode), "
                + "leave it out (zeroframe select --exclude devices.msi-mode) and restart. Left alone while disabled or not working: Onboard NIC, Wi-Fi, Dock NIC",
            evaluation.Note);
        Assert.Empty(handler.Capture(Op).Devices);

        var disabledOnly = new FakePlatform();
        disabledOnly.PciDevices.Add("GPU", 0x0300, LineAndMsi, problem: InterruptAudit.DisabledProblem);
        var nothingRunning = new MsiModeHandler(disabledOnly.Context).Evaluate(Op);
        Assert.Equal((OpStatus.NotApplicable, "Left alone while disabled or not working: GPU"), (nothingRunning.Status, nothingRunning.Note));
    }

    [Fact]
    public void Problem_codes_tell_an_msi_failure_from_a_device_turned_off_waiting_or_without_its_driver()
    {
        // From Microsoft's Device Manager error messages.
        uint[] stopped = [14, 21, 22, 29, 32, 44, 45, 46, 47, 51, 53, 55, 56];
        uint[] driverNeverLoaded = [1, 18, 19, 28, 31, 37, 38, 39, 40, 41, 48, 49, 50, 52];
        uint[] failedToStartOrRun = [3, 10, 12, 24, 43, 54];
        PciDevice Gpu(uint code) => new FakePlatform().PciDevices.Add("GPU", 0x0300, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties, problem: code);

        Assert.All(stopped, code => Assert.Equal((false, false), (InterruptAudit.Failing(Gpu(code)), InterruptAudit.FailedWithMsi(Gpu(code)))));
        Assert.All(driverNeverLoaded, code => Assert.Equal((true, false), (InterruptAudit.Failing(Gpu(code)), InterruptAudit.FailedWithMsi(Gpu(code)))));
        Assert.All(failedToStartOrRun, code => Assert.Equal((true, true), (InterruptAudit.Failing(Gpu(code)), InterruptAudit.FailedWithMsi(Gpu(code)))));
    }

    [Fact]
    public void With_nothing_to_switch_the_tweak_is_done_or_does_not_apply()
    {
        var fake = new FakePlatform();
        fake.PciDevices.Add("HD Audio", 0x0403, LineAndMsi, msiSupported: 0, keys: MsiKeys.Properties);
        fake.PciDevices.Add("HD Audio", 0x0403, LineAndMsi, msiSupported: 0, keys: MsiKeys.Properties);
        fake.PciDevices.Devices[1] = fake.PciDevices.Devices[1] with { InstanceId = @"PCI\VEN_HD_Audio\2" };
        var handler = new MsiModeHandler(fake.Context);

        var offOnly = handler.Evaluate(Op);
        fake.PciDevices.Add("GPU", 0x0300, LineAndMsi, msiSupported: 1, keys: MsiKeys.Properties);
        var withGpu = handler.Evaluate(Op);

        Assert.Equal(OpStatus.NotApplicable, offOnly.Status);
        Assert.Equal("Left alone, because their driver turns MSI off: HD Audio (2)", offOnly.Note);
        Assert.Equal(OpStatus.Satisfied, withGpu.Status);
        Assert.Equal("MSI set on 1 of 1 devices", withGpu.Current);
        Assert.Equal(OpStatus.NotApplicable, new MsiModeHandler(new FakePlatform().Context).Evaluate(Op).Status);
    }

    [Fact]
    public void The_audit_explains_each_device_that_holds_an_interrupt()
    {
        var fake = new FakePlatform();
        fake.PciDevices.Add("HD Audio", 0x0403, LineAndMsi, msiSupported: 0, keys: MsiKeys.Properties, driver: "hdaudbus.inf 10.0");
        fake.PciDevices.Add("GPU", 0x0300, LineAndMsi);
        fake.PciDevices.Add("NVMe", 0x0108, PciInterruptSupport.MsiX, msiSupported: 1, keys: MsiKeys.Properties);
        fake.PciDevices.Add("SATA", 0x0106, LineAndMsi);
        fake.PciDevices.Add("Old sound card", 0x0401, PciInterruptSupport.LineBased);
        var bridge = fake.PciDevices.Add("Host bridge", null, PciInterruptSupport.None);
        fake.PciDevices.Devices[^1] = bridge with { Lines = [] };
        // The sound card shares the GPU's line.
        fake.PciDevices.Devices[4] = fake.PciDevices.Devices[4] with { Lines = fake.PciDevices.Devices[1].Lines };

        var audit = InterruptAudit.Run(fake.PciDevices.List()).ToDictionary(a => a.Device.Name);

        Assert.DoesNotContain("Host bridge", audit.Keys);
        Assert.Equal((MsiStatus.DriverOff, "Its driver (hdaudbus.inf 10.0) sets MSISupported=0, so MSI stays off."), (audit["HD Audio"].Status, audit["HD Audio"].Why));
        Assert.Equal(MsiStatus.Switchable, audit["GPU"].Status);
        Assert.Equal("Supports MSI: devices.msi-mode turns it on.", InterruptAudit.Verdict(audit["GPU"]));
        Assert.Equal(audit["HD Audio"].Why, InterruptAudit.Verdict(audit["HD Audio"]));
        var switched = audit["GPU"] with { Device = audit["GPU"].Device with { MsiSupported = 1 }, Status = MsiStatus.On };
        Assert.Equal("MSISupported is 1: it switches to MSI at the next restart.", InterruptAudit.Verdict(switched));
        Assert.Equal(new[] { "Old sound card" }, audit["GPU"].SharesLineWith);
        Assert.Equal(MsiStatus.On, audit["NVMe"].Status);
        Assert.Equal(MsiStatus.Guarded, audit["SATA"].Status);
        Assert.Equal((MsiStatus.Unsupported, "The hardware has no MSI."), (audit["Old sound card"].Status, audit["Old sound card"].Why));
    }

    [Fact]
    public void Configuration_manager_structs_match_the_windows_headers()
    {
        Assert.Equal(20, Marshal.SizeOf<NativeMethods.DevPropKey>());
        Assert.Equal(24, Marshal.SizeOf<NativeMethods.IrqDes64>());
        Assert.Equal(12, (int)Marshal.OffsetOf<NativeMethods.IrqDes64>(nameof(NativeMethods.IrqDes64.AllocNum)));
    }

    private static JsonNode? Roundtrip(JsonNode? snapshot) => snapshot is null ? null : JsonNode.Parse(snapshot.ToJsonString());
}

public sealed class MsiModeIntegrationTests
{
    [Fact]
    public void Pci_devices_and_their_msi_settings_are_read_without_changing_anything()
    {
        var devices = new WindowsPciDevices().List();

        Assert.NotEmpty(devices);
        Assert.All(devices, d => Assert.StartsWith(@"PCI\", d.InstanceId, StringComparison.OrdinalIgnoreCase));
        var physical = !new WindowsChecklistSources().Processor().VirtualMachine;
        if (physical)
            Assert.Contains(devices, d => d.Messages > 0 || d.Lines.Length > 0);
        // A virtual PCI display can expose its identity without interrupt resources or MSI settings.
        var displays = Wmi.Query(@"root\cimv2", "SELECT PNPDeviceID FROM Win32_VideoController",
                static o => o["PNPDeviceID"] as string)
            .OfType<string>()
            .Where(id => id.StartsWith(@"PCI\", StringComparison.OrdinalIgnoreCase));
        foreach (var id in displays)
        {
            var display = Assert.Single(devices, d => d.InstanceId.Equals(id, StringComparison.OrdinalIgnoreCase));
            if (physical)
                Assert.True(display.ClassCode >> 8 == 0x03 && display.Supports != PciInterruptSupport.None && display.Driver is not null && display.Keys != MsiKeys.None);
        }
        Assert.All(InterruptAudit.Run(devices), a => Assert.True(a.Status is MsiStatus.On or MsiStatus.Switchable || a.Why is not null));
        // Device Manager's problem codes, as WMI reports them (0 = working).
        var codes = Wmi.Query(@"root\cimv2", @"SELECT DeviceID, ConfigManagerErrorCode FROM Win32_PnPEntity WHERE DeviceID LIKE 'PCI\\%'",
                static o => (Id: (string)o["DeviceID"], Code: Convert.ToUInt32(o["ConfigManagerErrorCode"])))
            .ToDictionary(row => row.Id, row => row.Code, StringComparer.OrdinalIgnoreCase);
        Assert.All(devices, d => Assert.Equal(codes[d.InstanceId] is 0 ? (uint?)null : codes[d.InstanceId], d.Problem));
        // The single-device read (which also reaches unplugged devices) agrees with the listing, and dates the key.
        var withValue = devices.FirstOrDefault(d => d.MsiSupported is not null);
        if (physical) Assert.NotNull(withValue);
        if (withValue is not null)
        {
            var setting = new WindowsPciDevices().GetMsiSupported(withValue.InstanceId);
            Assert.Equal(withValue.MsiSupported, setting?.Value);
            Assert.InRange(setting!.Written, new DateTimeOffset(2000, 1, 1, 0, 0, 0, TimeSpan.Zero), DateTimeOffset.UtcNow);
            Assert.InRange(setting.Installed!.Value, new DateTimeOffset(2000, 1, 1, 0, 0, 0, TimeSpan.Zero), DateTimeOffset.UtcNow);
        }
        Assert.Null(new WindowsPciDevices().GetMsiSupported(@"PCI\VEN_FFFF&DEV_FFFF\0"));
    }
}
