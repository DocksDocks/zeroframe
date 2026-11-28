using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Storage;

public sealed class SqliteSessionStore(ZeroframeDatabase database, TimeProvider? time = null) : ISessionStore
{
    private readonly TimeProvider _time = time ?? TimeProvider.System;

    public SessionOpening Open(SessionRow row, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys)
    {
        using var connection = database.Open();
        // BEGIN IMMEDIATE, as ChangeLease.TryAcquire: the lease read and the claims written are one step.
        using var transaction = connection.BeginTransaction(deferred: false);
        var lease = ChangeLease.Live(database, connection, transaction, _time.GetUtcNow());
        if (lease?.Purpose == LeasePurpose.RevertAll)
            return new SessionOpening(false, actionKeys.Keys.ToHashSet(StringComparer.Ordinal));
        var (claimed, deferred) = Split(actionKeys, lease);

        using (var command = connection.CreateCommand())
        {
            command.Transaction = transaction;
            command.CommandText = """
                INSERT INTO game_session (id, started_at, boot_time, console, claims)
                VALUES ($id, $started, $boot, $console, $claims);
                """;
            command.Parameters.AddWithValue("$id", row.Id);
            command.Parameters.AddWithValue("$started", SqliteJournalStore.Format(row.StartedAt));
            command.Parameters.AddWithValue("$boot", SqliteJournalStore.Format(row.BootTime));
            command.Parameters.AddWithValue("$console", row.Console);
            command.Parameters.AddWithValue("$claims", Json(claimed.SelectMany(a => actionKeys[a]).Concat(row.Claims)));
            command.ExecuteNonQuery();
        }
        transaction.Commit();
        return new SessionOpening(true, deferred);
    }

    public IReadOnlySet<string> Claim(string sessionId, IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys)
    {
        using var connection = database.Open();
        using var transaction = connection.BeginTransaction(deferred: false);
        var lease = ChangeLease.Live(database, connection, transaction, _time.GetUtcNow());
        if (lease?.Purpose == LeasePurpose.RevertAll)
            return new HashSet<string>(StringComparer.Ordinal);
        var (claimed, _) = Split(actionKeys, lease);
        string[] current;
        using (var read = connection.CreateCommand())
        {
            read.Transaction = transaction;
            read.CommandText = "SELECT claims FROM game_session WHERE id = $id AND ended_at IS NULL;";
            read.Parameters.AddWithValue("$id", sessionId);
            current = read.ExecuteScalar() is string json
                ? JsonSerializer.Deserialize<string[]>(json) ?? []
                : throw new InvalidOperationException($"Game session {sessionId} isn't open.");
        }
        using (var write = connection.CreateCommand())
        {
            write.Transaction = transaction;
            write.CommandText = "UPDATE game_session SET claims = $claims WHERE id = $id;";
            write.Parameters.AddWithValue("$id", sessionId);
            write.Parameters.AddWithValue("$claims", Json(current.Concat(claimed.SelectMany(a => actionKeys[a]))));
            write.ExecuteNonQuery();
        }
        transaction.Commit();
        return claimed;
    }

    public void AddGame(string sessionId, SessionGame game) => Execute("""
        INSERT INTO game_session_game (session_id, exe, pid, created, started_at, ended_at)
        VALUES ($id, $exe, $pid, $created, $started, NULL)
        ON CONFLICT (session_id, pid, created) DO NOTHING;
        """, ("$id", sessionId), ("$exe", game.Exe), ("$pid", game.Pid), ("$created", SqliteJournalStore.Format(game.Created)),
        ("$started", SqliteJournalStore.Format(game.StartedAt)));

    public void EndGame(string sessionId, uint pid, DateTimeOffset created, DateTimeOffset at) => Execute("""
        UPDATE game_session_game SET ended_at = $at
        WHERE session_id = $id AND pid = $pid AND created = $created AND ended_at IS NULL;
        """, ("$id", sessionId), ("$pid", pid), ("$created", SqliteJournalStore.Format(created)), ("$at", SqliteJournalStore.Format(at)));

