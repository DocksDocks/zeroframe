using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The Windows Update pause test against a fake registry: a hook plays Windows, setting the pause statuses from the pause
/// dates at each wait. Nothing here touches Windows Update.
/// </summary>
public sealed class UpdatePauseProbeTests : IDisposable
{
    private readonly TempDatabase _db = new();
    private readonly FakeClock _clock = new();
    private readonly FakePlatform _fake = new();
    private readonly FakeSessionPlatform _session = new();
    private readonly SqliteJournalStore _journal;
    private readonly SqliteSessionStore _sessions;
    private readonly ChangeLease _lease;
    private readonly SettingsStore _settings;
    private readonly TweakEngine _engine;

    /// <summary>What Windows does at each wait; by default it honours the pause on both values after 10 seconds.</summary>
    private Action<TimeSpan> _windows;

    private TimeSpan _pausedFor;

    public UpdatePauseProbeTests()
    {
        _journal = new SqliteJournalStore(_db.Database);
        _sessions = new SqliteSessionStore(_db.Database, _clock);
        _lease = new ChangeLease(_db.Database, _clock);
        _settings = new SettingsStore(_db.Database);
        _engine = new TweakEngine(_fake.Context, _journal, time: _clock);
        _fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID", RegValue.String("Professional"));
        _fake.Registry.CreateKey(RegHive.HKLM, UpdatePauseHandler.PolicyKey);
        SetStatus(0, 0);
        _windows = _ => Honour(quality: true, feature: true, after: TimeSpan.FromSeconds(10));
    }

    public void Dispose() => _db.Dispose();

    private void SetStatus(int quality, int feature)
    {
        _fake.Registry.Set(RegHive.HKLM, UpdatePauseProbe.StatusKey, UpdatePauseProbe.QualityStatus, RegValue.Dword((uint)quality));
        _fake.Registry.Set(RegHive.HKLM, UpdatePauseProbe.StatusKey, UpdatePauseProbe.FeatureStatus, RegValue.Dword((uint)feature));
    }

