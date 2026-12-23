namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// What Windows Update's error codes (Wuerror.h) mean for a driver install. A reason Windows Update can't be used now
/// becomes <see cref="WindowsUpdateUnavailableException"/>, so the install is skipped and the rest of the run goes on;
/// any other code is a failure.
/// </summary>
public static class WindowsUpdateErrors
{
    /// <summary>Why Windows Update can't be used now, for a code that says so; null for any other code.</summary>
    public static string? Unavailable(int hr) => WindowsUpdateInfo.Unavailable(hr);

    /// <summary>The exception for a Windows Update error code.</summary>
    /// <param name="action">What failed, finishing "Windows Update couldn't …".</param>
    public static Exception Describe(int hr, string action = "install it", Exception? inner = null) =>
        WindowsUpdateInfo.Describe(hr, action, inner);
}