    public void Close(string sessionId, SessionEndReason reason, DateTimeOffset at) => Execute("""
        UPDATE game_session SET ended_at = $at, end_reason = $reason WHERE id = $id AND ended_at IS NULL;
        UPDATE game_session_game SET ended_at = $at WHERE session_id = $id AND ended_at IS NULL;
        """, ("$id", sessionId), ("$at", SqliteJournalStore.Format(at)), ("$reason", JsonNamingPolicy.CamelCase.ConvertName(reason.ToString())));

    public void MarkInterrupted(string sessionId) =>
        Execute("UPDATE game_session SET interrupted = 'shutdown' WHERE id = $id;", ("$id", sessionId));

    public void SetTray(string sessionId, JsonNode tray) =>
        Execute("UPDATE game_session SET tray = $tray WHERE id = $id;", ("$id", sessionId), ("$tray", tray.ToJsonString()));

    public IReadOnlyList<SessionRow> OpenSessions() => Read("WHERE ended_at IS NULL", []);

    public SessionRow? Load(string sessionId) => Read("WHERE id = $id", [("$id", sessionId)]).FirstOrDefault();

    /// <summary>The actions the lease leaves free, and those it defers: one of their keys is in its resources.</summary>
    private static (IReadOnlySet<string> Claimed, IReadOnlySet<string> Deferred) Split(
        IReadOnlyDictionary<string, IReadOnlySet<string>> actionKeys, LeaseInfo? lease)
    {
        var claimed = new HashSet<string>(StringComparer.Ordinal);
        var deferred = new HashSet<string>(StringComparer.Ordinal);
        foreach (var (action, keys) in actionKeys)
            (lease is not null && lease.Resources.Overlaps(keys) ? deferred : claimed).Add(action);
        return (claimed, deferred);
    }

    private IReadOnlyList<SessionRow> Read(string where, (string Name, object Value)[] parameters)
    {
        using var connection = database.Open();
        var rows = new List<SessionRow>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = $"""
                SELECT id, started_at, boot_time, console, claims, ended_at, end_reason, interrupted, tray
                FROM game_session {where} ORDER BY started_at, id;
                """;
            foreach (var (name, value) in parameters)
                command.Parameters.AddWithValue(name, value);
            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                rows.Add(new SessionRow(reader.GetString(0), SqliteJournalStore.Parse(reader.GetString(1)),
                    SqliteJournalStore.Parse(reader.GetString(2)), (uint)reader.GetInt64(3))
                {
                    Claims = (JsonSerializer.Deserialize<string[]>(reader.GetString(4)) ?? []).ToHashSet(StringComparer.Ordinal),
                    EndedAt = reader.IsDBNull(5) ? null : SqliteJournalStore.Parse(reader.GetString(5)),
                    EndReason = reader.IsDBNull(6) ? null : Enum.Parse<SessionEndReason>(reader.GetString(6), ignoreCase: true),
                    InterruptedByShutdown = !reader.IsDBNull(7),
                    Tray = reader.IsDBNull(8) ? null : JsonNode.Parse(reader.GetString(8)),
                });
            }
        }
        return [.. rows.Select(row => row with { Games = Games(connection, row.Id) })];
    }

    private static IReadOnlyList<SessionGame> Games(SqliteConnection connection, string sessionId)
    {
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT exe, pid, created, started_at, ended_at FROM game_session_game
            WHERE session_id = $id ORDER BY started_at, pid;
            """;
        command.Parameters.AddWithValue("$id", sessionId);
        using var reader = command.ExecuteReader();
        var games = new List<SessionGame>();
        while (reader.Read())
        {
            games.Add(new SessionGame(reader.GetString(0), (uint)reader.GetInt64(1), SqliteJournalStore.Parse(reader.GetString(2)),
                SqliteJournalStore.Parse(reader.GetString(3)), reader.IsDBNull(4) ? null : SqliteJournalStore.Parse(reader.GetString(4))));
        }
        return games;
    }

    private static string Json(IEnumerable<string> keys) => JsonSerializer.Serialize(keys.Distinct(StringComparer.Ordinal).Order(StringComparer.Ordinal).ToArray());

    private void Execute(string sql, params (string Name, object Value)[] parameters)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        foreach (var (name, value) in parameters)
            command.Parameters.AddWithValue(name, value);
        command.ExecuteNonQuery();
    }
}
