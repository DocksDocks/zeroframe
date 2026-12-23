using System.Buffers.Binary;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

/// <summary>
/// Runs the checklist's real read-only queries, which all work without admin, so layout and query mistakes show up.
/// Only checks what holds on any PC, never this one's values.
/// </summary>
public sealed class WindowsChecklistSourcesTests(WindowsChecklistSources sources)
    : IClassFixture<WindowsChecklistSources>
{
    [Fact]
    public void Checklist_structs_match_the_headers()
    {
        Assert.Equal(16, Marshal.SizeOf<NativeMethods.TpmDeviceInfo>());
        Assert.Equal(24, Marshal.SizeOf<NvApi.VrrInfo>());
        // MAKE_NVAPI_VERSION(type, ver) = sizeof(type) | ver << 16
        Assert.Equal(0x10018u, NvApi.VrrInfo.Version1);
        // DISPLAYCONFIG_TARGET_PREFERRED_MODE: header, width, height, then the 8-byte-aligned video signal info.
        Assert.Equal(80, Marshal.SizeOf<NativeMethods.DisplayConfigTargetPreferredMode>());
        Assert.Equal(32, (int)Marshal.OffsetOf<NativeMethods.DisplayConfigTargetPreferredMode>(nameof(NativeMethods.DisplayConfigTargetPreferredMode.TargetMode)));
        // DXGI_ADAPTER_DESC1: WCHAR[128], four UINTs, three SIZE_Ts, a LUID and UINT Flags, padded to 8 bytes.
        Assert.Equal(312, Unsafe.SizeOf<NativeMethods.DxgiAdapterDesc1>());
        Assert.Equal(272, (int)Marshal.OffsetOf<NativeMethods.DxgiAdapterDesc1>(nameof(NativeMethods.DxgiAdapterDesc1.DedicatedVideoMemory)));
        Assert.Equal(304, (int)Marshal.OffsetOf<NativeMethods.DxgiAdapterDesc1>(nameof(NativeMethods.DxgiAdapterDesc1.Flags)));
    }

    [Fact]
    public void Acpi_tables_are_listed_and_read_whole()
    {
        var tables = sources.AcpiTables();

        Assert.Contains("FACP", tables);
        Assert.All(tables, t => Assert.Equal(4, t.Length));
        // The header's own length matches, and every ACPI table's bytes sum to 0 (its checksum byte makes them).
        var facp = sources.AcpiTable("FACP")!;
        Assert.Equal("FACP"u8.ToArray(), facp[..4]);
        Assert.Equal((uint)facp.Length, BinaryPrimitives.ReadUInt32LittleEndian(facp.AsSpan(4)));
        Assert.Equal(0, facp.Aggregate(0, (sum, b) => (sum + b) & 0xFF));
        Assert.Null(sources.AcpiTable("ZFZF"));
        Assert.Throws<ArgumentException>(() => sources.AcpiTable("FACPX"));
    }

    [Theory]
    [InlineData("Microsoft Corporation", "Virtual Machine", true)]
    [InlineData("VMware, Inc.", "VMware7,1", true)]
    [InlineData("innotek GmbH", "VirtualBox", true)]
    [InlineData("QEMU", "Standard PC (Q35 + ICH9, 2009)", true)]
    [InlineData("Red Hat", "KVM", true)]
    [InlineData("Xen", "HVM domU", true)]
    [InlineData("Parallels Software International Inc.", "Parallels Virtual Platform", true)]
    [InlineData("Microsoft Corporation", "Surface Laptop 5", false)]
    [InlineData("Gigabyte Technology Co., Ltd.", "B550M AORUS ELITE", false)]
    [InlineData(null, null, false)]
    public void Virtual_machines_are_told_from_their_maker_and_model(string? maker, string? model, bool expected) =>
        Assert.Equal(expected, WindowsChecklistSources.IsVirtualMachine(maker, model));

    [Fact]
    public void Uptime_counts_from_before_this_process_started()
    {
        using var self = Process.GetCurrentProcess();
        var uptime = TimeSpan.FromMilliseconds((long)NativeMethods.GetTickCount64());

        // Environment.TickCount64 leaves time asleep out from .NET 11 on, so it can only fall behind; the slack covers
        // the timer's 10-16 ms steps.
        Assert.True(uptime >= TimeSpan.FromMilliseconds(Environment.TickCount64 - 100));
        Assert.True(DateTime.UtcNow - uptime <= self.StartTime.ToUniversalTime().AddSeconds(1));
    }

    [Fact]
    public void Displays_report_their_native_mode()
    {
        var displays = sources.Displays();

        Assert.NotEmpty(displays);
        // The monitor's preferred mode, which DSR or a desktop set above it can exceed: only its shape is sure.
        Assert.All(displays, d =>
        {
            Assert.True(d.NativeWidth >= 0 && d.NativeHeight >= 0);
            Assert.Equal(d.NativeWidth == 0, d.NativeHeight == 0);
        });
        Assert.Contains(displays, d => d.NativeWidth > 0);
    }

    [Fact]
    public void Unknown_display_sources_have_no_checklist_refresh_or_vrr_readings()
    {
        const string unknownSource = @"\\.\ZEROFRAMENOSUCHDISPLAY";
        Assert.Null(sources.DisplayRefresh(unknownSource));
        Assert.Null(sources.NvidiaDisplay(unknownSource));
    }

    [NvidiaGpuFact]
    public void Nvidia_driver_version_is_read_on_nvidia_hardware()
    {
        var driver = sources.NvidiaDriver();
        Assert.NotNull(driver);
        Assert.Matches(@"^\d{3,}\.\d{2}$", driver.Version);
        Assert.False(string.IsNullOrWhiteSpace(driver.Branch));
    }

    [Fact]
    public void Graphics_adapters_are_read_without_the_software_renderer()
    {
        var desc = new NativeMethods.DxgiAdapterDesc1 { DedicatedVideoMemory = (nuint)(3UL << 30) };
        Encoding.Unicode.GetBytes(" Contoso GPU").CopyTo(MemoryMarshal.AsBytes(MemoryMarshal.CreateSpan(ref desc, 1)));

        Assert.Equal(new GpuMemory("Contoso GPU", 3UL << 30), WindowsChecklistSources.HardwareAdapter(desc));
        Assert.Null(WindowsChecklistSources.HardwareAdapter(desc with { Flags = NativeMethods.DxgiAdapterFlagSoftware }));
        Assert.All(sources.GraphicsAdapters(), a => Assert.False(string.IsNullOrWhiteSpace(a.Name)));
    }

    [Fact]
    public void System_log_clock_corrections_preserve_events_in_timestamp_order()
    {
        var start = DateTimeOffset.UnixEpoch;
        List<LoggedEvent> events = [new("test", 1, start), new("test", 2, start.AddMinutes(1)), new("test", 3, start.AddMinutes(-1))];
        WindowsChecklistSources.OrderByEventTime(events);
        Assert.Equal(new[] { 2, 1, 3 }, events.Select(e => e.Id));
    }

    [Fact]
    public void System_log_filters_are_built_from_the_provider_ids_and_time()
    {
        var since = new DateTime(2026, 10, 27, 20, 45, 42, 7, DateTimeKind.Utc);

        Assert.Equal(
            "*[System[Provider[@Name='Tcpip'] and (EventID=4227 or EventID=4266) and TimeCreated[@SystemTime>='2026-10-27T20:45:42.007Z']]]",
            WindowsChecklistSources.SystemLogFilter("Tcpip", [4227, 4266], since));
        Assert.Equal(
            "*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and TimeCreated[@SystemTime>='2026-10-27T20:45:42.007Z']]]",
            WindowsChecklistSources.SystemLogFilter("Microsoft-Windows-WHEA-Logger", [], since));
        Assert.Throws<ArgumentException>(() => WindowsChecklistSources.SystemLogFilter("x' or '1'='1", [], since));
        Assert.Throws<ArgumentOutOfRangeException>(() => WindowsChecklistSources.SystemLogFilter("Tcpip", [-1], since));
    }
}

