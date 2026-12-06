using System.Text.Json.Nodes;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ChangeLeaseTests : IDisposable
{
    private readonly TempDatabase _db = new();
    private readonly FakeClock _clock = new();

    public void Dispose() => _db.Dispose();

    private ChangeLease Lease() => new(_db.Database, _clock);

    private static LeaseRequest Request(LeasePurpose purpose, params string[] resources) => new("test", purpose, resources);

    [Fact]
    public void A_second_holder_is_told_who_holds_it()
    {
        using var first = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Apply))).Owner;

        var second = Assert.IsType<LeaseResult.Busy>(Lease().TryAcquire(Request(LeasePurpose.Drift)));

        Assert.Equal((first.Holder, LeasePurpose.Apply), (second.Holder, second.Purpose));
        Assert.StartsWith("test#", first.Holder);
    }

    [Fact]
    public void A_released_lease_is_taken_again_but_an_expired_live_owner_still_excludes_writers()
    {
        var lease = Lease();
        using var first = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(Request(LeasePurpose.Apply))).Owner;
        first.Dispose();
        using var second = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(Request(LeasePurpose.Revert))).Owner;

        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));

        Assert.Equal(second.Holder, lease.Current()?.Holder);
        Assert.IsType<LeaseResult.Busy>(lease.TryAcquire(Request(LeasePurpose.Drift)));
        Assert.True(second.Renew());
        Assert.False(first.Renew());
    }

    [Fact]
    public void Renewing_keeps_it_past_the_first_expiry()
    {
        var lease = Lease();
        using var held = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(Request(LeasePurpose.Apply, "service|TAILSCALE"))).Owner;
        _clock.Advance(TimeSpan.FromSeconds(90));

        Assert.True(held.Renew());
        _clock.Advance(TimeSpan.FromSeconds(90));

        var current = Assert.IsType<LeaseInfo>(lease.Current());
        Assert.Equal((held.Holder, LeasePurpose.Apply, Environment.ProcessId), (current.Holder, current.Purpose, current.Pid));
        Assert.Equal(["service|TAILSCALE"], current.Resources);
    }

    [Theory]
    [InlineData(LeasePurpose.RevertAll)]
    [InlineData(LeasePurpose.Drift)]
    [InlineData(LeasePurpose.Probe)]
    public void Undo_everything_DriftGuard_and_the_pause_test_wait_for_an_open_session(LeasePurpose purpose)
    {
        TestSessions.Open(_db.Database, "s1", "service|TAILSCALE");

        Assert.IsType<LeaseResult.SessionOpen>(Lease().TryAcquire(Request(purpose)));

        TestSessions.End(_db.Database, "s1");
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(purpose))).Owner;
    }

    [Fact]
    public void A_change_to_what_a_session_holds_conflicts_and_another_goes_ahead()
    {
        TestSessions.Open(_db.Database, "s1", "service|TAILSCALE", "service|PARSEC");

        var conflict = Assert.IsType<LeaseResult.Conflict>(Lease().TryAcquire(Request(LeasePurpose.Apply, "service|PARSEC", "service|SYSMAIN")));

        Assert.Equal(["service|PARSEC"], conflict.Keys);
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Revert, "service|SYSMAIN"))).Owner;
    }

    [Fact]
    public void Two_racing_holders_on_two_connections_get_one_lease()
    {
        // Each TryAcquire opens its own pooled connection, as two processes would.
        using var start = new Barrier(2);
        var results = new LeaseResult[2];
        var threads = Enumerable.Range(0, 2).Select(i => new Thread(() =>
        {
            start.SignalAndWait();
            results[i] = new ChangeLease(new ZeroframeDatabase(_db.FilePath, secure: false), _clock).TryAcquire(Request(LeasePurpose.Apply));
        })).ToList();
        threads.ForEach(t => t.Start());
        threads.ForEach(t => t.Join());

        using var owner = Assert.Single(results.OfType<LeaseResult.Acquired>()).Owner;
        Assert.Single(results.OfType<LeaseResult.Busy>());
    }

    [Fact]
    public void The_lease_table_holds_one_row_of_a_known_purpose()
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "INSERT INTO change_lease VALUES (1, 'h', 'nap', 1, '[]', '2026-01-01');";

        Assert.Throws<SqliteException>(() => command.ExecuteNonQuery());
        command.CommandText = "INSERT INTO change_lease VALUES (2, 'h', 'apply', 1, '[]', '2026-01-01');";
        Assert.Throws<SqliteException>(() => command.ExecuteNonQuery());
    }
}

