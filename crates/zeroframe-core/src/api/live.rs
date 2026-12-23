//! Live in-process [`Backend`] implementation backed directly by `zeroframe-core`.
//!
//! Faithful Rust port of `src/Zeroframe.Host/HostMethods*.cs` and `HostServices.cs`, covering all
//! 22 methods, all 4 push events, exact concurrency lanes (`core` `RwLock`, `gate` change lane,
//! lane-free fast reads), 30-second coalesced evaluation cache, lazy admin database opening,
//! `historyChanged` extent preflight, and background apply workers with clean `shutdown(timeout)`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::catalog::TweakCatalog;
use crate::catalog::app_packages::AppPackages;
use crate::catalog::guardrails::Guardrails;
use crate::catalog::known_apps::{AppRating as CatalogAppRating, KnownApps};
use crate::catalog::selection::{
    LeftOutDefaults, Selection, SelectionEdit, SelectionEditor, SelectionResolver,
};
use crate::checklist::{ChecklistBuilder, ChecklistCatalog};
use crate::engine::change_event::{ChangeLog, ChangeRunKind};
use crate::engine::explorer_restart;
use crate::engine::handlers::DriverUpdateHandler;
use crate::engine::installs;
use crate::engine::journal::{
    BatchLoadError, JournalBatch, JournalEntry, JournalStore, ReadOnlyJournal, in_effect_tweaks,
};
use crate::engine::registry_backup;
use crate::engine::revert_selection;
use crate::engine::tweak_engine::{
    ApplyOptions, ApplyStep, OpReport, RevertOptions, TweakEngine, TweakReport,
};
use crate::games::{GameModules, GameSettingsFolder};
use crate::model::{
    Clock, EntryStatus, Evidence as ModelEvidence, OpStatus as ModelOpStatus, Operation, RegHive,
    RegNative, Source as ModelSource, Tier as ModelTier, Tweak, TweakScope as ModelTweakScope,
    TweakState as ModelTweakState, TweakStepStatus as ModelTweakStepStatus, UtcTime,
    VanguardStatus as ModelVanguardStatus, random_hex,
};
use crate::platform::{
    ChecklistSources, FirmwareInfo, OtherAccount, PlatformContext, Processes, Registry,
    RegistryBackups, ScanSources, SystemReader,
};
use crate::scan::{DriverAudit, Scanner};
use crate::sessions::{ChangeRefusedError, LeaseHold};
use crate::storage::database::ZeroframeDatabase;
use crate::storage::journal_store::SqliteJournalStore;
use crate::storage::settings_store::{CHECKLIST_KEY, SELECTION_KEY, SettingsStore};
use crate::storage::sqlite_trait::{SecureFs, SqliteBackend};

use super::backend::{Backend, BackendError, EventHandler, EventHub};
use super::dto::{
    AppEntry, AppRating, ApplyFinished, ApplyProgress, ApplyRestorePoint, ApplyStarted,
    BoardSummary, BridgeEvent, ChangeStatus, ChecklistCounts, ChecklistGame, ChecklistItem,
    ChecklistReport, ChecklistStatus, CpuSummary, DisplaySummary, Evidence, ExplorerRestartResult,
    GameProfile, GpuSummary, HistoryBatch, HistoryStatus, HistoryTweak, LeftOutTweak,
    MemoryIntegrityBlocker, OpStatus, OsSummary, PackagePreview, PlanApplyParams, PlanItem,
    PlanPreview, PortHistory, ProfileId, RevertAllParams, RevertDependent, RevertParams,
    RevertSummary, RunStatus, ScanFinding, ScanFixParams, ScanReport, SelectionChange,
    SetupAnswerParams, SetupApplyParams, SetupChoice, SetupPreview, Source, SystemInfo, Tier,
    TweakChange, TweakDetails, TweakScope, TweakState, TweakStepStatus, TweakSummary, UndoStatus,
    UnknownTweak, VanguardReadiness, VanguardStatus,
};

/// Lease holder name used by app/live runs.
const LEASE_HOLDER: &str = "app";

/// How long an evaluation of the catalog is reused before reads evaluate again.
const REPORTS_FRESH: Duration = Duration::from_secs(30);

/// SMBIOS placeholder strings left unfilled by motherboard vendors.
const BOARD_PLACEHOLDERS: &[&str] = &[
    "To Be Filled By O.E.M.",
    "Default string",
    "System manufacturer",
    "System Product Name",
    "O.E.M.",
    "Not Applicable",
];

/// Optional diagnostic callback invoked with read-timing lines.
pub type ReadTimingCallback = Arc<dyn Fn(&str) + Send + Sync>;

type SelectionChooseOutcome = (Vec<(String, Vec<String>)>, Vec<String>);

/// Factory bundle supplying all platform, storage, clock, and restart dependencies to [`LiveBackend`].
///
/// `zeroframe-win` plugs in real Windows implementations; tests plug in `FakePlatform`,
/// `FakeScanSources`, `FakeChecklistSources`, `FakeSystemReader`, `PlainFs`, and an in-memory or
/// file-backed `SqliteBackend`.
pub struct LiveBackendDeps {
    pub platform_factory: Arc<dyn Fn() -> PlatformContext + Send + Sync>,
    pub scan_sources_factory: Arc<dyn Fn() -> Arc<dyn ScanSources> + Send + Sync>,
    pub checklist_sources_factory: Arc<dyn Fn() -> Arc<dyn ChecklistSources> + Send + Sync>,
    pub system_reader_factory: Arc<dyn Fn() -> Arc<dyn SystemReader> + Send + Sync>,
    pub sqlite_backend: Arc<dyn SqliteBackend>,
    pub secure_fs: Arc<dyn SecureFs>,
    pub data_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub restart_fn: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    pub catalog: Arc<TweakCatalog>,
    pub checklist_catalog: Arc<ChecklistCatalog>,
    pub game_settings_folders: Vec<GameSettingsFolder>,
    pub elevated: bool,
    pub other_account: Option<OtherAccount>,
    pub facts: Option<BTreeSet<String>>,
    pub registry: Option<Arc<dyn Registry>>,
    pub processes: Option<Arc<dyn Processes>>,
    pub backups: Option<Arc<dyn RegistryBackups>>,
    pub secure_db: bool,
    pub change_log: Option<Arc<dyn ChangeLog>>,
    pub read_timing: Option<ReadTimingCallback>,
}

impl LiveBackendDeps {
    /// Creates a [`LiveBackendDeps`] using the embedded tweak and checklist catalogs and default
    /// game settings folders.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        platform_factory: Arc<dyn Fn() -> PlatformContext + Send + Sync>,
        scan_sources_factory: Arc<dyn Fn() -> Arc<dyn ScanSources> + Send + Sync>,
        checklist_sources_factory: Arc<dyn Fn() -> Arc<dyn ChecklistSources> + Send + Sync>,
        system_reader_factory: Arc<dyn Fn() -> Arc<dyn SystemReader> + Send + Sync>,
        sqlite_backend: Arc<dyn SqliteBackend>,
        secure_fs: Arc<dyn SecureFs>,
        data_dir: PathBuf,
        clock: Arc<dyn Clock>,
        restart_fn: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    ) -> Result<Self, String> {
        let catalog = Arc::new(TweakCatalog::load_embedded()?);
        let checklist_catalog = Arc::new(ChecklistCatalog::load_embedded()?);
        let elevated = secure_fs.is_elevated();
        Ok(Self {
            platform_factory,
            scan_sources_factory,
            checklist_sources_factory,
            system_reader_factory,
            sqlite_backend,
            secure_fs,
            data_dir,
            clock,
            restart_fn,
            catalog,
            checklist_catalog,
            game_settings_folders: GameModules::settings_folders(),
            elevated,
            other_account: None,
            facts: None,
            registry: None,
            processes: None,
            backups: None,
            secure_db: true,
            change_log: None,
            read_timing: None,
        })
    }

    pub fn with_catalog(mut self, catalog: Arc<TweakCatalog>) -> Self {
        self.catalog = catalog;
        self
    }

    pub fn with_checklist_catalog(mut self, checklist_catalog: Arc<ChecklistCatalog>) -> Self {
        self.checklist_catalog = checklist_catalog;
        self
    }

    pub fn with_game_settings_folders(mut self, folders: Vec<GameSettingsFolder>) -> Self {
        self.game_settings_folders = folders;
        self
    }

    pub fn with_elevated(mut self, elevated: bool) -> Self {
        self.elevated = elevated;
        self
    }

    pub fn with_other_account(mut self, other_account: Option<OtherAccount>) -> Self {
        self.other_account = other_account;
        self
    }

    pub fn with_facts(mut self, facts: BTreeSet<String>) -> Self {
        self.facts = Some(facts);
        self
    }

    pub fn with_registry(mut self, registry: Arc<dyn Registry>) -> Self {
        self.registry = Some(registry);
        self
    }

    pub fn with_processes(mut self, processes: Arc<dyn Processes>) -> Self {
        self.processes = Some(processes);
        self
    }

    pub fn with_backups(mut self, backups: Arc<dyn RegistryBackups>) -> Self {
        self.backups = Some(backups);
        self
    }

    pub fn with_secure_db(mut self, secure_db: bool) -> Self {
        self.secure_db = secure_db;
        self
    }

    pub fn with_change_log(mut self, change_log: Option<Arc<dyn ChangeLog>>) -> Self {
        self.change_log = change_log;
        self
    }

    pub fn with_read_timing(mut self, read_timing: Option<ReadTimingCallback>) -> Self {
        self.read_timing = read_timing;
        self
    }

    fn platform(&self) -> PlatformContext {
        (self.platform_factory)()
    }

    fn registry(&self) -> Arc<dyn Registry> {
        self.registry
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| self.platform().registry)
    }

    fn processes(&self) -> Arc<dyn Processes> {
        self.processes
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| self.platform().processes)
    }

    fn backups(&self) -> Arc<dyn RegistryBackups> {
        self.backups
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| self.platform().backups)
    }

    fn facts(&self) -> BTreeSet<String> {
        self.facts.clone().unwrap_or_else(|| self.platform().facts)
    }
}

#[derive(Clone)]
struct OtherApp {
    name: String,
    display_name: Option<String>,
    installed: bool,
    kept: Option<String>,
}

struct Evaluation {
    reports: HashMap<String, TweakReport>,
    apps: Option<Vec<OtherApp>>,
    started_utc: UtcTime,
    started_mono: Instant,
}

enum EvalSlot {
    InFlight(u64),
    Ready(Arc<Evaluation>),
}

#[derive(Default)]
struct GateState {
    changing: bool,
    shutting_down: bool,
    eval: Option<EvalSlot>,
    next_gen: u64,
}

/// RAII guard for the exclusive change lane (`gate.changing`).
///
/// Dropping calls `end_change()` (and clears `undo.running` if it was tracking an undo run),
/// guaranteeing that early returns or panics never leave the change lane wedged.
struct ChangeLaneGuard {
    inner: Arc<LiveInner>,
    active: bool,
    undo_running: bool,
}

impl ChangeLaneGuard {
    fn new(inner: Arc<LiveInner>) -> Self {
        Self {
            inner,
            active: true,
            undo_running: false,
        }
    }

    fn track_undo(&mut self) {
        self.undo_running = true;
    }

    fn clear_undo_tracking(&mut self) {
        self.undo_running = false;
    }
}

impl Drop for ChangeLaneGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if self.undo_running {
            let mut st = self
                .inner
                .status_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut undo) = st.undo {
                undo.running = false;
                if undo.error.is_none() && undo.summary.is_none() {
                    undo.error = Some(
                        BackendError::internal("The undo run stopped unexpectedly.")
                            .to_change_error(),
                    );
                }
            }
        }
        self.inner.end_change();
    }
}

#[derive(Default)]
struct StatusState {
    run: Option<RunStatus>,
    undo: Option<UndoStatus>,
}

