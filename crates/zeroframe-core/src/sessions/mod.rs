//! Game sessions: catalog, settings, SQLite session store, leftover cleanup, and change lease hold.

pub mod catalog;
pub mod lease_hold;
pub mod leftovers;
pub mod settings;
pub mod store;

pub use catalog::{
    GameDefinition, SessionActionDefinition, SessionActionRunner, SessionCatalog, SessionResources,
};
pub use lease_hold::{ChangeRefusedError, HeldJournal, LeaseHold};
pub use leftovers::{LeftoverUndo, SessionLeftovers};
pub use settings::{
    ActionState, GameSessionSettings, MonitorChoice, PauseStatusReadings, SessionContext,
    SessionPlan, SessionSettings, UpdatePauseTest, UpdatePauseTestResult,
};
pub use store::{
    SessionEndReason, SessionGame, SessionOpening, SessionRow, SessionStore, SqliteSessionStore,
};
