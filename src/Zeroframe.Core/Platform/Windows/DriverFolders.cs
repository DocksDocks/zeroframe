using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Storage;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Handles on one of Zeroframe's folders for a driver package and on each folder above it up to the data folder, and from
/// <see cref="DriverFolders.Hold"/> on everything in it, released in reverse. While they are held, nothing in that chain can
/// be renamed, deleted or swapped for a link (no handle shares delete), and no file in the package can be opened to write
/// (they share only reading): what Zeroframe hashed is what pnputil reads.
/// </summary>
internal sealed class HeldFolder(string folder) : IDisposable
{
    private readonly List<SafeFileHandle> _handles = [];
    private readonly List<PackageFile> _files = [];

    /// <summary>The folder directly under Zeroframe's folder for drivers.</summary>
    public string Folder { get; } = folder;

    /// <summary>Every file in the folder, hashed through its held handle; none for a chain held alone.</summary>
    public PackageManifest Manifest => new([.. _files]);

    internal void Add(SafeFileHandle handle) => _handles.Add(handle);

    internal void Add(PackageFile file) => _files.Add(file);

    /// <summary>Refuses unless the folder holds exactly <paramref name="expected"/>'s files, each of its size and SHA-256.</summary>
    public void Require(PackageManifest expected)
    {
        if (expected.Files.FirstOrDefault(f => !Inside(f.Path)) is { } outside)
            throw new ArgumentException($"{outside.Path} isn't a file in {Folder}.", nameof(expected));
        var held = _files.ToDictionary(f => f.Path, StringComparer.OrdinalIgnoreCase);
        if (expected.Files.Select(f => f.Path).Distinct(StringComparer.OrdinalIgnoreCase).Count() != held.Count
            || expected.Files.Count != held.Count || expected.Files.Any(f => !held.ContainsKey(f.Path)))
            throw new PackageChangedException($"{Folder} doesn't hold exactly the files Zeroframe checked, so Zeroframe doesn't give it to pnputil.");
        if (expected.Files.FirstOrDefault(f => held[f.Path] is var now && (now.Bytes != f.Bytes || !now.Sha256.Equals(f.Sha256, StringComparison.OrdinalIgnoreCase)))
            is { } changed)
            throw new PackageChangedException($"{Path.Combine(Folder, changed.Path)} changed after Zeroframe checked it, so Zeroframe doesn't give it to pnputil.");
    }

    /// <summary>A relative path that stays in the folder: no root, drive, stream, wildcard or "..".</summary>
    private bool Inside(string path) =>
        path.Length > 0 && !Path.IsPathRooted(path) && path.IndexOfAny([':', '*', '?']) < 0
        && !path.Split(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar).Contains("..")
        && Path.GetFullPath(Path.Combine(Folder, path)).StartsWith(Folder + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);

    public void Dispose()
    {
        for (var i = _handles.Count - 1; i >= 0; i--)
            _handles[i].Dispose();
        _handles.Clear();
    }
}

/// <summary>
/// Holds and hashes Zeroframe's folders for driver packages through handles, never by path alone: a check by path and pnputil's
/// read by path later could see different files. Each folder and file must be what it should be (a folder or a file, never a
/// link) and owned by an account <c>trusted</c> accepts, read through its handle.
/// </summary>
internal static class DriverFolders
{
    // FILE_LIST_DIRECTORY is a data right, so the share modes count against other opens (tried on this PC).
    private const uint FolderRights = (uint)(FileSystemRights.ListDirectory | FileSystemRights.ReadAttributes | FileSystemRights.ReadPermissions
        | FileSystemRights.Synchronize);
    private const uint FileRights = (uint)(FileSystemRights.ReadData | FileSystemRights.ReadAttributes | FileSystemRights.ReadPermissions
        | FileSystemRights.Synchronize);

    /// <summary>SYSTEM or Administrators: who owns what Zeroframe makes elevated.</summary>
    public static bool ByAdmins(SecurityIdentifier? owner) =>
        owner is not null && (owner.IsWellKnown(WellKnownSidType.LocalSystemSid) || owner.IsWellKnown(WellKnownSidType.BuiltinAdministratorsSid));

