//! Lazy CLI session state, admin database bootstrap, and error-to-exit-code mapping.
//! Faithful Rust port of `Zeroframe.Cli/Session.cs` and `Zeroframe.Cli/Program.cs` error handling.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use zeroframe_core::catalog::{Selection, SelectionEditor, TweakCatalog};
use zeroframe_core::engine::{
    ChangeLog, ChangeProcess, JournalStore, OtherAccount, ReadOnlyJournal, TweakEngine,
};
use zeroframe_core::games::{GameModule, GameModules, GameSettingsFolder};
use zeroframe_core::model::{Clock, SystemClock};
use zeroframe_core::platform::{
    BootInfo, ChecklistSources, NvidiaProfiles, PciDevices, PlatformContext, PlatformError,
    PlatformResult, RegistryBackups, ScanSources,
};
use zeroframe_core::sessions::{
    ChangeRefusedError, LeaseHold, SessionLeftovers, SqliteSessionStore,
};
use zeroframe_core::storage::{
    ChangeLease, DatabaseError, JsonChangeLog, SELECTION_KEY, SQLITE_BUSY, SQLITE_CANTOPEN,
    SQLITE_CORRUPT, SQLITE_FULL, SQLITE_LOCKED, SQLITE_NOTADB, SQLITE_PERM, SQLITE_READONLY,
    SettingsStore, SqliteError, SqliteJournalStore, UnavailableCallback, ZeroframeDatabase,
};

use crate::command_line::{NeedsAdminError, UsageError};
use crate::printable::PrintableWriter;
use crate::save_file::{NewFileError, SaveFileError};

/// Typed CLI error mapped to exit codes `1` (runtime/admin/storage/refusal) or `2` (usage).
#[derive(Debug)]
pub enum CliError {
    Usage(UsageError),
    NeedsAdmin,
    Sqlite(SqliteError),
    Database(DatabaseError),
    Io(io::Error),
    InvalidData(String),
    ChangeRefused(ChangeRefusedError),
    Platform(PlatformError),
    Other(String),
}

impl CliError {
    pub fn usage(msg: impl Into<String>) -> Self {
        Self::Usage(UsageError::new(msg))
    }

