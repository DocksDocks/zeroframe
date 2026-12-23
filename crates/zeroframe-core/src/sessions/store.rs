//! SQLite store for game sessions and their tracked game processes.
//! Faithful Rust port of `Zeroframe.Core/Sessions/SessionStore.cs` and
//! `Zeroframe.Core/Storage/SqliteSessionStore.cs`.

use crate::model::{Clock, SystemClock, UtcTime};
use crate::storage::change_lease::{ChangeLease, LeaseInfo, LeasePurpose};
use crate::storage::database::ZeroframeDatabase;
use crate::storage::sqlite_trait::{SqliteConnection, SqliteValue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

/// Why a game session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionEndReason {
    /// The last game closed, and the session's changes were undone.
    GameExited,
    /// Zeroframe's service was stopped and undid them first.
    ServiceStopped,
    /// The service found the session at its start with the game gone and undid it.
    Replayed,
    /// The elevated app undid what a session left on while the service wasn't running.
    UndoneByApp,
    /// Uninstalling Zeroframe undid what a session left on.
    Uninstall,
}

impl SessionEndReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GameExited => "gameExited",
            Self::ServiceStopped => "serviceStopped",
            Self::Replayed => "replayed",
            Self::UndoneByApp => "undoneByApp",
            Self::Uninstall => "uninstall",
        }
    }
}

impl fmt::Display for SessionEndReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SessionEndReason {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("gameExited") {
            Ok(Self::GameExited)
        } else if s.eq_ignore_ascii_case("serviceStopped") {
            Ok(Self::ServiceStopped)
        } else if s.eq_ignore_ascii_case("replayed") {
            Ok(Self::Replayed)
        } else if s.eq_ignore_ascii_case("undoneByApp") {
            Ok(Self::UndoneByApp)
        } else if s.eq_ignore_ascii_case("uninstall") {
            Ok(Self::Uninstall)
        } else {
            Err(format!("Unknown session end reason '{s}'"))
        }
    }
}

/// One game process of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionGame {
    pub exe: String,
    pub pid: u32,
    /// When it started, which with the pid names it (Windows reuses pids).
    pub created: UtcTime,
    pub started_at: UtcTime,
    #[serde(default)]
    pub ended_at: Option<UtcTime>,
}

/// Persisted row from `game_session` along with its `game_session_game` rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    pub id: String,
    pub started_at: UtcTime,
    /// When Windows had last started as the session began: a session from another boot is over.
    pub boot_time: UtcTime,
    /// The console's Windows session ID the game ran in.
    pub console: u32,
    /// The resource keys its actions hold.
    #[serde(default)]
    pub claims: BTreeSet<String>,
    #[serde(default)]
    pub ended_at: Option<UtcTime>,
    #[serde(default)]
    pub end_reason: Option<SessionEndReason>,
    /// Windows shut down with the session open, and its changes were left for the next start to undo.
    #[serde(default)]
    pub interrupted_by_shutdown: bool,
    /// What the tray last reported about its own changes (the monitor), for the log.
    #[serde(default)]
    pub tray: Option<serde_json::Value>,
    #[serde(default)]
    pub games: Vec<SessionGame>,
}

/// Outcome of opening a game session against the live change lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOpening {
    /// The session row exists; `false` when undo everything runs, which defers the whole session.
    pub opened: bool,
    /// Actions left for later because a running change holds one of their keys.
    pub deferred: BTreeSet<String>,
}

/// Persistence interface for game sessions (`ISessionStore` in `SessionStore.cs`).
pub trait SessionStore: Send + Sync {
    fn open(
        &self,
        row: &SessionRow,
        action_keys: &BTreeMap<String, BTreeSet<String>>,
    ) -> Result<SessionOpening, String>;

    fn claim(
        &self,
        session_id: &str,
        action_keys: &BTreeMap<String, BTreeSet<String>>,
    ) -> Result<BTreeSet<String>, String>;

    fn add_game(&self, session_id: &str, game: &SessionGame) -> Result<(), String>;

