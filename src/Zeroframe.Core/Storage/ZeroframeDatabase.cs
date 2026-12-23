using Microsoft.Data.Sqlite;

namespace Zeroframe.Core.Storage;

/// <summary>
/// Zeroframe's SQLite database (%ProgramData%\Zeroframe\zeroframe.db), opened through Windows'
/// built-in winsqlite3.dll. One short-lived connection per unit of work; Microsoft.Data.Sqlite
/// pools them and retries busy locks until the command timeout, so the app and the service can
/// share the file. Schema changes go through <see cref="Migrations"/> keyed on PRAGMA user_version.
/// </summary>
public sealed class ZeroframeDatabase
{
    /// <summary>PRAGMA application_id marking the file as Zeroframe's ("ZFRM").</summary>
    private const int ApplicationId = 0x5A46524D;

    private static readonly Lazy<bool> ProviderReady = new(() =>
    {
        SQLitePCL.raw.SetProvider(new SQLitePCL.SQLite3Provider_winsqlite3());
        return true;
    });

    // Index i holds the script that upgrades user_version i to i + 1. Append only; never edit a shipped entry.
    internal static readonly string[] Migrations =
    [
        """
        CREATE TABLE batch (
          id            TEXT PRIMARY KEY,
          created_at    TEXT NOT NULL,
          machine       TEXT NOT NULL,
          user_name     TEXT NOT NULL,
          restore_point TEXT
        ) STRICT;

        CREATE TABLE journal_entry (
          batch_id    TEXT    NOT NULL REFERENCES batch (id) ON DELETE CASCADE,
          seq         INTEGER NOT NULL,
          tweak_id    TEXT    NOT NULL,
          op_index    INTEGER NOT NULL,
          description TEXT    NOT NULL,
          operation   TEXT    NOT NULL CHECK (json_valid(operation)),
          snapshot    TEXT             CHECK (snapshot IS NULL OR json_valid(snapshot)),
          at          TEXT    NOT NULL,
          status      TEXT    NOT NULL CHECK (status IN ('pending', 'applied', 'failed', 'reverted', 'revertFailed')),
          error       TEXT,
          PRIMARY KEY (batch_id, seq)
        ) STRICT;

        CREATE INDEX journal_entry_by_tweak ON journal_entry (tweak_id, status);

        CREATE TABLE setting (
          key   TEXT PRIMARY KEY,
          value TEXT NOT NULL CHECK (json_valid(value))
        ) STRICT, WITHOUT ROWID;
        """,
        // Adds the 'rolledBack' status. A CHECK constraint can't be altered, so the table is rebuilt (sqlite.org's
        // lang_altertable procedure); no table references journal_entry, so foreign keys can stay on.
        """
        CREATE TABLE journal_entry_new (
          batch_id    TEXT    NOT NULL REFERENCES batch (id) ON DELETE CASCADE,
          seq         INTEGER NOT NULL,
          tweak_id    TEXT    NOT NULL,
          op_index    INTEGER NOT NULL,
          description TEXT    NOT NULL,
          operation   TEXT    NOT NULL CHECK (json_valid(operation)),
          snapshot    TEXT             CHECK (snapshot IS NULL OR json_valid(snapshot)),
          at          TEXT    NOT NULL,
          status      TEXT    NOT NULL CHECK (status IN ('pending', 'applied', 'failed', 'reverted', 'revertFailed', 'rolledBack')),
          error       TEXT,
          PRIMARY KEY (batch_id, seq)
        ) STRICT;

        INSERT INTO journal_entry_new SELECT * FROM journal_entry;
        DROP TABLE journal_entry;
        ALTER TABLE journal_entry_new RENAME TO journal_entry;
        CREATE INDEX journal_entry_by_tweak ON journal_entry (tweak_id, status);
        """,
        // Adds what a run added to the saved selection, so undoing the whole run takes it back. Older batches have none.
        """
        ALTER TABLE batch ADD COLUMN selection TEXT CHECK (selection IS NULL OR json_valid(selection));
        """,
        // Game sessions (M4). A batch says who made it: the user's tweaks, a game session that Zeroframe's service undoes
        // when the game closes, or the Windows Update pause test; older batches are the user's. user_sid names the account
        // whose profile its per-user changes are in, which older batches don't record. A session's claims are the resource
        // keys its actions hold, which the app's and the CLI's changes wait for.
        """
        ALTER TABLE batch ADD COLUMN kind TEXT NOT NULL DEFAULT 'tweaks' CHECK (kind IN ('tweaks', 'session', 'probe'));
        ALTER TABLE batch ADD COLUMN session_id TEXT;
        ALTER TABLE batch ADD COLUMN user_sid TEXT;
        CREATE INDEX batch_by_kind ON batch (kind, session_id);

        CREATE TABLE game_session (
          id          TEXT    PRIMARY KEY,
          started_at  TEXT    NOT NULL,
          boot_time   TEXT    NOT NULL,
          console     INTEGER NOT NULL,
          claims      TEXT    NOT NULL CHECK (json_valid(claims)),
          ended_at    TEXT,
          end_reason  TEXT    CHECK (end_reason IS NULL OR end_reason IN ('gameExited', 'serviceStopped', 'replayed', 'undoneByApp', 'uninstall')),
          interrupted TEXT    CHECK (interrupted IS NULL OR interrupted IN ('shutdown')),
          tray        TEXT    CHECK (tray IS NULL OR json_valid(tray))
        ) STRICT;

        CREATE TABLE game_session_game (
          session_id TEXT    NOT NULL REFERENCES game_session (id) ON DELETE CASCADE,
          exe        TEXT    NOT NULL,
          pid        INTEGER NOT NULL,
          created    TEXT    NOT NULL,
          started_at TEXT    NOT NULL,
          ended_at   TEXT,
          PRIMARY KEY (session_id, pid, created)
        ) STRICT;
        """,
        // One lease for every path that changes the journal (apply, undo, undo everything, DriftGuard, the pause test), so two
        // of them never work at once. One row at most; a lease past expires_at is free to take. resources are the keys the
        // holder changes, which a game session starting meanwhile leaves alone.
        """
        CREATE TABLE change_lease (
          id         INTEGER PRIMARY KEY CHECK (id = 1),
          holder     TEXT    NOT NULL,
          purpose    TEXT    NOT NULL CHECK (purpose IN ('apply', 'revert', 'revertAll', 'drift', 'probe')),
          pid        INTEGER NOT NULL,
          resources  TEXT    NOT NULL CHECK (json_valid(resources)),
          expires_at TEXT    NOT NULL
        ) STRICT;
        """,
        // DriftGuard (M4): what it found changed back and what it did, one row per change and finding, counted while the
        // same finding repeats; and the tweaks it stopped keeping, at the user's word or because something keeps undoing them.
        """
        CREATE TABLE drift_event (
          id          INTEGER PRIMARY KEY,
          first_at    TEXT    NOT NULL,
          last_at     TEXT    NOT NULL,
          count       INTEGER NOT NULL DEFAULT 1,
          run_trigger TEXT    NOT NULL CHECK (run_trigger IN ('boot', 'windowsUpdate', 'timer', 'manual')),
          tweak_id    TEXT    NOT NULL,
          batch_id    TEXT    NOT NULL,
          seq         INTEGER NOT NULL,
          op_index    INTEGER NOT NULL,
          found       TEXT    NOT NULL,
          action      TEXT    NOT NULL CHECK (action IN ('reapplied', 'reported', 'failed', 'contested', 'keptByUser', 'notChecked')),
          detail      TEXT
        ) STRICT;

        CREATE INDEX drift_event_by_entry ON drift_event (batch_id, seq);

        CREATE TABLE drift_hold (
          tweak_id TEXT PRIMARY KEY,
          reason   TEXT NOT NULL CHECK (reason IN ('user', 'contested')),
          since    TEXT NOT NULL
        ) STRICT, WITHOUT ROWID;
        """,
        // The wall clock and the random part of batch IDs are not an undo order. Pin the stored
        // insertion order for existing batches instead of continuing to depend on hidden row IDs.
        """
        ALTER TABLE batch ADD COLUMN undo_order INTEGER NOT NULL DEFAULT 0;
        UPDATE batch SET undo_order = rowid;
        CREATE UNIQUE INDEX batch_by_undo_order ON batch (undo_order);
        CREATE TRIGGER batch_assign_undo_order AFTER INSERT ON batch
        BEGIN
          UPDATE batch
          SET undo_order = (SELECT COALESCE(MAX(undo_order), 0) + 1 FROM batch)
          WHERE id = NEW.id;
        END;
        """,
        // Covering and partial indexes for batch summaries, open game sessions and DriftGuard history queries.
        """
        CREATE INDEX IF NOT EXISTS journal_entry_by_batch_status ON journal_entry (batch_id, status);
        CREATE INDEX IF NOT EXISTS batch_by_kind_order ON batch (kind, undo_order DESC);
        CREATE INDEX IF NOT EXISTS game_session_open ON game_session (id) WHERE ended_at IS NULL;
        CREATE INDEX IF NOT EXISTS drift_event_by_last_at ON drift_event (last_at DESC, id DESC);
        CREATE INDEX IF NOT EXISTS drift_event_by_entry_latest ON drift_event (batch_id, seq, last_at DESC, id DESC);
        """,
    ];

