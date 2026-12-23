//! Change lease holder with 30-second background renewal thread, conflict retry loop,
//! and `HeldJournal` wrapper implementing `JournalStore`.
//! Faithful Rust port of `Zeroframe.Core/Sessions/LeaseHold.cs`.

use crate::engine::journal::{BatchSummary, JournalBatch, JournalEntry, JournalStore};
use crate::engine::tweak_engine::SESSION_HOLDS;
use crate::model::{BatchKind, Clock, Operation, SystemClock, Tweak, UtcTime};
use crate::sessions::catalog::{SessionCatalog, SessionResources};
use crate::sessions::store::{SessionStore, SqliteSessionStore};
use crate::storage::change_lease::{
    ChangeLease, ChangeLeaseOwner, LeasePurpose, LeaseRequest, LeaseResult, RENEW_EVERY,
};
use crate::storage::database::ZeroframeDatabase;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// Error returned when an app or CLI run cannot start now because another change holds the lease
/// or a game session is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRefusedError {
    pub message: String,
    /// True when waiting for a game session to end rather than for another change.
    pub session_open: bool,
}

impl ChangeRefusedError {
    pub fn new(message: impl Into<String>, session_open: bool) -> Self {
        Self {
            message: message.into(),
            session_open,
        }
    }
}

impl fmt::Display for ChangeRefusedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ChangeRefusedError {}

const LOST_MESSAGE: &str = "The change lease metadata was lost or changed; refusing further changes. Close this run and try again.";

struct LeaseInner {
    owner: Option<ChangeLeaseOwner>,
    last_renewed_utc: UtcTime,
    last_renewed_instant: Instant,
    disposed: bool,
    lost: bool,
}

struct SharedLease {
    holder: String,
    clock: Arc<dyn Clock>,
    state: Mutex<LeaseInner>,
    stop_cv: Condvar,
}

impl SharedLease {
    fn renew(&self) {
        let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed || inner.lost {
            return;
        }
        let Some(owner) = inner.owner.as_ref() else {
            inner.lost = true;
            return;
        };
        match owner.renew() {
            Ok(true) => {
                inner.last_renewed_utc = self.clock.now_utc();
                inner.last_renewed_instant = Instant::now();
            }
            Ok(false) | Err(_) => {
                // Never panic on background renewal; refuse further journal work instead.
                inner.lost = true;
            }
        }
    }

    fn ensure_owned(&self) -> Result<(), String> {
        let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disposed {
            return Err("The change lease has been released.".to_string());
        }
        if inner.lost {
            return Err(LOST_MESSAGE.to_string());
        }
        let now_utc = self.clock.now_utc();
        let utc_backwards = now_utc < inner.last_renewed_utc;
        let utc_due = now_utc
            .duration_since(inner.last_renewed_utc)
            .is_some_and(|d| d >= RENEW_EVERY);
        let mono_due = inner.last_renewed_instant.elapsed() >= RENEW_EVERY;
        let needs_renewal = utc_backwards || utc_due || mono_due;

        let Some(owner) = inner.owner.as_ref() else {
            inner.lost = true;
            return Err(LOST_MESSAGE.to_string());
        };

        let owned = if needs_renewal {
            match owner.renew() {
                Ok(true) => {
                    inner.last_renewed_utc = now_utc;
                    inner.last_renewed_instant = Instant::now();
                    true
                }
                Ok(false) | Err(_) => false,
            }
        } else {
            owner.verify_owned().unwrap_or(false)
        };

        if !owned {
            inner.lost = true;
            return Err(LOST_MESSAGE.to_string());
        }
        Ok(())
    }
}

/// Holds the exclusive [`ChangeLeaseOwner`] for an app or CLI run, renewing it every 30 seconds
/// on a background thread until dropped.
pub struct LeaseHold {
    shared: Arc<SharedLease>,
    held: BTreeSet<String>,
    why: BTreeMap<String, String>,
    undo: BTreeMap<String, String>,
    renew_thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for LeaseHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeaseHold")
            .field("holder", &self.shared.holder)
            .field("held", &self.held)
            .finish()
    }
}

