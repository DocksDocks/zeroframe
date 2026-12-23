//! VALORANT game module: detection, settings reader, checklist rules (17 IDs), CLI report, and session config.
//! Faithful Rust port of `Zeroframe.Core/Games/Valorant/{ValorantModule,ValorantSettings,ValorantChecklist,ValorantReport}.cs`.

use crate::catalog::{Facts, NvidiaSettings, TweakCatalog};
use crate::games::{
    CheckStatus, GameCapture, GameCheckFn, GameChecklist, GameChecklistFinding, GameChecklistRows,
    GameDetection, GameModule, GameReadings, GameReport, GameSession, GameSettingRow, GameSettings,
    LazyNvidiaSnapshot, SettingCheck, UnknownAccountError, setting_id,
};
use crate::model::{Clock, RegHive, SystemClock, Tweak, UtcTime};
use crate::platform::{
    ChecklistSources, IniDocument, NvidiaLookup, NvidiaSnapshot, NvidiaSnapshotProfile,
    NvidiaTypedValue, OtherAccount, PlatformError, PlatformResult,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const GAME_ID: &str = "valorant";
const VANGUARD_SERVICE: &str = r"SYSTEM\CurrentControlSet\Services\vgc";
const GAME_EXE: &str = "VALORANT-Win64-Shipping.exe";

/// VALORANT, Riot Games' shooter, the first game module.
pub struct ValorantModule {
    detection: GameDetection,
    processes: Vec<String>,
    settings: GameSettings,
    session: GameSession,
}

impl ValorantModule {
    /// Embedded `valorant.checklist.json` content for checklist consumers.
    pub const CHECKLIST_JSON: &'static str =
        include_str!("../../data/games/valorant/valorant.checklist.json");

    pub fn instance() -> Arc<Self> {
        static INSTANCE: OnceLock<Arc<ValorantModule>> = OnceLock::new();
        Arc::clone(INSTANCE.get_or_init(|| {
            Arc::new(Self {
                detection: GameDetection::new(GAME_ID, |registry| {
                    registry
                        .key_exists(RegHive::Hklm, VANGUARD_SERVICE)
                        .unwrap_or(false)
                }),
                processes: vec![
                    "VALORANT-Win64-Shipping".to_owned(),
                    "VALORANT".to_owned(),
                    "Riot Client".to_owned(),
                    "RiotClientServices".to_owned(),
                ],
                settings: GameSettings::new(
                    GAME_ID,
                    ValorantSettings::CONFIG_ROOT,
                    Arc::new(ValorantChecklist::new(GAME_ID)),
                    Arc::new(ValorantReport::new(GAME_ID)),
                ),
                session: GameSession {
                    exe: GAME_EXE.to_owned(),
                    never_open: vec![
                        "RiotClientServices.exe".to_owned(),
                        "VALORANT.exe".to_owned(),
                        "vgc.exe".to_owned(),
                        "vgtray.exe".to_owned(),
                    ],
                    default_actions: vec!["tailscale".to_owned(), "parsec-service".to_owned()],
                },
            })
        }))
    }
}

impl GameModule for ValorantModule {
    fn id(&self) -> &str {
        GAME_ID
    }

    fn name(&self) -> &str {
        "VALORANT"
    }

    fn detection(&self) -> Option<&GameDetection> {
        Some(&self.detection)
    }

    fn processes(&self) -> &[String] {
        &self.processes
    }

    fn settings(&self) -> Option<&GameSettings> {
        Some(&self.settings)
    }

    fn session(&self) -> Option<&GameSession> {
        Some(&self.session)
    }
}

// ---------------------------------------------------------------------------
// ValorantSettings
// ---------------------------------------------------------------------------

/// One Riot account's settings folder under `%LOCALAPPDATA%\VALORANT\Saved\Config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValorantAccount {
    pub folder: String,
    pub id: String,
    pub region: String,
    pub last_played: UtcTime,
}

impl ValorantAccount {
    pub fn short_name(&self) -> String {
        let prefix: String = self.id.chars().take(8).collect();
        format!("{prefix}-{}", self.region)
    }
}

pub struct ValorantSettings;

impl ValorantSettings {
    pub const CONFIG_ROOT: &'static str = r"%LOCALAPPDATA%\VALORANT\Saved\Config";
    const DISPLAY_FILE: &'static str = r"WindowsClient\GameUserSettings.ini";
    const SYNCED_FILE: &'static str = r"Windows\RiotUserSettings.ini";
    const DISPLAY_SECTION: &'static str = "/Script/ShooterGame.ShooterGameUserSettings";
    const GENERAL: &'static str = "Video > General";
    const GRAPHICS: &'static str = "Video > Graphics quality";

