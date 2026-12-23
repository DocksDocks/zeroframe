//! Core tweak evaluation, journaled apply with per-tweak rollback, and dependency-ordered undo.
//! Faithful Rust port of `Zeroframe.Core/Engine/TweakEngine.cs`.

use crate::catalog::TweakCatalog;
use crate::catalog::app_packages::AppPackages;
use crate::catalog::driver_updates::DriverUpdates;
use crate::catalog::facts::Facts;
use crate::catalog::guardrails::Guardrails;
use crate::catalog::selection::SelectionEdit;
use crate::engine::active_undo_history::ActiveUndoHistory;
use crate::engine::change_event::{
    ChangeDiagnostic, ChangeEvent, ChangeEventKind, ChangeLog, ChangeMessage, ChangeOutcome,
    ChangeRunKind,
};
use crate::engine::explorer_restart;
use crate::engine::handler::{
    HandlerError, HandlerSet, JournalRestoreCheckpoint, OpEval, RegistryWrites, RestoreOutcome,
    op_reports_registry_writes,
};
use crate::engine::journal::{JournalBatch, JournalEntry, JournalStore, in_effect_tweaks};
use crate::engine::new_users;
use crate::engine::other_account::{self, OtherAccount};
use crate::engine::reg_file;
use crate::engine::registry_backup::{self, ChangeWrites};
use crate::model::{
    BatchKind, Clock, EntryStatus, Guid, OpStatus, Operation, RegHive, SystemClock, Tweak,
    TweakState, TweakStepStatus, UtcTime, is_valid_batch_id,
};
use crate::platform::{PlatformContext, PlatformError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

/// Evaluation report for one operation of a tweak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpReport {
    pub index: i32,
    pub operation: Operation,
    pub description: String,
    pub evaluation: OpEval,
    /// A change for accounts created later (`new_users::replay`), listed after the tweak's own.
    #[serde(default)]
    pub for_new_accounts: bool,
}

/// Live evaluation report for one tweak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakReport {
    pub tweak: Tweak,
    pub state: TweakState,
    pub ops: Vec<OpReport>,
    pub reason: Option<String>,
    /// Why changes for accounts created later couldn't be read/made; `None` when OK or not requested.
    pub new_accounts_problem: Option<String>,
}

impl TweakReport {
    pub fn pending(&self) -> impl Iterator<Item = &OpReport> {
        self.ops
            .iter()
            .filter(|o| o.evaluation.status == OpStatus::Pending)
    }

    pub const fn has_work(&self) -> bool {
        matches!(self.state, TweakState::NotApplied | TweakState::Partial)
    }

    /// Applying it takes a restart of Windows: changes the signed-in account or PC, not only
    /// the Default user's profile.
    pub fn needs_restart(&self) -> bool {
        self.has_work() && self.tweak.requires_reboot && self.pending().any(|o| !o.for_new_accounts)
    }

    /// Why the state is `Unknown` or `NotApplicable`; `None` for other states.
    pub fn state_reason(&self) -> Option<&str> {
        if let Some(reason) = self.reason.as_deref() {
            return Some(reason);
        }
        match self.state {
            TweakState::Unknown => self
                .ops
                .iter()
                .find(|o| o.evaluation.status == OpStatus::Unknown)
                .and_then(|o| o.evaluation.note.as_deref()),
            TweakState::NotApplicable => self
                .ops
                .iter()
                .find(|o| o.evaluation.status == OpStatus::NotApplicable)
                .and_then(|o| o.evaluation.note.as_deref()),
            _ => None,
        }
    }
}

/// Progress callback payload emitted during [`TweakEngine::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyStep {
    RestorePoint {
        batch_id: String,
    },
    Tweak {
        batch_id: String,
        index: usize,
        total: usize,
        tweak_id: String,
        status: TweakStepStatus,
        message: Option<String>,
        changed: usize,
        reboot_needed: bool,
        state: Option<TweakState>,
    },
}

/// Options controlling [`TweakEngine::apply`].
#[derive(Clone)]
pub struct ApplyOptions {
    pub create_restore_point: bool,
    pub require_restore_point: bool,
    pub batch_id: Option<String>,
    pub selection: Option<SelectionEdit>,
    pub progress: Option<Arc<dyn Fn(ApplyStep) + Send + Sync>>,
    pub new_users: bool,
    pub allow_installs: bool,
    pub kind: BatchKind,
    pub session_id: Option<String>,
    pub user_sid: Option<String>,
    pub run_kind: ChangeRunKind,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            create_restore_point: true,
            require_restore_point: true,
            batch_id: None,
            selection: None,
            progress: None,
            new_users: false,
            allow_installs: false,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            run_kind: ChangeRunKind::Apply,
        }
    }
}

/// Options controlling [`TweakEngine::revert`].
#[derive(Debug, Clone)]
pub struct RevertOptions {
    pub tweak_ids: Option<BTreeSet<String>>,
    pub session_undo: bool,
    pub skip_changed: bool,
    pub deadline: Option<UtcTime>,
    pub run_kind: ChangeRunKind,
    pub run_id: Option<String>,
}

impl Default for RevertOptions {
    fn default() -> Self {
        Self {
            tweak_ids: None,
            session_undo: false,
            skip_changed: false,
            deadline: None,
            run_kind: ChangeRunKind::Revert,
            run_id: None,
        }
    }
}

/// Per-tweak outcome within [`ApplyResult`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakApplyResult {
    pub tweak_id: String,
    pub changed: usize,
    pub error: Option<String>,
    pub kept: Vec<String>,
    pub warning: Option<String>,
    pub reboot_needed: bool,
    pub skipped: Option<String>,
}

/// Overall outcome of [`TweakEngine::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub batch_id: Option<String>,
    pub tweaks: Vec<TweakApplyResult>,
    pub restore_point_error: Option<String>,
    pub reboot_needed: bool,
    pub restart_explorer: bool,
    pub recheck: Vec<String>,
}

impl ApplyResult {
    pub const fn aborted(&self) -> bool {
        self.batch_id.is_none() && self.restore_point_error.is_some()
    }
}

/// A change undo left for another account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherAccountChange {
    pub tweak_id: String,
    pub description: String,
    pub why: String,
}

impl OtherAccountChange {
    pub fn text(&self) -> String {
        format!("{}: {}", self.description, self.why)
    }
}

/// Overall outcome of [`TweakEngine::revert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertResult {
    pub restored: usize,
    pub errors: Vec<String>,
    pub restart_explorer: bool,
    pub kept: Vec<String>,
    pub reboot_needed: bool,
    pub not_reached: usize,
    pub other_accounts: Vec<OtherAccountChange>,
    pub blocked_by_newer_batches: Vec<String>,
    pub succeeded_dependents: Vec<String>,
    pub failed_dependents: Vec<String>,
}

/// Note attached to a Zeroframe power plan not matched by any active journal entry.
pub const MADE_ELSEWHERE: &str = "Made outside Zeroframe's history, so undo leaves it.";

pub const SESSION_HOLDS: &str = "Close the game first: a game session is using this.";

pub const CHANGED_SINCE: &str = "Changed during the session; left as it is.";

const INSTALLS_NEED_CONFIRMING: &str =
    "Installs run only when you apply from Zeroframe's app or the CLI and confirm them.";
const SESSION_UNDONE_BY_SERVICE: &str =
    "A game session's changes are undone by Zeroframe's service when the game closes.";
const PROBE_UNDONE_BY_ITSELF: &str =
    "The Windows Update pause test undoes its own change when it ends.";

#[derive(Debug, Default)]
struct PowerPlanJournalTokens {
    tokens: BTreeSet<(Guid, Option<String>)>,
    unreadable_schemes: BTreeSet<Guid>,
}

/// Pure-Rust tweak evaluation, apply, rollback, and revert engine.
pub struct TweakEngine {
    platform: PlatformContext,
    journal: Arc<dyn JournalStore>,
    handlers: Arc<HandlerSet>,
    clock: Arc<dyn Clock>,
    catalog: Option<Arc<TweakCatalog>>,
    embedded_catalog: OnceLock<Arc<TweakCatalog>>,
    change_log: Option<Arc<dyn ChangeLog>>,
    other_account: Option<OtherAccount>,
    profile_sid: Option<String>,
    machine_name: String,
    user_name: String,
    current_user_sid: Option<String>,
}

impl TweakEngine {
    pub const MADE_ELSEWHERE: &'static str = MADE_ELSEWHERE;
    pub const SESSION_HOLDS: &'static str = SESSION_HOLDS;
    pub const CHANGED_SINCE: &'static str = CHANGED_SINCE;

