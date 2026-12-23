//! Service, scheduled task, and optional Windows feature handlers:
//! - `ServiceHandler` (`"service"`)
//! - `ServiceStopHandler` (`"serviceStop"`)
//! - `ScheduledTaskHandler` (`"scheduledTask"`)
//! - `OptionalFeatureHandler` (`"optionalFeature"`)

use super::{
    applied_none, deserialize_snapshot, err_failed, err_platform, err_skipped, eval_not_applicable,
    eval_of, eval_unknown, restore_ok, serialize_snapshot, why_unread, wrong_op,
};
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, FeatureState, Operation, ServiceStart};
use crate::platform::{PlatformContext, PlatformError, ServiceState};
use serde::{Deserialize, Serialize};

fn service_start_display(start: ServiceStart) -> &'static str {
    match start {
        ServiceStart::Automatic => "Automatic",
        ServiceStart::AutomaticDelayed => "AutomaticDelayed",
        ServiceStart::Manual => "Manual",
        ServiceStart::Disabled => "Disabled",
    }
}

fn feature_state_display(state: FeatureState) -> &'static str {
    match state {
        FeatureState::Enabled => "Enabled",
        FeatureState::Disabled => "Disabled",
        FeatureState::Absent => "Absent",
        FeatureState::Unknown => "Unknown",
    }
}

// ---------------------------------------------------------------------------
// 5. ServiceHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`ServiceHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshot {
    pub start: Option<ServiceStart>,
    pub running: bool,
    /// Running services that stopping this one also stopped (absent in older journals).
    #[serde(default)]
    pub dependents: Option<Vec<String>>,
}

/// Configures a Windows service's start type and optionally stops it.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceHandler;

impl ServiceHandler {
    /// A stricter start type counts as done: Zeroframe never loosens `Disabled` back to `Manual`.
    pub fn start_satisfied(current: ServiceStart, target: ServiceStart) -> bool {
        current == target || (target == ServiceStart::Manual && current == ServiceStart::Disabled)
    }

    /// True when `apply` will write the start type (not when it is only stopping the service).
    pub fn sets_start(state: &ServiceState, target: ServiceStart) -> bool {
        match state.start {
            Some(start) => !Self::start_satisfied(start, target),
            None => true,
        }
    }
}

