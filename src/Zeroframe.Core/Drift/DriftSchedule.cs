using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Drift;

/// <summary>
/// When Zeroframe's service runs DriftGuard (design §3.1): <see cref="BootDelay"/> after the service starts, so it doesn't
/// compete with signing in; then every <see cref="Every"/>. Never while a game session is open or within
/// <see cref="QuietAfterSession"/> of its end. The first run is tagged <see cref="DriftTrigger.WindowsUpdate"/> when Windows'
/// build or monthly revision changed since the last first run (setting <see cref="LastBuildKey"/>): quality and feature
/// updates finish at a restart, so this catches both without asking Windows Update.
/// </summary>
public sealed class DriftSchedule
{
    public static readonly TimeSpan BootDelay = TimeSpan.FromMinutes(2);
    public static readonly TimeSpan Every = TimeSpan.FromHours(6);
    public static readonly TimeSpan QuietAfterSession = TimeSpan.FromMinutes(5);
    /// <summary>How soon a run that was skipped (a busy lease, a game) or stopped is tried again.</summary>
    public static readonly TimeSpan Retry = TimeSpan.FromMinutes(5);

    /// <summary>The <see cref="OsBuild"/> of the last boot that DriftGuard checked.</summary>
    public const string LastBuildKey = "driftGuard.lastBuild";

    private readonly SettingsStore _settings;
    private readonly OsBuild _build;
    private readonly bool _updated;
    private bool _bootDone;
    private DateTimeOffset _next;

    public DriftSchedule(SettingsStore settings, IBootInfo boot, DateTimeOffset serviceStarted)
    {
        _settings = settings;
        _build = boot.Build;
        _updated = settings.Get<OsBuild>(LastBuildKey) is { } last && last != _build;
        _next = serviceStarted + BootDelay;
    }

    /// <summary>The run due now, by what started it; null when none is.</summary>
    /// <param name="sessionEndedAt">When the last game session ended, if one did since the service started.</param>
    public DriftTrigger? Due(DateTimeOffset now, bool sessionOpen, DateTimeOffset? sessionEndedAt)
    {
        if (sessionOpen || now < _next || (sessionEndedAt is { } ended && now < ended + QuietAfterSession))
            return null;
        return _bootDone ? DriftTrigger.Timer : _updated ? DriftTrigger.WindowsUpdate : DriftTrigger.Boot;
    }

    /// <summary>After a scheduled run: the next is <see cref="Every"/> later when it finished, or <see cref="Retry"/> later when it didn't.</summary>
    public void Ran(DateTimeOffset at, DriftRunOutcome outcome)
    {
        if (outcome != DriftRunOutcome.Done)
        {
            _next = at + Retry;
            return;
        }
        if (!_bootDone)
        {
            _bootDone = true;
            _settings.Set(LastBuildKey, _build);
        }
        _next = at + Every;
    }
}