public sealed class SqliteSessionStoreTests : IDisposable
{
    private readonly TempDatabase _db = new();
    private readonly FakeClock _clock = new();

    public void Dispose() => _db.Dispose();

    private SqliteSessionStore Store() => new(_db.Database, _clock);

    private SessionRow Row(string id = "s1") => new(id, _clock.GetUtcNow(), _clock.GetUtcNow().AddHours(-2), 1);

    private static Dictionary<string, IReadOnlySet<string>> Actions() => new()
    {
        ["parsec-service"] = new HashSet<string> { "service|PARSEC" },
        ["tailscale"] = new HashSet<string> { "service|TAILSCALE" },
        ["monitor"] = new HashSet<string>(),
    };

    private static Dictionary<string, IReadOnlySet<string>> Only(string action) => new() { [action] = Actions()[action] };

    [Fact]
    public void A_session_without_a_lease_claims_every_action()
    {
        var opening = Store().Open(Row(), Actions());

        Assert.True(opening.Opened);
        Assert.Empty(opening.Deferred);
        var row = Assert.Single(Store().OpenSessions());
        Assert.Equal(["service|PARSEC", "service|TAILSCALE"], row.Claims.Order(StringComparer.Ordinal));
        Assert.Equal(["service|PARSEC", "service|TAILSCALE"], new SqliteJournalStore(_db.Database).SessionClaims().Order(StringComparer.Ordinal));
    }

    [Fact]
    public void A_live_apply_lease_defers_only_the_actions_it_overlaps()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(new ChangeLease(_db.Database, _clock).TryAcquire(new("app", LeasePurpose.Apply, ["service|PARSEC"]))).Owner;

        var opening = Store().Open(Row(), Actions());

        Assert.True(opening.Opened);
        Assert.Equal(["parsec-service"], opening.Deferred);
        Assert.Equal(["service|TAILSCALE"], Store().Load("s1")!.Claims);

        // Still held: nothing more is claimed. Released: the deferred action is.
        Assert.Empty(Store().Claim("s1", Only("parsec-service")));
        owner.Dispose();
        Assert.Equal(["parsec-service"], Store().Claim("s1", Only("parsec-service")));
        Assert.Equal(["service|PARSEC", "service|TAILSCALE"], Store().Load("s1")!.Claims.Order(StringComparer.Ordinal));
    }

    [Fact]
    public void Undo_everything_defers_the_whole_session()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(new ChangeLease(_db.Database, _clock).TryAcquire(new("app", LeasePurpose.RevertAll, []))).Owner;

        var opening = Store().Open(Row(), Actions());

        Assert.False(opening.Opened);
        Assert.Equal(["monitor", "parsec-service", "tailscale"], opening.Deferred.Order(StringComparer.Ordinal));
        Assert.Empty(Store().OpenSessions());
    }

    [Fact]
    public void A_drift_lease_defers_nothing()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(new ChangeLease(_db.Database, _clock).TryAcquire(new("service", LeasePurpose.Drift, []))).Owner;

        Assert.Empty(Store().Open(Row(), Actions()).Deferred);
    }

    [Fact]
    public void Games_end_and_a_closed_session_holds_nothing()
    {
        var store = Store();
        store.Open(Row(), Actions());
        var created = _clock.GetUtcNow();
        store.AddGame("s1", new SessionGame("VALORANT-Win64-Shipping.exe", 4242, created, created));
        store.AddGame("s1", new SessionGame("League of Legends.exe", 77, created, created.AddMinutes(1)));
        store.EndGame("s1", 4242, created, created.AddMinutes(30));
        store.SetTray("s1", new JsonObject { ["monitor"] = "applied" });
        store.MarkInterrupted("s1");

        var open = Assert.Single(store.OpenSessions());
        Assert.Equal([(4242u, true), (77u, false)], open.Games.Select(g => (g.Pid, g.EndedAt is not null)));
        Assert.Equal("applied", open.Tray?["monitor"]?.GetValue<string>());
        Assert.True(open.InterruptedByShutdown);

        store.Close("s1", SessionEndReason.GameExited, created.AddHours(1));

        Assert.Empty(store.OpenSessions());
        var closed = store.Load("s1")!;
        Assert.Equal((SessionEndReason.GameExited, created.AddHours(1)), (closed.EndReason, closed.EndedAt));
        Assert.All(closed.Games, g => Assert.NotNull(g.EndedAt));
        Assert.Empty(new SqliteJournalStore(_db.Database).SessionClaims());
        Assert.Throws<InvalidOperationException>(() => store.Claim("s1", Actions()));
    }
}
