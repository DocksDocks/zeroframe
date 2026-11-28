using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;
using static Zeroframe.Core.Tests.Fakes.FakeScanSources;

namespace Zeroframe.Core.Tests;

public class DriverAuditTests
{
    [Fact]
    public void Drivers_are_placed_by_the_packages_that_installed_them()
    {
        var sources = new FakeScanSources();
        sources.DriverList.AddRange(
        [
            Driver("rt640x64", owner: "oem14.inf", company: "Realtek"),
            Driver("usbhub3", owner: "usbhub3.inf", company: "Microsoft Corporation"),
            Driver("VBoxNetAdp", owner: "-vboxnetadp6.inf_amd64_1ce5fe30b1f3d361", running: false, file: @"C:\Windows\System32\drivers\VBoxNetAdp6.sys"),
            Driver("oldpkg", owner: "oem7.inf", running: false, fileExists: false),
            Driver("vgk", company: "Riot Games, Inc.", start: "System", file: @"C:\Program Files\Riot Vanguard\vgk.sys"),
            Driver("NDKPerf"),
            Driver("ghost", running: false, fileExists: false),
            Driver("gdrv3", company: "GIGA-BYTE TECHNOLOGY CO., LTD.", running: false, version: "1.2.0.1"),
        ]);
        sources.SignedByWindows.Add(@"C:\Windows\System32\drivers\NDKPerf.sys");

        var report = DriverAudit.Run(sources);

        Assert.Equal(
            new[]
            {
                ("gdrv3", DriverOrigin.App), ("oldpkg", DriverOrigin.Leftover), ("rt640x64", DriverOrigin.Package),
                ("VBoxNetAdp", DriverOrigin.Leftover), ("vgk", DriverOrigin.App),
            },
            report.Drivers.Select(d => (d.Driver.Name, d.Origin)));
        var byName = report.Drivers.ToDictionary(d => d.Driver.Name);
        Assert.Equal("its driver package was removed", byName["VBoxNetAdp"].Why);
        Assert.Equal("its file is gone", byName["oldpkg"].Why);
        var gdrv3 = byName["gdrv3"];
        Assert.Equal(DriverProblem.VulnerableInOldVersions, gdrv3.Known?.Problem);
        Assert.Contains(@"sc.exe delete gdrv3, restart, then delete C:\Windows\System32\drivers\gdrv3.sys", gdrv3.Known!.FixFor(gdrv3.Driver));
        // Only files no package installed and no Microsoft version info names go to the slow signature check, in one call.
        var checkedFiles = Assert.Single(sources.SignatureChecks);
        Assert.Equal(new[] { "vgk.sys", "NDKPerf.sys", "gdrv3.sys" }, checkedFiles.Select(Path.GetFileName));
    }

    [Fact]
    public void The_file_decides_when_the_owners_dont()
    {
        var sources = new FakeScanSources();
        sources.DriverList.AddRange(
        [
            // AMD's package installed over Windows' own GPIO driver: both INFs are owners, the file is AMD's.
            Driver("amdgpio2", company: "Advanced Micro Devices, Inc") with { Owners = [new("oem17.inf", true), new("amdgpio2.inf", true)] },
            // Windows' composite USB driver lists an oem INF too, but the file is Microsoft's.
            Driver("usbccgp", company: "Microsoft Corporation") with { Owners = [new("oem33.inf", true), new("usb.inf", true)] },
            // A version resource can claim Microsoft; outside the Windows folder that gets checked.
            Driver("fakems", company: "Microsoft Corporation", file: @"C:\ProgramData\x\fakems.sys"),
            // Its package was force-removed while the device still uses it.
            Driver("inuse", owner: "-oem40.inf", running: true),
        ]);

        var report = DriverAudit.Run(sources);

        Assert.Equal(
            new[] { ("amdgpio2", DriverOrigin.Package, (string?)null), ("fakems", DriverOrigin.App, null), ("inuse", DriverOrigin.Package, "its driver package was removed, but it's still loaded") },
            report.Drivers.Select(d => (d.Driver.Name, d.Origin, d.Why)));
        Assert.Equal(new[] { "amdgpio2.sys", "fakems.sys" }, Assert.Single(sources.SignatureChecks).Select(Path.GetFileName));
    }

    [Fact]
    public void Nothing_is_signature_checked_when_every_driver_is_placed()
    {
        var sources = new FakeScanSources();

        Assert.Empty(DriverAudit.Run(sources).Drivers);
        Assert.Empty(sources.SignatureChecks);
    }

