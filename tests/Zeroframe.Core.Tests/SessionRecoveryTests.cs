using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>Shared harness and killed-pause-test helpers for session recovery tests.</summary>
public abstract class SessionRecoveryTestBase : IDisposable
{
    internal readonly SessionHarness _h = new();

    public void Dispose() => _h.Dispose();

    protected bool Paused() => _h.Fake.Registry.Get(Model.RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue) is not null;

    /// <summary>The change lease's lock file, which a crashed child leaves behind.</summary>
    protected string OwnerFile => _h.Db.FilePath + LeaseOwnerFile.Suffix;

    /// <summary>The lock file, held as a scanner holds it: once another program holding it lets go.</summary>
    protected FileStream HoldOwnerFile() => Eventually.WhileHeld(() => new FileStream(OwnerFile, FileMode.Open, FileAccess.Read, FileShare.None));

    /// <summary>The pause test's batch on, under its lease, as a test that was killed (its process gone, the lease left to expire).</summary>
    /// <returns>When the killed test's lease expires.</returns>
    internal async Task<DateTimeOffset> KilledPauseTest(LeaseProcessFixture process)
    {
        _h.Engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false });
        Assert.True(Paused());
        var expiry = _h.Lease.Current()!.ExpiresAt;
        await process.CrashAsync();
        return expiry;
    }

    /// <summary>What the coordinator logs when the killed test's lease refuses its idle poll.</summary>
    private static readonly string RefusedByTheKilledTest = $"another Zeroframe change ({LeasePurpose.Probe}) holds the change lease";

    /// <summary>The most idle polls another program's handle may refuse after the first it refused.</summary>
    protected const int MoreHeldPolls = 10;

    /// <summary>
    /// The pause after <paramref name="span"/> more of the service's ticks, the last of them its next idle poll, and when the
    /// polls another program's handle refused ran. Another program may hold the lock file the killed test left for a moment. A
    /// poll that logs the killed test's lease busy at or after <paramref name="expiry"/> was refused by such a holder, since
    /// nothing else keeps an expired lease busy: the same coordinator then ticks on to its next idle poll, one
    /// <see cref="SessionCoordinator.IdlePoll"/> later, for up to <see cref="MoreHeldPolls"/> more polls. Any other result
    /// stands.
    /// </summary>
    protected (bool Paused, IReadOnlyList<DateTimeOffset> Held) PausedAfter(TimeSpan span, DateTimeOffset expiry)
    {
        var second = TimeSpan.FromSeconds(1);
        var held = new List<DateTimeOffset>();
        var next = span;
        var last = Eventually.WhileHeld(() =>
        {
            _h.Wait(next - second);
            next = SessionCoordinator.IdlePoll;
            var logged = _h.Log.Count;
            _h.Wait(second);
            var polledAt = _h.Clock.GetUtcNow();
            var refused = polledAt >= expiry && _h.Log.Skip(logged).Any(line => line.Contains(RefusedByTheKilledTest, StringComparison.Ordinal));
            if (refused)
                held.Add(polledAt);
            return (Paused: Paused(), Held: refused);
        }, poll => poll.Held && held.Count <= MoreHeldPolls);
        return (last.Paused, held);
    }
}

/// <summary>Replay at the service's start, Windows shutting down, and waking from sleep, on fakes.</summary>
public sealed class SessionRecoveryTests : SessionRecoveryTestBase
{
    /// <summary>A session with VALORANT running, then the service gone without a word (a crash or a kill).</summary>
    private string Crashed()
    {
        _h.Start(SessionHarness.Valorant, 4242);
        Assert.False(_h.TailscaleRunning);
        return _h.Coordinator.Status!.Id;
    }

    [Fact]
    public void A_session_from_before_a_restart_of_windows_is_undone()
    {
        var pc = _h.Fake.Dump();
        var id = Crashed();
        _h.Session.Boot.LastBootUpTime = _h.Clock.GetUtcNow().AddMinutes(5);

        // The game's pid is listed, but Windows restarted since: the old session is over, whoever has that pid now.
        _h.Session.Processes.Running.Clear();
        _h.Session.Processes.Running.Add(new RunningProcess("notepad.exe", 4242));
        _h.NewCoordinator().Recover();

        Assert.Equal(pc, _h.Fake.Dump());
        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
        Assert.Contains("ended Replayed", _h.Tray.Messages);
        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
    }

    [Fact]
    public void A_game_running_after_a_restart_gets_a_session_of_its_own()
    {
        var id = Crashed();
        _h.Session.Boot.LastBootUpTime = _h.Clock.GetUtcNow().AddMinutes(5);

        _h.NewCoordinator().Recover();

        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
        Assert.NotEqual(id, Assert.Single(_h.Store.OpenSessions()).Id);
        Assert.False(_h.TailscaleRunning);
    }

