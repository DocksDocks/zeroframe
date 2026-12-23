//! Operation handler trait, evaluation/apply/restore outcomes, registry-write tracking,
//! restore checkpoints, and handler dispatch registry.
//! Faithful Rust port of `Zeroframe.Core/Engine/OperationHandler.cs`.

use crate::engine::journal::{JournalEntry, JournalStore};
use crate::model::{Clock, OpStatus, Operation};
use crate::platform::{PlatformContext, PlatformError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The live state of one operation: whether it is already in effect, and how to show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpEval {
    pub status: OpStatus,
    pub current: String,
    pub target: String,
    #[serde(default)]
    pub note: Option<String>,
}

impl OpEval {
    pub fn not_applicable(reason: impl Into<String>) -> Self {
        Self {
            status: OpStatus::NotApplicable,
            current: "-".to_string(),
            target: "-".to_string(),
            note: Some(reason.into()),
        }
    }

    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            status: OpStatus::Unknown,
            current: "?".to_string(),
            target: "-".to_string(),
            note: Some(reason.into()),
        }
    }

    pub fn of(
        satisfied: bool,
        current: impl Into<String>,
        target: impl Into<String>,
        note: Option<String>,
    ) -> Self {
        Self {
            status: if satisfied {
                OpStatus::Satisfied
            } else {
                OpStatus::Pending
            },
            current: current.into(),
            target: target.into(),
            note,
        }
    }

    pub fn current_str(&self) -> &str {
        &self.current
    }

    pub fn target_str(&self) -> &str {
        &self.target
    }
}

/// Outcome returned by [`OperationHandler::apply`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppliedChange {
    /// Replacement snapshot to journal (e.g. what a recording handler actually wrote/installed).
    /// `None` leaves Capture's snapshot as saved.
    pub snapshot: Option<String>,
    /// The change takes effect after a restart of Windows, whatever the tweak says.
    pub restart_needed: bool,
}

impl AppliedChange {
    pub const fn simple() -> Self {
        Self {
            snapshot: None,
            restart_needed: false,
        }
    }

    pub fn new(snapshot: Option<String>, restart_needed: bool) -> Self {
        Self {
            snapshot,
            restart_needed,
        }
    }
}

/// Outcome returned by [`OperationHandler::restore`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestoreOutcome {
    /// Undoing the change takes a restart of Windows to finish.
    pub restart_needed: bool,
    /// Why undo left the change in place on purpose; `None` when it was undone.
    pub kept: Option<String>,
    /// Replacement snapshot to journal (e.g. that undo kept the change); `None` leaves it.
    pub snapshot: Option<String>,
}

impl RestoreOutcome {
    pub const fn restored() -> Self {
        Self {
            restart_needed: false,
            kept: None,
            snapshot: None,
        }
    }

    pub fn kept(reason: impl Into<String>) -> Self {
        Self {
            restart_needed: false,
            kept: Some(reason.into()),
            snapshot: None,
        }
    }
}

/// Typed failure returned by [`OperationHandler`] methods, covering ordinary failures,
/// `OperationSkippedException` ([`Self::Skipped`]), and `RecordedFailureException`
/// ([`Self::RecordedFailure`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerError {
    Failed(String),
    Skipped(String),
    RecordedFailure {
        message: String,
        snapshot: Option<String>,
    },
}

impl HandlerError {
    pub fn fatal(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    pub fn skipped(reason: impl Into<String>) -> Self {
        Self::Skipped(reason.into())
    }

    pub fn recorded(message: impl Into<String>, snapshot: Option<String>) -> Self {
        Self::RecordedFailure {
            message: message.into(),
            snapshot,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Failed(m) | Self::Skipped(m) | Self::RecordedFailure { message: m, .. } => m,
        }
    }

    pub const fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped(_))
    }

    pub fn recorded_snapshot(&self) -> Option<&str> {
        match self {
            Self::RecordedFailure { snapshot, .. } => snapshot.as_deref(),
            _ => None,
        }
    }
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for HandlerError {}

