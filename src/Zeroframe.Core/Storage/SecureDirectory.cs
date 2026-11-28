using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Storage;

/// <summary>
/// Zeroframe's data folder holds the undo journal, which admin processes replay. A standard user
/// who could write there could make an admin undo write arbitrary values, so the folder is locked
/// to SYSTEM and Administrators (Users may read), one another account made is never used, and files
/// owned by anyone else are rejected.
/// </summary>
public static class SecureDirectory
{
    private static readonly SecurityIdentifier System = new(WellKnownSidType.LocalSystemSid, null);
    private static readonly SecurityIdentifier Administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);
    private static readonly SecurityIdentifier Users = new(WellKnownSidType.BuiltinUsersSid, null);
    private const InheritanceFlags Inherit = InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit;

    public static string DefaultDataDirectory =>
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "Zeroframe");

    /// <summary>
    /// Makes the folder with a protected ACL in one step, and leaves one that is already locked to administrators as it is.
    /// One anyone else could change (any user may make folders in ProgramData) or a link is moved aside, never used or
    /// re-locked in place: a handle its maker opened before a re-lock would keep the access it had.
    /// </summary>
    /// <param name="writer">
    /// A user who may also create, change and delete what's inside, but not the folder itself: its parent must be locked
    /// too, so the folder can't be swapped for a link. Only for data that no admin process trusts.
    /// </param>
    public static void Ensure(string path, SecurityIdentifier? writer = null) =>
        Ensure(path, EnsureSecurity(writer), descriptor => IsLocked(descriptor, writer), Environment.IsPrivilegedProcess);

    /// <summary><see cref="Ensure(string, SecurityIdentifier?)"/> with the descriptor and the check as the caller's to say.</summary>
    internal static void Ensure(string path, DirectorySecurity security, Func<RawSecurityDescriptor, bool> locked, bool elevated)
    {
        var full = Path.GetFullPath(path);
        var error = TryCreate(full, security);
        if (error == 0)
            return;
        if (error != ErrorAlreadyExists)
            throw CouldntMake(full, error);
        if (IsLockedFolder(full, locked))
            return;
        if (!elevated)
            throw new IOException($"{full} was made by another account. Run Zeroframe as administrator, which moves it aside.");
        MoveAside(full, "was made by another account");
        CreateNew(full, security);
    }

    /// <summary>The descriptor <see cref="Ensure(string, SecurityIdentifier?)"/> gives a folder: Users may read, <paramref name="writer"/> write inside.</summary>
    internal static DirectorySecurity EnsureSecurity(SecurityIdentifier? writer)
    {
        var security = PackageSecurity();
        security.AddAccessRule(new FileSystemAccessRule(Users, FileSystemRights.ReadAndExecute, Inherit, PropagationFlags.None, AccessControlType.Allow));
        if (writer is not null)
        {
            security.AddAccessRule(new FileSystemAccessRule(writer, FileSystemRights.ReadAndExecute | FileSystemRights.Write,
                InheritanceFlags.None, PropagationFlags.None, AccessControlType.Allow));
            security.AddAccessRule(new FileSystemAccessRule(writer, FileSystemRights.Modify, Inherit, PropagationFlags.InheritOnly,
                AccessControlType.Allow));
        }
        return security;
    }

    /// <summary>
    /// True when only SYSTEM and Administrators can change the folder or what's in it: one of them owns it, its DACL
    /// inherits nothing, and every other account's allow entry, inherit-only ones too, grants no more than reading,
    /// except the two entries <see cref="Ensure(string, SecurityIdentifier?)"/> gives <paramref name="writer"/>, exactly
    /// as it gives them. Deny entries only take access away, so they don't count; an entry of any other kind does.
    /// </summary>
    public static bool IsLocked(RawSecurityDescriptor descriptor, SecurityIdentifier? writer) =>
        IsAdmin(descriptor.Owner)
        && descriptor.ControlFlags.HasFlag(ControlFlags.DiscretionaryAclProtected)
        && OnlyAdminsWrite(descriptor, writer);

    /// <summary>
    /// A folder only SYSTEM and Administrators can open, owned by Administrators and inheriting nothing: for driver packages,
    /// which nothing unelevated reads.
    /// </summary>
    public static DirectorySecurity PackageSecurity()
    {
        var security = new DirectorySecurity();
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.SetOwner(Administrators);
        security.AddAccessRule(new FileSystemAccessRule(System, FileSystemRights.FullControl, Inherit, PropagationFlags.None, AccessControlType.Allow));
        security.AddAccessRule(new FileSystemAccessRule(Administrators, FileSystemRights.FullControl, Inherit, PropagationFlags.None, AccessControlType.Allow));
        return security;
    }

    /// <summary>
    /// Makes a new folder with this descriptor in one step (CreateDirectoryW), and fails when the name exists: a folder
    /// someone made first is never adopted. .NET's DirectoryInfo.Create(DirectorySecurity) returns without applying the
    /// descriptor to a folder that exists, so it can't be used for this.
    /// </summary>
    public static void CreateNew(string path, DirectorySecurity security)
    {
        var full = Path.GetFullPath(path);
        var error = TryCreate(full, security);
        if (error != 0)
            throw error == ErrorAlreadyExists ? new IOException($"{full} exists already.") : CouldntMake(full, error);
    }

    /// <summary>8 random hex digits, for a folder name no one can make before Zeroframe does.</summary>
    public static string Unguessable() => RandomNumberGenerator.GetHexString(8, lowercase: true);

    /// <summary>0 when CreateDirectoryW made the folder with the descriptor, else its error.</summary>
    private static unsafe int TryCreate(string full, DirectorySecurity security)
    {
        var descriptor = security.GetSecurityDescriptorBinaryForm();
        fixed (byte* bytes = descriptor)
        {
            var attributes = new SecurityAttributes { Length = (uint)sizeof(SecurityAttributes), SecurityDescriptor = bytes };
            return CreateDirectory(full, &attributes) ? 0 : Marshal.GetLastPInvokeError();
        }
    }

    private static IOException CouldntMake(string full, int error) => new($"Couldn't make {full} ({Describe(error)}).");

    private static string Describe(int error) => new Win32Exception(error).Message.TrimEnd('.');

    /// <summary>
    /// Reads the folder through one handle to it, never to what a link points to: a folder, not a link, and
    /// <paramref name="locked"/> by its owner and DACL. False when it can't be opened to read them.
    /// </summary>
    private static bool IsLockedFolder(string full, Func<RawSecurityDescriptor, bool> locked)
    {
        using var handle = CreateFile(full, (uint)(FileSystemRights.ReadPermissions | FileSystemRights.ReadAttributes),
            FileShareRead | FileShareWrite | FileShareDelete, 0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0);
        if (handle.IsInvalid)
            return false;
        var attributes = File.GetAttributes(handle);
        return attributes.HasFlag(FileAttributes.Directory) && !attributes.HasFlag(FileAttributes.ReparsePoint) && locked(Descriptor(handle));
    }

    /// <summary>The owner and DACL of what the handle is open on.</summary>
    internal static RawSecurityDescriptor Descriptor(SafeFileHandle handle)
    {
        var error = GetSecurityInfo(handle, (int)ResourceType.FileObject, (uint)(SecurityInfos.Owner | SecurityInfos.DiscretionaryAcl), 0, 0, 0, 0,
            out var descriptor);
        if (error != 0)
            throw new IOException($"Couldn't read who may change a file or folder of Zeroframe's ({Describe((int)error)}).");
        try
        {
            var bytes = new byte[GetSecurityDescriptorLength(descriptor)];
            Marshal.Copy(descriptor, bytes, 0, bytes.Length);
            return new RawSecurityDescriptor(bytes, 0);
        }
        finally
        {
            LocalFree(descriptor);
        }
    }

    /// <summary>
    /// Renames the folder or file, or the link, to <c>{name}.untrusted-{UTC time}-{random}</c> beside it through a handle to
    /// it, so what moves is what was checked. Nothing in it is read, changed or deleted.
    /// </summary>
    /// <param name="why">Why it is moved, for the messages: e.g. "was made by another account".</param>
    private static unsafe void MoveAside(string full, string why)
    {
        var aside = $"{full}.untrusted-{DateTime.UtcNow:yyyyMMdd-HHmmss}-{Unguessable()}";
        using var handle = CreateFile(full, (uint)(FileSystemRights.Delete | FileSystemRights.Synchronize),
            FileShareRead | FileShareWrite | FileShareDelete, 0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0);
        var error = handle.IsInvalid ? Marshal.GetLastPInvokeError() : 0;
        if (error == 0)
        {
            // FILE_RENAME_INFO: ReplaceIfExists (false) padded to a pointer, RootDirectory (none), FileNameLength in bytes,
            // then the full new name.
            var nameOffset = 2 * sizeof(nint) + sizeof(uint);
            var size = nameOffset + (aside.Length + 1) * sizeof(char);
            var buffer = stackalloc byte[size];
            new Span<byte>(buffer, size).Clear();
            *(uint*)(buffer + 2 * sizeof(nint)) = (uint)(aside.Length * sizeof(char));
            aside.AsSpan().CopyTo(new Span<char>(buffer + nameOffset, aside.Length));
            if (!SetFileInformationByHandle(handle, FileRenameInfo, buffer, (uint)size))
                error = Marshal.GetLastPInvokeError();
        }
        // A file open inside, or a handle without delete sharing (both tried on this PC): the account may still hold handles
        // from before, so it isn't used.
        if (error is ErrorAccessDenied or ErrorSharingViolation)
            throw new IOException($"{full} {why} and is in use. Restart Windows, then run Zeroframe again.");
        if (error != 0)
            throw new IOException($"{full} {why}, and Zeroframe couldn't move it aside ({Describe(error)}). Move it to the trash, then run Zeroframe again.");
    }

    /// <summary>
    /// Moves aside a file Zeroframe is about to read, such as the journal's -wal, when anyone but SYSTEM and Administrators
    /// could have written it or can change it, or it is a link: <see cref="IsTrustedFile"/>. Nothing happens when it is
    /// missing or trusted.
    /// </summary>
    public static void SetAsideUntrusted(string path) => SetAsideUntrusted(path, IsLockedFile);

    /// <summary><see cref="SetAsideUntrusted(string)"/> with the check as the caller's to say.</summary>
    internal static void SetAsideUntrusted(string path, Func<RawSecurityDescriptor, bool> locked)
    {
        var full = Path.GetFullPath(path);
        if (!IsTrusted(full, locked))
            MoveAside(full, "can be changed by another account");
    }

    private static bool IsAdmin(SecurityIdentifier? sid) => sid == System || sid == Administrators;

    /// <summary>What anyone but SYSTEM and Administrators may be allowed on Zeroframe's folders and files: reading.</summary>
    private const int ReadOnly = (int)(FileSystemRights.ReadAndExecute | FileSystemRights.Synchronize);

    private static bool OnlyAdminsWrite(RawSecurityDescriptor descriptor, SecurityIdentifier? writer)
    {
        if (descriptor.DiscretionaryAcl is not { } dacl)
            return false;
        List<(int, AceFlags)> writers = writer is null
            ? []
            : new RawSecurityDescriptor(EnsureSecurity(writer).GetSecurityDescriptorBinaryForm(), 0).DiscretionaryAcl!
                .OfType<CommonAce>().Where(a => a.SecurityIdentifier == writer).Select(a => (a.AccessMask, a.AceFlags)).ToList();
        foreach (var entry in dacl)
        {
            if (entry is CommonAce { AceQualifier: AceQualifier.AccessDenied })
                continue;
            if (entry is not CommonAce { AceQualifier: AceQualifier.AccessAllowed, IsCallback: false } allow)
                return false;
            if (IsAdmin(allow.SecurityIdentifier) || (allow.AccessMask & ~ReadOnly) == 0)
                continue;
            if (allow.SecurityIdentifier != writer || !writers.Contains((allow.AccessMask, allow.AceFlags)))
                return false;
        }
        return true;
    }

    /// <summary>
    /// True when the file doesn't exist yet, or SYSTEM or Administrators own it and only they may change it
    /// (<see cref="IsLockedFile"/>). Read through a handle to the file itself: a link or a folder isn't trusted.
    /// </summary>
    public static bool IsTrustedFile(string path) => IsTrusted(Path.GetFullPath(path), IsLockedFile);

    /// <summary>
    /// True when SYSTEM or Administrators own the file and no other account may do more than read it. Its DACL may inherit,
    /// as a file in a locked folder does.
    /// </summary>
    public static bool IsLockedFile(RawSecurityDescriptor descriptor) => IsAdmin(descriptor.Owner) && OnlyAdminsWrite(descriptor, null);

    private static bool IsTrusted(string full, Func<RawSecurityDescriptor, bool> locked)
    {
        using var handle = CreateFile(full, (uint)(FileSystemRights.ReadPermissions | FileSystemRights.ReadAttributes),
            FileShareRead | FileShareWrite | FileShareDelete, 0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0);
        if (handle.IsInvalid)
            return Marshal.GetLastPInvokeError() is ErrorFileNotFound or ErrorPathNotFound;
        var attributes = File.GetAttributes(handle);
        return !attributes.HasFlag(FileAttributes.Directory) && !attributes.HasFlag(FileAttributes.ReparsePoint) && locked(Descriptor(handle));
    }

    /// <summary>True when SYSTEM or Administrators owns the file or folder: one a standard user made is the user's.</summary>
    public static bool IsAdminOwned(FileSystemInfo entry)
    {
        FileSystemSecurity security = entry is DirectoryInfo directory
            ? directory.GetAccessControl(AccessControlSections.Owner)
            : ((FileInfo)entry).GetAccessControl(AccessControlSections.Owner);
        return security.GetOwner(typeof(SecurityIdentifier)) is SecurityIdentifier sid && (sid == System || sid == Administrators);
    }
}
