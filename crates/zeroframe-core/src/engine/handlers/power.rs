//! Power plan, power setting, active power plan, and hibernation handlers:
//! - `PowerPlanHandler` (`"powerPlan"`)
//! - `PowerSettingHandler` (`"powerSetting"`)
//! - `PowerActiveHandler` (`"powerActive"`)
//! - `HibernationHandler` (`"hibernation"`)

use super::{
    applied_none, applied_with, deserialize_snapshot, err_failed, err_platform, err_skipped,
    eval_not_applicable, eval_of, eval_unknown, restore_ok, restore_with, serialize_snapshot,
    why_unread, wrong_op,
};
pub use crate::catalog::power_settings::PowerSchemes;
use crate::catalog::power_settings::PowerSettings;
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, Guid, Operation};
use crate::platform::{PlatformContext, PlatformError, PlatformResult};
use serde::{Deserialize, Serialize};

fn missing_plan(scheme: Guid) -> HandlerError {
    err_skipped(format!("Power plan {scheme} doesn't exist"))
}

// ---------------------------------------------------------------------------
// 11. PowerPlanHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`PowerPlanHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerPlanSnapshot {
    pub existed: bool,
    /// The plan active before Zeroframe made this one; `None` in older journals.
    #[serde(default)]
    pub active_before: Option<Guid>,
    /// The 16-hex token written to the plan description (`Made by Zeroframe (<token>).`).
    /// `None` in older journals written before tokens.
    #[serde(default)]
    pub token: Option<String>,
}

/// Duplicates a base Windows power scheme with a fixed GUID and an ownership token in its description.
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerPlanHandler;

impl PowerPlanHandler {
    /// Why undo leaves a plan its change didn't make.
    pub const MADE_SINCE: &'static str =
        "Made again since, by a later run or outside Zeroframe; left as it is.";

    /// Many laptops (Modern Standby) only have Balanced; the tweak's own settings still apply on top of it.
    fn base(ctx: &PlatformContext, base_scheme: Guid) -> PlatformResult<Option<Guid>> {
        if ctx.power.scheme_exists(base_scheme)? {
            Ok(Some(base_scheme))
        } else if ctx.power.scheme_exists(PowerSchemes::BALANCED)? {
            Ok(Some(PowerSchemes::BALANCED))
        } else {
            Ok(None)
        }
    }

    fn make(
        ctx: &PlatformContext,
        scheme: Guid,
        base_scheme: Guid,
        name: &str,
        keep_timeouts: bool,
        token: Option<&str>,
    ) -> Result<(), HandlerError> {
        let active = ctx.power.get_active().map_err(err_platform)?;
        let source = Self::base(ctx, base_scheme)
            .map_err(err_platform)?
            .ok_or_else(|| err_failed("Base plan is missing."))?;
        let description = token.map(PowerSchemes::description);
        ctx.power
            .duplicate_scheme(source, scheme, name, description.as_deref())
            .map_err(err_platform)?;
        if keep_timeouts {
            Self::keep_timeouts(ctx, active, scheme)?;
        }
        Ok(())
    }

    fn keep_timeouts(ctx: &PlatformContext, from: Guid, to: Guid) -> Result<(), HandlerError> {
        for &(subgroup, setting) in &PowerSettings::TIMEOUTS {
            for ac in [true, false] {
                match ctx.power.read(from, subgroup, setting, ac) {
                    Ok(Some(val)) => {
                        ctx.power
                            .write(to, subgroup, setting, ac, val)
                            .map_err(err_platform)?;
                    }
                    Ok(None) | Err(PlatformError::PowerSettingMissing { .. }) => {
                        // Hibernate after, say, on a PC without hibernation: the copy keeps its base's value.
                    }
                    Err(e) => return Err(err_platform(e)),
                }
            }
        }
        Ok(())
    }
}