impl OperationHandler for ServiceHandler {
    fn kind(&self) -> &'static str {
        "service"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::Service { name, start, stop } = op else {
            return format!("Invalid service op: {}", op.op_kind_name());
        };
        let suffix = if *stop { ", stop now" } else { "" };
        format!(
            "Service {name}: start {}{suffix}",
            service_start_display(*start)
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::Service { name, start, stop } = op else {
            return eval_unknown("Invalid operation for ServiceHandler");
        };
        let state = match ctx.services.get(name) {
            Ok(s) => s,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let Some(state) = state else {
            return eval_not_applicable("Service not installed");
        };
        let Some(cur_start) = state.start else {
            return eval_not_applicable("Boot or system driver");
        };
        let target = format!(
            "{}{}",
            service_start_display(*start),
            if *stop { ", stopped" } else { "" }
        );
        let current = format!(
            "{}{}",
            service_start_display(cur_start),
            if state.running {
                ", running"
            } else {
                ", stopped"
            }
        );
        let satisfied = Self::start_satisfied(cur_start, *start) && !(*stop && state.running);
        eval_of(satisfied, current, target, None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::Service { name, stop, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let state = ctx
            .services
            .get(name)
            .map_err(err_platform)?
            .ok_or_else(|| err_failed(format!("Service {name} is not installed.")))?;
        let dependents = if *stop && state.running {
            ctx.services
                .running_dependents(name)
                .map_err(err_platform)?
        } else {
            Vec::new()
        };
        serialize_snapshot(&ServiceSnapshot {
            start: state.start,
            running: state.running,
            dependents: Some(dependents),
        })
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::Service { name, start, stop } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let state = ctx
            .services
            .get(name)
            .map_err(err_platform)?
            .ok_or_else(|| err_failed(format!("Service {name} is not installed.")))?;
        if Self::sets_start(&state, *start) {
            ctx.services.set_start(name, *start).map_err(err_platform)?;
            if let Some(w) = writes {
                w.wrote(RegistryWrites::WHOLE);
            }
        }
        if *stop && state.running {
            ctx.services.stop(name).map_err(err_platform)?;
        }
        Ok(applied_none())
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        mut writes: Option<&mut RegistryWrites>,
        _checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::Service { name, stop, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: ServiceSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if ctx.services.get(name).map_err(err_platform)?.is_none() {
            // Uninstalled since, with its start type.
            if let Some(w) = writes.as_deref_mut() {
                w.undid(RegistryWrites::WHOLE);
            }
            return Ok(restore_ok());
        }
        if let Some(start) = snap.start {
            ctx.services.set_start(name, start).map_err(err_platform)?;
            if let Some(w) = writes {
                w.undid(RegistryWrites::WHOLE);
            }
        }
        if !*stop || !snap.running {
            return Ok(restore_ok());
        }
        // The service first, then what depends on it.
        let deps = snap.dependents.unwrap_or_default();
        for svc in std::iter::once(name.as_str()).chain(deps.iter().map(String::as_str)) {
            match ctx.services.start(svc) {
                Ok(()) => {}
                // The start type is back; trigger-started services come up on their own next time.
                Err(PlatformError::Other(_) | PlatformError::NotFound(_)) => {}
                Err(e) => return Err(err_platform(e)),
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 6. ServiceStopHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`ServiceStopHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStopSnapshot {
    pub was_running: bool,
    pub start: Option<ServiceStart>,
    #[serde(default)]
    pub dependents: Vec<String>,
}

/// Stops a service for a game session without changing its start type, and starts it again on undo.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceStopHandler;

impl OperationHandler for ServiceStopHandler {
    fn kind(&self) -> &'static str {
        "serviceStop"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::ServiceStop { name } = op else {
            return format!("Invalid serviceStop op: {}", op.op_kind_name());
        };
        format!("Service {name}: stop for the game session")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::ServiceStop { name } = op else {
            return eval_unknown("Invalid operation for ServiceStopHandler");
        };
        let state = match ctx.services.get(name) {
            Ok(s) => s,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let Some(state) = state else {
            return eval_not_applicable("Service not installed");
        };
        if state.start.is_none() {
            return eval_not_applicable("Boot or system driver");
        }
        eval_of(
            !state.running,
            if state.running { "running" } else { "stopped" },
            "stopped",
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::ServiceStop { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let state = ctx
            .services
            .get(name)
            .map_err(err_platform)?
            .ok_or_else(|| err_failed(format!("Service {name} is not installed.")))?;
        let dependents = if state.running {
            ctx.services
                .running_dependents(name)
                .map_err(err_platform)?
        } else {
            Vec::new()
        };
        serialize_snapshot(&ServiceStopSnapshot {
            was_running: state.running,
            start: state.start,
            dependents,
        })
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::ServiceStop { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        if let Some(state) = ctx.services.get(name).map_err(err_platform)?
            && state.running
        {
            ctx.services.stop(name).map_err(err_platform)?;
        }
        Ok(applied_none())
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::ServiceStop { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: ServiceStopSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if !snap.was_running {
            return Ok(restore_ok());
        }
        let Some(state) = ctx.services.get(name).map_err(err_platform)? else {
            return Ok(restore_ok());
        };
        if state.running || state.start == Some(ServiceStart::Disabled) {
            return Ok(restore_ok());
        }
        ctx.services.start(name).map_err(err_platform)?;
        for dep in &snap.dependents {
            match ctx.services.start(dep) {
                Ok(()) => {}
                // Disabled or gone since; trigger-started services come up on their own next time.
                Err(PlatformError::Other(_) | PlatformError::NotFound(_)) => {}
                Err(e) => return Err(err_platform(e)),
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 7. ScheduledTaskHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`ScheduledTaskHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskSnapshot {
    pub enabled: Option<bool>,
}

/// Enables or disables a Windows scheduled task.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScheduledTaskHandler;

impl ScheduledTaskHandler {
    fn text(enabled: bool) -> &'static str {
        if enabled { "enabled" } else { "disabled" }
    }
}

impl OperationHandler for ScheduledTaskHandler {
    fn kind(&self) -> &'static str {
        "scheduledTask"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::ScheduledTask { path, enabled } = op else {
            return format!("Invalid scheduledTask op: {}", op.op_kind_name());
        };
        format!("Task {path}: {}", Self::text(*enabled))
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::ScheduledTask { path, enabled } = op else {
            return eval_unknown("Invalid operation for ScheduledTaskHandler");
        };
        let current = match ctx.tasks.get_enabled(path) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let Some(cur) = current else {
            return eval_not_applicable("Task not found");
        };
        eval_of(cur == *enabled, Self::text(cur), Self::text(*enabled), None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::ScheduledTask { path, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let enabled = ctx.tasks.get_enabled(path).map_err(err_platform)?;
        serialize_snapshot(&ScheduledTaskSnapshot { enabled })
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::ScheduledTask { path, enabled } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        ctx.tasks
            .set_enabled(path, *enabled)
            .map_err(err_platform)?;
        Ok(applied_none())
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::ScheduledTask { path, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: ScheduledTaskSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if let Some(was_enabled) = snap.enabled
            && ctx.tasks.get_enabled(path).map_err(err_platform)?.is_some()
        {
            ctx.tasks
                .set_enabled(path, was_enabled)
                .map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 8. OptionalFeatureHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`OptionalFeatureHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionalFeatureSnapshot {
    pub state: FeatureState,
}

/// Enables or disables a Windows Optional Feature.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionalFeatureHandler;

impl OptionalFeatureHandler {
    const ABSENT: &'static str = "Feature not present in this edition";
    const UNREADABLE: &'static str =
        "Windows did not report whether the feature is enabled or disabled";
}

impl OperationHandler for OptionalFeatureHandler {
    fn kind(&self) -> &'static str {
        "optionalFeature"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::OptionalFeature { name, enabled } = op else {
            return format!("Invalid optionalFeature op: {}", op.op_kind_name());
        };
        format!(
            "Windows feature {name}: {}",
            if *enabled { "on" } else { "off" }
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::OptionalFeature { name, enabled } = op else {
            return eval_unknown("Invalid operation for OptionalFeatureHandler");
        };
        let state = match ctx.features.get(name) {
            Ok(s) => s,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let target = if *enabled {
            FeatureState::Enabled
        } else {
            FeatureState::Disabled
        };
        match state {
            FeatureState::Absent => eval_not_applicable(Self::ABSENT),
            FeatureState::Enabled | FeatureState::Disabled => eval_of(
                state == target,
                feature_state_display(state),
                feature_state_display(target),
                None,
            ),
            FeatureState::Unknown => eval_unknown(Self::UNREADABLE),
        }
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::OptionalFeature { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let state = ctx.features.get(name).map_err(err_platform)?;
        match state {
            FeatureState::Enabled | FeatureState::Disabled => {
                serialize_snapshot(&OptionalFeatureSnapshot { state })
            }
            FeatureState::Absent => Err(err_skipped(Self::ABSENT)),
            FeatureState::Unknown => Err(err_skipped(Self::UNREADABLE)),
        }
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::OptionalFeature { name, enabled } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        ctx.features.set(name, *enabled).map_err(err_platform)?;
        Ok(applied_none())
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::OptionalFeature { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: OptionalFeatureSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        match snap.state {
            // Older journals can contain this snapshot; there is no value to restore.
            FeatureState::Absent => Ok(restore_ok()),
            FeatureState::Enabled | FeatureState::Disabled => {
                ctx.features
                    .set(name, snap.state == FeatureState::Enabled)
                    .map_err(err_platform)?;
                Ok(restore_ok())
            }
            FeatureState::Unknown => Err(err_failed(
                "The previous Windows feature state is unknown; Undo cannot restore it.",
            )),
        }
    }
}
