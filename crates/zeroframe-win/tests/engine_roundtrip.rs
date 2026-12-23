//! End-to-end integration tests for `TweakEngine`, `DependentUndo`, `ActiveUndoHistory`,
//! `RegistryBackup`, `Selection`, `ExplorerRestart`, `OtherAccount`, and `LiveBackend`,
//! backed by Windows' real `System32\winsqlite3.dll` (`WinSqliteBackend`) and `FakePlatform`.

#![cfg(windows)]

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use zeroframe_core::api::backend::{Backend, BackendErrorCode};
use zeroframe_core::api::dto::{
    BridgeEvent, PlanApplyParams, ProfileId, RevertAllParams, RevertBatchExtent, RevertParams,
    ScanFixParams, SetupAnswerParams, SetupApplyParams,
};
use zeroframe_core::api::live::{LiveBackend, LiveBackendDeps};
use zeroframe_core::catalog::TweakCatalog;
use zeroframe_core::catalog::power_settings::{PowerSchemes, PowerSettings};
use zeroframe_core::catalog::selection::{
    AppliedEntry, Selection, SelectionEdit, SelectionEditor, SelectionResolver,
};
use zeroframe_core::engine::active_undo_history::ActiveUndoHistory;
use zeroframe_core::engine::explorer_restart;
use zeroframe_core::engine::handler::{
    AppliedChange, HandlerError, HandlerSet, OpEval, OperationHandler, RegistryWrites,
    RestoreCheckpoint, RestoreOutcome,
};
use zeroframe_core::engine::handlers::RegistryHandler;
use zeroframe_core::engine::journal::JournalStore;
use zeroframe_core::engine::other_account::OtherAccount;
use zeroframe_core::engine::reg_file;
use zeroframe_core::engine::tweak_engine::{ApplyOptions, RevertOptions, TweakEngine};
use zeroframe_core::model::{
    Clock, EntryStatus, Evidence, FixedClock, MsiKeys, Operation, RegHive, RegKind, RegValue,
    ShellRestart, Tier, Tweak, TweakScope, TweakState, UtcTime, VanguardStatus,
};
use zeroframe_core::platform::fake::{
    FakeChecklistSources, FakePlatform, FakeScanSources, FakeSystemReader,
};
use zeroframe_core::platform::{
    NetAdapterProperty, NetAdapters, PciInterruptSupport, PlatformContext, Power, Registry,
};
use zeroframe_core::storage::sqlite_trait::{
    PlainFs, SecureFs, SqliteBackend, SqliteConnection, SqliteError, SqliteRow, SqliteValue,
};
use zeroframe_core::storage::{SqliteJournalStore, ZeroframeDatabase};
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
            "zf-win-rt-{tag}-{}-{seq}-{nanos}",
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
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn open_test_db(dir: &Path) -> Arc<ZeroframeDatabase> {
    let db_path = dir.join("zeroframe.db");
    Arc::new(
        ZeroframeDatabase::open(
            db_path,
            false,
            Arc::new(WinSqliteBackend::new()),
            Arc::new(PlainFs::new(dir)),
        )
        .expect("open temp ZeroframeDatabase backed by winsqlite3"),
    )
}

fn make_reg_op(hive: RegHive, path: &str, name: &str, dword: u32) -> Operation {
    Operation::Registry {
        hive,
        path: path.to_string(),
        name: name.to_string(),
        reg_type: RegKind::Dword,
        value: Some(json!(dword)),
        delete: false,
    }
}

fn make_tweak(id: &str, ops: Vec<Operation>, depends_on: &[&str]) -> Tweak {
    Tweak {
        id: id.to_string(),
        category: "test".to_string(),
        title: format!("Title of {id}"),
        description: "Test tweak".to_string(),
        evidence: Evidence::Recommended,
        tier: Tier::Safe,
        vanguard: VanguardStatus::Safe,
        scope: TweakScope::Machine,
        requires_reboot: false,
        ask_in_setup: false,
        suggest_remove: false,
        loses: None,
        profiles: Vec::new(),
        applies_when: Vec::new(),
        depends_on: depends_on.iter().map(|s| (*s).to_string()).collect(),
        evidence_note: "Test note.".to_string(),
        undo_note: "Restores snapshot.".to_string(),
        sources: Vec::new(),
        operations: ops,
    }
}

// ===========================================================================
// 1. Whole-catalog round-trip (new_users: false and new_users: true)
// ===========================================================================

fn run_whole_catalog_roundtrip(new_users: bool) {
    let tmp = TempDir::new(if new_users { "cat-new" } else { "cat-cur" });
    let db = open_test_db(tmp.path());
    let journal = Arc::new(SqliteJournalStore::new(Arc::clone(&db)));

    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");
    assert_eq!(
        catalog.tweaks().len(),
        157,
        "embedded catalog should contain 157 tweaks"
    );

    let fake = FakePlatform::fresh_install(&catalog);
    let before = fake.dump();
    let engine = TweakEngine::new(fake.context(), journal.clone());
    let options = ApplyOptions {
        new_users,
        allow_installs: true,
        ..ApplyOptions::default()
    };

    let applied = engine
        .apply(catalog.tweaks(), &options, None)
        .expect("whole-catalog apply should succeed");

    let batch_id = applied
        .batch_id
        .as_deref()
        .expect("apply should produce a batch id");
    for t in &applied.tweaks {
        assert!(
            t.error.is_none(),
            "tweak {} failed: {:?}",
            t.tweak_id,
            t.error
        );
        assert!(
            t.skipped.is_none(),
            "tweak {} skipped: {:?}",
            t.tweak_id,
            t.skipped
        );
    }
    assert_eq!(fake.restore_points.created().len(), 1);
    for t in catalog.tweaks() {
        let state = engine.evaluate(t, new_users).state;
        assert!(
            matches!(state, TweakState::Applied | TweakState::NotApplicable),
            "tweak {} was {:?} after apply (new_users={new_users})",
            t.id,
            state
        );
    }

    // Re-applying everything must be a no-op.
    let second = engine
        .apply(catalog.tweaks(), &options, None)
        .expect("second apply should succeed as no-op");
    assert!(
        second.batch_id.is_none(),
        "second apply should create no batch"
    );
    assert!(
        engine.backup_folder(batch_id).is_some(),
        "registry backup should exist until full undo"
    );

    // Reload the journal fresh from SQLite on disk, as a later process would.
    drop(engine);
    drop(journal);
    drop(db);
    let reopened_db = open_test_db(tmp.path());
    let reopened_journal = Arc::new(SqliteJournalStore::new(reopened_db));
    let mut batch = reopened_journal
        .load(batch_id)
        .expect("load batch from SQLite")
        .expect("batch should exist in SQLite");
    let revert_engine = TweakEngine::new(fake.context(), reopened_journal.clone());

    let reverted = revert_engine
        .revert(&mut batch, &RevertOptions::default(), None)
        .expect("revert should succeed");
    assert!(
        reverted.errors.is_empty(),
        "revert errors (new_users={new_users}):\n{}",
        reverted.errors.join("\n")
    );

    assert_eq!(
        before,
        fake.dump(),
        "platform dump must match initial fresh_install byte-for-byte (new_users={new_users})"
    );
    let summaries = reopened_journal.list().expect("list batches");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].active, 0);
    assert_eq!(fake.registry.default_user_holds(), 0);
    assert!(
        revert_engine.backup_folder(batch_id).is_none(),
        "full undo must remove the registry backup folder"
    );
}

#[test]
fn applying_the_whole_catalog_and_reverting_restores_every_value_current_user() {
    run_whole_catalog_roundtrip(false);
}

#[test]
fn applying_the_whole_catalog_and_reverting_restores_every_value_new_users() {
    run_whole_catalog_roundtrip(true);
}

// ===========================================================================
// 2. Targeted DependentUndo
// ===========================================================================

