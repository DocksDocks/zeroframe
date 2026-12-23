//! Game session catalog and operation resource key extraction.
//! Faithful Rust port of `Zeroframe.Core/Sessions/SessionCatalog.cs` and
//! `Zeroframe.Core/Sessions/SessionResources.cs`.

use crate::catalog::{Guardrails, SelectionResolver, TweakCatalog};
use crate::engine::handlers::UpdatePauseHandler;
use crate::games::{GameModule, GameModules};
use crate::model::{
    Evidence, Operation, RegHive, RegKind, Tier, Tweak, TweakScope, VanguardStatus,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// Who makes an action's change: Zeroframe's service (machine changes) or the tray (displays).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionActionRunner {
    Service,
    Tray,
}

/// One game supported by game sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameDefinition {
    /// The game's part of its session tweaks' ids: its module's id, e.g. `"valorant"`.
    pub key: String,
    /// The process image name whose start opens a session. Never a launcher or anti-cheat process.
    pub exe: String,
    pub display_name: String,
    /// The game's launcher and anti-cheat processes: no game starts on one.
    pub never_open: Vec<String>,
    /// The actions on for this game until the user says otherwise.
    pub default_actions: Vec<String>,
}

/// One action a game session can apply while a game runs and undo when it closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionActionDefinition {
    pub id: String,
    pub title: String,
    pub description: String,
    pub runs: SessionActionRunner,
    /// Actions apply in this order and are undone in reverse.
    pub order: i32,
    /// What the service changes; empty for an action the tray makes.
    pub ops: Vec<Operation>,
}

/// The games that open a game session and the actions one can take.
#[derive(Debug, Clone)]
pub struct SessionCatalog {
    games: Vec<GameDefinition>,
    actions: Vec<SessionActionDefinition>,
}

impl SessionCatalog {
    pub const TAILSCALE: &'static str = "tailscale";
    pub const PARSEC_SERVICE: &'static str = "parsec-service";
    pub const PARSEC_DISPLAY: &'static str = "parsec-display";
    pub const MONITOR: &'static str = "monitor";
    pub const UPDATE_PAUSE: &'static str = "update-pause";

    /// How much of a process name start/stop traces are matched on before snapshot confirmation.
    pub const MATCH_LENGTH: usize = 15;

    const PAUSE_TEST_KEY: &'static str = "test";

    /// The tweak id of the Windows Update pause test's change (`"session.test.update-pause"`).
    pub const PAUSE_TEST_TWEAK_ID: &'static str = "session.test.update-pause";

    pub fn new(games: Vec<GameDefinition>, mut actions: Vec<SessionActionDefinition>) -> Self {
        actions.sort_by_key(|a| a.order);
        Self { games, actions }
    }

    fn all_actions() -> Vec<SessionActionDefinition> {
        vec![
            SessionActionDefinition {
                id: Self::TAILSCALE.to_string(),
                title: "Tailscale off".to_string(),
                description: "Stops the Tailscale VPN service while you play.".to_string(),
                runs: SessionActionRunner::Service,
                order: 2,
                ops: vec![Operation::ServiceStop {
                    name: "Tailscale".to_string(),
                }],
            },
            SessionActionDefinition {
                id: Self::PARSEC_SERVICE.to_string(),
                title: "Parsec off".to_string(),
                description: "Stops the Parsec service while you play.".to_string(),
                runs: SessionActionRunner::Service,
                order: 3,
                ops: vec![Operation::ServiceStop {
                    name: "Parsec".to_string(),
                }],
            },
            SessionActionDefinition {
                id: Self::PARSEC_DISPLAY.to_string(),
                title: "Parsec's virtual display off".to_string(),
                description: "Turns off Parsec's virtual display adapter while you play, until the next restart at most.".to_string(),
                runs: SessionActionRunner::Service,
                order: 4,
                ops: vec![Operation::PnpDevice {
                    hardware_id: r"Root\Parsec\VDA".to_string(),
                    class_guid: Guardrails::DISPLAY_CLASS,
                }],
            },
            SessionActionDefinition {
                id: Self::MONITOR.to_string(),
                title: "Second monitor off".to_string(),
                description: "Turns off your second monitor while you play, and on again when the game closes.".to_string(),
                runs: SessionActionRunner::Tray,
                order: 5,
                ops: vec![],
            },
            SessionActionDefinition {
                id: Self::UPDATE_PAUSE.to_string(),
                title: "Windows Update paused".to_string(),
                description: "Pauses Windows Update while you play, with the Group Policy pause dates.".to_string(),
                runs: SessionActionRunner::Service,
                order: 6,
                ops: vec![Operation::UpdatePause {
                    quality: true,
                    feature: true,
                }],
            },
        ]
    }

