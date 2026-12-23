//! Game session settings, Windows Update pause test outcome, and action availability planning.
//! Faithful Rust port of `Zeroframe.Core/Sessions/SessionSettings.cs`.

use crate::model::UtcTime;
use crate::sessions::catalog::{GameDefinition, SessionActionDefinition, SessionCatalog};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The monitor the `monitor` action turns off, as the tray finds it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorChoice {
    /// The monitor's EDID id, e.g. `"DELA103"`.
    #[serde(rename = "match")]
    pub match_id: String,
    pub name: String,
}

/// One game's switches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSessionSettings {
    /// The user's choice per action id; an action missing here has its default.
    #[serde(default)]
    pub actions: BTreeMap<String, bool>,
}

fn default_version() -> i32 {
    SessionSettings::CURRENT_VERSION
}

/// What game sessions do, saved under `SettingsStore::SESSIONS_KEY` by the elevated App or CLI only.
/// Games are keyed by their exe; anything missing has its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSettings {
    #[serde(default = "default_version")]
    pub version: i32,
    #[serde(default)]
    pub games: BTreeMap<String, GameSessionSettings>,
    /// The second monitor, once the user picked it; the monitor action can't be on without one.
    #[serde(default)]
    pub monitor: Option<MonitorChoice>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            games: BTreeMap::new(),
            monitor: None,
        }
    }
}

impl SessionSettings {
    pub const CURRENT_VERSION: i32 = 1;

    /// The user's choice for an action of a game, or `None` when they made none.
    pub fn choice(&self, game: &GameDefinition, action_id: &str) -> Option<bool> {
        self.for_game(game)
            .and_then(|chosen| chosen.actions.get(action_id).copied())
    }

    fn for_game(&self, game: &GameDefinition) -> Option<&GameSessionSettings> {
        self.games
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&game.exe))
            .map(|(_, v)| v)
    }

    /// Returns a copy of these settings with an action of a game switched on or off.
    /// Switching off always works; an unavailable action cannot be switched on.
    pub fn with_action(
        &self,
        catalog: &SessionCatalog,
        game: &GameDefinition,
        action_id: &str,
        on: bool,
        context: &SessionContext,
    ) -> Result<Self, String> {
        let action = catalog
            .action(action_id)
            .ok_or_else(|| format!("\"{action_id}\" isn't a game session action."))?;
        if on && let Some(reason) = SessionPlan::unavailable(action, self, context) {
            return Err(reason.to_string());
        }

        let mut games: BTreeMap<String, GameSessionSettings> = self
            .games
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case(&game.exe))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let mut actions = self
            .for_game(game)
            .map(|g| g.actions.clone())
            .unwrap_or_default();
        actions.insert(action_id.to_string(), on);
        games.insert(game.exe.clone(), GameSessionSettings { actions });

        Ok(Self {
            version: self.version,
            games,
            monitor: self.monitor.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdatePauseTestResult {
    Pass,
    Fail,
    Inconclusive,
    Stuck,
}

/// Windows' `PausedQualityStatus` or `PausedFeatureStatus` (0 not paused, 1 paused, 2 expired)
/// at each step of the test; `None` when unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseStatusReadings {
    #[serde(default)]
    pub before: Option<i32>,
    #[serde(default)]
    pub during: Option<i32>,
    #[serde(default)]
    pub after: Option<i32>,
}

/// The outcome of the Windows Update pause test on this PC, saved under `UPDATE_PAUSE_TEST_KEY`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePauseTest {
    pub at: UtcTime,
    pub current_build: i32,
    pub ubr: i32,
    pub edition: String,
    pub result: UpdatePauseTestResult,
    pub quality: PauseStatusReadings,
    pub feature: PauseStatusReadings,
    pub waited_seconds: i32,
    pub value_type: String,
}

impl UpdatePauseTest {
    pub const fn passed_on(&self, current_build: i32) -> bool {
        matches!(self.result, UpdatePauseTestResult::Pass) && self.current_build == current_build
    }
}

/// What decides whether an action is available, read when a session starts and when toggling a switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionContext {
    pub test: Option<UpdatePauseTest>,
    pub current_build: i32,
}

