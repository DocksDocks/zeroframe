using System.Globalization;
using System.Management;
using Zeroframe.Core.Model;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// This boot of Windows, read without admin: Win32_OperatingSystem's LastBootUpTime ("Date and time the operating system was
/// last restarted"), CurrentBuild and UBR from CurrentVersion, and Fast Startup's HiberbootEnabled.
/// https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-operatingsystem
/// </summary>
public sealed class WindowsBootInfo(IRegistry registry) : IBootInfo
{
    private const string CurrentVersion = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    /// <summary>The value the Control Panel's "Turn on fast startup" sets (also power.json's hibernation tweak).</summary>
    internal const string PowerKey = @"SYSTEM\CurrentControlSet\Control\Session Manager\Power";

    public DateTimeOffset LastBootUpTime =>
        Wmi.Query(@"root\cimv2", "SELECT LastBootUpTime FROM Win32_OperatingSystem")
            .Select(o => o["LastBootUpTime"] as string)
            .FirstOrDefault(s => !string.IsNullOrEmpty(s)) is { } dmtf
            // A DMTF datetime with its UTC offset, converted to the PC's own time zone.
            ? new DateTimeOffset(ManagementDateTimeConverter.ToDateTime(dmtf)).ToUniversalTime()
            : throw new InvalidOperationException("Windows didn't say when it started.");

    public OsBuild Build => new(Number("CurrentBuild"), Number("UBR"));

    public bool FastStartupEnabled => registry.Get(RegHive.HKLM, PowerKey, "HiberbootEnabled")?.ToNative() is uint on && on == 1;

    /// <summary>CurrentBuild is a string, UBR a DWORD; 0 when missing.</summary>
    private int Number(string name) => registry.Get(RegHive.HKLM, CurrentVersion, name)?.ToNative() switch
    {
        string s when int.TryParse(s, NumberStyles.None, CultureInfo.InvariantCulture, out var n) => n,
        uint n => (int)n,
        _ => 0,
    };
}
