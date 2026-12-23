//! Storage traits isolating pure-Rust core logic from Win32 SQLite FFI and Windows ACLs.
//!
//! Concrete Windows implementations live in `zeroframe-win`; tests can use [`PlainFs`] and an
//! in-memory or file-backed [`SqliteBackend`].

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Standard SQLite primary result codes.
pub const SQLITE_OK: i32 = 0;
pub const SQLITE_ERROR: i32 = 1;
pub const SQLITE_PERM: i32 = 3;
pub const SQLITE_BUSY: i32 = 5;
pub const SQLITE_LOCKED: i32 = 6;
pub const SQLITE_READONLY: i32 = 8;
pub const SQLITE_IOERR: i32 = 10;
pub const SQLITE_CORRUPT: i32 = 11;
pub const SQLITE_FULL: i32 = 13;
pub const SQLITE_CANTOPEN: i32 = 14;
pub const SQLITE_CONSTRAINT: i32 = 19;
pub const SQLITE_MISMATCH: i32 = 20;
pub const SQLITE_RANGE: i32 = 25;
pub const SQLITE_NOTADB: i32 = 26;

/// Error returned by [`SqliteBackend`] and [`SqliteConnection`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteError {
    pub code: i32,
    pub extended_code: i32,
    pub message: String,
}

impl SqliteError {
    pub fn new(code: i32, extended_code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            extended_code,
            message: message.into(),
        }
    }

    pub fn from_code(code: i32, message: impl Into<String>) -> Self {
        Self {
            code: code & 0xFF,
            extended_code: code,
            message: message.into(),
        }
    }

    /// Primary SQLite result code (low 8 bits).
    pub const fn primary_code(&self) -> i32 {
        self.code & 0xFF
    }

    /// True for `SQLITE_BUSY` or `SQLITE_LOCKED`.
    pub const fn is_busy(&self) -> bool {
        matches!(self.primary_code(), SQLITE_BUSY | SQLITE_LOCKED)
    }

    /// True for `SQLITE_CORRUPT` or `SQLITE_NOTADB`.
    pub const fn is_corrupt(&self) -> bool {
        matches!(self.primary_code(), SQLITE_CORRUPT | SQLITE_NOTADB)
    }

    /// True for `SQLITE_FULL`.
    pub const fn is_full(&self) -> bool {
        self.primary_code() == SQLITE_FULL
    }

    /// True for `SQLITE_PERM`, `SQLITE_READONLY`, or `SQLITE_CANTOPEN`.
    pub const fn is_access_error(&self) -> bool {
        matches!(
            self.primary_code(),
            SQLITE_PERM | SQLITE_READONLY | SQLITE_CANTOPEN
        )
    }
}

impl fmt::Display for SqliteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code == self.extended_code {
            write!(f, "SQLite error {}: {}", self.code, self.message)
        } else {
            write!(
                f,
                "SQLite error {} ({}): {}",
                self.code, self.extended_code, self.message
            )
        }
    }
}

impl std::error::Error for SqliteError {}

