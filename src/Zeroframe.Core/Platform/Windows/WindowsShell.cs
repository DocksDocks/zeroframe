using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Restarts Explorer as Win11Debloat does, by ending it and letting Windows start it again, but never every explorer.exe as
/// its Stop-Process does: only the process that owns the shell's desktop window (GetShellWindow), and only when it is
/// Windows' explorer.exe running as this user. Windows starts the shell again when it stops unexpectedly (Winlogon's
/// AutoRestartShell, which <see cref="Engine.ExplorerRestart"/> checks first). A game is never opened: the process comes
/// from the desktop window, never from a name.
/// </summary>
public sealed class WindowsShell : IShell
{
    // How long the old Explorer gets to exit, and Windows to start the new one, which then draws its desktop window.
    private const uint ExitWaitMs = 5_000;
    private static readonly TimeSpan StartWait = TimeSpan.FromSeconds(20);

    // TerminateProcess with the exit code .NET's Process.Kill passes (-1), which Stop-Process calls.
    private const uint KilledExitCode = 0xFFFFFFFF;

    public ShellRestart RestartExplorer()
    {
        var process = OpenExplorer(ProcessTerminate | Synchronize, out var processId);
        if (process == 0)
            return ShellRestart.NoExplorer;
        try
        {
            if (!TerminateProcess(process, KilledExitCode))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), "Windows didn't end Explorer.");
            WaitForSingleObject(process, ExitWaitMs);
            // While this handle is open, no new process gets the old one's id.
            var deadline = DateTime.UtcNow + StartWait;
            while (DateTime.UtcNow < deadline)
            {
                Thread.Sleep(250);
                var shell = GetShellWindow();
                if (shell != 0 && GetWindowThreadProcessId(shell, out var id) != 0 && id != processId)
                    return ShellRestart.Restarted;
            }
            return ShellRestart.NotBack;
        }
        finally
        {
            CloseHandle(process);
        }
    }

    /// <summary>
    /// A handle with <paramref name="access"/> to the process that owns the shell's desktop window, when it is Windows'
    /// explorer.exe running as this user; 0 when there is no shell, another program is the shell, or it is another user's
    /// (one who made Zeroframe run as them: their settings aren't the ones it changed).
    /// </summary>
    internal static nint OpenExplorer(uint access, out uint processId)
    {
        processId = 0;
        var shell = GetShellWindow();
        if (shell == 0 || GetWindowThreadProcessId(shell, out processId) == 0)
            return 0;
        var process = OpenProcess(access | ProcessQueryLimitedInformation, false, processId);
        if (process == 0)
            return 0;
        if (IsWindowsExplorer(process) && RunsAsThisUser(process))
            return process;
        CloseHandle(process);
        return 0;
    }

    private static unsafe bool IsWindowsExplorer(nint process)
    {
        const int capacity = 1024;
        var buffer = stackalloc char[capacity];
        var size = (uint)capacity;
        if (!QueryFullProcessImageName(process, 0, buffer, ref size))
            return false;
        var explorer = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");
        return new string(buffer, 0, (int)size).Equals(explorer, StringComparison.OrdinalIgnoreCase);
    }

    private static bool RunsAsThisUser(nint process)
    {
        if (!OpenProcessToken(process, (uint)TokenAccessLevels.Query, out var token))
            return false;
        try
        {
            using var owner = new WindowsIdentity(token);
            using var self = WindowsIdentity.GetCurrent();
            return owner.User is { } user && user == self.User;
        }
        finally
        {
            CloseHandle(token);
        }
    }
}
