//! SQLite-backed journal store for tweak batches, entries, user SID adoption, and session claims.
//!
//! Pure-Rust port of `Zeroframe.Core/Storage/SqliteJournalStore.cs`.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::catalog::selection::SelectionEdit;
use crate::engine::journal::{
    BatchLoadError, BatchSummary, JournalBatch, JournalEntry, JournalStore,
};
use crate::model::{BatchKind, EntryStatus, Operation, UtcTime};
use crate::storage::database::ZeroframeDatabase;
use crate::storage::sqlite_trait::{SqliteConnection, SqliteValue};

const UPDATE_ENTRY_SQL: &str = "UPDATE journal_entry SET status = ?3, error = ?4, snapshot = ?5 \
                                WHERE batch_id = ?1 AND seq = ?2;";

const UPSERT_ENTRY_SQL: &str = "INSERT INTO journal_entry \
    (batch_id, seq, tweak_id, op_index, description, operation, snapshot, at, status, error) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
    ON CONFLICT (batch_id, seq) DO UPDATE SET \
      status = excluded.status, error = excluded.error, snapshot = excluded.snapshot;";

/// Formats a UTC timestamp in .NET round-trip ISO-8601 `"O"` format (sorts chronologically as text).
pub fn format_utc(value: UtcTime) -> String {
    value.to_iso8601_o()
}

/// Parses an ISO-8601 UTC timestamp stored in SQLite.
pub fn parse_utc(value: &str) -> Result<UtcTime, String> {
    UtcTime::parse_iso8601(value).map_err(|e| e.to_string())
}

/// Converts a [`BatchKind`] to its camelCase SQLite text representation.
pub const fn batch_kind_to_str(kind: BatchKind) -> &'static str {
    match kind {
        BatchKind::Tweaks => "tweaks",
        BatchKind::Session => "session",
        BatchKind::Probe => "probe",
    }
}

/// Parses a [`BatchKind`] from SQLite text (case-insensitive).
pub fn parse_batch_kind(value: &str) -> Result<BatchKind, String> {
    if value.eq_ignore_ascii_case("tweaks") {
        Ok(BatchKind::Tweaks)
    } else if value.eq_ignore_ascii_case("session") {
        Ok(BatchKind::Session)
    } else if value.eq_ignore_ascii_case("probe") {
        Ok(BatchKind::Probe)
    } else {
        Err(format!("Unknown batch kind '{value}'"))
    }
}

/// Converts an [`EntryStatus`] to its camelCase SQLite text representation.
pub const fn entry_status_to_str(status: EntryStatus) -> &'static str {
    match status {
        EntryStatus::Pending => "pending",
        EntryStatus::Applied => "applied",
        EntryStatus::Failed => "failed",
        EntryStatus::Reverted => "reverted",
        EntryStatus::RevertFailed => "revertFailed",
        EntryStatus::RolledBack => "rolledBack",
    }
}

/// Parses an [`EntryStatus`] from SQLite text (case-insensitive).
pub fn parse_entry_status(value: &str) -> Result<EntryStatus, String> {
    if value.eq_ignore_ascii_case("pending") {
        Ok(EntryStatus::Pending)
    } else if value.eq_ignore_ascii_case("applied") {
        Ok(EntryStatus::Applied)
    } else if value.eq_ignore_ascii_case("failed") {
        Ok(EntryStatus::Failed)
    } else if value.eq_ignore_ascii_case("reverted") {
        Ok(EntryStatus::Reverted)
    } else if value.eq_ignore_ascii_case("revertFailed") {
        Ok(EntryStatus::RevertFailed)
    } else if value.eq_ignore_ascii_case("rolledBack") {
        Ok(EntryStatus::RolledBack)
    } else {
        Err(format!("Unknown journal entry status '{value}'"))
    }
}

/// SQLite implementation of [`JournalStore`].
#[derive(Debug, Clone)]
pub struct SqliteJournalStore {
    db: Arc<ZeroframeDatabase>,
}

impl SqliteJournalStore {
    pub fn new(db: Arc<ZeroframeDatabase>) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &Arc<ZeroframeDatabase> {
        &self.db
    }

    /// Links legacy batches with `user_sid IS NULL` matching `user_name` (Unicode case-insensitive)
    /// to `sid`. Returns how many batches were updated.
    pub fn adopt_user(&self, user_name: &str, sid: &str) -> Result<usize, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        let rows = conn
            .query_rows(
                "SELECT id, user_name FROM batch WHERE user_sid IS NULL;",
                &[],
            )
            .map_err(|e| e.to_string())?;