    [Fact]
    public void A_session_whose_game_is_gone_is_undone()
    {
        var id = Crashed();
        _h.Session.Processes.Running.Clear();

        _h.NewCoordinator().Recover();

        Assert.True(_h.TailscaleRunning);
        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
    }

    [Fact]
    public void A_session_whose_game_still_runs_is_adopted_and_ends_with_it()
    {
        var id = Crashed();
        var batches = _h.SessionBatches().Count;

        _h.NewCoordinator().Recover();

        Assert.Equal(SessionPhase.Active, _h.Coordinator.Phase);
        Assert.Equal(id, _h.Coordinator.Status!.Id);
        Assert.False(_h.TailscaleRunning);
        // A second VALORANT process takes nothing again.
        _h.Start(SessionHarness.Valorant, 5151);
        Assert.Equal(batches, _h.SessionBatches().Count);

        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Stop(SessionHarness.Valorant, 5151);
        _h.Wait(SessionCoordinator.Grace);

        Assert.True(_h.TailscaleRunning);
        Assert.Equal(SessionEndReason.GameExited, _h.Store.Load(id)!.EndReason);
    }

    [Fact]
    public void A_change_journaled_but_not_marked_made_is_undone_too()
    {
        // The service died between journaling the stop and marking it made.
        var id = Crashed();
        var batch = _h.SessionBatches()[0];
        var tailscale = batch.Entries.Single(e => e.TweakId == "session.valorant.tailscale");
        tailscale.Status = EntryStatus.Pending;
        _h.Journal.SaveEntry(batch.Id, tailscale);
        _h.Session.Processes.Running.Clear();

        _h.NewCoordinator().Recover();

        Assert.True(_h.TailscaleRunning);
        Assert.All(_h.Journal.Load(batch.Id)!.Entries, e => Assert.False(e.NeedsUndo));
        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void A_power_plan_switch_an_older_version_journaled_for_a_session_is_undone_at_the_start(bool closed)
    {
        // Released versions switched to the Zeroframe plan as a session's first change. Their journals still hold it.
        _h.Fake.Power.AddScheme(PowerSchemes.Balanced);
        _h.Fake.Power.AddScheme(LegacyPowerTweaks.Scheme);
        _h.Fake.Power.Active = PowerSchemes.Balanced;
        var pc = _h.Fake.Dump();
        const string id = "older";
        Assert.True(_h.Store.Open(new SessionRow(id, _h.Clock.GetUtcNow(), _h.Session.Boot.LastBootUpTime, 1),
            new Dictionary<string, IReadOnlySet<string>>()).Opened);
        var valorant = SessionCatalog.Default.Game("valorant")!;
        var plan = SessionCatalog.Default.Tweaks(valorant, [SessionCatalog.Tailscale])[0] with
        {
            Id = "session.valorant.power-plan", Title = "Zeroframe power plan",
            Operations = [new PowerActiveOp { Scheme = LegacyPowerTweaks.Scheme }],
        };
        _h.Engine.Apply([plan, .. SessionCatalog.Default.Tweaks(valorant, [SessionCatalog.Tailscale])],
            new ApplyOptions { Kind = BatchKind.Session, SessionId = id, CreateRestorePoint = false });
        Assert.Equal(["session.valorant.power-plan", "session.valorant.tailscale"], Assert.Single(_h.SessionBatches()).Entries.Select(e => e.TweakId));
        Assert.Equal(LegacyPowerTweaks.Scheme, _h.Fake.Power.Active);
        if (closed)
            _h.Store.Close(id, SessionEndReason.GameExited, _h.Clock.GetUtcNow());

        _h.NewCoordinator().Recover();

        Assert.Equal(PowerSchemes.Balanced, _h.Fake.Power.Active);
        Assert.Equal(pc, _h.Fake.Dump());
        Assert.All(_h.SessionBatches(), b => Assert.All(b.Entries, e => Assert.False(e.NeedsUndo)));
        Assert.Empty(_h.Store.OpenSessions());
    }

    [Fact]
    public void A_shutdown_without_fast_startup_undoes_nothing_and_the_next_start_does()
    {
        _h.RunParsec();
        var id = Crashed();
        _h.Session.Boot.FastStartupEnabled = false;

        _h.Coordinator.ServiceStopping(ServiceStopReason.Shutdown);

        Assert.False(_h.TailscaleRunning);
        Assert.False(_h.ParsecRunning);
        Assert.True(_h.Store.Load(id)!.InterruptedByShutdown);
        Assert.Null(_h.Store.Load(id)!.EndedAt);

        // Windows starts again: the game is gone and the boot time is new. Tailscale starts with Windows; Parsec doesn't.
        _h.Session.Processes.Running.Clear();
        _h.Session.Boot.LastBootUpTime = _h.Clock.GetUtcNow().AddMinutes(2);
        _h.Fake.Services.State["Tailscale"] = _h.Fake.Services.State["Tailscale"] with { Running = true };
        _h.NewCoordinator().Recover();

        Assert.True(_h.ParsecRunning);
        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
    }

    [Fact]
    public void A_shutdown_with_fast_startup_undoes_until_the_budget_and_the_next_start_finishes()
    {
        _h.RunParsec();
        var id = Crashed();
        _h.Session.Boot.FastStartupEnabled = true;
        // Parsec's service is undone first (the newest change) and takes longer than the budget to start.
        _h.Fake.Services.Started = _ => _h.Clock.Advance(SessionCoordinator.ShutdownBudget + TimeSpan.FromSeconds(1));

        _h.Coordinator.ServiceStopping(ServiceStopReason.Shutdown);

        Assert.True(_h.ParsecRunning);
        Assert.False(_h.TailscaleRunning);
        var row = _h.Store.Load(id)!;
        Assert.True(row.InterruptedByShutdown);
        Assert.Null(row.EndedAt);
        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);

        _h.Fake.Services.Started = null;
        _h.Session.Processes.Running.Clear();
        _h.NewCoordinator().Recover();

        Assert.True(_h.TailscaleRunning);
        Assert.Equal(SessionEndReason.Replayed, _h.Store.Load(id)!.EndReason);
    }