impl LeaseHold {
    pub const BUSY: &'static str = "Another Zeroframe change is running; try again when it ends.";
    pub const UNDO_EVERYTHING_WAITS: &'static str =
        "Close the game first: undo everything waits until the game session ends.";
    pub const INSTALLS_WAIT: &'static str =
        "Close the game first: installs wait until the game session ends.";

    fn start(
        owner: ChangeLeaseOwner,
        held: BTreeSet<String>,
        why: BTreeMap<String, String>,
        undo: BTreeMap<String, String>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let holder = owner.holder().to_string();
        let now_utc = clock.now_utc();
        let shared = Arc::new(SharedLease {
            holder,
            clock,
            state: Mutex::new(LeaseInner {
                owner: Some(owner),
                last_renewed_utc: now_utc,
                last_renewed_instant: Instant::now(),
                disposed: false,
                lost: false,
            }),
            stop_cv: Condvar::new(),
        });

        let bg = Arc::clone(&shared);
        let renew_thread = thread::Builder::new()
            .name("zeroframe-lease-renew".to_string())
            .spawn(move || {
                loop {
                    let should_stop = {
                        let guard = bg.state.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.disposed || guard.lost {
                            true
                        } else {
                            let (guard, _) = bg
                                .stop_cv
                                .wait_timeout(guard, RENEW_EVERY)
                                .unwrap_or_else(|e| e.into_inner());
                            guard.disposed || guard.lost
                        }
                    };
                    if should_stop {
                        break;
                    }
                    bg.renew();
                }
            })
            .ok();

        Self {
            shared,
            held,
            why,
            undo,
            renew_thread,
        }
    }

    /// The immutable name of this acquisition; never replaced by reacquisition.
    pub fn holder(&self) -> &str {
        &self.shared.holder
    }

    /// Resource keys held by an open game session and excluded from this run's lease.
    pub fn held_keys(&self) -> &BTreeSet<String> {
        &self.held
    }

    /// Acquires a lease for applying `tweaks` (including Windows Update pause keys when any tweak installs).
    pub fn apply(
        database: Arc<ZeroframeDatabase>,
        holder: &str,
        tweaks: &[Tweak],
        clock: Option<Arc<dyn Clock>>,
    ) -> Result<Self, ChangeRefusedError> {
        let clock = clock.unwrap_or_else(|| Arc::new(SystemClock));
        let installs: Vec<&Tweak> = tweaks
            .iter()
            .filter(|t| t.operations.iter().any(Operation::is_install_operation))
            .collect();
        let mut keys = SessionResources::keys(tweaks.iter().flat_map(|t| t.operations.iter()));
        if !installs.is_empty()
            && let Some(pause_action) =
                SessionCatalog::default_catalog().action(SessionCatalog::UPDATE_PAUSE)
        {
            keys.extend(SessionResources::keys(pause_action.ops.iter()));
        }

        let (owner, mut held) = take(
            Arc::clone(&database),
            holder,
            LeasePurpose::Apply,
            &keys,
            Arc::clone(&clock),
        )?;

        let mut why = BTreeMap::new();
        for tweak in tweaks {
            if let Some(msg) = named(tweak.operations.iter(), &held) {
                why.insert(tweak.id.clone(), msg);
            }
        }
        if !installs.is_empty() {
            let store = SqliteSessionStore::with_clock(Arc::clone(&database), Arc::clone(&clock));
            let open = match store.open_sessions() {
                Ok(rows) => !rows.is_empty(),
                Err(err) => {
                    owner.release();
                    return Err(ChangeRefusedError::new(err, false));
                }
            };
            if open {
                for install in installs {
                    held.extend(SessionResources::keys(install.operations.iter()));
                    why.insert(install.id.clone(), Self::INSTALLS_WAIT.to_string());
                }
            }
        }

        Ok(Self::start(owner, held, why, BTreeMap::new(), clock))
    }

