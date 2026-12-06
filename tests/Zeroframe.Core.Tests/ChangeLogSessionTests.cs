using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

public sealed class ChangeLogSessionTests
{
    private const string PrivateDetail = "private-person@example.test C:\\Users\\PrivatePerson\\token-secret\nexternal tool output";
    private const int FailureCode = unchecked((int)0x8007001D);

    [Fact]
    public void ChangeLog_session_start_apply_and_close_correlate_with_the_persisted_row_and_restore_the_fake_PC()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        var before = h.Fake.Dump();
        var startedPersisted = false;
        var endedPersisted = false;
        sink.Observe = value =>
        {
            if (value.Event == ChangeEventKind.SessionStarted)
                startedPersisted = h.Store.Load(value.RunId!) is { EndedAt: null };
            if (value.Event == ChangeEventKind.SessionEnded)
                endedPersisted = h.Store.Load(value.RunId!) is { EndedAt: not null };
        };

        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        var batch = Assert.Single(h.SessionBatches());
        h.Stop(SessionHarness.Valorant, 4242);
        h.Wait(SessionCoordinator.Grace);

        Assert.Equal(before, h.Fake.Dump());
        Assert.True(startedPersisted);
        Assert.True(endedPersisted);
        Assert.Equal(SessionPhase.Idle, h.Coordinator.Phase);
        Assert.Null(h.Coordinator.LastError);
        Assert.Equal(SessionEndReason.GameExited, h.Store.Load(id)!.EndReason);
        var started = Only(sink, ChangeEventKind.SessionStarted);
        AssertSession(started, id, ChangeRunKind.SessionStart, ChangeOutcome.Succeeded, ChangeMessage.SessionStarted);
        var ended = Only(sink, ChangeEventKind.SessionEnded);
        AssertSession(ended, id, ChangeRunKind.SessionEnd, ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
        var applied = Only(sink, ChangeEventKind.Apply);
        Assert.Equal((batch.Id, BatchKind.Session, ChangeRunKind.SessionStart, id),
            (applied.BatchId, applied.BatchKind, applied.RunKind, applied.RunId));
        var reverted = Only(sink, ChangeEventKind.Revert);
        Assert.Equal((batch.Id, BatchKind.Session, ChangeRunKind.SessionEnd, id),
            (reverted.BatchId, reverted.BatchKind, reverted.RunKind, reverted.RunId));
        Assert.True(sink.Values.IndexOf(started) < sink.Values.IndexOf(applied));
        Assert.True(sink.Values.IndexOf(reverted) < sink.Values.IndexOf(ended));
    }

    [Theory]
    [InlineData("no-actions")]
    [InlineData("other-console")]
    [InlineData("unknown-game")]
    [InlineData("revert-all")]
    public void ChangeLog_rejected_or_wholly_delayed_starts_are_quiet(string scenario)
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        if (scenario == "no-actions")
            OnlyActions(h);
        using var owner = scenario == "revert-all"
            ? Assert.IsType<LeaseResult.Acquired>(h.Lease.TryAcquire(new LeaseRequest("app", LeasePurpose.RevertAll, []))).Owner
            : null;
        var before = h.Fake.Dump();

        h.Start(scenario == "unknown-game" ? "unlisted-game.exe" : SessionHarness.Valorant, 4242,
            session: scenario == "other-console" ? 2u : 1u);

