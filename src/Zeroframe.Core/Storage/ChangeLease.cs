using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.Data.Sqlite;

namespace Zeroframe.Core.Storage;

/// <summary>Why a lease is held, which decides what an open game session refuses.</summary>
public enum LeasePurpose { Apply, Revert, RevertAll, Drift, Probe }

/// <param name="Holder">Who asks, e.g. "app", "cli" or "service"; the lease adds a token of its own to tell two runs apart.</param>
/// <param name="Resources">The keys the holder changes (<see cref="Sessions.SessionResources"/>): a game session starting while the
/// lease is held leaves its actions on these keys for later.</param>
public sealed record LeaseRequest(string Holder, LeasePurpose Purpose, IReadOnlyCollection<string> Resources);

public abstract record LeaseResult
{
    /// <summary>The acquisition owns its exclusive file handle until disposed.</summary>
    public sealed record Acquired(ChangeLeaseOwner Owner) : LeaseResult;

    /// <summary>Another run holds the lease, or its process died and its metadata has not yet expired.</summary>
    public sealed record Busy(string Holder, LeasePurpose Purpose) : LeaseResult;

    /// <summary>A game session is open, and the purpose waits for it to end (undo everything, DriftGuard, the pause test).</summary>
    public sealed record SessionOpen : LeaseResult;

    /// <summary>An open game session holds these of the resources asked for: the change waits until the game closes.</summary>
    public sealed record Conflict(IReadOnlySet<string> Keys) : LeaseResult;
}

/// <summary>A live lease.</summary>
public sealed record LeaseInfo(string Holder, LeasePurpose Purpose, int Pid, IReadOnlySet<string> Resources, DateTimeOffset ExpiresAt);

/// <summary>
/// The one lease every journal-changing run takes. Acquisition and session claims serialize through BEGIN IMMEDIATE.
/// Its exclusive sidecar handle survives sleep and delayed timer delivery; a crashed process releases the handle but
/// leaves its row to expire after <see cref="Expiry"/>. Only the acquired owner can renew or release its row.
/// </summary>
public sealed class ChangeLease(ZeroframeDatabase database, TimeProvider? time = null)
{
    public static readonly TimeSpan Expiry = TimeSpan.FromMinutes(2);
    public static readonly TimeSpan RenewEvery = TimeSpan.FromSeconds(30);

    private readonly TimeProvider _time = time ?? TimeProvider.System;

    public LeaseResult TryAcquire(LeaseRequest request)
    {
        using var connection = database.Open();
        using var transaction = connection.BeginTransaction(deferred: false);
        LeaseOwnerFile? file = LeaseOwnerFile.TryAcquire(database, out var identity);
        try
        {
            var now = _time.GetUtcNow();
            var held = Read(connection, transaction, out var heldResources);
            if (file is null)
            {
                held = ValidateHeld(held, heldResources, identity);
                return new LeaseResult.Busy(held.Holder, held.Purpose);
            }
            if (held is not null && held.ExpiresAt > now)
                return new LeaseResult.Busy(held.Holder, held.Purpose);

            var (open, claims) = OpenSessions(connection, transaction);
            if (open && request.Purpose is LeasePurpose.RevertAll or LeasePurpose.Drift or LeasePurpose.Probe)
                return new LeaseResult.SessionOpen();
            var conflict = request.Resources.Where(claims.Contains).ToHashSet(StringComparer.Ordinal);
            if (conflict.Count > 0)
                return new LeaseResult.Conflict(conflict);

            file = file.PrepareAcquisition(database, out identity);
            var holder = $"{request.Holder}#{Guid.NewGuid():N}";
            var resources = JsonSerializer.Serialize(request.Resources.Distinct(StringComparer.Ordinal).Order(StringComparer.Ordinal).ToArray());
            var purpose = Name(request.Purpose);
            holder += "#" + Fingerprint(holder, purpose, Environment.ProcessId, resources, identity);
            using (var command = connection.CreateCommand())
            {
                command.Transaction = transaction;
                command.CommandText = """
                    INSERT INTO change_lease (id, holder, purpose, pid, resources, expires_at)
                    VALUES (1, $holder, $purpose, $pid, $resources, $expires)
                    ON CONFLICT (id) DO UPDATE SET holder = excluded.holder, purpose = excluded.purpose, pid = excluded.pid,
                      resources = excluded.resources, expires_at = excluded.expires_at;
                    """;
                command.Parameters.AddWithValue("$holder", holder);
                command.Parameters.AddWithValue("$purpose", purpose);
                command.Parameters.AddWithValue("$pid", Environment.ProcessId);
                command.Parameters.AddWithValue("$resources", resources);
                command.Parameters.AddWithValue("$expires", SqliteJournalStore.Format(now + Expiry));
                command.ExecuteNonQuery();
            }
            var owner = new ChangeLeaseOwner(database, _time, file, holder, purpose, resources);
            transaction.Commit();
            file = null; // Only a committed acquisition transfers the handle to the caller.
            return new LeaseResult.Acquired(owner);
        }
        finally
        {
            file?.Dispose();
        }
    }

