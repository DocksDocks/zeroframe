//! Private, best-effort JSONL diagnostic change log with rotation and exclusive sidecar locking.
//!
//! Pure-Rust port of `Zeroframe.Core/Storage/JsonChangeLog.cs`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::engine::change_event::{ChangeEvent, ChangeLog, ChangeProcess, ChangeWriteStatus};
use crate::model::{Clock, SystemClock};
use crate::storage::journal_store::batch_kind_to_str;
use crate::storage::sqlite_trait::{HeldLockFile, SecureFs};

/// JSONL record schema version written into every diagnostic line.
pub const SCHEMA_VERSION: u32 = 1;

/// Maximum size of a single diagnostic log generation before rotating to `.1` (1 MiB).
pub const MAX_FILE_BYTES: u64 = 1_048_576;

/// Maximum serialized byte length of a single JSONL line including its trailing `\n` (4 KiB).
pub const MAX_LINE_BYTES: usize = 4_096;

/// Maximum time to wait for the exclusive `.changes-lock` sidecar before returning `TimedOut`.
pub const LOCK_TIMEOUT: Duration = Duration::from_millis(250);

/// Callback invoked outside any lock when a diagnostic write does not succeed.
pub type UnavailableCallback = Arc<dyn Fn(ChangeWriteStatus) + Send + Sync>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangeLogRecord<'a> {
    schema_version: u32,
    time: String,
    process: &'static str,
    batch_id: Option<&'a str>,
    batch_kind: Option<&'static str>,
    run_kind: &'static str,
    event: &'static str,
    status: &'static str,
    tweak_id: Option<&'a str>,
    message: &'static str,
    error_code: Option<i32>,
    duration_ms: Option<f64>,
    run_id: Option<&'a str>,
}

/// Private, best-effort JSONL diagnostic writer shared by the CLI, App, and Service.
///
/// Writes only authored `schemaVersion: 1` metadata — never raw exception text, registry/config
/// values, snapshots, usernames, SIDs, personal paths, or tool output. An incomplete trailing
/// line (missing `\n`) in `changes.jsonl` or `changes.jsonl.1` refuses further writes without
/// attempting tail repair.
pub struct JsonChangeLog {
    data_dir: Option<PathBuf>,
    process: ChangeProcess,
    fs: Arc<dyn SecureFs>,
    clock: Arc<dyn Clock>,
    secure: bool,
    production: bool,
    max_file_bytes: u64,
    lock_timeout: Duration,
    unavailable: Option<UnavailableCallback>,
    sync: Mutex<()>,
}

impl fmt::Debug for JsonChangeLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsonChangeLog")
            .field("data_dir", &self.data_dir)
            .field("process", &self.process)
            .field("secure", &self.secure)
            .field("production", &self.production)
            .field("max_file_bytes", &self.max_file_bytes)
            .field("lock_timeout", &self.lock_timeout)
            .finish()
    }
}

