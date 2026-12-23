//! Journal entries, batches, summaries, store trait, and read-only / in-memory store helpers.
//! Faithful Rust port of `Zeroframe.Core/Engine/Journal.cs`.

use crate::catalog::selection::SelectionEdit;
use crate::model::{BatchKind, EntryStatus, Operation, UtcTime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Typed error returned by [`JournalStore::load_checked`], distinguishing an unreadable or
/// newer-version batch from a transient storage/SQLite failure (such as `SQLITE_BUSY` or I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchLoadError {
    /// The batch row exists, but its payload cannot be parsed by this version of Zeroframe.
    Unreadable(String),
    /// The backing store could not be opened or queried (e.g. `SQLITE_BUSY`, permissions, I/O).
    Storage(String),
}

impl fmt::Display for BatchLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(msg) | Self::Storage(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for BatchLoadError {}

/// One mutation and the state it replaced. Saved with status `Pending` before the change runs,
/// so a crash mid-apply still leaves enough to undo it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    /// Position within the batch; undo runs in descending order.
    pub seq: i32,
    pub tweak_id: String,
    pub op_index: i32,
    pub description: String,
    /// The exact operation that ran, so undo doesn't depend on the current catalog.
    pub operation: Operation,
    /// Serialized JSON snapshot from capture (or replaced by a recording handler).
    #[serde(default)]
    pub snapshot: Option<String>,
    pub at: UtcTime,
    pub status: EntryStatus,
    #[serde(default)]
    pub error: Option<String>,
}

impl JournalEntry {
    pub const fn needs_undo(&self) -> bool {
        matches!(
            self.status,
            EntryStatus::Pending | EntryStatus::Applied | EntryStatus::RevertFailed
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalBatch {
    pub id: String,
    pub created_at: UtcTime,
    pub machine: String,
    pub user_name: String,
    #[serde(default)]
    pub restore_point: Option<String>,
    /// What the run added to the saved selection; `None` when it added nothing or in older batches.
    #[serde(default)]
    pub selection: Option<SelectionEdit>,
    /// `BatchKind::Tweaks` in batches older versions wrote.
    #[serde(default)]
    pub kind: BatchKind,
    /// The game session a `BatchKind::Session` batch belongs to; `None` for the other kinds.
    #[serde(default)]
    pub session_id: Option<String>,
    /// SID of the account that made the batch, whose profile its per-user changes are in.
    #[serde(default)]
    pub user_sid: Option<String>,
    #[serde(default)]
    pub undo_order: i64,
    #[serde(default)]
    pub entries: Vec<JournalEntry>,
}

/// Summary of one persisted batch.
///
/// - `total`: entries that took effect (excluding `EntryStatus::RolledBack`).
/// - `active`: entries still in effect (`Pending`, `Applied`, or `RevertFailed`).
/// - `failed`: entries in `Failed` or `RevertFailed`.
/// - `last_entry`: highest `seq` in the batch, or `-1` when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    pub id: String,
    pub created_at: UtcTime,
    pub machine: String,
    pub user_name: String,
    #[serde(default)]
    pub restore_point: Option<String>,
    #[serde(default)]
    pub kind: BatchKind,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub user_sid: Option<String>,
    pub total: i32,
    pub active: i32,
    pub failed: i32,
    pub last_entry: i32,
}

/// A tweak with changes still in effect, grouped across batches (newest batch first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedTweak {
    pub tweak_id: String,
    pub batches: Vec<String>,
    pub entries: Vec<JournalEntry>,
}

pub trait JournalStore: Send + Sync {
    fn create_batch(&self, batch: &JournalBatch) -> Result<(), String>;

    /// Inserts the entry, or updates its status, error, and snapshot when it already exists.
    fn save_entry(&self, batch_id: &str, entry: &JournalEntry) -> Result<(), String>;

    fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String>;

    /// Loads a batch while distinguishing format/deserialization errors
    /// ([`BatchLoadError::Unreadable`]) from transient storage failures ([`BatchLoadError::Storage`]).
    fn load_checked(&self, batch_id: &str) -> Result<Option<JournalBatch>, BatchLoadError> {
        self.load(batch_id).map_err(BatchLoadError::Unreadable)
    }

    /// The `BatchKind::Tweaks` batches, newest first (`undo_order DESC`).
    fn list(&self) -> Result<Vec<BatchSummary>, String>;

    /// Batches of one kind, newest first; when `session_id` is `Some`, only that session's.
    fn list_of(
        &self,
        kind: BatchKind,
        session_id: Option<&str>,
    ) -> Result<Vec<BatchSummary>, String> {
        if kind == BatchKind::Tweaks && session_id.is_none() {
            self.list()
        } else {
            Ok(Vec::new())
        }
    }