    private bool PauseWritten(string name) => _fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, name) is not null;

    /// <summary>Windows reads the dates: a status turns 1 once its date has been there long enough, and 0 once it is gone.</summary>
    private void Honour(bool quality, bool feature, TimeSpan after)
    {
        var written = PauseWritten(UpdatePauseHandler.QualityValue) || PauseWritten(UpdatePauseHandler.FeatureValue);
        _pausedFor = written ? _pausedFor + UpdatePauseProbe.Every : TimeSpan.Zero;
        var paused = written && _pausedFor >= after;
        SetStatus(paused && quality ? 1 : 0, paused && feature ? 1 : 0);
    }

    private UpdatePauseProbe Probe(PlatformContext? platform = null) =>
        new(_engine, platform ?? _fake.Context, _lease, _sessions, _settings, _session.Boot, _clock)
        {
            Delay = (by, cancellation) =>
            {
                cancellation.ThrowIfCancellationRequested();
                _clock.Advance(by);
                _windows(by);
                return Task.CompletedTask;
            },
        };

    /// <param name="afterCrashedChild">
    /// A child process ended without releasing the lease: another program may hold the lock file it left for a moment, so
    /// the lease check runs again while it reports that holder (<see cref="Eventually"/>). Otherwise the lease must be free at
    /// once.
    /// </param>
    private void AssertNothingLeft(bool afterCrashedChild = false)
    {
        Assert.False(PauseWritten(UpdatePauseHandler.QualityValue));
        Assert.False(PauseWritten(UpdatePauseHandler.FeatureValue));
        Assert.All(_journal.ListOf(BatchKind.Probe), b => Assert.Equal(0, b.Active));
        Assert.Null(afterCrashedChild ? Eventually.WhileHeld(_lease.Current, current => current?.ExpiresAt <= _clock.GetUtcNow()) : _lease.Current());
    }

    /// <summary>The change lease's lock file, which a crashed child leaves behind.</summary>
    private string OwnerFile => _db.FilePath + LeaseOwnerFile.Suffix;

    [Fact]
    public async Task Windows_pausing_and_resuming_both_is_a_pass_saved_with_the_build()
    {
        var steps = new List<ProbeStep>();

        var test = await Probe().RunAsync(new SyncProgress<ProbeStep>(steps.Add), CancellationToken.None);

        Assert.Equal(UpdatePauseTestResult.Pass, test.Result);
        Assert.Equal((26300, 9711, "Professional", "REG_SZ"), (test.CurrentBuild, test.Ubr, test.Edition, test.ValueType));
        Assert.Equal(new PauseStatusReadings(0, 1, 0), test.Quality);
        Assert.Equal(new PauseStatusReadings(0, 1, 0), test.Feature);
        Assert.Equal(10, test.WaitedSeconds);
        Assert.Equal(test, _settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        Assert.Contains(steps, s => s is { Phase: ProbePhase.Waiting, Quality: 1, Feature: 1 });
        Assert.Contains(steps, s => s is { Phase: ProbePhase.Resuming, Quality: 0, Feature: 0 });
        // The test's own batch, undone: History never lists it.
        Assert.Single(_journal.ListOf(BatchKind.Probe));
        Assert.Empty(_journal.List());
        AssertNothingLeft();
    }

    [Fact]
    public async Task Windows_ignoring_the_dates_for_the_whole_window_is_a_fail()
    {
        _windows = _ => { };

        var test = await Probe().RunAsync(null, CancellationToken.None);

        Assert.Equal(UpdatePauseTestResult.Fail, test.Result);
        Assert.Equal((int)UpdatePauseProbe.Window.TotalSeconds, test.WaitedSeconds);
        AssertNothingLeft();
    }

    [Fact]
    public async Task Windows_pausing_one_kind_only_is_inconclusive()
    {
        _windows = _ => Honour(quality: true, feature: false, after: TimeSpan.Zero);

        var test = await Probe().RunAsync(null, CancellationToken.None);

        Assert.Equal(UpdatePauseTestResult.Inconclusive, test.Result);
        Assert.Equal(new PauseStatusReadings(0, 0, 0), test.Feature);
        AssertNothingLeft();
    }

    [Fact]
    public async Task A_pause_still_on_after_the_undo_is_stuck()
    {
        // Windows pauses, then keeps the pause after the dates are gone.
        _windows = _ =>
        {
            if (PauseWritten(UpdatePauseHandler.QualityValue))
                SetStatus(1, 1);
        };

        var test = await Probe().RunAsync(null, CancellationToken.None);

        Assert.Equal(UpdatePauseTestResult.Stuck, test.Result);
        Assert.Equal(new PauseStatusReadings(0, 1, 1), test.Quality);
        Assert.DoesNotContain(SessionCatalog.UpdatePause, SessionPlan.Effective(SessionCatalog.Default, SessionCatalog.Default.Game("valorant")!,
            new SessionSettings(), new SessionContext(test, 26300, new HashSet<string>())));
    }

    [Fact]
    public async Task Cancelling_mid_wait_deletes_the_dates_and_records_nothing()
    {
        using var cancel = new CancellationTokenSource();
        var waits = 0;
        _windows = _ =>
        {
            if (++waits == 3)
                cancel.Cancel();
        };

        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => Probe().RunAsync(null, cancel.Token));

        AssertNothingLeft();
        Assert.Null(_settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
    }

    [Fact]
    public async Task A_pause_someone_set_is_refused_and_left_alone()
    {
        _fake.Registry.Set(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.FeatureValue, RegValue.String("2026-10-01"));

        Assert.Contains("set by policy already", Probe().Check());
        await Assert.ThrowsAsync<InvalidOperationException>(() => Probe().RunAsync(null, CancellationToken.None));
        Assert.Equal("2026-10-01", _fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.FeatureValue)?.ToNative());
        Assert.Empty(_journal.ListOf(BatchKind.Probe));
    }

    [Fact]
    public void A_managed_pc_a_paused_pc_a_home_edition_and_no_admin_are_refused()
    {
        Assert.Null(Probe().Check());
        Assert.Contains("administrator", Probe(_fake.Context with { IsElevated = false }).Check());

        SetStatus(1, 0);
        Assert.Contains("resume them first", Probe().Check());
        SetStatus(0, 0);

        _fake.Registry.CreateKey(RegHive.HKLM, UpdatePauseProbe.MdmUpdateKey);
        Assert.Contains("(MDM)", Probe().Check());

        _fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID", RegValue.String("Core"));
        Assert.Contains("Windows Home", Probe().Check());
    }

    [Fact]
    public void An_open_session_and_a_running_change_are_refused()
    {
        using var held = Assert.IsType<LeaseResult.Acquired>(_lease.TryAcquire(new LeaseRequest("app", LeasePurpose.Apply, []))).Owner;
        Assert.Contains("Another Zeroframe change is running", Probe().Check());

        TestSessions.Open(_db.Database, "s1", "service|TAILSCALE");
        Assert.Contains("Close the game first", Probe().Check());
    }

    [Fact]
    public async Task A_crashed_test_is_found_and_undone_once_its_lease_is_gone()
    {
        // The test wrote the dates, then its process died: the batch is Applied and its lease still live.
        await using var process = await LeaseProcessFixture.StartAsync(_db, _clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        _engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false });
        Assert.True(PauseWritten(UpdatePauseHandler.QualityValue));
        await process.CrashAsync();
        SessionLeftovers Find() => SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot);

        Assert.False(Find().Any);
        _clock.Advance(ChangeLease.Expiry);
        // Another program may hold the lock file the crashed test left for a moment: the expired lease then reads as live, so
        // the test seems to run and the change seems busy. Each operation runs again only while it reports that.
        var found = Eventually.WhileHeld(Find, leftovers => !leftovers.Any);
        Assert.Contains("Undo what an earlier game session or test left on first",
            Eventually.WhileHeld(Probe().Check, check => check?.StartsWith("Another Zeroframe change is running", StringComparison.Ordinal) == true));

        var undo = Eventually.WhileHeld(() => found.UndoAll(_engine, _sessions, _lease, SessionEndReason.UndoneByApp, _clock),
            result => result.Refused == LeaseHold.Busy);

        // One entry: the operation writes both dates.
        Assert.Equal((1, null), (undo.Restored, undo.Refused));
        Assert.False(Eventually.WhileHeld(Find).Any);
        AssertNothingLeft(afterCrashedChild: true);
    }

    [Fact]
    public async Task A_program_holding_the_crashed_tests_lock_file_delays_finding_it_until_it_lets_go()
    {
        await using var process = await LeaseProcessFixture.StartAsync(_db, _clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        _engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false });
        await process.CrashAsync();
        _clock.Advance(ChangeLease.Expiry);
        SessionLeftovers Find() => SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot);

        // A scanner opens the file the crashed test left: a held file is a live lease, so the test still seems to run.
        var scanner = Eventually.WhileHeld(() => new FileStream(OwnerFile, FileMode.Open, FileAccess.Read, FileShare.None));
        try
        {
            Assert.False(Find().Any);
            var timeout = Assert.Throws<TimeoutException>(() => Eventually.WhileHeld(Find, found => !found.Any, TimeSpan.FromMilliseconds(300)));
            Assert.Contains(nameof(SessionLeftovers), timeout.Message);

            var release = Task.Run(async () =>
            {
                await Task.Delay(TimeSpan.FromMilliseconds(200));
                scanner.Dispose();
            });
            Assert.True(Eventually.WhileHeld(Find, found => !found.Any).Any);
            await release;
        }
        finally
        {
            scanner.Dispose();
        }
    }

    [Fact]
    public async Task A_test_a_restart_ended_is_found_while_its_lease_is_still_live()
    {
        await using var process = await LeaseProcessFixture.StartAsync(_db, _clock.GetUtcNow(), new LeaseRequest("probe", LeasePurpose.Probe, []));
        var batch = _engine.Apply([SessionCatalog.Default.PauseTestTweak()], new ApplyOptions { Kind = BatchKind.Probe, CreateRestorePoint = false }).BatchId;
        // Windows started when the test last renewed its lease: the test may run in this boot still.
        _session.Boot.LastBootUpTime = _clock.GetUtcNow();
        Assert.False(SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot).Any);

        // Windows restarted a minute after the last renewal: the test died with it, though its lease has a minute left.
        await process.CrashAsync();
        _clock.Advance(TimeSpan.FromMinutes(1));
        _session.Boot.LastBootUpTime = _clock.GetUtcNow();

        Assert.NotNull(_lease.Current());
        Assert.Equal(batch, Assert.Single(SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot).Batches).Id);
    }

    [Fact]
    public void A_dead_services_session_is_undone_and_ended_by_the_app()
    {
        _fake.Services.State["Tailscale"] = new ServiceState(ServiceStart.Automatic, Running: true);
        var valorant = SessionCatalog.Default.Game("valorant")!;
        _sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), new Dictionary<string, IReadOnlySet<string>>
        {
            [SessionCatalog.Tailscale] = SessionResources.Keys(new ServiceStopOp { Name = "Tailscale" }),
        });
        _engine.Apply(SessionCatalog.Default.Tweaks(valorant, [SessionCatalog.Tailscale]),
            new ApplyOptions { Kind = BatchKind.Session, SessionId = "s1", CreateRestorePoint = false });
        Assert.False(_fake.Services.State["Tailscale"].Running);

        var found = SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot);
        var undo = found.UndoAll(_engine, _sessions, _lease, SessionEndReason.UndoneByApp, _clock);

        Assert.Equal(1, undo.Restored);
        Assert.True(_fake.Services.State["Tailscale"].Running);
        Assert.Equal(SessionEndReason.UndoneByApp, _sessions.Load("s1")!.EndReason);
        Assert.Empty(_journal.SessionClaims());
    }

    [Fact]
    public void Leftovers_are_refused_while_another_change_runs()
    {
        using var held = Assert.IsType<LeaseResult.Acquired>(_lease.TryAcquire(new LeaseRequest("app", LeasePurpose.Apply, []))).Owner;

        var undo = SessionLeftovers.Find(_journal, _sessions, _lease, _session.Boot).UndoAll(_engine, _sessions, _lease, SessionEndReason.Uninstall, _clock);

        Assert.NotNull(undo.Refused);
    }

    /// <summary>Reports on the calling thread, unlike <see cref="Progress{T}"/>.</summary>
    private sealed class SyncProgress<T>(Action<T> report) : IProgress<T>
    {
        public void Report(T value) => report(value);
    }
}
