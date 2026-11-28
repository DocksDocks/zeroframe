using System.Text.Json;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>Game session rows written straight into the database, as Zeroframe's service writes them.</summary>
internal static class TestSessions
{
    /// <summary>An open session that holds <paramref name="claims"/> (resource keys).</summary>
    public static void Open(ZeroframeDatabase database, string id, params string[] claims) => Execute(database, """
        INSERT INTO game_session (id, started_at, boot_time, console, claims)
        VALUES ($id, '2026-10-30T18:00:00.0000000+00:00', '2026-10-30T08:00:00.0000000+00:00', 1, $claims);
        """, ("$id", id), ("$claims", JsonSerializer.Serialize(claims)));

    public static void End(ZeroframeDatabase database, string id) => Execute(database,
        "UPDATE game_session SET ended_at = '2026-10-30T19:00:00.0000000+00:00', end_reason = 'gameExited' WHERE id = $id;", ("$id", id));

    private static void Execute(ZeroframeDatabase database, string sql, params (string Name, string Value)[] parameters)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        foreach (var (name, value) in parameters)
            command.Parameters.AddWithValue(name, value);
        command.ExecuteNonQuery();
    }
}