    [Fact]
    public void Only_filters_from_outside_windows_are_listed()
    {
        var sources = new FakeScanSources();
        sources.DriverList.Add(Driver("logi_lamparray", owner: "oem29.inf", company: "Logitech, Inc."));
        sources.DriverList.Add(Driver("vhf", owner: "vhf.inf", company: "Microsoft Corporation"));
        const string receiver = @"LIGHTSPEED Receiver (USB\VID_046D&PID_C54D)";
        sources.Filters.Add(new DeviceFilter(receiver, "vhf", Upper: false));
        sources.Filters.Add(new DeviceFilter(receiver, "logi_lamparray", Upper: false));
        sources.Filters.Add(new DeviceFilter("every keyboard", "gonefilter", Upper: true));

        var report = DriverAudit.Run(sources);

        Assert.Equal(new[] { "logi_lamparray", "gonefilter" }, report.InputFilters.Select(f => f.Filter.Service));
        Assert.Equal(DriverOrigin.Package, report.InputFilters[0].Driver?.Origin);
        // A filter with no driver service is listed too: Windows can't load it, so the device won't start.
        Assert.Null(report.InputFilters[1].Driver);
    }

    [Fact]
    public void Memory_integrity_may_block_drivers_with_a_known_hole_then_filters_from_outside_windows()
    {
        var sources = new FakeScanSources();
        sources.DriverList.AddRange(
        [
            Driver("WinRing0_1_2_0", company: "OpenLibSys.org", file: @"C:\Program Files\FanApp\WinRing0x64.sys"),
            // Not loaded, but its app starts it.
            Driver("RTCore64", company: "Micro-Star Int'l Co. Ltd.", running: false, file: @"C:\Program Files (x86)\MSI Afterburner\RTCore64.sys"),
            // Its file is gone, so there's nothing left to block.
            Driver("WinRing0old", owner: "oem7.inf", running: false, fileExists: false, file: @"C:\Program Files\OldApp\WinRing0x64.sys"),
            // Only vulnerable in versions its file version can't tell apart.
            Driver("gdrv3", company: "GIGA-BYTE TECHNOLOGY CO., LTD.", running: false),
            Driver("logi_lamparray", owner: "oem29.inf", company: "Logitech, Inc."),
            Driver("kbdvendor", owner: "oem31.inf", company: "Vendor"),
        ]);
        const string receiver = @"LIGHTSPEED Receiver (USB\VID_046D&PID_C54D)";
        const string mouse = @"G502 X (USB\VID_046D&PID_C099)";
        sources.Filters.Add(new DeviceFilter(receiver, "logi_lamparray", Upper: false));
        sources.Filters.Add(new DeviceFilter(mouse, "logi_lamparray", Upper: false));
        sources.Filters.Add(new DeviceFilter("every keyboard", "kbdvendor", Upper: true));
        sources.Filters.Add(new DeviceFilter("every keyboard", "gonefilter", Upper: true));

        Assert.Equal(
            new MemoryIntegrityBlocker[]
            {
                new("RTCore64.sys", "RTCore hardware access driver (MSI Afterburner)", BlockerKind.KnownHole),
                new("WinRing0x64.sys", "WinRing0 hardware access driver (fan control and monitoring apps)", BlockerKind.KnownHole),
                // One line per driver, naming every device it filters; Windows' own mouclass isn't one.
                new("logi_lamparray.sys", $"{receiver}, {mouse}", BlockerKind.InputFilter),
                new("kbdvendor.sys", "every keyboard", BlockerKind.InputFilter),
            },
            DriverAudit.MemoryIntegrityBlockers(sources));
    }

    [Fact]
    public void Memory_integrity_blocks_nothing_on_a_pc_with_only_windows_drivers()
    {
        Assert.Empty(DriverAudit.MemoryIntegrityBlockers(new FakeScanSources()));
    }

    [Fact]
    public void Only_bindings_from_outside_windows_on_the_internet_adapter_are_listed()
    {
        var sources = new FakeScanSources();
        // Installed for VirtualBox's adapters, not bound to this one.
        sources.Network.Add(new NetworkComponent("oracle_vboxnetlwf", "oem12.inf", "VBoxNetLwf"));
        sources.Network.Add(new NetworkComponent("ms_l1vhlwf", null, "l1vhlwf"));
        sources.Network.Add(new NetworkComponent("npcap", "oem40.inf", "npcap"));
        sources.Adapter = sources.Adapter! with
        {
            Bindings =
            [
                .. sources.Adapter.Bindings,
                new("ms_l1vhlwf", "Hyper-V Extensible Virtual Switch", "Filter", Enabled: false),
                new("npcap", "Npcap Packet Driver (NPCAP)", "Filter", Enabled: true),
                new("vendor_qos", "Vendor QoS", "Filter", Enabled: false),
            ],
        };

        var network = DriverAudit.Network(sources);

        Assert.Equal("Ethernet", network.Adapter?.Name);
        Assert.Equal(new[] { ("npcap", "oem40.inf"), ("vendor_qos", (string?)null) }, network.Bindings.Select(b => (b.Binding.ComponentId, b.Component?.Inf)));
        Assert.False(network.Bindings[1].Binding.Enabled);

        sources.Adapter = null;
        var offline = DriverAudit.Network(sources);
        Assert.Null(offline.Adapter);
        Assert.Empty(offline.Bindings);
    }
}
