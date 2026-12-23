//! Typed in-process backend API, error taxonomy, and thread-safe event fan-out.

use std::fmt;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::dto::{
    AppEntry, ApplyStarted, BridgeEvent, ChangeError, ChangeStatus, ChecklistReport, GameProfile,
    HistoryBatch, PlanApplyParams, PlanPreview, ProfileId, RevertAllParams, RevertParams,
    RevertSummary, ScanFixParams, ScanReport, SelectionChange, SetupAnswerParams, SetupApplyParams,
    SetupPreview, SystemInfo, TweakDetails, TweakSummary,
};

/// Stable camelCase error codes surfaced to the UI and CLI, matching `Zeroframe.Host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackendErrorCode {
    InvalidParams,
    NotFound,
    Selection,
    Busy,
    SessionOpen,
    NeedsAdmin,
    Storage,
    Restart,
    NotImplemented,
    HistoryChanged,
    Internal,
}

impl BackendErrorCode {
    /// Returns the camelCase error code string used by the UI and change logs.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidParams => "invalidParams",
            Self::NotFound => "notFound",
            Self::Selection => "selection",
            Self::Busy => "busy",
            Self::SessionOpen => "sessionOpen",
            Self::NeedsAdmin => "needsAdmin",
            Self::Storage => "storage",
            Self::Restart => "restart",
            Self::NotImplemented => "notImplemented",
            Self::HistoryChanged => "historyChanged",
            Self::Internal => "internal",
        }
    }
}

impl fmt::Display for BackendErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failure returned by a [`Backend`] operation. `message` is safe to show directly to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError {
    pub code: BackendErrorCode,
    pub message: String,
}

impl BackendError {
    pub fn new(code: BackendErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::InvalidParams, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::NotFound, message)
    }

    pub fn selection(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::Selection, message)
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::Busy, message)
    }

    pub fn session_open(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::SessionOpen, message)
    }

    pub fn needs_admin(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::NeedsAdmin, message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::Storage, message)
    }

    pub fn restart(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::Restart, message)
    }

    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::NotImplemented, message)
    }

    pub fn history_changed(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::HistoryChanged, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(BackendErrorCode::Internal, message)
    }

    /// Converts this error into the wire/DTO [`ChangeError`] representation.
    pub fn to_change_error(&self) -> ChangeError {
        ChangeError {
            code: self.code.as_str().to_string(),
            message: self.message.clone(),
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for BackendError {}

/// Callback invoked for each published [`BridgeEvent`].
pub type EventHandler = Arc<dyn Fn(BridgeEvent) + Send + Sync>;

#[derive(Default)]
struct EventHubState {
    handler: Option<EventHandler>,
    subscribers: Vec<mpsc::Sender<BridgeEvent>>,
}

/// Thread-safe event fan-out combining an optional push callback with `mpsc` subscribers.
///
/// The registered [`EventHandler`] is always invoked after the internal mutex is released so
/// re-entrant calls to [`set_handler`](Self::set_handler), [`subscribe`](Self::subscribe), or
/// [`publish`](Self::publish) cannot deadlock. Disconnected channel subscribers are pruned on
/// each [`publish`](Self::publish).
#[derive(Default)]
pub struct EventHub {
    state: Mutex<EventHubState>,
}

impl fmt::Debug for EventHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("EventHub")
            .field("has_handler", &state.handler.is_some())
            .field("subscriber_count", &state.subscribers.len())
            .finish()
    }
}

impl EventHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces or clears the single callback handler.
    pub fn set_handler(&self, handler: Option<EventHandler>) {
        let _previous = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut state.handler, handler)
        };
    }

    /// Adds a new channel subscriber that receives all subsequently published events.
    pub fn subscribe(&self) -> mpsc::Receiver<BridgeEvent> {
        let (tx, rx) = mpsc::channel();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.subscribers.push(tx);
        rx
    }

    /// Publishes an event to all live subscribers and invokes the registered handler (outside
    /// the mutex). Disconnected subscribers are removed.
    pub fn publish(&self, event: BridgeEvent) {
        let handler = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .subscribers
                .retain(|tx| tx.send(event.clone()).is_ok());
            state.handler.clone()
        };
        if let Some(handler) = handler {
            handler(event);
        }
    }

    /// Returns the number of currently registered channel subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .len()
    }
}

