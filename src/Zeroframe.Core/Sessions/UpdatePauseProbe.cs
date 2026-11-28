using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Sessions;

public enum ProbePhase
{
    /// <summary>The pause dates are written; Windows is being watched for them.</summary>
    Waiting,
    /// <summary>The dates were deleted; Windows is being watched for the pause to end.</summary>
    Resuming,
}

/// <summary>One reading of Windows' pause state during the test.</summary>
/// <param name="Quality">PausedQualityStatus: 0 not paused, 1 paused, 2 expired; null when unread.</param>
/// <param name="Feature">PausedFeatureStatus, the same way.</param>
public sealed record ProbeStep(ProbePhase Phase, int? Quality, int? Feature, TimeSpan Elapsed);

/// <summary>
/// The Windows Update pause test the user runs once on their PC before a game session may pause updates (the user's decision
/// Q2): it writes exactly the session's pause (the two Policy CSP start dates, nothing else: never a deferral), watches
/// Windows' own readback of it (UpdatePolicy\Settings PausedQualityStatus and PausedFeatureStatus, documented as 0 not paused,
/// 1 paused, 2 expired) for up to <see cref="Window"/>, then undoes itself, also when cancelled or failing, and watches the
/// pause end. It never calls the Windows Update agent, never searches and never runs gpupdate. The outcome is saved under
/// <see cref="SettingsStore.UpdatePauseTestKey"/>; a pass on this Windows build is what lets the session's pause be switched on.
/// https://learn.microsoft.com/en-us/windows/deployment/update/waas-configure-wufb
/// </summary>
public sealed class UpdatePauseProbe(TweakEngine engine, PlatformContext platform, ChangeLease lease, ISessionStore sessions,
    SettingsStore settings, IBootInfo boot, TimeProvider? time = null, IChangeLog? changeLog = null)
{
    public static readonly TimeSpan Every = TimeSpan.FromSeconds(5);
    public static readonly TimeSpan Window = TimeSpan.FromMinutes(10);

    internal const string StatusKey = @"SOFTWARE\Microsoft\WindowsUpdate\UpdatePolicy\Settings";
    internal const string QualityStatus = "PausedQualityStatus";
    internal const string FeatureStatus = "PausedFeatureStatus";
    /// <summary>Where an MDM such as Intune puts its Update policies: such a PC's updates are its organization's.</summary>
    internal const string MdmUpdateKey = @"SOFTWARE\Microsoft\PolicyManager\current\device\Update";
    private const string CurrentVersion = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    private const int Paused = 1;

    private readonly TimeProvider _time = time ?? TimeProvider.System;

    /// <summary>Waits between readings; tests move their clock instead.</summary>
    internal Func<TimeSpan, CancellationToken, Task>? Delay { get; init; }

    private IRegistry Registry => platform.Registry;

    /// <summary>Why the test can't run now, as a sentence for the user; null when it can.</summary>
    public string? Check()
    {
        if (!platform.IsElevated)
            return "Run Zeroframe as administrator to test this.";
        if (!PolicyEdition(Edition()))
            return "Windows Home doesn't pause updates by policy; the test needs Pro, Enterprise or Education.";
        if (sessions.OpenSessions().Count > 0)
            return "Close the game first: a game session is open.";
        var journal = engine.Journal;
        if (journal.ListOf(BatchKind.Session).Concat(journal.ListOf(BatchKind.Probe)).Any(b => b.Active > 0))
            return "Undo what an earlier game session or test left on first.";
        if (UpdatePauseHandler.Values(new UpdatePauseOp()).Any(name => Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, name) is not null))
            return "A Windows Update pause is set by policy already; Zeroframe never changes one it didn't make.";
        if (Registry.KeyExists(RegHive.HKLM, MdmUpdateKey))
            return "An organization manages this PC's updates (MDM), so the test can't tell what a pause does here.";
        if (Status(QualityStatus) == Paused || Status(FeatureStatus) == Paused)
            return "Updates are paused in Settings now: resume them first, then test.";
        if (lease.Current() is { } held)
            return $"Another Zeroframe change is running ({held.Purpose}); test again when it ends.";
        return null;
    }

    /// <exception cref="InvalidOperationException">The test can't run now (<see cref="Check"/>), or the lease was taken meanwhile.</exception>
    /// <exception cref="OperationCanceledException">Cancelled: the pause was undone, and nothing is recorded.</exception>
    public async Task<UpdatePauseTest> RunAsync(IProgress<ProbeStep>? progress, CancellationToken cancellation)
    {
        if (Check() is { } refused)
            throw new InvalidOperationException(refused);
        var tweak = SessionCatalog.Default.PauseTestTweak();
        var started = _time.GetUtcNow();
        var build = boot.Build;
        var edition = Edition();
        var owner = lease.TryAcquire(new LeaseRequest("probe", LeasePurpose.Probe, SessionResources.Keys(tweak.Operations))) switch
        {
            LeaseResult.Acquired acquired => acquired.Owner,
            _ => throw new InvalidOperationException("Another Zeroframe change started; test again when it ends."),
        };

        try
        {
            var quality = new Readings(Status(QualityStatus));
            var feature = new Readings(Status(FeatureStatus));
            var waited = TimeSpan.Zero;
            var undone = false;
            // Apply can throw after persisting a mutation, before it returns the batch identity needed by cleanup.
            string? batchId = TweakEngine.NewBatchId(_time);
            try
            {
                var applied = engine.Apply([tweak], new ApplyOptions
                {
                    Kind = BatchKind.Probe, RunKind = ChangeRunKind.Probe, CreateRestorePoint = false, RequireRestorePoint = false,
                    BatchId = batchId,
                });
                batchId = applied.BatchId;
                if (batchId is not null && applied.Tweaks is [{ Error: null, Skipped: null }])
                    waited = await Watch(ProbePhase.Waiting, owner, quality, feature, both => both == (Paused, Paused), progress, cancellation);
            }
            finally
            {
                // Also on cancel or failure: the test never leaves the pause on. A crash leaves a probe batch to undo, which
                // SessionLeftovers finds.
                undone = batchId is null || Undo(batchId);
            }

            await Watch(ProbePhase.Resuming, owner, quality, feature, both => both.Item1 != Paused && both.Item2 != Paused, progress, cancellation,
                after: true);
            var result = new UpdatePauseTest(started, build.CurrentBuild, build.Ubr, edition, Verdict(undone, quality, feature),
                quality.Record(), feature.Record(), (int)waited.TotalSeconds, "REG_SZ");
            settings.Set(SettingsStore.UpdatePauseTestKey, result);
            return result;
        }
        finally
        {
            owner.Dispose();
        }
    }

    /// <summary>Undoes the probe's batch; false when something of it is still on.</summary>
    private bool Undo(string batchId)
    {
        var reverting = false;
        try
        {
            if (engine.Journal.Load(batchId) is not { } batch)
                return true;
            reverting = true;
            return engine.Revert(batch, new RevertOptions
            {
                SessionUndo = true, SkipChanged = true, RunKind = ChangeRunKind.Probe,
            }).Errors.Count == 0;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // Engine exceptions already have their own terminal diagnostic; journal-load failures do not.
            if (!reverting)
                WriteCleanupFailure(batchId, e.HResult);
            return false;
        }
    }

    private void WriteCleanupFailure(string batchId, int errorCode)
    {
        if (changeLog is null)
            return;
        var value = new ChangeEvent(batchId, BatchKind.Probe, ChangeRunKind.Probe, ChangeEventKind.Revert,
            ChangeOutcome.Failed, null, new ChangeDiagnostic(ChangeMessage.ProbeCleanupFailed, errorCode), null);
        try
        {
            // This is the probe's only direct write; engine apply/undo each retain their own failure suppression.
            changeLog.TryWrite(in value);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // Neither a failed diagnostic nor failed cleanup may replace the original cancellation/apply exception.
        }
    }

    /// <summary>Reads every <see cref="Every"/> until <paramref name="done"/> holds or <see cref="Window"/> passes; returns the time waited.</summary>
    private async Task<TimeSpan> Watch(ProbePhase phase, ChangeLeaseOwner owner, Readings quality, Readings feature, Func<(int?, int?), bool> done,
        IProgress<ProbeStep>? progress, CancellationToken cancellation, bool after = false)
    {
        var waited = TimeSpan.Zero;
        var renewed = TimeSpan.Zero;
        while (waited < Window)
        {
            await (Delay?.Invoke(Every, cancellation) ?? Task.Delay(Every, _time, cancellation));
            waited += Every;
            if (waited - renewed >= ChangeLease.RenewEvery)
            {
                owner.Renew();
                renewed = waited;
            }
            var now = (Status(QualityStatus), Status(FeatureStatus));
            quality.Add(now.Item1, after);
            feature.Add(now.Item2, after);
            progress?.Report(new ProbeStep(phase, now.Item1, now.Item2, waited));
            if (done(now))
                break;
        }
        return waited;
    }

    /// <summary>
    /// Stuck when the pause outlived the undo (the user resumes it in Settings); pass when Windows paused both and ended both
    /// after; fail when it never paused either through the whole window, every reading made; inconclusive otherwise.
    /// </summary>
    private static UpdatePauseTestResult Verdict(bool undone, Readings quality, Readings feature)
    {
        if (!undone || quality.After == Paused || feature.After == Paused)
            return UpdatePauseTestResult.Stuck;
        if (quality.During == Paused && feature.During == Paused && quality.After is not null && feature.After is not null)
            return UpdatePauseTestResult.Pass;
        if (quality.OnlyZero && feature.OnlyZero)
            return UpdatePauseTestResult.Fail;
        return UpdatePauseTestResult.Inconclusive;
    }

    /// <summary>One status's readings: the first, the last while paused, the last after the undo.</summary>
    private sealed class Readings(int? before)
    {
        public int? During { get; private set; }
        public int? After { get; private set; }
        /// <summary>Every reading while paused read 0, and there was one.</summary>
        public bool OnlyZero { get; private set; }
        private bool _readDuring;

        public void Add(int? value, bool after)
        {
            if (after)
            {
                After = value;
                return;
            }
            OnlyZero = (OnlyZero || !_readDuring) && value == 0;
            _readDuring = true;
            During = value;
        }

        public PauseStatusReadings Record() => new(before, During, After);
    }

    private int? Status(string name)
    {
        try
        {
            return Registry.Get(RegHive.HKLM, StatusKey, name)?.ToNative() is uint value ? (int)value : null;
        }
        catch (Exception e) when (e is UnauthorizedAccessException or System.Security.SecurityException or IOException)
        {
            return null;
        }
    }

    private string Edition() => Registry.Get(RegHive.HKLM, CurrentVersion, "EditionID")?.ToNative() as string ?? "";

    /// <summary>The editions the Policy CSP's pause applies to: Pro, Enterprise and Education, with their variants.</summary>
    internal static bool PolicyEdition(string edition) =>
        new[] { "Professional", "Enterprise", "Education", "IoTEnterprise", "ServerRdsh" }.Any(e => edition.StartsWith(e, StringComparison.OrdinalIgnoreCase));
}
