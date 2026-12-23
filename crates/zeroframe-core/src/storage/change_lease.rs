//! Process-exclusive change lease coordinating apply, undo, DriftGuard, probe, and game sessions.
//!
//! Pure-Rust port of `Zeroframe.Core/Storage/ChangeLease.cs` and `LeaseOwnerFile.cs`.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::{Clock, SystemClock, UtcTime, hex_encode_upper, random_hex};
use crate::storage::database::ZeroframeDatabase;
use crate::storage::sqlite_trait::{
    FileIdentity, HeldLockFile, LeaseFileProbe, SqliteConnection, SqliteConnectionExt, SqliteError,
    SqliteValue,
};

/// Lease metadata expiration duration after which a crashed process's row can be reclaimed.
pub const EXPIRY: Duration = Duration::from_secs(120);

/// Interval at which a live lease owner renews its `expires_at` timestamp.
pub const RENEW_EVERY: Duration = Duration::from_secs(30);

/// Suffix appended to the database path for the exclusive lease owner lock file.
pub const OWNER_FILE_SUFFIX: &str = ".change-owner";

const MISSING_METADATA_MESSAGE: &str = "The change ownership file is held without valid lease metadata; refusing changes. Close the other Zeroframe run and try again.";

/// Why a change lease is held, which determines what an open game session refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeasePurpose {
    Apply,
    Revert,
    RevertAll,
    Drift,
    Probe,
}

impl LeasePurpose {
    /// Exact camelCase string stored in `change_lease.purpose`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Revert => "revert",
            Self::RevertAll => "revertAll",
            Self::Drift => "drift",
            Self::Probe => "probe",
        }
    }

    /// True if this purpose cannot start while any game session is open.
    pub const fn waits_for_open_session(self) -> bool {
        matches!(self, Self::RevertAll | Self::Drift | Self::Probe)
    }
}

impl fmt::Display for LeasePurpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LeasePurpose {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("apply") {
            Ok(Self::Apply)
        } else if s.eq_ignore_ascii_case("revert") {
            Ok(Self::Revert)
        } else if s.eq_ignore_ascii_case("revertAll") {
            Ok(Self::RevertAll)
        } else if s.eq_ignore_ascii_case("drift") {
            Ok(Self::Drift)
        } else if s.eq_ignore_ascii_case("probe") {
            Ok(Self::Probe)
        } else {
            Err(format!("Unknown lease purpose '{s}'"))
        }
    }
}

/// Request to acquire the exclusive change lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    /// Caller name (e.g. `"app"`, `"cli"`, `"service"`); the lease appends `#<guid32>#<sha256>`.
    pub holder: String,
    pub purpose: LeasePurpose,
    /// Resource keys the caller will modify; open game sessions conflict on overlapping keys.
    pub resources: Vec<String>,
}

impl LeaseRequest {
    pub fn new(holder: impl Into<String>, purpose: LeasePurpose, resources: Vec<String>) -> Self {
        Self {
            holder: holder.into(),
            purpose,
            resources,
        }
    }
}

/// Metadata of a currently live lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseInfo {
    pub holder: String,
    pub purpose: LeasePurpose,
    pub pid: u32,
    pub resources: BTreeSet<String>,
    pub expires_at: UtcTime,
}

/// Outcome of [`ChangeLease::try_acquire`].
#[derive(Debug)]
pub enum LeaseResult {
    /// Acquisition succeeded; dropping [`ChangeLeaseOwner`] releases the row and lock handle.
    Acquired(ChangeLeaseOwner),
    /// Another run holds the lease, or a crashed run's metadata has not yet expired.
    Busy {
        holder: String,
        purpose: LeasePurpose,
    },
    /// A game session is open and the requested purpose (`revertAll`, `drift`, `probe`) must wait.
    SessionOpen,
    /// An open game session holds these requested resource keys.
    Conflict(Vec<String>),
}

/// Failure during lease acquisition, inspection, or renewal.
#[derive(Debug)]
pub enum LeaseError {
    Io(io::Error),
    Sqlite(SqliteError),
    MissingMetadata(String),
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::Sqlite(err) => write!(f, "{err}"),
            Self::MissingMetadata(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for LeaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Sqlite(err) => Some(err),
            Self::MissingMetadata(_) => None,
        }
    }
}