/// Typed in-process backend interface replacing the out-of-process NDJSON JSON-RPC host.
pub trait Backend: Send + Sync {
    fn system_get_info(&self) -> Result<SystemInfo, BackendError>;
    fn system_restart(&self) -> Result<(), BackendError>;
    fn tweaks_list(&self, profile: ProfileId) -> Result<Vec<TweakSummary>, BackendError>;
    fn tweaks_get(&self, id: &str) -> Result<TweakDetails, BackendError>;
    fn tweaks_select(&self, id: &str) -> Result<SelectionChange, BackendError>;
    fn plan_preview(&self, tweak_ids: &[String]) -> Result<PlanPreview, BackendError>;
    fn plan_apply(&self, params: PlanApplyParams) -> Result<ApplyStarted, BackendError>;
    fn setup_preview(&self) -> Result<SetupPreview, BackendError>;
    fn setup_answer(&self, params: SetupAnswerParams) -> Result<SelectionChange, BackendError>;
    fn setup_apply(&self, params: SetupApplyParams) -> Result<ApplyStarted, BackendError>;
    fn history_list(&self) -> Result<Vec<HistoryBatch>, BackendError>;
    fn history_revert(&self, params: RevertParams) -> Result<RevertSummary, BackendError>;
    fn history_revert_all(&self, params: RevertAllParams) -> Result<RevertSummary, BackendError>;
    fn scan_run(&self) -> Result<ScanReport, BackendError>;
    fn scan_fix(&self, params: ScanFixParams) -> Result<ApplyStarted, BackendError>;
    fn changes_status(&self) -> Result<ChangeStatus, BackendError>;
    fn apps_list(&self) -> Result<Vec<AppEntry>, BackendError>;
    fn apps_set_selected(
        &self,
        tweak_id: &str,
        selected: bool,
    ) -> Result<SelectionChange, BackendError>;
    fn games_list(&self) -> Result<Vec<GameProfile>, BackendError>;
    fn games_set_action(
        &self,
        exe: &str,
        action_id: &str,
        enabled: bool,
    ) -> Result<(), BackendError>;
    fn checklist_list(&self) -> Result<ChecklistReport, BackendError>;
    fn checklist_set_done(&self, id: &str, done: bool) -> Result<(), BackendError>;
    fn set_event_handler(&self, handler: Option<EventHandler>);
    fn subscribe_events(&self) -> mpsc::Receiver<BridgeEvent>;
    fn shutdown(&self, timeout: Duration) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::super::dto::ApplyRestorePoint;
    use super::*;

    #[test]
    fn error_codes_match_camel_case_contract() {
        let cases = [
            (BackendErrorCode::InvalidParams, "invalidParams"),
            (BackendErrorCode::NotFound, "notFound"),
            (BackendErrorCode::Selection, "selection"),
            (BackendErrorCode::Busy, "busy"),
            (BackendErrorCode::SessionOpen, "sessionOpen"),
            (BackendErrorCode::NeedsAdmin, "needsAdmin"),
            (BackendErrorCode::Storage, "storage"),
            (BackendErrorCode::Restart, "restart"),
            (BackendErrorCode::NotImplemented, "notImplemented"),
            (BackendErrorCode::HistoryChanged, "historyChanged"),
            (BackendErrorCode::Internal, "internal"),
        ];
        for (code, expected) in cases {
            assert_eq!(code.as_str(), expected);
            assert_eq!(code.to_string(), expected);
        }
    }

    #[test]
    fn backend_error_constructors_and_display() {
        let err = BackendError::history_changed("Refresh History.");
        assert_eq!(err.code, BackendErrorCode::HistoryChanged);
        assert_eq!(err.message, "Refresh History.");
        assert_eq!(err.to_string(), "historyChanged: Refresh History.");
        let wire = err.to_change_error();
        assert_eq!(wire.code, "historyChanged");
        assert_eq!(wire.message, "Refresh History.");
    }

    #[test]
    fn event_hub_prunes_disconnected_and_invokes_handler_outside_mutex() {
        let hub = Arc::new(EventHub::new());
        let rx_live = hub.subscribe();
        let rx_dead = hub.subscribe();
        drop(rx_dead);
        assert_eq!(hub.subscriber_count(), 2);

        let hub_for_cb = Arc::clone(&hub);
        let received = Arc::new(Mutex::new(Vec::new()));
        let received_cb = Arc::clone(&received);
        hub.set_handler(Some(Arc::new(move |ev| {
            // Re-entering the hub proves the handler is invoked outside the mutex.
            let _count = hub_for_cb.subscriber_count();
            received_cb.lock().unwrap().push(ev);
        })));

        let event = BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
            batch_id: "batch-1".to_string(),
        });
        hub.publish(event.clone());

        assert_eq!(hub.subscriber_count(), 1);
        assert_eq!(rx_live.recv().unwrap(), event);
        assert_eq!(*received.lock().unwrap(), vec![event]);
    }

    #[test]
    fn backend_trait_is_object_safe() {
        fn _assert_object_safe(_: &dyn Backend) {}
    }
}
