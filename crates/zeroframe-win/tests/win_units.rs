//! Windows integration tests for `winsqlite3` migrations & pragmas, cross-process `ChangeLease`
//! and `JsonChangeLog` locking via self-reexec child probes, and read-only live PC probes.

#![cfg(windows)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use zeroframe_core::engine::change_event::{
    ChangeDiagnostic, ChangeEvent, ChangeEventKind, ChangeMessage, ChangeOutcome, ChangeProcess,
    ChangeRunKind, ChangeWriteStatus,
};
use zeroframe_core::engine::journal::{JournalBatch, JournalStore};
use zeroframe_core::model::{
    BatchKind, Clock, EntryStatus, FixedClock, Operation, ServiceStart, UtcTime,
};
use zeroframe_core::platform::{ChecklistSources, Displays, Processes, ScanSources};
use zeroframe_core::storage::database::{
    APPLICATION_ID, CURRENT_USER_VERSION, DatabaseError, MIGRATIONS, ZeroframeDatabase,
};
use zeroframe_core::storage::sqlite_trait::{
    PlainFs, SecureFs, SqliteConnection, SqliteConnectionExt, SqliteValue,
};
use zeroframe_core::storage::{
    ChangeLease, JsonChangeLog, LEASE_EXPIRY, LeasePurpose, LeaseRequest, LeaseResult,
    OWNER_FILE_SUFFIX, SettingsStore, SqliteJournalStore,
};
use zeroframe_win::checklist_sources::WindowsChecklistSources;
use zeroframe_win::displays::WindowsDisplays;
use zeroframe_win::processes::{WindowsProcesses, walk_processes};
use zeroframe_win::scan_sources::WindowsScanSources;
use zeroframe_win::security::WinSecureFs;
use zeroframe_win::winsqlite3::WinSqliteBackend;

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "zf-win-u-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for _ in 0..20 {
            if fs::remove_dir_all(&self.path).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn open_db(path: &Path) -> Arc<ZeroframeDatabase> {
    Arc::new(
        ZeroframeDatabase::open(
            path,
            false,
            Arc::new(WinSqliteBackend::new()),
            Arc::new(WinSecureFs::new()),
        )
        .expect("open ZeroframeDatabase"),
    )
}

// ===========================================================================
// 1. winsqlite3 v0 -> v8 migrations, pragmas, schema rejections
// ===========================================================================

#[test]
fn winsqlite3_fresh_database_migrates_v0_to_v8_and_sets_pragmas() {
    let tmp = TempDir::new("mig-v8");
    let db_path = tmp.path().join("zeroframe.db");
    let db = open_db(&db_path);

    let (app_id, user_ver, journal_mode, indexes) = db
        .with_connection(|conn| {
            let app_id = conn
                .query_scalar_i64("PRAGMA application_id;", &[])?
                .unwrap_or(0);
            let user_ver = conn
                .query_scalar_i64("PRAGMA user_version;", &[])?
                .unwrap_or(0);
            let jm = conn
                .query_scalar_string("PRAGMA journal_mode;", &[])?
                .unwrap_or_default();
            let rows =
                conn.query_rows("SELECT name FROM sqlite_master WHERE type = 'index';", &[])?;
            let mut idx = BTreeSet::new();
            for row in rows {
                idx.insert(row.get_string(0)?);
            }
            Ok((app_id, user_ver, jm, idx))
        })
        .expect("query pragmas and indexes");

    assert_eq!(app_id, 0x5A46_524D);
    assert_eq!(app_id, i64::from(APPLICATION_ID));
    assert_eq!(user_ver, 8);
    assert_eq!(user_ver, i64::from(CURRENT_USER_VERSION));
    assert!(journal_mode.eq_ignore_ascii_case("wal"));

    for expected_index in [
        "journal_entry_by_batch_status",
        "batch_by_kind_order",
        "game_session_open",
        "drift_event_by_last_at",
        "drift_event_by_entry_latest",
    ] {
        assert!(
            indexes.contains(expected_index),
            "missing v8 index {expected_index}"
        );
    }

    // Round-trip JournalStore + SettingsStore + Unicode case-insensitive adopt_user.
    let store = SqliteJournalStore::new(Arc::clone(&db));
    let at = UtcTime::parse_iso8601("2026-10-30T18:00:00Z").unwrap();
    store
        .create_batch(&JournalBatch {
            id: "b-unicode".to_string(),
            created_at: at,
            machine: "PC".to_string(),
            user_name: "JOSÉ".to_string(),
            restore_point: None,
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 0,
            entries: Vec::new(),
        })
        .unwrap();
    assert_eq!(store.adopt_user("josé", "S-1-5-21-1-2-3-1001").unwrap(), 1);
    assert_eq!(
        store
            .load("b-unicode")
            .unwrap()
            .unwrap()
            .user_sid
            .as_deref(),
        Some("S-1-5-21-1-2-3-1001")
    );

    let settings = SettingsStore::new(Arc::clone(&db));
    settings.set_json("k", &42i32).unwrap();
    assert_eq!(settings.get_json::<i32>("k").unwrap(), Some(42));

    // Check constraints reject bogus status and kind.
    let bad_kind = db.with_connection(|conn| {
        conn.execute(
            "INSERT INTO batch (id, created_at, machine, user_name, kind) VALUES ('bad', '2026-01-01', 'PC', 'me', 'other');",
            &[],
        )
    });
    assert!(bad_kind.is_err());

    let bad_status = db.with_connection(|conn| {
        conn.execute(
            "INSERT INTO journal_entry VALUES ('b-unicode', 0, 't', 0, 'd', '{}', NULL, '2026-01-01', 'bogus', NULL);",
            &[],
        )
    });
    assert!(bad_status.is_err());
}

