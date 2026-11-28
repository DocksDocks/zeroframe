using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using Microsoft.Win32;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The Default user's hive, NTUSER.DAT in the Default user's profile, which Windows copies for each new account. It is
/// loaded under HKEY_USERS while Zeroframe uses it, as Microsoft's VDI guide does with reg load, and unloaded after; no
/// other profile is ever loaded. RegLoadAppKey would need no privileges, but it fails on a hive whose keys don't all have
/// one security descriptor, and a profile's don't.
/// </summary>
internal static class DefaultUserHive
{
    /// <summary>What every mount's name starts with; Zeroframe versions before per-process mounts used this name alone.</summary>
    private const string Prefix = "Zeroframe.DefaultUser";

    /// <summary>
    /// The key under HKEY_USERS this process loads it as. The app and the CLI can run at once, and each has the hive's keys
    /// open only during its own calls, so each has a mount of its own: another process's mount, which a named event marks
    /// for as long as that process runs, is never unloaded. One a crashed run left loaded is unloaded first.
    /// </summary>
    internal static readonly string Mount = $"{Prefix}.{Guid.NewGuid():N}";

    private static readonly Lock Gate = new();
    private static int _uses;
    private static bool _loaded;
    // Windows deletes a named event when the last handle to it closes, at the latest when this process ends.
    private static EventWaitHandle? _inUse;

    /// <summary>Keeps the hive loaded, once something loads it, until the returned object is disposed.</summary>
    public static IDisposable Hold()
    {
        lock (Gate)
            _uses++;
        return new Release();
    }

    /// <summary>Loads the hive unless it is loaded, and keeps it loaded until the returned object is disposed.</summary>
    public static IDisposable Use()
    {
        lock (Gate)
        {
            if (_loaded && !Loaded(Mount))
            {
                // Unloaded by another program (reg unload, Registry Editor): reads would see every key as absent.
                _loaded = false;
                throw new IOException("Another program unloaded the Default user's profile while Zeroframe used it. Try again.");
            }
            if (!_loaded)
                Load();
            _uses++;
        }
        return new Release();
    }

    /// <summary>
    /// The mounts under HKEY_USERS that crashed runs left loaded: one by the name older versions used, and per-process ones
    /// whose process has ended. Never this process's own.
    /// </summary>
    /// <param name="running">Whether the process that loaded a per-process mount still runs.</param>
    internal static IEnumerable<string> Stale(IEnumerable<string> keys, Func<string, bool> running) =>
        keys.Where(key => key.Equals(Prefix, StringComparison.OrdinalIgnoreCase)
            || (key.StartsWith(Prefix + ".", StringComparison.OrdinalIgnoreCase) && !key.Equals(Mount, StringComparison.OrdinalIgnoreCase) && !running(key)));

    /// <summary>The named event that marks a mount as in use while its process runs.</summary>
    internal static string InUseName(string mount) => $@"Global\{mount}";

    /// <summary>The process that loaded the mount still runs: its event exists. Never opens the process itself.</summary>
    internal static bool Running(string mount)
    {
        try
        {
            if (!EventWaitHandle.TryOpenExisting(InUseName(mount), out var marker))
                return false;
            marker.Dispose();
            return true;
        }
        catch (UnauthorizedAccessException)
        {
            // It exists, so its process runs; it just isn't ours to open.
            return true;
        }
    }

    private static bool Loaded(string mount)
    {
        using var key = RegistryKey.OpenBaseKey(RegistryHive.Users, RegistryView.Registry64).OpenSubKey(mount);
        return key is not null;
    }

    private sealed class Release : IDisposable
    {
        private int _done;

        public void Dispose()
        {
            if (Interlocked.Exchange(ref _done, 1) != 0)
                return;
            lock (Gate)
            {
                if (--_uses == 0 && _loaded)
                    Unload();
            }
        }
    }

    private static void Load()
    {
        EnablePrivilege(BackupPrivilege);
        EnablePrivilege(RestorePrivilege);
        var users = RegistryKey.OpenBaseKey(RegistryHive.Users, RegistryView.Registry64);
        // Marked before it is loaded, so another process never finds it loaded and unmarked.
        _inUse ??= new EventWaitHandle(false, EventResetMode.ManualReset, InUseName(Mount));
        // A crashed run's mount holds the file; one that won't unload makes the load below fail with a sharing violation.
        foreach (var stale in Stale(users.GetSubKeyNames(), Running).ToList())
            RegUnLoadKey(users.Handle, stale);
        var file = Path.Combine(ProfileFolder(), "NTUSER.DAT");
        // RegLoadKey creates a file that doesn't exist.
        if (!File.Exists(file))
            throw new FileNotFoundException("The Default user's profile has no NTUSER.DAT.", file);
        var error = RegLoadKey(users.Handle, Mount, file);
        if (error is ErrorAccessDenied or ErrorPrivilegeNotHeld)
            throw new UnauthorizedAccessException("Loading the Default user's profile needs admin.");
        if (error == ErrorSharingViolation)
            throw new IOException(users.GetSubKeyNames().Any(key => key.StartsWith(Prefix, StringComparison.OrdinalIgnoreCase))
                ? "Another Zeroframe window or command is using the Default user's profile. Try again when it's done."
                : "Another program has the Default user's profile open.");
        if (error != 0)
            throw new Win32Exception(error, "Can't load the Default user's profile.");
        _loaded = true;
    }

    private static void Unload()
    {
        var users = RegistryKey.OpenBaseKey(RegistryHive.Users, RegistryView.Registry64);
        // It fails while a key in the hive is open, here or in another program, so it is tried a few times.
        for (var attempt = 0; attempt < 5; attempt++)
        {
            if (RegUnLoadKey(users.Handle, Mount) == 0 || !Loaded(Mount))
            {
                _loaded = false;
                return;
            }
            Thread.Sleep(200);
        }
        // Still loaded: this process's next use takes it as it is and unloads it after. Once the process ends, the next
        // run unloads it as a crashed run's; restarting Windows unloads it too.
    }

    // As WindowsRestart turns on the shutdown privilege. An administrator's token holds both, off; a standard one doesn't.
    private static void EnablePrivilege(string name)
    {
        using var identity = WindowsIdentity.GetCurrent(TokenAccessLevels.AdjustPrivileges | TokenAccessLevels.Query);
        if (!LookupPrivilegeValue(null, name, out var luid))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Can't look up {name}.");
        var enable = new OnePrivilege { PrivilegeCount = 1, Luid = luid, Attributes = PrivilegeEnabled };
        if (!AdjustTokenPrivileges(identity.AccessToken.DangerousGetHandle(), false, enable, 0, 0, 0))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Can't turn on {name}.");
        // Not held: a token that isn't elevated, or an elevated one whose account policy took the privilege from.
        if (Marshal.GetLastPInvokeError() == ErrorNotAllAssigned)
            throw new PrivilegeNotHeldException(name);
    }

    private static unsafe string ProfileFolder()
    {
        uint size = 0;
        GetDefaultUserProfileDirectory(null, ref size);
        if (size == 0)
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't find the Default user's profile.");
        var buffer = new char[size];
        fixed (char* p = buffer)
        {
            if (!GetDefaultUserProfileDirectory(p, ref size))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't find the Default user's profile.");
        }
        var end = Array.IndexOf(buffer, '\0');
        return new string(buffer, 0, end < 0 ? buffer.Length : end);
    }
}
