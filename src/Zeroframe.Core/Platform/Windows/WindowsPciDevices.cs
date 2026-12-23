using System.Runtime.InteropServices;
using System.Security;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;
using static Zeroframe.Core.Platform.Windows.DevNodes;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// PCI devices through the configuration manager (cfgmgr32). Microsoft reserves the Enum registry tree for Windows,
/// so a device's MSI setting is reached through its hardware key (CM_Open_DevNode_Key), where the driver's INF wrote it.
/// </summary>
public sealed class WindowsPciDevices : IPciDevices
{
    private const string InterruptManagement = "Interrupt Management";
    private const string MsiProperties = @"Interrupt Management\MessageSignaledInterruptProperties";
    private const string MsiSupported = "MSISupported";

    // Property keys from devpkey.h and pciprop.h; the common ones are in DevNodes.
    private static readonly Guid PciProperties = new("3ab22e31-8264-4b4e-9af5-a8d2d8e33e62");
    private static readonly Guid InstallProperties = new("83da6326-97a6-4088-9453-a1923f573b29");
    private static readonly DevPropKey InstallDate = new() { FmtId = InstallProperties, Pid = 100 };
    private static readonly DevPropKey BaseClass = new() { FmtId = PciProperties, Pid = 3 };
    private static readonly DevPropKey SubClass = new() { FmtId = PciProperties, Pid = 4 };
    private static readonly DevPropKey InterruptSupport = new() { FmtId = PciProperties, Pid = 14 };

    private IReadOnlyList<PciDevice>? _devices;

    public IReadOnlyList<PciDevice> List()
    {
        if (_devices is not null)
            return _devices;
        var devices = new List<PciDevice>();
        foreach (var id in PresentDevices("PCI"))
        {
            // Removed since the listing.
            if (Locate(id) is not { } node)
                continue;
            var (msiSupported, keys, _) = ReadMsi(node);
            var (messages, lines) = Interrupts(node);
            devices.Add(new PciDevice(
                id,
                ReadString(node, Name) ?? id,
                // The class bytes come back as UINT32 values.
                ReadUInt32(node, BaseClass) is { } baseClass && ReadUInt32(node, SubClass) is { } subClass ? (ushort)((baseClass & 0xFF) << 8 | subClass & 0xFF) : null,
                (PciInterruptSupport)(ReadUInt32(node, InterruptSupport) ?? 0),
                Driver(node),
                msiSupported,
                keys,
                messages,
                lines,
                Problem(node)));
        }
        return _devices = devices;
    }

    // An unplugged device keeps its install date too.
    public MsiSetting? GetMsiSupported(string instanceId) =>
        Locate(instanceId, unplugged: true) is { } node && ReadMsi(node) is ({ } value, _, { } written)
            ? new MsiSetting(value, written, ReadFileTime(node, InstallDate))
            : null;

    public MsiKeys GetMsiKeys(string instanceId) => Locate(instanceId, unplugged: true) is { } node ? ReadMsi(node).Keys : MsiKeys.None;

    public void SetMsiSupported(string instanceId, uint? value)
    {
        try
        {
            using var key = OpenHardwareKey(Require(instanceId), writable: true)
                ?? throw new InvalidOperationException($"{instanceId} has no hardware key.");
            if (value is { } v)
            {
                using var properties = key.CreateSubKey(MsiProperties, writable: true);
                properties.SetValue(MsiSupported, unchecked((int)v), RegistryValueKind.DWord);
            }
            else
            {
                using var properties = key.OpenSubKey(MsiProperties, writable: true);
                properties?.DeleteValue(MsiSupported, throwOnMissingValue: false);
            }
        }
        finally
        {
            _devices = null;
        }
    }