    /// Active `(tweak_id, operation)` pairs across `BatchKind::Tweaks` batches, newest batch first.
    fn in_effect(&self) -> Result<Vec<(String, Operation)>, String> {
        let mut out = Vec::new();
        for summary in self.list()? {
            if summary.active == 0 {
                continue;
            }
            if let Ok(Some(batch)) = self.load(&summary.id) {
                for entry in batch.entries {
                    if entry.needs_undo() {
                        out.push((entry.tweak_id, entry.operation));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Links legacy batches without a `user_sid` that match the current user name.
    fn adopt_current_user(&self) -> Result<(), String> {
        Ok(())
    }

    /// Resource keys claimed by open game sessions.
    fn session_claims(&self) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }

    /// `false` for a store that doesn't read the journal (e.g. unelevated CLI or unopened DB):
    /// its empty lists don't mean Zeroframe made nothing.
    fn can_read(&self) -> bool {
        true
    }
}

/// Every tweak with changes still in effect, in the order of its newest batch; batches that
/// can't be read are skipped and returned in the second element of the tuple.
pub fn in_effect_tweaks(store: &dyn JournalStore) -> (Vec<AppliedTweak>, Vec<String>) {
    let summaries = match store.list() {
        Ok(list) => list,
        Err(_) => return (Vec::new(), Vec::new()),
    };
    let mut applied: Vec<AppliedTweak> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();

    for summary in summaries.into_iter().filter(|b| b.active > 0) {
        let batch = match store.load(&summary.id) {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(_) => {
                skipped.push(summary.id);
                continue;
            }
        };
        for entry in batch.entries.into_iter().filter(|e| e.needs_undo()) {
            let idx = if let Some(&idx) = by_id.get(&entry.tweak_id) {
                idx
            } else {
                let idx = applied.len();
                by_id.insert(entry.tweak_id.clone(), idx);
                applied.push(AppliedTweak {
                    tweak_id: entry.tweak_id.clone(),
                    batches: Vec::new(),
                    entries: Vec::new(),
                });
                idx
            };
            let tweak = &mut applied[idx];
            if !tweak.batches.iter().any(|b| b == &summary.id) {
                tweak.batches.push(summary.id.clone());
            }
            tweak.entries.push(entry);
        }
    }

    (applied, skipped)
}

/// A journal wrapper that refuses writes. Wraps an optional backing store to preserve `can_read`
/// without risking mutations; [`ReadOnlyJournal::empty`] has no backing store (`can_read() == false`).
#[derive(Clone, Default)]
pub struct ReadOnlyJournal {
    inner: Option<Arc<dyn JournalStore>>,
}

impl ReadOnlyJournal {
    pub fn empty() -> Self {
        Self { inner: None }
    }

    pub fn wrap(store: Arc<dyn JournalStore>) -> Self {
        Self { inner: Some(store) }
    }
}

impl JournalStore for ReadOnlyJournal {
    fn create_batch(&self, _batch: &JournalBatch) -> Result<(), String> {
        Err("This engine only reads state.".to_string())
    }

    fn save_entry(&self, _batch_id: &str, _entry: &JournalEntry) -> Result<(), String> {
        Err("This engine only reads state.".to_string())
    }

    fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String> {
        match &self.inner {
            Some(s) => s.load(batch_id),
            None => Ok(None),
        }
    }

    fn load_checked(&self, batch_id: &str) -> Result<Option<JournalBatch>, BatchLoadError> {
        match &self.inner {
            Some(s) => s.load_checked(batch_id),
            None => Ok(None),
        }
    }

    fn list(&self) -> Result<Vec<BatchSummary>, String> {
        match &self.inner {
            Some(s) => s.list(),
            None => Ok(Vec::new()),
        }
    }

    fn list_of(
        &self,
        kind: BatchKind,
        session_id: Option<&str>,
    ) -> Result<Vec<BatchSummary>, String> {
        match &self.inner {
            Some(s) => s.list_of(kind, session_id),
            None => Ok(Vec::new()),
        }
    }

    fn in_effect(&self) -> Result<Vec<(String, Operation)>, String> {
        match &self.inner {
            Some(s) => s.in_effect(),
            None => Ok(Vec::new()),
        }
    }

    fn adopt_current_user(&self) -> Result<(), String> {
        Ok(())
    }

    fn session_claims(&self) -> Result<BTreeSet<String>, String> {
        match &self.inner {
            Some(s) => s.session_claims(),
            None => Ok(BTreeSet::new()),
        }
    }

    fn can_read(&self) -> bool {
        self.inner.as_ref().is_some_and(|s| s.can_read())
    }
}

#[derive(Debug, Default)]
struct MemoryJournalState {
    batches: Vec<JournalBatch>,
    claims: BTreeSet<String>,
    next_undo_order: i64,
    can_read: bool,
    unreadable_batches: BTreeSet<String>,
    storage_error_batches: BTreeSet<String>,
}

/// Thread-safe in-memory [`JournalStore`] for unit tests.
#[derive(Debug)]
pub struct MemoryJournalStore {
    state: Mutex<MemoryJournalState>,
}

impl Default for MemoryJournalStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryJournalStore {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MemoryJournalState {
                batches: Vec::new(),
                claims: BTreeSet::new(),
                next_undo_order: 1,
                can_read: true,
                unreadable_batches: BTreeSet::new(),
                storage_error_batches: BTreeSet::new(),
            }),
        }
    }

    pub fn with_claims(claims: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let store = Self::new();
        store.set_claims(claims);
        store
    }

    pub fn set_claims(&self, claims: impl IntoIterator<Item = impl Into<String>>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.claims = claims.into_iter().map(Into::into).collect();
    }

    pub fn set_can_read(&self, can_read: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.can_read = can_read;
    }

    pub fn mark_unreadable(&self, batch_id: impl Into<String>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.unreadable_batches.insert(batch_id.into());
    }

    pub fn mark_storage_error(&self, batch_id: impl Into<String>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.storage_error_batches.insert(batch_id.into());
    }

    fn summarize(batch: &JournalBatch) -> BatchSummary {
        let mut total = 0i32;
        let mut active = 0i32;
        let mut failed = 0i32;
        let mut last_entry = -1i32;
        for entry in &batch.entries {
            if entry.status != EntryStatus::RolledBack {
                total += 1;
            }
            if entry.needs_undo() {
                active += 1;
            }
            if matches!(
                entry.status,
                EntryStatus::Failed | EntryStatus::RevertFailed
            ) {
                failed += 1;
            }
            if entry.seq > last_entry {
                last_entry = entry.seq;
            }
        }
        BatchSummary {
            id: batch.id.clone(),
            created_at: batch.created_at,
            machine: batch.machine.clone(),
            user_name: batch.user_name.clone(),
            restore_point: batch.restore_point.clone(),
            kind: batch.kind,
            session_id: batch.session_id.clone(),
            user_sid: batch.user_sid.clone(),
            total,
            active,
            failed,
            last_entry,
        }
    }
}

impl JournalStore for MemoryJournalStore {
    fn create_batch(&self, batch: &JournalBatch) -> Result<(), String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.batches.iter().any(|b| b.id == batch.id) {
            return Err(format!("Batch '{}' already exists.", batch.id));
        }
        let mut stored = batch.clone();
        if stored.undo_order == 0 {
            stored.undo_order = guard.next_undo_order;
            guard.next_undo_order += 1;
        } else if stored.undo_order >= guard.next_undo_order {
            guard.next_undo_order = stored.undo_order + 1;
        }
        stored.entries.sort_by_key(|e| e.seq);
        guard.batches.push(stored);
        Ok(())
    }