struct LiveInner {
    deps: LiveBackendDeps,
    core: RwLock<()>,
    gate: Mutex<GateState>,
    eval_cv: Condvar,
    database_gate: Mutex<Option<Arc<ZeroframeDatabase>>>,
    status_gate: Mutex<StatusState>,
    checklist_ids: Mutex<BTreeSet<String>>,
    events: Arc<EventHub>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

/// Live in-process backend implementing all 22 Zeroframe methods and 4 push events.
pub struct LiveBackend {
    inner: Arc<LiveInner>,
}

impl LiveBackend {
    pub fn new(deps: LiveBackendDeps) -> Self {
        Self {
            inner: Arc::new(LiveInner {
                deps,
                core: RwLock::new(()),
                gate: Mutex::new(GateState::default()),
                eval_cv: Condvar::new(),
                database_gate: Mutex::new(None),
                status_gate: Mutex::new(StatusState::default()),
                checklist_ids: Mutex::new(BTreeSet::new()),
                events: Arc::new(EventHub::new()),
                workers: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Formats a motherboard summary, filtering SMBIOS placeholders (`HostMethods.Board`).
    pub fn board_summary(f: &FirmwareInfo) -> Option<BoardSummary> {
        fn given(text: Option<&str>) -> Option<&str> {
            let trimmed = text?.trim();
            if trimmed.is_empty()
                || BOARD_PLACEHOLDERS
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(trimmed))
            {
                None
            } else {
                Some(trimmed)
            }
        }
        let product = given(f.board_product.as_deref())?;
        let maker = given(f.board_maker.as_deref())
            .and_then(|m| m.split([' ', ',']).find(|s| !s.is_empty()));
        let name = match maker {
            Some(m) => format!("{m} {product}"),
            None => product.to_owned(),
        };
        Some(BoardSummary {
            name,
            bios: f.bios_version.as_deref().map(|s| s.trim().to_owned()),
        })
    }

    /// Summarizes all journal batches into History DTOs (`HostMethods.ListHistory`).
    pub fn list_history(
        store: &dyn JournalStore,
        catalog: &TweakCatalog,
        backups: &dyn RegistryBackups,
    ) -> Result<Vec<HistoryBatch>, BackendError> {
        let summaries = store
            .list()
            .map_err(|e| BackendError::storage(format!("Can't read Zeroframe's history: {e}")))?;
        let mut batches = Vec::new();
        for summary in summaries {
            let batch = match store.load_checked(&summary.id) {
                Ok(b) => b,
                Err(BatchLoadError::Unreadable(_)) => None,
                Err(BatchLoadError::Storage(e)) => {
                    return Err(BackendError::storage(format!(
                        "Can't read Zeroframe's history: {e}"
                    )));
                }
            };
            let entries: Option<Vec<&JournalEntry>> = batch.as_ref().map(|b| {
                b.entries
                    .iter()
                    .filter(|e| e.status != EntryStatus::RolledBack)
                    .collect()
            });
            let changes = entries
                .as_ref()
                .map(|list| list.len() as i32)
                .unwrap_or(summary.total);
            if changes == 0 {
                continue;
            }
            let active = entries
                .as_ref()
                .map(|list| list.iter().filter(|e| e.needs_undo()).count() as i32)
                .unwrap_or(summary.active);
            let failed = entries
                .as_ref()
                .map(|list| {
                    list.iter()
                        .filter(|e| {
                            matches!(e.status, EntryStatus::Failed | EntryStatus::RevertFailed)
                        })
                        .count() as i32
                })
                .unwrap_or(summary.failed);
            let status = if active == 0 {
                HistoryStatus::Reverted
            } else if active == changes {
                HistoryStatus::Applied
            } else {
                HistoryStatus::Partial
            };

            let tweaks = if let (Some(loaded), Some(list)) = (&batch, &entries) {
                let mut order: Vec<String> = Vec::new();
                let mut groups: HashMap<String, Vec<JournalEntry>> = HashMap::new();
                for entry in list {
                    if !groups.contains_key(&entry.tweak_id) {
                        order.push(entry.tweak_id.clone());
                    }
                    groups
                        .entry(entry.tweak_id.clone())
                        .or_default()
                        .push((*entry).clone());
                }
                order
                    .into_iter()
                    .map(|tweak_id| {
                        let g = &groups[&tweak_id];
                        let title = catalog
                            .find(&tweak_id)
                            .map(|tw| revert_selection::title(&tw, g))
                            .unwrap_or_else(|| g[0].description.clone());
                        let mut single = BTreeSet::new();
                        single.insert(tweak_id.clone());
                        HistoryTweak {
                            id: tweak_id,
                            title,
                            changes: g.len() as i32,
                            in_effect: g.iter().filter(|e| e.needs_undo()).count() as i32,
                            undo_failed: g
                                .iter()
                                .filter(|e| e.status == EntryStatus::RevertFailed)
                                .count() as i32,
                            stays_on_undo: g.iter().any(|e| {
                                DriverUpdateHandler::stays_on_undo(
                                    &e.operation,
                                    e.snapshot.as_deref(),
                                    e.needs_undo(),
                                )
                            }),
                            kept: g
                                .iter()
                                .filter(|e| {
                                    DriverUpdateHandler::kept_on_undo(
                                        &e.operation,
                                        e.snapshot.as_deref(),
                                        e.status,
                                    )
                                })
                                .count() as i32,
                            undo_with: TweakEngine::dependent_undo_ids_with_catalog(
                                catalog, loaded, &single,
                            ),
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let (id, applied_at, restore_point, last_entry) = match &batch {
                Some(b) => (
                    b.id.clone(),
                    b.created_at.to_iso8601_o(),
                    b.restore_point.is_some(),
                    Some(last_entry_of(b)),
                ),
                None => (
                    summary.id.clone(),
                    summary.created_at.to_iso8601_o(),
                    summary.restore_point.is_some(),
                    None,
                ),
            };
            let backup_folder = backups
                .find(&summary.id, registry_backup::FILE_NAME)
                .ok()
                .flatten();

            batches.push(HistoryBatch {
                id,
                applied_at,
                restore_point,
                status,
                changes,
                in_effect: active,
                undo_failed: failed,
                readable: batch.is_some(),
                tweaks,
                last_entry,
                backup_folder,
            });
        }
        Ok(batches)
    }
}

struct RunRequest {
    method: &'static str,
    items: Option<Vec<PlanItem>>,
    tweak_ids: Vec<String>,
    finding_ids: Vec<String>,
}

struct ClearEvalOnDrop<'a> {
    inner: &'a LiveInner,
    generation: u64,
    armed: bool,
}

impl Drop for ClearEvalOnDrop<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(gate.eval, Some(EvalSlot::InFlight(g)) if g == self.generation) {
            gate.eval = None;
        }
        self.inner.eval_cv.notify_all();
    }
}

impl LiveInner {
    fn catalog(&self) -> &Arc<TweakCatalog> {
        &self.deps.catalog
    }

    fn read_timing(&self, operation: &str, stage: &str, since: Instant) {
        if let Some(sink) = &self.deps.read_timing {
            let ms = since.elapsed().as_millis();
            sink(&format!("Core read {operation}: {stage} ({ms} ms)"));
        }
    }

    fn run_core_read<T, F>(&self, timing_name: Option<&str>, work: F) -> Result<T, BackendError>
    where
        F: FnOnce() -> T,
    {
        if self.is_shutting_down() {
            return Err(Self::shutting_down());
        }
        let queued = Instant::now();
        if let Some(name) = timing_name {
            self.read_timing(name, "queued", queued);
        }
        let _guard = self.core.read().unwrap_or_else(|e| e.into_inner());
        if self.is_shutting_down() {
            return Err(Self::shutting_down());
        }
        let acquired = Instant::now();
        if let Some(name) = timing_name {
            self.read_timing(name, "acquired", queued);
            self.read_timing(name, "worker-start", acquired);
        }
        let out = work();
        if let Some(name) = timing_name {
            self.read_timing(name, "worker-end", acquired);
        }
        Ok(out)
    }

    fn run_core_write<T, F>(&self, work: F) -> Result<T, BackendError>
    where
        F: FnOnce() -> T,
    {
        if self.is_shutting_down() {
            return Err(Self::shutting_down());
        }
        let _guard = self.core.write().unwrap_or_else(|e| e.into_inner());
        if self.is_shutting_down() {
            return Err(Self::shutting_down());
        }
        Ok(work())
    }

    fn run_core_for_change<T, F>(&self, _change: &ChangeLaneGuard, work: F) -> T
    where
        F: FnOnce() -> T,
    {
        let _guard = self.core.write().unwrap_or_else(|e| e.into_inner());
        work()
    }

    fn is_shutting_down(&self) -> bool {
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutting_down
    }

    fn shutting_down() -> BackendError {
        BackendError::busy("Zeroframe is shutting down.")
    }

    fn inventory_stage<T, F>(&self, name: &str, work: F) -> T
    where
        F: FnOnce() -> T,
    {
        if self.deps.read_timing.is_none() {
            return work();
        }
        let start = Instant::now();
        self.read_timing("inventory", &format!("{name}-start"), start);
        let out = work();
        self.read_timing("inventory", &format!("{name}-end"), start);
        out
    }

    fn require_admin(&self) -> Result<(), BackendError> {
        if !self.deps.elevated {
            return Err(BackendError::needs_admin(
                "This needs Zeroframe running as administrator.",
            ));
        }
        Ok(())
    }

    fn busy() -> BackendError {
        BackendError::busy("Zeroframe is still making other changes. Try again when they finish.")
    }

    fn history_changed() -> BackendError {
        BackendError::history_changed(
            "The undo history changed after confirmation. Refresh History and try again.",
        )
    }

    fn begin_change(self: &Arc<Self>) -> Result<ChangeLaneGuard, BackendError> {
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if gate.shutting_down {
            return Err(Self::shutting_down());
        }
        if gate.changing {
            return Err(Self::busy());
        }
        gate.changing = true;
        Ok(ChangeLaneGuard::new(Arc::clone(self)))
    }

    fn require_idle(&self) -> Result<(), BackendError> {
        let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if gate.shutting_down {
            return Err(Self::shutting_down());
        }
        if gate.changing {
            return Err(Self::busy());
        }
        Ok(())
    }

    fn end_change(&self) {
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        gate.eval = None;
        gate.changing = false;
        self.eval_cv.notify_all();
    }

    fn database(&self) -> Result<Arc<ZeroframeDatabase>, BackendError> {
        self.require_admin()?;
        let (shutting_down, changing) = {
            let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            (gate.shutting_down, gate.changing)
        };
        if shutting_down && !changing {
            return Err(Self::shutting_down());
        }
        let mut guard = self.database_gate.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref db) = *guard {
            return Ok(Arc::clone(db));
        }
        if shutting_down && !changing {
            return Err(Self::shutting_down());
        }
        let db_path = self.deps.data_dir.join("zeroframe.db");
        let opened = ZeroframeDatabase::open(
            db_path,
            self.deps.secure_db,
            Arc::clone(&self.deps.sqlite_backend),
            Arc::clone(&self.deps.secure_fs),
        )
        .map_err(|e| BackendError::storage(format!("Can't open Zeroframe's data: {e}")))?;
        let opened = Arc::new(opened);
        SqliteJournalStore::new(Arc::clone(&opened))
            .adopt_current_user()
            .map_err(|e| BackendError::storage(format!("Can't open Zeroframe's data: {e}")))?;
        *guard = Some(Arc::clone(&opened));
        Ok(opened)
    }

    fn settings(&self) -> Result<SettingsStore, BackendError> {
        Ok(SettingsStore::new(self.database()?))
    }

    fn stored<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
        what: &str,
    ) -> Result<Option<T>, BackendError> {
        let settings = self.settings()?;
        match settings.get_raw(key) {
            Ok(None) => Ok(None),
            Ok(Some(raw)) => serde_json::from_str(&raw).map(Some).map_err(|_| {
                BackendError::storage(format!(
                    "{what} can't be read here: another Zeroframe version may have written it."
                ))
            }),
            Err(e) => Err(BackendError::storage(format!("Can't read {what}: {e}"))),
        }
    }

    fn saved_selection(&self) -> Result<Option<Selection>, BackendError> {
        Ok(self
            .stored::<Selection>(SELECTION_KEY, "Your saved selection")?
            .map(SelectionEditor::upgrade))
    }

    fn save_selection(&self, selection: &Selection) -> Result<(), BackendError> {
        let cleaned = SelectionEditor::clean(selection, self.catalog());
        self.settings()?
            .set_json(SELECTION_KEY, &cleaned)
            .map_err(|e| BackendError::storage(format!("Can't save your selection: {e}")))
    }

    fn load_selection(&self) -> Result<(Selection, Option<String>), BackendError> {
        if !self.deps.elevated {
            return Ok((
                Selection::default(),
                Some(
                    "Showing the default selection: run Zeroframe as administrator to use yours."
                        .to_owned(),
                ),
            ));
        }
        Ok((self.saved_selection()?.unwrap_or_default(), None))
    }

    fn checklist_marks(&self) -> Result<Vec<String>, BackendError> {
        Ok(self
            .stored::<Vec<String>>(CHECKLIST_KEY, "Your checklist marks")?
            .unwrap_or_default())
    }

    fn read_journal(&self) -> Arc<dyn JournalStore> {
        match self.database() {
            Ok(db) => Arc::new(ReadOnlyJournal::wrap(Arc::new(SqliteJournalStore::new(db)))),
            Err(_) => Arc::new(ReadOnlyJournal::empty()),
        }
    }

    fn read_engine(&self, platform: PlatformContext) -> TweakEngine {
        self.configure_engine(TweakEngine::new(platform, self.read_journal()))
    }

    fn change_engine(
        &self,
        platform: PlatformContext,
        journal: Arc<dyn JournalStore>,
    ) -> TweakEngine {
        let mut engine = self
            .configure_engine(TweakEngine::new(platform, journal))
            .with_other_account(self.deps.other_account.clone());
        if let Some(ref log) = self.deps.change_log {
            engine = engine.with_change_log(Arc::clone(log));
        }
        engine
    }

    fn configure_engine(&self, engine: TweakEngine) -> TweakEngine {
        let reader = (self.deps.system_reader_factory)();
        engine
            .with_clock(Arc::clone(&self.deps.clock))
            .with_catalog(Arc::clone(self.catalog()))
            .with_identity(
                reader.machine_name(),
                reader.current_user(),
                reader.current_user_sid(),
            )
    }

    fn find_tweak(&self, id: &str) -> Result<Tweak, BackendError> {
        self.catalog().find(id).ok_or_else(|| {
            let msg = AppPackages::kept(id)
                .unwrap_or_else(|| format!("Zeroframe has no tweak \"{id}\"."));
            BackendError::not_found(msg)
        })
    }

    fn resolve(
        &self,
        selection: &Selection,
    ) -> Result<crate::catalog::selection::ResolvedSelection, BackendError> {
        let resolved = SelectionResolver::resolve(self.catalog(), selection);
        if resolved.errors.is_empty() {
            Ok(resolved)
        } else {
            Err(BackendError::selection(resolved.errors.join(" ")))
        }
    }

    fn require_ids(ids: &[String], none: &str) -> Result<(), BackendError> {
        if ids.is_empty() {
            return Err(BackendError::invalid_params(none));
        }
        if ids.iter().any(|id| id.is_empty()) {
            return Err(BackendError::invalid_params("The request has an empty id."));
        }
        Ok(())
    }

    fn resolve_picks(
        &self,
        ids: &[String],
    ) -> Result<crate::catalog::selection::ResolvedSelection, BackendError> {
        Self::require_ids(ids, "Pick at least one tweak.")?;
        for id in ids {
            self.find_tweak(id)?;
        }
        let mut seen = HashSet::new();
        let include: Vec<String> = ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .cloned()
            .collect();
        self.resolve(&Selection {
            profiles: Vec::new(),
            include,
            ..Selection::default()
        })
    }

    fn is_eval_fresh(&self, eval: &Evaluation) -> bool {
        let now_utc = self.deps.clock.now_utc();
        let utc_fresh = now_utc
            .duration_since(eval.started_utc)
            .is_some_and(|d| d < REPORTS_FRESH);
        let mono_fresh = eval.started_mono.elapsed() < REPORTS_FRESH;
        utc_fresh && mono_fresh
    }

    fn fresh_reports(&self) -> Option<Arc<Evaluation>> {
        let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(EvalSlot::Ready(ref eval)) = gate.eval
            && (gate.changing || self.is_eval_fresh(eval))
        {
            return Some(Arc::clone(eval));
        }
        None
    }

    /// Coalesced 30-second catalog evaluation shared across concurrent reads.
    fn evaluated(&self) -> Result<Arc<Evaluation>, BackendError> {
        loop {
            let generation = {
                let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
                if gate.shutting_down {
                    return Err(Self::shutting_down());
                }
                match &gate.eval {
                    Some(EvalSlot::Ready(eval)) if gate.changing || self.is_eval_fresh(eval) => {
                        return Ok(Arc::clone(eval));
                    }
                    Some(EvalSlot::InFlight(g)) => {
                        let waiting_gen = *g;
                        let mut guard = gate;
                        while matches!(guard.eval, Some(EvalSlot::InFlight(cur)) if cur == waiting_gen)
                            && !guard.shutting_down
                        {
                            guard = self.eval_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if guard.shutting_down {
                            return Err(Self::shutting_down());
                        }
                        continue;
                    }
                    _ => {
                        gate.next_gen = gate.next_gen.wrapping_add(1);
                        let generation = gate.next_gen;
                        gate.eval = Some(EvalSlot::InFlight(generation));
                        generation
                    }
                }
            };

            let mut guard = ClearEvalOnDrop {
                inner: self,
                generation,
                armed: true,
            };

            let eval = Arc::new(self.run_core_read(Some("inventory"), || {
                let started_utc = self.deps.clock.now_utc();
                let started_mono = Instant::now();
                let platform = self.inventory_stage("platform", || self.deps.platform());
                let engine = self.inventory_stage("journal", || {
                    self.configure_engine(TweakEngine::new(platform.clone(), self.read_journal()))
                });
                let mut reports: HashMap<String, TweakReport> =
                    self.inventory_stage("catalog", || {
                        self.catalog()
                            .tweaks()
                            .iter()
                            .map(|t| (t.id.clone(), engine.evaluate(t, false)))
                            .collect()
                    });
                let apps = self.inventory_stage("appx-discovery", || self.other_apps(&platform));
                self.inventory_stage("extra-packages", || {
                    if let Some(ref list) = apps {
                        for app in list.iter().filter(|a| a.kept.is_none()) {
                            let pkg_id = AppPackages::id(&app.name);
                            if let Some(base) = self.catalog().find(&pkg_id) {
                                let tweak = AppPackages::named(base, app.display_name.as_deref());
                                let report = engine.evaluate(&tweak, false);
                                reports.insert(tweak.id, report);
                            }
                        }
                    }
                });
                Evaluation {
                    reports,
                    apps,
                    started_utc,
                    started_mono,
                }
            })?);

            {
                let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(gate.eval, Some(EvalSlot::InFlight(g)) if g == generation) {
                    gate.eval = Some(EvalSlot::Ready(Arc::clone(&eval)));
                }
                guard.armed = false;
                self.eval_cv.notify_all();
            }
            return Ok(eval);
        }
    }

    fn other_apps(&self, platform: &PlatformContext) -> Option<Vec<OtherApp>> {
        let installed = platform.appx.list_installed().ok()?;
        let provisioned = platform.appx.list_provisioned().ok()?;

        let mut by_name: HashMap<String, Vec<&crate::platform::AppxPackage>> = HashMap::new();
        let mut names_order: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for pkg in &installed {
            let lower = pkg.name.to_ascii_lowercase();
            if seen.insert(lower.clone()) {
                names_order.push(pkg.name.clone());
            }
            by_name.entry(lower).or_default().push(pkg);
        }
        if let Some(ref prov) = provisioned {
            for p in prov {
                let lower = p.display_name.to_ascii_lowercase();
                if seen.insert(lower) {
                    names_order.push(p.display_name.clone());
                }
            }
        }

        let mut out = Vec::new();
        for name in names_order {
            if !AppPackages::is_package_name(&name)
                || self.catalog().removes(&name)
                || Guardrails::kept_app_for(&name).is_some()
            {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let list = by_name.get(&lower).map(Vec::as_slice).unwrap_or(&[]);
            let display_name = list
                .iter()
                .filter_map(|p| p.display_name.as_deref())
                .find(|n| !n.trim().is_empty())
                .map(str::to_owned);
            let kept = Guardrails::keep_reason(&name)
                .or_else(|| list.iter().find_map(|p| AppPackages::lock(p)))
                .map(str::to_owned);
            out.push(OtherApp {
                name,
                display_name,
                installed: !list.is_empty(),
                kept,
            });
        }
        Some(out)
    }

    fn packages_for<'a>(
        &self,
        reports: impl Iterator<Item = &'a TweakReport>,
    ) -> HashMap<String, PackagePreview> {
        let installs: Vec<&TweakReport> = reports
            .filter(|r| r.has_work() && installs::any(&r.tweak))
            .collect();
        if installs.is_empty() {
            return HashMap::new();
        }
        let processes = self.deps.processes();
        let mut out = HashMap::new();
        for report in installs {
            if let Some(preview) = installs::preview(report, self.catalog(), processes.as_ref()) {
                out.insert(report.tweak.id.clone(), preview);
            }
        }
        out
    }

    fn memory_integrity_blockers(&self) -> (Vec<MemoryIntegrityBlocker>, Option<String>) {
        let sources = (self.deps.scan_sources_factory)();
        match DriverAudit::memory_integrity_blockers(sources.as_ref()) {
            Ok(blockers) => (blockers, None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "Couldn't check which drivers Memory integrity may block: {e}"
                )),
            ),
        }
    }

    fn scan_fixes(&self, platform: &PlatformContext) -> Vec<Tweak> {
        let sources = (self.deps.scan_sources_factory)();
        Scanner::new(platform, sources.as_ref()).run_fixes(false)
    }

    fn left_out_ids(&self, selection: &Selection) -> HashSet<String> {
        let mut set: HashSet<String> = selection.exclude.iter().cloned().collect();
        let resolved = SelectionResolver::resolve(self.catalog(), selection);
        for left in resolved.left_out {
            for t in left.tweaks {
                set.insert(t.id);
            }
        }
        set
    }

    fn chosen_keys(&self, selection: &Selection) -> HashSet<String> {
        SelectionResolver::resolve(self.catalog(), selection)
            .tweaks
            .into_iter()
            .map(|t| AppPackages::id_key(&t.id))
            .collect()
    }

    fn choose_ids(
        &self,
        include: &[String],
        exclude: &[String],
    ) -> Result<SelectionChooseOutcome, BackendError> {
        let saved = self.saved_selection()?.unwrap_or_default();
        if !exclude.is_empty() {
            self.resolve(&saved)?;
        }
        let chosen = SelectionEditor::choose(&saved, self.catalog(), include, exclude);
        self.resolve(&chosen.updated)?;
        self.save_selection(&chosen.updated)?;
        Ok((chosen.left_out, chosen.back))
    }

    fn choose(
        &self,
        include: &[String],
        exclude: &[String],
    ) -> Result<SelectionChange, BackendError> {
        let (left_out, back) = self.choose_ids(include, exclude)?;
        Ok(SelectionChange {
            also_left_out: self.titles(left_out.iter().map(|(id, _)| id.as_str())),
            also_back: self.titles(back.iter().map(String::as_str)),
        })
    }

    fn titles<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        ids.into_iter()
            .filter_map(|id| self.catalog().find(id).map(|t| t.title))
            .collect()
    }