impl From<io::Error> for LeaseError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<SqliteError> for LeaseError {
    fn from(value: SqliteError) -> Self {
        Self::Sqlite(value)
    }
}

/// Coordinates exclusive access across every journal-mutating path (`apply`, `revert`, `revertAll`,
/// `drift`, `probe`) and open game sessions.
#[derive(Clone)]
pub struct ChangeLease {
    db: Arc<ZeroframeDatabase>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for ChangeLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangeLease").field("db", &self.db).finish()
    }
}

impl ChangeLease {
    pub fn new(db: Arc<ZeroframeDatabase>) -> Self {
        Self {
            db,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(db: Arc<ZeroframeDatabase>, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }

    /// Computes the path of the exclusive sidecar lock file (`<db_path>.change-owner`).
    pub fn owner_file_path(db_path: &Path) -> PathBuf {
        let mut os = db_path.as_os_str().to_os_string();
        os.push(OWNER_FILE_SUFFIX);
        PathBuf::from(os)
    }

    /// Computes the uppercase SHA-256 fingerprint binding immutable lease row fields to the
    /// exclusive lock file's [`FileIdentity`]:
    /// `SHA256_UPPER("{vol}:{hi}:{lo}|{holder_prefix}|{purpose}|{pid}|{resources_json}")`.
    pub fn fingerprint(
        holder_prefix: &str,
        purpose: LeasePurpose,
        pid: u32,
        resources_json: &str,
        identity: FileIdentity,
    ) -> String {
        let metadata = format!(
            "{}:{}:{}|{}|{}|{}|{}",
            identity.volume_serial,
            identity.index_high,
            identity.index_low,
            holder_prefix,
            purpose.as_str(),
            pid,
            resources_json
        );
        let digest = Sha256::digest(metadata.as_bytes());
        hex_encode_upper(&digest)
    }

    /// Verifies that `info.holder` carries the expected SHA-256 fingerprint for `identity` and
    /// `resources_json`.
    pub fn verify_fingerprint(
        info: &LeaseInfo,
        resources_json: &str,
        identity: FileIdentity,
    ) -> bool {
        let Some((prefix, actual_fp)) = info.holder.rsplit_once('#') else {
            return false;
        };
        let expected = Self::fingerprint(prefix, info.purpose, info.pid, resources_json, identity);
        actual_fp == expected
    }

    /// Attempts to acquire the exclusive change lease inside a `BEGIN IMMEDIATE` transaction.
    pub fn try_acquire(&self, request: &LeaseRequest) -> Result<LeaseResult, LeaseError> {
        let mut conn = self.db.open_connection()?;
        conn.begin_immediate()?;

        let outcome = self.try_acquire_in_tx(conn.as_mut(), request);
        match outcome {
            Ok(LeaseResult::Acquired(owner)) => {
                if let Err(err) = conn.commit() {
                    let _ = conn.rollback();
                    // Explicitly drop the owner's lock handle without touching the rolled-back row.
                    owner.drop_handle_only();
                    return Err(LeaseError::Sqlite(err));
                }
                Ok(LeaseResult::Acquired(owner))
            }
            Ok(other) => {
                let _ = conn.rollback();
                Ok(other)
            }
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn try_acquire_in_tx(
        &self,
        conn: &mut dyn SqliteConnection,
        request: &LeaseRequest,
    ) -> Result<LeaseResult, LeaseError> {
        let owner_path = Self::owner_file_path(self.db.path());
        let probe = self
            .db
            .secure_fs()
            .try_open_lease_owner_file(&owner_path, self.db.is_secure())?;

        let now = self.clock.now_utc();
        let held = read_lease(conn)?;

        let mut file = match probe {
            LeaseFileProbe::Held(identity) => {
                let (row, _) = validate_held_row(held, identity)?;
                return Ok(LeaseResult::Busy {
                    holder: row.holder,
                    purpose: row.purpose,
                });
            }
            LeaseFileProbe::Acquired(file) => file,
        };

        if let Some((row, _)) = held
            && row.expires_at > now
        {
            return Ok(LeaseResult::Busy {
                holder: row.holder,
                purpose: row.purpose,
            });
        }

        let (open, claims) = Self::open_sessions(conn)?;
        if open && request.purpose.waits_for_open_session() {
            return Ok(LeaseResult::SessionOpen);
        }

        let mut conflict: Vec<String> = request
            .resources
            .iter()
            .filter(|key| claims.contains(key.as_str()))
            .cloned()
            .collect();
        conflict.sort();
        conflict.dedup();
        if !conflict.is_empty() {
            return Ok(LeaseResult::Conflict(conflict));
        }

        let mut sorted_resources: Vec<String> = request.resources.clone();
        sorted_resources.sort();
        sorted_resources.dedup();
        let resources_json = serde_json::to_string(&sorted_resources)
            .map_err(|e| LeaseError::MissingMetadata(e.to_string()))?;

        file.prepare_acquisition()?;
        let identity = file.identity();
        let pid = self.db.secure_fs().process_id();
        let purpose = request.purpose;
        let holder_prefix = format!("{}#{}", request.holder, random_hex(16));
        let fp = Self::fingerprint(&holder_prefix, purpose, pid, &resources_json, identity);
        let full_holder = format!("{holder_prefix}#{fp}");
        let expires_at = (now + EXPIRY).to_iso8601_o();

        conn.execute(
            "INSERT INTO change_lease (id, holder, purpose, pid, resources, expires_at) \
             VALUES (1, ?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (id) DO UPDATE SET holder = excluded.holder, purpose = excluded.purpose, \
               pid = excluded.pid, resources = excluded.resources, expires_at = excluded.expires_at;",
            &[
                SqliteValue::from(full_holder.as_str()),
                SqliteValue::from(purpose.as_str()),
                SqliteValue::from(pid),
                SqliteValue::from(resources_json.as_str()),
                SqliteValue::from(expires_at),
            ],
        )?;

        Ok(LeaseResult::Acquired(ChangeLeaseOwner {
            db: Arc::clone(&self.db),
            clock: Arc::clone(&self.clock),
            holder: full_holder,
            purpose,
            pid,
            resources_json,
            identity,
            file: Mutex::new(Some(file)),
        }))
    }

    /// Returns the currently live lease, including an expired row whose owner still holds the lock file.
    pub fn current(&self) -> Result<Option<LeaseInfo>, LeaseError> {
        let mut conn = self.db.open_connection()?;
        conn.begin_immediate()?;
        let result = Self::live(&self.db, conn.as_mut(), self.clock.now_utc());
        let _ = conn.rollback();
        result
    }

    /// Inspects whether a lease is currently live inside an already-open `BEGIN IMMEDIATE` transaction.
    /// Non-destructive: never deletes or recreates the `.change-owner` file.
    pub fn live(
        db: &ZeroframeDatabase,
        conn: &mut dyn SqliteConnection,
        now: UtcTime,
    ) -> Result<Option<LeaseInfo>, LeaseError> {
        let owner_path = Self::owner_file_path(db.path());
        let probe = db
            .secure_fs()
            .try_open_lease_owner_file(&owner_path, db.is_secure())?;

        let held = read_lease(conn)?;
        match probe {
            LeaseFileProbe::Held(identity) => {
                let (row, _) = validate_held_row(held, identity)?;
                Ok(Some(row))
            }
            LeaseFileProbe::Acquired(file) => {
                drop(file);
                Ok(held.and_then(|(row, _)| (row.expires_at > now).then_some(row)))
            }
        }
    }

    /// Returns `(any_open, claimed_keys)` across all `game_session` rows where `ended_at IS NULL`.
    pub fn open_sessions(
        conn: &mut dyn SqliteConnection,
    ) -> Result<(bool, BTreeSet<String>), LeaseError> {
        let rows = conn.query_rows(
            "SELECT claims FROM game_session WHERE ended_at IS NULL;",
            &[],
        )?;
        let open = !rows.is_empty();
        let mut claims = BTreeSet::new();
        for row in rows {
            let json = row.get_string(0)?;
            let keys: Vec<String> = serde_json::from_str(&json)
                .map_err(|_| LeaseError::MissingMetadata(MISSING_METADATA_MESSAGE.to_string()))?;
            claims.extend(keys);
        }
        Ok((open, claims))
    }
}

/// A single committed lease acquisition.
///
/// Holds the exclusive [`HeldLockFile`] handle until explicitly released or dropped. Dropping
/// always attempts to delete this owner's `change_lease` row and unconditionally releases the
/// underlying lock file handle even if SQLite cleanup fails.
pub struct ChangeLeaseOwner {
    db: Arc<ZeroframeDatabase>,
    clock: Arc<dyn Clock>,
    holder: String,
    purpose: LeasePurpose,
    pid: u32,
    resources_json: String,
    identity: FileIdentity,
    file: Mutex<Option<Box<dyn HeldLockFile>>>,
}

impl fmt::Debug for ChangeLeaseOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active = self
            .file
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        f.debug_struct("ChangeLeaseOwner")
            .field("holder", &self.holder)
            .field("purpose", &self.purpose)
            .field("pid", &self.pid)
            .field("identity", &self.identity)
            .field("active", &active)
            .finish()
    }
}

impl ChangeLeaseOwner {
    pub fn holder(&self) -> &str {
        &self.holder
    }

    pub const fn purpose(&self) -> LeasePurpose {
        self.purpose
    }

    pub const fn pid(&self) -> u32 {
        self.pid
    }

    pub const fn identity(&self) -> FileIdentity {
        self.identity
    }

    /// Checks without writing that this owner's lease row still exists with unchanged metadata
    /// and its lock handle is still held.
    pub fn verify_owned(&self) -> Result<bool, LeaseError> {
        let guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            return Ok(false);
        }
        let mut conn = self.db.open_connection()?;
        let found = conn.query_scalar_i64(
            "SELECT 1 FROM change_lease \
             WHERE id = 1 AND holder = ?1 AND purpose = ?2 AND pid = ?3 AND resources = ?4;",
            &[
                SqliteValue::from(self.holder.as_str()),
                SqliteValue::from(self.purpose.as_str()),
                SqliteValue::from(self.pid),
                SqliteValue::from(self.resources_json.as_str()),
            ],
        )?;
        Ok(found.is_some())
    }

    /// Refreshes this owner's `expires_at` timestamp; returns `false` if the row was removed or
    /// modified, or if the owner was already released.
    pub fn renew(&self) -> Result<bool, LeaseError> {
        let guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            return Ok(false);
        }
        let mut conn = self.db.open_connection()?;
        let expires_at = (self.clock.now_utc() + EXPIRY).to_iso8601_o();
        let updated = conn.execute(
            "UPDATE change_lease SET expires_at = ?1 \
             WHERE holder = ?2 AND purpose = ?3 AND pid = ?4 AND resources = ?5;",
            &[
                SqliteValue::from(expires_at),
                SqliteValue::from(self.holder.as_str()),
                SqliteValue::from(self.purpose.as_str()),
                SqliteValue::from(self.pid),
                SqliteValue::from(self.resources_json.as_str()),
            ],
        )?;
        Ok(updated == 1)
    }

