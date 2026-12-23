//! Pure-Rust storage layer: SQLite/FS traits, database migrations, journal store, settings store,
//! exclusive change lease, and private JSONL diagnostic change log.

pub mod change_lease;
pub mod change_log;
pub mod database;
pub mod journal_store;
pub mod settings_store;
pub mod sqlite_trait;

pub use change_lease::{
    ChangeLease, ChangeLeaseOwner, EXPIRY as LEASE_EXPIRY, LeaseError, LeaseInfo, LeasePurpose,
    LeaseRequest, LeaseResult, OWNER_FILE_SUFFIX, RENEW_EVERY as LEASE_RENEW_EVERY,
};
pub use change_log::{
    JsonChangeLog, LOCK_TIMEOUT as CHANGE_LOG_LOCK_TIMEOUT,
    MAX_FILE_BYTES as CHANGE_LOG_MAX_FILE_BYTES, MAX_LINE_BYTES as CHANGE_LOG_MAX_LINE_BYTES,
    SCHEMA_VERSION as CHANGE_LOG_SCHEMA_VERSION, UnavailableCallback,
};
pub use database::{
    APPLICATION_ID, CURRENT_USER_VERSION, DEFAULT_BUSY_TIMEOUT_MS, DatabaseError, MIGRATIONS,
    SIDE_FILES, ZeroframeDatabase,
};
pub use journal_store::{
    SqliteJournalStore, batch_kind_to_str, entry_status_to_str, format_utc, parse_batch_kind,
    parse_entry_status, parse_utc,
};
pub use settings_store::{
    CHECKLIST_KEY, DRIFT_LAST_BUILD_KEY, SELECTION_KEY, SESSIONS_KEY, SettingsStore,
    UPDATE_PAUSE_TEST_KEY,
};
pub use sqlite_trait::{
    FileIdentity, HeldLockFile, LeaseFileProbe, PlainFs, SQLITE_BUSY, SQLITE_CANTOPEN,
    SQLITE_CONSTRAINT, SQLITE_CORRUPT, SQLITE_ERROR, SQLITE_FULL, SQLITE_IOERR, SQLITE_LOCKED,
    SQLITE_MISMATCH, SQLITE_NOTADB, SQLITE_OK, SQLITE_PERM, SQLITE_RANGE, SQLITE_READONLY,
    SecureFs, SqliteBackend, SqliteConnection, SqliteConnectionExt, SqliteError, SqliteRow,
    SqliteValue,
};