        let target_lower = user_name.to_lowercase();
        let mut ids = Vec::new();
        for row in rows {
            let id = row.get_string(0).map_err(|e| e.to_string())?;
            let row_user = row.get_string(1).map_err(|e| e.to_string())?;
            // Windows compares account names case-insensitively across Unicode (e.g. "JOSÉ" == "josé"),
            // whereas SQLite NOCASE only folds ASCII A-Z.
            if row_user.to_lowercase() == target_lower {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(0);
        }

        let ids_json = serde_json::to_string(&ids).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE batch SET user_sid = ?1 \
             WHERE user_sid IS NULL AND id IN (SELECT value FROM json_each(?2));",
            &[SqliteValue::from(sid), SqliteValue::from(ids_json)],
        )
        .map_err(|e| e.to_string())
    }
}

impl JournalStore for SqliteJournalStore {
    fn create_batch(&self, batch: &JournalBatch) -> Result<(), String> {
        let selection_json = batch
            .selection
            .as_ref()
            .map(serde_json::to_string_pretty)
            .transpose()
            .map_err(|e| format!("Failed to serialize batch selection: {e}"))?;

        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.begin_immediate().map_err(|e| e.to_string())?;

        let outcome = (|| -> Result<(), String> {
            conn.execute(
                "INSERT INTO batch \
                 (id, created_at, machine, user_name, restore_point, selection, kind, session_id, user_sid) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9);",
                &[
                    SqliteValue::from(batch.id.as_str()),
                    SqliteValue::from(format_utc(batch.created_at)),
                    SqliteValue::from(batch.machine.as_str()),
                    SqliteValue::from(batch.user_name.as_str()),
                    SqliteValue::from(batch.restore_point.as_deref()),
                    SqliteValue::from(selection_json.as_deref()),
                    SqliteValue::from(batch_kind_to_str(batch.kind)),
                    SqliteValue::from(batch.session_id.as_deref()),
                    SqliteValue::from(batch.user_sid.as_deref()),
                ],
            )
            .map_err(|e| e.to_string())?;

            for entry in &batch.entries {
                save_entry_on(conn.as_mut(), &batch.id, entry)?;
            }
            Ok(())
        })();

        match outcome {
            Ok(()) => conn.commit().map_err(|e| e.to_string()),
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn save_entry(&self, batch_id: &str, entry: &JournalEntry) -> Result<(), String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        save_entry_on(conn.as_mut(), batch_id, entry)
    }

    fn load(&self, batch_id: &str) -> Result<Option<JournalBatch>, String> {
        self.load_checked(batch_id).map_err(|e| e.to_string())
    }

    fn load_checked(&self, batch_id: &str) -> Result<Option<JournalBatch>, BatchLoadError> {
        let mut conn = self
            .db
            .open_connection()
            .map_err(|e| BatchLoadError::Storage(e.to_string()))?;
        let batch_rows = conn
            .query_rows(
                "SELECT id, created_at, machine, user_name, restore_point, selection, kind, \
                        session_id, user_sid, undo_order \
                 FROM batch WHERE id = ?1;",
                &[SqliteValue::from(batch_id)],
            )
            .map_err(|e| BatchLoadError::Storage(e.to_string()))?;

        let Some(row) = batch_rows.first() else {
            return Ok(None);
        };

        let id = row
            .get_string(0)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let created_at = parse_utc(
            &row.get_string(1)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?,
        )
        .map_err(BatchLoadError::Unreadable)?;
        let machine = row
            .get_string(2)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let user_name = row
            .get_string(3)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let restore_point = row
            .get_opt_string(4)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let selection: Option<SelectionEdit> = match row
            .get_opt_string(5)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?
        {
            Some(json) => Some(serde_json::from_str(&json).map_err(|e| {
                BatchLoadError::Unreadable(format!(
                    "Batch {batch_id} has invalid selection JSON: {e}"
                ))
            })?),
            None => None,
        };
        let kind = parse_batch_kind(
            &row.get_string(6)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?,
        )
        .map_err(BatchLoadError::Unreadable)?;
        let session_id = row
            .get_opt_string(7)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let user_sid = row
            .get_opt_string(8)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
        let undo_order = row
            .get_i64(9)
            .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;

        let entry_rows = conn
            .query_rows(
                "SELECT seq, tweak_id, op_index, description, operation, snapshot, at, status, error \
                 FROM journal_entry WHERE batch_id = ?1 ORDER BY seq;",
                &[SqliteValue::from(batch_id)],
            )
            .map_err(|e| BatchLoadError::Storage(e.to_string()))?;

        let mut entries = Vec::with_capacity(entry_rows.len());
        for erow in entry_rows {
            let seq = erow
                .get_i32(0)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
            let tweak_id = erow
                .get_string(1)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
            let op_index = erow
                .get_i32(2)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
            let description = erow
                .get_string(3)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
            let op_json = erow
                .get_string(4)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;
            let operation: Operation = serde_json::from_str(&op_json).map_err(|e| {
                BatchLoadError::Unreadable(format!(
                    "Batch {batch_id} entry {seq} has invalid operation JSON: {e}"
                ))
            })?;
            let snapshot = match erow
                .get_opt_string(5)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?
            {
                Some(snap_json) => {
                    let _: serde::de::IgnoredAny =
                        serde_json::from_str(&snap_json).map_err(|e| {
                            BatchLoadError::Unreadable(format!(
                                "Batch {batch_id} entry {seq} has invalid snapshot JSON: {e}"
                            ))
                        })?;
                    Some(snap_json)
                }
                None => None,
            };
            let at = parse_utc(
                &erow
                    .get_string(6)
                    .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?,
            )
            .map_err(BatchLoadError::Unreadable)?;
            let status = parse_entry_status(
                &erow
                    .get_string(7)
                    .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?,
            )
            .map_err(BatchLoadError::Unreadable)?;
            let error = erow
                .get_opt_string(8)
                .map_err(|e| BatchLoadError::Unreadable(e.to_string()))?;

            entries.push(JournalEntry {
                seq,
                tweak_id,
                op_index,
                description,
                operation,
                snapshot,
                at,
                status,
                error,
            });
        }

        Ok(Some(JournalBatch {
            id,
            created_at,
            machine,
            user_name,
            restore_point,
            selection,
            kind,
            session_id,
            user_sid,
            undo_order,
            entries,
        }))
    }

    fn list(&self) -> Result<Vec<BatchSummary>, String> {
        self.list_of(BatchKind::Tweaks, None)
    }

    fn list_of(
        &self,
        kind: BatchKind,
        session_id: Option<&str>,
    ) -> Result<Vec<BatchSummary>, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        let rows = conn
            .query_rows(
                "SELECT b.id, b.created_at, b.machine, b.user_name, b.restore_point, \
                        b.kind, b.session_id, b.user_sid, \
                        count(e.seq) FILTER (WHERE e.status <> 'rolledBack'), \
                        count(e.seq) FILTER (WHERE e.status IN ('pending', 'applied', 'revertFailed')), \
                        count(e.seq) FILTER (WHERE e.status IN ('failed', 'revertFailed')), \
                        COALESCE(MAX(e.seq), -1) \
                 FROM batch AS b \
                 LEFT JOIN journal_entry AS e ON e.batch_id = b.id \
                 WHERE b.kind = ?1 AND (?2 IS NULL OR b.session_id = ?2) \
                 GROUP BY b.id \
                 ORDER BY b.undo_order DESC;",
                &[
                    SqliteValue::from(batch_kind_to_str(kind)),
                    SqliteValue::from(session_id),
                ],
            )
            .map_err(|e| e.to_string())?;

        let mut summaries = Vec::with_capacity(rows.len());
        for row in rows {
            summaries.push(BatchSummary {
                id: row.get_string(0).map_err(|e| e.to_string())?,
                created_at: parse_utc(&row.get_string(1).map_err(|e| e.to_string())?)?,
                machine: row.get_string(2).map_err(|e| e.to_string())?,
                user_name: row.get_string(3).map_err(|e| e.to_string())?,
                restore_point: row.get_opt_string(4).map_err(|e| e.to_string())?,
                kind: parse_batch_kind(&row.get_string(5).map_err(|e| e.to_string())?)?,
                session_id: row.get_opt_string(6).map_err(|e| e.to_string())?,
                user_sid: row.get_opt_string(7).map_err(|e| e.to_string())?,
                total: row.get_i32(8).map_err(|e| e.to_string())?,
                active: row.get_i32(9).map_err(|e| e.to_string())?,
                failed: row.get_i32(10).map_err(|e| e.to_string())?,
                last_entry: row.get_i32(11).map_err(|e| e.to_string())?,
            });
        }
        Ok(summaries)
    }