    /// Releases this owner's row and closes its exclusive lock file handle (idempotent).
    pub fn release(&self) {
        let held_file = {
            let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        let Some(_file) = held_file else {
            return;
        };
        // Delete our own row best-effort; `_file` is guaranteed to drop at scope exit even if
        // opening SQLite or executing DELETE fails.
        if let Ok(mut conn) = self.db.open_connection() {
            let _ = conn.execute(
                "DELETE FROM change_lease WHERE holder = ?1;",
                &[SqliteValue::from(self.holder.as_str())],
            );
        }
    }

    /// Releases only the held file handle (used when the acquisition transaction fails to commit).
    fn drop_handle_only(&self) {
        let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        guard.take();
    }
}

impl Drop for ChangeLeaseOwner {
    fn drop(&mut self) {
        self.release();
    }
}

fn read_lease(conn: &mut dyn SqliteConnection) -> Result<Option<(LeaseInfo, String)>, LeaseError> {
    let rows = conn.query_rows(
        "SELECT holder, purpose, pid, resources, expires_at FROM change_lease WHERE id = 1;",
        &[],
    )?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };

    let holder = row.get_string(0)?;
    let purpose_str = row.get_string(1)?;
    let pid_raw = row.get_i64(2)?;
    let resources_json = row.get_string(3)?;
    let expires_str = row.get_string(4)?;