    /// <summary>Holds <paramref name="top"/> and each folder below it down to <paramref name="folder"/>, which must lead nowhere else.</summary>
    public static HeldFolder HoldChain(string folder, string top, Func<SecurityIdentifier?, bool> trusted)
    {
        var full = Path.GetFullPath(folder);
        var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(top));
        if (!full.StartsWith(root + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException($"{folder} isn't in {top}.", nameof(folder));
        var held = new HeldFolder(full);
        try
        {
            SafeFileHandle? last = null;
            var path = root;
            foreach (var part in Path.GetRelativePath(root, full).Split(Path.DirectorySeparatorChar).Prepend(""))
            {
                path = part.Length == 0 ? path : Path.Combine(path, part);
                held.Add(last = Open(path, folder: true, trusted));
            }
            // A link above the data folder, such as at C:\ProgramData, would send every path here somewhere else.
            if (FinalPath(last!) is var final && !final.Equals(full, StringComparison.OrdinalIgnoreCase))
                throw new IOException($"{full} leads somewhere else ({final}), so Zeroframe doesn't give it to pnputil.");
            return held;
        }
        catch
        {
            held.Dispose();
            throw;
        }
    }

    /// <summary>
    /// <see cref="HoldChain"/>, then every folder in <paramref name="folder"/>, then every file, hashing each through its
    /// handle into <see cref="HeldFolder.Manifest"/>.
    /// </summary>
    public static HeldFolder Hold(string folder, string top, Func<SecurityIdentifier?, bool> trusted)
    {
        var held = HoldChain(folder, top, trusted);
        try
        {
            var entries = new DirectoryInfo(held.Folder).EnumerateFileSystemInfos("*", new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = 0 }).ToList();
            // Each folder before what's in it.
            foreach (var inner in entries.OfType<DirectoryInfo>().OrderBy(d => d.FullName.Length))
                held.Add(Open(inner.FullName, folder: true, trusted));
            foreach (var file in entries.OfType<FileInfo>())
            {
                var handle = Open(file.FullName, folder: false, trusted);
                held.Add(handle);
                held.Add(Hash(handle, Path.GetRelativePath(held.Folder, file.FullName)));
            }
            return held;
        }
        catch
        {
            held.Dispose();
            throw;
        }
    }