/// Resolved state of one session action for a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionState {
    pub id: String,
    pub enabled: bool,
    pub available: bool,
    pub note: Option<String>,
}

impl ActionState {
    /// True when a session will actually take this action.
    pub const fn effective(&self) -> bool {
        self.enabled && self.available
    }
}

/// What a game's session does on this PC now.
pub struct SessionPlan;

impl SessionPlan {
    pub const NO_MONITOR: &'static str = "No second monitor";
    pub const TRY_FIRST: &'static str = "Try it in one session first";
    pub const TEST_FIRST: &'static str = "Test it on this PC first";
    pub const TEST_FAILED: &'static str = "Windows didn't pause updates in the test on this PC";
    pub const TEST_INCONCLUSIVE: &'static str =
        "The test on this PC was inconclusive: test it again";
    pub const TEST_STUCK: &'static str =
        "Updates stayed paused after the test: resume them in Settings, then test again";
    pub const TEST_AGAIN: &'static str = "Windows was updated since the test: test it again";

    /// Every action of the catalog for `game`, in apply order.
    pub fn resolve(
        catalog: &SessionCatalog,
        game: &GameDefinition,
        settings: Option<&SessionSettings>,
        context: &SessionContext,
    ) -> Vec<ActionState> {
        let default_settings = SessionSettings::default();
        let settings = settings.unwrap_or(&default_settings);
        catalog
            .actions()
            .iter()
            .map(|a| {
                let enabled = settings
                    .choice(game, &a.id)
                    .unwrap_or_else(|| game.default_actions.iter().any(|d| d == &a.id));
                let unavailable = Self::unavailable(a, settings, context);
                let note = unavailable.or(if a.id == SessionCatalog::PARSEC_DISPLAY {
                    Some(Self::TRY_FIRST)
                } else {
                    None
                });
                ActionState {
                    id: a.id.clone(),
                    enabled,
                    available: unavailable.is_none(),
                    note: note.map(str::to_string),
                }
            })
            .collect()
    }

    /// The ids of the actions a session of `game` takes; empty means the game starts no session.
    pub fn effective(
        catalog: &SessionCatalog,
        game: &GameDefinition,
        settings: Option<&SessionSettings>,
        context: &SessionContext,
    ) -> Vec<String> {
        Self::resolve(catalog, game, settings, context)
            .into_iter()
            .filter(ActionState::effective)
            .map(|a| a.id)
            .collect()
    }

    /// Why the action can't run on this PC now; `None` when it can.
    pub(crate) fn unavailable(
        action: &SessionActionDefinition,
        settings: &SessionSettings,
        context: &SessionContext,
    ) -> Option<&'static str> {
        match action.id.as_str() {
            SessionCatalog::MONITOR if settings.monitor.is_none() => Some(Self::NO_MONITOR),
            SessionCatalog::UPDATE_PAUSE => match &context.test {
                None => Some(Self::TEST_FIRST),
                Some(t) if t.result == UpdatePauseTestResult::Fail => Some(Self::TEST_FAILED),
                Some(t) if t.result == UpdatePauseTestResult::Inconclusive => {
                    Some(Self::TEST_INCONCLUSIVE)
                }
                Some(t) if t.result == UpdatePauseTestResult::Stuck => Some(Self::TEST_STUCK),
                Some(t) if !t.passed_on(context.current_build) => Some(Self::TEST_AGAIN),
                Some(_) => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_with_action_enforces_availability() {
        let catalog = SessionCatalog::default();
        let val = catalog.game("valorant").unwrap();
        let ctx = SessionContext {
            test: None,
            current_build: 26100,
        };
        let settings = SessionSettings::default();
        assert_eq!(settings.version, SessionSettings::CURRENT_VERSION);

        // Cannot enable update-pause before passing test.
        let err = settings
            .with_action(&catalog, val, SessionCatalog::UPDATE_PAUSE, true, &ctx)
            .unwrap_err();
        assert_eq!(err, SessionPlan::TEST_FIRST);

        // Switching off always succeeds.
        let updated = settings
            .with_action(&catalog, val, SessionCatalog::UPDATE_PAUSE, false, &ctx)
            .unwrap();
        assert_eq!(
            updated.choice(val, SessionCatalog::UPDATE_PAUSE),
            Some(false)
        );
    }
}
