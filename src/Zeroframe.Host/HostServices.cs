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
    private IRegistryBackups? _backups;
    private IReadOnlySet<string>? _facts;
    private IRegistry? _registry;
    private IProcesses? _processes;

    /// <summary>A platform per unit of work (an evaluation, run, undo, scan or build): the Windows one caches what it read.</summary>
    public required Func<PlatformContext> Platform { get; init; }

    /// <summary>The registry backups' folders, without constructing a full platform context; falls back to <see cref="Platform"/> when unset.</summary>
    public IRegistryBackups Backups
    {
        get => _backups ?? Platform().Backups;
        init => _backups = value;
    }

    /// <summary>Hardware and installed-game facts cached at startup, without re-reading G-SYNC; falls back to <see cref="Platform"/> when unset.</summary>
    public IReadOnlySet<string> Facts
    {
        get => _facts ?? Platform().Facts;
        init => _facts = value;
    }

    /// <summary>Registry access for lightweight reads without constructing a full platform context; falls back to <see cref="Platform"/> when unset.</summary>
    public IRegistry Registry
    {
        get => _registry ?? Platform().Registry;
        init => _registry = value;
    }

    /// <summary>Process snapshot access for lightweight checks without constructing a full platform context; falls back to <see cref="Platform"/> when unset.</summary>
    public IProcesses Processes
    {
        get => _processes ?? Platform().Processes;
        init => _processes = value;
    }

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
        var registry = new WindowsRegistry();
        // The facts are detected once: the WMI queries take seconds. Each platform reads G-SYNC again, which the user
        // switches in the NVIDIA app while the window is open.
        var facts = WindowsPlatform.DetectFacts(registry);
        var elevated = WindowsPlatform.IsElevated();
        return new HostServices
        {
            Platform = () => WindowsPlatform.Create(facts, appxTiming: readTiming),
            Backups = new WindowsRegistryBackups(),
            Facts = facts,
            Registry = registry,
            Processes = new WindowsProcesses(),
            Catalog = TweakCatalog.LoadEmbedded(),
            Checklist = ChecklistCatalog.LoadEmbedded(),
            System = new WindowsSystemReader(registry),
            ScanSources = () => new WindowsScanSources(),
            ChecklistSources = () => new WindowsChecklistSources(),
            GameSettingsFolders = GameModules.SettingsFolders(),
            Elevated = elevated,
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
