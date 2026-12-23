using System.Globalization;
using System.Security.Principal;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Storage;

public sealed class SqliteJournalStore(ZeroframeDatabase database) : IJournalStore
{
    private const string UpdateEntry = """
        UPDATE journal_entry SET status = $status, error = $error, snapshot = $snapshot
        WHERE batch_id = $batch AND seq = $seq;
        """;

    private const string UpsertEntry = """
        INSERT INTO journal_entry (batch_id, seq, tweak_id, op_index, description, operation, snapshot, at, status, error)
        VALUES ($batch, $seq, $tweak, $op, $description, $operation, $snapshot, $at, $status, $error)
        ON CONFLICT (batch_id, seq) DO UPDATE SET status = excluded.status, error = excluded.error, snapshot = excluded.snapshot;
        """;

    public void CreateBatch(JournalBatch batch)
    {
        using var connection = database.Open();
        using var transaction = connection.BeginTransaction();
        using (var command = connection.CreateCommand())
        {
            command.Transaction = transaction;
            command.CommandText = """
                INSERT INTO batch (id, created_at, machine, user_name, restore_point, selection, kind, session_id, user_sid)
                VALUES ($id, $created, $machine, $user, $restorePoint, $selection, $kind, $session, $sid);
                """;
            command.Parameters.AddWithValue("$id", batch.Id);
            command.Parameters.AddWithValue("$created", Format(batch.CreatedAt));
            command.Parameters.AddWithValue("$machine", batch.Machine);
            command.Parameters.AddWithValue("$user", batch.User);
            command.Parameters.AddWithValue("$restorePoint", (object?)batch.RestorePoint ?? DBNull.Value);
            command.Parameters.AddWithValue("$selection",
                batch.Selection is null ? DBNull.Value : JsonSerializer.Serialize(batch.Selection, ZeroframeJson.Options));
            command.Parameters.AddWithValue("$kind", Name(batch.Kind));
            command.Parameters.AddWithValue("$session", (object?)batch.SessionId ?? DBNull.Value);
            command.Parameters.AddWithValue("$sid", (object?)batch.UserSid ?? DBNull.Value);
            command.ExecuteNonQuery();
        }
        foreach (var entry in batch.Entries)
            Save(connection, transaction, batch.Id, entry);
        transaction.Commit();
    }

    public void SaveEntry(string batchId, JournalEntry entry)
    {
        using var connection = database.Open();
        Save(connection, null, batchId, entry);
    }

    public JournalBatch? Load(string id)
    {
        using var connection = database.Open();
        JournalBatch batch;
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT id, created_at, machine, user_name, restore_point, selection, kind, session_id, user_sid FROM batch WHERE id = $id;";
            command.Parameters.AddWithValue("$id", id);
            using var reader = command.ExecuteReader();
            if (!reader.Read())
                return null;
            batch = new JournalBatch
            {
                Id = reader.GetString(0),
                CreatedAt = Parse(reader.GetString(1)),
                Machine = reader.GetString(2),
                User = reader.GetString(3),
                RestorePoint = reader.IsDBNull(4) ? null : reader.GetString(4),
                Selection = reader.IsDBNull(5) ? null : JsonSerializer.Deserialize<SelectionEdit>(reader.GetString(5), ZeroframeJson.Options),
                Kind = Enum.Parse<BatchKind>(reader.GetString(6), ignoreCase: true),
                SessionId = reader.IsDBNull(7) ? null : reader.GetString(7),
                UserSid = reader.IsDBNull(8) ? null : reader.GetString(8),
            };
        }

