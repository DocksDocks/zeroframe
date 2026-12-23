//! Game module registry (`valorant`, `r6`, `lol`), `SessionOnlyGame`, and module id validation.
//! Faithful Rust port of `Zeroframe.Core/Games/GameModules.cs` and `SessionOnlyGame.cs`.

use crate::games::valorant::ValorantModule;
use crate::games::{GameDetection, GameModule, GameSession, GameSettings, GameSettingsFolder};
use crate::platform::{Registry, expand_env_vars};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// A game that only opens a game session (no detection, no settings, default actions start off).
/// Its process is still waited on by core display and driver changes.
#[derive(Debug, Clone)]
pub struct SessionOnlyGame {
    id: String,
    name: String,
    processes: Vec<String>,
    session: GameSession,
}

impl SessionOnlyGame {
    pub fn new(id: impl Into<String>, name: impl Into<String>, exe: impl Into<String>) -> Self {
        let exe = exe.into();
        let proc_name = Path::new(&exe)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&exe)
            .to_owned();
        Self {
            id: id.into(),
            name: name.into(),
            processes: vec![proc_name],
            session: GameSession {
                exe,
                never_open: Vec::new(),
                default_actions: Vec::new(),
            },
        }
    }
}

impl GameModule for SessionOnlyGame {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn detection(&self) -> Option<&GameDetection> {
        None
    }

    fn processes(&self) -> &[String] {
        &self.processes
    }

    fn settings(&self) -> Option<&GameSettings> {
        None
    }

    fn session(&self) -> Option<&GameSession> {
        Some(&self.session)
    }
}

/// The registry of game modules supported by Zeroframe.
pub struct GameModules;

impl GameModules {
    /// VALORANT, then two session-only games (`r6`, `lol`), in registry order.
    pub fn all() -> &'static [Arc<dyn GameModule>] {
        static ALL: OnceLock<Vec<Arc<dyn GameModule>>> = OnceLock::new();
        ALL.get_or_init(|| {
            vec![
                ValorantModule::instance(),
                Arc::new(SessionOnlyGame::new(
                    "r6",
                    "Rainbow Six Siege",
                    "RainbowSix.exe",
                )),
                Arc::new(SessionOnlyGame::new(
                    "lol",
                    "League of Legends",
                    "League of Legends.exe",
                )),
            ]
        })
    }

    /// Finds a registered game module by id.
    pub fn find(id: &str) -> Option<Arc<dyn GameModule>> {
        Self::all().iter().find(|m| m.id() == id).cloned()
    }

    /// The `app.<id>` facts of the games installed on this PC, in registry order.
    pub fn installed_facts(registry: &dyn Registry) -> Vec<String> {
        Self::all()
            .iter()
            .filter_map(|m| m.detection())
            .filter(|d| d.is_installed(registry))
            .map(|d| d.fact().to_owned())
            .collect()
    }

    /// Every registered module's processes (deduplicated case-insensitively, in registry order).
    pub fn processes() -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for module in Self::all() {
            for proc_name in module.processes() {
                if seen.insert(proc_name.to_ascii_lowercase()) {
                    out.push(proc_name.clone());
                }
            }
        }
        out
    }

    /// Each registered module that reads settings, with its expanded settings folder in the current account's profile.
    pub fn settings_folders() -> Vec<GameSettingsFolder> {
        Self::all()
            .iter()
            .filter_map(|module| {
                let settings = module.settings()?;
                Some(GameSettingsFolder {
                    game: Arc::clone(module),
                    root: expand_env_vars(settings.root()),
                })
            })
            .collect()
    }

    /// Whether `id` is lowercase ASCII words of letters and digits joined by single dashes (`^[a-z0-9]+(-[a-z0-9]+)*$`).
    pub fn is_id(id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        id.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
    }

    /// Why `modules` can't share a namespace whose core names are `reserved`.
    pub fn refusals(modules: &[Arc<dyn GameModule>], reserved: &BTreeSet<String>) -> Vec<String> {
        let ids: Vec<&str> = modules.iter().map(|m| m.id()).collect();
        Self::refusals_ids(&ids, reserved)
    }

    /// Why game `ids` can't share a namespace whose core names are `reserved`.
    pub fn refusals_ids(ids: &[&str], reserved: &BTreeSet<String>) -> Vec<String> {
        let mut refusals = Vec::new();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for &id in ids {
            *counts.entry(id).or_insert(0) += 1;
            if !Self::is_id(id) {
                refusals.push(format!(
                    "{id}: a game module's id is lowercase words with dashes"
                ));
            }
            if reserved.contains(id) {
                refusals.push(format!("{id}: a core name, never a game module's id"));
            }
        }
        let mut reported = HashSet::new();
        for &id in ids {
            if counts[id] > 1 && reported.insert(id) {
                refusals.push(format!("{id}: two game modules have this id"));
            }
        }
        refusals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_valorant_r6_and_lol() {
        let all = GameModules::all();
        let ids: Vec<&str> = all.iter().map(|m| m.id()).collect();
        assert_eq!(ids, vec!["valorant", "r6", "lol"]);

        let procs = GameModules::processes();
        assert_eq!(
            procs,
            vec![
                "VALORANT-Win64-Shipping",
                "VALORANT",
                "Riot Client",
                "RiotClientServices",
                "RainbowSix",
                "League of Legends",
            ]
        );
    }

    #[test]
    fn is_id_and_refusals_enforce_namespace_rules() {
        assert!(GameModules::is_id("valorant"));
        assert!(GameModules::is_id("r6"));
        assert!(GameModules::is_id("example-game"));
        assert!(!GameModules::is_id(""));
        assert!(!GameModules::is_id("Valorant"));
        assert!(!GameModules::is_id("bad--id"));
        assert!(!GameModules::is_id("-leading"));
        assert!(!GameModules::is_id("trailing-"));
        assert!(!GameModules::is_id("has.dot"));

        let reserved: BTreeSet<String> =
            ["network", "scan"].into_iter().map(str::to_owned).collect();
        let refs =
            GameModules::refusals_ids(&["valorant", "network", "Bad", "valorant"], &reserved);
        assert_eq!(refs.len(), 3);
        assert!(refs.iter().any(|r| r.contains("core name")));
        assert!(
            refs.iter()
                .any(|r| r.contains("lowercase words with dashes"))
        );
        assert!(refs.iter().any(|r| r.contains("two game modules")));
    }
}