    fn hold_lease<F>(take: F) -> Result<LeaseHold, BackendError>
    where
        F: FnOnce() -> Result<LeaseHold, ChangeRefusedError>,
    {
        take().map_err(|e| {
            if e.session_open {
                BackendError::session_open(e.message)
            } else {
                BackendError::busy(e.message)
            }
        })
    }

    fn journaled(&self, batch_id: &str) -> bool {
        let Ok(db) = self.database() else {
            return false;
        };
        let store = SqliteJournalStore::new(db);
        store
            .list()
            .map(|list| list.iter().any(|b| b.id == batch_id && b.total > 0))
            .unwrap_or(false)
    }

    fn publish_apply_step(&self, step: ApplyStep, hold: &LeaseHold) {
        match step {
            ApplyStep::RestorePoint { batch_id } => {
                {
                    let mut st = self.status_gate.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ref mut run) = st.run {
                        run.restore_point = true;
                    }
                }
                self.events
                    .publish(BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
                        batch_id,
                    }));
            }
            ApplyStep::Tweak {
                batch_id,
                index,
                total,
                tweak_id,
                status,
                message,
                changed,
                reboot_needed,
                ..
            } => {
                let explained = hold.explain(&tweak_id, message.as_deref());
                let final_message = match status {
                    ModelTweakStepStatus::Failed if changed > 0 => {
                        let changes_word = if changed == 1 {
                            "1 change".to_owned()
                        } else {
                            format!("{changed} changes")
                        };
                        let base = explained.unwrap_or_default();
                        Some(format!(
                            "{base} {changes_word} couldn't be undone; undo the batch in History to retry."
                        ))
                    }
                    ModelTweakStepStatus::Done if reboot_needed => Some(match explained {
                        None => "Takes effect after a restart.".to_owned(),
                        Some(msg) => format!("Takes effect after a restart. {msg}"),
                    }),
                    _ => explained,
                };
                let progress = ApplyProgress {
                    batch_id,
                    index: index as i32,
                    total: total as i32,
                    tweak_id,
                    status: map_step_status(status),
                    message: final_message,
                };
                {
                    let mut st = self.status_gate.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ref mut run) = st.run {
                        run.progress.push(progress.clone());
                    }
                }
                self.events.publish(BridgeEvent::ApplyProgress(progress));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_apply(
        self: &Arc<Self>,
        change: ChangeLaneGuard,
        hold: LeaseHold,
        tweaks: Vec<Tweak>,
        request: RunRequest,
        skip_restore_point: bool,
        allow_installs: bool,
        selection: Option<SelectionEdit>,
        aborted: Option<Box<dyn FnOnce() + Send>>,
        new_users: bool,
    ) -> ApplyStarted {
        let batch_id = TweakEngine::new_batch_id(self.deps.clock.as_ref());
        let items = request
            .items
            .unwrap_or_else(|| tweaks.iter().map(|t| plan_item(t, None)).collect());
        let run_status = RunStatus {
            method: request.method.to_owned(),
            batch_id: batch_id.clone(),
            tweak_ids: request.tweak_ids,
            finding_ids: request.finding_ids,
            new_users,
            skip_restore_point,
            items,
            restore_point: false,
            progress: Vec::new(),
            finished: None,
        };
        {
            let mut st = self.status_gate.lock().unwrap_or_else(|e| e.into_inner());
            st.run = Some(run_status);
            st.undo = None;
        }

        let inner = Arc::clone(self);
        let worker_batch_id = batch_id.clone();
        let method = request.method;
        let handle = thread::spawn(move || {
            let change = change;
            let hold = Arc::new(hold);
            let run_kind = match method {
                "plan.apply" => ChangeRunKind::Apply,
                "setup.apply" => ChangeRunKind::Setup,
                "scan.fix" => ChangeRunKind::ScanFix,
                _ => ChangeRunKind::Apply,
            };

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                inner.run_core_for_change(&change, || -> Result<ApplyFinished, BackendError> {
                    let db = inner.database()?;
                    let store: Arc<dyn JournalStore> = Arc::new(SqliteJournalStore::new(db));
                    let held_journal = hold.journal(store).map_err(BackendError::storage)?;
                    let platform = inner.deps.platform();
                    let engine = inner.change_engine(platform.clone(), held_journal);

                    let inner_for_step = Arc::clone(&inner);
                    let hold_for_step = Arc::clone(&hold);
                    let progress_cb: Arc<dyn Fn(ApplyStep) + Send + Sync> = Arc::new(move |step| {
                        inner_for_step.publish_apply_step(step, hold_for_step.as_ref());
                    });

                    let applied = engine
                        .apply(
                            &tweaks,
                            &ApplyOptions {
                                batch_id: Some(worker_batch_id.clone()),
                                run_kind,
                                create_restore_point: !skip_restore_point,
                                require_restore_point: true,
                                selection,
                                progress: Some(progress_cb),
                                new_users,
                                allow_installs,
                                ..ApplyOptions::default()
                            },
                            None,
                        )
                        .map_err(BackendError::internal)?;
                    if applied.aborted()
                        && let Some(on_abort) = aborted
                    {
                        on_abort();
                    }
                    let explorer = if applied.restart_explorer {
                        Some(map_explorer_restart(explorer_restart::run(&platform)))
                    } else {
                        None
                    };
                    let journaled = applied.tweaks.iter().any(|t| t.changed > t.kept.len());
                    let recheck = applied
                        .recheck
                        .into_iter()
                        .map(|id| inner.catalog().find(&id).map(|t| t.title).unwrap_or(id))
                        .collect();
                    Ok(ApplyFinished {
                        batch_id: worker_batch_id.clone(),
                        journaled,
                        restore_point_error: applied.restore_point_error,
                        reboot_required: applied.reboot_needed,
                        error: None,
                        explorer,
                        recheck,
                    })
                })
            }));