/// A dynamically typed SQLite parameter or column value.
#[derive(Debug, Clone, PartialEq)]
pub enum SqliteValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<i64> for SqliteValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<i32> for SqliteValue {
    fn from(value: i32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<u32> for SqliteValue {
    fn from(value: u32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<bool> for SqliteValue {
    fn from(value: bool) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<f64> for SqliteValue {
    fn from(value: f64) -> Self {
        Self::Real(value)
    }
}

impl From<String> for SqliteValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for SqliteValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<Vec<u8>> for SqliteValue {
    fn from(value: Vec<u8>) -> Self {
        Self::Blob(value)
    }
}

impl From<&[u8]> for SqliteValue {
    fn from(value: &[u8]) -> Self {
        Self::Blob(value.to_vec())
    }
}

impl<T: Into<SqliteValue>> From<Option<T>> for SqliteValue {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(v) => v.into(),
            None => Self::Null,
        }
    }
}

/// One materialized result row returned by [`SqliteConnection::query_rows`].
#[derive(Debug, Clone, PartialEq)]
pub struct SqliteRow {
    values: Vec<SqliteValue>,
}

impl SqliteRow {
    pub fn new(values: Vec<SqliteValue>) -> Self {
        Self { values }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn values(&self) -> &[SqliteValue] {
        &self.values
    }

    pub fn get(&self, index: usize) -> Result<&SqliteValue, SqliteError> {
        self.values.get(index).ok_or_else(|| {
            SqliteError::from_code(
                SQLITE_RANGE,
                format!(
                    "column index {} out of bounds (row has {} columns)",
                    index,
                    self.values.len()
                ),
            )
        })
    }

    pub fn is_null(&self, index: usize) -> bool {
        matches!(self.values.get(index), None | Some(SqliteValue::Null))
    }

    pub fn get_string(&self, index: usize) -> Result<String, SqliteError> {
        match self.get(index)? {
            SqliteValue::Text(s) => Ok(s.clone()),
            other => Err(type_mismatch(index, "TEXT", other)),
        }
    }

    pub fn get_opt_string(&self, index: usize) -> Result<Option<String>, SqliteError> {
        match self.get(index)? {
            SqliteValue::Null => Ok(None),
            SqliteValue::Text(s) => Ok(Some(s.clone())),
            other => Err(type_mismatch(index, "TEXT or NULL", other)),
        }
    }

    pub fn get_i64(&self, index: usize) -> Result<i64, SqliteError> {
        match self.get(index)? {
            SqliteValue::Integer(n) => Ok(*n),
            other => Err(type_mismatch(index, "INTEGER", other)),
        }
    }

    pub fn get_opt_i64(&self, index: usize) -> Result<Option<i64>, SqliteError> {
        match self.get(index)? {
            SqliteValue::Null => Ok(None),
            SqliteValue::Integer(n) => Ok(Some(*n)),
            other => Err(type_mismatch(index, "INTEGER or NULL", other)),
        }
    }

    pub fn get_i32(&self, index: usize) -> Result<i32, SqliteError> {
        let value = self.get_i64(index)?;
        i32::try_from(value).map_err(|_| {
            SqliteError::from_code(
                SQLITE_MISMATCH,
                format!("column {} integer {} does not fit in i32", index, value),
            )
        })
    }

    pub fn get_opt_i32(&self, index: usize) -> Result<Option<i32>, SqliteError> {
        match self.get_opt_i64(index)? {
            None => Ok(None),
            Some(value) => i32::try_from(value).map(Some).map_err(|_| {
                SqliteError::from_code(
                    SQLITE_MISMATCH,
                    format!("column {} integer {} does not fit in i32", index, value),
                )
            }),
        }
    }

    pub fn get_f64(&self, index: usize) -> Result<f64, SqliteError> {
        match self.get(index)? {
            SqliteValue::Real(v) => Ok(*v),
            SqliteValue::Integer(v) => Ok(*v as f64),
            other => Err(type_mismatch(index, "REAL", other)),
        }
    }

    pub fn get_opt_f64(&self, index: usize) -> Result<Option<f64>, SqliteError> {
        match self.get(index)? {
            SqliteValue::Null => Ok(None),
            SqliteValue::Real(v) => Ok(Some(*v)),
            SqliteValue::Integer(v) => Ok(Some(*v as f64)),
            other => Err(type_mismatch(index, "REAL or NULL", other)),
        }
    }

    pub fn get_blob(&self, index: usize) -> Result<Vec<u8>, SqliteError> {
        match self.get(index)? {
            SqliteValue::Blob(bytes) => Ok(bytes.clone()),
            other => Err(type_mismatch(index, "BLOB", other)),
        }
    }

    pub fn get_opt_blob(&self, index: usize) -> Result<Option<Vec<u8>>, SqliteError> {
        match self.get(index)? {
            SqliteValue::Null => Ok(None),
            SqliteValue::Blob(bytes) => Ok(Some(bytes.clone())),
            other => Err(type_mismatch(index, "BLOB or NULL", other)),
        }
    }
}

fn type_mismatch(index: usize, expected: &str, actual: &SqliteValue) -> SqliteError {
    let actual_kind = match actual {
        SqliteValue::Null => "NULL",
        SqliteValue::Integer(_) => "INTEGER",
        SqliteValue::Real(_) => "REAL",
        SqliteValue::Text(_) => "TEXT",
        SqliteValue::Blob(_) => "BLOB",
    };
    SqliteError::from_code(
        SQLITE_MISMATCH,
        format!(
            "column {} expected {}, found {}",
            index, expected, actual_kind
        ),
    )
}

/// Object-safe SQLite connection abstraction implemented by `zeroframe-win` (`winsqlite3.dll`).
pub trait SqliteConnection: Send {
    fn execute_batch(&mut self, sql: &str) -> Result<(), SqliteError>;
    fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError>;
    fn query_rows(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Vec<SqliteRow>, SqliteError>;
    fn begin_immediate(&mut self) -> Result<(), SqliteError>;
    fn commit(&mut self) -> Result<(), SqliteError>;
    fn rollback(&mut self) -> Result<(), SqliteError>;
    fn set_busy_timeout_ms(&mut self, timeout_ms: i32) -> Result<(), SqliteError>;
}

impl<T: SqliteConnection + ?Sized> SqliteConnection for Box<T> {
    fn execute_batch(&mut self, sql: &str) -> Result<(), SqliteError> {
        (**self).execute_batch(sql)
    }

    fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError> {
        (**self).execute(sql, params)
    }

    fn query_rows(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Vec<SqliteRow>, SqliteError> {
        (**self).query_rows(sql, params)
    }

    fn begin_immediate(&mut self) -> Result<(), SqliteError> {
        (**self).begin_immediate()
    }

    fn commit(&mut self) -> Result<(), SqliteError> {
        (**self).commit()
    }

    fn rollback(&mut self) -> Result<(), SqliteError> {
        (**self).rollback()
    }

    fn set_busy_timeout_ms(&mut self, timeout_ms: i32) -> Result<(), SqliteError> {
        (**self).set_busy_timeout_ms(timeout_ms)
    }
}

/// Typed query convenience helpers for any [`SqliteConnection`].
pub trait SqliteConnectionExt: SqliteConnection {
    fn query_map<T, F>(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
        mut map: F,
    ) -> Result<Vec<T>, SqliteError>
    where
        F: FnMut(&SqliteRow) -> Result<T, SqliteError>,
    {
        let rows = self.query_rows(sql, params)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(map(row)?);
        }
        Ok(out)
    }

    fn query_one<T, F>(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
        map: F,
    ) -> Result<Option<T>, SqliteError>
    where
        F: FnOnce(&SqliteRow) -> Result<T, SqliteError>,
    {
        let rows = self.query_rows(sql, params)?;
        match rows.first() {
            Some(row) => map(row).map(Some),
            None => Ok(None),
        }
    }

    fn query_scalar_i64(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Option<i64>, SqliteError> {
        self.query_one(sql, params, |row| row.get_opt_i64(0))
            .map(Option::flatten)
    }

    fn query_scalar_string(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Option<String>, SqliteError> {
        self.query_one(sql, params, |row| row.get_opt_string(0))
            .map(Option::flatten)
    }
}

impl<T: SqliteConnection + ?Sized> SqliteConnectionExt for T {}

/// Factory that opens SQLite database connections.
pub trait SqliteBackend: Send + Sync {
    fn open(&self, path: &Path, read_only: bool) -> Result<Box<dyn SqliteConnection>, SqliteError>;
}

/// Stable OS file identity (`BY_HANDLE_FILE_INFORMATION` volume serial + 64-bit file index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub index_high: u32,
    pub index_low: u32,
}

impl FileIdentity {
    /// Formats the identity as `VVVVVVVV:HHHHHHHH:LLLLLLLL` uppercase hex.
    pub fn format_key(&self) -> String {
        format!(
            "{:08X}:{:08X}:{:08X}",
            self.volume_serial, self.index_high, self.index_low
        )
    }
}

impl fmt::Display for FileIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_key())
    }
}

/// An exclusively held, identity-verified storage or lock file. Dropping releases the handle.
pub trait HeldLockFile: Send {
    fn identity(&self) -> FileIdentity;
    fn write_all_truncate(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn read_all(&mut self) -> io::Result<Vec<u8>>;
    fn seek_append(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn file_len(&mut self) -> io::Result<u64>;
    fn sync_data(&mut self) -> io::Result<()>;
    fn truncate_and_write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_all_truncate(bytes)
    }
    /// Prepares an opened lease owner file for a committed acquisition (e.g. recreating the file
    /// to obtain a fresh [`FileIdentity`]). Called only after all lease eligibility checks pass.
    fn prepare_acquisition(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Outcome of non-destructively probing and opening the exclusive lease owner lock file.
pub enum LeaseFileProbe {
    /// Exclusive handle opened without destroying the existing file.
    Acquired(Box<dyn HeldLockFile>),
    /// Another live owner already holds the file; carries the held file's [`FileIdentity`].
    Held(FileIdentity),
}

impl fmt::Debug for LeaseFileProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Acquired(lock) => f.debug_tuple("Acquired").field(&lock.identity()).finish(),
            Self::Held(id) => f.debug_tuple("Held").field(id).finish(),
        }
    }
}

/// OS security boundary for Zeroframe's storage directories, SQLite side files, lease ownership
/// files, and private diagnostic change logs.
pub trait SecureFs: Send + Sync {
    /// Default data directory (e.g. `%ProgramData%\Zeroframe`).
    fn default_data_dir(&self) -> io::Result<PathBuf>;

    /// Creates or verifies a protected data directory (SYSTEM + Administrators write, Users read).
    /// When `secure` is true, an untrusted existing directory or link is renamed aside instead of
    /// being adopted or re-locked in place.
    fn ensure_data_dir(&self, path: &Path, secure: bool) -> io::Result<()>;

    /// Creates or verifies a private directory accessible only to SYSTEM and Administrators.
    fn ensure_private_dir(&self, path: &Path, secure: bool) -> io::Result<()>;

    /// When `secure` is true, moves aside untrusted `-wal`/`-shm`/`-journal` side files and
    /// rejects an untrusted database file itself.
    fn check_db_and_side_files(&self, db_path: &Path, secure: bool) -> io::Result<()>;

    /// Non-destructively probes and opens the exclusive lease owner file.
    /// Returns [`LeaseFileProbe::Acquired`] if unheld, or [`LeaseFileProbe::Held`] with the
    /// current held file's [`FileIdentity`] if another owner holds it.
    fn try_open_lease_owner_file(&self, path: &Path, secure: bool) -> io::Result<LeaseFileProbe>;

    /// Acquires the exclusive sidecar lock for the change log, retrying until `timeout`.
    fn open_changelog_lock(
        &self,
        path: &Path,
        secure: bool,
        timeout: Duration,
    ) -> io::Result<Box<dyn HeldLockFile>>;

    /// Opens or creates a private append-only file, validating size <= `max_bytes` and complete
    /// trailing newline when non-empty.
    fn open_private_append_file(
        &self,
        path: &Path,
        secure: bool,
        max_bytes: u64,
    ) -> io::Result<Box<dyn HeldLockFile>>;

    /// Atomically rotates `current` to `previous` (replacing any prior `previous`).
    fn rotate_private_file(&self, current: &Path, previous: &Path, secure: bool) -> io::Result<()>;

    fn is_elevated(&self) -> bool;
    fn is_system(&self) -> bool;
    fn current_user_sid(&self) -> Option<String>;
    fn current_user_name(&self) -> String;
    fn machine_name(&self) -> String;
    fn process_id(&self) -> u32;
}

/// Minimal non-ACL [`SecureFs`] implementation backed by `std::fs`, intended for isolated tests.
#[derive(Debug)]
pub struct PlainFs {
    pub data_dir: PathBuf,
    pub elevated: bool,
    pub system: bool,
    pub user_sid: Option<String>,
    pub user_name: String,
    pub machine_name: String,
    pub pid: u32,
    next_id: Arc<AtomicU64>,
    held_locks: Arc<Mutex<HashMap<PathBuf, FileIdentity>>>,
    file_identities: Arc<Mutex<HashMap<PathBuf, FileIdentity>>>,
}

impl PlainFs {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            elevated: true,
            system: false,
            user_sid: Some("S-1-5-21-0-0-0-1001".to_string()),
            user_name: "test-user".to_string(),
            machine_name: "TEST-PC".to_string(),
            pid: std::process::id(),
            next_id: Arc::new(AtomicU64::new(1)),
            held_locks: Arc::new(Mutex::new(HashMap::new())),
            file_identities: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn alloc_identity(counter: &AtomicU64) -> FileIdentity {
        let id = counter.fetch_add(1, Ordering::Relaxed);
        FileIdentity {
            volume_serial: 0,
            index_high: (id >> 32) as u32,
            index_low: id as u32,
        }
    }

    fn next_identity(&self) -> FileIdentity {
        Self::alloc_identity(&self.next_id)
    }

    fn existing_or_new_identity(&self, path: &Path) -> FileIdentity {
        let mut map = self
            .file_identities
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *map.entry(path.to_path_buf())
            .or_insert_with(|| self.next_identity())
    }

    fn try_claim_lock_path(
        &self,
        path: &Path,
        identity: FileIdentity,
    ) -> Result<PathBuf, FileIdentity> {
        let key = path.to_path_buf();
        let mut locks = self.held_locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&existing) = locks.get(&key) {
            Err(existing)
        } else {
            locks.insert(key.clone(), identity);
            Ok(key)
        }
    }

    fn release_lock_path(&self, key: &Path) {
        let mut locks = self.held_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.remove(key);
    }
}

struct PlainHeldLockFile {
    file: Option<File>,
    identity: FileIdentity,
    lock_key: Option<PathBuf>,
    held_locks: Option<Arc<Mutex<HashMap<PathBuf, FileIdentity>>>>,
    file_identities: Option<Arc<Mutex<HashMap<PathBuf, FileIdentity>>>>,
    next_id: Option<Arc<AtomicU64>>,
}

impl PlainHeldLockFile {
    fn file_mut(&mut self) -> io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("lock file handle is closed"))
    }
}