    pub fn new(platform: PlatformContext, journal: Arc<dyn JournalStore>) -> Self {
        let other_account = platform.other_account.clone();
        let machine_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "UNKNOWN".to_string());
        let user_name = std::env::var("USERNAME").unwrap_or_else(|_| "UNKNOWN".to_string());
        Self {
            platform,
            journal,
            handlers: Arc::new(HandlerSet::create_default()),
            clock: Arc::new(SystemClock),
            catalog: None,
            embedded_catalog: OnceLock::new(),
            change_log: None,
            other_account,
            profile_sid: None,
            machine_name,
            user_name,
            current_user_sid: None,
        }
    }

    pub fn with_handlers(mut self, handlers: Arc<HandlerSet>) -> Self {
        self.handlers = handlers;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_catalog(mut self, catalog: Arc<TweakCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub fn with_change_log(mut self, change_log: Arc<dyn ChangeLog>) -> Self {
        self.change_log = Some(change_log);
        self
    }

    pub fn with_other_account(mut self, other_account: Option<OtherAccount>) -> Self {
        self.other_account = other_account;
        self
    }

    pub fn with_profile_sid(mut self, profile_sid: Option<String>) -> Self {
        self.profile_sid = profile_sid;
        self
    }

    pub fn with_identity(
        mut self,
        machine_name: impl Into<String>,
        user_name: impl Into<String>,
        current_user_sid: Option<String>,
    ) -> Self {
        self.machine_name = machine_name.into();
        self.user_name = user_name.into();
        self.current_user_sid = current_user_sid;
        self
    }

    pub fn journal(&self) -> &Arc<dyn JournalStore> {
        &self.journal
    }

    pub fn platform(&self) -> &PlatformContext {
        &self.platform
    }

    pub fn handlers(&self) -> &Arc<HandlerSet> {
        &self.handlers
    }

    pub fn other_account(&self) -> Option<&OtherAccount> {
        self.other_account.as_ref()
    }

    pub fn profile_sid(&self) -> Option<&str> {
        self.profile_sid.as_deref()
    }

    fn catalog(&self) -> &TweakCatalog {
        if let Some(c) = &self.catalog {
            return c.as_ref();
        }
        self.embedded_catalog
            .get_or_init(|| {
                Arc::new(
                    TweakCatalog::load_embedded().unwrap_or_else(|_| TweakCatalog::new(Vec::new())),
                )
            })
            .as_ref()
    }

    /// Folder of the batch's `.reg` backup while in effect; `None` when absent.
    pub fn backup_folder(&self, batch_id: &str) -> Option<String> {
        self.platform
            .backups
            .find(batch_id, registry_backup::FILE_NAME)
            .ok()
            .flatten()
    }

    pub fn describe(&self, op: &Operation) -> String {
        match self.handlers.for_op(op) {
            Ok(h) => h.describe(op),
            Err(err) => err,
        }
    }

    /// Whether a run as `other_account` (`None`: as the signed-in user) makes `tweak`'s changes
    /// on a PC with `facts`.
    pub fn makes(
        tweak: &Tweak,
        facts: &BTreeSet<String>,
        other_account: Option<&OtherAccount>,
    ) -> bool {
        Facts::holds(&tweak.applies_when, facts)
            && !(other_account.is_some() && other_account::leaves_out_tweak(tweak))
    }

    /// Evaluates one tweak (with optional `new_users` Default-user copies).
    pub fn evaluate(&self, tweak: &Tweak, new_users_flag: bool) -> TweakReport {
        self.evaluate_core(tweak, new_users_flag, true, None)
    }

    /// Evaluates a slice of tweaks while holding the Default user hive once and loading active
    /// power-plan journal tokens at most once across the batch.
    pub fn evaluate_all(&self, tweaks: &[Tweak], new_users_flag: bool) -> Vec<TweakReport> {
        let _hold = self.platform.registry.hold(RegHive::DefaultUser).ok();
        let mut cached_power_plans: Option<Option<PowerPlanJournalTokens>> = None;
        let mut reports = Vec::with_capacity(tweaks.len());
        for tweak in tweaks {
            reports.push(self.evaluate_core(
                tweak,
                new_users_flag,
                false,
                Some(&mut cached_power_plans),
            ));
        }
        reports
    }

    fn evaluate_core(
        &self,
        tweak: &Tweak,
        new_users_flag: bool,
        hold_default_user: bool,
        mut cached_power_plans: Option<&mut Option<Option<PowerPlanJournalTokens>>>,
    ) -> TweakReport {
        if !Facts::holds(&tweak.applies_when, &self.platform.facts) {
            return TweakReport {
                tweak: tweak.clone(),
                state: TweakState::NotApplicable,
                ops: Vec::new(),
                reason: Some("Doesn't apply to this PC".to_string()),
                new_accounts_problem: None,
            };
        }
        if let Some(package) = AppPackages::package(&tweak.id)
            && let Some(locked) = self.locked(package)
        {
            return TweakReport {
                tweak: tweak.clone(),
                state: TweakState::NotApplicable,
                ops: Vec::new(),
                reason: Some(locked),
                new_accounts_problem: None,
            };
        }

        let _hold = if hold_default_user {
            self.platform.registry.hold(RegHive::DefaultUser).ok()
        } else {
            None
        };

        let mut ops: Vec<OpReport> = tweak
            .operations
            .iter()
            .enumerate()
            .map(|(i, op)| self.report(i as i32, op, false))
            .collect();

        for op_report in &mut ops {
            if let Operation::PowerPlan { scheme, .. } = &op_report.operation
                && op_report.evaluation.status == OpStatus::Satisfied
                && !self.in_journal(*scheme, cached_power_plans.as_deref_mut())
            {
                op_report.evaluation.note = Some(MADE_ELSEWHERE.to_string());
            }
        }

        let mut problem: Option<String> = None;
        if new_users_flag {
            match new_users::replay(tweak, self.platform.registry.as_ref()) {
                Ok(replayed) => {
                    let base = ops.len() as i32;
                    let copies: Vec<OpReport> = replayed
                        .iter()
                        .enumerate()
                        .map(|(i, op)| self.report(base + i as i32, op, true))
                        .collect();
                    if let Some(unread) = copies
                        .iter()
                        .find(|c| c.evaluation.status == OpStatus::Unknown)
                    {
                        problem = Some(unread.evaluation.note.clone().unwrap_or_else(|| {
                            "Can't read the Default user's profile".to_string()
                        }));
                    } else {
                        ops.extend(copies);
                    }
                }
                Err(err) => {
                    problem = Some(self.why_unread(&err));
                }
            }
        }

        let state = Self::derive(&ops);
        TweakReport {
            tweak: tweak.clone(),
            state,
            ops,
            reason: None,
            new_accounts_problem: problem,
        }
    }

    fn report(&self, index: i32, op: &Operation, for_new_accounts: bool) -> OpReport {
        OpReport {
            index,
            operation: op.clone(),
            description: self.describe(op),
            evaluation: self.safe_evaluate(op),
            for_new_accounts,
        }
    }

    fn in_journal(
        &self,
        scheme: Guid,
        cached: Option<&mut Option<Option<PowerPlanJournalTokens>>>,
    ) -> bool {
        if !self.journal.can_read() {
            return true;
        }
        let desc = match self.platform.power.read_description(scheme) {
            Ok(d) => d,
            Err(_) => return true,
        };
        let token = power_plan_token_of(desc.as_deref());

        let loaded_ref: Option<&PowerPlanJournalTokens>;
        let owned_loaded: Option<PowerPlanJournalTokens>;
        if let Some(slot) = cached {
            if slot.is_none() {
                *slot = Some(self.load_power_plan_tokens());
            }
            loaded_ref = slot.as_ref().and_then(Option::as_ref);
        } else {
            owned_loaded = self.load_power_plan_tokens();
            loaded_ref = owned_loaded.as_ref();
        }

        match loaded_ref {
            None => true,
            Some(loaded) => {
                loaded.unreadable_schemes.contains(&scheme)
                    || loaded.tokens.contains(&(scheme, token))
            }
        }
    }

    fn load_power_plan_tokens(&self) -> Option<PowerPlanJournalTokens> {
        if !self.journal.can_read() {
            return None;
        }
        let (applied, _) = in_effect_tweaks(self.journal.as_ref());
        let mut tokens = BTreeSet::new();
        let mut unreadable_schemes = BTreeSet::new();
        for tweak in applied {
            for entry in tweak.entries {
                if let Operation::PowerPlan { scheme, .. } = entry.operation {
                    match entry.snapshot.as_deref() {
                        None => {
                            tokens.insert((scheme, None));
                        }
                        Some(raw) => match serde_json::from_str::<serde_json::Value>(raw) {
                            Ok(val) => {
                                let tok =
                                    val.get("token").and_then(|v| v.as_str()).map(str::to_owned);
                                tokens.insert((scheme, tok));
                            }
                            Err(_) => {
                                unreadable_schemes.insert(scheme);
                            }
                        },
                    }
                }
            }
        }
        Some(PowerPlanJournalTokens {
            tokens,
            unreadable_schemes,
        })
    }

    fn locked(&self, package: &str) -> Option<String> {
        let installed = self.platform.appx.get_installed(package).ok()?;
        installed
            .iter()
            .find_map(AppPackages::lock)
            .map(str::to_owned)
    }

    fn safe_evaluate(&self, op: &Operation) -> OpEval {
        if let Some(reason) = Guardrails::check(op) {
            return OpEval::not_applicable(format!("Blocked: {reason}"));
        }
        match self.handlers.for_op(op) {
            Ok(handler) => handler.evaluate(op, &self.platform),
            Err(err) => OpEval::unknown(err),
        }
    }

    fn why_unread(&self, err: &PlatformError) -> String {
        match err {
            PlatformError::PermissionDenied(msg) => {
                if self.platform.is_elevated && !msg.is_empty() {
                    msg.clone()
                } else {
                    "Needs admin to read".to_string()
                }
            }
            other => other.to_string(),
        }
    }

    /// Derives overall [`TweakState`] from individual operation evaluation reports.
    pub fn derive(ops: &[OpReport]) -> TweakState {
        let relevant: Vec<&OpReport> = ops
            .iter()
            .filter(|o| o.evaluation.status != OpStatus::NotApplicable)
            .collect();
        if relevant.is_empty() {
            return TweakState::NotApplicable;
        }
        if relevant
            .iter()
            .any(|o| o.evaluation.status == OpStatus::Unknown)
        {
            return TweakState::Unknown;
        }
        if relevant
            .iter()
            .all(|o| o.evaluation.status == OpStatus::Satisfied)
        {
            return TweakState::Applied;
        }
        if relevant
            .iter()
            .all(|o| o.evaluation.status == OpStatus::Pending)
        {
            TweakState::NotApplied
        } else {
            TweakState::Partial
        }
    }

    /// Applies every pending operation of `tweaks` as one journaled batch.
    /// A tweak that fails partway is rolled back on its own; the others still apply.
    pub fn apply<'f>(
        &self,
        tweaks: &[Tweak],
        options: &ApplyOptions,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) -> Result<ApplyResult, String> {
        let batch_id = options
            .batch_id
            .clone()
            .unwrap_or_else(|| Self::new_batch_id(self.clock.as_ref()));
        if !is_valid_batch_id(&batch_id) {
            return Err(format!("\"{batch_id}\" isn't a batch id."));
        }
        if (options.kind == BatchKind::Session) != options.session_id.is_some() {
            return Err(if options.kind == BatchKind::Session {
                "A game session's batch needs its session id.".to_string()
            } else {
                "Only a game session's batch has a session id.".to_string()
            });
        }

        let mut any_tweak_failed = false;
        let mut change_log_unavailable = false;

        let _hold = self.platform.registry.hold(RegHive::DefaultUser).ok();

        let mut reports = self.evaluate_all(tweaks, options.new_users);
        let report_step = |index: usize,
                           reports: &[TweakReport],
                           status: TweakStepStatus,
                           message: Option<String>,
                           changed: usize,
                           reboot_needed: bool| {
            if let Some(cb) = &options.progress {
                cb(ApplyStep::Tweak {
                    batch_id: batch_id.clone(),
                    index,
                    total: reports.len(),
                    tweak_id: reports[index].tweak.id.clone(),
                    status,
                    message,
                    changed,
                    reboot_needed,
                    state: if status == TweakStepStatus::Skipped {
                        Some(reports[index].state)
                    } else {
                        None
                    },
                });
            }
        };

        let claims = if options.kind == BatchKind::Tweaks {
            self.journal.session_claims()?
        } else {
            BTreeSet::new()
        };

        let left_alone = |report: &TweakReport| -> Option<String> {
            if held(report, &claims) {
                return Some(SESSION_HOLDS.to_string());
            }
            if let Some(other) = &self.other_account
                && other_account::leaves_out_report(report)
            {
                return Some(if report.ops.iter().any(|o| o.for_new_accounts) {
                    other.with_new_accounts()
                } else {
                    other.message()
                });
            }
            None
        };

        let todo: Vec<&TweakReport> = reports
            .iter()
            .filter(|r| r.has_work() && left_alone(r).is_none())
            .collect();

        if todo.is_empty() {
            let mut held_results = Vec::new();
            for i in 0..reports.len() {
                let alone = left_alone(&reports[i]);
                if let Some(ref reason) = alone {
                    held_results.push(TweakApplyResult {
                        tweak_id: reports[i].tweak.id.clone(),
                        changed: 0,
                        error: None,
                        kept: Vec::new(),
                        warning: None,
                        reboot_needed: false,
                        skipped: Some(reason.clone()),
                    });
                }
                let msg = alone.unwrap_or_else(|| skip_reason(&reports[i]));
                report_step(i, &reports, TweakStepStatus::Skipped, Some(msg), 0, false);
            }
            return Ok(ApplyResult {
                batch_id: None,
                tweaks: held_results,
                restore_point_error: None,
                reboot_needed: false,
                restart_explorer: false,
                recheck: Vec::new(),
            });
        }

        let apply_started = self.change_timestamp(change_log_unavailable);
        let mut batch = JournalBatch {
            id: batch_id.clone(),
            created_at: self.clock.now_utc(),
            machine: self.machine_name.clone(),
            user_name: self.user_name.clone(),
            restore_point: None,
            selection: options.selection.clone(),
            kind: options.kind,
            session_id: options.session_id.clone(),
            user_sid: options
                .user_sid
                .clone()
                .or_else(|| self.profile_sid.clone())
                .or_else(|| self.current_user_sid.clone()),
            undo_order: 0,
            entries: Vec::new(),
        };

        let mut restore_point_error: Option<String> = None;
        let restore_point_started = self.change_timestamp(change_log_unavailable);
        if options.create_restore_point {
            if let Some(f) = log.as_deref_mut() {
                f("Creating a restore point...");
            }
            if let Some(cb) = &options.progress {
                cb(ApplyStep::RestorePoint {
                    batch_id: batch_id.clone(),
                });
            }
            match self
                .platform
                .restore_points
                .create(&format!("Zeroframe {}", batch.id))
            {
                Ok(()) => {
                    batch.restore_point = Some(format!("Zeroframe {}", batch.id));
                    self.write_change(
                        &mut change_log_unavailable,
                        &batch_id,
                        options.kind,
                        options.run_kind,
                        options.session_id.as_deref(),
                        ChangeEventKind::RestorePoint,
                        ChangeOutcome::Succeeded,
                        ChangeMessage::RestorePointCreated,
                        restore_point_started,
                        None,
                        None,
                    );
                }
                Err(err) => {
                    restore_point_error = Some(err.to_string());
                    self.write_change(
                        &mut change_log_unavailable,
                        &batch_id,
                        options.kind,
                        options.run_kind,
                        options.session_id.as_deref(),
                        ChangeEventKind::RestorePoint,
                        ChangeOutcome::Failed,
                        ChangeMessage::RestorePointFailed,
                        restore_point_started,
                        None,
                        None,
                    );
                    if options.require_restore_point {
                        self.write_change(
                            &mut change_log_unavailable,
                            &batch_id,
                            options.kind,
                            options.run_kind,
                            options.session_id.as_deref(),
                            ChangeEventKind::Apply,
                            ChangeOutcome::Aborted,
                            ChangeMessage::ApplyAborted,
                            apply_started,
                            None,
                            None,
                        );
                        return Ok(ApplyResult {
                            batch_id: None,
                            tweaks: Vec::new(),
                            restore_point_error,
                            reboot_needed: false,
                            restart_explorer: false,
                            recheck: Vec::new(),
                        });
                    }
                }
            }
        } else {
            self.write_change(
                &mut change_log_unavailable,
                &batch_id,
                options.kind,
                options.run_kind,
                options.session_id.as_deref(),
                ChangeEventKind::RestorePoint,
                ChangeOutcome::Skipped,
                ChangeMessage::RestorePointSkipped,
                restore_point_started,
                None,
                None,
            );
        }

        if let Err(err) = self.journal.create_batch(&batch) {
            self.write_change(
                &mut change_log_unavailable,
                &batch_id,
                options.kind,
                options.run_kind,
                options.session_id.as_deref(),
                ChangeEventKind::EngineException,
                ChangeOutcome::Failed,
                ChangeMessage::StateMayBePartial,
                apply_started,
                None,
                None,
            );
            return Err(err);
        }

        let backup = if options.kind == BatchKind::Tweaks && self.platform.is_elevated {
            Some(registry_backup::read(todo.iter().copied(), &self.platform))
        } else {
            None
        };

        // Maps `entry.seq` -> tracked RegistryWrites for that entry.
        let mut writes_by_seq: BTreeMap<i32, RegistryWrites> = BTreeMap::new();
        let mut results: Vec<TweakApplyResult> = Vec::new();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        let mut driver_changed = false;
        let mut recheck: Vec<String> = Vec::new();
        let mut checked_again: BTreeSet<String> = BTreeSet::new();

        for i in 0..reports.len() {
            let tweak_started = self.change_timestamp(change_log_unavailable);
            if driver_changed {
                let re_eval = self.evaluate(&reports[i].tweak, options.new_users);
                checked_again.insert(re_eval.tweak.id.clone());
                reports[i] = re_eval;
            }
            let report = reports[i].clone();

            if let Some(alone) = left_alone(&report) {
                failed.insert(report.tweak.id.clone());
                results.push(TweakApplyResult {
                    tweak_id: report.tweak.id.clone(),
                    changed: 0,
                    error: None,
                    kept: Vec::new(),
                    warning: None,
                    reboot_needed: false,
                    skipped: Some(alone.clone()),
                });
                self.write_change(
                    &mut change_log_unavailable,
                    &batch_id,
                    options.kind,
                    options.run_kind,
                    options.session_id.as_deref(),
                    ChangeEventKind::Tweak,
                    ChangeOutcome::Skipped,
                    ChangeMessage::TweakSkipped,
                    tweak_started,
                    Some(&report.tweak.id),
                    None,
                );
                report_step(i, &reports, TweakStepStatus::Skipped, Some(alone), 0, false);
                continue;
            }

            if !report.has_work() {
                self.write_change(
                    &mut change_log_unavailable,
                    &batch_id,
                    options.kind,
                    options.run_kind,
                    options.session_id.as_deref(),
                    ChangeEventKind::Tweak,
                    ChangeOutcome::Skipped,
                    ChangeMessage::TweakSkipped,
                    tweak_started,
                    Some(&report.tweak.id),
                    None,
                );
                report_step(
                    i,
                    &reports,
                    TweakStepStatus::Skipped,
                    Some(skip_reason(&report)),
                    0,
                    false,
                );
                continue;
            }

            if let Some(dependency) = report
                .tweak
                .depends_on
                .iter()
                .find(|d| failed.contains(d.as_str()))
            {
                let why = if results
                    .iter()
                    .any(|r| r.tweak_id == *dependency && r.skipped.is_some())
                {
                    "was skipped"
                } else {
                    "failed"
                };
                let msg = format!("Skipped because {dependency} {why}.");
                failed.insert(report.tweak.id.clone());
                any_tweak_failed = true;
                results.push(TweakApplyResult {
                    tweak_id: report.tweak.id.clone(),
                    changed: 0,
                    error: Some(msg.clone()),
                    kept: Vec::new(),
                    warning: None,
                    reboot_needed: false,
                    skipped: None,
                });
                self.write_change(
                    &mut change_log_unavailable,
                    &batch_id,
                    options.kind,
                    options.run_kind,
                    options.session_id.as_deref(),
                    ChangeEventKind::Tweak,
                    ChangeOutcome::Skipped,
                    ChangeMessage::TweakSkipped,
                    tweak_started,
                    Some(&report.tweak.id),
                    None,
                );
                report_step(i, &reports, TweakStepStatus::Skipped, Some(msg), 0, false);
                continue;
            }

            if let Some(f) = log.as_deref_mut() {
                f(&format!("{}: {}", report.tweak.id, report.tweak.title));
            }
            report_step(i, &reports, TweakStepStatus::Running, None, 0, false);

            let journaled_before = batch.entries.len();
            let result = match self.apply_tweak(
                &report,
                &mut batch,
                options,
                &mut writes_by_seq,
                log.as_deref_mut(),
            ) {
                Ok(r) => r,
                Err(err) => {
                    self.write_change(
                        &mut change_log_unavailable,
                        &batch_id,
                        options.kind,
                        options.run_kind,
                        options.session_id.as_deref(),
                        ChangeEventKind::EngineException,
                        ChangeOutcome::Failed,
                        ChangeMessage::StateMayBePartial,
                        apply_started,
                        Some(&report.tweak.id),
                        None,
                    );
                    return Err(err);
                }
            };

            if result.skipped.is_none()
                && batch.entries.len() > journaled_before
                && report
                    .tweak
                    .operations
                    .iter()
                    .any(Operation::is_install_operation)
            {
                driver_changed = true;
                for op in &report.tweak.operations {
                    if let Operation::DriverUpdate { driver, .. } = op
                        && let Some(allowed) = DriverUpdates::find(driver)
                    {
                        recheck.extend(allowed.recheck.iter().cloned());
                    }
                }
            }

            if let Some(ref reason) = result.skipped {
                failed.insert(report.tweak.id.clone());
                self.write_change(
                    &mut change_log_unavailable,
                    &batch_id,
                    options.kind,
                    options.run_kind,
                    options.session_id.as_deref(),
                    ChangeEventKind::Tweak,
                    ChangeOutcome::Skipped,
                    ChangeMessage::TweakSkipped,
                    tweak_started,
                    Some(&report.tweak.id),
                    None,
                );
                report_step(
                    i,
                    &reports,
                    TweakStepStatus::Skipped,
                    Some(reason.clone()),
                    0,
                    false,
                );
                results.push(result);
                continue;
            }

            if result.error.is_some() {
                failed.insert(report.tweak.id.clone());
                any_tweak_failed = true;
            }

            let outcome = if result.error.is_none() {
                ChangeOutcome::Succeeded
            } else {
                ChangeOutcome::Failed
            };
            let diag_msg = if result.error.is_some() {
                ChangeMessage::TweakFailed
            } else if result.warning.is_some() {
                ChangeMessage::TweakWarning
            } else {
                ChangeMessage::Completed
            };
            self.write_change(
                &mut change_log_unavailable,
                &batch_id,
                options.kind,
                options.run_kind,
                options.session_id.as_deref(),
                ChangeEventKind::Tweak,
                outcome,
                diag_msg,
                tweak_started,
                Some(&report.tweak.id),
                None,
            );

            let step_msg = if !result.kept.is_empty() {
                let kept_part = result
                    .kept
                    .iter()
                    .map(|k| format!("Kept: {}", sentence(k)))
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(format!(
                    "{} {kept_part}",
                    result.error.as_deref().unwrap_or("")
                ))
            } else {
                result.error.clone().or_else(|| result.warning.clone())
            };
            let step_status = if result.error.is_none() {
                TweakStepStatus::Done
            } else {
                TweakStepStatus::Failed
            };
            let step_changed = result.changed.saturating_sub(result.kept.len());
            let step_reboot = result.reboot_needed;
            results.push(result);
            report_step(
                i,
                &reports,
                step_status,
                step_msg,
                step_changed,
                step_reboot,
            );
        }

        if let Some(snapshot) = backup {
            self.write_backup(&batch, &snapshot, &writes_by_seq, log);
        }

        let reboot_needed = results.iter().any(|r| r.reboot_needed);
        let applied_ops: Vec<&Operation> = batch
            .entries
            .iter()
            .filter(|e| e.status == EntryStatus::Applied)
            .map(|e| &e.operation)
            .collect();
        let restart_explorer = explorer_restart::needed(applied_ops, reboot_needed);

        let mut distinct_recheck = Vec::new();
        let mut seen_recheck = BTreeSet::new();
        for id in recheck {
            if !checked_again.contains(&id) && seen_recheck.insert(id.clone()) {
                distinct_recheck.push(id);
            }
        }
        let recheck_needed = self.reset(&distinct_recheck);

        self.write_change(
            &mut change_log_unavailable,
            &batch_id,
            options.kind,
            options.run_kind,
            options.session_id.as_deref(),
            ChangeEventKind::Apply,
            if any_tweak_failed {
                ChangeOutcome::Partial
            } else {
                ChangeOutcome::Succeeded
            },
            if any_tweak_failed {
                ChangeMessage::ApplyPartial
            } else {
                ChangeMessage::Completed
            },
            apply_started,
            None,
            None,
        );

        Ok(ApplyResult {
            batch_id: Some(batch.id),
            tweaks: results,
            restore_point_error,
            reboot_needed,
            restart_explorer,
            recheck: recheck_needed,
        })
    }

    fn reset(&self, ids: &[String]) -> Vec<String> {
        if ids.is_empty() {
            return Vec::new();
        }
        let id_set: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        let (applied, _) = in_effect_tweaks(self.journal.as_ref());
        let undone: BTreeSet<String> = applied
            .into_iter()
            .filter(|a| {
                id_set.contains(a.tweak_id.as_str())
                    && a.entries
                        .iter()
                        .any(|e| self.safe_evaluate(&e.operation).status == OpStatus::Pending)
            })
            .map(|a| a.tweak_id)
            .collect();
        ids.iter()
            .filter(|id| undone.contains(id.as_str()))
            .cloned()
            .collect()
    }

    fn apply_tweak<'f>(
        &self,
        report: &TweakReport,
        batch: &mut JournalBatch,
        options: &ApplyOptions,
        writes_by_seq: &mut BTreeMap<i32, RegistryWrites>,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) -> Result<TweakApplyResult, String> {
        let first_entry = batch.entries.len();
        let own_ops: Vec<&OpReport> = report.ops.iter().filter(|o| !o.for_new_accounts).collect();
        let (failure, restart) = self.apply_ops(
            &report.tweak,
            &own_ops,
            batch,
            options,
            writes_by_seq,
            log.as_deref_mut(),
        )?;

        if let Some(ref err) = failure
            && err.is_skipped()
            && batch.entries.len() == first_entry
        {
            if let Some(f) = log.as_deref_mut() {
                f(&format!("  Skipped: {}", err.message()));
            }
            return Ok(TweakApplyResult {
                tweak_id: report.tweak.id.clone(),
                changed: 0,
                error: None,
                kept: Vec::new(),
                warning: None,
                reboot_needed: false,
                skipped: Some(err.message().to_string()),
            });
        }

        if let Some(err) = failure {
            let unmade = err.is_skipped()
                && batch.entries.len() == first_entry + 1
                && batch.entries[first_entry].status == EntryStatus::Pending;
            if !unmade && let Some(f) = log.as_deref_mut() {
                f(&format!("  Failed: {}. Undoing this tweak.", err.message()));
            }
            let (left, kept, rollback_restart) =
                self.roll_back(batch, first_entry, writes_by_seq)?;
            if unmade && left == 0 {
                if let Some(f) = log.as_deref_mut() {
                    f(&format!("  Skipped: {}", err.message()));
                }
                return Ok(TweakApplyResult {
                    tweak_id: report.tweak.id.clone(),
                    changed: 0,
                    error: None,
                    kept: Vec::new(),
                    warning: None,
                    reboot_needed: rollback_restart,
                    skipped: Some(err.message().to_string()),
                });
            }
            return Ok(TweakApplyResult {
                tweak_id: report.tweak.id.clone(),
                changed: left,
                error: Some(err.message().to_string()),
                kept,
                warning: None,
                reboot_needed: rollback_restart,
                skipped: None,
            });
        }

        let mut problem = report.new_accounts_problem.clone();
        let first_copy = batch.entries.len();
        let copy_ops: Vec<&OpReport> = report.ops.iter().filter(|o| o.for_new_accounts).collect();
        let (copy_failure, _) = self.apply_ops(
            &report.tweak,
            &copy_ops,
            batch,
            options,
            writes_by_seq,
            log.as_deref_mut(),
        )?;
        if let Some(copy_err) = copy_failure {
            if let Some(f) = log
                && let Some(note) = not_for_new_accounts(Some(copy_err.message()))
            {
                f(&format!("  {note} Undoing those changes."));
            }
            self.roll_back(batch, first_copy, writes_by_seq)?;
            problem = Some(copy_err.message().to_string());
        }

        let changed = batch.entries[first_entry..]
            .iter()
            .filter(|e| e.needs_undo())
            .count();
        Ok(TweakApplyResult {
            tweak_id: report.tweak.id.clone(),
            changed,
            error: None,
            kept: Vec::new(),
            warning: not_for_new_accounts(problem.as_deref()),
            reboot_needed: (report.tweak.requires_reboot && first_copy > first_entry) || restart,
            skipped: None,
        })
    }

    fn apply_ops<'f>(
        &self,
        tweak: &Tweak,
        ops: &[&OpReport],
        batch: &mut JournalBatch,
        options: &ApplyOptions,
        writes_by_seq: &mut BTreeMap<i32, RegistryWrites>,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) -> Result<(Option<HandlerError>, bool), String> {
        let mut restart = false;

        for op_report in ops {
            let op = &op_report.operation;
            if let Some(reason) = Guardrails::check(op) {
                return Ok((Some(HandlerError::Failed(reason)), restart));
            }
            let handler = match self.handlers.for_op(op) {
                Ok(h) => h,
                Err(err) => return Ok((Some(HandlerError::Failed(err)), restart)),
            };
            let evaluation = handler.evaluate(op, &self.platform);
            if evaluation.status != OpStatus::Pending {
                if matches!(
                    evaluation.status,
                    OpStatus::NotApplicable | OpStatus::Unknown
                ) && handler.journals_in_session(op)
                {
                    return Ok((
                        Some(HandlerError::Failed(evaluation.note.unwrap_or_else(|| {
                            "The PC changed after the scan.".to_string()
                        }))),
                        restart,
                    ));
                }
                continue;
            }
            if (op.is_install_operation() || handler.is_install_operation())
                && !options.allow_installs
            {
                return Ok((
                    Some(HandlerError::Skipped(INSTALLS_NEED_CONFIRMING.to_string())),
                    restart,
                ));
            }

            let captured_snapshot = match handler.capture(op, &self.platform, self.clock.as_ref()) {
                Ok(snap) => snap,
                Err(err) => return Ok((Some(err), restart)),
            };

            let seq = batch.entries.len() as i32;
            let entry = JournalEntry {
                seq,
                tweak_id: tweak.id.clone(),
                op_index: op_report.index,
                description: handler.describe(op),
                operation: op.clone(),
                snapshot: Some(captured_snapshot.clone()),
                at: self.clock.now_utc(),
                status: EntryStatus::Pending,
                error: None,
            };
            let mut entry_writes = RegistryWrites::new();
            let in_session = handler.journals_in_session(op);

            if !in_session {
                self.journal.save_entry(&batch.id, &entry)?;
                batch.entries.push(entry.clone());
            }

            if let Some(f) = log.as_deref_mut() {
                f(&format!("  {}", entry.description));
            }

            let mut journaled_in_session = false;
            let mut in_session_journal_err: Option<String> = None;
            let apply_res = if in_session {
                let journal = self.journal.as_ref();
                let batch_id = batch.id.as_str();
                let entry_for_cb = entry.clone();
                let mut cb = || -> Result<(), String> {
                    match journal.save_entry(batch_id, &entry_for_cb) {
                        Ok(()) => {
                            journaled_in_session = true;
                            Ok(())
                        }
                        Err(err) => {
                            in_session_journal_err = Some(err.clone());
                            Err(err)
                        }
                    }
                };
                handler.apply(
                    op,
                    &captured_snapshot,
                    &self.platform,
                    self.clock.as_ref(),
                    Some(&mut entry_writes),
                    Some(&mut cb),
                )
            } else {
                handler.apply(
                    op,
                    &captured_snapshot,
                    &self.platform,
                    self.clock.as_ref(),
                    Some(&mut entry_writes),
                    None,
                )
            };

            if let Some(journal_err) = in_session_journal_err {
                return Err(journal_err);
            }

            match apply_res {
                Ok(made) => {
                    if in_session && !journaled_in_session {
                        // Writing session returned without journaling, so it changed nothing.
                        continue;
                    }
                    if in_session {
                        batch.entries.push(entry.clone());
                    }
                    if !op_reports_registry_writes(op) {
                        entry_writes.wrote(RegistryWrites::WHOLE);
                    }
                    writes_by_seq.insert(seq, entry_writes);
                    restart |= made.restart_needed;

                    if let Some(last) = batch.entries.last_mut() {
                        if let Some(snap) = made.snapshot {
                            last.snapshot = Some(snap);
                        }
                        last.status = EntryStatus::Applied;
                        self.journal.save_entry(&batch.id, last)?;
                    }
                }
                Err(err) => {
                    let was_journaled = !in_session || journaled_in_session;
                    if was_journaled {
                        if in_session {
                            batch.entries.push(entry);
                        }
                        writes_by_seq.insert(seq, entry_writes);
                        if let Some(last) = batch.entries.last_mut() {
                            if let Some(rec_snap) = err.recorded_snapshot() {
                                last.snapshot = Some(rec_snap.to_owned());
                            }
                            last.error = Some(err.message().to_string());
                            self.journal.save_entry(&batch.id, last)?;
                        }
                    }
                    return Ok((Some(err), restart));
                }
            }
        }

        Ok((None, restart))
    }

    fn roll_back(
        &self,
        batch: &mut JournalBatch,
        first: usize,
        writes_by_seq: &mut BTreeMap<i32, RegistryWrites>,
    ) -> Result<(usize, Vec<String>, bool), String> {
        let mut entries: Vec<JournalEntry> = batch.entries[first..].iter().rev().cloned().collect();
        let mut errors = Vec::new();
        let mut kept = Vec::new();
        let res = self.restore_entries(
            batch,
            &mut entries,
            &mut errors,
            &mut kept,
            None,
            EntryStatus::RolledBack,
            None,
            false,
            None,
            None,
            None,
            Some(writes_by_seq),
            None,
            None,
        );
        sync_entries_into_batch(batch, &entries);
        let (_, restart, _) = res?;
        let left = entries
            .iter()
            .filter(|e| e.status == EntryStatus::RevertFailed)
            .count()
            + kept.len();
        Ok((left, kept, restart))
    }

    /// Same-batch dependents automatically included in targeted `BatchKind::Tweaks` undo.
    pub fn dependent_undo_ids(
        &self,
        batch: &JournalBatch,
        requested_ids: Option<&BTreeSet<String>>,
    ) -> Vec<String> {
        let Some(ids) = requested_ids else {
            return Vec::new();
        };
        if ids.is_empty() {
            return Vec::new();
        }
        Self::dependent_undo_ids_with_catalog(self.catalog(), batch, ids)
    }

    /// Same-batch dependents automatically included in targeted `BatchKind::Tweaks` undo,
    /// resolved from `catalog`'s reverse dependency map.
    pub fn dependent_undo_ids_with_catalog(
        catalog: &TweakCatalog,
        batch: &JournalBatch,
        tweak_ids: &BTreeSet<String>,
    ) -> Vec<String> {
        if batch.kind != BatchKind::Tweaks || tweak_ids.is_empty() {
            return Vec::new();
        }
        let dependent_ids = transitive_dependents(catalog, tweak_ids);
        if dependent_ids.is_empty() {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for entry in &batch.entries {
            if entry.needs_undo()
                && dependent_ids.contains(&entry.tweak_id)
                && seen.insert(entry.tweak_id.clone())
            {
                out.push(entry.tweak_id.clone());
            }
        }
        out
    }

    /// Orders selected targeted-undo entries so transitive dependents are restored before their
    /// prerequisites, returning the ordered list and a map `prerequisite_tweak_id -> dependent entry seqs`.
    pub fn order_dependent_undo(
        &self,
        entries: Vec<JournalEntry>,
    ) -> (Vec<JournalEntry>, Option<BTreeMap<String, Vec<i32>>>) {
        Self::order_dependent_undo_with_catalog(self.catalog(), entries)
    }

    pub fn order_dependent_undo_with_catalog(
        catalog: &TweakCatalog,
        entries: Vec<JournalEntry>,
    ) -> (Vec<JournalEntry>, Option<BTreeMap<String, Vec<i32>>>) {
        if entries.len() < 2 {
            return (entries, None);
        }
        let mut by_id: BTreeMap<String, Vec<JournalEntry>> = BTreeMap::new();
        let mut id_order: Vec<String> = Vec::new();
        for entry in &entries {
            if !by_id.contains_key(&entry.tweak_id) {
                id_order.push(entry.tweak_id.clone());
            }
            by_id
                .entry(entry.tweak_id.clone())
                .or_default()
                .push(entry.clone());
        }
        if by_id.len() < 2 {
            return (entries, None);
        }

        let mut memo: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut transitive_for = |root: &str| -> BTreeSet<String> {
            if let Some(cached) = memo.get(root) {
                return cached.clone();
            }
            let mut reached = BTreeSet::new();
            let mut pending = VecDeque::new();
            for d in catalog.dependents(root) {
                if d != root && reached.insert(d.clone()) {
                    pending.push_back(d.clone());
                }
            }
            while let Some(current) = pending.pop_front() {
                if let Some(sub) = memo.get(&current) {
                    for d in sub {
                        if d != root {
                            reached.insert(d.clone());
                        }
                    }
                    continue;
                }
                for d in catalog.dependents(&current) {
                    if d != root && reached.insert(d.clone()) {
                        pending.push_back(d.clone());
                    }
                }
            }
            memo.insert(root.to_owned(), reached.clone());
            reached
        };

        let mut dependencies: BTreeMap<String, Vec<i32>> = BTreeMap::new();
        let mut dep_tweaks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in by_id.keys() {
            let mut seqs = Vec::new();
            let mut tweaks = Vec::new();
            for dependent in transitive_for(id) {
                if let Some(changes) = by_id.get(&dependent) {
                    tweaks.push(dependent);
                    seqs.extend(changes.iter().map(|c| c.seq));
                }
            }
            if !seqs.is_empty() {
                dependencies.insert(id.clone(), seqs);
                dep_tweaks.insert(id.clone(), tweaks);
            }
        }
        if dependencies.is_empty() {
            return (entries, Some(dependencies));
        }

        let mut ordered = Vec::with_capacity(entries.len());
        let mut visited = BTreeSet::new();
        fn visit(
            id: &str,
            visited: &mut BTreeSet<String>,
            dep_tweaks: &BTreeMap<String, Vec<String>>,
            by_id: &BTreeMap<String, Vec<JournalEntry>>,
            ordered: &mut Vec<JournalEntry>,
        ) {
            if !visited.insert(id.to_owned()) {
                return;
            }
            if let Some(children) = dep_tweaks.get(id) {
                for child in children {
                    visit(child, visited, dep_tweaks, by_id, ordered);
                }
            }
            if let Some(list) = by_id.get(id) {
                ordered.extend(list.iter().cloned());
            }
        }

        for id in &id_order {
            visit(id, &mut visited, &dep_tweaks, &by_id, &mut ordered);
        }
        (ordered, Some(dependencies))
    }

    /// Why the app and CLI refuse to undo `batch` without `session_undo`; `None` for `Tweaks`.
    pub const fn revert_refusal(batch: &JournalBatch) -> Option<&'static str> {
        match batch.kind {
            BatchKind::Session => Some(SESSION_UNDONE_BY_SERVICE),
            BatchKind::Probe => Some(PROBE_UNDONE_BY_ITSELF),
            BatchKind::Tweaks => None,
        }
    }

    /// Undoes a batch's changes in reverse order, restoring same-batch dependents first for
    /// targeted `BatchKind::Tweaks` undo.
    pub fn revert<'f>(
        &self,
        batch: &mut JournalBatch,
        options: &RevertOptions,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) -> Result<RevertResult, String> {
        if !options.session_undo
            && let Some(refusal) = Self::revert_refusal(batch)
        {
            return Err(refusal.to_string());
        }

        let dependent_ids = self.dependent_undo_ids(batch, options.tweak_ids.as_ref());
        let expanded_targets: Option<BTreeSet<String>> = match &options.tweak_ids {
            Some(requested) => {
                let mut set = requested.clone();
                set.extend(dependent_ids.iter().cloned());
                Some(set)
            }
            None => None,
        };

        let mut entries: Vec<JournalEntry> = batch
            .entries
            .iter()
            .rev()
            .filter(|e| {
                e.needs_undo()
                    && expanded_targets
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&e.tweak_id))
            })
            .cloned()
            .collect();

        let mut dependent_seqs: Option<BTreeMap<String, Vec<i32>>> = None;
        if batch.kind == BatchKind::Tweaks && options.tweak_ids.is_some() {
            let (ordered, deps) = self.order_dependent_undo(entries);
            entries = ordered;
            dependent_seqs = deps;
        }

        let mut change_log_unavailable = false;
        let started = if entries.is_empty() {
            None
        } else {
            self.change_timestamp(change_log_unavailable)
        };

        let mut undone_by_seq: BTreeMap<i32, RegistryWrites> = entries
            .iter()
            .map(|e| (e.seq, RegistryWrites::new()))
            .collect();

        let reverted = {
            let _hold = self.platform.registry.hold(RegHive::DefaultUser).ok();
            let mut errors = Vec::new();
            let mut kept = Vec::new();
            let mut other_accounts = Vec::new();
            let mut blocked = BTreeSet::new();

            let newer = if batch.kind == BatchKind::Tweaks && !entries.is_empty() {
                Some(ActiveUndoHistory::read(self.journal.as_ref(), &batch.id))
            } else {
                None
            };
            let claims = if batch.kind == BatchKind::Tweaks {
                self.journal.session_claims()?
            } else {
                BTreeSet::new()
            };

            let restore_res = self.restore_entries(
                batch,
                &mut entries,
                &mut errors,
                &mut kept,
                log.as_deref_mut(),
                EntryStatus::Reverted,
                Some(&claims),
                options.skip_changed,
                options.deadline,
                Some(&mut other_accounts),
                dependent_seqs.as_ref(),
                Some(&mut undone_by_seq),
                newer.as_ref(),
                Some(&mut blocked),
            );

            sync_entries_into_batch(batch, &entries);

            let (restored, restart, not_reached) = match restore_res {
                Ok(v) => v,
                Err(err) => {
                    self.write_change(
                        &mut change_log_unavailable,
                        &batch.id,
                        batch.kind,
                        options.run_kind,
                        options.run_id.as_deref(),
                        ChangeEventKind::EngineException,
                        ChangeOutcome::Failed,
                        ChangeMessage::StateMayBePartial,
                        started,
                        None,
                        None,
                    );
                    return Err(err);
                }
            };

            let mut succeeded_dependents = Vec::new();
            let mut failed_dependents = Vec::new();
            for id in &dependent_ids {
                if entries.iter().any(|e| e.tweak_id == *id && e.needs_undo()) {
                    failed_dependents.push(id.clone());
                } else {
                    succeeded_dependents.push(id.clone());
                }
            }

            let restart_explorer = entries.iter().any(|e| {
                e.status == EntryStatus::Reverted && explorer_restart::read_at_start(&e.operation)
            });

            RevertResult {
                restored,
                errors,
                restart_explorer,
                kept,
                reboot_needed: restart,
                not_reached,
                other_accounts,
                blocked_by_newer_batches: blocked.into_iter().collect(),
                succeeded_dependents,
                failed_dependents,
            }
        };

        if batch.kind == BatchKind::Tweaks {
            self.update_backup(batch, &entries, &undone_by_seq, log);
        }

        if !entries.is_empty() {
            let partial = !reverted.errors.is_empty()
                || !reverted.other_accounts.is_empty()
                || reverted.not_reached > 0
                || !reverted.failed_dependents.is_empty();
            let kept_only = reverted.restored == 0 && !reverted.kept.is_empty();
            let outcome = if partial {
                ChangeOutcome::Partial
            } else if kept_only {
                ChangeOutcome::Kept
            } else {
                ChangeOutcome::Succeeded
            };
            let message = if partial {
                ChangeMessage::RevertPartial
            } else if reverted.kept.is_empty() {
                ChangeMessage::Completed
            } else if kept_only {
                ChangeMessage::RevertKept
            } else {
                ChangeMessage::RevertCompletedWithKeeps
            };
            self.write_change(
                &mut change_log_unavailable,
                &batch.id,
                batch.kind,
                options.run_kind,
                options.run_id.as_deref(),
                ChangeEventKind::Revert,
                outcome,
                message,
                started,
                None,
                None,
            );
        }

        Ok(reverted)
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_entries<'f>(
        &self,
        batch: &JournalBatch,
        entries: &mut [JournalEntry],
        errors: &mut Vec<String>,
        kept: &mut Vec<String>,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
        undone_as: EntryStatus,
        claims: Option<&BTreeSet<String>>,
        skip_changed: bool,
        deadline: Option<UtcTime>,
        mut other_accounts: Option<&mut Vec<OtherAccountChange>>,
        dependent_seqs: Option<&BTreeMap<String, Vec<i32>>>,
        mut writes_by_seq: Option<&mut BTreeMap<i32, RegistryWrites>>,
        newer: Option<&ActiveUndoHistory>,
        mut blocked: Option<&mut BTreeSet<String>>,
    ) -> Result<(usize, bool, usize), String> {
        let mut restored = 0usize;
        let mut restart = false;
        let made_here = other_accounts.is_none() || self.made_here(batch);

        // Track live status of every entry in `entries` by seq so dependent checks see mutations.
        let mut live_state: BTreeMap<i32, (String, EntryStatus)> = entries
            .iter()
            .map(|e| (e.seq, (e.tweak_id.clone(), e.status)))
            .collect();

        let to_undo_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.needs_undo())
            .map(|(idx, _)| idx)
            .collect();

        for (pos, &idx) in to_undo_indices.iter().enumerate() {
            if let Some(end) = deadline
                && self.clock.now_utc() >= end
            {
                let remaining = to_undo_indices.len() - pos;
                if let Some(f) = log.as_deref_mut() {
                    f(&format!("  Stopped: {remaining} change(s) left to undo"));
                }
                return Ok((restored, restart, remaining));
            }

            let entry = &mut entries[idx];

            if let Some(other_list) = other_accounts.as_deref_mut()
                && let Some(whose) = self.for_another_account(batch, entry, made_here)
            {
                if let Some(f) = log.as_deref_mut() {
                    f(&format!("  Left {}: {whose}", entry.description));
                }
                other_list.push(OtherAccountChange {
                    tweak_id: entry.tweak_id.clone(),
                    description: entry.description.clone(),
                    why: whose,
                });
                continue;
            }

            let blocked_dependency: Option<String> = if let (Some(blocked_set), Some(dep_map)) =
                (blocked.as_deref(), dependent_seqs)
                && !blocked_set.is_empty()
                && let Some(dep_seq_list) = dep_map.get(&entry.tweak_id)
            {
                dep_seq_list.iter().find_map(|seq| {
                    let (tid, status) = live_state.get(seq)?;
                    let needs = matches!(
                        status,
                        EntryStatus::Pending | EntryStatus::Applied | EntryStatus::RevertFailed
                    );
                    (needs && blocked_set.contains(tid)).then(|| tid.clone())
                })
            } else {
                None
            };

            let blocker = if let Some(dep_tid) = blocked_dependency {
                Some(format!(
                    "Undo {dep_tid} first: a newer batch still blocks its undo."
                ))
            } else {
                newer.and_then(|n| n.blocker(&entry.operation))
            };

            if let Some(blocker_msg) = blocker {
                let message = format!("{}: {blocker_msg}", entry.description);
                if let Some(f) = log.as_deref_mut() {
                    f(&format!("  Left {message}"));
                }
                errors.push(message);
                if let Some(blocked_set) = blocked.as_deref_mut() {
                    blocked_set.insert(entry.tweak_id.clone());
                }
                continue;
            }

            if let Some(f) = log.as_deref_mut() {
                f(&format!("  Undo {}", entry.description));
            }

            // Pre-restore checks (dependent still needs undo, session claim, guardrail).
            let pre_error: Option<String> = (|| {
                if let Some(dep_map) = dependent_seqs
                    && let Some(dep_seq_list) = dep_map.get(&entry.tweak_id)
                    && let Some(dep_tid) = dep_seq_list.iter().find_map(|seq| {
                        let (tid, status) = live_state.get(seq)?;
                        matches!(
                            status,
                            EntryStatus::Pending | EntryStatus::Applied | EntryStatus::RevertFailed
                        )
                        .then(|| tid.clone())
                    })
                {
                    return Some(format!(
                        "Undo {dep_tid} first: its changes still need undo."
                    ));
                }

                if let Some(claim_set) = claims
                    && !claim_set.is_empty()
                    && session_resource_keys(&entry.operation)
                        .iter()
                        .any(|k| claim_set.contains(k))
                {
                    return Some(SESSION_HOLDS.to_string());
                }

                if let Some(reason) = Guardrails::check_undo(&entry.operation) {
                    return Some(reason);
                }

                None
            })();

            if let Some(err_msg) = pre_error {
                entry.status = EntryStatus::RevertFailed;
                entry.error = Some(err_msg.clone());
                errors.push(format!("{}: {err_msg}", entry.description));
                live_state.insert(entry.seq, (entry.tweak_id.clone(), entry.status));
                self.journal.save_entry(&batch.id, entry)?;
                continue;
            }

            let handler = match self.handlers.for_op(&entry.operation) {
                Ok(h) => h,
                Err(err_msg) => {
                    entry.status = EntryStatus::RevertFailed;
                    entry.error = Some(err_msg.clone());
                    errors.push(format!("{}: {err_msg}", entry.description));
                    live_state.insert(entry.seq, (entry.tweak_id.clone(), entry.status));
                    self.journal.save_entry(&batch.id, entry)?;
                    continue;
                }
            };

            let snap_str = entry.snapshot.as_deref().unwrap_or("null");
            if skip_changed
                && entry.status == EntryStatus::Applied
                && !handler.is_still_ours(&entry.operation, snap_str, &self.platform)
            {
                if let Some(f) = log.as_deref_mut() {
                    f(&format!("  Kept {}", entry.description));
                }
                entry.status = EntryStatus::Reverted;
                entry.error = Some(CHANGED_SINCE.to_string());
                kept.push(format!("{}: {CHANGED_SINCE}", entry.description));
                live_state.insert(entry.seq, (entry.tweak_id.clone(), entry.status));
                self.journal.save_entry(&batch.id, entry)?;
                continue;
            }

            let op_clone = entry.operation.clone();
            let snap_owned = entry.snapshot.clone().unwrap_or_else(|| "null".to_string());
            let entry_seq = entry.seq;
            let entry_writes = writes_by_seq
                .as_deref_mut()
                .and_then(|map| map.get_mut(&entry_seq));
            let mut checkpoint =
                JournalRestoreCheckpoint::new(self.journal.as_ref(), &batch.id, entry);

            let restore_res: Result<RestoreOutcome, HandlerError> = handler.restore(
                &op_clone,
                &snap_owned,
                &self.platform,
                self.clock.as_ref(),
                entry_writes,
                Some(&mut checkpoint),
            );

            if let Some(checkpoint_err) = checkpoint.take_error() {
                return Err(checkpoint_err);
            }

            match restore_res {
                Ok(outcome) => {
                    if !op_reports_registry_writes(&op_clone)
                        && outcome.kept.is_none()
                        && let Some(w) = writes_by_seq
                            .as_deref_mut()
                            .and_then(|map| map.get_mut(&entry_seq))
                    {
                        w.undid(RegistryWrites::WHOLE);
                        w.undid(RegistryWrites::keys_of(RegistryWrites::WHOLE));
                    }
                    restart |= outcome.restart_needed;
                    if let Some(new_snap) = outcome.snapshot {
                        entry.snapshot = Some(new_snap);
                    }
                    if let Some(why) = outcome.kept {
                        if let Some(f) = log.as_deref_mut() {
                            f(&format!("  Kept {}", entry.description));
                        }
                        if undone_as == EntryStatus::Reverted {
                            entry.error = None;
                        }
                        entry.status = EntryStatus::Reverted;
                        kept.push(format!("{}: {why}", entry.description));
                    } else {
                        entry.status = undone_as;
                        restored += 1;
                    }
                }
                Err(err) => {
                    if let Some(rec_snap) = err.recorded_snapshot() {
                        entry.snapshot = Some(rec_snap.to_owned());
                    }
                    entry.status = EntryStatus::RevertFailed;
                    entry.error = Some(err.message().to_string());
                    errors.push(format!("{}: {}", entry.description, err.message()));
                }
            }

            live_state.insert(entry.seq, (entry.tweak_id.clone(), entry.status));
            self.journal.save_entry(&batch.id, entry)?;
        }

        Ok((restored, restart, 0))
    }

    fn write_backup<'f>(
        &self,
        batch: &JournalBatch,
        snapshot: &registry_backup::Snapshot,
        writes_by_seq: &BTreeMap<i32, RegistryWrites>,
        log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) {
        let mut by_key: BTreeMap<(String, i32), (&RegistryWrites, bool)> = BTreeMap::new();
        for entry in &batch.entries {
            if let Some(w) = writes_by_seq.get(&entry.seq) {
                by_key
                    .entry((entry.tweak_id.clone(), entry.op_index))
                    .or_insert((w, entry.status == EntryStatus::Applied));
            }
        }
        let text = snapshot.text_filtered(
            &batch.id,
            Some(|tweak_id: &str, op_index: i32| {
                by_key
                    .get(&(tweak_id.to_owned(), op_index))
                    .map(|&(w, applied)| ChangeWrites::new(w, applied))
            }),
        );
        let Some(text) = text else {
            return;
        };
        let encoded = reg_file::encode(&text);
        match self
            .platform
            .backups
            .write(&batch.id, registry_backup::FILE_NAME, &encoded)
        {
            Ok(folder) => {
                if let Some(f) = log {
                    f(&format!("Registry backup: {folder}"));
                }
            }
            Err(err) => {
                if let Some(f) = log {
                    f(&format!(
                        "Couldn't write the registry backup, so this run has none: {} Undo works from the undo history as usual.",
                        sentence(&err.to_string())
                    ));
                }
            }
        }
    }

    fn update_backup<'f>(
        &self,
        batch: &JournalBatch,
        undone_entries: &[JournalEntry],
        undone_by_seq: &BTreeMap<i32, RegistryWrites>,
        mut log: Option<&mut (dyn FnMut(&str) + 'f)>,
    ) {
        let full = !batch.entries.iter().any(JournalEntry::needs_undo);
        let mut by_key: BTreeMap<(String, i32), Vec<&RegistryWrites>> = BTreeMap::new();
        for entry in undone_entries {
            if let Some(w) = undone_by_seq.get(&entry.seq) {
                by_key
                    .entry((entry.tweak_id.clone(), entry.op_index))
                    .or_default()
                    .push(w);
            }
        }
        let put_back = |tweak_id: &str, op_index: i32, target: &str| -> bool {
            by_key
                .get(&(tweak_id.to_owned(), op_index))
                .is_some_and(|list| list.iter().any(|w| w.undone(target)))
        };

        let file = match self
            .platform
            .backups
            .read(&batch.id, registry_backup::FILE_NAME)
        {
            Ok(f) => f,
            Err(err) => {
                if let Some(f) = log.as_deref_mut() {
                    f(&format!(
                        "  Couldn't delete the registry backup of batch {}: {}",
                        batch.id,
                        sentence(&err.to_string())
                    ));
                }
                return;
            }
        };

        if let Some(ref existing) = file {
            match registry_backup::after_undo(existing, put_back, full) {
                Ok(Some(kept)) => {
                    let replace_res = if kept != *existing {
                        self.platform
                            .backups
                            .replace(&batch.id, registry_backup::FILE_NAME, &kept)
                            .map(|()| true)
                    } else {
                        Ok(false)
                    };
                    match replace_res {
                        Ok(changed) => {
                            if changed
                                && !full
                                && let Some(f) = log.as_deref_mut()
                            {
                                f(&format!(
                                    "  Took out of the registry backup of batch {} what this undo put back.",
                                    batch.id
                                ));
                            }
                            if full && let Some(f) = log.as_deref_mut() {
                                f(&format!(
                                    "  Kept the registry backup of batch {}, cut down to what undo couldn't put back exactly.",
                                    batch.id
                                ));
                            }
                            return;
                        }
                        Err(err) => {
                            if let Some(f) = log.as_deref_mut() {
                                f(&format!(
                                    "  Couldn't cut the registry backup of batch {} down to what undo couldn't put back exactly, so it goes: {}",
                                    batch.id,
                                    sentence(&err.to_string())
                                ));
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    if let Some(f) = log.as_deref_mut() {
                        f(&format!(
                            "  Couldn't read the registry backup of batch {}, leaving it as it is: {}",
                            batch.id,
                            sentence(&err)
                        ));
                    }
                    return;
                }
            }
        }

        if (file.is_some() || full)
            && let Err(err) = self
                .platform
                .backups
                .remove(&batch.id, registry_backup::FILE_NAME)
            && let Some(f) = log
        {
            f(&format!(
                "  Couldn't delete the registry backup of batch {}: {}",
                batch.id,
                sentence(&err.to_string())
            ));
        }
    }

    fn change_timestamp(&self, unavailable: bool) -> Option<UtcTime> {
        if self.change_log.is_none() || unavailable {
            None
        } else {
            Some(self.clock.now_utc())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_change(
        &self,
        unavailable: &mut bool,
        batch_id: &str,
        batch_kind: BatchKind,
        run_kind: ChangeRunKind,
        run_id: Option<&str>,
        event: ChangeEventKind,
        status: ChangeOutcome,
        message: ChangeMessage,
        started: Option<UtcTime>,
        tweak_id: Option<&str>,
        error_code: Option<i32>,
    ) {
        let Some(sink) = &self.change_log else {
            return;
        };
        if *unavailable {
            return;
        }
        let duration = started.and_then(|s| self.clock.now_utc().duration_since(s));
        let ev = ChangeEvent {
            batch_id: Some(batch_id.to_owned()),
            batch_kind: Some(batch_kind),
            run_kind,
            event,
            status,
            tweak_id: tweak_id.map(str::to_owned),
            diagnostic: ChangeDiagnostic::new(message, error_code),
            duration,
            run_id: run_id.map(str::to_owned),
        };
        if !sink.try_write(&ev) {
            *unavailable = true;
        }
    }

    fn for_another_account(
        &self,
        batch: &JournalBatch,
        entry: &JournalEntry,
        made_here: bool,
    ) -> Option<String> {
        if !made_here && is_per_user(&entry.operation) {
            return Some(format!(
                "It changed {}'s own settings, and Zeroframe runs as {}: undo it while Zeroframe runs as {}.",
                batch.user_name, self.user_name, batch.user_name
            ));
        }
        if matches!(entry.operation, Operation::AppxRemove { .. })
            && let Some(other) = &self.other_account
        {
            return Some(other.app_message());
        }
        None
    }

    fn made_here(&self, batch: &JournalBatch) -> bool {
        if let Some(batch_sid) = &batch.user_sid {
            let current_sid = self
                .profile_sid
                .as_deref()
                .or(self.current_user_sid.as_deref());
            current_sid.is_some_and(|s| s.eq_ignore_ascii_case(batch_sid))
        } else {
            batch.user_name.eq_ignore_ascii_case(&self.user_name)
        }
    }

    pub fn new_batch_id(clock: &dyn Clock) -> String {
        crate::model::new_batch_id(clock)
    }

    pub fn is_batch_id(id: &str) -> bool {
        is_valid_batch_id(id)
    }
}

fn sync_entries_into_batch(batch: &mut JournalBatch, updated: &[JournalEntry]) {
    let by_seq: BTreeMap<i32, &JournalEntry> = updated.iter().map(|e| (e.seq, e)).collect();
    for slot in &mut batch.entries {
        if let Some(new_entry) = by_seq.get(&slot.seq) {
            slot.status = new_entry.status;
            slot.error = new_entry.error.clone();
            slot.snapshot = new_entry.snapshot.clone();
        }
    }
}

fn transitive_dependents(
    catalog: &TweakCatalog,
    requested_ids: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut reached: BTreeSet<String> = requested_ids.clone();
    let mut pending: VecDeque<String> = reached.iter().cloned().collect();
    while let Some(id) = pending.pop_front() {
        for dependent in catalog.dependents(&id) {
            if reached.insert(dependent.clone()) {
                pending.push_back(dependent.clone());
            }
        }
    }
    for req in requested_ids {
        reached.remove(req);
    }
    reached
}

fn skip_reason(report: &TweakReport) -> String {
    let base = match report.state {
        TweakState::Applied => "Already in place.".to_string(),
        TweakState::Unknown => format!(
            "Can't check: {}",
            sentence(report.state_reason().unwrap_or("no reason given"))
        ),
        _ => sentence(report.state_reason().unwrap_or("Doesn't apply to this PC")),
    };
    match not_for_new_accounts(report.new_accounts_problem.as_deref()) {
        Some(warning) => format!("{base} {warning}"),
        None => base,
    }
}

fn sentence(text: &str) -> String {
    if text.ends_with('.') {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

fn not_for_new_accounts(problem: Option<&str>) -> Option<String> {
    problem.map(|p| format!("Not made for new accounts: {}", sentence(p)))
}

fn held(report: &TweakReport, claims: &BTreeSet<String>) -> bool {
    if claims.is_empty() {
        return false;
    }
    report.ops.iter().any(|o| {
        o.evaluation.status != OpStatus::NotApplicable
            && session_resource_keys(&o.operation)
                .iter()
                .any(|k| claims.contains(k))
    })
}

/// Parses `"Made by Zeroframe (<16 lowercase hex>)."` matching C# `PowerSchemes.TokenOf`.
fn power_plan_token_of(description: Option<&str>) -> Option<String> {
    let s = description?;
    let inner = s.strip_prefix("Made by Zeroframe (")?.strip_suffix(").")?;
    if inner.len() == 16
        && inner
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Some(inner.to_owned())
    } else {
        None
    }
}

/// Matches C# `TweakCatalog.PerUser(Operation)`.
fn is_per_user(op: &Operation) -> bool {
    matches!(
        op,
        Operation::Registry {
            hive: RegHive::Hkcu,
            ..
        } | Operation::RegistryFlags {
            hive: RegHive::Hkcu,
            ..
        } | Operation::Pointer { .. }
            | Operation::DirectXGlobalSetting { .. }
            | Operation::Ini { .. }
            | Operation::DisplayRefresh { .. }
            | Operation::OneDriveUninstall
    )
}

/// Resource keys an operation claims (`SessionResources.Keys` / `SelectionResolver.Targets` in C#).
fn session_resource_keys(op: &Operation) -> Vec<String> {
    let reg_key = |hive: RegHive, path: &str, name: &str| {
        format!(
            "registry|{}|{}|{}",
            hive.as_str(),
            path.to_uppercase(),
            name.to_uppercase()
        )
    };
    match op {
        Operation::Registry {
            hive, path, name, ..
        }
        | Operation::RegistryFlags {
            hive, path, name, ..
        } => vec![reg_key(*hive, path, name)],
        Operation::UpdatePause { quality, feature } => {
            const KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
            let mut out = Vec::new();
            if *quality {
                out.push(reg_key(RegHive::Hklm, KEY, "PauseQualityUpdatesStartTime"));
            }
            if *feature {
                out.push(reg_key(RegHive::Hklm, KEY, "PauseFeatureUpdatesStartTime"));
            }
            out
        }
        Operation::PowerSetting {
            scheme,
            subgroup,
            setting,
            ac,
            dc,
            ..
        } => {
            let mut out = Vec::new();
            if ac.is_some() {
                out.push(format!("powerSetting|{scheme}|{subgroup}|{setting}|AC"));
            }
            if dc.is_some() {
                out.push(format!("powerSetting|{scheme}|{subgroup}|{setting}|DC"));
            }
            out
        }
        Operation::Service { name, .. } | Operation::ServiceStop { name } => {
            vec![format!("service|{}", name.to_uppercase())]
        }
        Operation::PnpDevice { hardware_id, .. } => {
            vec![format!("pnpDevice|{}", hardware_id.to_uppercase())]
        }
        Operation::ScheduledTask { path, .. } => {
            vec![format!("scheduledTask|{}", path.to_uppercase())]
        }
        Operation::AppxRemove { name } => vec![format!("appxRemove|{}", name.to_uppercase())],
        Operation::OptionalFeature { name, .. } => {
            vec![format!("optionalFeature|{}", name.to_uppercase())]
        }
        Operation::PowerPlan { scheme, .. } => vec![format!("powerPlan|{scheme}")],
        Operation::NetAdapterProperty {
            adapter, keyword, ..
        } => vec![format!(
            "netAdapterProperty|{}|{}",
            adapter.as_deref().unwrap_or("").to_uppercase(),
            keyword.to_uppercase()
        )],
        Operation::SettingsPageVisibility { token } => {
            vec![format!("settingsPageVisibility|{}", token.to_uppercase())]
        }
        Operation::DirectXGlobalSetting { name, .. } => {
            vec![format!("directxGlobalSetting|{}", name.to_uppercase())]
        }
        Operation::Pointer {
            acceleration,
            speed,
        } => vec![format!(
            "pointer|{}|{}",
            acceleration.is_some(),
            speed.is_some()
        )],
        Operation::QosPolicy { name, .. } => vec![format!("qosPolicy|{}", name.to_uppercase())],
        Operation::FirewallRule { name, .. } => {
            vec![format!("firewallRule|{}", name.to_uppercase())]
        }
        Operation::Ini {
            path, section, key, ..
        } => vec![format!(
            "ini|{}|{}|{}",
            path.to_uppercase(),
            section.to_uppercase(),
            key.to_uppercase()
        )],
        Operation::NvidiaSetting { app, setting, .. } => vec![format!(
            "nvidiaSetting|{}|{}",
            app.as_deref().unwrap_or("").to_uppercase(),
            setting
        )],
        Operation::DriverUpdate { driver, .. } => {
            vec![format!("driverUpdate|{}", driver.to_uppercase())]
        }
        Operation::PowerActive { .. } => vec!["PowerActiveOp".to_string()],
        Operation::DevicePower => vec!["DevicePowerOp".to_string()],
        Operation::MsiMode => vec!["MsiModeOp".to_string()],
        Operation::MemoryAgent { .. } => vec!["MemoryAgentOp".to_string()],
        Operation::DisplayRefresh { .. } => vec!["DisplayRefreshOp".to_string()],
        other => vec![serde_json::to_string(other).unwrap_or_default()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::journal::{BatchSummary, MemoryJournalStore};
    use crate::model::{Evidence, RegKind, RegValue, Tier, TweakScope, VanguardStatus};
    use crate::platform::fake::FakePlatform;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailingJournal {
        inner: MemoryJournalStore,
        fail_claims: bool,
        fail_save_after: Option<usize>,
        saves: AtomicUsize,
    }

    impl FailingJournal {
        fn new(fail_claims: bool, fail_save_after: Option<usize>) -> Self {
            Self {
                inner: MemoryJournalStore::new(),
                fail_claims,
                fail_save_after,
                saves: AtomicUsize::new(0),
            }
        }
    }

    impl JournalStore for FailingJournal {
        fn create_batch(&self, batch: &JournalBatch) -> Result<(), String> {
            self.inner.create_batch(batch)
        }

        fn save_entry(&self, batch_id: &str, entry: &JournalEntry) -> Result<(), String> {
            let n = self.saves.fetch_add(1, Ordering::SeqCst);
            if self.fail_save_after.is_some_and(|limit| n >= limit) {
                return Err("Change lease lost.".to_owned());
            }
            self.inner.save_entry(batch_id, entry)
        }

        fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String> {
            self.inner.load(batch_id)
        }

        fn list(&self) -> Result<Vec<BatchSummary>, String> {
            self.inner.list()
        }

        fn session_claims(&self) -> Result<BTreeSet<String>, String> {
            if self.fail_claims {
                return Err("Change lease lost while reading session claims.".to_owned());
            }
            self.inner.session_claims()
        }
    }

    fn reg_tweak(id: &str, name: &str, value: u32) -> Tweak {
        Tweak {
            id: id.to_owned(),
            category: "test".to_owned(),
            title: id.to_owned(),
            description: id.to_owned(),
            evidence: Evidence::Recommended,
            tier: Tier::Safe,
            vanguard: VanguardStatus::Safe,
            scope: TweakScope::User,
            requires_reboot: false,
            profiles: vec!["debloat".to_owned()],
            applies_when: Vec::new(),
            depends_on: Vec::new(),
            evidence_note: String::new(),
            undo_note: String::new(),
            sources: Vec::new(),
            ask_in_setup: false,
            loses: None,
            suggest_remove: false,
            operations: vec![Operation::Registry {
                hive: RegHive::Hkcu,
                path: r"Software\ZeroframeTest".to_owned(),
                name: name.to_owned(),
                reg_type: RegKind::Dword,
                value: Some(serde_json::json!(value)),
                delete: false,
            }],
        }
    }

    #[test]
    fn apply_and_revert_propagate_session_claims_errors() {
        let fake = FakePlatform::new();
        let journal = Arc::new(FailingJournal::new(true, None));
        let engine = TweakEngine::new(fake.context(), journal);
        let t1 = reg_tweak("test.one", "One", 1);

        let opts = ApplyOptions {
            create_restore_point: false,
            require_restore_point: false,
            ..ApplyOptions::default()
        };
        let err = engine
            .apply(std::slice::from_ref(&t1), &opts, None)
            .unwrap_err();
        assert!(err.contains("lease lost"), "unexpected error: {err}");

        let mut batch = JournalBatch {
            id: "2026-10-28_12-00-00_0000".to_owned(),
            created_at: UtcTime::parse_iso8601("2026-10-28T12:00:00Z").unwrap(),
            machine: "TEST".to_owned(),
            user_name: "user".to_owned(),
            restore_point: None,
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 1,
            entries: Vec::new(),
        };
        let err = engine
            .revert(&mut batch, &RevertOptions::default(), None)
            .unwrap_err();
        assert!(err.contains("lease lost"), "unexpected error: {err}");
    }

    #[test]
    fn save_entry_failure_aborts_apply_without_mutating_or_rolling_back_unapplied_ops() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        ctx.registry
            .set(
                RegHive::Hkcu,
                r"Software\ZeroframeTest",
                "One",
                &RegValue::dword(9),
            )
            .unwrap();
        ctx.registry
            .set(
                RegHive::Hkcu,
                r"Software\ZeroframeTest",
                "Two",
                &RegValue::dword(9),
            )
            .unwrap();

        // Fail the very first save_entry (Pending write for op 1).
        let journal = Arc::new(FailingJournal::new(false, Some(0)));
        let engine = TweakEngine::new(ctx.clone(), journal.clone());
        let t1 = reg_tweak("test.one", "One", 1);
        let t2 = reg_tweak("test.two", "Two", 2);
        let opts = ApplyOptions {
            create_restore_point: false,
            require_restore_point: false,
            ..ApplyOptions::default()
        };

        let err = engine.apply(&[t1, t2], &opts, None).unwrap_err();
        assert!(err.contains("lease lost"));
        // Neither op was applied, and rollback did NOT touch or delete the pre-existing value.
        assert_eq!(
            ctx.registry
                .get(RegHive::Hkcu, r"Software\ZeroframeTest", "One")
                .unwrap(),
            Some(RegValue::dword(9))
        );
        assert_eq!(
            ctx.registry
                .get(RegHive::Hkcu, r"Software\ZeroframeTest", "Two")
                .unwrap(),
            Some(RegValue::dword(9))
        );
        // Only the single failing save_entry attempt was made (no rollback saves).
        assert_eq!(journal.saves.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn save_entry_failure_aborts_revert_immediately() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        let journal = Arc::new(FailingJournal::new(false, None));
        let engine = TweakEngine::new(ctx.clone(), journal.clone());
        let t1 = reg_tweak("test.one", "One", 1);
        let t2 = reg_tweak("test.two", "Two", 2);
        let opts = ApplyOptions {
            create_restore_point: false,
            require_restore_point: false,
            ..ApplyOptions::default()
        };
        let applied = engine.apply(&[t1, t2], &opts, None).unwrap();
        let batch_id = applied.batch_id.unwrap();
        let mut batch = journal.load(&batch_id).unwrap().unwrap();
        assert_eq!(batch.entries.len(), 2);

        // Now fail on the very first save_entry during revert (after restoring seq=1, before seq=0).
        let failing_revert_journal = Arc::new(FailingJournal::new(false, Some(0)));
        failing_revert_journal.create_batch(&batch).unwrap();
        let revert_engine = TweakEngine::new(ctx.clone(), failing_revert_journal);
        let err = revert_engine
            .revert(&mut batch, &RevertOptions::default(), None)
            .unwrap_err();
        assert!(err.contains("lease lost"));
        // seq=0 ("One") must NOT have been restored because revert aborted immediately after seq=1's save_entry failed.
        assert_eq!(
            ctx.registry
                .get(RegHive::Hkcu, r"Software\ZeroframeTest", "One")
                .unwrap(),
            Some(RegValue::dword(1))
        );
    }

    #[test]
    fn revert_preserves_corrupt_reg_backup_file_and_logs_error() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        let journal = Arc::new(MemoryJournalStore::new());
        let engine = TweakEngine::new(ctx.clone(), journal.clone());
        let t1 = reg_tweak("test.one", "One", 1);
        let opts = ApplyOptions {
            create_restore_point: false,
            require_restore_point: false,
            ..ApplyOptions::default()
        };
        let applied = engine.apply(&[t1], &opts, None).unwrap();
        let batch_id = applied.batch_id.unwrap();

        // Corrupt the batch's .reg backup file.
        let corrupt_bytes = b"corrupt-reg-bytes".to_vec();
        ctx.backups
            .replace(&batch_id, registry_backup::FILE_NAME, &corrupt_bytes)
            .unwrap();

        let mut batch = journal.load(&batch_id).unwrap().unwrap();
        let mut logs = Vec::new();
        let mut log_fn = |line: &str| logs.push(line.to_owned());
        let res = engine
            .revert(&mut batch, &RevertOptions::default(), Some(&mut log_fn))
            .unwrap();
        assert_eq!(res.restored, 1);

        // Backup file must still exist untouched, and an error line must have been logged.
        assert_eq!(
            ctx.backups
                .read(&batch_id, registry_backup::FILE_NAME)
                .unwrap(),
            Some(corrupt_bytes)
        );
        assert!(
            logs.iter()
                .any(|l| l.contains("Couldn't read the registry backup")),
            "expected backup read error log, got: {logs:?}"
        );
    }
}
