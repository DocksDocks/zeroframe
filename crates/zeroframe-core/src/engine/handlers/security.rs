//! Network policy, firewall, Defender, memory compression, and Windows Update pause handlers:
//! - `QosPolicyHandler` (`"qosPolicy"`)
//! - `FirewallRuleHandler` (`"firewallRule"`)
//! - `DefenderExclusionHandler` (`"defenderExclusion"`)
//! - `MemoryAgentHandler` (`"memoryAgent"`)
//! - `UpdatePauseHandler` (`"updatePause"`)

use super::registry::{RegistryHandler, parent_key};
use super::{
    applied_none, applied_with, deserialize_snapshot, eq_ignore_case, err_failed, err_platform,
    err_recorded, eval_not_applicable, eval_of, eval_unknown, restore_ok, restore_with,
    serialize_snapshot, why_unread, wrong_op,
};
use crate::catalog::Guardrails;
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, Operation, QosProtocol, RegHive, RegKind, RegNative, RegValue};
use crate::platform::{FirewallRule, PlatformContext, PlatformResult, QosPolicy};
use serde::{Deserialize, Serialize};

fn qos_protocol_display(protocol: QosProtocol) -> &'static str {
    match protocol {
        QosProtocol::Tcp => "Tcp",
        QosProtocol::Udp => "Udp",
        QosProtocol::Both => "Both",
    }
}

// ---------------------------------------------------------------------------
// 21. QosPolicyHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`QosPolicyHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QosPolicySnapshot {
    pub previous: Option<QosPolicy>,
}

/// Manages a Policy-based QoS DSCP rule.
#[derive(Debug, Clone, Copy, Default)]
pub struct QosPolicyHandler;

impl QosPolicyHandler {
    fn target(name: &str, app_path: &str, protocol: QosProtocol, dscp: u32) -> QosPolicy {
        QosPolicy {
            name: name.to_owned(),
            app_path: app_path.to_owned(),
            protocol,
            dscp,
        }
    }

    fn text(p: &QosPolicy) -> String {
        format!(
            "{} {} \u{2192} DSCP {}",
            p.app_path,
            qos_protocol_display(p.protocol),
            p.dscp
        )
    }
}

