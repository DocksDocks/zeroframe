//! Integration tests for `zeroframe-cli` covering command dispatch, JSON contracts,
//! printable output sanitization, atomic file saving, and end-to-end apply/history/revert flows.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use zeroframe_cli::{
    CLI_VERBS, CORE_VERBS, MockInput, Session, is_cli_verb, run_with, sqlite_error_message,
};
use zeroframe_core::catalog::TweakCatalog;
use zeroframe_core::model::{FixedClock, UtcTime, random_hex};
use zeroframe_core::platform::fake::{
    FakeBootInfo, FakeChecklistSources, FakePciDevices, FakePlatform, FakeScanSources,
};
use zeroframe_core::storage::{
    DatabaseError, PlainFs, SQLITE_BUSY, SQLITE_CANTOPEN, SQLITE_CORRUPT, SQLITE_FULL,
    SQLITE_LOCKED, SQLITE_NOTADB, SQLITE_PERM, SQLITE_READONLY, ZeroframeDatabase,
};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zf-cli-test-{name}-{}-{}",
        std::process::id(),
        random_hex(4)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_unelevated_session(platform: FakePlatform) -> Session {
    let p_clone = platform.clone();
    Session::custom(
        Box::new(move || Ok(p_clone.context())),
        false,
        Box::new(|| {
            Err(DatabaseError::InvalidDatabase(
                "DB should not be opened when unelevated".to_string(),
            ))
        }),
        Box::new(|| Box::new(FakeScanSources::new())),
        Box::new(|| Box::new(FakeChecklistSources::new())),
        Box::new(|| Box::new(FakePciDevices::new())),
        Arc::new(FakeBootInfo::new()),
        Box::new(|| None),
    )
    .with_catalog(Arc::new(TweakCatalog::load_embedded().unwrap()))
    .with_clock(Arc::new(FixedClock::new(
        UtcTime::from_ymdhms_nanos(2026, 10, 30, 12, 0, 0, 0).unwrap(),
    )))
    .with_identity("TEST-PC", "tester", Some("S-1-5-21-1000".to_string()))
    .with_embedded_licenses("MIT License\nZeroframe third-party notices")
}

#[cfg(windows)]
fn make_elevated_session(platform: FakePlatform, db_dir: &std::path::Path) -> Session {
    let mut p = platform;
    p.is_elevated = true;
    let p_clone = p.clone();
    let db_path = db_dir.join("zeroframe.db");
    let fs_root = db_dir.to_path_buf();

    Session::custom(
        Box::new(move || Ok(p_clone.context())),
        true,
        Box::new(move || {
            let db = ZeroframeDatabase::open(
                &db_path,
                false,
                Arc::new(zeroframe_win::winsqlite3::WinSqliteBackend::new()),
                Arc::new(PlainFs::new(&fs_root)),
            )?;
            Ok(Arc::new(db))
        }),
        Box::new(|| Box::new(FakeScanSources::new())),
        Box::new(|| Box::new(FakeChecklistSources::new())),
        Box::new(|| Box::new(FakePciDevices::new())),
        Arc::new(FakeBootInfo::new()),
        Box::new(|| None),
    )
    .with_catalog(Arc::new(TweakCatalog::load_embedded().unwrap()))
    .with_clock(Arc::new(FixedClock::new(
        UtcTime::from_ymdhms_nanos(2026, 10, 30, 12, 0, 0, 0).unwrap(),
    )))
    .with_identity("TEST-PC", "tester", Some("S-1-5-21-1000".to_string()))
    .with_embedded_licenses("MIT License\nZeroframe third-party notices")
}

