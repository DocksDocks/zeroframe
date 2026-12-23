using System.Globalization;
using System.Runtime.InteropServices;
using System.ServiceProcess;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>Runs the real read-only queries that work without admin, so script and JSON mistakes show up.</summary>
public sealed class WindowsScanSourcesTests
{
    [Fact]
    public void Tcp_auto_tuning_is_read_for_the_internet_template()
    {
        var levels = new WindowsScanSources().TcpAutoTuning();

        Assert.True(levels.ContainsKey("Internet"));
        Assert.DoesNotContain("", levels.Values);
    }

    [Theory]
    [InlineData((byte)0, "Disabled")]
    [InlineData((byte)1, "HighlyRestricted")]
    [InlineData((byte)2, "Restricted")]
    [InlineData((byte)3, "Normal")]
    [InlineData((byte)4, "Experimental")]
    [InlineData((byte)99, "99")]
    public void Tcp_auto_tuning_levels_map_from_cim_values(byte raw, string expected) =>
        Assert.Equal(expected, WindowsScanSources.FormatAutoTuningLevel(raw));

    [Theory]
    [InlineData("NVIDIA Overlay.exe", "NVIDIA Overlay", true)]
    [InlineData("nvidia overlay.EXE", "NVIDIA Overlay", true)]
    [InlineData("NVIDIA Overlay.exe", "NVIDIA Overlay.exe", true)]
    [InlineData("NVIDIA OverlayHelper.exe", "NVIDIA Overlay", false)]
    [InlineData("NVIDIA Overlay", "NVIDIA Overlay", false)]
    public void Process_image_matching_handles_names_with_or_without_exe(string exe, string name, bool expected) =>
        Assert.Equal(expected, WindowsProcesses.MatchesImage(exe, name));

    [Theory]
    [InlineData(@"\SystemRoot\System32\drivers\ACPI.sys", @"C:\Windows\System32\drivers\ACPI.sys")]
    [InlineData(@"System32\drivers\NDKPerf.sys", @"C:\Windows\System32\drivers\NDKPerf.sys")]
    [InlineData(@"\??\C:\Program Files\Riot Vanguard\vgk.sys", @"C:\Program Files\Riot Vanguard\vgk.sys")]
    [InlineData(@"""C:\Program Files\x\y.sys""", @"C:\Program Files\x\y.sys")]
    [InlineData(null, @"C:\Windows\System32\drivers\svc.sys")]
    public void Driver_paths_are_resolved_from_each_image_path_form(string? imagePath, string expected) =>
        Assert.Equal(expected, WindowsScanSources.DriverPath(imagePath, "svc", @"C:\Windows"));

