//! Game module trait, game settings/detection/session descriptors, checklist bridge types,
//! and game registry (`valorant`, `r6`, `lol`).
//! Faithful Rust port of `Zeroframe.Core/Games/` and `Checklist/GameChecklist.cs`.

pub mod capture;
pub mod registry;
pub mod valorant;

pub use capture::GameCapture;
pub use registry::{GameModules, SessionOnlyGame};
pub use valorant::{
    ValorantAccount, ValorantChecklist, ValorantModule, ValorantReport, ValorantSettings,
};

use crate::catalog::TweakCatalog;
use crate::model::Source;
use crate::platform::{
    ChecklistSources, NvidiaProfiles, NvidiaSnapshot, OtherAccount, PlatformContext,
    PlatformResult, Registry,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, OnceLock};

/// Status of one game setting compared against its competitive recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckStatus {
    Good,
    Change,
    Info,
    Unknown,
}

/// A game setting read from its config files, compared against the competitive value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingCheck {
    pub setting: String,
    pub status: CheckStatus,
    pub current: String,
    pub recommended: String,
    /// The in-game menu path that holds the setting (`Where` in C#).
    #[serde(rename = "where")]
    pub where_in_game: String,
    #[serde(default)]
    pub tweak: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Evidence for the checklist: a supported value read from the file, not an inferred default.
    #[serde(default)]
    pub has_recognized_value: bool,
    /// Facts the setting needs in `appliesWhen` syntax; empty for every PC.
    #[serde(default)]
    pub applies_when: Vec<String>,
}

/// A key of a game's settings file added, changed, or removed between two captures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IniChange {
    pub file: String,
    pub entry: String,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
}

/// What opens a game session (`SessionCatalog`) and which actions start enabled for the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSession {
    pub exe: String,
    /// Launcher and anti-cheat executables that must never open a game session.
    pub never_open: Vec<String>,
    /// Session action ids enabled by default for this game until toggled by the user.
    pub default_actions: Vec<String>,
}

type GameDetector = Box<dyn Fn(&dyn Registry) -> bool + Send + Sync>;

/// How Zeroframe tells whether a game is installed, and the `app.<id>` fact that says so.
pub struct GameDetection {
    fact: String,
    detector: GameDetector,
}

impl GameDetection {
    pub fn new(
        game_id: &str,
        detector: impl Fn(&dyn Registry) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            fact: format!("app.{game_id}"),
            detector: Box::new(detector),
        }
    }

    /// `app.<id>`: held in platform facts while the game is installed.
    pub fn fact(&self) -> &str {
        &self.fact
    }

    /// Whether the game is installed, read from the registry alone.
    pub fn is_installed(&self, registry: &dyn Registry) -> bool {
        (self.detector)(registry)
    }
}

impl fmt::Debug for GameDetection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameDetection")
            .field("fact", &self.fact)
            .finish()
    }
}

/// Status of a game-contributed checklist finding (mirrors `ChecklistStatus` without depending on `checklist`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GameChecklistStatus {
    Ok,
    Action,
}

/// One checklist finding produced by a game module's checklist rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameChecklistFinding {
    pub status: GameChecklistStatus,
    pub detected: Option<String>,
    pub note: Option<String>,
    pub sources: Vec<Source>,
}

impl GameChecklistFinding {
    pub fn ok(detected: impl Into<String>, note: Option<String>) -> Self {
        Self {
            status: GameChecklistStatus::Ok,
            detected: Some(detected.into()),
            note,
            sources: Vec::new(),
        }
    }

    pub fn action(detected: impl Into<String>, note: Option<String>) -> Self {
        Self {
            status: GameChecklistStatus::Action,
            detected: Some(detected.into()),
            note,
            sources: Vec::new(),
        }
    }
}

/// A setting read from a game's config files whose value the checklist judges (Good or Change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSettingRow {
    pub check: SettingCheck,
    /// Optional local evidence sentence appended to the checklist row's note.
    pub evidence: Option<String>,
}

