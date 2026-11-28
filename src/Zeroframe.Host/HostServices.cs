using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;

namespace Zeroframe.Host;

/// <summary>What the overview reads about Windows itself, beyond the checklist's sources.</summary>
public interface ISystemReader
{
    OsInfo Os();

    IReadOnlyList<GpuInfo> Gpus();

    /// <summary>Memory integrity runs now; null when Windows doesn't say.</summary>
    bool? MemoryIntegrityRunning();
}

/// <summary>Everything the host reads and changes the PC through. <see cref="Create"/> gives this PC's.</summary>
public sealed class HostServices
{
    /// <summary>A platform per unit of work (an evaluation, run, undo, scan or build): the Windows one caches what it read.</summary>
    public required Func<PlatformContext> Platform { get; init; }

    public required TweakCatalog Catalog { get; init; }

    public required ChecklistCatalog Checklist { get; init; }

    public required ISystemReader System { get; init; }

    /// <summary>A new scan source per scan.</summary>
    public required Func<IScanSources> ScanSources { get; init; }

    /// <summary>A new checklist source per build: the Windows one caches what it read.</summary>
    public required Func<IChecklistSources> ChecklistSources { get; init; }

    /// <summary>Each game's settings folder in the profile of the account the host runs as (<see cref="GameModules.SettingsFolders"/>).</summary>
    public required IReadOnlyList<GameSettingsFolder> GameSettingsFolders { get; init; }

    /// <summary>Running as admin: the database, and every change, need it.</summary>
    public required bool Elevated { get; init; }

    /// <summary>
    /// The app runs as another account than the user signed in to its session (UAC's prompt for an administrator's
    /// password): its changes leave the user's own settings out. Null as usual.
    /// </summary>
    public OtherAccount? OtherAccount { get; init; }

    /// <summary>Opens the database; called only when elevated, once it succeeds.</summary>
    public required Func<ZeroframeDatabase> Database { get; init; }

    /// <summary>Asks Windows to restart now; throws Win32Exception when Windows refuses. Tests pass a fake.</summary>
    public required Action Restart { get; init; }

    /// <summary>Best-effort diagnostics only; the journal remains the undo authority. Null keeps injected hosts log-free.</summary>
    public IChangeLog? ChangeLog { get; init; }

    public TimeProvider Time { get; init; } = TimeProvider.System;

    public static HostServices Create(Action<ChangeWriteStatus>? changeLogUnavailable = null, Action<string>? readTiming = null)
    {
        var platform = WindowsPlatform.Create();
        return new HostServices
        {
            // The facts are detected once: the WMI queries take seconds. Each platform reads G-SYNC again, which the user
            // switches in the NVIDIA app while the window is open.
            Platform = () => WindowsPlatform.Create(platform.Facts, appxTiming: readTiming),
            Catalog = TweakCatalog.LoadEmbedded(),
            Checklist = ChecklistCatalog.LoadEmbedded(),
            System = new WindowsSystemReader(platform.Registry),
            ScanSources = () => new WindowsScanSources(),
            ChecklistSources = () => new WindowsChecklistSources(),
            GameSettingsFolders = GameModules.SettingsFolders(),
            Elevated = platform.IsElevated,
            OtherAccount = WindowsAccounts.OtherAccount(),
            Database = () => new ZeroframeDatabase(ZeroframeDatabase.DefaultPath, secure: true),
            Restart = WindowsRestart.Now,
            ChangeLog = JsonChangeLog.Create(ChangeProcess.App, unavailable: changeLogUnavailable),
        };
    }

    private sealed class WindowsSystemReader(IRegistry registry) : ISystemReader
    {
        public OsInfo Os() => WindowsSystemInfo.Os(registry);

        public IReadOnlyList<GpuInfo> Gpus() => WindowsSystemInfo.Gpus();

        public bool? MemoryIntegrityRunning() => WindowsSystemInfo.MemoryIntegrityRunning();
    }
}