    fn reserved_keys() -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        set.insert(Self::PAUSE_TEST_KEY.to_string());
        set
    }

    /// Why the sessions of `modules` can't take their ids as keys.
    pub fn module_refusals(modules: &[Arc<dyn GameModule>]) -> Vec<String> {
        let session_modules: Vec<Arc<dyn GameModule>> = modules
            .iter()
            .filter(|m| m.session().is_some())
            .cloned()
            .collect();
        GameModules::refusals(&session_modules, &Self::reserved_keys())
    }

    /// Builds a [`SessionCatalog`] from `modules` (in registry order) and every built-in action.
    pub fn for_modules(modules: &[Arc<dyn GameModule>]) -> Result<Self, String> {
        let refusals = Self::module_refusals(modules);
        if !refusals.is_empty() {
            return Err(format!(
                "Game sessions are invalid:\n{}",
                refusals.join("\n")
            ));
        }
        let games: Vec<GameDefinition> = modules
            .iter()
            .filter_map(|m| {
                let session = m.session()?;
                Some(GameDefinition {
                    key: m.id().to_string(),
                    exe: session.exe.clone(),
                    display_name: m.name().to_string(),
                    never_open: session.never_open.clone(),
                    default_actions: session.default_actions.clone(),
                })
            })
            .collect();
        Ok(Self::new(games, Self::all_actions()))
    }

    /// Cached default catalog built from `GameModules::all()` (`valorant`, `r6`, `lol`).
    pub fn default_catalog() -> &'static Self {
        static DEFAULT: OnceLock<SessionCatalog> = OnceLock::new();
        DEFAULT.get_or_init(|| {
            Self::for_modules(GameModules::all())
                .expect("embedded GameModules session catalog is valid")
        })
    }

    pub fn games(&self) -> &[GameDefinition] {
        &self.games
    }

    /// The actions in the order they apply.
    pub fn actions(&self) -> &[SessionActionDefinition] {
        &self.actions
    }

    /// The game whose key or exe this is, ignoring case; `None` when it isn't one.
    pub fn game(&self, key_or_exe: &str) -> Option<&GameDefinition> {
        self.games.iter().find(|g| {
            g.key.eq_ignore_ascii_case(key_or_exe) || g.exe.eq_ignore_ascii_case(key_or_exe)
        })
    }

    pub fn action(&self, id: &str) -> Option<&SessionActionDefinition> {
        self.actions.iter().find(|a| a.id == id)
    }

    /// The tweak id of an action for a game: `session.<game>.<action>`.
    pub fn tweak_id(game: &GameDefinition, action: &SessionActionDefinition) -> String {
        format!("{}{}.{}", TweakCatalog::SESSION_PREFIX, game.key, action.id)
    }

    /// The session tweaks of `action_ids` for `game`, in apply order:
    /// one per service action (tray actions have none).
    pub fn tweaks(
        &self,
        game: &GameDefinition,
        action_ids: &[String],
    ) -> Result<Vec<Tweak>, String> {
        let ids: HashSet<&str> = action_ids.iter().map(String::as_str).collect();
        for &id in &ids {
            if self.action(id).is_none() {
                return Err(format!("\"{id}\" isn't a game session action."));
            }
        }
        Ok(self
            .actions
            .iter()
            .filter(|a| ids.contains(a.id.as_str()) && a.runs == SessionActionRunner::Service)
            .map(|a| session_tweak(Self::tweak_id(game, a), a))
            .collect())
    }

    /// What the Windows Update pause test applies: exactly the operation a session's pause makes.
    pub fn pause_test_tweak(&self) -> Result<Tweak, String> {
        let action = self
            .action(Self::UPDATE_PAUSE)
            .ok_or_else(|| "The session catalog has no Windows Update pause.".to_string())?;
        Ok(session_tweak(Self::PAUSE_TEST_TWEAK_ID.to_string(), action))
    }

    /// The session tweak an id names (`session.<game>.<action>`, or the pause test's); `None` otherwise.
    pub fn tweak_for(&self, tweak_id: &str) -> Option<Tweak> {
        if tweak_id == Self::PAUSE_TEST_TWEAK_ID {
            return self.pause_test_tweak().ok();
        }
        let rest = tweak_id.strip_prefix(TweakCatalog::SESSION_PREFIX)?;
        let mut parts = rest.split('.');
        let key = parts.next()?;
        let action_id = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let game = self.game(key)?;
        let action = self.action(action_id)?;
        if action.runs != SessionActionRunner::Service {
            return None;
        }
        Some(session_tweak(Self::tweak_id(game, action), action))
    }

    /// The action a session tweak id names (`session.<game>.<action>`); `None` for another id.
    pub fn action_of(&self, tweak_id: &str) -> Option<&SessionActionDefinition> {
        if !tweak_id.starts_with(TweakCatalog::SESSION_PREFIX) {
            return None;
        }
        let dot = tweak_id.rfind('.')?;
        if dot == 0 {
            return None;
        }
        self.action(&tweak_id[dot + 1..])
    }

    /// What process traces match `exe` on: its first [`Self::MATCH_LENGTH`] chars, or all of it when shorter.
    pub fn match_prefix(exe: &str) -> &str {
        if exe.len() <= Self::MATCH_LENGTH {
            return exe;
        }
        match exe.char_indices().nth(Self::MATCH_LENGTH) {
            Some((byte_idx, _)) => &exe[..byte_idx],
            None => exe,
        }
    }

    /// Checks every rule a session game and action must satisfy. Returns one message per problem.
    pub fn validate(&self) -> Vec<String> {
        let keys: Vec<&str> = self.games.iter().map(|g| g.key.as_str()).collect();
        let mut errors = GameModules::refusals_ids(&keys, &Self::reserved_keys());

        let mut exe_counts: HashMap<String, (usize, &str)> = HashMap::new();
        for g in &self.games {
            let entry = exe_counts
                .entry(g.exe.to_ascii_lowercase())
                .or_insert((0, &g.exe));
            entry.0 += 1;
        }
        let mut reported_exes = HashSet::new();
        for g in &self.games {
            let lower = g.exe.to_ascii_lowercase();
            if exe_counts[&lower].0 > 1 && reported_exes.insert(lower) {
                errors.push(format!("{}: two games start on it", g.exe));
            }
        }

        let never_open: HashSet<String> = self
            .games
            .iter()
            .flat_map(|g| g.never_open.iter().map(|p| p.to_ascii_lowercase()))
            .collect();

        for g in &self.games {
            if !ends_with_ignore_ascii_case(&g.exe, ".exe") || g.exe.contains(['\\', '/']) {
                errors.push(format!(
                    "{}: a game starts on a process image name, e.g. game.exe",
                    g.key
                ));
            }
            if never_open.contains(&g.exe.to_ascii_lowercase()) {
                errors.push(format!(
                    "{}: {} is a launcher or anti-cheat process, never a game",
                    g.key, g.exe
                ));
            }
            for id in &g.default_actions {
                if self.action(id).is_none() {
                    errors.push(format!(
                        "{}: \"{id}\" isn't a session action to turn on by default",
                        g.key
                    ));
                }
            }
        }

        let mut action_counts: HashMap<&str, usize> = HashMap::new();
        let mut order_counts: HashMap<i32, usize> = HashMap::new();
        for a in &self.actions {
            *action_counts.entry(a.id.as_str()).or_insert(0) += 1;
            *order_counts.entry(a.order).or_insert(0) += 1;
        }
        let mut reported_actions = HashSet::new();
        let mut reported_orders = HashSet::new();
        for a in &self.actions {
            if action_counts[a.id.as_str()] > 1 && reported_actions.insert(a.id.as_str()) {
                errors.push(format!("{}: duplicate action", a.id));
            }
            if order_counts[&a.order] > 1 && reported_orders.insert(a.order) {
                errors.push(format!("order {}: two actions share it", a.order));
            }
        }

        for a in &self.actions {
            if !GameModules::is_id(&a.id) {
                errors.push(format!(
                    "{}: an action's id is lowercase words with dashes",
                    a.id
                ));
            }
            if a.runs == SessionActionRunner::Tray && !a.ops.is_empty() {
                errors.push(format!(
                    "{}: the tray's changes aren't operations of the service",
                    a.id
                ));
            }
            if a.runs == SessionActionRunner::Service && a.ops.is_empty() {
                errors.push(format!("{}: the service's action needs an operation", a.id));
            }
            for (index, op) in a.ops.iter().enumerate() {
                if !TweakCatalog::is_session_only(op) {
                    errors.push(format!(
                        "{}: operation {index}: a game session makes only its own changes",
                        a.id
                    ));
                }
                if let Some(reason) = Guardrails::check(op) {
                    errors.push(format!("{}: operation {index}: {reason}", a.id));
                }
            }
        }
        errors
    }
}

