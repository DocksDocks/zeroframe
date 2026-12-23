using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

public sealed class StorageTests : IDisposable
{
    private readonly TempDatabase _db = new();

    public void Dispose() => _db.Dispose();

    [Fact]
    public void Journal_round_trips_batches_and_entry_updates()
    {
        var store = new SqliteJournalStore(_db.Database);
        var at = new DateTimeOffset(2026, 10, 27, 15, 0, 0, TimeSpan.Zero);
        store.CreateBatch(new JournalBatch
        {
            Id = "b1", CreatedAt = at, Machine = "PC", User = "me", RestorePoint = "Zeroframe b1",
            Selection = new SelectionEdit(["apps.gamebar", "gamebar.protocol-popups"], ["apps.gamebar"]),
        });
        var entry = new JournalEntry
        {
            Seq = 0, TweakId = "power.fast-startup-off", OpIndex = 0, Description = "d",
            Operation = new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled, Stop = true },
            Snapshot = JsonNode.Parse("""{"start":"automatic","running":true}"""), At = at, Status = EntryStatus.Pending,
        };
        store.SaveEntry("b1", entry);
        entry.Status = EntryStatus.Applied;
        store.SaveEntry("b1", entry);

        var loaded = store.Load("b1");

        Assert.NotNull(loaded);
        Assert.Equal(at, loaded.CreatedAt);
        Assert.Equal("Zeroframe b1", loaded.RestorePoint);
        Assert.NotNull(loaded.Selection);
        Assert.Equal(["apps.gamebar", "gamebar.protocol-popups"], loaded.Selection.Included);
        Assert.Equal(["apps.gamebar"], loaded.Selection.Unexcluded);
        var saved = Assert.Single(loaded.Entries);
        Assert.Equal(EntryStatus.Applied, saved.Status);
        Assert.Equal(new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled, Stop = true }, saved.Operation);
        Assert.Equal("automatic", saved.Snapshot?["start"]?.GetValue<string>());
        Assert.Equal(new BatchSummary("b1", at, "Zeroframe b1", 1, 1, 0), Assert.Single(store.List()));
        Assert.Null(store.Load("missing"));
    }

    [Fact]
    public void Saving_an_entry_again_updates_its_snapshot()
    {
        var store = new SqliteJournalStore(_db.Database);
        var at = new DateTimeOffset(2026, 10, 29, 15, 0, 0, TimeSpan.Zero);
        store.CreateBatch(new JournalBatch { Id = "b1", CreatedAt = at, Machine = "PC", User = "me" });
        var entry = new JournalEntry
        {
            Seq = 0, TweakId = "t", OpIndex = 0, Description = "d",
            Operation = new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled },
            Snapshot = JsonNode.Parse("""{"previous":"oem14.inf"}"""), At = at, Status = EntryStatus.Pending,
        };
        store.SaveEntry("b1", entry);

        // A recording handler's Apply replaces what Capture took with what it installed.
        entry.Snapshot = JsonNode.Parse("""{"previous":"oem14.inf","installed":"oem18.inf"}""");
        entry.Status = EntryStatus.Applied;
        store.SaveEntry("b1", entry);

        var saved = Assert.Single(store.Load("b1")!.Entries);
        Assert.Equal(EntryStatus.Applied, saved.Status);
        Assert.Equal("oem18.inf", saved.Snapshot?["installed"]?.GetValue<string>());
    }

    [Fact]
    public void List_uses_insertion_order_even_if_the_system_clock_moves_backward()
    {
        var store = new SqliteJournalStore(_db.Database);
        var older = new DateTimeOffset(2026, 1, 1, 0, 0, 0, TimeSpan.Zero);
        store.CreateBatch(new JournalBatch { Id = "old", CreatedAt = older, Machine = "PC", User = "me" });
        store.CreateBatch(new JournalBatch { Id = "new", CreatedAt = older.AddDays(-1), Machine = "PC", User = "me" });

        Assert.Equal(new[] { "new", "old" }, store.List().Select(b => b.Id));
    }

    [Fact]
    public void Settings_store_saves_the_selection()
    {
        var settings = new SettingsStore(_db.Database);
        Assert.Null(settings.Get<Selection>(SettingsStore.SelectionKey));

        settings.Set(SettingsStore.SelectionKey, new Selection { Include = ["apps.paint"] });
        settings.Set(SettingsStore.SelectionKey, new Selection { Include = ["apps.onedrive"], Exclude = ["apps.maps"] });
        var loaded = settings.Get<Selection>(SettingsStore.SelectionKey);

        Assert.NotNull(loaded);
        Assert.Equal(new[] { "apps.onedrive" }, loaded.Include);
        Assert.Equal(new[] { "apps.maps" }, loaded.Exclude);
        settings.Remove(SettingsStore.SelectionKey);
        Assert.Null(settings.Get<Selection>(SettingsStore.SelectionKey));
    }

    [Fact]
    public void Reopening_keeps_the_schema_and_data()
    {
        new SettingsStore(_db.Database).Set("k", 1);

        var reopened = new ZeroframeDatabase(_db.FilePath, secure: false);
        using var connection = reopened.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "PRAGMA user_version;";

        Assert.Equal((long)ZeroframeDatabase.SchemaVersion, command.ExecuteScalar());
        Assert.Equal(1, new SettingsStore(reopened).Get<int>("k"));
    }

    [Fact]
    public void Other_sqlite_files_are_rejected()
    {
        var foreign = Path.Combine(_db.Folder, "other.db");
        using (var connection = new SqliteConnection($"Data Source={foreign}"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = "PRAGMA application_id = 42; CREATE TABLE t (x);";
            command.ExecuteNonQuery();
        }

        try
        {
            Assert.Throws<InvalidDataException>(() => new ZeroframeDatabase(foreign, secure: false));
        }
        finally
        {
            SqliteConnection.ClearAllPools();
            File.Delete(foreign);
        }
    }

    [Fact]
    public void Upgrading_keeps_the_journal_and_takes_rolled_back_entries()
    {
        var path = Path.Combine(_db.Folder, "v1.db");
        using (var connection = new SqliteConnection($"Data Source={path}"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = ZeroframeDatabase.Migrations[0] + """
                PRAGMA user_version = 1;
                INSERT INTO batch VALUES ('b1', '2026-10-27T15:00:00.0000000+00:00', 'PC', 'me', NULL);
                INSERT INTO journal_entry VALUES ('b1', 0, 't', 0, 'd', $operation, NULL, '2026-10-27T15:00:00.0000000+00:00', 'applied', NULL);
                """;
            command.Parameters.AddWithValue("$operation", JsonSerializer.Serialize<Operation>(new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled }, ZeroframeJson.Options));
            command.ExecuteNonQuery();
        }

        try
        {
            var store = new SqliteJournalStore(new ZeroframeDatabase(path, secure: false));
            var entry = Assert.Single(store.Load("b1")!.Entries);
            Assert.Equal(EntryStatus.Applied, entry.Status);
            entry.Status = EntryStatus.RolledBack;
            store.SaveEntry("b1", entry);

            Assert.Equal(EntryStatus.RolledBack, Assert.Single(store.Load("b1")!.Entries).Status);
            Assert.Equal(new BatchSummary("b1", new DateTimeOffset(2026, 10, 27, 15, 0, 0, TimeSpan.Zero), null, 0, 0, 0), Assert.Single(store.List()));
        }
        finally
        {
            SqliteConnection.ClearAllPools();
            foreach (var suffix in new[] { "", "-wal", "-shm" })
                File.Delete(path + suffix);
        }
    }

    [Fact]
    public void Batches_written_before_they_kept_selection_edits_load_without_one()
    {
        var path = Path.Combine(_db.Folder, "v2.db");
        using (var connection = new SqliteConnection($"Data Source={path}"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = ZeroframeDatabase.Migrations[0] + ZeroframeDatabase.Migrations[1] + """
                PRAGMA user_version = 2;
                INSERT INTO batch VALUES ('b1', '2026-10-27T15:00:00.0000000+00:00', 'PC', 'me', 'Zeroframe b1');
                INSERT INTO journal_entry VALUES ('b1', 0, 't', 0, 'd', $operation, NULL, '2026-10-27T15:00:00.0000000+00:00', 'applied', NULL);
                """;
            command.Parameters.AddWithValue("$operation", JsonSerializer.Serialize<Operation>(new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled }, ZeroframeJson.Options));
            command.ExecuteNonQuery();
        }

        try
        {
            var store = new SqliteJournalStore(new ZeroframeDatabase(path, secure: false));
            var old = store.Load("b1")!;
            Assert.Null(old.Selection);
            Assert.Equal("Zeroframe b1", old.RestorePoint);
            Assert.Equal(EntryStatus.Applied, Assert.Single(old.Entries).Status);

            store.CreateBatch(new JournalBatch
            {
                Id = "b2", CreatedAt = old.CreatedAt.AddHours(1), Machine = "PC", User = "me", Selection = new SelectionEdit(["apps.maps"], []),
            });
            Assert.Equal(["apps.maps"], store.Load("b2")!.Selection!.Included);
        }
        finally
        {
            SqliteConnection.ClearAllPools();
            foreach (var suffix in new[] { "", "-wal", "-shm" })
                File.Delete(path + suffix);
        }
    }

    [Fact]
    public void Batches_written_before_game_sessions_are_the_users_tweaks_with_no_SID()
    {
        var path = Path.Combine(_db.Folder, "v3.db");
        using (var connection = new SqliteConnection($"Data Source={path}"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = ZeroframeDatabase.Migrations[0] + ZeroframeDatabase.Migrations[1] + ZeroframeDatabase.Migrations[2] + """
                PRAGMA user_version = 3;
                INSERT INTO batch VALUES ('b1', '2026-10-27T15:00:00.0000000+00:00', 'PC', 'me', NULL, NULL);
                INSERT INTO journal_entry VALUES ('b1', 0, 't', 0, 'd', $operation, NULL, '2026-10-27T15:00:00.0000000+00:00', 'applied', NULL);
                """;
            command.Parameters.AddWithValue("$operation", JsonSerializer.Serialize<Operation>(new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled }, ZeroframeJson.Options));
            command.ExecuteNonQuery();
        }

        try
        {
            var database = new ZeroframeDatabase(path, secure: false);
            var store = new SqliteJournalStore(database);
            var old = store.Load("b1")!;

            Assert.Equal((BatchKind.Tweaks, null, null), (old.Kind, old.SessionId, old.UserSid));
            Assert.Equal(EntryStatus.Applied, Assert.Single(old.Entries).Status);
            Assert.Equal("b1", Assert.Single(store.List()).Id);
            Assert.Empty(store.SessionClaims());
        }
        finally
        {
            SqliteConnection.ClearAllPools();
            foreach (var suffix in new[] { "", "-wal", "-shm" })
                File.Delete(path + suffix);
        }
    }

    [Fact]
    public void A_batch_keeps_its_kind_session_and_SID_and_only_the_users_tweaks_are_listed()
    {
        var store = new SqliteJournalStore(_db.Database);
        var at = new DateTimeOffset(2026, 10, 30, 18, 0, 0, TimeSpan.Zero);
        const string sid = "S-1-5-21-1-2-3-1001";
        store.CreateBatch(new JournalBatch { Id = "tweaks", CreatedAt = at, Machine = "PC", User = "me", UserSid = sid });
        store.CreateBatch(new JournalBatch { Id = "session", CreatedAt = at.AddMinutes(1), Machine = "PC", User = "SYSTEM", Kind = BatchKind.Session, SessionId = "s1", UserSid = "S-1-5-18" });
        store.CreateBatch(new JournalBatch { Id = "other-session", CreatedAt = at.AddMinutes(2), Machine = "PC", User = "SYSTEM", Kind = BatchKind.Session, SessionId = "s2" });
        store.CreateBatch(new JournalBatch { Id = "probe", CreatedAt = at.AddMinutes(3), Machine = "PC", User = "me", Kind = BatchKind.Probe, UserSid = sid });

        var session = store.Load("session")!;

        Assert.Equal((BatchKind.Session, "s1", "S-1-5-18"), (session.Kind, session.SessionId, session.UserSid));
        Assert.Equal((BatchKind.Tweaks, null, sid), (store.Load("tweaks")!.Kind, store.Load("tweaks")!.SessionId, store.Load("tweaks")!.UserSid));
        Assert.Equal(BatchKind.Probe, store.Load("probe")!.Kind);
        Assert.Equal(["tweaks"], store.List().Select(b => b.Id));
        Assert.Equal(["other-session", "session"], store.ListOf(BatchKind.Session).Select(b => b.Id));
        Assert.Equal(["session"], store.ListOf(BatchKind.Session, "s1").Select(b => b.Id));
        Assert.Equal(["probe"], store.ListOf(BatchKind.Probe).Select(b => b.Id));
    }

    [Fact]
    public void Adopting_matches_the_account_name_without_case_also_beyond_ascii()
    {
        var store = new SqliteJournalStore(_db.Database);
        var at = new DateTimeOffset(2026, 10, 30, 18, 0, 0, TimeSpan.Zero);
        store.CreateBatch(new JournalBatch { Id = "older", CreatedAt = at, Machine = "PC", User = "JOSÉ" });
        store.CreateBatch(new JournalBatch { Id = "linked", CreatedAt = at, Machine = "PC", User = "josé", UserSid = "S-1-5-21-1-2-3-1002" });
        store.CreateBatch(new JournalBatch { Id = "other", CreatedAt = at, Machine = "PC", User = "jose" });

        // Windows compares account names without case for every letter; SQLite's NOCASE folds only A to Z.
        Assert.Equal(1, store.AdoptUser("josé", "S-1-5-21-1-2-3-1001"));

        Assert.Equal("S-1-5-21-1-2-3-1001", store.Load("older")!.UserSid);
        Assert.Equal("S-1-5-21-1-2-3-1002", store.Load("linked")!.UserSid);
        Assert.Null(store.Load("other")!.UserSid);
        Assert.Equal(0, store.AdoptUser("JOSÉ", "S-1-5-21-1-2-3-1001"));
    }

    [Fact]
    public void Session_claims_are_those_of_the_open_sessions()
    {
        var store = new SqliteJournalStore(_db.Database);
        TestSessions.Open(_db.Database, "s1", "service|TAILSCALE", "PowerActiveOp");
        TestSessions.Open(_db.Database, "s2", "service|TAILSCALE", "service|PARSEC");
        TestSessions.Open(_db.Database, "s3", "pnpDevice|ROOT\\PARSEC\\VDA");
        TestSessions.End(_db.Database, "s3");

        Assert.Equal(["PowerActiveOp", "service|PARSEC", "service|TAILSCALE"], store.SessionClaims().Order(StringComparer.Ordinal));
    }

    [Theory]
    [InlineData("INSERT INTO batch (id, created_at, machine, user_name, kind) VALUES ('b', '2026-01-01', 'PC', 'me', 'other');")]
    [InlineData("INSERT INTO game_session (id, started_at, boot_time, console, claims) VALUES ('s', '2026-01-01', '2026-01-01', 1, 'not json');")]
    [InlineData("INSERT INTO game_session (id, started_at, boot_time, console, claims, end_reason) VALUES ('s', '2026-01-01', '2026-01-01', 1, '[]', 'bored');")]
    public void Check_constraints_reject_unknown_kinds_reasons_and_bad_claims(string sql)
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;

        Assert.Throws<SqliteException>(() => command.ExecuteNonQuery());
    }

    [Fact]
    public void Status_check_constraint_rejects_unknown_values()
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            INSERT INTO batch (id, created_at, machine, user_name) VALUES ('b', '2026-01-01', 'PC', 'me');
            INSERT INTO journal_entry VALUES ('b', 0, 't', 0, 'd', '{}', NULL, '2026-01-01', 'bogus', NULL);
            """;

        Assert.Throws<SqliteException>(() => command.ExecuteNonQuery());
    }

    [Fact]
    public void Schema_creates_performance_indexes()
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT name FROM sqlite_master WHERE type = 'index';";
        var indexes = new HashSet<string>(StringComparer.Ordinal);
        using var reader = command.ExecuteReader();
        while (reader.Read())
            indexes.Add(reader.GetString(0));

        Assert.Contains("journal_entry_by_batch_status", indexes);
        Assert.Contains("batch_by_kind_order", indexes);
        Assert.Contains("game_session_open", indexes);
        Assert.Contains("drift_event_by_last_at", indexes);
        Assert.Contains("drift_event_by_entry_latest", indexes);
    }
}