public sealed class WindowsChecklistSourcesFirmwareTests
{
    [Fact]
    public void Firmware_strings_are_trimmed_and_placeholders_dropped()
    {
        var sources = new WindowsChecklistSources();
        var firmware = sources.Firmware();

        Assert.All(new[] { firmware.BiosVersion, firmware.BoardMaker, firmware.BoardProduct }.OfType<string>(), s =>
        {
            Assert.Equal(s.Trim(), s);
            Assert.NotEqual("Default string", s, StringComparer.OrdinalIgnoreCase);
        });
        if (firmware.BiosDate is { } date)
            Assert.InRange(date, new DateOnly(1990, 1, 1), DateOnly.FromDateTime(DateTime.Today.AddDays(1)));
        Assert.True(Enum.IsDefined(sources.BootFirmware()));
    }
}

public sealed class WindowsChecklistSourcesHardwareTests
{
    [Fact]
    public void Tpm_memory_and_processor_are_read()
    {
        var sources = new WindowsChecklistSources();
        Assert.Contains(sources.TpmVersion(), new int?[] { null, 1, 2 });
        var memory = sources.Memory();
        Assert.NotEmpty(memory);
        Assert.All(memory, m => Assert.True(m.Bytes > 0));
        var processor = sources.Processor();
        // The machine's count: Environment.ProcessorCount shrinks under an affinity mask or a job's CPU limit.
        Assert.Equal((int)NativeMethods.GetActiveProcessorCount(NativeMethods.AllProcessorGroups), processor.LogicalProcessors);
        Assert.InRange(processor.Cores, 1, processor.LogicalProcessors);
        Assert.False(string.IsNullOrWhiteSpace(processor.Name));
    }
}