    pub fn invalid_data(msg: impl Into<String>) -> Self {
        Self::InvalidData(msg.into())
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(e) => write!(f, "{e}"),
            Self::NeedsAdmin => write!(f, "{NeedsAdminError}"),
            Self::Sqlite(e) => f.write_str(&sqlite_error_message(e.primary_code())),
            Self::Database(DatabaseError::Sqlite(e)) => {
                f.write_str(&sqlite_error_message(e.primary_code()))
            }
            Self::Database(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::InvalidData(m) => f.write_str(m),
            Self::ChangeRefused(e) => f.write_str(&e.message),
            Self::Platform(e) => write!(f, "{e}"),
            Self::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CliError {}

impl From<UsageError> for CliError {
    fn from(value: UsageError) -> Self {
        Self::Usage(value)
    }
}

impl From<NeedsAdminError> for CliError {
    fn from(_: NeedsAdminError) -> Self {
        Self::NeedsAdmin
    }
}

impl From<SqliteError> for CliError {
    fn from(value: SqliteError) -> Self {
        Self::Sqlite(value)
    }
}

impl From<DatabaseError> for CliError {
    fn from(value: DatabaseError) -> Self {
        Self::Database(value)
    }
}

impl From<io::Error> for CliError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<ChangeRefusedError> for CliError {
    fn from(value: ChangeRefusedError) -> Self {
        Self::ChangeRefused(value)
    }
}

impl From<PlatformError> for CliError {
    fn from(value: PlatformError) -> Self {
        Self::Platform(value)
    }
}

impl From<SaveFileError> for CliError {
    fn from(value: SaveFileError) -> Self {
        match value {
            SaveFileError::AlreadyExists(path) => {
                Self::Usage(UsageError::new(SaveFileError::exists_message(&path)))
            }
            SaveFileError::Io(e) => Self::Io(e),
        }
    }
}

impl From<NewFileError> for CliError {
    fn from(value: NewFileError) -> Self {
        match value {
            NewFileError::Usage(u) => Self::Usage(u),
            NewFileError::Io(e) => Self::Io(e),
        }
    }
}

/// Concise, actionable message for a SQLite storage failure without raw SQL or stack traces.
pub fn sqlite_error_message(code: i32) -> String {
    match code {
        SQLITE_BUSY | SQLITE_LOCKED => {
            "Zeroframe's data file is busy. Close any other Zeroframe window or wait a moment, then try again."
                .to_string()
        }
        SQLITE_PERM | SQLITE_READONLY | SQLITE_CANTOPEN => {
            r"Can't open Zeroframe's data file. Check permissions on %ProgramData%\Zeroframe and try again."
                .to_string()
        }
        SQLITE_FULL => {
            "Can't write to Zeroframe's data file because the disk is full. Free some space and try again."
                .to_string()
        }
        SQLITE_CORRUPT | SQLITE_NOTADB => {
            r"Zeroframe's data file is damaged or unreadable. Check %ProgramData%\Zeroframe\zeroframe.db before making further changes."
                .to_string()
        }
        _ => format!(
            r"Can't read or write Zeroframe's data file (storage error {code}). Check %ProgramData%\Zeroframe and try again."
        ),
    }
}

pub type CliResult<T> = Result<T, CliError>;

pub type PlatformFactory = Box<dyn FnMut() -> PlatformResult<PlatformContext>>;
pub type DatabaseFactory = Box<dyn FnMut() -> Result<Arc<ZeroframeDatabase>, DatabaseError>>;
pub type ScanSourcesFactory = Box<dyn FnMut() -> Box<dyn ScanSources>>;
pub type ChecklistSourcesFactory = Box<dyn FnMut() -> Box<dyn ChecklistSources>>;
pub type PciDevicesFactory = Box<dyn FnMut() -> Box<dyn PciDevices>>;
pub type OtherAccountFactory = Box<dyn FnMut() -> Option<OtherAccount>>;
pub type ChangeLogFactory = Box<dyn FnMut(UnavailableCallback) -> Arc<dyn ChangeLog>>;
pub type RestartWindowsFn = Box<dyn FnMut() -> PlatformResult<()>>;

/// Lazy CLI execution session matching `Zeroframe.Cli/Session.cs`.
pub struct Session {
    catalog: Option<Arc<TweakCatalog>>,
    platform_factory: PlatformFactory,
    platform: Option<PlatformContext>,
    is_elevated: bool,
    database_factory: DatabaseFactory,
    database: Option<Arc<ZeroframeDatabase>>,
    scan_sources_factory: ScanSourcesFactory,
    checklist_sources_factory: ChecklistSourcesFactory,
    pci_devices_factory: PciDevicesFactory,
    boot: Arc<dyn BootInfo>,
    other_account_factory: OtherAccountFactory,
    other_account: Option<Option<OtherAccount>>,
    change_log_factory: Option<ChangeLogFactory>,
    change_log: Option<Arc<dyn ChangeLog>>,
    change_log_warnings: Arc<Mutex<Vec<String>>>,
    backups: Option<Arc<dyn RegistryBackups>>,
    nvidia: Option<Arc<dyn NvidiaProfiles>>,
    game_settings_folders: Option<Vec<GameSettingsFolder>>,
    capture_folder: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    machine_name: String,
    user_name: String,
    user_sid: Option<String>,
    cpu_threads: usize,
    embedded_licenses: String,
    restart_windows: RestartWindowsFn,
    exe_path: String,
}

impl Session {
    /// The name the CLI's runs take the change lease under.
    pub const LEASE_HOLDER: &'static str = "cli";

    /// Constructs a live Windows CLI session.
    #[cfg(windows)]
    pub fn live(embedded_licenses: impl Into<String>) -> Self {
        use zeroframe_win::{
            accounts, checklist_sources::WindowsChecklistSources, nvapi::WindowsNvidiaProfiles,
            pci_devices::WindowsPciDevices, registry::WindowsRegistry, restart,
            scan_sources::WindowsScanSources, security, windows_platform::WindowsPlatform,
            winsqlite3::WinSqliteBackend, wmi::WindowsBootInfo,
        };

        security::register_core_hooks();
        let elevated = WindowsPlatform::is_elevated();
        let exe_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| "Zeroframe.exe".to_string());

        let mut session = Self::custom(
            Box::new(|| Ok(WindowsPlatform::create())),
            elevated,
            Box::new(|| {
                let db = ZeroframeDatabase::open_default(
                    true,
                    Arc::new(WinSqliteBackend::new()),
                    Arc::new(security::WinSecureFs),
                )?;
                Ok(Arc::new(db))
            }),
            Box::new(|| Box::new(WindowsScanSources)),
            Box::new(|| Box::new(WindowsChecklistSources::new())),
            Box::new(|| Box::new(WindowsPciDevices::new())),
            Arc::new(WindowsBootInfo::new(Arc::new(WindowsRegistry::new()))),
            Box::new(accounts::other_account_for_current_process),
        );
        session.change_log_factory = Some(Box::new(|unavailable| {
            Arc::new(JsonChangeLog::create(
                ChangeProcess::Cli,
                Arc::new(security::WinSecureFs),
                None,
                Some(unavailable),
            ))
        }));
        session.backups = Some(Arc::new(security::WindowsRegistryBackups::new()));
        session.nvidia = Some(Arc::new(WindowsNvidiaProfiles));
        session.machine_name = security::machine_name();
        session.user_name = security::current_user_name();
        session.user_sid = security::current_user_sid();
        session.embedded_licenses = embedded_licenses.into();
        session.restart_windows = Box::new(restart::restart_windows_now);
        session.exe_path = exe_path;
        session
    }

    /// Constructs a customizable session for unit and integration tests.
    #[allow(clippy::too_many_arguments)]
    pub fn custom(
        platform_factory: PlatformFactory,
        is_elevated: bool,
        database_factory: DatabaseFactory,
        scan_sources_factory: ScanSourcesFactory,
        checklist_sources_factory: ChecklistSourcesFactory,
        pci_devices_factory: PciDevicesFactory,
        boot: Arc<dyn BootInfo>,
        other_account_factory: OtherAccountFactory,
    ) -> Self {
        let cpu_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let machine_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "UNKNOWN".to_string());
        let user_name = std::env::var("USERNAME").unwrap_or_else(|_| "UNKNOWN".to_string());
        Self {
            catalog: None,
            platform_factory,
            platform: None,
            is_elevated,
            database_factory,
            database: None,
            scan_sources_factory,
            checklist_sources_factory,
            pci_devices_factory,
            boot,
            other_account_factory,
            other_account: None,
            change_log_factory: None,
            change_log: None,
            change_log_warnings: Arc::new(Mutex::new(Vec::new())),
            backups: None,
            nvidia: None,
            game_settings_folders: None,
            capture_folder: None,
            clock: Arc::new(SystemClock),
            machine_name,
            user_name,
            user_sid: None,
            cpu_threads,
            embedded_licenses: String::new(),
            restart_windows: Box::new(|| {
                Err(PlatformError::other(
                    "Restart is not wired in this session.",
                ))
            }),
            exe_path: "Zeroframe.exe".to_string(),
        }
    }

    pub fn with_catalog(mut self, catalog: Arc<TweakCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub fn with_change_log_factory(mut self, factory: ChangeLogFactory) -> Self {
        self.change_log_factory = Some(factory);
        self
    }

    pub fn with_backups(mut self, backups: Arc<dyn RegistryBackups>) -> Self {
        self.backups = Some(backups);
        self
    }

    pub fn with_nvidia(mut self, nvidia: Arc<dyn NvidiaProfiles>) -> Self {
        self.nvidia = Some(nvidia);
        self
    }

    pub fn with_game_settings_folders(mut self, folders: Vec<GameSettingsFolder>) -> Self {
        self.game_settings_folders = Some(folders);
        self
    }

    pub fn with_capture_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.capture_folder = Some(folder.into());
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_identity(
        mut self,
        machine_name: impl Into<String>,
        user_name: impl Into<String>,
        user_sid: Option<String>,
    ) -> Self {
        self.machine_name = machine_name.into();
        self.user_name = user_name.into();
        self.user_sid = user_sid;
        self
    }

    pub fn with_cpu_threads(mut self, threads: usize) -> Self {
        self.cpu_threads = threads.max(1);
        self
    }

    pub fn with_embedded_licenses(mut self, licenses: impl Into<String>) -> Self {
        self.embedded_licenses = licenses.into();
        self
    }

    pub fn with_restart_windows(mut self, f: RestartWindowsFn) -> Self {
        self.restart_windows = f;
        self
    }

    pub fn with_exe_path(mut self, exe_path: impl Into<String>) -> Self {
        self.exe_path = exe_path.into();
        self
    }

    pub fn is_elevated(&self) -> bool {
        self.is_elevated
    }

    pub fn machine_name(&self) -> &str {
        &self.machine_name
    }

    pub fn user_name(&self) -> &str {
        &self.user_name
    }

    pub fn user_sid(&self) -> Option<&str> {
        self.user_sid.as_deref()
    }

    pub fn cpu_threads(&self) -> usize {
        self.cpu_threads
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    pub fn embedded_licenses(&self) -> &str {
        &self.embedded_licenses
    }

    pub fn exe_path(&self) -> &str {
        &self.exe_path
    }

    pub fn catalog(&mut self) -> CliResult<Arc<TweakCatalog>> {
        if let Some(cat) = &self.catalog {
            return Ok(Arc::clone(cat));
        }
        let loaded = Arc::new(TweakCatalog::load_embedded().map_err(CliError::InvalidData)?);
        self.catalog = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    pub fn platform(&mut self) -> CliResult<&PlatformContext> {
        if self.platform.is_none() {
            let ctx = (self.platform_factory)()?;
            self.platform = Some(ctx);
        }
        Ok(self.platform.as_ref().expect("platform initialized"))
    }

    pub fn platform_cloned(&mut self) -> CliResult<PlatformContext> {
        Ok(self.platform()?.clone())
    }

    /// Registry backups folders without triggering WMI fact detection when supplied independently.
    pub fn backups(&mut self) -> CliResult<Arc<dyn RegistryBackups>> {
        if let Some(b) = &self.backups {
            return Ok(Arc::clone(b));
        }
        Ok(Arc::clone(&self.platform()?.backups))
    }

    /// NVIDIA driver profiles without triggering WMI fact detection when supplied independently.
    pub fn nvidia(&mut self) -> CliResult<Arc<dyn NvidiaProfiles>> {
        if let Some(n) = &self.nvidia {
            return Ok(Arc::clone(n));
        }
        Ok(Arc::clone(&self.platform()?.nvidia))
    }

    /// The account the CLI runs as when different from the signed-in user; `None` normally.
    pub fn other_account(&mut self) -> Option<&OtherAccount> {
        if self.other_account.is_none() {
            self.other_account = Some((self.other_account_factory)());
        }
        self.other_account.as_ref().and_then(Option::as_ref)
    }

    pub fn game_settings_folders(&mut self) -> &[GameSettingsFolder] {
        if self.game_settings_folders.is_none() {
            self.game_settings_folders = Some(GameModules::settings_folders());
        }
        self.game_settings_folders
            .as_deref()
            .expect("game_settings_folders initialized")
    }

    pub fn capture_folder(&mut self) -> &Path {
        if self.capture_folder.is_none() {
            let local_app_data = std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            self.capture_folder = Some(local_app_data.join("Zeroframe"));
        }
        self.capture_folder
            .as_deref()
            .expect("capture_folder initialized")
    }

    pub fn capture_file(&mut self, game: &dyn GameModule) -> PathBuf {
        self.capture_folder()
            .join(format!("{}-capture.json", game.id()))
    }

    pub fn scan_sources(&mut self) -> Box<dyn ScanSources> {
        (self.scan_sources_factory)()
    }

    pub fn checklist_sources(&mut self) -> Box<dyn ChecklistSources> {
        (self.checklist_sources_factory)()
    }

    pub fn pci_devices(&mut self) -> Box<dyn PciDevices> {
        (self.pci_devices_factory)()
    }

    pub fn require_admin(&self) -> CliResult<()> {
        if !self.is_elevated {
            return Err(CliError::NeedsAdmin);
        }
        Ok(())
    }

    /// Lazily opens the admin database and performs first-open notices:
    /// 1. Prints `OtherAccount::notice` to stderr when running as another account.
    /// 2. Calls `SqliteJournalStore::adopt_current_user`.
    /// 3. Checks `SessionLeftovers::find` and warns on stderr if session changes remain with the service stopped.
    pub fn database(&mut self, err: &mut PrintableWriter<'_>) -> CliResult<Arc<ZeroframeDatabase>> {
        self.require_admin()?;
        if let Some(db) = &self.database {
            return Ok(Arc::clone(db));
        }

        let db = (self.database_factory)()?;
        if let Some(other) = self.other_account().cloned() {
            err.writeln(&other.notice());
        }

        let journal = SqliteJournalStore::new(Arc::clone(&db));
        journal.adopt_current_user().map_err(CliError::Other)?;

        let leftovers = SessionLeftovers::find(
            &journal,
            &SqliteSessionStore::with_clock(Arc::clone(&db), Arc::clone(&self.clock)),
            &ChangeLease::with_clock(Arc::clone(&db), Arc::clone(&self.clock)),
            self.boot.as_ref(),
        )
        .map_err(CliError::Other)?;

        if leftovers.any() {
            // Only construct PlatformContext when leftovers exist, avoiding unnecessary WMI queries.
            let running = self
                .platform()?
                .services
                .get(SessionLeftovers::SERVICE_NAME)
                .ok()
                .flatten()
                .is_some_and(|s| s.running);
            if !running {
                err.writeln(&format!(
                    "Game session changes are still on, and Zeroframe's service isn't running to undo them. Undo them with sc start {} (the service undoes them as it starts), the app's \"Undo session changes\", or zeroframe uninstall.",
                    SessionLeftovers::SERVICE_NAME
                ));
            }
        }

        self.database = Some(Arc::clone(&db));
        Ok(db)
    }

    pub fn settings(&mut self, err: &mut PrintableWriter<'_>) -> CliResult<SettingsStore> {
        let db = self.database(err)?;
        Ok(SettingsStore::new(db))
    }

    /// Creates a read-only [`TweakEngine`]. When elevated and `read_journal` is true, reads the
    /// journal through [`ReadOnlyJournal`] (falling back to empty on open/storage errors).
    pub fn read_engine(
        &mut self,
        read_journal: bool,
        err: &mut PrintableWriter<'_>,
    ) -> CliResult<TweakEngine> {
        let journal: Arc<dyn JournalStore> = if read_journal && self.is_elevated {
            match self.database(err) {
                Ok(db) => Arc::new(ReadOnlyJournal::wrap(Arc::new(SqliteJournalStore::new(db)))),
                Err(_) => Arc::new(ReadOnlyJournal::empty()),
            }
        } else {
            Arc::new(ReadOnlyJournal::empty())
        };
        let platform = self.platform_cloned()?;
        let catalog = self.catalog()?;
        let other = self.other_account().cloned();
        Ok(TweakEngine::new(platform, journal)
            .with_catalog(catalog)
            .with_clock(Arc::clone(&self.clock))
            .with_other_account(other)
            .with_identity(
                self.machine_name.clone(),
                self.user_name.clone(),
                self.user_sid.clone(),
            ))
    }

    /// Creates a mutating [`TweakEngine`] backed by `hold`'s lease-checked journal and the
    /// session's single [`JsonChangeLog`] instance.
    pub fn engine(
        &mut self,
        hold: &LeaseHold,
        err: &mut PrintableWriter<'_>,
    ) -> CliResult<TweakEngine> {
        let db = self.database(err)?;
        let journal = hold
            .journal(Arc::new(SqliteJournalStore::new(db)))
            .map_err(CliError::Other)?;
        let platform = self.platform_cloned()?;
        let catalog = self.catalog()?;
        let other = self.other_account().cloned();

        if self.change_log.is_none()
            && let Some(factory) = self.change_log_factory.as_mut()
        {
            let warnings = Arc::clone(&self.change_log_warnings);
            let cb: UnavailableCallback = Arc::new(move |_| {
                if let Ok(mut guard) = warnings.lock() {
                    guard.push("Change log unavailable; undo history is separate.".to_string());
                }
            });
            self.change_log = Some(factory(cb));
        }

        let mut engine = TweakEngine::new(platform, journal)
            .with_catalog(catalog)
            .with_clock(Arc::clone(&self.clock))
            .with_other_account(other)
            .with_identity(
                self.machine_name.clone(),
                self.user_name.clone(),
                self.user_sid.clone(),
            );
        if let Some(log) = &self.change_log {
            engine = engine.with_change_log(Arc::clone(log));
        }
        Ok(engine)
    }

    /// Drains any queued change-log unavailability warnings to `err`.
    pub fn flush_change_log_warnings(&self, err: &mut PrintableWriter<'_>) {
        if let Ok(mut guard) = self.change_log_warnings.lock() {
            for msg in guard.drain(..) {
                err.writeln(&msg);
            }
        }
    }

    /// Saved selection, or the default selection when none is saved or not elevated.
    pub fn load_selection(
        &mut self,
        err: &mut PrintableWriter<'_>,
    ) -> CliResult<(Selection, String)> {
        if !self.is_elevated {
            return Ok((
                Selection::default(),
                "default (run as admin to use your saved selection)".to_string(),
            ));
        }
        match self.saved_selection(err)? {
            Some(saved) => Ok((saved, "saved".to_string())),
            None => Ok((Selection::default(), "default".to_string())),
        }
    }

    /// Saved selection upgraded to `Selection::CURRENT_VERSION`, or `None` when not saved yet.
    pub fn saved_selection(
        &mut self,
        err: &mut PrintableWriter<'_>,
    ) -> CliResult<Option<Selection>> {
        let settings = self.settings(err)?;
        let raw: Option<Selection> = settings
            .get_json(SELECTION_KEY)
            .map_err(CliError::InvalidData)?;
        Ok(raw.map(SelectionEditor::upgrade))
    }

    /// Saves `selection` after stripping ids absent from the current catalog.
    pub fn save_selection(
        &mut self,
        selection: &Selection,
        err: &mut PrintableWriter<'_>,
    ) -> CliResult<()> {
        let catalog = self.catalog()?;
        let settings = self.settings(err)?;
        let cleaned = SelectionEditor::clean(selection, &catalog);
        settings
            .set_json(SELECTION_KEY, &cleaned)
            .map_err(CliError::Other)
    }

    /// Requests a graceful Windows restart (injectable for tests).
    pub fn restart_windows(&mut self) -> PlatformResult<()> {
        (self.restart_windows)()
    }
}
