using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Cli;

/// <summary>
/// What a command needs, created on first use: hardware detection runs WMI queries, and the
/// database lives in an admin-only folder.
/// </summary>
internal sealed class Session
{
    /// <summary>The name the CLI's runs take the change lease under.</summary>
    public const string LeaseHolder = "cli";

    private readonly Lazy<TweakCatalog> _catalog;
    private readonly Lazy<PlatformContext> _platform;
    private readonly Lazy<ZeroframeDatabase> _database;
    private readonly Func<IScanSources> _scanSources;
    private readonly IBootInfo _boot;
    private readonly Lazy<OtherAccount?> _otherAccount;
    private readonly Func<Action<ChangeWriteStatus>, IChangeLog>? _changeLogFactory;
    private readonly IRegistryBackups? _backups;
    private readonly INvidiaProfiles? _nvidia;
    private IReadOnlyList<GameSettingsFolder>? _gameSettingsFolders;
    private string? _captureFolder;
    private IChangeLog? _changeLog;

    public Session()
        : this(WindowsPlatform.Create, WindowsPlatform.IsElevated(), () => new ZeroframeDatabase(ZeroframeDatabase.DefaultPath, secure: true),
            () => new WindowsScanSources(), new WindowsBootInfo(new WindowsRegistry()), WindowsAccounts.OtherAccount,
            unavailable => JsonChangeLog.Create(ChangeProcess.Cli, unavailable: unavailable), new WindowsRegistryBackups(),
            new WindowsNvidiaProfiles())
    {
    }

    /// <summary>A session on other parts than this PC's, for tests; diagnostics stay off unless a factory is supplied.</summary>
    /// <param name="backups">The registry backups' folders; the platform's when null.</param>
    /// <param name="nvidia">The NVIDIA driver profiles; the platform's when null.</param>
    internal Session(Func<PlatformContext> platform, bool elevated, Func<ZeroframeDatabase> database, Func<IScanSources> scanSources, IBootInfo boot,
        Func<OtherAccount?> otherAccount, Func<Action<ChangeWriteStatus>, IChangeLog>? changeLogFactory = null, IRegistryBackups? backups = null,
        INvidiaProfiles? nvidia = null, TweakCatalog? catalog = null)
    {
        _catalog = new(() => catalog ?? TweakCatalog.LoadEmbedded());
        _platform = new(platform);
        IsElevated = elevated;
        _database = new(() => Opened(database()));
        _scanSources = scanSources;
        _boot = boot;
        _otherAccount = new(otherAccount);
        _changeLogFactory = changeLogFactory;
        _backups = backups;
        _nvidia = nvidia;
    }

    public TweakCatalog Catalog => _catalog.Value;

    public bool IsElevated { get; }

    public PlatformContext Platform => _platform.Value;

    /// <summary>The registry backups' folders, without the hardware detection the platform runs.</summary>
    public IRegistryBackups Backups => _backups ?? Platform.Backups;

    /// <summary>The NVIDIA driver profiles, without the hardware detection the platform runs when available on its own.</summary>
    public INvidiaProfiles Nvidia => _nvidia ?? Platform.Nvidia;

    /// <summary>The account the CLI runs as when it isn't the signed-in user's (<see cref="Core.Engine.OtherAccount"/>); null as usual.</summary>
    public OtherAccount? OtherAccount => _otherAccount.Value;

    /// <summary>
    /// Each game's settings folder in the %LOCALAPPDATA% of the account the CLI runs as, as the Host's
    /// HostServices.GameSettingsFolders; tests point them at folders of their own.
    /// </summary>
    public IReadOnlyList<GameSettingsFolder> GameSettingsFolders
    {
        get => _gameSettingsFolders ??= GameModules.SettingsFolders();
        init => _gameSettingsFolders = value;
    }

    /// <summary>A new checklist source per checklist, as the Host's HostServices.ChecklistSources; tests pass fakes.</summary>
    public Func<IChecklistSources> ChecklistSources { get; init; } = () => new WindowsChecklistSources();

    /// <summary>
    /// The PCI devices <c>zeroframe drivers</c> lists interrupts of, read on their own: the report doesn't wait on, or fail
    /// with, the platform's fact detection (<see cref="Platform"/>). Tests pass fakes.
    /// </summary>
    public Func<IPciDevices> PciDevices { get; init; } = () => new WindowsPciDevices();

