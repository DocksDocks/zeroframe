//! SQLite database lifecycle, pragmas, security checks, and schema migrations (v0 -> v8).
//!
//! Pure-Rust port of `Zeroframe.Core/Storage/ZeroframeDatabase.cs`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::storage::sqlite_trait::{
    SecureFs, SqliteBackend, SqliteConnection, SqliteConnectionExt, SqliteError,
};

/// `PRAGMA application_id` marking the database file as Zeroframe's (`0x5A46524D`, `"ZFRM"`).
pub const APPLICATION_ID: i32 = 1_514_558_029;

/// Current SQLite `PRAGMA user_version` schema version.
pub const CURRENT_USER_VERSION: i32 = 8;

/// Default SQLite busy timeout in milliseconds.
pub const DEFAULT_BUSY_TIMEOUT_MS: i32 = 30_000;

/// SQLite side files kept beside the database, by suffix: WAL mode's two and the rollback journal.
pub const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Verbatim DDL scripts upgrading `user_version` `i` to `i + 1`. Append only; never edit a shipped entry.
pub const MIGRATIONS: [&str; 8] = [
    // v0 -> v1
    r#"CREATE TABLE batch (
  id            TEXT PRIMARY KEY,
  created_at    TEXT NOT NULL,
  machine       TEXT NOT NULL,
  user_name     TEXT NOT NULL,
  restore_point TEXT
) STRICT;

CREATE TABLE journal_entry (
  batch_id    TEXT    NOT NULL REFERENCES batch (id) ON DELETE CASCADE,
  seq         INTEGER NOT NULL,
  tweak_id    TEXT    NOT NULL,
  op_index    INTEGER NOT NULL,
  description TEXT    NOT NULL,
  operation   TEXT    NOT NULL CHECK (json_valid(operation)),
  snapshot    TEXT             CHECK (snapshot IS NULL OR json_valid(snapshot)),
  at          TEXT    NOT NULL,
  status      TEXT    NOT NULL CHECK (status IN ('pending', 'applied', 'failed', 'reverted', 'revertFailed')),
  error       TEXT,
  PRIMARY KEY (batch_id, seq)
) STRICT;

CREATE INDEX journal_entry_by_tweak ON journal_entry (tweak_id, status);

CREATE TABLE setting (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL CHECK (json_valid(value))
) STRICT, WITHOUT ROWID;"#,
    // v1 -> v2: Adds the 'rolledBack' status via table rebuild.
    r#"CREATE TABLE journal_entry_new (
  batch_id    TEXT    NOT NULL REFERENCES batch (id) ON DELETE CASCADE,
  seq         INTEGER NOT NULL,
  tweak_id    TEXT    NOT NULL,
  op_index    INTEGER NOT NULL,
  description TEXT    NOT NULL,
  operation   TEXT    NOT NULL CHECK (json_valid(operation)),
  snapshot    TEXT             CHECK (snapshot IS NULL OR json_valid(snapshot)),
  at          TEXT    NOT NULL,
  status      TEXT    NOT NULL CHECK (status IN ('pending', 'applied', 'failed', 'reverted', 'revertFailed', 'rolledBack')),
  error       TEXT,
  PRIMARY KEY (batch_id, seq)
) STRICT;

INSERT INTO journal_entry_new SELECT * FROM journal_entry;
DROP TABLE journal_entry;
ALTER TABLE journal_entry_new RENAME TO journal_entry;
CREATE INDEX journal_entry_by_tweak ON journal_entry (tweak_id, status);"#,
    // v2 -> v3: Adds what a run added to the saved selection, so undoing the whole run takes it back.
    r#"ALTER TABLE batch ADD COLUMN selection TEXT CHECK (selection IS NULL OR json_valid(selection));"#,
    // v3 -> v4: Game sessions (M4).
    r#"ALTER TABLE batch ADD COLUMN kind TEXT NOT NULL DEFAULT 'tweaks' CHECK (kind IN ('tweaks', 'session', 'probe'));
ALTER TABLE batch ADD COLUMN session_id TEXT;
ALTER TABLE batch ADD COLUMN user_sid TEXT;
CREATE INDEX batch_by_kind ON batch (kind, session_id);

