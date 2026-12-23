//! Application state and non-blocking backend / updater orchestration for the Zeroframe desktop UI.
//!
//! All live backend and updater I/O runs off the UI thread via `rune::task::spawn` and posts results
//! back through `AppHandle::update`. In headless mode (`AppState::new_headless`), backend calls run
//! synchronously against the injected `Backend` and never touch Win32 registry, network,
//! `AppData`, or real system state.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rune::{AppHandle, ColorScheme, TextEdit};
use zeroframe_core::api::{
    AppEntry, ApplyFinished, ApplyProgress, ApplyRestorePoint, ApplyStarted, Backend, BackendError,
    BridgeEvent, ChangeStatus, ChecklistCounts, ChecklistGame, ChecklistItem, ChecklistReport,
    ChecklistStatus, GameProfile, HistoryBatch, NoopBackend, PlanApplyParams, PlanItem,
    PlanPreview, PortHistory, ProfileId, RevertAllParams, RevertBatchExtent, RevertParams,
    RevertSummary, RunStatus, ScanFixParams, ScanReport, SelectionChange, SessionAction,
    SetupAnswerParams, SetupApplyParams, SetupChoice, SetupPreview, SystemInfo, Tier, TweakDetails,
    TweakState, TweakStepStatus, TweakSummary, UndoStatus,
};
use zeroframe_update::{AppUpdateInfo, UpdateApplyError};

use crate::platform::{self, AppLog, AppPrefs, SingleInstanceGuard};
use crate::theme::ThemeMode;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Primary navigation routes in the Zeroframe desktop sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Route {
    #[default]
    Overview,
    Optimize,
    Apps,
    Review,
    Checklist,
    History,
    GameSession,
}

impl Route {
    pub fn all() -> &'static [Route] {
        &[
            Route::Overview,
            Route::Optimize,
            Route::Apps,
            Route::Review,
            Route::Checklist,
            Route::History,
            Route::GameSession,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Overview => "Overview",
            Route::Optimize => "Optimize",
            Route::Apps => "Apps",
            Route::Review => "Review",
            Route::Checklist => "Checklist",
            Route::History => "History",
            Route::GameSession => "Game session",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Route::Overview => "overview",
            Route::Optimize => "optimize",
            Route::Apps => "apps",
            Route::Review => "review",
            Route::Checklist => "checklist",
            Route::History => "history",
            Route::GameSession => "game-session",
        }
    }
}

/// Lifecycle phase of an in-app self-update check or install.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying,
    Applying,
    Failed {
        message: String,
        not_writable: bool,
    },
}

/// High-level stage of an active or completed apply run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApplyStage {
    #[default]
    Idle,
    RestorePoint,
    Running,
    Finished,
    Cancelled,
}

/// Live state of an apply run (`plan.apply`, `setup.apply`, or `scan.fix`).
#[derive(Debug, Clone, Default)]
pub struct ApplyRunState {
    pub batch_id: Option<String>,
    pub stage: ApplyStage,
    pub restore_point: Option<ApplyRestorePoint>,
    pub total: usize,
    pub completed: usize,
    pub current_title: String,
    pub steps: Vec<ApplyProgress>,
    pub finished: Option<ApplyFinished>,
    pub log_expanded: bool,
    pub log_lines: Vec<String>,
    pub show_reboot_prompt: bool,
    pub skip_restore_point: bool,
    pub new_users: bool,
    pub starting: bool,
    pub error: Option<String>,
}

/// Two-step setup wizard modal state:
/// - Step 0: Optional feature choices (skipped automatically when `choices` is empty).
/// - Step 1: Dry-run setup preview, `new_users` toggle, and "Apply setup".
#[derive(Debug, Clone)]
pub struct SetupWizardState {
    pub step: u8,
    pub choices: Vec<SetupChoice>,
    pub selected_answers: BTreeMap<String, String>,
    pub answers_dirty: bool,
    pub new_users: bool,
    pub preview: Option<SetupPreview>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Confirmation dialog state for single-tweak, single-batch, or full-history undo.
#[derive(Debug, Clone)]
pub struct UndoConfirmState {
    pub batch_id: Option<String>,
    pub tweak_ids: Vec<String>,
    pub all: bool,
    pub title: String,
    pub description: String,
    pub item_count: usize,
    pub last_entry: Option<String>,
    pub expected_tokens: Vec<String>,
    pub busy: bool,
    pub error: Option<String>,
}

/// Transient toast banner displayed at the top of the workspace.
#[derive(Debug, Clone)]
pub struct NoticeToast {
    pub message: String,
    pub is_error: bool,
}

/// Filter pills for the Checklist screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChecklistFilter {
    #[default]
    All,
    Attention,
    Done,
    Later,
}

/// Remembers what started an apply run so `retry_apply_with_skip_restore_point` can replay it.
#[derive(Debug, Clone)]
enum ApplyRequestKind {
    Plan {
        tweak_ids: Vec<String>,
        items: Option<Vec<PlanItem>>,
    },
    Setup {
        new_users: bool,
        items: Option<Vec<PlanItem>>,
    },
    ScanFix {
        finding_ids: Vec<String>,
        items: Option<Vec<PlanItem>>,
    },
}

/// Complete reactive state for the Zeroframe desktop application.
pub struct AppState {
    pub backend: Arc<dyn Backend>,
    pub app_handle: Option<AppHandle<AppState>>,
    pub log: Option<AppLog>,
    pub single_instance: Arc<Mutex<Option<SingleInstanceGuard>>>,
    pub route: Route,
    pub elevated: bool,
    pub other_account: Option<String>,
    pub headless: bool,
    pub demo: bool,
    pub smoke: bool,
    pub dark_mode: bool,
    pub theme_mode: ThemeMode,
    pub auto_check_updates: bool,
    pub system_info: Option<SystemInfo>,
    pub tweaks: Vec<TweakSummary>,
    pub apps: Vec<AppEntry>,
    pub games: Vec<GameProfile>,
    pub checklist: Vec<ChecklistItem>,
    pub checklist_games: Vec<ChecklistGame>,
    pub checklist_counts: Option<ChecklistCounts>,
    pub port_history: Option<PortHistory>,
    pub history: Vec<HistoryBatch>,
    pub change_status: Option<ChangeStatus>,
    pub plan_preview: Option<PlanPreview>,
    pub scan_report: Option<ScanReport>,
    pub scan_busy: bool,
    pub preview_busy: bool,
    pub apply_run: ApplyRunState,
    pub last_undo_outcome: Option<UndoStatus>,
    pub setup_wizard: Option<SetupWizardState>,
    pub tweak_details: Option<TweakDetails>,
    pub tweak_details_loading: bool,
    pub checklist_details: Option<ChecklistItem>,
    pub expert_risk_target: Option<String>,
    pub undo_confirm: Option<UndoConfirmState>,
    pub available_update: Option<AppUpdateInfo>,
    pub update_check_busy: bool,
    pub update_check_feedback: Option<(String, bool)>,
    pub update_phase: UpdatePhase,
    pub cancel_update: Arc<AtomicBool>,
    pub update_gen: u64,
    pub show_update_modal: bool,
    pub show_settings_modal: bool,
    pub show_license_modal: bool,
    pub notice: Option<NoticeToast>,
    pub busy_flag: Arc<AtomicBool>,
    pub ui_ready_logged: bool,
    pub loading_initial: bool,
    pub hydrate_remaining: usize,
    pub hydrate_pending: Arc<Mutex<BTreeSet<&'static str>>>,
    pub hydrate_done: Arc<AtomicBool>,
    pub fatal_error: Option<String>,
    pub optimize_search: TextEdit,
    pub optimize_search_text: String,
    pub optimize_category: String,
    pub optimize_tier: String,
    pub apps_search: TextEdit,
    pub apps_search_text: String,
    pub apps_group: String,
    pub checklist_filter: ChecklistFilter,
    pub checklist_search: TextEdit,
    pub checklist_search_text: String,
    pub expanded_batches: BTreeSet<String>,

    /// Tweaks switched on in Optimize (or queued from Apps) awaiting Review and Apply.
    pub pending_tweak_ids: BTreeSet<String>,
    /// Whether the user has acknowledged the Expert risk dialog in this session.
    pub expert_acknowledged: bool,
    /// Whether the host allows marking checklist items as done (mirrors `ChecklistReport.can_mark`).
    pub checklist_can_mark: bool,
    /// Timestamp string from the latest `checklist.list` report.
    pub checklist_taken: Option<String>,

    system_dark_mode: bool,
    last_apply_request: Option<ApplyRequestKind>,
    apply_events_buffered: Vec<BridgeEvent>,
    elsewhere_batch_id: Option<String>,
    finished_batch_ids: BTreeSet<String>,
}

impl AppState {
    /// Creates a live desktop `AppState` backed by `backend` (either `LiveBackend` or
    /// `MockBackend` in `--demo` mode). Call [`set_app_handle`] and [`hydrate_async`] once the
    /// Rune `App` handle is available.
    #[allow(clippy::too_many_arguments)]
    pub fn new_live(
        backend: Arc<dyn Backend>,
        elevated: bool,
        demo: bool,
        smoke: bool,
        dark_mode: bool,
        theme_mode: ThemeMode,
        auto_check_updates: bool,
        log: Option<AppLog>,
        single_instance: Arc<Mutex<Option<SingleInstanceGuard>>>,
    ) -> Self {
        Self {
            backend,
            app_handle: None,
            log,
            single_instance,
            route: Route::Overview,
            elevated,
            other_account: None,
            headless: false,
            demo,
            smoke,
            dark_mode,
            theme_mode,
            auto_check_updates,
            system_info: None,
            tweaks: Vec::new(),
            apps: Vec::new(),
            games: Vec::new(),
            checklist: Vec::new(),
            checklist_games: Vec::new(),
            checklist_counts: None,
            port_history: None,
            history: Vec::new(),
            change_status: None,
            plan_preview: None,
            scan_report: None,
            scan_busy: false,
            preview_busy: false,
            apply_run: ApplyRunState::default(),
            last_undo_outcome: None,
            setup_wizard: None,
            tweak_details: None,
            tweak_details_loading: false,
            checklist_details: None,
            expert_risk_target: None,
            undo_confirm: None,
            available_update: None,
            update_check_busy: false,
            update_check_feedback: None,
            update_phase: UpdatePhase::Idle,
            cancel_update: Arc::new(AtomicBool::new(false)),
            update_gen: 0,
            show_update_modal: false,
            show_settings_modal: false,
            show_license_modal: false,
            notice: None,
            busy_flag: Arc::new(AtomicBool::new(false)),
            ui_ready_logged: false,
            loading_initial: true,
            hydrate_remaining: 0,
            hydrate_pending: Arc::new(Mutex::new(BTreeSet::new())),
            hydrate_done: Arc::new(AtomicBool::new(false)),
            fatal_error: None,
            optimize_search: TextEdit::default(),
            optimize_search_text: String::new(),
            optimize_category: "all".to_owned(),
            optimize_tier: "all".to_owned(),
            apps_search: TextEdit::default(),
            apps_search_text: String::new(),
            apps_group: "all".to_owned(),
            checklist_filter: ChecklistFilter::All,
            checklist_search: TextEdit::default(),
            checklist_search_text: String::new(),
            expanded_batches: BTreeSet::new(),
            pending_tweak_ids: BTreeSet::new(),
            expert_acknowledged: false,
            checklist_can_mark: elevated,
            checklist_taken: None,
            system_dark_mode: dark_mode,
            last_apply_request: None,
            apply_events_buffered: Vec::new(),
            elsewhere_batch_id: None,
            finished_batch_ids: BTreeSet::new(),
        }
    }

    /// Creates a deterministic headless `AppState` and hydrates it synchronously from `backend`.
    /// Never touches Win32 registry, network, `AppData`, or real system state.
    pub fn new_headless(backend: Arc<dyn Backend>) -> Self {
        let mut state = Self::new_live(
            backend,
            true,
            true,
            false,
            true,
            ThemeMode::Dark,
            false,
            None,
            Arc::new(Mutex::new(None)),
        );
        state.headless = true;
        state.hydrate_sync();
        state
    }

    /// Creates a fatal-error `AppState` displayed when backend initialization or startup fails.
    pub fn new_fatal(
        error: String,
        dark_mode: bool,
        theme_mode: ThemeMode,
        log: Option<AppLog>,
    ) -> Self {
        let mut state = Self::new_live(
            Arc::new(NoopBackend::new()),
            false,
            false,
            false,
            dark_mode,
            theme_mode,
            false,
            log,
            Arc::new(Mutex::new(None)),
        );
        state.loading_initial = false;
        state.hydrate_done.store(true, Ordering::Release);
        state.fatal_error = Some(error);
        state
    }

    /// Binds the Rune `AppHandle` and wires backend push events into [`handle_bridge_event`].
    pub fn set_app_handle(&mut self, handle: AppHandle<AppState>) {
        self.app_handle = Some(handle.clone());
        handle.set_color_scheme(theme_mode_to_color_scheme(self.theme_mode));

        let event_handle = handle;
        self.backend.set_event_handler(Some(Arc::new(move |ev| {
            event_handle.update(move |state, _tx| {
                state.handle_bridge_event(ev);
            });
        })));
    }

    /// Loads all initial views concurrently off the UI thread via `rune::task::spawn`.
    /// Falls back to [`hydrate_sync`] in headless mode or before an `AppHandle` is attached.
    pub fn hydrate_async(&mut self) {
        if self.should_run_sync() {
            self.hydrate_sync();
            return;
        }
        if self.app_handle.is_none() {
            self.hydrate_sync();
            return;
        }

        const STEPS: [&str; 8] = [
            "system",
            "tweaks",
            "apps",
            "games",
            "checklist",
            "history",
            "changes",
            "scan",
        ];
        self.loading_initial = true;
        self.hydrate_done.store(false, Ordering::Release);
        self.hydrate_remaining = STEPS.len();
        {
            let mut pending = self
                .hydrate_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.clear();
            for step in STEPS {
                pending.insert(step);
            }
        }

        self.spawn_hydrate_step(
            "system",
            |b| b.system_get_info(),
            |s, info| {
                s.apply_system_info(info);
            },
        );
        self.spawn_hydrate_step("tweaks", fetch_all_tweaks, |s, tweaks| {
            s.tweaks = tweaks;
        });
        self.spawn_hydrate_step(
            "apps",
            |b| b.apps_list(),
            |s, apps| {
                s.apps = apps;
            },
        );
        self.spawn_hydrate_step(
            "games",
            |b| b.games_list(),
            |s, games| {
                s.games = games;
            },
        );
        self.spawn_hydrate_step(
            "checklist",
            |b| b.checklist_list(),
            |s, report| {
                s.apply_checklist_report(report);
            },
        );
        self.spawn_hydrate_step(
            "history",
            |b| b.history_list(),
            |s, batches| {
                s.history = batches;
            },
        );
        self.spawn_hydrate_step(
            "changes",
            |b| b.changes_status(),
            |s, status| {
                s.adopt_change_status(status);
            },
        );
        self.spawn_hydrate_step(
            "scan",
            |b| b.scan_run(),
            |s, report| {
                s.scan_report = Some(report);
            },
        );
    }