    [Fact]
    public void Filters_on_input_devices_are_read_under_every_enumerator()
    {
        const string enumKey = @"SYSTEM\CurrentControlSet\Enum";
        const string hidClass = "{745A17A0-74D3-11D0-B6FE-00A0C90F57DA}";
        var registry = new FakeRegistry();
        void Device(string instance, string? setupClass, string? name, string filter, string value = "LowerFilters")
        {
            var key = $@"{enumKey}\{instance}";
            registry.Set(RegHive.HKLM, key, value, RegValue.MultiString([filter]));
            if (setupClass is not null)
                registry.Set(RegHive.HKLM, key, "ClassGUID", RegValue.String(setupClass));
            if (name is not null)
                registry.Set(RegHive.HKLM, key, "DeviceDesc", RegValue.String(name));
        }
        registry.Set(RegHive.HKLM, @"SYSTEM\CurrentControlSet\Control\Class\{4d36e96b-e325-11ce-bfc1-08002be10318}", "UpperFilters",
            RegValue.MultiString(["kbdclass"]));
        // A bus driver's own enumerator, as G HUB adds (the setup class is made up: G HUB isn't installed to read it).
        Device(@"ROOT\LGHUBVIRTUALBUS\0000", hidClass, "@oem42.inf,%bus%;Virtual Bus Enumerator", "logi_bus_filter");
        // The LIGHTSPEED receiver as this PC has it, and a HID device whose class isn't read: both enumerators are read whole.
        Device(@"USB\VID_046D&PID_C54D\5&1", "{36fc9e60-c465-11cf-8056-444553540000}", "@usb.inf,%usb.composite%;USB Composite Device", "logi_lamparray");
        Device(@"HID\VID_1532&PID_0243&MI_00\7&2", null, null, "razer_filter", "UpperFilters");
        // A disk is no input device, and a key Windows locks down is left out.
        Device(@"SCSI\Disk&Ven_NVMe\4&3", "{4d36e967-e325-11ce-bfc1-08002be10318}", "Disk drive", "disk_filter");
        Device(@"SWD\LOCKED\0000", hidClass, "Locked", "locked_filter");
        registry.Unreadable.Add($@"{enumKey}\SWD\LOCKED\0000");
        registry.CreateKey(RegHive.HKLM, $@"{enumKey}\ACPI\LOCKED\0000");
        registry.Unreadable.Add($@"{enumKey}\ACPI\LOCKED");

        var filters = WindowsScanSources.InputFilters(registry);

        Assert.Equivalent(new[]
        {
            new DeviceFilter("every keyboard", "kbdclass", Upper: true),
            new DeviceFilter(@"Virtual Bus Enumerator (ROOT\LGHUBVIRTUALBUS)", "logi_bus_filter", Upper: false),
            new DeviceFilter(@"USB Composite Device (USB\VID_046D&PID_C54D)", "logi_lamparray", Upper: false),
            new DeviceFilter(@"VID_1532&PID_0243&MI_00 (HID\VID_1532&PID_0243&MI_00)", "razer_filter", Upper: true),
        }, filters, strict: true);
    }

    [Fact]
    public void Boot_time_and_registry_write_times_are_read()
    {
        var sources = new WindowsScanSources();

        var boot = sources.LastBoot();
        var written = sources.KeyWritten(@"SYSTEM\CurrentControlSet\Control");
        var now = DateTimeOffset.Now;

        Assert.InRange(boot, now.AddYears(-1), now);
        Assert.NotNull(written);
        Assert.InRange(written.Value, new DateTimeOffset(2001, 1, 1, 0, 0, 0, TimeSpan.Zero), now);
        Assert.Null(sources.KeyWritten(@"SOFTWARE\Zeroframe tests\No such key"));
    }

    [Fact]
    public void Display_structs_match_the_windows_headers()
    {
        Assert.Equal(20, Marshal.SizeOf<NativeMethods.DisplayConfigPathSourceInfo>());
        Assert.Equal(48, Marshal.SizeOf<NativeMethods.DisplayConfigPathTargetInfo>());
        Assert.Equal(72, Marshal.SizeOf<NativeMethods.DisplayConfigPathInfo>());
        Assert.Equal(48, Marshal.SizeOf<NativeMethods.DisplayConfigVideoSignalInfo>());
        Assert.Equal(64, Marshal.SizeOf<NativeMethods.DisplayConfigModeInfo>());
        Assert.Equal(20, Marshal.SizeOf<NativeMethods.DisplayConfigDeviceInfoHeader>());
        Assert.Equal(420, Marshal.SizeOf<NativeMethods.DisplayConfigTargetDeviceName>());
        Assert.Equal(84, Marshal.SizeOf<NativeMethods.DisplayConfigSourceDeviceName>());
        Assert.Equal(220, Marshal.SizeOf<NativeMethods.DevMode>());
        Assert.Equal(72, (int)Marshal.OffsetOf<NativeMethods.DevMode>(nameof(NativeMethods.DevMode.Fields)));
        Assert.Equal(180, (int)Marshal.OffsetOf<NativeMethods.DevMode>(nameof(NativeMethods.DevMode.DisplayFlags)));
        Assert.Equal(184, (int)Marshal.OffsetOf<NativeMethods.DevMode>(nameof(NativeMethods.DevMode.DisplayFrequency)));
        Assert.Equal(20, (int)Marshal.OffsetOf<NativeMethods.DisplayConfigPathInfo>(nameof(NativeMethods.DisplayConfigPathInfo.TargetInfo)));
        Assert.Equal(16, (int)Marshal.OffsetOf<NativeMethods.DisplayConfigPathTargetInfo>(nameof(NativeMethods.DisplayConfigPathTargetInfo.OutputTechnology)));
        Assert.Equal(16, (int)Marshal.OffsetOf<NativeMethods.DisplayConfigVideoSignalInfo>(nameof(NativeMethods.DisplayConfigVideoSignalInfo.VSyncFreq)));
        Assert.Equal(36, (int)Marshal.OffsetOf<NativeMethods.DisplayConfigTargetDeviceName>(nameof(NativeMethods.DisplayConfigTargetDeviceName.MonitorFriendlyDeviceName)));
    }