impl Default for SessionCatalog {
    fn default() -> Self {
        Self::default_catalog().clone()
    }
}

fn session_tweak(id: String, a: &SessionActionDefinition) -> Tweak {
    Tweak {
        id,
        category: "session".to_string(),
        title: a.title.clone(),
        description: a.description.clone(),
        evidence: Evidence::Situational,
        tier: Tier::Safe,
        vanguard: VanguardStatus::Safe,
        scope: TweakScope::Session,
        requires_reboot: false,
        profiles: vec![],
        applies_when: vec![],
        depends_on: vec![],
        ask_in_setup: false,
        loses: None,
        suggest_remove: false,
        evidence_note: a.description.clone(),
        undo_note: "Undone when the game closes; a change you made meanwhile stays.".to_string(),
        sources: vec![],
        operations: a.ops.clone(),
    }
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    let sb = s.as_bytes();
    let fb = suffix.as_bytes();
    sb.len() >= fb.len() && sb[sb.len() - fb.len()..].eq_ignore_ascii_case(fb)
}

/// Resource keys claimed by game session actions while active (`SessionResources` in C#).
pub struct SessionResources;

impl SessionResources {
    /// The keys `op` changes. Two operations that change one thing share a key.
    pub fn keys_of_op(op: &Operation) -> BTreeSet<String> {
        Self::of_op(op).into_iter().collect()
    }

