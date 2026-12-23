//! In-memory mock RPC transport covering all 22 Zeroframe host methods and all 4 push events.
//!
//! Uses fictional hardware and realistic catalog/scanner/history/checklist fixtures so the
//! desktop UI can be previewed and tested headlessly without spawning `zeroframe.exe` or
//! touching the host PC.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{EventHandler, EventHub, RpcError, RpcEvent, RpcTransport};

const RESTORE_POINT_ERROR: &str = "System Restore returned 0x80070422. Turn on System Protection for drive C: (Create a restore point -> Configure) and try again.";
const RESTART_ERROR: &str = "Windows didn't restart: The system shutdown cannot be initiated because there are other users logged on to the computer. Restart it from the Start menu.";
const OTHER_ACCOUNT_NOTICE: &str = "Zeroframe runs as PC\\admin, not PC\\player, so your own settings are left out: they would change in PC\\admin's profile. Machine settings apply as usual.";

/// Configurable simulation flags for `MockRpcClient`.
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

#[derive(Debug, Clone)]
struct MockTweak {
    id: String,
    category: String,
    title: String,
    description: String,
    evidence: &'static str,
    tier: &'static str,
    vanguard: &'static str,
    scope: &'static str,
    requires_reboot: bool,
    state: String,
    state_reason: Option<String>,
    profiles: Vec<String>,
    left_out: bool,
    changes: Vec<Value>,
    evidence_note: String,
    undo_note: String,
    sources: Vec<Value>,
    depends_on: Vec<String>,
}

impl MockTweak {
    fn summary_json(&self, elevated: bool) -> Value {
        json!({
            "id": self.id,
            "category": self.category,
            "title": self.title,
            "description": self.description,
            "evidence": self.evidence,
            "tier": self.tier,
            "vanguard": self.vanguard,
            "scope": self.scope,
            "requiresReboot": self.requires_reboot,
            "state": self.state,
            "stateReason": self.state_reason,
            "profiles": self.profiles,
            "leftOut": elevated && self.left_out,
        })
    }

    fn details_json(&self) -> Value {
        json!({
            "id": self.id,
            "category": self.category,
            "title": self.title,
            "description": self.description,
            "evidence": self.evidence,
            "tier": self.tier,
            "vanguard": self.vanguard,
            "scope": self.scope,
            "requiresReboot": self.requires_reboot,
            "state": self.state,
            "stateReason": self.state_reason,
            "profiles": self.profiles,
            "changes": self.changes,
            "evidenceNote": self.evidence_note,
            "undoNote": self.undo_note,
            "sources": self.sources,
            "dependsOn": self.depends_on,
        })
    }

    fn plan_item_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "category": self.category,
            "requiresReboot": self.requires_reboot,
            "package": Value::Null,
        })
    }

    fn has_work(&self) -> bool {
        self.state == "notApplied" || self.state == "partial"
    }
}

#[derive(Debug, Clone)]
struct MockBatch {
    id: String,
    applied_at: String,
    restore_point: bool,
    status: String,
    changes: i32,
    in_effect: i32,
    undo_failed: i32,
    readable: bool,
    tweaks: Vec<MockHistoryTweak>,
    last_entry: Option<i32>,
    backup_folder: Option<String>,
}

#[derive(Debug, Clone)]
struct MockHistoryTweak {
    id: String,
    title: String,
    changes: i32,
    in_effect: i32,
    undo_failed: i32,
    stays_on_undo: bool,
    kept: i32,
    undo_with: Vec<String>,
}

impl MockBatch {
    fn to_json(&self) -> Value {
        let tweaks: Vec<Value> = self
            .tweaks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "changes": t.changes,
                    "inEffect": t.in_effect,
                    "undoFailed": t.undo_failed,
                    "staysOnUndo": t.stays_on_undo,
                    "kept": t.kept,
                    "undoWith": t.undo_with,
                })
            })
            .collect();
        json!({
            "id": self.id,
            "appliedAt": self.applied_at,
            "restorePoint": self.restore_point,
            "status": self.status,
            "changes": self.changes,
            "inEffect": self.in_effect,
            "undoFailed": self.undo_failed,
            "readable": self.readable,
            "tweaks": tweaks,
            "lastEntry": self.last_entry,
            "backupFolder": self.backup_folder,
        })
    }
}

#[derive(Debug, Clone)]
struct MockApp {
    tweak_id: Option<String>,
    title: String,
    description: String,
    packages: Vec<String>,
    tier: Option<&'static str>,
    state: Option<String>,
    guarded: bool,
    reason: Option<String>,
    selected: bool,
    rating: Option<&'static str>,
    package: bool,
}

impl MockApp {
    fn to_json(&self) -> Value {
        json!({
            "tweakId": self.tweak_id,
            "title": self.title,
            "description": self.description,
            "packages": self.packages,
            "tier": self.tier,
            "state": self.state,
            "guarded": self.guarded,
            "reason": self.reason,
            "selected": self.selected,
            "rating": self.rating,
            "package": self.package,
        })
    }
}

#[derive(Debug, Clone)]
struct MockChoice {
    id: String,
    title: String,
    category: String,
    loses: String,
    state: String,
    suggest_remove: bool,
    answered: bool,
}

#[derive(Debug, Clone)]
struct MockGame {
    exe: String,
    display_name: String,
    running: bool,
    actions: Vec<(String, String, bool)>,
}

impl MockGame {
    fn to_json(&self) -> Value {
        let session_actions: Vec<Value> = self
            .actions
            .iter()
            .map(|(id, title, enabled)| {
                json!({
                    "id": id,
                    "title": title,
                    "enabled": enabled,
                })
            })
            .collect();
        json!({
            "exe": self.exe,
            "displayName": self.display_name,
            "running": self.running,
            "sessionActions": session_actions,
        })
    }
}

#[derive(Debug, Clone)]
struct MockChecklistItem {
    id: String,
    section: String,
    title: String,
    status: &'static str,
    detected: Option<String>,
    note: Option<String>,
    done: bool,
    optional: bool,
    why: String,
    steps: Vec<String>,
    sources: Vec<Value>,
    tweak: Option<String>,
}

impl MockChecklistItem {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "section": self.section,
            "title": self.title,
            "status": self.status,
            "detected": self.detected,
            "note": self.note,
            "done": self.done,
            "optional": self.optional,
            "why": self.why,
            "steps": self.steps,
            "sources": self.sources,
            "tweak": self.tweak,
        })
    }
}

