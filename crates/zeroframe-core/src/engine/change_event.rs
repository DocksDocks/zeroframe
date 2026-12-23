//! Best-effort diagnostic change event types and sink trait.
//! Faithful Rust port of `Zeroframe.Core/Engine/ChangeLog.cs` and the message catalog from `JsonChangeLog.cs`.

use crate::model::{BatchKind, Duration};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeProcess {
    Cli,
    App,
    Service,
}

impl ChangeProcess {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::App => "app",
            Self::Service => "service",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRunKind {
    Setup,
    Apply,
    Revert,
    ScanFix,
    SessionStart,
    SessionEnd,
    Probe,
    DriftRestore,
}

impl ChangeRunKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Apply => "apply",
            Self::Revert => "revert",
            Self::ScanFix => "scanFix",
            Self::SessionStart => "sessionStart",
            Self::SessionEnd => "sessionEnd",
            Self::Probe => "probe",
            Self::DriftRestore => "driftRestore",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeEventKind {
    Apply,
    Tweak,
    Revert,
    RestorePoint,
    EngineException,
    SessionStarted,
    SessionEnded,
    SessionRecovered,
    SessionInterrupted,
    Drift,
}

impl ChangeEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Tweak => "tweak",
            Self::Revert => "revert",
            Self::RestorePoint => "restorePoint",
            Self::EngineException => "engineException",
            Self::SessionStarted => "sessionStarted",
            Self::SessionEnded => "sessionEnded",
            Self::SessionRecovered => "sessionRecovered",
            Self::SessionInterrupted => "sessionInterrupted",
            Self::Drift => "drift",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeOutcome {
    Succeeded,
    Skipped,
    Failed,
    Partial,
    Aborted,
    Kept,
    Cancelled,
    Adopted,
    Interrupted,
}

impl ChangeOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::Partial => "partial",
            Self::Aborted => "aborted",
            Self::Kept => "kept",
            Self::Cancelled => "cancelled",
            Self::Adopted => "adopted",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeWriteStatus {
    Written,
    Unavailable,
    UnsafePath,
    TimedOut,
}

/// Authored diagnostic categories only; there is deliberately no raw message or exception parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeMessage {
    Completed,
    TweakFailed,
    TweakSkipped,
    TweakWarning,
    RestorePointCreated,
    RestorePointFailed,
    RestorePointSkipped,
    ApplyAborted,
    ApplyPartial,
    RevertPartial,
    RevertKept,
    RevertCompletedWithKeeps,
    StateMayBePartial,
    SessionStarted,
    SessionAdopted,
    SessionEnded,
    SessionPartial,
    SessionKept,
    SessionEndedWithKeeps,
    SessionInterrupted,
    ProbeCleanupFailed,
    DriftReapplied,
    DriftFailed,
    DriftKept,
    DriftSkipped,
}

impl ChangeMessage {
    /// Fixed authored diagnostic text written into `changes.jsonl`.
    pub const fn text(self) -> &'static str {
        match self {
            Self::Completed => "The change completed.",
            Self::TweakFailed => "The tweak failed.",
            Self::TweakSkipped => "The tweak was skipped.",
            Self::TweakWarning => {
                "The tweak completed, but some new-account changes were not made; see History for details."
            }
            Self::RestorePointCreated => "The restore point was created.",
            Self::RestorePointFailed => "The restore point could not be created.",
            Self::RestorePointSkipped => "A restore point was not requested.",
            Self::ApplyAborted => {
                "The apply stopped because the required restore point could not be created."
            }
            Self::ApplyPartial => "Some tweaks failed.",
            Self::RevertPartial => "Some changes still need undo; see History for details.",
            Self::RevertKept => "Changes were intentionally kept; see History for details.",
            Self::RevertCompletedWithKeeps => {
                "Undo completed; some changes were intentionally kept. See History for details."
            }
            Self::StateMayBePartial => "The change could not be recorded; state may be partial.",
            Self::SessionStarted => "The game session started.",
            Self::SessionAdopted => "The game session was adopted without reapplying changes.",
            Self::SessionEnded => "The game session closed.",
            Self::SessionPartial => {
                "The game session closed; some session changes still need undo. See History."
            }
            Self::SessionKept => {
                "The game session closed; changes were intentionally kept. See History."
            }
            Self::SessionEndedWithKeeps => {
                "The game session closed; undo completed with some changes intentionally kept. See History."
            }
            Self::SessionInterrupted => {
                "The game session was interrupted; any remaining changes will be checked at the next start."
            }
            Self::ProbeCleanupFailed => "The pause-test undo could not be completed.",
            Self::DriftReapplied => "The recorded change was reapplied.",
            Self::DriftFailed => "The recorded change could not be reapplied; see History.",
            Self::DriftKept => "The current setting was intentionally kept.",
            Self::DriftSkipped => "The recorded change was not reapplied.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeDiagnostic {
    pub message: ChangeMessage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<i32>,
}

impl ChangeDiagnostic {
    pub const fn new(message: ChangeMessage, error_code: Option<i32>) -> Self {
        Self {
            message,
            error_code,
        }
    }
}

/// A terminal diagnostic outcome without operation values, snapshots, or personal details.
/// `batch_id` can identify an attempted batch that was never persisted. `run_id` correlates
/// only a session or one global undo invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEvent {
    pub batch_id: Option<String>,
    pub batch_kind: Option<BatchKind>,
    pub run_kind: ChangeRunKind,
    pub event: ChangeEventKind,
    pub status: ChangeOutcome,
    pub tweak_id: Option<String>,
    pub diagnostic: ChangeDiagnostic,
    pub duration: Option<Duration>,
    pub run_id: Option<String>,
}

/// A best-effort diagnostic sink. The undo journal, not this log, determines what needs restoration.
pub trait ChangeLog: Send + Sync {
    /// Returns `true` when the event was written, or `false` when the sink is unavailable and
    /// callers should suppress further diagnostic writes for the current run.
    fn try_write(&self, event: &ChangeEvent) -> bool;
}

/// Discard-all [`ChangeLog`] implementation.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopChangeLog;

impl ChangeLog for NoopChangeLog {
    fn try_write(&self, _event: &ChangeEvent) -> bool {
        true
    }
}

/// In-memory [`ChangeLog`] for unit tests.
#[derive(Debug, Default)]
pub struct MemoryChangeLog {
    events: Mutex<Vec<ChangeEvent>>,
}

impl MemoryChangeLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> Vec<ChangeEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl ChangeLog for MemoryChangeLog {
    fn try_write(&self, event: &ChangeEvent) -> bool {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event.clone());
        true
    }
}