    let pid = u32::try_from(pid_raw)
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| LeaseError::MissingMetadata(MISSING_METADATA_MESSAGE.to_string()))?;
    if holder.trim().is_empty() {
        return Err(LeaseError::MissingMetadata(
            MISSING_METADATA_MESSAGE.to_string(),
        ));
    }
    let purpose = LeasePurpose::from_str(&purpose_str)
        .map_err(|_| LeaseError::MissingMetadata(MISSING_METADATA_MESSAGE.to_string()))?;
    let keys: Vec<String> = serde_json::from_str(&resources_json)
        .map_err(|_| LeaseError::MissingMetadata(MISSING_METADATA_MESSAGE.to_string()))?;
    if keys.iter().any(|k| k.trim().is_empty()) {
        return Err(LeaseError::MissingMetadata(
            MISSING_METADATA_MESSAGE.to_string(),
        ));
    }
    let expires_at = UtcTime::parse_iso8601(&expires_str)
        .map_err(|_| LeaseError::MissingMetadata(MISSING_METADATA_MESSAGE.to_string()))?;

    let info = LeaseInfo {
        holder,
        purpose,
        pid,
        resources: keys.into_iter().collect(),
        expires_at,
    };
    Ok(Some((info, resources_json)))
}

fn validate_held_row(
    held: Option<(LeaseInfo, String)>,
    identity: FileIdentity,
) -> Result<(LeaseInfo, String), LeaseError> {
    let Some((row, resources_json)) = held else {
        return Err(LeaseError::MissingMetadata(
            MISSING_METADATA_MESSAGE.to_string(),
        ));
    };
    if !has_valid_holder_fingerprint_shape(&row.holder)
        || !ChangeLease::verify_fingerprint(&row, &resources_json, identity)
    {
        return Err(LeaseError::MissingMetadata(
            MISSING_METADATA_MESSAGE.to_string(),
        ));
    }
    Ok((row, resources_json))
}