    /// <summary>
    /// Where "zeroframe &lt;id&gt; capture" saves the settings that "diff" compares with (<see cref="CaptureFile"/>), beside
    /// the account's own.
    /// </summary>
    public string CaptureFolder
    {
        get => _captureFolder ??= Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Zeroframe");
        init => _captureFolder = value;
    }

    /// <summary>The game's capture in <see cref="CaptureFolder"/>: <c>&lt;id&gt;-capture.json</c>.</summary>
    public string CaptureFile(IGameModule game) => Path.Combine(CaptureFolder, $"{game.Id}-capture.json");

    public ZeroframeDatabase Database
    {
        get
        {
            RequireAdmin();
            return _database.Value;
        }
    }

    public SettingsStore Settings => new(Database);

    /// <summary>A new scan source per scan.</summary>
    public IScanSources ScanSources() => _scanSources();

    public void RequireAdmin()
    {
        if (!IsElevated)
            throw new NeedsAdminException();
    }

    /// <summary>
    /// An engine that only reads state. When elevated and <paramref name="readJournal"/> is true, it reads the undo journal
    /// through <see cref="ReadOnlyJournal"/> so checks like <see cref="TweakEngine.MadeElsewhere"/> match the app without
    /// risking writes; otherwise it uses <see cref="ReadOnlyJournal.Empty"/>.
    /// </summary>
    public TweakEngine ReadEngine(bool readJournal = true) =>
        new(Platform, readJournal && IsElevated ? OpenReadJournal() : ReadOnlyJournal.Empty, catalog: Catalog);

    /// <summary>
    /// An engine whose journal leaves alone what a game session holds of <paramref name="hold"/>'s run, and which leaves out
    /// per-user changes when the CLI runs as another account than the signed-in user's.
    /// </summary>
    public TweakEngine Engine(LeaseHold hold) =>
        new(Platform, hold.Journal(new SqliteJournalStore(Database)), catalog: Catalog,
            changeLog: _changeLog ??= _changeLogFactory?.Invoke(static _ => CliOutput.Error.WriteLine("Change log unavailable; undo history is separate.")))
        { OtherAccount = OtherAccount };

    private ReadOnlyJournal OpenReadJournal()
    {
        try
        {
            return new ReadOnlyJournal(new SqliteJournalStore(Database));
        }
        catch (Exception e) when (e is SqliteException or IOException or InvalidDataException or UnauthorizedAccessException)
        {
            return ReadOnlyJournal.Empty;
        }
    }

    /// <summary>The saved selection, or the default one when nothing is saved or the database needs admin.</summary>
    public (Selection Selection, string Source) LoadSelection()
    {
        if (!IsElevated)
            return (new Selection(), "default (run as admin to use your saved selection)");
        return SavedSelection() is { } saved
            ? (saved, "saved")
            : (new Selection(), "default");
    }

    /// <summary>The saved selection, in this version's terms; null when none is saved.</summary>
    public Selection? SavedSelection() =>
        Settings.Get<Selection>(SettingsStore.SelectionKey) is { } saved ? SelectionEditor.Upgrade(saved) : null;

    /// <summary>
    /// Saves the selection, as every CLI command that changes it does: without the ids this version has no tweak for, such
    /// as an earlier version's pick of Microsoft Edge (<see cref="SelectionEditor.Clean"/>).
    /// </summary>
    public void SaveSelection(Selection selection) => Settings.Set(SettingsStore.SelectionKey, SelectionEditor.Clean(selection, Catalog));

    /// <summary>
    /// What every admin command does first, as it opens the database: says when the CLI runs as another account than the
    /// signed-in user's, links older batches to this account, so the service's DriftGuard knows whose profile their per-user
    /// changes are in (critique M10), and says when game session changes are still on with no service running to undo them.
    /// </summary>
    private ZeroframeDatabase Opened(ZeroframeDatabase database)
    {
        if (OtherAccount is { } other)
            CliOutput.Error.WriteLine(other.Notice);
        var journal = new SqliteJournalStore(database);
        journal.AdoptCurrentUser();
        var leftovers = SessionLeftovers.Find(journal, new SqliteSessionStore(database), new ChangeLease(database), _boot);
        // The platform only then: reading the service takes the WMI queries every other admin command may not need.
        if (leftovers.Any && Platform.Services.Get(SessionLeftovers.ServiceName)?.Running != true)
            CliOutput.Error.WriteLine($"Game session changes are still on, and Zeroframe's service isn't running to undo them. Undo them with "
                + $"sc start {SessionLeftovers.ServiceName} (the service undoes them as it starts), the app's \"Undo session changes\", or zeroframe uninstall.");
        return database;
    }
}
