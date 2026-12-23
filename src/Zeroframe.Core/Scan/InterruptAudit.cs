using Zeroframe.Core.Catalog;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Scan;

/// <summary>Whether a PCI device is set to use message-signaled interrupts (MSI), and why Zeroframe would or wouldn't change it.</summary>
public enum MsiStatus
{
    /// <summary>
    /// MSISupported is 1: the device uses MSI once it has started with that setting. A device that isn't running is On
    /// too; <see cref="InterruptAudit.Failing"/> tells whether it failed.
    /// </summary>
    On,
    /// <summary>The hardware supports MSI and the driver never set MSISupported, so devices.msi-mode turns it on.</summary>
    Switchable,
    /// <summary>
    /// The device has a Device Manager problem code (disabled, waiting or failed), so it's left alone: a problem it
    /// already has would otherwise look like its driver can't handle MSI.
    /// </summary>
    NotRunning,
    /// <summary>The driver set MSISupported to 0 on purpose (Microsoft's HD Audio driver does), so MSI stays off.</summary>
    DriverOff,
    /// <summary>A kind of device Zeroframe never changes (<see cref="Guardrails.MsiProblem"/>).</summary>
    Guarded,
    /// <summary>The hardware has no MSI or doesn't say, or the device has no driver.</summary>
    Unsupported,
}

/// <param name="Why">The reason, for any status but On and Switchable.</param>
/// <param name="SharesLineWith">Other PCI devices on the same line-based interrupts.</param>
public sealed record AuditedInterrupt(PciDevice Device, MsiStatus Status, string? Why, IReadOnlyList<string> SharesLineWith);

/// <summary>
/// Which PCI devices use line-based interrupts, and which of them devices.msi-mode switches to MSI. The tweak picks its
/// devices with <see cref="Classify"/> too, so the report and the tweak always agree.
/// </summary>
public static class InterruptAudit
{
    /// <summary>
    /// Devices that hold an interrupt now, that the tweak would switch, or that aren't working: a device whose driver can't
    /// handle MSI fails to start after the switch, and then holds no interrupt at all.
    /// </summary>
    public static IReadOnlyList<AuditedInterrupt> Run(IReadOnlyList<PciDevice> devices)
    {
        var byLine = new Dictionary<uint, List<(int Index, PciDevice Device)>>();
        for (var i = 0; i < devices.Count; i++)
        {
            var device = devices[i];
            foreach (var line in device.Lines)
            {
                if (!byLine.TryGetValue(line, out var list))
                    byLine[line] = list = [];
                if (list.Count == 0 || list[^1].Index != i)
                    list.Add((i, device));
            }
        }

        IReadOnlyList<string> SharedWith(int index, PciDevice device)
        {
            if (device.Lines.Length == 0)
                return [];
            if (device.Lines.Length == 1)
            {
                var peers = byLine[device.Lines[0]];
                if (peers.Count <= 1)
                    return [];
                var names = new List<string>(peers.Count - 1);
                foreach (var (otherIndex, other) in peers)
                {
                    if (otherIndex != index)
                        names.Add(other.Name);
                }
                return names;
            }
            var seen = new HashSet<int> { index };
            var shared = new List<(int Index, string Name)>();
            foreach (var line in device.Lines)
            {
                foreach (var (otherIndex, other) in byLine[line])
                {
                    if (seen.Add(otherIndex))
                        shared.Add((otherIndex, other.Name));
                }
            }
            if (shared.Count > 1)
                shared.Sort(static (a, b) => a.Index.CompareTo(b.Index));
            return shared.ConvertAll(static s => s.Name);
        }

        var results = new List<AuditedInterrupt>();
        for (var i = 0; i < devices.Count; i++)
        {
            var device = devices[i];
            var verdict = Classify(device);
            if (device.Messages > 0 || device.Lines.Length > 0 || device.Problem is not null || verdict.Status == MsiStatus.Switchable)
                results.Add(new AuditedInterrupt(device, verdict.Status, verdict.Why, SharedWith(i, device)));
        }
        return results.OrderBy(a => a.Device.Name, StringComparer.OrdinalIgnoreCase).ToList();
    }