    fn in_effect(&self) -> Result<Vec<(String, Operation)>, String> {
        let summaries = self.list()?;
        let mut active_ops = Vec::new();
        for summary in summaries {
            if summary.active <= 0 {
                continue;
            }
            // Unreadable batches (e.g. written by a newer Zeroframe with an unknown operation kind)
            // are skipped so readable tweaks still surface.
            let Ok(Some(batch)) = self.load(&summary.id) else {
                continue;
            };
            for entry in batch.entries {
                if entry.needs_undo() {
                    active_ops.push((entry.tweak_id, entry.operation));
                }
            }
        }
        Ok(active_ops)
    }

    fn adopt_current_user(&self) -> Result<(), String> {
        let fs = self.db.secure_fs();
        if let Some(sid) = fs.current_user_sid() {
            let user_name = fs.current_user_name();
            self.adopt_user(&user_name, &sid)?;
        }
        Ok(())
    }

    fn session_claims(&self) -> Result<BTreeSet<String>, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        let rows = conn
            .query_rows(
                "SELECT DISTINCT claim.value \
                 FROM game_session AS s, json_each(s.claims) AS claim \
                 WHERE s.ended_at IS NULL;",
                &[],
            )
            .map_err(|e| e.to_string())?;

        let mut claims = BTreeSet::new();
        for row in rows {
            claims.insert(row.get_string(0).map_err(|e| e.to_string())?);
        }
        Ok(claims)
    }
}