struct MockState {
    tweaks: Vec<MockTweak>,
    choices: Vec<MockChoice>,
    history: Vec<MockBatch>,
    scan_findings: Vec<Value>,
    apps: Vec<MockApp>,
    games: Vec<MockGame>,
    checklist: Vec<MockChecklistItem>,
    changing: bool,
    run_status: Option<Value>,
    undo_status: Option<Value>,
}

/// In-memory RPC transport implementing all 22 methods of `Zeroframe.Host/Contract.cs`.
pub struct MockRpcClient {
    config: MockConfig,
    state: Arc<Mutex<MockState>>,
    events: Arc<EventHub>,
    batch_seq: AtomicU64,
}

impl MockRpcClient {
    pub fn new(config: MockConfig) -> Self {
        Self {
            config,
            state: Arc::new(Mutex::new(initial_state())),
            events: Arc::new(EventHub::new()),
            batch_seq: AtomicU64::new(1),
        }
    }

    pub fn demo() -> Self {
        Self::new(MockConfig::default())
    }

    fn require_admin(&self) -> Result<(), RpcError> {
        if !self.config.elevated {
            return Err(RpcError::new(
                "needsAdmin",
                "This needs Zeroframe running as administrator.",
            ));
        }
        Ok(())
    }

    fn next_batch_id(&self) -> String {
        let seq = self.batch_seq.fetch_add(1, Ordering::Relaxed);
        format!("20261223-120000-{seq:08x}")
    }

    fn system_info(&self) -> Value {
        json!({
            "os": {
                "caption": "Windows 11 Pro",
                "displayVersion": "25H2",
                "build": "26200.7019",
            },
            "cpu": {
                "name": "AMD Ryzen 7 5700X3D 8-Core Processor",
                "cores": 8,
                "threads": 16,
            },
            "gpus": [
                {
                    "name": "NVIDIA GeForce RTX 4060 Ti",
                    "driver": "610.47",
                }
            ],
            "ramGb": 32,
            "board": {
                "name": "Contoso B550M Gaming Pro",
                "bios": "2.10",
            },
            "displays": [
                {
                    "name": "Fabrikam FX27G",
                    "width": 1920,
                    "height": 1080,
                    "refreshHz": 240.0,
                    "primary": true,
                    "virtual": false,
                },
                {
                    "name": "Fabrikam FX25",
                    "width": 1920,
                    "height": 1080,
                    "refreshHz": 239.757,
                    "primary": false,
                    "virtual": false,
                },
                {
                    "name": "Wingtip Remote Display",
                    "width": 1920,
                    "height": 1080,
                    "refreshHz": 60.0,
                    "primary": false,
                    "virtual": true,
                }
            ],
            "vanguard": {
                "tpm": true,
                "secureBoot": true,
                "hvci": true,
                "serviceInstalled": true,
            },
            "elevated": self.config.elevated,
            "otherAccount": self.config.other_account,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn start_apply_run(
        &self,
        method: &str,
        tweak_ids: Vec<String>,
        finding_ids: Vec<String>,
        new_users: bool,
        skip_restore_point: bool,
        items_override: Option<Vec<Value>>,
        target_ids: Vec<String>,
    ) -> Result<Value, RpcError> {
        self.require_admin()?;
        let batch_id = self.next_batch_id();

        type ApplyPlanSpec = (Vec<Value>, Vec<(String, String, bool, bool)>);
        let (planned_items, step_specs): ApplyPlanSpec = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.changing {
                return Err(RpcError::new(
                    "busy",
                    "Zeroframe is still making other changes. Try again when they finish.",
                ));
            }
            st.changing = true;

            let mut specs = Vec::new();
            let mut default_items = Vec::new();
            for id in &target_ids {
                if let Some(t) = st.tweaks.iter().find(|t| &t.id == id) {
                    default_items.push(t.plan_item_json());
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
                        .find(|f| f["id"].as_str() == Some(finding_key))
                        .and_then(|f| f["title"].as_str())
                        .unwrap_or(id.as_str())
                        .to_owned();
                    default_items.push(json!({
                        "id": id,
                        "title": title,
                        "category": "scan",
                        "requiresReboot": false,
                        "package": Value::Null,
                    }));
                    specs.push((id.clone(), title, false, true));
                }
            }
            let items = items_override.unwrap_or(default_items);
            st.run_status = Some(json!({
                "method": method,
                "batchId": batch_id,
                "tweakIds": tweak_ids,
                "findingIds": finding_ids,
                "newUsers": new_users,
                "skipRestorePoint": skip_restore_point,
                "items": items,
                "restorePoint": false,
                "progress": [],
                "finished": Value::Null,
            }));
            st.undo_status = None;
            (items, specs)
        };
        let _ = planned_items;

        let state = Arc::clone(&self.state);
        let events = Arc::clone(&self.events);
        let delay = self.config.simulate_apply_delay;
        let fail_rp = self.config.simulate_restore_point_failure;
        let run_batch_id = batch_id.clone();

        thread::spawn(move || {
            let total = step_specs.len() as i32;

            if !skip_restore_point {
                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(run) = st.run_status.as_mut() {
                        run["restorePoint"] = Value::Bool(true);
                    }
                }
                events.emit(RpcEvent {
                    event: "apply.restorePoint".into(),
                    payload: json!({ "batchId": run_batch_id }),
                });
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                if fail_rp {
                    let finished = json!({
                        "batchId": run_batch_id,
                        "journaled": false,
                        "restorePointError": RESTORE_POINT_ERROR,
                        "rebootRequired": false,
                        "error": Value::Null,
                        "explorer": Value::Null,
                        "recheck": [],
                    });
                    {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        st.changing = false;
                        if let Some(run) = st.run_status.as_mut() {
                            run["finished"] = finished.clone();
                        }
                    }
                    events.emit(RpcEvent {
                        event: "apply.finished".into(),
                        payload: finished,
                    });
                    return;
                }
            }

            let mut applied_tweaks = Vec::new();
            let mut reboot_required = false;

            for (idx, (id, title, requires_reboot, has_work)) in step_specs.into_iter().enumerate()
            {
                if !has_work {
                    let step = json!({
                        "batchId": run_batch_id,
                        "index": idx as i32,
                        "total": total,
                        "tweakId": id,
                        "status": "skipped",
                        "message": "Already in place.",
                    });
                    record_and_emit_progress(&state, &events, step);
                    continue;
                }

                let running = json!({
                    "batchId": run_batch_id,
                    "index": idx as i32,
                    "total": total,
                    "tweakId": id,
                    "status": "running",
                    "message": Value::Null,
                });
                record_and_emit_progress(&state, &events, running);
                if !delay.is_zero() {
                    thread::sleep(delay);
                }

                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(t) = st.tweaks.iter_mut().find(|t| t.id == id) {
                        t.state = "applied".into();
                        t.state_reason = None;
                        for ch in &mut t.changes {
                            if ch["status"] == "pending" {
                                ch["status"] = Value::String("satisfied".into());
                                ch["current"] = ch["target"].clone();
                            }
                        }
                    }
                    let finding_key = id.strip_prefix("scan.").unwrap_or(id.as_str());
                    st.scan_findings
                        .retain(|f| f["id"].as_str() != Some(finding_key));
                }

                reboot_required |= requires_reboot;
                applied_tweaks.push(MockHistoryTweak {
                    id: id.clone(),
                    title,
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                });

                let done = json!({
                    "batchId": run_batch_id,
                    "index": idx as i32,
                    "total": total,
                    "tweakId": id,
                    "status": "done",
                    "message": if requires_reboot {
                        Value::String("Takes effect after a restart.".into())
                    } else {
                        Value::Null
                    },
                });
                record_and_emit_progress(&state, &events, done);
            }

            let journaled = !applied_tweaks.is_empty();
            let finished = json!({
                "batchId": run_batch_id,
                "journaled": journaled,
                "restorePointError": Value::Null,
                "rebootRequired": reboot_required,
                "error": Value::Null,
                "explorer": Value::Null,
                "recheck": [],
            });

            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if journaled {
                    let count = applied_tweaks.len() as i32;
                    st.history.insert(
                        0,
                        MockBatch {
                            id: run_batch_id.clone(),
                            applied_at: "2026-12-23T12:00:00Z".into(),
                            restore_point: !skip_restore_point,
                            status: "applied".into(),
                            changes: count,
                            in_effect: count,
                            undo_failed: 0,
                            readable: true,
                            tweaks: applied_tweaks,
                            last_entry: Some(count - 1),
                            backup_folder: Some(r"C:\ProgramData\Zeroframe\Backups\demo".into()),
                        },
                    );
                }
                st.changing = false;
                if let Some(run) = st.run_status.as_mut() {
                    run["finished"] = finished.clone();
                }
            }

            events.emit(RpcEvent {
                event: "apply.finished".into(),
                payload: finished,
            });
        });

