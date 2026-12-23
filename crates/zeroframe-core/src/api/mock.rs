//! Typed in-process mock backend covering all 22 Zeroframe backend methods and all 4 push events,
//! plus [`NoopBackend`] for fatal startup fallback (`AppState::new_fatal`).
//!
//! Uses fictional hardware and realistic catalog/scanner/history/checklist fixtures so the
//! desktop UI and tests can run headlessly without touching the host PC.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::backend::{Backend, BackendError, EventHandler, EventHub};
use super::dto::{
    AppEntry, AppRating, ApplyFinished, ApplyProgress, ApplyRestorePoint, ApplyStarted,
    BoardSummary, BridgeEvent, ChangeStatus, ChecklistCounts, ChecklistGame, ChecklistItem,
    ChecklistReport, ChecklistStatus, CpuSummary, DisplaySummary, Evidence, GameProfile,
    GpuSummary, HistoryBatch, HistoryStatus, HistoryTweak, OpStatus, OsSummary, PlanApplyParams,
    PlanItem, PlanPreview, PortHistory, ProfileId, RevertAllParams, RevertParams, RevertSummary,
    RunStatus, ScanFinding, ScanFixParams, ScanReport, SelectionChange, SessionAction,
    SetupAnswerParams, SetupApplyParams, SetupChoice, SetupPreview, Severity, Source, SystemInfo,
    Tier, TweakChange, TweakDetails, TweakScope, TweakState, TweakStepStatus, TweakSummary,
    UndoStatus, VanguardReadiness, VanguardStatus,
};

const RESTORE_POINT_ERROR: &str = "System Restore returned 0x80070422. Turn on System Protection for drive C: (Create a restore point -> Configure) and try again.";
const RESTART_ERROR: &str = "Windows didn't restart: The system shutdown cannot be initiated because there are other users logged on to the computer. Restart it from the Start menu.";
const OTHER_ACCOUNT_NOTICE: &str = "Zeroframe runs as PC\\admin, not PC\\player, so your own settings are left out: they would change in PC\\admin's profile. Machine settings apply as usual.";

/// Configurable simulation flags for [`MockBackend`].
#[derive(Debug, Clone)]
pub struct MockConfig {
    pub elevated: bool,
    pub simulate_restore_point_failure: bool,
    pub simulate_apply_delay: Duration,
    pub other_account: Option<String>,
    pub simulate_restart_failure: bool,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            elevated: true,
            simulate_restore_point_failure: false,
            simulate_apply_delay: Duration::from_millis(40),
            other_account: None,
            simulate_restart_failure: false,
        }
    }
}

impl MockConfig {
    pub fn unelevated() -> Self {
        Self {
            elevated: false,
            ..Self::default()
        }
    }

    pub fn with_other_account() -> Self {
        Self {
            other_account: Some(OTHER_ACCOUNT_NOTICE.to_owned()),
            ..Self::default()
        }
    }
}

/// Fallback backend used by `AppState::new_fatal` when the real backend failed to initialize.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopBackend;

impl NoopBackend {
    pub fn new() -> Self {
        Self
    }

    fn not_running() -> BackendError {
        BackendError::internal("Zeroframe host is not running.")
    }
}

impl Backend for NoopBackend {
    fn system_get_info(&self) -> Result<SystemInfo, BackendError> {
        Err(Self::not_running())
    }

    fn system_restart(&self) -> Result<(), BackendError> {
        Err(Self::not_running())
    }

    fn tweaks_list(&self, _profile: ProfileId) -> Result<Vec<TweakSummary>, BackendError> {
        Err(Self::not_running())
    }

    fn tweaks_get(&self, _id: &str) -> Result<TweakDetails, BackendError> {
        Err(Self::not_running())
    }

    fn tweaks_select(&self, _id: &str) -> Result<SelectionChange, BackendError> {
        Err(Self::not_running())
    }

    fn plan_preview(&self, _tweak_ids: &[String]) -> Result<PlanPreview, BackendError> {
        Err(Self::not_running())
    }

    fn plan_apply(&self, _params: PlanApplyParams) -> Result<ApplyStarted, BackendError> {
        Err(Self::not_running())
    }

    fn setup_preview(&self) -> Result<SetupPreview, BackendError> {
        Err(Self::not_running())
    }

    fn setup_answer(&self, _params: SetupAnswerParams) -> Result<SelectionChange, BackendError> {
        Err(Self::not_running())
    }

    fn setup_apply(&self, _params: SetupApplyParams) -> Result<ApplyStarted, BackendError> {
        Err(Self::not_running())
    }

    fn history_list(&self) -> Result<Vec<HistoryBatch>, BackendError> {
        Err(Self::not_running())
    }

    fn history_revert(&self, _params: RevertParams) -> Result<RevertSummary, BackendError> {
        Err(Self::not_running())
    }

    fn history_revert_all(&self, _params: RevertAllParams) -> Result<RevertSummary, BackendError> {
        Err(Self::not_running())
    }

    fn scan_run(&self) -> Result<ScanReport, BackendError> {
        Err(Self::not_running())
    }

    fn scan_fix(&self, _params: ScanFixParams) -> Result<ApplyStarted, BackendError> {
        Err(Self::not_running())
    }

    fn changes_status(&self) -> Result<ChangeStatus, BackendError> {
        Err(Self::not_running())
    }

    fn apps_list(&self) -> Result<Vec<AppEntry>, BackendError> {
        Err(Self::not_running())
    }

    fn apps_set_selected(
        &self,
        _tweak_id: &str,
        _selected: bool,
    ) -> Result<SelectionChange, BackendError> {
        Err(Self::not_running())
    }

    fn games_list(&self) -> Result<Vec<GameProfile>, BackendError> {
        Err(Self::not_running())
    }

    fn games_set_action(
        &self,
        _exe: &str,
        _action_id: &str,
        _enabled: bool,
    ) -> Result<(), BackendError> {
        Err(Self::not_running())
    }

    fn checklist_list(&self) -> Result<ChecklistReport, BackendError> {
        Err(Self::not_running())
    }

    fn checklist_set_done(&self, _id: &str, _done: bool) -> Result<(), BackendError> {
        Err(Self::not_running())
    }

    fn set_event_handler(&self, _handler: Option<EventHandler>) {}

    fn subscribe_events(&self) -> mpsc::Receiver<BridgeEvent> {
        let (_tx, rx) = mpsc::channel();
        rx
    }

