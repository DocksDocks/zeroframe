//! Tweak evaluation, journaled execution, rollback, undo, backups, and operation handlers.

pub mod active_undo_history;
pub mod change_event;
pub mod explorer_restart;
pub mod handler;
pub mod handlers;
pub mod installs;
pub mod journal;
pub mod new_users;
pub mod other_account;
pub mod reg_file;
pub mod registry_backup;
pub mod revert_selection;
pub mod tweak_engine;

pub use active_undo_history::ActiveUndoHistory;
pub use change_event::{
    ChangeDiagnostic, ChangeEvent, ChangeEventKind, ChangeLog, ChangeMessage, ChangeOutcome,
    ChangeProcess, ChangeRunKind, ChangeWriteStatus, MemoryChangeLog, NoopChangeLog,
};
pub use explorer_restart::ExplorerRestartResult;
pub use handler::{
    AppliedChange, HandlerError, HandlerSet, JournalRestoreCheckpoint, OpEval, OperationHandler,
    RegistryWrites, RegistryWritesState, RestoreCheckpoint, RestoreOutcome,
    op_reports_registry_writes,
};
pub use installs::PackagePreview;
pub use journal::{
    AppliedTweak, BatchLoadError, BatchSummary, JournalBatch, JournalEntry, JournalStore,
    MemoryJournalStore, ReadOnlyJournal, in_effect_tweaks,
};
pub use other_account::OtherAccount;
pub use registry_backup::ChangeWrites;
pub use revert_selection::LeftOutTweakInfo;
pub use tweak_engine::{
    ApplyOptions, ApplyResult, ApplyStep, CHANGED_SINCE, MADE_ELSEWHERE, OpReport,
    OtherAccountChange, RevertOptions, RevertResult, SESSION_HOLDS, TweakApplyResult, TweakEngine,
    TweakReport,
};