    /// Account folders under `root`, ordered with the most recently signed-in account first.
    /// Reads `WindowsClient\RiotLocalMachine.ini` only when there are 2+ accounts.
    pub fn accounts(root: &str) -> PlatformResult<Vec<ValorantAccount>> {
        let root_path = Path::new(root);
        if !root_path.is_dir() {
            return Ok(Vec::new());
        }
        let mut accounts = Vec::new();
        for entry in fs::read_dir(root_path)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some((id, region)) = parse_account_folder(name) {
                let last_played = last_write(&path);
                accounts.push(ValorantAccount {
                    folder: path.to_string_lossy().into_owned(),
                    id: id.to_owned(),
                    region: region.to_owned(),
                    last_played,
                });
            }
        }
        if accounts.len() < 2 {
            return Ok(accounts);
        }
        let local_machine_path = join_win(root_path, r"WindowsClient\RiotLocalMachine.ini");
        let last_user = load_if_exists(&local_machine_path)?
            .and_then(|doc| doc.get("UserInfo", "LastKnownUser"));
        accounts.sort_by(|a, b| {
            let a_last = last_user
                .as_deref()
                .is_some_and(|u| a.id.eq_ignore_ascii_case(u));
            let b_last = last_user
                .as_deref()
                .is_some_and(|u| b.id.eq_ignore_ascii_case(u));
            b_last
                .cmp(&a_last)
                .then_with(|| b.last_played.cmp(&a.last_played))
        });
        Ok(accounts)
    }

    /// Checks an account's settings against the competitive recommendations, filtered by `facts`.
    pub fn check(
        account: &ValorantAccount,
        facts: &BTreeSet<String>,
        cpu_threads: usize,
    ) -> PlatformResult<Vec<SettingCheck>> {
        check_inner(account, facts, cpu_threads, false)
    }

    /// Variant for the checklist: unreadable settings files yield `None` instead of failing.
    pub fn check_recorded(
        account: &ValorantAccount,
        facts: &BTreeSet<String>,
        cpu_threads: usize,
    ) -> Vec<SettingCheck> {
        check_inner(account, facts, cpu_threads, true).unwrap_or_default()
    }
}

fn check_inner(
    account: &ValorantAccount,
    facts: &BTreeSet<String>,
    cpu_threads: usize,
    allow_unreadable: bool,
) -> PlatformResult<Vec<SettingCheck>> {
    let account_path = Path::new(&account.folder);
    let shared_root = account_path.parent().unwrap_or(account_path);
    let shared_display = join_win(shared_root, ValorantSettings::DISPLAY_FILE);
    let account_display = join_win(account_path, ValorantSettings::DISPLAY_FILE);
    let synced_path = join_win(account_path, ValorantSettings::SYNCED_FILE);

    let display = load_settings(&shared_display, allow_unreadable, Some(&account_display))?;
    let synced = load_settings(&synced_path, allow_unreadable, None)?;

    let disp = |key: &str| {
        display
            .as_ref()
            .and_then(|d| d.get(ValorantSettings::DISPLAY_SECTION, key))
    };
    let sync = |ty: &str, name: &str| {
        synced
            .as_ref()
            .and_then(|d| d.get("Settings", &format!("EAres{ty}SettingName::{name}")))
    };

    let mut checks = Vec::new();
    checks.push(levels(
        "Display mode",
        disp("FullscreenMode").as_deref(),
        &["Fullscreen", "Windowed fullscreen", "Windowed"],
        0,
        ValorantSettings::GENERAL,
        Some("valorant.fullscreen"),
        Some(0),
    ));
    checks.push(toggle(
        "VSync",
        disp("bUseVSync").as_deref(),
        false,
        ValorantSettings::GRAPHICS,
        false,
        Some("valorant.vsync-off"),
        None,
    ));
    match (disp("ResolutionSizeX"), disp("ResolutionSizeY")) {
        (Some(width), Some(height)) => checks.push(SettingCheck {
            setting: "Resolution".to_owned(),
            status: CheckStatus::Info,
            current: format!("{width}x{height}"),
            recommended: "your monitor's native resolution".to_owned(),
            where_in_game: ValorantSettings::GENERAL.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        }),
        _ => checks.push(SettingCheck {
            setting: "Resolution".to_owned(),
            status: CheckStatus::Unknown,
            current: "not in file".to_owned(),
            recommended: "your monitor's native resolution".to_owned(),
            where_in_game: ValorantSettings::GENERAL.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        }),
    }
    checks.push(fps_limit(
        sync("Bool", "LimitFramerateAlways").as_deref(),
        sync("Float", "MaxFramerateAlways").as_deref(),
    ));

    let mut reflex = levels(
        "NVIDIA Reflex",
        sync("Int", "NvidiaReflexLowLatencySetting").as_deref(),
        &["Off", "On", "On + Boost"],
        2,
        ValorantSettings::GRAPHICS,
        None,
        None,
    );
    reflex.applies_when = vec![Facts::GPU_NVIDIA.to_owned()];
    checks.push(reflex);

    for name in ["Material", "Texture", "Detail", "UI"] {
        checks.push(levels(
            &format!("{name} quality"),
            sync("Int", &format!("{name}Quality")).as_deref(),
            &["Low", "Medium", "High"],
            0,
            ValorantSettings::GRAPHICS,
            None,
            None,
        ));
    }

    checks.push(levels(
        "Bloom",
        sync("Int", "BloomQuality").as_deref(),
        &["Off", "On"],
        0,
        ValorantSettings::GRAPHICS,
        None,
        None,
    ));
    checks.push(toggle(
        "Distortion",
        sync("Bool", "DisableDistortion").as_deref(),
        false,
        ValorantSettings::GRAPHICS,
        true,
        None,
        None,
    ));
    checks.push(toggle(
        "Cast shadows",
        sync("Bool", "ShadowsEnabled").as_deref(),
        false,
        ValorantSettings::GRAPHICS,
        false,
        None,
        None,
    ));
    checks.push(anti_aliasing(sync("Int", "AntiAliasing").as_deref()));

    checks.push(toggle(
        "Improve clarity",
        sync("Bool", "ImproveClarity").as_deref(),
        false,
        ValorantSettings::GRAPHICS,
        false,
        None,
        Some(false),
    ));
    checks.push(toggle(
        "Experimental sharpening",
        sync("Bool", "AdaptiveSharpenEnabled").as_deref(),
        false,
        ValorantSettings::GRAPHICS,
        false,
        None,
        Some(false),
    ));

    let mut mt = toggle(
        "Multithreaded rendering",
        sync("Bool", "MultithreadedRenderingEnabled").as_deref(),
        cpu_threads >= 8,
        ValorantSettings::GRAPHICS,
        false,
        None,
        if cpu_threads >= 8 { Some(true) } else { None },
    );
    mt.note = Some(if cpu_threads >= 8 {
        "Riot recommends it with 8+ CPU threads; tests disagree on whether it helps 1% lows."
            .to_owned()
    } else {
        format!("Riot's minimum for it is 8 CPU threads; this PC has {cpu_threads}.")
    });
    checks.push(mt);

    let mut net_buf = levels(
        "Network buffering",
        sync("Int", "NetworkSmoothing").as_deref(),
        &["Minimum", "Moderate", "Maximum"],
        0,
        "General",
        None,
        Some(0),
    );
    net_buf.note = Some("Raise it only if the network stats show packet loss.".to_owned());
    checks.push(net_buf);

    let mut instability = toggle(
        "Instability indicators",
        sync("Bool", "EnableInstabilityIndicators").as_deref(),
        true,
        "General > Other",
        false,
        None,
        None,
    );
    instability.note = Some(
        "Icons that tell network, client and server problems apart during a match.".to_owned(),
    );
    checks.push(instability);

    checks.push(network_stats(
        sync("Int", "PlayerPerfShowNetworkRtt").as_deref(),
        sync("Int", "PlayerPerfShowPacketLossPercentage").as_deref(),
    ));

    Ok(checks
        .into_iter()
        .filter(|c| Facts::holds(&c.applies_when, facts))
        .collect())
}