    private readonly string _connectionString;

    /// <param name="secure">Lock the folder to admins; the real data folder needs it, test folders don't.</param>
    public ZeroframeDatabase(string path, bool secure)
    {
        _ = ProviderReady.Value;
        Secure = secure;
        var directory = Path.GetDirectoryName(Path.GetFullPath(path))!;
        if (secure)
        {
            SecureDirectory.Ensure(directory);
            // SQLite reads a page from the -wal before the database's own, and replays a hot -journal: both are the
            // history as much as the database is. Zeroframe's own are made in the locked folder and stay.
            foreach (var side in SideFiles)
                SecureDirectory.SetAsideUntrusted(path + side);
            if (!SecureDirectory.IsTrustedFile(path))
                throw new IOException(SecureDirectory.IsAdminOwned(new FileInfo(path))
                    ? $"{path} can be changed by accounts other than Administrators; refusing to trust its undo history."
                    : $"{path} isn't owned by Administrators; refusing to trust its undo history.");
        }
        else
        {
            Directory.CreateDirectory(directory);
        }

        FilePath = path;
        _connectionString = new SqliteConnectionStringBuilder
        {
            DataSource = path,
            Mode = SqliteOpenMode.ReadWriteCreate,
            ForeignKeys = true,
            Pooling = true,
            DefaultTimeout = 30,
        }.ToString();
        Migrate();
    }

