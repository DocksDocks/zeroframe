//! All 28 operation handlers for the Zeroframe tweak engine.
//!
//! Faithful Rust port of `Zeroframe.Core/Engine/Handlers/*.cs`. Every snapshot struct preserves
//! the exact camelCase JSON field layout (including explicit `null` values and backward-compatible
//! `#[serde(default)]` attributes on fields added in later C# releases) so existing C# SQLite v8
//! journals deserialize cleanly and undo seamlessly.

pub mod apps;
pub mod devices;
pub mod files_and_gpu;
pub mod power;
pub mod registry;
pub mod security;
pub mod services;

pub use apps::{AppxRemoveHandler, AppxSnapshot, OneDriveHandler, OneDriveSnapshot};
pub use devices::{
    DevicePowerHandler, DevicePowerSnapshot, DeviceWas, DisplayRefreshHandler,
    DisplayRefreshSnapshot, DisplayRefreshState, MsiDeviceState, MsiModeHandler, MsiModeSnapshot,
    NetAdapterPropertyHandler, NetAdapterPropertySnapshot, PnpDeviceHandler, PnpDeviceSnapshot,
    PointerHandler, PointerSnapshot,
};
pub use files_and_gpu::{
    CatalogRecord, DriverPackage, DriverUpdateHandler, DriverUpdateSnapshot, IniHandler,
    IniSnapshot, InstalledDriver, NvidiaSettingHandler, NvidiaSettingSnapshot, OfferRecord,
};
pub use power::{
    HibernationHandler, HibernationSnapshot, PowerActiveHandler, PowerActiveSnapshot,
    PowerPlanHandler, PowerPlanSnapshot, PowerSchemes, PowerSettingHandler, PowerSettingSnapshot,
};
pub use registry::{
    DirectXGlobalSettingHandler, DirectXGlobalSettingSnapshot, RegistryFlagsHandler,
    RegistryFlagsSnapshot, RegistryHandler, RegistrySnapshot, SettingsPageVisibilityHandler,
    SettingsPageVisibilitySnapshot,
};
pub use security::{
    DefenderExclusionHandler, DefenderExclusionSnapshot, FirewallRuleHandler, FirewallRuleSnapshot,
    MemoryAgentHandler, MemoryAgentSnapshot, PauseValue, QosPolicyHandler, QosPolicySnapshot,
    UpdatePauseHandler, UpdatePauseSnapshot,
};
pub use services::{
    OptionalFeatureHandler, OptionalFeatureSnapshot, ScheduledTaskHandler, ScheduledTaskSnapshot,
    ServiceHandler, ServiceSnapshot, ServiceStopHandler, ServiceStopSnapshot,
};

use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RestoreCheckpoint, RestoreOutcome,
};
use crate::platform::{PlatformContext, PlatformError};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Registers all 28 built-in operation handlers in the same order as C# `HandlerSet.CreateDefault`.
pub fn register_all() -> Vec<Box<dyn OperationHandler>> {
    vec![
        Box::new(RegistryHandler),
        Box::new(ServiceHandler),
        Box::new(ScheduledTaskHandler),
        Box::new(AppxRemoveHandler),
        Box::new(OptionalFeatureHandler),
        Box::new(PowerPlanHandler),
        Box::new(PowerSettingHandler),
        Box::new(PowerActiveHandler),
        Box::new(NetAdapterPropertyHandler),
        Box::new(DevicePowerHandler),
        Box::new(SettingsPageVisibilityHandler),
        Box::new(RegistryFlagsHandler),
        Box::new(DirectXGlobalSettingHandler),
        Box::new(PointerHandler),
        Box::new(QosPolicyHandler),
        Box::new(MemoryAgentHandler),
        Box::new(IniHandler),
        Box::new(NvidiaSettingHandler),
        Box::new(MsiModeHandler),
        Box::new(DisplayRefreshHandler),
        Box::new(HibernationHandler),
        Box::new(FirewallRuleHandler),
        Box::new(DefenderExclusionHandler),
        Box::new(OneDriveHandler),
        Box::new(DriverUpdateHandler),
        Box::new(ServiceStopHandler),
        Box::new(PnpDeviceHandler),
        Box::new(UpdatePauseHandler),
    ]
}

