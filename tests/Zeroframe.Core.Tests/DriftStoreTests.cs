using Microsoft.Data.Sqlite;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

public sealed class DriftStoreTests : IDisposable
{
    private readonly TempDatabase _db = new();
    private static readonly DateTimeOffset At = new(2026, 10, 30, 18, 0, 0, TimeSpan.Zero);

    public void Dispose() => _db.Dispose();

    private static DriftFinding Finding(DriftAction action = DriftAction.Reported, string found = "1", int seq = 0, DriftTrigger trigger = DriftTrigger.Timer) =>
        new(trigger, "privacy.telemetry", "b1", seq, 0, found, action, "detail");

    [Fact]
    public void The_same_finding_again_bumps_its_row()
    {
        var store = new SqliteDriftStore(_db.Database);
        store.Record(Finding(trigger: DriftTrigger.Boot), At);

        store.Record(Finding(), At.AddHours(6));

        var row = Assert.Single(store.Recent());
        Assert.Equal((2, At, At.AddHours(6), DriftTrigger.Timer), (row.Count, row.FirstAt, row.LastAt, row.Trigger));
    }

    [Fact]
    public void Another_finding_for_the_change_gets_a_row_of_its_own()
    {
        var store = new SqliteDriftStore(_db.Database);
        store.Record(Finding(DriftAction.Reapplied), At);
        store.Record(Finding(DriftAction.Contested), At.AddDays(1));
        store.Record(Finding(found: "0", seq: 1), At.AddDays(1));
        // Only the newest row of a change is bumped: back to an older finding is a new row.
        store.Record(Finding(DriftAction.Reapplied), At.AddDays(2));

        Assert.Equal([DriftAction.Reapplied, DriftAction.Reported, DriftAction.Contested, DriftAction.Reapplied],
            store.Recent().Select(e => e.Action));
        Assert.All(store.Recent(), e => Assert.Equal(1, e.Count));
        Assert.Equal(2, store.Recent(2).Count);
    }

    [Fact]
    public void Old_findings_are_pruned()
    {
        var store = new SqliteDriftStore(_db.Database);
        store.Record(Finding(seq: 0), At.AddDays(-100));
        store.Record(Finding(seq: 1), At.AddDays(-10));

        Assert.Equal(1, store.Prune(At.AddDays(-90)));

        Assert.Equal(1, Assert.Single(store.Recent()).Seq);
    }

    [Fact]
    public void Reapplied_since_looks_at_that_change_and_time_only()
    {
        var store = new SqliteDriftStore(_db.Database);
        store.Record(Finding(DriftAction.Reapplied), At);

        Assert.True(store.ReappliedSince("b1", 0, At.AddDays(-7)));
        Assert.False(store.ReappliedSince("b1", 0, At.AddMinutes(1)));
        Assert.False(store.ReappliedSince("b1", 1, At.AddDays(-7)));
        store.Record(Finding(DriftAction.Reported, seq: 2), At);
        Assert.False(store.ReappliedSince("b1", 2, At.AddDays(-7)));
    }

    [Fact]
    public void Holds_are_kept_replaced_and_released()
    {
        var store = new SqliteDriftStore(_db.Database);
        store.Hold("a.one", HoldReason.Contested, At);
        store.Hold("a.one", HoldReason.User, At.AddDays(1));
        store.Hold("b.two", HoldReason.Contested, At);

        Assert.Equal([new DriftHold("a.one", HoldReason.User, At.AddDays(1)), new DriftHold("b.two", HoldReason.Contested, At)], store.Holds());

        store.Release("a.one");
        Assert.Equal(["b.two"], store.Holds().Select(h => h.TweakId));
    }

    [Fact]
    public void A_database_from_before_DriftGuard_gets_its_tables()
    {
        var path = Path.Combine(_db.Folder, "v5.db");
        using (var connection = new SqliteConnection($"Data Source={path}"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = string.Concat(ZeroframeDatabase.Migrations.Take(5)) + "PRAGMA user_version = 5;";
            command.ExecuteNonQuery();
        }
        try
        {
            var store = new SqliteDriftStore(new ZeroframeDatabase(path, secure: false));
            store.Record(Finding(), At);
            Assert.Single(store.Recent());
        }
        finally
        {
            SqliteConnection.ClearAllPools();
            foreach (var suffix in new[] { "", "-wal", "-shm" })
                File.Delete(path + suffix);
        }
    }

    [Theory]
    [InlineData("INSERT INTO drift_event (first_at, last_at, run_trigger, tweak_id, batch_id, seq, op_index, found, action) VALUES ('a', 'a', 'trayHello', 't', 'b', 0, 0, 'f', 'reported');")]
    [InlineData("INSERT INTO drift_event (first_at, last_at, run_trigger, tweak_id, batch_id, seq, op_index, found, action) VALUES ('a', 'a', 'timer', 't', 'b', 0, 0, 'f', 'fixed');")]
    [InlineData("INSERT INTO drift_hold VALUES ('t', 'bored', 'a');")]
    public void Check_constraints_reject_unknown_triggers_actions_and_reasons(string sql)
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;

        Assert.Throws<SqliteException>(() => command.ExecuteNonQuery());
    }
}
