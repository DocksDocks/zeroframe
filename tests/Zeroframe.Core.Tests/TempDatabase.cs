using Microsoft.Data.Sqlite;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>A Zeroframe database in its own temp folder. Dispose removes exactly the files SQLite made.</summary>
internal sealed class TempDatabase : IDisposable
{
    public TempDatabase(bool secure = false)
    {
        // SecureDirectory atomically creates the database folder; CreateDirectoryW needs its parent to exist.
        // Leave the unique child absent so the test still exercises production's protected creation path.
        if (secure)
            Directory.CreateDirectory(Path.GetDirectoryName(Folder)!);
        Database = new ZeroframeDatabase(FilePath, secure);
    }

    public string Folder { get; } = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));

    public string FilePath => Path.Combine(Folder, "zeroframe.db");

    public ZeroframeDatabase Database { get; }

    public void Dispose()
    {
        // Pooled connections keep the files open until the pool lets go.
        SqliteConnection.ClearAllPools();
        foreach (var suffix in new[] { "", "-wal", "-shm", "-journal", LeaseOwnerFile.Suffix })
            File.Delete(FilePath + suffix);
        Directory.Delete(Folder);
    }
}
