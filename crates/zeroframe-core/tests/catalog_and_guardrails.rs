#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zeroframe_core::catalog::guardrails::Guardrails;
use zeroframe_core::catalog::{
    AppPackages, AppRating, DriverUpdates, Facts, KnownApps, NvidiaSettings, PowerSettings,
    SecurityFix, Selection, SelectionEdit, SelectionEditor, SelectionResolver, TweakCatalog,
};
use zeroframe_core::checklist::catalog::{ChecklistCatalog, OVERCLOCK_TERMS, mentions_term};
use zeroframe_core::checklist::{ChecklistBuilder, ChecklistGame, ChecklistStatus};
use zeroframe_core::drift::{DriftRoute, DriftRouting};
use zeroframe_core::engine::explorer_restart;
use zeroframe_core::engine::handlers::{AppxRemoveHandler, DisplayRefreshHandler, RegistryHandler};
use zeroframe_core::engine::{
    ApplyOptions, HandlerSet, MemoryJournalStore, OperationHandler, TweakEngine,
};
use zeroframe_core::games::{
    CheckStatus, GameCapture, GameChecklist, GameChecklistRows, GameDetection, GameModule,
    GameModules, GameReadings, GameReport, GameSession, GameSettingRow, GameSettings,
    GameSettingsFolder, IniChange, SettingCheck, UnknownAccountError, ValorantModule,
    ValorantSettings,
};
use zeroframe_core::model::{
    DriverRestart, DriverUndo, Evidence, ExcludedGame, Guid, NvidiaAppTarget, NvidiaReplacedValue,
    Operation, QosProtocol, RegHive, RegKind, ServiceStart, Source, Tier, Tweak, TweakScope,
    TweakState, VanguardStatus,
};
use zeroframe_core::platform::fake::{FakeAppx, FakeChecklistSources, FakePlatform, FakeRegistry};
use zeroframe_core::platform::{
    ActiveDisplay, NvidiaAppSafety, OtherAccount, PlatformResult, Registry,
};
use zeroframe_core::sessions::SessionCatalog;