fn levels(
    setting: &str,
    raw: Option<&str>,
    names: &[&str],
    best: i32,
    where_in_game: &str,
    tweak: Option<&str>,
    default_level: Option<i32>,
) -> SettingCheck {
    let best_name = names[best as usize].to_owned();
    let (level, suffix) = match raw {
        None => match default_level {
            Some(by_default) => (by_default, " (default)"),
            None => {
                return SettingCheck {
                    setting: setting.to_owned(),
                    status: CheckStatus::Unknown,
                    current: "game default".to_owned(),
                    recommended: best_name,
                    where_in_game: where_in_game.to_owned(),
                    tweak: tweak.map(str::to_owned),
                    note: None,
                    has_recognized_value: false,
                    applies_when: Vec::new(),
                };
            }
        },
        Some(text) => match text.trim().parse::<i32>() {
            Ok(parsed) => (parsed, ""),
            Err(_) => {
                return SettingCheck {
                    setting: setting.to_owned(),
                    status: CheckStatus::Unknown,
                    current: text.to_owned(),
                    recommended: best_name,
                    where_in_game: where_in_game.to_owned(),
                    tweak: tweak.map(str::to_owned),
                    note: None,
                    has_recognized_value: false,
                    applies_when: Vec::new(),
                };
            }
        },
    };

    let recognized = level >= 0 && (level as usize) < names.len();
    let current = if recognized {
        format!("{}{suffix}", names[level as usize])
    } else {
        format!("level {level}{suffix}")
    };
    SettingCheck {
        setting: setting.to_owned(),
        status: if level == best {
            CheckStatus::Good
        } else {
            CheckStatus::Change
        },
        current,
        recommended: best_name,
        where_in_game: where_in_game.to_owned(),
        tweak: tweak.map(str::to_owned),
        note: None,
        has_recognized_value: raw.is_some() && recognized,
        applies_when: Vec::new(),
    }
}

fn toggle(
    setting: &str,
    raw: Option<&str>,
    want_on: bool,
    where_in_game: &str,
    stored_inverted: bool,
    tweak: Option<&str>,
    default_on: Option<bool>,
) -> SettingCheck {
    let wanted = if want_on { "On" } else { "Off" };
    let (on, suffix) = match raw {
        None => match default_on {
            Some(by_default) => (by_default, " (default)"),
            None => {
                return SettingCheck {
                    setting: setting.to_owned(),
                    status: CheckStatus::Unknown,
                    current: "game default".to_owned(),
                    recommended: wanted.to_owned(),
                    where_in_game: where_in_game.to_owned(),
                    tweak: tweak.map(str::to_owned),
                    note: None,
                    has_recognized_value: false,
                    applies_when: Vec::new(),
                };
            }
        },
        Some(text) => match parse_dotnet_bool(text) {
            Some(stored) => (stored != stored_inverted, ""),
            None => {
                return SettingCheck {
                    setting: setting.to_owned(),
                    status: CheckStatus::Unknown,
                    current: text.to_owned(),
                    recommended: wanted.to_owned(),
                    where_in_game: where_in_game.to_owned(),
                    tweak: tweak.map(str::to_owned),
                    note: None,
                    has_recognized_value: false,
                    applies_when: Vec::new(),
                };
            }
        },
    };

    SettingCheck {
        setting: setting.to_owned(),
        status: if on == want_on {
            CheckStatus::Good
        } else {
            CheckStatus::Change
        },
        current: format!("{}{suffix}", if on { "On" } else { "Off" }),
        recommended: wanted.to_owned(),
        where_in_game: where_in_game.to_owned(),
        tweak: tweak.map(str::to_owned),
        note: None,
        has_recognized_value: raw.is_some(),
        applies_when: Vec::new(),
    }
}