// ---------------------------------------------------------------------------
// Shared internal helpers used across handler submodules
// ---------------------------------------------------------------------------

pub(crate) fn eval_of(
    satisfied: bool,
    current: impl Into<String>,
    target: impl Into<String>,
    note: Option<String>,
) -> OpEval {
    OpEval::of(satisfied, current, target, note)
}

pub(crate) fn eval_not_applicable(reason: impl Into<String>) -> OpEval {
    OpEval::not_applicable(reason)
}

pub(crate) fn eval_unknown(reason: impl Into<String>) -> OpEval {
    OpEval::unknown(reason)
}

pub(crate) fn why_unread(err: &PlatformError, _ctx: &PlatformContext) -> String {
    match err {
        PlatformError::PermissionDenied(_) => "Needs admin to read".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn applied_none() -> AppliedChange {
    AppliedChange::simple()
}

pub(crate) fn applied_with(snapshot: Option<String>, restart_needed: bool) -> AppliedChange {
    AppliedChange::new(snapshot, restart_needed)
}

pub(crate) fn restore_ok() -> RestoreOutcome {
    RestoreOutcome::restored()
}

pub(crate) fn restore_with(
    restart_needed: bool,
    kept: Option<String>,
    snapshot: Option<String>,
) -> RestoreOutcome {
    RestoreOutcome {
        restart_needed,
        kept,
        snapshot,
    }
}

pub(crate) fn err_failed(msg: impl Into<String>) -> HandlerError {
    HandlerError::fatal(msg)
}

pub(crate) fn err_skipped(msg: impl Into<String>) -> HandlerError {
    HandlerError::skipped(msg)
}

pub(crate) fn err_recorded(msg: impl Into<String>, snapshot: Option<String>) -> HandlerError {
    HandlerError::recorded(msg, snapshot)
}

pub(crate) fn err_permission(msg: impl Into<String>) -> HandlerError {
    HandlerError::fatal(msg)
}

pub(crate) fn err_platform(err: PlatformError) -> HandlerError {
    HandlerError::from(err)
}

pub(crate) fn serialize_snapshot<T: Serialize>(value: &T) -> Result<String, HandlerError> {
    serde_json::to_string(value)
        .map_err(|e| err_failed(format!("Failed to serialize snapshot: {e}")))
}

pub(crate) fn deserialize_snapshot<T: DeserializeOwned>(
    json: &str,
    missing_msg: &str,
) -> Result<T, HandlerError> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Err(err_failed(missing_msg));
    }
    serde_json::from_str(trimmed).map_err(|e| err_failed(format!("{missing_msg} ({e})")))
}

pub(crate) fn save_checkpoint(
    checkpoint: Option<&mut dyn RestoreCheckpoint>,
    snapshot_json: String,
) -> Result<(), HandlerError> {
    let cp = checkpoint
        .ok_or_else(|| err_failed("The restore checkpoint is not bound to a journal entry."))?;
    cp.save(&snapshot_json).map_err(err_failed)
}

pub(crate) fn wrong_op(expected: &str, op: &crate::model::Operation) -> HandlerError {
    err_failed(format!(
        "Handler for '{expected}' received operation '{}'.",
        op.op_kind_name()
    ))
}