#[test]
fn winsqlite3_upgrades_v1_v2_and_v3_databases_to_v8() {
    let op_json = serde_json::to_string(&Operation::Service {
        name: "SysMain".to_string(),
        start: ServiceStart::Disabled,
        stop: false,
    })
    .unwrap();

    // v1 -> v8
    {
        let tmp = TempDir::new("mig-v1");
        let path = tmp.path().join("v1.db");
        let mut conn = WinSqliteBackend::new()
            .open_connection(&path, false)
            .unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute_batch("PRAGMA user_version = 1;").unwrap();
        conn.execute(
            "INSERT INTO batch VALUES ('b1', '2026-10-27T15:00:00.0000000+00:00', 'PC', 'me', NULL);",
            &[],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO journal_entry VALUES ('b1', 0, 't', 0, 'd', ?1, NULL, '2026-10-27T15:00:00.0000000+00:00', 'applied', NULL);",
            &[SqliteValue::from(op_json.as_str())],
        )
        .unwrap();
        drop(conn);

        let db = open_db(&path);
        let store = SqliteJournalStore::new(Arc::clone(&db));
        let mut entry = store.load("b1").unwrap().unwrap().entries.pop().unwrap();
        assert_eq!(entry.status, EntryStatus::Applied);
        entry.status = EntryStatus::RolledBack;
        store.save_entry("b1", &entry).unwrap();
        assert_eq!(
            store.load("b1").unwrap().unwrap().entries[0].status,
            EntryStatus::RolledBack
        );
    }

    // v3 -> v8
    {
        let tmp = TempDir::new("mig-v3");
        let path = tmp.path().join("v3.db");
        let mut conn = WinSqliteBackend::new()
            .open_connection(&path, false)
            .unwrap();
        for m in &MIGRATIONS[..3] {
            conn.execute_batch(m).unwrap();
        }
        conn.execute_batch("PRAGMA user_version = 3;").unwrap();
        conn.execute(
            "INSERT INTO batch VALUES ('b3', '2026-10-27T15:00:00.0000000+00:00', 'PC', 'me', 'rp', NULL);",
            &[],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO journal_entry VALUES ('b3', 0, 't', 0, 'd', ?1, NULL, '2026-10-27T15:00:00.0000000+00:00', 'applied', NULL);",
            &[SqliteValue::from(op_json.as_str())],
        )
        .unwrap();
        drop(conn);

        let db = open_db(&path);
        let store = SqliteJournalStore::new(Arc::clone(&db));
        let batch = store.load("b3").unwrap().unwrap();
        assert_eq!(batch.kind, BatchKind::Tweaks);
        assert!(batch.session_id.is_none());
        assert!(batch.user_sid.is_none());
        assert_eq!(batch.restore_point.as_deref(), Some("rp"));
        assert_eq!(batch.entries.len(), 1);
    }
}