/// Lazy check closure for a core-section checklist row contributed by a game module.
pub type GameCheckFn = Box<dyn Fn() -> Option<GameChecklistFinding> + Send + Sync>;

/// A game's checklist rows for the account that played last.
pub struct GameChecklistRows {
    /// Short account label shown in the checklist heading (e.g. `"12345678-na"`).
    pub account: String,
    /// Rows of the game's own section, in the order the game checks its settings.
    pub settings: Vec<GameSettingRow>,
    /// Lazy checks of core-section rows contributed by this game (e.g. `nvidia.vsync`, `nvidia.low-latency`).
    pub checks: BTreeMap<String, GameCheckFn>,
}

/// Shared lazy reader for the NVIDIA DRS snapshot used during a single checklist build.
#[derive(Clone)]
pub struct LazyNvidiaSnapshot {
    nvidia: Arc<dyn NvidiaProfiles>,
    programs: Vec<String>,
    settings: Vec<u32>,
    cache: Arc<OnceLock<Option<NvidiaSnapshot>>>,
}

impl LazyNvidiaSnapshot {
    /// Creates a lazy snapshot reader using the exact game executables and key NVIDIA setting IDs
    /// matching `NvidiaAudit.Read(nvidia, customized: false)`.
    pub fn new(nvidia: Arc<dyn NvidiaProfiles>) -> Self {
        let programs: Vec<String> = GameModules::all()
            .iter()
            .filter_map(|m| m.session().map(|s| s.exe.clone()))
            .collect();
        Self::with_query(nvidia, programs, DEFAULT_NVIDIA_KEY_SETTINGS.to_vec())
    }

    pub fn with_query(
        nvidia: Arc<dyn NvidiaProfiles>,
        programs: Vec<String>,
        settings: Vec<u32>,
    ) -> Self {
        Self {
            nvidia,
            programs,
            settings,
            cache: Arc::new(OnceLock::new()),
        }
    }

    /// Reads the NVIDIA snapshot at most once; returns `None` when NVAPI is unavailable or errors.
    pub fn get(&self) -> Option<&NvidiaSnapshot> {
        self.cache
            .get_or_init(|| {
                if !self.nvidia.is_available() {
                    return None;
                }
                self.nvidia
                    .snapshot(&self.programs, &self.settings, false)
                    .ok()
            })
            .as_ref()
    }
}

/// The 7 NVIDIA key setting IDs read by `NvidiaAudit.Read` (`VSYNCMODE`, `PRERENDERLIMIT`,
/// `PREFERRED_PSTATE`, `FRL_FPS`, `SILK`, `PS_SHADERDISKCACHE`, `PS_SHADERDISKCACHE_MAX_SIZE`).
pub const DEFAULT_NVIDIA_KEY_SETTINGS: [u32; 7] = [
    0x00A8_79CF, // VSYNCMODE
    0x007B_A09E, // PRERENDERLIMIT
    0x1057_EB71, // PREFERRED_PSTATE
    0x1083_5002, // FRL_FPS (Max Frame Rate)
    0x0098_7251, // SILK (SILK Smoothness)
    0x0019_8FFF, // PS_SHADERDISKCACHE
    0x00AC_8497, // PS_SHADERDISKCACHE_MAX_SIZE
];

/// What a game's checklist rows read beside its settings files.
pub struct GameReadings<'a> {
    pub platform: &'a PlatformContext,
    pub sources: &'a dyn ChecklistSources,
    pub nvidia: LazyNvidiaSnapshot,
}

impl<'a> GameReadings<'a> {
    pub fn new(platform: &'a PlatformContext, sources: &'a dyn ChecklistSources) -> Self {
        Self {
            nvidia: LazyNvidiaSnapshot::new(Arc::clone(&platform.nvidia)),
            platform,
            sources,
        }
    }