impl JsonChangeLog {
    /// Creates a production diagnostic logger targeting `<default_data_dir>/logs/changes.jsonl`.
    ///
    /// Performs no file I/O on construction. Unelevated writes in production mode return
    /// [`ChangeWriteStatus::Unavailable`] and never fall back to a per-user directory.
    pub fn create(
        process: ChangeProcess,
        fs: Arc<dyn SecureFs>,
        clock: Option<Arc<dyn Clock>>,
        unavailable: Option<UnavailableCallback>,
    ) -> Self {
        Self {
            data_dir: None,
            process,
            fs,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock)),
            secure: true,
            production: true,
            max_file_bytes: MAX_FILE_BYTES,
            lock_timeout: LOCK_TIMEOUT,
            unavailable,
            sync: Mutex::new(()),
        }
    }

    /// Creates a configurable logger against an explicit data directory for tests.
    #[allow(clippy::too_many_arguments)]
    pub fn with_options(
        data_dir: impl Into<PathBuf>,
        process: ChangeProcess,
        fs: Arc<dyn SecureFs>,
        clock: Option<Arc<dyn Clock>>,
        secure: bool,
        max_file_bytes: u64,
        lock_timeout: Duration,
        unavailable: Option<UnavailableCallback>,
    ) -> Self {
        assert!(max_file_bytes > 0, "max_file_bytes must be positive");
        Self {
            data_dir: Some(data_dir.into()),
            process,
            fs,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock)),
            secure,
            production: false,
            max_file_bytes,
            lock_timeout,
            unavailable,
            sync: Mutex::new(()),
        }
    }

    /// Writes `event` and returns the detailed [`ChangeWriteStatus`].
    pub fn try_write_status(&self, event: &ChangeEvent) -> ChangeWriteStatus {
        let status = if self.production && !self.fs.is_elevated() {
            ChangeWriteStatus::Unavailable
        } else {
            let _guard = self.sync.lock().unwrap_or_else(|e| e.into_inner());
            match self.serialize_line(event) {
                Some(line) => self.write_serialized(&line),
                None => ChangeWriteStatus::Unavailable,
            }
        };

        if status != ChangeWriteStatus::Written
            && let Some(callback) = &self.unavailable
        {
            // Invoked outside `self.sync` and any file lock so callbacks may safely re-enter.
            callback(status);
        }

        status
    }

    /// Resolves the `logs/changes.jsonl` path for `data_dir`.
    pub fn current_log_path(data_dir: &Path) -> PathBuf {
        data_dir.join("logs").join("changes.jsonl")
    }

    /// Resolves the rotated `logs/changes.jsonl.1` path for `data_dir`.
    pub fn previous_log_path(data_dir: &Path) -> PathBuf {
        data_dir.join("logs").join("changes.jsonl.1")
    }

    /// Resolves the exclusive `logs/.changes-lock` sidecar path for `data_dir`.
    pub fn lock_file_path(data_dir: &Path) -> PathBuf {
        data_dir.join("logs").join(".changes-lock")
    }

    fn serialize_line(&self, event: &ChangeEvent) -> Option<Vec<u8>> {
        let record = ChangeLogRecord {
            schema_version: SCHEMA_VERSION,
            time: self.clock.now_utc().to_iso8601_z(),
            process: self.process.as_str(),
            batch_id: event.batch_id.as_deref(),
            batch_kind: event.batch_kind.map(batch_kind_to_str),
            run_kind: event.run_kind.as_str(),
            event: event.event.as_str(),
            status: event.status.as_str(),
            tweak_id: event.tweak_id.as_deref(),
            message: event.diagnostic.message.text(),
            error_code: event.diagnostic.error_code,
            duration_ms: event.duration.map(|d| d.as_secs_f64() * 1000.0),
            run_id: event.run_id.as_deref(),
        };

        let mut bytes = serde_json::to_vec(&record).ok()?;
        bytes.push(b'\n');

        if bytes.len() > MAX_LINE_BYTES || (bytes.len() as u64) > self.max_file_bytes {
            return None;
        }
        Some(bytes)
    }

    fn write_serialized(&self, line: &[u8]) -> ChangeWriteStatus {
        let data_dir = match &self.data_dir {
            Some(dir) => dir.clone(),
            None => match self.fs.default_data_dir() {
                Ok(dir) => dir,
                Err(err) => return classify_io_error(&err),
            },
        };

        let log_dir = data_dir.join("logs");
        let current_path = Self::current_log_path(&data_dir);
        let previous_path = Self::previous_log_path(&data_dir);
        let lock_path = Self::lock_file_path(&data_dir);

        if let Err(err) = self.fs.ensure_data_dir(&data_dir, self.secure) {
            return classify_io_error(&err);
        }
        if let Err(err) = self.fs.ensure_private_dir(&log_dir, self.secure) {
            return classify_io_error(&err);
        }

        let _lock = match self
            .fs
            .open_changelog_lock(&lock_path, self.secure, self.lock_timeout)
        {
            Ok(lock) => lock,
            Err(err) => return classify_io_error(&err),
        };

        // Refuse writes if an existing rotated generation (.1) is oversized or has an incomplete tail.
        if std::fs::symlink_metadata(&previous_path).is_ok() {
            let mut prev = match self.fs.open_private_append_file(
                &previous_path,
                self.secure,
                self.max_file_bytes,
            ) {
                Ok(file) => file,
                Err(err) => return classify_io_error(&err),
            };
            if let Err(err) = require_complete(prev.as_mut(), self.max_file_bytes) {
                return classify_io_error(&err);
            }
            drop(prev);
        }

        let mut current =
            match self
                .fs
                .open_private_append_file(&current_path, self.secure, self.max_file_bytes)
            {
                Ok(file) => file,
                Err(err) => return classify_io_error(&err),
            };

        let current_len = match require_complete(current.as_mut(), self.max_file_bytes) {
            Ok(len) => len,
            Err(err) => return classify_io_error(&err),
        };

        let line_len = line.len() as u64;
        if current_len > self.max_file_bytes.saturating_sub(line_len) {
            // Release handle before rotating so Windows can rename/replace cleanly.
            drop(current);
            if let Err(err) =
                self.fs
                    .rotate_private_file(&current_path, &previous_path, self.secure)
            {
                return classify_io_error(&err);
            }
            current = match self.fs.open_private_append_file(
                &current_path,
                self.secure,
                self.max_file_bytes,
            ) {
                Ok(file) => file,
                Err(err) => return classify_io_error(&err),
            };
        }

        if let Err(err) = current.seek_append(line) {
            return classify_io_error(&err);
        }
        if let Err(err) = current.sync_data() {
            return classify_io_error(&err);
        }

        ChangeWriteStatus::Written
    }
}