    [Fact]
    public void A_shutdown_with_fast_startup_and_time_enough_ends_the_session()
    {
        var pc = _h.Fake.Dump();
        var id = Crashed();
        _h.Session.Boot.FastStartupEnabled = true;

        _h.Coordinator.ServiceStopping(ServiceStopReason.Shutdown);

        Assert.Equal(pc, _h.Fake.Dump());
        Assert.Equal(SessionEndReason.ServiceStopped, _h.Store.Load(id)!.EndReason);
    }

    [Fact]
    public void Waking_with_the_game_gone_goes_to_the_grace_and_undoes()
    {
        Crashed();
        _h.Session.Processes.Running.Clear();

        _h.Coordinator.Resumed();

        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
        _h.Wait(SessionCoordinator.Grace);
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void A_step_windows_undid_during_sleep_is_shown_and_left()
    {
        Crashed();
        _h.Fake.Services.State["Tailscale"] = _h.Fake.Services.State["Tailscale"] with { Running = true };

        _h.Coordinator.Resumed();

        Assert.Contains(_h.Coordinator.Status!.Steps, s => s is { ActionId: SessionCatalog.Tailscale, State: SessionStepState.Restored });
        Assert.Equal(SessionPhase.Active, _h.Coordinator.Phase);
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void A_running_pause_test_is_left_alone_and_an_orphaned_one_is_undone()
    {
        _h.Settings.Set(SettingsStore.UpdatePauseTestKey, (UpdatePauseTest?)null);
        using var held = Assert.IsType<LeaseResult.Acquired>(_h.Lease.TryAcquire(new LeaseRequest("probe", LeasePurpose.Probe, []))).Owner;
        _h.Engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false });
        bool Paused() => _h.Fake.Registry.Get(Model.RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue) is not null;

        _h.NewCoordinator().Recover();
        Assert.True(Paused());

        held.Dispose();
        _h.NewCoordinator().Recover();
        Assert.False(Paused());
    }

    [Fact]
    public void A_session_undo_that_failed_is_tried_again_at_the_idle_poll()
    {
        _h.Start(SessionHarness.Valorant, 4242);
        // Windows started it, but too late for the undo to know.
        _h.Fake.Services.Started = _ => throw new InvalidOperationException("The service did not respond in time.");
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);
        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
        Assert.Contains(_h.SessionBatches(), b => b.Entries.Any(e => e.NeedsUndo));
        _h.Fake.Services.Started = null;

        _h.Wait(SessionCoordinator.IdlePoll);

        Assert.All(_h.SessionBatches(), b => Assert.All(b.Entries, e => Assert.False(e.NeedsUndo)));
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void A_closed_sessions_batch_left_on_is_undone_at_the_start()
    {
        var id = Crashed();
        _h.Store.Close(id, SessionEndReason.GameExited, _h.Clock.GetUtcNow());
        _h.Session.Processes.Running.Clear();

        _h.NewCoordinator().Recover();

        Assert.True(_h.TailscaleRunning);
        Assert.All(_h.SessionBatches(), b => Assert.All(b.Entries, e => Assert.False(e.NeedsUndo)));
    }