        Assert.Empty(sink.Values);
        Assert.Empty(h.Store.OpenSessions());
        Assert.Empty(h.SessionBatches());
        Assert.Equal(before, h.Fake.Dump());
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_a_real_satisfied_or_tray_only_row_starts_and_ends_without_a_fabricated_batch(bool trayOnly)
    {
        using var files = new ChangeLogTestFolder();
        var sink = new RecordingLog(files.Writer(ChangeProcess.Service));
        using var h = new SessionHarness(sink);
        // Parsec's service is stopped already: the session has nothing to change.
        OnlyActions(h, trayOnly ? SessionCatalog.Monitor : SessionCatalog.ParsecService);
        h.SetMonitor();
        var before = h.Fake.Dump();

        h.Start(SessionHarness.Valorant, 4242);
        var id = Assert.Single(h.Store.OpenSessions()).Id;
        h.Stop(SessionHarness.Valorant, 4242);
        h.Wait(SessionCoordinator.Grace);

        Assert.Empty(h.SessionBatches());
        Assert.Equal(before, h.Fake.Dump());
        Assert.Equal(2, sink.Values.Count);
        AssertSession(Only(sink, ChangeEventKind.SessionStarted), id, ChangeRunKind.SessionStart,
            ChangeOutcome.Succeeded, ChangeMessage.SessionStarted);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded), id, ChangeRunKind.SessionEnd,
            ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
        Assert.All(sink.Writes, status => Assert.Equal(ChangeWriteStatus.Written, status));
        Assert.Equal(2, ChangeLogWriterTests.ReadRecords(files.Current).Length);
    }

    [Fact]
    public void ChangeLog_a_fully_deferred_first_apply_opens_one_row_and_later_applies_with_its_session_identity()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        OnlyActions(h, SessionCatalog.Tailscale);
        var before = h.Fake.Dump();
        using var owner = Assert.IsType<LeaseResult.Acquired>(h.Lease.TryAcquire(
            new LeaseRequest("app", LeasePurpose.Apply, ["service|TAILSCALE"]))).Owner;

        h.Start(SessionHarness.Valorant, 4242);
        var id = Assert.Single(h.Store.OpenSessions()).Id;
        Assert.Empty(h.SessionBatches());
        Assert.Single(sink.Values);
        AssertSession(Only(sink, ChangeEventKind.SessionStarted), id, ChangeRunKind.SessionStart,
            ChangeOutcome.Succeeded, ChangeMessage.SessionStarted);
        owner.Dispose();
        h.Wait(SessionCoordinator.ActivePoll);

        Assert.Single(h.SessionBatches());
        Assert.Equal(id, Only(sink, ChangeEventKind.Apply).RunId);
        Assert.Equal(ChangeRunKind.SessionStart, Only(sink, ChangeEventKind.Apply).RunKind);
        Assert.Single(sink.Values, value => value.Event == ChangeEventKind.SessionStarted);
        h.Stop(SessionHarness.Valorant, 4242);
        h.Wait(SessionCoordinator.Grace);
        Assert.Equal(before, h.Fake.Dump());
    }

    [Fact]
    public void ChangeLog_deferred_followup_batches_keep_the_same_session_context()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        h.Choose(SessionHarness.Valorant, (SessionCatalog.ParsecDisplay, true));
        var before = h.Fake.Dump();
        using var owner = Assert.IsType<LeaseResult.Acquired>(h.Lease.TryAcquire(
            new LeaseRequest("app", LeasePurpose.Apply, [SessionHarness.ParsecDisplayKey]))).Owner;
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        owner.Dispose();
        h.Wait(SessionCoordinator.ActivePoll);
        h.Stop(SessionHarness.Valorant, 4242);
        h.Wait(SessionCoordinator.Grace);

        Assert.Equal(2, h.SessionBatches().Count);
        Assert.Equal(2, sink.Values.Count(value => value.Event == ChangeEventKind.Apply));
        Assert.Equal(2, sink.Values.Count(value => value.Event == ChangeEventKind.Revert));
        Assert.All(sink.Values.Where(value => value.Event is ChangeEventKind.Apply or ChangeEventKind.Tweak), value =>
        {
            Assert.Equal(id, value.RunId);
            Assert.Equal(ChangeRunKind.SessionStart, value.RunKind);
        });
        Assert.All(sink.Values.Where(value => value.Event == ChangeEventKind.Revert), value =>
        {
            Assert.Equal(id, value.RunId);
            Assert.Equal(ChangeRunKind.SessionEnd, value.RunKind);
        });
        Assert.Equal(before, h.Fake.Dump());
    }

    [Fact]
    public void ChangeLog_recovery_adopts_a_running_no_batch_row_without_claiming_a_new_apply_or_restore()
    {
        using var files = new ChangeLogTestFolder();
        var sink = new RecordingLog(files.Writer(ChangeProcess.Service));
        using var h = new SessionHarness(sink);
        OnlyActions(h, SessionCatalog.ParsecService);
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        sink.Values.Clear();
        var before = h.Fake.Dump();

        h.NewCoordinator().Recover();

        Assert.Equal(SessionPhase.Active, h.Coordinator.Phase);
        Assert.Equal(id, h.Coordinator.Status!.Id);
        Assert.Empty(h.SessionBatches());
        Assert.Equal(before, h.Fake.Dump());
        AssertSession(Assert.Single(sink.Values), id, ChangeRunKind.SessionStart, ChangeOutcome.Adopted, ChangeMessage.SessionAdopted);
        Assert.Equal(ChangeEventKind.SessionRecovered, sink.Values[0].Event);
        Assert.All(sink.Writes, status => Assert.Equal(ChangeWriteStatus.Written, status));
    }

    [Theory]
    [InlineData(false, false, ChangeOutcome.Kept, ChangeMessage.SessionKept)]
    [InlineData(true, false, ChangeOutcome.Succeeded, ChangeMessage.SessionEndedWithKeeps)]
    [InlineData(true, true, ChangeOutcome.Partial, ChangeMessage.SessionPartial)]
    public void ChangeLog_recovery_closure_aggregates_kept_restored_and_failed_batches_truthfully(
        bool addService, bool failService, ChangeOutcome outcome, ChangeMessage message)
    {
        using var files = new ChangeLogTestFolder();
        var sink = new RecordingLog(files.Writer(ChangeProcess.Service));
        using var h = new SessionHarness(sink);
        OnlyActions(h, SessionCatalog.ParsecDisplay);
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        if (addService)
        {
            h.Choose(SessionHarness.Lol, (SessionCatalog.Tailscale, true));
            h.Clock.Advance(TimeSpan.FromSeconds(1));
            h.Start(SessionHarness.Lol, 5151);
        }
        // The player turned the display on again: it is no longer the session's change and must be kept, not reported as restored.
        h.ParsecDisplay.Problem = null;
        if (failService)
            h.Fake.Services.Started = _ => throw new IOException(PrivateDetail, FailureCode);
        h.Session.Processes.Running.Clear();
        sink.Values.Clear();

        h.NewCoordinator().Recover();

        Assert.Equal(SessionEndReason.Replayed, h.Store.Load(id)!.EndReason);
        Assert.Equal(SessionPhase.Idle, h.Coordinator.Phase);
        Assert.True(h.ParsecDisplayOn);
        Assert.Equal(addService ? 2 : 1, h.SessionBatches().Count);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded), id, ChangeRunKind.SessionEnd, outcome, message);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.SessionStarted);
        Assert.All(sink.Values.Where(value => value.Event == ChangeEventKind.Revert), value =>
        {
            Assert.Equal(ChangeRunKind.SessionEnd, value.RunKind);
            Assert.Equal(id, value.RunId);
        });
        Assert.All(sink.Writes, status => Assert.Equal(ChangeWriteStatus.Written, status));
        Assert.DoesNotContain(PrivateDetail, File.ReadAllText(files.Current), StringComparison.Ordinal);
        if (failService)
            Assert.Contains(h.Log, text => text.Contains(PrivateDetail, StringComparison.Ordinal));
        else
            Assert.True(h.TailscaleRunning);
    }

    [Fact]
    public void ChangeLog_a_failed_row_close_emits_no_ended_record_until_the_store_accepts_the_retry()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        var before = h.Fake.Dump();
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        var original = new IOException(PrivateDetail, FailureCode);
        h.Flaky.CloseFailure = original;
        h.Stop(SessionHarness.Valorant, 4242);

        h.Wait(SessionCoordinator.Grace);

        Assert.Same(original, h.Coordinator.LastError);
        Assert.Null(h.Store.Load(id)!.EndedAt);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.SessionEnded);
        Assert.Equal(before, h.Fake.Dump());
        h.Wait(SessionCoordinator.Grace);
        Assert.NotNull(h.Store.Load(id)!.EndedAt);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded), id, ChangeRunKind.SessionEnd,
            ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
    }

    [Fact]
    public void ChangeLog_shutdown_errors_without_deadline_remainder_still_close_the_row_but_report_partial_undo()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        h.Session.Boot.FastStartupEnabled = true;
        h.Fake.Services.Started = _ => throw new IOException(PrivateDetail, FailureCode);

        h.Coordinator.ServiceStopping(ServiceStopReason.Shutdown);

        Assert.Equal(SessionEndReason.ServiceStopped, h.Store.Load(id)!.EndReason);
        Assert.False(h.Store.Load(id)!.InterruptedByShutdown);
        Assert.Contains(h.SessionBatches().SelectMany(batch => batch.Entries), entry => entry.NeedsUndo);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded), id, ChangeRunKind.SessionEnd,
            ChangeOutcome.Partial, ChangeMessage.SessionPartial);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.SessionInterrupted);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_shutdown_without_undo_or_with_deadline_remainder_reports_interruption_then_recovery_closure(bool fastStartup)
    {
        using var files = new ChangeLogTestFolder();
        var sink = new RecordingLog(files.Writer(ChangeProcess.Service));
        using var h = new SessionHarness(sink);
        // Two changes: a slow first undo leaves the second for the next start.
        h.RunParsec();
        var before = h.Fake.Dump();
        h.Start(SessionHarness.Valorant, 4242);
        var id = h.Coordinator.Status!.Id;
        h.Session.Boot.FastStartupEnabled = fastStartup;
        if (fastStartup)
            h.Fake.Services.Started = _ => h.Clock.Advance(SessionCoordinator.ShutdownBudget + TimeSpan.FromSeconds(1));

        h.Coordinator.ServiceStopping(ServiceStopReason.Shutdown);

        Assert.Null(h.Store.Load(id)!.EndedAt);
        Assert.True(h.Store.Load(id)!.InterruptedByShutdown);
        AssertSession(Only(sink, ChangeEventKind.SessionInterrupted), id, ChangeRunKind.SessionEnd,
            ChangeOutcome.Interrupted, ChangeMessage.SessionInterrupted);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.SessionEnded);
        h.Fake.Services.Started = null;
        h.Session.Processes.Running.Clear();
        h.NewCoordinator().Recover();
        Assert.Equal(before, h.Fake.Dump());
        AssertSession(Only(sink, ChangeEventKind.SessionEnded), id, ChangeRunKind.SessionEnd,
            ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
        Assert.All(sink.Writes, status => Assert.Equal(ChangeWriteStatus.Written, status));
    }

    [Fact]
    public void ChangeLog_leftovers_classify_each_closed_session_independently_of_other_sessions_and_probe_totals()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        foreach (var id in new[] { "restored", "kept", "failed", "empty" })
            OpenEmpty(h, id);
        ApplySession(h, "restored", SessionCatalog.Tailscale);
        ApplySession(h, "kept", SessionCatalog.ParsecDisplay);
        h.Fake.Services.State["Parsec"] = new ServiceState(ServiceStart.Automatic, Running: true);
        ApplySession(h, "failed", SessionCatalog.ParsecService);
        h.Engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false });
        h.ParsecDisplay.Problem = null;
        h.Fake.Services.Started = name =>
        {
            if (name == "Parsec")
                throw new IOException(PrivateDetail, FailureCode);
        };
        var found = SessionLeftovers.Find(h.Journal, h.Store, h.Lease, h.Session.Boot);
        sink.Values.Clear();

        var result = found.UndoAll(h.Engine, h.Store, h.Lease, SessionEndReason.UndoneByApp, h.Clock, changeLog: sink);

        Assert.Equal(2, result.Restored);
        Assert.Single(result.Errors);
        Assert.Single(result.Kept);
        Assert.Null(result.Refused);
        Assert.True(h.TailscaleRunning);
        Assert.False(PauseWritten(h));
        Assert.Null(h.Lease.Current());
        Assert.Equal("failed", Assert.Single(h.Store.OpenSessions()).Id);
        Assert.Equal(3, sink.Values.Count(value => value.Event == ChangeEventKind.SessionEnded));
        AssertSession(Only(sink, ChangeEventKind.SessionEnded, "restored"), "restored", ChangeRunKind.SessionEnd,
            ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded, "kept"), "kept", ChangeRunKind.SessionEnd,
            ChangeOutcome.Kept, ChangeMessage.SessionKept);
        AssertSession(Only(sink, ChangeEventKind.SessionEnded, "empty"), "empty", ChangeRunKind.SessionEnd,
            ChangeOutcome.Succeeded, ChangeMessage.SessionEnded);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.SessionEnded && value.RunId == "failed");
        var probe = Assert.Single(sink.Values, value => value.Event == ChangeEventKind.Revert && value.BatchKind == BatchKind.Probe);
        Assert.Equal(ChangeRunKind.Probe, probe.RunKind);
        Assert.Null(probe.RunId);
        Assert.All(sink.Values.Where(value => value.Event == ChangeEventKind.Revert && value.BatchKind == BatchKind.Session), value =>
        {
            Assert.Equal(ChangeRunKind.SessionEnd, value.RunKind);
            Assert.Contains(value.RunId, new[] { "restored", "kept", "failed" });
        });
    }

    [Fact]
    public void ChangeLog_busy_leftovers_are_quiet_and_leave_the_open_row_unchanged()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        OpenEmpty(h, "waiting");
        using var owner = Assert.IsType<LeaseResult.Acquired>(h.Lease.TryAcquire(new LeaseRequest("app", LeasePurpose.Apply, []))).Owner;

        var result = SessionLeftovers.Find(h.Journal, h.Store, h.Lease, h.Session.Boot)
            .UndoAll(h.Engine, h.Store, h.Lease, SessionEndReason.UndoneByApp, h.Clock, changeLog: sink);

        Assert.NotNull(result.Refused);
        Assert.Null(h.Store.Load("waiting")!.EndedAt);
        Assert.Empty(sink.Values);
    }

    [Theory]
    [InlineData(ChangeWriteStatus.Unavailable, false)]
    [InlineData(ChangeWriteStatus.UnsafePath, false)]
    [InlineData(ChangeWriteStatus.TimedOut, false)]
    [InlineData(ChangeWriteStatus.Unavailable, true)]
    public void ChangeLog_session_sink_failure_does_not_change_mutation_or_disable_the_next_consumer_invocation(ChangeWriteStatus status, bool throws)
    {
        var sink = new RecordingLog { Status = status, Failure = throws ? new IOException(PrivateDetail) : null };
        using var h = new SessionHarness(sink);
        var before = h.Fake.Dump();
        h.Start(SessionHarness.Valorant, 4242);
        Assert.Null(h.Coordinator.LastError);
        Assert.False(h.TailscaleRunning);
        sink.Status = ChangeWriteStatus.Written;
        sink.Failure = null;
        h.Stop(SessionHarness.Valorant, 4242);
        h.Wait(SessionCoordinator.Grace);

        Assert.Null(h.Coordinator.LastError);
        Assert.Equal(before, h.Fake.Dump());
        Assert.Empty(h.Store.OpenSessions());
        Assert.Single(sink.Values, value => value.Event == ChangeEventKind.SessionStarted);
        Assert.Single(sink.Values, value => value.Event == ChangeEventKind.SessionEnded);
    }

    [Theory]
    [InlineData(false, false)]
    [InlineData(false, true)]
    [InlineData(true, false)]
    [InlineData(true, true)]
    public void ChangeLog_recovery_and_leftovers_suppress_sink_failure_for_only_the_current_invocation(bool leftovers, bool throws)
    {
        var sink = new RecordingLog { Status = ChangeWriteStatus.TimedOut, Failure = throws ? new IOException(PrivateDetail) : null };
        using var h = new SessionHarness(sink);
        OpenEmpty(h, "first");
        OpenEmpty(h, "second");

        if (leftovers)
        {
            var result = SessionLeftovers.Find(h.Journal, h.Store, h.Lease, h.Session.Boot)
                .UndoAll(h.Engine, h.Store, h.Lease, SessionEndReason.UndoneByApp, h.Clock, changeLog: sink);
            Assert.Equal(0, result.Restored);
            Assert.Empty(result.Errors);
            Assert.Empty(result.Kept);
            Assert.Null(result.Refused);
        }
        else
            h.Coordinator.Recover();

        Assert.Empty(h.Store.OpenSessions());
        Assert.Null(h.Lease.Current());
        Assert.Null(h.Coordinator.LastError);
        Assert.Single(sink.Values);
        sink.Status = ChangeWriteStatus.Written;
        sink.Failure = null;
        if (leftovers)
        {
            OpenEmpty(h, "third");
            SessionLeftovers.Find(h.Journal, h.Store, h.Lease, h.Session.Boot)
                .UndoAll(h.Engine, h.Store, h.Lease, SessionEndReason.UndoneByApp, h.Clock, changeLog: sink);
            Assert.Equal("third", sink.Values[^1].RunId);
        }
        else
        {
            h.Start(SessionHarness.Valorant, 4242);
            Assert.Equal(ChangeEventKind.SessionStarted, sink.Values[1].Event);
        }
    }

    [Fact]
    public async Task ChangeLog_probe_uses_probe_context_without_inventing_a_session_and_restores_its_fake_state()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        var probe = Probe(h, sink);
        var before = h.Fake.Dump();

        var result = await probe.RunAsync(null, CancellationToken.None);

        Assert.Equal(UpdatePauseTestResult.Pass, result.Result);
        Assert.Equal(result, h.Settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        Assert.Equal(before, h.Fake.Dump());
        Assert.Null(h.Lease.Current());
        var batch = Assert.Single(h.Journal.ListOf(BatchKind.Probe));
        Assert.Equal(0, batch.Active);
        Assert.Contains(sink.Values, value => value.Event == ChangeEventKind.Apply);
        Assert.Contains(sink.Values, value => value.Event == ChangeEventKind.Revert && value.Status == ChangeOutcome.Succeeded);
        Assert.All(sink.Values, value =>
        {
            Assert.Equal(batch.Id, value.BatchId);
            Assert.Equal(BatchKind.Probe, value.BatchKind);
            Assert.Equal(ChangeRunKind.Probe, value.RunKind);
            Assert.Null(value.RunId);
        });
    }

    [Fact]
    public async Task ChangeLog_probe_cancellation_preserves_the_original_exception_and_runs_finally_undo_before_releasing_its_lease()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        using var cancel = new CancellationTokenSource();
        var original = new OperationCanceledException(PrivateDetail, cancel.Token);
        var probe = Probe(h, sink, delay: (_, _) =>
        {
            cancel.Cancel();
            return Task.FromException(original);
        });
        var before = h.Fake.Dump();

        var escaped = await Assert.ThrowsAnyAsync<OperationCanceledException>(() => probe.RunAsync(null, cancel.Token));

        Assert.Same(original, escaped);
        Assert.Equal(before, h.Fake.Dump());
        Assert.Null(h.Lease.Current());
        Assert.Null(h.Settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        Assert.Equal(0, Assert.Single(h.Journal.ListOf(BatchKind.Probe)).Active);
        Assert.Equal(ChangeRunKind.Probe, Only(sink, ChangeEventKind.Revert).RunKind);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ChangeLog_probe_load_cleanup_failure_is_safe_and_cannot_mask_the_original_cancellation_or_leak_the_lease(bool brokenSink)
    {
        using var files = new ChangeLogTestFolder();
        var sink = new RecordingLog(files.Writer());
        using var h = new SessionHarness(sink);
        var journal = new FailingJournal(h.Journal);
        var cleanup = new IOException(PrivateDetail, FailureCode);
        var original = new OperationCanceledException("original cancellation " + PrivateDetail);
        var probe = Probe(h, sink, journal, (_, _) =>
        {
            journal.LoadFailure = cleanup;
            if (brokenSink)
                sink.Failure = new IOException("sink " + PrivateDetail);
            return Task.FromException(original);
        });

        var escaped = await Assert.ThrowsAnyAsync<OperationCanceledException>(() => probe.RunAsync(null, CancellationToken.None));

        Assert.Same(original, escaped);
        Assert.Null(h.Lease.Current());
        Assert.True(PauseWritten(h));
        Assert.Equal(1, Assert.Single(h.Journal.ListOf(BatchKind.Probe)).Active);
        Assert.Null(h.Settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        var failed = Only(sink, ChangeEventKind.Revert);
        Assert.Equal((ChangeRunKind.Probe, BatchKind.Probe, ChangeOutcome.Failed, ChangeMessage.ProbeCleanupFailed, (int?)FailureCode),
            (failed.RunKind, failed.BatchKind, failed.Status, failed.Diagnostic.Message, failed.Diagnostic.ErrorCode));
        Assert.Null(failed.RunId);
        Assert.DoesNotContain(sink.Values, value => value.Event == ChangeEventKind.EngineException);
        Assert.DoesNotContain(PrivateDetail, File.ReadAllText(files.Current), StringComparison.Ordinal);
        if (!brokenSink)
            Assert.All(sink.Writes, status => Assert.Equal(ChangeWriteStatus.Written, status));
    }

    [Fact]
    public async Task ChangeLog_probe_engine_cleanup_exception_is_not_duplicated_as_another_engine_or_load_failure()
    {
        var sink = new RecordingLog();
        using var h = new SessionHarness(sink);
        var journal = new FailingJournal(h.Journal);
        var original = new OperationCanceledException(PrivateDetail);
        var probe = Probe(h, sink, journal, (_, _) =>
        {
            journal.SaveFailure = new IOException(PrivateDetail, FailureCode);
            journal.FailStatus = EntryStatus.Reverted;
            return Task.FromException(original);
        });

        var escaped = await Assert.ThrowsAnyAsync<OperationCanceledException>(() => probe.RunAsync(null, CancellationToken.None));

        Assert.Same(original, escaped);
        Assert.False(PauseWritten(h));
        Assert.Null(h.Lease.Current());
        Assert.Single(sink.Values, value => value.Event == ChangeEventKind.EngineException);
        Assert.DoesNotContain(sink.Values, value => value.Diagnostic.Message == ChangeMessage.ProbeCleanupFailed);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ChangeLog_probe_apply_throwing_after_persisted_mutation_still_undoes_the_reserved_batch_and_preserves_the_original_error(bool brokenSink)
    {
        var sink = new RecordingLog { Failure = brokenSink ? new IOException("sink " + PrivateDetail) : null };
        using var h = new SessionHarness(sink);
        var original = new IOException(PrivateDetail, FailureCode);
        var journal = new FailingJournal(h.Journal)
        {
            SaveFailure = original,
            FailStatus = EntryStatus.Applied,
            PersistBeforeFailure = true,
        };
        var probe = Probe(h, sink, journal);
        var before = h.Fake.Dump();

        var escaped = await Assert.ThrowsAsync<IOException>(() => probe.RunAsync(null, CancellationToken.None));

        Assert.Same(original, escaped);
        Assert.True(journal.MutationWasPersisted);
        Assert.Equal(before, h.Fake.Dump());
        Assert.False(PauseWritten(h));
        Assert.Null(h.Lease.Current());
        Assert.Null(h.Settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        Assert.Equal(0, Assert.Single(h.Journal.ListOf(BatchKind.Probe)).Active);
        if (!brokenSink)
        {
            Assert.Single(sink.Values, value => value.Event == ChangeEventKind.EngineException);
            Assert.Equal(ChangeOutcome.Succeeded, Only(sink, ChangeEventKind.Revert).Status);
        }
    }

    private static ChangeEvent Only(RecordingLog sink, ChangeEventKind kind, string? runId = null) =>
        Assert.Single(sink.Values, value => value.Event == kind && (runId is null || value.RunId == runId));

    private static void AssertSession(ChangeEvent value, string id, ChangeRunKind runKind, ChangeOutcome outcome, ChangeMessage message)
    {
        Assert.Equal(id, value.RunId);
        Assert.Null(value.BatchId);
        Assert.Equal(BatchKind.Session, value.BatchKind);
        Assert.Equal(runKind, value.RunKind);
        Assert.Equal(outcome, value.Status);
        Assert.Equal(message, value.Diagnostic.Message);
        Assert.Null(value.TweakId);
    }

    private static void OnlyActions(SessionHarness h, params string[] enabled) => h.Choose(SessionHarness.Valorant,
        SessionCatalog.Default.Actions.Select(action => (action.Id, enabled.Contains(action.Id, StringComparer.Ordinal))).ToArray());

    private static void OpenEmpty(SessionHarness h, string id) => Assert.True(h.Store.Open(
        new SessionRow(id, h.Clock.GetUtcNow(), h.Session.Boot.LastBootUpTime, 1),
        new Dictionary<string, IReadOnlySet<string>>()).Opened);

    private static void ApplySession(SessionHarness h, string id, string action) => h.Engine.Apply(
        SessionCatalog.Default.Tweaks(SessionCatalog.Default.Game("valorant")!, [action]),
        new ApplyOptions { Kind = BatchKind.Session, SessionId = id, CreateRestorePoint = false });

    private static bool PauseWritten(SessionHarness h) => new[] { UpdatePauseHandler.QualityValue, UpdatePauseHandler.FeatureValue }
        .Any(name => h.Fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, name) is not null);

    private static UpdatePauseProbe Probe(SessionHarness h, IChangeLog sink, IJournalStore? journal = null,
        Func<TimeSpan, CancellationToken, Task>? delay = null)
    {
        h.Fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID", RegValue.String("Professional"));
        SetStatus(h, false);
        var engine = journal is null ? h.Engine : new TweakEngine(h.Fake.Context, journal, time: h.Clock, changeLog: sink);
        return new UpdatePauseProbe(engine, h.Fake.Context, h.Lease, h.Store, h.Settings, h.Session.Boot, h.Clock, changeLog: sink)
        {
            Delay = delay ?? ((by, cancellation) =>
            {
                cancellation.ThrowIfCancellationRequested();
                h.Clock.Advance(by);
                SetStatus(h, PauseWritten(h));
                return Task.CompletedTask;
            }),
        };
    }

    private static void SetStatus(SessionHarness h, bool paused)
    {
        foreach (var name in new[] { UpdatePauseProbe.QualityStatus, UpdatePauseProbe.FeatureStatus })
            h.Fake.Registry.Set(RegHive.HKLM, UpdatePauseProbe.StatusKey, name, RegValue.Dword(paused ? 1u : 0u));
    }

    private sealed class RecordingLog(IChangeLog? inner = null) : IChangeLog
    {
        internal List<ChangeEvent> Values { get; } = [];
        internal List<ChangeWriteStatus> Writes { get; } = [];
        internal ChangeWriteStatus Status { get; set; } = ChangeWriteStatus.Written;
        internal Exception? Failure { get; set; }
        internal Action<ChangeEvent>? Observe { get; set; }
        public ChangeWriteStatus TryWrite(in ChangeEvent value)
        {
            Values.Add(value);
            Observe?.Invoke(value);
            if (Failure is { } failure)
                throw failure;
            var status = inner is null ? Status : inner.TryWrite(in value);
            Writes.Add(status);
            return status;
        }
    }

    private sealed class FailingJournal(IJournalStore inner) : IJournalStore
    {
        internal IOException? LoadFailure { get; set; }
        internal IOException? SaveFailure { get; set; }
        internal EntryStatus? FailStatus { get; set; }
        internal bool PersistBeforeFailure { get; init; }
        internal bool MutationWasPersisted { get; private set; }
        public void CreateBatch(JournalBatch batch) => inner.CreateBatch(batch);
        public void SaveEntry(string batchId, JournalEntry entry)
        {
            if (SaveFailure is { } failure && entry.Status == FailStatus)
            {
                if (PersistBeforeFailure)
                {
                    inner.SaveEntry(batchId, entry);
                    MutationWasPersisted = inner.Load(batchId)!.Entries.Any(saved => saved.Status == EntryStatus.Applied);
                }
                throw failure;
            }
            inner.SaveEntry(batchId, entry);
        }
        public JournalBatch? Load(string id)
        {
            if (LoadFailure is { } failure)
            {
                LoadFailure = null;
                throw failure;
            }
            return inner.Load(id);
        }
        public IReadOnlyList<BatchSummary> List() => inner.List();
        public IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null) => inner.ListOf(kind, sessionId);
        public IReadOnlySet<string> SessionClaims() => inner.SessionClaims();
        public bool CanRead => inner.CanRead;
    }
}