fn anti_aliasing(raw: Option<&str>) -> SettingCheck {
    const RECOMMENDED: &str = "None or MSAA 2x";
    const COST: &str = "PC Gamer measured MSAA 2x at -19% FPS and 4x at -29%.";
    match raw {
        None => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Good,
            current: "MSAA 2x (default)".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        },
        Some("0") => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Good,
            current: "None".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: true,
            applies_when: Vec::new(),
        },
        Some("1") => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Good,
            current: "MSAA 2x".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: true,
            applies_when: Vec::new(),
        },
        Some("2") => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Change,
            current: "MSAA 4x".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: Some(COST.to_owned()),
            has_recognized_value: true,
            applies_when: Vec::new(),
        },
        Some("4") => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Info,
            current: "FXAA".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: true,
            applies_when: Vec::new(),
        },
        Some(other) => SettingCheck {
            setting: "Anti-aliasing".to_owned(),
            status: CheckStatus::Info,
            current: format!("setting {other}"),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GRAPHICS.to_owned(),
            tweak: None,
            note: Some(format!(
                "Zeroframe doesn't know which mode this number is yet; check in game. {COST}"
            )),
            has_recognized_value: false,
            applies_when: Vec::new(),
        },
    }
}

fn network_stats(rtt: Option<&str>, loss: Option<&str>) -> SettingCheck {
    const SETTING: &str = "Network stats";
    const RECOMMENDED: &str = "Network RTT and Packet Loss shown";
    const WHERE: &str = "Video > Stats";
    let shown = |raw: Option<&str>| {
        raw.and_then(|s| s.trim().parse::<i32>().ok())
            .map(|m| m != 0)
    };
    let stats = [("Network RTT", shown(rtt)), ("Packet Loss", shown(loss))];
    let hidden: Vec<&str> = stats
        .iter()
        .filter(|&&(_, s)| s == Some(false))
        .map(|&(name, _)| name)
        .collect();
    if !hidden.is_empty() {
        return SettingCheck {
            setting: SETTING.to_owned(),
            status: CheckStatus::Change,
            current: format!("{} hidden", hidden.join(" and ")),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: WHERE.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        };
    }
    if stats.iter().all(|&(_, s)| s == Some(true)) {
        return SettingCheck {
            setting: SETTING.to_owned(),
            status: CheckStatus::Good,
            current: RECOMMENDED.to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: WHERE.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        };
    }
    let shown_names: Vec<&str> = stats
        .iter()
        .filter(|&&(_, s)| s == Some(true))
        .map(|&(name, _)| name)
        .collect();
    let missing_names: Vec<&str> = stats
        .iter()
        .filter(|&&(_, s)| s.is_none())
        .map(|&(name, _)| name)
        .collect();
    let current = if shown_names.is_empty() {
        "game default".to_owned()
    } else {
        format!(
            "{} shown, {} not in the file",
            shown_names.join(" and "),
            missing_names.join(" and ")
        )
    };
    SettingCheck {
        setting: SETTING.to_owned(),
        status: CheckStatus::Unknown,
        current,
        recommended: RECOMMENDED.to_owned(),
        where_in_game: WHERE.to_owned(),
        tweak: None,
        note: None,
        has_recognized_value: false,
        applies_when: Vec::new(),
    }
}

fn fps_limit(limited: Option<&str>, max: Option<&str>) -> SettingCheck {
    const RECOMMENDED: &str = "Off with Reflex on, or a cap your PC holds in fights";
    let Some(on) = limited.and_then(parse_dotnet_bool) else {
        return SettingCheck {
            setting: "FPS limit".to_owned(),
            status: CheckStatus::Unknown,
            current: "game default".to_owned(),
            recommended: RECOMMENDED.to_owned(),
            where_in_game: ValorantSettings::GENERAL.to_owned(),
            tweak: None,
            note: None,
            has_recognized_value: false,
            applies_when: Vec::new(),
        };
    };
    let cap = max
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(format_max_2dp)
        .unwrap_or_else(|| "?".to_owned());
    SettingCheck {
        setting: "FPS limit".to_owned(),
        status: CheckStatus::Info,
        current: if on {
            format!("capped at {cap}")
        } else {
            "off".to_owned()
        },
        recommended: RECOMMENDED.to_owned(),
        where_in_game: ValorantSettings::GENERAL.to_owned(),
        tweak: None,
        note: None,
        has_recognized_value: false,
        applies_when: Vec::new(),
    }
}