/// Unicode-aware case-insensitive equality matching .NET `StringComparison.OrdinalIgnoreCase` for ASCII
/// and falling back to lowercase comparison for non-ASCII strings.
pub(crate) fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        DriverSource, Guid, NvidiaAppTarget, NvidiaReplacedValue, Operation, RegKind, RegValue,
        ServiceStart, UtcTime,
    };
    use crate::platform::NvidiaAppSafety;
    use std::collections::HashSet;

    #[test]
    fn register_all_contains_all_28_distinct_handlers_with_expected_flags() {
        let handlers = register_all();
        assert_eq!(handlers.len(), 28);
        let kinds: HashSet<&'static str> = handlers.iter().map(|h| h.kind()).collect();
        assert_eq!(kinds.len(), 28);

        let expected = [
            "registry",
            "service",
            "scheduledTask",
            "appxRemove",
            "optionalFeature",
            "powerPlan",
            "powerSetting",
            "powerActive",
            "netAdapterProperty",
            "devicePower",
            "settingsPageVisibility",
            "registryFlags",
            "directxGlobalSetting",
            "pointer",
            "qosPolicy",
            "memoryAgent",
            "ini",
            "nvidiaSetting",
            "msiMode",
            "displayRefresh",
            "hibernation",
            "firewallRule",
            "defenderExclusion",
            "oneDriveUninstall",
            "driverUpdate",
            "serviceStop",
            "pnpDevice",
            "updatePause",
        ];
        for kind in expected {
            assert!(kinds.contains(kind), "missing handler for {kind}");
        }

        let install_kinds: Vec<&str> = handlers
            .iter()
            .filter(|h| h.is_install_operation())
            .map(|h| h.kind())
            .collect();
        assert_eq!(install_kinds, vec!["driverUpdate"]);

        let replayable_kinds: Vec<&str> = handlers
            .iter()
            .filter(|h| h.is_replayable())
            .map(|h| h.kind())
            .collect();
        assert_eq!(replayable_kinds, vec!["powerPlan"]);

        let nv = NvidiaSettingHandler;
        let plain_nv = Operation::NvidiaSetting {
            app: Some("VALORANT-Win64-Shipping.exe".into()),
            setting: "VSYNCMODE".into(),
            value: "FORCEOFF".into(),
            also_done: Vec::new(),
            replaces: None,
        };
        assert!(!nv.journals_in_session(&plain_nv));

        let fix_nv = Operation::NvidiaSetting {
            app: Some("VALORANT-Win64-Shipping.exe".into()),
            setting: "PS_SHADERDISKCACHE".into(),
            value: "ON".into(),
            also_done: Vec::new(),
            replaces: Some(NvidiaReplacedValue {
                target: NvidiaAppTarget {
                    profile: "Valorant".into(),
                    profile_predefined: true,
                    bindings: "VALORANT-WIN64-SHIPPING.EXE:1".into(),
                    version: NvidiaAppSafety::BINDING_IDENTITY_VERSION,
                },
                value: "OFF".into(),
            }),
        };
        assert!(nv.journals_in_session(&fix_nv));
    }

    #[test]
    fn snapshots_serialize_explicit_nulls_and_deserialize_legacy_csharp_v8_json() {
        // RegistrySnapshot writes explicit nulls.
        let reg_snap = RegistrySnapshot {
            previous: None,
            existing_ancestor: None,
        };
        let reg_val = serde_json::to_value(&reg_snap).unwrap();
        assert!(reg_val.get("previous").is_some_and(|v| v.is_null()));
        assert!(reg_val.get("existingAncestor").is_some_and(|v| v.is_null()));

        // Legacy ServiceSnapshot without dependents field.
        let svc: ServiceSnapshot =
            serde_json::from_str(r#"{"start":"manual","running":true}"#).unwrap();
        assert_eq!(svc.start, Some(ServiceStart::Manual));
        assert!(svc.running);
        assert_eq!(svc.dependents, None);

        // Legacy DisplayRefreshState without targetHz.
        let disp: DisplayRefreshSnapshot = serde_json::from_str(
            r#"{"displays":[{"id":"mon1","name":"DELL","width":1920,"height":1080,"hz":60}]}"#,
        )
        .unwrap();
        assert_eq!(disp.displays[0].target_hz, 0);

        // Legacy NvidiaSettingSnapshot without noWrite or target, and legacy target without bindings/version.
        let nv_legacy: NvidiaSettingSnapshot = serde_json::from_str(
            r#"{"userValue":null,"target":{"profile":"Valorant","profilePredefined":true}}"#,
        )
        .unwrap();
        assert!(!nv_legacy.no_write);
        assert_eq!(nv_legacy.target.as_ref().unwrap().bindings, "");
        assert_eq!(nv_legacy.target.as_ref().unwrap().version, 0);

        // Legacy PowerPlanSnapshot without activeBefore/token.
        let pp: PowerPlanSnapshot = serde_json::from_str(r#"{"existed":false}"#).unwrap();
        assert!(!pp.existed);
        assert_eq!(pp.active_before, None);
        assert_eq!(pp.token, None);

        // Legacy PowerSettingSnapshot without plan.
        let ps: PowerSettingSnapshot = serde_json::from_str(r#"{"ac":100,"dc":null}"#).unwrap();
        assert_eq!(ps.ac, Some(100));
        assert_eq!(ps.dc, None);
        assert_eq!(ps.plan, None);

        // Legacy UpdatePauseSnapshot without planned.
        let up: UpdatePauseSnapshot = serde_json::from_str(
            r#"{"values":[{"name":"PauseQualityUpdatesStartTime","existed":false,"written":"2026-10-28"}],"ancestor":null}"#,
        )
        .unwrap();
        assert_eq!(up.values[0].planned, None);

        // Legacy DriverUpdateSnapshot without newer fields.
        let drv: DriverUpdateSnapshot = serde_json::from_str(
            r#"{
              "instanceId": "PCI\\VEN_1022&DEV_1486\\0",
              "previous": {
                "publishedName": "oem1.inf",
                "packageId": "amdpsp.inf_amd64_1234",
                "originalInf": "amdpsp.inf",
                "version": "5.16.0.0",
                "date": "2022-01-01",
                "provider": "Advanced Micro Devices Inc."
              },
              "storeBefore": ["amdpsp.inf_amd64_1234"],
              "offer": {
                "updateId": "u-1",
                "revision": 1,
                "title": "AMD PSP",
                "hardwareId": "PCI\\VEN_1022&DEV_1486",
                "provider": "Advanced Micro Devices Inc.",
                "date": "2024-01-01"
              },
              "exportInf": null,
              "at": "2026-10-28T14:25:01.0000000+00:00"
            }"#,
        )
        .unwrap();
        assert_eq!(drv.source, DriverSource::WindowsUpdate);
        assert!(!drv.kept_on_undo);
        assert!(drv.export_manifest.is_none());
        assert!(drv.undone.is_none());
        assert_eq!(
            drv.at,
            UtcTime::parse_iso8601("2026-10-28T14:25:01Z").unwrap()
        );

        // Ensure explicit nulls are emitted on serialization for DriverUpdateSnapshot too.
        let drv_val = serde_json::to_value(&drv).unwrap();
        assert!(drv_val.get("exportManifest").is_some_and(|v| v.is_null()));
        assert!(drv_val.get("undone").is_some_and(|v| v.is_null()));
        assert!(drv_val.get("installed").is_some_and(|v| v.is_null()));

        // Verify RegistryFlagsSnapshot with RegValue round-trip.
        let flags = RegistryFlagsSnapshot {
            previous: Some(RegValue::new(
                RegKind::Binary,
                serde_json::json!("90120780"),
            )),
            existing_ancestor: None,
        };
        let back: RegistryFlagsSnapshot =
            serde_json::from_str(&serde_json::to_string(&flags).unwrap()).unwrap();
        assert_eq!(back, flags);

        // Verify PowerActiveSnapshot GUID formatting.
        let active = PowerActiveSnapshot {
            previous: Guid::parse_const("381b4222-f694-41f0-9685-ff5bb260df2e"),
        };
        assert_eq!(
            serde_json::to_string(&active).unwrap(),
            r#"{"previous":"381b4222-f694-41f0-9685-ff5bb260df2e"}"#
        );
    }
}