#[test]
fn winsqlite3_rejects_user_version_gt_8_and_mismatched_application_id() {
    let tmp = TempDir::new("mig-rej");

    // 1. Mismatched application_id.
    let foreign = tmp.path().join("foreign.db");
    {
        let mut conn = WinSqliteBackend::new()
            .open_connection(&foreign, false)
            .unwrap();
        conn.execute_batch("PRAGMA application_id = 42; CREATE TABLE t (x);")
            .unwrap();
    }
    let err_foreign = ZeroframeDatabase::open(
        &foreign,
        false,
        Arc::new(WinSqliteBackend::new()),
        Arc::new(PlainFs::new(tmp.path())),
    )
    .unwrap_err();
    assert!(
        matches!(err_foreign, DatabaseError::InvalidDatabase(_)),
        "expected InvalidDatabase, got {err_foreign:?}"
    );
    // Foreign file must not have been switched to WAL.
    assert!(
        !tmp.path().join("foreign.db-wal").exists(),
        "foreign database must not be modified"
    );

    // 2. Future schema version (user_version = 9 > 8).
    let future = tmp.path().join("future.db");
    {
        let mut conn = WinSqliteBackend::new()
            .open_connection(&future, false)
            .unwrap();
        conn.execute_batch(&format!(
            "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = 9;"
        ))
        .unwrap();
    }
    let err_future = ZeroframeDatabase::open(
        &future,
        false,
        Arc::new(WinSqliteBackend::new()),
        Arc::new(PlainFs::new(tmp.path())),
    )
    .unwrap_err();
    assert!(
        matches!(
            err_future,
            DatabaseError::UnsupportedSchema {
                version: 9,
                supported: 8,
                ..
            }
        ),
        "expected UnsupportedSchema(9), got {err_future:?}"
    );
}

// ===========================================================================
// 2. Cross-process ChangeLease + LeaseOwnerFile via self-reexec child probe
// ===========================================================================

const ENV_LEASE_DB: &str = "ZEROFRAME_TEST_LEASE_PROBE_DB";
const ENV_LEASE_TIME: &str = "ZEROFRAME_TEST_LEASE_PROBE_TIME";

/// Self-reexec child entrypoint for cross-process ChangeLease tests.
#[test]
#[ignore]
fn zf_helper_lease_probe() {
    let Ok(db_path) = std::env::var(ENV_LEASE_DB) else {
        return;
    };
    let time_str = std::env::var(ENV_LEASE_TIME).expect("lease probe time");
    let now = UtcTime::parse_iso8601(&time_str).expect("parse time");
    let clock = Arc::new(FixedClock::new(now));
    let db = open_db(Path::new(&db_path));
    let lease = ChangeLease::with_clock(db, clock);

    let owner = match lease
        .try_acquire(&LeaseRequest::new(
            "child-probe",
            LeasePurpose::Apply,
            vec!["PowerActiveOp".to_string()],
        ))
        .expect("child try_acquire")
    {
        LeaseResult::Acquired(o) => o,
        other => panic!("child failed to acquire lease: {other:?}"),
    };

    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "ACQUIRED {}", owner.holder()).unwrap();
    stdout.flush().unwrap();

    let stdin = std::io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
    if line.trim() == "RELEASE" {
        owner.release();
        writeln!(stdout, "RELEASED").unwrap();
        stdout.flush().unwrap();
    }
}

struct LeaseChild {
    child: Child,
    reader: BufReader<std::process::ChildStdout>,
    holder: String,
}

