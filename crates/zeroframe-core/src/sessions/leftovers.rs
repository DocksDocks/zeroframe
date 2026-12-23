//! Detection and cleanup of leftover game session and pause-test batches.
//! Faithful Rust port of `Zeroframe.Core/Sessions/SessionLeftovers.cs`.

use crate::engine::{
    BatchSummary, ChangeDiagnostic, ChangeEvent, ChangeEventKind, ChangeLog, ChangeMessage,
    ChangeOutcome, ChangeRunKind, JournalStore, RevertOptions, RevertResult, TweakEngine,
};
use crate::model::{BatchKind, Clock, SystemClock};
use crate::platform::BootInfo;
use crate::sessions::lease_hold::LeaseHold;
use crate::sessions::store::{SessionEndReason, SessionRow, SessionStore};
use crate::storage::change_lease::{
    ChangeLease, EXPIRY as LEASE_EXPIRY, LeasePurpose, LeaseRequest, LeaseResult,
};
use std::collections::BTreeMap;

/// Outcome of [`SessionLeftovers::undo_all`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverUndo {
    /// Changes undone.
    pub restored: usize,
    /// Changes whose undo failed (still in the journal for a later try).
    pub errors: Vec<String>,
    /// Changes someone made since, left as they are.
    pub kept: Vec<String>,
    /// Why nothing was undone (another change is running); `None` when the undo ran.
    pub refused: Option<String>,
}

/// What game sessions and the Windows Update pause test left on with nobody to undo it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionLeftovers {
    /// Game sessions never ended.
    pub sessions: Vec<SessionRow>,
    /// Session and pause-test batches with changes still on, newest first.
    pub batches: Vec<BatchSummary>,
}

impl SessionLeftovers {
    /// The Windows service that runs game sessions.
    pub const SERVICE_NAME: &'static str = "Zeroframe";

    pub fn any(&self) -> bool {
        !self.sessions.is_empty() || !self.batches.is_empty()
    }

    pub fn find(
        journal: &dyn JournalStore,
        sessions: &dyn SessionStore,
        lease: &ChangeLease,
        boot: &dyn BootInfo,
    ) -> Result<Self, String> {
        let test_running = Self::test_running(lease, boot)?;
        let mut batches = journal.list_of(BatchKind::Session, None)?;
        if !test_running {
            batches.extend(journal.list_of(BatchKind::Probe, None)?);
        }
        batches.retain(|b| b.active > 0);
        batches.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        let open_sessions = sessions.open_sessions()?;
        Ok(Self {
            sessions: open_sessions,
            batches,
        })
    }

    /// True if a pause test holds the change lease now. A lease last renewed before Windows
    /// started is a test the restart ended: it no longer runs, whatever its expiry says.
    pub fn test_running(lease: &ChangeLease, boot: &dyn BootInfo) -> Result<bool, String> {
        let held = lease.current().map_err(|e| e.to_string())?;
        let Some(info) = held else {
            return Ok(false);
        };
        if info.purpose != LeasePurpose::Probe {
            return Ok(false);
        }
        let last_boot = boot.last_boot_up_time().map_err(|e| e.to_string())?;
        Ok((info.expires_at - LEASE_EXPIRY) >= last_boot)
    }

