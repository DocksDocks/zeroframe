namespace Zeroframe.Core.Platform;

/// <summary>
/// What Windows Update's error codes (Wuerror.h) mean for a driver install, and the message when a driver install is
/// refused from SYSTEM. A reason Windows Update can't be used now becomes <see cref="WindowsUpdateUnavailableException"/>,
/// so the install is skipped and the rest of the run goes on; any other code is a failure.
/// </summary>
public static class WindowsUpdateInfo
{
    internal const string FromService = "Zeroframe installs drivers only when you run it, never from its service.";

    private const int NoConnection = unchecked((int)0x8024001F);           // WU_E_NO_CONNECTION
    private const int NameNotResolved = unchecked((int)0x8024402C);        // WU_E_PT_WINHTTP_NAME_NOT_RESOLVED
    private const int CancelledByPolicy = unchecked((int)0x8024002F);      // WU_E_CALL_CANCELLED_BY_POLICY: DisableWindowsUpdateAccess
    private const int UserAccessDisabled = unchecked((int)0x80240025);     // WU_E_USER_ACCESS_DISABLED: a Group Policy setting
    private const int UnmanagedServerBlocked = unchecked((int)0x8024002E); // WU_E_WU_DISABLED: an unmanaged server isn't allowed
    private const int InstallNotAllowed = unchecked((int)0x80240016);      // WU_E_INSTALL_NOT_ALLOWED: another install, or a restart pending
    private const int OperationInProgress = unchecked((int)0x80240009);    // WU_E_OPERATIONINPROGRESS
    private const int SelfUpdateInProgress = unchecked((int)0x8024001B);   // WU_E_SELFUPDATE_IN_PROGRESS
    private const int ServiceDisabled = unchecked((int)0x80070422);        // ERROR_SERVICE_DISABLED
    private const int PerMachineAccessDenied = unchecked((int)0x80240044); // WU_E_PER_MACHINE_UPDATE_ACCESS_DENIED
    private const int AccessDenied = unchecked((int)0x80070005);           // E_ACCESSDENIED
    private const int NeedAnotherDownload = unchecked((int)0x8024200D);    // WU_E_UH_NEEDANOTHERDOWNLOAD

    /// <summary>Why Windows Update can't be used now, for a code that says so; null for any other code.</summary>
    public static string? Unavailable(int hr) => hr switch
    {
        NoConnection or NameNotResolved => "Can't reach Windows Update. Connect to the internet and run setup again.",
        CancelledByPolicy or UserAccessDisabled or UnmanagedServerBlocked => "A policy keeps this PC off Windows Update.",
        InstallNotAllowed or OperationInProgress or SelfUpdateInProgress =>
            "Windows Update is busy or waiting for a restart. Run setup again later.",
        ServiceDisabled => "The Windows Update service is disabled.",
        _ => null,
    };

    /// <summary>The exception for a Windows Update error code.</summary>
    /// <param name="action">What failed, finishing "Windows Update couldn't …".</param>
    public static Exception Describe(int hr, string action = "install it", Exception? inner = null) => hr switch
    {
        _ when Unavailable(hr) is { } reason => new WindowsUpdateUnavailableException(reason, hr),
        PerMachineAccessDenied or AccessDenied => new UnauthorizedAccessException($"Windows Update refused to {action}: that needs admin.", inner),
        NeedAnotherDownload => new InvalidOperationException("Windows Update needs another download for it. Run setup again.", inner),
        0 => new InvalidOperationException($"Windows Update couldn't {action}.", inner),
        _ => new InvalidOperationException($"Windows Update couldn't {action} (0x{hr:X8}).", inner),
    };
}