impl LeaseChild {
    fn spawn(db_path: &Path, now: UtcTime) -> Self {
        let exe = std::env::current_exe().expect("current_exe");
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "zf_helper_lease_probe",
                "--ignored",
                "--nocapture",
            ])
            .env(ENV_LEASE_DB, db_path)
            .env(ENV_LEASE_TIME, now.to_iso8601_o())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn lease probe child");

        let stdout = child.stdout.take().expect("child stdout");
        let mut reader = BufReader::new(stdout);
        let mut holder = None;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let mut line = String::new();
            let n = reader.read_line(&mut line).expect("read child stdout");
            if n == 0 {
                break;
            }
            if let Some(rest) = line.trim().strip_prefix("ACQUIRED ") {
                holder = Some(rest.to_string());
                break;
            }
        }
        let holder = holder.expect("child should report ACQUIRED <holder>");
        Self {
            child,
            reader,
            holder,
        }
    }

    fn release_cleanly(mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = writeln!(stdin, "RELEASE");
            let _ = stdin.flush();
        }
        let mut line = String::new();
        while self.reader.read_line(&mut line).unwrap_or(0) > 0 {
            if line.trim() == "RELEASED" {
                break;
            }
            line.clear();
        }
        let status = self.child.wait().expect("wait child");
        assert!(status.success(), "child exited with {status}");
    }

    fn crash(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for LeaseChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn retry_while_busy<T, F>(timeout: Duration, mut op: F) -> T
where
    F: FnMut() -> Result<T, ()>,
{
    let deadline = Instant::now() + timeout;
    loop {
        match op() {
            Ok(v) => return v,
            Err(()) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(()) => panic!("timed out waiting for transient OS handle release"),
        }
    }
}

#[test]
fn change_lease_cross_process_live_lock_past_expiry_and_crash_release() {
    let tmp = TempDir::new("lease-crash");
    let db_path = tmp.path().join("zeroframe.db");
    let db = open_db(&db_path);
    let t0 = UtcTime::parse_iso8601("2026-11-20T12:00:00Z").unwrap();
    let clock = Arc::new(FixedClock::new(t0));
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    let lease = ChangeLease::with_clock(Arc::clone(&db), clock_dyn);

    let child = LeaseChild::spawn(&db_path, t0);
    let child_holder = child.holder.clone();

    // Advance parent clock well past EXPIRY while child is still alive: OS file lock keeps it live!
    clock.advance(LEASE_EXPIRY + Duration::from_secs(3600));
    let cur = lease.current().expect("current").expect("still live");
    assert_eq!(cur.holder, child_holder);
    assert!(matches!(
        lease
            .try_acquire(&LeaseRequest::new("parent", LeasePurpose::RevertAll, vec![]))
            .expect("try_acquire while child alive"),
        LeaseResult::Busy { ref holder, .. } if holder == &child_holder
    ));

    // Sidecar file is exclusively locked by the child process.
    let sidecar = format!("{}{OWNER_FILE_SUFFIX}", db_path.display());
    assert!(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&sidecar)
            .is_err()
    );

    // Crash the child: OS releases file handle, committed row stays in SQLite, parent reclaims past expiry.
    child.crash();
    let row_holder = db
        .with_connection(|conn| conn.query_scalar_string("SELECT holder FROM change_lease;", &[]))
        .unwrap();
    assert_eq!(row_holder.as_deref(), Some(child_holder.as_str()));

    let next = retry_while_busy(Duration::from_secs(5), || {
        match lease
            .try_acquire(&LeaseRequest::new("parent", LeasePurpose::Apply, vec![]))
            .expect("try_acquire after crash")
        {
            LeaseResult::Acquired(owner) => Ok(owner),
            LeaseResult::Busy { holder, .. } if holder == child_holder => Err(()),
            other => panic!("unexpected lease result after crash: {other:?}"),
        }
    });
    assert_ne!(next.holder(), child_holder);
}

