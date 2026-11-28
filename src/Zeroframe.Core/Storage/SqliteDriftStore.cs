using System.Text.Json;
using Zeroframe.Core.Drift;

namespace Zeroframe.Core.Storage;

public sealed class SqliteDriftStore(ZeroframeDatabase database) : IDriftStore
{
    public void Record(DriftFinding finding, DateTimeOffset at)
    {
        using var connection = database.Open();
        using var transaction = connection.BeginTransaction(deferred: false);
        using (var bump = connection.CreateCommand())
        {
            bump.Transaction = transaction;
            // The newest row of this change, when it says the same.
            bump.CommandText = """
                UPDATE drift_event SET last_at = $at, count = count + 1, run_trigger = $trigger
                WHERE id = (SELECT id FROM drift_event WHERE batch_id = $batch AND seq = $seq ORDER BY last_at DESC, id DESC LIMIT 1)
                  AND action = $action AND found = $found AND detail IS $detail;
                """;
            Bind(bump, finding, at);
            if (bump.ExecuteNonQuery() == 1)
            {
                transaction.Commit();
                return;
            }
        }
        using (var insert = connection.CreateCommand())
        {
            insert.Transaction = transaction;
            insert.CommandText = """
                INSERT INTO drift_event (first_at, last_at, count, run_trigger, tweak_id, batch_id, seq, op_index, found, action, detail)
                VALUES ($at, $at, 1, $trigger, $tweak, $batch, $seq, $op, $found, $action, $detail);
                """;
            Bind(insert, finding, at);
            insert.ExecuteNonQuery();
        }
        transaction.Commit();
    }

    public int Prune(DateTimeOffset before)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "DELETE FROM drift_event WHERE last_at < $before;";
        command.Parameters.AddWithValue("$before", SqliteJournalStore.Format(before));
        return command.ExecuteNonQuery();
    }

    public IReadOnlyList<DriftEvent> Recent(int count = 50)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT id, first_at, last_at, count, run_trigger, tweak_id, batch_id, seq, op_index, found, action, detail
            FROM drift_event ORDER BY last_at DESC, id DESC LIMIT $count;
            """;
        command.Parameters.AddWithValue("$count", count);
        using var reader = command.ExecuteReader();
        var events = new List<DriftEvent>();
        while (reader.Read())
        {
            events.Add(new DriftEvent(reader.GetInt64(0), SqliteJournalStore.Parse(reader.GetString(1)), SqliteJournalStore.Parse(reader.GetString(2)),
                reader.GetInt32(3), Enum.Parse<DriftTrigger>(reader.GetString(4), ignoreCase: true), reader.GetString(5), reader.GetString(6),
                reader.GetInt32(7), reader.GetInt32(8), reader.GetString(9), Enum.Parse<DriftAction>(reader.GetString(10), ignoreCase: true),
                reader.IsDBNull(11) ? null : reader.GetString(11)));
        }
        return events;
    }

    public IReadOnlyList<DriftHold> Holds()
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT tweak_id, reason, since FROM drift_hold ORDER BY tweak_id;";
        using var reader = command.ExecuteReader();
        var holds = new List<DriftHold>();
        while (reader.Read())
            holds.Add(new DriftHold(reader.GetString(0), Enum.Parse<HoldReason>(reader.GetString(1), ignoreCase: true), SqliteJournalStore.Parse(reader.GetString(2))));
        return holds;
    }

    public void Hold(string tweakId, HoldReason reason, DateTimeOffset since)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            INSERT INTO drift_hold (tweak_id, reason, since) VALUES ($tweak, $reason, $since)
            ON CONFLICT (tweak_id) DO UPDATE SET reason = excluded.reason, since = excluded.since;
            """;
        command.Parameters.AddWithValue("$tweak", tweakId);
        command.Parameters.AddWithValue("$reason", Name(reason));
        command.Parameters.AddWithValue("$since", SqliteJournalStore.Format(since));
        command.ExecuteNonQuery();
    }

    public void Release(string tweakId)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "DELETE FROM drift_hold WHERE tweak_id = $tweak;";
        command.Parameters.AddWithValue("$tweak", tweakId);
        command.ExecuteNonQuery();
    }

    public bool ReappliedSince(string batchId, int seq, DateTimeOffset since)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT EXISTS (SELECT 1 FROM drift_event
                           WHERE batch_id = $batch AND seq = $seq AND action = 'reapplied' AND last_at >= $since);
            """;
        command.Parameters.AddWithValue("$batch", batchId);
        command.Parameters.AddWithValue("$seq", seq);
        command.Parameters.AddWithValue("$since", SqliteJournalStore.Format(since));
        return Convert.ToInt64(command.ExecuteScalar()) == 1;
    }

    private static void Bind(Microsoft.Data.Sqlite.SqliteCommand command, DriftFinding finding, DateTimeOffset at)
    {
        command.Parameters.AddWithValue("$at", SqliteJournalStore.Format(at));
        command.Parameters.AddWithValue("$trigger", Name(finding.Trigger));
        command.Parameters.AddWithValue("$tweak", finding.TweakId);
        command.Parameters.AddWithValue("$batch", finding.BatchId);
        command.Parameters.AddWithValue("$seq", finding.Seq);
        command.Parameters.AddWithValue("$op", finding.OpIndex);
        command.Parameters.AddWithValue("$found", finding.Found);
        command.Parameters.AddWithValue("$action", Name(finding.Action));
        command.Parameters.AddWithValue("$detail", (object?)finding.Detail ?? DBNull.Value);
    }

    private static string Name<T>(T value) where T : struct, Enum => JsonNamingPolicy.CamelCase.ConvertName(value.ToString());
}
