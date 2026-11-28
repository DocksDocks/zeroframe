using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>The live path of a game session, on fakes: no process of this PC is listed and no game is touched.</summary>
public sealed class SessionCoordinatorTests : IDisposable
{
    private readonly SessionHarness _h = new();

    public void Dispose() => _h.Dispose();

    private static UpdatePauseTest Passed(int build) => new(new DateTimeOffset(2026, 10, 30, 12, 0, 0, TimeSpan.Zero), build, 9711,
        "Professional", UpdatePauseTestResult.Pass, new(0, 1, 0), new(0, 1, 0), 30, "REG_SZ");

    [Fact]
    public void A_game_session_applies_in_order_and_undoes_after_the_grace()
    {
        var pc = _h.Fake.Dump();

        _h.Start(SessionHarness.Valorant, 4242);

        Assert.Equal(SessionPhase.Active, _h.Coordinator.Phase);
        Assert.Equal(SessionCatalog.ZeroframePlan, _h.ActivePlan);
        Assert.False(_h.TailscaleRunning);
        var batch = Assert.Single(_h.SessionBatches());
        Assert.Equal(["session.valorant.power-plan", "session.valorant.tailscale"], batch.Entries.Select(e => e.TweakId));
        Assert.Empty(_h.Journal.List());
        // Parsec's service is in place already, and still the session's while it runs.
        Assert.Equal(["PowerActiveOp", "service|PARSEC", "service|TAILSCALE"], _h.Journal.SessionClaims().Order(StringComparer.Ordinal));
        var status = _h.Coordinator.Status!;
        Assert.Equal([SessionHarness.Valorant], status.Games);
        Assert.Contains(status.Steps, s => s is { ActionId: SessionCatalog.Tailscale, State: SessionStepState.Active });

        _h.Stop(SessionHarness.Valorant, 4242);
        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
        _h.Wait(TimeSpan.FromSeconds(14));
        Assert.False(_h.TailscaleRunning);

        _h.Wait(TimeSpan.FromSeconds(1));

        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
        Assert.Equal(pc, _h.Fake.Dump());
        Assert.Equal(SessionEndReason.GameExited, _h.Store.Load(batch.SessionId!)!.EndReason);
        Assert.Empty(_h.Journal.SessionClaims());
        Assert.Equal(["ended GameExited"], _h.Tray.Messages);
    }

    [Fact]
    public void A_step_already_in_place_leaves_no_entry_and_nothing_to_undo()
    {
        // Parsec's service is disabled and stopped here: its step is in place already.
        _h.Start(SessionHarness.Valorant, 4242);

        var batch = Assert.Single(_h.SessionBatches());
        Assert.DoesNotContain(batch.Entries, e => e.TweakId == "session.valorant.parsec-service");
        Assert.Contains(_h.Tray.Steps, s => s is { ActionId: SessionCatalog.ParsecService, State: SessionStepState.Active });
    }

    [Fact]
    public void A_restart_inside_the_grace_keeps_the_session_and_one_after_it_starts_a_new_one()
    {
        _h.Start(SessionHarness.Valorant, 4242);
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(TimeSpan.FromSeconds(10));

        _h.Start(SessionHarness.Valorant, 5151);
        _h.Wait(TimeSpan.FromSeconds(30));

        Assert.Equal(SessionPhase.Active, _h.Coordinator.Phase);
        Assert.Single(_h.SessionBatches());
        Assert.False(_h.TailscaleRunning);

        _h.Stop(SessionHarness.Valorant, 5151);
        _h.Wait(SessionCoordinator.Grace);
        Assert.True(_h.TailscaleRunning);

        _h.Start(SessionHarness.Valorant, 6161);
        Assert.Single(_h.Store.OpenSessions());
        Assert.Equal(2, _h.SessionBatches().Select(b => b.SessionId).Distinct().Count());
    }