    fn shutdown(&self, _timeout: Duration) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct MockTweak {
    id: String,
    category: String,
    title: String,
    description: String,
    evidence: Evidence,
    tier: Tier,
    vanguard: VanguardStatus,
    scope: TweakScope,
    requires_reboot: bool,
    state: TweakState,
    state_reason: Option<String>,
    profiles: Vec<String>,
    left_out: bool,
    changes: Vec<TweakChange>,
    evidence_note: String,
    undo_note: String,
    sources: Vec<Source>,
    depends_on: Vec<String>,
}

impl MockTweak {
    fn summary(&self, elevated: bool) -> TweakSummary {
        TweakSummary {
            id: self.id.clone(),
            category: self.category.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            evidence: self.evidence,
            tier: self.tier,
            vanguard: self.vanguard,
            scope: self.scope,
            requires_reboot: self.requires_reboot,
            state: self.state,
            state_reason: self.state_reason.clone(),
            profiles: self.profiles.clone(),
            left_out: elevated && self.left_out,
        }
    }

    fn details(&self) -> TweakDetails {
        TweakDetails {
            id: self.id.clone(),
            category: self.category.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            evidence: self.evidence,
            tier: self.tier,
            vanguard: self.vanguard,
            scope: self.scope,
            requires_reboot: self.requires_reboot,
            state: self.state,
            state_reason: self.state_reason.clone(),
            profiles: self.profiles.clone(),
            changes: self.changes.clone(),
            evidence_note: self.evidence_note.clone(),
            undo_note: self.undo_note.clone(),
            sources: self.sources.clone(),
            depends_on: self.depends_on.clone(),
        }
    }

    fn plan_item(&self) -> PlanItem {
        PlanItem {
            id: self.id.clone(),
            title: self.title.clone(),
            category: self.category.clone(),
            requires_reboot: self.requires_reboot,
            package: None,
        }
    }

    fn has_work(&self) -> bool {
        matches!(self.state, TweakState::NotApplied | TweakState::Partial)
    }
}

#[derive(Debug, Clone)]
struct MockChoice {
    id: String,
    title: String,
    category: String,
    loses: String,
    state: TweakState,
    suggest_remove: bool,
    answered: bool,
}

impl MockChoice {
    fn to_dto(&self) -> SetupChoice {
        SetupChoice {
            id: self.id.clone(),
            title: self.title.clone(),
            category: self.category.clone(),
            loses: self.loses.clone(),
            state: self.state,
            suggest_remove: self.suggest_remove,
        }
    }
}

struct MockState {
    tweaks: Vec<MockTweak>,
    choices: Vec<MockChoice>,
    history: Vec<HistoryBatch>,
    scan_findings: Vec<ScanFinding>,
    apps: Vec<AppEntry>,
    games: Vec<GameProfile>,
    checklist: Vec<ChecklistItem>,
    changing: bool,
    run_status: Option<RunStatus>,
    undo_status: Option<UndoStatus>,
}

/// Typed in-memory [`Backend`] for `--demo` mode and headless UI/backend tests.
pub struct MockBackend {
    config: MockConfig,
    state: Arc<Mutex<MockState>>,
    events: Arc<EventHub>,
    batch_seq: AtomicU64,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl MockBackend {
    pub fn new(config: MockConfig) -> Self {
        Self {
            config,
            state: Arc::new(Mutex::new(initial_state())),
            events: Arc::new(EventHub::new()),
            batch_seq: AtomicU64::new(1),
            workers: Mutex::new(Vec::new()),
        }
    }

    pub fn demo() -> Self {
        Self::new(MockConfig::default())
    }

    fn require_admin(&self) -> Result<(), BackendError> {
        if !self.config.elevated {
            return Err(BackendError::needs_admin(
                "This needs Zeroframe running as administrator.",
            ));
        }
        Ok(())
    }

    fn busy() -> BackendError {
        BackendError::busy("Zeroframe is still making other changes. Try again when they finish.")
    }

    fn next_batch_id(&self) -> String {
        let seq = self.batch_seq.fetch_add(1, Ordering::Relaxed);
        format!("20261223-120000-{seq:08x}")
    }

    #[allow(clippy::too_many_arguments)]
    fn start_apply_run(
        &self,
        method: &str,
        tweak_ids: Vec<String>,
        finding_ids: Vec<String>,
        new_users: bool,
        skip_restore_point: bool,
        items_override: Option<Vec<PlanItem>>,
        target_ids: Vec<String>,
    ) -> Result<ApplyStarted, BackendError> {
        self.require_admin()?;
        let batch_id = self.next_batch_id();

        let step_specs: Vec<(String, String, bool, bool)> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.changing {
                return Err(Self::busy());
            }
            st.changing = true;

            let mut specs = Vec::new();
            let mut default_items = Vec::new();
            for id in &target_ids {
                if let Some(t) = st.tweaks.iter().find(|t| &t.id == id) {
                    default_items.push(t.plan_item());
                    specs.push((
                        t.id.clone(),
                        t.title.clone(),
                        t.requires_reboot,
                        t.has_work(),
                    ));
                } else {
                    let finding_key = id.strip_prefix("scan.").unwrap_or(id.as_str());
                    let title = st
                        .scan_findings
                        .iter()
                        .find(|f| f.id == finding_key)
                        .map(|f| f.title.clone())
                        .unwrap_or_else(|| id.clone());
                    default_items.push(PlanItem {
                        id: id.clone(),
                        title: title.clone(),
                        category: "scan".to_owned(),
                        requires_reboot: false,
                        package: None,
                    });
                    specs.push((id.clone(), title, false, true));
                }
            }
            let items = items_override.unwrap_or(default_items);
            st.run_status = Some(RunStatus {
                method: method.to_owned(),
                batch_id: batch_id.clone(),
                tweak_ids,
                finding_ids,
                new_users,
                skip_restore_point,
                items,
                restore_point: false,
                progress: Vec::new(),
                finished: None,
            });
            st.undo_status = None;
            specs
        };

        let state = Arc::clone(&self.state);
        let events = Arc::clone(&self.events);
        let delay = self.config.simulate_apply_delay;
        let fail_rp = self.config.simulate_restore_point_failure;
        let run_batch_id = batch_id.clone();

        let handle = thread::spawn(move || {
            let total = step_specs.len() as i32;

            if !skip_restore_point {
                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(run) = st.run_status.as_mut() {
                        run.restore_point = true;
                    }
                }
                events.publish(BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
                    batch_id: run_batch_id.clone(),
                }));
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                if fail_rp {
                    let finished = ApplyFinished {
                        batch_id: run_batch_id,
                        journaled: false,
                        restore_point_error: Some(RESTORE_POINT_ERROR.to_owned()),
                        reboot_required: false,
                        error: None,
                        explorer: None,
                        recheck: Vec::new(),
                    };
                    {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        st.changing = false;
                        if let Some(run) = st.run_status.as_mut() {
                            run.finished = Some(finished.clone());
                        }
                    }
                    events.publish(BridgeEvent::ApplyFinished(finished));
                    return;
                }
            }