impl Drop for PlainHeldLockFile {
    fn drop(&mut self) {
        drop(self.file.take());
        if let (Some(key), Some(locks)) = (self.lock_key.take(), self.held_locks.take()) {
            locks.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
    }
}

impl HeldLockFile for PlainHeldLockFile {
    fn identity(&self) -> FileIdentity {
        self.identity
    }

    fn write_all_truncate(&mut self, bytes: &[u8]) -> io::Result<()> {
        let f = self.file_mut()?;
        f.set_len(0)?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(bytes)?;
        f.flush()
    }

    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let f = self.file_mut()?;
        f.seek(SeekFrom::Start(0))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn seek_append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let f = self.file_mut()?;
        f.seek(SeekFrom::End(0))?;
        f.write_all(bytes)?;
        f.flush()
    }

    fn file_len(&mut self) -> io::Result<u64> {
        Ok(self.file_mut()?.metadata()?.len())
    }

    fn sync_data(&mut self) -> io::Result<()> {
        self.file_mut()?.sync_data()
    }

    fn prepare_acquisition(&mut self) -> io::Result<()> {
        let Some(ref path) = self.lock_key else {
            return Ok(());
        };
        // Close handle before removing on Windows; `held_locks` still prevents concurrent opens.
        drop(self.file.take());
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        self.file = Some(file);
        if let Some(ref counter) = self.next_id {
            let fresh = PlainFs::alloc_identity(counter);
            self.identity = fresh;
            if let Some(ref locks) = self.held_locks {
                locks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(path.clone(), fresh);
            }
            if let Some(ref ids) = self.file_identities {
                ids.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(path.clone(), fresh);
            }
        }
        Ok(())
    }
}

