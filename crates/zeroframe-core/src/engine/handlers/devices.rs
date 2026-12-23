//! Device, display, network adapter, MSI interrupt, and pointer handlers:
//! - `NetAdapterPropertyHandler` (`"netAdapterProperty"`)
//! - `DevicePowerHandler` (`"devicePower"`)
//! - `MsiModeHandler` (`"msiMode"`)
//! - `PnpDeviceHandler` (`"pnpDevice"`)
//! - `DisplayRefreshHandler` (`"displayRefresh"`)
//! - `PointerHandler` (`"pointer"`)

use super::{
    applied_none, applied_with, deserialize_snapshot, eq_ignore_case, err_failed, err_platform,
    err_recorded, eval_not_applicable, eval_of, eval_unknown, restore_ok, serialize_snapshot,
    why_unread, wrong_op,
};
use crate::catalog::Guardrails;
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, Duration, Guid, MsiKeys, MsiStatus, Operation, UtcTime};
use crate::platform::{
    ActiveDisplay, DeviceNodeState, NetAdapterProperty, NetAdapters, PciDevice, PciDevices,
    PlatformContext, PlatformResult, PointerState,
};
use crate::scan::interrupt_audit::classify_pci_device;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

// ---------------------------------------------------------------------------
// 15. NetAdapterPropertyHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`NetAdapterPropertyHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetAdapterPropertySnapshot {
    /// Adapter name -> value before the change (`None` when unset).
    pub previous: BTreeMap<String, Option<String>>,
}

/// Sets a standardized advanced property keyword on physical network adapters.
#[derive(Debug, Clone, Copy, Default)]
pub struct NetAdapterPropertyHandler;

impl NetAdapterPropertyHandler {
    /// Adapters that expose the keyword and accept the target value.
    pub fn targets(
        adapters: &dyn NetAdapters,
        adapter_filter: Option<&str>,
        keyword: &str,
        value: &str,
    ) -> PlatformResult<Vec<NetAdapterProperty>> {
        let all = adapters.get(keyword)?;
        Ok(all
            .into_iter()
            .filter(|p| adapter_filter.is_none_or(|a| eq_ignore_case(&p.adapter, a)))
            .filter(|p| p.valid_values.is_empty() || p.valid_values.iter().any(|v| v == value))
            .collect())
    }

    /// Adapters `apply` sets the value on: those that take it and don't have it already.
    pub fn changed(
        adapters: &dyn NetAdapters,
        adapter_filter: Option<&str>,
        keyword: &str,
        value: &str,
    ) -> PlatformResult<Vec<NetAdapterProperty>> {
        Ok(Self::targets(adapters, adapter_filter, keyword, value)?
            .into_iter()
            .filter(|p| p.value.as_deref() != Some(value))
            .collect())
    }
}

