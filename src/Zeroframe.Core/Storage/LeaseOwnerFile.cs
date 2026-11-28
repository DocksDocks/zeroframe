using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using Microsoft.Win32.SafeHandles;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Storage;

/// <summary>The process-held, non-inheritable lock beside the database. Never repair an unsafe existing file in place.</summary>
internal sealed class LeaseOwnerFile(FileStream stream, SecureFile.FileIdentity acquiredIdentity, bool fresh) : IDisposable
{
    internal const string Suffix = ".change-owner";

    public void Dispose() => stream.Dispose();

    /// <summary>Null means precisely ERROR_SHARING_VIOLATION; every other failure refuses the operation.</summary>
    internal static LeaseOwnerFile? TryAcquire(ZeroframeDatabase database, out SecureFile.FileIdentity identity)
    {
        var path = Path.GetFullPath(database.FilePath + Suffix);
        using var existing = CreateFile(path, (uint)(FileSystemRights.ReadPermissions | FileSystemRights.ReadAttributes),
            FileShareRead | FileShareWrite | FileShareDelete, 0, OpenExisting,
            FileFlagOpenReparsePoint | FileFlagBackupSemantics, 0);
        if (existing.IsInvalid)
        {
            var error = Marshal.GetLastPInvokeError();
            if (error != ErrorFileNotFound)
                throw Failure(path, error);
            return CreateNew(database, path, out identity);
        }

        identity = ValidateLeaseFile(existing, path, database.Secure);
        // Metadata-only handles don't participate in data sharing checks. Keep the checked identity open until the
        // exclusive data handle has been validated too, so a path replacement cannot substitute a different file.
        var handle = CreateFile(path, (uint)(FileSystemRights.Read | FileSystemRights.Write | FileSystemRights.Delete | FileSystemRights.Synchronize),
            0, 0, OpenExisting, FileFlagOpenReparsePoint | FileFlagBackupSemantics, 0);
        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastPInvokeError();
            handle.Dispose();
            if (error == ErrorSharingViolation)
                return null;
            throw Failure(path, error);
        }
        try
        {
            if (ValidateLeaseFile(handle, path, database.Secure) != identity)
                throw new IOException($"The change ownership file changed identity: {path}.");
            var owned = new FileStream(handle, FileAccess.ReadWrite, 1);
            return new LeaseOwnerFile(owned, identity, fresh: false);
        }
        catch
        {
            handle.Dispose();
            throw;
        }
    }

    /// <summary>A committed acquisition gets its own checked identity, so an older valid row cannot describe this owner.</summary>
    internal unsafe LeaseOwnerFile PrepareAcquisition(ZeroframeDatabase database, out SecureFile.FileIdentity identity)
    {
        if (fresh)
        {
            identity = acquiredIdentity;
            return this;
        }
        var path = Path.GetFullPath(database.FilePath + Suffix);
        // Mark exactly the trusted file we opened, not whatever a second path lookup might find. BEGIN IMMEDIATE
        // still excludes all lease/session acquisitions; no committed owner exists during this replacement.
        byte delete = 1;
        if (!SetFileInformationByHandle(stream.SafeFileHandle, FileDispositionInfo, &delete, sizeof(byte)))
            throw Failure(path, Marshal.GetLastPInvokeError());
        stream.Dispose();
        var replacement = CreateNew(database, path, out identity);
        if (identity != acquiredIdentity)
            return replacement;
        replacement.Dispose();
        throw new IOException($"The change ownership file did not receive a new acquisition identity: {path}.");
    }

    private static SecureFile.FileIdentity ValidateLeaseFile(SafeFileHandle handle, string path, bool secure)
    {
        try
        {
            return SecureFile.Validate(handle, path, secure);
        }
        catch (SecureFile.UnsafePathException exception)
        {
            // Lease callers historically receive IOException itself; typed unsafe-path reporting belongs to the log.
            throw new IOException(exception.Message, exception);
        }
    }

    private static LeaseOwnerFile CreateNew(ZeroframeDatabase database, string path, out SecureFile.FileIdentity identity)
    {
        FileStream created;
        try
        {
            created = SecureFile.CreateNew(path, database.Secure, out identity);
        }
        catch (SecureFile.UnsafePathException exception)
        {
            throw new IOException(exception.Message, exception);
        }
        try
        {
            return new LeaseOwnerFile(created, identity, fresh: true);
        }
        catch
        {
            created.Dispose();
            throw;
        }
    }

    private static IOException Failure(string path, int error) =>
        new($"Couldn't open the change ownership file {path} ({new Win32Exception(error).Message}).", unchecked((int)(0x80070000u | (uint)error)));
}
