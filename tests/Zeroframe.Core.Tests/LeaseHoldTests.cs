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

    [Fact]
    public void What_a_game_session_holds_is_left_out_of_the_lease_and_named()
    {
        TestSessions.Open(_db.Database, "s1", "PowerActiveOp");

        using (var hold = LeaseHold.Apply(_db.Database, "app", Tweaks("power.plan", "power.plan-always"), _clock))
        {
            var lease = Assert.IsType<LeaseInfo>(Lease().Current());
            Assert.Equal(hold.Holder, lease.Holder);
            Assert.DoesNotContain("PowerActiveOp", lease.Resources);
            Assert.Contains("powerPlan|56728049-b47c-47c3-9afb-a2fcb3bffa3a", lease.Resources);
            // Held for the whole run, even once the game closes: the lease never covered it.
            TestSessions.End(_db.Database, "s1");
            Assert.Equal(["PowerActiveOp"], hold.Journal(new SqliteJournalStore(_db.Database)).SessionClaims());
            Assert.Equal("Close the game first: a game session is using this (Zeroframe power plan).",
                hold.Explain("power.plan-always", TweakEngine.SessionHolds));
            Assert.Equal("Already in place.", hold.Explain("power.plan-always", "Already in place."));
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
            Seq = 0, TweakId = "power.plan-always", OpIndex = 0, Description = "Active power plan: 56728049-b47c-47c3-9afb-a2fcb3bffa3a",
            Operation = Catalog.Find("power.plan-always")!.Operations[0], At = _clock.GetUtcNow(), Status = EntryStatus.Applied,
        };
        TestSessions.Open(_db.Database, "s1", "PowerActiveOp");

        using var hold = LeaseHold.Revert(_db.Database, "cli", [entry], _clock);

        Assert.Equal($"{entry.Description}: Close the game first: a game session is using this (Zeroframe power plan).",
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
        using var waiting = LeaseHold.Apply(_db.Database, "app", Tweaks("drivers.amd-psp", "power.plan"), _clock);

        Assert.Equal(["driverUpdate|AMD-PSP"], waiting.Journal(new SqliteJournalStore(_db.Database)).SessionClaims());
        Assert.Equal(LeaseHold.InstallsWait, waiting.Explain("drivers.amd-psp", TweakEngine.SessionHolds));
    }
}