impl OperationHandler for NetAdapterPropertyHandler {
    fn kind(&self) -> &'static str {
        "netAdapterProperty"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::NetAdapterProperty {
            adapter,
            keyword,
            value,
        } = op
        else {
            return format!("Invalid netAdapterProperty op: {}", op.op_kind_name());
        };
        match adapter {
            Some(a) => format!("Network adapter property {keyword} = {value} on {a}"),
            None => format!("Network adapter property {keyword} = {value}"),
        }
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::NetAdapterProperty {
            adapter,
            keyword,
            value,
        } = op
        else {
            return eval_unknown("Invalid operation for NetAdapterPropertyHandler");
        };
        let targets = match Self::targets(
            ctx.net_adapters.as_ref(),
            adapter.as_deref(),
            keyword,
            value,
        ) {
            Ok(t) => t,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if targets.is_empty() {
            return eval_not_applicable("No adapter supports this setting");
        }
        let satisfied = targets
            .iter()
            .all(|p| p.value.as_deref() == Some(value.as_str()));
        let current = targets
            .iter()
            .map(|p| format!("{}: {}", p.adapter, p.value.as_deref().unwrap_or("(unset)")))
            .collect::<Vec<_>>()
            .join(", ");
        eval_of(satisfied, current, value.as_str(), None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::NetAdapterProperty {
            adapter,
            keyword,
            value,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let targets = Self::targets(
            ctx.net_adapters.as_ref(),
            adapter.as_deref(),
            keyword,
            value,
        )
        .map_err(err_platform)?;
        let mut previous = BTreeMap::new();
        for prop in targets {
            previous.insert(prop.adapter, prop.value);
        }
        serialize_snapshot(&NetAdapterPropertySnapshot { previous })
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        mut writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::NetAdapterProperty {
            adapter,
            keyword,
            value,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let to_change = Self::changed(
            ctx.net_adapters.as_ref(),
            adapter.as_deref(),
            keyword,
            value,
        )
        .map_err(err_platform)?;
        for property in to_change {
            ctx.net_adapters
                .set(&property.adapter, keyword, value)
                .map_err(err_platform)?;
            if let Some(w) = writes.as_deref_mut() {
                w.wrote(&property.adapter);
                // Undo can only write the driver's default where no value was.
                if property.value.is_none() {
                    w.inexact(&property.adapter);
                }
            }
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
        let Operation::NetAdapterProperty { keyword, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: NetAdapterPropertySnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let present_list = ctx.net_adapters.get(keyword).map_err(err_platform)?;
        let present: HashMap<&str, &NetAdapterProperty> = present_list
            .iter()
            .map(|p| (p.adapter.as_str(), p))
            .collect();
        for (adapter, previous) in &snap.previous {
            let Some(&property) = present.get(adapter.as_str()) else {
                continue;
            };
            // An unset value meant the driver used its default. Older journals recorded unset as "".
            if previous.as_deref().is_none_or(str::is_empty) {
                if property.value.is_none() {
                    if let Some(w) = writes.as_deref_mut() {
                        w.undid(adapter);
                    }
                } else if let Some(ref fallback) = property.default
                    && property.value.as_deref() != Some(fallback.as_str())
                {
                    ctx.net_adapters
                        .set(adapter, keyword, fallback)
                        .map_err(err_platform)?;
                }
                continue;
            }
            let prev_str = previous.as_deref().expect("checked non-empty");
            if property.value.as_deref() != Some(prev_str) {
                ctx.net_adapters
                    .set(adapter, keyword, prev_str)
                    .map_err(err_platform)?;
            }
            if let Some(w) = writes.as_deref_mut() {
                w.undid(adapter);
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 16. DevicePowerHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`DevicePowerHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePowerSnapshot {
    /// Devices that were allowed to power off.
    pub enabled: Vec<String>,
}

/// Clears "Allow the computer to turn off this device to save power" on all devices exposing it.
#[derive(Debug, Clone, Copy, Default)]
pub struct DevicePowerHandler;

impl OperationHandler for DevicePowerHandler {
    fn kind(&self) -> &'static str {
        "devicePower"
    }

    fn describe(&self, _op: &Operation) -> String {
        "Clear \"Allow the computer to turn off this device\" on all devices".to_string()
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        if !matches!(op, Operation::DevicePower) {
            return eval_unknown("Invalid operation for DevicePowerHandler");
        }
        let devices = match ctx.device_power.list() {
            Ok(d) => d,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if devices.is_empty() {
            return eval_not_applicable("No device exposes the setting");
        }
        let enabled = devices.iter().filter(|d| d.enabled).count();
        eval_of(
            enabled == 0,
            format!("{enabled} of {} devices can power off", devices.len()),
            "0 devices can power off",
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::DevicePower) {
            return Err(wrong_op(self.kind(), op));
        }
        let enabled = ctx
            .device_power
            .list()
            .map_err(err_platform)?
            .into_iter()
            .filter(|d| d.enabled)
            .map(|d| d.instance_name)
            .collect();
        serialize_snapshot(&DevicePowerSnapshot { enabled })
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
        if !matches!(op, Operation::DevicePower) {
            return Err(wrong_op(self.kind(), op));
        }
        for device in ctx
            .device_power
            .list()
            .map_err(err_platform)?
            .into_iter()
            .filter(|d| d.enabled)
        {
            ctx.device_power
                .set(&device.instance_name, false)
                .map_err(err_platform)?;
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
        if !matches!(op, Operation::DevicePower) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: DevicePowerSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let present: HashSet<String> = ctx
            .device_power
            .list()
            .map_err(err_platform)?
            .into_iter()
            .map(|d| d.instance_name.to_lowercase())
            .collect();
        for instance in &snap.enabled {
            if present.contains(&instance.to_lowercase()) {
                ctx.device_power.set(instance, true).map_err(err_platform)?;
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 17. MsiModeHandler
// ---------------------------------------------------------------------------

/// Per-device prior MSI state captured in [`MsiModeSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MsiDeviceState {
    pub instance_id: String,
    /// The value before the change; `None` when absent.
    pub msi_supported: Option<u32>,
    /// The deepest MSI key that existed, so undo deletes only the keys the change created.
    pub keys: MsiKeys,
}

/// Snapshot captured by [`MsiModeHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MsiModeSnapshot {
    pub devices: Vec<MsiDeviceState>,
    /// When the snapshot was taken, just before the change.
    pub at: UtcTime,
}

/// Enables message-signaled interrupts (`MSISupported = 1`) for eligible display, network, audio,
/// and USB PCI devices whose driver never set `MSISupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MsiModeHandler;

impl MsiModeHandler {
    /// How long after the snapshot the change may still write its keys.
    const APPLY_TIME: Duration = Duration::from_secs(60);

    const UNDO_ADVICE: &'static str = "undo it (zeroframe revert --all --tweak devices.msi-mode), leave it out (zeroframe select --exclude devices.msi-mode) and restart";

    // Device Manager codes (cfg.h) for stopped/waiting devices (not driver failures).
    const STOPPED_CODES: &'static [u32] = &[14, 21, 22, 29, 32, 44, 45, 46, 47, 51, 53, 55, 56];
    // Codes where the driver never started the device, so MSI cannot be the cause.
    const NOT_LOADED_CODES: &'static [u32] =
        &[1, 18, 19, 28, 31, 37, 38, 39, 40, 41, 48, 49, 50, 52];

    fn msi_capable(d: &PciDevice) -> bool {
        Guardrails::msi_problem(d.class_code).is_none() && d.supports.supports_msi()
    }

    fn failing(d: &PciDevice) -> bool {
        d.problem
            .is_some_and(|code| !Self::STOPPED_CODES.contains(&code))
    }

    fn failed_with_msi(d: &PciDevice) -> bool {
        d.msi_supported == Some(1)
            && Self::msi_capable(d)
            && Self::failing(d)
            && d.problem
                .is_some_and(|code| !Self::NOT_LOADED_CODES.contains(&code))
    }

    /// The devices the op switches: those whose driver never set `MSISupported`, and which may get it.
    pub fn targets(devices: &dyn PciDevices) -> PlatformResult<Vec<PciDevice>> {
        Ok(devices
            .list()?
            .into_iter()
            .filter(|d| classify_pci_device(d).0 == MsiStatus::Switchable)
            .collect())
    }

    /// Groups identical names in first-seen order (`"Name (2)"` when repeated).
    fn format_names(names: &[String]) -> String {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for name in names {
            if let Some((_, count)) = counts.iter_mut().find(|(n, _)| *n == name.as_str()) {
                *count += 1;
            } else {
                counts.push((name.as_str(), 1));
            }
        }
        counts
            .into_iter()
            .map(|(name, count)| {
                if count > 1 {
                    format!("{name} ({count})")
                } else {
                    name.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl OperationHandler for MsiModeHandler {
    fn kind(&self) -> &'static str {
        "msiMode"
    }

    fn describe(&self, _op: &Operation) -> String {
        "MSI mode on for display, network, audio and USB devices whose driver never set it"
            .to_string()
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        if !matches!(op, Operation::MsiMode) {
            return eval_unknown("Invalid operation for MsiModeHandler");
        }
        let all_devices = match ctx.pci_devices.list() {
            Ok(d) => d,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let classified: Vec<(PciDevice, MsiStatus)> = all_devices
            .into_iter()
            .map(|d| {
                let (status, _) = classify_pci_device(&d);
                (d, status)
            })
            .collect();

        let on: Vec<&PciDevice> = classified
            .iter()
            .filter(|(d, s)| *s == MsiStatus::On && Self::msi_capable(d))
            .map(|(d, _)| d)
            .collect();
        let switchable: Vec<String> = classified
            .iter()
            .filter(|(_, s)| *s == MsiStatus::Switchable)
            .map(|(d, _)| d.name.clone())
            .collect();
        let driver_off: Vec<String> = classified
            .iter()
            .filter(|(_, s)| *s == MsiStatus::DriverOff)
            .map(|(d, _)| d.name.clone())
            .collect();
        let not_running: Vec<String> = classified
            .iter()
            .filter(|(d, s)| {
                if *s != MsiStatus::NotRunning {
                    return false;
                }
                let mut probe = d.clone();
                probe.problem = None;
                classify_pci_device(&probe).0 == MsiStatus::Switchable
            })
            .map(|(d, _)| d.name.clone())
            .collect();
        let failing: Vec<String> = on
            .iter()
            .filter(|d| Self::failed_with_msi(d))
            .map(|d| format!("{} (code {})", d.name, d.problem.unwrap_or(0)))
            .collect();

        let mut notes = Vec::new();
        if !failing.is_empty() {
            notes.push(format!(
                "Not working with MSI set: {}. If this tweak set it, {}",
                Self::format_names(&failing),
                Self::UNDO_ADVICE
            ));
        }
        if !driver_off.is_empty() {
            notes.push(format!(
                "Left alone, because their driver turns MSI off: {}",
                Self::format_names(&driver_off)
            ));
        }
        if !not_running.is_empty() {
            notes.push(format!(
                "Left alone while disabled or not working: {}",
                Self::format_names(&not_running)
            ));
        }
        let note = if notes.is_empty() {
            None
        } else {
            Some(notes.join(". "))
        };
        let total = on.len() + switchable.len();
        if total == 0 {
            return eval_not_applicable(note.unwrap_or_else(|| {
                "No display, network, audio or USB device supports MSI".to_string()
            }));
        }
        let current = if switchable.is_empty() {
            format!("MSI set on {} of {total} devices", on.len())
        } else {
            format!(
                "MSI set on {} of {total} devices (not on {})",
                on.len(),
                Self::format_names(&switchable)
            )
        };
        eval_of(
            switchable.is_empty(),
            current,
            format!("MSI set on {total} of {total} devices"),
            note,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::MsiMode) {
            return Err(wrong_op(self.kind(), op));
        }
        let devices = Self::targets(ctx.pci_devices.as_ref())
            .map_err(err_platform)?
            .into_iter()
            .map(|d| MsiDeviceState {
                instance_id: d.instance_id,
                msi_supported: d.msi_supported,
                keys: d.keys,
            })
            .collect();
        serialize_snapshot(&MsiModeSnapshot {
            devices,
            at: clock.now_utc(),
        })
    }

    fn apply(
        &self,
        op: &Operation,
        _captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        mut writes: Option<&mut RegistryWrites>,
        _journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        if !matches!(op, Operation::MsiMode) {
            return Err(wrong_op(self.kind(), op));
        }
        for device in Self::targets(ctx.pci_devices.as_ref()).map_err(err_platform)? {
            ctx.pci_devices
                .set_msi_supported(&device.instance_id, Some(1))
                .map_err(err_platform)?;
            if let Some(w) = writes.as_deref_mut() {
                w.wrote(&device.instance_id);
            }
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
        if !matches!(op, Operation::MsiMode) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: MsiModeSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let cutoff = snap.at + Self::APPLY_TIME;
        for state in &snap.devices {
            // Driver updates and unplugging keep a device's settings, so Zeroframe's 1 comes off
            // then too. The 1 is a new driver's only when the device was installed again since the
            // change (DEVPKEY_Device_InstallDate > snapshot.at, or unknown) AND the key was written
            // more than 1 minute after the snapshot.
            let setting = ctx
                .pci_devices
                .get_msi_supported(&state.instance_id)
                .map_err(err_platform)?;
            let installed_since = match setting.as_ref().and_then(|s| s.installed) {
                None => true,
                Some(installed) => installed > snap.at,
            };
            if let Some(ref s) = setting
                && s.value == 1
                && !(installed_since && s.written > cutoff)
            {
                ctx.pci_devices
                    .set_msi_supported(&state.instance_id, state.msi_supported)
                    .map_err(err_platform)?;
            } else if setting.is_some() {
                // Someone's value since, or a new driver's: Zeroframe's 1 is gone, and the keys hold that value.
                if let Some(w) = writes.as_deref_mut() {
                    w.undid(&state.instance_id);
                    w.undid(RegistryWrites::keys_of(&state.instance_id));
                }
                continue;
            }
            if let Some(w) = writes.as_deref_mut() {
                w.undid(&state.instance_id);
            }
            if state.msi_supported.is_none() {
                ctx.pci_devices
                    .delete_empty_keys(&state.instance_id, state.keys)
                    .map_err(err_platform)?;
            }
            if let Some(w) = writes.as_deref_mut() {
                w.undid(RegistryWrites::keys_of(&state.instance_id));
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 18. PnpDeviceHandler
// ---------------------------------------------------------------------------

/// Per-device prior enabled state captured in [`PnpDeviceSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceWas {
    /// On when the session started, so the session turned it off and turns it on again.
    pub instance_id: String,
    pub was_enabled: bool,
}

/// Snapshot captured by [`PnpDeviceHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PnpDeviceSnapshot {
    pub devices: Vec<DeviceWas>,
}

/// Temporarily disables a Plug and Play device for a game session (non-persistent) and re-enables it after.
#[derive(Debug, Clone, Copy, Default)]
pub struct PnpDeviceHandler;

impl PnpDeviceHandler {
    fn still_off(
        ctx: &PlatformContext,
        hardware_id: &str,
        class_guid: Guid,
        snap: &PnpDeviceSnapshot,
    ) -> PlatformResult<Vec<DeviceNodeState>> {
        let was_on: HashSet<String> = snap
            .devices
            .iter()
            .filter(|d| d.was_enabled)
            .map(|d| d.instance_id.to_lowercase())
            .collect();
        Ok(ctx
            .device_control
            .find(hardware_id, class_guid)?
            .into_iter()
            .filter(|d| d.disabled() && was_on.contains(&d.instance_id.to_lowercase()))
            .collect())
    }
}

impl OperationHandler for PnpDeviceHandler {
    fn kind(&self) -> &'static str {
        "pnpDevice"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::PnpDevice { hardware_id, .. } = op else {
            return format!("Invalid pnpDevice op: {}", op.op_kind_name());
        };
        format!("Device {hardware_id}: off for the game session")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::PnpDevice {
            hardware_id,
            class_guid,
        } = op
        else {
            return eval_unknown("Invalid operation for PnpDeviceHandler");
        };
        let devices = match ctx.device_control.find(hardware_id, *class_guid) {
            Ok(d) => d,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if devices.is_empty() {
            return eval_not_applicable("Not on this PC");
        }
        let on = devices.iter().filter(|d| !d.disabled()).count();
        eval_of(
            on == 0,
            if on == 0 {
                "off".to_string()
            } else {
                format!("{on} of {} on", devices.len())
            },
            "off",
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::PnpDevice {
            hardware_id,
            class_guid,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let devices = ctx
            .device_control
            .find(hardware_id, *class_guid)
            .map_err(err_platform)?
            .into_iter()
            .map(|d| {
                let was_enabled = !d.disabled();
                DeviceWas {
                    instance_id: d.instance_id,
                    was_enabled,
                }
            })
            .collect();
        serialize_snapshot(&PnpDeviceSnapshot { devices })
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
        let Operation::PnpDevice {
            hardware_id,
            class_guid,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let mut turned_off = Vec::new();
        for device in ctx
            .device_control
            .find(hardware_id, *class_guid)
            .map_err(err_platform)?
            .into_iter()
            .filter(|d| !d.disabled())
        {
            ctx.device_control
                .disable(&device.instance_id)
                .map_err(err_platform)?;
            turned_off.push(device.instance_id);
        }
        // CR_SUCCESS alone isn't proof: a driver can veto, and the device stays on.
        let still: Vec<String> = ctx
            .device_control
            .find(hardware_id, *class_guid)
            .map_err(err_platform)?
            .into_iter()
            .filter(|d| turned_off.iter().any(|id| id == &d.instance_id) && !d.disabled())
            .map(|d| d.instance_id)
            .collect();
        if !still.is_empty() {
            return Err(err_failed(format!(
                "Windows didn't turn off {}.",
                still.join(", ")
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
        let Operation::PnpDevice {
            hardware_id,
            class_guid,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PnpDeviceSnapshot =
            deserialize_snapshot(snapshot, "The device's journal entry has no snapshot.")?;
        let mut turned_on = Vec::new();
        for device in Self::still_off(ctx, hardware_id, *class_guid, &snap).map_err(err_platform)? {
            ctx.device_control
                .enable(&device.instance_id)
                .map_err(err_platform)?;
            turned_on.push(device.instance_id);
        }
        let still: Vec<String> = ctx
            .device_control
            .find(hardware_id, *class_guid)
            .map_err(err_platform)?
            .into_iter()
            .filter(|d| turned_on.iter().any(|id| id == &d.instance_id) && d.disabled())
            .map(|d| d.instance_id)
            .collect();
        if !still.is_empty() {
            return Err(err_failed(format!(
                "Windows didn't turn on {} again.",
                still.join(", ")
            )));
        }
        Ok(restore_ok())
    }

    fn is_still_ours(&self, op: &Operation, snapshot: &str, ctx: &PlatformContext) -> bool {
        let Operation::PnpDevice {
            hardware_id,
            class_guid,
        } = op
        else {
            return false;
        };
        let Ok(snap) = deserialize_snapshot::<PnpDeviceSnapshot>(
            snapshot,
            "The device's journal entry has no snapshot.",
        ) else {
            return false;
        };
        Self::still_off(ctx, hardware_id, *class_guid, &snap)
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 19. DisplayRefreshHandler
// ---------------------------------------------------------------------------

/// Per-display refresh rate state captured in [`DisplayRefreshSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayRefreshState {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    /// The rate chosen at capture, or `0` in undo entries from before it was recorded.
    #[serde(default)]
    pub target_hz: u32,
}

/// Snapshot captured by [`DisplayRefreshHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayRefreshSnapshot {
    pub displays: Vec<DisplayRefreshState>,
}

/// Sets every independent physical desktop monitor to the highest refresh rate offered at its
/// current resolution.
#[derive(Debug, Clone, Copy, Default)]
pub struct DisplayRefreshHandler;

impl DisplayRefreshHandler {
    const SETTINGS_PATH: &'static str = "Settings > System > Display > Advanced display";

    fn top(display: &ActiveDisplay) -> u32 {
        display.rates.iter().copied().max().unwrap_or(display.hz)
    }

    fn targets(ctx: &PlatformContext) -> PlatformResult<Vec<ActiveDisplay>> {
        Ok(ctx
            .displays
            .list()?
            .into_iter()
            .filter(|d| !d.r#virtual && d.hz > 1 && Self::top(d) > d.hz)
            .collect())
    }

    fn running(
        requires_closed: &[String],
        ctx: &PlatformContext,
    ) -> PlatformResult<Option<String>> {
        for name in requires_closed {
            if ctx.processes.is_running(name)? {
                return Ok(Some(name.clone()));
            }
        }
        Ok(None)
    }

    fn close_first(running: &str) -> String {
        format!("Close {running} first: the display mode would change under it.")
    }

    fn require_closed(
        requires_closed: &[String],
        ctx: &PlatformContext,
    ) -> Result<(), HandlerError> {
        if let Some(running) = Self::running(requires_closed, ctx).map_err(err_platform)? {
            return Err(err_failed(Self::close_first(&running)));
        }
        Ok(())
    }
}

impl OperationHandler for DisplayRefreshHandler {
    fn kind(&self) -> &'static str {
        "displayRefresh"
    }

    fn describe(&self, _op: &Operation) -> String {
        "Every independent monitor at the highest refresh rate it offers at its resolution"
            .to_string()
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::DisplayRefresh { requires_closed } = op else {
            return eval_unknown("Invalid operation for DisplayRefreshHandler");
        };
        let all = match ctx.displays.list() {
            Ok(d) => d,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let monitors: Vec<ActiveDisplay> = all.into_iter().filter(|d| !d.r#virtual).collect();
        let defaults: Vec<String> = monitors
            .iter()
            .filter(|d| d.hz <= 1)
            .map(|d| d.name.clone())
            .collect();
        let mut note = if defaults.is_empty() {
            None
        } else {
            Some(format!(
                "Left alone at the hardware's default rate: {}",
                defaults.join(", ")
            ))
        };
        let rated: Vec<&ActiveDisplay> = monitors.iter().filter(|d| d.hz > 1).collect();
        if rated.is_empty() {
            return eval_not_applicable(
                note.unwrap_or_else(|| "No monitor on the desktop".to_string()),
            );
        }
        let current = rated
            .iter()
            .map(|d| format!("{}: {} Hz", d.name, d.hz))
            .collect::<Vec<_>>()
            .join(", ");
        let target = rated
            .iter()
            .map(|d| format!("{}: {} Hz", d.name, Self::top(d).max(d.hz)))
            .collect::<Vec<_>>()
            .join(", ");
        let satisfied = rated.iter().all(|d| Self::top(d) <= d.hz);
        if !satisfied {
            match Self::running(requires_closed, ctx) {
                Ok(Some(running)) => {
                    let close = format!("Close {running} before applying.");
                    note = Some(match note {
                        None => close,
                        Some(n) => format!("{n}. {close}"),
                    });
                }
                Ok(None) => {}
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        }
        eval_of(satisfied, current, target, note)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::DisplayRefresh { requires_closed } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        Self::require_closed(requires_closed, ctx)?;
        let displays = Self::targets(ctx)
            .map_err(err_platform)?
            .into_iter()
            .map(|d| {
                let target_hz = Self::top(&d);
                DisplayRefreshState {
                    id: d.id,
                    name: d.name,
                    width: d.width,
                    height: d.height,
                    hz: d.hz,
                    target_hz,
                }
            })
            .collect();
        serialize_snapshot(&DisplayRefreshSnapshot { displays })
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
        let Operation::DisplayRefresh { requires_closed } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: DisplayRefreshSnapshot = deserialize_snapshot(
            captured_snapshot,
            "The refresh rate change has no display snapshot.",
        )?;
        let mut attempted: Vec<DisplayRefreshState> = Vec::new();
        let mut run = || -> Result<(), HandlerError> {
            Self::require_closed(requires_closed, ctx)?;
            for state in &snap.displays {
                // Re-resolve by stable ID right before each write (a GDI name may have changed).
                let all = ctx.displays.list().map_err(err_platform)?;
                let mut matches = all.into_iter().filter(|d| eq_ignore_case(&d.id, &state.id));
                let display = match (matches.next(), matches.next()) {
                    (Some(d), None) => d,
                    (None, _) => {
                        return Err(err_failed(format!(
                            "{}'s display mode changed before apply. Check the current mode and retry.",
                            state.name
                        )));
                    }
                    (Some(_), Some(_)) => {
                        return Err(err_failed(format!(
                            "Multiple displays matched {} before apply. Check the current mode and retry.",
                            state.name
                        )));
                    }
                };
                if display.r#virtual
                    || display.width != state.width
                    || display.height != state.height
                    || display.hz != state.hz
                {
                    return Err(err_failed(format!(
                        "{}'s display mode changed before apply. Check the current mode and retry.",
                        state.name
                    )));
                }
                if Guardrails::refresh_rate_problem(&display, state.hz).is_some() {
                    return Err(err_failed(format!(
                        "{}'s previous rate cannot be restored. Check the current mode and retry.",
                        state.name
                    )));
                }
                if let Some(problem) = Guardrails::refresh_rate_problem(&display, state.target_hz) {
                    return Err(err_failed(problem));
                }
                Self::require_closed(requires_closed, ctx)?;
                attempted.push(state.clone());
                ctx.displays
                    .set_refresh_rate(&display, state.target_hz)
                    .map_err(err_platform)?;
            }
            Ok(())
        };

        if let Err(err) = run() {
            let partial = serialize_snapshot(&DisplayRefreshSnapshot {
                displays: attempted,
            })?;
            return Err(err_recorded(err.message(), Some(partial)));
        }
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
        let Operation::DisplayRefresh { requires_closed } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: DisplayRefreshSnapshot =
            deserialize_snapshot(snapshot, "The refresh rate change has no display snapshot.")?;
        let mut skipped: Vec<String> = Vec::new();
        let mut close_first: Option<String> = None;

        for state in &snap.displays {
            let all = ctx.displays.list().map_err(err_platform)?;
            let display = all.into_iter().find(|d| eq_ignore_case(&d.id, &state.id));
            match display {
                None => skipped.push(format!(
                    "{} isn't connected: connect it and undo again.",
                    state.name
                )),
                Some(ref d) if d.r#virtual => skipped.push(format!(
                    "{} isn't connected: connect it and undo again.",
                    state.name
                )),
                Some(ref d) if d.width != state.width || d.height != state.height => {
                    skipped.push(format!(
                        "{} runs at {}x{} now, not {}x{}: switch back and undo again.",
                        state.name, d.width, d.height, state.width, state.height
                    ));
                }
                // Already back at its rate: needs no mode change, doesn't wait for the game.
                Some(ref d) if d.hz == state.hz => continue,
                Some(ref d) if Guardrails::refresh_rate_problem(d, state.hz).is_some() => {
                    skipped.push(format!(
                        "{} doesn't offer {} Hz at {}x{} any more: pick a rate in {}.",
                        state.name,
                        state.hz,
                        state.width,
                        state.height,
                        Self::SETTINGS_PATH
                    ));
                }
                Some(ref d) => {
                    if let Some(running) =
                        Self::running(requires_closed, ctx).map_err(err_platform)?
                    {
                        if close_first.is_none() {
                            close_first = Some(Self::close_first(&running));
                        }
                    } else if let Err(err) = ctx.displays.set_refresh_rate(d, state.hz) {
                        skipped.push(err.to_string());
                    }
                }
            }
        }

        if let Some(cf) = close_first {
            skipped.insert(0, cf);
        }
        if !skipped.is_empty() {
            return Err(err_failed(skipped.join(" ")));
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 20. PointerHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`PointerHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerSnapshot {
    pub mouse: [i32; 3],
    pub speed: u32,
}

/// Configures Windows mouse pointer precision (acceleration) and speed.
#[derive(Debug, Clone, Copy, Default)]
pub struct PointerHandler;

impl PointerHandler {
    /// Windows' defaults for "Enhance pointer precision" on: thresholds 6 and 10, acceleration 1.
    const ACCELERATION_ON: [i32; 3] = [6, 10, 1];
    const ACCELERATION_OFF: [i32; 3] = [0, 0, 0];
}

impl OperationHandler for PointerHandler {
    fn kind(&self) -> &'static str {
        "pointer"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::Pointer {
            acceleration,
            speed,
        } = op
        else {
            return format!("Invalid pointer op: {}", op.op_kind_name());
        };
        let mut parts = Vec::new();
        if let Some(accel) = *acceleration {
            parts.push(format!(
                "pointer precision {}",
                if accel { "on" } else { "off" }
            ));
        }
        if let Some(spd) = *speed {
            parts.push(format!("pointer speed {spd}"));
        }
        format!("Mouse: {}", parts.join(", "))
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::Pointer {
            acceleration,
            speed,
        } = op
        else {
            return eval_unknown("Invalid operation for PointerHandler");
        };
        let state = match ctx.pointer.get() {
            Ok(s) => s,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let accelerating = state.mouse[2] != 0;
        let satisfied = acceleration.is_none_or(|a| a == accelerating)
            && speed.is_none_or(|s| s == state.speed);
        let current = format!(
            "precision {}, speed {}",
            if accelerating { "on" } else { "off" },
            state.speed
        );
        let target = format!(
            "precision {}, speed {}",
            if acceleration.unwrap_or(accelerating) {
                "on"
            } else {
                "off"
            },
            speed.unwrap_or(state.speed)
        );
        eval_of(satisfied, current, target, None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::Pointer { .. }) {
            return Err(wrong_op(self.kind(), op));
        }
        let state = ctx.pointer.get().map_err(err_platform)?;
        serialize_snapshot(&PointerSnapshot {
            mouse: state.mouse,
            speed: state.speed,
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
        let Operation::Pointer {
            acceleration,
            speed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let state = ctx.pointer.get().map_err(err_platform)?;
        let mouse = match *acceleration {
            Some(true) if state.mouse[2] == 0 => Self::ACCELERATION_ON,
            Some(false) => Self::ACCELERATION_OFF,
            _ => state.mouse,
        };
        ctx.pointer
            .set(&PointerState {
                mouse,
                speed: speed.unwrap_or(state.speed),
            })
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
        let Operation::Pointer {
            acceleration,
            speed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: PointerSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let state = ctx.pointer.get().map_err(err_platform)?;
        // Only the parts this op changed, so undoing the acceleration tweak leaves speed in place.
        ctx.pointer
            .set(&PointerState {
                mouse: if acceleration.is_none() {
                    state.mouse
                } else {
                    snap.mouse
                },
                speed: if speed.is_none() {
                    state.speed
                } else {
                    snap.speed
                },
            })
            .map_err(err_platform)?;
        Ok(restore_ok())
    }
}
