using Zeroframe.Core.Scan;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Refresh rates through EnumDisplaySettings and ChangeDisplaySettingsEx. A change is saved to the signed-in user's
/// profile (CDS_UPDATEREGISTRY), so it runs in the user's session, never in a service.
/// </summary>
public sealed class WindowsDisplayModes : IDisplays
{
    public IReadOnlyList<ActiveDisplay> List()
    {
        var displays = new List<ActiveDisplay>();
        foreach (var screen in WindowsDisplays.IndependentScreens())
        {
            if (WindowsDisplays.CurrentMode(screen.Device) is not { } current)
                continue;
            // 0 and 1 stand for the hardware's default rate (DEVMODE), not a rate to pick.
            var rates = WindowsDisplays.Modes(screen.Device)
                .Where(m => m.SameExceptRate(current) && m.Hz > 1)
                .Select(m => m.Hz)
                .Distinct()
                .Order()
                .ToList();
            displays.Add(new ActiveDisplay(
                screen.Path, screen.Device, screen.Name ?? screen.Device, DisplayInfo.IsVirtual(screen.Connection),
                current.Width, current.Height, current.Hz, rates));
        }
        return displays;
    }

    public void SetRefreshRate(ActiveDisplay display, uint hz)
    {
        var device = display.Device;
        bool SameMonitor() => WindowsDisplays.IndependentScreens().Any(screen =>
            string.Equals(screen.Path, display.Id, StringComparison.OrdinalIgnoreCase)
            && screen.Device.Equals(device, StringComparison.OrdinalIgnoreCase)
            && !DisplayInfo.IsVirtual(screen.Connection));

        var before = WindowsDisplays.CurrentMode(device);
        if (!SameMonitor() || before is not { } mode || mode.Width != display.Width || mode.Height != display.Height || mode.Hz != display.Hz)
            throw new InvalidOperationException($"{display.Name}'s display mode changed before Zeroframe could switch its rate.");
        if (!WindowsDisplays.Modes(device).Any(m => m.SameExceptRate(mode) && m.Hz == hz))
            throw new InvalidOperationException($"{display.Name} doesn't offer {hz} Hz at {mode.Width}x{mode.Height}.");

        SwitchMode(display.Name, mode, hz,
            (next, flags) => ChangeMode(device, next, flags),
            () => WindowsDisplays.CurrentMode(device), SameMonitor);
    }

    // Kept separate from the native calls so the driver response and live readback can be tested independently.
    internal static void SwitchMode(string name, WindowsDisplays.Mode before, uint hz,
        Func<WindowsDisplays.Mode, uint, int> change, Func<WindowsDisplays.Mode?> current, Func<bool> sameMonitor)
    {
        var target = before with { Hz = hz };
        Check(change(target, CdsTest), name, hz);
        if (!sameMonitor() || !Matches(current, before))
            throw new InvalidOperationException($"{name}'s display mode changed before Zeroframe could switch its rate.");

        string failure;
        try
        {
            Check(change(target, CdsUpdateRegistry), name, hz);
            if (sameMonitor() && Matches(current, target))
                return;
            failure = $"{name} did not switch to {hz} Hz with its previous display mode.";
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            failure = error.Message;
        }

        string? rollbackFailure = null;
        try
        {
            if (!sameMonitor())
                rollbackFailure = "the monitor is no longer on the same independent display output";
            else
            {
                Check(change(before, CdsUpdateRegistry), name, before.Hz);
                if (!sameMonitor() || !Matches(current, before))
                    rollbackFailure = "Windows did not report the previous mode";
            }
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            rollbackFailure = error.Message;
        }

        throw new InvalidOperationException(rollbackFailure is null
            ? $"{failure} Zeroframe verified the previous mode was restored."
            : $"{failure} Zeroframe could not verify restoration of the previous mode: {rollbackFailure.TrimEnd('.')}. Check Windows display settings and retry undo.");
    }

    private static bool Matches(Func<WindowsDisplays.Mode?> current, WindowsDisplays.Mode expected) =>
        current() is { } mode && mode.SameExceptRate(expected) && mode.Hz == expected.Hz;

    private static unsafe int ChangeMode(string device, WindowsDisplays.Mode mode, uint flags)
    {
        var native = DevModeOf(mode);
        return ChangeDisplaySettingsEx(device, &native, 0, flags, 0);
    }

    // The five fields EnumDisplaySettings fills, all but the rate as they are now. Position and orientation aren't
    // passed, so they stay.
    private static unsafe DevMode DevModeOf(WindowsDisplays.Mode mode) => new()
    {
        Size = (ushort)sizeof(DevMode),
        Fields = DmBitsPerPel | DmPelsWidth | DmPelsHeight | DmDisplayFlags | DmDisplayFrequency,
        BitsPerPel = mode.BitsPerPixel,
        PelsWidth = mode.Width,
        PelsHeight = mode.Height,
        DisplayFlags = mode.Flags,
        DisplayFrequency = mode.Hz,
    };

    private static void Check(int result, string device, uint hz)
    {
        if (result == DispChangeSuccessful)
            return;
        var why = result switch
        {
            DispChangeRestart => "Windows can only switch it after a restart",
            DispChangeBadMode => "the mode isn't supported",
            DispChangeFailed => "the display driver refused it",
            DispChangeNotUpdated => "Windows couldn't save it to the user profile",
            _ => $"Windows returned {result}",
        };
        throw new InvalidOperationException($"Couldn't set {device} to {hz} Hz: {why}.");
    }
}
