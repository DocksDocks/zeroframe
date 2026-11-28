using System.Security.AccessControl;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The registry backups' folders, <c>%ProgramData%\Zeroframe\backups\&lt;batch id&gt;</c>. The backups folder follows the data
/// folder's rules (<see cref="SecureDirectory.Ensure(string, System.Security.Principal.SecurityIdentifier?)"/>): one another
/// account made is moved aside, never used. But only SYSTEM and Administrators may open it, and each batch's folder is made
/// in one step with that descriptor (<see cref="Security"/>), so no standard user can ever write there or read the values.
/// </summary>
public sealed class WindowsRegistryBackups : IRegistryBackups
{
    private readonly string _dataDirectory;
    private readonly Action<Stream, byte[]> _write;

    /// <summary>Added to the file's name while it is written: a file of this name is one whose write didn't finish.</summary>
    internal const string PartialSuffix = ".partial";

    public WindowsRegistryBackups()
        : this(SecureDirectory.DefaultDataDirectory)
    {
    }

    /// <param name="dataDirectory">Zeroframe's data folder; tests on CI's elevated runner pass one of their own.</param>
    /// <param name="write">Writes the bytes into the new file; tests pass one that fails partway, as a full disk does.</param>
    internal WindowsRegistryBackups(string dataDirectory, Action<Stream, byte[]>? write = null)
    {
        _dataDirectory = dataDirectory;
        _write = write ?? ((stream, bytes) => stream.Write(bytes));
    }

    /// <summary>What the backups folder and each batch's folder are made with: SYSTEM and Administrators only, inheriting nothing.</summary>
    internal static DirectorySecurity Security() => SecureDirectory.PackageSecurity();

    private string Root => Path.Combine(_dataDirectory, "backups");

    public string Write(string batchId, string fileName, byte[] content)
    {
        var folder = Folder(batchId);
        var file = Path.Combine(folder, Plain(fileName));
        SecureDirectory.Ensure(_dataDirectory);
        SecureDirectory.Ensure(Root, Security(), SecureFile.IsProtected, Environment.IsPrivilegedProcess);
        SecureDirectory.CreateNew(folder, Security());
        var partial = file + PartialSuffix;
        try
        {
            // A new file in a folder made just now that only administrators can change: nothing else can be there.
            using (var stream = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                _write(stream, content);
                stream.Flush(flushToDisk: true);
            }
            // Only a whole file gets the name the user and Find look for.
            File.Move(partial, file);
            return folder;
        }
        catch (Exception)
        {
            // What can't go stays without the backup's name, so Find doesn't report it, and the batch's full undo removes it.
            Quietly(() => File.Delete(partial));
            Quietly(() => Directory.Delete(folder));
            throw;
        }
    }

    /// <summary>A cleanup after a failure, whose own failure the first one's error covers.</summary>
    private static void Quietly(Action cleanup)
    {
        try
        {
            cleanup();
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
        }
    }

    public string? Find(string batchId, string fileName)
    {
        if (!TweakEngine.IsBatchId(batchId))
            return null;
        var folder = Folder(batchId);
        return File.Exists(Path.Combine(folder, Plain(fileName))) ? folder : null;
    }

    public byte[]? Read(string batchId, string fileName)
    {
        var folder = Folder(batchId);
        var file = Path.Combine(folder, Plain(fileName));
        // A link is never followed, as Remove doesn't follow one: the folder and the file Zeroframe made are plain ones.
        return Directory.Exists(folder) && !File.GetAttributes(folder).HasFlag(FileAttributes.ReparsePoint)
            && File.Exists(file) && !File.GetAttributes(file).HasFlag(FileAttributes.ReparsePoint)
                ? File.ReadAllBytes(file)
                : null;
    }

    public void Replace(string batchId, string fileName, byte[] content)
    {
        var folder = Folder(batchId);
        var file = Path.Combine(folder, Plain(fileName));
        var partial = file + PartialSuffix;
        // A link is never followed or written through: the folder and the file Zeroframe made are plain ones.
        if (!Directory.Exists(folder) || File.GetAttributes(folder).HasFlag(FileAttributes.ReparsePoint)
            || !File.Exists(file) || File.GetAttributes(file).HasFlag(FileAttributes.ReparsePoint))
            throw new IOException($"{file} isn't a backup Zeroframe wrote.");
        // What a write that died left, which is never a link either.
        if (File.Exists(partial))
        {
            if (File.GetAttributes(partial).HasFlag(FileAttributes.ReparsePoint))
                throw new IOException($"{partial} is a link.");
            File.Delete(partial);
        }
        try
        {
            using (var stream = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                _write(stream, content);
                stream.Flush(flushToDisk: true);
            }
            File.Move(partial, file, overwrite: true);
        }
        catch (Exception)
        {
            Quietly(() => File.Delete(partial));
            throw;
        }
    }

    public void Remove(string batchId, string fileName)
    {
        var folder = Folder(batchId);
        // A link is never followed: the folder Zeroframe made is a plain one.
        if (!Directory.Exists(folder) || File.GetAttributes(folder).HasFlag(FileAttributes.ReparsePoint))
            return;
        // The file, and what a write of it that died left.
        foreach (var name in new[] { Plain(fileName), fileName + PartialSuffix })
        {
            var file = Path.Combine(folder, name);
            if (File.Exists(file) && !File.GetAttributes(file).HasFlag(FileAttributes.ReparsePoint))
                File.Delete(file);
        }
        // Whatever else someone put there stays, and the folder with it.
        if (!Directory.EnumerateFileSystemEntries(folder).Any())
            Directory.Delete(folder);
    }

    private string Folder(string batchId) =>
        TweakEngine.IsBatchId(batchId) ? Path.Combine(Root, batchId) : throw new ArgumentException($"\"{batchId}\" isn't a batch id.", nameof(batchId));

    private static string Plain(string fileName) =>
        fileName.Length > 0 && Path.GetFileName(fileName) == fileName ? fileName : throw new ArgumentException($"\"{fileName}\" isn't a file name.", nameof(fileName));
}