        using (var command = connection.CreateCommand())
        {
            command.CommandText = """
                SELECT seq, tweak_id, op_index, description, operation, snapshot, at, status, error
                FROM journal_entry WHERE batch_id = $id ORDER BY seq;
                """;
            command.Parameters.AddWithValue("$id", id);
            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                batch.Entries.Add(new JournalEntry
                {
                    Seq = reader.GetInt32(0),
                    TweakId = reader.GetString(1),
                    OpIndex = reader.GetInt32(2),
                    Description = reader.GetString(3),
                    Operation = JsonSerializer.Deserialize<Operation>(reader.GetString(4), ZeroframeJson.Options)
                        ?? throw new InvalidDataException($"Batch {id} entry {reader.GetInt32(0)} has no operation."),
                    Snapshot = reader.IsDBNull(5) ? null : JsonNode.Parse(reader.GetString(5)),
                    At = Parse(reader.GetString(6)),
                    Status = Enum.Parse<EntryStatus>(reader.GetString(7), ignoreCase: true),
                    Error = reader.IsDBNull(8) ? null : reader.GetString(8),
                });
            }
        }
        return batch;
    }

    public IReadOnlyList<BatchSummary> List() => ListOf(BatchKind.Tweaks);

    public IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT b.id, b.created_at, b.restore_point,
                   count(e.seq) FILTER (WHERE e.status <> 'rolledBack'),
                   count(e.seq) FILTER (WHERE e.status IN ('pending', 'applied', 'revertFailed')),
                   count(e.seq) FILTER (WHERE e.status IN ('failed', 'revertFailed'))
            FROM batch AS b
            LEFT JOIN journal_entry AS e ON e.batch_id = b.id
            WHERE b.kind = $kind AND ($session IS NULL OR b.session_id = $session)
            GROUP BY b.id
            ORDER BY b.undo_order DESC;
            """;
        command.Parameters.AddWithValue("$kind", Name(kind));
        command.Parameters.AddWithValue("$session", (object?)sessionId ?? DBNull.Value);
        using var reader = command.ExecuteReader();
        var batches = new List<BatchSummary>();
        while (reader.Read())
        {
            batches.Add(new BatchSummary(
                reader.GetString(0),
                Parse(reader.GetString(1)),
                reader.IsDBNull(2) ? null : reader.GetString(2),
                reader.GetInt32(3),
                reader.GetInt32(4),
                reader.GetInt32(5)));
        }
        return batches;
    }

    public IReadOnlySet<string> SessionClaims()
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT DISTINCT claim.value
            FROM game_session AS s, json_each(s.claims) AS claim
            WHERE s.ended_at IS NULL;
            """;
        using var reader = command.ExecuteReader();
        var claims = new HashSet<string>(StringComparer.Ordinal);
        while (reader.Read())
            claims.Add(reader.GetString(0));
        return claims;
    }

    /// <summary>
    /// Links the batches older versions wrote, which name their account only by user name, to that account's SID (critique
    /// M10): the elevated app or CLI calls it for its own account when it starts. Until then, DriftGuard only reports their
    /// per-user changes. Returns how many batches it linked.
    /// </summary>
    public int AdoptUser(string userName, string sid)
    {
        using var connection = database.Open();
        var ids = new List<string>();
        using (var select = connection.CreateCommand())
        {
            select.CommandText = "SELECT id, user_name FROM batch WHERE user_sid IS NULL;";
            using var reader = select.ExecuteReader();
            while (reader.Read())
            {
                // Windows compares account names without case, letter by letter, as OrdinalIgnoreCase does; SQLite's NOCASE
                // folds only A to Z, so "JOSÉ" and "josé" would stay apart.
                if (string.Equals(reader.GetString(1), userName, StringComparison.OrdinalIgnoreCase))
                    ids.Add(reader.GetString(0));
            }
        }
        if (ids.Count == 0)
            return 0;
        using var command = connection.CreateCommand();
        // Still without a SID: one another Zeroframe linked meanwhile keeps its own.
        command.CommandText = "UPDATE batch SET user_sid = $sid WHERE user_sid IS NULL AND id IN (SELECT value FROM json_each($ids));";
        command.Parameters.AddWithValue("$sid", sid);
        command.Parameters.AddWithValue("$ids", JsonSerializer.Serialize(ids));
        return command.ExecuteNonQuery();
    }

    /// <summary><see cref="AdoptUser"/> for this process's account.</summary>
    public int AdoptCurrentUser()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return identity.User is { } sid ? AdoptUser(Environment.UserName, sid.Value) : 0;
    }

    private static void Save(SqliteConnection connection, SqliteTransaction? transaction, string batchId, JournalEntry entry)
    {
        var snapshot = (object?)entry.Snapshot?.ToJsonString() ?? DBNull.Value;
        var status = JsonNamingPolicy.CamelCase.ConvertName(entry.Status.ToString());
        var error = (object?)entry.Error ?? DBNull.Value;

        using (var update = connection.CreateCommand())
        {
            update.Transaction = transaction;
            update.CommandText = UpdateEntry;
            update.Parameters.AddWithValue("$batch", batchId);
            update.Parameters.AddWithValue("$seq", entry.Seq);
            update.Parameters.AddWithValue("$snapshot", snapshot);
            update.Parameters.AddWithValue("$status", status);
            update.Parameters.AddWithValue("$error", error);
            if (update.ExecuteNonQuery() > 0)
                return;
        }

        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = UpsertEntry;
        command.Parameters.AddWithValue("$batch", batchId);
        command.Parameters.AddWithValue("$seq", entry.Seq);
        command.Parameters.AddWithValue("$tweak", entry.TweakId);
        command.Parameters.AddWithValue("$op", entry.OpIndex);
        command.Parameters.AddWithValue("$description", entry.Description);
        command.Parameters.AddWithValue("$operation", JsonSerializer.Serialize(entry.Operation, ZeroframeJson.Options));
        command.Parameters.AddWithValue("$snapshot", snapshot);
        command.Parameters.AddWithValue("$at", Format(entry.At));
        command.Parameters.AddWithValue("$status", status);
        command.Parameters.AddWithValue("$error", error);
        command.ExecuteNonQuery();
    }

    private static string Name(BatchKind kind) => JsonNamingPolicy.CamelCase.ConvertName(kind.ToString());

    // ISO 8601 in UTC sorts correctly as text.
    internal static string Format(DateTimeOffset value) => value.ToUniversalTime().ToString("O", CultureInfo.InvariantCulture);

    internal static DateTimeOffset Parse(string value) => DateTimeOffset.Parse(value, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind);
}