public sealed class WindowsChecklistSourcesProcessorPowerTests
{
    [Fact]
    public void Processor_power_reports_are_one_per_cpu()
    {
        var power = new WindowsChecklistSources().ProcessorPower();
        var cpus = (int)NativeMethods.GetActiveProcessorCount(NativeMethods.AllProcessorGroups);

        Assert.InRange(power.Count, 0, cpus);
        Assert.Equal(power.Count, power.Select(p => p.Cpu).Distinct().Count());
        Assert.All(power, p =>
        {
            Assert.InRange(p.Cpu, 0, cpus - 1);
            Assert.InRange(p.IdleStates, 0, 16);
        });
    }
}

public sealed class WindowsChecklistSourcesNetworkTests
{
    [Fact]
    public void Installed_programs_and_the_default_route_are_read()
    {
        var sources = new WindowsChecklistSources();
        var programs = sources.Programs();

        Assert.NotEmpty(programs);
        Assert.All(programs, p => Assert.False(string.IsNullOrWhiteSpace(p.Key)));
        if (sources.DefaultRoute() is { } link)
        {
            Assert.False(string.IsNullOrWhiteSpace(link.Name));
            Assert.True(!link.Hardware || link.Description.Length > 0);
            if (sources.SpeedDuplex(link.Name) is { } speedDuplex)
            {
                Assert.Equal(link.Name, speedDuplex.Adapter);
                Assert.Equal("*SpeedDuplex", speedDuplex.Keyword);
            }
        }
        Assert.Null(sources.SpeedDuplex("Zeroframe-No-Such-Adapter"));
    }
}

public sealed class WindowsChecklistSourcesEventLogTests
{
    [Fact]
    public void System_log_events_come_newest_first_and_none_is_not_an_error()
    {
        var sources = new WindowsChecklistSources();
        Assert.Empty(sources.SystemEvents("Zeroframe-No-Such-Provider", [], TimeSpan.FromDays(1)));
        var events = sources.SystemEvents("Microsoft-Windows-Kernel-Processor-Power", [55], TimeSpan.FromDays(30));
        Assert.All(events, e => Assert.Equal(("Microsoft-Windows-Kernel-Processor-Power", 55), (e.Provider, e.Id)));
        for (int i = 1; i < events.Count; i++)
            Assert.True(events[i - 1].Time >= events[i].Time);
    }
}