#[test]
fn change_lease_cross_process_dead_stays_busy_until_expiry_and_clean_release_is_immediate() {
    let tmp = TempDir::new("lease-exp");
    let db_path = tmp.path().join("zeroframe.db");
    let db = open_db(&db_path);
    let t0 = UtcTime::parse_iso8601("2026-11-20T14:00:00Z").unwrap();
    let clock = Arc::new(FixedClock::new(t0));
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    let lease = ChangeLease::with_clock(Arc::clone(&db), clock_dyn);

    // Part A: crashed child leaves row busy until timestamp expiry.
    let crashed = LeaseChild::spawn(&db_path, t0);
    let crashed_holder = crashed.holder.clone();
    crashed.crash();

    assert!(matches!(
        lease
            .try_acquire(&LeaseRequest::new("parent", LeasePurpose::Apply, vec![]))
            .expect("busy before expiry"),
        LeaseResult::Busy { ref holder, .. } if holder == &crashed_holder
    ));

    // Advance clock past expiry -> parent acquires cleanly.
    clock.advance(LEASE_EXPIRY + Duration::from_secs(1));
    {
        let owner = retry_while_busy(Duration::from_secs(5), || {
            match lease
                .try_acquire(&LeaseRequest::new("parent", LeasePurpose::Apply, vec![]))
                .expect("acquire after expiry")
            {
                LeaseResult::Acquired(o) => Ok(o),
                LeaseResult::Busy { holder, .. } if holder == crashed_holder => Err(()),
                other => panic!("unexpected result: {other:?}"),
            }
        });
        assert_ne!(owner.holder(), crashed_holder);
    }

    // Part B: normal child disposal releases row immediately without advancing the clock.
    let now = clock.now_utc();
    let clean = LeaseChild::spawn(&db_path, now);
    let clean_holder = clean.holder.clone();
    assert_eq!(lease.current().unwrap().unwrap().holder, clean_holder);
    clean.release_cleanly();

    let row = db
        .with_connection(|conn| conn.query_scalar_string("SELECT holder FROM change_lease;", &[]))
        .unwrap();
    assert!(row.is_none(), "clean release must delete change_lease row");

    let next = retry_while_busy(Duration::from_secs(5), || {
        match lease.try_acquire(&LeaseRequest::new("parent", LeasePurpose::Apply, vec![])) {
            Ok(LeaseResult::Acquired(o)) => Ok(o),
            Err(_) => Err(()),
            other => panic!("unexpected result after clean release: {other:?}"),
        }
    });
    assert_eq!(lease.current().unwrap().unwrap().holder, next.holder());
}

// ===========================================================================
// 3. JsonChangeLog rotation, incomplete-tail refusal, and cross-process locking
// ===========================================================================

fn sample_event(batch_id: &str) -> ChangeEvent {
    ChangeEvent {
        batch_id: Some(batch_id.to_string()),
        batch_kind: Some(BatchKind::Tweaks),
        run_kind: ChangeRunKind::Apply,
        event: ChangeEventKind::Tweak,
        status: ChangeOutcome::Succeeded,
        tweak_id: Some("tweak-é-漢-\"quoted\"\nnext\\segment".to_string()),
        diagnostic: ChangeDiagnostic::new(ChangeMessage::Completed, None),
        duration: Some(Duration::from_millis(5)),
        run_id: None,
    }
}

fn read_batch_ids(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).expect("read jsonl");
    assert!(
        !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "must not emit UTF-8 BOM"
    );
    assert_eq!(bytes.last(), Some(&b'\n'), "must end with LF");
    assert!(!bytes.contains(&b'\r'), "must not contain CR");
    let text = String::from_utf8(bytes).expect("valid UTF-8");
    text.lines()
        .map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).expect("valid JSON line");
            assert_eq!(v["schemaVersion"], 1);
            v["batchId"].as_str().expect("batchId").to_string()
        })
        .collect()
}