    public void DeleteEmptyKeys(string instanceId, MsiKeys keep)
    {
        try
        {
            if (Locate(instanceId, unplugged: true) is not { } node)
                return;
            using var key = OpenHardwareKey(node, writable: true);
            if (key is null)
                return;
            foreach (var (path, level) in new[] { (MsiProperties, MsiKeys.Properties), (InterruptManagement, MsiKeys.InterruptManagement) })
            {
                if (level <= keep)
                    return;
                using (var subKey = key.OpenSubKey(path))
                {
                    if (subKey is null)
                        continue;
                    if (subKey.SubKeyCount > 0 || subKey.ValueCount > 0)
                        return;
                }
                key.DeleteSubKey(path, throwOnMissingSubKey: false);
            }
        }
        finally
        {
            _devices = null;
        }
    }

    /// <returns>The value, how many of its keys exist, and when the MessageSignaledInterruptProperties key was last written.</returns>
    private static (uint? Value, MsiKeys Keys, DateTimeOffset? Written) ReadMsi(uint node)
    {
        using var key = OpenHardwareKey(node, writable: false);
        if (key is null)
            return (null, MsiKeys.None, null);
        try
        {
            using var management = key.OpenSubKey(InterruptManagement);
            using var properties = management?.OpenSubKey("MessageSignaledInterruptProperties");
            if (properties is null)
                return (null, management is not null ? MsiKeys.InterruptManagement : MsiKeys.HardwareKey, null);
            // Windows reads a DWORD. Anything else stored there doesn't turn MSI on, so it counts as 0 and is never overwritten.
            var value = properties.GetValue(MsiSupported) switch
            {
                null => (uint?)null,
                int dword => unchecked((uint)dword),
                _ => 0u,
            };
            var error = RegQueryInfoKey(properties.Handle.DangerousGetHandle(), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, out var written);
            if (error != 0)
                throw new InvalidOperationException($"Couldn't read when a device's MSI setting was written (error {error}).");
            return (value, MsiKeys.Properties, DateTimeOffset.FromFileTime(written));
        }
        catch (SecurityException e)
        {
            // A subkey locked down further than the hardware key: callers handle access errors as "needs admin".
            throw new UnauthorizedAccessException("Windows refused to read a device's settings: that needs admin.", e);
        }
    }

    /// <summary>The driver's INF and version, e.g. "hdaudbus.inf 10.0.26100.9711"; null without a driver.</summary>
    private static string? Driver(uint node) =>
        ReadString(node, DriverInfPath) is { } inf ? $"{inf} {ReadString(node, DriverVersion)}".TrimEnd() : null;

    /// <summary>
    /// The interrupts Windows assigned the device. Message-signaled ones are numbered down from 0xFFFFFFFE (Device Manager
    /// shows them as negative IRQs); a line-based one is the interrupt controller input the device is wired to.
    /// </summary>
    private static unsafe (int Messages, uint[] Lines) Interrupts(uint node)
    {
        // Nothing assigned (a bridge without interrupts, or a device that hasn't started) lists none.
        var messages = 0;
        var lines = new List<uint>();
        foreach (var data in Resources(node, ResTypeIrq, "read a device's interrupts"))
        {
            if (data.Length < sizeof(IrqDes64))
                throw new InvalidOperationException($"An interrupt descriptor of {data.Length} bytes is shorter than IRQ_DES.");
            var irq = MemoryMarshal.Read<IrqDes64>(data).AllocNum;
            if (irq > int.MaxValue)
                messages++;
            else
                lines.Add(irq);
        }
        return (messages, lines.ToArray());
    }

    /// <summary>The device's hardware key, or null when it has none. Never created here: the device manager owns it.</summary>
    private static RegistryKey? OpenHardwareKey(uint node, bool writable)
    {
        var cr = CM_Open_DevNode_Key(node, writable ? KeyRead | KeyWrite : KeyRead, 0, RegDispositionOpenExisting, out var handle, CmRegistryHardware);
        if (cr == CrNoSuchRegistryKey)
            return null;
        Check(cr, writable ? "change a device's settings" : "read a device's settings");
        return RegistryKey.FromHandle(new SafeRegistryHandle(handle, ownsHandle: true), RegistryView.Registry64);
    }

    private static uint Require(string instanceId) =>
        Locate(instanceId, unplugged: true) ?? throw new InvalidOperationException($"Device {instanceId} isn't installed.");
}