        Ok(json!({ "batchId": batch_id }))
    }
}

fn record_and_emit_progress(state: &Mutex<MockState>, events: &EventHub, step: Value) {
    {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arr) = st
            .run_status
            .as_mut()
            .and_then(|r| r.get_mut("progress"))
            .and_then(Value::as_array_mut)
        {
            arr.push(step.clone());
        }
    }
    events.emit(RpcEvent {
        event: "apply.progress".into(),
        payload: step,
    });
}

impl RpcTransport for MockRpcClient {
    fn call_raw(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "system.getInfo" => Ok(self.system_info()),

            "system.restart" => {
                self.require_admin()?;
                if self.config.simulate_restart_failure {
                    return Err(RpcError::new("restart", RESTART_ERROR));
                }
                Ok(Value::Null)
            }

            "tweaks.list" => {
                let profile = params
                    .get("profile")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing profile."))?;
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let list: Vec<Value> = st
                    .tweaks
                    .iter()
                    .filter(|t| match profile {
                        "expert" => t.tier == "expert",
                        "debloat" | "competitive" => {
                            t.tier != "expert" && t.profiles.iter().any(|p| p == profile)
                        }
                        _ => false,
                    })
                    .map(|t| t.summary_json(self.config.elevated))
                    .collect();
                Ok(Value::Array(list))
            }

            "tweaks.get" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing id."))?;
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let tweak = st.tweaks.iter().find(|t| t.id == id).ok_or_else(|| {
                    RpcError::new("notFound", format!("Zeroframe has no tweak \"{id}\"."))
                })?;
                Ok(tweak.details_json())
            }