            let finished = match outcome {
                Ok(Ok(fin)) => fin,
                Ok(Err(err)) => ApplyFinished {
                    batch_id: worker_batch_id.clone(),
                    journaled: inner.journaled(&worker_batch_id),
                    restore_point_error: None,
                    reboot_required: false,
                    error: Some(err.message),
                    explorer: None,
                    recheck: Vec::new(),
                },
                Err(_) => ApplyFinished {
                    batch_id: worker_batch_id.clone(),
                    journaled: inner.journaled(&worker_batch_id),
                    restore_point_error: None,
                    reboot_required: false,
                    error: Some("The apply run stopped unexpectedly.".to_owned()),
                    explorer: None,
                    recheck: Vec::new(),
                },
            };

            // Release lease hold and end change lane before publishing finished.
            drop(hold);
            drop(change);
            {
                let mut st = inner.status_gate.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ref mut run) = st.run {
                    run.finished = Some(finished.clone());
                }
            }
            inner.events.publish(BridgeEvent::ApplyFinished(finished));
        });

        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|h| !h.is_finished());
        workers.push(handle);

        ApplyStarted { batch_id }
    }

    fn load_batch(
        store: &SqliteJournalStore,
        id: &str,
    ) -> Result<Option<JournalBatch>, BackendError> {
        store.load_checked(id).map_err(|err| match err {
            BatchLoadError::Unreadable(_) => BackendError::storage(format!(
                "Batch {id} can't be read here: another Zeroframe version may have written it."
            )),
            BatchLoadError::Storage(msg) => {
                BackendError::storage(format!("Can't read batch {id}: {msg}"))
            }
        })
    }

    fn confirmed_batch(
        store: &SqliteJournalStore,
        batch_id: &str,
        last_entry: i32,
    ) -> Result<JournalBatch, BackendError> {
        let batch = Self::load_batch(store, batch_id)?.ok_or_else(|| {
            BackendError::not_found(format!("Zeroframe has no batch \"{batch_id}\"."))
        })?;
        if let Some(refusal) = TweakEngine::revert_refusal(&batch) {
            return Err(BackendError::invalid_params(refusal));
        }
        if last_entry_of(&batch) != last_entry {
            return Err(Self::history_changed());
        }
        Ok(batch)
    }

    fn dependents(&self, batch: &JournalBatch, ids: &[String]) -> Vec<RevertDependent> {
        ids.iter()
            .map(|id| {
                let title = self
                    .catalog()
                    .find(id)
                    .map(|tw| revert_selection::title(&tw, &batch.entries))
                    .unwrap_or_else(|| {
                        batch
                            .entries
                            .iter()
                            .find(|e| e.tweak_id == *id)
                            .map(|e| e.description.clone())
                            .unwrap_or_else(|| id.clone())
                    });
                RevertDependent {
                    id: id.clone(),
                    title,
                }
            })
            .collect()
    }

    fn run_undo<F>(
        self: &Arc<Self>,
        batch_id: Option<String>,
        tweak_ids: Option<Vec<String>>,
        work: F,
    ) -> Result<RevertSummary, BackendError>
    where
        F: FnOnce() -> Result<RevertSummary, BackendError>,
    {
        self.require_admin()?;
        let mut change = self.begin_change()?;
        let mut undo = UndoStatus {
            batch_id,
            tweak_ids,
            running: true,
            summary: None,
            error: None,
        };
        {
            let mut st = self.status_gate.lock().unwrap_or_else(|e| e.into_inner());
            st.undo = Some(undo.clone());
        }
        change.track_undo();

        let result = self.run_core_for_change(&change, work);
        match &result {
            Ok(summary) => {
                undo.running = false;
                undo.summary = Some(summary.clone());
            }
            Err(err) => {
                undo.running = false;
                undo.error = Some(err.to_change_error());
            }
        }
        change.clear_undo_tracking();
        drop(change);
        {
            let mut st = self.status_gate.lock().unwrap_or_else(|e| e.into_inner());
            st.undo = Some(undo.clone());
        }
        self.events.publish(BridgeEvent::UndoFinished(undo));
        result
    }

    fn removed_names(&self, ids: &[String]) -> HashMap<String, Option<String>> {
        if ids.is_empty() {
            return HashMap::new();
        }
        let Ok(db) = self.database() else {
            return HashMap::new();
        };
        let store = SqliteJournalStore::new(db);
        let id_keys: HashSet<String> = ids.iter().map(|id| AppPackages::id_key(id)).collect();
        let (applied, _) = in_effect_tweaks(&store);
        let mut out = HashMap::new();
        for item in applied {
            let key = AppPackages::id_key(&item.tweak_id);
            if !id_keys.contains(&key) || out.contains_key(&key) {
                continue;
            }
            let name = item.entries.iter().find_map(|entry| {
                let snap = entry
                    .snapshot
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                AppPackages::removed_name_from_snapshot(&entry.operation, snap.as_ref())
            });
            out.insert(key, name);
        }
        out
    }

    fn left_out_warning(left: &LeftOutDefaults, reports: &HashMap<String, TweakReport>) -> String {
        let switchable = |t: &Tweak| {
            t.category != "apps"
                && reports.get(&t.id).is_some_and(|r| {
                    matches!(
                        r.state,
                        ModelTweakState::NotApplied | ModelTweakState::Partial
                    )
                })
        };
        let step = if left.need.category == "apps" {
            Some(format!("select {} on the Apps screen", left.need.title))
        } else if switchable(&left.need) {
            Some(format!("apply {} from Optimize", left.need.title))
        } else if reports
            .get(&left.need.id)
            .is_some_and(|r| r.state == ModelTweakState::Applied)
        {
            Some(format!("add {} to setup from Optimize", left.need.title))
        } else {
            left.tweaks
                .iter()
                .find(|t| switchable(t))
                .map(|dep| format!("apply {} from Optimize", dep.title))
        };
        match step {
            None => left.reason(),
            Some(s) => format!("{} To have setup apply {}, {s}.", left.reason(), left.all()),
        }
    }
}