fn run(session: &mut Session, argv: &[&str]) -> (i32, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut stdin = MockInput::redirected();
    let code = run_with(&args(argv), &mut out, &mut err, &mut stdin, session);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn cli_verbs_and_core_verbs_expose_expected_commands() {
    assert!(CLI_VERBS.contains(&"help"));
    assert!(CLI_VERBS.contains(&"version"));
    assert!(CLI_VERBS.contains(&"-V"));
    assert!(CLI_VERBS.contains(&"licenses"));
    assert!(CLI_VERBS.contains(&"operations"));
    assert!(CLI_VERBS.contains(&"valorant"));
    assert!(!CLI_VERBS.contains(&"host"));
    assert!(!CORE_VERBS.contains(&"valorant"));
    assert!(is_cli_verb("valorant"));
    assert!(is_cli_verb("VALORANT"));
    assert!(is_cli_verb("-V"));
    assert!(!is_cli_verb("--demo"));
    assert!(!is_cli_verb("--smoke"));
}

#[test]
fn help_version_licenses_and_usage_errors() {
    let mut session = make_unelevated_session(FakePlatform::new());

    for help_arg in ["help", "--help", "-h", "/?"] {
        let (code, out, err) = run(&mut session, &[help_arg]);
        assert_eq!(code, 0, "help arg {help_arg}");
        assert!(err.is_empty());
        assert!(out.contains("Usage: Zeroframe.exe <command> [options]"));
        assert!(out.contains("valorant"));
        assert!(out.contains("licenses"));
        assert!(!out.contains("--stdio"));
    }

    for ver_arg in ["version", "--version", "-V"] {
        let (code, out, err) = run(&mut session, &[ver_arg]);
        assert_eq!(code, 0, "version arg {ver_arg}");
        assert!(err.is_empty());
        assert_eq!(out.trim(), env!("CARGO_PKG_VERSION"));
    }

    let (code, out, err) = run(&mut session, &["licenses"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("MIT License"));
    assert!(out.contains("Zeroframe third-party notices"));

    let (code, _out, err) = run(&mut session, &["not-a-verb"]);
    assert_eq!(code, 2);
    assert!(err.contains("Unknown command \"not-a-verb\"."));
    assert!(err.contains("See \"Zeroframe.exe help\"."));
}

#[test]
fn operations_outputs_valid_json_with_exact_reg_hive_variants() {
    let mut session = make_unelevated_session(FakePlatform::new());
    let (code, out, err) = run(&mut session, &["operations"]);
    assert_eq!(code, 0);
    assert!(err.contains("Only the catalog's changes"));

    let parsed: serde_json::Value =
        serde_json::from_str(&out).expect("operations stdout must be valid JSON");
    let arr = parsed.as_array().expect("operations must be a JSON array");
    assert!(!arr.is_empty());

    let mut seen_hives = std::collections::BTreeSet::new();
    for item in arr {
        assert!(item.get("tweak").and_then(|v| v.as_str()).is_some());
        let op = item
            .get("operation")
            .and_then(|v| v.as_object())
            .expect("operation object");
        assert!(op.get("kind").and_then(|v| v.as_str()).is_some());
        if let Some(hive) = op.get("hive").and_then(|v| v.as_str()) {
            assert!(
                matches!(hive, "HKLM" | "HKCU" | "HKU" | "DefaultUser"),
                "unexpected RegHive serialization: {hive}"
            );
            seen_hives.insert(hive.to_string());
        }
    }
    assert!(seen_hives.contains("HKLM"));
    assert!(seen_hives.contains("HKCU"));
}

#[test]
fn read_only_commands_and_needs_admin_formatting() {
    let mut session = make_unelevated_session(FakePlatform::new());

    let (code, out, err) = run(&mut session, &["status"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("Admin:      no"));
    assert!(out.contains("Catalog:"));

    let (code, out, err) = run(&mut session, &["list", "--tier", "safe"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("* = in your selection"));

    let (code, _out, err) = run(&mut session, &["list", "--tier", "bogus"]);
    assert_eq!(code, 2);
    assert!(err.contains("Unknown tier \"bogus\"."));
    assert!(err.contains("See \"Zeroframe.exe help\"."));

    let (code, out, err) = run(&mut session, &["plan"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("Scanning..."));
    assert!(out.contains("Already in place:"));

    let (code, out, err) = run(&mut session, &["drivers"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("Interrupts of PCI devices"));

    let (code, out, err) = run(&mut session, &["nvidia"]);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(out.contains("Reading the NVIDIA driver settings"));

    // Admin-required command prints elevated hint and exits 1.
    let (code, _out, err) = run(&mut session, &["history"]);
    assert_eq!(code, 1);
    assert!(err.contains("This needs admin rights."));
    assert!(err.contains("Zeroframe.exe history"));
}

#[test]
fn checklist_html_always_overwrites_existing_file() {
    let dir = temp_dir("checklist-html");
    let page = dir.join("checklist.html");
    fs::write(&page, "old content").unwrap();

    let mut session = make_unelevated_session(FakePlatform::new());
    let page_str = page.to_string_lossy().into_owned();
    let (code, out, err) = run(&mut session, &["checklist", "--html", &page_str]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("Saved "));

    let content = fs::read_to_string(&page).unwrap();
    assert!(content.starts_with("<!doctype html>"));
    assert!(content.contains("<title>Zeroframe checklist</title>"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sqlite_error_messages_match_csharp_codes() {
    assert!(sqlite_error_message(SQLITE_BUSY).contains("busy"));
    assert!(sqlite_error_message(SQLITE_LOCKED).contains("busy"));
    assert!(sqlite_error_message(SQLITE_PERM).contains("Check permissions"));
    assert!(sqlite_error_message(SQLITE_READONLY).contains("Check permissions"));
    assert!(sqlite_error_message(SQLITE_CANTOPEN).contains("Check permissions"));
    assert!(sqlite_error_message(SQLITE_FULL).contains("disk is full"));
    assert!(sqlite_error_message(SQLITE_CORRUPT).contains("damaged or unreadable"));
    assert!(sqlite_error_message(SQLITE_NOTADB).contains("damaged or unreadable"));
    assert!(sqlite_error_message(99).contains("storage error 99"));
}

#[cfg(windows)]
#[test]
fn elevated_select_export_apply_history_and_revert_roundtrip() {
    let dir = temp_dir("e2e");
    let platform = FakePlatform::new();
    let mut session = make_elevated_session(platform, &dir);

    // Select a single known safe tweak via export/profile flow
    let (code, out, err) = run(&mut session, &["select"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("Selected:"));

    // Export profile refuses overwrite without --yes, succeeds with --yes
    let profile_path = dir.join("my-profile.json");
    let profile_str = profile_path.to_string_lossy().into_owned();
    let (code, out, err) = run(&mut session, &["export-profile", &profile_str]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("Saved "));

    let (code, _out, err) = run(&mut session, &["export-profile", &profile_str]);
    assert_eq!(code, 2);
    assert!(err.contains("already exists. Pass --yes to overwrite it."));

    let (code, _out, err) = run(&mut session, &["export-profile", &profile_str, "--yes"]);
    assert_eq!(code, 0, "stderr: {err}");

    // Apply --dry-run does not create a batch
    let (code, _out, err) = run(&mut session, &["apply", "--dry-run"]);
    assert_eq!(code, 0, "stderr: {err}");

    let (code, out, err) = run(&mut session, &["history"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("No changes yet."));

    // Create a minimal single-tweak profile and apply + revert it
    let mini_profile = dir.join("mini.json");
    fs::write(
        &mini_profile,
        r#"{ "version": 3, "profiles": [], "include": ["shell.file-extensions"], "exclude": [] }"#,
    )
    .unwrap();
    let mini_str = mini_profile.to_string_lossy().into_owned();
    let (code, out, err) = run(
        &mut session,
        &[
            "apply",
            "--profile",
            &mini_str,
            "--yes",
            "--no-restore-point",
        ],
    );
    assert_eq!(code, 0, "out: {out}\nerr: {err}");
    assert!(out.contains("Done:"));
    assert!(out.contains("Undo with: zeroframe revert "));

    let (code, out, err) = run(&mut session, &["history"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("in effect"));

    let (code, out, err) = run(&mut session, &["revert", "--all", "--yes"]);
    assert_eq!(code, 0, "out: {out}\nerr: {err}");
    assert!(out.contains("Restored "));

    let _ = fs::remove_dir_all(&dir);
}