impl OperationHandler for PowerPlanHandler {
    fn kind(&self) -> &'static str {
        "powerPlan"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::PowerPlan {
            scheme,
            base_scheme,
            name,
            keep_timeouts,
        } = op
        else {
            return format!("Invalid powerPlan op: {}", op.op_kind_name());
        };
        let suffix = if *keep_timeouts {
            ", with the active plan's screen and sleep timeouts"
        } else {
            ""
        };
        format!("Power plan \"{name}\" ({scheme}), based on {base_scheme}{suffix}")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::PowerPlan {
            scheme,
            base_scheme,
            ..
        } = op
        else {
            return eval_unknown("Invalid operation for PowerPlanHandler");
        };
        match ctx.power.scheme_exists(*scheme) {
            Ok(true) => return eval_of(true, "exists", "exists", None),
            Ok(false) => {}
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        }
        let source = match Self::base(ctx, *base_scheme) {
            Ok(Some(s)) => s,
            Ok(None) => return eval_not_applicable("Base plan is missing"),
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let note = if source == *base_scheme {
            None
        } else {
            Some("Based on Balanced; this PC has no High Performance plan".to_string())
        };
        eval_of(false, "missing", "exists", note)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::PowerPlan { scheme, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let existed = ctx.power.scheme_exists(*scheme).map_err(err_platform)?;
        let active_before = ctx.power.get_active().map_err(err_platform)?;
        serialize_snapshot(&PowerPlanSnapshot {
            existed,
            active_before: Some(active_before),
            token: Some(PowerSchemes::new_token()),
        })
    }

    fn apply(
        &self,
        op: &Operation,
        captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::PowerPlan {
            scheme,
            base_scheme,
            name,
            keep_timeouts,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PowerPlanSnapshot = deserialize_snapshot(
            captured_snapshot,
            "The power plan's journal entry has no snapshot.",
        )?;
        Self::make(
            ctx,
            *scheme,
            *base_scheme,
            name,
            *keep_timeouts,
            snap.token.as_deref(),
        )?;
        Ok(applied_with(Some(captured_snapshot.to_owned()), false))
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
        let Operation::PowerPlan { scheme, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PowerPlanSnapshot =
            deserialize_snapshot(snapshot, "The power plan's journal entry has no snapshot.")?;
        if snap.existed || !ctx.power.scheme_exists(*scheme).map_err(err_platform)? {
            return Ok(restore_ok());
        }
        // The plan there now isn't the one this change made: that one was deleted, and another run
        // or something outside Zeroframe made it again.
        let current_desc = ctx.power.read_description(*scheme).map_err(err_platform)?;
        if PowerSchemes::token_of(current_desc.as_deref()) != snap.token {
            return Ok(restore_with(false, Some(Self::MADE_SINCE.to_owned()), None));
        }
        // Windows refuses to delete the active plan: switch back to ActiveBefore or Balanced.
        if ctx.power.get_active().map_err(err_platform)? == *scheme {
            let fallback = match snap.active_before {
                Some(before)
                    if before != *scheme
                        && ctx.power.scheme_exists(before).map_err(err_platform)? =>
                {
                    before
                }
                _ => PowerSchemes::BALANCED,
            };
            ctx.power.set_active(fallback).map_err(err_platform)?;
        }
        ctx.power.delete_scheme(*scheme).map_err(err_platform)?;
        Ok(restore_ok())
    }

    fn is_replayable(&self) -> bool {
        true
    }

    fn replay(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<bool, HandlerError> {
        let Operation::PowerPlan {
            scheme,
            base_scheme,
            name,
            keep_timeouts,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PowerPlanSnapshot =
            deserialize_snapshot(snapshot, "The power plan's journal entry has no snapshot.")?;
        Self::make(
            ctx,
            *scheme,
            *base_scheme,
            name,
            *keep_timeouts,
            snap.token.as_deref(),
        )?;
        Ok(true)
    }

    fn plan_token(&self, op: &Operation, ctx: &PlatformContext) -> Option<String> {
        let Operation::PowerPlan { scheme, .. } = op else {
            return None;
        };
        let desc = ctx.power.read_description(*scheme).ok().flatten()?;
        PowerSchemes::parse_token(&desc)
    }
}

// ---------------------------------------------------------------------------
// 12. PowerSettingHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`PowerSettingHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerSettingSnapshot {
    pub ac: Option<u32>,
    pub dc: Option<u32>,
    /// The token of the plan the change was made in; `None` for a plan without one or older journals.
    #[serde(default)]
    pub plan: Option<String>,
}

/// Reads and writes an AC and/or DC value on a Windows power setting.
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerSettingHandler;

impl PowerSettingHandler {
    fn plan_token(ctx: &PlatformContext, scheme: Guid) -> Option<String> {
        // A description Windows won't read counts as none, as before tokens: the setting still changes and undoes.
        match ctx.power.read_description(scheme) {
            Ok(desc) => PowerSchemes::token_of(desc.as_deref()),
            Err(_) => None,
        }
    }

    /// Writes to the active scheme take effect only after it is set active again.
    fn reactivate(ctx: &PlatformContext, scheme: Guid) -> PlatformResult<()> {
        if ctx.power.get_active()? == scheme {
            ctx.power.set_active(scheme)?;
        }
        Ok(())
    }

    fn format_ac_dc(ac: Option<u32>, dc: Option<u32>) -> String {
        let mut parts = Vec::with_capacity(2);
        if let Some(v) = ac {
            parts.push(format!("AC {v}"));
        }
        if let Some(v) = dc {
            parts.push(format!("DC {v}"));
        }
        parts.join(", ")
    }
}

impl OperationHandler for PowerSettingHandler {
    fn kind(&self) -> &'static str {
        "powerSetting"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::PowerSetting { label, ac, dc, .. } = op else {
            return format!("Invalid powerSetting op: {}", op.op_kind_name());
        };
        format!("Power setting {label}: {}", Self::format_ac_dc(*ac, *dc))
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::PowerSetting {
            scheme,
            subgroup,
            setting,
            ac,
            dc,
            ..
        } = op
        else {
            return eval_unknown("Invalid operation for PowerSettingHandler");
        };
        let cur_ac = if ac.is_some() {
            match ctx.power.read(*scheme, *subgroup, *setting, true) {
                Ok(v) => v,
                Err(PlatformError::PowerSettingMissing { .. }) => {
                    return eval_not_applicable("This PC doesn't have this setting");
                }
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        } else {
            None
        };
        let cur_dc = if dc.is_some() {
            match ctx.power.read(*scheme, *subgroup, *setting, false) {
                Ok(v) => v,
                Err(PlatformError::PowerSettingMissing { .. }) => {
                    return eval_not_applicable("This PC doesn't have this setting");
                }
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        } else {
            None
        };
        let target_text = Self::format_ac_dc(*ac, *dc);
        if (ac.is_some() && cur_ac.is_none()) || (dc.is_some() && cur_dc.is_none()) {
            return eval_of(false, "plan missing", target_text, None);
        }
        eval_of(
            cur_ac == *ac && cur_dc == *dc,
            Self::format_ac_dc(cur_ac, cur_dc),
            target_text,
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::PowerSetting {
            scheme,
            subgroup,
            setting,
            ac,
            dc,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        if !ctx.power.scheme_exists(*scheme).map_err(err_platform)? {
            return Err(missing_plan(*scheme));
        }
        let prev_ac = if ac.is_some() {
            ctx.power
                .read(*scheme, *subgroup, *setting, true)
                .map_err(err_platform)?
        } else {
            None
        };
        let prev_dc = if dc.is_some() {
            ctx.power
                .read(*scheme, *subgroup, *setting, false)
                .map_err(err_platform)?
        } else {
            None
        };
        let plan = Self::plan_token(ctx, *scheme);
        serialize_snapshot(&PowerSettingSnapshot {
            ac: prev_ac,
            dc: prev_dc,
            plan,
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
        let Operation::PowerSetting {
            scheme,
            subgroup,
            setting,
            ac,
            dc,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        if let Some(v) = *ac {
            ctx.power
                .write(*scheme, *subgroup, *setting, true, v)
                .map_err(err_platform)?;
        }
        if let Some(v) = *dc {
            ctx.power
                .write(*scheme, *subgroup, *setting, false, v)
                .map_err(err_platform)?;
        }
        Self::reactivate(ctx, *scheme).map_err(err_platform)?;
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
        let Operation::PowerSetting {
            scheme,
            subgroup,
            setting,
            ac,
            dc,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PowerSettingSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        // Made in a plan deleted since: the one there now is another run's, which keeps its own values.
        if !ctx.power.scheme_exists(*scheme).map_err(err_platform)?
            || Self::plan_token(ctx, *scheme) != snap.plan
        {
            return Ok(restore_ok());
        }
        if ac.is_some()
            && let Some(prev_ac) = snap.ac
        {
            ctx.power
                .write(*scheme, *subgroup, *setting, true, prev_ac)
                .map_err(err_platform)?;
        }
        if dc.is_some()
            && let Some(prev_dc) = snap.dc
        {
            ctx.power
                .write(*scheme, *subgroup, *setting, false, prev_dc)
                .map_err(err_platform)?;
        }
        Self::reactivate(ctx, *scheme).map_err(err_platform)?;
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 13. PowerActiveHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`PowerActiveHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerActiveSnapshot {
    pub previous: Guid,
}

/// Switches the active Windows power plan.
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerActiveHandler;

impl OperationHandler for PowerActiveHandler {
    fn kind(&self) -> &'static str {
        "powerActive"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::PowerActive { scheme } = op else {
            return format!("Invalid powerActive op: {}", op.op_kind_name());
        };
        format!("Active power plan: {scheme}")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::PowerActive { scheme } = op else {
            return eval_unknown("Invalid operation for PowerActiveHandler");
        };
        let active = match ctx.power.get_active() {
            Ok(a) => a,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        eval_of(
            active == *scheme,
            active.to_string(),
            scheme.to_string(),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::PowerActive { scheme } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        if !ctx.power.scheme_exists(*scheme).map_err(err_platform)? {
            return Err(missing_plan(*scheme));
        }
        let previous = ctx.power.get_active().map_err(err_platform)?;
        serialize_snapshot(&PowerActiveSnapshot { previous })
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
        let Operation::PowerActive { scheme } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        ctx.power.set_active(*scheme).map_err(err_platform)?;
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
        let Operation::PowerActive { scheme } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PowerActiveSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        // Only while the plan is still active: a plan the user picked since is their choice.
        if ctx.power.get_active().map_err(err_platform)? != *scheme {
            return Ok(restore_ok());
        }
        let target = if ctx
            .power
            .scheme_exists(snap.previous)
            .map_err(err_platform)?
        {
            snap.previous
        } else {
            PowerSchemes::BALANCED
        };
        ctx.power.set_active(target).map_err(err_platform)?;
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 14. HibernationHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`HibernationHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HibernationSnapshot {
    pub enabled: bool,
}

/// Enables or disables Windows hibernation (`powercfg /h`).
#[derive(Debug, Clone, Copy, Default)]
pub struct HibernationHandler;

impl HibernationHandler {
    fn on_off(enabled: bool) -> &'static str {
        if enabled { "on" } else { "off" }
    }
}

impl OperationHandler for HibernationHandler {
    fn kind(&self) -> &'static str {
        "hibernation"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::Hibernation { enabled } = op else {
            return format!("Invalid hibernation op: {}", op.op_kind_name());
        };
        format!("Hibernation {}", Self::on_off(*enabled))
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::Hibernation { enabled } = op else {
            return eval_unknown("Invalid operation for HibernationHandler");
        };
        let current = match ctx.power.hibernation_enabled() {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        eval_of(
            current == *enabled,
            Self::on_off(current),
            Self::on_off(*enabled),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::Hibernation { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let enabled = ctx.power.hibernation_enabled().map_err(err_platform)?;
        serialize_snapshot(&HibernationSnapshot { enabled })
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
        let Operation::Hibernation { enabled } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        ctx.power.set_hibernation(*enabled).map_err(err_platform)?;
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
        if !matches!(op, Operation::Hibernation { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: HibernationSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        // Already as it was needs no powercfg run, which would recreate or delete hiberfil.sys again.
        if ctx.power.hibernation_enabled().map_err(err_platform)? != snap.enabled {
            ctx.power
                .set_hibernation(snap.enabled)
                .map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}