            let mut applied_tweaks = Vec::new();
            let mut reboot_required = false;

            for (idx, (id, title, requires_reboot, has_work)) in step_specs.into_iter().enumerate()
            {
                if !has_work {
                    let step = ApplyProgress {
                        batch_id: run_batch_id.clone(),
                        index: idx as i32,
                        total,
                        tweak_id: id,
                        status: TweakStepStatus::Skipped,
                        message: Some("Already in place.".to_owned()),
                    };
                    record_and_emit_progress(&state, &events, step);
                    continue;
                }

                let running = ApplyProgress {
                    batch_id: run_batch_id.clone(),
                    index: idx as i32,
                    total,
                    tweak_id: id.clone(),
                    status: TweakStepStatus::Running,
                    message: None,
                };
                record_and_emit_progress(&state, &events, running);
                if !delay.is_zero() {
                    thread::sleep(delay);
                }

                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(t) = st.tweaks.iter_mut().find(|t| t.id == id) {
                        t.state = TweakState::Applied;
                        t.state_reason = None;
                        for ch in &mut t.changes {
                            if ch.status == OpStatus::Pending {
                                ch.status = OpStatus::Satisfied;
                                ch.current = ch.target.clone();
                            }
                        }
                    }
                    let finding_key = id.strip_prefix("scan.").unwrap_or(id.as_str());
                    st.scan_findings.retain(|f| f.id != finding_key);
                }

                reboot_required |= requires_reboot;
                applied_tweaks.push(HistoryTweak {
                    id: id.clone(),
                    title,
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                });

                let done = ApplyProgress {
                    batch_id: run_batch_id.clone(),
                    index: idx as i32,
                    total,
                    tweak_id: id,
                    status: TweakStepStatus::Done,
                    message: if requires_reboot {
                        Some("Takes effect after a restart.".to_owned())
                    } else {
                        None
                    },
                };
                record_and_emit_progress(&state, &events, done);
            }

            let journaled = !applied_tweaks.is_empty();
            let finished = ApplyFinished {
                batch_id: run_batch_id.clone(),
                journaled,
                restore_point_error: None,
                reboot_required,
                error: None,
                explorer: None,
                recheck: Vec::new(),
            };

            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if journaled {
                    let count = applied_tweaks.len() as i32;
                    st.history.insert(
                        0,
                        HistoryBatch {
                            id: run_batch_id,
                            applied_at: "2026-12-23T12:00:00Z".to_owned(),
                            restore_point: !skip_restore_point,
                            status: HistoryStatus::Applied,
                            changes: count,
                            in_effect: count,
                            undo_failed: 0,
                            readable: true,
                            tweaks: applied_tweaks,
                            last_entry: Some(count - 1),
                            backup_folder: Some(
                                r"C:\ProgramData\Zeroframe\Backups\demo".to_owned(),
                            ),
                        },
                    );
                }
                st.changing = false;
                if let Some(run) = st.run_status.as_mut() {
                    run.finished = Some(finished.clone());
                }
            }

            events.publish(BridgeEvent::ApplyFinished(finished));
        });

        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|h| !h.is_finished());
        workers.push(handle);

        Ok(ApplyStarted { batch_id })
    }
}

fn record_and_emit_progress(state: &Mutex<MockState>, events: &EventHub, step: ApplyProgress) {
    {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(run) = st.run_status.as_mut() {
            run.progress.push(step.clone());
        }
    }
    events.publish(BridgeEvent::ApplyProgress(step));
}