    /// Undoes every batch found, newest first, leaving values someone changed since as they are,
    /// then ends each session with nothing left on as `reason`.
    #[allow(clippy::too_many_arguments)]
    pub fn undo_all(
        &self,
        engine: &TweakEngine,
        sessions: &dyn SessionStore,
        lease: &ChangeLease,
        reason: SessionEndReason,
        clock: Option<&dyn Clock>,
        mut log: Option<&mut dyn FnMut(&str)>,
        change_log: Option<&dyn ChangeLog>,
    ) -> Result<LeftoverUndo, String> {
        let req = LeaseRequest::new("leftovers", LeasePurpose::Revert, Vec::new());
        let owner = match lease.try_acquire(&req).map_err(|e| e.to_string())? {
            LeaseResult::Acquired(owner) => owner,
            _ => {
                return Ok(LeftoverUndo {
                    restored: 0,
                    errors: Vec::new(),
                    kept: Vec::new(),
                    refused: Some(LeaseHold::BUSY.to_string()),
                });
            }
        };

        let mut restored = 0usize;
        let mut errors = Vec::new();
        let mut kept = Vec::new();
        let mut session_undo: Option<BTreeMap<String, SessionUndoSummary>> =
            change_log.map(|_| BTreeMap::new());
        let mut change_log_unavailable = false;

        for summary in &self.batches {
            let Some(mut batch) = engine.journal().load(&summary.id)? else {
                continue;
            };
            if let Some(ref mut cb) = log {
                let label = if batch.kind == BatchKind::Probe {
                    "the Windows Update pause test"
                } else {
                    "game session"
                };
                cb(&format!("Undoing {label} batch {}", batch.id));
            }
            let opts = RevertOptions {
                tweak_ids: None,
                session_undo: true,
                skip_changed: true,
                deadline: None,
                run_kind: if batch.kind == BatchKind::Probe {
                    ChangeRunKind::Probe
                } else {
                    ChangeRunKind::SessionEnd
                },
                run_id: batch.session_id.clone(),
            };
            let result = match log {
                Some(ref mut cb) => {
                    let mut forward = |msg: &str| cb(msg);
                    engine.revert(&mut batch, &opts, Some(&mut forward))?
                }
                None => engine.revert(&mut batch, &opts, None)?,
            };
            restored += result.restored;
            errors.extend(result.errors.iter().cloned());
            kept.extend(result.kept.iter().cloned());

            if let (Some(map), BatchKind::Session, Some(sid)) =
                (&mut session_undo, batch.kind, &batch.session_id)
            {
                map.entry(sid.clone()).or_default().add(&result);
            }
            let _ = owner.renew();
        }

        let default_clock = SystemClock;
        let now = clock.unwrap_or(&default_clock).now_utc();
        for session in &self.sessions {
            let remaining = engine
                .journal()
                .list_of(BatchKind::Session, Some(&session.id))?;
            if remaining.iter().all(|b| b.active == 0) {
                sessions.close(&session.id, reason, now)?;
                if let (Some(sink), Some(map)) = (change_log, &session_undo) {
                    let summary = map.get(&session.id).copied().unwrap_or_default();
                    write_session_ended(sink, &mut change_log_unavailable, &session.id, summary);
                }
            }
        }

        drop(owner);
        Ok(LeftoverUndo {
            restored,
            errors,
            kept,
            refused: None,
        })
    }
}

fn write_session_ended(
    change_log: &dyn ChangeLog,
    unavailable: &mut bool,
    session_id: &str,
    undo: SessionUndoSummary,
) {
    if *unavailable {
        return;
    }
    let event = ChangeEvent {
        batch_id: None,
        batch_kind: Some(BatchKind::Session),
        run_kind: ChangeRunKind::SessionEnd,
        event: ChangeEventKind::SessionEnded,
        status: undo.outcome(),
        tweak_id: None,
        diagnostic: ChangeDiagnostic::new(undo.message(), None),
        duration: None,
        run_id: Some(session_id.to_string()),
    };
    if !change_log.try_write(&event) {
        *unavailable = true;
    }
}

/// Count-only closure diagnostics matching `SessionUndoSummary` in C#.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SessionUndoSummary {
    restored: bool,
    kept: bool,
    partial: bool,
    not_reached: usize,
}

impl SessionUndoSummary {
    fn add(&mut self, result: &RevertResult) {
        self.restored |= result.restored > 0;
        self.kept |= !result.kept.is_empty();
        self.partial |= !result.errors.is_empty()
            || !result.other_accounts.is_empty()
            || !result.failed_dependents.is_empty()
            || result.not_reached > 0;
        self.not_reached += result.not_reached;
    }

    const fn outcome(self) -> ChangeOutcome {
        if self.partial {
            ChangeOutcome::Partial
        } else if self.kept && !self.restored {
            ChangeOutcome::Kept
        } else {
            ChangeOutcome::Succeeded
        }
    }

    const fn message(self) -> ChangeMessage {
        match self.outcome() {
            ChangeOutcome::Partial => ChangeMessage::SessionPartial,
            ChangeOutcome::Kept => ChangeMessage::SessionKept,
            _ if self.kept => ChangeMessage::SessionEndedWithKeeps,
            _ => ChangeMessage::SessionEnded,
        }
    }
}