CREATE TABLE game_session (
  id          TEXT    PRIMARY KEY,
  started_at  TEXT    NOT NULL,
  boot_time   TEXT    NOT NULL,
  console     INTEGER NOT NULL,
  claims      TEXT    NOT NULL CHECK (json_valid(claims)),
  ended_at    TEXT,
  end_reason  TEXT    CHECK (end_reason IS NULL OR end_reason IN ('gameExited', 'serviceStopped', 'replayed', 'undoneByApp', 'uninstall')),
  interrupted TEXT    CHECK (interrupted IS NULL OR interrupted IN ('shutdown')),
  tray        TEXT    CHECK (tray IS NULL OR json_valid(tray))
) STRICT;

CREATE TABLE game_session_game (
  session_id TEXT    NOT NULL REFERENCES game_session (id) ON DELETE CASCADE,
  exe        TEXT    NOT NULL,
  pid        INTEGER NOT NULL,
  created    TEXT    NOT NULL,
  started_at TEXT    NOT NULL,
  ended_at   TEXT,
  PRIMARY KEY (session_id, pid, created)
) STRICT;"#,
    // v4 -> v5: Single change lease row.
    r#"CREATE TABLE change_lease (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  holder     TEXT    NOT NULL,
  purpose    TEXT    NOT NULL CHECK (purpose IN ('apply', 'revert', 'revertAll', 'drift', 'probe')),
  pid        INTEGER NOT NULL,
  resources  TEXT    NOT NULL CHECK (json_valid(resources)),
  expires_at TEXT    NOT NULL
) STRICT;"#,
    // v5 -> v6: DriftGuard events and holds.
    r#"CREATE TABLE drift_event (
  id          INTEGER PRIMARY KEY,
  first_at    TEXT    NOT NULL,
  last_at     TEXT    NOT NULL,
  count       INTEGER NOT NULL DEFAULT 1,
  run_trigger TEXT    NOT NULL CHECK (run_trigger IN ('boot', 'windowsUpdate', 'timer', 'manual')),
  tweak_id    TEXT    NOT NULL,
  batch_id    TEXT    NOT NULL,
  seq         INTEGER NOT NULL,
  op_index    INTEGER NOT NULL,
  found       TEXT    NOT NULL,
  action      TEXT    NOT NULL CHECK (action IN ('reapplied', 'reported', 'failed', 'contested', 'keptByUser', 'notChecked')),
  detail      TEXT
) STRICT;

CREATE INDEX drift_event_by_entry ON drift_event (batch_id, seq);

CREATE TABLE drift_hold (
  tweak_id TEXT PRIMARY KEY,
  reason   TEXT NOT NULL CHECK (reason IN ('user', 'contested')),
  since    TEXT NOT NULL
) STRICT, WITHOUT ROWID;"#,
    // v6 -> v7: Explicit batch undo_order with trigger.
    r#"ALTER TABLE batch ADD COLUMN undo_order INTEGER NOT NULL DEFAULT 0;
UPDATE batch SET undo_order = rowid;
CREATE UNIQUE INDEX batch_by_undo_order ON batch (undo_order);
CREATE TRIGGER batch_assign_undo_order AFTER INSERT ON batch
BEGIN
  UPDATE batch
  SET undo_order = (SELECT COALESCE(MAX(undo_order), 0) + 1 FROM batch)
  WHERE id = NEW.id;
END;"#,
    // v7 -> v8: Covering and partial indexes for summaries, open sessions, and DriftGuard history.
    r#"CREATE INDEX IF NOT EXISTS journal_entry_by_batch_status ON journal_entry (batch_id, status);
CREATE INDEX IF NOT EXISTS batch_by_kind_order ON batch (kind, undo_order DESC);
CREATE INDEX IF NOT EXISTS game_session_open ON game_session (id) WHERE ended_at IS NULL;
CREATE INDEX IF NOT EXISTS drift_event_by_last_at ON drift_event (last_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS drift_event_by_entry_latest ON drift_event (batch_id, seq, last_at DESC, id DESC);"#,
];