impl Backend for MockBackend {
    fn system_get_info(&self) -> Result<SystemInfo, BackendError> {
        Ok(SystemInfo {
            os: OsSummary {
                caption: "Windows 11 Pro".to_owned(),
                display_version: Some("25H2".to_owned()),
                build: Some("26200.7019".to_owned()),
            },
            cpu: Some(CpuSummary {
                name: "AMD Ryzen 7 5700X3D 8-Core Processor".to_owned(),
                cores: 8,
                threads: 16,
            }),
            gpus: vec![GpuSummary {
                name: "NVIDIA GeForce RTX 4060 Ti".to_owned(),
                driver: Some("610.47".to_owned()),
            }],
            ram_gb: Some(32),
            board: Some(BoardSummary {
                name: "Contoso B550M Gaming Pro".to_owned(),
                bios: Some("2.10".to_owned()),
            }),
            displays: vec![
                DisplaySummary {
                    name: "Fabrikam FX27G".to_owned(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 240.0,
                    primary: true,
                    r#virtual: false,
                },
                DisplaySummary {
                    name: "Fabrikam FX25".to_owned(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 239.757,
                    primary: false,
                    r#virtual: false,
                },
                DisplaySummary {
                    name: "Wingtip Remote Display".to_owned(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60.0,
                    primary: false,
                    r#virtual: true,
                },
            ],
            vanguard: VanguardReadiness {
                tpm: Some(true),
                secure_boot: Some(true),
                hvci: Some(true),
                service_installed: true,
            },
            elevated: self.config.elevated,
            other_account: self.config.other_account.clone(),
        })
    }

    fn system_restart(&self) -> Result<(), BackendError> {
        self.require_admin()?;
        if self.config.simulate_restart_failure {
            return Err(BackendError::restart(RESTART_ERROR));
        }
        Ok(())
    }

    fn tweaks_list(&self, profile: ProfileId) -> Result<Vec<TweakSummary>, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let list = st
            .tweaks
            .iter()
            .filter(|t| match profile {
                ProfileId::Expert => t.tier == Tier::Expert,
                ProfileId::Debloat => {
                    t.tier != Tier::Expert && t.profiles.iter().any(|p| p == "debloat")
                }
                ProfileId::Competitive => {
                    t.tier != Tier::Expert && t.profiles.iter().any(|p| p == "competitive")
                }
            })
            .map(|t| t.summary(self.config.elevated))
            .collect();
        Ok(list)
    }

    fn tweaks_get(&self, id: &str) -> Result<TweakDetails, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tweak =
            st.tweaks.iter().find(|t| t.id == id).ok_or_else(|| {
                BackendError::not_found(format!("Zeroframe has no tweak \"{id}\"."))
            })?;
        Ok(tweak.details())
    }

    fn tweaks_select(&self, id: &str) -> Result<SelectionChange, BackendError> {
        self.require_admin()?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.changing {
            return Err(Self::busy());
        }
        let tweak =
            st.tweaks.iter_mut().find(|t| t.id == id).ok_or_else(|| {
                BackendError::not_found(format!("Zeroframe has no tweak \"{id}\"."))
            })?;
        tweak.left_out = false;
        Ok(SelectionChange {
            also_left_out: Vec::new(),
            also_back: Vec::new(),
        })
    }

    fn plan_preview(&self, tweak_ids: &[String]) -> Result<PlanPreview, BackendError> {
        if tweak_ids.is_empty() {
            return Err(BackendError::invalid_params("Pick at least one tweak."));
        }
        if tweak_ids.iter().any(|id| id.is_empty()) {
            return Err(BackendError::invalid_params("The request has an empty id."));
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = Vec::with_capacity(tweak_ids.len());
        let mut reboot_required = false;
        for id in tweak_ids {
            let tweak = st.tweaks.iter().find(|t| &t.id == id).ok_or_else(|| {
                BackendError::not_found(format!("Zeroframe has no tweak \"{id}\"."))
            })?;
            reboot_required |= tweak.requires_reboot;
            items.push(tweak.plan_item());
        }
        Ok(PlanPreview {
            items,
            reboot_required,
            added_dependencies: Vec::new(),
            warnings: Vec::new(),
            memory_integrity_blockers: Vec::new(),
        })
    }

    fn plan_apply(&self, params: PlanApplyParams) -> Result<ApplyStarted, BackendError> {
        if params.tweak_ids.is_empty() {
            return Err(BackendError::invalid_params("Pick at least one tweak."));
        }
        if params.tweak_ids.iter().any(|id| id.is_empty()) {
            return Err(BackendError::invalid_params("The request has an empty id."));
        }
        let skip_rp = params.skip_restore_point.unwrap_or(false);
        let target_ids = params.tweak_ids.clone();
        self.start_apply_run(
            "plan.apply",
            params.tweak_ids,
            Vec::new(),
            false,
            skip_rp,
            params.items,
            target_ids,
        )
    }

    fn setup_preview(&self) -> Result<SetupPreview, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = Vec::new();
        let mut reboot_required = false;
        let mut already_applied = 0i32;
        let mut not_applicable = 0i32;
        let mut change_count = 0i32;

        for t in &st.tweaks {
            if t.tier == Tier::Expert || (self.config.elevated && t.left_out) {
                continue;
            }
            match t.state {
                TweakState::NotApplied | TweakState::Partial => {
                    reboot_required |= t.requires_reboot;
                    change_count += t.changes.len().max(1) as i32;
                    items.push(t.plan_item());
                }
                TweakState::Applied => already_applied += 1,
                TweakState::NotApplicable => not_applicable += 1,
                TweakState::Unknown => {}
            }
        }

        let choices = if self.config.elevated {
            st.choices
                .iter()
                .filter(|c| !c.answered)
                .map(MockChoice::to_dto)
                .collect()
        } else {
            Vec::new()
        };

        let warnings = if !self.config.elevated {
            vec![
                "Showing the default selection: run Zeroframe as administrator to use yours."
                    .to_owned(),
            ]
        } else {
            Vec::new()
        };

        Ok(SetupPreview {
            items,
            reboot_required,
            added_dependencies: Vec::new(),
            change_count,
            already_applied,
            not_applicable,
            unknown: Vec::new(),
            warnings,
            choices,
            memory_integrity_blockers: Vec::new(),
        })
    }

    fn setup_answer(&self, params: SetupAnswerParams) -> Result<SelectionChange, BackendError> {
        self.require_admin()?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for c in &mut st.choices {
            if params.remove.contains(&c.id) || params.keep.contains(&c.id) {
                c.answered = true;
            }
        }
        Ok(SelectionChange {
            also_left_out: Vec::new(),
            also_back: Vec::new(),
        })
    }

    fn setup_apply(&self, params: SetupApplyParams) -> Result<ApplyStarted, BackendError> {
        let skip_rp = params.skip_restore_point.unwrap_or(false);
        let new_users = params.new_users.unwrap_or(false);
        let pending_ids: Vec<String> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tweaks
                .iter()
                .filter(|t| t.tier != Tier::Expert && !t.left_out && t.has_work())
                .map(|t| t.id.clone())
                .collect()
        };
        self.start_apply_run(
            "setup.apply",
            Vec::new(),
            Vec::new(),
            new_users,
            skip_rp,
            params.items,
            pending_ids,
        )
    }

