//! Read-only smoke verification for Zeroframe (`--smoke`).
//!
//! Exercises the 7 read-only RPC endpoints against the real `zeroframe.exe host --stdio`
//! process (or `MockRpcClient` in tests) and writes `smoke.log` ending with
//! `Result: 0 (passed)` or `Result: 1 (failed)`.

use std::path::Path;
use std::time::Instant;

use zeroframe_rpc::client::{RpcTransport, call, call_no_params};
use zeroframe_rpc::contract::{
    AppEntry, ChangeStatus, ChecklistReport, GameProfile, HistoryBatch, ProfileId, SystemInfo,
    TweakSummary, TweaksListParams,
};

use crate::platform::{AppLog, ensure_data_dir_ready_for_path, write_file_atomically};

/// Result of running the read-only Zeroframe smoke checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeReport {
    pub passed: bool,
    pub lines: Vec<String>,
}

/// Runs the 7 read-only RPC verification checks against `transport` and logs progress to `log`.
pub fn run_smoke_check(transport: &dyn RpcTransport, log: &AppLog) -> SmokeReport {
    let started = Instant::now();
    let mut lines = Vec::with_capacity(16);
    let mut problems = Vec::new();

    lines.push(format!(
        "Zeroframe smoke run (pid {}, elevated={})",
        std::process::id(),
        crate::platform::is_elevated()
    ));

    // 1. system.getInfo
    match call_no_params::<SystemInfo>(transport, "system.getInfo") {
        Ok(info) => {
            if info.os.caption.trim().is_empty() {
                let msg = "system.getInfo returned an empty OS caption.".to_owned();
                problems.push(msg.clone());
                lines.push(format!("FAIL system.getInfo: {msg}"));
            } else {
                lines.push(format!(
                    "OK   system.getInfo: {} (elevated={})",
                    info.os.caption, info.elevated
                ));
            }
        }
        Err(err) => {
            let msg = format!("system.getInfo failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 2. tweaks.list (competitive profile)
    match call::<TweaksListParams, Vec<TweakSummary>>(
        transport,
        "tweaks.list",
        &TweaksListParams {
            profile: ProfileId::Competitive,
        },
    ) {
        Ok(tweaks) => {
            if tweaks.is_empty() {
                let msg = "tweaks.list(competitive) returned 0 tweaks.".to_owned();
                problems.push(msg.clone());
                lines.push(format!("FAIL tweaks.list: {msg}"));
            } else {
                lines.push(format!("OK   tweaks.list: {} tweaks", tweaks.len()));
            }
        }
        Err(err) => {
            let msg = format!("tweaks.list failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 3. apps.list
    match call_no_params::<Vec<AppEntry>>(transport, "apps.list") {
        Ok(apps) => {
            lines.push(format!("OK   apps.list: {} entries", apps.len()));
        }
        Err(err) => {
            let msg = format!("apps.list failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 4. games.list
    match call_no_params::<Vec<GameProfile>>(transport, "games.list") {
        Ok(games) => {
            lines.push(format!("OK   games.list: {} profiles", games.len()));
        }
        Err(err) => {
            let msg = format!("games.list failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 5. checklist.list
    match call_no_params::<ChecklistReport>(transport, "checklist.list") {
        Ok(report) => {
            if report.items.is_empty() {
                let msg = "checklist.list returned 0 items.".to_owned();
                problems.push(msg.clone());
                lines.push(format!("FAIL checklist.list: {msg}"));
            } else {
                lines.push(format!("OK   checklist.list: {} items", report.items.len()));
            }
        }
        Err(err) => {
            let msg = format!("checklist.list failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 6. history.list (requires administrator rights; accept needsAdmin when unelevated)
    let elevated = crate::platform::is_elevated();
    match call_no_params::<Vec<HistoryBatch>>(transport, "history.list") {
        Ok(batches) => {
            lines.push(format!("OK   history.list: {} batches", batches.len()));
        }
        Err(err) if !elevated && err.code == "needsAdmin" => {
            lines.push("OK   history.list: needsAdmin (expected unelevated)".to_owned());
        }
        Err(err) => {
            let msg = format!("history.list failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    // 7. changes.status
    match call_no_params::<ChangeStatus>(transport, "changes.status") {
        Ok(status) => {
            lines.push(format!(
                "OK   changes.status: run={}, undo={}",
                status.run.is_some(),
                status.undo.is_some()
            ));
        }
        Err(err) => {
            let msg = format!("changes.status failed: {err}");
            problems.push(msg.clone());
            lines.push(format!("FAIL {msg}"));
        }
    }

    lines.push(format!("Elapsed: {:.1}s", started.elapsed().as_secs_f64()));

    let passed = problems.is_empty();
    if passed {
        log.info("Smoke RPC checks passed.");
    } else {
        for p in &problems {
            log.error(&format!("Smoke check problem: {p}"));
        }
    }

    SmokeReport { passed, lines }
}

/// Writes an initial in-progress `smoke.log` so a stale passing log never survives a crash.
pub fn write_smoke_running(log_dir: &Path) -> Result<(), String> {
    ensure_data_dir_ready_for_path(log_dir)?;
    let path = log_dir.join("smoke.log");
    let body = format!(
        "Zeroframe smoke run (pid {})\nResult: running (still going, or killed before it ended)\n",
        std::process::id()
    );
    write_file_atomically(&path, "smoke-log", body.as_bytes())
}

/// Writes `smoke.log` inside `log_dir`, ending with `Result: 0 (passed)` or `Result: 1 (failed)`.
pub fn write_smoke_log(log_dir: &Path, report: &SmokeReport) -> Result<(), String> {
    ensure_data_dir_ready_for_path(log_dir)?;

    let path = log_dir.join("smoke.log");
    let mut content = String::new();
    for line in &report.lines {
        content.push_str(line);
        content.push('\n');
    }
    let verdict = if report.passed {
        "Result: 0 (passed)"
    } else {
        "Result: 1 (failed)"
    };
    if report.lines.last().map(String::as_str) != Some(verdict) {
        content.push_str(verdict);
        content.push('\n');
    }

    write_file_atomically(&path, "smoke-log", content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zeroframe_rpc::mock::MockRpcClient;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn smoke_check_passes_against_mock_and_writes_verdict() {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("zeroframe-smoke-test-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let log = AppLog::init_at(dir.clone());
        let mock = MockRpcClient::demo();
        let report = run_smoke_check(&mock, &log);
        assert!(report.passed, "expected pass, lines: {:?}", report.lines);

        write_smoke_log(&dir, &report).expect("write smoke.log");
        let text = fs::read_to_string(dir.join("smoke.log")).expect("read smoke.log");
        assert!(
            text.lines().last() == Some("Result: 0 (passed)"),
            "unexpected smoke.log:\n{text}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