    /// <summary>
    /// Deletes the folder and everything in it, each entry through a handle to it while the folders above are held, so a
    /// delete never acts through a link: a link inside is deleted itself, never what it points to. Nothing happens when the
    /// folder is gone already.
    /// </summary>
    public static void Delete(string folder, string top, Func<SecurityIdentifier?, bool> trusted)
    {
        var full = Path.GetFullPath(folder);
        var parent = Path.GetDirectoryName(full)!;
        if (!parent.StartsWith(Path.TrimEndingDirectorySeparator(Path.GetFullPath(top)) + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException($"{folder} isn't in a folder in {top}.", nameof(folder));
        if (!Directory.Exists(parent))
            return;
        using var above = HoldChain(parent, top, trusted);
        DeleteTree(full);
    }

    private static unsafe void DeleteTree(string path)
    {
        // Without delete sharing, so nothing renames it while what's in it is listed by path; the handle itself may delete.
        using var handle = CreateFile(path, (uint)(FileSystemRights.Delete | FileSystemRights.ListDirectory | FileSystemRights.ReadAttributes
            | FileSystemRights.Synchronize), FileShareRead | FileShareWrite, 0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0);
        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastPInvokeError();
            if (error is ErrorFileNotFound or ErrorPathNotFound)
                return;
            throw error == ErrorSharingViolation
                ? new IOException($"Another program has {path} open, so Zeroframe left it.")
                : new IOException($"Couldn't delete {path} ({Describe(error)}).");
        }
        var attributes = File.GetAttributes(handle);
        if (attributes.HasFlag(FileAttributes.Directory) && !attributes.HasFlag(FileAttributes.ReparsePoint))
        {
            foreach (var entry in Directory.EnumerateFileSystemEntries(path, "*", new EnumerationOptions { AttributesToSkip = 0 }).ToList())
                DeleteTree(entry);
        }
        // POSIX semantics, as Microsoft's STL deletes: the name goes when this handle closes, even while another program
        // (an antivirus scan, say) reads the file with delete sharing, so the folder above is empty when its turn comes;
        // read-only entries go too. The classic FILE_DISPOSITION_INFO, for file systems without it, keeps the name until
        // every handle closes, and then the folder above can't go.
        var flags = FileDispositionFlagDelete | FileDispositionFlagPosixSemantics | FileDispositionFlagIgnoreReadOnly;
        if (SetFileInformationByHandle(handle, FileDispositionInfoEx, &flags, sizeof(uint)))
            return;
        var failure = Marshal.GetLastPInvokeError();
        if (failure is ErrorInvalidParameter or ErrorInvalidFunction or ErrorNotSupported)
        {
            byte delete = 1;
            if (SetFileInformationByHandle(handle, FileDispositionInfo, &delete, sizeof(byte)))
                return;
            failure = Marshal.GetLastPInvokeError();
        }
        throw new IOException($"Couldn't delete {path} ({Describe(failure)}).");
    }

    /// <summary>Where the folder resolves to with every link followed, without the \\?\ prefix.</summary>
    public static string FinalPath(string path)
    {
        using var handle = Open(Path.GetFullPath(path), folder: true, _ => true);
        return FinalPath(handle);
    }

    private static unsafe string FinalPath(SafeFileHandle handle)
    {
        const int size = 1024;
        var buffer = stackalloc char[size];
        var length = GetFinalPathNameByHandle(handle, buffer, size, 0);
        if (length == 0 || length >= size)
            throw new IOException($"Couldn't read where a folder of Zeroframe's leads ({(length == 0 ? Describe(Marshal.GetLastPInvokeError()) : "too long")}).");
        var final = new string(buffer, 0, (int)length);
        const string prefix = @"\\?\";
        return final.StartsWith(prefix, StringComparison.Ordinal) ? final[prefix.Length..] : final;
    }

    /// <summary>Opens the folder or file itself, never what a link points to, and checks it through the handle.</summary>
    private static SafeFileHandle Open(string path, bool folder, Func<SecurityIdentifier?, bool> trusted)
    {
        var handle = folder
            ? CreateFile(path, FolderRights, FileShareRead | FileShareWrite, 0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0)
            : CreateFile(path, FileRights, FileShareRead, 0, OpenExisting, FileFlagOpenReparsePoint | FileFlagSequentialScan, 0);
        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastPInvokeError();
            handle.Dispose();
            throw error == ErrorSharingViolation
                ? new IOException($"Another program has {path} open, so Zeroframe doesn't give it to pnputil. Close it or restart Windows, then try again.")
                : new IOException($"Couldn't open {path} ({Describe(error)}), so Zeroframe doesn't give it to pnputil.");
        }
        try
        {
            var attributes = File.GetAttributes(handle);
            if (attributes.HasFlag(FileAttributes.ReparsePoint))
                throw new IOException($"{path} is a link; Zeroframe uses only its own copies of drivers.");
            if (attributes.HasFlag(FileAttributes.Directory) != folder)
                throw new IOException($"{path} isn't the {(folder ? "folder" : "file")} Zeroframe made, so Zeroframe doesn't give it to pnputil.");
            if (!trusted(SecureDirectory.Descriptor(handle).Owner))
                throw new IOException($"{path} isn't owned by Administrators, so Zeroframe doesn't give it to pnputil.");
            return handle;
        }
        catch
        {
            handle.Dispose();
            throw;
        }
    }

    private static PackageFile Hash(SafeFileHandle handle, string relative)
    {
        using var sha256 = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        var buffer = new byte[81920];
        long total = 0;
        int read;
        while ((read = RandomAccess.Read(handle, buffer, total)) > 0)
        {
            sha256.AppendData(buffer, 0, read);
            total += read;
        }
        return new PackageFile(relative, total, Convert.ToHexString(sha256.GetHashAndReset()));
    }

    private static string Describe(int error) => new Win32Exception(error).Message.TrimEnd('.');
}