impl From<PlatformError> for HandlerError {
    fn from(err: PlatformError) -> Self {
        match err {
            PlatformError::Skipped(reason) => Self::Skipped(reason),
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Owned snapshot of tracked registry writes for inspection or serialization.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryWritesState {
    pub written: BTreeSet<String>,
    pub undone: BTreeSet<String>,
    pub inexact: BTreeSet<String>,
}

/// The registry writes one change made in a run, by target (a device, an adapter, a value, or an
/// app's marker key, as [`crate::engine::registry_backup`] names them; [`Self::WHOLE`] for a
/// change with one), and which of them an undo took back. Targets compare ASCII case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryWrites {
    written: BTreeSet<String>,
    undone: BTreeSet<String>,
    inexact: BTreeSet<String>,
}

impl RegistryWrites {
    /// The target of a change that has only one: written when its Apply returns, taken back when its Restore does.
    pub const WHOLE: &'static str = "";

    /// Not a target: the change as a whole, as a note about it, in the backup while any of its writes is in effect.
    pub const ANY: &'static str = "*";

    /// The keys a write made, as a target of their own.
    pub fn keys_of(target: &str) -> String {
        format!("{target}|keys")
    }

    pub fn new() -> Self {
        Self::default()
    }

    fn norm(target: &str) -> String {
        target.to_ascii_lowercase()
    }

    /// The change wrote the target in the registry.
    pub fn wrote(&mut self, target: impl AsRef<str>) {
        self.written.insert(Self::norm(target.as_ref()));
    }

    /// No undo can put the target back exactly (e.g. writes a driver default where no value was).
    pub fn inexact(&mut self, target: impl AsRef<str>) {
        self.inexact.insert(Self::norm(target.as_ref()));
    }

    pub fn is_inexact(&self, target: &str) -> bool {
        self.inexact.contains(&Self::norm(target))
    }

    /// The undo took the target's write back, as soon as it did.
    pub fn undid(&mut self, target: impl AsRef<str>) {
        self.undone.insert(Self::norm(target.as_ref()));
    }

    /// An undo took the target's write back.
    pub fn undone(&self, target: &str) -> bool {
        self.undone.contains(&Self::norm(target))
    }

    /// The change wrote the target (any target for [`Self::ANY`]), whatever an undo did since.
    pub fn written(&self, target: &str) -> bool {
        if target == Self::ANY {
            !self.written.is_empty()
        } else {
            self.written.contains(&Self::norm(target))
        }
    }

    /// The change wrote the target (any target for [`Self::ANY`]) and no undo took the write back.
    pub fn in_effect(&self, target: &str) -> bool {
        if target == Self::ANY {
            self.written.iter().any(|t| !self.undone.contains(t))
        } else {
            let key = Self::norm(target);
            self.written.contains(&key) && !self.undone.contains(&key)
        }
    }

    /// Takes the accumulated tracking state, leaving `self` empty.
    pub fn take_state(&mut self) -> RegistryWritesState {
        RegistryWritesState {
            written: std::mem::take(&mut self.written),
            undone: std::mem::take(&mut self.undone),
            inexact: std::mem::take(&mut self.inexact),
        }
    }
}

/// Lets a recording handler durably replace its current entry's snapshot before changing the PC.
pub trait RestoreCheckpoint: Send {
    /// Saves `snapshot` without changing the entry's status. A failed save leaves the prior
    /// snapshot in memory and returns `Err`.
    fn save(&mut self, snapshot: &str) -> Result<(), String>;
}

/// [`RestoreCheckpoint`] bound to an active [`JournalStore`] and [`JournalEntry`].
pub struct JournalRestoreCheckpoint<'a> {
    journal: &'a dyn JournalStore,
    batch_id: &'a str,
    entry: &'a mut JournalEntry,
    last_error: Option<String>,
}

impl<'a> JournalRestoreCheckpoint<'a> {
    pub fn new(
        journal: &'a dyn JournalStore,
        batch_id: &'a str,
        entry: &'a mut JournalEntry,
    ) -> Self {
        Self {
            journal,
            batch_id,
            entry,
            last_error: None,
        }
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }
}

impl RestoreCheckpoint for JournalRestoreCheckpoint<'_> {
    fn save(&mut self, snapshot: &str) -> Result<(), String> {
        let previous = self.entry.snapshot.clone();
        self.entry.snapshot = Some(snapshot.to_owned());
        if let Err(err) = self.journal.save_entry(self.batch_id, self.entry) {
            self.entry.snapshot = previous;
            self.last_error = Some(err.clone());
            return Err(err);
        }
        Ok(())
    }
}