    fn history_list(&self) -> Result<Vec<HistoryBatch>, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.history.clone())
    }

    fn history_revert(&self, params: RevertParams) -> Result<RevertSummary, BackendError> {
        self.require_admin()?;
        if params.batch_id.trim().is_empty() || params.last_entry < -1 {
            return Err(BackendError::invalid_params(
                "Undo needs a batch id and a valid confirmed history extent.",
            ));
        }
        if let Some(ref ids) = params.tweak_ids
            && ids.is_empty()
        {
            return Err(BackendError::invalid_params(
                "Pick at least one tweak to undo.",
            ));
        }

        let (summary, undo_status) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.changing {
                return Err(Self::busy());
            }
            let batch = st
                .history
                .iter_mut()
                .find(|b| b.id == params.batch_id)
                .ok_or_else(|| {
                    BackendError::not_found(format!("Batch \"{}\" not found.", params.batch_id))
                })?;
            if !batch.readable {
                return Err(BackendError::storage(format!(
                    "Batch {} can't be read here: another Zeroframe version may have written it.",
                    params.batch_id
                )));
            }
            if batch.last_entry != Some(params.last_entry) {
                return Err(BackendError::history_changed(
                    "The undo history changed after confirmation. Refresh History and try again.",
                ));
            }

            let mut restored = 0i32;
            for t in &mut batch.tweaks {
                let selected = params
                    .tweak_ids
                    .as_ref()
                    .is_none_or(|ids| ids.iter().any(|i| i == &t.id));
                if selected && t.in_effect > 0 {
                    restored += t.in_effect;
                    t.in_effect = 0;
                    t.undo_failed = 0;
                }
            }
            batch.in_effect = batch.tweaks.iter().map(|t| t.in_effect).sum();
            batch.undo_failed = batch.tweaks.iter().map(|t| t.undo_failed).sum();
            batch.status = if batch.in_effect == 0 {
                HistoryStatus::Reverted
            } else {
                HistoryStatus::Partial
            };

            let summary = RevertSummary {
                restored,
                errors: Vec::new(),
                left_out: Vec::new(),
                explorer: None,
                kept: Vec::new(),
                other_accounts: Vec::new(),
                reboot_required: false,
                succeeded_dependents: Vec::new(),
                failed_dependents: Vec::new(),
            };
            let undo_status = UndoStatus {
                batch_id: Some(params.batch_id),
                tweak_ids: params.tweak_ids,
                running: false,
                summary: Some(summary.clone()),
                error: None,
            };
            st.undo_status = Some(undo_status.clone());
            (summary, undo_status)
        };

        self.events.publish(BridgeEvent::UndoFinished(undo_status));
        Ok(summary)
    }

    fn history_revert_all(&self, params: RevertAllParams) -> Result<RevertSummary, BackendError> {
        self.require_admin()?;
        let mut confirmed: HashMap<String, Option<i32>> =
            HashMap::with_capacity(params.batches.len());
        for extent in params.batches {
            if extent.batch_id.trim().is_empty() || matches!(extent.last_entry, Some(n) if n < -1) {
                return Err(BackendError::invalid_params(
                    "Undo needs a batch id and a valid confirmed history extent.",
                ));
            }
            if confirmed
                .insert(extent.batch_id, extent.last_entry)
                .is_some()
            {
                return Err(BackendError::invalid_params(
                    "Undo everything must not repeat a batch id.",
                ));
            }
        }

        let (summary, undo_status) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.changing {
                return Err(Self::busy());
            }

            let mut errors: Vec<String> = Vec::new();
            let mut to_revert_indices: Vec<usize> = Vec::new();
            for (idx, batch) in st.history.iter().enumerate() {
                if batch.in_effect <= 0 {
                    continue;
                }
                let Some(&extent) = confirmed.get(&batch.id) else {
                    return Err(BackendError::history_changed(
                        "The undo history changed after confirmation. Refresh History and try again.",
                    ));
                };
                if !batch.readable {
                    if extent.is_some() {
                        return Err(BackendError::history_changed(
                            "The undo history changed after confirmation. Refresh History and try again.",
                        ));
                    }
                    errors.push(format!(
                        "Batch {} can't be read here: another Zeroframe version may have written it.",
                        batch.id
                    ));
                    continue;
                }
                if extent.is_none() || extent != batch.last_entry {
                    return Err(BackendError::history_changed(
                        "The undo history changed after confirmation. Refresh History and try again.",
                    ));
                }
                to_revert_indices.push(idx);
            }

            let mut restored = 0i32;
            for idx in to_revert_indices {
                let batch = &mut st.history[idx];
                for t in &mut batch.tweaks {
                    restored += t.in_effect;
                    t.in_effect = 0;
                    t.undo_failed = 0;
                }
                batch.in_effect = 0;
                batch.undo_failed = 0;
                batch.status = HistoryStatus::Reverted;
            }

            let summary = RevertSummary {
                restored,
                errors,
                left_out: Vec::new(),
                explorer: None,
                kept: Vec::new(),
                other_accounts: Vec::new(),
                reboot_required: false,
                succeeded_dependents: Vec::new(),
                failed_dependents: Vec::new(),
            };
            let undo_status = UndoStatus {
                batch_id: None,
                tweak_ids: None,
                running: false,
                summary: Some(summary.clone()),
                error: None,
            };
            st.undo_status = Some(undo_status.clone());
            (summary, undo_status)
        };

        self.events.publish(BridgeEvent::UndoFinished(undo_status));
        Ok(summary)
    }

    fn scan_run(&self) -> Result<ScanReport, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let skipped = if self.config.elevated {
            Vec::new()
        } else {
            vec!["BCD flags: needs admin".to_owned()]
        };
        Ok(ScanReport {
            findings: st.scan_findings.clone(),
            skipped,
        })
    }

    fn scan_fix(&self, params: ScanFixParams) -> Result<ApplyStarted, BackendError> {
        if params.finding_ids.is_empty() {
            return Err(BackendError::invalid_params(
                "Pick at least one finding to fix.",
            ));
        }
        let skip_rp = params.skip_restore_point.unwrap_or(false);
        let step_ids: Vec<String> = params
            .finding_ids
            .iter()
            .map(|id| {
                if id.starts_with("scan.") {
                    id.clone()
                } else {
                    format!("scan.{id}")
                }
            })
            .collect();
        self.start_apply_run(
            "scan.fix",
            Vec::new(),
            params.finding_ids,
            false,
            skip_rp,
            params.items,
            step_ids,
        )
    }

    fn changes_status(&self) -> Result<ChangeStatus, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(ChangeStatus {
            run: st.run_status.clone(),
            undo: st.undo_status.clone(),
        })
    }

    fn apps_list(&self) -> Result<Vec<AppEntry>, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.apps.clone())
    }

    fn apps_set_selected(
        &self,
        tweak_id: &str,
        selected: bool,
    ) -> Result<SelectionChange, BackendError> {
        self.require_admin()?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.changing {
            return Err(Self::busy());
        }
        if let Some(pkg) = tweak_id.strip_prefix("apps.package.")
            && st
                .apps
                .iter()
                .any(|a| a.guarded && a.packages.iter().any(|p| p.eq_ignore_ascii_case(pkg)))
        {
            return Err(BackendError::invalid_params(
                "Zeroframe keeps this app installed.",
            ));
        }
        let app = st
            .apps
            .iter_mut()
            .find(|a| a.tweak_id.as_deref() == Some(tweak_id))
            .ok_or_else(|| BackendError::not_found(format!("Unknown app tweak \"{tweak_id}\".")))?;
        if app.guarded {
            return Err(BackendError::invalid_params(
                "Zeroframe keeps this app installed.",
            ));
        }
        app.selected = selected;
        Ok(SelectionChange {
            also_left_out: Vec::new(),
            also_back: Vec::new(),
        })
    }

    fn games_list(&self) -> Result<Vec<GameProfile>, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.games.clone())
    }

    fn games_set_action(
        &self,
        exe: &str,
        action_id: &str,
        enabled: bool,
    ) -> Result<(), BackendError> {
        self.require_admin()?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let game = st
            .games
            .iter_mut()
            .find(|g| g.exe.eq_ignore_ascii_case(exe))
            .ok_or_else(|| BackendError::not_found(format!("Unknown game \"{exe}\".")))?;
        let action = game
            .session_actions
            .iter_mut()
            .find(|a| a.id == action_id)
            .ok_or_else(|| BackendError::not_found(format!("Unknown action \"{action_id}\".")))?;
        action.enabled = enabled;
        Ok(())
    }

    fn checklist_list(&self) -> Result<ChecklistReport, BackendError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_change = 0i32;
        let mut optional = 0i32;
        let mut disputed = 0i32;
        for item in &st.checklist {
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
        let fine = (st.checklist.len() as i32) - to_change - optional - disputed;
        Ok(ChecklistReport {
            items: st.checklist.clone(),
            games: vec![ChecklistGame {
                id: "valorant".to_owned(),
                name: "VALORANT".to_owned(),
                account: "Player#0001".to_owned(),
            }],
            taken: "2026-12-23T12:00:00Z".to_owned(),
            counts: ChecklistCounts {
                to_change,
                optional,
                disputed,
                fine,
            },
            can_mark: self.config.elevated,
            port_history: Some(PortHistory {
                recent_count: 0,
                month_count: 1,
                latest: Some("2026-12-10T18:22:00Z".to_owned()),
            }),
        })
    }

    fn checklist_set_done(&self, id: &str, done: bool) -> Result<(), BackendError> {
        self.require_admin()?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let item = st
            .checklist
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| BackendError::not_found(format!("Unknown checklist item \"{id}\".")))?;
        item.done = done;
        Ok(())
    }

    fn set_event_handler(&self, handler: Option<EventHandler>) {
        self.events.set_handler(handler);
    }

    fn subscribe_events(&self) -> mpsc::Receiver<BridgeEvent> {
        self.events.subscribe()
    }

    fn shutdown(&self, _timeout: Duration) -> Result<(), String> {
        let handles: Vec<JoinHandle<()>> = {
            let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *workers)
        };
        for handle in handles {
            let _ = handle.join();
        }
        Ok(())
    }
}