impl SecureFs for PlainFs {
    fn default_data_dir(&self) -> io::Result<PathBuf> {
        Ok(self.data_dir.clone())
    }

    fn ensure_data_dir(&self, path: &Path, _secure: bool) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn ensure_private_dir(&self, path: &Path, _secure: bool) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn check_db_and_side_files(&self, _db_path: &Path, _secure: bool) -> io::Result<()> {
        Ok(())
    }

    fn try_open_lease_owner_file(&self, path: &Path, _secure: bool) -> io::Result<LeaseFileProbe> {
        let identity = self.existing_or_new_identity(path);
        let key = match self.try_claim_lock_path(path, identity) {
            Ok(key) => key,
            Err(held_identity) => return Ok(LeaseFileProbe::Held(held_identity)),
        };
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
        {
            Ok(file) => file,
            Err(err) => {
                self.release_lock_path(&key);
                return Err(err);
            }
        };
        Ok(LeaseFileProbe::Acquired(Box::new(PlainHeldLockFile {
            file: Some(file),
            identity,
            lock_key: Some(key),
            held_locks: Some(Arc::clone(&self.held_locks)),
            file_identities: Some(Arc::clone(&self.file_identities)),
            next_id: Some(Arc::clone(&self.next_id)),
        })))
    }

    fn open_changelog_lock(
        &self,
        path: &Path,
        _secure: bool,
        timeout: Duration,
    ) -> io::Result<Box<dyn HeldLockFile>> {
        let deadline = Instant::now() + timeout;
        loop {
            let identity = self.next_identity();
            if let Ok(key) = self.try_claim_lock_path(path, identity) {
                let file = match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)
                {
                    Ok(file) => file,
                    Err(err) => {
                        self.release_lock_path(&key);
                        return Err(err);
                    }
                };
                return Ok(Box::new(PlainHeldLockFile {
                    file: Some(file),
                    identity,
                    lock_key: Some(key),
                    held_locks: Some(Arc::clone(&self.held_locks)),
                    file_identities: None,
                    next_id: None,
                }));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out waiting for lock: {}", path.display()),
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    fn open_private_append_file(
        &self,
        path: &Path,
        _secure: bool,
        max_bytes: u64,
    ) -> io::Result<Box<dyn HeldLockFile>> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let len = file.metadata()?.len();
        if len > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "diagnostic file {} exceeds byte limit {}",
                    path.display(),
                    max_bytes
                ),
            ));
        }
        if len > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "diagnostic file {} has an incomplete final line",
                        path.display()
                    ),
                ));
            }
        }
        Ok(Box::new(PlainHeldLockFile {
            file: Some(file),
            identity: self.next_identity(),
            lock_key: None,
            held_locks: None,
            file_identities: None,
            next_id: None,
        }))
    }

    fn rotate_private_file(
        &self,
        current: &Path,
        previous: &Path,
        _secure: bool,
    ) -> io::Result<()> {
        match fs::remove_file(previous) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        fs::rename(current, previous)
    }

    fn is_elevated(&self) -> bool {
        self.elevated
    }

    fn is_system(&self) -> bool {
        self.system
    }

    fn current_user_sid(&self) -> Option<String> {
        self.user_sid.clone()
    }

    fn current_user_name(&self) -> String {
        self.user_name.clone()
    }

    fn machine_name(&self) -> String {
        self.machine_name.clone()
    }

    fn process_id(&self) -> u32 {
        self.pid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_error_predicates_and_primary_code() {
        let busy = SqliteError::new(SQLITE_BUSY, SQLITE_BUSY | (1 << 8), "locked");
        assert_eq!(busy.primary_code(), SQLITE_BUSY);
        assert!(busy.is_busy());
        assert!(!busy.is_corrupt());
        assert!(!busy.is_full());
        assert!(!busy.is_access_error());

        let corrupt = SqliteError::from_code(SQLITE_NOTADB, "not a db");
        assert!(corrupt.is_corrupt());

        let full = SqliteError::from_code(SQLITE_FULL, "disk full");
        assert!(full.is_full());

        let perm = SqliteError::from_code(SQLITE_CANTOPEN, "cannot open");
        assert!(perm.is_access_error());
    }

    #[test]
    fn sqlite_row_typed_getters() {
        let row = SqliteRow::new(vec![
            SqliteValue::from("hello"),
            SqliteValue::Null,
            SqliteValue::from(42_i64),
            SqliteValue::from(3.5_f64),
            SqliteValue::from(vec![1_u8, 2, 3]),
        ]);
        assert_eq!(row.get_string(0).unwrap(), "hello");
        assert!(row.is_null(1));
        assert_eq!(row.get_opt_string(1).unwrap(), None);
        assert_eq!(row.get_i64(2).unwrap(), 42);
        assert_eq!(row.get_i32(2).unwrap(), 42);
        assert_eq!(row.get_opt_i64(2).unwrap(), Some(42));
        assert_eq!(row.get_f64(3).unwrap(), 3.5);
        assert_eq!(row.get_blob(4).unwrap(), vec![1, 2, 3]);
        assert!(row.get_i64(0).is_err());
        assert!(row.get(99).is_err());
    }

    #[test]
    fn file_identity_formats_uppercase_hex() {
        let id = FileIdentity {
            volume_serial: 0x1A2B_3C4D,
            index_high: 0x0000_0005,
            index_low: 0xDEAD_BEEF,
        };
        assert_eq!(id.format_key(), "1A2B3C4D:00000005:DEADBEEF");
        assert_eq!(id.to_string(), "1A2B3C4D:00000005:DEADBEEF");
    }

    #[test]
    fn plain_fs_lock_append_and_rotate() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "zeroframe-plainfs-test-{}-{}",
            std::process::id(),
            nanos
        ));
        let fs_impl = PlainFs::new(&root);
        fs_impl.ensure_data_dir(&root, false).unwrap();

        let lease_path = root.join("zeroframe.db.change-owner");
        let mut lease1 = match fs_impl
            .try_open_lease_owner_file(&lease_path, false)
            .unwrap()
        {
            LeaseFileProbe::Acquired(lock) => lock,
            LeaseFileProbe::Held(id) => panic!("expected Acquired, got Held({id})"),
        };
        lease1.prepare_acquisition().unwrap();
        let id1 = lease1.identity();
        lease1.write_all_truncate(b"hello").unwrap();
        assert_eq!(lease1.read_all().unwrap(), b"hello");
        assert_eq!(lease1.file_len().unwrap(), 5);
        lease1.truncate_and_write(b"hi").unwrap();
        assert_eq!(lease1.read_all().unwrap(), b"hi");

        // Second probe while held returns Held(id1).
        match fs_impl
            .try_open_lease_owner_file(&lease_path, false)
            .unwrap()
        {
            LeaseFileProbe::Held(id) => assert_eq!(id, id1),
            LeaseFileProbe::Acquired(_) => panic!("expected Held"),
        }
        drop(lease1);

        // Non-destructive re-open keeps the same identity until prepare_acquisition runs.
        let mut lease2 = match fs_impl
            .try_open_lease_owner_file(&lease_path, false)
            .unwrap()
        {
            LeaseFileProbe::Acquired(lock) => lock,
            LeaseFileProbe::Held(id) => panic!("expected Acquired, got Held({id})"),
        };
        assert_eq!(lease2.identity(), id1);
        lease2.prepare_acquisition().unwrap();
        assert_ne!(lease2.identity(), id1);
        drop(lease2);

        // Append and rotate.
        let current = root.join("changes.jsonl");
        let previous = root.join("changes.jsonl.1");
        let mut log = fs_impl
            .open_private_append_file(&current, false, 1024)
            .unwrap();
        log.seek_append(b"{\"ok\":true}\n").unwrap();
        log.sync_data().unwrap();
        drop(log);
        fs_impl
            .rotate_private_file(&current, &previous, false)
            .unwrap();
        assert!(!current.exists());
        assert_eq!(fs::read(&previous).unwrap(), b"{\"ok\":true}\n");

        let _ = fs::remove_file(&lease_path);
        let _ = fs::remove_file(&previous);
        let _ = fs::remove_dir(&root);
    }
}