fn format_max_2dp(val: f64) -> String {
    let s = format!("{val:.2}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_owned()
}

fn parse_dotnet_bool(s: &str) -> Option<bool> {
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// Parses `<uuid>-<region>` account folder names (case-insensitive).
fn parse_account_folder(name: &str) -> Option<(&str, &str)> {
    // 36-char UUID + '-' + 1+ ASCII alphanumeric chars.
    if name.len() < 38 {
        return None;
    }
    let bytes = name.as_bytes();
    if bytes[36] != b'-' {
        return None;
    }
    let id = &name[..36];
    let region = &name[37..];
    let id_b = id.as_bytes();
    if id_b[8] != b'-' || id_b[13] != b'-' || id_b[18] != b'-' || id_b[23] != b'-' {
        return None;
    }
    let hex_ok = id_b.iter().enumerate().all(|(i, b)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            true
        } else {
            b.is_ascii_hexdigit()
        }
    });
    let region_ok = !region.is_empty() && region.bytes().all(|b| b.is_ascii_alphanumeric());
    if hex_ok && region_ok {
        Some((id, region))
    } else {
        None
    }
}

fn join_win(base: &Path, rel: &str) -> PathBuf {
    let mut p = base.to_path_buf();
    for seg in rel.split('\\') {
        p.push(seg);
    }
    p
}

fn last_write(folder: &Path) -> UtcTime {
    let mut best: Option<UtcTime> = None;
    for rel in [
        ValorantSettings::DISPLAY_FILE,
        ValorantSettings::SYNCED_FILE,
    ] {
        let p = join_win(folder, rel);
        if let Ok(meta) = fs::metadata(&p)
            && let Ok(mod_time) = meta.modified()
        {
            let t = UtcTime::from_system_time(mod_time);
            best = Some(match best {
                Some(prev) => prev.max(t),
                None => t,
            });
        }
    }
    if let Some(t) = best {
        return t;
    }
    fs::metadata(folder)
        .and_then(|m| m.modified())
        .map(UtcTime::from_system_time)
        .unwrap_or(UtcTime::UNIX_EPOCH)
}

fn load_settings(
    path: &Path,
    allow_unreadable: bool,
    fallback: Option<&Path>,
) -> PlatformResult<Option<IniDocument>> {
    if !allow_unreadable {
        if let Some(doc) = load_if_exists(path)? {
            return Ok(Some(doc));
        }
        return match fallback {
            Some(fb) => load_if_exists(fb),
            None => Ok(None),
        };
    }

    match load_if_present(path) {
        Ok(Some(doc)) => Ok(Some(doc)),
        Ok(None) => match fallback {
            Some(fb) => match load_if_present(fb) {
                Ok(doc) => Ok(doc),
                Err(_) => Ok(None),
            },
            None => Ok(None),
        },
        Err(_) => Ok(None),
    }
}

fn load_if_exists(path: &Path) -> PlatformResult<Option<IniDocument>> {
    if path.exists() {
        IniDocument::load(path).map(Some)
    } else {
        Ok(None)
    }
}

fn load_if_present(path: &Path) -> PlatformResult<Option<IniDocument>> {
    match IniDocument::load(path) {
        Ok(doc) => Ok(Some(doc)),
        Err(PlatformError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// ValorantChecklist (17 exact checklist IDs)
// ---------------------------------------------------------------------------

pub struct ValorantChecklist {
    ids: Vec<String>,
}

impl ValorantChecklist {
    pub const DRIVER_VSYNC_ID: &'static str = "nvidia.vsync";
    pub const LOW_LATENCY_ID: &'static str = "nvidia.low-latency";

    const MULTITHREADED: &'static str = "Multithreaded rendering";
    const MULTITHREADED_THREADS: i32 = 8;
    const MULTITHREADED_RAM: u64 = 8_000_000_000;
    const MULTITHREADED_VRAM: u64 = 2_000_000_000;
    const GIB: u64 = 1u64 << 30;
    const MIB: u64 = 1u64 << 20;

    /// The 15 in-game settings included in the checklist (plus `nvidia.vsync` and `nvidia.low-latency` = 17).
    pub const CHECKLIST_SETTINGS: &'static [&'static str] = &[
        "Display mode",
        "VSync",
        "NVIDIA Reflex",
        "Material quality",
        "Texture quality",
        "Detail quality",
        "UI quality",
        "Bloom",
        "Distortion",
        "Cast shadows",
        "Anti-aliasing",
        "Improve clarity",
        "Experimental sharpening",
        Self::MULTITHREADED,
        "Network buffering",
    ];

    pub fn new(game_id: &str) -> Self {
        let mut ids: Vec<String> = Self::CHECKLIST_SETTINGS
            .iter()
            .map(|s| setting_id(game_id, s))
            .collect();
        ids.push(Self::DRIVER_VSYNC_ID.to_owned());
        ids.push(Self::LOW_LATENCY_ID.to_owned());
        Self { ids }
    }
}

impl GameChecklist for ValorantChecklist {
    fn ids(&self) -> &[String] {
        &self.ids
    }

    fn read(&self, root: &str, readings: &GameReadings<'_>) -> Option<GameChecklistRows> {
        let accounts = ValorantSettings::accounts(root).ok()?;
        let account = accounts.first()?;
        let threads = readings
            .sources
            .processor()
            .ok()
            .map(|p| p.logical_processors.max(0) as usize)
            .unwrap_or(0);
        let checks = ValorantSettings::check_recorded(account, &readings.platform.facts, threads);
        let recorded: Vec<SettingCheck> = checks.into_iter().filter(is_recorded).collect();

        let settings = setting_rows(&recorded, readings.sources);
        let recorded_for_vsync = recorded.clone();
        let driver_for_vsync = readings.nvidia.clone();
        let recorded_for_ll = recorded;
        let driver_for_ll = readings.nvidia.clone();

        let mut extra_checks: BTreeMap<String, GameCheckFn> = BTreeMap::new();
        extra_checks.insert(
            Self::DRIVER_VSYNC_ID.to_owned(),
            Box::new(move || driver_vsync(&recorded_for_vsync, &driver_for_vsync)),
        );
        extra_checks.insert(
            Self::LOW_LATENCY_ID.to_owned(),
            Box::new(move || low_latency(&recorded_for_ll, &driver_for_ll)),
        );

        Some(GameChecklistRows {
            account: account.short_name(),
            settings,
            checks: extra_checks,
        })
    }
}

fn is_recorded(check: &SettingCheck) -> bool {
    check.has_recognized_value && matches!(check.status, CheckStatus::Good | CheckStatus::Change)
}

fn find_recorded<'a>(recorded: &'a [SettingCheck], setting: &str) -> Option<&'a SettingCheck> {
    recorded.iter().find(|c| c.setting == setting)
}