/// Errors returned when opening or migrating [`ZeroframeDatabase`].
#[derive(Debug)]
pub enum DatabaseError {
    Io(io::Error),
    Sqlite(SqliteError),
    InvalidDatabase(String),
    UnsupportedSchema {
        path: PathBuf,
        version: i64,
        supported: i32,
    },
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::Sqlite(err) => write!(f, "{err}"),
            Self::InvalidDatabase(msg) => f.write_str(msg),
            Self::UnsupportedSchema { path, version, .. } => write!(
                f,
                "{} was written by a newer Zeroframe (schema {version}).",
                path.display()
            ),
        }
    }
}

impl std::error::Error for DatabaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Sqlite(err) => Some(err),
            Self::InvalidDatabase(_) | Self::UnsupportedSchema { .. } => None,
        }
    }
}

impl From<io::Error> for DatabaseError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<SqliteError> for DatabaseError {
    fn from(value: SqliteError) -> Self {
        Self::Sqlite(value)
    }
}

/// Zeroframe's SQLite database (`%ProgramData%\Zeroframe\zeroframe.db`).
///
/// Opens one short-lived connection per unit of work with WAL mode, foreign keys, full
/// synchronous durability, and a 30-second busy timeout so the app, CLI, and service can share
/// the database safely.
#[derive(Clone)]
pub struct ZeroframeDatabase {
    path: PathBuf,
    secure: bool,
    backend: Arc<dyn SqliteBackend>,
    fs: Arc<dyn SecureFs>,
    busy_timeout_ms: i32,
}

impl fmt::Debug for ZeroframeDatabase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZeroframeDatabase")
            .field("path", &self.path)
            .field("secure", &self.secure)
            .field("busy_timeout_ms", &self.busy_timeout_ms)
            .finish()
    }
}

impl ZeroframeDatabase {
    /// Opens (creating if needed) and migrates the Zeroframe SQLite database at `path`.
    ///
    /// When `secure` is `true`, validates/locks the parent data directory via
    /// [`SecureFs::ensure_data_dir`] and checks the database and SQLite side files via
    /// [`SecureFs::check_db_and_side_files`] before opening SQLite.
    pub fn open(
        path: impl Into<PathBuf>,
        secure: bool,
        backend: Arc<dyn SqliteBackend>,
        fs: Arc<dyn SecureFs>,
    ) -> Result<Self, DatabaseError> {
        let path = path.into();
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            fs.ensure_data_dir(dir, secure)?;
        }
        if secure {
            fs.check_db_and_side_files(&path, true)?;
        }

