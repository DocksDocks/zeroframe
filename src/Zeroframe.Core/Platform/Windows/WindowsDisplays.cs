using System.ComponentModel;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Scan;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Reads the active monitors through the display configuration API, which gives the exact signal rate
/// (239.757 rather than 239), the monitor's EDID name and its preferred mode; EnumDisplaySettings lists the rates on offer.
/// </summary>
internal static class WindowsDisplays
{
    /// <param name="Flags">dmDisplayFlags: DM_INTERLACED or nothing.</param>
    internal readonly record struct Mode(uint Width, uint Height, uint BitsPerPixel, uint Hz, uint Flags)
    {
        /// <summary>The same resolution, colour depth and scan type, at any rate.</summary>
        public bool SameExceptRate(Mode other) =>
            Width == other.Width && Height == other.Height && BitsPerPixel == other.BitsPerPixel && (Flags & DmInterlaced) == (other.Flags & DmInterlaced);
    }

    /// <param name="Device">The GDI name, e.g. \\.\DISPLAY1.</param>
    /// <param name="Name">The monitor's EDID name; null when the driver doesn't give one.</param>
    /// <param name="Path">The monitor's device path.</param>
    internal readonly record struct Screen(string Device, string? Name, string Path, string Connection);

    public static IReadOnlyList<DisplayInfo> Read()
    {
        var (paths, modes) = Query();
        var displays = new List<DisplayInfo>();
        foreach (var path in paths)
        {
            var device = SourceName(path.SourceInfo);
            if (CurrentMode(device) is not { } current)
                continue;
            var target = path.TargetInfo;
            var source = Lookup(modes, path.SourceInfo.ModeInfoIdx, ModeInfoTypeSource)?.SourceMode;
            var signal = Lookup(modes, target.ModeInfoIdx, ModeInfoTypeTarget)?.TargetMode;
            var hz = Rate(signal, current);
            var max = Modes(device)
                .Where(m => m.SameExceptRate(current))
                .Select(m => m.Hz)
                .DefaultIfEmpty(current.Hz)
                .Max();
            var (nativeWidth, nativeHeight) = DesktopPreferredMode(target);
            var name = TargetName(target).Name ?? $"Display {displays.Count + 1}";
            // "The source surface that is located at (0, 0) is always the primary source surface" (DISPLAYCONFIG_SOURCE_MODE).
            displays.Add(new DisplayInfo(
                name, device, Connection(target.OutputTechnology),
                (int)(source?.Width ?? current.Width), (int)(source?.Height ?? current.Height), hz, (int)max,
                (int)nativeWidth, (int)nativeHeight, source is { PositionX: 0, PositionY: 0 }));
        }
        return displays;
    }

    // Called only after validating the source/target mapping in the checklist's single CCD snapshot.
    internal static ChecklistDisplay? ReadChecklistTarget(in DisplayConfigPathInfo path, in DisplayConfigSourceMode source)
    {
        var target = path.TargetInfo;
        var connection = Connection(target.OutputTechnology);
        if (DisplayInfo.IsVirtual(connection))
            return null;
        var (name, monitorPath) = TargetName(target);
        // Windows can force an output even with no monitor attached. Require a monitor device, not just a connector.
        if (monitorPath is null)
            return null;
        var device = SourceName(path.SourceInfo);
        if (string.IsNullOrWhiteSpace(device))
            return null;
        var (nativeWidth, nativeHeight) = DesktopPreferredMode(target);
        return new(device, name, connection, source.Width, source.Height, nativeWidth, nativeHeight);
    }

    /// <summary>
    /// The rate a screen runs at: its signal's exact rate, else its desktop mode's. 1 Hz isn't a rate: Hyper-V's virtual
    /// monitor gives its signal as 1 Hz, as EnumDisplaySettings gives 0 or 1 for "the display hardware's default refresh rate"
    /// (DEVMODE).
    /// </summary>
    internal static double Rate(DisplayConfigVideoSignalInfo? signal, Mode current) =>
        signal is { VSyncFreq: { Denominator: > 0 } sync } && sync.Numerator > sync.Denominator
            ? (double)sync.Numerator / sync.Denominator
            : current.Hz;

    /// <summary>Independent screens with an identifiable physical target. A clone group's shared mode isn't safe to write.</summary>
    internal static IReadOnlyList<Screen> IndependentScreens()
    {
        var screens = new List<Screen>();
        var byDevice = Query().Paths.GroupBy(path => SourceName(path.SourceInfo), StringComparer.OrdinalIgnoreCase);
        foreach (var device in byDevice)
        {
            if (string.IsNullOrWhiteSpace(device.Key) || device.Count() != 1)
                continue;
            var target = device.Single().TargetInfo;
            var (name, monitor) = TargetName(target);
            if (monitor is not null)
                screens.Add(new Screen(device.Key, name, monitor, Connection(target.OutputTechnology)));
        }
        return screens;
    }