    /// Acquires a lease for undoing `entries`.
    pub fn revert(
        database: Arc<ZeroframeDatabase>,
        holder: &str,
        entries: &[JournalEntry],
        clock: Option<Arc<dyn Clock>>,
    ) -> Result<Self, ChangeRefusedError> {
        let clock = clock.unwrap_or_else(|| Arc::new(SystemClock));
        let keys = SessionResources::keys(entries.iter().map(|e| &e.operation));
        let (owner, held) = take(
            database,
            holder,
            LeasePurpose::Revert,
            &keys,
            Arc::clone(&clock),
        )?;

        let mut undo = BTreeMap::new();
        for entry in entries {
            if let Some(msg) = named(std::iter::once(&entry.operation), &held) {
                undo.entry(format!("{}: {SESSION_HOLDS}", entry.description))
                    .or_insert_with(|| format!("{}: {msg}", entry.description));
            }
        }

        Ok(Self::start(owner, held, BTreeMap::new(), undo, clock))
    }

    /// Acquires a lease for undoing everything, which waits until any open game session ends.
    pub fn revert_all(
        database: Arc<ZeroframeDatabase>,
        holder: &str,
        clock: Option<Arc<dyn Clock>>,
    ) -> Result<Self, ChangeRefusedError> {
        let clock = clock.unwrap_or_else(|| Arc::new(SystemClock));
        let empty = BTreeSet::new();
        let (owner, held) = take(
            database,
            holder,
            LeasePurpose::RevertAll,
            &empty,
            Arc::clone(&clock),
        )?;
        Ok(Self::start(
            owner,
            held,
            BTreeMap::new(),
            BTreeMap::new(),
            clock,
        ))
    }

    /// Wraps `store` in a [`HeldJournal`] that verifies lease ownership on writes and unions
    /// `store.session_claims()` with this hold's deferred keys.
    pub fn journal(&self, store: Arc<dyn JournalStore>) -> Result<Arc<dyn JournalStore>, String> {
        self.shared.ensure_owned()?;
        Ok(Arc::new(HeldJournal {
            store,
            held: self.held.clone(),
            shared: Arc::clone(&self.shared),
        }))
    }

    /// Translates `SESSION_HOLDS` step messages to name the session actions holding the tweak.
    pub fn explain(&self, tweak_id: &str, message: Option<&str>) -> Option<String> {
        match message {
            Some(m) if m == SESSION_HOLDS => self
                .why
                .get(tweak_id)
                .cloned()
                .or_else(|| Some(m.to_string())),
            Some(m) => Some(m.to_string()),
            None => None,
        }
    }

    /// Translates an undo error string to name the session actions holding that entry.
    pub fn explain_undo(&self, error: &str) -> String {
        self.undo
            .get(error)
            .cloned()
            .unwrap_or_else(|| error.to_string())
    }

    /// Triggers an immediate metadata renewal (also run every 30s on the background thread).
    pub fn renew(&self) {
        self.shared.renew();
    }
}

impl Drop for LeaseHold {
    fn drop(&mut self) {
        {
            let mut inner = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            inner.disposed = true;
            self.shared.stop_cv.notify_all();
        }
        if let Some(handle) = self.renew_thread.take() {
            let _ = handle.join();
        }
        let owner = {
            let mut inner = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            inner.owner.take()
        };
        if let Some(owner) = owner {
            owner.release();
        }
    }
}