fn setting_rows(recorded: &[SettingCheck], sources: &dyn ChecklistSources) -> Vec<GameSettingRow> {
    let mut rows = Vec::new();
    for check in recorded
        .iter()
        .filter(|c| ValorantChecklist::CHECKLIST_SETTINGS.contains(&c.setting.as_str()))
    {
        if check.setting != ValorantChecklist::MULTITHREADED {
            rows.push(GameSettingRow {
                check: check.clone(),
                evidence: None,
            });
        } else if let Some(minimum) = multithreaded_minimum(sources) {
            rows.push(GameSettingRow {
                check: check.clone(),
                evidence: Some(minimum),
            });
        }
    }
    rows
}

fn multithreaded_minimum(sources: &dyn ChecklistSources) -> Option<String> {
    let cpu = sources.processor().ok()?;
    if cpu.logical_processors < ValorantChecklist::MULTITHREADED_THREADS {
        return None;
    }
    let modules = sources.memory().ok()?;
    if modules.is_empty() {
        return None;
    }
    let adapters = sources.graphics_adapters().ok()?;
    if adapters.is_empty() {
        return None;
    }
    let ram: u64 = modules
        .iter()
        .fold(0u64, |sum, m| sum.saturating_add(m.bytes));
    let video = adapters.iter().map(|a| a.dedicated_bytes).min()?;
    if ram < ValorantChecklist::MULTITHREADED_RAM || video < ValorantChecklist::MULTITHREADED_VRAM {
        return None;
    }
    let video_memory = if adapters.len() == 1 {
        format!("{} of dedicated video memory", format_size(video))
    } else {
        format!(
            "at least {} of dedicated video memory on every graphics adapter",
            format_size(video)
        )
    };
    Some(format!(
        "This PC meets Riot's minimum for it: {} logical processors, {} of RAM and {video_memory}.",
        cpu.logical_processors,
        format_size(ram)
    ))
}

fn format_size(bytes: u64) -> String {
    if bytes >= ValorantChecklist::GIB {
        let gb = bytes as f64 / ValorantChecklist::GIB as f64;
        let s = format!("{gb:.1}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed} GB")
    } else {
        format!("{} MB", bytes / ValorantChecklist::MIB)
    }
}

fn driver_vsync(
    recorded: &[SettingCheck],
    driver: &LazyNvidiaSnapshot,
) -> Option<GameChecklistFinding> {
    let vsync_passive = NvidiaSettings::VSYNCMODE.parse("PASSIVE")?;
    let vsync_force_off = NvidiaSettings::VSYNCMODE.parse("FORCEOFF")?;
    let vsync = nvidia_effective_dword(driver, NvidiaSettings::VSYNCMODE.id)?;
    if vsync == vsync_force_off {
        return Some(GameChecklistFinding::ok("Off (driver override)", None));
    }
    if vsync != vsync_passive {
        return None;
    }
    let game = find_recorded(recorded, "VSync")?;
    if game.status == CheckStatus::Good {
        Some(GameChecklistFinding::ok(
            "Use 3D app setting, and VALORANT's V-Sync is off",
            None,
        ))
    } else {
        Some(GameChecklistFinding::action(
            "Use 3D app setting, but VALORANT's V-Sync is on",
            Some(
                "Turn off V-Sync in VALORANT if you prefer less latency to tear prevention."
                    .to_owned(),
            ),
        ))
    }
}

fn low_latency(
    recorded: &[SettingCheck],
    driver: &LazyNvidiaSnapshot,
) -> Option<GameChecklistFinding> {
    let reflex = find_recorded(recorded, "NVIDIA Reflex")?;
    if matches!(reflex.current.as_str(), "On" | "On + Boost") {
        return Some(GameChecklistFinding::ok(
            format!("Reflex {} in VALORANT", reflex.current),
            Some(
                "When active in the game, Reflex takes priority over driver Low Latency Mode."
                    .to_owned(),
            ),
        ));
    }
    match nvidia_effective_dword(driver, NvidiaSettings::PRERENDERLIMIT.id) {
        Some(0) => Some(GameChecklistFinding::action(
            "Reflex Off, app-controlled driver queue",
            Some("Turn on Reflex in VALORANT.".to_owned()),
        )),
        Some(1) => Some(GameChecklistFinding::ok(
            "Reflex Off, driver queue limit: 1 frame",
            None,
        )),
        _ => None,
    }
}