    [Fact]
    public void Two_games_share_a_session_and_nothing_is_undone_until_the_last_closes()
    {
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Tailscale, false));
        _h.Choose(SessionHarness.Lol, (SessionCatalog.Tailscale, true), (SessionCatalog.PowerPlan, true));

        _h.Start(SessionHarness.Valorant, 4242);
        _h.Wait(TimeSpan.FromMinutes(1));
        _h.Start(SessionHarness.Lol, 77);

        var batches = _h.SessionBatches();
        Assert.Equal(2, batches.Count);
        Assert.Equal(["session.valorant.power-plan"], batches[0].Entries.Select(e => e.TweakId));
        // LoL's extra action only: the plan is on already.
        Assert.Equal(["session.lol.tailscale"], batches[1].Entries.Select(e => e.TweakId));
        Assert.Single(batches.Select(b => b.SessionId).Distinct());

        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(TimeSpan.FromSeconds(30));
        Assert.Equal((SessionPhase.Active, false), (_h.Coordinator.Phase, _h.TailscaleRunning));

        _h.Stop(SessionHarness.Lol, 77);
        _h.Wait(SessionCoordinator.Grace);

        Assert.True(_h.TailscaleRunning);
        Assert.Equal(PowerSchemes.Balanced, _h.ActivePlan);
    }

    [Fact]
    public void A_failing_step_leaves_the_others_on_and_says_why()
    {
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.ParsecDisplay, true));
        _h.Fake.DeviceControl.Failure = new UnauthorizedAccessException("Access denied.");

        _h.Start(SessionHarness.Valorant, 4242);

        Assert.False(_h.TailscaleRunning);
        Assert.Equal(SessionCatalog.ZeroframePlan, _h.ActivePlan);
        Assert.Contains(_h.Tray.Steps, s => s is { ActionId: SessionCatalog.ParsecDisplay, State: SessionStepState.Failed, Note: not null });
    }

    [Fact]
    public void A_silent_tray_doesnt_hold_the_undo_and_an_answer_is_kept()
    {
        _h.SetMonitor();
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Monitor, true));
        _h.Tray.Ending = _ => null;

        var started = _h.Start(SessionHarness.Valorant, 4242);
        _h.Coordinator.TrayReport(new TrayStepReport(_h.Coordinator.Status!.Id, SessionCatalog.Monitor, TrayOutcome.Applied));
        var id = _h.Coordinator.Status!.Id;
        Assert.Equal("applied", _h.Store.Load(id)!.Tray?[SessionCatalog.Monitor]?["outcome"]?.GetValue<string>());
        _h.Stop(SessionHarness.Valorant, started.Pid);
        _h.Wait(SessionCoordinator.Grace);

        Assert.Equal(["started monitor:DELA103", "ending", "ended GameExited"], _h.Tray.Messages);
        Assert.True(_h.TailscaleRunning);
        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
    }

    [Fact]
    public void The_trays_restore_report_is_kept_with_the_session()
    {
        _h.SetMonitor();
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Monitor, true));
        _h.Start(SessionHarness.Valorant, 4242);
        var id = _h.Coordinator.Status!.Id;

        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);

        Assert.Equal("restored", _h.Store.Load(id)!.Tray?[SessionCatalog.Monitor]?["outcome"]?.GetValue<string>());
    }

    [Fact]
    public void A_broken_tray_link_holds_neither_the_sessions_changes_nor_its_undo()
    {
        var pc = _h.Fake.Dump();
        _h.SetMonitor();
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Monitor, true));
        _h.Tray.Broken = new IOException("The pipe is being closed.");

        _h.Start(SessionHarness.Valorant, 4242);
        Assert.False(_h.TailscaleRunning);
        Assert.Equal(SessionCatalog.ZeroframePlan, _h.ActivePlan);
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);

        Assert.Equal(["started monitor:DELA103", "ending", "ended GameExited"], _h.Tray.Messages);
        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
        Assert.Null(_h.Coordinator.Status);
        Assert.Empty(_h.Store.OpenSessions());
        Assert.Equal(pc, _h.Fake.Dump());

        // The next game gets a session of its own, with every action made again.
        _h.Start(SessionHarness.Valorant, 5151);
        Assert.False(_h.TailscaleRunning);
        Assert.Single(_h.Store.OpenSessions());
    }

    [Fact]
    public void An_undo_that_fails_before_the_session_closes_is_tried_again_after_another_grace()
    {
        _h.Start(SessionHarness.Valorant, 4242);
        var id = _h.Coordinator.Status!.Id;
        _h.Flaky.CloseFailure = new InvalidOperationException("database is locked");

        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);
        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
        Assert.Null(_h.Store.Load(id)!.EndedAt);

        _h.Wait(SessionCoordinator.Grace);

        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
        Assert.Equal(SessionEndReason.GameExited, _h.Store.Load(id)!.EndReason);
        Assert.True(_h.TailscaleRunning);
        Assert.Empty(_h.Journal.SessionClaims());
    }

    [Fact]
    public void A_tray_report_of_a_services_action_is_ignored()
    {
        _h.SetMonitor();
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Monitor, true), (SessionCatalog.ParsecDisplay, true));
        _h.Start(SessionHarness.Valorant, 4242);
        var id = _h.Coordinator.Status!.Id;
        _h.Coordinator.TrayReport(new TrayStepReport(id, SessionCatalog.Monitor, TrayOutcome.Applied));

        _h.Coordinator.TrayReport(new TrayStepReport(id, SessionCatalog.ParsecDisplay, TrayOutcome.Restored));

        Assert.Contains(_h.Coordinator.Status!.Steps, s => s is { ActionId: SessionCatalog.ParsecDisplay, State: SessionStepState.Active });
        Assert.Equal("applied", _h.Store.Load(id)!.Tray?[SessionCatalog.Monitor]?["outcome"]?.GetValue<string>());
    }

    [Fact]
    public void A_game_outside_the_consoles_session_starts_nothing()
    {
        _h.Start(SessionHarness.Valorant, 4242, session: 2);

        Assert.Equal(SessionPhase.Idle, _h.Coordinator.Phase);
        Assert.Empty(_h.Store.OpenSessions());
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void Other_games_start_no_session_by_default()
    {
        _h.Start("RainbowSix.exe", 31);
        _h.Start(SessionHarness.Lol, 32);

        Assert.Empty(_h.Store.OpenSessions());
        Assert.Empty(_h.SessionBatches());
    }

    [Fact]
    public void A_second_games_exe_opens_its_session_with_its_defaults_and_the_choices_saved_under_it()
    {
        using var h = new SessionHarness(catalog: SessionCatalog.For([ValorantModule.Instance, GameModuleTests.ExampleGame.WithSession()]));
        h.Choose("ExampleGame.exe", (SessionCatalog.Tailscale, true));

        h.Start("ExampleGame.exe", 51);

        Assert.Equal(SessionPhase.Active, h.Coordinator.Phase);
        Assert.Equal(["session.example-game.power-plan", "session.example-game.tailscale"],
            Assert.Single(h.SessionBatches()).Entries.Select(e => e.TweakId));
        Assert.Equal(SessionCatalog.ZeroframePlan, h.ActivePlan);
        Assert.False(h.TailscaleRunning);
        Assert.Equal(["ExampleGame.exe"], h.Coordinator.Status!.Games);
    }

    [Fact]
    public void The_power_plan_rests_while_the_plan_always_tweak_is_in_effect()
    {
        var planAlways = TweakCatalog.LoadEmbedded().Find(SessionCatalog.PlanAlwaysTweak)!;
        _h.Fake.Power.Active = PowerSchemes.Balanced;
        _h.Engine.Apply([planAlways with { Operations = [.. planAlways.Operations.OfType<PowerActiveOp>()] }], new ApplyOptions { CreateRestorePoint = false });
        Assert.Contains(SessionCatalog.PlanAlwaysTweak, _h.Journal.InEffect().Select(a => a.TweakId));

        _h.Start(SessionHarness.Valorant, 4242);

        Assert.Equal(["session.valorant.tailscale"], Assert.Single(_h.SessionBatches()).Entries.Select(e => e.TweakId));
        Assert.DoesNotContain("PowerActiveOp", _h.Journal.SessionClaims());
    }

    [Fact]
    public void The_update_pause_runs_only_after_a_pass_on_this_build()
    {
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.UpdatePause, true));
        _h.Settings.Set(SettingsStore.UpdatePauseTestKey, Passed(26100));

        _h.Start(SessionHarness.Valorant, 4242);
        Assert.Null(_h.Fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue));
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);

        _h.Settings.Set(SettingsStore.UpdatePauseTestKey, Passed(26300));
        _h.Start(SessionHarness.Valorant, 4343);
        Assert.Equal("2026-10-30", _h.Fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue)?.ToNative());
        _h.Stop(SessionHarness.Valorant, 4343);
        _h.Wait(SessionCoordinator.Grace);
        Assert.Null(_h.Fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue));
    }

    [Fact]
    public void An_action_a_running_change_holds_waits_and_is_made_once_it_ends()
    {
        using var held = Assert.IsType<LeaseResult.Acquired>(_h.Lease.TryAcquire(new LeaseRequest("app", LeasePurpose.Apply, ["PowerActiveOp"]))).Owner;

        _h.Start(SessionHarness.Valorant, 4242);
        Assert.Equal((PowerSchemes.Balanced, false), (_h.ActivePlan, _h.TailscaleRunning));
        Assert.Contains(_h.Coordinator.Status!.Steps, s => s is { ActionId: SessionCatalog.PowerPlan, State: SessionStepState.Deferred });
        _h.Wait(TimeSpan.FromSeconds(10));
        Assert.Equal(PowerSchemes.Balanced, _h.ActivePlan);

        held.Dispose();
        _h.Wait(SessionCoordinator.ActivePoll);

        Assert.Equal(SessionCatalog.ZeroframePlan, _h.ActivePlan);
        Assert.Equal(2, _h.SessionBatches().Count);
        _h.Stop(SessionHarness.Valorant, 4242);
        _h.Wait(SessionCoordinator.Grace);
        Assert.Equal((PowerSchemes.Balanced, true), (_h.ActivePlan, _h.TailscaleRunning));
    }

    [Fact]
    public void A_deferred_update_pause_is_dropped_when_the_test_that_held_it_failed()
    {
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.UpdatePause, true));
        _h.Settings.Set(SettingsStore.UpdatePauseTestKey, Passed(26300));
        // The user tests again; VALORANT starts while the test holds the pause's values.
        var keys = SessionResources.Keys(SessionCatalog.Default.Action(SessionCatalog.UpdatePause)!.Ops);
        using var test = Assert.IsType<LeaseResult.Acquired>(_h.Lease.TryAcquire(new LeaseRequest("probe", LeasePurpose.Probe, keys))).Owner;
        _h.Start(SessionHarness.Valorant, 4242);
        Assert.Contains(_h.Coordinator.Status!.Steps, s => s is { ActionId: SessionCatalog.UpdatePause, State: SessionStepState.Deferred });

        _h.Settings.Set(SettingsStore.UpdatePauseTestKey, Passed(26300) with { Result = UpdatePauseTestResult.Fail });
        test.Dispose();
        _h.Wait(SessionCoordinator.ActivePoll);

        Assert.Null(_h.Fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue));
        Assert.Contains(_h.Coordinator.Status!.Steps,
            s => s is { ActionId: SessionCatalog.UpdatePause, State: SessionStepState.Skipped, Note: SessionPlan.TestFailed });
        Assert.DoesNotContain(keys.First(), _h.Journal.SessionClaims());
    }

    [Fact]
    public void Undo_everything_running_defers_the_session_until_it_ends()
    {
        using var held = Assert.IsType<LeaseResult.Acquired>(_h.Lease.TryAcquire(new LeaseRequest("app", LeasePurpose.RevertAll, []))).Owner;

        _h.Start(SessionHarness.Valorant, 4242);
        Assert.Empty(_h.Store.OpenSessions());

        held.Dispose();
        _h.Wait(TimeSpan.FromSeconds(1));

        Assert.Single(_h.Store.OpenSessions());
        Assert.False(_h.TailscaleRunning);
    }

    [Fact]
    public void A_game_that_closes_while_its_session_applies_is_handled_after()
    {
        _h.SetMonitor();
        _h.Choose(SessionHarness.Valorant, (SessionCatalog.Monitor, true));
        // The game dies right at start (a VAN error), while the session makes its changes.
        _h.Tray.OnStarted = _ =>
        {
            Assert.Equal(SessionPhase.Applying, _h.Coordinator.Phase);
            _h.Stop(SessionHarness.Valorant, 4242);
        };

        _h.Start(SessionHarness.Valorant, 4242);

        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
        Assert.False(_h.TailscaleRunning);
        _h.Wait(SessionCoordinator.Grace);
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void A_missed_stop_trace_is_caught_by_the_snapshot()
    {
        _h.Start(SessionHarness.Valorant, 4242);

        _h.Session.Processes.Stop(SessionHarness.Valorant, 4242, 1, _h.Clock.GetUtcNow(), missed: true);
        _h.Wait(SessionCoordinator.ActivePoll);

        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
        _h.Wait(SessionCoordinator.Grace);
        Assert.True(_h.TailscaleRunning);
    }

    [Fact]
    public void A_game_the_traces_missed_is_found_by_the_idle_snapshot_when_one_user_is_signed_in()
    {
        // Another user, switched away from: their session is disconnected, and its games may be the snapshot's.
        _h.Session.Console.SignedIn.Add(3);
        _h.Session.Processes.Running.Add(new RunningProcess(SessionHarness.Valorant, 4242));

        _h.Wait(SessionCoordinator.IdlePoll);
        Assert.Empty(_h.Store.OpenSessions());

        _h.Session.Console.SignedIn.Remove(3);
        _h.Wait(SessionCoordinator.IdlePoll);

        Assert.Single(_h.Store.OpenSessions());
        Assert.False(_h.TailscaleRunning);
    }

    [Fact]
    public void A_start_trace_handled_after_the_snapshot_found_its_game_adds_nothing()
    {
        var started = _h.Clock.GetUtcNow();
        _h.Session.Processes.Running.Add(new RunningProcess(SessionHarness.Valorant, 4242));
        _h.Wait(SessionCoordinator.IdlePoll);
        Assert.Single(_h.Store.OpenSessions());

        // The trace waited on the coordinator, and carries the process's own start time.
        _h.Coordinator.GameStarted(new ProcessEvent(SessionHarness.Valorant, 4242, 1, started));

        Assert.Equal([SessionHarness.Valorant], _h.Coordinator.Status!.Games);
        Assert.Single(Assert.Single(_h.Store.OpenSessions()).Games);
        _h.Stop(SessionHarness.Valorant, 4242);
        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
    }

    [Fact]
    public void A_cut_trace_name_starts_a_session_only_when_the_snapshot_has_the_full_name()
    {
        _h.Coordinator.GameStarted(new ProcessEvent("VALORANT-Win64-", 999, 1, _h.Clock.GetUtcNow()));
        Assert.Empty(_h.Store.OpenSessions());

        _h.Start(SessionHarness.Valorant, 4242, traceName: "VALORANT-Win64-");

        Assert.Single(_h.Store.OpenSessions());
        _h.Stop(SessionHarness.Valorant, 4242);
        Assert.Equal(SessionPhase.Grace, _h.Coordinator.Phase);
    }

    [Fact]
    public void A_service_stop_undoes_the_session_now()
    {
        _h.Start(SessionHarness.Valorant, 4242);

        _h.Coordinator.ServiceStopping();

        Assert.True(_h.TailscaleRunning);
        Assert.Equal(SessionEndReason.ServiceStopped, _h.Store.Load(_h.SessionBatches()[0].SessionId!)!.EndReason);
    }

    [Fact]
    public async Task A_starting_game_takes_the_engine_from_DriftGuard_between_its_changes()
    {
        using var holding = new ManualResetEventSlim();
        var yielded = false;
        var driftGuard = Task.Run(() =>
        {
            using var held = _h.Gate.EnterYielding(CancellationToken.None, out var yield);
            holding.Set();
            // DriftGuard checks its token between changes.
            while (!yield.IsCancellationRequested)
                Thread.Sleep(5);
            yielded = true;
        });
        Assert.True(holding.Wait(TimeSpan.FromSeconds(10)));

        _h.Start(SessionHarness.Valorant, 4242);

        await driftGuard.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.True(yielded);
        Assert.False(_h.TailscaleRunning);
    }
}