/// Conflict retry loop: each `Conflict` leaves its keys out of the next request, guaranteed to terminate.
fn take(
    database: Arc<ZeroframeDatabase>,
    holder: &str,
    purpose: LeasePurpose,
    keys: &BTreeSet<String>,
    clock: Arc<dyn Clock>,
) -> Result<(ChangeLeaseOwner, BTreeSet<String>), ChangeRefusedError> {
    let lease = ChangeLease::with_clock(database, clock);
    let mut held = BTreeSet::new();
    loop {
        let remaining: Vec<String> = keys
            .iter()
            .filter(|k| !held.contains(k.as_str()))
            .cloned()
            .collect();
        let req = LeaseRequest::new(holder, purpose, remaining);
        match lease.try_acquire(&req) {
            Ok(LeaseResult::Conflict(conflict_keys)) => {
                let before = held.len();
                held.extend(conflict_keys);
                if held.len() == before {
                    // Defensive guard against infinite loop if a backend ever repeats empty/same conflicts.
                    return Err(ChangeRefusedError::new(LeaseHold::BUSY, false));
                }
            }
            Ok(LeaseResult::Acquired(owner)) => return Ok((owner, held)),
            Ok(LeaseResult::SessionOpen) => {
                return Err(ChangeRefusedError::new(
                    LeaseHold::UNDO_EVERYTHING_WAITS,
                    true,
                ));
            }
            Ok(LeaseResult::Busy { .. }) => {
                return Err(ChangeRefusedError::new(LeaseHold::BUSY, false));
            }
            Err(err) => {
                return Err(ChangeRefusedError::new(err.to_string(), false));
            }
        }
    }
}

/// `"Close the game first"`, naming the session actions on the held keys of `ops`; `None` when none overlap.
fn named<'a>(
    ops: impl IntoIterator<Item = &'a Operation>,
    held: &BTreeSet<String>,
) -> Option<String> {
    if held.is_empty() {
        return None;
    }
    let keys: BTreeSet<String> = SessionResources::keys(ops)
        .into_iter()
        .filter(|k| held.contains(k))
        .collect();
    if keys.is_empty() {
        return None;
    }
    let actions: Vec<&str> = SessionCatalog::default_catalog()
        .actions()
        .iter()
        .filter(|a| {
            SessionResources::keys(a.ops.iter())
                .iter()
                .any(|k| keys.contains(k))
        })
        .map(|a| a.title.as_str())
        .collect();
    if actions.is_empty() {
        None
    } else {
        Some(format!(
            "Close the game first: a game session is using this ({}).",
            actions.join(", ")
        ))
    }
}

/// [`JournalStore`] wrapper that verifies continuous lease ownership before every write and
/// exposes keys held by open game sessions.
pub struct HeldJournal {
    store: Arc<dyn JournalStore>,
    held: BTreeSet<String>,
    shared: Arc<SharedLease>,
}

impl JournalStore for HeldJournal {
    fn create_batch(&self, batch: &JournalBatch) -> Result<(), String> {
        self.shared.ensure_owned()?;
        self.store.create_batch(batch)
    }

    fn save_entry(&self, batch_id: &str, entry: &JournalEntry) -> Result<(), String> {
        self.shared.ensure_owned()?;
        self.store.save_entry(batch_id, entry)
    }

    fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String> {
        self.store.load(batch_id)
    }

    fn load_checked(
        &self,
        batch_id: &str,
    ) -> Result<Option<JournalBatch>, crate::engine::journal::BatchLoadError> {
        self.store.load_checked(batch_id)
    }

    fn list(&self) -> Result<Vec<BatchSummary>, String> {
        self.store.list()
    }

    fn list_of(
        &self,
        kind: BatchKind,
        session_id: Option<&str>,
    ) -> Result<Vec<BatchSummary>, String> {
        self.store.list_of(kind, session_id)
    }

    fn in_effect(&self) -> Result<Vec<(String, Operation)>, String> {
        self.store.in_effect()
    }

    fn adopt_current_user(&self) -> Result<(), String> {
        self.store.adopt_current_user()
    }

    fn session_claims(&self) -> Result<BTreeSet<String>, String> {
        self.shared.ensure_owned()?;
        let mut claims = self.store.session_claims()?;
        claims.extend(self.held.iter().cloned());
        Ok(claims)
    }

    fn can_read(&self) -> bool {
        self.store.can_read()
    }
}