impl OperationHandler for QosPolicyHandler {
    fn kind(&self) -> &'static str {
        "qosPolicy"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::QosPolicy {
            name,
            app_path,
            protocol,
            dscp,
        } = op
        else {
            return format!("Invalid qosPolicy op: {}", op.op_kind_name());
        };
        format!(
            "QoS policy \"{name}\": {app_path} {} \u{2192} DSCP {dscp}",
            qos_protocol_display(*protocol)
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::QosPolicy {
            name,
            app_path,
            protocol,
            dscp,
        } = op
        else {
            return eval_unknown("Invalid operation for QosPolicyHandler");
        };
        let current = match ctx.qos.get(name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let target = Self::target(name, app_path, *protocol, *dscp);
        let satisfied = current.as_ref() == Some(&target);
        let current_text = current
            .as_ref()
            .map(Self::text)
            .unwrap_or_else(|| "none".to_string());
        eval_of(satisfied, current_text, Self::text(&target), None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::QosPolicy { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let previous = ctx.qos.get(name).map_err(err_platform)?;
        serialize_snapshot(&QosPolicySnapshot { previous })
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
        let Operation::QosPolicy {
            name,
            app_path,
            protocol,
            dscp,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        if ctx.qos.get(name).map_err(err_platform)?.is_some() {
            ctx.qos.remove(name).map_err(err_platform)?;
        }
        ctx.qos
            .create(&Self::target(name, app_path, *protocol, *dscp))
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
        let Operation::QosPolicy { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: QosPolicySnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if ctx.qos.get(name).map_err(err_platform)?.is_some() {
            ctx.qos.remove(name).map_err(err_platform)?;
        }
        if let Some(prev) = snap.previous {
            ctx.qos.create(&prev).map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 22. FirewallRuleHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`FirewallRuleHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirewallRuleSnapshot {
    /// The rule of that name before; `None` when there was none.
    pub previous: Option<FirewallRule>,
}

/// Manages Zeroframe's own outbound block firewall rule for a single Windows service.
#[derive(Debug, Clone, Copy, Default)]
pub struct FirewallRuleHandler;

impl FirewallRuleHandler {
    fn target(name: &str, display_name: &str, service: &str) -> FirewallRule {
        FirewallRule {
            name: name.to_owned(),
            display_name: display_name.to_owned(),
            service: service.to_owned(),
            outbound: true,
            block: true,
            enabled: true,
            profile: "Any".to_owned(),
            description: FirewallRule::ZEROFRAME_DESCRIPTION.to_owned(),
            other_conditions: false,
        }
    }

    fn text(r: &FirewallRule) -> String {
        let mut s = format!(
            "{} {} {}",
            if r.block { "block" } else { "allow" },
            r.service,
            if r.outbound { "outbound" } else { "inbound" }
        );
        if r.profile != "Any" {
            s.push_str(&format!(", on {}", r.profile));
        }
        if r.other_conditions {
            s.push_str(", other conditions");
        }
        if !r.enabled {
            s.push_str(", disabled");
        }
        s
    }
}

impl OperationHandler for FirewallRuleHandler {
    fn kind(&self) -> &'static str {
        "firewallRule"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::FirewallRule {
            display_name,
            service,
            ..
        } = op
        else {
            return format!("Invalid firewallRule op: {}", op.op_kind_name());
        };
        format!("Firewall rule \"{display_name}\": block {service} outbound")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::FirewallRule {
            name,
            display_name,
            service,
        } = op
        else {
            return eval_unknown("Invalid operation for FirewallRuleHandler");
        };
        let current = match ctx.firewall.get(name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let target = Self::target(name, display_name, service);
        // DisplayName and Description only label the rule, so ignore them when checking satisfaction.
        let blocks = current.as_ref().is_some_and(|c| {
            let mut normalized = c.clone();
            normalized.display_name = target.display_name.clone();
            normalized.description = target.description.clone();
            normalized == target
        });
        let current_text = current
            .as_ref()
            .map(Self::text)
            .unwrap_or_else(|| "none".to_string());
        eval_of(blocks, current_text, Self::text(&target), None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::FirewallRule { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let previous = ctx.firewall.get(name).map_err(err_platform)?;
        if previous.as_ref().is_some_and(|r| r.other_conditions) {
            return Err(err_failed(format!(
                "Firewall rule {name} also has conditions such as addresses or ports, which Zeroframe can't put back. Delete it in Windows Defender Firewall, then apply again."
            )));
        }
        serialize_snapshot(&FirewallRuleSnapshot { previous })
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
        let Operation::FirewallRule {
            name,
            display_name,
            service,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        if ctx.firewall.get(name).map_err(err_platform)?.is_some() {
            ctx.firewall.remove(name).map_err(err_platform)?;
        }
        ctx.firewall
            .create(&Self::target(name, display_name, service))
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
        let Operation::FirewallRule { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: FirewallRuleSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let current = ctx.firewall.get(name).map_err(err_platform)?;
        if current == snap.previous {
            return Ok(restore_ok());
        }
        if current.is_some() {
            ctx.firewall.remove(name).map_err(err_platform)?;
        }
        if let Some(prev) = snap.previous {
            ctx.firewall.create(&prev).map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 23. DefenderExclusionHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`DefenderExclusionHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefenderExclusionSnapshot {
    /// The folder, as Zeroframe adds it.
    pub path: String,
    /// Defender excluded the folder already, so undo leaves the exclusion.
    pub existed: bool,
}

/// Excludes the `"Riot Games"` folder VALORANT is installed in from Microsoft Defender Antivirus scans.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefenderExclusionHandler;

impl DefenderExclusionHandler {
    pub const VALORANT_UNINSTALL_KEY: &'static str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Riot Game valorant.live";
    /// `TPExclusions = 1` means tamper protection guards exclusions (managed by Intune / ConfigMgr).
    pub const DEFENDER_FEATURES_KEY: &'static str = r"SOFTWARE\Microsoft\Windows Defender\Features";

    fn listed(ctx: &PlatformContext, folder: &str) -> PlatformResult<Option<String>> {
        let paths = ctx.defender.get_paths()?;
        Ok(paths
            .into_iter()
            .find(|p| eq_ignore_case(p.trim_end_matches('\\'), folder)))
    }

    fn resolve(ctx: &PlatformContext) -> PlatformResult<(Option<String>, Option<String>)> {
        let raw = ctx.registry.get(
            RegHive::Hkcu,
            Self::VALORANT_UNINSTALL_KEY,
            "InstallLocation",
        )?;
        let location = match raw.and_then(|v| v.to_native().ok()) {
            Some(RegNative::String(s)) => s,
            _ => {
                return Ok((
                    None,
                    Some("VALORANT isn't installed for this account".to_string()),
                ));
            }
        };
        let install = location.trim().replace('/', "\\");
        let install = install.trim_end_matches('\\');
        if install.is_empty() {
            return Ok((
                None,
                Some("VALORANT isn't installed for this account".to_string()),
            ));
        }
        let parts: Vec<&str> = install.split('\\').collect();
        let at = parts
            .iter()
            .rposition(|p| eq_ignore_case(p, Guardrails::RIOT_GAMES_FOLDER));
        let Some(idx) = at.filter(|&i| i >= 1) else {
            return Ok((
                None,
                Some(format!(
                    "VALORANT is in {install}, not in a {} folder",
                    Guardrails::RIOT_GAMES_FOLDER
                )),
            ));
        };
        let folder = parts[..=idx].join("\\");
        if let Some(problem) = Guardrails::defender_exclusion_problem(&folder, install) {
            return Ok((None, Some(problem)));
        }
        Ok((Some(folder), None))
    }

    fn required(ctx: &PlatformContext) -> Result<String, HandlerError> {
        let (folder, why) = Self::resolve(ctx).map_err(err_platform)?;
        folder.ok_or_else(|| {
            err_failed(why.unwrap_or_else(|| "VALORANT folder could not be resolved".to_string()))
        })
    }
}

impl OperationHandler for DefenderExclusionHandler {
    fn kind(&self) -> &'static str {
        "defenderExclusion"
    }

    fn describe(&self, _op: &Operation) -> String {
        format!(
            "Defender exclusion: the {} folder VALORANT is in",
            Guardrails::RIOT_GAMES_FOLDER
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        if !matches!(op, Operation::DefenderExclusion { .. }) {
            return eval_unknown("Invalid operation for DefenderExclusionHandler");
        }
        match ctx
            .registry
            .get(RegHive::Hklm, Self::DEFENDER_FEATURES_KEY, "TPExclusions")
        {
            Ok(Some(val)) if matches!(val.to_native(), Ok(RegNative::Dword(1))) => {
                return eval_not_applicable("Your organization manages Defender's exclusions");
            }
            Ok(_) => {}
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        }
        let (folder, why) = match Self::resolve(ctx) {
            Ok(r) => r,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let Some(folder) = folder else {
            return eval_not_applicable(why.unwrap_or_default());
        };
        let excluded = match Self::listed(ctx, &folder) {
            Ok(v) => v.is_some(),
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        eval_of(
            excluded,
            if excluded {
                folder.as_str()
            } else {
                "not excluded"
            },
            folder.as_str(),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::DefenderExclusion { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let folder = Self::required(ctx)?;
        let existed = Self::listed(ctx, &folder).map_err(err_platform)?.is_some();
        serialize_snapshot(&DefenderExclusionSnapshot {
            path: folder,
            existed,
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
        if !matches!(op, Operation::DefenderExclusion { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let folder = Self::required(ctx)?;
        if Self::listed(ctx, &folder).map_err(err_platform)?.is_some() {
            return Ok(applied_none());
        }
        ctx.defender.add_path(&folder).map_err(err_platform)?;
        // Organization policy can keep local exclusions out (DisableLocalAdminMerge) without failing.
        if Self::listed(ctx, &folder).map_err(err_platform)?.is_none() {
            return Err(err_failed(format!(
                "Defender didn't keep the exclusion for {folder}."
            )));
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
        if !matches!(op, Operation::DefenderExclusion { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: DefenderExclusionSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if !snap.existed
            && let Some(listed) = Self::listed(ctx, &snap.path).map_err(err_platform)?
        {
            ctx.defender.remove_path(&listed).map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 24. MemoryAgentHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`MemoryAgentHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAgentSnapshot {
    pub memory_compression: bool,
}

/// Toggles Windows memory compression (`MMAgent`).
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryAgentHandler;

impl MemoryAgentHandler {
    fn compressed_note(ctx: &PlatformContext) -> Option<String> {
        let bytes = ctx.memory_agent.compressed_bytes().ok()??;
        const MIB: u64 = 1 << 20;
        const GIB: u64 = 1 << 30;
        if bytes >= GIB {
            let gb = bytes as f64 / GIB as f64;
            let rounded = format!("{gb:.1}");
            let trimmed = rounded.strip_suffix(".0").unwrap_or(&rounded);
            Some(format!("Compressed memory now: {trimmed} GB."))
        } else {
            Some(format!("Compressed memory now: {} MB.", bytes / MIB))
        }
    }
}

impl OperationHandler for MemoryAgentHandler {
    fn kind(&self) -> &'static str {
        "memoryAgent"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::MemoryAgent { memory_compression } = op else {
            return format!("Invalid memoryAgent op: {}", op.op_kind_name());
        };
        format!(
            "Memory compression {}",
            if *memory_compression { "on" } else { "off" }
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::MemoryAgent { memory_compression } = op else {
            return eval_unknown("Invalid operation for MemoryAgentHandler");
        };
        let current = match ctx.memory_agent.get_memory_compression() {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        eval_of(
            current == *memory_compression,
            if current { "on" } else { "off" },
            if *memory_compression { "on" } else { "off" },
            Self::compressed_note(ctx),
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::MemoryAgent { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let memory_compression = ctx
            .memory_agent
            .get_memory_compression()
            .map_err(err_platform)?;
        serialize_snapshot(&MemoryAgentSnapshot { memory_compression })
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
        let Operation::MemoryAgent { memory_compression } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        ctx.memory_agent
            .set_memory_compression(*memory_compression)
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
        if !matches!(op, Operation::MemoryAgent { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: MemoryAgentSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        ctx.memory_agent
            .set_memory_compression(snap.memory_compression)
            .map_err(err_platform)?;
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 25. UpdatePauseHandler
// ---------------------------------------------------------------------------

/// One Windows Update pause start-time value recorded in [`UpdatePauseSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseValue {
    pub name: String,
    /// The value was there when the session started: someone else's pause, never touched.
    pub existed: bool,
    /// The date Zeroframe wrote; `None` when it wrote nothing to this value.
    pub written: Option<String>,
    /// The date Capture chose for an absent value, so an apply killed before journaling what it
    /// wrote is still undone.
    #[serde(default)]
    pub planned: Option<String>,
}

/// Snapshot captured by [`UpdatePauseHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePauseSnapshot {
    pub values: Vec<PauseValue>,
    /// When the policy key didn't exist, its deepest ancestor that did, so undo prunes created keys.
    pub ancestor: Option<String>,
}

/// Temporarily pauses Windows Update for a game session via Policy CSP start dates without ever
/// overwriting an existing pause.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdatePauseHandler;

impl UpdatePauseHandler {
    pub const POLICY_KEY: &'static str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
    pub const QUALITY_VALUE: &'static str = "PauseQualityUpdatesStartTime";
    pub const FEATURE_VALUE: &'static str = "PauseFeatureUpdatesStartTime";

    /// The values the operation writes, quality updates' first.
    pub fn values(quality: bool, feature: bool) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(2);
        if quality {
            out.push(Self::QUALITY_VALUE);
        }
        if feature {
            out.push(Self::FEATURE_VALUE);
        }
        out
    }

    fn ours(value: &PauseValue) -> Option<&str> {
        value.written.as_deref().or(if value.existed {
            None
        } else {
            value.planned.as_deref()
        })
    }

    fn holds(current: &RegValue, written: &str) -> bool {
        current.kind == RegKind::String
            && matches!(current.to_native(), Ok(RegNative::String(ref text)) if text == written)
    }

    fn deepest_existing_ancestor(ctx: &PlatformContext) -> PlatformResult<String> {
        let mut current = parent_key(Self::POLICY_KEY);
        while !current.is_empty() {
            if ctx.registry.key_exists(RegHive::Hklm, current)? {
                return Ok(current.to_string());
            }
            current = parent_key(current);
        }
        Ok(String::new())
    }
}

impl OperationHandler for UpdatePauseHandler {
    fn kind(&self) -> &'static str {
        "updatePause"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::UpdatePause { quality, feature } = op else {
            return format!("Invalid updatePause op: {}", op.op_kind_name());
        };
        let kind_label = if *quality && *feature {
            "quality and feature updates"
        } else if *quality {
            "quality updates"
        } else {
            "feature updates"
        };
        format!("Windows Update: {kind_label} paused for the game session")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::UpdatePause { quality, feature } = op else {
            return eval_unknown("Invalid operation for UpdatePauseHandler");
        };
        let names = Self::values(*quality, *feature);
        if names.is_empty() {
            return eval_not_applicable("Nothing to pause");
        }
        let mut current = Vec::with_capacity(names.len());
        for name in names {
            match ctx.registry.get(RegHive::Hklm, Self::POLICY_KEY, name) {
                Ok(val) => current.push((name, val)),
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        }
        let satisfied = current.iter().all(|(_, v)| v.is_some());
        let current_text = current
            .iter()
            .map(|(n, v)| {
                let shown = v
                    .as_ref()
                    .map(RegValue::display)
                    .unwrap_or_else(|| "(absent)".to_string());
                format!("{n} = {shown}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        eval_of(satisfied, current_text, "paused from today", None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::UpdatePause { quality, feature } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let today = clock.today_local().to_string();
        let mut values = Vec::new();
        for name in Self::values(*quality, *feature) {
            let existing = ctx
                .registry
                .get(RegHive::Hklm, Self::POLICY_KEY, name)
                .map_err(err_platform)?;
            if existing.is_none() {
                values.push(PauseValue {
                    name: name.to_owned(),
                    existed: false,
                    written: None,
                    planned: Some(today.clone()),
                });
            } else {
                values.push(PauseValue {
                    name: name.to_owned(),
                    existed: true,
                    written: None,
                    planned: None,
                });
            }
        }
        let ancestor = if ctx
            .registry
            .key_exists(RegHive::Hklm, Self::POLICY_KEY)
            .map_err(err_platform)?
        {
            None
        } else {
            Some(Self::deepest_existing_ancestor(ctx).map_err(err_platform)?)
        };
        serialize_snapshot(&UpdatePauseSnapshot { values, ancestor })
    }

    fn apply(
        &self,
        op: &Operation,
        captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        mut writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        if !matches!(op, Operation::UpdatePause { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let mut snap: UpdatePauseSnapshot = deserialize_snapshot(
            captured_snapshot,
            "The Windows Update pause's journal entry has no snapshot.",
        )?;
        for i in 0..snap.values.len() {
            let Some(planned) = snap.values[i].planned.clone() else {
                continue;
            };
            let name = snap.values[i].name.clone();
            if ctx
                .registry
                .get(RegHive::Hklm, Self::POLICY_KEY, &name)
                .map_err(err_platform)?
                .is_some()
            {
                // Set by someone since Capture: theirs, so undo leaves it.
                snap.values[i].planned = None;
                continue;
            }
            if let Err(err) = ctx.registry.set(
                RegHive::Hklm,
                Self::POLICY_KEY,
                &name,
                &RegValue::string(&planned),
            ) {
                let partial = serialize_snapshot(&snap)?;
                return Err(err_recorded(err.to_string(), Some(partial)));
            }
            snap.values[i].written = Some(planned);
            if let Some(w) = writes.as_deref_mut() {
                w.wrote(&name);
            }
        }
        let updated = serialize_snapshot(&snap)?;
        Ok(applied_with(Some(updated), false))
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
        if !matches!(op, Operation::UpdatePause { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: UpdatePauseSnapshot = deserialize_snapshot(
            snapshot,
            "The Windows Update pause's journal entry has no snapshot.",
        )?;
        let mut changed = Vec::new();
        for value in &snap.values {
            let Some(date) = Self::ours(value) else {
                continue;
            };
            match ctx
                .registry
                .get(RegHive::Hklm, Self::POLICY_KEY, &value.name)
                .map_err(err_platform)?
            {
                None => {}
                Some(ref current) if Self::holds(current, date) => {
                    ctx.registry
                        .delete(RegHive::Hklm, Self::POLICY_KEY, &value.name)
                        .map_err(err_platform)?;
                }
                Some(_) if value.written.is_some() => {
                    changed.push(value.name.clone());
                }
                Some(_) => {}
            }
            if let Some(w) = writes.as_deref_mut() {
                w.undid(&value.name);
            }
        }
        if let Some(ref ancestor) = snap.ancestor {
            RegistryHandler::prune_created_keys(
                ctx.registry.as_ref(),
                RegHive::Hklm,
                Self::POLICY_KEY,
                ancestor,
            )
            .map_err(err_platform)?;
        }
        if let Some(w) = writes {
            for value in &snap.values {
                w.undid(RegistryWrites::keys_of(&value.name));
            }
        }
        if changed.is_empty() {
            Ok(restore_ok())
        } else {
            Ok(restore_with(
                false,
                Some(format!(
                    "{} changed since; left as it is.",
                    changed.join(" and ")
                )),
                None,
            ))
        }
    }

    fn is_still_ours(&self, _op: &Operation, snapshot: &str, ctx: &PlatformContext) -> bool {
        let Ok(snap) = deserialize_snapshot::<UpdatePauseSnapshot>(
            snapshot,
            "The Windows Update pause's journal entry has no snapshot.",
        ) else {
            return false;
        };
        snap.values.iter().any(|v| {
            let Some(date) = Self::ours(v) else {
                return false;
            };
            matches!(
                ctx.registry.get(RegHive::Hklm, Self::POLICY_KEY, &v.name),
                Ok(Some(ref cur)) if Self::holds(cur, date)
            )
        })
    }
}