    /// <summary>The active paths (one per screen) and the source and target modes they index.</summary>
    internal static unsafe (DisplayConfigPathInfo[] Paths, DisplayConfigModeInfo[] Modes) Query(uint flags = QdcOnlyActivePaths)
    {
        DisplayConfigPathInfo[] paths;
        DisplayConfigModeInfo[] modes;
        int error;
        // The counts can change between the two calls when a monitor is plugged in or out, so retry on that.
        do
        {
            error = GetDisplayConfigBufferSizes(flags, out var pathCount, out var modeCount);
            if (error != 0)
                throw new Win32Exception(error, "Can't read the display configuration.");
            if (pathCount == 0)
                return ([], []);
            paths = new DisplayConfigPathInfo[pathCount];
            modes = new DisplayConfigModeInfo[modeCount];
            fixed (DisplayConfigPathInfo* p = paths)
            fixed (DisplayConfigModeInfo* m = modes)
                error = QueryDisplayConfig(flags, ref pathCount, p, ref modeCount, m, 0);
            if (error == 0)
            {
                Array.Resize(ref paths, (int)pathCount);
                Array.Resize(ref modes, (int)modeCount);
            }
        }
        while (error == ErrorInsufficientBuffer);
        if (error != 0)
            throw new Win32Exception(error, "Can't read the display configuration.");
        return (paths, modes);
    }

    /// <summary>The desktop mode of a screen such as \\.\DISPLAY1; null when it isn't attached.</summary>
    internal static unsafe Mode? CurrentMode(string device)
    {
        var mode = new DevMode { Size = (ushort)sizeof(DevMode) };
        return EnumDisplaySettings(device, EnumCurrentSettings, &mode) ? ToMode(mode) : null;
    }

    /// <summary>Every mode the driver offers for the screen.</summary>
    internal static unsafe IEnumerable<Mode> Modes(string device)
    {
        var list = new List<Mode>();
        var mode = new DevMode { Size = (ushort)sizeof(DevMode) };
        for (uint i = 0; EnumDisplaySettings(device, i, &mode); i++)
            list.Add(ToMode(mode));
        return list;
    }

    internal static Mode ToMode(in DevMode mode) => new(mode.PelsWidth, mode.PelsHeight, mode.BitsPerPel, mode.DisplayFrequency, mode.DisplayFlags);

    internal static DisplayConfigModeInfo? Lookup(DisplayConfigModeInfo[] modes, uint index, uint type) =>
        index != ModeIdxInvalid && index < modes.Length && modes[index].InfoType == type ? modes[index] : null;

    internal static unsafe string SourceName(DisplayConfigPathSourceInfo source)
    {
        var request = new DisplayConfigSourceDeviceName
        {
            Header = new() { Type = DeviceInfoGetSourceName, Size = (uint)sizeof(DisplayConfigSourceDeviceName), AdapterId = source.AdapterId, Id = source.Id },
        };
        var error = DisplayConfigGetDeviceInfo(&request.Header);
        if (error != 0)
            throw new Win32Exception(error, "Can't read a screen's name.");
        return new string(request.ViewGdiDeviceName);
    }

    /// <summary>The monitor's preferred mode in desktop orientation; (0, 0) when the driver doesn't say.</summary>
    private static unsafe (uint Width, uint Height) DesktopPreferredMode(DisplayConfigPathTargetInfo target)
    {
        // The largest offered mode can exceed the panel's native resolution (DSR, DLDSR, VSR, or an accepted 4K signal).
        var request = new DisplayConfigTargetPreferredMode
        {
            Header = new() { Type = DeviceInfoGetTargetPreferredMode, Size = (uint)sizeof(DisplayConfigTargetPreferredMode), AdapterId = target.AdapterId, Id = target.Id },
        };
        if (DisplayConfigGetDeviceInfo(&request.Header) != 0)
            return (0, 0);
        // The preferred timing is in the monitor's own orientation; rotate it like the desktop.
        return target.Rotation is Rotate90 or Rotate270 ? (request.Height, request.Width) : (request.Width, request.Height);
    }

    /// <summary>The monitor's EDID name and its device path; null for each the driver leaves empty.</summary>
    private static unsafe (string? Name, string? Path) TargetName(DisplayConfigPathTargetInfo target)
    {
        var request = new DisplayConfigTargetDeviceName
        {
            Header = new() { Type = DeviceInfoGetTargetName, Size = (uint)sizeof(DisplayConfigTargetDeviceName), AdapterId = target.AdapterId, Id = target.Id },
        };
        if (DisplayConfigGetDeviceInfo(&request.Header) != 0)
            return (null, null);
        var name = new string(request.MonitorFriendlyDeviceName);
        var path = new string(request.MonitorDevicePath);
        return (name.Length > 0 ? name : null, path.Length > 0 ? path : null);
    }

    // DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY values from wingdi.h.
    private static string Connection(uint technology) => technology switch
    {
        0 => "VGA",
        4 => "DVI",
        5 => "HDMI",
        10 => "DisplayPort",
        6 or 11 or 13 or 0x80000000 => "Internal",
        15 => "Miracast",
        16 => "Indirect",
        17 => "Virtual",
        _ => "Other",
    };
}
