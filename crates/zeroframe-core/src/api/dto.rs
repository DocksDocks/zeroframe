//! In-process data transfer objects and event payloads shared by `zeroframe-core`
//! and its desktop/CLI callers.
//!
//! Field names, types, and `serde` attributes match the original JSON-RPC contract
//! so tests, fixtures, and persisted/serialized representations stay wire-compatible.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OsSummary {
    pub caption: String,
    pub display_version: Option<String>,
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CpuSummary {
    pub name: String,
    pub cores: i32,
    pub threads: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GpuSummary {
    pub name: String,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardSummary {
    pub name: String,
    pub bios: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisplaySummary {
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: f64,
    pub primary: bool,
    #[serde(rename = "virtual")]
    pub r#virtual: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VanguardReadiness {
    pub tpm: Option<bool>,
    pub secure_boot: Option<bool>,
    pub hvci: Option<bool>,
    pub service_installed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SystemInfo {
    pub os: OsSummary,
    pub cpu: Option<CpuSummary>,
    pub gpus: Vec<GpuSummary>,
    pub ram_gb: Option<i32>,
    pub board: Option<BoardSummary>,
    pub displays: Vec<DisplaySummary>,
    pub vanguard: VanguardReadiness,
    pub elevated: bool,
    pub other_account: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProfileId {
    Debloat,
    Competitive,
    Expert,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweaksListParams {
    pub profile: ProfileId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Measured,
    Recommended,
    Situational,
    Harmful,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tier {
    Safe,
    Moderate,
    Expert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VanguardStatus {
    Safe,
    Required,
    Risk,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakScope {
    Machine,
    User,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakState {
    Applied,
    NotApplied,
    Partial,
    NotApplicable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TweakSummary {
    pub id: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub evidence: Evidence,
    pub tier: Tier,
    pub vanguard: VanguardStatus,
    pub scope: TweakScope,
    pub requires_reboot: bool,
    pub state: TweakState,
    pub state_reason: Option<String>,
    pub profiles: Vec<String>,
    pub left_out: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdParams {
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpStatus {
    Satisfied,
    Pending,
    NotApplicable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TweakChange {
    pub kind: String,
    pub display: String,
    pub status: OpStatus,
    pub current: Option<String>,
    pub target: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Source {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TweakDetails {
    pub id: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub evidence: Evidence,
    pub tier: Tier,
    pub vanguard: VanguardStatus,
    pub scope: TweakScope,
    pub requires_reboot: bool,
    pub state: TweakState,
    pub state_reason: Option<String>,
    pub profiles: Vec<String>,
    pub changes: Vec<TweakChange>,
    pub evidence_note: String,
    pub undo_note: String,
    pub sources: Vec<Source>,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionChange {
    pub also_left_out: Vec<String>,
    pub also_back: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweakIdsParams {
    pub tweak_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackagePreview {
    pub name: String,
    pub publisher: String,
    pub source: String,
    pub current: String,
    pub target: String,
    pub expected: String,
    pub download: String,
    pub licence: String,
    pub restart: bool,
    pub may_restart: bool,
    pub stays_on_undo: bool,
    pub undo_note: String,
    pub disruption: Option<String>,
    pub close_first: Vec<String>,
    pub recheck: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    pub id: String,
    pub title: String,
    pub category: String,
    pub requires_reboot: bool,
    pub package: Option<PackagePreview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockerKind {
    KnownHole,
    InputFilter,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryIntegrityBlocker {
    pub file: String,
    pub what: String,
    pub kind: BlockerKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanPreview {
    pub items: Vec<PlanItem>,
    pub reboot_required: bool,
    pub added_dependencies: Vec<String>,
    pub warnings: Vec<String>,
    pub memory_integrity_blockers: Vec<MemoryIntegrityBlocker>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanApplyParams {
    pub tweak_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_restore_point: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<PlanItem>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyStarted {
    pub batch_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnknownTweak {
    pub id: String,
    pub title: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupChoice {
    pub id: String,
    pub title: String,
    pub category: String,
    pub loses: String,
    pub state: TweakState,
    pub suggest_remove: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupPreview {
    pub items: Vec<PlanItem>,
    pub reboot_required: bool,
    pub added_dependencies: Vec<String>,
    pub change_count: i32,
    pub already_applied: i32,
    pub not_applicable: i32,
    pub unknown: Vec<UnknownTweak>,
    pub warnings: Vec<String>,
    pub choices: Vec<SetupChoice>,
    pub memory_integrity_blockers: Vec<MemoryIntegrityBlocker>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupAnswerParams {
    pub remove: Vec<String>,
    pub keep: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupApplyParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_restore_point: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_users: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<PlanItem>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryStatus {
    Applied,
    Partial,
    Reverted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryTweak {
    pub id: String,
    pub title: String,
    pub changes: i32,
    pub in_effect: i32,
    pub undo_failed: i32,
    pub stays_on_undo: bool,
    pub kept: i32,
    pub undo_with: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryBatch {
    pub id: String,
    pub applied_at: String,
    pub restore_point: bool,
    pub status: HistoryStatus,
    pub changes: i32,
    pub in_effect: i32,
    pub undo_failed: i32,
    pub readable: bool,
    pub tweaks: Vec<HistoryTweak>,
    pub last_entry: Option<i32>,
    pub backup_folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertParams {
    pub batch_id: String,
    pub last_entry: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tweak_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeftOutTweak {
    pub id: String,
    pub title: String,
    pub category: String,
    pub back_with: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerRestartResult {
    pub restarted: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevertDependent {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevertSummary {
    pub restored: i32,
    pub errors: Vec<String>,
    pub left_out: Vec<LeftOutTweak>,
    pub explorer: Option<ExplorerRestartResult>,
    pub kept: Vec<String>,
    pub other_accounts: Vec<String>,
    pub reboot_required: bool,
    pub succeeded_dependents: Vec<RevertDependent>,
    pub failed_dependents: Vec<RevertDependent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertBatchExtent {
    pub batch_id: String,
    pub last_entry: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertAllParams {
    pub batches: Vec<RevertBatchExtent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Harmful,
    VanguardRisk,
    Placebo,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanFinding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub current: String,
    pub recommended: String,
    pub explanation: String,
    pub instructions: Option<String>,
    pub sources: Vec<Source>,
    pub fixable: bool,
    pub fix_requires_reboot: bool,
    pub fix_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanReport {
    pub findings: Vec<ScanFinding>,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFixParams {
    pub finding_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_restore_point: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<PlanItem>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakStepStatus {
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyProgress {
    pub batch_id: String,
    pub index: i32,
    pub total: i32,
    pub tweak_id: String,
    pub status: TweakStepStatus,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyFinished {
    pub batch_id: String,
    pub journaled: bool,
    pub restore_point_error: Option<String>,
    pub reboot_required: bool,
    pub error: Option<String>,
    pub explorer: Option<ExplorerRestartResult>,
    pub recheck: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunStatus {
    pub method: String,
    pub batch_id: String,
    pub tweak_ids: Vec<String>,
    pub finding_ids: Vec<String>,
    pub new_users: bool,
    pub skip_restore_point: bool,
    pub items: Vec<PlanItem>,
    pub restore_point: bool,
    pub progress: Vec<ApplyProgress>,
    pub finished: Option<ApplyFinished>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UndoStatus {
    pub batch_id: Option<String>,
    pub tweak_ids: Option<Vec<String>>,
    pub running: bool,
    pub summary: Option<RevertSummary>,
    pub error: Option<ChangeError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeStatus {
    pub run: Option<RunStatus>,
    pub undo: Option<UndoStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppRating {
    Safe,
    Optional,
    Unsafe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppEntry {
    pub tweak_id: Option<String>,
    pub title: String,
    pub description: String,
    pub packages: Vec<String>,
    pub tier: Option<Tier>,
    pub state: Option<TweakState>,
    pub guarded: bool,
    pub reason: Option<String>,
    pub selected: bool,
    pub rating: Option<AppRating>,
    pub package: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSelectedParams {
    pub tweak_id: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionAction {
    pub id: String,
    pub title: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GameProfile {
    pub exe: String,
    pub display_name: String,
    pub running: bool,
    pub session_actions: Vec<SessionAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetActionParams {
    pub exe: String,
    pub action_id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChecklistStatus {
    Ok,
    Action,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChecklistItem {
    pub id: String,
    pub section: String,
    pub title: String,
    pub status: ChecklistStatus,
    pub detected: Option<String>,
    pub note: Option<String>,
    pub done: bool,
    pub optional: bool,
    pub why: String,
    pub steps: Vec<String>,
    pub sources: Vec<Source>,
    pub tweak: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChecklistGame {
    pub id: String,
    pub name: String,
    pub account: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChecklistCounts {
    pub to_change: i32,
    pub optional: i32,
    pub disputed: i32,
    pub fine: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortHistory {
    pub recent_count: i32,
    pub month_count: i32,
    pub latest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChecklistReport {
    pub items: Vec<ChecklistItem>,
    pub games: Vec<ChecklistGame>,
    pub taken: String,
    pub counts: ChecklistCounts,
    pub can_mark: bool,
    pub port_history: Option<PortHistory>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDoneParams {
    pub id: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyRestorePoint {
    pub batch_id: String,
}

/// Events the backend pushes without a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "payload")]
pub enum BridgeEvent {
    #[serde(rename = "apply.progress")]
    ApplyProgress(ApplyProgress),
    #[serde(rename = "apply.restorePoint")]
    ApplyRestorePoint(ApplyRestorePoint),
    #[serde(rename = "apply.finished")]
    ApplyFinished(ApplyFinished),
    #[serde(rename = "undo.finished")]
    UndoFinished(UndoStatus),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_summary_serializes_virtual_keyword() {
        let display = DisplaySummary {
            name: "Monitor 1".to_string(),
            width: 2560,
            height: 1440,
            refresh_hz: 240.0,
            primary: true,
            r#virtual: false,
        };
        let json = serde_json::to_string(&display).expect("serialize");
        assert!(json.contains("\"virtual\":false"));
        let decoded: DisplaySummary = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, display);
    }

    #[test]
    fn bridge_event_round_trips_with_event_tag() {
        let event = BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
            batch_id: "b-1".to_string(),
        });
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains("\"event\":\"apply.restorePoint\""));
        let decoded: BridgeEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, event);
    }
}
