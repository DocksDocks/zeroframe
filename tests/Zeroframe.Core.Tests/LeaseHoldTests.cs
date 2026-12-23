using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class LeaseHoldTests : IDisposable
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private readonly TempDatabase _db = new();
    private readonly FakeClock _clock = new();

    public void Dispose() => _db.Dispose();

    private ChangeLease Lease() => new(_db.Database, _clock);

    private static IReadOnlyList<Model.Tweak> Tweaks(params string[] ids) => [.. ids.Select(id => Catalog.Find(id)!)];

    /// <summary>A change to the service the Tailscale session action stops, so the session and the change share its key.</summary>
    private static readonly Model.ServiceOp TailscaleDisabled = new() { Name = "Tailscale", Start = Model.ServiceStart.Disabled, Stop = true };

    private static readonly Model.Tweak TailscaleOff = Catalog.Find("services.maps-broker")! with
    {
        Id = "t.tailscale-off", Title = "Tailscale off for good", DependsOn = [], Operations = [TailscaleDisabled],
    };

    /// <summary>The key a game session claims when its Tailscale action stops the service.</summary>
    private static string TailscaleKey => SessionResources.Keys(SessionCatalog.Default.Action(SessionCatalog.Tailscale)!.Ops).Single();

    [Fact]
    public void What_a_game_session_holds_is_left_out_of_the_lease_and_named()
    {
        TestSessions.Open(_db.Database, "s1", TailscaleKey);
        var telemetry = Catalog.Find("telemetry.diagnostic-data")!;

        using (var hold = LeaseHold.Apply(_db.Database, "app", [telemetry, TailscaleOff], _clock))
        {
            var lease = Assert.IsType<LeaseInfo>(Lease().Current());
            Assert.Equal(hold.Holder, lease.Holder);
            Assert.DoesNotContain(TailscaleKey, lease.Resources);
            Assert.Superset(SessionResources.Keys(telemetry.Operations).ToHashSet(), lease.Resources.ToHashSet());
            // Held for the whole run, even once the game closes: the lease never covered it.
            TestSessions.End(_db.Database, "s1");
            Assert.Equal([TailscaleKey], hold.Journal(new SqliteJournalStore(_db.Database)).SessionClaims());
            Assert.Equal("Close the game first: a game session is using this (Tailscale off).",
                hold.Explain(TailscaleOff.Id, TweakEngine.SessionHolds));
            Assert.Equal("Already in place.", hold.Explain(TailscaleOff.Id, "Already in place."));
            Assert.Equal(TweakEngine.SessionHolds, hold.Explain(telemetry.Id, TweakEngine.SessionHolds));
        }

        Assert.Null(Lease().Current());
    }

    [Fact]
    public void Its_timer_renews_the_lease_through_a_long_run()
    {
        using var hold = LeaseHold.Apply(_db.Database, "cli", [], _clock);

        // Past the first expiry, and the second.
        _clock.Advance(ChangeLease.Expiry + ChangeLease.Expiry);

        Assert.Equal(hold.Holder, Lease().Current()?.Holder);
        Assert.Equal(_clock.GetUtcNow() + ChangeLease.Expiry, Lease().Current()?.ExpiresAt);
    }

    [Fact]
    public void Sleep_without_timer_delivery_retains_the_same_exclusive_owner()
    {
        using var hold = LeaseHold.Apply(_db.Database, "cli", [], _clock);
        var first = hold.Holder;
        var expiry = Lease().Current()!.ExpiresAt;
        _clock.Now += ChangeLease.Expiry + TimeSpan.FromDays(1);

        Assert.Equal(expiry, Lease().Current()?.ExpiresAt);
        Assert.Throws<ChangeRefusedException>(() => LeaseHold.RevertAll(_db.Database, "other", _clock));
        hold.Renew();

        Assert.Equal(first, hold.Holder);
        Assert.Equal(_clock.GetUtcNow() + ChangeLease.Expiry, Lease().Current()?.ExpiresAt);
    }

    [Fact]
    public void Lost_metadata_refuses_further_work_without_reacquiring_or_releasing_the_lock()
    {
        using var hold = LeaseHold.Apply(_db.Database, "cli", [], _clock);
        var journal = hold.Journal(new SqliteJournalStore(_db.Database));
        var first = hold.Holder;
        using (var connection = _db.Database.Open())
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "DELETE FROM change_lease;";
            command.ExecuteNonQuery();
        }

        _clock.Advance(ChangeLease.RenewEvery);

        Assert.Equal(first, hold.Holder);
        Assert.Throws<IOException>(() => journal.SessionClaims());
        Assert.Throws<IOException>(() => hold.Journal(new SqliteJournalStore(_db.Database)));
        Assert.Throws<IOException>(() => Lease().TryAcquire(new("service", LeasePurpose.Drift, [])));
        hold.Dispose();
        using var next = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(new("service", LeasePurpose.Drift, []))).Owner;
        Assert.NotEqual(first, next.Holder);
    }

    [Fact]
    public void An_undo_a_game_session_holds_names_the_action_holding_it()
    {
        var entry = new JournalEntry
        {
            Seq = 0, TweakId = TailscaleOff.Id, OpIndex = 0, Description = "Service Tailscale: start Disabled, stop now",
            Operation = TailscaleDisabled, At = _clock.GetUtcNow(), Status = EntryStatus.Applied,
        };
        TestSessions.Open(_db.Database, "s1", TailscaleKey);

        using var hold = LeaseHold.Revert(_db.Database, "cli", [entry], _clock);

        Assert.Equal($"{entry.Description}: Close the game first: a game session is using this (Tailscale off).",
            hold.ExplainUndo($"{entry.Description}: {TweakEngine.SessionHolds}"));
        Assert.Equal("Something else: failed.", hold.ExplainUndo("Something else: failed."));
    }

    [Fact]
    public void A_refusal_says_what_the_run_waits_for()
    {
        using var held = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(new("service", LeasePurpose.Drift, []))).Owner;

        var busy = Assert.Throws<ChangeRefusedException>(() => LeaseHold.Revert(_db.Database, "cli", [], _clock));
        Assert.Equal((LeaseHold.Busy, false), (busy.Message, busy.SessionOpen));

        held.Dispose();
        TestSessions.Open(_db.Database, "s1");
        var waits = Assert.Throws<ChangeRefusedException>(() => LeaseHold.RevertAll(_db.Database, "cli", _clock));
        Assert.Equal((LeaseHold.UndoEverythingWaits, true), (waits.Message, waits.SessionOpen));
        // An undo of one batch only waits for what the session holds.
        LeaseHold.Revert(_db.Database, "cli", [], _clock).Dispose();
    }

    [Fact]
    public void Installs_wait_for_an_open_game_session()
    {
        var pauseKeys = SessionResources.Keys(SessionCatalog.Default.Action(SessionCatalog.UpdatePause)!.Ops);
        using (var hold = LeaseHold.Apply(_db.Database, "app", Tweaks("drivers.amd-psp"), _clock))
        {
            // A session starting meanwhile leaves its Windows Update pause for later.
            Assert.Superset(pauseKeys.ToHashSet(), Lease().Current()!.Resources.ToHashSet());
            Assert.Equal(TweakEngine.SessionHolds, hold.Explain("drivers.amd-psp", TweakEngine.SessionHolds));
            Assert.Empty(hold.Journal(new SqliteJournalStore(_db.Database)).SessionClaims());
        }

        TestSessions.Open(_db.Database, "s1");
        using var waiting = LeaseHold.Apply(_db.Database, "app", Tweaks("drivers.amd-psp", "telemetry.diagnostic-data"), _clock);

        Assert.Equal(["driverUpdate|AMD-PSP"], waiting.Journal(new SqliteJournalStore(_db.Database)).SessionClaims());
        Assert.Equal(LeaseHold.InstallsWait, waiting.Explain("drivers.amd-psp", TweakEngine.SessionHolds));
    }

    [Fact]
    public void Deleted_lease_row_fails_save_entry_immediately_without_waiting_for_renewal()
    {
        var store = new SqliteJournalStore(_db.Database);
        using var hold = LeaseHold.Apply(_db.Database, "cli", [], _clock);
        var journal = hold.Journal(store);
        var at = _clock.GetUtcNow();
        journal.CreateBatch(new JournalBatch { Id = "b1", CreatedAt = at, Machine = "PC", User = "me" });

        using (var connection = _db.Database.Open())
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "DELETE FROM change_lease;";
            command.ExecuteNonQuery();
        }

        var entry = new JournalEntry
        {
            Seq = 0, TweakId = TailscaleOff.Id, OpIndex = 0, Description = "d",
            Operation = TailscaleDisabled, At = at, Status = EntryStatus.Pending,
        };
        Assert.Throws<IOException>(() => journal.SaveEntry("b1", entry));
        Assert.Empty(store.Load("b1")!.Entries);
    }
}