/// Pure effective DWORD lookup matching `NvidiaAudit.EffectiveValue(snapshot, GameExe, setting)`:
/// established program profile -> selected global profile -> base profile (when under a preset).
/// Returns `None` for `Candidate`, `Ambiguous`, or when no profile in the chain stores the setting.
pub fn effective_nvidia_dword(
    snapshot: &NvidiaSnapshot,
    program: &str,
    setting_id: u32,
) -> Option<u32> {
    let lookup = snapshot
        .lookups
        .iter()
        .find(|l| l.program().eq_ignore_ascii_case(program))?;
    let own: Option<&NvidiaSnapshotProfile> = match lookup {
        NvidiaLookup::Established { profile, .. } => Some(profile),
        NvidiaLookup::Unlisted { .. } => None,
        NvidiaLookup::Candidate { .. } | NvidiaLookup::Ambiguous { .. } => return None,
    };

    let mut chain: Vec<&NvidiaSnapshotProfile> = Vec::with_capacity(3);
    if let Some(p) = own
        && p.name != snapshot.global.name
        && p.name != snapshot.base.name
    {
        chain.push(p);
    }
    chain.push(&snapshot.global);
    if snapshot.global.name != snapshot.base.name {
        chain.push(&snapshot.base);
    }

    for profile in chain {
        if let Some(stored) = profile.settings.iter().find(|s| s.id == setting_id) {
            return match stored.value {
                NvidiaTypedValue::Dword(v) => Some(v),
                _ => None,
            };
        }
    }
    None
}

fn nvidia_effective_dword(driver: &LazyNvidiaSnapshot, setting_id: u32) -> Option<u32> {
    let snapshot = driver.get()?;
    effective_nvidia_dword(snapshot, GAME_EXE, setting_id)
}

// ---------------------------------------------------------------------------
// ValorantReport
// ---------------------------------------------------------------------------

pub struct ValorantReport {
    command: String,
}

impl ValorantReport {
    pub fn new(game_id: &str) -> Self {
        Self {
            command: format!("zeroframe {game_id}"),
        }
    }

    /// Closing advice lines for `zeroframe valorant` (matching `ValorantReport.Advice`).
    pub fn advice(
        checks: &[SettingCheck],
        catalog: &TweakCatalog,
        facts: &BTreeSet<String>,
        other_account: Option<&OtherAccount>,
    ) -> Vec<String> {
        let changed: Vec<&SettingCheck> = checks
            .iter()
            .filter(|c| c.status == CheckStatus::Change)
            .collect();
        let by_setup = |c: &SettingCheck, runs_as: Option<&OtherAccount>| {
            c.tweak
                .as_deref()
                .and_then(|id| catalog.find(id))
                .is_some_and(|tweak| engine_makes(&tweak, facts, runs_as))
        };

        let mut lines = Vec::new();
        if changed.iter().any(|c| by_setup(c, other_account)) {
            lines.push(
                "Zeroframe sets display mode and VSync: close VALORANT and the Riot Client, then run zeroframe setup as admin."
                    .to_owned(),
            );
        }
        let by_hand: Vec<&SettingCheck> = changed
            .iter()
            .copied()
            .filter(|c| c.tweak.is_some() && !by_setup(c, other_account))
            .collect();
        if !by_hand.is_empty() {
            if let Some(other) = other_account
                && by_hand.iter().all(|c| by_setup(c, None))
            {
                lines.push(format!(
                    "Zeroframe's setup leaves these out while it runs as {}, so change them in game:",
                    other.runs_as
                ));
            } else {
                lines.push(
                    "Zeroframe's setup doesn't set these on this PC, so change them in game:"
                        .to_owned(),
                );
            }
            for c in by_hand {
                lines.push(format!(
                    "  In VALORANT: Settings > {} > {} > {}.",
                    c.where_in_game, c.setting, c.recommended
                ));
            }
        }
        if changed.iter().any(|c| c.tweak.is_none()) {
            lines.push(
                "! settings follow your Riot account, so change them in game: Zeroframe only reads that file."
                    .to_owned(),
            );
        }
        if checks.iter().any(|c| c.status == CheckStatus::Unknown) {
            lines.push(
                "? settings aren't in the file, so the game uses its default; check them in game."
                    .to_owned(),
            );
        }
        lines
    }

    fn no_account(
        &self,
        wanted: &str,
        accounts: &[ValorantAccount],
        other_account: Option<&OtherAccount>,
    ) -> String {
        let names = accounts
            .iter()
            .map(ValorantAccount::short_name)
            .collect::<Vec<_>>()
            .join(", ");
        match other_account {
            Some(other) => format!(
                "No account \"{wanted}\" in the VALORANT settings of {}. Accounts there: {names}. {}",
                other.profile(),
                other.as_signed_in(&self.command)
            ),
            None => format!("No account \"{wanted}\". Accounts: {names}."),
        }
    }
}

