using System.Buffers;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Storage;

/// <summary>Held identities for private storage files; it does not decide lease ownership or replace acquisition files.</summary>
internal static partial class SecureFile
{
    private const int ErrorFileExists = 80;
    private const int StackPathChars = 512;
    private const int MaximumPathChars = 32_767;
    private static readonly SecurityIdentifier System = new(WellKnownSidType.LocalSystemSid, null);
    private static readonly SecurityIdentifier Administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);

    internal readonly record struct FileIdentity(uint Volume, uint High, uint Low);
    internal enum DirectoryTrust { PathOnly, Data, Private }

    internal sealed class UnsafePathException() : IOException("A protected storage path has an unsafe owner, descriptor, link or identity.") { }

    internal static FileSecurity Security()
    {
        var security = new FileSecurity();
        security.SetOwner(Administrators);
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.AddAccessRule(new FileSystemAccessRule(System, FileSystemRights.FullControl, AccessControlType.Allow));
        security.AddAccessRule(new FileSystemAccessRule(Administrators, FileSystemRights.FullControl, AccessControlType.Allow));
        return security;
    }

    internal static bool IsProtected(RawSecurityDescriptor descriptor)
    {
        if ((descriptor.Owner != System && descriptor.Owner != Administrators)
            || !descriptor.ControlFlags.HasFlag(ControlFlags.DiscretionaryAclProtected)
            || descriptor.DiscretionaryAcl is not { } dacl)
            return false;
        foreach (var entry in dacl)
        {
            if (entry is CommonAce { AceQualifier: AceQualifier.AccessDenied })
                continue;
            if (entry is not CommonAce { AceQualifier: AceQualifier.AccessAllowed, IsCallback: false } allow
                || (allow.SecurityIdentifier != System && allow.SecurityIdentifier != Administrators))
                return false;
        }
        return true;
    }

    internal static FileIdentity Validate(SafeFileHandle handle, string path, bool secure)
    {
        var attributes = File.GetAttributes(handle);
        if ((attributes & (FileAttributes.Directory | FileAttributes.ReparsePoint)) != 0)
            throw new UnsafePathException();
        if (secure && !IsProtected(SecureDirectory.Descriptor(handle)))
            throw new UnsafePathException();
        if (!GetFileInformationByHandle(handle, out var information))
            throw Failure(Marshal.GetLastPInvokeError());
        if (information.Links != 1)
            throw new UnsafePathException();
        RequireFinalPath(handle, path);
        return new FileIdentity(information.Volume, information.IndexHigh, information.IndexLow);
    }

    /// <summary>No delete sharing: the checked directory cannot be renamed or substituted while its children are used.</summary>
    internal static SafeFileHandle PinDirectory(string path, DirectoryTrust trust)
    {
        var handle = CreateFile(path, (uint)(FileSystemRights.ListDirectory | FileSystemRights.ReadPermissions | FileSystemRights.ReadAttributes),
            FileShareRead | FileShareWrite, 0, Zeroframe.Core.Platform.Windows.NativeMethods.OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0);
        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastPInvokeError();
            handle.Dispose();
            throw Failure(error);
        }
        try
        {
            var attributes = File.GetAttributes(handle);
            if (!attributes.HasFlag(FileAttributes.Directory) || attributes.HasFlag(FileAttributes.ReparsePoint))
                throw new UnsafePathException();
            RequireFinalPath(handle, path);
            if (trust != DirectoryTrust.PathOnly)
            {
                var descriptor = SecureDirectory.Descriptor(handle);
                if (trust == DirectoryTrust.Private ? !IsProtected(descriptor) : !SecureDirectory.IsLocked(descriptor, null))
                    throw new UnsafePathException();
            }
            return handle;
        }
        catch
        {
            handle.Dispose();
            throw;
        }
    }

    /// <summary>Missing means null; a sharing violation on a data generation remains an ordinary I/O failure.</summary>
    internal static FileStream? OpenExisting(string path, bool secure) => Open(path, secure, acquire: false);

    /// <summary>Creates once if missing. Null means only a sharing violation, never an access or descriptor failure.</summary>
    internal static FileStream? TryAcquire(string path, bool secure) => Open(path, secure, acquire: true);

    private static FileStream? Open(string path, bool secure, bool acquire)
    {
        var creationRaced = false;
        while (true)
        {
            using var metadata = CreateFile(path, (uint)(FileSystemRights.ReadPermissions | FileSystemRights.ReadAttributes),
                FileShareRead | FileShareWrite | FileShareDelete, 0, Zeroframe.Core.Platform.Windows.NativeMethods.OpenExisting, FileFlagOpenReparsePoint | FileFlagBackupSemantics, 0);
            if (metadata.IsInvalid)
            {
                var error = Marshal.GetLastPInvokeError();
                if (error != ErrorFileNotFound)
                    throw Failure(error);
                if (!acquire)
                    return null;
                if (creationRaced)
                    throw new UnsafePathException();
                try
                {
                    return CreateNew(path, secure, out _);
                }
                catch (IOException exception) when ((exception.HResult & 0xffff) is ErrorAlreadyExists or ErrorFileExists or ErrorSharingViolation)
                {
                    // Validate the winner even when CREATE_NEW reported sharing, not existence. A vanished winner is
                    // an unstable path, not a reason to spin or replace the stable lock identity.
                    creationRaced = true;
                    continue;
                }
            }
            var identity = Validate(metadata, path, secure);
            var handle = CreateFile(path, (uint)FileSystemRights.FullControl, 0, 0, Zeroframe.Core.Platform.Windows.NativeMethods.OpenExisting,
                FileFlagOpenReparsePoint | FileFlagBackupSemantics, 0);
            if (handle.IsInvalid)
            {
                var error = Marshal.GetLastPInvokeError();
                handle.Dispose();
                if (acquire && error == ErrorSharingViolation)
                    return null;
                throw Failure(error);
            }
            try
            {
                if (Validate(handle, path, secure) != identity)
                    throw new UnsafePathException();
                return new FileStream(handle, FileAccess.ReadWrite, 1);
            }
            catch
            {
                handle.Dispose();
                throw;
            }
        }
    }

    internal static FileStream CreateNew(string path, bool secure, out FileIdentity identity)
    {
        // The owner and protected DACL exist before any other account can open this identity.
        var created = secure
            ? new FileInfo(path).Create(FileMode.CreateNew, FileSystemRights.FullControl, FileShare.None, 1, FileOptions.None, Security())
            : new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None, 1);
        try
        {
            identity = Validate(created.SafeFileHandle, path, secure);
            return created;
        }
        catch
        {
            created.Dispose();
            throw;
        }
    }

    internal static unsafe void Delete(SafeFileHandle handle)
    {
        byte delete = 1;
        if (!SetFileInformationByHandle(handle, FileDispositionInfo, &delete, sizeof(byte)))
            throw Failure(Marshal.GetLastPInvokeError());
    }

    internal static unsafe void Rename(SafeFileHandle handle, string destination)
    {
        // FILE_RENAME_INFO with ReplaceIfExists=false. The destination directory stays pinned by the caller.
        var nameOffset = 2 * sizeof(nint) + sizeof(uint);
        var size = checked(nameOffset + (destination.Length + 1) * sizeof(char));
        var rented = ArrayPool<byte>.Shared.Rent(size);
        try
        {
            var buffer = rented.AsSpan(0, size);
            buffer.Clear();
            fixed (byte* bytes = buffer)
            {
                *(uint*)(bytes + 2 * sizeof(nint)) = checked((uint)(destination.Length * sizeof(char)));
                destination.AsSpan().CopyTo(new Span<char>(bytes + nameOffset, destination.Length));
                if (!SetFileInformationByHandle(handle, FileRenameInfo, bytes, checked((uint)size)))
                    throw Failure(Marshal.GetLastPInvokeError());
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(rented);
        }
    }

    private static unsafe void RequireFinalPath(SafeFileHandle handle, string expected)
    {
        Span<char> buffer = stackalloc char[StackPathChars];
        char[]? rented = null;
        try
        {
            uint length;
            fixed (char* chars = buffer)
                length = GetFinalPathNameByHandle(handle, chars, (uint)buffer.Length, 0);
            if (length == 0)
                throw Failure(Marshal.GetLastPInvokeError());
            if (length >= buffer.Length)
            {
                if (length > MaximumPathChars)
                    throw new UnsafePathException();
                rented = ArrayPool<char>.Shared.Rent(checked((int)length + 1));
                buffer = rented;
                fixed (char* chars = buffer)
                    length = GetFinalPathNameByHandle(handle, chars, (uint)buffer.Length, 0);
                if (length == 0)
                    throw Failure(Marshal.GetLastPInvokeError());
                if (length >= buffer.Length)
                    throw new UnsafePathException();
            }
            ReadOnlySpan<char> resolved = buffer[..(int)length];
            var path = expected.AsSpan();
            var matches = path.StartsWith(@"\\?\", StringComparison.Ordinal)
                ? resolved.Equals(path, StringComparison.OrdinalIgnoreCase)
                : path.StartsWith(@"\\", StringComparison.Ordinal)
                    ? resolved.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)
                        && resolved[8..].Equals(path[2..], StringComparison.OrdinalIgnoreCase)
                    : resolved.StartsWith(@"\\?\", StringComparison.Ordinal)
                        && resolved[4..].Equals(path, StringComparison.OrdinalIgnoreCase);
            if (!matches)
                throw new UnsafePathException();
        }
        finally
        {
            if (rented is not null)
                ArrayPool<char>.Shared.Return(rented);
        }
    }

    internal static IOException Failure(int error) => new($"Couldn't open protected storage ({new Win32Exception(error).Message}).",
        unchecked((int)(0x80070000u | (uint)error)));

    [StructLayout(LayoutKind.Sequential)]
    private struct FileInformation
    {
        public uint Attributes;
        public uint CreationTimeLow;
        public uint CreationTimeHigh;
        public uint LastAccessTimeLow;
        public uint LastAccessTimeHigh;
        public uint LastWriteTimeLow;
        public uint LastWriteTimeHigh;
        public uint Volume;
        public uint SizeHigh;
        public uint SizeLow;
        public uint Links;
        public uint IndexHigh;
        public uint IndexLow;
    }

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetFileInformationByHandle(SafeFileHandle file, out FileInformation information);
}