fn save_entry_on(
    conn: &mut dyn SqliteConnection,
    batch_id: &str,
    entry: &JournalEntry,
) -> Result<(), String> {
    let compact_snapshot = match &entry.snapshot {
        Some(raw) => Some(normalize_snapshot_json(raw)?),
        None => None,
    };
    let status = entry_status_to_str(entry.status);

    let updated = conn
        .execute(
            UPDATE_ENTRY_SQL,
            &[
                SqliteValue::from(batch_id),
                SqliteValue::from(entry.seq),
                SqliteValue::from(status),
                SqliteValue::from(entry.error.as_deref()),
                SqliteValue::from(compact_snapshot.as_deref()),
            ],
        )
        .map_err(|e| e.to_string())?;
    if updated > 0 {
        return Ok(());
    }

    let op_json = serde_json::to_string_pretty(&entry.operation)
        .map_err(|e| format!("Failed to serialize operation for entry {}: {e}", entry.seq))?;

    conn.execute(
        UPSERT_ENTRY_SQL,
        &[
            SqliteValue::from(batch_id),
            SqliteValue::from(entry.seq),
            SqliteValue::from(entry.tweak_id.as_str()),
            SqliteValue::from(entry.op_index),
            SqliteValue::from(entry.description.as_str()),
            SqliteValue::from(op_json),
            SqliteValue::from(compact_snapshot.as_deref()),
            SqliteValue::from(format_utc(entry.at)),
            SqliteValue::from(status),
            SqliteValue::from(entry.error.as_deref()),
        ],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn normalize_snapshot_json(raw: &str) -> Result<String, String> {
    if raw.contains('\n') || raw.contains('\r') {
        let value: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid snapshot JSON: {e}"))?;
        serde_json::to_string(&value).map_err(|e| format!("Failed to compact snapshot JSON: {e}"))
    } else {
        let _: serde::de::IgnoredAny =
            serde_json::from_str(raw).map_err(|e| format!("Invalid snapshot JSON: {e}"))?;
        Ok(raw.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_kind_and_entry_status_strings_roundtrip() {
        for (kind, text) in [
            (BatchKind::Tweaks, "tweaks"),
            (BatchKind::Session, "session"),
            (BatchKind::Probe, "probe"),
        ] {
            assert_eq!(batch_kind_to_str(kind), text);
            assert_eq!(parse_batch_kind(text).unwrap(), kind);
            assert_eq!(parse_batch_kind(&text.to_uppercase()).unwrap(), kind);
        }

        for (status, text) in [
            (EntryStatus::Pending, "pending"),
            (EntryStatus::Applied, "applied"),
            (EntryStatus::Failed, "failed"),
            (EntryStatus::Reverted, "reverted"),
            (EntryStatus::RevertFailed, "revertFailed"),
            (EntryStatus::RolledBack, "rolledBack"),
        ] {
            assert_eq!(entry_status_to_str(status), text);
            assert_eq!(parse_entry_status(text).unwrap(), status);
        }
    }

    #[test]
    fn snapshot_normalization_compacts_and_rejects_malformed() {
        assert_eq!(
            normalize_snapshot_json(r#"{"existed":true,"value":1}"#).unwrap(),
            r#"{"existed":true,"value":1}"#
        );
        let compacted = normalize_snapshot_json("{\n  \"a\": 1,\n  \"b\": null\n}").unwrap();
        assert!(!compacted.contains('\n'));
        assert!(normalize_snapshot_json("{broken").is_err());
    }
}