    [Fact]
    public void A_game_running_before_the_service_starts_a_session_at_its_start()
    {
        _h.Session.Processes.Running.Add(new RunningProcess(SessionHarness.Valorant, 4242));

        _h.Coordinator.Recover();

        Assert.Single(_h.Store.OpenSessions());
        Assert.False(_h.TailscaleRunning);
        Assert.Equal(SessionPhase.Active, _h.Coordinator.Phase);
    }
}

public sealed class SessionRecoveryKilledPauseTests : SessionRecoveryTestBase
{
    [Fact]
    public async Task A_pause_test_killed_while_the_service_runs_is_undone_once_its_lease_expires()
    {
        _h.Coordinator.Recover();
        await using var process = await LeaseProcessFixture.StartAsync(_h.Db, _h.Clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        var expiry = await KilledPauseTest(process);

        _h.Wait(SessionCoordinator.IdlePoll);
        Assert.True(Paused());

        Assert.False(PausedAfter(ChangeLease.Expiry + SessionCoordinator.IdlePoll, expiry).Paused);
        Assert.All(_h.Journal.ListOf(BatchKind.Probe), b => Assert.Equal(0, b.Active));
        // A lease past its expiry is reported live only while another handle holds its lock file.
        Assert.Null(Eventually.WhileHeld(_h.Lease.Current, current => current?.ExpiresAt <= _h.Clock.GetUtcNow()));
    }
}

public sealed class SessionRecoveryContendedPauseTests : SessionRecoveryTestBase
{
    [Theory]
    [InlineData(1)]
    [InlineData(2)]
    public async Task A_program_holding_the_killed_tests_lock_file_at_idle_polls_delays_the_undo_to_the_next_one(int polls)
    {
        _h.Coordinator.Recover();
        await using var process = await LeaseProcessFixture.StartAsync(_h.Db, _h.Clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        var expiry = await KilledPauseTest(process);
        // A scanner takes the lock file as each of the first idle polls after the lease's expiry runs, and lets go a second later.
        var now = _h.Clock.GetUtcNow();
        var scanners = new List<FileStream>();
        var timers = new List<ITimer>();
        for (var poll = 0; poll < polls; poll++)
        {
            var takes = expiry + SessionCoordinator.IdlePoll * poll - now;
            timers.Add(_h.Clock.CreateTimer(_ => scanners.Add(HoldOwnerFile()), null, takes, Timeout.InfiniteTimeSpan));
            timers.Add(_h.Clock.CreateTimer(_ => scanners[^1].Dispose(), null, takes + TimeSpan.FromSeconds(1), Timeout.InfiniteTimeSpan));
        }
        try
        {
            var (paused, held) = PausedAfter(expiry - now, expiry);

            Assert.False(paused);
            // The scanner's polls were refused, and any later one another program refused: the same coordinator undid it at its
            // next idle poll after the last.
            Assert.Equal(Enumerable.Range(0, polls).Select(index => expiry + SessionCoordinator.IdlePoll * index), held.Take(polls));
            Assert.InRange(held.Count - 1, polls - 1, MoreHeldPolls);
            Assert.Equal(expiry + SessionCoordinator.IdlePoll * held.Count, _h.Clock.GetUtcNow());
        }
        finally
        {
            scanners.ForEach(scanner => scanner.Dispose());
            timers.ForEach(timer => timer.Dispose());
        }
    }
}

public sealed class SessionRecoveryRebootPauseTests : SessionRecoveryTestBase
{
    [Fact]
    public async Task A_pause_test_lease_from_before_a_restart_of_windows_doesnt_hold_its_undo()
    {
        await using var process = await LeaseProcessFixture.StartAsync(_h.Db, _h.Clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        await KilledPauseTest(process);
        // The PC lost power during the test; Windows is back within the lease's two minutes.
        _h.Clock.Advance(TimeSpan.FromSeconds(30));
        _h.Session.Boot.LastBootUpTime = _h.Clock.GetUtcNow();
        _h.Clock.Advance(TimeSpan.FromSeconds(45));
        Assert.Equal(LeasePurpose.Probe, _h.Lease.Current()?.Purpose);

        // Recovery undoes without the lease, and a lease renewed before Windows started holds nothing: no retry is needed.
        _h.NewCoordinator().Recover();

        Assert.False(Paused());
    }
}