    fn spawn_hydrate_step<T, F, Apply>(&mut self, step: &'static str, work: F, apply: Apply)
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> Result<T, BackendError> + Send + 'static,
        Apply: FnOnce(&mut AppState, T) + Send + 'static,
    {
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let smoke = self.smoke;
        let log = self.log.clone();
        let spawn_res = rune::task::spawn(format!("zf-hydrate-{step}"), move || {
            let started = Instant::now();
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(backend.as_ref())));
            if smoke && let Some(ref l) = log {
                let elapsed_ms = started.elapsed().as_millis();
                match &outcome {
                    Ok(Ok(_)) => l.info(&format!(
                        "Smoke hydrate '{step}' finished (ok, {elapsed_ms} ms)."
                    )),
                    Ok(Err(err)) => l.info(&format!(
                        "Smoke hydrate '{step}' finished (err {:?}, {elapsed_ms} ms).",
                        err.code
                    )),
                    Err(_) => l.info(&format!(
                        "Smoke hydrate '{step}' finished (panic, {elapsed_ms} ms)."
                    )),
                }
            }
            handle.update(move |state, _tx| {
                if let Ok(Ok(val)) = outcome {
                    apply(state, val);
                }
                state.finish_hydrate_step(step);
            });
        });
        if let Err(err) = spawn_res {
            if let Some(ref l) = self.log {
                l.error(&format!("Failed to spawn hydrate step '{step}': {err}"));
            }
            self.finish_hydrate_step(step);
        }
    }

    /// Deterministically hydrates every initial view synchronously against `self.backend`.
    pub fn hydrate_sync(&mut self) {
        if let Ok(info) = self.backend.system_get_info() {
            self.apply_system_info(info);
        }
        if let Ok(tweaks) = fetch_all_tweaks(self.backend.as_ref()) {
            self.tweaks = tweaks;
        }
        if let Ok(apps) = self.backend.apps_list() {
            self.apps = apps;
        }
        if let Ok(games) = self.backend.games_list() {
            self.games = games;
        }
        if let Ok(report) = self.backend.checklist_list() {
            self.apply_checklist_report(report);
        }
        if let Ok(batches) = self.backend.history_list() {
            self.history = batches;
        }
        if let Ok(status) = self.backend.changes_status() {
            self.adopt_change_status(status);
        }
        if let Ok(report) = self.backend.scan_run() {
            self.scan_report = Some(report);
        }

        self.hydrate_remaining = 0;
        self.hydrate_pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.loading_initial = false;
        self.hydrate_done.store(true, Ordering::Release);
        self.mark_ui_ready_logged();
        self.sync_busy_flag();
    }

    fn finish_hydrate_step(&mut self, step: &'static str) {
        self.hydrate_pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(step);
        self.hydrate_remaining = self.hydrate_remaining.saturating_sub(1);
        if self.hydrate_remaining == 0 {
            self.loading_initial = false;
            self.hydrate_done.store(true, Ordering::Release);
            if self.smoke
                && let Some(ref l) = self.log
            {
                l.info("Smoke hydrate complete (loading_initial=false).");
            }
            self.mark_ui_ready_logged();
            self.sync_busy_flag();
        }
    }

    fn mark_ui_ready_logged(&mut self) {
        // Readiness is logged once by lib.rs::on_frame_drawn after the hydrated frame paints.
        self.ui_ready_logged = true;
    }

    fn apply_system_info(&mut self, info: SystemInfo) {
        self.elevated = info.elevated;
        self.other_account = info.other_account.clone();
        self.system_info = Some(info);
    }

    fn apply_checklist_report(&mut self, report: ChecklistReport) {
        if let Some(ref open) = self.checklist_details
            && let Some(fresh) = report.items.iter().find(|i| i.id == open.id)
        {
            self.checklist_details = Some(fresh.clone());
        }
        self.checklist = report.items;
        self.checklist_games = report.games;
        self.checklist_counts = Some(report.counts);
        self.port_history = report.port_history;
        self.checklist_can_mark = report.can_mark;
        self.checklist_taken = Some(report.taken);
    }

    fn adopt_change_status(&mut self, mut status: ChangeStatus) {
        if let Some(ref run) = status.run
            && run.finished.is_none()
        {
            let already_finished = self.finished_batch_ids.contains(&run.batch_id)
                || (self.apply_run.batch_id.as_deref() == Some(run.batch_id.as_str())
                    && self.apply_run.stage == ApplyStage::Finished)
                || self
                    .change_status
                    .as_ref()
                    .and_then(|cs| cs.run.as_ref())
                    .is_some_and(|prev| prev.batch_id == run.batch_id && prev.finished.is_some());
            if already_finished {
                status.run = None;
            }
        }
        if status.undo.as_ref().is_some_and(|u| u.running)
            && !self.undo_confirm.as_ref().is_some_and(|u| u.busy)
            && self.last_undo_outcome.as_ref().is_some_and(|o| !o.running)
        {
            status.undo = None;
        }

        if let Some(ref run) = status.run
            && self.apply_run.stage == ApplyStage::Idle
            && !self.apply_run.starting
        {
            self.adopt_run_status(run);
        }
        if let Some(ref undo) = status.undo
            && self.last_undo_outcome.is_none()
        {
            self.last_undo_outcome = Some(undo.clone());
        }
        self.change_status = Some(status);
        self.sync_busy_flag();
    }

    fn adopt_run_status(&mut self, run: &RunStatus) {
        let mut next = ApplyRunState {
            batch_id: Some(run.batch_id.clone()),
            stage: if run.finished.is_some() {
                ApplyStage::Finished
            } else if !run.progress.is_empty() {
                ApplyStage::Running
            } else if run.restore_point {
                ApplyStage::RestorePoint
            } else {
                ApplyStage::Running
            },
            restore_point: run.restore_point.then(|| ApplyRestorePoint {
                batch_id: run.batch_id.clone(),
            }),
            total: run.items.len(),
            completed: 0,
            current_title: String::new(),
            steps: Vec::new(),
            finished: run.finished.clone(),
            log_expanded: false,
            log_lines: Vec::new(),
            show_reboot_prompt: run.finished.as_ref().is_some_and(|f| f.reboot_required),
            skip_restore_point: run.skip_restore_point,
            new_users: run.new_users,
            starting: false,
            error: run
                .finished
                .as_ref()
                .and_then(|f| f.error.clone().or_else(|| f.restore_point_error.clone())),
        };

        if run.restore_point {
            next.log_lines
                .push("Creating a Windows restore point...".to_owned());
        }
        for step in &run.progress {
            next.total = next.total.max(step.total.max(0) as usize);
            let title = self.title_for_tweak(&step.tweak_id);
            next.current_title = title.clone();
            upsert_step(&mut next.steps, step.clone());
            next.log_lines.push(format_progress_log_line(step, &title));
        }
        next.completed = next
            .steps
            .iter()
            .filter(|s| s.status != TweakStepStatus::Running)
            .count();

        self.last_apply_request = Some(match run.method.as_str() {
            "setup.apply" => ApplyRequestKind::Setup {
                new_users: run.new_users,
                items: Some(run.items.clone()),
            },
            "scan.fix" => ApplyRequestKind::ScanFix {
                finding_ids: run.finding_ids.clone(),
                items: Some(run.items.clone()),
            },
            _ => ApplyRequestKind::Plan {
                tweak_ids: run.tweak_ids.clone(),
                items: Some(run.items.clone()),
            },
        });
        self.apply_run = next;
    }

    #[inline]
    fn should_run_sync(&self) -> bool {
        self.headless || self.app_handle.is_none()
    }

    // -------------------------------------------------------------------------
    // Navigation & counts
    // -------------------------------------------------------------------------

    /// Switches the active route; automatically loads a fresh plan preview when entering Review
    /// while no apply run is active.
    pub fn navigate(&mut self, route: Route) {
        self.route = route;
        if route == Route::Review
            && self.apply_run.stage == ApplyStage::Idle
            && !self.apply_run.starting
        {
            self.load_plan_preview();
        }
    }

    fn is_app_tweak_id(&self, id: &str) -> bool {
        self.apps.iter().any(|a| a.tweak_id.as_deref() == Some(id))
            || self
                .tweaks
                .iter()
                .any(|t| t.id == id && t.category.eq_ignore_ascii_case("apps"))
            || id.starts_with("apps.")
    }

    /// Number of non-app tweaks currently selected and pending Review / Apply.
    pub fn pending_tweak_count(&self) -> usize {
        self.pending_tweak_ids
            .iter()
            .filter(|id| !self.is_app_tweak_id(id))
            .count()
    }

    /// Whether a tweak is currently in the pending Review / Apply set.
    pub fn is_tweak_pending(&self, id: &str) -> bool {
        self.pending_tweak_ids.contains(id)
    }

    /// Number of unguarded apps selected for removal (or explicitly staged) that still have pending work.
    pub fn pending_app_count(&self) -> usize {
        self.apps
            .iter()
            .filter(|a| {
                !a.guarded
                    && matches!(a.state, Some(TweakState::NotApplied | TweakState::Partial))
                    && a.tweak_id
                        .as_deref()
                        .is_some_and(|tid| a.selected || self.pending_tweak_ids.contains(tid))
            })
            .count()
    }

    /// Stages all selected, unguarded apps with pending removal work into `pending_tweak_ids`
    /// and navigates to `Route::Review`.
    pub fn stage_selected_apps_and_review(&mut self) {
        let mut changed = false;
        for app in &self.apps {
            if !app.guarded
                && app.selected
                && matches!(
                    app.state,
                    Some(TweakState::NotApplied | TweakState::Partial)
                )
                && let Some(ref tid) = app.tweak_id
                && self.pending_tweak_ids.insert(tid.clone())
            {
                changed = true;
            }
        }
        if changed {
            self.plan_preview = None;
        }
        self.navigate(Route::Review);
    }

    /// Returns `true` when `pending_tweak_ids` holds staged picks that [`clear_pending`] can clear
    /// without mutating saved app selections in the host.
    pub fn has_clearable_pending(&self) -> bool {
        !self.pending_tweak_ids.is_empty()
    }

    /// Number of non-optional checklist items that still need attention.
    pub fn checklist_attention_count(&self) -> usize {
        if let Some(ref counts) = self.checklist_counts {
            counts.to_change.max(0) as usize
        } else {
            self.checklist
                .iter()
                .filter(|item| {
                    item.status == ChecklistStatus::Action && !item.done && !item.optional
                })
                .count()
        }
    }

    /// Clears all pending tweak picks and any cached plan preview.
    pub fn clear_pending(&mut self) {
        self.pending_tweak_ids.clear();
        self.plan_preview = None;
    }

    // -------------------------------------------------------------------------
    // Guards & notices
    // -------------------------------------------------------------------------

    /// Returns `true` while any apply run or undo mutation is active locally or in the host.
    pub fn is_change_busy(&self) -> bool {
        let apply_active = self.apply_run.starting
            || matches!(
                self.apply_run.stage,
                ApplyStage::RestorePoint | ApplyStage::Running
            );
        let undo_active = self.undo_confirm.as_ref().is_some_and(|u| u.busy)
            || self.last_undo_outcome.as_ref().is_some_and(|u| u.running);
        let host_active = self.change_status.as_ref().is_some_and(|cs| {
            cs.run.as_ref().is_some_and(|r| r.finished.is_none())
                || cs.undo.as_ref().is_some_and(|u| u.running)
        });
        apply_active || undo_active || host_active || self.elsewhere_batch_id.is_some()
    }

    /// Returns `true` while staged self-update binaries are being swapped in place.
    pub fn is_applying_update(&self) -> bool {
        matches!(self.update_phase, UpdatePhase::Applying)
    }

    /// Returns `true` when it is safe to close the desktop window or allow Windows logoff/shutdown.
    pub fn can_close(&self) -> bool {
        !self.is_change_busy() && !self.is_applying_update()
    }

    /// Publishes `!self.can_close()` into the shared `WM_QUERYENDSESSION` atomic guard.
    pub fn sync_busy_flag(&self) {
        self.busy_flag.store(!self.can_close(), Ordering::Release);
    }

    pub fn show_notice(&mut self, msg: impl Into<String>, is_error: bool) {
        self.notice = Some(NoticeToast {
            message: msg.into(),
            is_error,
        });
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    // -------------------------------------------------------------------------
    // Theme & preferences
    // -------------------------------------------------------------------------

    /// Cycles `System -> Light -> Dark -> System`.
    pub fn cycle_theme(&mut self) {
        let next = match self.theme_mode {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        };
        self.set_theme_mode(next);
    }

    /// Sets the theme mode, updates `dark_mode` and native chrome scheme, and persists prefs when
    /// neither headless nor smoke mode is active.
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
        let system_dark = if self.headless {
            self.system_dark_mode
        } else {
            platform::system_prefers_dark()
        };
        self.system_dark_mode = system_dark;
        self.dark_mode = mode.resolve_dark(system_dark);

        if let Some(ref handle) = self.app_handle {
            handle.set_color_scheme(theme_mode_to_color_scheme(mode));
        }
        self.persist_prefs();
    }

    /// Toggles automatic startup update checks and persists preferences when live.
    pub fn toggle_auto_check_updates(&mut self) {
        self.auto_check_updates = !self.auto_check_updates;
        self.persist_prefs();
    }

    fn persist_prefs(&self) {
        if self.headless || self.smoke {
            return;
        }
        let theme_str = match self.theme_mode {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let prefs = AppPrefs {
            theme_mode: theme_str.to_owned(),
            auto_check_updates: self.auto_check_updates,
        };
        let _ = platform::save_app_prefs(self.elevated, &prefs);
    }

    // -------------------------------------------------------------------------
    // Tweaks, Expert risk gate, Details
    // -------------------------------------------------------------------------

    /// Toggles a non-app, actionable (`NotApplied | Partial`) tweak in the pending review
    /// selection. Selecting an `Expert` tier tweak before the user has acknowledged Expert risk
    /// opens the risk confirmation dialog instead.
    pub fn toggle_tweak(&mut self, id: &str) {
        if self.pending_tweak_ids.remove(id) {
            self.plan_preview = None;
            return;
        }

        let Some(tweak) = self.tweaks.iter().find(|t| t.id == id) else {
            return;
        };
        if !is_tweak_stageable(tweak) {
            return;
        }

        if tweak.tier == Tier::Expert && !self.expert_acknowledged {
            self.expert_risk_target = Some(id.to_owned());
            return;
        }

        self.pending_tweak_ids.insert(id.to_owned());
        self.plan_preview = None;
    }

    /// Explicitly brings an already-applied, left-out non-app tweak back into Quick Setup
    /// via `tweaks.select`, surfacing any `SelectionChange` notice and refreshing tweaks.
    pub fn add_left_out_tweak_to_setup(&mut self, id: &str) {
        let eligible = self.tweaks.iter().any(|t| {
            t.id == id
                && t.state == TweakState::Applied
                && t.left_out
                && !t.category.eq_ignore_ascii_case("apps")
        });
        if !eligible {
            return;
        }
        if !self.elevated {
            self.show_notice("This needs Zeroframe running as administrator.", true);
            return;
        }
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Changes are running. Edit the selection when they finish."
                },
                true,
            );
            return;
        }

        if self.should_run_sync() {
            match self.backend.tweaks_select(id) {
                Ok(sel) => self.on_tweak_selected(id, sel),
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let id_owned = id.to_owned();
        let _ = rune::task::spawn("zf-tweaks-select", move || {
            let res = backend.tweaks_select(&id_owned);
            handle.update(move |state, _tx| match res {
                Ok(sel) => state.on_tweak_selected(&id_owned, sel),
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    fn on_tweak_selected(&mut self, id: &str, sel: SelectionChange) {
        if let Some(t) = self.tweaks.iter_mut().find(|t| t.id == id) {
            t.left_out = false;
        }
        if let Some(msg) = format_selection_change_notice(&sel) {
            self.show_notice(msg, false);
        }
        self.refresh_tweaks();
    }

    /// Confirms the Expert tier risk warning and adds `id` to the pending tweak selection.
    pub fn approve_expert_risk(&mut self, id: &str) {
        self.expert_risk_target = None;
        let Some(tweak) = self.tweaks.iter().find(|t| t.id == id) else {
            return;
        };
        if !is_tweak_stageable(tweak) {
            return;
        }
        self.expert_acknowledged = true;
        self.pending_tweak_ids.insert(id.to_owned());
        self.plan_preview = None;
    }

    /// Dismisses the Expert tier risk confirmation without selecting the tweak.
    pub fn cancel_expert_risk(&mut self) {
        self.expert_risk_target = None;
    }

    /// Fetches full `TweakDetails` via `tweaks.get` and opens the details panel/modal.
    pub fn open_tweak_details(&mut self, id: &str) {
        self.tweak_details = None;
        self.tweak_details_loading = true;

        if self.should_run_sync() {
            match self.backend.tweaks_get(id) {
                Ok(details) => {
                    self.tweak_details = Some(details);
                    self.tweak_details_loading = false;
                }
                Err(err) => {
                    self.tweak_details_loading = false;
                    self.show_notice(err.message, true);
                }
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            self.tweak_details_loading = false;
            return;
        };
        let backend = Arc::clone(&self.backend);
        let id_owned = id.to_owned();
        let _ = rune::task::spawn("zf-tweaks-get", move || {
            let res = backend.tweaks_get(&id_owned);
            handle.update(move |state, _tx| {
                state.tweak_details_loading = false;
                match res {
                    Ok(details) => state.tweak_details = Some(details),
                    Err(err) => state.show_notice(err.message, true),
                }
            });
        });
    }

    pub fn close_tweak_details(&mut self) {
        self.tweak_details = None;
        self.tweak_details_loading = false;
    }

    // -------------------------------------------------------------------------
    // Apps, Games, Checklist, Scan
    // -------------------------------------------------------------------------

    /// Toggles an app's selection for removal via `apps.setSelected`.
    pub fn toggle_app(&mut self, id: &str) {
        let Some(idx) = self
            .apps
            .iter()
            .position(|a| a.tweak_id.as_deref() == Some(id))
        else {
            return;
        };
        if self.apps[idx].guarded {
            let reason = self.apps[idx]
                .reason
                .clone()
                .unwrap_or_else(|| "Zeroframe keeps this app installed.".to_owned());
            self.show_notice(reason, true);
            return;
        }
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Changes are running. Edit the selection when they finish."
                },
                true,
            );
            return;
        }

        let next_selected = !self.apps[idx].selected;
        let app_title = self.apps[idx].title.clone();
        self.apps[idx].selected = next_selected;
        if !next_selected && self.pending_tweak_ids.remove(id) {
            self.plan_preview = None;
        }

        if self.should_run_sync() {
            match self.backend.apps_set_selected(id, next_selected) {
                Ok(sel) => {
                    self.on_app_selected(&app_title, sel);
                    self.refresh_apps();
                    self.refresh_tweaks();
                }
                Err(err) => {
                    if let Some(a) = self
                        .apps
                        .iter_mut()
                        .find(|a| a.tweak_id.as_deref() == Some(id))
                    {
                        a.selected = !next_selected;
                    }
                    self.show_notice(err.message, true);
                }
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let id_owned = id.to_owned();
        let _ = rune::task::spawn("zf-apps-select", move || {
            let res = backend.apps_set_selected(&id_owned, next_selected);
            handle.update(move |state, _tx| match res {
                Ok(sel) => {
                    state.on_app_selected(&app_title, sel);
                    state.refresh_apps();
                    state.refresh_tweaks();
                }
                Err(err) => {
                    if let Some(a) = state
                        .apps
                        .iter_mut()
                        .find(|a| a.tweak_id.as_deref() == Some(id_owned.as_str()))
                    {
                        a.selected = !next_selected;
                    }
                    state.show_notice(err.message, true);
                }
            });
        });
    }

    fn on_app_selected(&mut self, app_title: &str, sel: SelectionChange) {
        let mut parts = Vec::new();
        if !sel.also_left_out.is_empty() {
            parts.push(format!(
                "{} left out too (needs {app_title}).",
                sel.also_left_out.join(", ")
            ));
        }
        if !sel.also_back.is_empty() {
            parts.push(format!(
                "Also back in selection: {}.",
                sel.also_back.join(", ")
            ));
        }
        if !parts.is_empty() {
            self.show_notice(parts.join(" "), false);
        }
    }

    /// Updates a game session action via `games.setAction`.
    /// `game_id` is the game executable name (`GameProfile.exe`).
    pub fn set_game_action(&mut self, game_id: &str, action: SessionAction) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let prev_enabled = self
            .games
            .iter()
            .find(|g| g.exe.eq_ignore_ascii_case(game_id))
            .and_then(|g| g.session_actions.iter().find(|a| a.id == action.id))
            .map(|a| a.enabled);

        if let Some(g) = self
            .games
            .iter_mut()
            .find(|g| g.exe.eq_ignore_ascii_case(game_id))
            && let Some(a) = g.session_actions.iter_mut().find(|a| a.id == action.id)
        {
            a.enabled = action.enabled;
        }

        if self.should_run_sync() {
            if let Err(err) = self
                .backend
                .games_set_action(game_id, &action.id, action.enabled)
            {
                if let Some(old) = prev_enabled
                    && let Some(g) = self
                        .games
                        .iter_mut()
                        .find(|g| g.exe.eq_ignore_ascii_case(game_id))
                    && let Some(a) = g.session_actions.iter_mut().find(|a| a.id == action.id)
                {
                    a.enabled = old;
                }
                self.show_notice(err.message, true);
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let exe_owned = game_id.to_owned();
        let action_id = action.id;
        let enabled = action.enabled;
        let _ = rune::task::spawn("zf-games-action", move || {
            let res = backend.games_set_action(&exe_owned, &action_id, enabled);
            handle.update(move |state, _tx| {
                if let Err(err) = res {
                    if let Some(old) = prev_enabled
                        && let Some(g) = state
                            .games
                            .iter_mut()
                            .find(|g| g.exe.eq_ignore_ascii_case(&exe_owned))
                        && let Some(a) = g.session_actions.iter_mut().find(|a| a.id == action_id)
                    {
                        a.enabled = old;
                    }
                    state.show_notice(err.message, true);
                }
            });
        });
    }

    /// Marks or unmarks a checklist item via `checklist.setDone` with immediate optimistic counts.
    pub fn set_checklist_done(&mut self, id: &str, done: bool) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let prev_done = self
            .checklist
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.done);

        if let Some(item) = self.checklist.iter_mut().find(|item| item.id == id) {
            item.done = done;
        }
        if let Some(ref mut detail) = self.checklist_details
            && detail.id == id
        {
            detail.done = done;
        }
        self.checklist_counts = Some(compute_checklist_counts(&self.checklist));

        if self.should_run_sync() {
            if let Err(err) = self.backend.checklist_set_done(id, done) {
                if let Some(old) = prev_done {
                    if let Some(item) = self.checklist.iter_mut().find(|item| item.id == id) {
                        item.done = old;
                    }
                    if let Some(ref mut detail) = self.checklist_details
                        && detail.id == id
                    {
                        detail.done = old;
                    }
                }
                self.checklist_counts = Some(compute_checklist_counts(&self.checklist));
                self.show_notice(err.message, true);
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let id_owned = id.to_owned();
        let _ = rune::task::spawn("zf-checklist-done", move || {
            let res = backend.checklist_set_done(&id_owned, done);
            handle.update(move |state, _tx| {
                if let Err(err) = res {
                    if let Some(old) = prev_done {
                        if let Some(item) = state.checklist.iter_mut().find(|i| i.id == id_owned) {
                            item.done = old;
                        }
                        if let Some(ref mut detail) = state.checklist_details
                            && detail.id == id_owned
                        {
                            detail.done = old;
                        }
                    }
                    state.checklist_counts = Some(compute_checklist_counts(&state.checklist));
                    state.show_notice(err.message, true);
                    state.refresh_checklist();
                }
            });
        });
    }

    pub fn open_checklist_details(&mut self, item: ChecklistItem) {
        self.checklist_details = Some(item);
    }

    pub fn close_checklist_details(&mut self) {
        self.checklist_details = None;
    }

    pub fn refresh_checklist(&mut self) {
        if self.should_run_sync() {
            match self.backend.checklist_list() {
                Ok(report) => self.apply_checklist_report(report),
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-refresh-checklist", move || {
            let res = backend.checklist_list();
            handle.update(move |state, _tx| match res {
                Ok(report) => state.apply_checklist_report(report),
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    pub fn refresh_apps(&mut self) {
        if self.should_run_sync() {
            match self.backend.apps_list() {
                Ok(apps) => self.apps = apps,
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-refresh-apps", move || {
            let res = backend.apps_list();
            handle.update(move |state, _tx| match res {
                Ok(apps) => state.apps = apps,
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    pub fn refresh_history(&mut self) {
        if self.should_run_sync() {
            match self.backend.history_list() {
                Ok(batches) => self.history = batches,
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-refresh-history", move || {
            let res = backend.history_list();
            handle.update(move |state, _tx| match res {
                Ok(batches) => state.history = batches,
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    pub fn refresh_tweaks(&mut self) {
        if self.should_run_sync() {
            match fetch_all_tweaks(self.backend.as_ref()) {
                Ok(tweaks) => self.tweaks = tweaks,
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-refresh-tweaks", move || {
            let res = fetch_all_tweaks(backend.as_ref());
            handle.update(move |state, _tx| match res {
                Ok(tweaks) => state.tweaks = tweaks,
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    fn refresh_after_change(&mut self) {
        self.refresh_history();
        self.refresh_tweaks();
        self.refresh_apps();
        self.refresh_checklist();
        self.run_scan();
    }

    /// Runs `scan.run` to detect harmful, Vanguard-risk, or placebo settings.
    pub fn run_scan(&mut self) {
        self.scan_busy = true;
        if self.should_run_sync() {
            match self.backend.scan_run() {
                Ok(report) => self.scan_report = Some(report),
                Err(err) => self.show_notice(err.message, true),
            }
            self.scan_busy = false;
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            self.scan_busy = false;
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-scan-run", move || {
            let res = backend.scan_run();
            handle.update(move |state, _tx| {
                state.scan_busy = false;
                match res {
                    Ok(report) => state.scan_report = Some(report),
                    Err(err) => state.show_notice(err.message, true),
                }
            });
        });
    }

    /// Applies the fix for a scanner finding via `scan.fix` and navigates to `Route::Review`.
    pub fn fix_finding(&mut self, finding_id: &str) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let item = self
            .scan_report
            .as_ref()
            .and_then(|r| r.findings.iter().find(|f| f.id == finding_id))
            .map(|f| PlanItem {
                id: format!("scan.{}", f.id),
                title: f.title.clone(),
                category: "scan".to_owned(),
                requires_reboot: f.fix_requires_reboot,
                package: None,
            })
            .unwrap_or_else(|| PlanItem {
                id: format!("scan.{finding_id}"),
                title: finding_id.to_owned(),
                category: "scan".to_owned(),
                requires_reboot: false,
                package: None,
            });
        let request = ApplyRequestKind::ScanFix {
            finding_ids: vec![finding_id.to_owned()],
            items: Some(vec![item]),
        };
        self.route = Route::Review;
        self.launch_apply_request(request, false);
    }

    // -------------------------------------------------------------------------
    // Setup wizard
    // -------------------------------------------------------------------------

    /// Opens the 2-step setup wizard modal and loads `setup.preview`.
    pub fn open_setup_wizard(&mut self) {
        self.setup_wizard = Some(SetupWizardState {
            step: 0,
            choices: Vec::new(),
            selected_answers: BTreeMap::new(),
            answers_dirty: false,
            new_users: false,
            preview: None,
            loading: true,
            error: None,
        });
        self.load_setup_preview();
    }

    fn load_setup_preview(&mut self) {
        if let Some(ref mut wiz) = self.setup_wizard {
            wiz.loading = true;
            wiz.error = None;
        }
        if self.should_run_sync() {
            let res = self.backend.setup_preview();
            self.apply_setup_preview_result(res);
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-setup-preview", move || {
            let res = backend.setup_preview();
            handle.update(move |state, _tx| {
                state.apply_setup_preview_result(res);
            });
        });
    }

    fn apply_setup_preview_result(&mut self, res: Result<SetupPreview, BackendError>) {
        let Some(ref mut wiz) = self.setup_wizard else {
            return;
        };
        wiz.loading = false;
        match res {
            Ok(preview) => {
                // Keep choices captured on Step 0 when reloading preview for Step 1 so the user
                // can navigate Back to adjust optional choices even after `setup.answer` marks
                // them answered in the host.
                if wiz.step == 0 || !preview.choices.is_empty() {
                    wiz.choices = preview.choices.clone();
                }
                for choice in &wiz.choices {
                    wiz.selected_answers
                        .entry(choice.id.clone())
                        .or_insert_with(|| {
                            if choice.state == TweakState::Applied || choice.suggest_remove {
                                "remove".to_owned()
                            } else {
                                "keep".to_owned()
                            }
                        });
                }
                if wiz.step == 0 && wiz.choices.is_empty() {
                    wiz.step = 1;
                }
                wiz.preview = Some(preview);
                wiz.error = None;
            }
            Err(err) => {
                wiz.error = Some(err.message);
            }
        }
    }

    pub fn close_setup_wizard(&mut self) {
        self.setup_wizard = None;
    }

    pub fn setup_set_answer(&mut self, key: impl Into<String>, value: impl Into<String>) {
        if let Some(ref mut wiz) = self.setup_wizard {
            wiz.selected_answers.insert(key.into(), value.into());
            wiz.answers_dirty = true;
        }
    }

    pub fn setup_toggle_new_users(&mut self) {
        if let Some(ref mut wiz) = self.setup_wizard {
            wiz.new_users = !wiz.new_users;
        }
    }

    pub fn setup_set_new_users(&mut self, value: bool) {
        if let Some(ref mut wiz) = self.setup_wizard {
            wiz.new_users = value;
        }
    }

    /// Advances the 2-step setup wizard from Step 0 (Optional choices) to Step 1 (Dry-run preview):
    /// submits `setup.answer` when choices exist, surfaces `SelectionChange`, reloads `setup.preview`,
    /// and enters Step 1.
    pub fn setup_next_step(&mut self) {
        let Some((step, choices, answers)) = self
            .setup_wizard
            .as_ref()
            .map(|w| (w.step, w.choices.clone(), w.selected_answers.clone()))
        else {
            return;
        };
        if step != 0 {
            return;
        }
        if choices.is_empty() {
            if let Some(ref mut wiz) = self.setup_wizard {
                wiz.step = 1;
            }
            return;
        }

        let params = build_setup_answer_params(&choices, &answers);
        if let Some(ref mut wiz) = self.setup_wizard {
            wiz.loading = true;
            wiz.error = None;
        }

        if self.should_run_sync() {
            match self.backend.setup_answer(params) {
                Ok(sel) => {
                    if let Some(msg) = format_selection_change_notice(&sel) {
                        self.show_notice(msg, false);
                    }
                    if let Some(ref mut wiz) = self.setup_wizard {
                        wiz.step = 1;
                        wiz.answers_dirty = false;
                    }
                    self.load_setup_preview();
                    self.refresh_apps();
                    self.refresh_tweaks();
                }
                Err(err) => {
                    if let Some(ref mut wiz) = self.setup_wizard {
                        wiz.loading = false;
                        wiz.error = Some(err.message);
                    }
                }
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-setup-answer", move || {
            let res = backend.setup_answer(params);
            handle.update(move |state, _tx| match res {
                Ok(sel) => {
                    if let Some(msg) = format_selection_change_notice(&sel) {
                        state.show_notice(msg, false);
                    }
                    if let Some(ref mut wiz) = state.setup_wizard {
                        wiz.step = 1;
                        wiz.answers_dirty = false;
                    }
                    state.load_setup_preview();
                    state.refresh_apps();
                    state.refresh_tweaks();
                }
                Err(err) => {
                    if let Some(ref mut wiz) = state.setup_wizard {
                        wiz.loading = false;
                        wiz.error = Some(err.message);
                    }
                }
            });
        });
    }

    pub fn setup_prev_step(&mut self) {
        let Some(ref mut wiz) = self.setup_wizard else {
            return;
        };
        wiz.error = None;
        if wiz.step > 0 && !wiz.choices.is_empty() {
            wiz.step = 0;
        }
    }

    /// Launches `setup.apply` using the wizard's `new_users` setting and `skip_restore_point = false`,
    /// submitting `setup.answer` first if still on Step 0 or if choices are dirty.
    pub fn setup_apply(&mut self) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let Some(wiz) = self.setup_wizard.clone() else {
            return;
        };

        let needs_answer = !wiz.choices.is_empty() && (wiz.step == 0 || wiz.answers_dirty);
        if !needs_answer {
            let items = wiz.preview.as_ref().map(|p| p.items.clone());
            let new_users = wiz.new_users;
            self.setup_wizard = None;
            self.route = Route::Review;

            let request = ApplyRequestKind::Setup { new_users, items };
            self.launch_apply_request(request, false);
            return;
        }

        let params = build_setup_answer_params(&wiz.choices, &wiz.selected_answers);
        let fallback_items = wiz.preview.as_ref().map(|p| p.items.clone());
        let new_users = wiz.new_users;
        if let Some(ref mut cur) = self.setup_wizard {
            cur.loading = true;
            cur.error = None;
        }

        if self.should_run_sync() {
            match self.backend.setup_answer(params) {
                Ok(sel) => {
                    if let Some(msg) = format_selection_change_notice(&sel) {
                        self.show_notice(msg, false);
                    }
                    let items = self
                        .backend
                        .setup_preview()
                        .ok()
                        .map(|p| p.items)
                        .or(fallback_items);
                    self.setup_wizard = None;
                    self.refresh_apps();
                    self.refresh_tweaks();
                    self.route = Route::Review;
                    self.launch_apply_request(ApplyRequestKind::Setup { new_users, items }, false);
                }
                Err(err) => {
                    if let Some(ref mut cur) = self.setup_wizard {
                        cur.loading = false;
                        cur.error = Some(err.message);
                    }
                }
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-setup-answer-apply", move || {
            let answer_res = backend.setup_answer(params);
            let res = answer_res.map(|sel| {
                let preview = backend.setup_preview().ok();
                (sel, preview)
            });
            handle.update(move |state, _tx| match res {
                Ok((sel, preview)) => {
                    if let Some(msg) = format_selection_change_notice(&sel) {
                        state.show_notice(msg, false);
                    }
                    if state.is_change_busy() || state.is_applying_update() {
                        let msg = if state.is_applying_update() {
                            "Zeroframe is applying an update. Please wait until it finishes."
                        } else {
                            "Zeroframe is still making other changes. Try again when they finish."
                        };
                        if let Some(ref mut cur) = state.setup_wizard {
                            cur.loading = false;
                            cur.error = Some(msg.to_owned());
                        } else {
                            state.show_notice(msg, true);
                        }
                        return;
                    }
                    let items = preview.map(|p| p.items).or(fallback_items);
                    state.setup_wizard = None;
                    state.refresh_apps();
                    state.refresh_tweaks();
                    state.route = Route::Review;
                    state.launch_apply_request(ApplyRequestKind::Setup { new_users, items }, false);
                }
                Err(err) => {
                    if let Some(ref mut cur) = state.setup_wizard {
                        cur.loading = false;
                        cur.error = Some(err.message);
                    }
                }
            });
        });
    }

    // -------------------------------------------------------------------------
    // Review & ApplyRun
    // -------------------------------------------------------------------------

    /// Calls `plan.preview` for all pending tweak selections.
    pub fn load_plan_preview(&mut self) {
        let tweak_ids: Vec<String> = self.pending_tweak_ids.iter().cloned().collect();
        if tweak_ids.is_empty() {
            self.plan_preview = None;
            self.preview_busy = false;
            return;
        }

        self.preview_busy = true;

        if self.should_run_sync() {
            match self.backend.plan_preview(&tweak_ids) {
                Ok(preview) => self.plan_preview = Some(preview),
                Err(err) => {
                    self.plan_preview = None;
                    self.show_notice(err.message, true);
                }
            }
            self.preview_busy = false;
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            self.preview_busy = false;
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-plan-preview", move || {
            let res = backend.plan_preview(&tweak_ids);
            handle.update(move |state, _tx| {
                state.preview_busy = false;
                match res {
                    Ok(preview) => state.plan_preview = Some(preview),
                    Err(err) => {
                        state.plan_preview = None;
                        state.show_notice(err.message, true);
                    }
                }
            });
        });
    }

    /// Starts applying the currently pending tweaks via `plan.apply`.
    pub fn start_apply(&mut self, skip_restore_point: bool) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let tweak_ids: Vec<String> = self.pending_tweak_ids.iter().cloned().collect();
        if tweak_ids.is_empty() {
            self.show_notice("Pick at least one tweak first.", true);
            return;
        }
        let items = self.plan_preview.as_ref().map(|p| p.items.clone());
        let request = ApplyRequestKind::Plan { tweak_ids, items };
        self.launch_apply_request(request, skip_restore_point);
    }

    /// Re-runs the last apply request (`plan.apply`, `setup.apply`, or `scan.fix`) with the
    /// requested `skip_restore_point` flag, falling back to [`start_apply`] when unset.
    pub fn retry_apply(&mut self, skip_restore_point: bool) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        if let Some(req) = self.last_apply_request.clone() {
            self.launch_apply_request(req, skip_restore_point);
        } else {
            self.start_apply(skip_restore_point);
        }
    }

    /// Re-runs the last apply request with `skip_restore_point = true` after a restore point error.
    pub fn retry_apply_with_skip_restore_point(&mut self) {
        self.retry_apply(true);
    }

    fn launch_apply_request(&mut self, request: ApplyRequestKind, skip_restore_point: bool) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                if self.is_applying_update() {
                    "Zeroframe is applying an update. Please wait until it finishes."
                } else {
                    "Zeroframe is still making other changes. Try again when they finish."
                },
                true,
            );
            return;
        }
        let total = match &request {
            ApplyRequestKind::Plan { tweak_ids, items } => {
                items.as_ref().map_or(tweak_ids.len(), Vec::len)
            }
            ApplyRequestKind::Setup { items, .. } => items.as_ref().map_or(0, Vec::len),
            ApplyRequestKind::ScanFix { finding_ids, items } => {
                items.as_ref().map_or(finding_ids.len(), Vec::len)
            }
        };
        let new_users = match &request {
            ApplyRequestKind::Setup { new_users, .. } => *new_users,
            _ => self.apply_run.new_users,
        };

        self.last_apply_request = Some(request.clone());
        self.apply_events_buffered.clear();
        self.apply_run = ApplyRunState {
            batch_id: None,
            stage: ApplyStage::Idle,
            restore_point: None,
            total,
            completed: 0,
            current_title: String::new(),
            steps: Vec::new(),
            finished: None,
            log_expanded: self.apply_run.log_expanded,
            log_lines: Vec::new(),
            show_reboot_prompt: false,
            skip_restore_point,
            new_users,
            starting: true,
            error: None,
        };
        self.sync_busy_flag();

        if self.should_run_sync() {
            let res = invoke_apply_request(self.backend.as_ref(), &request, skip_restore_point);
            self.on_apply_started(res, skip_restore_point);
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-apply-start", move || {
            let res = invoke_apply_request(backend.as_ref(), &request, skip_restore_point);
            handle.update(move |state, _tx| {
                state.on_apply_started(res, skip_restore_point);
            });
        });
    }

    fn on_apply_started(
        &mut self,
        res: Result<ApplyStarted, BackendError>,
        skip_restore_point: bool,
    ) {
        match res {
            Ok(started) => {
                self.apply_run.batch_id = Some(started.batch_id);
                self.apply_run.starting = false;
                if self.apply_run.stage == ApplyStage::Idle {
                    self.apply_run.stage = if skip_restore_point {
                        ApplyStage::Running
                    } else {
                        ApplyStage::RestorePoint
                    };
                }
                let buffered = std::mem::take(&mut self.apply_events_buffered);
                for ev in buffered {
                    self.process_bridge_event(ev);
                }
            }
            Err(err) => {
                self.apply_run.starting = false;
                self.apply_run.stage = ApplyStage::Idle;
                self.apply_run.error = Some(err.message.clone());
                self.show_notice(err.message, true);
                let buffered = std::mem::take(&mut self.apply_events_buffered);
                for ev in buffered {
                    self.process_bridge_event(ev);
                }
            }
        }
        self.sync_busy_flag();
    }

    pub fn toggle_apply_log(&mut self) {
        self.apply_run.log_expanded = !self.apply_run.log_expanded;
    }

    /// Requests a Windows restart via `system.restart`.
    pub fn request_restart(&mut self) {
        if self.is_change_busy() || self.is_applying_update() {
            self.show_notice(
                "Wait for active operations to finish before restarting.",
                true,
            );
            return;
        }
        if self.should_run_sync() {
            match self.backend.system_restart() {
                Ok(()) => {
                    self.apply_run.show_reboot_prompt = false;
                    self.show_notice("Restarting Windows...", false);
                }
                Err(err) => self.show_notice(err.message, true),
            }
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-system-restart", move || {
            let res = backend.system_restart();
            handle.update(move |state, _tx| match res {
                Ok(()) => {
                    state.apply_run.show_reboot_prompt = false;
                    state.show_notice("Restarting Windows...", false);
                }
                Err(err) => state.show_notice(err.message, true),
            });
        });
    }

    /// Resets a finished or idle apply run back to `ApplyStage::Idle`.
    /// No-op while a run is actively in progress.
    pub fn reset_apply_run(&mut self) {
        if self.apply_run.starting
            || matches!(
                self.apply_run.stage,
                ApplyStage::RestorePoint | ApplyStage::Running
            )
        {
            return;
        }
        self.apply_run = ApplyRunState::default();
        self.last_apply_request = None;
        self.apply_events_buffered.clear();
        self.sync_busy_flag();
    }

    // -------------------------------------------------------------------------
    // History & Undo
    // -------------------------------------------------------------------------

    /// Opens the undo confirmation modal for an entire history batch.
    pub fn open_undo_batch(&mut self, batch_id: &str) {
        let Some(batch) = self.history.iter().find(|b| b.id == batch_id) else {
            self.show_notice(format!("Batch \"{batch_id}\" was not found."), true);
            return;
        };
        if !batch.readable || batch.last_entry.is_none() {
            self.show_notice(
                "This batch's journal cannot be read, so it cannot be undone automatically.",
                true,
            );
            return;
        }

        let count = batch.in_effect.max(0) as usize;
        let token = encode_extent_token(&batch.id, batch.last_entry);
        self.undo_confirm = Some(UndoConfirmState {
            batch_id: Some(batch.id.clone()),
            tweak_ids: Vec::new(),
            all: false,
            title: format!("Undo batch {}?", batch.id),
            description: format!(
                "Restores {count} saved change(s) captured on {}.",
                batch.applied_at
            ),
            item_count: count,
            last_entry: batch.last_entry.map(|n| n.to_string()),
            expected_tokens: vec![token],
            busy: false,
            error: None,
        });
    }

    /// Opens the undo confirmation modal for a single tweak within a history batch.
    pub fn open_undo_single_tweak(&mut self, batch_id: &str, tweak_id: &str) {
        let Some(batch) = self.history.iter().find(|b| b.id == batch_id) else {
            self.show_notice(format!("Batch \"{batch_id}\" was not found."), true);
            return;
        };
        if !batch.readable || batch.last_entry.is_none() {
            self.show_notice(
                "This batch's journal cannot be read, so it cannot be undone automatically.",
                true,
            );
            return;
        }
        let Some(tweak) = batch.tweaks.iter().find(|t| t.id == tweak_id) else {
            self.show_notice(
                format!("Tweak \"{tweak_id}\" was not found in batch."),
                true,
            );
            return;
        };

        let mut related: BTreeSet<&str> = BTreeSet::new();
        related.insert(tweak.id.as_str());
        for dep in &tweak.undo_with {
            related.insert(dep.as_str());
        }
        let item_count: usize = batch
            .tweaks
            .iter()
            .filter(|t| related.contains(t.id.as_str()))
            .map(|t| t.in_effect.max(0) as usize)
            .sum();

        let description = if tweak.undo_with.is_empty() {
            format!(
                "Restores {item_count} saved change(s) for \"{}\" and leaves it out of setup.",
                tweak.title
            )
        } else {
            format!(
                "Restores {item_count} saved change(s) for \"{}\" along with {} dependent tweak(s).",
                tweak.title,
                tweak.undo_with.len()
            )
        };
        let token = encode_extent_token(&batch.id, batch.last_entry);

        self.undo_confirm = Some(UndoConfirmState {
            batch_id: Some(batch.id.clone()),
            tweak_ids: vec![tweak.id.clone()],
            all: false,
            title: format!("Undo \"{}\"?", tweak.title),
            description,
            item_count,
            last_entry: batch.last_entry.map(|n| n.to_string()),
            expected_tokens: vec![token],
            busy: false,
            error: None,
        });
    }

    /// Opens the undo confirmation modal for reverting all in-effect batches (`history.revertAll`).
    pub fn open_undo_all(&mut self) {
        let in_effect: Vec<&HistoryBatch> =
            self.history.iter().filter(|b| b.in_effect > 0).collect();
        let readable_count = in_effect
            .iter()
            .filter(|b| b.readable && b.last_entry.is_some())
            .count();
        if readable_count == 0 {
            self.show_notice("There are no readable changes in effect to undo.", false);
            return;
        }

        let item_count: usize = in_effect
            .iter()
            .filter(|b| b.readable && b.last_entry.is_some())
            .map(|b| b.in_effect.max(0) as usize)
            .sum();
        let expected_tokens: Vec<String> = in_effect
            .iter()
            .map(|b| encode_extent_token(&b.id, b.last_entry))
            .collect();

        self.undo_confirm = Some(UndoConfirmState {
            batch_id: None,
            tweak_ids: Vec::new(),
            all: true,
            title: "Undo everything?".to_owned(),
            description: format!(
                "Restores {item_count} saved change(s) across {readable_count} batch(es) using their captured snapshots."
            ),
            item_count,
            last_entry: None,
            expected_tokens,
            busy: false,
            error: None,
        });
    }

    /// Executes the confirmed undo (`history.revert` or `history.revertAll`), passing the exact
    /// captured `last_entry` / `RevertBatchExtent` tokens so concurrent history edits are rejected.
    pub fn confirm_undo(&mut self) {
        let Some(snapshot) = self.undo_confirm.clone() else {
            return;
        };
        if snapshot.busy {
            return;
        }
        if self.is_change_busy() || self.is_applying_update() {
            let msg = if self.is_applying_update() {
                "Zeroframe is applying an update. Please wait until it finishes."
            } else {
                "Zeroframe is still making other changes. Try again when they finish."
            };
            if let Some(ref mut uc) = self.undo_confirm {
                uc.error = Some(msg.to_owned());
            }
            return;
        }

        enum UndoRpc {
            All(RevertAllParams),
            Single(RevertParams),
        }

        let rpc = if snapshot.all {
            let batches = snapshot
                .expected_tokens
                .iter()
                .filter_map(|tok| decode_extent_token(tok))
                .collect::<Vec<_>>();
            if batches.is_empty() {
                if let Some(ref mut uc) = self.undo_confirm {
                    uc.error = Some(
                        "The undo extent is missing. Refresh History and try again.".to_owned(),
                    );
                }
                return;
            }
            UndoRpc::All(RevertAllParams { batches })
        } else {
            let Some(batch_id) = snapshot.batch_id.clone() else {
                return;
            };
            let Some(last_entry) = snapshot
                .last_entry
                .as_deref()
                .and_then(|raw| raw.parse::<i32>().ok())
                .or_else(|| {
                    snapshot
                        .expected_tokens
                        .first()
                        .and_then(|tok| decode_extent_token(tok))
                        .and_then(|ext| ext.last_entry)
                })
            else {
                if let Some(ref mut uc) = self.undo_confirm {
                    uc.error = Some(
                        "The undo extent is missing. Refresh History and try again.".to_owned(),
                    );
                }
                return;
            };
            let tweak_ids = (!snapshot.tweak_ids.is_empty()).then(|| snapshot.tweak_ids.clone());
            UndoRpc::Single(RevertParams {
                batch_id,
                last_entry,
                tweak_ids,
            })
        };

        if let Some(ref mut uc) = self.undo_confirm {
            uc.busy = true;
            uc.error = None;
        }
        self.sync_busy_flag();

        let outcome_batch_id = snapshot.batch_id;
        let outcome_tweak_ids = (!snapshot.tweak_ids.is_empty()).then_some(snapshot.tweak_ids);

        if self.should_run_sync() {
            let res = match rpc {
                UndoRpc::All(p) => self.backend.history_revert_all(p),
                UndoRpc::Single(p) => self.backend.history_revert(p),
            };
            self.on_undo_finished(res, outcome_batch_id, outcome_tweak_ids);
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let _ = rune::task::spawn("zf-history-revert", move || {
            let res = match rpc {
                UndoRpc::All(p) => backend.history_revert_all(p),
                UndoRpc::Single(p) => backend.history_revert(p),
            };
            handle.update(move |state, _tx| {
                state.on_undo_finished(res, outcome_batch_id, outcome_tweak_ids);
            });
        });
    }

    fn on_undo_finished(
        &mut self,
        res: Result<RevertSummary, BackendError>,
        batch_id: Option<String>,
        tweak_ids: Option<Vec<String>>,
    ) {
        match res {
            Ok(summary) => {
                let err_count = summary.errors.len();
                let restored = summary.restored;
                let reboot = summary.reboot_required;
                self.last_undo_outcome = Some(UndoStatus {
                    batch_id,
                    tweak_ids,
                    running: false,
                    summary: Some(summary),
                    error: None,
                });
                self.undo_confirm = None;
                if err_count > 0 {
                    self.show_notice(
                        format!("Restored {restored} value(s) with {err_count} error(s)."),
                        true,
                    );
                } else if reboot {
                    self.show_notice(
                        format!(
                            "Restored {restored} value(s). Restart Windows to finish reverting."
                        ),
                        false,
                    );
                } else {
                    self.show_notice(format!("Restored {restored} value(s)."), false);
                }
                self.refresh_after_change();
            }
            Err(err) => {
                if let Some(ref mut uc) = self.undo_confirm {
                    uc.busy = false;
                    uc.error = Some(err.message.clone());
                }
                self.show_notice(err.message, true);
            }
        }
        self.sync_busy_flag();
    }

    pub fn cancel_undo_confirm(&mut self) {
        if self.undo_confirm.as_ref().is_some_and(|u| u.busy) {
            return;
        }
        self.undo_confirm = None;
    }

    pub fn toggle_batch_expanded(&mut self, batch_id: &str) {
        if !self.expanded_batches.remove(batch_id) {
            self.expanded_batches.insert(batch_id.to_owned());
        }
    }

    // -------------------------------------------------------------------------
    // Updater
    // -------------------------------------------------------------------------

    pub fn open_update_modal(&mut self) {
        self.show_update_modal = true;
    }

    pub fn close_update_modal(&mut self) {
        if self.is_applying_update() {
            return;
        }
        self.show_update_modal = false;
    }

    /// Runs a cached background update check at startup when enabled and not suppressed.
    pub fn start_startup_update_check(&mut self) {
        if self.headless
            || self.demo
            || self.smoke
            || !self.auto_check_updates
            || zeroframe_update::auto_check_suppressed()
            || self.update_check_busy
        {
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let Some(cache_dir) = zeroframe_update::update_cache_dir(self.elevated) else {
            return;
        };

        self.update_check_busy = true;
        self.update_phase = UpdatePhase::Checking;

        let _ = rune::task::spawn("zf-update-startup", move || {
            let res = zeroframe_update::check_for_update_cached(&cache_dir, APP_VERSION);
            handle.update(move |state, _tx| {
                state.update_check_busy = false;
                if matches!(state.update_phase, UpdatePhase::Checking) {
                    state.update_phase = UpdatePhase::Idle;
                }
                if let Ok(Some(info)) = res {
                    state.available_update = Some(info);
                }
            });
        });
    }

    /// Performs an explicit manual update check bypassing the 30-minute TTL cache.
    pub fn check_updates_manual(&mut self) {
        if self.headless || self.smoke {
            self.update_check_busy = false;
            self.update_phase = UpdatePhase::Idle;
            let msg = "Zeroframe is up to date.".to_owned();
            self.update_check_feedback = Some((msg.clone(), false));
            self.show_notice(msg, false);
            return;
        }
        if self.update_check_busy || self.is_applying_update() {
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let Some(cache_dir) = zeroframe_update::update_cache_dir(self.elevated) else {
            let msg = "Could not locate Zeroframe's update cache folder.".to_owned();
            self.update_check_feedback = Some((msg.clone(), true));
            self.show_notice(msg, true);
            return;
        };

        self.update_check_busy = true;
        self.update_phase = UpdatePhase::Checking;
        self.update_check_feedback = Some(("Checking for updates…".to_owned(), false));

        let _ = rune::task::spawn("zf-update-manual", move || {
            let res = zeroframe_update::check_for_update_force(&cache_dir, APP_VERSION);
            handle.update(move |state, _tx| {
                state.update_check_busy = false;
                match res {
                    Ok(Some(info)) => {
                        let version = info.version.clone();
                        state.available_update = Some(info);
                        state.update_phase = UpdatePhase::Idle;
                        state.update_check_feedback =
                            Some((format!("Update available: v{version}"), false));
                        state.show_settings_modal = false;
                        state.show_update_modal = true;
                    }
                    Ok(None) => {
                        state.available_update = None;
                        state.update_phase = UpdatePhase::Idle;
                        let msg = "Zeroframe is up to date.".to_owned();
                        state.update_check_feedback = Some((msg.clone(), false));
                        state.show_notice(msg, false);
                    }
                    Err(message) => {
                        state.update_phase = UpdatePhase::Failed {
                            message: message.clone(),
                            not_writable: false,
                        };
                        state.update_check_feedback = Some((message.clone(), true));
                        state.show_notice(message, true);
                    }
                }
            });
        });
    }

    /// Downloads, SHA-256 verifies, extracts, swaps, and relaunches a verified release update.
    ///
    /// Refuses while any tweak apply or undo mutation is running, and refuses in headless/demo/smoke.
    pub fn start_self_update(&mut self) {
        if self.is_change_busy() {
            self.show_notice(
                "Wait for active changes to finish before updating Zeroframe.",
                true,
            );
            return;
        }
        if self.headless || self.demo || self.smoke {
            self.show_notice("Self-update is disabled in preview mode.", false);
            return;
        }
        if matches!(
            self.update_phase,
            UpdatePhase::Downloading { .. } | UpdatePhase::Verifying | UpdatePhase::Applying
        ) {
            return;
        }
        let Some(info) = self.available_update.clone() else {
            return;
        };
        if !info.can_self_update() {
            self.update_phase = UpdatePhase::Failed {
                message: "This release cannot be installed automatically. Download it from GitHub."
                    .to_owned(),
                not_writable: false,
            };
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let Some(cache_dir) = zeroframe_update::update_cache_dir(self.elevated) else {
            self.update_phase = UpdatePhase::Failed {
                message: "Could not resolve a safe staging folder for the update.".to_owned(),
                not_writable: false,
            };
            return;
        };

        self.update_gen = self.update_gen.wrapping_add(1);
        let generation = self.update_gen;
        let elevated = self.elevated;
        self.cancel_update.store(false, Ordering::Release);
        self.update_phase = UpdatePhase::Downloading {
            downloaded: 0,
            total: info.asset_size,
        };

        let cancel = Arc::clone(&self.cancel_update);
        let backend = Arc::clone(&self.backend);
        let single_instance = Arc::clone(&self.single_instance);

        let _ = rune::task::spawn("zf-self-update", move || {
            let outcome = run_self_update_worker(
                &info,
                &cache_dir,
                elevated,
                generation,
                &cancel,
                &backend,
                &single_instance,
                &handle,
            );

            match outcome {
                Ok(()) => {
                    // Relaunch succeeded; transition out of Applying and request quit from inside
                    // the UI-thread update closure so `on_quit_request` always sees `can_close() == true`.
                    let quit_handle = handle.clone();
                    handle.update(move |state, _tx| {
                        state.update_phase = UpdatePhase::Idle;
                        state.sync_busy_flag();
                        quit_handle.quit();
                    });
                }
                Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::Cancelled)) => {
                    handle.update(move |state, _tx| {
                        if state.update_gen == generation {
                            state.update_phase = UpdatePhase::Idle;
                        }
                        state.sync_busy_flag();
                    });
                }
                Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::NotWritable(message))) => {
                    handle.update(move |state, _tx| {
                        if state.update_gen == generation {
                            state.update_phase = UpdatePhase::Failed {
                                message: message.clone(),
                                not_writable: true,
                            };
                            state.show_notice(message, true);
                        }
                        state.sync_busy_flag();
                    });
                }
                Err(SelfUpdateError::BeforeShutdown(err)) => {
                    let message = err.to_string();
                    handle.update(move |state, _tx| {
                        if state.update_gen == generation {
                            state.update_phase = UpdatePhase::Failed {
                                message: message.clone(),
                                not_writable: false,
                            };
                            state.show_notice(message, true);
                        }
                        state.sync_busy_flag();
                    });
                }
                Err(SelfUpdateError::AfterShutdown(err)) => {
                    let not_writable = matches!(err, UpdateApplyError::NotWritable(_));
                    let message = err.to_string();
                    let fatal_msg = format!(
                        "The update could not finish after stopping the Zeroframe backend: {message}\n\nPlease close and restart Zeroframe."
                    );
                    handle.update(move |state, _tx| {
                        if state.update_gen == generation {
                            state.update_phase = UpdatePhase::Failed {
                                message: message.clone(),
                                not_writable,
                            };
                            state.show_update_modal = false;
                        }
                        state.fatal_error = Some(fatal_msg);
                        state.sync_busy_flag();
                    });
                }
            }
        });
    }

    /// Cancels an in-flight download or verification. Cannot cancel once binary swap (`Applying`) starts.
    pub fn cancel_self_update(&mut self) {
        if self.is_applying_update() {
            return;
        }
        self.cancel_update.store(true, Ordering::Release);
        self.update_gen = self.update_gen.wrapping_add(1);
        self.update_phase = UpdatePhase::Idle;
        self.sync_busy_flag();
    }

    // -------------------------------------------------------------------------
    // External links & logs folder
    // -------------------------------------------------------------------------

    /// Opens an `https://` URL via the safe de-elevated shell launcher. Never invokes shell or
    /// clipboard in headless/smoke mode.
    pub fn open_url(&mut self, url: &str) {
        if self.headless || self.smoke {
            return;
        }
        if let Err(msg) = platform::open_external_url(url) {
            let copied = msg.to_ascii_lowercase().contains("clipboard");
            self.show_notice(msg, !copied);
        }
    }

    /// Opens Zeroframe's log directory in Explorer. No-op in headless/smoke mode.
    pub fn open_logs_folder(&mut self) {
        if self.headless || self.smoke {
            return;
        }
        let dir = self
            .log
            .as_ref()
            .map(|l| l.dir().to_path_buf())
            .unwrap_or_else(|| platform::logs_dir(self.elevated));
        if let Err(msg) = platform::open_folder(&dir) {
            let copied = msg.to_ascii_lowercase().contains("clipboard");
            self.show_notice(msg, !copied);
        }
    }

    // -------------------------------------------------------------------------
    // Backend push event pump
    // -------------------------------------------------------------------------

    /// Applies a typed [`BridgeEvent`] to `apply_run`, `last_undo_outcome`, `change_status`,
    /// and `busy_flag`.
    pub fn handle_bridge_event(&mut self, event: BridgeEvent) {
        self.process_bridge_event(event);
    }

    fn process_bridge_event(&mut self, ev: BridgeEvent) {
        match ev {
            BridgeEvent::ApplyRestorePoint(rp) => {
                if self.apply_run.starting && self.apply_run.batch_id.is_none() {
                    self.apply_events_buffered
                        .push(BridgeEvent::ApplyRestorePoint(rp));
                    return;
                }
                if self.apply_run.batch_id.as_deref() == Some(rp.batch_id.as_str()) {
                    self.apply_run.stage = ApplyStage::RestorePoint;
                    let is_new = self.apply_run.restore_point.is_none();
                    self.apply_run.restore_point = Some(rp);
                    if is_new {
                        self.apply_run
                            .log_lines
                            .push("Creating a Windows restore point...".to_owned());
                    }
                } else if !self.finished_batch_ids.contains(&rp.batch_id) {
                    self.elsewhere_batch_id = Some(rp.batch_id);
                }
                self.sync_busy_flag();
            }

            BridgeEvent::ApplyProgress(step) => {
                if self.apply_run.starting && self.apply_run.batch_id.is_none() {
                    self.apply_events_buffered
                        .push(BridgeEvent::ApplyProgress(step));
                    return;
                }
                if self.apply_run.batch_id.as_deref() == Some(step.batch_id.as_str()) {
                    self.apply_run.stage = ApplyStage::Running;
                    self.apply_run.total = self.apply_run.total.max(step.total.max(0) as usize);
                    let title = self.title_for_tweak(&step.tweak_id);
                    self.apply_run.current_title = title.clone();
                    upsert_step(&mut self.apply_run.steps, step.clone());
                    self.apply_run.completed = self
                        .apply_run
                        .steps
                        .iter()
                        .filter(|s| s.status != TweakStepStatus::Running)
                        .count();
                    self.apply_run
                        .log_lines
                        .push(format_progress_log_line(&step, &title));
                } else if !self.finished_batch_ids.contains(&step.batch_id) {
                    self.elsewhere_batch_id = Some(step.batch_id);
                }
                self.sync_busy_flag();
            }

            BridgeEvent::ApplyFinished(fin) => {
                if self.apply_run.starting && self.apply_run.batch_id.is_none() {
                    self.apply_events_buffered
                        .push(BridgeEvent::ApplyFinished(fin));
                    return;
                }
                self.finished_batch_ids.insert(fin.batch_id.clone());

                if self.apply_run.batch_id.as_deref() == Some(fin.batch_id.as_str()) {
                    // Mark any still-running step as failed when the run stopped on an error.
                    if let Some(ref err_msg) = fin.error {
                        for step in &mut self.apply_run.steps {
                            if step.status == TweakStepStatus::Running {
                                step.status = TweakStepStatus::Failed;
                                step.message = Some(err_msg.clone());
                            }
                        }
                    }

                    // Remove Done/Skipped tweaks from pending when the run proceeded past the
                    // restore point, keeping Failed steps staged so users can inspect or retry them.
                    if fin.restore_point_error.is_none() {
                        let completed_ids: Vec<String> = self
                            .apply_run
                            .steps
                            .iter()
                            .filter(|s| {
                                matches!(s.status, TweakStepStatus::Done | TweakStepStatus::Skipped)
                            })
                            .map(|s| s.tweak_id.clone())
                            .collect();
                        for id in completed_ids {
                            self.pending_tweak_ids.remove(&id);
                        }
                        self.plan_preview = None;
                    }

                    self.apply_run.completed = self
                        .apply_run
                        .steps
                        .iter()
                        .filter(|s| s.status != TweakStepStatus::Running)
                        .count();
                    self.apply_run.stage = ApplyStage::Finished;
                    self.apply_run.starting = false;
                    self.apply_run.show_reboot_prompt = fin.reboot_required;
                    self.apply_run.error = fin
                        .error
                        .clone()
                        .or_else(|| fin.restore_point_error.clone());

                    let summary_line = if let Some(ref rp_err) = fin.restore_point_error {
                        format!("Restore point failed: {rp_err}")
                    } else if let Some(ref err) = fin.error {
                        format!("Run stopped with error: {err}")
                    } else if fin.reboot_required {
                        "Finished. Restart Windows to complete all changes.".to_owned()
                    } else if fin.journaled {
                        "Finished. Changes saved to History.".to_owned()
                    } else {
                        "Finished. No changes were needed.".to_owned()
                    };
                    self.apply_run.log_lines.push(summary_line);
                    self.apply_run.finished = Some(fin.clone());
                } else if self.elsewhere_batch_id.as_deref() == Some(fin.batch_id.as_str()) {
                    self.elsewhere_batch_id = None;
                }

                if let Some(ref mut cs) = self.change_status
                    && let Some(ref mut run) = cs.run
                    && run.batch_id == fin.batch_id
                {
                    run.finished = Some(fin);
                }

                self.refresh_after_change();
                self.sync_busy_flag();
            }

            BridgeEvent::UndoFinished(undo) => {
                let local_undo_in_flight = self.undo_confirm.as_ref().is_some_and(|u| u.busy);
                self.last_undo_outcome = Some(undo.clone());
                if let Some(ref mut cs) = self.change_status {
                    cs.undo = Some(undo);
                }
                if !local_undo_in_flight {
                    self.refresh_after_change();
                }
                self.sync_busy_flag();
            }
        }
    }

    fn title_for_tweak(&self, id: &str) -> String {
        if let Some(t) = self.tweaks.iter().find(|t| t.id == id) {
            return t.title.clone();
        }
        if let Some(item) = self
            .plan_preview
            .as_ref()
            .and_then(|p| p.items.iter().find(|i| i.id == id))
        {
            return item.title.clone();
        }
        id.to_owned()
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn theme_mode_to_color_scheme(mode: ThemeMode) -> ColorScheme {
    match mode {
        ThemeMode::System => ColorScheme::System,
        ThemeMode::Light => ColorScheme::Light,
        ThemeMode::Dark => ColorScheme::Dark,
    }
}

fn is_tweak_stageable(t: &TweakSummary) -> bool {
    !t.category.eq_ignore_ascii_case("apps")
        && matches!(t.state, TweakState::NotApplied | TweakState::Partial)
}

fn build_setup_answer_params(
    choices: &[SetupChoice],
    answers: &BTreeMap<String, String>,
) -> SetupAnswerParams {
    let mut remove = Vec::new();
    let mut keep = Vec::new();
    for choice in choices {
        if answers.get(&choice.id).map(String::as_str) == Some("remove") {
            remove.push(choice.id.clone());
        } else {
            keep.push(choice.id.clone());
        }
    }
    SetupAnswerParams { remove, keep }
}

fn format_selection_change_notice(sel: &SelectionChange) -> Option<String> {
    let mut parts = Vec::new();
    if !sel.also_left_out.is_empty() {
        parts.push(format!(
            "Also left out of setup: {}.",
            sel.also_left_out.join(", ")
        ));
    }
    if !sel.also_back.is_empty() {
        parts.push(format!(
            "Also added back to setup: {}.",
            sel.also_back.join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Fetches tweaks across all three backend profiles (`Debloat`, `Competitive`, `Expert`) and merges
/// them in stable order deduplicated by tweak ID. Propagates any profile fetch error.
fn fetch_all_tweaks(backend: &dyn Backend) -> Result<Vec<TweakSummary>, BackendError> {
    let mut merged = Vec::new();
    let mut seen = BTreeSet::new();

    for profile in [
        ProfileId::Debloat,
        ProfileId::Competitive,
        ProfileId::Expert,
    ] {
        let list = backend.tweaks_list(profile)?;
        for tweak in list {
            if seen.insert(tweak.id.clone()) {
                merged.push(tweak);
            }
        }
    }

    Ok(merged)
}

fn invoke_apply_request(
    backend: &dyn Backend,
    request: &ApplyRequestKind,
    skip_restore_point: bool,
) -> Result<ApplyStarted, BackendError> {
    match request {
        ApplyRequestKind::Plan { tweak_ids, items } => backend.plan_apply(PlanApplyParams {
            tweak_ids: tweak_ids.clone(),
            skip_restore_point: Some(skip_restore_point),
            items: items.clone(),
        }),
        ApplyRequestKind::Setup { new_users, items } => backend.setup_apply(SetupApplyParams {
            skip_restore_point: Some(skip_restore_point),
            new_users: Some(*new_users),
            items: items.clone(),
        }),
        ApplyRequestKind::ScanFix { finding_ids, items } => backend.scan_fix(ScanFixParams {
            finding_ids: finding_ids.clone(),
            skip_restore_point: Some(skip_restore_point),
            items: items.clone(),
        }),
    }
}

fn compute_checklist_counts(items: &[ChecklistItem]) -> ChecklistCounts {
    let mut to_change = 0i32;
    let mut optional = 0i32;
    let mut disputed = 0i32;
    for item in items {
        if item.status != ChecklistStatus::Action {
            continue;
        }
        if item.done {
            disputed += 1;
        } else if item.optional {
            optional += 1;
        } else {
            to_change += 1;
        }
    }
    let total = items.len() as i32;
    ChecklistCounts {
        to_change,
        optional,
        disputed,
        fine: (total - to_change - optional - disputed).max(0),
    }
}

fn upsert_step(steps: &mut Vec<ApplyProgress>, incoming: ApplyProgress) {
    if let Some(existing) = steps.iter_mut().find(|s| s.tweak_id == incoming.tweak_id) {
        *existing = incoming;
    } else {
        steps.push(incoming);
    }
}

fn format_progress_log_line(step: &ApplyProgress, title: &str) -> String {
    let tag = match step.status {
        TweakStepStatus::Running => "Running",
        TweakStepStatus::Done => "Done",
        TweakStepStatus::Failed => "Failed",
        TweakStepStatus::Skipped => "Skipped",
    };
    match step.message.as_deref() {
        Some(msg) if !msg.is_empty() => format!("[{tag}] {title} — {msg}"),
        _ => format!("[{tag}] {title}"),
    }
}

fn encode_extent_token(batch_id: &str, last_entry: Option<i32>) -> String {
    match last_entry {
        Some(n) => format!("{batch_id}:{n}"),
        None => format!("{batch_id}:"),
    }
}

fn decode_extent_token(token: &str) -> Option<RevertBatchExtent> {
    let (batch_id, suffix) = token.rsplit_once(':')?;
    if batch_id.is_empty() {
        return None;
    }
    let last_entry = if suffix.is_empty() {
        None
    } else {
        Some(suffix.parse::<i32>().ok()?)
    };
    Some(RevertBatchExtent {
        batch_id: batch_id.to_owned(),
        last_entry,
    })
}

static WRITE_PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

enum SelfUpdateError {
    BeforeShutdown(UpdateApplyError),
    AfterShutdown(UpdateApplyError),
}

/// Probes that `dir` is a real writable directory using a unique `create_new(true)` file
/// that is removed immediately. Returns `UpdateApplyError::NotWritable` when access is denied.
fn probe_install_dir_writable(dir: &Path) -> Result<(), UpdateApplyError> {
    let meta = fs::symlink_metadata(dir).map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5) {
            UpdateApplyError::NotWritable(format!(
                "Install directory `{}` is not accessible ({err}).",
                dir.display()
            ))
        } else {
            UpdateApplyError::Apply(format!(
                "Install directory `{}` is unavailable ({err}).",
                dir.display()
            ))
        }
    })?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(UpdateApplyError::Integrity(format!(
            "Install directory `{}` must be a real directory.",
            dir.display()
        )));
    }

    let pid = std::process::id();
    for _ in 0..16 {
        let seq = WRITE_PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        let probe = dir.join(format!(".zeroframe-write-probe.{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe);
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(err.raw_os_error(), Some(5 | 19)) =>
            {
                return Err(UpdateApplyError::NotWritable(format!(
                    "Install directory `{}` requires elevated permissions to update ({err}).",
                    dir.display()
                )));
            }
            Err(err) => {
                return Err(UpdateApplyError::Apply(format!(
                    "Failed to verify writability of `{}` ({err}).",
                    dir.display()
                )));
            }
        }
    }

    Err(UpdateApplyError::Apply(format!(
        "Could not allocate write-probe file in `{}`.",
        dir.display()
    )))
}

struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// Runs the full verified single-executable self-update pipeline on a background thread.
#[allow(clippy::too_many_arguments)]
fn run_self_update_worker(
    info: &AppUpdateInfo,
    cache_dir: &Path,
    elevated: bool,
    generation: u64,
    cancel: &Arc<AtomicBool>,
    backend: &Arc<dyn Backend>,
    single_instance: &Arc<Mutex<Option<SingleInstanceGuard>>>,
    handle: &AppHandle<AppState>,
) -> Result<(), SelfUpdateError> {
    let download_url = info.download_url.as_deref().ok_or_else(|| {
        SelfUpdateError::BeforeShutdown(UpdateApplyError::MissingMetadata(
            "Release metadata is missing a download URL.".to_owned(),
        ))
    })?;
    let expected_sha256 = info.sha256.as_deref().ok_or_else(|| {
        SelfUpdateError::BeforeShutdown(UpdateApplyError::MissingMetadata(
            "Release metadata is missing a SHA-256 digest.".to_owned(),
        ))
    })?;
    let expected_size = info.asset_size.ok_or_else(|| {
        SelfUpdateError::BeforeShutdown(UpdateApplyError::MissingMetadata(
            "Release metadata is missing the expected asset size.".to_owned(),
        ))
    })?;

    let current_exe = std::env::current_exe().map_err(|err| {
        SelfUpdateError::BeforeShutdown(UpdateApplyError::Apply(format!(
            "Failed to locate Zeroframe executable ({err})."
        )))
    })?;
    let install_dir = current_exe.parent().ok_or_else(|| {
        SelfUpdateError::BeforeShutdown(UpdateApplyError::Apply(
            "Failed to locate Zeroframe installation folder.".to_owned(),
        ))
    })?;
    let current_pid = std::process::id();

    // 0. Verify install directory writability BEFORE downloading or shutting down the backend.
    probe_install_dir_writable(install_dir).map_err(SelfUpdateError::BeforeShutdown)?;

    zeroframe_update::secure_dir::ensure_secure_data_dir(cache_dir, elevated)
        .map_err(|err| SelfUpdateError::BeforeShutdown(UpdateApplyError::Apply(err)))?;

    // 1. Create a securely ACL'd, unpredictable staging directory (auto-removed on all exits).
    let staging_dir = zeroframe_update::create_secure_staging_dir(cache_dir, elevated)
        .map_err(|err| SelfUpdateError::BeforeShutdown(UpdateApplyError::Apply(err)))?;
    let staging_guard = StagingDirGuard(staging_dir.clone());

    // 2. Download and SHA-256 verify the single portable `Zeroframe.exe` into `staging_dir`.
    let mut last_report = Instant::now() - Duration::from_secs(1);
    let mut last_bytes: u64 = 0;
    let progress_handle = handle.clone();
    let staged_exe: PathBuf = zeroframe_update::download_and_verify_exe(
        download_url,
        expected_sha256,
        expected_size,
        &staging_dir,
        cancel.as_ref(),
        |downloaded, total| {
            let now = Instant::now();
            let should_emit = downloaded == 0
                || total.is_some_and(|t| downloaded >= t)
                || downloaded.saturating_sub(last_bytes) >= 128 * 1024
                || now.duration_since(last_report) >= Duration::from_millis(75);
            if should_emit {
                last_report = now;
                last_bytes = downloaded;
                progress_handle.update(move |state, _tx| {
                    if state.update_gen == generation {
                        state.update_phase = UpdatePhase::Downloading { downloaded, total };
                    }
                });
            }
        },
    )
    .map_err(SelfUpdateError::BeforeShutdown)?;

    if cancel.load(Ordering::Acquire) {
        return Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::Cancelled));
    }

    // 3. Verify 64-bit AMD64 PE32+ executable integrity on disk.
    handle.update(move |state, _tx| {
        if state.update_gen == generation {
            state.update_phase = UpdatePhase::Verifying;
        }
    });

    zeroframe_update::verify_pe64_amd64(&staged_exe).map_err(SelfUpdateError::BeforeShutdown)?;

    if cancel.load(Ordering::Acquire) {
        return Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::Cancelled));
    }

    // Re-check install directory writability right before taking the Applying lock.
    probe_install_dir_writable(install_dir).map_err(SelfUpdateError::BeforeShutdown)?;

    // 4. Atomically verify state on the UI thread, enter Applying, force the modal visible,
    //    and raise the shutdown/close guard BEFORE stopping the backend.
    enum ApplyGate {
        Proceed,
        Cancelled,
        Busy,
    }
    let (gate_tx, gate_rx) = mpsc::sync_channel::<ApplyGate>(1);
    let gate_cancel = Arc::clone(cancel);
    handle.update(move |state, _tx| {
        if state.update_gen != generation || gate_cancel.load(Ordering::Acquire) {
            let _ = gate_tx.send(ApplyGate::Cancelled);
            return;
        }
        if state.is_change_busy() {
            let _ = gate_tx.send(ApplyGate::Busy);
            return;
        }
        state.update_phase = UpdatePhase::Applying;
        state.show_update_modal = true;
        state.show_settings_modal = false;
        state.sync_busy_flag();
        let _ = gate_tx.send(ApplyGate::Proceed);
    });

    match gate_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(ApplyGate::Proceed) => {}
        Ok(ApplyGate::Cancelled) | Err(_) => {
            return Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::Cancelled));
        }
        Ok(ApplyGate::Busy) => {
            return Err(SelfUpdateError::BeforeShutdown(UpdateApplyError::Apply(
                "Wait for active changes to finish before installing the update.".to_owned(),
            )));
        }
    }

    // 5. Shut down the in-process backend cleanly so database/lease handles are released.
    if let Err(err) = backend.shutdown(Duration::from_secs(10)) {
        return Err(SelfUpdateError::AfterShutdown(UpdateApplyError::Apply(
            format!("Failed to stop Zeroframe backend before update: {err}"),
        )));
    }

    // 6. Atomically swap the staged `Zeroframe.exe` into `current_exe`.
    zeroframe_update::apply_staged_exe(&current_exe, &staged_exe, current_pid)
        .map_err(SelfUpdateError::AfterShutdown)?;
    drop(staging_guard);

    // 7. Release the single-instance mutex so the relaunched process can take ownership.
    if let Ok(mut guard) = single_instance.lock() {
        *guard = None;
    }

    // 8. Spawn the updated executable with `--wait-pid <pid>`.
    zeroframe_update::spawn_relaunch_after_update(&current_exe, current_pid, expected_sha256)
        .map_err(SelfUpdateError::AfterShutdown)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroframe_core::api::{EventHandler, MockBackend, MockConfig};

    fn headless_mock() -> AppState {
        let mock = Arc::new(MockBackend::new(MockConfig {
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        }));
        AppState::new_headless(mock)
    }

    #[test]
    fn headless_hydrates_all_profiles_and_views() {
        let state = headless_mock();
        assert!(!state.loading_initial);
        assert!(state.system_info.is_some());
        assert_eq!(state.tweaks.len(), 4);
        assert!(state.tweaks.iter().any(|t| t.tier == Tier::Expert));
        assert!(!state.apps.is_empty());
        assert!(!state.games.is_empty());
        assert!(!state.checklist.is_empty());
        assert!(!state.history.is_empty());
        assert!(state.scan_report.is_some());
        assert!(state.can_close());
    }

    #[test]
    fn finish_hydrate_step_clears_pending_and_loading_initial() {
        let mut state = headless_mock();
        state.loading_initial = true;
        state.hydrate_remaining = 2;
        {
            let mut pending = state.hydrate_pending.lock().unwrap();
            pending.insert("system");
            pending.insert("scan");
        }

        state.finish_hydrate_step("system");
        assert!(state.loading_initial);
        assert_eq!(state.hydrate_remaining, 1);
        assert!(!state.hydrate_pending.lock().unwrap().contains("system"));
        assert!(state.hydrate_pending.lock().unwrap().contains("scan"));

        state.finish_hydrate_step("scan");
        assert!(!state.loading_initial);
        assert_eq!(state.hydrate_remaining, 0);
        assert!(state.hydrate_pending.lock().unwrap().is_empty());
    }

    #[test]
    fn expert_tweak_requires_explicit_risk_approval() {
        let mut state = headless_mock();
        let expert_id = "network.interrupt-moderation-off";
        state.toggle_tweak(expert_id);
        assert_eq!(state.expert_risk_target.as_deref(), Some(expert_id));
        assert!(!state.is_tweak_pending(expert_id));

        state.cancel_expert_risk();
        assert!(state.expert_risk_target.is_none());
        assert!(!state.is_tweak_pending(expert_id));

        state.toggle_tweak(expert_id);
        state.approve_expert_risk(expert_id);
        assert!(state.expert_risk_target.is_none());
        assert!(state.is_tweak_pending(expert_id));
    }

    #[test]
    fn navigate_review_builds_preview_and_bridge_events_drive_apply_run() {
        let mut state = headless_mock();
        state.toggle_tweak("display.mpo-on");
        state.navigate(Route::Review);
        assert!(state.plan_preview.is_some());

        state.start_apply(false);
        let batch_id = state.apply_run.batch_id.clone().expect("batch id");
        assert!(!state.can_close());
        assert!(state.busy_flag.load(Ordering::Acquire));

        state.handle_bridge_event(BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
            batch_id: batch_id.clone(),
        }));
        assert_eq!(state.apply_run.stage, ApplyStage::RestorePoint);

        state.handle_bridge_event(BridgeEvent::ApplyProgress(ApplyProgress {
            batch_id: batch_id.clone(),
            index: 0,
            total: 1,
            tweak_id: "display.mpo-on".to_owned(),
            status: TweakStepStatus::Done,
            message: Some("Takes effect after a restart.".to_owned()),
        }));
        assert_eq!(state.apply_run.stage, ApplyStage::Running);
        assert_eq!(state.apply_run.completed, 1);

        state.handle_bridge_event(BridgeEvent::ApplyFinished(ApplyFinished {
            batch_id,
            journaled: true,
            restore_point_error: None,
            reboot_required: true,
            error: None,
            explorer: None,
            recheck: Vec::new(),
        }));
        assert_eq!(state.apply_run.stage, ApplyStage::Finished);
        assert!(state.apply_run.show_reboot_prompt);
        assert_eq!(state.pending_tweak_count(), 0);
        assert!(state.can_close());
        assert!(!state.busy_flag.load(Ordering::Acquire));
    }

    #[test]
    fn undo_batch_and_undo_all_preserve_last_entry_tokens() {
        let mut state = headless_mock();
        let batch_id = state.history[0].id.clone();
        state.open_undo_batch(&batch_id);
        let uc = state.undo_confirm.as_ref().expect("undo confirm open");
        assert_eq!(uc.last_entry.as_deref(), Some("1"));
        assert!(!uc.expected_tokens.is_empty());

        state.confirm_undo();
        assert!(state.undo_confirm.is_none());
        assert!(state.last_undo_outcome.is_some());
    }

    #[test]
    fn update_phase_applying_blocks_close_and_write_probe_cleans_up() {
        let mut state = headless_mock();
        assert!(state.can_close());

        state.update_phase = UpdatePhase::Applying;
        state.sync_busy_flag();
        assert!(!state.can_close());
        assert!(state.busy_flag.load(Ordering::Acquire));

        state.update_phase = UpdatePhase::Idle;
        state.sync_busy_flag();
        assert!(state.can_close());
        assert!(!state.busy_flag.load(Ordering::Acquire));

        let temp_dir =
            std::env::temp_dir().join(format!("zeroframe-state-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create probe test dir");

        probe_install_dir_writable(&temp_dir).expect("writable dir passes probe");
        let remaining: Vec<_> = fs::read_dir(&temp_dir)
            .expect("read probe dir")
            .flatten()
            .collect();
        assert!(
            remaining.is_empty(),
            "write probe file must be removed immediately"
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn fetch_all_tweaks_propagates_profile_error() {
        struct PartialFailBackend {
            inner: MockBackend,
        }
        impl Backend for PartialFailBackend {
            fn system_get_info(&self) -> Result<SystemInfo, BackendError> {
                self.inner.system_get_info()
            }
            fn system_restart(&self) -> Result<(), BackendError> {
                self.inner.system_restart()
            }
            fn tweaks_list(&self, profile: ProfileId) -> Result<Vec<TweakSummary>, BackendError> {
                if profile == ProfileId::Competitive {
                    return Err(BackendError::internal("competitive profile failed"));
                }
                self.inner.tweaks_list(profile)
            }
            fn tweaks_get(&self, id: &str) -> Result<TweakDetails, BackendError> {
                self.inner.tweaks_get(id)
            }
            fn tweaks_select(&self, id: &str) -> Result<SelectionChange, BackendError> {
                self.inner.tweaks_select(id)
            }
            fn plan_preview(&self, tweak_ids: &[String]) -> Result<PlanPreview, BackendError> {
                self.inner.plan_preview(tweak_ids)
            }
            fn plan_apply(&self, params: PlanApplyParams) -> Result<ApplyStarted, BackendError> {
                self.inner.plan_apply(params)
            }
            fn setup_preview(&self) -> Result<SetupPreview, BackendError> {
                self.inner.setup_preview()
            }
            fn setup_answer(
                &self,
                params: SetupAnswerParams,
            ) -> Result<SelectionChange, BackendError> {
                self.inner.setup_answer(params)
            }
            fn setup_apply(&self, params: SetupApplyParams) -> Result<ApplyStarted, BackendError> {
                self.inner.setup_apply(params)
            }
            fn history_list(&self) -> Result<Vec<HistoryBatch>, BackendError> {
                self.inner.history_list()
            }
            fn history_revert(&self, params: RevertParams) -> Result<RevertSummary, BackendError> {
                self.inner.history_revert(params)
            }
            fn history_revert_all(
                &self,
                params: RevertAllParams,
            ) -> Result<RevertSummary, BackendError> {
                self.inner.history_revert_all(params)
            }
            fn scan_run(&self) -> Result<ScanReport, BackendError> {
                self.inner.scan_run()
            }
            fn scan_fix(&self, params: ScanFixParams) -> Result<ApplyStarted, BackendError> {
                self.inner.scan_fix(params)
            }
            fn changes_status(&self) -> Result<ChangeStatus, BackendError> {
                self.inner.changes_status()
            }
            fn apps_list(&self) -> Result<Vec<AppEntry>, BackendError> {
                self.inner.apps_list()
            }
            fn apps_set_selected(
                &self,
                tweak_id: &str,
                selected: bool,
            ) -> Result<SelectionChange, BackendError> {
                self.inner.apps_set_selected(tweak_id, selected)
            }
            fn games_list(&self) -> Result<Vec<GameProfile>, BackendError> {
                self.inner.games_list()
            }
            fn games_set_action(
                &self,
                exe: &str,
                action_id: &str,
                enabled: bool,
            ) -> Result<(), BackendError> {
                self.inner.games_set_action(exe, action_id, enabled)
            }
            fn checklist_list(&self) -> Result<ChecklistReport, BackendError> {
                self.inner.checklist_list()
            }
            fn checklist_set_done(&self, id: &str, done: bool) -> Result<(), BackendError> {
                self.inner.checklist_set_done(id, done)
            }
            fn set_event_handler(&self, handler: Option<EventHandler>) {
                self.inner.set_event_handler(handler);
            }
            fn subscribe_events(&self) -> mpsc::Receiver<BridgeEvent> {
                self.inner.subscribe_events()
            }
            fn shutdown(&self, timeout: Duration) -> Result<(), String> {
                self.inner.shutdown(timeout)
            }
        }

        let backend = PartialFailBackend {
            inner: MockBackend::demo(),
        };
        let err = fetch_all_tweaks(&backend).expect_err("must propagate profile error");
        assert!(err.message.contains("competitive profile failed"));
    }

    #[test]
    fn toggle_tweak_rejects_apps_and_non_actionable_and_explicit_select_works() {
        let mut state = headless_mock();

        // Applied + left_out tweak must NOT be staged or auto-selected by toggle_tweak.
        let applied_id = "input.mouse-acceleration-off";
        assert!(
            state
                .tweaks
                .iter()
                .any(|t| t.id == applied_id && t.state == TweakState::Applied && t.left_out)
        );
        state.toggle_tweak(applied_id);
        assert!(!state.is_tweak_pending(applied_id));
        assert!(
            state
                .tweaks
                .iter()
                .find(|t| t.id == applied_id)
                .expect("tweak present")
                .left_out
        );

        // Category "apps" and NotApplicable/Unknown states must be rejected by both toggle_tweak and approve_expert_risk.
        let mut app_tweak = state.tweaks[0].clone();
        app_tweak.id = "apps.fake-app".to_owned();
        app_tweak.category = "apps".to_owned();
        app_tweak.tier = Tier::Expert;
        app_tweak.state = TweakState::NotApplied;
        state.tweaks.push(app_tweak);

        let mut na_tweak = state.tweaks[0].clone();
        na_tweak.id = "gpu.not-applicable".to_owned();
        na_tweak.tier = Tier::Expert;
        na_tweak.state = TweakState::NotApplicable;
        state.tweaks.push(na_tweak);

        let mut unk_tweak = state.tweaks[0].clone();
        unk_tweak.id = "gpu.unknown".to_owned();
        unk_tweak.tier = Tier::Expert;
        unk_tweak.state = TweakState::Unknown;
        state.tweaks.push(unk_tweak);

        for rejected in ["apps.fake-app", "gpu.not-applicable", "gpu.unknown"] {
            state.toggle_tweak(rejected);
            assert!(!state.is_tweak_pending(rejected));
            assert!(state.expert_risk_target.is_none());
            state.approve_expert_risk(rejected);
            assert!(!state.is_tweak_pending(rejected));
        }

        // Explicit add_left_out_tweak_to_setup calls tweaks.select and clears left_out.
        state.add_left_out_tweak_to_setup(applied_id);
        assert!(
            !state
                .tweaks
                .iter()
                .find(|t| t.id == applied_id)
                .expect("tweak present")
                .left_out
        );
    }

    #[test]
    fn setup_wizard_two_step_flow_and_selection_change_notice() {
        let mut state = headless_mock();
        // Pre-seed apply_run flags to verify wizard never inherits them.
        state.apply_run.skip_restore_point = true;
        state.apply_run.new_users = true;

        state.open_setup_wizard();
        {
            let wiz = state.setup_wizard.as_ref().expect("wizard opened");
            assert_eq!(wiz.step, 0);
            assert!(!wiz.choices.is_empty());
            assert!(!wiz.new_users);
            assert!(!wiz.answers_dirty);
        }

        let choice_id = state.setup_wizard.as_ref().expect("wizard").choices[0]
            .id
            .clone();
        state.setup_set_answer(&choice_id, "remove");
        assert!(state.setup_wizard.as_ref().expect("wizard").answers_dirty);

        state.setup_next_step();
        {
            let wiz = state.setup_wizard.as_ref().expect("wizard at preview");
            assert_eq!(wiz.step, 1);
            assert!(!wiz.answers_dirty);
            assert!(wiz.preview.is_some());
        }

        state.setup_prev_step();
        assert_eq!(state.setup_wizard.as_ref().expect("wizard").step, 0);

        state.setup_next_step();
        assert_eq!(state.setup_wizard.as_ref().expect("wizard").step, 1);

        state.setup_set_new_users(true);
        state.setup_apply();
        assert!(state.setup_wizard.is_none());
        assert_eq!(state.route, Route::Review);
        assert!(!state.apply_run.skip_restore_point);
        assert!(state.apply_run.new_users);

        let notice = format_selection_change_notice(&SelectionChange {
            also_left_out: vec!["A".to_owned()],
            also_back: vec!["B".to_owned()],
        })
        .expect("both sides surfaced");
        assert!(notice.contains("A"));
        assert!(notice.contains("B"));
    }

    #[test]
    fn setup_apply_from_step_zero_submits_answers_first() {
        let mut state = headless_mock();
        state.apply_run.skip_restore_point = true;
        state.open_setup_wizard();
        assert_eq!(state.setup_wizard.as_ref().expect("wizard").step, 0);

        state.setup_apply();
        assert!(state.setup_wizard.is_none());
        assert_eq!(state.route, Route::Review);
        assert!(!state.apply_run.skip_restore_point);
        assert!(!state.apply_run.new_users);
        assert!(state.apply_run.batch_id.is_some());
    }

    #[test]
    fn apps_staging_avoids_double_counting_and_uncheck_unstages() {
        let mut state = headless_mock();
        assert_eq!(state.pending_tweak_count(), 0);
        assert_eq!(state.pending_app_count(), 1);
        assert!(!state.has_clearable_pending());

        state.stage_selected_apps_and_review();
        assert_eq!(state.route, Route::Review);
        assert!(state.pending_tweak_ids.contains("apps.clipchamp"));
        assert!(state.has_clearable_pending());
        assert_eq!(state.pending_tweak_count(), 0);
        assert_eq!(state.pending_app_count(), 1);

        state.toggle_tweak("display.mpo-on");
        assert_eq!(state.pending_tweak_count(), 1);
        assert_eq!(state.pending_app_count(), 1);

        // Unchecking Clipchamp must immediately unstage it from pending_tweak_ids.
        state.toggle_app("apps.clipchamp");
        assert!(!state.pending_tweak_ids.contains("apps.clipchamp"));
        assert_eq!(state.pending_app_count(), 0);
        assert_eq!(state.pending_tweak_count(), 1);
    }

    #[test]
    fn is_change_busy_recovers_from_finished_events_and_stale_status() {
        let mut state = headless_mock();
        state.toggle_tweak("display.mpo-on");
        state.start_apply(false);
        let batch_id = state.apply_run.batch_id.clone().expect("batch id");

        state.change_status = Some(ChangeStatus {
            run: Some(RunStatus {
                method: "plan.apply".to_owned(),
                batch_id: batch_id.clone(),
                tweak_ids: vec!["display.mpo-on".to_owned()],
                finding_ids: Vec::new(),
                new_users: false,
                skip_restore_point: false,
                items: Vec::new(),
                restore_point: false,
                progress: Vec::new(),
                finished: None,
            }),
            undo: None,
        });
        assert!(state.is_change_busy());

        // ApplyFinished must clear busy state and mark change_status.run finished.
        state.handle_bridge_event(BridgeEvent::ApplyFinished(ApplyFinished {
            batch_id: batch_id.clone(),
            journaled: false,
            restore_point_error: None,
            reboot_required: false,
            error: Some("Interrupted".to_owned()),
            explorer: None,
            recheck: Vec::new(),
        }));
        assert!(!state.is_change_busy());
        assert!(state.can_close());

        // A stale changes.status snapshot with finished: None for that batch must not re-wedge busy state.
        state.adopt_change_status(ChangeStatus {
            run: Some(RunStatus {
                method: "plan.apply".to_owned(),
                batch_id,
                tweak_ids: vec!["display.mpo-on".to_owned()],
                finding_ids: Vec::new(),
                new_users: false,
                skip_restore_point: false,
                items: Vec::new(),
                restore_point: false,
                progress: Vec::new(),
                finished: None,
            }),
            undo: None,
        });
        assert!(!state.is_change_busy());
        assert!(state.can_close());

        // UndoFinished must clear last_undo_outcome.running and change_status.undo.running.
        let hist_id = state.history[0].id.clone();
        let running_undo = UndoStatus {
            batch_id: Some(hist_id.clone()),
            tweak_ids: None,
            running: true,
            summary: None,
            error: None,
        };
        state.last_undo_outcome = Some(running_undo.clone());
        state.change_status = Some(ChangeStatus {
            run: None,
            undo: Some(running_undo),
        });
        assert!(state.is_change_busy());

        state.handle_bridge_event(BridgeEvent::UndoFinished(UndoStatus {
            batch_id: Some(hist_id),
            tweak_ids: None,
            running: false,
            summary: None,
            error: None,
        }));
        assert!(!state.is_change_busy());
        assert!(state.can_close());
    }

    #[test]
    fn retry_apply_replays_request_and_keeps_failed_steps_staged() {
        let mut state = headless_mock();
        let rx = state.backend.subscribe_events();
        state.toggle_tweak("display.mpo-on");
        state.toggle_tweak("ads.start-recommended");
        state.start_apply(false);
        let batch_id = state.apply_run.batch_id.clone().expect("batch id");
        wait_for_mock_apply_finished(&rx);

        state.handle_bridge_event(BridgeEvent::ApplyProgress(ApplyProgress {
            batch_id: batch_id.clone(),
            index: 0,
            total: 2,
            tweak_id: "display.mpo-on".to_owned(),
            status: TweakStepStatus::Done,
            message: None,
        }));
        state.handle_bridge_event(BridgeEvent::ApplyProgress(ApplyProgress {
            batch_id: batch_id.clone(),
            index: 1,
            total: 2,
            tweak_id: "ads.start-recommended".to_owned(),
            status: TweakStepStatus::Failed,
            message: Some("Access denied".to_owned()),
        }));
        state.handle_bridge_event(BridgeEvent::ApplyFinished(ApplyFinished {
            batch_id,
            journaled: true,
            restore_point_error: None,
            reboot_required: false,
            error: Some("One tweak failed.".to_owned()),
            explorer: None,
            recheck: Vec::new(),
        }));

        assert!(!state.is_tweak_pending("display.mpo-on"));
        assert!(state.is_tweak_pending("ads.start-recommended"));

        // retry_apply(false) replays the last request with skip_restore_point = false.
        state.retry_apply(false);
        let retry_batch = state.apply_run.batch_id.clone().expect("retry batch id");
        assert!(!state.apply_run.skip_restore_point);
        wait_for_mock_apply_finished(&rx);
        state.handle_bridge_event(BridgeEvent::ApplyFinished(ApplyFinished {
            batch_id: retry_batch,
            journaled: false,
            restore_point_error: None,
            reboot_required: false,
            error: None,
            explorer: None,
            recheck: Vec::new(),
        }));

        state.retry_apply_with_skip_restore_point();
        assert!(state.apply_run.skip_restore_point);
        assert!(state.apply_run.batch_id.is_some());
        wait_for_mock_apply_finished(&rx);
    }

    fn wait_for_mock_apply_finished(rx: &mpsc::Receiver<BridgeEvent>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(rem) {
                Ok(BridgeEvent::ApplyFinished(_)) => return,
                Ok(_) => continue,
                Err(err) => panic!("timed out waiting for mock apply.finished: {err}"),
            }
        }
    }

    #[test]
    fn checklist_details_syncs_live_and_manual_update_sets_feedback() {
        let mut state = headless_mock();
        let item = state
            .checklist
            .iter()
            .find(|i| i.status == ChecklistStatus::Action && !i.done)
            .expect("actionable checklist item")
            .clone();

        state.open_checklist_details(item.clone());
        state.set_checklist_done(&item.id, true);
        assert!(state.checklist_details.as_ref().expect("details open").done);

        state.set_checklist_done(&item.id, false);
        assert!(!state.checklist_details.as_ref().expect("details open").done);

        let mut report = state.backend.checklist_list().expect("checklist report");
        if let Some(i) = report.items.iter_mut().find(|i| i.id == item.id) {
            i.done = true;
        }
        state.apply_checklist_report(report);
        assert!(state.checklist_details.as_ref().expect("details open").done);

        // R3-M1: manual update check populates inline feedback.
        assert!(state.update_check_feedback.is_none());
        state.check_updates_manual();
        assert_eq!(
            state.update_check_feedback,
            Some(("Zeroframe is up to date.".to_owned(), false))
        );
    }

    #[test]
    fn mutating_entry_points_refuse_while_update_is_applying() {
        let mut state = headless_mock();
        state.toggle_tweak("display.mpo-on");
        state.open_setup_wizard();
        let batch_id = state.history[0].id.clone();
        state.open_undo_batch(&batch_id);

        let app_id = "apps.clipchamp";
        let initial_app_selected = state
            .apps
            .iter()
            .find(|a| a.tweak_id.as_deref() == Some(app_id))
            .expect("app present")
            .selected;
        let game_exe = state.games[0].exe.clone();
        let game_action = state.games[0].session_actions[0].clone();
        let checklist_item = state
            .checklist
            .iter()
            .find(|i| i.status == ChecklistStatus::Action && !i.done)
            .expect("checklist item")
            .clone();
        let left_out_id = "input.mouse-acceleration-off";
        assert!(
            state
                .tweaks
                .iter()
                .any(|t| t.id == left_out_id && t.left_out)
        );

        state.update_phase = UpdatePhase::Applying;
        state.sync_busy_flag();

        // All mutating entry points must refuse while an update is applying.
        state.start_apply(false);
        assert!(state.apply_run.batch_id.is_none());
        assert_eq!(state.apply_run.stage, ApplyStage::Idle);

        state.retry_apply(false);
        assert!(state.apply_run.batch_id.is_none());

        state.fix_finding("test.finding");
        assert!(state.apply_run.batch_id.is_none());

        state.setup_apply();
        assert!(state.setup_wizard.is_some());
        assert!(state.apply_run.batch_id.is_none());

        state.confirm_undo();
        assert!(state.undo_confirm.is_some());
        assert!(!state.undo_confirm.as_ref().unwrap().busy);
        assert!(state.undo_confirm.as_ref().unwrap().error.is_some());

        state.toggle_app(app_id);
        assert_eq!(
            state
                .apps
                .iter()
                .find(|a| a.tweak_id.as_deref() == Some(app_id))
                .unwrap()
                .selected,
            initial_app_selected
        );

        state.set_game_action(
            &game_exe,
            SessionAction {
                enabled: !game_action.enabled,
                ..game_action.clone()
            },
        );
        assert_eq!(
            state.games[0].session_actions[0].enabled,
            game_action.enabled
        );

        state.set_checklist_done(&checklist_item.id, true);
        assert!(
            !state
                .checklist
                .iter()
                .find(|i| i.id == checklist_item.id)
                .unwrap()
                .done
        );

        state.add_left_out_tweak_to_setup(left_out_id);
        assert!(
            state
                .tweaks
                .iter()
                .find(|t| t.id == left_out_id)
                .unwrap()
                .left_out
        );
    }

    #[test]
    fn hydrate_done_tracks_new_live_sync_and_fatal() {
        let mut live = AppState::new_live(
            Arc::new(MockBackend::demo()),
            true,
            true,
            false,
            true,
            ThemeMode::Dark,
            false,
            None,
            Arc::new(Mutex::new(None)),
        );
        assert!(!live.hydrate_done.load(Ordering::Acquire));

        live.hydrate_sync();
        assert!(!live.loading_initial);
        assert!(live.hydrate_done.load(Ordering::Acquire));

        let fatal = AppState::new_fatal("boom".into(), true, ThemeMode::Dark, None);
        assert!(!fatal.loading_initial);
        assert!(fatal.hydrate_done.load(Ordering::Acquire));
    }
}