    [Fact]
    public void Every_active_screen_has_its_source_and_target_mode()
    {
        // Read() falls back to EnumDisplaySettings when a lookup fails, which would hide a broken union layout.
        var (paths, modes) = WindowsDisplays.Query();

        Assert.NotEmpty(paths);
        Assert.All(paths, p =>
        {
            Assert.True(WindowsDisplays.Lookup(modes, p.SourceInfo.ModeInfoIdx, NativeMethods.ModeInfoTypeSource) is { SourceMode.Width: > 0 });
            Assert.True(WindowsDisplays.Lookup(modes, p.TargetInfo.ModeInfoIdx, NativeMethods.ModeInfoTypeTarget) is { TargetMode.VSyncFreq.Denominator: > 0 });
        });
    }

    [Fact]
    public void A_1_Hz_signal_reads_as_the_desktop_modes_rate()
    {
        var desktop = new WindowsDisplays.Mode(1024, 768, 32, 64, 0);
        static NativeMethods.DisplayConfigVideoSignalInfo Signal(uint numerator, uint denominator) =>
            new() { VSyncFreq = new() { Numerator = numerator, Denominator = denominator } };

        // Hyper-V's virtual monitor, as GitHub's Windows runners have it.
        Assert.Equal(64, WindowsDisplays.Rate(Signal(1, 1), desktop));
        Assert.Equal(64, WindowsDisplays.Rate(Signal(0, 0), desktop));
        Assert.Equal(64, WindowsDisplays.Rate(null, desktop));
        Assert.Equal(239.757, WindowsDisplays.Rate(Signal(239757, 1000), desktop), 3);
    }
}

public sealed class WindowsScanSourcesMitigationTests
{
    [Fact]
    public void Exploit_protection_values_are_read()
    {
        var mitigations = new WindowsScanSources().SystemMitigations();

        Assert.Equal(6, mitigations.Count);
        Assert.All(mitigations.Values, v => Assert.Contains(v, new[] { "ON", "OFF", "NOTSET", "ERROR" }));
    }
}

public sealed class WindowsScanSourcesSignatureTests
{
    [Fact]
    public void Windows_own_signature_is_told_from_others()
    {
        var acpi = Path.Combine(Environment.SystemDirectory, @"drivers\acpi.sys");
        var unsigned = typeof(WindowsScanSourcesTests).Assembly.Location;

        var signed = new WindowsScanSources().WindowsSigned([acpi, unsigned]);

        Assert.Contains(acpi, signed);
        Assert.DoesNotContain(unsigned, signed);
    }
}

public sealed class WindowsScanSourcesBindingTests
{
    [Fact]
    public void The_internet_adapters_bindings_are_read_hidden_ones_too()
    {
        // Offline, there is nothing to read.
        if (new WindowsScanSources().InternetAdapterBindings() is not { } adapter)
            return;

        Assert.False(string.IsNullOrWhiteSpace(adapter.Name));
        Assert.Contains(adapter.Bindings, b => b.ComponentId is "ms_tcpip" or "ms_tcpip6");
        Assert.All(adapter.Bindings, b => Assert.Contains(b.Kind, new[] { "Filter", "Transport", "Client", "Service" }));
        Assert.Equal(adapter.Bindings.Count, adapter.Bindings.Select(b => b.ComponentId).Distinct(StringComparer.OrdinalIgnoreCase).Count());
        // Without -AllBindings Windows lists only the Networking tab's. An internet adapter has hidden ones too (WFP's
        // filters on Ethernet, NetBIOS on a VPN tunnel), so all of them are more.
        var visible = int.Parse(PowerShellRunner.Run(
            $"@(Get-NetAdapterBinding -IncludeHidden | Where-Object {{ $_.InterfaceDescription -eq {PowerShellRunner.Quote(adapter.Description)} }}).Count").Trim(),
            CultureInfo.InvariantCulture);
        Assert.True(adapter.Bindings.Count > visible, $"{adapter.Bindings.Count} bindings read, {visible} on the Networking tab");
    }
}