impl ChangeLog for JsonChangeLog {
    fn try_write(&self, event: &ChangeEvent) -> bool {
        self.try_write_status(event) == ChangeWriteStatus::Written
    }
}

fn require_complete(file: &mut dyn HeldLockFile, max_bytes: u64) -> io::Result<u64> {
    let len = file.file_len()?;
    if len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "An existing diagnostic generation exceeds its byte limit.",
        ));
    }
    if len > 0 {
        let bytes = file.read_all()?;
        if bytes.last() != Some(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "A diagnostic generation has an incomplete final line.",
            ));
        }
    }
    Ok(len)
}

fn classify_io_error(err: &io::Error) -> ChangeWriteStatus {
    if err.kind() == io::ErrorKind::TimedOut {
        return ChangeWriteStatus::TimedOut;
    }
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("unsafe")
        || msg.contains("reparse")
        || msg.contains("untrusted")
        || msg.contains("symlink")
    {
        return ChangeWriteStatus::UnsafePath;
    }
    ChangeWriteStatus::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::change_event::{
        ChangeDiagnostic, ChangeEventKind, ChangeMessage, ChangeOutcome, ChangeRunKind,
    };
    use crate::model::{BatchKind, FixedClock, UtcTime};
    use crate::storage::sqlite_trait::PlainFs;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sample_event(batch_id: Option<&str>) -> ChangeEvent {
        ChangeEvent {
            batch_id: batch_id.map(str::to_string),
            batch_kind: Some(BatchKind::Tweaks),
            run_kind: ChangeRunKind::Apply,
            event: ChangeEventKind::Tweak,
            status: ChangeOutcome::Succeeded,
            tweak_id: Some("telemetry.diagtrack".to_string()),
            diagnostic: ChangeDiagnostic::new(ChangeMessage::Completed, None),
            duration: Some(Duration::from_millis(12)),
            run_id: None,
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("zf-clog-{tag}-{}-{nanos}", std::process::id()))
    }

    fn cleanup(root: &Path) {
        let logs = root.join("logs");
        let _ = fs::remove_file(logs.join("changes.jsonl"));
        let _ = fs::remove_file(logs.join("changes.jsonl.1"));
        let _ = fs::remove_file(logs.join(".changes-lock"));
        let _ = fs::remove_dir(&logs);
        let _ = fs::remove_dir(root);
    }

    #[test]
    fn writes_exact_schema_v1_jsonl_and_rotates() {
        let root = temp_root("write");
        let fs_impl = Arc::new(PlainFs::new(&root));
        let clock = Arc::new(FixedClock::new(
            UtcTime::parse_iso8601("2026-10-28T14:25:01.1234567Z").unwrap(),
        ));
        let log = JsonChangeLog::with_options(
            &root,
            ChangeProcess::App,
            fs_impl,
            Some(clock),
            false,
            512,
            LOCK_TIMEOUT,
            None,
        );

        assert!(log.try_write(&sample_event(Some("20261028-142501-deadbeef"))));
        let content = fs::read_to_string(JsonChangeLog::current_log_path(&root)).unwrap();
        assert!(content.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(parsed["schemaVersion"], 1);
        assert_eq!(parsed["time"], "2026-10-28T14:25:01.1234567Z");
        assert_eq!(parsed["process"], "app");
        assert_eq!(parsed["batchId"], "20261028-142501-deadbeef");
        assert_eq!(parsed["batchKind"], "tweaks");
        assert_eq!(parsed["runKind"], "apply");
        assert_eq!(parsed["event"], "tweak");
        assert_eq!(parsed["status"], "succeeded");
        assert_eq!(parsed["tweakId"], "telemetry.diagtrack");
        assert_eq!(parsed["message"], "The change completed.");
        assert!(parsed["errorCode"].is_null());
        assert_eq!(parsed["durationMs"], 12.0);
        assert!(parsed["runId"].is_null());

        // Write enough lines to trigger rotation (max_file_bytes = 512).
        assert!(log.try_write(&sample_event(Some("20261028-142502-00000001"))));
        assert!(log.try_write(&sample_event(Some("20261028-142503-00000002"))));
        assert!(JsonChangeLog::previous_log_path(&root).exists());
        assert!(JsonChangeLog::current_log_path(&root).exists());

        cleanup(&root);
    }

    #[test]
    fn refuses_incomplete_tail_in_current_or_previous_without_repair() {
        let root = temp_root("tail");
        let fs_impl = Arc::new(PlainFs::new(&root));
        fs::create_dir_all(root.join("logs")).unwrap();
        let current = JsonChangeLog::current_log_path(&root);
        fs::write(&current, r#"{"schemaVersion":1}"#).unwrap(); // missing '\n'

        let log = JsonChangeLog::with_options(
            &root,
            ChangeProcess::Cli,
            fs_impl.clone(),
            None,
            false,
            MAX_FILE_BYTES,
            LOCK_TIMEOUT,
            None,
        );
        assert_eq!(
            log.try_write_status(&sample_event(None)),
            ChangeWriteStatus::Unavailable
        );
        // Must NOT repair the tail.
        assert_eq!(
            fs::read_to_string(&current).unwrap(),
            r#"{"schemaVersion":1}"#
        );

        // Now make current valid and break .1 instead.
        fs::write(&current, "{\"schemaVersion\":1}\n").unwrap();
        let previous = JsonChangeLog::previous_log_path(&root);
        fs::write(&previous, r#"{"partial":true"#).unwrap();
        assert_eq!(
            log.try_write_status(&sample_event(None)),
            ChangeWriteStatus::Unavailable
        );
        assert_eq!(fs::read_to_string(&previous).unwrap(), r#"{"partial":true"#);

        cleanup(&root);
    }

    #[test]
    fn production_unelevated_refuses_and_invokes_callback() {
        let root = temp_root("unelev");
        let mut plain = PlainFs::new(&root);
        plain.elevated = false;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);

        let log = JsonChangeLog::create(
            ChangeProcess::App,
            Arc::new(plain),
            None,
            Some(Arc::new(move |status| {
                assert_eq!(status, ChangeWriteStatus::Unavailable);
                calls_cb.fetch_add(1, Ordering::SeqCst);
            })),
        );

        assert_eq!(
            log.try_write_status(&sample_event(None)),
            ChangeWriteStatus::Unavailable
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!JsonChangeLog::current_log_path(&root).exists());
        cleanup(&root);
    }

    #[test]
    fn contended_lock_returns_timed_out() {
        let root = temp_root("lock");
        let fs_impl = Arc::new(PlainFs::new(&root));
        fs::create_dir_all(root.join("logs")).unwrap();
        let held = fs_impl
            .open_changelog_lock(
                &JsonChangeLog::lock_file_path(&root),
                false,
                Duration::from_millis(50),
            )
            .unwrap();

        let log = JsonChangeLog::with_options(
            &root,
            ChangeProcess::Service,
            fs_impl,
            None,
            false,
            MAX_FILE_BYTES,
            Duration::from_millis(20),
            None,
        );
        assert_eq!(
            log.try_write_status(&sample_event(None)),
            ChangeWriteStatus::TimedOut
        );
        drop(held);
        cleanup(&root);
    }
}
