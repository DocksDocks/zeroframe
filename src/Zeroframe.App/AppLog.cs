using System.IO;
using Zeroframe.Core.Storage;

namespace Zeroframe.App;

/// <summary>
/// One line per startup fact or failure in app.log, started over past about 1 MB. Elevated, it's in Zeroframe's
/// admin-locked data folder: in %LOCALAPPDATA%, any program running as this user could swap the folder for a link, and
/// the admin write would follow it.
/// </summary>
internal static class AppLog
{
    private const long MaxBytes = 1024 * 1024;

    private static readonly Lock Gate = new();
    /// <summary>Elevated, the folders are locked; tried again on the next write until it works.</summary>
    private static bool _locked;

    public static string Folder { get; } = Environment.IsPrivilegedProcess
        ? Path.Combine(SecureDirectory.DefaultDataDirectory, "logs")
        : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Zeroframe", "logs");

    public static string FilePath { get; } = Path.Combine(Folder, "app.log");

    public static void Write(string message)
    {
        var line = $"{DateTimeOffset.Now:yyyy-MM-dd HH:mm:ss.fff zzz} {message.ReplaceLineEndings(" | ")}{Environment.NewLine}";
        lock (Gate)
        {
            try
            {
                if (!Prepare(FilePath))
                    return;
                var file = new FileInfo(FilePath);
                if (file.Exists && file.Length > MaxBytes)
                    File.WriteAllText(FilePath, line);
                else
                    File.AppendAllText(FilePath, line);
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                // A log that can't be written never stops the app.
            }
        }
    }

#if DEBUG
    /// <summary>
    /// Makes <see cref="Folder"/> and says whether <paramref name="path"/> in it may be written. Throws IOException or
    /// UnauthorizedAccessException.
    /// </summary>
    public static bool CanWrite(string path)
    {
        lock (Gate)
            return Prepare(path);
    }
#endif

    /// <summary>Elevated: only once the folders are locked, and never to a link or a file someone else owns.</summary>
    private static bool Prepare(string path)
    {
        if (!Environment.IsPrivilegedProcess)
        {
            Directory.CreateDirectory(Folder);
            return true;
        }
        if (!_locked)
        {
            SecureDirectory.Ensure(SecureDirectory.DefaultDataDirectory);
            SecureDirectory.Ensure(Folder);
            _locked = true;
        }
        var file = new FileInfo(path);
        return !(file.Exists && file.Attributes.HasFlag(FileAttributes.ReparsePoint)) && SecureDirectory.IsTrustedFile(path);
    }
}