public sealed class WindowsScanSourcesDriverTests
{
    [Fact]
    public void Drivers_are_read_with_the_packages_that_installed_them()
    {
        var acpi = Assert.Single(new WindowsScanSources().Drivers(), d => d.Name.Equals("ACPI", StringComparison.OrdinalIgnoreCase));

        Assert.True(acpi.FileExists && acpi.Running);
        Assert.StartsWith("Microsoft", acpi.Company);
        Assert.Contains(acpi.Owners, o => o.Inf.Equals("acpi.inf", StringComparison.OrdinalIgnoreCase) && o.Installed);
        Assert.Null(DriverAudit.Classify(acpi, new HashSet<string>()));
    }
}

public sealed class WindowsScanSourcesInputFilterTests
{
    [Fact]
    public void Class_filters_and_network_components_are_read()
    {
        var sources = new WindowsScanSources();

        Assert.Contains(new DeviceFilter("every mouse", "mouclass", Upper: true), sources.InputFilters());
        Assert.Contains(sources.NetworkComponents(), c => c.Id == "ms_tcpip" && c.Service == "Tcpip" && c.Inf is not null);
    }
}

public sealed class WindowsScanSourcesServiceTests
{
    [Fact]
    public void Services_read_start_types_from_registry_and_skip_unreadable_keys()
    {
        var registry = new FakeRegistry();
        void Seed(string name, RegValue? start, RegValue? delayed = null)
        {
            var key = ServiceRegistry.Key(name);
            registry.CreateKey(RegHive.HKLM, key);
            if (start is not null)
                registry.Set(RegHive.HKLM, key, ServiceRegistry.StartValue, start);
            if (delayed is not null)
                registry.Set(RegHive.HKLM, key, ServiceRegistry.DelayedValue, delayed);
        }

        Seed("AutoNoDelay", RegValue.Dword(2));
        Seed("AutoDelayZero", RegValue.Dword(2), RegValue.Dword(0));
        Seed("AutoDelayed", RegValue.Dword(2), RegValue.Dword(1));
        Seed("ManualSvc", RegValue.Dword(3));
        Seed("DisabledSvc", RegValue.Dword(4));
        Seed("BootDriver", RegValue.Dword(0));
        Seed("SystemDriver", RegValue.Dword(1));
        Seed("MissingStart", start: null);
        Seed("StringStart", RegValue.String("2"));
        Seed("LockedSvc", RegValue.Dword(2));
        registry.Unreadable.Add(ServiceRegistry.Key("LockedSvc"));

        var services = WindowsScanSources.Services(
        [
            ("AutoNoDelay", "Automatic without delayed flag"),
            ("AutoDelayZero", "Automatic with DelayedAutostart 0"),
            ("AutoDelayed", "Automatic delayed"),
            ("ManualSvc", "Manual service"),
            ("DisabledSvc", "Disabled service"),
            ("BootDriver", "Boot driver"),
            ("SystemDriver", "System driver"),
            ("MissingStart", "Missing Start value"),
            ("StringStart", "Non-DWORD Start value"),
            ("LockedSvc", "Unreadable registry key"),
        ], registry);

        Assert.Equal(new[]
        {
            new ServiceInfo("AutoNoDelay", "Automatic without delayed flag", ServiceStart.Automatic),
            new ServiceInfo("AutoDelayZero", "Automatic with DelayedAutostart 0", ServiceStart.Automatic),
            new ServiceInfo("AutoDelayed", "Automatic delayed", ServiceStart.AutomaticDelayed),
            new ServiceInfo("ManualSvc", "Manual service", ServiceStart.Manual),
            new ServiceInfo("DisabledSvc", "Disabled service", ServiceStart.Disabled),
            new ServiceInfo("BootDriver", "Boot driver", null),
            new ServiceInfo("SystemDriver", "System driver", null),
            new ServiceInfo("MissingStart", "Missing Start value", null),
            new ServiceInfo("StringStart", "Non-DWORD Start value", null),
            new ServiceInfo("LockedSvc", "Unreadable registry key", null),
        }, services);
    }