    public static string DefaultPath => Path.Combine(SecureDirectory.DefaultDataDirectory, "zeroframe.db");

    /// <summary>The files SQLite keeps beside the database, by suffix: WAL mode's two and the rollback journal.</summary>
    internal static readonly string[] SideFiles = ["-wal", "-shm", "-journal"];

    public string FilePath { get; }

    /// <summary>The explicit storage policy also controls the change ownership file's ACL, never its locking.</summary>
    internal bool Secure { get; }

    public static int SchemaVersion => Migrations.Length;

    public SqliteConnection Open()
    {
        var connection = new SqliteConnection(_connectionString);
        try
        {
            connection.Open();
            // The undo journal must survive power loss between "about to change" and the change itself.
            Execute(connection, "PRAGMA synchronous = FULL;");
            return connection;
        }
        catch
        {
            connection.Dispose();
            throw;
        }
    }

    /// <summary>Closes pooled connections for this database file only, without affecting other databases.</summary>
    internal void ClearPool()
    {
        using var connection = new SqliteConnection(_connectionString);
        SqliteConnection.ClearPool(connection);
    }

    private void Migrate()
    {
        using var connection = Open();
        var applicationId = Scalar(connection, "PRAGMA application_id;");
        if (applicationId != 0 && applicationId != ApplicationId)
            throw new InvalidDataException($"{FilePath} is not a Zeroframe database.");

        // WAL lets readers and the single writer work side by side; the setting persists in the file.
        Execute(connection, "PRAGMA journal_mode = WAL;");

        if (CheckVersion(connection) == Migrations.Length)
            return;

        // BEGIN IMMEDIATE (Microsoft.Data.Sqlite's default) takes the write lock; reading the version
        // again under it stops the app and the service from both running the same migration.
        using var transaction = connection.BeginTransaction(deferred: false);
        var version = CheckVersion(connection, transaction);
        for (var v = version; v < Migrations.Length; v++)
            Execute(connection, Migrations[v], transaction);
        // PRAGMA arguments can't be parameters; both values are compile-time integers.
        Execute(connection, $"PRAGMA application_id = {ApplicationId}; PRAGMA user_version = {Migrations.Length};", transaction);
        transaction.Commit();
    }

    internal static void Execute(SqliteConnection connection, string sql, SqliteTransaction? transaction = null)
    {
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.Transaction = transaction;
        command.ExecuteNonQuery();
    }

    private int CheckVersion(SqliteConnection connection, SqliteTransaction? transaction = null)
    {
        var version = (int)Scalar(connection, "PRAGMA user_version;", transaction);
        return version <= Migrations.Length
            ? version
            : throw new InvalidDataException($"{FilePath} was written by a newer Zeroframe (schema {version}).");
    }

    private static long Scalar(SqliteConnection connection, string sql, SqliteTransaction? transaction = null)
    {
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.Transaction = transaction;
        return Convert.ToInt64(command.ExecuteScalar());
    }
}