    /// <summary>The lease while held, including an expired row whose process still owns its handle.</summary>
    public LeaseInfo? Current()
    {
        using var connection = database.Open();
        using var transaction = connection.BeginTransaction(deferred: false);
        return Live(database, connection, transaction, _time.GetUtcNow());
    }

    internal static LeaseInfo? Live(ZeroframeDatabase database, SqliteConnection connection, SqliteTransaction transaction, DateTimeOffset now)
    {
        using var available = LeaseOwnerFile.TryAcquire(database, out var identity);
        var row = Read(connection, transaction, out var resources);
        if (available is null)
            return ValidateHeld(row, resources, identity);
        return row is not null && row.ExpiresAt > now ? row : null;
    }

    private const string MissingMetadataMessage =
        "The change ownership file is held without valid lease metadata; refusing changes. Close the other Zeroframe run and try again.";

    private static IOException MissingMetadata() => new(MissingMetadataMessage);

    /// <summary>
    /// <see cref="MissingMetadata"/> for a lock file another handle holds: it carries the sharing violation opening the file
    /// met, which tells a holder that may let go from metadata that is invalid whoever holds the file.
    /// </summary>
    private static IOException HeldWithoutMetadata() =>
        new(MissingMetadataMessage, unchecked((int)(0x80070000u | Platform.Windows.NativeMethods.ErrorSharingViolation)));

    private static LeaseInfo? Read(SqliteConnection connection, SqliteTransaction transaction, out string resources)
    {
        resources = "";
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = "SELECT holder, purpose, pid, resources, expires_at FROM change_lease WHERE id = 1;";
        using var reader = command.ExecuteReader();
        if (!reader.Read())
            return null;
        var holder = reader.GetString(0);
        var name = reader.GetString(1);
        var pid = reader.GetInt32(2);
        resources = reader.GetString(3);
        var keys = JsonSerializer.Deserialize<string[]>(resources);
        if (string.IsNullOrWhiteSpace(holder) || pid <= 0
            || !Enum.TryParse<LeasePurpose>(name, ignoreCase: true, out var purpose) || !Enum.IsDefined(purpose)
            || keys is null || keys.Any(string.IsNullOrWhiteSpace))
            throw MissingMetadata();
        return new LeaseInfo(holder, purpose, pid, keys.ToHashSet(StringComparer.Ordinal), SqliteJournalStore.Parse(reader.GetString(4)));
    }

    /// <summary>Whether a game session is open, and the keys the open ones claim.</summary>
    internal static (bool Open, IReadOnlySet<string> Claims) OpenSessions(SqliteConnection connection, SqliteTransaction? transaction)
    {
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = "SELECT claims FROM game_session WHERE ended_at IS NULL;";
        using var reader = command.ExecuteReader();
        var open = false;
        var claims = new HashSet<string>(StringComparer.Ordinal);
        while (reader.Read())
        {
            open = true;
            claims.UnionWith(JsonSerializer.Deserialize<string[]>(reader.GetString(0)) ?? []);
        }
        return (open, claims);
    }

    private static string Name(LeasePurpose purpose) => JsonNamingPolicy.CamelCase.ConvertName(purpose.ToString());