fn has_valid_holder_fingerprint_shape(holder: &str) -> bool {
    let Some((prefix, fp)) = holder.rsplit_once('#') else {
        return false;
    };
    if !prefix.contains('#') || fp.len() != 64 {
        return false;
    }
    fp.bytes()
        .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FixedClock;
    use crate::storage::database::{APPLICATION_ID, CURRENT_USER_VERSION};
    use crate::storage::sqlite_trait::{PlainFs, SQLITE_IOERR, SecureFs, SqliteBackend, SqliteRow};

    #[derive(Default)]
    struct LeaseDbState {
        row: Option<(String, String, i64, String, String)>,
        open_session_claims: Vec<String>,
        fail_next_open: bool,
    }

    struct LeaseMockBackend {
        state: Arc<Mutex<LeaseDbState>>,
    }

    struct LeaseMockConn {
        state: Arc<Mutex<LeaseDbState>>,
    }

    impl SqliteBackend for LeaseMockBackend {
        fn open(
            &self,
            _path: &Path,
            _read_only: bool,
        ) -> Result<Box<dyn SqliteConnection>, SqliteError> {
            let st = self.state.lock().unwrap();
            if st.fail_next_open {
                return Err(SqliteError::from_code(SQLITE_IOERR, "simulated db failure"));
            }
            drop(st);
            Ok(Box::new(LeaseMockConn {
                state: Arc::clone(&self.state),
            }))
        }
    }

    impl SqliteConnection for LeaseMockConn {
        fn execute_batch(&mut self, _sql: &str) -> Result<(), SqliteError> {
            Ok(())
        }
        fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError> {
            let mut st = self.state.lock().unwrap();
            if sql.starts_with("INSERT INTO change_lease") {
                if let (
                    Some(SqliteValue::Text(h)),
                    Some(SqliteValue::Text(p)),
                    Some(SqliteValue::Integer(pid)),
                    Some(SqliteValue::Text(r)),
                    Some(SqliteValue::Text(e)),
                ) = (
                    params.first(),
                    params.get(1),
                    params.get(2),
                    params.get(3),
                    params.get(4),
                ) {
                    st.row = Some((h.clone(), p.clone(), *pid, r.clone(), e.clone()));
                    return Ok(1);
                }
            } else if sql.starts_with("UPDATE change_lease SET expires_at") {
                if let (
                    Some(SqliteValue::Text(exp)),
                    Some(SqliteValue::Text(h)),
                    Some(SqliteValue::Text(p)),
                    Some(SqliteValue::Integer(pid)),
                    Some(SqliteValue::Text(r)),
                ) = (
                    params.first(),
                    params.get(1),
                    params.get(2),
                    params.get(3),
                    params.get(4),
                ) && let Some(row) = &mut st.row
                    && row.0 == *h
                    && row.1 == *p
                    && row.2 == *pid
                    && row.3 == *r
                {
                    row.4 = exp.clone();
                    return Ok(1);
                }
            } else if sql.starts_with("DELETE FROM change_lease")
                && let Some(SqliteValue::Text(h)) = params.first()
                && st.row.as_ref().is_some_and(|r| r.0 == *h)
            {
                st.row = None;
                return Ok(1);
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
            let st = self.state.lock().unwrap();
            if sql
                .starts_with("SELECT holder, purpose, pid, resources, expires_at FROM change_lease")
            {
                if let Some((h, p, pid, r, e)) = &st.row {
                    return Ok(vec![SqliteRow::new(vec![
                        SqliteValue::Text(h.clone()),
                        SqliteValue::Text(p.clone()),
                        SqliteValue::Integer(*pid),
                        SqliteValue::Text(r.clone()),
                        SqliteValue::Text(e.clone()),
                    ])]);
                }
            } else if sql.starts_with("SELECT 1 FROM change_lease") {
                if let (
                    Some(SqliteValue::Text(h)),
                    Some(SqliteValue::Text(p)),
                    Some(SqliteValue::Integer(pid)),
                    Some(SqliteValue::Text(r)),
                ) = (params.first(), params.get(1), params.get(2), params.get(3))
                    && let Some(row) = &st.row
                    && row.0 == *h
                    && row.1 == *p
                    && row.2 == *pid
                    && row.3 == *r
                {
                    return Ok(vec![SqliteRow::new(vec![SqliteValue::Integer(1)])]);
                }
            } else if sql.starts_with("SELECT claims FROM game_session") {
                return Ok(st
                    .open_session_claims
                    .iter()
                    .map(|c| SqliteRow::new(vec![SqliteValue::Text(c.clone())]))
                    .collect());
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
    fn purpose_strings_constants_and_fingerprint_match_spec() {
        assert_eq!(EXPIRY, Duration::from_secs(120));
        assert_eq!(RENEW_EVERY, Duration::from_secs(30));

        for (purpose, expected) in [
            (LeasePurpose::Apply, "apply"),
            (LeasePurpose::Revert, "revert"),
            (LeasePurpose::RevertAll, "revertAll"),
            (LeasePurpose::Drift, "drift"),
            (LeasePurpose::Probe, "probe"),
        ] {
            assert_eq!(purpose.as_str(), expected);
            assert_eq!(LeasePurpose::from_str(expected).unwrap(), purpose);
        }

        let id = FileIdentity {
            volume_serial: 42,
            index_high: 7,
            index_low: 99,
        };
        let fp = ChangeLease::fingerprint(
            "app#0123456789abcdef0123456789abcdef",
            LeasePurpose::Apply,
            1234,
            r#"["power"]"#,
            id,
        );
        assert_eq!(fp.len(), 64);
        assert!(
            fp.bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        );
        let expected_input = "42:7:99|app#0123456789abcdef0123456789abcdef|apply|1234|[\"power\"]";
        let expected = hex_encode_upper(&Sha256::digest(expected_input.as_bytes()));
        assert_eq!(fp, expected);
    }

    #[test]
    fn acquire_busy_renew_conflict_and_drop_even_on_db_failure() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("zf-lease-test-{}-{}", std::process::id(), nanos));
        let state = Arc::new(Mutex::new(LeaseDbState::default()));
        let backend = Arc::new(LeaseMockBackend {
            state: Arc::clone(&state),
        });
        let fs = Arc::new(PlainFs::new(&dir));
        let db = Arc::new(
            ZeroframeDatabase::open(dir.join("zeroframe.db"), false, backend, fs.clone()).unwrap(),
        );
        let clock = Arc::new(FixedClock::new(
            UtcTime::parse_iso8601("2026-10-28T12:00:00Z").unwrap(),
        ));
        let lease = ChangeLease::with_clock(db.clone(), clock.clone());

        let req = LeaseRequest::new("app", LeasePurpose::Apply, vec!["power".into()]);
        let owner = match lease.try_acquire(&req).unwrap() {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
        assert!(owner.verify_owned().unwrap());
        assert!(has_valid_holder_fingerprint_shape(owner.holder()));

        // Second caller sees Busy while handle is held.
        let second = lease.try_acquire(&req).unwrap();
        assert!(matches!(
            second,
            LeaseResult::Busy {
                purpose: LeasePurpose::Apply,
                ..
            }
        ));

        // Even past expiry, live() still sees the owner while handle is held.
        clock.advance(Duration::from_secs(300));
        let live = lease.current().unwrap().unwrap();
        assert_eq!(live.holder, owner.holder());
        assert!(ChangeLease::verify_fingerprint(
            &live,
            r#"["power"]"#,
            owner.identity()
        ));

        // Renew updates expires_at.
        assert!(owner.renew().unwrap());

        // Simulate DB failure during drop: handle MUST still be released!
        state.lock().unwrap().fail_next_open = true;
        drop(owner);
        state.lock().unwrap().fail_next_open = false;

        // Lock handle is free (row survived only because DB failed, advance past expiry to reclaim).
        clock.advance(Duration::from_secs(200));
        state.lock().unwrap().open_session_claims = vec![r#"["power","updates"]"#.into()];

        let conflict = lease.try_acquire(&req).unwrap();
        assert!(matches!(conflict, LeaseResult::Conflict(keys) if keys == vec!["power"]));

        let revert_all = lease
            .try_acquire(&LeaseRequest::new("cli", LeasePurpose::RevertAll, vec![]))
            .unwrap();
        assert!(matches!(revert_all, LeaseResult::SessionOpen));

        let _ = std::fs::remove_file(ChangeLease::owner_file_path(db.path()));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn current_and_live_are_nondestructive_and_reject_fingerprint_mismatch() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("zf-lease-fp-test-{}-{}", std::process::id(), nanos));
        let state = Arc::new(Mutex::new(LeaseDbState::default()));
        let backend = Arc::new(LeaseMockBackend {
            state: Arc::clone(&state),
        });
        let fs = Arc::new(PlainFs::new(&dir));
        let db = Arc::new(
            ZeroframeDatabase::open(dir.join("zeroframe.db"), false, backend, fs.clone()).unwrap(),
        );
        let clock = Arc::new(FixedClock::new(
            UtcTime::parse_iso8601("2026-10-28T12:00:00Z").unwrap(),
        ));
        let lease = ChangeLease::with_clock(db.clone(), clock.clone());

        let req = LeaseRequest::new("app", LeasePurpose::Apply, vec!["power".into()]);
        let owner = match lease.try_acquire(&req).unwrap() {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
        let owner_id = owner.identity();
        let owner_path = ChangeLease::owner_file_path(db.path());
        assert!(owner_path.exists());

        // Tamper with the stored row's pid so the SHA-256 fingerprint no longer matches owner_id.
        {
            let mut st = state.lock().unwrap();
            let row = st.row.as_mut().unwrap();
            row.2 += 1;
        }

        // Both current() and try_acquire() MUST reject the mismatched fingerprint.
        assert!(matches!(
            lease.current(),
            Err(LeaseError::MissingMetadata(_))
        ));
        assert!(matches!(
            lease.try_acquire(&req),
            Err(LeaseError::MissingMetadata(_))
        ));

        // Restore valid row, release owner, and verify current() does NOT recreate/change identity.
        {
            let mut st = state.lock().unwrap();
            st.row.as_mut().unwrap().2 -= 1;
        }
        drop(owner);
        assert!(lease.current().unwrap().is_none());

        // Probing directly after current() should still see the exact same file identity (not recreated).
        match fs.try_open_lease_owner_file(&owner_path, false).unwrap() {
            LeaseFileProbe::Acquired(lock) => assert_eq!(lock.identity(), owner_id),
            LeaseFileProbe::Held(_) => panic!("expected unheld"),
        }

        // Conflict / SessionOpen must NOT call prepare_acquisition() or mint a new identity.
        state.lock().unwrap().open_session_claims = vec![r#"["power"]"#.into()];
        assert!(matches!(
            lease.try_acquire(&req).unwrap(),
            LeaseResult::Conflict(_)
        ));
        assert!(matches!(
            lease
                .try_acquire(&LeaseRequest::new("cli", LeasePurpose::RevertAll, vec![]))
                .unwrap(),
            LeaseResult::SessionOpen
        ));
        match fs.try_open_lease_owner_file(&owner_path, false).unwrap() {
            LeaseFileProbe::Acquired(lock) => assert_eq!(lock.identity(), owner_id),
            LeaseFileProbe::Held(_) => panic!("expected unheld"),
        }

        let _ = std::fs::remove_file(owner_path);
        let _ = std::fs::remove_dir(&dir);
    }
}
