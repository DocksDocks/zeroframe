//! Small JSON values keyed by name in the `setting` table (selection, checklist, sessions, DriftGuard build).
//!
//! Pure-Rust port of `Zeroframe.Core/Storage/SettingsStore.cs`.

use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::storage::database::ZeroframeDatabase;
use crate::storage::sqlite_trait::{SqliteConnectionExt, SqliteValue};

/// Saved tweak selection (`Selection`).
pub const SELECTION_KEY: &str = "selection";

/// Checklist item IDs the user marked done, as a JSON string array.
pub const CHECKLIST_KEY: &str = "checklist";

/// Game session settings (`SessionSettings`), written by the elevated App or CLI only.
pub const SESSIONS_KEY: &str = "sessions";

/// Last outcome of the Windows Update pause test (`UpdatePauseTest`).
pub const UPDATE_PAUSE_TEST_KEY: &str = "sessionTest.updatePause";

/// Last Windows build observed by DriftGuard to detect Windows Update runs.
pub const DRIFT_LAST_BUILD_KEY: &str = "driftGuard.lastBuild";

/// Key-value JSON settings backed by the SQLite `setting` table.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    db: Arc<ZeroframeDatabase>,
}

impl SettingsStore {
    pub fn new(db: Arc<ZeroframeDatabase>) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &Arc<ZeroframeDatabase> {
        &self.db
    }

    /// Reads the raw JSON text stored under `key`, or `None` if absent.
    pub fn get_raw(&self, key: &str) -> Result<Option<String>, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.query_scalar_string(
            "SELECT value FROM setting WHERE key = ?1;",
            &[SqliteValue::from(key)],
        )
        .map_err(|e| e.to_string())
    }

    /// Upserts raw JSON text under `key`.
    pub fn set_raw(&self, key: &str, json: &str) -> Result<(), String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO setting (key, value) VALUES (?1, ?2) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value;",
            &[SqliteValue::from(key), SqliteValue::from(json)],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Reads and deserializes the JSON value stored under `key`, or `None` if absent.
    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, String> {
        match self.get_raw(key)? {
            Some(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|e| format!("Failed to deserialize setting '{key}': {e}")),
            None => Ok(None),
        }
    }

    /// Serializes `value` as indented JSON (matching `ZeroframeJson.Options`) and stores it under `key`.
    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let json = serde_json::to_string_pretty(value)
            .map_err(|e| format!("Failed to serialize setting '{key}': {e}"))?;
        self.set_raw(key, &json)
    }

    /// Deletes `key` if present.
    pub fn delete(&self, key: &str) -> Result<(), String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM setting WHERE key = ?1;",
            &[SqliteValue::from(key)],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::database::{APPLICATION_ID, CURRENT_USER_VERSION};
    use crate::storage::sqlite_trait::{
        PlainFs, SqliteBackend, SqliteConnection, SqliteError, SqliteRow,
    };
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Mutex;

    #[derive(Default)]
    struct KvBackend {
        rows: Arc<Mutex<BTreeMap<String, String>>>,
    }

    struct KvConn {
        rows: Arc<Mutex<BTreeMap<String, String>>>,
    }

    impl SqliteBackend for KvBackend {
        fn open(
            &self,
            _path: &Path,
            _read_only: bool,
        ) -> Result<Box<dyn SqliteConnection>, SqliteError> {
            Ok(Box::new(KvConn {
                rows: Arc::clone(&self.rows),
            }))
        }
    }

    impl SqliteConnection for KvConn {
        fn execute_batch(&mut self, _sql: &str) -> Result<(), SqliteError> {
            Ok(())
        }
        fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError> {
            let mut map = self.rows.lock().unwrap();
            if sql.starts_with("INSERT INTO setting") {
                if let (Some(SqliteValue::Text(k)), Some(SqliteValue::Text(v))) =
                    (params.first(), params.get(1))
                {
                    map.insert(k.clone(), v.clone());
                    return Ok(1);
                }
            } else if sql.starts_with("DELETE FROM setting")
                && let Some(SqliteValue::Text(k)) = params.first()
            {
                return Ok(usize::from(map.remove(k).is_some()));
            }
            Ok(0)
        }
        fn query_rows(
            &mut self,
            sql: &str,
            params: &[SqliteValue],
        ) -> Result<Vec<SqliteRow>, SqliteError> {
            if sql.trim() == "PRAGMA application_id;" {
                return Ok(vec![SqliteRow::new(vec![SqliteValue::Integer(i64::from(
                    APPLICATION_ID,
                ))])]);
            }
            if sql.trim() == "PRAGMA user_version;" {
                return Ok(vec![SqliteRow::new(vec![SqliteValue::Integer(i64::from(
                    CURRENT_USER_VERSION,
                ))])]);
            }
            if sql.starts_with("SELECT value FROM setting")
                && let Some(SqliteValue::Text(k)) = params.first()
            {
                let map = self.rows.lock().unwrap();
                if let Some(v) = map.get(k) {
                    return Ok(vec![SqliteRow::new(vec![SqliteValue::Text(v.clone())])]);
                }
            }
            Ok(Vec::new())
        }
        fn begin_immediate(&mut self) -> Result<(), SqliteError> {
            Ok(())
        }
        fn commit(&mut self) -> Result<(), SqliteError> {
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), SqliteError> {
            Ok(())
        }
        fn set_busy_timeout_ms(&mut self, _timeout_ms: i32) -> Result<(), SqliteError> {
            Ok(())
        }
    }

    #[test]
    fn keys_and_json_roundtrip() {
        assert_eq!(SELECTION_KEY, "selection");
        assert_eq!(CHECKLIST_KEY, "checklist");
        assert_eq!(SESSIONS_KEY, "sessions");
        assert_eq!(UPDATE_PAUSE_TEST_KEY, "sessionTest.updatePause");
        assert_eq!(DRIFT_LAST_BUILD_KEY, "driftGuard.lastBuild");

        let dir = std::env::temp_dir().join(format!("zf-settings-test-{}", std::process::id()));
        let db = Arc::new(
            ZeroframeDatabase::open(
                dir.join("zeroframe.db"),
                false,
                Arc::new(KvBackend::default()),
                Arc::new(PlainFs::new(&dir)),
            )
            .unwrap(),
        );
        let store = SettingsStore::new(db);

        assert_eq!(store.get_raw(CHECKLIST_KEY).unwrap(), None);
        store
            .set_json(CHECKLIST_KEY, &vec!["bios.xmp", "display.hz"])
            .unwrap();
        let items: Vec<String> = store.get_json(CHECKLIST_KEY).unwrap().unwrap();
        assert_eq!(items, vec!["bios.xmp", "display.hz"]);
        assert!(
            store
                .get_raw(CHECKLIST_KEY)
                .unwrap()
                .unwrap()
                .contains('\n')
        );

        store.delete(CHECKLIST_KEY).unwrap();
        assert_eq!(store.get_raw(CHECKLIST_KEY).unwrap(), None);
        let _ = std::fs::remove_dir(&dir);
    }
}