impl GameReport for ValorantReport {
    fn lines(
        &self,
        root: &str,
        account: Option<&str>,
        facts: &BTreeSet<String>,
        catalog: &TweakCatalog,
        other_account: Option<&OtherAccount>,
        cpu_threads: usize,
    ) -> Result<Vec<String>, UnknownAccountError> {
        let accounts = ValorantSettings::accounts(root).unwrap_or_default();
        if accounts.is_empty() {
            return Ok(vec![self.no_settings(other_account, &self.command)]);
        }
        let shown = match account {
            None => &accounts[0],
            Some(prefix) => accounts
                .iter()
                .find(|a| {
                    a.id.len() >= prefix.len() && a.id[..prefix.len()].eq_ignore_ascii_case(prefix)
                })
                .ok_or_else(|| {
                    UnknownAccountError(self.no_account(prefix, &accounts, other_account))
                })?,
        };
        let checks = ValorantSettings::check(shown, facts, cpu_threads).unwrap_or_default();

        let mut lines = Vec::new();
        if let Some(other) = other_account {
            lines.push(other.game_settings_heading("VALORANT"));
        }
        let offset_nanos = (SystemClock.offset_minutes_local() as i128) * 60 * 1_000_000_000;
        let local = UtcTime::from_unix_nanos(shown.last_played.unix_nanos() + offset_nanos);
        let (y, mo, d, h, mi, _, _) = local.to_ymdhms_nanos();
        lines.push(format!(
            "VALORANT settings, account {} (last saved {y:04}-{mo:02}-{d:02} {h:02}:{mi:02})",
            shown.short_name()
        ));
        let others: Vec<String> = accounts
            .iter()
            .filter(|a| *a != shown)
            .map(ValorantAccount::short_name)
            .collect();
        if !others.is_empty() {
            lines.push(format!(
                "Other accounts: {}. Settings are per account; see one with --account <id>.",
                others.join(", ")
            ));
        }
        lines.push(String::new());

        for c in &checks {
            let mark = match c.status {
                CheckStatus::Good => "ok",
                CheckStatus::Change => "!",
                CheckStatus::Info => "i",
                CheckStatus::Unknown => "?",
            };
            let advice = match c.status {
                CheckStatus::Change | CheckStatus::Unknown => {
                    format!("; set {} in {}", c.recommended, c.where_in_game)
                }
                CheckStatus::Info if !c.recommended.is_empty() => {
                    format!(" (best: {})", c.recommended)
                }
                _ => String::new(),
            };
            lines.push(format!("  {mark:<3}{:<25}{}{advice}", c.setting, c.current));
            if let Some(note) = &c.note {
                lines.push(format!("     {note}"));
            }
        }

        lines.push(String::new());
        lines.extend(Self::advice(&checks, catalog, facts, other_account));
        Ok(lines)
    }

    fn no_settings(&self, other_account: Option<&OtherAccount>, command: &str) -> String {
        match other_account {
            Some(other) => format!(
                "No VALORANT settings in the profile of {}. {}",
                other.profile(),
                other.as_signed_in(command)
            ),
            None => "No VALORANT settings found. Start VALORANT and sign in once.".to_owned(),
        }
    }

    fn after_capture(&self, diff: &str) -> String {
        format!("Now change settings in VALORANT (it saves them right away) and run: {diff}")
    }

    fn capture(&self, root: &str) -> PlatformResult<GameCapture> {
        GameCapture::of_ini_files(root, &["CrashReportClient"])
    }
}

/// Equivalent of `TweakEngine.Makes(tweak, facts, otherAccount)`.
fn engine_makes(
    tweak: &Tweak,
    facts: &BTreeSet<String>,
    other_account: Option<&OtherAccount>,
) -> bool {
    Facts::holds(&tweak.applies_when, facts)
        && !(other_account.is_some() && OtherAccount::leaves_out_tweak(tweak))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valorant_module_has_expected_metadata_and_17_checklist_ids() {
        let module = ValorantModule::instance();
        assert_eq!(module.id(), "valorant");
        assert_eq!(module.name(), "VALORANT");
        assert_eq!(module.detection().unwrap().fact(), "app.valorant");
        assert_eq!(
            module.processes(),
            &[
                "VALORANT-Win64-Shipping",
                "VALORANT",
                "Riot Client",
                "RiotClientServices",
            ]
        );
        let session = module.session().unwrap();
        assert_eq!(session.exe, "VALORANT-Win64-Shipping.exe");
        assert_eq!(
            session.never_open,
            vec![
                "RiotClientServices.exe",
                "VALORANT.exe",
                "vgc.exe",
                "vgtray.exe",
            ]
        );
        assert_eq!(session.default_actions, vec!["tailscale", "parsec-service"]);

        let settings = module.settings().unwrap();
        assert_eq!(settings.fact(), "game.valorant.settings");
        assert_eq!(settings.root(), ValorantSettings::CONFIG_ROOT);
        let ids = settings.checklist().ids();
        assert_eq!(ids.len(), 17);
        assert!(ids.contains(&"valorant.display-mode".to_owned()));
        assert!(ids.contains(&"valorant.multithreaded-rendering".to_owned()));
        assert!(ids.contains(&"nvidia.vsync".to_owned()));
        assert!(ids.contains(&"nvidia.low-latency".to_owned()));
    }

    #[test]
    fn parse_account_folder_accepts_uuid_region_only() {
        assert_eq!(
            parse_account_folder("12345678-abcd-ef01-2345-6789abcdef01-na"),
            Some(("12345678-abcd-ef01-2345-6789abcdef01", "na"))
        );
        assert_eq!(parse_account_folder("WindowsClient"), None);
        assert_eq!(parse_account_folder("CrashReportClient"), None);
        assert_eq!(
            parse_account_folder("12345678-abcd-ef01-2345-6789abcdef01-"),
            None
        );
    }
}