        let db = Self {
            path,
            secure,
            backend,
            fs,
            busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
        };
        db.migrate()?;
        Ok(db)
    }

    /// Opens the default database at `<default_data_dir>/zeroframe.db`.
    pub fn open_default(
        secure: bool,
        backend: Arc<dyn SqliteBackend>,
        fs: Arc<dyn SecureFs>,
    ) -> Result<Self, DatabaseError> {
        let path = Self::default_path(fs.as_ref())?;
        Self::open(path, secure, backend, fs)
    }

    /// Resolves `<default_data_dir>/zeroframe.db`.
    pub fn default_path(fs: &dyn SecureFs) -> io::Result<PathBuf> {
        Ok(fs.default_data_dir()?.join("zeroframe.db"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub const fn is_secure(&self) -> bool {
        self.secure
    }

    pub fn secure_fs(&self) -> &Arc<dyn SecureFs> {
        &self.fs
    }

    pub fn backend(&self) -> &Arc<dyn SqliteBackend> {
        &self.backend
    }

    pub const fn busy_timeout_ms(&self) -> i32 {
        self.busy_timeout_ms
    }

    pub const fn schema_version() -> i32 {
        CURRENT_USER_VERSION
    }

    /// Opens a read-write connection configured with the busy timeout, WAL mode, foreign keys,
    /// and `PRAGMA synchronous = FULL;`.
    pub fn open_connection(&self) -> Result<Box<dyn SqliteConnection>, SqliteError> {
        let mut conn = self.backend.open(&self.path, false)?;
        conn.set_busy_timeout_ms(self.busy_timeout_ms)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;",
        )?;
        Ok(conn)
    }

    /// Opens a read-only connection configured with the busy timeout and foreign keys.
    pub fn open_readonly_connection(&self) -> Result<Box<dyn SqliteConnection>, SqliteError> {
        let mut conn = self.backend.open(&self.path, true)?;
        conn.set_busy_timeout_ms(self.busy_timeout_ms)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(conn)
    }

    /// Executes `f` with a freshly opened read-write connection.
    pub fn with_connection<T, F>(&self, f: F) -> Result<T, SqliteError>
    where
        F: FnOnce(&mut dyn SqliteConnection) -> Result<T, SqliteError>,
    {
        let mut conn = self.open_connection()?;
        f(conn.as_mut())
    }

    /// Executes `f` inside a `BEGIN IMMEDIATE` transaction, committing on `Ok` and rolling back on `Err`.
    pub fn with_immediate_tx<T, F>(&self, f: F) -> Result<T, SqliteError>
    where
        F: FnOnce(&mut dyn SqliteConnection) -> Result<T, SqliteError>,
    {
        let mut conn = self.open_connection()?;
        conn.begin_immediate()?;
        match f(conn.as_mut()) {
            Ok(value) => {
                conn.commit()?;
                Ok(value)
            }
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn migrate(&self) -> Result<(), DatabaseError> {
        // Open before switching journal_mode so a foreign file (wrong application_id) is never modified.
        let mut conn = self.backend.open(&self.path, false)?;
        conn.set_busy_timeout_ms(self.busy_timeout_ms)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")?;

        let app_id = conn
            .query_scalar_i64("PRAGMA application_id;", &[])?
            .unwrap_or(0);
        if app_id != 0 && app_id != i64::from(APPLICATION_ID) {
            return Err(DatabaseError::InvalidDatabase(format!(
                "{} is not a Zeroframe database.",
                self.path.display()
            )));
        }

        // WAL lets readers and the single writer work side by side; the setting persists in the file.
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;

        if self.check_version(conn.as_mut())? == CURRENT_USER_VERSION {
            return Ok(());
        }

        // BEGIN IMMEDIATE takes the write lock; re-reading user_version under it stops the app and
        // the service from both running the same migration.
        conn.begin_immediate()?;
        let outcome = (|| -> Result<(), DatabaseError> {
            let version = self.check_version(conn.as_mut())?;
            for migration in &MIGRATIONS[version as usize..] {
                conn.execute_batch(migration)?;
            }
            conn.execute_batch(&format!(
                "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {CURRENT_USER_VERSION};"
            ))?;
            Ok(())
        })();

        match outcome {
            Ok(()) => {
                conn.commit()?;
                Ok(())
            }
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn check_version(&self, conn: &mut dyn SqliteConnection) -> Result<i32, DatabaseError> {
        let version = conn
            .query_scalar_i64("PRAGMA user_version;", &[])?
            .unwrap_or(0);
        if version < 0 || version > i64::from(CURRENT_USER_VERSION) {
            return Err(DatabaseError::UnsupportedSchema {
                path: self.path.clone(),
                version,
                supported: CURRENT_USER_VERSION,
            });
        }
        Ok(version as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite_trait::{HeldLockFile, PlainFs, SqliteRow, SqliteValue};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct MockDbState {
        app_id: i64,
        user_version: i64,
        executed_batches: Vec<String>,
        busy_timeouts: Vec<i32>,
        begins: usize,
        commits: usize,
        rollbacks: usize,
    }

    struct MockBackend {
        state: Arc<Mutex<MockDbState>>,
    }

    impl MockBackend {
        fn new(app_id: i64, user_version: i64) -> Self {
            Self {
                state: Arc::new(Mutex::new(MockDbState {
                    app_id,
                    user_version,
                    ..Default::default()
                })),
            }
        }
    }

    struct MockConn {
        state: Arc<Mutex<MockDbState>>,
    }

    impl SqliteBackend for MockBackend {
        fn open(
            &self,
            _path: &Path,
            _read_only: bool,
        ) -> Result<Box<dyn SqliteConnection>, SqliteError> {
            Ok(Box::new(MockConn {
                state: Arc::clone(&self.state),
            }))
        }
    }

    impl SqliteConnection for MockConn {
        fn execute_batch(&mut self, sql: &str) -> Result<(), SqliteError> {
            let mut st = self.state.lock().unwrap();
            st.executed_batches.push(sql.to_string());
            if sql.contains(&format!("PRAGMA application_id = {APPLICATION_ID}")) {
                st.app_id = i64::from(APPLICATION_ID);
            }
            if sql.contains(&format!("PRAGMA user_version = {CURRENT_USER_VERSION}")) {
                st.user_version = i64::from(CURRENT_USER_VERSION);
            }
            Ok(())
        }

        fn execute(&mut self, _sql: &str, _params: &[SqliteValue]) -> Result<usize, SqliteError> {
            Ok(0)
        }

        fn query_rows(
            &mut self,
            sql: &str,
            _params: &[SqliteValue],
        ) -> Result<Vec<SqliteRow>, SqliteError> {
            let st = self.state.lock().unwrap();
            if sql.trim() == "PRAGMA application_id;" {
                return Ok(vec![SqliteRow::new(vec![SqliteValue::Integer(st.app_id)])]);
            }
            if sql.trim() == "PRAGMA user_version;" {
                return Ok(vec![SqliteRow::new(vec![SqliteValue::Integer(
                    st.user_version,
                )])]);
            }
            Ok(Vec::new())
        }

        fn begin_immediate(&mut self) -> Result<(), SqliteError> {
            self.state.lock().unwrap().begins += 1;
            Ok(())
        }

        fn commit(&mut self) -> Result<(), SqliteError> {
            self.state.lock().unwrap().commits += 1;
            Ok(())
        }

        fn rollback(&mut self) -> Result<(), SqliteError> {
            self.state.lock().unwrap().rollbacks += 1;
            Ok(())
        }

        fn set_busy_timeout_ms(&mut self, timeout_ms: i32) -> Result<(), SqliteError> {
            self.state.lock().unwrap().busy_timeouts.push(timeout_ms);
            Ok(())
        }
    }

    struct TrackingFs {
        inner: PlainFs,
        ensure_called: AtomicBool,
        check_called: AtomicBool,
    }

    impl TrackingFs {
        fn new(root: PathBuf) -> Self {
            Self {
                inner: PlainFs::new(root),
                ensure_called: AtomicBool::new(false),
                check_called: AtomicBool::new(false),
            }
        }
    }

    impl SecureFs for TrackingFs {
        fn default_data_dir(&self) -> io::Result<PathBuf> {
            self.inner.default_data_dir()
        }
        fn ensure_data_dir(&self, path: &Path, secure: bool) -> io::Result<()> {
            self.ensure_called.store(true, Ordering::SeqCst);
            self.inner.ensure_data_dir(path, secure)
        }
        fn ensure_private_dir(&self, path: &Path, secure: bool) -> io::Result<()> {
            self.inner.ensure_private_dir(path, secure)
        }
        fn check_db_and_side_files(&self, db_path: &Path, secure: bool) -> io::Result<()> {
            self.check_called.store(true, Ordering::SeqCst);
            self.inner.check_db_and_side_files(db_path, secure)
        }
        fn try_open_lease_owner_file(
            &self,
            path: &Path,
            secure: bool,
        ) -> io::Result<crate::storage::sqlite_trait::LeaseFileProbe> {
            self.inner.try_open_lease_owner_file(path, secure)
        }
        fn open_changelog_lock(
            &self,
            path: &Path,
            secure: bool,
            timeout: Duration,
        ) -> io::Result<Box<dyn HeldLockFile>> {
            self.inner.open_changelog_lock(path, secure, timeout)
        }
        fn open_private_append_file(
            &self,
            path: &Path,
            secure: bool,
            max_bytes: u64,
        ) -> io::Result<Box<dyn HeldLockFile>> {
            self.inner.open_private_append_file(path, secure, max_bytes)
        }
        fn rotate_private_file(
            &self,
            current: &Path,
            previous: &Path,
            secure: bool,
        ) -> io::Result<()> {
            self.inner.rotate_private_file(current, previous, secure)
        }
        fn is_elevated(&self) -> bool {
            self.inner.is_elevated()
        }
        fn is_system(&self) -> bool {
            self.inner.is_system()
        }
        fn current_user_sid(&self) -> Option<String> {
            self.inner.current_user_sid()
        }
        fn current_user_name(&self) -> String {
            self.inner.current_user_name()
        }
        fn machine_name(&self) -> String {
            self.inner.machine_name()
        }
        fn process_id(&self) -> u32 {
            self.inner.process_id()
        }
    }

    #[test]
    fn constants_and_migrations_match_v8_spec() {
        assert_eq!(APPLICATION_ID, 0x5A46_524D);
        assert_eq!(APPLICATION_ID, 1_514_558_029);
        assert_eq!(CURRENT_USER_VERSION, 8);
        assert_eq!(DEFAULT_BUSY_TIMEOUT_MS, 30_000);
        assert_eq!(MIGRATIONS.len(), 8);
        assert!(MIGRATIONS[0].contains("STRICT, WITHOUT ROWID"));
        assert!(MIGRATIONS[6].contains("CREATE TRIGGER batch_assign_undo_order"));
        assert!(MIGRATIONS[7].contains("drift_event_by_entry_latest"));
    }

    #[test]
    fn fresh_database_runs_all_eight_migrations_and_sets_pragmas() {
        let dir = std::env::temp_dir().join(format!("zf-db-test-{}", std::process::id()));
        let backend = Arc::new(MockBackend::new(0, 0));
        let fs = Arc::new(TrackingFs::new(dir.clone()));

        let db =
            ZeroframeDatabase::open(dir.join("zeroframe.db"), true, backend.clone(), fs.clone())
                .unwrap();

        assert!(fs.ensure_called.load(Ordering::SeqCst));
        assert!(fs.check_called.load(Ordering::SeqCst));

        {
            let st = backend.state.lock().unwrap();
            assert_eq!(st.app_id, i64::from(APPLICATION_ID));
            assert_eq!(st.user_version, 8);
            assert_eq!(st.begins, 1);
            assert_eq!(st.commits, 1);
            assert_eq!(st.rollbacks, 0);
            assert_eq!(st.busy_timeouts, vec![DEFAULT_BUSY_TIMEOUT_MS]);
            for migration in MIGRATIONS {
                assert!(st.executed_batches.iter().any(|b| b == migration));
            }
        }

        // Opening a regular connection sets WAL + FK + synchronous = FULL.
        let _conn = db.open_connection().unwrap();
        let st = backend.state.lock().unwrap();
        assert!(
            st.executed_batches
                .last()
                .unwrap()
                .contains("journal_mode = WAL")
                && st
                    .executed_batches
                    .last()
                    .unwrap()
                    .contains("foreign_keys = ON")
                && st
                    .executed_batches
                    .last()
                    .unwrap()
                    .contains("synchronous = FULL")
        );

        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn rejects_foreign_application_id_before_wal() {
        let dir = std::env::temp_dir().join(format!("zf-db-foreign-{}", std::process::id()));
        let backend = Arc::new(MockBackend::new(0x1234_5678, 1));
        let fs = Arc::new(TrackingFs::new(dir.clone()));

        let err = ZeroframeDatabase::open(dir.join("other.db"), false, backend.clone(), fs.clone())
            .unwrap_err();

        assert!(matches!(err, DatabaseError::InvalidDatabase(_)));
        assert!(!fs.check_called.load(Ordering::SeqCst));
        let st = backend.state.lock().unwrap();
        assert!(!st.executed_batches.iter().any(|b| b.contains("WAL")));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn rejects_newer_schema_version() {
        let dir = std::env::temp_dir().join(format!("zf-db-newer-{}", std::process::id()));
        let backend = Arc::new(MockBackend::new(i64::from(APPLICATION_ID), 9));
        let fs = Arc::new(TrackingFs::new(dir.clone()));

        let err = ZeroframeDatabase::open(dir.join("future.db"), false, backend, fs).unwrap_err();

        assert!(matches!(
            err,
            DatabaseError::UnsupportedSchema {
                version: 9,
                supported: 8,
                ..
            }
        ));
        let _ = std::fs::remove_dir(&dir);
    }
}