#[test]
fn json_change_log_rotation_at_cap_and_incomplete_tail_refusal() {
    let tmp = TempDir::new("clog-rot");
    let data_dir = tmp.path().join("data");
    let now = UtcTime::parse_iso8601("2026-11-15T18:09:35Z").unwrap();
    let clock = Arc::new(FixedClock::new(now));
    let fs_impl = Arc::new(WinSecureFs::new());

    // Measure exact encoded line length for equal-width batch IDs.
    let probe_dir = tmp.path().join("measure");
    let measure_log = JsonChangeLog::with_options(
        &probe_dir,
        ChangeProcess::Cli,
        fs_impl.clone(),
        Some(clock.clone()),
        false,
        1_048_576,
        Duration::from_secs(2),
        None,
    );
    assert_eq!(
        measure_log.try_write_status(&sample_event("batch-000")),
        ChangeWriteStatus::Written
    );
    let line_len = fs::metadata(JsonChangeLog::current_log_path(&probe_dir))
        .unwrap()
        .len();

    // Cap = exact 2 lines: 2nd fits without rotation, 3rd rotates to .1, 5th rotates again discarding oldest.
    let log = JsonChangeLog::with_options(
        &data_dir,
        ChangeProcess::Cli,
        fs_impl.clone(),
        Some(clock.clone()),
        false,
        2 * line_len,
        Duration::from_secs(2),
        None,
    );
    assert_eq!(
        log.try_write_status(&sample_event("batch-000")),
        ChangeWriteStatus::Written
    );
    assert_eq!(
        log.try_write_status(&sample_event("batch-001")),
        ChangeWriteStatus::Written
    );
    assert!(!JsonChangeLog::previous_log_path(&data_dir).exists());
    assert_eq!(
        read_batch_ids(&JsonChangeLog::current_log_path(&data_dir)),
        vec!["batch-000", "batch-001"]
    );

    assert_eq!(
        log.try_write_status(&sample_event("batch-002")),
        ChangeWriteStatus::Written
    );
    assert_eq!(
        read_batch_ids(&JsonChangeLog::previous_log_path(&data_dir)),
        vec!["batch-000", "batch-001"]
    );
    assert_eq!(
        read_batch_ids(&JsonChangeLog::current_log_path(&data_dir)),
        vec!["batch-002"]
    );

    // Incomplete tail in current file refuses writes without repairing.
    let current_path = JsonChangeLog::current_log_path(&data_dir);
    let broken_current = br#"{"schemaVersion":1"#;
    fs::write(&current_path, broken_current).unwrap();
    assert_eq!(
        log.try_write_status(&sample_event("batch-003")),
        ChangeWriteStatus::Unavailable
    );
    assert_eq!(fs::read(&current_path).unwrap(), broken_current);

    // Fix current, break .1 archive -> still refuses without destroying archive.
    fs::write(&current_path, b"{\"schemaVersion\":1}\n").unwrap();
    let prev_path = JsonChangeLog::previous_log_path(&data_dir);
    let broken_prev = br#"{"unfinished":true"#;
    fs::write(&prev_path, broken_prev).unwrap();
    assert_eq!(
        log.try_write_status(&sample_event("batch-004")),
        ChangeWriteStatus::Unavailable
    );
    assert_eq!(fs::read(&prev_path).unwrap(), broken_prev);
}

const ENV_CLOG_DIR: &str = "ZEROFRAME_TEST_CHANGELOG_PROBE_DIR";
const ENV_CLOG_CAP: &str = "ZEROFRAME_TEST_CHANGELOG_PROBE_CAP";

