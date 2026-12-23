using System.ComponentModel;
using System.Runtime.InteropServices;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Reads image names from a Toolhelp snapshot. Vanguard watches who opens VALORANT's process, so
/// this never calls OpenProcess (System.Diagnostics.Process can, depending on what is read).
/// </summary>
public sealed class WindowsProcesses : IProcesses
{
    public unsafe bool IsRunning(string name)
    {
        var snapshot = NativeMethods.CreateToolhelp32Snapshot(NativeMethods.Th32csSnapProcess, 0);
        if (snapshot == NativeMethods.InvalidHandleValue)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't list running programs.");
        try
        {
            var entry = new NativeMethods.ProcessEntry32 { Size = (uint)sizeof(NativeMethods.ProcessEntry32) };
            for (var more = NativeMethods.Process32First(snapshot, &entry); more; more = NativeMethods.Process32Next(snapshot, &entry))
            {
                var buffer = new ReadOnlySpan<char>(entry.ExeFile, 260);
                var end = buffer.IndexOf('\0');
                var exe = end >= 0 ? buffer[..end] : buffer;
                if (MatchesImage(exe, name))
                    return true;
            }
            return false;
        }
        finally
        {
            NativeMethods.CloseHandle(snapshot);
        }
    }

    internal static bool MatchesImage(ReadOnlySpan<char> exe, ReadOnlySpan<char> name)
    {
        if (name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
            return exe.Equals(name, StringComparison.OrdinalIgnoreCase);
        return exe.Length == name.Length + 4
            && exe[..name.Length].Equals(name, StringComparison.OrdinalIgnoreCase)
            && exe[name.Length..].Equals(".exe", StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>
    /// The processes of the snapshot whose image name <paramref name="wanted"/> accepts, with their ids. Toolhelp ignores the
    /// process id for TH32CS_SNAPPROCESS, and the entries come from the snapshot: no process is opened.
    /// https://learn.microsoft.com/en-us/windows/win32/api/tlhelp32/nf-tlhelp32-createtoolhelp32snapshot
    /// </summary>
    internal static unsafe IReadOnlyList<RunningProcess> Walk(Func<string, bool> wanted)
    {
        var snapshot = NativeMethods.CreateToolhelp32Snapshot(NativeMethods.Th32csSnapProcess, 0);
        if (snapshot == NativeMethods.InvalidHandleValue)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't list running programs.");
        try
        {
            var found = new List<RunningProcess>();
            var entry = new NativeMethods.ProcessEntry32 { Size = (uint)sizeof(NativeMethods.ProcessEntry32) };
            for (var more = NativeMethods.Process32First(snapshot, &entry); more; more = NativeMethods.Process32Next(snapshot, &entry))
            {
                var name = new string(entry.ExeFile);
                if (wanted(name))
                    found.Add(new RunningProcess(name, entry.ProcessId));
            }
            return found;
        }
        finally
        {
            NativeMethods.CloseHandle(snapshot);
        }
    }
}