    /// <summary>Device Manager's code for a device someone disabled (CM_PROB_DISABLED).</summary>
    public const uint DisabledProblem = 22;

    /// <summary>What to do about a device that fails with MSI set, if devices.msi-mode set it.</summary>
    public const string UndoAdvice =
        "undo it (zeroframe revert --all --tweak devices.msi-mode), leave it out (zeroframe select --exclude devices.msi-mode) and restart";

    // Device Manager codes (cfg.h, Microsoft's CM_PROB_* pages) for a device that was turned off or is being removed
    // (21, 22, 29, 32, 44-47), that a DMA protection policy blocks (55), or that waits for a restart, another device, the
    // debugger or class setup (14, 51, 53, 56): no sign that its driver failed.
    private static readonly uint[] Stopped = [14, 21, 22, 29, 32, 44, 45, 46, 47, 51, 53, 55, 56];

    // Codes for a driver that couldn't be installed or loaded, or for a registry problem: the driver never started the
    // device, so MSI can't be the cause.
    private static readonly uint[] NotLoaded = [1, 18, 19, 28, 31, 37, 38, 39, 40, 41, 48, 49, 50, 52];

    /// <summary>A kind of device the tweak may switch, with hardware that supports MSI, whatever its driver set.</summary>
    public static bool MsiCapable(PciDevice d) =>
        Guardrails.MsiProblem(d.ClassCode) is null && (d.Supports & (PciInterruptSupport.Msi | PciInterruptSupport.MsiX)) != 0;

    /// <summary>The device has a problem code that means it failed, not that it was turned off or waits for something.</summary>
    public static bool Failing(PciDevice d) => d.Problem is { } code && !Stopped.Contains(code);

    /// <summary>
    /// MSI is set on a device the tweak could have switched, and its driver loaded but the device failed to start or run:
    /// what a driver that can't handle MSI leaves behind.
    /// </summary>
    public static bool FailedWithMsi(PciDevice d) =>
        d.MsiSupported == 1 && MsiCapable(d) && Failing(d) && !NotLoaded.Contains(d.Problem!.Value);

    /// <summary>One line on the device for the drivers report.</summary>
    public static string Verdict(AuditedInterrupt a) => a.Device.Problem switch
    {
        DisabledProblem => "It's disabled in Device Manager.",
        { } code when !Failing(a.Device) => $"It isn't running now (Device Manager code {code}).",
        { } code => $"It isn't working (Device Manager code {code})."
            + (FailedWithMsi(a.Device) ? $" If devices.msi-mode switched it to MSI, {UndoAdvice}." : ""),
        null => a.Status switch
        {
            MsiStatus.Switchable => "Supports MSI: devices.msi-mode turns it on.",
            MsiStatus.On when MsiCapable(a.Device) => "MSISupported is 1: it switches to MSI at the next restart.",
            MsiStatus.On => "MSISupported is 1, but Windows still gives it a line-based interrupt.",
            _ => a.Why ?? "",
        },
    };

    public static (MsiStatus Status, string? Why) Classify(PciDevice d)
    {
        if (d.MsiSupported == 1)
            return (MsiStatus.On, null);
        if (d.Problem is { } code)
            return (MsiStatus.NotRunning, code == DisabledProblem ? "It's disabled in Device Manager."
                : Failing(d) ? $"It isn't working (Device Manager code {code}), so it's left alone."
                : $"It isn't running now (Device Manager code {code}), so it's left alone.");
        if (Guardrails.MsiProblem(d.ClassCode) is { } problem)
            return (MsiStatus.Guarded, problem);
        if (!MsiCapable(d))
            return (MsiStatus.Unsupported, d.Supports == PciInterruptSupport.None ? "It doesn't say whether it supports MSI." : "The hardware has no MSI.");
        if (d.MsiSupported is { } value)
            return (MsiStatus.DriverOff, $"Its driver{(d.Driver is { } driver ? $" ({driver})" : "")} sets MSISupported={value}, so MSI stays off.");
        if (d.Driver is null || d.Keys == MsiKeys.None)
            return (MsiStatus.Unsupported, "It has no driver.");
        return (MsiStatus.Switchable, null);
    }
}