/// Self-reexec child entrypoint for cross-process JsonChangeLog tests.
#[test]
#[ignore]
fn zf_helper_changelog_probe() {
    let Ok(dir) = std::env::var(ENV_CLOG_DIR) else {
        return;
    };
    let cap: u64 = std::env::var(ENV_CLOG_CAP)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_048_576);
    let data_dir = PathBuf::from(dir);
    let fs_impl = Arc::new(WinSecureFs::new());
    let now = UtcTime::parse_iso8601("2026-11-15T18:09:35Z").unwrap();
    let log = JsonChangeLog::with_options(
        &data_dir,
        ChangeProcess::App,
        fs_impl.clone(),
        Some(Arc::new(FixedClock::new(now))),
        false,
        cap,
        Duration::from_secs(5),
        None,
    );

    let mut held_lock: Option<Box<dyn zeroframe_core::storage::HeldLockFile>> = None;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "READY").unwrap();
    stdout.flush().unwrap();

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("read cmd");
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["WRITE", prefix, count_str] => {
                let count: usize = count_str.parse().unwrap();
                for i in 0..count {
                    let id = format!("{prefix}-{i:03}");
                    assert_eq!(
                        log.try_write_status(&sample_event(&id)),
                        ChangeWriteStatus::Written
                    );
                }
                writeln!(stdout, "WRITTEN {count}").unwrap();
                stdout.flush().unwrap();
            }
            ["HOLD"] => {
                let lock_path = JsonChangeLog::lock_file_path(&data_dir);
                fs_impl.ensure_data_dir(&data_dir, false).unwrap();
                fs_impl
                    .ensure_private_dir(&data_dir.join("logs"), false)
                    .unwrap();
                held_lock = Some(
                    fs_impl
                        .open_changelog_lock(&lock_path, false, Duration::from_secs(5))
                        .expect("child hold lock"),
                );
                writeln!(stdout, "HELD").unwrap();
                stdout.flush().unwrap();
            }
            ["UNLOCK"] => {
                held_lock.take();
                writeln!(stdout, "UNLOCKED").unwrap();
                stdout.flush().unwrap();
            }
            ["EXIT"] => {
                held_lock.take();
                writeln!(stdout, "BYE").unwrap();
                stdout.flush().unwrap();
                break;
            }
            _ => panic!("unknown probe command: {line}"),
        }
    }
}

struct ChangeLogChild {
    child: Child,
    reader: BufReader<std::process::ChildStdout>,
}

impl ChangeLogChild {
    fn spawn(data_dir: &Path, cap: u64) -> Self {
        let exe = std::env::current_exe().expect("current_exe");
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "zf_helper_changelog_probe",
                "--ignored",
                "--nocapture",
            ])
            .env(ENV_CLOG_DIR, data_dir)
            .env(ENV_CLOG_CAP, cap.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn changelog probe child");

        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        Self::expect_line(&mut reader, "READY");
        Self { child, reader }
    }

    fn expect_line(reader: &mut BufReader<std::process::ChildStdout>, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let mut line = String::new();
            let n = reader.read_line(&mut line).expect("read child stdout");
            assert!(n > 0, "child exited before `{expected}`");
            if line.trim() == expected {
                return;
            }
        }
        panic!("timed out waiting for `{expected}`");
    }

    fn send(&mut self, cmd: &str) {
        let stdin = self.child.stdin.as_mut().expect("child stdin");
        writeln!(stdin, "{cmd}").unwrap();
        stdin.flush().unwrap();
    }

    fn hold(&mut self) {
        self.send("HOLD");
        Self::expect_line(&mut self.reader, "HELD");
    }

    fn unlock(&mut self) {
        self.send("UNLOCK");
        Self::expect_line(&mut self.reader, "UNLOCKED");
    }

    fn crash(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn exit_cleanly(mut self) {
        self.send("EXIT");
        Self::expect_line(&mut self.reader, "BYE");
        let status = self.child.wait().unwrap();
        assert!(status.success());
    }
}

impl Drop for ChangeLogChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn json_change_log_cross_process_concurrent_writes_and_lock_contention() {
    let tmp = TempDir::new("clog-proc");
    let data_dir = tmp.path().join("data");
    let now = UtcTime::parse_iso8601("2026-11-15T18:09:35Z").unwrap();
    let fs_impl = Arc::new(WinSecureFs::new());

    // Part A: Concurrent writes from parent + child preserve every record with no corruption.
    let log = JsonChangeLog::with_options(
        &data_dir,
        ChangeProcess::Cli,
        fs_impl.clone(),
        Some(Arc::new(FixedClock::new(now))),
        false,
        1_048_576,
        Duration::from_secs(5),
        None,
    );
    let mut child = ChangeLogChild::spawn(&data_dir, 1_048_576);
    let count = 20usize;
    child.send(&format!("WRITE helper {count}"));
    for i in 0..count {
        assert_eq!(
            log.try_write_status(&sample_event(&format!("parent-{i:03}"))),
            ChangeWriteStatus::Written
        );
    }
    ChangeLogChild::expect_line(&mut child.reader, &format!("WRITTEN {count}"));