    pub fn with_nvidia(
        platform: &'a PlatformContext,
        sources: &'a dyn ChecklistSources,
        nvidia: LazyNvidiaSnapshot,
    ) -> Self {
        Self {
            platform,
            sources,
            nvidia,
        }
    }
}

/// Checklist integration provided by a game module (`IGameChecklist` in C#).
pub trait GameChecklist: Send + Sync {
    /// Every row id this game can contribute (`<game>.<setting>` and core-section overrides).
    fn ids(&self) -> &[String];

    /// Reads the checklist rows for the account that played last in `root`; `None` when none can be read.
    fn read(&self, root: &str, readings: &GameReadings<'_>) -> Option<GameChecklistRows>;
}

/// Error returned when a game report asks for an account prefix that does not exist in the config folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownAccountError(pub String);

impl fmt::Display for UnknownAccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UnknownAccountError {}

/// CLI report and capture interface for a game (`IGameReport` in C#).
pub trait GameReport: Send + Sync {
    fn lines(
        &self,
        root: &str,
        account: Option<&str>,
        facts: &BTreeSet<String>,
        catalog: &TweakCatalog,
        other_account: Option<&OtherAccount>,
        cpu_threads: usize,
    ) -> Result<Vec<String>, UnknownAccountError>;

    fn no_settings(&self, other_account: Option<&OtherAccount>, command: &str) -> String;

    fn after_capture(&self, diff: &str) -> String;

    fn capture(&self, root: &str) -> PlatformResult<GameCapture>;
}

/// A game's settings files, `game.<id>.settings` fact, checklist provider, and CLI report provider.
pub struct GameSettings {
    fact: String,
    root: String,
    checklist: Arc<dyn GameChecklist>,
    report: Arc<dyn GameReport>,
}

impl GameSettings {
    pub fn new(
        game_id: &str,
        root: impl Into<String>,
        checklist: Arc<dyn GameChecklist>,
        report: Arc<dyn GameReport>,
    ) -> Self {
        Self {
            fact: format!("game.{game_id}.settings"),
            root: root.into(),
            checklist,
            report,
        }
    }

    pub fn fact(&self) -> &str {
        &self.fact
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn checklist(&self) -> &dyn GameChecklist {
        self.checklist.as_ref()
    }

    pub fn report(&self) -> &dyn GameReport {
        self.report.as_ref()
    }
}

/// A game module paired with its expanded settings folder path in the current account's profile.
#[derive(Clone)]
pub struct GameSettingsFolder {
    pub game: Arc<dyn GameModule>,
    pub root: String,
}

/// A game Zeroframe supports (`IGameModule` in C#).
pub trait GameModule: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn detection(&self) -> Option<&GameDetection>;
    fn processes(&self) -> &[String];
    fn settings(&self) -> Option<&GameSettings>;
    fn session(&self) -> Option<&GameSession>;
}

/// Formats a game setting's checklist row id: `("valorant", "NVIDIA Reflex")` -> `"valorant.nvidia-reflex"`.
pub fn setting_id(game: &str, setting: &str) -> String {
    format!("{game}.{}", slug(setting))
}

/// Converts a setting title to a lowercase ASCII slug: `"NVIDIA Reflex"` -> `"nvidia-reflex"`.
pub fn slug(setting: &str) -> String {
    let mut out = String::with_capacity(setting.len());
    let mut prev_dash = true;
    for ch in setting.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_id_and_slug_match_csharp() {
        assert_eq!(slug("NVIDIA Reflex"), "nvidia-reflex");
        assert_eq!(slug("Anti-aliasing"), "anti-aliasing");
        assert_eq!(slug("Display mode"), "display-mode");
        assert_eq!(
            setting_id("valorant", "NVIDIA Reflex"),
            "valorant.nvidia-reflex"
        );
        assert_eq!(
            setting_id("valorant", "Multithreaded rendering"),
            "valorant.multithreaded-rendering"
        );
    }
}