// ---------------------------------------------------------------------------
// TempDir helper (std-only, zero extra crates)
// ---------------------------------------------------------------------------

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "zeroframe-core-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create temp dir");
        Self { root }
    }

    fn root_str(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let mut path = self.root.clone();
        for seg in rel.split(['\\', '/']) {
            if !seg.is_empty() {
                path.push(seg);
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, content.as_bytes()).expect("write temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

// ---------------------------------------------------------------------------
// Example second GameModule for namespace & isolation tests
// ---------------------------------------------------------------------------

struct ExampleGame {
    id: String,
    settings: Option<GameSettings>,
    session: Option<GameSession>,
}

impl ExampleGame {
    fn plain(id: &str) -> Arc<dyn GameModule> {
        Arc::new(Self {
            id: id.to_owned(),
            settings: None,
            session: None,
        })
    }

    fn with_session(id: &str) -> Arc<dyn GameModule> {
        Arc::new(Self {
            id: id.to_owned(),
            settings: None,
            session: Some(GameSession {
                exe: "ExampleGame.exe".to_owned(),
                never_open: vec!["ExampleLauncher.exe".to_owned()],
                default_actions: vec![SessionCatalog::PARSEC_DISPLAY.to_owned()],
            }),
        })
    }

    fn with_settings(id: &str) -> Arc<dyn GameModule> {
        Arc::new(Self {
            id: id.to_owned(),
            settings: Some(GameSettings::new(
                id,
                r"%LOCALAPPDATA%\Example Game",
                Arc::new(ExampleChecklist {
                    ids: vec![format!("{id}.frame-cap")],
                }),
                Arc::new(ExampleReport),
            )),
            session: None,
        })
    }
}

impl GameModule for ExampleGame {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        "Example Game"
    }

    fn detection(&self) -> Option<&GameDetection> {
        None
    }

    fn processes(&self) -> &[String] {
        &[]
    }

    fn settings(&self) -> Option<&GameSettings> {
        self.settings.as_ref()
    }

    fn session(&self) -> Option<&GameSession> {
        self.session.as_ref()
    }
}

struct ExampleChecklist {
    ids: Vec<String>,
}

impl GameChecklist for ExampleChecklist {
    fn ids(&self) -> &[String] {
        &self.ids
    }

    fn read(&self, root: &str, _readings: &GameReadings<'_>) -> Option<GameChecklistRows> {
        if !Path::new(root).join("settings.ini").exists() {
            return None;
        }
        Some(GameChecklistRows {
            account: "player-1".to_owned(),
            settings: vec![GameSettingRow {
                check: SettingCheck {
                    setting: "Frame cap".to_owned(),
                    status: CheckStatus::Change,
                    current: "Off".to_owned(),
                    recommended: "On".to_owned(),
                    where_in_game: "Video".to_owned(),
                    tweak: None,
                    note: None,
                    has_recognized_value: true,
                    applies_when: Vec::new(),
                },
                evidence: None,
            }],
            checks: BTreeMap::new(),
        })
    }
}

struct ExampleReport;

impl GameReport for ExampleReport {
    fn lines(
        &self,
        root: &str,
        _account: Option<&str>,
        _facts: &BTreeSet<String>,
        _catalog: &TweakCatalog,
        other_account: Option<&OtherAccount>,
        _cpu_threads: usize,
    ) -> Result<Vec<String>, UnknownAccountError> {
        if Path::new(root).join("settings.ini").exists() {
            Ok(vec![
                "Example Game settings, account player-1".to_owned(),
                "  !  Frame cap  Off; set On in Video".to_owned(),
            ])
        } else {
            Ok(vec![
                self.no_settings(other_account, "zeroframe example-game"),
            ])
        }
    }

    fn no_settings(&self, _other_account: Option<&OtherAccount>, _command: &str) -> String {
        "No Example Game settings found.".to_owned()
    }

    fn after_capture(&self, diff: &str) -> String {
        format!("Now change settings in Example Game and run: {diff}")
    }

    fn capture(&self, root: &str) -> PlatformResult<GameCapture> {
        GameCapture::of_ini_files(root, &[])
    }
}

fn power_op(setting: Guid, ac: Option<u32>, dc: Option<u32>, subgroup: Option<Guid>) -> Operation {
    Operation::PowerSetting {
        scheme: PowerSettings::BALANCED,
        subgroup: subgroup.unwrap_or(PowerSettings::PROCESSOR_SUBGROUP),
        setting,
        label: "Test".to_owned(),
        ac,
        dc,
    }
}

fn realtek_driver_tweak() -> Tweak {
    Tweak {
        id: "drivers.realtek-lan".to_owned(),
        category: "drivers".to_owned(),
        title: "Realtek Ethernet driver update".to_owned(),
        description: "Newer optional driver".to_owned(),
        evidence: Evidence::Situational,
        tier: Tier::Moderate,
        vanguard: VanguardStatus::Safe,
        scope: TweakScope::Machine,
        requires_reboot: false,
        profiles: vec!["competitive".to_owned()],
        applies_when: Vec::new(),
        depends_on: Vec::new(),
        ask_in_setup: false,
        loses: None,
        suggest_remove: false,
        evidence_note: "e".to_owned(),
        undo_note: "u".to_owned(),
        sources: vec![Source {
            label: "Microsoft".to_owned(),
            url: "https://learn.microsoft.com/".to_owned(),
        }],
        operations: vec![Operation::DriverUpdate {
            driver: "realtek-lan".to_owned(),
            requires_closed: Vec::new(),
        }],
    }
}

// ===========================================================================
// 1. Embedded TweakCatalog & ChecklistCatalog invariants
// ===========================================================================

#[test]
fn embedded_catalog_and_checklist_load_cleanly_with_exact_counts() {
    let catalog = TweakCatalog::load_embedded().expect("embedded catalog must load");
    assert_eq!(catalog.all().len(), 157);
    assert!(catalog.validate().is_empty());

    let checklist = ChecklistCatalog::load_embedded().expect("embedded checklist must load");
    assert_eq!(checklist.entries().len(), 23);
    assert!(checklist.validate().is_empty());

    // Every checklist title stays short (2-6 words) and has explicit appliesWhen.
    for entry in checklist.entries() {
        let words = entry.title.split_whitespace().count();
        assert!(
            (2..=6).contains(&words),
            "checklist entry {} title word count {words} outside 2..=6",
            entry.id
        );
        assert!(
            entry.applies_when.is_some(),
            "checklist entry {} must specify appliesWhen",
            entry.id
        );
    }

    // Every tweak operation kind has a registered handler in HandlerSet::create_default().
    let handlers = HandlerSet::create_default();
    for tweak in catalog.all() {
        for op in &tweak.operations {
            assert!(
                handlers.for_op(op).is_ok(),
                "no handler for op kind {} on tweak {}",
                op.op_kind_name(),
                tweak.id
            );
        }
    }
}

#[test]
fn catalog_has_no_conflicting_registry_targets_or_overclock_terms() {
    let catalog = TweakCatalog::embedded();
    let checklist = ChecklistCatalog::load_embedded().unwrap();

    // No two tweaks write the same registry path differently.
    let mut by_target: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for tweak in catalog.all() {
        for op in &tweak.operations {
            if let Operation::Registry {
                hive,
                path,
                name,
                reg_type,
                value,
                delete,
            } = op
            {
                let full = RegistryHandler::full_path(*hive, path, name).to_ascii_lowercase();
                let rendered = if *delete {
                    "(delete)".to_owned()
                } else {
                    RegistryHandler::target(*hive, path, name, *reg_type, value.as_ref())
                        .expect("valid target")
                        .display()
                };
                by_target
                    .entry(full)
                    .or_default()
                    .push((tweak.id.clone(), rendered));
            }
        }
    }
    let conflicts: Vec<String> = by_target
        .into_iter()
        .filter_map(|(key, entries)| {
            let distinct: BTreeSet<&str> = entries.iter().map(|(_, v)| v.as_str()).collect();
            if distinct.len() > 1 {
                let ids: Vec<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
                Some(format!("{key}: {}", ids.join(", ")))
            } else {
                None
            }
        })
        .collect();
    assert!(conflicts.is_empty(), "registry conflicts: {conflicts:?}");

    // No tweak and no checklist entry mentions any overclocking term.
    for &term in OVERCLOCK_TERMS {
        for tweak in catalog.all() {
            let texts = [
                tweak.title.as_str(),
                tweak.description.as_str(),
                tweak.evidence_note.as_str(),
                tweak.undo_note.as_str(),
            ];
            assert!(
                !texts.iter().any(|text| mentions_term(text, term)),
                "tweak {} mentions overclocking term {term:?}",
                tweak.id
            );
        }
        for entry in checklist.entries() {
            let hit = mentions_term(&entry.title, term)
                || mentions_term(&entry.why, term)
                || entry.steps.iter().any(|s| mentions_term(s, term));
            assert!(
                !hit,
                "checklist entry {} mentions overclocking term {term:?}",
                entry.id
            );
        }
    }

    // No catalog change touches Edge Update Install/Uninstall or WebView2 F3017226.
    for tweak in catalog.all() {
        for op in &tweak.operations {
            let pair = match op {
                Operation::Registry { path, name, .. }
                | Operation::RegistryFlags { path, name, .. } => {
                    Some((path.as_str(), name.as_str()))
                }
                _ => None,
            };
            if let Some((path, name)) = pair
                && path.eq_ignore_ascii_case(r"SOFTWARE\Policies\Microsoft\EdgeUpdate")
            {
                let lower = name.to_ascii_lowercase();
                assert!(
                    !lower.starts_with("install")
                        && !lower.starts_with("uninstall")
                        && !lower.contains("f3017226"),
                    "tweak {} touches EdgeUpdate install/uninstall policy {name}",
                    tweak.id
                );
            }
        }
    }
}

#[test]
fn catalog_policy_preference_scope_and_setup_metadata_invariants() {
    let catalog = TweakCatalog::embedded();

    // Machine/user split tweaks exist cleanly with exact scopes and hives.
    for (machine_id, user_id) in [
        ("ai.click-to-do", "ai.click-to-do-user"),
        ("ai.copilot", "ai.copilot-user"),
        ("ads.consumer-features", "ads.consumer-features-user"),
        ("ads.search-web", "ads.search-web-user"),
    ] {
        let machine = catalog.find(machine_id).expect("machine tweak");
        let user = catalog.find(user_id).expect("user tweak");
        assert_eq!(machine.scope, TweakScope::Machine);
        assert!(machine.operations.iter().all(|op| matches!(
            op,
            Operation::Registry {
                hive: RegHive::Hklm,
                ..
            }
        )));
        assert_eq!(user.scope, TweakScope::User);
        assert_eq!(user.operations.len(), 1);
        assert!(matches!(
            user.operations[0],
            Operation::Registry {
                hive: RegHive::Hkcu,
                ..
            }
        ));
    }

    // askInSetup / loses / suggestRemove invariants.
    let snipping = catalog.find("apps.snipping-tool").unwrap();
    assert!(snipping.ask_in_setup);
    assert_eq!(snipping.loses.as_deref(), Some("Win+Shift+S screenshots"));
    for t in catalog.all().iter().filter(|t| t.ask_in_setup) {
        assert_eq!(t.tier, Tier::Moderate, "askInSetup tweak {}", t.id);
        assert!(
            t.loses.as_deref().is_some_and(|s| !s.trim().is_empty()),
            "askInSetup tweak {} needs loses",
            t.id
        );
    }
    let mut suggested: Vec<&str> = catalog
        .all()
        .iter()
        .filter(|t| t.suggest_remove)
        .map(|t| t.id.as_str())
        .collect();
    suggested.sort_unstable();
    assert_eq!(
        suggested,
        vec![
            "ads.start-recommended",
            "apps.m365-companions",
            "apps.outlook",
            "apps.phone-link",
            "apps.xbox-components",
            "services.print-spooler-off",
            "telemetry.cloud-search",
            "telemetry.find-my-device",
            "telemetry.location",
        ]
    );

    // Mouse acceleration off is Safe in both profiles.
    let mouse = catalog.find("input.mouse-acceleration-off").unwrap();
    assert_eq!(mouse.tier, Tier::Safe);
    assert_eq!(mouse.profiles, vec!["debloat", "competitive"]);

    // Explorer restart triggers match exact catalog set.
    let mut at_start: Vec<&str> = catalog
        .all()
        .iter()
        .filter(|t| t.operations.iter().any(explorer_restart::read_at_start))
        .map(|t| t.id.as_str())
        .collect();
    at_start.sort_unstable();
    assert_eq!(
        at_start,
        vec![
            "ads.start-recommended",
            "shell.classic-context-menu",
            "shell.file-extensions",
            "shell.hidden-files",
            "shell.hide-gallery",
            "shell.taskbar-left",
        ]
    );
}

#[test]
fn catalog_validator_rejects_broken_entries_splits_word_counts_and_driver_rules() {
    let catalog = TweakCatalog::embedded();

    // Comprehensive broken entry catches every metadata & operation rule.
    let broken = Tweak {
        id: "telemetry.Bad_Id".to_owned(),
        category: "network".to_owned(),
        title: "t".to_owned(),
        description: "one two three four five six seven".to_owned(),
        evidence: Evidence::Harmful,
        tier: Tier::Safe,
        vanguard: VanguardStatus::Risk,
        scope: TweakScope::Machine,
        requires_reboot: false,
        profiles: vec!["nope".to_owned()],
        applies_when: vec!["gpu.voodoo".to_owned()],
        depends_on: vec!["telemetry.missing".to_owned()],
        ask_in_setup: true,
        loses: None,
        suggest_remove: false,
        evidence_note: String::new(),
        undo_note: "u".to_owned(),
        sources: Vec::new(),
        operations: vec![
            Operation::Registry {
                hive: RegHive::Hkcu,
                path: r"HKEY_CURRENT_USER\Software".to_owned(),
                name: "x".to_owned(),
                reg_type: RegKind::Dword,
                value: Some(serde_json::json!(1)),
                delete: false,
            },
            Operation::Service {
                name: "vgc".to_owned(),
                start: ServiceStart::Disabled,
                stop: false,
            },
        ],
    };
    let errs = TweakCatalog::new(vec![broken]).validate();
    for expected in [
        "id must look like",
        "must start with its category",
        "unknown profile",
        "unknown condition",
        "depends on unknown tweak",
        "can't be Safe tier",
        "Vanguard-risk tweaks must be Expert tier",
        "needs sources",
        "evidenceNote and undoNote",
        "must not include the hive",
        "per-user changes need scope",
        "Vanguard",
        "only Moderate tweaks can askInSetup",
        "askInSetup and loses go together",
        "title must be 3-5 words",
        "description must be at most 6 words",
    ] {
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "missing expected error containing {expected:?}; got {errs:?}"
        );
    }

    // App-only tweak allows 1-word title; mixed/non-app requires 3-5 words.
    let mut app = catalog.find("apps.clipchamp").unwrap();
    app.title = "Clipchamp".to_owned();
    assert!(TweakCatalog::new(vec![app.clone()]).validate().is_empty());
    app.title = "Remove the Clipchamp video editor app".to_owned();
    assert!(
        TweakCatalog::new(vec![app])
            .validate()
            .iter()
            .any(|e| e.contains("title must be 1-5 words"))
    );
    let mut onedrive = catalog.find("apps.onedrive").unwrap();
    onedrive.title = "OneDrive".to_owned();
    assert!(
        TweakCatalog::new(vec![onedrive])
            .validate()
            .iter()
            .any(|e| e.contains("title must be 3-5 words"))
    );

    // Policy vs preference split (both machine and user policies).
    let policy = catalog.find("gamebar.capture-policy").unwrap();
    let mut mixed_pref = catalog.find("gamebar.capture-off").unwrap();
    mixed_pref.operations.extend(policy.operations.clone());
    assert!(
        TweakCatalog::new(vec![mixed_pref])
            .validate()
            .iter()
            .any(|e| e.contains("must all be policies"))
    );
    let mut user_policy = catalog.find("ads.suggestions-policy").unwrap();
    let other_user_policy = catalog.find("ai.copilot-user").unwrap();
    user_policy
        .operations
        .extend(other_user_policy.operations.clone());
    assert!(
        TweakCatalog::new(vec![user_policy.clone()])
            .validate()
            .is_empty()
    );
    user_policy
        .operations
        .extend(catalog.find("gamebar.capture-off").unwrap().operations);
    assert!(
        TweakCatalog::new(vec![user_policy])
            .validate()
            .iter()
            .any(|e| e.contains("must all be policies"))
    );

    // Machine/user scope split & DefaultUser requires Machine scope.
    let mut user_mixed = catalog.find("ai.copilot-user").unwrap();
    user_mixed
        .operations
        .extend(catalog.find("ai.copilot").unwrap().operations);
    assert!(
        TweakCatalog::new(vec![user_mixed.clone()])
            .validate()
            .iter()
            .any(|e| e.contains("a user tweak makes only per-user changes"))
    );
    user_mixed.scope = TweakScope::Machine;
    assert!(
        TweakCatalog::new(vec![user_mixed])
            .validate()
            .iter()
            .any(|e| e.contains("per-user changes need scope"))
    );
    let mut default_user = catalog.find("apps.onedrive-new-users").unwrap();
    default_user.scope = TweakScope::User;
    assert!(
        TweakCatalog::new(vec![default_user])
            .validate()
            .iter()
            .any(|e| e.contains(r#"Default user changes need scope "machine""#))
    );

    // askInSetup/loses/suggestRemove validation.
    let mut unasked_loses = catalog.find("apps.camera").unwrap();
    unasked_loses.ask_in_setup = false;
    assert!(
        TweakCatalog::new(vec![unasked_loses])
            .validate()
            .iter()
            .any(|e| e.contains("askInSetup and loses go together"))
    );
    let mut unasked_suggest = catalog.find("telemetry.diagnostic-data").unwrap();
    unasked_suggest.suggest_remove = true;
    assert!(
        TweakCatalog::new(vec![unasked_suggest])
            .validate()
            .iter()
            .any(|e| e.contains("only askInSetup tweaks can suggestRemove"))
    );

    // Session-only op and reserved prefixes rejected in tweak catalog.
    let mut pkg_id = catalog.find("apps.clipchamp").unwrap();
    pkg_id.id = "apps.package.clipchamp".to_owned();
    assert!(
        TweakCatalog::new(vec![pkg_id])
            .validate()
            .iter()
            .any(|e| e.contains("name installed app packages"))
    );
    let mut session_tweak = catalog.find("services.print-spooler-off").unwrap();
    session_tweak.operations = vec![Operation::ServiceStop {
        name: "Tailscale".to_owned(),
    }];
    assert!(
        TweakCatalog::new(vec![session_tweak.clone()])
            .validate()
            .iter()
            .any(|e| e.contains("only game sessions make this change"))
    );
    session_tweak.scope = TweakScope::Session;
    assert!(
        TweakCatalog::new(vec![session_tweak])
            .validate()
            .iter()
            .any(|e| e.contains("game session actions"))
    );

    // Power setting subgroup and AC/DC validation.
    let mut bad_power = catalog.find("power.hibernation-off").unwrap();
    bad_power.operations = vec![power_op(
        PowerSettings::ENERGY_PREFERENCE,
        Some(0),
        None,
        Some(PowerSettings::USB_SUBGROUP),
    )];
    assert!(
        TweakCatalog::new(vec![bad_power.clone()])
            .validate()
            .iter()
            .any(|e| e.contains("is in subgroup"))
    );
    bad_power.operations = vec![power_op(PowerSettings::ENERGY_PREFERENCE, None, None, None)];
    assert!(
        TweakCatalog::new(vec![bad_power])
            .validate()
            .iter()
            .any(|e| e.contains("needs an AC or DC value"))
    );

    // Driver update validation: flaw, single op, category/scope, requiresReboot, RollBack tier, bulletin source.
    let driver = realtek_driver_tweak();
    let realtek_errs = TweakCatalog::new(vec![driver.clone()]).validate();
    assert_eq!(realtek_errs.len(), 1);
    assert!(realtek_errs[0].contains("fix a published security flaw"));

    let mut with_extra_op = driver.clone();
    with_extra_op.operations.push(Operation::Service {
        name: "SysMain".to_owned(),
        start: ServiceStart::Disabled,
        stop: false,
    });
    assert!(
        TweakCatalog::new(vec![with_extra_op])
            .validate()
            .iter()
            .any(|e| e.contains("a driverUpdate tweak has no other operation"))
    );

    let mut wrong_cat = driver.clone();
    wrong_cat.id = "network.realtek-lan".to_owned();
    wrong_cat.category = "network".to_owned();
    assert!(
        TweakCatalog::new(vec![wrong_cat])
            .validate()
            .iter()
            .any(|e| e
                .contains(r#"driverUpdate tweaks need category "drivers" and scope "machine""#))
    );

    let mut wrong_reboot = driver.clone();
    wrong_reboot.requires_reboot = true;
    assert!(
        TweakCatalog::new(vec![wrong_reboot])
            .validate()
            .iter()
            .any(|e| e.contains("requiresReboot must be false"))
    );

    let mut safe_rollback = driver.clone();
    safe_rollback.tier = Tier::Safe;
    assert!(
        TweakCatalog::new(vec![safe_rollback])
            .validate()
            .iter()
            .any(|e| e.contains("setup never installs an optional driver by default"))
    );

    let mut psp = catalog.find("drivers.amd-psp").unwrap();
    assert!(TweakCatalog::new(vec![psp.clone()]).validate().is_empty());
    psp.sources.retain(|s| !s.url.contains("amd-sb-1009"));
    assert!(
        TweakCatalog::new(vec![psp])
            .validate()
            .iter()
            .any(|e| e.contains("sources must link"))
    );
}

// ===========================================================================
// 2. GameModule namespace reservation, valorant.tweaks.json isolation, WaitForGames
// ===========================================================================

#[test]
fn game_module_registry_detection_namespace_and_file_isolation() {
    let all = GameModules::all();
    assert_eq!(
        all.iter().map(|m| m.id()).collect::<Vec<_>>(),
        vec!["valorant", "r6", "lol"]
    );

    let valorant = ValorantModule::instance();
    assert_eq!(valorant.name(), "VALORANT");
    assert_eq!(valorant.detection().unwrap().fact(), "app.valorant");
    assert_eq!(
        valorant.processes(),
        &[
            "VALORANT-Win64-Shipping",
            "VALORANT",
            "Riot Client",
            "RiotClientServices",
        ]
    );

    // Session-only games have no detection or settings, but register their process.
    for (id, name, exe, proc_name) in [
        ("r6", "Rainbow Six Siege", "RainbowSix.exe", "RainbowSix"),
        (
            "lol",
            "League of Legends",
            "League of Legends.exe",
            "League of Legends",
        ),
    ] {
        let game = GameModules::find(id).expect("session-only game");
        assert_eq!(game.name(), name);
        assert_eq!(game.session().unwrap().exe, exe);
        assert_eq!(game.processes(), &[proc_name]);
        assert!(game.detection().is_none());
        assert!(game.settings().is_none());
    }

    // VALORANT detection checks HKLM\SYSTEM\CurrentControlSet\Services\vgc.
    let reg = FakeRegistry::new();
    assert!(!valorant.detection().unwrap().is_installed(&reg));
    assert!(GameModules::installed_facts(&reg).is_empty());
    reg.create_key(RegHive::Hklm, r"SYSTEM\CurrentControlSet\Services\vgc")
        .unwrap();
    assert!(valorant.detection().unwrap().is_installed(&reg));
    assert_eq!(GameModules::installed_facts(&reg), vec!["app.valorant"]);

    // Core category, checklist section, and session key reservations.
    assert!(TweakCatalog::module_refusals(GameModules::all()).is_empty());
    assert!(ChecklistCatalog::module_refusals(GameModules::all()).is_empty());
    assert!(SessionCatalog::module_refusals(GameModules::all()).is_empty());

    for core_cat in ["power", "scan", "session"] {
        assert_eq!(
            TweakCatalog::module_refusals(&[
                ValorantModule::instance(),
                ExampleGame::plain(core_cat)
            ]),
            vec![format!("{core_cat}: a core name, never a game module's id")]
        );
    }
    for core_sec in ["bios", "monitor", "nvidia", "network"] {
        assert_eq!(
            ChecklistCatalog::module_refusals(&[
                ValorantModule::instance(),
                ExampleGame::plain(core_sec)
            ]),
            vec![format!("{core_sec}: a core name, never a game module's id")]
        );
    }
    assert_eq!(
        SessionCatalog::module_refusals(&[
            ValorantModule::instance(),
            ExampleGame::with_session("test")
        ]),
        vec!["test: a core name, never a game module's id"]
    );
    assert!(
        SessionCatalog::for_modules(&[
            ValorantModule::instance(),
            ExampleGame::with_session("test")
        ])
        .is_err()
    );

    // valorant.tweaks.json isolation: every app.valorant tweak is in valorant.tweaks.json and vice versa.
    let embedded_files = TweakCatalog::read_embedded().unwrap();
    assert!(
        embedded_files
            .iter()
            .any(|(f, _)| f == "Zeroframe.Catalog.valorant.tweaks.json")
    );
    assert!(
        !embedded_files
            .iter()
            .any(|(f, _)| f == "Zeroframe.Catalog.valorant.json")
    );
    assert!(TweakCatalog::file_problems(&embedded_files, GameModules::all()).is_empty());

    let catalog = TweakCatalog::embedded();
    let gated = catalog.find("valorant.vsync-off").unwrap();
    let ungated = catalog.find("network.eee-off").unwrap();
    let problems = TweakCatalog::file_problems(
        &[
            (
                "Zeroframe.Catalog.network.json".to_owned(),
                vec![gated.clone(), ungated.clone()],
            ),
            (
                "Zeroframe.Catalog.valorant.tweaks.json".to_owned(),
                vec![gated, ungated.clone()],
            ),
            (
                "Zeroframe.Catalog.unknown-game.tweaks.json".to_owned(),
                vec![ungated],
            ),
        ],
        GameModules::all(),
    );
    assert_eq!(
        problems,
        vec![
            "valorant.vsync-off: it needs app.valorant, so it belongs in valorant.tweaks.json",
            "network.eee-off: a tweak in valorant.tweaks.json needs app.valorant",
            "Zeroframe.Catalog.unknown-game.tweaks.json: no game module has the id unknown-game",
        ]
    );
}

#[test]
fn wait_for_games_injects_all_game_module_processes_into_core_display_and_driver_ops() {
    let all_game_procs = GameModules::processes();
    assert_eq!(
        all_game_procs,
        vec![
            "VALORANT-Win64-Shipping",
            "VALORANT",
            "Riot Client",
            "RiotClientServices",
            "RainbowSix",
            "League of Legends",
        ]
    );

    // Raw embedded core files do not hardcode any game processes on displayRefresh or driverUpdate.
    let raw_files = TweakCatalog::read_embedded().unwrap();
    let mut raw_wait_count = 0usize;
    for (file, tweaks) in &raw_files {
        if file.ends_with(".tweaks.json") {
            continue;
        }
        for tweak in tweaks {
            for op in &tweak.operations {
                if let Operation::DisplayRefresh { requires_closed }
                | Operation::DriverUpdate {
                    requires_closed, ..
                } = op
                {
                    raw_wait_count += 1;
                    for p in &all_game_procs {
                        assert!(
                            !requires_closed.iter().any(|r| r.eq_ignore_ascii_case(p)),
                            "raw core file {file} should not hardcode game process {p}"
                        );
                    }
                }
            }
        }
    }
    assert!(raw_wait_count >= 2);

    // Loaded catalog has all game module processes injected into both ops.
    let catalog = TweakCatalog::embedded();
    let refresh_tweak = catalog.find("graphics.highest-refresh-rate").unwrap();
    let driver_tweak = catalog.find("drivers.amd-psp").unwrap();
    let Operation::DisplayRefresh {
        requires_closed: refresh_waits,
    } = &refresh_tweak.operations[0]
    else {
        panic!("expected DisplayRefresh");
    };
    let Operation::DriverUpdate {
        requires_closed: driver_waits,
        ..
    } = &driver_tweak.operations[0]
    else {
        panic!("expected DriverUpdate");
    };
    assert_eq!(refresh_waits, &all_game_procs);
    assert_eq!(driver_waits, &all_game_procs);

    // DisplayRefreshHandler waits when a session-only game runs.
    for proc_name in ["RainbowSix", "League of Legends"] {
        let fake = FakePlatform::new();
        fake.displays
            .add("LG ULTRAGEAR", 1920, 1080, 60, &[60, 240], false);
        fake.processes.add_running(proc_name);
        let eval = DisplayRefreshHandler.evaluate(&refresh_tweak.operations[0], &fake.context());
        assert_eq!(
            eval.note.as_deref(),
            Some(format!("Close {proc_name} before applying.").as_str())
        );
    }
}

#[test]
fn second_game_module_contributes_checklist_rows_beside_valorant() {
    let val_dir = TempDir::new("gm-val");
    let ex_dir = TempDir::new("gm-ex");
    val_dir.write(
        r"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini",
        "[Settings]\r\nEAresIntSettingName::TextureQuality=1\r\n",
    );
    let example_game = ExampleGame::with_settings("example-game");
    let embedded = ChecklistCatalog::load_embedded().unwrap();
    let mut written = embedded.find("valorant.network-buffering").unwrap().clone();
    written.id = "example-game.frame-cap".to_owned();
    written.section = "example-game".to_owned();
    written.title = "Cap the frame rate".to_owned();
    written.applies_when = Some(vec!["game.example-game.settings".to_owned()]);
    let mut entries = embedded.entries().to_vec();
    entries.push(written);
    let catalog = ChecklistCatalog::new(entries);
    assert!(
        catalog
            .validate_with_modules(&[ValorantModule::instance(), Arc::clone(&example_game)])
            .is_empty()
    );

    let fake = FakePlatform::new();
    let sources = FakeChecklistSources::new();
    let both = vec![
        GameSettingsFolder {
            game: ValorantModule::instance(),
            root: val_dir.root_str(),
        },
        GameSettingsFolder {
            game: Arc::clone(&example_game),
            root: ex_dir.root_str(),
        },
    ];
    let unread = ChecklistBuilder::new(&fake.context(), &sources, &catalog, both.clone())
        .build(&BTreeSet::new());
    assert!(!unread.items.iter().any(|i| i.section == "example-game"));
    assert_eq!(
        unread
            .games
            .iter()
            .map(|g| g.id.as_str())
            .collect::<Vec<_>>(),
        vec!["valorant"]
    );

    ex_dir.write("settings.ini", "[Video]\r\nFrameCap=False\r\n");
    let report =
        ChecklistBuilder::new(&fake.context(), &sources, &catalog, both).build(&BTreeSet::new());
    let row = report
        .items
        .iter()
        .find(|i| i.section == "example-game")
        .expect("example-game row");
    assert_eq!(row.id, "example-game.frame-cap");
    assert_eq!(row.status, ChecklistStatus::Action);
    assert_eq!(row.detected.as_deref(), Some("Off"));
    assert_eq!(row.note.as_deref(), Some("Set it to On."));
    assert_eq!(
        report.games,
        vec![
            ChecklistGame {
                id: "valorant".to_owned(),
                name: "VALORANT".to_owned(),
                account: "e5d3f550-br".to_owned(),
            },
            ChecklistGame {
                id: "example-game".to_owned(),
                name: "Example Game".to_owned(),
                account: "player-1".to_owned(),
            },
        ]
    );
}

#[test]
fn valorant_settings_checks_defaults_reflex_gating_accounts_and_diff() {
    let temp = TempDir::new("val-settings");
    let main_id = "e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420";
    let second_id = "739f8cca-ccb3-5621-b37f-6bd74958b3c8";
    temp.write(
        r"WindowsClient\GameUserSettings.ini",
        "[/Script/ShooterGame.ShooterGameUserSettings]\r\nbUseVSync=True\r\nResolutionSizeX=1920\r\nResolutionSizeY=1080\r\nFullscreenMode=1\r\n",
    );
    temp.write(
        &format!(r"{main_id}-br\Windows\RiotUserSettings.ini"),
        "[Settings]\r\nEAresIntSettingName::MaterialQuality=1\r\nEAresIntSettingName::TextureQuality=0\r\n\
         EAresBoolSettingName::DisableDistortion=True\r\nEAresIntSettingName::NvidiaReflexLowLatencySetting=2\r\n\
         EAresBoolSettingName::LimitFramerateAlways=True\r\nEAresFloatSettingName::MaxFramerateAlways=400\r\n\
         EAresIntSettingName::AntiAliasing=2\r\nEAresBoolSettingName::ImproveClarity=True\r\n\
         EAresIntSettingName::NetworkSmoothing=1\r\nEAresBoolSettingName::EnableInstabilityIndicators=True\r\n\
         EAresIntSettingName::PlayerPerfShowNetworkRtt=3\r\nEAresIntSettingName::PlayerPerfShowPacketLossPercentage=1\r\n",
    );
    temp.write(
        &format!(r"{second_id}-na\WindowsClient\GameUserSettings.ini"),
        "",
    );
    temp.write(
        r"WindowsClient\RiotLocalMachine.ini",
        &format!("[UserInfo]\r\nLastKnownUser={main_id}\r\n"),
    );

    let accounts = ValorantSettings::accounts(&temp.root_str()).unwrap();
    assert_eq!(
        accounts
            .iter()
            .map(zeroframe_core::games::ValorantAccount::short_name)
            .collect::<Vec<_>>(),
        vec!["e5d3f550-br", "739f8cca-na"]
    );

    let nvidia_facts: BTreeSet<String> = [Facts::GPU_NVIDIA.to_owned()].into_iter().collect();
    let checks: BTreeMap<String, SettingCheck> =
        ValorantSettings::check(&accounts[0], &nvidia_facts, 8)
            .unwrap()
            .into_iter()
            .map(|c| (c.setting.clone(), c))
            .collect();
    assert_eq!(checks["Display mode"].status, CheckStatus::Change);
    assert_eq!(checks["Display mode"].current, "Windowed fullscreen");
    assert_eq!(checks["VSync"].status, CheckStatus::Change);
    assert_eq!(checks["Resolution"].current, "1920x1080");
    assert_eq!(checks["Texture quality"].status, CheckStatus::Good);
    assert_eq!(checks["Detail quality"].status, CheckStatus::Unknown);
    assert_eq!(checks["Distortion"].status, CheckStatus::Good);
    assert_eq!(checks["NVIDIA Reflex"].status, CheckStatus::Good);
    assert_eq!(checks["FPS limit"].current, "capped at 400");
    assert_eq!(checks["Anti-aliasing"].status, CheckStatus::Change);
    assert_eq!(checks["Instability indicators"].status, CheckStatus::Good);
    assert_eq!(checks["Network stats"].status, CheckStatus::Good);

    // Non-NVIDIA GPU hides Reflex; < 8 threads recommends Multithreaded rendering Off.
    let amd_facts: BTreeSet<String> = [Facts::GPU_AMD.to_owned()].into_iter().collect();
    let amd_checks = ValorantSettings::check(&accounts[0], &amd_facts, 4).unwrap();
    assert!(!amd_checks.iter().any(|c| c.setting == "NVIDIA Reflex"));
    assert!(
        amd_checks
            .iter()
            .find(|c| c.setting == "Multithreaded rendering")
            .unwrap()
            .recommended
            .starts_with("Off")
    );

    // GameCapture diff across JSON round-trip.
    let diff_dir = TempDir::new("val-diff");
    let file_rel = r"x-br\Windows\RiotUserSettings.ini";
    diff_dir.write(file_rel, "[Settings]\r\nKeep=1\r\nChange=1\r\nRemove=1\r\n");
    let valorant_mod = ValorantModule::instance();
    let report = valorant_mod.settings().unwrap().report();
    let before: GameCapture = serde_json::from_str(
        &serde_json::to_string(&report.capture(&diff_dir.root_str()).unwrap()).unwrap(),
    )
    .unwrap();
    diff_dir.write(file_rel, "[Settings]\r\nkeep=1\r\nChange=2\r\nAdd=1\r\n");
    let after = report.capture(&diff_dir.root_str()).unwrap();
    let changes = GameCapture::diff(&before, &after);
    assert_eq!(
        changes,
        vec![
            IniChange {
                file: file_rel.to_owned(),
                entry: "[Settings] Add".to_owned(),
                before: None,
                after: Some("1".to_owned()),
            },
            IniChange {
                file: file_rel.to_owned(),
                entry: "[Settings] Change".to_owned(),
                before: Some("1".to_owned()),
                after: Some("2".to_owned()),
            },
            IniChange {
                file: file_rel.to_owned(),
                entry: "[Settings] Remove".to_owned(),
                before: Some("1".to_owned()),
                after: None,
            },
        ]
    );
}

// ===========================================================================
// 3. AppPackages & KnownApps (160 apps, keep-list, Framework/SystemSigned/NonRemovable)
// ===========================================================================

#[test]
fn known_apps_160_ratings_keep_list_locks_and_dynamic_package_tweaks() {
    let catalog = TweakCatalog::embedded();

    // Exactly 160 Win11Debloat known apps, every id valid & self-matching, wildcard matching.
    assert_eq!(KnownApps::all().len(), 160);
    for app in KnownApps::all() {
        assert!(
            AppPackages::is_package_name(app.app_id),
            "bad known app id {}",
            app.app_id
        );
        assert_eq!(KnownApps::find(app.app_id), Some(app));
    }
    assert_eq!(
        KnownApps::find("spotifyab.spotifymusic").map(|a| a.rating),
        Some(AppRating::Safe)
    );
    assert_eq!(
        KnownApps::find("Microsoft.MSPaint").map(|a| a.name),
        Some("Paint 3D")
    );
    assert_eq!(
        KnownApps::find("SpotifyAB.SpotifyMusic.Beta").map(|a| a.name),
        Some("Spotify")
    );
    assert!(KnownApps::find("Contoso.Notes").is_none());

    // Dynamic package tweaks: safe, unrated, and unsafe wildcard.
    let spotify = catalog.find("apps.package.SpotifyAB.SpotifyMusic").unwrap();
    assert_eq!(spotify.title, "Remove Spotify");
    assert_eq!(
        (spotify.evidence, spotify.tier),
        (Evidence::Recommended, Tier::Moderate)
    );
    assert!(spotify.profiles.is_empty());

    let unrated = catalog.find("apps.package.Contoso.Notes").unwrap();
    assert_eq!(unrated.title, "Remove Contoso.Notes");
    assert_eq!(
        (unrated.evidence, unrated.tier),
        (Evidence::Situational, Tier::Moderate)
    );
    assert_eq!(
        AppPackages::named(unrated.clone(), Some("Contoso Notes")).title,
        "Remove Contoso Notes"
    );
    assert_eq!(
        AppPackages::named(spotify, Some("Spotify Music")).title,
        "Remove Spotify"
    );

    // Every listed unsafe app is already kept or cataloged; a longer wildcard name still rates Harmful/Expert.
    for app in KnownApps::all()
        .iter()
        .filter(|a| a.rating == AppRating::Unsafe)
    {
        assert!(catalog.find(&AppPackages::id(app.app_id)).is_none());
    }
    let risky = catalog
        .find("apps.package.Microsoft.Xbox.TCUI.Preview")
        .unwrap();
    assert_eq!(
        (risky.evidence, risky.tier),
        (Evidence::Harmful, Tier::Expert)
    );

    // Invalid, kept, and already-cataloged package ids return None.
    for rejected in [
        "apps.package.ab",
        "apps.package.Contoso_Notes",
        "apps.package.Contoso.Notes.",
        "apps.package.Contoso.NotesNotesNotesNotesNotesNotesNotesNotesNot",
        "apps.Package.Contoso.Notes",
        "apps.package.Microsoft.WindowsStore",
        "apps.package.Microsoft.MicrosoftEdge.Stable",
        "apps.package.Microsoft.VCLibs.140.00",
        "apps.package.Microsoft.LanguageExperiencePacken-US",
        "apps.package.MicrosoftCorporationII.WindowsAppRuntime.Main.1.0",
        "apps.package.Microsoft.WinAppRuntime.DDLM.0.318.928.0-x6",
        "apps.package.Clipchamp.Clipchamp",
        "apps.package.clipchamp.clipchamp",
    ] {
        assert!(
            catalog.find(rejected).is_none(),
            "expected None for {rejected}"
        );
    }

    // Locks: Framework, SystemSigned, NonRemovable, and keep-list precedence.
    assert_eq!(
        AppPackages::lock(&FakeAppx::package_with(
            "Contoso.Runtime",
            false,
            None,
            true,
            false
        )),
        Some("Other apps run on it")
    );
    assert_eq!(
        AppPackages::lock(&FakeAppx::package_with(
            "Contoso.Shell",
            false,
            None,
            false,
            true
        )),
        Some("Part of Windows")
    );
    assert_eq!(
        AppPackages::lock(&FakeAppx::package_with(
            "Contoso.Settings",
            true,
            None,
            false,
            false
        )),
        Some("Part of Windows")
    );
    assert_eq!(
        AppPackages::lock(&FakeAppx::package("Microsoft.WindowsStore")),
        Some("Removed apps come back through it")
    );
    assert_eq!(
        AppPackages::lock(&FakeAppx::package("Microsoft.LanguageExperiencePackpt-BR")),
        Some("Windows' display language")
    );
    assert_eq!(
        AppPackages::lock(&FakeAppx::package_with(
            "Microsoft.VCLibs.140.00",
            false,
            None,
            true,
            false
        )),
        Some("On Zeroframe's keep list")
    );
    assert_eq!(AppPackages::lock(&FakeAppx::package("Contoso.Notes")), None);

    // unpickable, listed_name, and TweakEngine locking on Framework / SystemSigned / Edge.
    let fake = FakePlatform::new();
    fake.appx.add_installed(FakeAppx::package("Contoso.Notes"));
    fake.appx.add_installed(FakeAppx::package_with(
        "Contoso.Runtime",
        false,
        None,
        true,
        false,
    ));
    fake.appx.add_installed(FakeAppx::package_with(
        "Contoso.Shell",
        false,
        None,
        false,
        true,
    ));
    fake.appx
        .add_provisioned(FakeAppx::provisioning("Contoso.Trial"));

    assert_eq!(
        AppPackages::unpickable(fake.appx.as_ref(), "Contoso.Notes").unwrap(),
        None
    );
    assert_eq!(
        AppPackages::unpickable(fake.appx.as_ref(), "Contoso.Trial").unwrap(),
        None
    );
    assert_eq!(
        AppPackages::unpickable(fake.appx.as_ref(), "Contoso.Runtime")
            .unwrap()
            .as_deref(),
        Some("Zeroframe doesn't remove Contoso.Runtime. Other apps run on it.")
    );
    assert_eq!(
        AppPackages::unpickable(fake.appx.as_ref(), "Contoso.Missing")
            .unwrap()
            .as_deref(),
        Some("Windows doesn't list Contoso.Missing on this PC.")
    );
    assert_eq!(
        AppPackages::listed_name(fake.appx.as_ref(), "contoso.trial")
            .unwrap()
            .as_deref(),
        Some("Contoso.Trial")
    );

    let engine = TweakEngine::new(fake.context(), Arc::new(MemoryJournalStore::new()));
    let fw_tweak = catalog.find("apps.package.Contoso.Runtime").unwrap();
    let sys_tweak = catalog.find("apps.package.Contoso.Shell").unwrap();
    assert_eq!(
        engine.evaluate(&fw_tweak, false).state,
        TweakState::NotApplicable
    );
    assert_eq!(
        engine.evaluate(&fw_tweak, false).state_reason(),
        Some("Other apps run on it")
    );
    assert_eq!(
        engine.evaluate(&sys_tweak, false).state_reason(),
        Some("Part of Windows")
    );
    let apply_res = engine
        .apply(&[fw_tweak, sys_tweak], &ApplyOptions::default(), None)
        .unwrap();
    assert!(apply_res.batch_id.is_none());

    // SelectionResolver & SelectionEditor treat apps.package.* ids case-insensitively.
    let typed = "apps.package.spotifyab.spotifymusic";
    let listed = "apps.package.SpotifyAB.SpotifyMusic";
    assert!(AppPackages::id_eq(typed, listed));
    assert!(!AppPackages::id_eq("apps.paint", "apps.Paint"));
    let saved = Selection {
        version: 3,
        profiles: Vec::new(),
        include: vec![
            "apps.clipchamp".to_owned(),
            typed.to_owned(),
            "apps.package.Contoso.Notes".to_owned(),
        ],
        exclude: Vec::new(),
        back_with: BTreeMap::new(),
    };
    let updated = SelectionEditor::modify(&saved, catalog, &[listed.to_owned()], &[], None, None);
    assert_eq!(
        updated.include,
        vec!["apps.clipchamp", listed, "apps.package.Contoso.Notes"]
    );
    let resolved = SelectionResolver::resolve(
        catalog,
        &Selection {
            version: 3,
            profiles: Vec::new(),
            include: vec![typed.to_owned(), listed.to_owned()],
            exclude: vec![listed.to_owned()],
            back_with: BTreeMap::new(),
        },
    );
    assert!(resolved.tweaks.is_empty());
    let taken_back = SelectionEditor::take_back(
        &Selection {
            version: 3,
            profiles: Vec::new(),
            include: vec![typed.to_owned()],
            exclude: Vec::new(),
            back_with: BTreeMap::new(),
        },
        &SelectionEdit {
            included: vec![listed.to_owned()],
            unexcluded: Vec::new(),
        },
    );
    assert!(taken_back.include.is_empty());
}

// ===========================================================================
// 4. ALL 7 Guardrails rule groups + check_undo
// ===========================================================================

#[test]
fn guardrails_group1_vanguard_and_security_mitigations() {
    // Vanguard services (vgc, vgk) forbidden for Service, ServiceStop, and HKLM\Services registry.
    for svc in ["vgc", "vgk", "VGC", "VGK"] {
        assert!(
            Guardrails::check(&Operation::Service {
                name: svc.to_owned(),
                start: ServiceStart::Disabled,
                stop: true,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: svc.to_owned(),
            })
            .is_some()
        );
        for delete in [false, true] {
            assert!(
                Guardrails::check_registry(
                    RegHive::Hklm,
                    &format!(r"SYSTEM\CurrentControlSet\Services\{svc}"),
                    "Start",
                    delete
                )
                .is_some()
            );
        }
    }

    // Protected boot/CI/DeviceGuard/TPM keys: forbidden on write, RegistryFlags, AND delete
    // (both exact key and subkeys, across CurrentControlSet and numbered ControlSetNNN).
    for (path, name) in [
        (r"SYSTEM\CurrentControlSet\Control\CI", "anything"),
        (r"SYSTEM\CurrentControlSet\Control\CI\Policy", "anything"),
        (
            r"SYSTEM\ControlSet001\Control\CI\Config",
            "VulnerableDriverBlocklistEnable",
        ),
        (r"SYSTEM\CurrentControlSet\Control\SecureBoot", "State"),
        (
            r"SYSTEM\CurrentControlSet\Control\SecureBoot\State",
            "UEFISecureBootEnabled",
        ),
        (
            r"SYSTEM\ControlSet002\Control\SecureBoot\State",
            "UEFISecureBootEnabled",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\DeviceGuard",
            "EnableVirtualizationBasedSecurity",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\CredentialGuard",
            "Enabled",
        ),
        (
            r"SYSTEM\ControlSet001\Control\DeviceGuard",
            "EnableVirtualizationBasedSecurity",
        ),
        (r"SYSTEM\CurrentControlSet\Services\TPM", "Start"),
        (r"SYSTEM\CurrentControlSet\Services\TPM\WMI", "Admin"),
        (r"SYSTEM\ControlSet001\Services\TPM", "Start"),
        (r"SYSTEM\ControlSet001\Services\vgc", "Start"),
        (r"SYSTEM\ControlSet002\Services\vgk\Parameters", "Flag"),
    ] {
        assert!(
            Guardrails::check(&Operation::Registry {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                reg_type: RegKind::Dword,
                value: Some(serde_json::json!(0)),
                delete: false,
            })
            .is_some(),
            "expected write to {path}\\{name} to be blocked"
        );
        assert!(
            Guardrails::check(&Operation::RegistryFlags {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                clear: 1,
                set: 0,
                create_when_missing: false,
            })
            .is_some(),
            "expected flags edit on {path}\\{name} to be blocked"
        );
        assert!(
            Guardrails::check(&Operation::Registry {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                reg_type: RegKind::Dword,
                value: None,
                delete: true,
            })
            .is_some(),
            "expected delete of {path}\\{name} to be blocked"
        );
    }

    // TPM service itself is guarded for Service, ServiceStop, and FirewallRule.
    assert!(
        Guardrails::check(&Operation::Service {
            name: "TPM".to_owned(),
            start: ServiceStart::Disabled,
            stop: true,
        })
        .is_some()
    );
    assert!(
        Guardrails::check(&Operation::ServiceStop {
            name: "tpm".to_owned(),
        })
        .is_some()
    );
    assert!(Guardrails::firewall_rule_problem("Zeroframe-Tpm", "TPM").is_some());

    // ScheduledTask path normalization/traversal bypasses are rejected BEFORE matching guarded folders.
    for bad_task in [
        r"Microsoft\Windows\WindowsUpdate\Scheduled Start",
        r"\Microsoft/Windows/WindowsUpdate/Scheduled Start",
        r"\Microsoft\Windows\\WindowsUpdate\Scheduled Start",
        r"\Microsoft\Windows\WindowsUpdate\Scheduled Start\",
        r"\Microsoft\Windows\.\WindowsUpdate\Scheduled Start",
        r"\Microsoft\Windows\Foo\..\WindowsUpdate\Scheduled Start",
        r"\",
        "",
    ] {
        assert!(
            Guardrails::check(&Operation::ScheduledTask {
                path: bad_task.to_owned(),
                enabled: false,
            })
            .is_some(),
            "expected malformed task path {bad_task:?} to be blocked"
        );
        assert!(
            Guardrails::check(&Operation::ScheduledTask {
                path: bad_task.to_owned(),
                enabled: true,
            })
            .is_some(),
            "expected malformed task path {bad_task:?} (enabled=true) to be blocked"
        );
    }

    // Delete-only security values: forbidden on write and RegistryFlags (including ControlSetNNN),
    // allowed on delete.
    for (path, name) in [
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
            "MitigationOptions",
        ),
        (
            r"SYSTEM\ControlSet001\Control\Session Manager\kernel",
            "MitigationOptions",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
            "MitigationAuditOptions",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "FeatureSettingsOverride",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "FeatureSettingsOverrideMask",
        ),
    ] {
        assert!(
            Guardrails::check(&Operation::Registry {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                reg_type: RegKind::Dword,
                value: Some(serde_json::json!(1)),
                delete: false,
            })
            .is_some(),
            "expected write to {path}\\{name} to be blocked"
        );
        assert!(
            Guardrails::check(&Operation::RegistryFlags {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                clear: 0,
                set: 1,
                create_when_missing: false,
            })
            .is_some(),
            "expected flags edit on {path}\\{name} to be blocked"
        );
        assert!(
            Guardrails::check(&Operation::Registry {
                hive: RegHive::Hklm,
                path: path.to_owned(),
                name: name.to_owned(),
                reg_type: RegKind::Dword,
                value: None,
                delete: true,
            })
            .is_none(),
            "expected delete of {path}\\{name} to be allowed"
        );
    }
}

#[test]
fn guardrails_group2_windows_update_services_tasks_and_policies() {
    for svc in ["wuauserv", "UsoSvc", "WaaSMedicSvc", "BITS"] {
        assert!(
            Guardrails::check(&Operation::Service {
                name: svc.to_owned(),
                start: ServiceStart::Manual,
                stop: false,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: svc.to_owned(),
            })
            .is_some()
        );
    }

    for task in [
        r"\Microsoft\Windows\WindowsUpdate\Scheduled Start",
        r"\Microsoft\Windows\UpdateOrchestrator\Schedule Scan",
        r"\Microsoft\Windows\WaaSMedic\PerformRemediation",
        r"\Microsoft\Windows\Windows Defender\Windows Defender Scheduled Scan",
        r"\Microsoft\Windows\TPM\Tpm-Maintenance",
    ] {
        // Disabling is forbidden; re-enabling is allowed.
        assert!(
            Guardrails::check(&Operation::ScheduledTask {
                path: task.to_owned(),
                enabled: false,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::ScheduledTask {
                path: task.to_owned(),
                enabled: true,
            })
            .is_none()
        );
    }

    // NoAutoUpdate and DisableWindowsUpdateAccess are delete-only.
    for (path, name) in [
        (
            r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU",
            "NoAutoUpdate",
        ),
        (
            r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate",
            "DisableWindowsUpdateAccess",
        ),
    ] {
        assert!(Guardrails::check_registry(RegHive::Hklm, path, name, false).is_some());
        assert!(Guardrails::check_registry(RegHive::Hklm, path, name, true).is_none());
    }
}

#[test]
fn guardrails_group3_edge_webview2_uninstall_deprovisioned_and_path_bypasses() {
    // Edge update services blocked.
    for svc in ["edgeupdate", "edgeupdatem"] {
        assert!(
            Guardrails::check(&Operation::Service {
                name: svc.to_owned(),
                start: ServiceStart::Disabled,
                stop: false,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: svc.to_owned(),
            })
            .is_some()
        );
    }

    // All Edge channels & WebView2 Appx blocked.
    for pkg in [
        "Microsoft.MicrosoftEdge",
        "Microsoft.MicrosoftEdge.Stable",
        "microsoft.microsoftedge.stable",
        "MICROSOFT.MICROSOFTEDGE.BETA",
        "Microsoft.MicrosoftEdge.Dev",
        "Microsoft.MicrosoftEdge.Canary",
        "Microsoft.Win32WebViewHost",
    ] {
        assert_eq!(
            Guardrails::check(&Operation::AppxRemove {
                name: pkg.to_owned(),
            })
            .as_deref(),
            Some(format!("App {pkg} is on the keep list.").as_str())
        );
    }

    // All 4 Edge Update Uninstall{...} values blocked in EVERY hive for write, delete, flags, AND undo.
    let channels = [
        "56EB18F8-B008-4CBD-B6D2-8C97FE7E9062", // Stable
        "2CD8A007-E189-409D-A2C8-9AF4EF3C72AA", // Beta
        "65C35B14-6C1D-4122-AC46-7148CC9D6497", // Canary
        "0d50bfec-cd6a-4f9a-964c-c7416e3acb10", // Dev
    ];
    let hives = [
        RegHive::Hklm,
        RegHive::Hkcu,
        RegHive::Hku,
        RegHive::DefaultUser,
    ];
    for channel in channels {
        for hive in hives {
            let path = if hive == RegHive::Hkcu {
                r"software\policies\microsoft\edgeupdate"
            } else {
                r"SOFTWARE\Policies\Microsoft\EdgeUpdate"
            };
            let name = format!("Uninstall{{{channel}}}");
            let ops = [
                Operation::Registry {
                    hive,
                    path: path.to_owned(),
                    name: name.clone(),
                    reg_type: RegKind::Dword,
                    value: Some(serde_json::json!(1)),
                    delete: false,
                },
                Operation::Registry {
                    hive,
                    path: path.to_owned(),
                    name: name.to_ascii_uppercase(),
                    reg_type: RegKind::Dword,
                    value: None,
                    delete: true,
                },
                Operation::RegistryFlags {
                    hive,
                    path: path.to_owned(),
                    name,
                    clear: 0,
                    set: 1,
                    create_when_missing: false,
                },
            ];
            for op in &ops {
                assert_eq!(
                    Guardrails::check(op).as_deref(),
                    Some(
                        "Microsoft Edge stays installed: Zeroframe never sets or clears Edge Update's uninstall policy."
                    )
                );
                assert!(Guardrails::check_undo(op).is_some());
            }
        }
    }

    // Deprovisioned root and subkeys blocked in every hive (write, delete, flags).
    let root = AppxRemoveHandler::DEPROVISIONED_ROOT;
    let edge_marker = format!(r"{root}\Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe");
    for hive in hives {
        for path in [root, edge_marker.as_str()] {
            for delete in [false, true] {
                assert!(Guardrails::check_registry(hive, path, "x", delete).is_some());
            }
        }
    }

    // Backslash/leading/trailing/doubled/slash/hive-prefix path bypasses blocked on check & check_undo.
    let uninstall = "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}";
    let bypasses = [
        Operation::RegistryFlags {
            hive: RegHive::Hklm,
            path: r"SOFTWARE\Policies\Microsoft\\EdgeUpdate".to_owned(),
            name: uninstall.to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        },
        Operation::RegistryFlags {
            hive: RegHive::Hkcu,
            path: r"SOFTWARE\Policies\Microsoft\EdgeUpdate\".to_owned(),
            name: uninstall.to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        },
        Operation::Registry {
            hive: RegHive::Hklm,
            path: r"\SOFTWARE\Policies\Microsoft\EdgeUpdate".to_owned(),
            name: uninstall.to_owned(),
            reg_type: RegKind::Dword,
            value: None,
            delete: true,
        },
        Operation::Registry {
            hive: RegHive::Hklm,
            path: r"SOFTWARE\Policies\Microsoft\EdgeUpdate\\".to_owned(),
            name: uninstall.to_owned(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        },
        Operation::RegistryFlags {
            hive: RegHive::Hklm,
            path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\\AppxAllUserStore\Deprovisioned\Edge".to_owned(),
            name: "x".to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        },
        Operation::Registry {
            hive: RegHive::Hklm,
            path: r"SYSTEM\CurrentControlSet\Services\\vgc".to_owned(),
            name: "Start".to_owned(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(4)),
            delete: false,
        },
        Operation::RegistryFlags {
            hive: RegHive::Hklm,
            path: r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel\".to_owned(),
            name: "MitigationOptions".to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        },
        Operation::Registry {
            hive: RegHive::Hklm,
            path: "SOFTWARE/Policies/Microsoft/EdgeUpdate".to_owned(),
            name: uninstall.to_owned(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        },
        Operation::Registry {
            hive: RegHive::Hklm,
            path: r"HKLM:\SOFTWARE\Foo".to_owned(),
            name: "x".to_owned(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        },
    ];
    for op in &bypasses {
        assert!(Guardrails::check(op).is_some(), "expected blocked: {op:?}");
        assert!(
            Guardrails::check_undo(op).is_some(),
            "expected undo blocked: {op:?}"
        );
    }
}

#[test]
fn guardrails_group4_store_and_kept_apps_and_check_undo_exception() {
    for kept in Guardrails::kept_apps() {
        for &pkg in kept.packages {
            let op = Operation::AppxRemove {
                name: pkg.to_owned(),
            };
            assert!(Guardrails::check(&op).is_some());
            // check_undo skips the keep list for AppxRemove ONLY so an older removal can be restored.
            assert!(Guardrails::check_undo(&op).is_none());
        }
    }
    for pkg in [
        "Microsoft.WindowsStore",
        "Microsoft.StorePurchaseApp",
        "Microsoft.DesktopAppInstaller",
        "Microsoft.SecHealthUI",
    ] {
        let op = Operation::AppxRemove {
            name: pkg.to_owned(),
        };
        assert!(Guardrails::check(&op).is_some());
        assert!(Guardrails::check_undo(&op).is_none());
    }
    // Non-AppxRemove guardrails are NEVER skipped by check_undo.
    assert!(
        Guardrails::check_undo(&Operation::Service {
            name: "vgc".to_owned(),
            start: ServiceStart::Disabled,
            stop: false,
        })
        .is_some()
    );
    assert!(
        Guardrails::check_undo(&power_op(PowerSettings::IDLE_DISABLE, Some(1), None, None))
            .is_some()
    );
}

#[test]
fn guardrails_group5_cpu_idle_boost_throttle_and_frequency_caps() {
    // Forbidden across efficiency classes 0, 1, 2 and arbitrary subgroup.
    let forbidden = [
        power_op(PowerSettings::IDLE_DISABLE, Some(1), None, None),
        power_op(PowerSettings::IDLE_DISABLE, Some(0), Some(1), None),
        power_op(PowerSettings::IDLE_DISABLE, Some(1), None, Some(Guid::ZERO)),
        power_op(PowerSettings::IDLE_TUNING[0], Some(0), None, None),
        power_op(PowerSettings::IDLE_TUNING[1], Some(60), None, None),
        power_op(PowerSettings::IDLE_TUNING[2], Some(40), None, None),
        power_op(PowerSettings::IDLE_TUNING[3], Some(50_000), None, None),
        power_op(PowerSettings::IDLE_TUNING[4], Some(0), None, None),
        power_op(PowerSettings::BOOST_MODE, Some(0), None, None),
        power_op(PowerSettings::BOOST_MODE, Some(2), Some(0), None),
        power_op(PowerSettings::MAX_STATES[0], Some(99), None, None),
        power_op(PowerSettings::MAX_STATES[0], Some(100), Some(50), None),
        power_op(PowerSettings::MAX_STATES[1], Some(50), None, None),
        power_op(PowerSettings::MAX_STATES[2], Some(100), Some(50), None),
        power_op(PowerSettings::MAX_FREQUENCIES[0], Some(3000), None, None),
        power_op(PowerSettings::MAX_FREQUENCIES[1], Some(2000), None, None),
        power_op(PowerSettings::MAX_FREQUENCIES[2], Some(0), Some(2000), None),
    ];
    for op in &forbidden {
        assert!(Guardrails::check(op).is_some(), "expected blocked: {op:?}");
    }

    // Allowed: idle states on (0), boost on (2), max state 100%, max freq uncapped (0), min state.
    let allowed = [
        power_op(PowerSettings::IDLE_DISABLE, Some(0), Some(0), None),
        power_op(PowerSettings::BOOST_MODE, Some(2), Some(2), None),
        power_op(PowerSettings::MAX_STATES[0], Some(100), Some(100), None),
        power_op(PowerSettings::MAX_STATES[1], Some(100), Some(100), None),
        power_op(PowerSettings::MAX_STATES[2], Some(100), Some(100), None),
        power_op(PowerSettings::MAX_FREQUENCIES[0], Some(0), None, None),
        power_op(PowerSettings::MAX_FREQUENCIES[1], Some(0), Some(0), None),
        power_op(PowerSettings::MAX_FREQUENCIES[2], Some(0), Some(0), None),
        power_op(PowerSettings::MIN_STATE, Some(100), None, None),
    ];
    for op in &allowed {
        assert_eq!(Guardrails::check(op), None, "expected allowed: {op:?}");
    }
}

#[test]
fn guardrails_group6_pci_msi_classes_and_pnp_device_allowlist() {
    // Allowed PCI MSI classes: network (0x02xx), display (0x03xx), audio (0x0401, 0x0403), USB (0x0C03).
    for code in [
        0x0200u16, 0x0280, 0x0300, 0x0302, 0x03FF, 0x0401, 0x0403, 0x0C03,
    ] {
        assert_eq!(Guardrails::msi_problem(Some(code)), None, "0x{code:04X}");
    }
    // Refused: None, storage (SATA/NVMe), bridges, IOMMU, fTPM/PSP, SMBus, unknown.
    for code in [
        None,
        Some(0x0106u16), // SATA AHCI
        Some(0x0108),    // NVMe
        Some(0x0600),    // Host bridge
        Some(0x0601),    // ISA/LPC bridge
        Some(0x0604),    // PCIe root port
        Some(0x0806),    // IOMMU
        Some(0x1080),    // AMD PSP / fTPM
        Some(0x0C05),    // SMBus
        Some(0x1300),
    ] {
        assert!(
            Guardrails::msi_problem(code).is_some(),
            "expected MSI refused for {code:?}"
        );
    }

    // pnpDevice allowlist: Root\Parsec\VDA in Display class only.
    assert_eq!(
        Guardrails::check(&Operation::PnpDevice {
            hardware_id: r"ROOT\PARSEC\VDA".to_owned(),
            class_guid: Guardrails::DISPLAY_CLASS,
        }),
        None
    );
    for &never_off_class in Guardrails::NEVER_OFF_CLASSES {
        assert!(
            Guardrails::pnp_device_problem(r"Root\Parsec\VDA", never_off_class).is_some(),
            "expected never-off class {never_off_class} refused"
        );
    }
    for bad_hw in [r"ROOT\DISPLAY", r"ACPI\MSFT0101", r"ACPI\PNP0A08"] {
        assert!(
            Guardrails::pnp_device_problem(bad_hw, Guardrails::DISPLAY_CLASS).is_some(),
            "expected {bad_hw} refused"
        );
    }
}

#[test]
fn guardrails_group7_refresh_firewall_defender_ini_driver_and_service_stop() {
    // Refresh rate.
    let monitor = ActiveDisplay {
        id: "id".to_owned(),
        device: r"\\.\DISPLAY1".to_owned(),
        name: "LG ULTRAGEAR".to_owned(),
        r#virtual: false,
        width: 1920,
        height: 1080,
        hz: 60,
        rates: vec![60, 144, 240],
    };
    assert_eq!(Guardrails::refresh_rate_problem(&monitor, 240), None);
    assert!(Guardrails::refresh_rate_problem(&monitor, 0).is_some());
    assert!(Guardrails::refresh_rate_problem(&monitor, 1).is_some());
    assert!(Guardrails::refresh_rate_problem(&monitor, 165).is_some());
    let mut virt = monitor.clone();
    virt.r#virtual = true;
    assert!(Guardrails::refresh_rate_problem(&virt, 240).is_some());

    // Firewall rule.
    assert_eq!(
        Guardrails::firewall_rule_problem("Zeroframe-Block-DiagTrack", "DiagTrack"),
        None
    );
    assert!(
        Guardrails::firewall_rule_problem("Microsoft-Windows-Telemetry", "DiagTrack").is_some()
    );
    assert!(Guardrails::firewall_rule_problem("Zeroframe-*", "DiagTrack").is_some());
    assert!(Guardrails::firewall_rule_problem("Zeroframe-Block-All", "Any").is_some());
    assert!(Guardrails::firewall_rule_problem("Zeroframe-Block-Empty", "").is_some());
    assert!(Guardrails::firewall_rule_problem("Zeroframe-Block-Updates", "wuauserv").is_some());
    assert!(Guardrails::firewall_rule_problem("Zeroframe-Block-Vgc", "vgc").is_some());

    // Defender exclusion.
    for (folder, install) in [
        (r"C:\Riot Games", r"C:\Riot Games\VALORANT\live"),
        (r"D:\Games\Riot Games", r"D:\Games\Riot Games\VALORANT\live"),
        (r"D:\Riot Games", r"D:\Riot Games"),
    ] {
        assert_eq!(
            Guardrails::defender_exclusion_problem(folder, install),
            None
        );
    }
    for (folder, install) in [
        (r"C:\", r"C:\Riot Games\VALORANT\live"),
        (r"C:\Windows", r"C:\Windows\VALORANT\live"),
        (r"C:\Riot Games", r"D:\Riot Games\VALORANT\live"),
        (r"C:\Riot Games", r"C:\Riot Games Old\VALORANT\live"),
        (
            r"\\nas\share\Riot Games",
            r"\\nas\share\Riot Games\VALORANT\live",
        ),
        (
            r"%ProgramFiles%\Riot Games",
            r"%ProgramFiles%\Riot Games\VALORANT\live",
        ),
        (r"C:\*\Riot Games", r"C:\x\Riot Games\VALORANT\live"),
        (r"C:\x\..\Riot Games", r"C:\x\..\Riot Games\VALORANT\live"),
        (
            r"C:\Riot Games\:{ScanTrigger:OnDemand}",
            r"C:\Riot Games\:{ScanTrigger:OnDemand}\VALORANT",
        ),
        (r"C:\\Riot Games", r"C:\\Riot Games\VALORANT\live"),
    ] {
        assert!(
            Guardrails::defender_exclusion_problem(folder, install).is_some(),
            "expected refused: ({folder}, {install})"
        );
    }

    // INI path checks.
    assert!(Guardrails::is_user_ini_file(
        r"%LOCALAPPDATA%\VALORANT\Saved\Config\WindowsClient\GameUserSettings.ini"
    ));
    assert!(Guardrails::is_user_ini_file(r"%APPDATA%\Game\settings.INI"));
    for bad_ini in [
        r"C:\Windows\system.ini",
        r"%WINDIR%\system.ini",
        r"%LOCALAPPDATA%\..\..\x.ini",
        r"%LOCALAPPDATA%\Game/../../x.ini",
        r"%LOCALAPPDATA%\%WINDIR%\x.ini",
        r"%LOCALAPPDATA%\Game\x.txt",
    ] {
        assert!(!Guardrails::is_user_ini_file(bad_ini), "bad ini: {bad_ini}");
        assert!(
            Guardrails::check(&Operation::Ini {
                path: bad_ini.to_owned(),
                section: "S".to_owned(),
                key: "K".to_owned(),
                value: "V".to_owned(),
                requires_closed: Vec::new(),
            })
            .is_some()
        );
    }

    // ServiceStop allowlist (Tailscale and Parsec only).
    assert_eq!(
        Guardrails::check(&Operation::ServiceStop {
            name: "Tailscale".to_owned(),
        }),
        None
    );
    assert_eq!(
        Guardrails::check(&Operation::ServiceStop {
            name: "parsec".to_owned(),
        }),
        None
    );
    for bad_svc in ["Spooler", "Tailscale*", "vgc", "wuauserv", "edgeupdate"] {
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: bad_svc.to_owned(),
            })
            .is_some()
        );
    }

    // Driver update checks: unknown driver, bad requires_closed, device/CVE/HTTPS/URL/pin/manifest checks.
    assert!(
        Guardrails::check(&Operation::DriverUpdate {
            driver: "nvidia-gpu".to_owned(),
            requires_closed: Vec::new(),
        })
        .is_some()
    );
    for bad_proc in [r"C:\Riot Games\VALORANT", "VALORANT*", "VALORANT.exe", " "] {
        assert!(
            Guardrails::check(&Operation::DriverUpdate {
                driver: DriverUpdates::AMD_PSP.to_owned(),
                requires_closed: vec![bad_proc.to_owned()],
            })
            .is_some()
        );
    }

    let psp = DriverUpdates::find(DriverUpdates::AMD_PSP).unwrap();
    assert_eq!(DriverUpdates::device_problem(psp), None);
    assert_eq!(DriverUpdates::install_problem(psp), None);
    assert_eq!(DriverUpdates::catalog_problem(psp), None);
    assert_eq!(psp.undo, DriverUndo::Keep);
    assert_eq!(psp.restart, DriverRestart::Required);
    assert_eq!(
        psp.catalog[0].sha256,
        "5AC17715A3298CB41976C3D05FB6D543EA63FA99C5E08844E664998C8EED822D"
    );

    let realtek = DriverUpdates::find("realtek-lan").unwrap();
    assert!(realtek.fixes.is_none());
    assert!(DriverUpdates::install_problem(realtek).is_some());
    assert_eq!(
        realtek.catalog[0].sha256,
        "E6CB34F14FF3365036F2AD2E1D26BB03A986A00D41C868D3A78853230E7DBD6F"
    );

    // DeviceProblem: rejects TPM ACPI ID, extra SUBSYS, trailing newline, wrong class.
    let mut tpm_dev = psp.clone();
    tpm_dev.hardware_id = r"ACPI\MSFT0101".to_owned();
    assert!(DriverUpdates::device_problem(&tpm_dev).is_some());
    let mut subsys_dev = psp.clone();
    subsys_dev.hardware_id.push_str("&SUBSYS_14861022");
    assert!(DriverUpdates::device_problem(&subsys_dev).is_some());
    let mut nl_dev = psp.clone();
    nl_dev.hardware_id.push('\n');
    assert!(DriverUpdates::device_problem(&nl_dev).is_some());
    let mut bad_class = psp.clone();
    bad_class.class_guid = Guid::ZERO;
    assert!(DriverUpdates::device_problem(&bad_class).is_some());

    // InstallProblem: bad CVE and non-HTTPS bulletin.
    for bad_fix in [
        SecurityFix {
            cve: "CVE-2021-263".to_owned(),
            bulletin: "https://www.amd.com/en/x.html".to_owned(),
        },
        SecurityFix {
            cve: "2021-26333".to_owned(),
            bulletin: "https://www.amd.com/en/x.html".to_owned(),
        },
        SecurityFix {
            cve: "CVE-2021-26333\n".to_owned(),
            bulletin: "https://www.amd.com/en/x.html".to_owned(),
        },
        SecurityFix {
            cve: "CVE-2021-26333".to_owned(),
            bulletin: "http://www.amd.com/en/x.html".to_owned(),
        },
        SecurityFix {
            cve: "CVE-2021-26333".to_owned(),
            bulletin: "amd-sb-1009.html".to_owned(),
        },
    ] {
        let mut d = psp.clone();
        d.fixes = Some(bad_fix);
        assert!(DriverUpdates::install_problem(&d).is_some());
    }

    // IsCatalogUrl: 16 negative cases + uppercase host:443 positive.
    assert!(DriverUpdates::is_catalog_url(
        "https://CATALOG.s.download.windowsupdate.com:443/d/msdownload/update/driver/drvs/2026/08/x.cab"
    ));
    for bad_url in [
        "http://catalog.s.download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com.example.com/d/x.cab",
        "https://examplecatalog.s.download.windowsupdate.com/d/x.cab",
        "https://example.catalog.s.download.windowsupdate.com/d/x.cab",
        "https://example.com/catalog.s.download.windowsupdate.com/x.cab",
        "https://catalog.s.download.windowsupdate.com@example.com/d/x.cab",
        "https://user@catalog.s.download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com:8443/d/x.cab",
        "https://download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com/d/x.cab?redirect=https://example.com/x.cab",
        "https://catalog.s.download.windowsupdate.com/d/x.cab#x",
        "https://catalog.s.download.windowsupdate.com/d/x.exe",
        "ftp://catalog.s.download.windowsupdate.com/d/x.cab",
        "//catalog.s.download.windowsupdate.com/d/x.cab",
        r"\\catalog.s.download.windowsupdate.com\d\x.cab",
        "",
    ] {
        assert!(
            !DriverUpdates::is_catalog_url(bad_url),
            "expected rejected catalog URL: {bad_url}"
        );
    }

    // Broken catalog pins: URL, bytes, SHA-256, traversal/wildcard/empty/dup files, missing cat/inf, version floor, ascending order.
    let base_pin = psp.catalog[0].clone();
    let check_pin = |mutate: &dyn Fn(&mut zeroframe_core::catalog::CatalogPackage),
                     needle: &str| {
        let mut d = psp.clone();
        let mut pin = base_pin.clone();
        mutate(&mut pin);
        d.catalog = vec![pin];
        let problem = DriverUpdates::catalog_problem(&d).expect("expected pin failure");
        assert!(
            problem.contains(needle),
            "expected {needle:?} in {problem:?}"
        );
    };
    check_pin(
        &|p| p.url = p.url.replacen("https:", "http:", 1),
        "isn't an https link",
    );
    check_pin(&|p| p.bytes = 0, "has no size");
    check_pin(&|p| p.sha256.truncate(63), "SHA-256");
    check_pin(&|p| p.sha256 = p.sha256.to_ascii_lowercase(), "SHA-256");
    check_pin(
        &|p| p.files.push(r"..\amdpsp.sys".to_owned()),
        "plain file name",
    );
    check_pin(&|p| p.files.push("*.sys".to_owned()), "plain file name");
    check_pin(&|p| p.files.clear(), "plain file name");
    check_pin(&|p| p.files.push("AMDPSP.SYS".to_owned()), "twice");
    check_pin(&|p| p.files.retain(|f| !f.ends_with(".cat")), "no catalog");
    check_pin(&|p| p.files.retain(|f| f != &p.inf), "INF names");
    check_pin(
        &|p| p.version = "4.13.0.0".to_owned(),
        "isn't 5.17.0.0 or newer",
    );
    check_pin(
        &|p| p.version = "06/04/2026".to_owned(),
        "isn't 5.17.0.0 or newer",
    );

    // Ascending multi-pin check.
    let mut dup_ver = psp.clone();
    dup_ver.catalog = vec![base_pin.clone(), base_pin.clone()];
    assert!(
        DriverUpdates::catalog_problem(&dup_ver)
            .unwrap()
            .contains("isn't newer than the pin before it")
    );
    let mut asc_ver = psp.clone();
    let mut older_pin = base_pin.clone();
    older_pin.version = "5.17.0.0".to_owned();
    asc_ver.catalog = vec![older_pin, base_pin];
    assert_eq!(DriverUpdates::catalog_problem(&asc_ver), None);

    // NvidiaSetting guardrails.
    assert!(
        NvidiaSettings::problem(
            Some("VALORANT-Win64-Shipping.exe"),
            "LODBIASADJUST",
            "0",
            &[],
            None
        )
        .is_some()
    );
    assert!(
        NvidiaSettings::problem(
            Some("VALORANT-Win64-Shipping.exe"),
            "PS_SHADERDISKCACHE",
            "ON",
            &[],
            Some(&NvidiaReplacedValue {
                target: NvidiaAppTarget {
                    profile: "Valorant".to_owned(),
                    profile_predefined: true,
                    bindings: "VALORANT-WIN64-SHIPPING.EXE:1".to_owned(),
                    version: NvidiaAppSafety::BINDING_IDENTITY_VERSION,
                },
                value: "OFF".to_owned(),
            }),
        )
        .is_none()
    );
}

// ===========================================================================
// 5. DriftRouting::route exhaustively covering ALL 28 Operation variants
// ===========================================================================

#[test]
fn drift_routing_exhaustively_covers_all_28_operation_variants() {
    let g = Guid::ZERO;

    // Registry and RegistryFlags across all 4 hives and policy vs preference trees.
    let hive_cases = [
        (
            RegHive::Hklm,
            r"SOFTWARE\Policies\Microsoft\Windows\DataCollection",
            DriftRoute::Reapply,
        ),
        (
            RegHive::Hkcu,
            r"Software\Policies\Microsoft\Windows\WindowsCopilot",
            DriftRoute::ReapplyUserPolicy,
        ),
        (
            RegHive::Hkcu,
            r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            DriftRoute::ReapplyUserPolicy,
        ),
        (
            RegHive::Hkcu,
            r"software\policies",
            DriftRoute::ReapplyUserPolicy,
        ),
        (
            RegHive::Hkcu,
            r"Software\PoliciesAndMore\Thing",
            DriftRoute::UserPreference,
        ),
        (
            RegHive::Hkcu,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            DriftRoute::UserPreference,
        ),
        (
            RegHive::DefaultUser,
            r"Software\Policies\Microsoft\Windows\WindowsCopilot",
            DriftRoute::NotChecked,
        ),
        (
            RegHive::Hku,
            r"S-1-5-20\Software\Microsoft\Windows\CurrentVersion\DeliveryOptimization\Settings",
            DriftRoute::Report,
        ),
    ];
    for (hive, path, expected) in hive_cases {
        let reg = Operation::Registry {
            hive,
            path: path.to_owned(),
            name: "X".to_owned(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        };
        let flags = Operation::RegistryFlags {
            hive,
            path: path.to_owned(),
            name: "X".to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        };
        assert_eq!(
            DriftRouting::route(&reg),
            expected,
            "Registry {hive} {path}"
        );
        assert_eq!(
            DriftRouting::route(&flags),
            expected,
            "RegistryFlags {hive} {path}"
        );
    }

    // All 28 distinct operation kinds tested exhaustively.
    let all_28: [(Operation, DriftRoute); 28] = [
        (
            Operation::Registry {
                hive: RegHive::Hklm,
                path: r"SOFTWARE\Test".to_owned(),
                name: "V".to_owned(),
                reg_type: RegKind::Dword,
                value: Some(serde_json::json!(0)),
                delete: false,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::RegistryFlags {
                hive: RegHive::Hklm,
                path: r"SOFTWARE\Test".to_owned(),
                name: "F".to_owned(),
                clear: 1,
                set: 0,
                create_when_missing: false,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::Service {
                name: "DiagTrack".to_owned(),
                start: ServiceStart::Disabled,
                stop: true,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::ScheduledTask {
                path: r"\Microsoft\Windows\CEIP\Consolidator".to_owned(),
                enabled: false,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::SettingsPageVisibility {
                token: "home".to_owned(),
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::PowerPlan {
                scheme: g,
                base_scheme: g,
                name: "ZF".to_owned(),
                keep_timeouts: false,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::PowerSetting {
                scheme: g,
                subgroup: g,
                setting: g,
                label: "x".to_owned(),
                ac: Some(0),
                dc: None,
            },
            DriftRoute::Reapply,
        ),
        (
            Operation::Pointer {
                acceleration: Some(false),
                speed: None,
            },
            DriftRoute::UserPreference,
        ),
        (
            Operation::Ini {
                path: r"%LOCALAPPDATA%\a.ini".to_owned(),
                section: "s".to_owned(),
                key: "k".to_owned(),
                value: "v".to_owned(),
                requires_closed: Vec::new(),
            },
            DriftRoute::UserPreference,
        ),
        (
            Operation::DisplayRefresh {
                requires_closed: Vec::new(),
            },
            DriftRoute::UserPreference,
        ),
        (
            Operation::DirectXGlobalSetting {
                name: "AutoHDREnable".to_owned(),
                value: "0".to_owned(),
            },
            DriftRoute::UserPreference,
        ),
        (
            Operation::AppxRemove {
                name: "Microsoft.BingNews".to_owned(),
            },
            DriftRoute::Report,
        ),
        (
            Operation::OptionalFeature {
                name: "Recall".to_owned(),
                enabled: false,
            },
            DriftRoute::Report,
        ),
        (Operation::OneDriveUninstall, DriftRoute::Report),
        (
            Operation::DefenderExclusion {
                game: ExcludedGame::Valorant,
            },
            DriftRoute::Report,
        ),
        (
            Operation::MemoryAgent {
                memory_compression: false,
            },
            DriftRoute::Report,
        ),
        (
            Operation::NvidiaSetting {
                app: Some("VALORANT-Win64-Shipping.exe".to_owned()),
                setting: "VSYNCMODE".to_owned(),
                value: "FORCEOFF".to_owned(),
                also_done: Vec::new(),
                replaces: None,
            },
            DriftRoute::Report,
        ),
        (
            Operation::NetAdapterProperty {
                adapter: None,
                keyword: "*EEE".to_owned(),
                value: "0".to_owned(),
            },
            DriftRoute::Report,
        ),
        (
            Operation::FirewallRule {
                name: "Zeroframe-Test".to_owned(),
                display_name: "Test".to_owned(),
                service: "DiagTrack".to_owned(),
            },
            DriftRoute::Report,
        ),
        (
            Operation::QosPolicy {
                name: "Zeroframe-Test".to_owned(),
                app_path: "a.exe".to_owned(),
                protocol: QosProtocol::Udp,
                dscp: 46,
            },
            DriftRoute::Report,
        ),
        (
            Operation::Hibernation { enabled: false },
            DriftRoute::Report,
        ),
        (Operation::PowerActive { scheme: g }, DriftRoute::Report),
        (Operation::DevicePower, DriftRoute::Report),
        (Operation::MsiMode, DriftRoute::Report),
        (
            Operation::DriverUpdate {
                driver: "amd-psp".to_owned(),
                requires_closed: Vec::new(),
            },
            DriftRoute::Report,
        ),
        (
            Operation::ServiceStop {
                name: "Tailscale".to_owned(),
            },
            DriftRoute::Report,
        ),
        (
            Operation::PnpDevice {
                hardware_id: r"Root\Parsec\VDA".to_owned(),
                class_guid: Guardrails::DISPLAY_CLASS,
            },
            DriftRoute::Report,
        ),
        (
            Operation::UpdatePause {
                quality: true,
                feature: true,
            },
            DriftRoute::Report,
        ),
    ];

    let mut seen_kinds = BTreeSet::new();
    let mut non_reg_reapply = Vec::new();
    for (op, expected) in &all_28 {
        assert!(
            seen_kinds.insert(op.op_kind_name()),
            "duplicate op kind {}",
            op.op_kind_name()
        );
        assert_eq!(
            DriftRouting::route(op),
            *expected,
            "unexpected route for {}",
            op.op_kind_name()
        );
        if !matches!(
            op,
            Operation::Registry { .. } | Operation::RegistryFlags { .. }
        ) && *expected == DriftRoute::Reapply
        {
            non_reg_reapply.push(op.op_kind_name());
        }
    }
    assert_eq!(seen_kinds.len(), 28);
    non_reg_reapply.sort_unstable();
    assert_eq!(
        non_reg_reapply,
        vec![
            "powerPlan",
            "powerSetting",
            "scheduledTask",
            "service",
            "settingsPageVisibility",
        ]
    );
}