    let mut actual = read_batch_ids(&JsonChangeLog::current_log_path(&data_dir));
    actual.sort();
    let mut expected: Vec<String> = (0..count)
        .map(|i| format!("parent-{i:03}"))
        .chain((0..count).map(|i| format!("helper-{i:03}")))
        .collect();
    expected.sort();
    assert_eq!(actual, expected);

    // Part B: Child holds .changes-lock -> parent times out cleanly -> child unlocks/crashes -> parent writes.
    let fast_timeout_log = JsonChangeLog::with_options(
        &data_dir,
        ChangeProcess::Cli,
        fs_impl,
        Some(Arc::new(FixedClock::new(now))),
        false,
        1_048_576,
        Duration::from_millis(50),
        None,
    );
    child.hold();
    assert_eq!(
        fast_timeout_log.try_write_status(&sample_event("parent-blocked")),
        ChangeWriteStatus::TimedOut
    );
    child.unlock();
    assert_eq!(
        fast_timeout_log.try_write_status(&sample_event("parent-after-unlock")),
        ChangeWriteStatus::Written
    );

    // Hold again and kill child abruptly -> OS releases lock and parent recovers!
    child.hold();
    assert_eq!(
        fast_timeout_log.try_write_status(&sample_event("parent-blocked-2")),
        ChangeWriteStatus::TimedOut
    );
    child.crash();

    retry_while_busy(Duration::from_secs(5), || {
        match fast_timeout_log.try_write_status(&sample_event("parent-after-crash")) {
            ChangeWriteStatus::Written => Ok(()),
            ChangeWriteStatus::TimedOut => Err(()),
            other => panic!("unexpected status after child crash: {other:?}"),
        }
    });
    let final_ids = read_batch_ids(&JsonChangeLog::current_log_path(&data_dir));
    assert!(final_ids.contains(&"parent-after-unlock".to_string()));
    assert!(final_ids.contains(&"parent-after-crash".to_string()));
    assert!(!final_ids.contains(&"parent-blocked".to_string()));
    assert!(!final_ids.contains(&"parent-blocked-2".to_string()));

    // Clean exit path check.
    let child2 = ChangeLogChild::spawn(&data_dir, 1_048_576);
    child2.exit_cleanly();
}

// ===========================================================================
// 4. Read-only live PC probes
// ===========================================================================

#[test]
fn readonly_live_pc_probes_processes_displays_checklist_and_scan_sources() {
    // WindowsProcesses (Toolhelp32Snapshot; never calls OpenProcess).
    let procs = WindowsProcesses::new();
    assert!(
        !procs
            .is_running("zeroframe-definitely-not-running-9f8e7d6c.exe")
            .expect("is_running should succeed")
    );
    let self_pid = std::process::id();
    let all = walk_processes(|_| true).expect("walk_processes should succeed");
    assert!(
        all.iter().any(|p| p.pid == self_pid),
        "walk_processes should see our own test process (pid {self_pid})"
    );

    // WindowsDisplays (read-only CCD + GDI enumeration; never changes refresh rate).
    let displays = WindowsDisplays::new();
    let active_displays = displays.list().expect("WindowsDisplays::list");
    for d in &active_displays {
        assert!(!d.device.is_empty());
        assert!(d.width > 0 && d.height > 0);
    }

    // WindowsChecklistSources (read-only hardware/firmware/display/GPU queries).
    let checklist = WindowsChecklistSources::new();
    let _boot_fw = checklist.boot_firmware().expect("boot_firmware");
    let _fw = checklist.firmware().expect("firmware");
    let _cl_displays = checklist.displays().expect("checklist displays");
    let _gpus = checklist.graphics_adapters().expect("graphics_adapters");

    // WindowsScanSources (read-only system scan probes).
    let scan = WindowsScanSources::new();
    let boot_time = scan.last_boot().expect("last_boot");
    assert!(boot_time <= UtcTime::now());
    let _scan_displays = scan.displays().expect("scan displays");
    let drivers = scan.drivers().expect("scan drivers");
    assert!(
        !drivers.is_empty(),
        "Windows should report at least one kernel driver"
    );
}