            "tweaks.select" => {
                self.require_admin()?;
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing id."))?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.changing {
                    return Err(RpcError::new(
                        "busy",
                        "Zeroframe is still making other changes. Try again when they finish.",
                    ));
                }
                let tweak = st.tweaks.iter_mut().find(|t| t.id == id).ok_or_else(|| {
                    RpcError::new("notFound", format!("Zeroframe has no tweak \"{id}\"."))
                })?;
                tweak.left_out = false;
                Ok(json!({ "alsoLeftOut": [], "alsoBack": [] }))
            }

            "plan.preview" => {
                let ids: Vec<String> = params
                    .get("tweakIds")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing tweakIds."))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect();
                if ids.is_empty() {
                    return Err(RpcError::new("invalidParams", "Pick at least one tweak."));
                }
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut items = Vec::new();
                let mut reboot_required = false;
                for id in &ids {
                    let tweak = st.tweaks.iter().find(|t| &t.id == id).ok_or_else(|| {
                        RpcError::new("notFound", format!("Zeroframe has no tweak \"{id}\"."))
                    })?;
                    reboot_required |= tweak.requires_reboot;
                    items.push(tweak.plan_item_json());
                }
                Ok(json!({
                    "items": items,
                    "rebootRequired": reboot_required,
                    "addedDependencies": [],
                    "warnings": [],
                    "memoryIntegrityBlockers": [],
                }))
            }

            "plan.apply" => {
                let ids: Vec<String> = params
                    .get("tweakIds")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing tweakIds."))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect();
                if ids.is_empty() {
                    return Err(RpcError::new("invalidParams", "Pick at least one tweak."));
                }
                let skip_rp = params
                    .get("skipRestorePoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let items = params.get("items").and_then(Value::as_array).cloned();
                self.start_apply_run(
                    "plan.apply",
                    ids.clone(),
                    Vec::new(),
                    false,
                    skip_rp,
                    items,
                    ids,
                )
            }

            "setup.preview" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut items = Vec::new();
                let mut reboot_required = false;
                let mut already_applied = 0i32;
                let mut not_applicable = 0i32;
                let mut change_count = 0i32;

                for t in &st.tweaks {
                    if t.tier == "expert" || (self.config.elevated && t.left_out) {
                        continue;
                    }
                    match t.state.as_str() {
                        "notApplied" | "partial" => {
                            reboot_required |= t.requires_reboot;
                            change_count += t.changes.len().max(1) as i32;
                            items.push(t.plan_item_json());
                        }
                        "applied" => already_applied += 1,
                        "notApplicable" => not_applicable += 1,
                        _ => {}
                    }
                }

                let choices: Vec<Value> = if self.config.elevated {
                    st.choices
                        .iter()
                        .filter(|c| !c.answered)
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "title": c.title,
                                "category": c.category,
                                "loses": c.loses,
                                "state": c.state,
                                "suggestRemove": c.suggest_remove,
                            })
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                let warnings = if !self.config.elevated {
                    vec![Value::String(
                        "Showing the default selection: run Zeroframe as administrator to use yours."
                            .into(),
                    )]
                } else {
                    Vec::new()
                };

                Ok(json!({
                    "items": items,
                    "rebootRequired": reboot_required,
                    "addedDependencies": [],
                    "changeCount": change_count,
                    "alreadyApplied": already_applied,
                    "notApplicable": not_applicable,
                    "unknown": [],
                    "warnings": warnings,
                    "choices": choices,
                    "memoryIntegrityBlockers": [],
                }))
            }

            "setup.answer" => {
                self.require_admin()?;
                let remove: Vec<String> = params
                    .get("remove")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing remove."))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect();
                let keep: Vec<String> = params
                    .get("keep")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing keep."))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect();
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for c in &mut st.choices {
                    if remove.contains(&c.id) || keep.contains(&c.id) {
                        c.answered = true;
                    }
                }
                Ok(json!({ "alsoLeftOut": [], "alsoBack": [] }))
            }

            "setup.apply" => {
                let skip_rp = params
                    .get("skipRestorePoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let new_users = params
                    .get("newUsers")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let items = params.get("items").and_then(Value::as_array).cloned();
                let pending_ids: Vec<String> = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.tweaks
                        .iter()
                        .filter(|t| t.tier != "expert" && !t.left_out && t.has_work())
                        .map(|t| t.id.clone())
                        .collect()
                };
                self.start_apply_run(
                    "setup.apply",
                    Vec::new(),
                    Vec::new(),
                    new_users,
                    skip_rp,
                    items,
                    pending_ids,
                )
            }

            "history.list" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Ok(Value::Array(
                    st.history.iter().map(MockBatch::to_json).collect(),
                ))
            }

            "history.revert" => {
                self.require_admin()?;
                let batch_id = params
                    .get("batchId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing batchId."))?
                    .to_owned();
                let last_entry = params
                    .get("lastEntry")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing lastEntry."))?
                    as i32;
                if batch_id.trim().is_empty() || last_entry < -1 {
                    return Err(RpcError::new(
                        "invalidParams",
                        "Undo needs a batch id and a valid confirmed history extent.",
                    ));
                }
                let tweak_ids: Option<Vec<String>> =
                    params.get("tweakIds").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    });
                if let Some(ref ids) = tweak_ids
                    && ids.is_empty()
                {
                    return Err(RpcError::new(
                        "invalidParams",
                        "Pick at least one tweak to undo.",
                    ));
                }

                let summary = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.changing {
                        return Err(RpcError::new(
                            "busy",
                            "Zeroframe is still making other changes. Try again when they finish.",
                        ));
                    }
                    let batch = st
                        .history
                        .iter_mut()
                        .find(|b| b.id == batch_id)
                        .ok_or_else(|| {
                            RpcError::new("notFound", format!("Batch \"{batch_id}\" not found."))
                        })?;
                    if !batch.readable {
                        return Err(RpcError::new(
                            "storage",
                            format!(
                                "Batch {batch_id} can't be read here: another Zeroframe version may have written it."
                            ),
                        ));
                    }
                    if batch.last_entry != Some(last_entry) {
                        return Err(RpcError::new(
                            "historyChanged",
                            "The undo history changed after confirmation. Refresh History and try again.",
                        ));
                    }

                    let mut restored = 0i32;
                    for t in &mut batch.tweaks {
                        let selected = tweak_ids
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
                        "reverted".into()
                    } else {
                        "partial".into()
                    };

                    let summary = json!({
                        "restored": restored,
                        "errors": [],
                        "leftOut": [],
                        "explorer": Value::Null,
                        "kept": [],
                        "otherAccounts": [],
                        "rebootRequired": false,
                        "succeededDependents": [],
                        "failedDependents": [],
                    });
                    let undo_status = json!({
                        "batchId": batch_id,
                        "tweakIds": tweak_ids,
                        "running": false,
                        "summary": summary,
                        "error": Value::Null,
                    });
                    st.undo_status = Some(undo_status.clone());
                    (summary, undo_status)
                };

                self.events.emit(RpcEvent {
                    event: "undo.finished".into(),
                    payload: summary.1,
                });
                Ok(summary.0)
            }

            "history.revertAll" => {
                self.require_admin()?;
                let batches = params
                    .get("batches")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing batches."))?;

                let mut confirmed: HashMap<String, Option<i32>> =
                    HashMap::with_capacity(batches.len());
                for extent in batches {
                    let Some(bid) = extent.get("batchId").and_then(Value::as_str) else {
                        return Err(RpcError::new(
                            "invalidParams",
                            "Undo everything has an invalid batch extent.",
                        ));
                    };
                    if bid.trim().is_empty() {
                        return Err(RpcError::new(
                            "invalidParams",
                            "Undo needs a batch id and a valid confirmed history extent.",
                        ));
                    }
                    let le = match extent.get("lastEntry") {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let Some(n) = v.as_i64() else {
                                return Err(RpcError::new(
                                    "invalidParams",
                                    "Undo needs a batch id and a valid confirmed history extent.",
                                ));
                            };
                            if n < -1 {
                                return Err(RpcError::new(
                                    "invalidParams",
                                    "Undo needs a batch id and a valid confirmed history extent.",
                                ));
                            }
                            Some(n as i32)
                        }
                    };
                    if confirmed.insert(bid.to_owned(), le).is_some() {
                        return Err(RpcError::new(
                            "invalidParams",
                            "Undo everything must not repeat a batch id.",
                        ));
                    }
                }

                let (summary, undo_status) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.changing {
                        return Err(RpcError::new(
                            "busy",
                            "Zeroframe is still making other changes. Try again when they finish.",
                        ));
                    }

                    // Preflight every currently active batch before mutating any state.
                    let mut errors: Vec<String> = Vec::new();
                    let mut to_revert_indices: Vec<usize> = Vec::new();
                    for (idx, batch) in st.history.iter().enumerate() {
                        if batch.in_effect <= 0 {
                            continue;
                        }
                        let Some(&extent) = confirmed.get(&batch.id) else {
                            return Err(RpcError::new(
                                "historyChanged",
                                "The undo history changed after confirmation. Refresh History and try again.",
                            ));
                        };
                        if !batch.readable {
                            if extent.is_some() {
                                return Err(RpcError::new(
                                    "historyChanged",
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
                            return Err(RpcError::new(
                                "historyChanged",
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
                        batch.status = "reverted".into();
                    }

                    let summary = json!({
                        "restored": restored,
                        "errors": errors,
                        "leftOut": [],
                        "explorer": Value::Null,
                        "kept": [],
                        "otherAccounts": [],
                        "rebootRequired": false,
                        "succeededDependents": [],
                        "failedDependents": [],
                    });
                    let undo_status = json!({
                        "batchId": Value::Null,
                        "tweakIds": Value::Null,
                        "running": false,
                        "summary": summary,
                        "error": Value::Null,
                    });
                    st.undo_status = Some(undo_status.clone());
                    (summary, undo_status)
                };

                self.events.emit(RpcEvent {
                    event: "undo.finished".into(),
                    payload: undo_status,
                });
                Ok(summary)
            }

            "scan.run" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let skipped: Vec<Value> = if self.config.elevated {
                    Vec::new()
                } else {
                    vec![Value::String("BCD flags: needs admin".into())]
                };
                Ok(json!({
                    "findings": st.scan_findings,
                    "skipped": skipped,
                }))
            }

            "scan.fix" => {
                let finding_ids: Vec<String> = params
                    .get("findingIds")
                    .and_then(Value::as_array)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing findingIds."))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect();
                if finding_ids.is_empty() {
                    return Err(RpcError::new(
                        "invalidParams",
                        "Pick at least one finding to fix.",
                    ));
                }
                let skip_rp = params
                    .get("skipRestorePoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let items = params.get("items").and_then(Value::as_array).cloned();
                let step_ids: Vec<String> = finding_ids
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
                    finding_ids,
                    false,
                    skip_rp,
                    items,
                    step_ids,
                )
            }

            "changes.status" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Ok(json!({
                    "run": st.run_status,
                    "undo": st.undo_status,
                }))
            }

            "apps.list" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Ok(Value::Array(st.apps.iter().map(MockApp::to_json).collect()))
            }

            "apps.setSelected" => {
                self.require_admin()?;
                let tweak_id = params
                    .get("tweakId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing tweakId."))?;
                let selected = params
                    .get("selected")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing selected."))?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.changing {
                    return Err(RpcError::new(
                        "busy",
                        "Zeroframe is still making other changes. Try again when they finish.",
                    ));
                }
                if let Some(pkg) = tweak_id.strip_prefix("apps.package.")
                    && st.apps.iter().any(|a| {
                        a.guarded && a.packages.iter().any(|p| p.eq_ignore_ascii_case(pkg))
                    })
                {
                    return Err(RpcError::new(
                        "invalidParams",
                        "Zeroframe keeps this app installed.",
                    ));
                }
                let app = st
                    .apps
                    .iter_mut()
                    .find(|a| a.tweak_id.as_deref() == Some(tweak_id))
                    .ok_or_else(|| {
                        RpcError::new("notFound", format!("Unknown app tweak \"{tweak_id}\"."))
                    })?;
                if app.guarded {
                    return Err(RpcError::new(
                        "invalidParams",
                        "Zeroframe keeps this app installed.",
                    ));
                }
                app.selected = selected;
                Ok(json!({ "alsoLeftOut": [], "alsoBack": [] }))
            }

            "games.list" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Ok(Value::Array(
                    st.games.iter().map(MockGame::to_json).collect(),
                ))
            }

            "games.setAction" => {
                self.require_admin()?;
                let exe = params
                    .get("exe")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing exe."))?;
                let action_id = params
                    .get("actionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing actionId."))?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing enabled."))?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let game = st
                    .games
                    .iter_mut()
                    .find(|g| g.exe.eq_ignore_ascii_case(exe))
                    .ok_or_else(|| RpcError::new("notFound", format!("Unknown game \"{exe}\".")))?;
                let action = game
                    .actions
                    .iter_mut()
                    .find(|(id, _, _)| id == action_id)
                    .ok_or_else(|| {
                        RpcError::new("notFound", format!("Unknown action \"{action_id}\"."))
                    })?;
                action.2 = enabled;
                Ok(Value::Null)
            }

            "checklist.list" => {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut to_change = 0i32;
                let mut optional = 0i32;
                let mut disputed = 0i32;
                for item in &st.checklist {
                    if item.status != "action" {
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
                Ok(json!({
                    "items": st.checklist.iter().map(MockChecklistItem::to_json).collect::<Vec<_>>(),
                    "games": [
                        {
                            "id": "valorant",
                            "name": "VALORANT",
                            "account": "Player#0001",
                        }
                    ],
                    "taken": "2026-12-23T12:00:00Z",
                    "counts": {
                        "toChange": to_change,
                        "optional": optional,
                        "disputed": disputed,
                        "fine": fine,
                    },
                    "canMark": self.config.elevated,
                    "portHistory": {
                        "recentCount": 0,
                        "monthCount": 1,
                        "latest": "2026-12-10T18:22:00Z",
                    },
                }))
            }

            "checklist.setDone" => {
                self.require_admin()?;
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing id."))?;
                let done = params
                    .get("done")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| RpcError::new("invalidParams", "Missing done."))?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let item = st
                    .checklist
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or_else(|| {
                        RpcError::new("notFound", format!("Unknown checklist item \"{id}\"."))
                    })?;
                item.done = done;
                Ok(Value::Null)
            }

            _ => Err(RpcError::new(
                "notFound",
                format!("Zeroframe has no method \"{method}\"."),
            )),
        }
    }

    fn set_event_handler(&self, handler: Option<EventHandler>) {
        self.events.set_handler(handler);
    }

    fn subscribe_events(&self) -> mpsc::Receiver<RpcEvent> {
        self.events.subscribe()
    }

    fn shutdown(&self, _timeout: Duration) -> Result<(), String> {
        Ok(())
    }
}

