using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>Restarts Windows the way Start does, for changes that take effect after a restart.</summary>
public static class WindowsRestart
{
    /// <summary>
    /// Asks Windows to restart now, as a planned reconfiguration. Programs are asked to close, not forced, so one with
    /// unsaved work can still hold the restart off; Windows also refuses while other people are signed in. Throws
    /// <see cref="Win32Exception"/> when Windows doesn't take the request; a request it took can still be called off.
    /// </summary>
    public static void Now()
    {
        // The calling process needs SE_SHUTDOWN_NAME enabled; its token has it (administrators and users alike), off.
        using (var identity = WindowsIdentity.GetCurrent(TokenAccessLevels.AdjustPrivileges | TokenAccessLevels.Query))
        {
            if (!LookupPrivilegeValue(null, ShutdownPrivilege, out var luid))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't look up the shutdown privilege.");
            var enable = new OnePrivilege { PrivilegeCount = 1, Luid = luid, Attributes = PrivilegeEnabled };
            if (!AdjustTokenPrivileges(identity.AccessToken.DangerousGetHandle(), false, enable, 0, 0, 0))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't turn on the shutdown privilege.");
            if (Marshal.GetLastPInvokeError() == ErrorNotAllAssigned)
                throw new Win32Exception(ErrorNotAllAssigned, "This account isn't allowed to restart Windows.");
        }
        // No grace period, so the flags may leave out SHUTDOWN_FORCE_SELF.
        var error = InitiateShutdown(null, null, 0, ShutdownRestart, ReasonPlannedReconfiguration);
        if (error != 0)
            throw new Win32Exception((int)error);
    }

    /// <summary>
    /// What the user can do when <see cref="Now"/> threw <paramref name="refusal"/>. Without the "Shut down the system"
    /// user right, which policy assigns, Start can't restart Windows either.
    /// </summary>
    public static string Advice(Win32Exception refusal) => refusal.NativeErrorCode == ErrorNotAllAssigned
        ? "Ask whoever manages this PC to restart it."
        : "Restart it from the Start menu.";
}