    fn end_game(
        &self,
        session_id: &str,
        pid: u32,
        created: UtcTime,
        at: UtcTime,
    ) -> Result<(), String>;

    fn close(&self, session_id: &str, reason: SessionEndReason, at: UtcTime) -> Result<(), String>;

    fn mark_interrupted(&self, session_id: &str) -> Result<(), String>;

    fn set_tray(&self, session_id: &str, tray: &serde_json::Value) -> Result<(), String>;

    /// The sessions not ended yet, oldest first, with their games.
    fn open_sessions(&self) -> Result<Vec<SessionRow>, String>;

    fn load(&self, session_id: &str) -> Result<Option<SessionRow>, String>;
}

/// SQLite-backed [`SessionStore`] reading and writing `game_session` and `game_session_game`.
#[derive(Clone)]
pub struct SqliteSessionStore {
    db: Arc<ZeroframeDatabase>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for SqliteSessionStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteSessionStore")
            .field("db", &self.db)
            .finish()
    }
}

impl SqliteSessionStore {
    pub fn new(db: Arc<ZeroframeDatabase>) -> Self {
        Self {
            db,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(db: Arc<ZeroframeDatabase>, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }

    fn read_rows(
        &self,
        where_clause: &str,
        params: &[SqliteValue],
    ) -> Result<Vec<SessionRow>, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        let sql = format!(
            "SELECT id, started_at, boot_time, console, claims, ended_at, end_reason, interrupted, tray \
             FROM game_session {where_clause} ORDER BY started_at, id;"
        );
        let raw_rows = conn.query_rows(&sql, params).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(raw_rows.len());
        for r in raw_rows {
            let id = r.get_string(0).map_err(|e| e.to_string())?;
            let started_at = UtcTime::parse_iso8601(&r.get_string(1).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            let boot_time = UtcTime::parse_iso8601(&r.get_string(2).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            let console = u32::try_from(r.get_i64(3).map_err(|e| e.to_string())?)
                .map_err(|_| "invalid console session id".to_string())?;
            let claims_json = r.get_string(4).map_err(|e| e.to_string())?;
            let claims_vec: Vec<String> =
                serde_json::from_str(&claims_json).map_err(|e| e.to_string())?;
            let ended_at = match r.get_opt_string(5).map_err(|e| e.to_string())? {
                Some(s) => Some(UtcTime::parse_iso8601(&s).map_err(|e| e.to_string())?),
                None => None,
            };
            let end_reason = match r.get_opt_string(6).map_err(|e| e.to_string())? {
                Some(s) => Some(SessionEndReason::from_str(&s)?),
                None => None,
            };
            let interrupted_by_shutdown = !r.is_null(7);
            let tray = match r.get_opt_string(8).map_err(|e| e.to_string())? {
                Some(s) => Some(serde_json::from_str(&s).map_err(|e| e.to_string())?),
                None => None,
            };
            out.push(SessionRow {
                id,
                started_at,
                boot_time,
                console,
                claims: claims_vec.into_iter().collect(),
                ended_at,
                end_reason,
                interrupted_by_shutdown,
                tray,
                games: Vec::new(),
            });
        }

        for row in &mut out {
            row.games = read_games(conn.as_mut(), &row.id)?;
        }
        Ok(out)
    }
}

impl SessionStore for SqliteSessionStore {
    fn open(
        &self,
        row: &SessionRow,
        action_keys: &BTreeMap<String, BTreeSet<String>>,
    ) -> Result<SessionOpening, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.begin_immediate().map_err(|e| e.to_string())?;

        let result = (|| -> Result<SessionOpening, String> {
            let lease = ChangeLease::live(&self.db, conn.as_mut(), self.clock.now_utc())
                .map_err(|e| e.to_string())?;
            if matches!(
                lease,
                Some(LeaseInfo {
                    purpose: LeasePurpose::RevertAll,
                    ..
                })
            ) {
                return Ok(SessionOpening {
                    opened: false,
                    deferred: action_keys.keys().cloned().collect(),
                });
            }
            let (claimed, deferred) = split_actions(action_keys, lease.as_ref());

            let mut all_claims: BTreeSet<String> = row.claims.clone();
            for action in &claimed {
                if let Some(keys) = action_keys.get(action) {
                    all_claims.extend(keys.iter().cloned());
                }
            }
            let claims_json = serialize_claims(&all_claims)?;

            conn.execute(
                "INSERT INTO game_session (id, started_at, boot_time, console, claims) \
                 VALUES (?1, ?2, ?3, ?4, ?5);",
                &[
                    SqliteValue::from(row.id.as_str()),
                    SqliteValue::from(row.started_at.to_iso8601_o()),
                    SqliteValue::from(row.boot_time.to_iso8601_o()),
                    SqliteValue::from(row.console),
                    SqliteValue::from(claims_json),
                ],
            )
            .map_err(|e| e.to_string())?;

            Ok(SessionOpening {
                opened: true,
                deferred,
            })
        })();

        match result {
            Ok(opening) if opening.opened => {
                conn.commit().map_err(|e| e.to_string())?;
                Ok(opening)
            }
            Ok(opening) => {
                let _ = conn.rollback();
                Ok(opening)
            }
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn claim(
        &self,
        session_id: &str,
        action_keys: &BTreeMap<String, BTreeSet<String>>,
    ) -> Result<BTreeSet<String>, String> {
        let mut conn = self.db.open_connection().map_err(|e| e.to_string())?;
        conn.begin_immediate().map_err(|e| e.to_string())?;

        let result = (|| -> Result<Option<BTreeSet<String>>, String> {
            let lease = ChangeLease::live(&self.db, conn.as_mut(), self.clock.now_utc())
                .map_err(|e| e.to_string())?;
            if matches!(
                lease,
                Some(LeaseInfo {
                    purpose: LeasePurpose::RevertAll,
                    ..
                })
            ) {
                return Ok(None);
            }
            let (claimed, _) = split_actions(action_keys, lease.as_ref());

            let rows = conn
                .query_rows(
                    "SELECT claims FROM game_session WHERE id = ?1 AND ended_at IS NULL;",
                    &[SqliteValue::from(session_id)],
                )
                .map_err(|e| e.to_string())?;
            let current_json = rows
                .first()
                .ok_or_else(|| format!("Game session {session_id} isn't open."))?
                .get_string(0)
                .map_err(|e| e.to_string())?;
            let current_vec: Vec<String> =
                serde_json::from_str(&current_json).map_err(|e| e.to_string())?;
            let mut merged: BTreeSet<String> = current_vec.into_iter().collect();
            for action in &claimed {
                if let Some(keys) = action_keys.get(action) {
                    merged.extend(keys.iter().cloned());
                }
            }
            let merged_json = serialize_claims(&merged)?;
            conn.execute(
                "UPDATE game_session SET claims = ?1 WHERE id = ?2;",
                &[
                    SqliteValue::from(merged_json),
                    SqliteValue::from(session_id),
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(Some(claimed))
        })();

        match result {
            Ok(Some(claimed)) => {
                conn.commit().map_err(|e| e.to_string())?;
                Ok(claimed)
            }
            Ok(None) => {
                let _ = conn.rollback();
                Ok(BTreeSet::new())
            }
            Err(err) => {
                let _ = conn.rollback();
                Err(err)
            }
        }
    }

    fn add_game(&self, session_id: &str, game: &SessionGame) -> Result<(), String> {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO game_session_game (session_id, exe, pid, created, started_at, ended_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL) \
                     ON CONFLICT (session_id, pid, created) DO NOTHING;",
                    &[
                        SqliteValue::from(session_id),
                        SqliteValue::from(game.exe.as_str()),
                        SqliteValue::from(game.pid),
                        SqliteValue::from(game.created.to_iso8601_o()),
                        SqliteValue::from(game.started_at.to_iso8601_o()),
                    ],
                )
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn end_game(
        &self,
        session_id: &str,
        pid: u32,
        created: UtcTime,
        at: UtcTime,
    ) -> Result<(), String> {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE game_session_game SET ended_at = ?1 \
                     WHERE session_id = ?2 AND pid = ?3 AND created = ?4 AND ended_at IS NULL;",
                    &[
                        SqliteValue::from(at.to_iso8601_o()),
                        SqliteValue::from(session_id),
                        SqliteValue::from(pid),
                        SqliteValue::from(created.to_iso8601_o()),
                    ],
                )
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn close(&self, session_id: &str, reason: SessionEndReason, at: UtcTime) -> Result<(), String> {
        let at_str = at.to_iso8601_o();
        self.db
            .with_immediate_tx(|conn| {
                conn.execute(
                    "UPDATE game_session SET ended_at = ?1, end_reason = ?2 WHERE id = ?3 AND ended_at IS NULL;",
                    &[
                        SqliteValue::from(at_str.as_str()),
                        SqliteValue::from(reason.as_str()),
                        SqliteValue::from(session_id),
                    ],
                )?;
                conn.execute(
                    "UPDATE game_session_game SET ended_at = ?1 WHERE session_id = ?2 AND ended_at IS NULL;",
                    &[
                        SqliteValue::from(at_str.as_str()),
                        SqliteValue::from(session_id),
                    ],
                )?;
                Ok(())
            })
            .map_err(|e| e.to_string())
    }

    fn mark_interrupted(&self, session_id: &str) -> Result<(), String> {
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE game_session SET interrupted = 'shutdown' WHERE id = ?1;",
                    &[SqliteValue::from(session_id)],
                )
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn set_tray(&self, session_id: &str, tray: &serde_json::Value) -> Result<(), String> {
        let tray_json = serde_json::to_string(tray).map_err(|e| e.to_string())?;
        self.db
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE game_session SET tray = ?1 WHERE id = ?2;",
                    &[SqliteValue::from(tray_json), SqliteValue::from(session_id)],
                )
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn open_sessions(&self) -> Result<Vec<SessionRow>, String> {
        self.read_rows("WHERE ended_at IS NULL", &[])
    }

    fn load(&self, session_id: &str) -> Result<Option<SessionRow>, String> {
        let mut rows = self.read_rows("WHERE id = ?1", &[SqliteValue::from(session_id)])?;
        Ok(rows.pop())
    }
}

fn read_games(
    conn: &mut dyn SqliteConnection,
    session_id: &str,
) -> Result<Vec<SessionGame>, String> {
    let rows = conn
        .query_rows(
            "SELECT exe, pid, created, started_at, ended_at FROM game_session_game \
             WHERE session_id = ?1 ORDER BY started_at, pid;",
            &[SqliteValue::from(session_id)],
        )
        .map_err(|e| e.to_string())?;
    let mut games = Vec::with_capacity(rows.len());
    for r in rows {
        let exe = r.get_string(0).map_err(|e| e.to_string())?;
        let pid = u32::try_from(r.get_i64(1).map_err(|e| e.to_string())?)
            .map_err(|_| "invalid pid".to_string())?;
        let created = UtcTime::parse_iso8601(&r.get_string(2).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let started_at = UtcTime::parse_iso8601(&r.get_string(3).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let ended_at = match r.get_opt_string(4).map_err(|e| e.to_string())? {
            Some(s) => Some(UtcTime::parse_iso8601(&s).map_err(|e| e.to_string())?),
            None => None,
        };
        games.push(SessionGame {
            exe,
            pid,
            created,
            started_at,
            ended_at,
        });
    }
    Ok(games)
}

fn split_actions(
    action_keys: &BTreeMap<String, BTreeSet<String>>,
    lease: Option<&LeaseInfo>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut claimed = BTreeSet::new();
    let mut deferred = BTreeSet::new();
    for (action, keys) in action_keys {
        let overlaps = lease.is_some_and(|l| keys.iter().any(|k| l.resources.contains(k)));
        if overlaps {
            deferred.insert(action.clone());
        } else {
            claimed.insert(action.clone());
        }
    }
    (claimed, deferred)
}

fn serialize_claims(keys: &BTreeSet<String>) -> Result<String, String> {
    let ordered: Vec<&str> = keys.iter().map(String::as_str).collect();
    serde_json::to_string(&ordered).map_err(|e| e.to_string())
}
