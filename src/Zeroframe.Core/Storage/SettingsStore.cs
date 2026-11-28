using System.Text.Json;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Storage;

/// <summary>Small JSON values keyed by name, such as the saved tweak selection.</summary>
public sealed class SettingsStore(ZeroframeDatabase database)
{
    public const string SelectionKey = "selection";

    /// <summary>Checklist item ids the user marked done, as a string array.</summary>
    public const string ChecklistKey = "checklist";

    /// <summary>What game sessions do (<see cref="Sessions.SessionSettings"/>); written by the elevated App or CLI only.</summary>
    public const string SessionsKey = "sessions";

    /// <summary>
    /// The Windows Update pause test's last outcome (<see cref="Sessions.UpdatePauseTest"/>), apart from
    /// <see cref="SessionsKey"/> so the test and the settings never overwrite each other.
    /// </summary>
    public const string UpdatePauseTestKey = "sessionTest.updatePause";

    public T? Get<T>(string key)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT value FROM setting WHERE key = $key;";
        command.Parameters.AddWithValue("$key", key);
        return command.ExecuteScalar() is string json ? JsonSerializer.Deserialize<T>(json, ZeroframeJson.Options) : default;
    }

    public void Set<T>(string key, T value)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            INSERT INTO setting (key, value) VALUES ($key, $value)
            ON CONFLICT (key) DO UPDATE SET value = excluded.value;
            """;
        command.Parameters.AddWithValue("$key", key);
        command.Parameters.AddWithValue("$value", JsonSerializer.Serialize(value, ZeroframeJson.Options));
        command.ExecuteNonQuery();
    }

    public void Remove(string key)
    {
        using var connection = database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "DELETE FROM setting WHERE key = $key;";
        command.Parameters.AddWithValue("$key", key);
        command.ExecuteNonQuery();
    }
}