/// Stateless, thread-safe handler for one [`Operation`] variant.
pub trait OperationHandler: Send + Sync {
    fn kind(&self) -> &'static str;
    fn describe(&self, op: &Operation) -> String;
    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval;

    /// Records the exact prior state that [`Self::restore`] needs as JSON. Called right before
    /// [`Self::apply`]; returning `Err` refuses the change before it is journaled.
    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        clock: &dyn Clock,
    ) -> Result<String, HandlerError>;

    /// Applies the operation. Handlers with [`Self::journals_in_session`] returning `true` invoke
    /// `journal_cb` once inside their writing session after verification and before writing.
    fn apply(
        &self,
        op: &Operation,
        captured_snapshot: &str,
        ctx: &PlatformContext,
        clock: &dyn Clock,
        writes: Option<&mut RegistryWrites>,
        journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError>;

    /// Restores the prior state captured in `snapshot`.
    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        clock: &dyn Clock,
        writes: Option<&mut RegistryWrites>,
        checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError>;

    fn is_install_operation(&self) -> bool {
        false
    }

    fn journals_in_session(&self, _op: &Operation) -> bool {
        false
    }

    fn is_replayable(&self) -> bool {
        false
    }

    fn replay(
        &self,
        _op: &Operation,
        _snapshot: &str,
        _ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<bool, HandlerError> {
        Err(HandlerError::fatal("Not replayable"))
    }

    /// Whether the journaled change is still ours for `RevertOptions::skip_changed`.
    /// Default matches C#'s fallback when a handler doesn't implement `IOwnershipCheck`:
    /// `evaluate(op, ctx).status` is `Satisfied` or `Unknown`.
    fn is_still_ours(&self, op: &Operation, _snapshot: &str, ctx: &PlatformContext) -> bool {
        matches!(
            self.evaluate(op, ctx).status,
            OpStatus::Satisfied | OpStatus::Unknown
        )
    }

    /// Returns the ownership token embedded in a power plan description when applicable.
    fn plan_token(&self, _op: &Operation, _ctx: &PlatformContext) -> Option<String> {
        None
    }
}

/// True for operations whose handler implements fine-grained [`RegistryWrites`] reporting
/// (`IReportsRegistryWrites` in C#). Handlers not in this set count as a single
/// [`RegistryWrites::WHOLE`] write made when `apply` returns and undone when `restore` returns
/// without keeping the change.
pub const fn op_reports_registry_writes(op: &Operation) -> bool {
    matches!(
        op,
        Operation::Registry { .. }
            | Operation::Service { .. }
            | Operation::NetAdapterProperty { .. }
            | Operation::MsiMode
            | Operation::OneDriveUninstall
            | Operation::AppxRemove { .. }
            | Operation::UpdatePause { .. }
    )
}

/// Lookup table of [`OperationHandler`] implementations keyed by `Operation::kind()`.
pub struct HandlerSet {
    handlers: BTreeMap<&'static str, Box<dyn OperationHandler>>,
}

impl HandlerSet {
    pub fn new(handlers: Vec<Box<dyn OperationHandler>>) -> Self {
        let mut map = BTreeMap::new();
        for handler in handlers {
            map.insert(handler.kind(), handler);
        }
        Self { handlers: map }
    }

    /// Creates the default handler set containing all 28 built-in operation handlers.
    pub fn create_default() -> Self {
        Self::new(crate::engine::handlers::register_all())
    }

    pub fn for_op(&self, op: &Operation) -> Result<&dyn OperationHandler, String> {
        let kind = op.kind();
        self.handlers
            .get(kind)
            .map(|h| h.as_ref())
            .ok_or_else(|| format!("No handler for operation kind {kind}."))
    }

    pub fn for_kind(&self, kind: &str) -> Option<&dyn OperationHandler> {
        self.handlers.get(kind).map(|h| h.as_ref())
    }

    pub fn handles(&self, kind: &str) -> bool {
        self.handlers.contains_key(kind)
    }

    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}