impl Backend for LiveBackend {
    fn system_get_info(&self) -> Result<SystemInfo, BackendError> {
        let sources = (self.inner.deps.checklist_sources_factory)();
        let system = (self.inner.deps.system_reader_factory)();
        let registry = self.inner.deps.registry();
        let facts = self.inner.deps.facts();

        let os = system
            .os_info()
            .map(|o| OsSummary {
                caption: o.caption,
                display_version: o.display_version,
                build: o.build,
            })
            .unwrap_or_else(|_| OsSummary {
                caption: "Windows".to_owned(),
                display_version: None,
                build: None,
            });
        let cpu = sources.processor().ok().map(|p| CpuSummary {
            name: p.name.trim().to_owned(),
            cores: p.cores,
            threads: p.logical_processors,
        });
        let nvidia_driver = sources.nvidia_driver().ok().flatten().map(|d| d.version);
        let gpus = system
            .gpus()
            .map(|list| {
                list.into_iter()
                    .map(|g| {
                        let is_nvidia = g.instance_id.to_ascii_uppercase().contains("VEN_10DE");
                        let driver = if is_nvidia {
                            nvidia_driver.clone().or(g.driver)
                        } else {
                            g.driver
                        };
                        GpuSummary {
                            name: g.name,
                            driver,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ram_bytes: Option<u64> = sources.memory().ok().map(|mods| {
            mods.into_iter()
                .fold(0u64, |sum, m| sum.saturating_add(m.bytes))
        });
        let ram_gb = ram_bytes
            .filter(|&b| b > 0)
            .map(|b| (b as f64 / (1u64 << 30) as f64).round() as i32);
        let board = sources
            .firmware()
            .ok()
            .and_then(|f| Self::board_summary(&f));
        let displays = sources
            .displays()
            .map(|list| {
                list.into_iter()
                    .map(|d| {
                        let is_virtual = d.is_virtual();
                        DisplaySummary {
                            name: d.name,
                            width: d.width,
                            height: d.height,
                            refresh_hz: d.refresh_hz,
                            primary: d.primary,
                            r#virtual: is_virtual,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let tpm = sources.tpm_version().ok().map(|v| v == Some(2));
        let secure_boot = registry
            .get(
                RegHive::Hklm,
                Scanner::SECURE_BOOT_STATE,
                "UEFISecureBootEnabled",
            )
            .ok()
            .map(|opt| {
                opt.and_then(|v| v.to_native().ok())
                    .is_some_and(|n| matches!(n, RegNative::Dword(1)))
            });
        let hvci = system.memory_integrity_running().ok().flatten();
        let valorant_fact =
            GameModules::find("valorant").and_then(|m| m.detection().map(|d| d.fact().to_owned()));
        let service_installed = valorant_fact
            .as_deref()
            .is_some_and(|fact| facts.contains(fact));

        Ok(SystemInfo {
            os,
            cpu,
            gpus,
            ram_gb,
            board,
            displays,
            vanguard: VanguardReadiness {
                tpm,
                secure_boot,
                hvci,
                service_installed,
            },
            elevated: self.inner.deps.elevated,
            other_account: self
                .inner
                .deps
                .other_account
                .as_ref()
                .map(OtherAccount::notice),
        })
    }

    fn system_restart(&self) -> Result<(), BackendError> {
        self.inner.require_admin()?;
        let _change = self.inner.begin_change()?;
        (self.inner.deps.restart_fn)().map_err(BackendError::restart)
    }

    fn tweaks_list(&self, profile: ProfileId) -> Result<Vec<TweakSummary>, BackendError> {
        let left_out = match self.inner.load_selection() {
            Ok((sel, _)) => self.inner.left_out_ids(&sel),
            Err(_) => HashSet::new(),
        };
        let eval = self.inner.evaluated()?;
        let list = self
            .inner
            .catalog()
            .tweaks()
            .iter()
            .filter(|t| match profile {
                ProfileId::Expert => t.tier == ModelTier::Expert,
                ProfileId::Debloat => {
                    t.tier != ModelTier::Expert && t.profiles.iter().any(|p| p == "debloat")
                }
                ProfileId::Competitive => {
                    t.tier != ModelTier::Expert && t.profiles.iter().any(|p| p == "competitive")
                }
            })
            .filter_map(|t| {
                eval.reports
                    .get(&t.id)
                    .map(|r| tweak_summary(r, left_out.contains(&t.id)))
            })
            .collect();
        Ok(list)
    }

    fn tweaks_get(&self, id: &str) -> Result<TweakDetails, BackendError> {
        let tweak = self.inner.find_tweak(id)?;
        let eval = self.inner.evaluated()?;
        let report = match eval.reports.get(&tweak.id) {
            Some(r) => r.clone(),
            None => self.inner.run_core_read(None, || {
                let platform = self.inner.deps.platform();
                self.inner.read_engine(platform).evaluate(&tweak, false)
            })?,
        };
        Ok(tweak_details(&report))
    }

    fn tweaks_select(&self, id: &str) -> Result<SelectionChange, BackendError> {
        self.inner.require_admin()?;
        let tweak = self.inner.find_tweak(id)?;
        if tweak.category == "apps" {
            return Err(BackendError::invalid_params(format!(
                "{} is an app: select it on the Apps screen.",
                tweak.title
            )));
        }
        let picks = self.inner.resolve_picks(std::slice::from_ref(&tweak.id))?;
        self.inner.require_idle()?;
        self.inner.run_core_write(|| {
            self.inner.require_idle()?;
            let before = self
                .inner
                .chosen_keys(&self.inner.saved_selection()?.unwrap_or_default());
            let added: Vec<String> = picks
                .tweaks
                .iter()
                .map(|t| t.id.clone())
                .filter(|tid| !before.contains(&AppPackages::id_key(tid)))
                .collect();
            if added.is_empty() {
                return Ok(SelectionChange {
                    also_left_out: Vec::new(),
                    also_back: Vec::new(),
                });
            }
            let _ = self.inner.choose_ids(&added, &[])?;
            let after = self
                .inner
                .chosen_keys(&self.inner.saved_selection()?.unwrap_or_default());
            let also_back: Vec<String> = self
                .inner
                .catalog()
                .tweaks()
                .iter()
                .filter(|t| {
                    let key = AppPackages::id_key(&t.id);
                    t.id != tweak.id && after.contains(&key) && !before.contains(&key)
                })
                .map(|t| t.title.clone())
                .collect();
            Ok(SelectionChange {
                also_left_out: Vec::new(),
                also_back,
            })
        })?
    }

    fn plan_preview(&self, tweak_ids: &[String]) -> Result<PlanPreview, BackendError> {
        let resolved = self.inner.resolve_picks(tweak_ids)?;
        let needs_eval = resolved
            .tweaks
            .iter()
            .any(|t| AppPackages::package(&t.id).is_some() || installs::any(t));
        let eval = if needs_eval {
            Some(self.inner.evaluated()?)
        } else {
            self.inner.fresh_reports()
        };
        let reports = eval.as_ref().map(|e| &e.reports);
        let packages = self.inner.packages_for(
            resolved
                .tweaks
                .iter()
                .filter_map(|t| reports.and_then(|r| r.get(&t.id))),
        );
        let items: Vec<PlanItem> = resolved
            .tweaks
            .iter()
            .map(|t| {
                let effective_tweak = reports
                    .and_then(|r| r.get(&t.id))
                    .map(|rep| &rep.tweak)
                    .unwrap_or(t);
                plan_item(effective_tweak, packages.get(&t.id).cloned())
            })
            .collect();

        let (blockers, blocker_warning) = match resolved
            .tweaks
            .iter()
            .find(|t| t.id == DriverAudit::MEMORY_INTEGRITY_TWEAK)
        {
            None => (Vec::new(), None),
            Some(integrity) => {
                if let Some(rep) = reports.and_then(|r| r.get(&integrity.id)) {
                    if rep.has_work() {
                        self.inner
                            .run_core_read(None, || self.inner.memory_integrity_blockers())?
                    } else {
                        (Vec::new(), None)
                    }
                } else {
                    self.inner.run_core_read(None, || {
                        let platform = self.inner.deps.platform();
                        if self
                            .inner
                            .read_engine(platform)
                            .evaluate(integrity, false)
                            .has_work()
                        {
                            self.inner.memory_integrity_blockers()
                        } else {
                            (Vec::new(), None)
                        }
                    })?
                }
            }
        };

        Ok(PlanPreview {
            items,
            reboot_required: resolved.tweaks.iter().any(|t| t.requires_reboot),
            added_dependencies: resolved.added_dependencies,
            warnings: blocker_warning.into_iter().collect(),
            memory_integrity_blockers: blockers,
        })
    }

    fn plan_apply(&self, params: PlanApplyParams) -> Result<ApplyStarted, BackendError> {
        self.inner.require_admin()?;
        let resolved = self.inner.resolve_picks(&params.tweak_ids)?;
        let change = self.inner.begin_change()?;

        let (hold, previous, edit) = self.inner.run_core_for_change(&change, || {
            let db = self.inner.database()?;
            let hold = LiveInner::hold_lease(|| {
                LeaseHold::apply(
                    db,
                    LEASE_HOLDER,
                    &resolved.tweaks,
                    Some(Arc::clone(&self.inner.deps.clock)),
                )
            })?;

            let selection_res =
                (|| -> Result<(Option<Selection>, Option<SelectionEdit>), BackendError> {
                    let saved = self.inner.saved_selection()?;
                    let current = saved.clone().unwrap_or_default();
                    let chosen: HashSet<String> =
                        SelectionResolver::resolve(self.inner.catalog(), &current)
                            .tweaks
                            .into_iter()
                            .map(|t| AppPackages::id_key(&t.id))
                            .collect();
                    let mut added: Vec<String> = resolved
                        .tweaks
                        .iter()
                        .map(|t| t.id.clone())
                        .filter(|id| !chosen.contains(&AppPackages::id_key(id)))
                        .collect();
                    added.extend(SelectionEditor::back(&current, &added));
                    let updated = SelectionEditor::modify(
                        &current,
                        self.inner.catalog(),
                        &added,
                        &[],
                        None,
                        None,
                    );
                    self.inner.resolve(&updated)?;
                    self.inner.save_selection(&updated)?;

                    let mut included_keys = HashSet::new();
                    let mut included = Vec::new();
                    for id in &added {
                        let in_current = current.include.iter().any(|c| AppPackages::id_eq(c, id));
                        if !in_current && included_keys.insert(AppPackages::id_key(id)) {
                            included.push(id.clone());
                        }
                    }
                    for id in &params.tweak_ids {
                        let in_current = current.include.iter().any(|c| AppPackages::id_eq(c, id));
                        if in_current
                            && self.inner.find_tweak(id)?.category == "apps"
                            && included_keys.insert(AppPackages::id_key(id))
                        {
                            included.push(id.clone());
                        }
                    }
                    let mut unexcluded_keys = HashSet::new();
                    let mut unexcluded = Vec::new();
                    for id in &added {
                        if current.exclude.iter().any(|e| AppPackages::id_eq(e, id))
                            && unexcluded_keys.insert(AppPackages::id_key(id))
                        {
                            unexcluded.push(id.clone());
                        }
                    }
                    let joined = if included.is_empty() && unexcluded.is_empty() {
                        None
                    } else {
                        Some(SelectionEdit {
                            included,
                            unexcluded,
                        })
                    };
                    Ok((saved, joined))
                })();

            match selection_res {
                Ok((previous, edit)) => Ok((hold, previous, edit)),
                Err(e) => {
                    drop(hold);
                    Err(e)
                }
            }
        })?;

        let inner_abort = Arc::clone(&self.inner);
        let aborted: Box<dyn FnOnce() + Send> = Box::new(move || match previous {
            None => {
                if let Ok(settings) = inner_abort.settings() {
                    let _ = settings.delete(SELECTION_KEY);
                }
            }
            Some(prev) => {
                let _ = inner_abort.save_selection(&prev);
            }
        });

        Ok(self.inner.start_apply(
            change,
            hold,
            resolved.tweaks,
            RunRequest {
                method: "plan.apply",
                items: params.items,
                tweak_ids: params.tweak_ids,
                finding_ids: Vec::new(),
            },
            params.skip_restore_point.unwrap_or(false),
            true,
            edit,
            Some(aborted),
            false,
        ))
    }

    fn setup_preview(&self) -> Result<SetupPreview, BackendError> {
        let (selection, warning) = self.inner.load_selection()?;
        let resolved = self.inner.resolve(&selection)?;
        let eval = self.inner.evaluated()?;

        let (fixes, unlisted) = self.inner.run_core_read(None, || {
            let platform = self.inner.deps.platform();
            let engine = self.inner.configure_engine(TweakEngine::new(
                platform.clone(),
                Arc::new(ReadOnlyJournal::empty()),
            ));
            let scan_fixes = self.inner.scan_fixes(&platform);
            let setup_fixes: Vec<TweakReport> = SelectionResolver::setup_fixes(
                self.inner.catalog(),
                &selection,
                &resolved,
                &scan_fixes,
            )
            .iter()
            .map(|f| engine.evaluate(f, false))
            .collect();
            let mut unlisted_map: HashMap<String, TweakReport> = HashMap::new();
            for t in &resolved.tweaks {
                if !eval.reports.contains_key(&t.id) {
                    unlisted_map.insert(t.id.clone(), engine.evaluate(t, false));
                }
            }
            (setup_fixes, unlisted_map)
        })?;

        let chosen: Vec<&TweakReport> = resolved
            .tweaks
            .iter()
            .filter_map(|t| eval.reports.get(&t.id).or_else(|| unlisted.get(&t.id)))
            .collect();
        let pending: Vec<&TweakReport> = chosen
            .iter()
            .copied()
            .filter(|r| r.has_work())
            .chain(fixes.iter().filter(|r| r.has_work()))
            .collect();

        let (blockers, blocker_warning) = if pending
            .iter()
            .any(|r| r.tweak.id == DriverAudit::MEMORY_INTEGRITY_TWEAK)
        {
            self.inner
                .run_core_read(None, || self.inner.memory_integrity_blockers())?
        } else {
            (Vec::new(), None)
        };
        let packages = self.inner.packages_for(pending.iter().copied());

        let choices: Vec<SetupChoice> = if !self.inner.deps.elevated {
            Vec::new()
        } else {
            SelectionResolver::unanswered(self.inner.catalog(), &selection)
                .into_iter()
                .filter_map(|t| eval.reports.get(&t.id))
                .filter(|r| r.state != ModelTweakState::NotApplicable)
                .map(|r| SetupChoice {
                    id: r.tweak.id.clone(),
                    title: r.tweak.title.clone(),
                    category: r.tweak.category.clone(),
                    loses: r.tweak.loses.clone().unwrap_or_default(),
                    state: map_state(r.state),
                    suggest_remove: r.tweak.suggest_remove,
                })
                .collect()
        };

        let mut warnings = resolved.warnings.clone();
        for left in &resolved.left_out {
            warnings.push(LiveInner::left_out_warning(left, &eval.reports));
        }
        if let Some(bw) = blocker_warning {
            warnings.push(bw);
        }
        if let Some(w) = warning {
            warnings.push(w);
        }

        let items = pending
            .iter()
            .map(|r| plan_item(&r.tweak, packages.get(&r.tweak.id).cloned()))
            .collect();
        let reboot_required = pending.iter().any(|r| r.tweak.requires_reboot);
        let change_count = pending.iter().map(|r| r.pending().count() as i32).sum();
        let already_applied = chosen
            .iter()
            .filter(|r| r.state == ModelTweakState::Applied)
            .count() as i32;
        let not_applicable = chosen
            .iter()
            .filter(|r| r.state == ModelTweakState::NotApplicable)
            .count() as i32;
        let unknown = chosen
            .iter()
            .filter(|r| r.state == ModelTweakState::Unknown)
            .map(|r| UnknownTweak {
                id: r.tweak.id.clone(),
                title: r.tweak.title.clone(),
                reason: r.state_reason().map(str::to_owned),
            })
            .collect();

        Ok(SetupPreview {
            items,
            reboot_required,
            added_dependencies: resolved.added_dependencies,
            change_count,
            already_applied,
            not_applicable,
            unknown,
            warnings,
            choices,
            memory_integrity_blockers: blockers,
        })
    }

    fn setup_answer(&self, params: SetupAnswerParams) -> Result<SelectionChange, BackendError> {
        self.inner.require_admin()?;
        let combined: Vec<String> = params
            .remove
            .iter()
            .chain(params.keep.iter())
            .cloned()
            .collect();
        LiveInner::require_ids(&combined, "Answer at least one choice.")?;
        for id in &combined {
            let tweak = self.inner.find_tweak(id)?;
            if !tweak.ask_in_setup {
                return Err(BackendError::invalid_params(format!(
                    "{} isn't one of setup's choices.",
                    tweak.title
                )));
            }
        }
        for id in &params.remove {
            if params.keep.contains(id) {
                let tweak = self.inner.find_tweak(id)?;
                return Err(BackendError::invalid_params(format!(
                    "{} can't be both kept and removed.",
                    tweak.title
                )));
            }
        }
        self.inner.require_idle()?;
        let remove = dedup_preserve(&params.remove);
        let keep = dedup_preserve(&params.keep);
        self.inner.run_core_write(|| {
            self.inner.require_idle()?;
            self.inner.choose(&remove, &keep)
        })?
    }

    fn setup_apply(&self, params: SetupApplyParams) -> Result<ApplyStarted, BackendError> {
        self.inner.require_admin()?;
        let change = self.inner.begin_change()?;
        let (tweaks, hold) = self.inner.run_core_for_change(
            &change,
            || -> Result<(Vec<Tweak>, LeaseHold), BackendError> {
                let selection = self.inner.saved_selection()?.unwrap_or_default();
                let resolved = self.inner.resolve(&selection)?;
                let platform = self.inner.deps.platform();
                let scan_fixes = self.inner.scan_fixes(&platform);
                let mut all = resolved.tweaks.clone();
                all.extend(SelectionResolver::setup_fixes(
                    self.inner.catalog(),
                    &selection,
                    &resolved,
                    &scan_fixes,
                ));
                let db = self.inner.database()?;
                let hold = LiveInner::hold_lease(|| {
                    LeaseHold::apply(
                        db,
                        LEASE_HOLDER,
                        &all,
                        Some(Arc::clone(&self.inner.deps.clock)),
                    )
                })?;
                Ok((all, hold))
            },
        )?;

        Ok(self.inner.start_apply(
            change,
            hold,
            tweaks,
            RunRequest {
                method: "setup.apply",
                items: params.items,
                tweak_ids: Vec::new(),
                finding_ids: Vec::new(),
            },
            params.skip_restore_point.unwrap_or(false),
            true,
            None,
            None,
            params.new_users.unwrap_or(false),
        ))
    }

    fn history_list(&self) -> Result<Vec<HistoryBatch>, BackendError> {
        let store = SqliteJournalStore::new(self.inner.database()?);
        let backups = self.inner.deps.backups();
        Self::list_history(&store, self.inner.catalog(), backups.as_ref())
    }

    fn history_revert(&self, params: RevertParams) -> Result<RevertSummary, BackendError> {
        require_batch_extent(&params.batch_id, Some(params.last_entry))?;
        if let Some(ref ids) = params.tweak_ids {
            LiveInner::require_ids(ids, "Pick at least one tweak to undo.")?;
        }
        let batch_id = params.batch_id.clone();
        let tweak_ids = params.tweak_ids.clone();
        let last_entry = params.last_entry;

        self.inner
            .run_undo(Some(batch_id.clone()), tweak_ids.clone(), || {
                let db = self.inner.database()?;
                let store = SqliteJournalStore::new(Arc::clone(&db));
                let batch = LiveInner::confirmed_batch(&store, &batch_id, last_entry)?;
                let only: Option<BTreeSet<String>> =
                    tweak_ids.as_ref().map(|ids| ids.iter().cloned().collect());
                let platform = self.inner.deps.platform();
                let expanded: Option<BTreeSet<String>> = only.as_ref().map(|set| {
                    let mut exp = set.clone();
                    for dep in TweakEngine::dependent_undo_ids_with_catalog(
                        self.inner.catalog(),
                        &batch,
                        set,
                    ) {
                        exp.insert(dep);
                    }
                    exp
                });
                let undo_entries: Vec<JournalEntry> = batch
                    .entries
                    .iter()
                    .filter(|e| {
                        e.needs_undo()
                            && expanded
                                .as_ref()
                                .is_none_or(|exp| exp.contains(&e.tweak_id))
                    })
                    .cloned()
                    .collect();
                let hold = LiveInner::hold_lease(|| {
                    LeaseHold::revert(
                        Arc::clone(&db),
                        LEASE_HOLDER,
                        &undo_entries,
                        Some(Arc::clone(&self.inner.deps.clock)),
                    )
                })?;

                // Re-verify extent AFTER taking the lease.
                let mut batch = LiveInner::confirmed_batch(&store, &batch_id, last_entry)?;
                let undone_before = revert_selection::undone(&batch);
                let held_journal = hold
                    .journal(Arc::new(store.clone()))
                    .map_err(BackendError::storage)?;
                let engine = self.inner.change_engine(platform.clone(), held_journal);
                let result = engine
                    .revert(
                        &mut batch,
                        &RevertOptions {
                            tweak_ids: only.clone(),
                            ..RevertOptions::default()
                        },
                        None,
                    )
                    .map_err(BackendError::internal)?;

                let elsewhere = revert_selection::elsewhere(&result);
                let elsewhere_keys: HashSet<String> =
                    elsewhere.iter().map(|id| AppPackages::id_key(id)).collect();
                let batch_tweaks = revert_selection::batch_tweaks(&batch);
                let batch_tweak_keys: HashSet<String> = batch_tweaks
                    .iter()
                    .map(|id| AppPackages::id_key(id))
                    .collect();
                let to_leave_out: Option<Vec<String>> = match &only {
                    Some(set) => Some(
                        set.iter()
                            .filter(|id| {
                                let key = AppPackages::id_key(id);
                                batch_tweak_keys.contains(&key) && !elsewhere_keys.contains(&key)
                            })
                            .cloned()
                            .collect(),
                    ),
                    None if batch_tweaks.len() == 1 => Some(
                        batch_tweaks
                            .iter()
                            .filter(|id| !elsewhere_keys.contains(&AppPackages::id_key(id)))
                            .cloned()
                            .collect(),
                    ),
                    None => None,
                };
                let settings = SettingsStore::new(Arc::clone(&db));
                let left_out = match to_leave_out {
                    Some(ids) if !ids.is_empty() => {
                        revert_selection::leave_out(self.inner.catalog(), &settings, &ids, &batch)
                            .into_iter()
                            .map(|t| LeftOutTweak {
                                id: t.id,
                                title: t.title,
                                category: t.category,
                                back_with: t.back_with,
                            })
                            .collect()
                    }
                    _ => Vec::new(),
                };
                if only.is_none() {
                    revert_selection::take_back(
                        self.inner.catalog(),
                        &store,
                        &settings,
                        &batch,
                        &undone_before,
                        &elsewhere,
                    );
                }

                let explorer = if result.restart_explorer {
                    Some(map_explorer_restart(explorer_restart::run(&platform)))
                } else {
                    None
                };
                let errors = result.errors.iter().map(|e| hold.explain_undo(e)).collect();
                let other_accounts = result.other_accounts.iter().map(|c| c.text()).collect();
                let succeeded_dependents =
                    self.inner.dependents(&batch, &result.succeeded_dependents);
                let failed_dependents = self.inner.dependents(&batch, &result.failed_dependents);

                drop(hold);
                Ok(RevertSummary {
                    restored: result.restored as i32,
                    errors,
                    left_out,
                    explorer,
                    kept: result.kept,
                    other_accounts,
                    reboot_required: result.reboot_needed,
                    succeeded_dependents,
                    failed_dependents,
                })
            })
    }

    fn history_revert_all(&self, params: RevertAllParams) -> Result<RevertSummary, BackendError> {
        let mut confirmed: HashMap<String, Option<i32>> =
            HashMap::with_capacity(params.batches.len());
        for extent in params.batches {
            require_batch_extent(&extent.batch_id, extent.last_entry)?;
            if confirmed
                .insert(extent.batch_id, extent.last_entry)
                .is_some()
            {
                return Err(BackendError::invalid_params(
                    "Undo everything must not repeat a batch id.",
                ));
            }
        }

        self.inner.run_undo(None, None, || {
            let db = self.inner.database()?;
            let hold = LiveInner::hold_lease(|| {
                LeaseHold::revert_all(
                    Arc::clone(&db),
                    LEASE_HOLDER,
                    Some(Arc::clone(&self.inner.deps.clock)),
                )
            })?;
            let store = SqliteJournalStore::new(Arc::clone(&db));
            let summaries = store.list().map_err(|e| {
                BackendError::storage(format!("Can't read Zeroframe's history: {e}"))
            })?;

            let mut batches = Vec::new();
            let mut errors = Vec::new();
            for summary in summaries.into_iter().filter(|b| b.active > 0) {
                let Some(&extent) = confirmed.get(&summary.id) else {
                    return Err(LiveInner::history_changed());
                };
                let batch = match store.load_checked(&summary.id) {
                    Ok(b) => b,
                    Err(BatchLoadError::Unreadable(_)) => {
                        if extent.is_some() {
                            return Err(LiveInner::history_changed());
                        }
                        errors.push(format!(
                            "Batch {} can't be read here: another Zeroframe version may have written it.",
                            summary.id
                        ));
                        continue;
                    }
                    Err(BatchLoadError::Storage(e)) => {
                        return Err(BackendError::storage(format!(
                            "Can't read batch {}: {e}",
                            summary.id
                        )));
                    }
                };
                let Some(batch) = batch else {
                    continue;
                };
                if !batch.entries.iter().any(JournalEntry::needs_undo) {
                    continue;
                }
                let Some(expected_last) = extent else {
                    return Err(LiveInner::history_changed());
                };
                if last_entry_of(&batch) != expected_last {
                    return Err(LiveInner::history_changed());
                }
                if let Some(refusal) = TweakEngine::revert_refusal(&batch) {
                    return Err(BackendError::invalid_params(refusal));
                }
                batches.push(batch);
            }

            let options = RevertOptions {
                run_id: Some(random_hex(16)),
                ..RevertOptions::default()
            };
            let platform = self.inner.deps.platform();
            let held_journal = hold
                .journal(Arc::new(store.clone()))
                .map_err(BackendError::storage)?;
            let engine = self.inner.change_engine(platform.clone(), held_journal);
            let settings = SettingsStore::new(Arc::clone(&db));

            let mut restored = 0i32;
            let mut kept = Vec::new();
            let mut other_accounts = Vec::new();
            let mut restart_explorer = false;
            let mut restart_windows = false;

            for batch in &mut batches {
                let undone_before = revert_selection::undone(batch);
                let result = engine
                    .revert(batch, &options, None)
                    .map_err(BackendError::internal)?;
                let elsewhere = revert_selection::elsewhere(&result);
                revert_selection::take_back(
                    self.inner.catalog(),
                    &store,
                    &settings,
                    batch,
                    &undone_before,
                    &elsewhere,
                );
                restored += result.restored as i32;
                errors.extend(result.errors.iter().map(|e| hold.explain_undo(e)));
                kept.extend(result.kept);
                other_accounts.extend(result.other_accounts.iter().map(|c| c.text()));
                restart_explorer |= result.restart_explorer;
                restart_windows |= result.reboot_needed;
            }

            let explorer = if restart_explorer {
                Some(map_explorer_restart(explorer_restart::run(&platform)))
            } else {
                None
            };
            drop(hold);
            Ok(RevertSummary {
                restored,
                errors,
                left_out: Vec::new(),
                explorer,
                kept,
                other_accounts,
                reboot_required: restart_windows,
                succeeded_dependents: Vec::new(),
                failed_dependents: Vec::new(),
            })
        })
    }

    fn scan_run(&self) -> Result<ScanReport, BackendError> {
        self.inner.run_core_read(Some("scan.run"), || {
            let platform = self.inner.deps.platform();
            let sources = (self.inner.deps.scan_sources_factory)();
            let result = Scanner::new(&platform, sources.as_ref()).run();
            ScanReport {
                findings: result
                    .findings
                    .into_iter()
                    .map(|f| ScanFinding {
                        id: f.id,
                        title: f.title,
                        severity: f.severity,
                        current: f.current,
                        recommended: f.expected,
                        explanation: f.explanation,
                        instructions: f.instructions,
                        sources: f.sources.into_iter().map(map_source).collect(),
                        fixable: f.fix.is_some(),
                        fix_requires_reboot: f.fix.as_ref().is_some_and(|t| t.requires_reboot),
                        fix_description: f.fix.map(|t| t.description),
                    })
                    .collect(),
                skipped: result.skipped,
            }
        })
    }

    fn scan_fix(&self, params: ScanFixParams) -> Result<ApplyStarted, BackendError> {
        self.inner.require_admin()?;
        LiveInner::require_ids(&params.finding_ids, "Pick at least one finding.")?;
        let change = self.inner.begin_change()?;

        let (fixes, hold) = self.inner.run_core_for_change(
            &change,
            || -> Result<(Vec<Tweak>, LeaseHold), BackendError> {
                let platform = self.inner.deps.platform();
                let sources = (self.inner.deps.scan_sources_factory)();
                let findings = Scanner::new(&platform, sources.as_ref()).run().findings;
                let mut seen = HashSet::new();
                let mut chosen = Vec::new();
                for id in &params.finding_ids {
                    if !seen.insert(id.to_ascii_lowercase()) {
                        continue;
                    }
                    let finding = findings
                        .iter()
                        .find(|f| f.id.eq_ignore_ascii_case(id))
                        .ok_or_else(|| {
                            BackendError::not_found(format!(
                                "\"{id}\" isn't found on this PC any more. Scan again."
                            ))
                        })?;
                    let fix = finding.fix.clone().ok_or_else(|| {
                        BackendError::invalid_params(format!(
                            "{} has no automatic fix: follow its steps.",
                            finding.title
                        ))
                    })?;
                    chosen.push(fix);
                }
                let db = self.inner.database()?;
                let hold = LiveInner::hold_lease(|| {
                    LeaseHold::apply(
                        db,
                        LEASE_HOLDER,
                        &chosen,
                        Some(Arc::clone(&self.inner.deps.clock)),
                    )
                })?;
                Ok((chosen, hold))
            },
        )?;

        Ok(self.inner.start_apply(
            change,
            hold,
            fixes,
            RunRequest {
                method: "scan.fix",
                items: params.items,
                tweak_ids: Vec::new(),
                finding_ids: params.finding_ids,
            },
            params.skip_restore_point.unwrap_or(false),
            false,
            None,
            None,
            false,
        ))
    }

    fn changes_status(&self) -> Result<ChangeStatus, BackendError> {
        let st = self
            .inner
            .status_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Ok(ChangeStatus {
            run: st.run.clone(),
            undo: st.undo.clone(),
        })
    }

    fn apps_list(&self) -> Result<Vec<AppEntry>, BackendError> {
        let (selection, _) = self.inner.load_selection()?;
        let chosen = self.inner.chosen_keys(&selection);
        let eval = self.inner.evaluated()?;

        let mut out: Vec<AppEntry> = Vec::new();
        for t in self
            .inner
            .catalog()
            .tweaks()
            .iter()
            .filter(|t| t.category == "apps")
        {
            let packages: Vec<String> = t
                .operations
                .iter()
                .filter_map(|op| match op {
                    Operation::AppxRemove { name } => Some(name.clone()),
                    _ => None,
                })
                .collect();
            let state = eval.reports.get(&t.id).map(|r| map_state(r.state));
            out.push(AppEntry {
                tweak_id: Some(t.id.clone()),
                title: t.title.clone(),
                description: t.description.clone(),
                packages,
                tier: Some(map_tier(t.tier)),
                state,
                guarded: false,
                reason: None,
                selected: chosen.contains(&AppPackages::id_key(&t.id)),
                rating: None,
                package: false,
            });
        }

        let make_pkg_entry =
            |t: &Tweak, desc: Option<&str>, state: Option<TweakState>| -> AppEntry {
                let package = AppPackages::package(&t.id).unwrap_or("");
                AppEntry {
                    tweak_id: Some(t.id.clone()),
                    title: t.title.clone(),
                    description: desc.unwrap_or(package).to_owned(),
                    packages: vec![package.to_owned()],
                    tier: Some(map_tier(t.tier)),
                    state,
                    guarded: false,
                    reason: None,
                    selected: chosen.contains(&AppPackages::id_key(&t.id)),
                    rating: KnownApps::find(package).map(|k| map_app_rating(k.rating)),
                    package: true,
                }
            };

        let others_slice = eval.apps.as_deref().unwrap_or(&[]);
        let mut listed: Vec<AppEntry> = others_slice
            .iter()
            .filter(|o| o.kept.is_none())
            .filter_map(|o| {
                let r = eval.reports.get(&AppPackages::id(&o.name))?;
                let desc = if o.installed {
                    None
                } else {
                    Some("Only in the Windows image")
                };
                Some(make_pkg_entry(&r.tweak, desc, Some(map_state(r.state))))
            })
            .collect();
        listed.sort_by_key(|a| a.title.to_ascii_lowercase());
        out.extend(listed);

        let mut gone_seen = HashSet::new();
        let gone_ids: Vec<String> = selection
            .include
            .iter()
            .filter(|id| {
                let key = AppPackages::id_key(id);
                chosen.contains(&key)
                    && AppPackages::package(id).is_some_and(|pkg| {
                        !others_slice
                            .iter()
                            .any(|o| o.name.eq_ignore_ascii_case(pkg))
                    })
                    && gone_seen.insert(key)
            })
            .cloned()
            .collect();
        let names = self.inner.removed_names(&gone_ids);
        for id in gone_ids {
            if let Some(base) = self.inner.catalog().find(&id) {
                let display = names
                    .get(&AppPackages::id_key(&id))
                    .and_then(|o| o.as_deref());
                let named = AppPackages::named(base, display);
                let state = if eval.apps.is_none() {
                    TweakState::Unknown
                } else {
                    TweakState::Applied
                };
                out.push(make_pkg_entry(&named, None, Some(state)));
            }
        }

        for k in Guardrails::kept_apps() {
            out.push(AppEntry {
                tweak_id: None,
                title: k.title.to_owned(),
                description: "On the keep list".to_owned(),
                packages: k.packages.iter().map(|s| (*s).to_owned()).collect(),
                tier: None,
                state: None,
                guarded: true,
                reason: Some(k.reason.to_owned()),
                selected: false,
                rating: None,
                package: false,
            });
        }

        let mut locked: Vec<AppEntry> = others_slice
            .iter()
            .filter(|o| o.kept.is_some())
            .map(|o| {
                let title = o
                    .display_name
                    .clone()
                    .or_else(|| KnownApps::find(&o.name).map(|k| k.name.to_owned()))
                    .unwrap_or_else(|| o.name.clone());
                AppEntry {
                    tweak_id: None,
                    title,
                    description: o.name.clone(),
                    packages: vec![o.name.clone()],
                    tier: None,
                    state: None,
                    guarded: true,
                    reason: o.kept.clone(),
                    selected: false,
                    rating: None,
                    package: true,
                }
            })
            .collect();
        locked.sort_by_key(|a| a.title.to_ascii_lowercase());
        out.extend(locked);

        Ok(out)
    }

    fn apps_set_selected(
        &self,
        tweak_id: &str,
        selected: bool,
    ) -> Result<SelectionChange, BackendError> {
        self.inner.require_admin()?;
        let tweak = self.inner.find_tweak(tweak_id)?;
        if tweak.category != "apps" {
            return Err(BackendError::invalid_params(format!(
                "{} isn't an app.",
                tweak.title
            )));
        }
        let mut id = tweak.id.clone();
        if selected && let Some(package) = AppPackages::package(&tweak.id) {
            let eval = self.inner.evaluated()?;
            let app = eval
                .apps
                .as_deref()
                .and_then(|list| list.iter().find(|o| o.name.eq_ignore_ascii_case(package)))
                .ok_or_else(|| {
                    BackendError::not_found(format!(
                        "Windows doesn't list {package} on this PC. Check the Apps screen again."
                    ))
                })?;
            if let Some(ref kept) = app.kept {
                return Err(BackendError::invalid_params(format!(
                    "Zeroframe doesn't remove {package}. {kept}."
                )));
            }
            id = AppPackages::id(&app.name);
        }
        self.inner.require_idle()?;
        self.inner.run_core_write(|| {
            self.inner.require_idle()?;
            if selected {
                self.inner.choose(&[id], &[])
            } else {
                self.inner.choose(&[], &[id])
            }
        })?
    }

    fn games_list(&self) -> Result<Vec<GameProfile>, BackendError> {
        Ok(Vec::new())
    }

    fn games_set_action(
        &self,
        _exe: &str,
        _action_id: &str,
        _enabled: bool,
    ) -> Result<(), BackendError> {
        Err(BackendError::not_implemented(
            "Game sessions come in a later version of Zeroframe.",
        ))
    }

    fn checklist_list(&self) -> Result<ChecklistReport, BackendError> {
        let marks: Option<Vec<String>> = if !self.inner.deps.elevated {
            None
        } else {
            self.inner.checklist_marks().ok()
        };
        let can_mark = marks.is_some();
        let done_set: BTreeSet<String> = marks.unwrap_or_default().into_iter().collect();

        self.inner.run_core_read(Some("checklist.list"), || {
            let platform = self.inner.deps.platform();
            let sources = (self.inner.deps.checklist_sources_factory)();
            let report = ChecklistBuilder::new(
                &platform,
                sources.as_ref(),
                &self.inner.deps.checklist_catalog,
                self.inner.deps.game_settings_folders.clone(),
            )
            .with_clock(Arc::clone(&self.inner.deps.clock))
            .with_other_account(self.inner.deps.other_account.clone())
            .build(&done_set);

            {
                let mut ids = self
                    .inner
                    .checklist_ids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *ids = report.items.iter().map(|i| i.id.clone()).collect();
            }

            let counts = report.counts();
            ChecklistReport {
                items: report
                    .items
                    .into_iter()
                    .map(|i| ChecklistItem {
                        id: i.id,
                        section: i.section,
                        title: i.title,
                        status: match i.status {
                            crate::checklist::ChecklistStatus::Ok => ChecklistStatus::Ok,
                            crate::checklist::ChecklistStatus::Action => ChecklistStatus::Action,
                        },
                        detected: i.detected,
                        note: i.note,
                        done: i.done,
                        optional: i.optional,
                        why: i.why,
                        steps: i.steps,
                        sources: i.sources.into_iter().map(map_source).collect(),
                        tweak: i.tweak,
                    })
                    .collect(),
                games: report
                    .games
                    .into_iter()
                    .map(|g| ChecklistGame {
                        id: g.id,
                        name: g.name,
                        account: g.account,
                    })
                    .collect(),
                taken: format_with_offset(report.taken, report.taken_offset_minutes),
                counts: ChecklistCounts {
                    to_change: counts.to_change,
                    optional: counts.optional,
                    disputed: counts.disputed,
                    fine: counts.fine,
                },
                can_mark,
                port_history: report.port_history.map(|p| PortHistory {
                    recent_count: p.recent_count,
                    month_count: p.month_count,
                    latest: p.latest.map(|t| t.to_iso8601_o()),
                }),
            }
        })
    }

    fn checklist_set_done(&self, id: &str, done: bool) -> Result<(), BackendError> {
        self.inner.require_admin()?;
        self.inner.require_idle()?;
        self.inner.run_core_write(|| {
            self.inner.require_idle()?;
            let mut marks: BTreeSet<String> = self.inner.checklist_marks()?.into_iter().collect();
            if done {
                let known = self
                    .inner
                    .checklist_ids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(id);
                if !known {
                    return Err(BackendError::not_found(format!(
                        "The checklist has no item \"{id}\". Check again and retry."
                    )));
                }
            }
            let changed = if done {
                marks.insert(id.to_owned())
            } else {
                marks.remove(id)
            };
            if !changed {
                return Ok(());
            }
            let sorted: Vec<String> = marks.into_iter().collect();
            self.inner
                .settings()?
                .set_json(CHECKLIST_KEY, &sorted)
                .map_err(|e| BackendError::storage(format!("Can't save checklist marks: {e}")))
        })?
    }

    fn set_event_handler(&self, handler: Option<EventHandler>) {
        self.inner.events.set_handler(handler);
    }

    fn subscribe_events(&self) -> mpsc::Receiver<BridgeEvent> {
        self.inner.events.subscribe()
    }

    fn shutdown(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        {
            let mut gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
            gate.shutting_down = true;
            self.inner.eval_cv.notify_all();
            while gate.changing {
                let now = Instant::now();
                if now >= deadline {
                    return Err("Timed out waiting for active change to finish.".to_owned());
                }
                let wait = deadline.saturating_duration_since(now);
                let (next_gate, _) = self
                    .inner
                    .eval_cv
                    .wait_timeout(gate, wait)
                    .unwrap_or_else(|e| e.into_inner());
                gate = next_gate;
            }
        }

        let handles: Vec<JoinHandle<()>> = {
            let mut workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *workers)
        };
        let mut remaining = Vec::new();
        for handle in handles {
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                remaining.push(handle);
            }
        }
        if !remaining.is_empty() {
            let mut workers = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
            workers.extend(remaining);
            return Err("Timed out waiting for background apply worker to finish.".to_owned());
        }

        // Drain any in-flight core work and release the cached database handle.
        let _core_guard = self.inner.core.write().unwrap_or_else(|e| e.into_inner());
        *self
            .inner
            .database_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pure conversion & validation helpers
// ---------------------------------------------------------------------------

fn last_entry_of(batch: &JournalBatch) -> i32 {
    batch.entries.iter().map(|e| e.seq).max().unwrap_or(-1)
}

fn require_batch_extent(batch_id: &str, last_entry: Option<i32>) -> Result<(), BackendError> {
    if batch_id.trim().is_empty() || matches!(last_entry, Some(n) if n < -1) {
        return Err(BackendError::invalid_params(
            "Undo needs a batch id and a valid confirmed history extent.",
        ));
    }
    Ok(())
}

fn dedup_preserve(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect()
}

fn plan_item(tweak: &Tweak, package: Option<PackagePreview>) -> PlanItem {
    PlanItem {
        id: tweak.id.clone(),
        title: tweak.title.clone(),
        category: tweak.category.clone(),
        requires_reboot: tweak.requires_reboot,
        package,
    }
}

fn tweak_summary(r: &TweakReport, left_out: bool) -> TweakSummary {
    let t = &r.tweak;
    TweakSummary {
        id: t.id.clone(),
        category: t.category.clone(),
        title: t.title.clone(),
        description: t.description.clone(),
        evidence: map_evidence(t.evidence),
        tier: map_tier(t.tier),
        vanguard: map_vanguard(t.vanguard),
        scope: map_scope(t.scope),
        requires_reboot: t.requires_reboot,
        state: map_state(r.state),
        state_reason: r.state_reason().map(str::to_owned),
        profiles: t.profiles.clone(),
        left_out,
    }
}

fn tweak_details(r: &TweakReport) -> TweakDetails {
    let t = &r.tweak;
    TweakDetails {
        id: t.id.clone(),
        category: t.category.clone(),
        title: t.title.clone(),
        description: t.description.clone(),
        evidence: map_evidence(t.evidence),
        tier: map_tier(t.tier),
        vanguard: map_vanguard(t.vanguard),
        scope: map_scope(t.scope),
        requires_reboot: t.requires_reboot,
        state: map_state(r.state),
        state_reason: r.state_reason().map(str::to_owned),
        profiles: t.profiles.clone(),
        changes: r.ops.iter().map(describe_op).collect(),
        evidence_note: t.evidence_note.clone(),
        undo_note: t.undo_note.clone(),
        sources: t.sources.iter().cloned().map(map_source).collect(),
        depends_on: t.depends_on.clone(),
    }
}

fn describe_op(op: &OpReport) -> TweakChange {
    let e = &op.evaluation;
    let known = matches!(e.status, ModelOpStatus::Pending | ModelOpStatus::Satisfied);
    TweakChange {
        kind: op.operation.kind().to_owned(),
        display: op.description.clone(),
        status: map_op_status(e.status),
        current: known.then(|| e.current.clone()),
        target: known.then(|| e.target.clone()),
        note: e.note.clone(),
    }
}

fn format_with_offset(utc: UtcTime, offset_minutes: i32) -> String {
    if offset_minutes == 0 {
        return utc.to_iso8601_o();
    }
    let shifted_nanos = utc.unix_nanos() + (offset_minutes as i128) * 60 * 1_000_000_000;
    let shifted = UtcTime::from_unix_nanos(shifted_nanos);
    let (y, mo, d, h, mi, s, nanos) = shifted.to_ymdhms_nanos();
    let frac7 = nanos / 100;
    let sign = if offset_minutes >= 0 { '+' } else { '-' };
    let abs_min = offset_minutes.unsigned_abs();
    let oh = abs_min / 60;
    let om = abs_min % 60;
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{frac7:07}{sign}{oh:02}:{om:02}")
}

fn map_evidence(v: ModelEvidence) -> Evidence {
    match v {
        ModelEvidence::Measured => Evidence::Measured,
        ModelEvidence::Recommended => Evidence::Recommended,
        ModelEvidence::Situational => Evidence::Situational,
        ModelEvidence::Harmful => Evidence::Harmful,
    }
}

fn map_tier(v: ModelTier) -> Tier {
    match v {
        ModelTier::Safe => Tier::Safe,
        ModelTier::Moderate => Tier::Moderate,
        ModelTier::Expert => Tier::Expert,
    }
}

fn map_vanguard(v: ModelVanguardStatus) -> VanguardStatus {
    match v {
        ModelVanguardStatus::Safe => VanguardStatus::Safe,
        ModelVanguardStatus::Required => VanguardStatus::Required,
        ModelVanguardStatus::Risk => VanguardStatus::Risk,
        ModelVanguardStatus::Unknown => VanguardStatus::Unknown,
    }
}

fn map_scope(v: ModelTweakScope) -> TweakScope {
    match v {
        ModelTweakScope::Machine => TweakScope::Machine,
        ModelTweakScope::User => TweakScope::User,
        ModelTweakScope::Session => TweakScope::Session,
    }
}

fn map_state(v: ModelTweakState) -> TweakState {
    match v {
        ModelTweakState::Applied => TweakState::Applied,
        ModelTweakState::NotApplied => TweakState::NotApplied,
        ModelTweakState::Partial => TweakState::Partial,
        ModelTweakState::NotApplicable => TweakState::NotApplicable,
        ModelTweakState::Unknown => TweakState::Unknown,
    }
}

fn map_op_status(v: ModelOpStatus) -> OpStatus {
    match v {
        ModelOpStatus::Satisfied => OpStatus::Satisfied,
        ModelOpStatus::Pending => OpStatus::Pending,
        ModelOpStatus::NotApplicable => OpStatus::NotApplicable,
        ModelOpStatus::Unknown => OpStatus::Unknown,
    }
}

fn map_step_status(v: ModelTweakStepStatus) -> TweakStepStatus {
    match v {
        ModelTweakStepStatus::Running => TweakStepStatus::Running,
        ModelTweakStepStatus::Done => TweakStepStatus::Done,
        ModelTweakStepStatus::Failed => TweakStepStatus::Failed,
        ModelTweakStepStatus::Skipped => TweakStepStatus::Skipped,
    }
}

fn map_source(s: ModelSource) -> Source {
    Source {
        label: s.label,
        url: s.url,
    }
}

fn map_app_rating(r: CatalogAppRating) -> AppRating {
    match r {
        CatalogAppRating::Safe => AppRating::Safe,
        CatalogAppRating::Optional => AppRating::Optional,
        CatalogAppRating::Unsafe => AppRating::Unsafe,
    }
}

fn map_explorer_restart(r: explorer_restart::ExplorerRestartResult) -> ExplorerRestartResult {
    ExplorerRestartResult {
        restarted: r.restarted,
        message: r.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_summary_filters_smbios_placeholders() {
        let empty = FirmwareInfo {
            bios_version: Some("F19".to_owned()),
            bios_date: None,
            board_maker: Some("To Be Filled By O.E.M.".to_owned()),
            board_product: Some("Default string".to_owned()),
        };
        assert_eq!(LiveBackend::board_summary(&empty), None);

        let real = FirmwareInfo {
            bios_version: Some(" F19 ".to_owned()),
            bios_date: None,
            board_maker: Some("Gigabyte Technology Co., Ltd.".to_owned()),
            board_product: Some("B550M AORUS ELITE".to_owned()),
        };
        assert_eq!(
            LiveBackend::board_summary(&real),
            Some(BoardSummary {
                name: "Gigabyte B550M AORUS ELITE".to_owned(),
                bios: Some("F19".to_owned()),
            })
        );
    }

    #[test]
    fn format_with_offset_preserves_signed_utc_offsets() {
        let utc = UtcTime::from_ymdhms_nanos(2026, 10, 27, 20, 0, 0, 0).unwrap();
        assert_eq!(
            format_with_offset(utc, 0),
            "2026-10-27T20:00:00.0000000+00:00"
        );
        assert_eq!(
            format_with_offset(utc, -300),
            "2026-10-27T15:00:00.0000000-05:00"
        );
        assert_eq!(
            format_with_offset(utc, 120),
            "2026-10-27T22:00:00.0000000+02:00"
        );
    }

    #[test]
    fn list_history_distinguishes_storage_errors_from_unreadable_batches() {
        use crate::engine::journal::MemoryJournalStore;
        use crate::model::{BatchKind, RegKind};
        use crate::platform::fake::FakePlatform;

        let fake = FakePlatform::new();
        let catalog = TweakCatalog::new(Vec::new());
        let store = MemoryJournalStore::new();
        let make_batch = |id: &str| JournalBatch {
            id: id.to_owned(),
            created_at: UtcTime::parse_iso8601("2026-10-28T12:00:00Z").unwrap(),
            machine: "TEST".to_owned(),
            user_name: "user".to_owned(),
            restore_point: None,
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 0,
            entries: vec![JournalEntry {
                seq: 0,
                tweak_id: "test.one".to_owned(),
                op_index: 0,
                description: "op".to_owned(),
                operation: Operation::Registry {
                    hive: RegHive::Hkcu,
                    path: r"Software\Test".to_owned(),
                    name: "A".to_owned(),
                    reg_type: RegKind::Dword,
                    value: Some(serde_json::json!(1)),
                    delete: false,
                },
                snapshot: Some(r#"{"previous":null}"#.to_owned()),
                at: UtcTime::parse_iso8601("2026-10-28T12:00:00Z").unwrap(),
                status: EntryStatus::Applied,
                error: None,
            }],
        };

        store.create_batch(&make_batch("b-unreadable")).unwrap();
        store.mark_unreadable("b-unreadable");
        let list =
            LiveBackend::list_history(&store, &catalog, fake.context().backups.as_ref()).unwrap();
        assert_eq!(list.len(), 1);
        assert!(!list[0].readable);

        // Transient SQLite/storage failure must return Err(Storage), never readable=false.
        store.create_batch(&make_batch("b-busy")).unwrap();
        store.mark_storage_error("b-busy");
        let err = LiveBackend::list_history(&store, &catalog, fake.context().backups.as_ref())
            .unwrap_err();
        assert_eq!(err.code, super::super::backend::BackendErrorCode::Storage);
        assert!(err.message.contains("SQLite error 5"));
    }

    #[test]
    fn change_lane_guard_recovers_on_panic_and_shutdown_blocks_new_work() {
        use crate::model::SystemClock;
        use crate::platform::fake::{
            FakeChecklistSources, FakePlatform, FakeScanSources, FakeSystemReader,
        };
        use crate::storage::sqlite_trait::{PlainFs, SQLITE_IOERR, SqliteConnection, SqliteError};

        struct DummySqlite;
        impl SqliteBackend for DummySqlite {
            fn open(
                &self,
                _path: &std::path::Path,
                _read_only: bool,
            ) -> Result<Box<dyn SqliteConnection>, SqliteError> {
                Err(SqliteError::from_code(SQLITE_IOERR, "unused"))
            }
        }

        let dir = std::env::temp_dir().join(format!("zf-live-guard-{}", std::process::id()));
        let deps = LiveBackendDeps::new(
            Arc::new(|| FakePlatform::new().context()),
            Arc::new(|| Arc::new(FakeScanSources::default())),
            Arc::new(|| Arc::new(FakeChecklistSources::default())),
            Arc::new(|| Arc::new(FakeSystemReader::default())),
            Arc::new(DummySqlite),
            Arc::new(PlainFs::new(&dir)),
            dir.clone(),
            Arc::new(SystemClock),
            Arc::new(|| panic!("simulated restart panic")),
        )
        .unwrap()
        .with_elevated(true);

        let backend = LiveBackend::new(deps);

        // Panic inside system_restart must NOT wedge gate.changing.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = backend.system_restart();
        }));
        assert!(panicked.is_err());
        assert!(backend.inner.require_idle().is_ok());

        // Panic inside run_undo must clear undo.running and release gate.changing.
        let panicked_undo = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = backend.inner.run_undo(Some("b1".to_owned()), None, || {
                panic!("simulated undo panic")
            });
        }));
        assert!(panicked_undo.is_err());
        assert!(backend.inner.require_idle().is_ok());
        let st = backend.changes_status().unwrap();
        assert!(!st.undo.unwrap().running);

        // Shutdown marks shutting_down and rejects subsequent work cleanly.
        backend.shutdown(Duration::from_secs(2)).unwrap();
        assert_eq!(
            backend.scan_run().unwrap_err().code,
            super::super::backend::BackendErrorCode::Busy
        );
        assert_eq!(
            backend.inner.begin_change().err().unwrap().code,
            super::super::backend::BackendErrorCode::Busy
        );
        assert_eq!(
            backend.inner.database().err().unwrap().code,
            super::super::backend::BackendErrorCode::Busy
        );
    }

    #[test]
    fn concurrent_read_only_probes_do_not_serialize_on_core_lock() {
        use crate::model::SystemClock;
        use crate::platform::fake::{
            FakeChecklistSources, FakePlatform, FakeScanSources, FakeSystemReader,
        };
        use crate::storage::sqlite_trait::{PlainFs, SQLITE_IOERR, SqliteConnection, SqliteError};

        struct DummySqlite;
        impl SqliteBackend for DummySqlite {
            fn open(
                &self,
                _path: &std::path::Path,
                _read_only: bool,
            ) -> Result<Box<dyn SqliteConnection>, SqliteError> {
                Err(SqliteError::from_code(SQLITE_IOERR, "unused"))
            }
        }

        let arrived = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrived_scan = Arc::clone(&arrived);
        let arrived_check = Arc::clone(&arrived);

        let wait_both = |barrier: &Arc<(Mutex<usize>, Condvar)>| -> bool {
            let (lock, cv) = &**barrier;
            let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
            *count += 1;
            if *count >= 2 {
                cv.notify_all();
                return true;
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while *count < 2 {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let (g, _) = cv
                    .wait_timeout(count, deadline.saturating_duration_since(now))
                    .unwrap_or_else(|e| e.into_inner());
                count = g;
            }
            true
        };

        let dir = std::env::temp_dir().join(format!("zf-live-rwlock-{}", std::process::id()));
        let deps = LiveBackendDeps::new(
            Arc::new(|| FakePlatform::new().context()),
            Arc::new(move || {
                assert!(
                    wait_both(&arrived_scan),
                    "scan_run waited >2s for checklist_list; core lock serialized reads"
                );
                Arc::new(FakeScanSources::default())
            }),
            Arc::new(move || {
                assert!(
                    wait_both(&arrived_check),
                    "checklist_list waited >2s for scan_run; core lock serialized reads"
                );
                Arc::new(FakeChecklistSources::default())
            }),
            Arc::new(|| Arc::new(FakeSystemReader::default())),
            Arc::new(DummySqlite),
            Arc::new(PlainFs::new(&dir)),
            dir,
            Arc::new(SystemClock),
            Arc::new(|| Ok(())),
        )
        .unwrap();

        let backend = Arc::new(LiveBackend::new(deps));
        let b1 = Arc::clone(&backend);
        let b2 = Arc::clone(&backend);

        let t1 = thread::spawn(move || b1.scan_run());
        let t2 = thread::spawn(move || b2.checklist_list());

        assert!(t1.join().unwrap().is_ok());
        assert!(t2.join().unwrap().is_ok());
    }
}