    [Fact]
    public void Installed_services_carry_their_display_names()
    {
        // Reads only: assert machine-independent invariants without assuming any service's start type.
        var services = new WindowsScanSources().Services();

        Assert.NotEmpty(services);
        Assert.All(services, s => Assert.False(string.IsNullOrWhiteSpace(s.Name) || string.IsNullOrWhiteSpace(s.DisplayName), s.Name));
        Assert.Equal(services.Count, services.Select(s => s.Name).Distinct(StringComparer.OrdinalIgnoreCase).Count());
        Assert.DoesNotContain(services, s => s.Name.Equals("ACPI", StringComparison.OrdinalIgnoreCase)); // a driver
        if (services.FirstOrDefault(s => s.Name.Equals("EventLog", StringComparison.OrdinalIgnoreCase)) is { } eventLog)
        {
            using var controller = new ServiceController("EventLog");
            Assert.Equal(controller.DisplayName, eventLog.DisplayName);
        }
    }
}

public sealed class WindowsScanSourcesDisplaysFixture
{
    public IReadOnlyList<DisplayInfo> Displays { get; } = new WindowsScanSources().Displays();
}

public sealed class WindowsScanSourcesDisplayTests(WindowsScanSourcesDisplaysFixture fixture)
    : IClassFixture<WindowsScanSourcesDisplaysFixture>
{
    [Fact]
    public void Displays_agree_with_the_desktop_mode()
    {
        // The display configuration API and EnumDisplaySettings read separate structs, so agreeing values check both layouts.
        var displays = fixture.Displays;

        Assert.NotEmpty(displays);
        Assert.All(displays, d =>
        {
            var mode = WindowsDisplays.CurrentMode(d.Device) ?? throw new InvalidOperationException($"No mode for {d.Device}");
            Assert.Equal(((uint)d.Width, (uint)d.Height), (mode.Width, mode.Height));
            Assert.InRange(d.RefreshHz, mode.Hz - 1.0, mode.Hz + 1.0);
            Assert.InRange(d.MaxRefreshHz, (int)mode.Hz, 1000);
            Assert.Contains(mode.BitsPerPixel, new[] { 16u, 24u, 32u });
            Assert.False(string.IsNullOrWhiteSpace(d.Name));
        });
    }

    [Fact]
    public void Each_monitor_lists_its_current_rate_among_those_it_offers()
    {
        // Reads only: tests never change a display mode.
        var displays = new WindowsDisplayModes().List();
        var screens = fixture.Displays;

        Assert.NotEmpty(displays);
        Assert.Equal(displays.Count, displays.Select(d => d.Id).Distinct(StringComparer.OrdinalIgnoreCase).Count());
        // The monitor's device path, which names it across restarts; the GDI name only when a driver gives none.
        Assert.Contains(displays, d => d.Id.StartsWith(@"\\?\DISPLAY#", StringComparison.OrdinalIgnoreCase));
        Assert.All(displays, d =>
        {
            Assert.True(d.Id == d.Device || d.Id.StartsWith(@"\\?\", StringComparison.Ordinal), d.Id);
            if (d.Hz > 1)
                Assert.Contains(d.Hz, d.Rates);
            Assert.Equal(d.Rates.Order(), d.Rates);
            // The scanner's top rate and the tweak's agree.
            var screen = screens.First(s => s.Device == d.Device);
            Assert.Equal((uint)screen.MaxRefreshHz, d.Rates.DefaultIfEmpty(d.Hz).Max());
        });
    }
}
