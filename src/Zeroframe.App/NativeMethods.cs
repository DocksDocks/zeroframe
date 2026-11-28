using System.Runtime.InteropServices;

namespace Zeroframe.App;

internal static partial class NativeMethods
{
    /// <summary>DWMWA_USE_IMMERSIVE_DARK_MODE: a dark title bar, from Windows 11 build 22000.</summary>
    internal const int DwmwaUseImmersiveDarkMode = 20;

    /// <summary>ASFW_ANY: every process may take the foreground once.</summary>
    internal const uint AsfwAny = uint.MaxValue;

    /// <summary>Returns an HRESULT.</summary>
    [LibraryImport("dwmapi.dll")]
    internal static partial int DwmSetWindowAttribute(nint window, int attribute, in int value, int size);

    /// <summary>Only from the thread that made <paramref name="window"/>.</summary>
    [LibraryImport("user32.dll", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool ShutdownBlockReasonCreate(nint window, string reason);

    /// <summary>Only from the thread that made <paramref name="window"/>.</summary>
    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool ShutdownBlockReasonDestroy(nint window);

    /// <summary>Fails unless this process may take the foreground itself.</summary>
    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool AllowSetForegroundWindow(uint processId);

    /// <summary>WTS_CURRENT_SERVER_HANDLE and WTS_CURRENT_SESSION.</summary>
    private const nint ThisServer = 0;
    private const int ThisSession = -1;

    // WTS_INFO_CLASS values.
    private const int WtsUserName = 5;
    private const int WtsDomainName = 7;

    [LibraryImport("wtsapi32.dll", EntryPoint = "WTSQuerySessionInformationW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool WTSQuerySessionInformation(nint server, int session, int infoClass, out nint buffer, out int bytes);

    [LibraryImport("wtsapi32.dll")]
    private static partial void WTSFreeMemory(nint memory);

    /// <summary>"DOMAIN\user" signed in to this session, whoever this process runs as; null when Windows doesn't say.</summary>
    internal static string? SessionUserName() =>
        SessionString(WtsDomainName) is { Length: > 0 } domain && SessionString(WtsUserName) is { Length: > 0 } user
            ? $@"{domain}\{user}"
            : null;

    private static string? SessionString(int infoClass)
    {
        if (!WTSQuerySessionInformation(ThisServer, ThisSession, infoClass, out var buffer, out _))
            return null;
        try
        {
            return Marshal.PtrToStringUni(buffer);
        }
        finally
        {
            WTSFreeMemory(buffer);
        }
    }
}