    // FileShare.None prevents reading held file data. PrepareAcquisition gives every committed lifetime a fresh file
    // identity; bind immutable row fields to that identity in the opaque holder. Older valid rows and changed resources
    // must not let a session claim keys this lifetime owns. The handle alone provides exclusion; this checksum detects
    // inconsistent metadata inside the admin-only trust boundary, not malicious changes by administrators.
    private static LeaseInfo ValidateHeld(LeaseInfo? row, string resources, SecureFile.FileIdentity identity)
    {
        if (row is null)
            throw HeldWithoutMetadata();
        var separator = row.Holder.LastIndexOf('#');
        if (separator < 0 || !row.Holder.AsSpan(separator + 1).SequenceEqual(
            Fingerprint(row.Holder[..separator], Name(row.Purpose), row.Pid, resources, identity)))
            throw HeldWithoutMetadata();
        return row;
    }

    private static string Fingerprint(string holder, string purpose, int pid, string resources, SecureFile.FileIdentity identity)
    {
        var metadata = string.Create(CultureInfo.InvariantCulture,
            $"{identity.Volume}:{identity.High}:{identity.Low}|{holder}|{purpose}|{pid}|{resources}");
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(metadata)));
    }
}

/// <summary>A single committed acquisition. Its handle remains exclusive until disposal, regardless of its timestamp.</summary>
public sealed class ChangeLeaseOwner : IDisposable
{
    private readonly ZeroframeDatabase _database;
    private readonly TimeProvider _time;
    private readonly string _purpose;
    private readonly string _resources;
    private readonly Lock _gate = new();
    private LeaseOwnerFile? _file;

    internal ChangeLeaseOwner(ZeroframeDatabase database, TimeProvider time, LeaseOwnerFile file, string holder, string purpose, string resources)
    {
        _database = database;
        _time = time;
        _file = file;
        Holder = holder;
        _purpose = purpose;
        _resources = resources;
    }

    public string Holder { get; }

    /// <summary>Checks without writing that this owner's lease row still exists with unchanged metadata and its handle is held.</summary>
    public bool VerifyOwned()
    {
        lock (_gate)
        {
            if (_file is null)
                return false;
            using var connection = _database.Open();
            using var command = connection.CreateCommand();
            command.CommandText = """
                SELECT 1 FROM change_lease
                WHERE id = 1 AND holder = $holder AND purpose = $purpose AND pid = $pid AND resources = $resources;
                """;
            command.Parameters.AddWithValue("$holder", Holder);
            command.Parameters.AddWithValue("$purpose", _purpose);
            command.Parameters.AddWithValue("$pid", Environment.ProcessId);
            command.Parameters.AddWithValue("$resources", _resources);
            return command.ExecuteScalar() is not null;
        }
    }

    /// <summary>Refreshes this owner's row, even after sleep; false if its metadata was removed or changed, or it was disposed.</summary>
    public bool Renew()
    {
        lock (_gate)
        {
            if (_file is null)
                return false;
            using var connection = _database.Open();
            using var command = connection.CreateCommand();
            command.CommandText = """
                UPDATE change_lease SET expires_at = $expires
                WHERE holder = $holder AND purpose = $purpose AND pid = $pid AND resources = $resources;
                """;
            command.Parameters.AddWithValue("$expires", SqliteJournalStore.Format(_time.GetUtcNow() + ChangeLease.Expiry));
            command.Parameters.AddWithValue("$holder", Holder);
            command.Parameters.AddWithValue("$purpose", _purpose);
            command.Parameters.AddWithValue("$pid", Environment.ProcessId);
            command.Parameters.AddWithValue("$resources", _resources);
            return command.ExecuteNonQuery() == 1;
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            if (_file is not { } file)
                return;
            _file = null;
            try
            {
                using var connection = _database.Open();
                using var command = connection.CreateCommand();
                command.CommandText = "DELETE FROM change_lease WHERE holder = $holder;";
                command.Parameters.AddWithValue("$holder", Holder);
                command.ExecuteNonQuery();
            }
            finally
            {
                // A database failure must not leak the process-held lock. A surviving row expires normally.
                file.Dispose();
            }
        }
    }
}