fn initial_state() -> MockState {
    let tweaks = vec![
        MockTweak {
            id: "ads.start-recommended".into(),
            category: "ads".into(),
            title: "Hide Start Recommended".into(),
            description: "Removes promotional tips and recommended files from the Start menu.".into(),
            evidence: "recommended",
            tier: "safe",
            vanguard: "safe",
            scope: "user",
            requires_reboot: false,
            state: "notApplied".into(),
            state_reason: None,
            profiles: vec!["debloat".into()],
            left_out: false,
            changes: vec![json!({
                "kind": "registry",
                "display": r"HKCU\Software\Policies\Microsoft\Windows\Explorer\HideRecommendedSection = 1",
                "status": "pending",
                "current": "(absent)",
                "target": "1",
                "note": Value::Null,
            })],
            evidence_note: "Standard Windows group policy; removes Start menu clutter without disabling updates.".into(),
            undo_note: "Deletes the policy value and restarts Explorer.".into(),
            sources: vec![json!({
                "label": "Microsoft Policy CSP: Start",
                "url": "https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-start",
            })],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "input.mouse-acceleration-off".into(),
            category: "input".into(),
            title: "Mouse acceleration off".into(),
            description: "Turns off Enhance pointer precision for 1:1 mouse movement.".into(),
            evidence: "measured",
            tier: "safe",
            vanguard: "safe",
            scope: "user",
            requires_reboot: false,
            state: "applied".into(),
            state_reason: None,
            profiles: vec!["competitive".into()],
            left_out: true,
            changes: vec![json!({
                "kind": "registry",
                "display": r"HKCU\Control Panel\Mouse\MouseSpeed = 0",
                "status": "satisfied",
                "current": "0",
                "target": "0",
                "note": Value::Null,
            })],
            evidence_note: "Eliminates variable cursor velocity curves in menus and non-raw-input apps.".into(),
            undo_note: "Restores the previous MouseSpeed and threshold registry values.".into(),
            sources: vec![json!({
                "label": "Microsoft Docs: Mouse acceleration",
                "url": "https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/pointer-ballistics",
            })],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "display.mpo-on".into(),
            category: "display".into(),
            title: "Multi-Plane Overlay enabled".into(),
            description: "Keeps DWM Multi-Plane Overlay active for independent flip presentation.".into(),
            evidence: "measured",
            tier: "safe",
            vanguard: "safe",
            scope: "machine",
            requires_reboot: true,
            state: "notApplied".into(),
            state_reason: None,
            profiles: vec!["competitive".into()],
            left_out: false,
            changes: vec![json!({
                "kind": "registry",
                "display": r"Delete HKLM\SOFTWARE\Microsoft\Windows\Dwm\OverlayTestMode",
                "status": "pending",
                "current": "5",
                "target": "(absent)",
                "note": Value::Null,
            })],
            evidence_note: "MPO allows borderless windowed games to bypass DWM composition latency.".into(),
            undo_note: "Restores the previous OverlayTestMode registry value.".into(),
            sources: vec![json!({
                "label": "Microsoft DirectX: DirectFlip and MPO",
                "url": "https://devblogs.microsoft.com/directx/",
            })],
            depends_on: Vec::new(),
        },
        MockTweak {
            id: "network.interrupt-moderation-off".into(),
            category: "network".into(),
            title: "NIC interrupt moderation off".into(),
            description: "Disables packet coalescing on the primary Ethernet adapter for lower latency.".into(),
            evidence: "situational",
            tier: "expert",
            vanguard: "safe",
            scope: "machine",
            requires_reboot: false,
            state: "notApplied".into(),
            state_reason: None,
            profiles: vec!["competitive".into()],
            left_out: false,
            changes: vec![json!({
                "kind": "netAdapter",
                "display": "Ethernet: *InterruptModeration = 0",
                "status": "pending",
                "current": "1",
                "target": "0",
                "note": Value::Null,
            })],
            evidence_note: "Trades slightly higher CPU interrupt rate for lower tail network latency on wired NICs.".into(),
            undo_note: "Restores the adapter's previous *InterruptModeration value.".into(),
            sources: vec![json!({
                "label": "djdallmann GamingPCSetup: Network",
                "url": "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md",
            })],
            depends_on: Vec::new(),
        },
    ];

    let choices = vec![MockChoice {
        id: "apps.snipping-tool".into(),
        title: "Remove Snipping Tool".into(),
        category: "apps".into(),
        loses: "Win+Shift+S screenshots".into(),
        state: "notApplied".into(),
        suggest_remove: false,
        answered: false,
    }];

    let history = vec![
        MockBatch {
            id: "20261027-014100-7c2e".into(),
            applied_at: "2026-10-27T01:41:00Z".into(),
            restore_point: true,
            status: "applied".into(),
            changes: 2,
            in_effect: 2,
            undo_failed: 0,
            readable: true,
            tweaks: vec![
                MockHistoryTweak {
                    id: "shell.end-task".into(),
                    title: "End task on taskbar".into(),
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                },
                MockHistoryTweak {
                    id: "ai.click-to-do".into(),
                    title: "Click to Do off".into(),
                    changes: 1,
                    in_effect: 1,
                    undo_failed: 0,
                    stays_on_undo: false,
                    kept: 0,
                    undo_with: Vec::new(),
                },
            ],
            last_entry: Some(1),
            backup_folder: Some(r"C:\ProgramData\Zeroframe\Backups\20261027-014100-7c2e".into()),
        },
        MockBatch {
            id: "20261019-180455-09fa".into(),
            applied_at: "2026-10-19T18:04:55Z".into(),
            restore_point: false,
            status: "applied".into(),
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
        json!({
            "id": "network-throttling",
            "title": "Network throttling turned off",
            "severity": "harmful",
            "current": "NetworkThrottlingIndex = 0xFFFFFFFF",
            "recommended": "10",
            "explanation": "A popular tweak that measurably raises the network driver's (NDIS) DPC latency instead of lowering it.",
            "instructions": Value::Null,
            "sources": [{
                "label": "djdallmann GamingPCSetup: NetworkThrottlingIndex",
                "url": "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md",
            }],
            "fixable": true,
            "fixRequiresReboot": false,
            "fixDescription": "Restores the Windows default",
        }),
        json!({
            "id": "vulnerable-driver",
            "title": "Driver with a known security hole",
            "severity": "harmful",
            "current": "WinRing0x64.sys (installed)",
            "recommended": "Not installed",
            "explanation": "Lets any program read and write hardware and kernel memory; Microsoft Defender flags it as HackTool:Win32/Winring0.",
            "instructions": "Update or uninstall the fan/RGB utility that installed WinRing0x64.sys.",
            "sources": [{
                "label": "Microsoft Security Intelligence",
                "url": "https://www.microsoft.com/en-us/wdsi/threats",
            }],
            "fixable": false,
            "fixRequiresReboot": false,
            "fixDescription": Value::Null,
        }),
    ];

    let apps = vec![
        MockApp {
            tweak_id: Some("apps.clipchamp".into()),
            title: "Clipchamp".into(),
            description: "Microsoft video editor preinstalled with Windows 11.".into(),
            packages: vec!["Clipchamp.Clipchamp".into()],
            tier: Some("safe"),
            state: Some("notApplied".into()),
            guarded: false,
            reason: None,
            selected: true,
            rating: None,
            package: false,
        },
        MockApp {
            tweak_id: None,
            title: "Microsoft Edge & WebView2".into(),
            description: "System browser and WebView2 runtime required by Windows components."
                .into(),
            packages: vec![
                "Microsoft.MicrosoftEdge.Stable".into(),
                "Microsoft.EdgeWebView2Runtime".into(),
            ],
            tier: None,
            state: None,
            guarded: true,
            reason: Some("Zeroframe keeps Microsoft Edge and WebView2 installed.".into()),
            selected: false,
            rating: None,
            package: false,
        },
    ];

    let games = vec![MockGame {
        exe: "VALORANT-Win64-Shipping.exe".into(),
        display_name: "VALORANT".into(),
        running: false,
        actions: vec![
            (
                "power-plan-high".into(),
                "Switch to High Performance power plan while playing".into(),
                true,
            ),
            (
                "pause-indexing".into(),
                "Pause Windows Search indexing during match".into(),
                false,
            ),
        ],
    }];

    let checklist = vec![
        MockChecklistItem {
            id: "display.refresh-rate".into(),
            section: "display".into(),
            title: "Monitor running at native 240 Hz".into(),
            status: "ok",
            detected: Some("240 Hz on Fabrikam FX27G".into()),
            note: None,
            done: false,
            optional: false,
            why: "Matches frame pacing to the monitor's fastest scanout cycle.".into(),
            steps: vec!["Settings -> System -> Display -> Advanced display.".into()],
            sources: Vec::new(),
            tweak: None,
        },
        MockChecklistItem {
            id: "valorant.raw-input-buffer".into(),
            section: "valorant".into(),
            title: "Enable Raw Input Buffer in VALORANT".into(),
            status: "action",
            detected: Some("RawInputBuffer = False".into()),
            note: None,
            done: false,
            optional: false,
            why: "Reduces high-polling-rate mouse processing overhead in Unreal Engine.".into(),
            steps: vec![
                "Open VALORANT -> Settings -> General -> Mouse -> Raw Input Buffer: On.".into(),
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

    #[test]
    fn all_22_methods_and_4_events_work_with_contract_shapes() {
        let mock = MockRpcClient::new(MockConfig {
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });
        let events_rx = mock.subscribe_events();

        // 1. system.getInfo
        let info = mock.call_raw("system.getInfo", Value::Null).unwrap();
        assert_eq!(info["elevated"], true);
        assert!(info["os"]["caption"].is_string());

        // 2. system.restart
        assert_eq!(
            mock.call_raw("system.restart", Value::Null).unwrap(),
            Value::Null
        );

        // 3. tweaks.list
        let list = mock
            .call_raw("tweaks.list", json!({ "profile": "debloat" }))
            .unwrap();
        assert!(!list.as_array().unwrap().is_empty());

        // 4. tweaks.get
        let details = mock
            .call_raw("tweaks.get", json!({ "id": "ads.start-recommended" }))
            .unwrap();
        assert_eq!(details["id"], "ads.start-recommended");
        assert!(details["changes"].is_array());

        // 5. tweaks.select
        let sel = mock
            .call_raw(
                "tweaks.select",
                json!({ "id": "input.mouse-acceleration-off" }),
            )
            .unwrap();
        assert!(sel["alsoLeftOut"].is_array());

        // 6. plan.preview
        let preview = mock
            .call_raw(
                "plan.preview",
                json!({ "tweakIds": ["ads.start-recommended"] }),
            )
            .unwrap();
        assert_eq!(preview["items"].as_array().unwrap().len(), 1);

        // 7. plan.apply + apply.restorePoint / apply.progress / apply.finished events
        let started = mock
            .call_raw(
                "plan.apply",
                json!({ "tweakIds": ["ads.start-recommended"] }),
            )
            .unwrap();
        let batch_id = started["batchId"].as_str().unwrap().to_owned();
        let mut seen = Vec::new();
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            let name = ev.event.clone();
            seen.push(name.clone());
            if name == "apply.finished" {
                assert_eq!(ev.payload["batchId"], batch_id);
                assert_eq!(ev.payload["journaled"], true);
                break;
            }
        }
        assert!(seen.contains(&"apply.restorePoint".to_owned()));
        assert!(seen.contains(&"apply.progress".to_owned()));
        assert!(seen.contains(&"apply.finished".to_owned()));

        // 8-10. setup.preview / setup.answer / setup.apply
        let sp = mock.call_raw("setup.preview", Value::Null).unwrap();
        assert!(sp["choices"].is_array());
        let ans = mock
            .call_raw(
                "setup.answer",
                json!({ "remove": [], "keep": ["apps.snipping-tool"] }),
            )
            .unwrap();
        assert!(ans["alsoBack"].is_array());
        let sa = mock
            .call_raw("setup.apply", json!({ "skipRestorePoint": true }))
            .unwrap();
        assert!(sa["batchId"].is_string());
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            if ev.event == "apply.finished" {
                break;
            }
        }

        // 11-13. history.list / history.revert / history.revertAll + undo.finished
        let hist = mock.call_raw("history.list", Value::Null).unwrap();
        let first = &hist.as_array().unwrap()[0];
        let rev = mock
            .call_raw(
                "history.revert",
                json!({
                    "batchId": first["id"],
                    "lastEntry": first["lastEntry"],
                }),
            )
            .unwrap();
        assert!(rev["restored"].is_i64());
        let undo_ev = events_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(undo_ev.event, "undo.finished");

        let hist_after = mock.call_raw("history.list", Value::Null).unwrap();
        let active_extents: Vec<Value> = hist_after
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["inEffect"].as_i64().unwrap_or(0) > 0)
            .map(|b| json!({ "batchId": b["id"], "lastEntry": b["lastEntry"] }))
            .collect();
        let rev_all = mock
            .call_raw("history.revertAll", json!({ "batches": active_extents }))
            .unwrap();
        assert!(rev_all["restored"].as_i64().unwrap() >= 2);
        let _ = events_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // 14-15. scan.run / scan.fix
        let scan = mock.call_raw("scan.run", Value::Null).unwrap();
        assert!(!scan["findings"].as_array().unwrap().is_empty());
        let fix = mock
            .call_raw(
                "scan.fix",
                json!({ "findingIds": ["network-throttling"], "skipRestorePoint": true }),
            )
            .unwrap();
        assert!(fix["batchId"].is_string());
        let mut saw_scan_prefix = false;
        while let Ok(ev) = events_rx.recv_timeout(Duration::from_secs(2)) {
            if ev.event == "apply.progress"
                && ev.payload["tweakId"].as_str() == Some("scan.network-throttling")
            {
                saw_scan_prefix = true;
            }
            if ev.event == "apply.finished" {
                break;
            }
        }
        assert!(
            saw_scan_prefix,
            "scan.fix must emit scan.-prefixed step IDs"
        );

        // 16. changes.status
        let cs = mock.call_raw("changes.status", Value::Null).unwrap();
        assert!(cs["run"].is_object());

        // 17-18. apps.list / apps.setSelected
        let apps = mock.call_raw("apps.list", Value::Null).unwrap();
        assert_eq!(apps.as_array().unwrap().len(), 2);
        let _ = mock
            .call_raw(
                "apps.setSelected",
                json!({ "tweakId": "apps.clipchamp", "selected": false }),
            )
            .unwrap();

        // 19-20. games.list / games.setAction
        let games = mock.call_raw("games.list", Value::Null).unwrap();
        assert_eq!(games.as_array().unwrap().len(), 1);
        assert_eq!(
            mock.call_raw(
                "games.setAction",
                json!({
                    "exe": "VALORANT-Win64-Shipping.exe",
                    "actionId": "pause-indexing",
                    "enabled": true,
                }),
            )
            .unwrap(),
            Value::Null
        );

        // 21-22. checklist.list / checklist.setDone
        let cl = mock.call_raw("checklist.list", Value::Null).unwrap();
        assert_eq!(cl["canMark"], true);
        assert_eq!(
            mock.call_raw(
                "checklist.setDone",
                json!({ "id": "valorant.raw-input-buffer", "done": true }),
            )
            .unwrap(),
            Value::Null
        );
    }

    #[test]
    fn simulates_unelevated_and_restore_point_failure() {
        let unelev = MockRpcClient::new(MockConfig::unelevated());
        let err = unelev
            .call_raw(
                "plan.apply",
                json!({ "tweakIds": ["ads.start-recommended"] }),
            )
            .unwrap_err();
        assert_eq!(err.code, "needsAdmin");

        let rp_fail = MockRpcClient::new(MockConfig {
            simulate_restore_point_failure: true,
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });
        let rx = rp_fail.subscribe_events();
        let _ = rp_fail
            .call_raw(
                "plan.apply",
                json!({ "tweakIds": ["ads.start-recommended"] }),
            )
            .unwrap();
        let ev1 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ev1.event, "apply.restorePoint");
        let ev2 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ev2.event, "apply.finished");
        assert_eq!(ev2.payload["journaled"], false);
        assert!(ev2.payload["restorePointError"].is_string());
    }

    #[test]
    fn mock_host_parity_history_changed_checklist_disputed_and_apps_guards() {
        let mock = MockRpcClient::new(MockConfig {
            simulate_apply_delay: Duration::ZERO,
            ..MockConfig::default()
        });

        // 1) history.revert returns "historyChanged" on stale lastEntry.
        let err = mock
            .call_raw(
                "history.revert",
                json!({ "batchId": "20261027-014100-7c2e", "lastEntry": 99 }),
            )
            .unwrap_err();
        assert_eq!(err.code, "historyChanged");

        // 2) history.revertAll rejects duplicate batchIds with "invalidParams".
        let dup_err = mock
            .call_raw(
                "history.revertAll",
                json!({
                    "batches": [
                        { "batchId": "20261027-014100-7c2e", "lastEntry": 1 },
                        { "batchId": "20261027-014100-7c2e", "lastEntry": 1 }
                    ]
                }),
            )
            .unwrap_err();
        assert_eq!(dup_err.code, "invalidParams");

        // 3) history.revertAll rejects missing active batches with "historyChanged" without partial mutation.
        let missing_err = mock
            .call_raw(
                "history.revertAll",
                json!({
                    "batches": [
                        { "batchId": "20261027-014100-7c2e", "lastEntry": 1 }
                    ]
                }),
            )
            .unwrap_err();
        assert_eq!(missing_err.code, "historyChanged");
        // Verify batch 20261027-014100-7c2e was NOT reverted on preflight failure.
        let hist = mock.call_raw("history.list", Value::Null).unwrap();
        assert_eq!(hist[0]["inEffect"], 2);

        // 4) history.revertAll rejects mismatched lastEntry with "historyChanged".
        let mismatch_err = mock
            .call_raw(
                "history.revertAll",
                json!({
                    "batches": [
                        { "batchId": "20261027-014100-7c2e", "lastEntry": 0 },
                        { "batchId": "20261019-180455-09fa", "lastEntry": Value::Null }
                    ]
                }),
            )
            .unwrap_err();
        assert_eq!(mismatch_err.code, "historyChanged");

        // 5) checklist.list counts action+done as disputed (not fine), matching ChecklistCounts.Of.
        let before = mock.call_raw("checklist.list", Value::Null).unwrap();
        assert_eq!(before["counts"]["toChange"], 1);
        assert_eq!(before["counts"]["disputed"], 0);
        assert_eq!(before["counts"]["fine"], 1);

        mock.call_raw(
            "checklist.setDone",
            json!({ "id": "valorant.raw-input-buffer", "done": true }),
        )
        .unwrap();
        let after = mock.call_raw("checklist.list", Value::Null).unwrap();
        assert_eq!(after["counts"]["toChange"], 0);
        assert_eq!(after["counts"]["disputed"], 1);
        assert_eq!(after["counts"]["fine"], 1);

        // 6) apps.setSelected returns "invalidParams" on guarded app packages.
        let guarded_err = mock
            .call_raw(
                "apps.setSelected",
                json!({ "tweakId": "apps.package.Microsoft.MicrosoftEdge.Stable", "selected": true }),
            )
            .unwrap_err();
        assert_eq!(guarded_err.code, "invalidParams");

        // 7) apps.setSelected returns "busy" when changing is true.
        {
            mock.state.lock().unwrap().changing = true;
        }
        let busy_err = mock
            .call_raw(
                "apps.setSelected",
                json!({ "tweakId": "apps.clipchamp", "selected": false }),
            )
            .unwrap_err();
        assert_eq!(busy_err.code, "busy");
        {
            mock.state.lock().unwrap().changing = false;
        }
    }
}