#[test]
fn dependent_undo_restores_real_catalog_pairs_dependent_first() {
    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");
    let pairs = [
        ("apps.maps", "services.maps-broker"),
        ("apps.gamebar", "gamebar.protocol-popups"),
        ("apps.onedrive-new-users", "apps.onedrive-app"),
        ("power.fast-startup-off", "power.hibernation-off"),
    ];

    for (prereq_id, dep_id) in pairs {
        let tmp = TempDir::new("dep-pair");
        let db = open_test_db(tmp.path());
        let journal = Arc::new(SqliteJournalStore::new(db));
        let fake = FakePlatform::fresh_install(&catalog);
        let before = fake.dump();
        let engine = TweakEngine::new(fake.context(), journal.clone());

        let prereq = catalog.find(prereq_id).expect("prereq exists");
        let dep = catalog.find(dep_id).expect("dependent exists");
        assert!(dep.depends_on.iter().any(|d| d == prereq_id));

        let opts = ApplyOptions {
            create_restore_point: false,
            ..ApplyOptions::default()
        };
        let applied = engine.apply(&[prereq, dep], &opts, None).expect("apply");
        assert!(applied.tweaks.iter().all(|t| t.error.is_none()));

        let mut batch = journal
            .load(applied.batch_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        let requested: BTreeSet<String> = [prereq_id.to_string()].into_iter().collect();
        let before_preview = fake.dump();

        let auto_deps = engine.dependent_undo_ids(&batch, Some(&requested));
        assert_eq!(auto_deps, vec![dep_id.to_string()]);
        assert_eq!(before_preview, fake.dump(), "preview must not mutate state");

        let mut logs = Vec::new();
        let mut sink = |line: &str| logs.push(line.to_string());
        let result = engine
            .revert(
                &mut batch,
                &RevertOptions {
                    tweak_ids: Some(requested),
                    ..RevertOptions::default()
                },
                Some(&mut sink),
            )
            .expect("revert");

        assert!(result.errors.is_empty(), "{prereq_id}: {:?}", result.errors);
        assert_eq!(result.succeeded_dependents, vec![dep_id.to_string()]);
        assert!(result.failed_dependents.is_empty());
        assert_eq!(result.restored, batch.entries.len());

        let reloaded = journal.load(&batch.id).unwrap().unwrap();
        assert!(
            reloaded
                .entries
                .iter()
                .all(|e| e.status == EntryStatus::Reverted)
        );
        assert_eq!(before, fake.dump(), "pair ({prereq_id}, {dep_id}) dump");
    }
}

#[derive(Clone)]
struct RecordingRegUndoState {
    failures: Arc<Mutex<HashSet<String>>>,
    attempts: Arc<Mutex<Vec<String>>>,
}

impl RecordingRegUndoState {
    fn new() -> Self {
        Self {
            failures: Arc::new(Mutex::new(HashSet::new())),
            attempts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn fail_on(&self, value_name: &str) {
        self.failures.lock().unwrap().insert(value_name.to_string());
    }

    fn clear_failures(&self) {
        self.failures.lock().unwrap().clear();
    }

    fn take_attempts(&self) -> Vec<String> {
        std::mem::take(&mut *self.attempts.lock().unwrap())
    }
}

struct RecordingRegUndoHandler {
    inner: RegistryHandler,
    state: RecordingRegUndoState,
}

impl RecordingRegUndoHandler {
    fn new(state: RecordingRegUndoState) -> Self {
        Self {
            inner: RegistryHandler,
            state,
        }
    }
}

impl OperationHandler for RecordingRegUndoHandler {
    fn kind(&self) -> &'static str {
        self.inner.kind()
    }

    fn describe(&self, op: &Operation) -> String {
        self.inner.describe(op)
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        self.inner.evaluate(op, ctx)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        self.inner.capture(op, ctx, clock)
    }

    fn apply(
        &self,
        op: &Operation,
        captured: &str,
        ctx: &PlatformContext,
        clock: &dyn Clock,
        writes: Option<&mut RegistryWrites>,
        journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        self.inner
            .apply(op, captured, ctx, clock, writes, journal_cb)
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        clock: &dyn Clock,
        writes: Option<&mut RegistryWrites>,
        checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let name = match op {
            Operation::Registry { name, .. } => name.clone(),
            _ => String::new(),
        };
        self.state.attempts.lock().unwrap().push(name.clone());
        if self.state.failures.lock().unwrap().contains(&name) {
            return Err(HandlerError::fatal(format!(
                "The device could not restore {name}."
            )));
        }
        self.inner
            .restore(op, snapshot, ctx, clock, writes, checkpoint)
    }
}

#[test]
fn dependent_undo_transitive_order_batch_isolation_and_retry() {
    const KEY: &str = r"SOFTWARE\DependentUndoTests";
    let root = make_tweak(
        "test.root",
        vec![make_reg_op(RegHive::Hklm, KEY, "Root", 1)],
        &[],
    );
    let middle = make_tweak(
        "test.middle",
        vec![make_reg_op(RegHive::Hklm, KEY, "Middle", 1)],
        &["test.root"],
    );
    let leaf = make_tweak(
        "test.leaf",
        vec![make_reg_op(RegHive::Hklm, KEY, "Leaf", 1)],
        &["test.middle"],
    );
    let unrelated = make_tweak(
        "test.unrelated",
        vec![make_reg_op(RegHive::Hklm, KEY, "Unrelated", 1)],
        &[],
    );
    let custom_catalog = Arc::new(TweakCatalog::new(vec![
        root.clone(),
        middle.clone(),
        leaf.clone(),
        unrelated.clone(),
    ]));
    let no_rp = ApplyOptions {
        create_restore_point: false,
        ..ApplyOptions::default()
    };

    // 1. Transitive discovery through an unrecorded middle node (already applied before batch).
    {
        let tmp = TempDir::new("dep-trans");
        let db = open_test_db(tmp.path());
        let journal = Arc::new(SqliteJournalStore::new(db));
        let fake = FakePlatform::new();
        fake.registry
            .set(RegHive::Hklm, KEY, "Middle", &RegValue::dword(1))
            .unwrap();
        let engine =
            TweakEngine::new(fake.context(), journal.clone()).with_catalog(custom_catalog.clone());
        let applied = engine
            .apply(&[root.clone(), middle.clone(), leaf.clone()], &no_rp, None)
            .unwrap();
        let mut batch = journal
            .load(applied.batch_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert!(!batch.entries.iter().any(|e| e.tweak_id == "test.middle"));

        let req: BTreeSet<String> = ["test.root".to_string()].into_iter().collect();
        assert_eq!(
            engine.dependent_undo_ids(&batch, Some(&req)),
            vec!["test.leaf"]
        );
        let res = engine
            .revert(
                &mut batch,
                &RevertOptions {
                    tweak_ids: Some(req),
                    ..RevertOptions::default()
                },
                None,
            )
            .unwrap();
        assert!(res.errors.is_empty());
        assert_eq!(res.succeeded_dependents, vec!["test.leaf"]);
        assert!(
            fake.registry
                .get(RegHive::Hklm, KEY, "Leaf")
                .unwrap()
                .is_none()
        );
        assert!(
            fake.registry
                .get(RegHive::Hklm, KEY, "Root")
                .unwrap()
                .is_none()
        );
        assert!(
            fake.registry
                .get(RegHive::Hklm, KEY, "Middle")
                .unwrap()
                .is_some()
        );
    }

    // 2. Out-of-order journal ([leaf, middle, root]) still restores Leaf -> Middle -> Root.
    {
        let tmp = TempDir::new("dep-order");
        let db = open_test_db(tmp.path());
        let journal = Arc::new(SqliteJournalStore::new(db));
        let fake = FakePlatform::new();
        let handler_state = RecordingRegUndoState::new();
        let engine = TweakEngine::new(fake.context(), journal.clone())
            .with_catalog(custom_catalog.clone())
            .with_handlers(Arc::new(HandlerSet::new(vec![Box::new(
                RecordingRegUndoHandler::new(handler_state.clone()),
            )])));

        let applied = engine
            .apply(&[leaf.clone(), middle.clone(), root.clone()], &no_rp, None)
            .unwrap();
        let mut batch = journal
            .load(applied.batch_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        let req: BTreeSet<String> = ["test.root".to_string()].into_iter().collect();

        let res = engine
            .revert(
                &mut batch,
                &RevertOptions {
                    tweak_ids: Some(req),
                    ..RevertOptions::default()
                },
                None,
            )
            .unwrap();
        assert!(res.errors.is_empty());
        assert_eq!(
            handler_state.take_attempts(),
            vec!["Leaf", "Middle", "Root"]
        );
    }

    // 3. Failed dependent blocks prerequisite and recovers cleanly on retry.
    {
        let tmp = TempDir::new("dep-fail");
        let db = open_test_db(tmp.path());
        let journal = Arc::new(SqliteJournalStore::new(db));
        let fake = FakePlatform::new();
        fake.registry
            .set(RegHive::Hklm, KEY, "Root", &RegValue::dword(37))
            .unwrap();
        let handler_state = RecordingRegUndoState::new();
        handler_state.fail_on("Leaf");
        let engine = TweakEngine::new(fake.context(), journal.clone())
            .with_catalog(custom_catalog.clone())
            .with_handlers(Arc::new(HandlerSet::new(vec![Box::new(
                RecordingRegUndoHandler::new(handler_state.clone()),
            )])));

        let applied = engine
            .apply(&[root.clone(), leaf.clone()], &no_rp, None)
            .unwrap();
        let batch_id = applied.batch_id.unwrap();
        let mut batch = journal.load(&batch_id).unwrap().unwrap();
        let req: BTreeSet<String> = ["test.root".to_string()].into_iter().collect();

        let failed = engine
            .revert(
                &mut batch,
                &RevertOptions {
                    tweak_ids: Some(req.clone()),
                    ..RevertOptions::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(failed.failed_dependents, vec!["test.leaf"]);
        assert!(failed.succeeded_dependents.is_empty());
        assert_eq!(handler_state.take_attempts(), vec!["Leaf"]);
        assert_eq!(
            fake.registry.get(RegHive::Hklm, KEY, "Root").unwrap(),
            Some(RegValue::dword(1)),
            "prerequisite must remain applied when dependent failed"
        );

        handler_state.clear_failures();
        let mut retry_batch = journal.load(&batch_id).unwrap().unwrap();
        let retry = engine
            .revert(
                &mut retry_batch,
                &RevertOptions {
                    tweak_ids: Some(req),
                    ..RevertOptions::default()
                },
                None,
            )
            .unwrap();
        assert!(retry.errors.is_empty());
        assert_eq!(retry.succeeded_dependents, vec!["test.leaf"]);
        assert_eq!(handler_state.take_attempts(), vec!["Leaf", "Root"]);
        assert_eq!(
            fake.registry.get(RegHive::Hklm, KEY, "Root").unwrap(),
            Some(RegValue::dword(37)),
            "prerequisite snapshot must be restored on retry"
        );
    }

    // 4. Never crosses batches and ignores unrelated tweaks.
    {
        let tmp = TempDir::new("dep-cross");
        let db = open_test_db(tmp.path());
        let journal = Arc::new(SqliteJournalStore::new(db));
        let fake = FakePlatform::new();
        let engine =
            TweakEngine::new(fake.context(), journal.clone()).with_catalog(custom_catalog.clone());

        let b1_id = engine
            .apply(std::slice::from_ref(&leaf), &no_rp, None)
            .unwrap()
            .batch_id
            .unwrap();
        let b2_id = engine
            .apply(&[root.clone(), unrelated.clone()], &no_rp, None)
            .unwrap()
            .batch_id
            .unwrap();
        let mut b2 = journal.load(&b2_id).unwrap().unwrap();
        let req: BTreeSet<String> = ["test.root".to_string()].into_iter().collect();

        assert!(engine.dependent_undo_ids(&b2, Some(&req)).is_empty());
        let res = engine
            .revert(
                &mut b2,
                &RevertOptions {
                    tweak_ids: Some(req),
                    ..RevertOptions::default()
                },
                None,
            )
            .unwrap();
        assert!(res.errors.is_empty());
        assert!(res.succeeded_dependents.is_empty());
        assert!(journal.load(&b1_id).unwrap().unwrap().entries[0].needs_undo());
        assert!(
            fake.registry
                .get(RegHive::Hklm, KEY, "Leaf")
                .unwrap()
                .is_some()
        );
        assert!(
            fake.registry
                .get(RegHive::Hklm, KEY, "Unrelated")
                .unwrap()
                .is_some()
        );
    }
}

// ===========================================================================
// 3. ActiveUndoHistory
// ===========================================================================

#[test]
fn active_undo_history_blocks_software_controlset_and_unreadable_newer_batches() {
    let tmp = TempDir::new("active-hist");
    let db = open_test_db(tmp.path());
    let journal = Arc::new(SqliteJournalStore::new(Arc::clone(&db)));
    let fake = FakePlatform::new();
    let engine = TweakEngine::new(fake.context(), journal.clone());
    let no_rp = ApplyOptions {
        create_restore_point: false,
        ..ApplyOptions::default()
    };

    // Older batch sets SOFTWARE\ZeroframeTest\Overlap\Val = 1 and SYSTEM\CurrentControlSet\Services\Svc\Start = 3
    let t_old_sw = make_tweak(
        "test.old.sw",
        vec![make_reg_op(
            RegHive::Hklm,
            r"SOFTWARE\ZeroframeTest\Overlap",
            "Val",
            1,
        )],
        &[],
    );
    let t_old_cs = make_tweak(
        "test.old.cs",
        vec![make_reg_op(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Services\ZfOverlapSvc",
            "Start",
            3,
        )],
        &[],
    );
    let b_old_id = engine
        .apply(&[t_old_sw, t_old_cs], &no_rp, None)
        .unwrap()
        .batch_id
        .unwrap();

    // Newer batch writes same SOFTWARE value and normalized ControlSet001 value.
    let t_new_sw = make_tweak(
        "test.new.sw",
        vec![make_reg_op(
            RegHive::Hklm,
            r"SOFTWARE\ZeroframeTest\Overlap",
            "Val",
            2,
        )],
        &[],
    );
    let t_new_cs = make_tweak(
        "test.new.cs",
        vec![make_reg_op(
            RegHive::Hklm,
            r"SYSTEM\ControlSet001\Services\ZfOverlapSvc",
            "Start",
            4,
        )],
        &[],
    );
    let b_new_id = engine
        .apply(&[t_new_sw, t_new_cs], &no_rp, None)
        .unwrap()
        .batch_id
        .unwrap();

    // ActiveUndoHistory for older batch sees both overlaps.
    let history = ActiveUndoHistory::read(journal.as_ref(), &b_old_id);
    let b_old_loaded = journal.load(&b_old_id).unwrap().unwrap();
    for entry in &b_old_loaded.entries {
        let blocker = history.blocker(&entry.operation);
        assert!(
            blocker.as_deref().is_some_and(|m| m.contains(&b_new_id)),
            "expected newer batch {b_new_id} to block {:?}, got {blocker:?}",
            entry.operation
        );
    }

    // Attempting to revert older batch is blocked by newer batch.
    let mut b_old_mut = b_old_loaded.clone();
    let blocked = engine
        .revert(&mut b_old_mut, &RevertOptions::default(), None)
        .unwrap();
    assert_eq!(blocked.restored, 0);
    assert!(
        blocked
            .blocked_by_newer_batches
            .contains(&"test.old.sw".to_string())
            && blocked
                .blocked_by_newer_batches
                .contains(&"test.old.cs".to_string()),
        "blocked_by_newer_batches={:?}",
        blocked.blocked_by_newer_batches
    );
    assert!(
        blocked.errors.iter().any(|e| e.contains(&b_new_id)),
        "expected errors to reference newer batch {b_new_id}, got {:?}",
        blocked.errors
    );

    // Reverting newer batch unblocks older batch.
    let mut b_new_mut = journal.load(&b_new_id).unwrap().unwrap();
    let undone_new = engine
        .revert(&mut b_new_mut, &RevertOptions::default(), None)
        .unwrap();
    assert!(undone_new.errors.is_empty());
    assert_eq!(undone_new.restored, 2);

    let history_after = ActiveUndoHistory::read(journal.as_ref(), &b_old_id);
    for entry in &b_old_loaded.entries {
        assert!(history_after.blocker(&entry.operation).is_none());
    }

    // Insert an unreadable newer batch directly into SQLite (invalid operation type in JSON).
    let unreadable_id = "20261201-120000-deadbeef";
    db.with_connection(|conn| {
        conn.execute(
            "INSERT INTO batch (id, created_at, machine, user_name, kind) VALUES (?1, ?2, 'PC', 'me', 'tweaks');",
            &[
                SqliteValue::from(unreadable_id),
                SqliteValue::from("2026-12-01T12:00:00.0000000+00:00"),
            ],
        )?;
        conn.execute(
            "INSERT INTO journal_entry (batch_id, seq, tweak_id, op_index, description, operation, snapshot, at, status, error) \
             VALUES (?1, 0, 'future.tweak', 0, 'future op', '{\"kind\":\"futureUnknownOp\"}', NULL, '2026-12-01T12:00:00.0000000+00:00', 'applied', NULL);",
            &[SqliteValue::from(unreadable_id)],
        )?;
        Ok(())
    })
    .unwrap();

    let blocked_by_unreadable = ActiveUndoHistory::read(journal.as_ref(), &b_old_id);
    let reason = blocked_by_unreadable
        .blocker(&b_old_loaded.entries[0].operation)
        .expect("unreadable newer batch must block older undo");
    assert!(
        reason.contains(unreadable_id),
        "expected reason to name unreadable batch {unreadable_id}, got: {reason}"
    );
}

// ===========================================================================
// 4. RegistryBackup (.reg UTF-16 LE BOM CRLF, Inexact/Unresolved, full-undo cleanup)
// ===========================================================================

#[test]
fn reg_file_utf16le_bom_crlf_roundtrip_and_value_types() {
    let cases: Vec<(&str, Option<RegValue>, &str)> = vec![
        (
            "Start",
            Some(RegValue::dword(4)),
            "\"Start\"=dword:00000004",
        ),
        (
            "Mask",
            Some(RegValue::dword(0xFFFF_FFFF)),
            "\"Mask\"=dword:ffffffff",
        ),
        (
            "Big",
            Some(RegValue::qword(0x0102_0304_0506_0708)),
            "\"Big\"=hex(b):08,07,06,05,04,03,02,01",
        ),
        (
            "Path",
            Some(RegValue::string(r#"C:\Tools\"x""#)),
            r#""Path"="C:\\Tools\\\"x\"""#,
        ),
        ("Empty", Some(RegValue::string("")), "\"Empty\"=\"\""),
        ("", Some(RegValue::string("on")), "@=\"on\""),
        (
            "Expand",
            Some(RegValue::expand_string("%A%")),
            "\"Expand\"=hex(2):25,00,41,00,25,00,00,00",
        ),
        (
            "Multi",
            Some(RegValue::multi_string(["a", "bc"])),
            "\"Multi\"=hex(7):61,00,00,00,62,00,63,00,00,00,00,00",
        ),
        (
            "NoLines",
            Some(RegValue::multi_string(Vec::<String>::new())),
            "\"NoLines\"=hex(7):00,00",
        ),
        (
            "Mask",
            Some(RegValue::binary(&[0x9E, 0x1E, 0x07, 0x80])),
            "\"Mask\"=hex:9e,1e,07,80",
        ),
        ("Nothing", Some(RegValue::binary(&[])), "\"Nothing\"=hex:"),
        (
            "Lines",
            Some(RegValue::string("a\r\nb")),
            "\"Lines\"=hex(1):61,00,0d,00,0a,00,62,00,00,00",
        ),
        ("Gone", None, "\"Gone\"=-"),
        (r#"a"b\c"#, None, r#""a\"b\\c"=-"#),
    ];

    for (name, val, expected_line) in cases {
        let line = reg_file::value(name, val.as_ref()).expect("format reg value");
        assert_eq!(line, expected_line, "reg_file::value for {name}");
    }

    assert_eq!(
        reg_file::key(&reg_file::key_path(RegHive::Hklm, r"SOFTWARE\Zeroframe")),
        r"[HKEY_LOCAL_MACHINE\SOFTWARE\Zeroframe]"
    );
    assert_eq!(
        reg_file::key_path(RegHive::DefaultUser, r"Control Panel\Desktop"),
        r"HKEY_USERS\ZeroframeDefaultUser\Control Panel\Desktop"
    );

    let sample = format!(
        "{}{}{}{}",
        reg_file::VERSION,
        reg_file::NEW_LINE,
        r"[HKEY_LOCAL_MACHINE\SOFTWARE\Zeroframe]",
        reg_file::NEW_LINE
    );
    let encoded = reg_file::encode(&sample);
    assert_eq!(
        &encoded[..2],
        &[0xFF, 0xFE],
        "must start with UTF-16 LE BOM"
    );
    let decoded = reg_file::decode(&encoded).expect("decode UTF-16 LE");
    assert_eq!(decoded, sample);
    assert!(decoded.contains("\r\n"));
}

#[test]
fn registry_backup_inexact_unresolved_markers_and_full_undo_cleanup() {
    const DATA_COLLECTION: &str = r"SOFTWARE\Policies\Microsoft\Windows\DataCollection";
    const NIC_CLASS: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";
    const NIC_KEY: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
    const UNRESOLVED_MARK: &str = "; Undo can't put this back exactly; this file keeps it.";

    let tmp = TempDir::new("reg-bak");
    let db = open_test_db(tmp.path());
    let journal = Arc::new(SqliteJournalStore::new(db));
    let fake = FakePlatform::new();
    fake.registry
        .create_key(RegHive::Hklm, r"SOFTWARE\Policies\Microsoft")
        .unwrap();
    let engine = TweakEngine::new(fake.context(), journal.clone());

    // 1. Standard registry backup: partial undo keeps it, full undo removes it.
    let t_a = make_tweak(
        "test.a",
        vec![make_reg_op(RegHive::Hklm, DATA_COLLECTION, "A", 1)],
        &[],
    );
    let t_b = make_tweak(
        "test.b",
        vec![make_reg_op(RegHive::Hklm, DATA_COLLECTION, "B", 1)],
        &[],
    );
    let b1_id = engine
        .apply(&[t_a, t_b], &ApplyOptions::default(), None)
        .unwrap()
        .batch_id
        .unwrap();
    assert!(engine.backup_folder(&b1_id).is_some());
    let text1 = fake.backups.text(&b1_id).expect("backup text");
    assert!(text1.starts_with("Windows Registry Editor Version 5.00\r\n\r\n"));
    assert!(text1.ends_with("\r\n\r\n"));

    let mut b1 = journal.load(&b1_id).unwrap().unwrap();
    let only_a: BTreeSet<String> = ["test.a".to_string()].into_iter().collect();
    engine
        .revert(
            &mut b1,
            &RevertOptions {
                tweak_ids: Some(only_a),
                ..RevertOptions::default()
            },
            None,
        )
        .unwrap();
    assert!(
        engine.backup_folder(&b1_id).is_some(),
        "partial undo must retain backup"
    );
    engine
        .revert(&mut b1, &RevertOptions::default(), None)
        .unwrap();
    assert!(
        engine.backup_folder(&b1_id).is_none(),
        "full undo must delete backup folder"
    );

    // 2. Inexact marker: NetAdapterPropertyOp where Ethernet 3 had no registry value (driver default).
    let valid = vec!["0".to_string(), "1".to_string()];
    fake.net_adapters.add_property(NetAdapterProperty {
        adapter: "Ethernet".to_string(),
        keyword: "*EEE".to_string(),
        value: Some("1".to_string()),
        valid_values: valid.clone(),
        default: Some("1".to_string()),
        driver_key: Some(format!(r"{NIC_CLASS}\0001")),
    });
    fake.net_adapters.add_property(NetAdapterProperty {
        adapter: "Ethernet 3".to_string(),
        keyword: "*EEE".to_string(),
        value: None,
        valid_values: valid,
        default: Some("1".to_string()),
        driver_key: Some(format!(r"{NIC_CLASS}\0003")),
    });
    fake.registry
        .set(
            RegHive::Hklm,
            &format!(r"{NIC_KEY}\0001"),
            "*EEE",
            &RegValue::string("1"),
        )
        .unwrap();
    fake.registry
        .create_key(RegHive::Hklm, &format!(r"{NIC_KEY}\0003"))
        .unwrap();

    let t_eee = make_tweak(
        "test.eee",
        vec![Operation::NetAdapterProperty {
            adapter: None,
            keyword: "*EEE".to_string(),
            value: "0".to_string(),
        }],
        &[],
    );
    let b2_id = engine
        .apply(&[t_eee], &ApplyOptions::default(), None)
        .unwrap()
        .batch_id
        .unwrap();
    let mut b2 = journal.load(&b2_id).unwrap().unwrap();
    engine
        .revert(&mut b2, &RevertOptions::default(), None)
        .unwrap();
    assert!(
        engine.backup_folder(&b2_id).is_some(),
        "inexact adapter restore must retain cut-down backup file"
    );
    let kept_text = fake.backups.text(&b2_id).expect("kept backup text");
    assert!(kept_text.contains(UNRESOLVED_MARK));
    assert!(kept_text.contains("Ethernet 3"));
    assert!(
        !kept_text.contains(r"\0001"),
        "exact Ethernet 1 block must be trimmed out after full undo"
    );
    let props = fake.net_adapters.get("*EEE").unwrap();
    let eth3 = props.iter().find(|p| p.adapter == "Ethernet 3").unwrap();
    assert_eq!(eth3.value.as_deref(), Some("1"));

    // 3. Unresolved marker: MsiModeOp rollback failure leaves marker; retry removes it and cleans up.
    let gpu = fake.pci_devices.add(
        "GPU",
        Some(0x0300),
        PciInterruptSupport::MSI,
        None,
        MsiKeys::HardwareKey,
        Some("gpu.inf 1.0"),
        None,
    );
    let nic = fake.pci_devices.add(
        "NIC",
        Some(0x0200),
        PciInterruptSupport::MSI,
        None,
        MsiKeys::HardwareKey,
        Some("nic.inf 1.0"),
        None,
    );
    fake.pci_devices.lock_device(&nic.instance_id);
    let pci_ref = Arc::clone(&fake.pci_devices);
    let nic_id = nic.instance_id.clone();
    let gpu_id = gpu.instance_id.clone();
    fake.pci_devices.set_setting_hook(Some(Arc::new(move |id| {
        if id == nic_id {
            pci_ref.lock_device(&gpu_id);
        }
    })));

    let t_msi = make_tweak("test.msi", vec![Operation::MsiMode], &[]);
    let b3_id = engine
        .apply(&[t_msi], &ApplyOptions::default(), None)
        .unwrap()
        .batch_id
        .unwrap();
    let text3 = fake
        .backups
        .text(&b3_id)
        .expect("msi rollback-failed backup");
    assert!(text3.contains(UNRESOLVED_MARK));
    assert!(text3.contains("VEN_GPU"));
    assert!(!text3.contains("VEN_NIC"));

    // Retry against an unlocked PCI adapter sharing the same backup store & SQLite journal:
    // unresolved block resolves and backup is deleted.
    let retry_fake = FakePlatform::new();
    retry_fake.pci_devices.add(
        "GPU",
        Some(0x0300),
        PciInterruptSupport::MSI,
        Some(1),
        MsiKeys::Properties,
        Some("gpu.inf 1.0"),
        None,
    );
    let mut retry_ctx = retry_fake.context();
    retry_ctx.backups = fake.backups.clone();
    let retry_engine = TweakEngine::new(retry_ctx, journal.clone());
    let mut b3 = journal.load(&b3_id).unwrap().unwrap();
    let retry = retry_engine
        .revert(&mut b3, &RevertOptions::default(), None)
        .unwrap();
    assert!(retry.errors.is_empty());
    assert!(
        retry_engine.backup_folder(&b3_id).is_none(),
        "resolving the last unresolved entry must delete the backup"
    );
}

// ===========================================================================
// 5. Selection (v1->v3, 11 Splits, missing version -> 1, BackWith, Clean)
// ===========================================================================

#[test]
fn selection_upgrades_splits_missing_version_back_with_and_clean() {
    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");

    // Splits has 11 entries, every entry is Safe -> Safe.
    assert_eq!(SelectionEditor::SPLITS.len(), 11);
    for &(_since, new_id, old_id) in SelectionEditor::SPLITS {
        assert_eq!(
            catalog.find(new_id).map(|t| t.tier),
            Some(Tier::Safe),
            "split new {new_id} must be Safe"
        );
        assert_eq!(
            catalog.find(old_id).map(|t| t.tier),
            Some(Tier::Safe),
            "split old {old_id} must be Safe"
        );
    }

    // v1 -> v3 carries over all 11 splits when old ids are excluded.
    let olds: Vec<String> = SelectionEditor::SPLITS
        .iter()
        .map(|s| s.2.to_string())
        .collect();
    let news: Vec<String> = SelectionEditor::SPLITS
        .iter()
        .map(|s| s.1.to_string())
        .collect();
    let upgraded_v1 = SelectionEditor::upgrade(Selection {
        version: 1,
        exclude: olds.clone(),
        ..Selection::default()
    });
    assert_eq!(upgraded_v1.version, Selection::CURRENT_VERSION);
    for n in &news {
        assert!(upgraded_v1.exclude.contains(n), "v1->v3 missing {n}");
    }

    // v2 -> v3 carries over only v3 splits, NOT v2 splits.
    let upgraded_v2 = SelectionEditor::upgrade(Selection {
        version: 2,
        exclude: vec![
            "ai.recall".to_string(),
            "ai.copilot".to_string(),
            "ads.search-web".to_string(),
        ],
        ..Selection::default()
    });
    assert_eq!(upgraded_v2.version, 3);
    assert!(upgraded_v2.exclude.contains(&"ai.copilot-user".to_string()));
    assert!(
        upgraded_v2
            .exclude
            .contains(&"ads.search-web-user".to_string())
    );
    assert!(!upgraded_v2.exclude.contains(&"ai.recall-user".to_string()));

    // Missing "version" in JSON defaults to 1 and upgrades to 3!
    let from_legacy_json = SelectionEditor::load_profile_json(
        r#"{
            "exclude": ["ai.recall", "ai.copilot"]
        }"#,
    )
    .expect("load legacy profile JSON without version");
    assert_eq!(from_legacy_json.version, 3);
    assert!(
        from_legacy_json
            .exclude
            .contains(&"ai.recall-user".to_string())
    );
    assert!(
        from_legacy_json
            .exclude
            .contains(&"ai.copilot-button".to_string())
    );
    assert!(
        from_legacy_json
            .exclude
            .contains(&"ai.copilot-user".to_string())
    );

    // SplitOff recognizes pre-split journaled ops under old id.
    let recall_op = catalog.find("ai.recall").unwrap().operations[0].clone();
    let recall_user_op = catalog.find("ai.recall-user").unwrap().operations[0].clone();
    let ids: HashSet<String> = ["ai.recall".to_string()].into_iter().collect();
    let entries = vec![
        AppliedEntry {
            batch_id: "b1".to_string(),
            seq: 0,
            tweak_id: "ai.recall".to_string(),
            operation: recall_op,
            status: EntryStatus::Reverted,
        },
        AppliedEntry {
            batch_id: "b1".to_string(),
            seq: 1,
            tweak_id: "ai.recall".to_string(),
            operation: recall_user_op,
            status: EntryStatus::Reverted,
        },
    ];
    assert_eq!(
        SelectionEditor::split_off(&catalog, &ids, &entries),
        vec!["ai.recall-user".to_string()]
    );

    // BackWith auto-exclude & restore via choose / back / take_back.
    let choose_exclude = SelectionEditor::choose(
        &Selection::default(),
        &catalog,
        &[],
        &["apps.gamebar".to_string()],
    );
    assert!(
        choose_exclude
            .left_out
            .iter()
            .any(|(id, _)| id == "gamebar.protocol-popups")
    );
    assert!(
        choose_exclude
            .updated
            .back_with
            .contains_key("gamebar.protocol-popups")
    );

    let choose_restore = SelectionEditor::choose(
        &choose_exclude.updated,
        &catalog,
        &["apps.gamebar".to_string()],
        &[],
    );
    assert!(
        choose_restore
            .back
            .contains(&"gamebar.protocol-popups".to_string())
    );
    assert!(
        !choose_restore
            .updated
            .exclude
            .contains(&"gamebar.protocol-popups".to_string())
    );

    let mut bw = BTreeMap::new();
    bw.insert(
        "power.hibernation-off".to_string(),
        vec!["power.fast-startup-off".to_string()],
    );
    let took_back = SelectionEditor::take_back(
        &Selection {
            include: vec![
                "power.fast-startup-off".to_string(),
                "power.hibernation-off".to_string(),
            ],
            back_with: bw,
            ..Selection::default()
        },
        &SelectionEdit {
            included: vec![
                "power.fast-startup-off".to_string(),
                "power.hibernation-off".to_string(),
            ],
            unexcluded: vec![
                "power.fast-startup-off".to_string(),
                "power.hibernation-off".to_string(),
            ],
        },
    );
    assert_eq!(
        SelectionEditor::back(&took_back, &["power.fast-startup-off".to_string()]),
        vec!["power.hibernation-off".to_string()]
    );

    // Clean drops retired/unknown ids and unknown back_with entries.
    let mut dirty_bw = BTreeMap::new();
    dirty_bw.insert("apps.edge".to_string(), vec!["apps.onedrive".to_string()]);
    dirty_bw.insert(
        "services.maps-broker".to_string(),
        vec!["apps.maps".to_string()],
    );
    let dirty = Selection {
        profiles: Vec::new(),
        include: vec![
            "apps.package.Microsoft.MicrosoftEdge.Stable".to_string(),
            "apps.edge".to_string(),
            "drivers.realtek-lan".to_string(),
            "apps.onedrive".to_string(),
        ],
        exclude: vec!["apps.gone".to_string(), "apps.maps".to_string()],
        back_with: dirty_bw,
        ..Selection::default()
    };
    let resolved_dirty = SelectionResolver::resolve(&catalog, &dirty);
    assert!(resolved_dirty.errors.is_empty());
    assert_eq!(resolved_dirty.tweaks.len(), 1);
    assert_eq!(resolved_dirty.tweaks[0].id, "apps.onedrive");

    let cleaned = SelectionEditor::clean(&dirty, &catalog);
    assert_eq!(cleaned.include, vec!["apps.onedrive".to_string()]);
    assert_eq!(cleaned.exclude, vec!["apps.maps".to_string()]);
    assert!(!cleaned.back_with.contains_key("apps.edge"));
    assert!(cleaned.back_with.contains_key("services.maps-broker"));
}

// ===========================================================================
// 6. ExplorerRestart and OtherAccount
// ===========================================================================

#[test]
fn explorer_restart_respects_auto_restart_shell_and_exact_keys() {
    const WINLOGON: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    const POLICIES: &str = r"Software\Policies\Microsoft\Windows\Explorer";
    const CLASSIC: &str =
        r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32";
    const GALLERY: &str = r"Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}";

    let positive_ops = vec![
        make_reg_op(RegHive::Hkcu, ADVANCED, "HideFileExt", 0),
        make_reg_op(RegHive::Hkcu, ADVANCED, "Hidden", 1),
        make_reg_op(RegHive::Hkcu, ADVANCED, "TaskbarAl", 0),
        make_reg_op(RegHive::Hkcu, POLICIES, "HideRecommendedSection", 1),
        make_reg_op(RegHive::Hklm, POLICIES, "HideRecommendedSection", 1),
        make_reg_op(RegHive::Hkcu, CLASSIC, "", 0),
        make_reg_op(RegHive::Hkcu, GALLERY, "System.IsPinnedToNameSpaceTree", 0),
    ];
    for op in &positive_ops {
        assert!(
            explorer_restart::read_at_start(op),
            "expected match for {op:?}"
        );
        assert!(explorer_restart::needed([op], false));
        assert!(!explorer_restart::needed([op], true));
    }

    let negative_ops = vec![
        make_reg_op(RegHive::DefaultUser, ADVANCED, "HideFileExt", 0),
        make_reg_op(RegHive::Hklm, ADVANCED, "HideFileExt", 0),
        make_reg_op(RegHive::Hkcu, ADVANCED, "Start_TrackProgs", 0),
    ];
    for op in &negative_ops {
        assert!(
            !explorer_restart::read_at_start(op),
            "unexpected match for {op:?}"
        );
    }

    // AutoRestartShell absent -> restarts.
    let fake = FakePlatform::new();
    let res = explorer_restart::run(&fake.context());
    assert!(res.restarted);
    assert_eq!(fake.shell.restarts(), 1);

    // AutoRestartShell == 1 -> restarts.
    fake.registry
        .set(
            RegHive::Hklm,
            WINLOGON,
            "AutoRestartShell",
            &RegValue::dword(1),
        )
        .unwrap();
    let res1 = explorer_restart::run(&fake.context());
    assert!(res1.restarted);
    assert_eq!(fake.shell.restarts(), 2);

    // AutoRestartShell == 0 -> does NOT restart, returns sign-out message.
    fake.registry
        .set(
            RegHive::Hklm,
            WINLOGON,
            "AutoRestartShell",
            &RegValue::dword(0),
        )
        .unwrap();
    let res0 = explorer_restart::run(&fake.context());
    assert!(!res0.restarted);
    assert!(res0.message.contains("Sign out"));
    assert_eq!(fake.shell.restarts(), 2);

    // ShellRestart::NotBack -> reports Ctrl+Alt+Delete guidance.
    fake.registry
        .set(
            RegHive::Hklm,
            WINLOGON,
            "AutoRestartShell",
            &RegValue::dword(1),
        )
        .unwrap();
    fake.shell.set_outcome(ShellRestart::NotBack);
    let res_not_back = explorer_restart::run(&fake.context());
    assert!(!res_not_back.restarted);
    assert!(res_not_back.message.contains("Ctrl+Alt+Delete"));
}

#[test]
fn other_account_skips_user_tweaks_and_appx_remove_undo() {
    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");
    let tmp = TempDir::new("other-acct");
    let db = open_test_db(tmp.path());
    let journal = Arc::new(SqliteJournalStore::new(db));
    let fake = FakePlatform::fresh_install(&catalog);

    assert!(
        OtherAccount::find(
            "S-1-5-21-1-1001",
            r"PC\you",
            Some("s-1-5-21-1-1001"),
            Some(r"PC\you")
        )
        .is_none()
    );
    assert!(OtherAccount::find("S-1-5-21-1-1001", r"PC\you", None, None).is_none());
    let other = OtherAccount::find(
        "S-1-5-21-1-500",
        r"PC\admin",
        Some("S-1-5-21-1-1001"),
        Some(r"PC\you"),
    )
    .expect("distinct SIDs yield OtherAccount");
    assert_eq!(
        other.message(),
        r"Zeroframe runs as PC\admin, not PC\you: your own settings would change in the wrong account."
    );

    let user = catalog.find("ai.copilot-button").unwrap();
    let machine = catalog.find("telemetry.diagnostic-data").unwrap();
    let no_rp = ApplyOptions {
        create_restore_point: false,
        ..ApplyOptions::default()
    };

    // Running as another account skips user tweaks (and notes new_users too) while applying machine tweaks.
    let other_engine = TweakEngine::new(fake.context(), journal.clone())
        .with_other_account(Some(other.clone()))
        .with_identity("PC", "admin", Some("S-1-5-21-1-500".to_string()));
    let applied = other_engine
        .apply(&[user.clone(), machine.clone()], &no_rp, None)
        .unwrap();
    assert_eq!(
        applied
            .tweaks
            .iter()
            .find(|t| t.tweak_id == user.id)
            .unwrap()
            .skipped
            .as_deref(),
        Some(other.message().as_str())
    );
    assert!(
        applied
            .tweaks
            .iter()
            .find(|t| t.tweak_id == machine.id)
            .unwrap()
            .error
            .is_none()
    );
    assert_eq!(
        other_engine.evaluate(&user, false).state,
        TweakState::NotApplied
    );
    assert_eq!(
        other_engine.evaluate(&machine, false).state,
        TweakState::Applied
    );

    let skipped_new_users = other_engine
        .apply(
            std::slice::from_ref(&user),
            &ApplyOptions {
                create_restore_point: false,
                new_users: true,
                ..ApplyOptions::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(
        skipped_new_users.tweaks[0].skipped.as_deref(),
        Some(other.with_new_accounts().as_str())
    );

    // A batch applied by the signed-in user: reverting as OtherAccount leaves user tweak untouched.
    let signed_in_engine = TweakEngine::new(fake.context(), journal.clone()).with_identity(
        "PC",
        "you",
        Some("S-1-5-21-1-1001".to_string()),
    );
    let mine_id = signed_in_engine
        .apply(
            std::slice::from_ref(&user),
            &ApplyOptions {
                create_restore_point: false,
                user_sid: Some("S-1-5-21-1-1001".to_string()),
                ..ApplyOptions::default()
            },
            None,
        )
        .unwrap()
        .batch_id
        .unwrap();
    let mut mine_batch = journal.load(&mine_id).unwrap().unwrap();
    let undo_as_other = other_engine
        .revert(&mut mine_batch, &RevertOptions::default(), None)
        .unwrap();
    assert_eq!(undo_as_other.restored, 0);
    assert!(undo_as_other.errors.is_empty());
    assert_eq!(undo_as_other.other_accounts.len(), 1);
    assert_eq!(undo_as_other.other_accounts[0].tweak_id, user.id);
    assert_eq!(
        journal.load(&mine_id).unwrap().unwrap().entries[0].status,
        EntryStatus::Applied
    );

    // Reverting an AppxRemove batch as OtherAccount leaves it in other_accounts with app_message.
    let app_tweak = catalog
        .tweaks()
        .iter()
        .find(|t| {
            t.operations
                .iter()
                .any(|o| matches!(o, Operation::AppxRemove { .. }))
                && signed_in_engine.evaluate(t, false).state == TweakState::NotApplied
        })
        .expect("find applicable AppxRemove tweak")
        .clone();
    let app_batch_id = signed_in_engine
        .apply(std::slice::from_ref(&app_tweak), &no_rp, None)
        .unwrap()
        .batch_id
        .unwrap();
    let mut app_batch = journal.load(&app_batch_id).unwrap().unwrap();
    let app_undo_other = other_engine
        .revert(&mut app_batch, &RevertOptions::default(), None)
        .unwrap();
    assert!(!app_undo_other.other_accounts.is_empty());
    assert!(
        app_undo_other
            .other_accounts
            .iter()
            .all(|c| c.why == other.app_message())
    );
    assert_eq!(
        signed_in_engine.evaluate(&app_tweak, false).state,
        TweakState::Applied
    );

    // Reverting as the signed-in user restores the app.
    let mut app_batch_reloaded = journal.load(&app_batch_id).unwrap().unwrap();
    let app_undo_self = signed_in_engine
        .revert(&mut app_batch_reloaded, &RevertOptions::default(), None)
        .unwrap();
    assert!(app_undo_self.other_accounts.is_empty());
    assert!(app_undo_self.errors.is_empty());
    assert_eq!(
        signed_in_engine.evaluate(&app_tweak, false).state,
        TweakState::NotApplied
    );
}

// ===========================================================================
// 7. LiveBackend end-to-end (all 22 methods, 4 events, historyChanged preflight)
// ===========================================================================

fn make_live_backend(
    dir: &Path,
    fake: FakePlatform,
    scan_sources: Arc<FakeScanSources>,
    restarted: Arc<AtomicBool>,
    sqlite_backend: Arc<dyn SqliteBackend>,
    secure_fs: Arc<dyn SecureFs>,
) -> LiveBackend {
    let clock = Arc::new(FixedClock::new(
        UtcTime::parse_iso8601("2026-11-20T12:00:00Z").unwrap(),
    ));
    let platform_fake = fake.clone();
    let restart_flag = Arc::clone(&restarted);
    let deps = LiveBackendDeps::new(
        Arc::new(move || platform_fake.context()),
        Arc::new(move || {
            Arc::clone(&scan_sources) as Arc<dyn zeroframe_core::platform::ScanSources>
        }),
        Arc::new(|| Arc::new(FakeChecklistSources::new())),
        Arc::new(|| Arc::new(FakeSystemReader::new())),
        sqlite_backend,
        secure_fs,
        dir.to_path_buf(),
        clock,
        Arc::new(move || {
            restart_flag.store(true, Ordering::SeqCst);
            Ok(())
        }),
    )
    .expect("build LiveBackendDeps")
    .with_elevated(true)
    .with_secure_db(false);

    LiveBackend::new(deps)
}

fn wait_for_apply_finished(
    rx: &std::sync::mpsc::Receiver<BridgeEvent>,
    batch_id: &str,
) -> Vec<BridgeEvent> {
    let mut events = Vec::new();
    // `setup_apply` runs ~96 tweaks with `PRAGMA synchronous = FULL` alongside parallel
    // whole-catalog round-trip tests, which takes >15s on virtualized CI disks.
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for apply.finished({batch_id}); saw: {events:?}"
        );
        let ev = rx.recv_timeout(remaining).expect("receive bridge event");
        let done = matches!(&ev, BridgeEvent::ApplyFinished(f) if f.batch_id == batch_id);
        events.push(ev);
        if done {
            return events;
        }
    }
}

#[test]
fn live_backend_all_22_methods_and_4_bridge_events_roundtrip() {
    let tmp = TempDir::new("live-22");
    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");
    let fake = FakePlatform::fresh_install(&catalog);
    // Trigger a fixable scan finding (CPU idle states disabled on Balanced plan).
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::IDLE_DISABLE,
            true,
            1,
        )
        .unwrap();
    let scan_sources = Arc::new(FakeScanSources::new());
    let restarted = Arc::new(AtomicBool::new(false));
    let backend = make_live_backend(
        tmp.path(),
        fake.clone(),
        scan_sources,
        Arc::clone(&restarted),
        Arc::new(WinSqliteBackend::new()),
        Arc::new(PlainFs::new(tmp.path())),
    );

    let rx = backend.subscribe_events();
    let seen_by_cb: Arc<Mutex<Vec<BridgeEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let cb_clone = Arc::clone(&seen_by_cb);
    backend.set_event_handler(Some(Arc::new(move |ev| {
        cb_clone.lock().unwrap().push(ev);
    })));

    // 1. system_get_info
    let info = backend.system_get_info().expect("system_get_info");
    assert!(info.elevated);
    assert!(!info.os.caption.is_empty());

    // 2. system_restart
    backend.system_restart().expect("system_restart");
    assert!(restarted.load(Ordering::SeqCst));

    // 3. tweaks_list
    let tweaks = backend
        .tweaks_list(ProfileId::Debloat)
        .expect("tweaks_list");
    assert!(!tweaks.is_empty());

    // 4. tweaks_get
    let details = backend
        .tweaks_get("telemetry.diagnostic-data")
        .expect("tweaks_get");
    assert_eq!(details.id, "telemetry.diagnostic-data");

    // 5. tweaks_select (toggle a non-app tweak off and back on)
    let _sel_off = backend
        .tweaks_select("telemetry.diagnostic-data")
        .expect("tweaks_select off");
    let _sel_on = backend
        .tweaks_select("telemetry.diagnostic-data")
        .expect("tweaks_select on");

    // 6. plan_preview
    let preview = backend
        .plan_preview(&["telemetry.diagnostic-data".to_string()])
        .expect("plan_preview");
    assert_eq!(preview.items.len(), 1);

    // 7. plan_apply (emits ApplyRestorePoint, ApplyProgress, ApplyFinished)
    let started = backend
        .plan_apply(PlanApplyParams {
            tweak_ids: vec!["telemetry.diagnostic-data".to_string()],
            skip_restore_point: Some(false),
            items: None,
        })
        .expect("plan_apply");
    let apply_events = wait_for_apply_finished(&rx, &started.batch_id);
    assert!(
        apply_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ApplyRestorePoint(_))),
        "expected ApplyRestorePoint event"
    );
    assert!(
        apply_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ApplyProgress(_))),
        "expected ApplyProgress event"
    );
    assert!(
        apply_events.iter().any(
            |e| matches!(e, BridgeEvent::ApplyFinished(f) if f.error.is_none() && f.journaled)
        ),
        "expected clean ApplyFinished event"
    );

    // 8. setup_preview
    let setup_prev = backend.setup_preview().expect("setup_preview");
    assert!(setup_prev.change_count >= 0);

    // 9. setup_answer
    let answer = backend
        .setup_answer(SetupAnswerParams {
            remove: vec![],
            keep: vec!["apps.xbox-app".to_string()],
        })
        .expect("setup_answer");
    assert!(answer.also_left_out.is_empty());

    // 10. setup_apply
    let setup_started = backend
        .setup_apply(SetupApplyParams {
            skip_restore_point: Some(true),
            new_users: Some(false),
            items: None,
        })
        .expect("setup_apply");
    let _setup_events = wait_for_apply_finished(&rx, &setup_started.batch_id);

    // 11. history_list
    let history = backend.history_list().expect("history_list");
    assert!(history.len() >= 2);
    let first_batch = history
        .iter()
        .find(|b| b.id == started.batch_id)
        .expect("plan_apply batch in history");
    let first_last = first_batch.last_entry.expect("batch has last_entry");

    // 12. history_revert (emits UndoFinished)
    let rev = backend
        .history_revert(RevertParams {
            batch_id: started.batch_id.clone(),
            last_entry: first_last,
            tweak_ids: None,
        })
        .expect("history_revert");
    assert!(rev.errors.is_empty());
    assert!(rev.restored > 0);
    // Drain until we see UndoFinished.
    let mut saw_undo_finished = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, BridgeEvent::UndoFinished(_)) {
            saw_undo_finished = true;
        }
    }
    assert!(saw_undo_finished, "expected UndoFinished bridge event");

    // 13. history_revert_all
    let history_now = backend
        .history_list()
        .expect("history_list before revert_all");
    let extents: Vec<RevertBatchExtent> = history_now
        .iter()
        .filter(|b| b.in_effect > 0 || !b.readable)
        .map(|b| RevertBatchExtent {
            batch_id: b.id.clone(),
            last_entry: b.last_entry,
        })
        .collect();
    let rev_all = backend
        .history_revert_all(RevertAllParams { batches: extents })
        .expect("history_revert_all");
    assert!(rev_all.errors.is_empty());

    // 14. scan_run
    let scan = backend.scan_run().expect("scan_run");
    let fixable = scan
        .findings
        .iter()
        .find(|f| f.fixable)
        .expect("expected a fixable scan finding");

    // 15. scan_fix
    let fix_started = backend
        .scan_fix(ScanFixParams {
            finding_ids: vec![fixable.id.clone()],
            skip_restore_point: Some(true),
            items: None,
        })
        .expect("scan_fix");
    let _fix_events = wait_for_apply_finished(&rx, &fix_started.batch_id);

    // 16. changes_status (reports last finished run and undo)
    let status = backend.changes_status().expect("changes_status");
    let run_status = status
        .run
        .expect("changes_status retains last finished run");
    assert_eq!(run_status.batch_id, fix_started.batch_id);
    assert!(run_status.finished.is_some());
    assert!(status.undo.as_ref().is_none_or(|u| !u.running));

    // 17. apps_list & 18. apps_set_selected
    let apps = backend.apps_list().expect("apps_list");
    assert!(!apps.is_empty());
    let selectable_app = apps
        .iter()
        .find(|a| a.tweak_id.is_some())
        .expect("at least one selectable app");
    let app_sel = backend
        .apps_set_selected(
            selectable_app.tweak_id.as_deref().unwrap(),
            !selectable_app.selected,
        )
        .expect("apps_set_selected");
    let _ = app_sel;

    // 19. games_list & 20. games_set_action (M4 placeholder contract)
    let games = backend.games_list().expect("games_list");
    assert!(games.is_empty());
    let games_err = backend
        .games_set_action("VALORANT-Win64-Shipping.exe", "power", true)
        .unwrap_err();
    assert_eq!(games_err.code, BackendErrorCode::NotImplemented);

    // 21. checklist_list & 22. checklist_set_done
    let checklist = backend.checklist_list().expect("checklist_list");
    assert!(!checklist.items.is_empty());
    let first_item = &checklist.items[0];
    backend
        .checklist_set_done(&first_item.id, !first_item.done)
        .expect("checklist_set_done");

    // Confirm handler callback received all 4 event variants.
    let cb_events = seen_by_cb.lock().unwrap();
    assert!(
        cb_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ApplyRestorePoint(_)))
    );
    assert!(
        cb_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ApplyProgress(_)))
    );
    assert!(
        cb_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ApplyFinished(_)))
    );
    assert!(
        cb_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::UndoFinished(_)))
    );
    drop(cb_events);

    backend
        .shutdown(Duration::from_secs(5))
        .expect("clean shutdown");
}