    fn save_entry(&self, batch_id: &str, entry: &JournalEntry) -> Result<(), String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let batch = guard
            .batches
            .iter_mut()
            .find(|b| b.id == batch_id)
            .ok_or_else(|| format!("Batch '{batch_id}' not found."))?;
        if let Some(existing) = batch.entries.iter_mut().find(|e| e.seq == entry.seq) {
            existing.status = entry.status;
            existing.error = entry.error.clone();
            existing.snapshot = entry.snapshot.clone();
        } else {
            batch.entries.push(entry.clone());
            batch.entries.sort_by_key(|e| e.seq);
        }
        Ok(())
    }

    fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String> {
        self.load_checked(batch_id).map_err(|e| e.to_string())
    }

    fn load_checked(&self, batch_id: &str) -> Result<Option<JournalBatch>, BatchLoadError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.storage_error_batches.contains(batch_id) {
            return Err(BatchLoadError::Storage(format!(
                "SQLite error 5: database is locked while loading batch '{batch_id}'."
            )));
        }
        if guard.unreadable_batches.contains(batch_id) {
            return Err(BatchLoadError::Unreadable(format!(
                "Batch '{batch_id}' could not be read."
            )));
        }
        Ok(guard.batches.iter().find(|b| b.id == batch_id).cloned())
    }

    fn list(&self) -> Result<Vec<BatchSummary>, String> {
        self.list_of(BatchKind::Tweaks, None)
    }

    fn list_of(
        &self,
        kind: BatchKind,
        session_id: Option<&str>,
    ) -> Result<Vec<BatchSummary>, String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut matching: Vec<&JournalBatch> = guard
            .batches
            .iter()
            .filter(|b| {
                b.kind == kind
                    && match session_id {
                        Some(sid) => b.session_id.as_deref() == Some(sid),
                        None => true,
                    }
            })
            .collect();
        matching.sort_by_key(|a| std::cmp::Reverse(a.undo_order));
        Ok(matching.into_iter().map(Self::summarize).collect())
    }

    fn session_claims(&self) -> Result<BTreeSet<String>, String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.claims.clone())
    }

    fn can_read(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.can_read
    }
}