    /// The keys of every operation in `ops`.
    pub fn keys<'a>(ops: impl IntoIterator<Item = &'a Operation>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for op in ops {
            out.extend(Self::of_op(op));
        }
        out
    }

    fn of_op(op: &Operation) -> Vec<String> {
        match op {
            Operation::RegistryFlags {
                hive, path, name, ..
            } => vec![Self::registry_value(*hive, path, name)],
            Operation::UpdatePause { quality, feature } => {
                UpdatePauseHandler::values(*quality, *feature)
                    .into_iter()
                    .map(|name| {
                        Self::registry_value(RegHive::Hklm, UpdatePauseHandler::POLICY_KEY, name)
                    })
                    .collect()
            }
            _ => SelectionResolver::targets(op),
        }
    }

    /// A registry value's resource key, matching what a `Registry` operation on it produces.
    pub(crate) fn registry_value(hive: RegHive, path: &str, name: &str) -> String {
        let targets = SelectionResolver::targets(&Operation::Registry {
            hive,
            path: path.to_string(),
            name: name.to_string(),
            reg_type: RegKind::Dword,
            value: None,
            delete: true,
        });
        targets
            .into_iter()
            .next()
            .expect("Registry operation always yields one target key")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_has_games_actions_and_validates() {
        let catalog = SessionCatalog::default();
        assert!(catalog.validate().is_empty());
        let game_keys: Vec<&str> = catalog.games().iter().map(|g| g.key.as_str()).collect();
        assert_eq!(game_keys, vec!["valorant", "r6", "lol"]);
        let action_ids: Vec<&str> = catalog.actions().iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            action_ids,
            vec![
                "tailscale",
                "parsec-service",
                "parsec-display",
                "monitor",
                "update-pause"
            ]
        );
        assert!(catalog.tweak_for("session.valorant.tailscale").is_some());
        assert!(
            catalog
                .tweak_for(SessionCatalog::PAUSE_TEST_TWEAK_ID)
                .is_some()
        );
        assert!(catalog.tweak_for("session.valorant.monitor").is_none());
    }
}