type PostCommitHook = Box<dyn FnOnce() + Send>;

struct HookedSqliteBackend {
    inner: WinSqliteBackend,
    on_lease_commit: Arc<Mutex<Option<PostCommitHook>>>,
}

impl HookedSqliteBackend {
    fn new() -> Self {
        Self {
            inner: WinSqliteBackend::new(),
            on_lease_commit: Arc::new(Mutex::new(None)),
        }
    }

    fn arm_after_lease_commit(&self, f: impl FnOnce() + Send + 'static) {
        *self.on_lease_commit.lock().unwrap() = Some(Box::new(f));
    }
}

struct HookedConn {
    inner: Box<dyn SqliteConnection>,
    saw_lease_insert: bool,
    on_lease_commit: Arc<Mutex<Option<PostCommitHook>>>,
}

impl SqliteBackend for HookedSqliteBackend {
    fn open(&self, path: &Path, read_only: bool) -> Result<Box<dyn SqliteConnection>, SqliteError> {
        let inner = self.inner.open(path, read_only)?;
        Ok(Box::new(HookedConn {
            inner,
            saw_lease_insert: false,
            on_lease_commit: Arc::clone(&self.on_lease_commit),
        }))
    }
}

impl SqliteConnection for HookedConn {
    fn execute_batch(&mut self, sql: &str) -> Result<(), SqliteError> {
        self.inner.execute_batch(sql)
    }

    fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError> {
        if sql.contains("INSERT INTO change_lease") {
            self.saw_lease_insert = true;
        }
        self.inner.execute(sql, params)
    }

    fn query_rows(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Vec<SqliteRow>, SqliteError> {
        self.inner.query_rows(sql, params)
    }

    fn begin_immediate(&mut self) -> Result<(), SqliteError> {
        self.inner.begin_immediate()
    }

    fn commit(&mut self) -> Result<(), SqliteError> {
        self.inner.commit()?;
        if self.saw_lease_insert {
            self.saw_lease_insert = false;
            if let Some(hook) = self.on_lease_commit.lock().unwrap().take() {
                hook();
            }
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), SqliteError> {
        self.saw_lease_insert = false;
        self.inner.rollback()
    }

    fn set_busy_timeout_ms(&mut self, timeout_ms: i32) -> Result<(), SqliteError> {
        self.inner.set_busy_timeout_ms(timeout_ms)
    }
}

#[test]
fn live_backend_history_changed_preflight_pre_lease_post_lease_unreadable_and_duplicates() {
    let tmp = TempDir::new("live-hist-chg");
    let catalog = TweakCatalog::load_embedded().expect("load embedded catalog");
    let fake = FakePlatform::fresh_install(&catalog);
    let hooked_sql = Arc::new(HookedSqliteBackend::new());
    let backend = make_live_backend(
        tmp.path(),
        fake,
        Arc::new(FakeScanSources::new()),
        Arc::new(AtomicBool::new(false)),
        hooked_sql.clone(),
        Arc::new(PlainFs::new(tmp.path())),
    );
    let rx = backend.subscribe_events();

    let started = backend
        .plan_apply(PlanApplyParams {
            tweak_ids: vec!["telemetry.diagnostic-data".to_string()],
            skip_restore_point: Some(true),
            items: None,
        })
        .expect("plan_apply");
    let _ = wait_for_apply_finished(&rx, &started.batch_id);

    let history = backend.history_list().expect("history_list");
    let batch = history.iter().find(|b| b.id == started.batch_id).unwrap();
    let real_last = batch.last_entry.unwrap();

    // 1. Pre-lease mismatch: stale last_entry rejected with HistoryChanged.
    let err_pre = backend
        .history_revert(RevertParams {
            batch_id: started.batch_id.clone(),
            last_entry: real_last + 1,
            tweak_ids: None,
        })
        .unwrap_err();
    assert_eq!(err_pre.code, BackendErrorCode::HistoryChanged);

    // 2. Duplicate batch IDs in history_revert_all rejected with InvalidParams.
    let err_dup = backend
        .history_revert_all(RevertAllParams {
            batches: vec![
                RevertBatchExtent {
                    batch_id: started.batch_id.clone(),
                    last_entry: Some(real_last),
                },
                RevertBatchExtent {
                    batch_id: started.batch_id.clone(),
                    last_entry: Some(real_last),
                },
            ],
        })
        .unwrap_err();
    assert_eq!(err_dup.code, BackendErrorCode::InvalidParams);

    // 3. Post-lease mismatch: mutate batch extent in SQLite right after the lease commits,
    //    before `history_revert`'s post-lease `confirmed_batch` check runs.
    let db_path = tmp.path().join("zeroframe.db");
    let target_batch_id = started.batch_id.clone();
    let next_seq = real_last + 1;
    let op_json = serde_json::to_string(&make_reg_op(
        RegHive::Hklm,
        r"SOFTWARE\ZeroframeTest\Race",
        "Extra",
        1,
    ))
    .unwrap();
    hooked_sql.arm_after_lease_commit(move || {
        let backend_sql = WinSqliteBackend::new();
        let mut conn = backend_sql
            .open_connection(&db_path, false)
            .expect("open db in hook");
        conn.set_busy_timeout_ms(5_000).unwrap();
        conn.execute(
            "INSERT INTO journal_entry (batch_id, seq, tweak_id, op_index, description, operation, snapshot, at, status, error) \
             VALUES (?1, ?2, 'telemetry.diagnostic-data', 99, 'extra race op', ?3, NULL, '2026-11-20T12:00:01Z', 'applied', NULL);",
            &[
                SqliteValue::from(target_batch_id.as_str()),
                SqliteValue::from(i64::from(next_seq)),
                SqliteValue::from(op_json.as_str()),
            ],
        )
        .expect("insert racing entry");
    });

    let err_post = backend
        .history_revert(RevertParams {
            batch_id: started.batch_id.clone(),
            last_entry: real_last,
            tweak_ids: None,
        })
        .unwrap_err();
    assert_eq!(
        err_post.code,
        BackendErrorCode::HistoryChanged,
        "post-lease extent change must return HistoryChanged"
    );

    // 4. Unreadable batch extents in history_list and history_revert_all.
    let unreadable_id = "20261202-120000-cafebabe";
    {
        let backend_sql = WinSqliteBackend::new();
        let mut conn = backend_sql
            .open_connection(&tmp.path().join("zeroframe.db"), false)
            .unwrap();
        conn.execute(
            "INSERT INTO batch (id, created_at, machine, user_name, kind) VALUES (?1, '2026-12-02T12:00:00.0000000+00:00', 'PC', 'me', 'tweaks');",
            &[SqliteValue::from(unreadable_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO journal_entry (batch_id, seq, tweak_id, op_index, description, operation, snapshot, at, status, error) \
             VALUES (?1, 0, 'future.op', 0, 'future', '{\"kind\":\"unsupportedFutureOp\"}', NULL, '2026-12-02T12:00:00.0000000+00:00', 'applied', NULL);",
            &[SqliteValue::from(unreadable_id)],
        )
        .unwrap();
    }

    let hist_with_unreadable = backend.history_list().expect("history_list");
    let unread = hist_with_unreadable
        .iter()
        .find(|b| b.id == unreadable_id)
        .expect("unreadable batch listed");
    assert!(!unread.readable);
    assert!(unread.last_entry.is_none());

    // Passing Some(0) for an unreadable batch must fail with HistoryChanged.
    let err_unread_mismatch = backend
        .history_revert_all(RevertAllParams {
            batches: vec![
                RevertBatchExtent {
                    batch_id: started.batch_id.clone(),
                    last_entry: Some(next_seq),
                },
                RevertBatchExtent {
                    batch_id: unreadable_id.to_string(),
                    last_entry: Some(0),
                },
            ],
        })
        .unwrap_err();
    assert_eq!(err_unread_mismatch.code, BackendErrorCode::HistoryChanged);

    // Omitting the unreadable active batch must also fail with HistoryChanged.
    let err_unread_omitted = backend
        .history_revert_all(RevertAllParams {
            batches: vec![RevertBatchExtent {
                batch_id: started.batch_id.clone(),
                last_entry: Some(next_seq),
            }],
        })
        .unwrap_err();
    assert_eq!(err_unread_omitted.code, BackendErrorCode::HistoryChanged);

    // Passing None for the unreadable batch records its error while still reverting the readable batch.
    let summary = backend
        .history_revert_all(RevertAllParams {
            batches: vec![
                RevertBatchExtent {
                    batch_id: started.batch_id.clone(),
                    last_entry: Some(next_seq),
                },
                RevertBatchExtent {
                    batch_id: unreadable_id.to_string(),
                    last_entry: None,
                },
            ],
        })
        .expect("history_revert_all with None extent for unreadable batch");
    assert!(!summary.errors.is_empty());

    backend
        .shutdown(Duration::from_secs(5))
        .expect("clean shutdown");
}