fn initial_state() -> MockState {
    let tweaks = vec![
        MockTweak {
            id: "ads.start-recommended".to_owned(),
            category: "ads".to_owned(),
            title: "Hide Start Recommended".to_owned(),
            description: "Removes promotional tips and recommended files from the Start menu."
                .to_owned(),
            evidence: Evidence::Recommended,
            tier: Tier::Safe,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::User,
            requires_reboot: false,
            state: TweakState::NotApplied,
            state_reason: None,
            profiles: vec!["debloat".to_owned()],
            left_out: false,
            changes: vec![TweakChange {
                kind: "registry".to_owned(),
                display: r"HKCU\Software\Policies\Microsoft\Windows\Explorer\HideRecommendedSection = 1"
                    .to_owned(),
                status: OpStatus::Pending,
                current: Some("(absent)".to_owned()),
                target: Some("1".to_owned()),
                note: None,
            }],
            evidence_note: "Standard Windows group policy; removes Start menu clutter without disabling updates."
                .to_owned(),
            undo_note: "Deletes the policy value and restarts Explorer.".to_owned(),
            sources: vec![Source {
                label: "Microsoft Policy CSP: Start".to_owned(),
                url: "https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-start"
                    .to_owned(),
            }],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "input.mouse-acceleration-off".to_owned(),
            category: "input".to_owned(),
            title: "Mouse acceleration off".to_owned(),
            description: "Turns off Enhance pointer precision for 1:1 mouse movement.".to_owned(),
            evidence: Evidence::Measured,
            tier: Tier::Safe,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::User,
            requires_reboot: false,
            state: TweakState::Applied,
            state_reason: None,
            profiles: vec!["competitive".to_owned()],
            left_out: true,
            changes: vec![TweakChange {
                kind: "registry".to_owned(),
                display: r"HKCU\Control Panel\Mouse\MouseSpeed = 0".to_owned(),
                status: OpStatus::Satisfied,
                current: Some("0".to_owned()),
                target: Some("0".to_owned()),
                note: None,
            }],
            evidence_note: "Eliminates variable cursor velocity curves in menus and non-raw-input apps."
                .to_owned(),
            undo_note: "Restores the previous MouseSpeed and threshold registry values.".to_owned(),
            sources: vec![Source {
                label: "Microsoft Docs: Mouse acceleration".to_owned(),
                url: "https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/pointer-ballistics"
                    .to_owned(),
            }],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "display.mpo-on".to_owned(),
            category: "display".to_owned(),
            title: "Multi-Plane Overlay enabled".to_owned(),
            description: "Keeps DWM Multi-Plane Overlay active for independent flip presentation."
                .to_owned(),
            evidence: Evidence::Measured,
            tier: Tier::Safe,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::Machine,
            requires_reboot: true,
            state: TweakState::NotApplied,
            state_reason: None,
            profiles: vec!["competitive".to_owned()],
            left_out: false,
            changes: vec![TweakChange {
                kind: "registry".to_owned(),
                display: r"Delete HKLM\SOFTWARE\Microsoft\Windows\Dwm\OverlayTestMode".to_owned(),
                status: OpStatus::Pending,
                current: Some("5".to_owned()),
                target: Some("(absent)".to_owned()),
                note: None,
            }],
            evidence_note: "MPO allows borderless windowed games to bypass DWM composition latency."
                .to_owned(),
            undo_note: "Restores the previous OverlayTestMode registry value.".to_owned(),
            sources: vec![Source {
                label: "Microsoft DirectX: DirectFlip and MPO".to_owned(),
                url: "https://devblogs.microsoft.com/directx/".to_owned(),
            }],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "network.interrupt-moderation-off".to_owned(),
            category: "network".to_owned(),
            title: "NIC interrupt moderation off".to_owned(),
            description: "Disables packet coalescing on the primary Ethernet adapter for lower latency."
                .to_owned(),
            evidence: Evidence::Situational,
            tier: Tier::Expert,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::Machine,
            requires_reboot: false,
            state: TweakState::NotApplied,
            state_reason: None,
            profiles: vec!["competitive".to_owned()],
            left_out: false,
            changes: vec![TweakChange {
                kind: "netAdapter".to_owned(),
                display: "Ethernet: *InterruptModeration = 0".to_owned(),
                status: OpStatus::Pending,
                current: Some("1".to_owned()),
                target: Some("0".to_owned()),
                note: None,
            }],
            evidence_note: "Trades slightly higher CPU interrupt rate for lower tail network latency on wired NICs."
                .to_owned(),
            undo_note: "Restores the adapter's previous *InterruptModeration value.".to_owned(),
            sources: vec![Source {
                label: "djdallmann GamingPCSetup: Network".to_owned(),
                url: "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md"
                    .to_owned(),
            }],
            depends_on: Vec::new(),
        },
    ];

    let choices = vec![MockChoice {
        id: "apps.snipping-tool".to_owned(),
        title: "Remove Snipping Tool".to_owned(),
        category: "apps".to_owned(),
        loses: "Win+Shift+S screenshots".to_owned(),
        state: TweakState::NotApplied,
        suggest_remove: false,
        answered: false,
    }];

    let history = vec![
        HistoryBatch {
            id: "20261027-014100-7c2e".to_owned(),
            applied_at: "2026-10-27T01:41:00Z".to_owned(),
            restore_point: true,
            status: HistoryStatus::Applied,
            changes: 2,
            in_effect: 2,
            undo_failed: 0,
            readable: true,
            tweaks: vec![
                HistoryTweak {
                    id: "shell.end-task".to_owned(),
                    title: "End task on taskbar".to_owned(),
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                },
                HistoryTweak {
                    id: "ai.click-to-do".to_owned(),
                    title: "Click to Do off".to_owned(),
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                },
            ],
            last_entry: Some(1),
            backup_folder: Some(
                r"C:\ProgramData\Zeroframe\Backups\20261027-014100-7c2e".to_owned(),
            ),
        },
        HistoryBatch {
            id: "20261019-180455-09fa".to_owned(),
            applied_at: "2026-10-19T18:04:55Z".to_owned(),
            restore_point: false,
            status: HistoryStatus::Applied,
            changes: 4,
            in_effect: 4,
            undo_failed: 0,
            readable: false,
            tweaks: Vec::new(),
            last_entry: None,
            backup_folder: None,
        },
    ];

    let scan_findings = vec![
        ScanFinding {
            id: "network-throttling".to_owned(),
            title: "Network throttling turned off".to_owned(),
            severity: Severity::Harmful,
            current: "NetworkThrottlingIndex = 0xFFFFFFFF".to_owned(),
            recommended: "10".to_owned(),
            explanation: "A popular tweak that measurably raises the network driver's (NDIS) DPC latency instead of lowering it."
                .to_owned(),
            instructions: None,
            sources: vec![Source {
                label: "djdallmann GamingPCSetup: NetworkThrottlingIndex".to_owned(),
                url: "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md"
                    .to_owned(),
            }],
            fixable: true,
            fix_requires_reboot: false,
            fix_description: Some("Restores the Windows default".to_owned()),
        },
        ScanFinding {
            id: "vulnerable-driver".to_owned(),
            title: "Driver with a known security hole".to_owned(),
            severity: Severity::Harmful,
            current: "WinRing0x64.sys (installed)".to_owned(),
            recommended: "Not installed".to_owned(),
            explanation: "Lets any program read and write hardware and kernel memory; Microsoft Defender flags it as HackTool:Win32/Winring0."
                .to_owned(),
            instructions: Some(
                "Update or uninstall the fan/RGB utility that installed WinRing0x64.sys."
                    .to_owned(),
            ),
            sources: vec![Source {
                label: "Microsoft Security Intelligence".to_owned(),
                url: "https://www.microsoft.com/en-us/wdsi/threats".to_owned(),
            }],
            fixable: false,
            fix_requires_reboot: false,
            fix_description: None,
        },
    ];

    let apps = vec![
        AppEntry {
            tweak_id: Some("apps.clipchamp".to_owned()),
            title: "Clipchamp".to_owned(),
            description: "Microsoft video editor preinstalled with Windows 11.".to_owned(),
            packages: vec!["Clipchamp.Clipchamp".to_owned()],
            tier: Some(Tier::Safe),
            state: Some(TweakState::NotApplied),
            guarded: false,
            reason: None,
            selected: true,
            rating: Some(AppRating::Safe),
            package: false,
        },
        AppEntry {
            tweak_id: None,
            title: "Microsoft Edge & WebView2".to_owned(),
            description: "System browser and WebView2 runtime required by Windows components."
                .to_owned(),
            packages: vec![
                "Microsoft.MicrosoftEdge.Stable".to_owned(),
                "Microsoft.EdgeWebView2Runtime".to_owned(),
            ],
            tier: None,
            state: None,
            guarded: true,
            reason: Some("Zeroframe keeps Microsoft Edge and WebView2 installed.".to_owned()),
            selected: false,
            rating: None,
            package: false,
        },
    ];

    let games = vec![GameProfile {
        exe: "VALORANT-Win64-Shipping.exe".to_owned(),
        display_name: "VALORANT".to_owned(),
        running: false,
        session_actions: vec![
            SessionAction {
                id: "power-plan-high".to_owned(),
                title: "Switch to High Performance power plan while playing".to_owned(),
                enabled: true,
            },
            SessionAction {
                id: "pause-indexing".to_owned(),
                title: "Pause Windows Search indexing during match".to_owned(),
                enabled: false,
            },
        ],
    }];

    let checklist = vec![
        ChecklistItem {
            id: "display.refresh-rate".to_owned(),
            section: "display".to_owned(),
            title: "Monitor running at native 240 Hz".to_owned(),
            status: ChecklistStatus::Ok,
            detected: Some("240 Hz on Fabrikam FX27G".to_owned()),
            note: None,
            done: false,
            optional: false,
            why: "Matches frame pacing to the monitor's fastest scanout cycle.".to_owned(),
            steps: vec!["Settings -> System -> Display -> Advanced display.".to_owned()],
            sources: Vec::new(),
            tweak: None,
        },
        ChecklistItem {
            id: "valorant.raw-input-buffer".to_owned(),
            section: "valorant".to_owned(),
            title: "Enable Raw Input Buffer in VALORANT".to_owned(),
            status: ChecklistStatus::Action,
            detected: Some("RawInputBuffer = False".to_owned()),
            note: None,
            done: false,
            optional: false,
            why: "Reduces high-polling-rate mouse processing overhead in Unreal Engine.".to_owned(),
            steps: vec![
                "Open VALORANT -> Settings -> General -> Mouse -> Raw Input Buffer: On.".to_owned(),
            ],
            sources: Vec::new(),
            tweak: None,
        },
    ];

    MockState {
        tweaks,
        choices,
        history,
        scan_findings,
        apps,
        games,
        checklist,
        changing: false,
        run_status: None,
        undo_status: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::backend::BackendErrorCode;
    use crate::api::dto::RevertBatchExtent;

    #[test]
    fn noop_backend_returns_internal_error() {
        let noop = NoopBackend::new();
        let err = noop.system_get_info().unwrap_err();
        assert_eq!(err.code, BackendErrorCode::Internal);
        assert!(noop.shutdown(Duration::from_millis(10)).is_ok());
    }

    #[test]
    fn all_22_methods_and_4_events_work() {
        let mock = MockBackend::new(MockConfig {
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });
        let events_rx = mock.subscribe_events();

        // 1. system_get_info
        let info = mock.system_get_info().unwrap();
        assert!(info.elevated);
        assert_eq!(info.os.caption, "Windows 11 Pro");

        // 2. system_restart
        mock.system_restart().unwrap();

        // 3. tweaks_list
        let list = mock.tweaks_list(ProfileId::Debloat).unwrap();
        assert!(!list.is_empty());

        // 4. tweaks_get
        let details = mock.tweaks_get("ads.start-recommended").unwrap();
        assert_eq!(details.id, "ads.start-recommended");
        assert!(!details.changes.is_empty());

        // 5. tweaks_select
        let sel = mock.tweaks_select("input.mouse-acceleration-off").unwrap();
        assert!(sel.also_left_out.is_empty());

        // 6. plan_preview
        let preview = mock
            .plan_preview(&["ads.start-recommended".to_owned()])
            .unwrap();
        assert_eq!(preview.items.len(), 1);

        // 7. plan_apply + events
        let started = mock
            .plan_apply(PlanApplyParams {
                tweak_ids: vec!["ads.start-recommended".to_owned()],
                skip_restore_point: None,
                items: None,
            })
            .unwrap();
        let mut saw_rp = false;
        let mut saw_progress = false;
        let mut saw_finished = false;
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            match ev {
                BridgeEvent::ApplyRestorePoint(rp) if rp.batch_id == started.batch_id => {
                    saw_rp = true;
                }
                BridgeEvent::ApplyProgress(p) if p.batch_id == started.batch_id => {
                    saw_progress = true;
                }
                BridgeEvent::ApplyFinished(fin) => {
                    assert_eq!(fin.batch_id, started.batch_id);
                    assert!(fin.journaled);
                    saw_finished = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_rp && saw_progress && saw_finished);

        // 8-10. setup_preview / setup_answer / setup_apply
        let sp = mock.setup_preview().unwrap();
        assert!(!sp.choices.is_empty());
        let ans = mock
            .setup_answer(SetupAnswerParams {
                remove: Vec::new(),
                keep: vec!["apps.snipping-tool".to_owned()],
            })
            .unwrap();
        assert!(ans.also_back.is_empty());
        let sa = mock
            .setup_apply(SetupApplyParams {
                skip_restore_point: Some(true),
                new_users: None,
                items: None,
            })
            .unwrap();
        assert!(!sa.batch_id.is_empty());
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            if matches!(ev, BridgeEvent::ApplyFinished(_)) {
                break;
            }
        }

        // 11-13. history_list / history_revert / history_revert_all + undo.finished
        let hist = mock.history_list().unwrap();
        let first = &hist[0];
        let rev = mock
            .history_revert(RevertParams {
                batch_id: first.id.clone(),
                last_entry: first.last_entry.unwrap(),
                tweak_ids: None,
            })
            .unwrap();
        assert!(rev.restored >= 1);
        let undo_ev = events_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(undo_ev, BridgeEvent::UndoFinished(_)));

        let hist_after = mock.history_list().unwrap();
        let active_extents: Vec<RevertBatchExtent> = hist_after
            .iter()
            .filter(|b| b.in_effect > 0)
            .map(|b| RevertBatchExtent {
                batch_id: b.id.clone(),
                last_entry: b.last_entry,
            })
            .collect();
        let rev_all = mock
            .history_revert_all(RevertAllParams {
                batches: active_extents,
            })
            .unwrap();
        assert!(rev_all.restored >= 2);
        assert!(matches!(
            events_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            BridgeEvent::UndoFinished(_)
        ));

        // 14-15. scan_run / scan_fix
        let scan = mock.scan_run().unwrap();
        assert!(!scan.findings.is_empty());
        let fix = mock
            .scan_fix(ScanFixParams {
                finding_ids: vec!["network-throttling".to_owned()],
                skip_restore_point: Some(true),
                items: None,
            })
            .unwrap();
        assert!(!fix.batch_id.is_empty());
        let mut saw_scan_prefix = false;
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            match ev {
                BridgeEvent::ApplyProgress(p) if p.tweak_id == "scan.network-throttling" => {
                    saw_scan_prefix = true;
                }
                BridgeEvent::ApplyFinished(_) => break,
                _ => {}
            }
        }
        assert!(saw_scan_prefix);

        // 16. changes_status
        let cs = mock.changes_status().unwrap();
        assert!(cs.run.is_some());

        // 17-18. apps_list / apps_set_selected
        let apps = mock.apps_list().unwrap();
        assert_eq!(apps.len(), 2);
        mock.apps_set_selected("apps.clipchamp", false).unwrap();

        // 19-20. games_list / games_set_action
        let games = mock.games_list().unwrap();
        assert_eq!(games.len(), 1);
        mock.games_set_action("VALORANT-Win64-Shipping.exe", "pause-indexing", true)
            .unwrap();

        // 21-22. checklist_list / checklist_set_done
        let cl = mock.checklist_list().unwrap();
        assert!(cl.can_mark);
        mock.checklist_set_done("valorant.raw-input-buffer", true)
            .unwrap();

        mock.shutdown(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn simulates_unelevated_restore_point_failure_and_parity_checks() {
        let unelev = MockBackend::new(MockConfig::unelevated());
        let err = unelev
            .plan_apply(PlanApplyParams {
                tweak_ids: vec!["ads.start-recommended".to_owned()],
                skip_restore_point: None,
                items: None,
            })
            .unwrap_err();
        assert_eq!(err.code, BackendErrorCode::NeedsAdmin);

        let rp_fail = MockBackend::new(MockConfig {
            simulate_restore_point_failure: true,
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });
        let rx = rp_fail.subscribe_events();
        let _ = rp_fail
            .plan_apply(PlanApplyParams {
                tweak_ids: vec!["ads.start-recommended".to_owned()],
                skip_restore_point: None,
                items: None,
            })
            .unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            BridgeEvent::ApplyRestorePoint(_)
        ));
        match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            BridgeEvent::ApplyFinished(fin) => {
                assert!(!fin.journaled);
                assert!(fin.restore_point_error.is_some());
            }
            other => panic!("expected ApplyFinished, got {other:?}"),
        }

        let mock = MockBackend::new(MockConfig {
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });
        let stale = mock
            .history_revert(RevertParams {
                batch_id: "20261027-014100-7c2e".to_owned(),
                last_entry: 99,
                tweak_ids: None,
            })
            .unwrap_err();
        assert_eq!(stale.code, BackendErrorCode::HistoryChanged);

        let dup = mock
            .history_revert_all(RevertAllParams {
                batches: vec![
                    RevertBatchExtent {
                        batch_id: "20261027-014100-7c2e".to_owned(),
                        last_entry: Some(1),
                    },
                    RevertBatchExtent {
                        batch_id: "20261027-014100-7c2e".to_owned(),
                        last_entry: Some(1),
                    },
                ],
            })
            .unwrap_err();
        assert_eq!(dup.code, BackendErrorCode::InvalidParams);

        let guarded = mock
            .apps_set_selected("apps.package.Microsoft.MicrosoftEdge.Stable", true)
            .unwrap_err();
        assert_eq!(guarded.code, BackendErrorCode::InvalidParams);
    }
}
