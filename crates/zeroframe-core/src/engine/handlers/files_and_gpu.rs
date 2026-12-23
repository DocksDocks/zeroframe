//! INI configuration, NVIDIA DRS profile, and security driver update handlers:
//! - `IniHandler` (`"ini"`)
//! - `NvidiaSettingHandler` (`"nvidiaSetting"`)
//! - `DriverUpdateHandler` (`"driverUpdate"`)

use super::{
    applied_none, applied_with, deserialize_snapshot, eq_ignore_case, err_failed, err_permission,
    err_platform, err_recorded, err_skipped, eval_not_applicable, eval_of, eval_unknown,
    restore_ok, restore_with, save_checkpoint, serialize_snapshot, why_unread, wrong_op,
};
use crate::catalog::driver_updates::{
    AllowedDriver, CatalogPackage, DriverUpdates, parse_dotnet_version,
};
use crate::catalog::nvidia_settings::{NvidiaSetting, NvidiaSettings};
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{
    Clock, DateOnly, DriverSource, DriverUndo, Duration, EntryStatus, Guid, NvidiaAppTarget,
    NvidiaReplacedValue, Operation, RegHive, RegNative, ServiceStart, UtcTime,
};
use crate::platform::{
    DriverDevice, DriverExportPaths, DriverOffer, FileSigner, InfFile, NvidiaAppSafety,
    NvidiaAppSetting, NvidiaSettingSource, NvidiaSettingValue, PackageManifest, PlatformContext,
    PlatformError, PlatformResult, StorePackage, WindowsUpdateInfo,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

// ---------------------------------------------------------------------------
// 26. IniHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`IniHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IniSnapshot {
    /// File path -> key's value before the change (`None` when absent).
    pub previous: BTreeMap<String, Option<String>>,
}

/// Edits one key in every `.ini` file matching an expanded path pattern while preserving encoding,
/// comments, ordering, and line endings via [`crate::platform::IniDocument`].
#[derive(Debug, Clone, Copy, Default)]
pub struct IniHandler;

impl IniHandler {
    fn matches(current: Option<&str>, target: &str) -> bool {
        current.is_some_and(|c| eq_ignore_case(c, target))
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

    fn require_closed(
        requires_closed: &[String],
        ctx: &PlatformContext,
    ) -> Result<(), HandlerError> {
        if let Some(running) = Self::running(requires_closed, ctx).map_err(err_platform)? {
            return Err(err_failed(format!(
                "Close {running} first: Zeroframe changes this file only while it's closed."
            )));
        }
        Ok(())
    }

    fn last_three_segments(path: &str) -> String {
        let parts: Vec<&str> = path.split('\\').collect();
        let start = parts.len().saturating_sub(3);
        parts[start..].join("\\")
    }
}

impl OperationHandler for IniHandler {
    fn kind(&self) -> &'static str {
        "ini"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::Ini {
            path, key, value, ..
        } = op
        else {
            return format!("Invalid ini op: {}", op.op_kind_name());
        };
        format!("{key}={value} in {}", Self::last_three_segments(path))
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::Ini {
            path,
            section,
            key,
            value,
            requires_closed,
        } = op
        else {
            return eval_unknown("Invalid operation for IniHandler");
        };
        let files = match ctx.ini.find(path) {
            Ok(f) => f,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if files.is_empty() {
            return eval_not_applicable("No settings file found");
        }
        let mut values = Vec::with_capacity(files.len());
        for file in &files {
            match ctx.ini.get(file, section, key) {
                Ok(v) => values.push(v),
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        }
        let satisfied = values.iter().all(|v| Self::matches(v.as_deref(), value));
        let mut distinct = Vec::new();
        let mut seen = HashSet::new();
        for v in &values {
            let label = v.as_deref().unwrap_or("(unset)");
            if seen.insert(label.to_lowercase()) {
                distinct.push(label);
            }
        }
        let current = distinct.join(", ");
        let mut note = if files.len() > 1 {
            Some(format!("{} files", files.len()))
        } else {
            None
        };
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
        eval_of(satisfied, current, value.as_str(), note)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::Ini {
            path,
            section,
            key,
            requires_closed,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        Self::require_closed(requires_closed, ctx)?;
        let mut previous = BTreeMap::new();
        for file in ctx.ini.find(path).map_err(err_platform)? {
            let val = ctx.ini.get(&file, section, key).map_err(err_platform)?;
            previous.insert(file, val);
        }
        serialize_snapshot(&IniSnapshot { previous })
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
        let Operation::Ini {
            path,
            section,
            key,
            value,
            requires_closed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        Self::require_closed(requires_closed, ctx)?;
        for file in ctx.ini.find(path).map_err(err_platform)? {
            let cur = ctx.ini.get(&file, section, key).map_err(err_platform)?;
            if !Self::matches(cur.as_deref(), value) {
                ctx.ini
                    .set(&file, section, key, Some(value))
                    .map_err(err_platform)?;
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
        _writes: Option<&mut RegistryWrites>,
        _checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::Ini {
            path,
            section,
            key,
            requires_closed,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: IniSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let present: HashSet<String> = ctx
            .ini
            .find(path)
            .map_err(err_platform)?
            .into_iter()
            .map(|f| f.to_lowercase())
            .collect();
        for (file, previous) in &snap.previous {
            if !present.contains(&file.to_lowercase()) {
                continue;
            }
            // A file already back as it was needs no write, so it doesn't wait for the game either.
            let current = ctx.ini.get(file, section, key).map_err(err_platform)?;
            if current != *previous {
                Self::require_closed(requires_closed, ctx)?;
                ctx.ini
                    .set(file, section, key, previous.as_deref())
                    .map_err(err_platform)?;
            }
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 27. NvidiaSettingHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`NvidiaSettingHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaSettingSnapshot {
    /// The profile's own user value before; `None` when it had none (driver default or global).
    pub user_value: Option<u32>,
    #[serde(default)]
    pub target: Option<NvidiaAppTarget>,
    #[serde(default)]
    pub no_write: bool,
}

/// Manages one allowlisted driver setting on an existing, dedicated NVIDIA application profile.
#[derive(Debug, Clone, Copy, Default)]
pub struct NvidiaSettingHandler;

impl NvidiaSettingHandler {
    const WRONG_PROFILE: &'static str = "the profile is not the profile that the scan certified";
    const WRONG_VALUE: &'static str = "the profile does not hold the user value that the scan saw";

    fn resolve(
        app: Option<&str>,
        setting: &str,
        value: &str,
        also_done: &[String],
        replaces: Option<&NvidiaReplacedValue>,
    ) -> Result<(&'static NvidiaSetting, u32), HandlerError> {
        NvidiaSettings::resolve(app, setting, value, also_done, replaces).map_err(err_failed)
    }

    fn also_done_values(also_done: &[String], setting: &NvidiaSetting) -> Vec<u32> {
        also_done.iter().filter_map(|v| setting.parse(v)).collect()
    }

    fn changed(
        replaces: Option<&NvidiaReplacedValue>,
        setting: &NvidiaSetting,
        current: &NvidiaAppSetting,
    ) -> Option<&'static str> {
        let rep = replaces?;
        if current.target != rep.target {
            return Some(Self::WRONG_PROFILE);
        }
        match setting.parse(&rep.value) {
            Some(expected) if current.user_value() == Some(expected) => None,
            _ => Some(Self::WRONG_VALUE),
        }
    }

    fn application(app: Option<&str>) -> Result<&str, HandlerError> {
        app.ok_or_else(|| {
            err_failed(
                "Global NVIDIA settings aren't changed. Review Global Settings in NVIDIA Control Panel.",
            )
        })
    }

    fn target<'a>(
        app: &str,
        snapshot: &'a NvidiaSettingSnapshot,
    ) -> PlatformResult<&'a NvidiaAppTarget> {
        match &snapshot.target {
            Some(target)
                if target.version == NvidiaAppSafety::BINDING_IDENTITY_VERSION
                    && !target.bindings.trim().is_empty() =>
            {
                Ok(target)
            }
            _ => Err(NvidiaAppSafety::refuse(
                app,
                "this older History entry has no verified profile identity; restore the old setting manually",
            )),
        }
    }

    fn running(app: Option<&str>, ctx: &PlatformContext) -> PlatformResult<Option<String>> {
        let Some(app) = app else {
            return Ok(None);
        };
        for executable in NvidiaAppSafety::allowed_bindings(app) {
            let proc_name = strip_exe_ext(executable);
            if ctx.processes.is_running(proc_name)? {
                return Ok(Some(executable.to_owned()));
            }
        }
        Ok(None)
    }

    fn require_closed_platform(app: Option<&str>, ctx: &PlatformContext) -> PlatformResult<()> {
        if let Some(running) = Self::running(app, ctx)? {
            return Err(PlatformError::other(format!(
                "Close {running} first: its driver profile is read when it starts."
            )));
        }
        Ok(())
    }

    fn no_write_error(message: String, snapshot: &NvidiaSettingSnapshot) -> HandlerError {
        let mut updated = snapshot.clone();
        updated.no_write = true;
        let json = serde_json::to_string(&updated).ok();
        err_recorded(message, json)
    }
}

fn strip_exe_ext(executable: &str) -> &str {
    if executable.len() >= 4 && executable[executable.len() - 4..].eq_ignore_ascii_case(".exe") {
        &executable[..executable.len() - 4]
    } else {
        executable
    }
}

impl OperationHandler for NvidiaSettingHandler {
    fn kind(&self) -> &'static str {
        "nvidiaSetting"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return format!("Invalid nvidiaSetting op: {}", op.op_kind_name());
        };
        let Ok((spec, val)) =
            Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref())
        else {
            return format!(
                "NVIDIA {} profile: {setting} = {value}",
                app.as_deref().unwrap_or("global")
            );
        };
        let unless = if also_done.is_empty() {
            String::new()
        } else {
            let labels = Self::also_done_values(also_done, spec)
                .into_iter()
                .map(|v| spec.show(v))
                .collect::<Vec<_>>()
                .join(" or ");
            format!(", unless {labels}")
        };
        format!(
            "NVIDIA {} profile: {} = {}{unless}",
            app.as_deref().unwrap_or("global"),
            spec.label,
            spec.show(val)
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return eval_unknown("Invalid operation for NvidiaSettingHandler");
        };
        if !ctx.nvidia.is_available() {
            return eval_not_applicable("No NVIDIA driver");
        }
        let (spec, target) =
            match Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref()) {
                Ok(v) => v,
                Err(e) => return eval_unknown(e.to_string()),
            };
        let Some(app_name) = app.as_deref() else {
            return eval_not_applicable("Global NVIDIA settings are not changed by Zeroframe.");
        };
        let read = match ctx.nvidia.read_app(app_name, spec.id) {
            Ok(r) => r,
            Err(PlatformError::NvidiaProfileRefused(msg)) => return eval_not_applicable(msg),
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if let Some(rep) = replaces
            && read.target != rep.target
        {
            return eval_not_applicable(
                NvidiaAppSafety::refuse(app_name, Self::WRONG_PROFILE).to_string(),
            );
        }
        let current = read.effective.clone().unwrap_or(NvidiaSettingValue {
            value: spec.default,
            source: NvidiaSettingSource::Default,
            user_value: false,
        });
        let from = match current.source {
            NvidiaSettingSource::Default => " (driver default)",
            NvidiaSettingSource::Profile => "",
            _ => " (global)",
        };
        let also = Self::also_done_values(also_done, spec);
        let satisfied = current.value == target || also.contains(&current.value);
        // Once the value is in place on the certified profile the fix is done; until then, it
        // applies only to the user value that its scan saw.
        if !satisfied
            && let Some(rep) = replaces
            && spec
                .parse(&rep.value)
                .is_none_or(|expected| read.user_value() != Some(expected))
        {
            return eval_not_applicable(
                NvidiaAppSafety::refuse(app_name, Self::WRONG_VALUE).to_string(),
            );
        }
        let note = if !satisfied {
            match Self::running(Some(app_name), ctx) {
                Ok(Some(running)) => Some(format!("Close {running} before applying.")),
                Ok(None) => None,
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        } else {
            None
        };
        eval_of(
            satisfied,
            format!("{}{from}", spec.show(current.value)),
            spec.show(target),
            note,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        Self::require_closed_platform(app.as_deref(), ctx).map_err(err_platform)?;
        let app_name = Self::application(app.as_deref())?;
        let (spec, _) =
            Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref())?;
        let current = ctx
            .nvidia
            .read_app(app_name, spec.id)
            .map_err(err_platform)?;
        if let Some(changed) = Self::changed(replaces.as_ref(), spec, &current) {
            return Err(err_platform(NvidiaAppSafety::refuse(app_name, changed)));
        }
        serialize_snapshot(&NvidiaSettingSnapshot {
            user_value: current.user_value(),
            target: Some(current.target),
            no_write: false,
        })
    }

    fn apply(
        &self,
        op: &Operation,
        captured_snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        mut journal_cb: Option<&mut dyn FnMut() -> Result<(), String>>,
    ) -> Result<AppliedChange, HandlerError> {
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snapshot: NvidiaSettingSnapshot = deserialize_snapshot(
            captured_snapshot,
            "The NVIDIA setting change has no profile snapshot.",
        )?;
        let (spec, target_val) =
            Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref())?;
        let app_name = Self::application(app.as_deref())?;

        let target = match Self::target(app_name, &snapshot) {
            Ok(t) => t,
            Err(PlatformError::NvidiaProfileRefused(msg)) => {
                return Err(Self::no_write_error(msg, &snapshot));
            }
            Err(e) => return Err(err_platform(e)),
        };

        let mut post_journal_no_write: Option<String> = None;
        let res = ctx.nvidia.update_app(
            app_name,
            spec.id,
            target,
            snapshot.user_value,
            Some(target_val),
            false,
            &mut || {
                Self::require_closed_platform(Some(app_name), ctx)?;
                let Some(cb) = journal_cb.as_deref_mut() else {
                    return Ok(());
                };
                cb().map_err(PlatformError::other)?;
                // The entry is now saved in the journal. Any failure before the write (including
                // the game starting while the journal saved, or failing to list processes) must
                // record noWrite = true so rollback writes nothing.
                match Self::running(Some(app_name), ctx) {
                    Ok(Some(running)) => {
                        let msg = NvidiaAppSafety::refuse(
                            app_name,
                            &format!(
                                "{running} started while Zeroframe saved the undo record; close {running} and run the fix again"
                            ),
                        )
                        .to_string();
                        post_journal_no_write = Some(msg.clone());
                        Err(PlatformError::nvidia_profile_refused(msg))
                    }
                    Ok(None) => Ok(()),
                    Err(e) => {
                        let msg = e.to_string();
                        post_journal_no_write = Some(msg.clone());
                        Err(e)
                    }
                }
            },
        );

        match res {
            Ok(()) => Ok(applied_with(Some(captured_snapshot.to_owned()), false)),
            Err(err) => {
                if let Some(msg) = post_journal_no_write {
                    return Err(Self::no_write_error(msg, &snapshot));
                }
                if let PlatformError::NvidiaProfileRefused(msg) = err {
                    return Err(Self::no_write_error(msg, &snapshot));
                }
                Err(err_platform(err))
            }
        }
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
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: NvidiaSettingSnapshot = deserialize_snapshot(
            snapshot,
            "The NVIDIA setting change has no profile snapshot.",
        )?;
        if snap.no_write {
            return Ok(restore_ok());
        }
        let app_name = Self::application(app.as_deref())?;
        let (spec, val) =
            Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref())?;
        let target = Self::target(app_name, &snap).map_err(err_platform)?;
        ctx.nvidia
            .update_app(
                app_name,
                spec.id,
                target,
                Some(val),
                snap.user_value,
                true,
                &mut || Self::require_closed_platform(Some(app_name), ctx),
            )
            .map_err(err_platform)?;
        Ok(restore_ok())
    }

    fn journals_in_session(&self, op: &Operation) -> bool {
        matches!(
            op,
            Operation::NvidiaSetting {
                replaces: Some(_),
                ..
            }
        )
    }

    fn is_still_ours(&self, op: &Operation, snapshot: &str, ctx: &PlatformContext) -> bool {
        // Session undo must not silently clear an unsafe profile entry based on an unrelated preview.
        // Always delegate to `restore` (which repeats the `NvidiaAppSafety::needs_write` check inside
        // the actual writing session and refuses loudly if the profile changed).
        let Operation::NvidiaSetting {
            app,
            setting,
            value,
            also_done,
            replaces,
        } = op
        else {
            return false;
        };
        if let Ok(snap) = deserialize_snapshot::<NvidiaSettingSnapshot>(
            snapshot,
            "The NVIDIA setting change has no profile snapshot.",
        ) && !snap.no_write
            && let (Ok(app_name), Ok((spec, val))) = (
                Self::application(app.as_deref()),
                Self::resolve(app.as_deref(), setting, value, also_done, replaces.as_ref()),
            )
            && let (Ok(target), Ok(current)) = (
                Self::target(app_name, &snap),
                ctx.nvidia.read_app(app_name, spec.id),
            )
        {
            let _ = NvidiaAppSafety::needs_write(
                app_name,
                &current,
                target,
                Some(val),
                snap.user_value,
                true,
            );
        }
        true
    }
}

// ---------------------------------------------------------------------------
// 28. DriverUpdateHandler
// ---------------------------------------------------------------------------

/// A driver package as a device ran it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverPackage {
    /// Its INF in `%windir%\INF`, e.g. `oem14.inf`.
    pub published_name: String,
    /// Its driver store folder, which stays the same where `oemNN.inf` numbers don't.
    pub package_id: String,
    pub original_inf: String,
    pub version: Option<String>,
    pub date: Option<DateOnly>,
    pub provider: Option<String>,
}

/// The one update Windows Update offered, which Zeroframe installs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferRecord {
    pub update_id: String,
    pub revision: i32,
    pub title: String,
    pub hardware_id: String,
    pub provider: Option<String>,
    pub date: Option<DateOnly>,
}

/// The Update Catalog package a driver install downloaded, as its pin names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRecord {
    pub url: String,
    pub sha256: String,
    pub inf: String,
    pub version: String,
    pub folder: String,
    #[serde(default)]
    pub manifest: Option<PackageManifest>,
}

/// What the install put on the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledDriver {
    pub package: DriverPackage,
    pub verified: bool,
    pub problem: Option<u32>,
}

/// Snapshot captured and updated by [`DriverUpdateHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverUpdateSnapshot {
    pub instance_id: String,
    pub previous: DriverPackage,
    pub store_before: Vec<String>,
    pub offer: Option<OfferRecord>,
    pub export_inf: Option<String>,
    pub at: UtcTime,
    #[serde(default)]
    pub installed: Option<InstalledDriver>,
    #[serde(default)]
    pub awaiting_restart: bool,
    #[serde(default)]
    pub source: DriverSource,
    #[serde(default)]
    pub catalog: Option<CatalogRecord>,
    #[serde(default)]
    pub not_installed: bool,
    #[serde(default)]
    pub installer_running: bool,
    #[serde(default)]
    pub undone: Option<String>,
    #[serde(default)]
    pub kept_on_undo: bool,
    #[serde(default)]
    pub export_manifest: Option<PackageManifest>,
}

/// Installs an allowlisted security driver update from Windows Update or a pinned Microsoft Update
/// Catalog `.cab`, verifying every artifact offline and supporting crash-safe rollback or keep.
#[derive(Debug, Clone, Copy, Default)]
pub struct DriverUpdateHandler;

impl DriverUpdateHandler {
    /// `CM_PROB_NEED_RESTART`: the device works with its new driver after a restart.
    const NEEDS_RESTART: u32 = 14;
    /// `ERROR_SUCCESS_REBOOT_REQUIRED`.
    const RESTART_REQUIRED: i32 = 3010;
    /// `ERROR_NO_MORE_ITEMS`: no device took the driver, as it runs a better one.
    const NO_DEVICE_TOOK_IT: i32 = 259;

    const CAB_NAME: &'static str = "package.cab";
    const FILES_FOLDER: &'static str = "files";

    pub const WINDOWS_UPDATE_POLICIES: &'static str =
        r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
    pub const MDM_UPDATE_POLICIES: &'static str =
        r"SOFTWARE\Microsoft\PolicyManager\current\device\Update";
    pub const UPDATE_POLICY_STATE: &'static str =
        r"SOFTWARE\Microsoft\WindowsUpdate\UpdatePolicy\PolicyState";

    const OPTIONAL_UPDATES: &'static str =
        "Settings > Windows Update > Advanced options > Optional updates";
    const FROM_WINDOWS_UPDATE: &'static str =
        "Install it from Windows Update once it's offered there";
    const NOT_PINNED: &'static str = "The journal entry names an Update Catalog package or folder Zeroframe doesn't pin; nothing was done.";
    const NOT_THE_ENTRYS: &'static str = "The journal entry names a device or driver package this tweak doesn't change; nothing was done.";
    const NO_DRIVER: &'static str =
        "The device has no driver now. Pick one in Device Manager: the device > Update driver.";

    const SETTLE_TIME: Duration = Duration::from_secs(60);
    const SETTLE_BEFORE_RESTART: Duration = Duration::from_secs(10);

    /// Projects the recorded decision that an active security fix (`DriverUndo::Keep`) stays
    /// installed, without re-reading its catalog.
    pub fn stays_on_undo(op: &Operation, snapshot: Option<&str>, needs_undo: bool) -> bool {
        if !needs_undo || !Self::is_keep_op(op) {
            return false;
        }
        Self::snapshot_of(snapshot)
            .and_then(|s| s.installed)
            .is_some_and(|i| i.verified)
    }

    /// True when undo left the entry's security fix installed on purpose.
    pub fn kept_on_undo(op: &Operation, snapshot: Option<&str>, status: EntryStatus) -> bool {
        status == EntryStatus::Reverted
            && Self::is_keep_op(op)
            && Self::snapshot_of(snapshot).is_some_and(|s| s.kept_on_undo)
    }

    fn is_keep_op(op: &Operation) -> bool {
        matches!(op, Operation::DriverUpdate { driver, .. } if DriverUpdates::find(driver).is_some_and(|d| d.undo == DriverUndo::Keep))
    }

    fn snapshot_of(snapshot: Option<&str>) -> Option<DriverUpdateSnapshot> {
        serde_json::from_str(snapshot?).ok()
    }

    fn entry(
        driver_id: &str,
        requires_closed: &[String],
    ) -> Result<&'static AllowedDriver, HandlerError> {
        DriverUpdates::find(driver_id).ok_or_else(|| {
            err_failed(
                DriverUpdates::problem(driver_id, requires_closed).unwrap_or_else(|| {
                    format!("Driver update {driver_id} isn't on Zeroframe's list.")
                }),
            )
        })
    }

    fn read_snapshot(json: &str) -> Result<DriverUpdateSnapshot, HandlerError> {
        let s: DriverUpdateSnapshot = deserialize_snapshot(
            json,
            "The journal entry for this driver install has no snapshot.",
        )?;
        let valid_source = matches!(
            (s.source, &s.offer, &s.catalog),
            (DriverSource::WindowsUpdate, Some(_), None) | (DriverSource::Catalog, None, Some(_))
        );
        if valid_source {
            Ok(s)
        } else {
            Err(err_failed(
                "The journal entry for this driver install doesn't say where its driver came from; nothing was done.",
            ))
        }
    }

    fn device(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
    ) -> PlatformResult<(Option<DriverDevice>, Option<String>)> {
        let mut devices = ctx.drivers.find(&driver.hardware_id)?;
        match devices.len() {
            0 => Ok((
                None,
                Some(format!("This PC has no device for the {}", driver.name)),
            )),
            1 => Ok((Some(devices.remove(0)), None)),
            n => Ok((
                None,
                Some(format!(
                    "Found {n} such devices; Zeroframe updates this driver only on a PC with one"
                )),
            )),
        }
    }

    fn same_class(driver: &AllowedDriver, device: &DriverDevice) -> Option<bool> {
        if let Some(guid) = device.class_guid {
            Some(guid == driver.class_guid)
        } else {
            device
                .class_name
                .as_deref()
                .map(|name| eq_ignore_case(name, &driver.class_name))
        }
    }

    fn class_matches(driver: &AllowedDriver, driver_class: Option<&str>) -> bool {
        let Some(dc) = driver_class else {
            return false;
        };
        if eq_ignore_case(dc, &driver.class_name) {
            return true;
        }
        Guid::parse(dc).is_ok_and(|g| g == driver.class_guid)
    }

    fn at_floor(driver: &AllowedDriver, version: Option<(i32, i32, i32, i32)>) -> bool {
        match (version, parse_dotnet_version(&driver.min_version)) {
            (Some(v), Some(min)) => v >= min,
            _ => false,
        }
    }

    fn same_version(text: Option<&str>, pinned: &str) -> bool {
        match (
            text.and_then(parse_dotnet_version),
            parse_dotnet_version(pinned),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    fn notes(parts: &[Option<String>]) -> Option<String> {
        let collected: Vec<&str> = parts.iter().filter_map(|p| p.as_deref()).collect();
        if collected.is_empty() {
            None
        } else {
            Some(collected.join(" "))
        }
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

    fn require_closed(
        requires_closed: &[String],
        ctx: &PlatformContext,
        doing: &str,
    ) -> Result<(), HandlerError> {
        if let Some(running) = Self::running(requires_closed, ctx).map_err(err_platform)? {
            return Err(err_failed(format!(
                "Close {running} first: {doing} the driver restarts the device."
            )));
        }
        Ok(())
    }

    fn blocker(ctx: &PlatformContext) -> Option<String> {
        let check = || -> PlatformResult<Option<String>> {
            if ctx.services.get("wuauserv")?.and_then(|s| s.start) == Some(ServiceStart::Disabled) {
                return Ok(Some(
                    "Windows Update's service is turned off; Zeroframe doesn't turn it on"
                        .to_string(),
                ));
            }
            let au_key = format!(r"{}\AU", Self::WINDOWS_UPDATE_POLICIES);
            if Self::reg_is_dword_1(ctx, &au_key, "UseWUServer")?
                || Self::mdm_says(ctx, "UpdateServiceUrl", |val| match val.to_native() {
                    Ok(RegNative::String(s)) => Some(!s.is_empty()),
                    _ => None,
                })?
            {
                return Ok(Some(
                    "An administrator points Windows Update at a company server; Zeroframe doesn't go around it"
                        .to_string(),
                ));
            }
            if Self::reg_is_dword_1(
                ctx,
                Self::WINDOWS_UPDATE_POLICIES,
                "ExcludeWUDriversInQualityUpdate",
            )? || Self::reg_is_dword_1(
                ctx,
                Self::WINDOWS_UPDATE_POLICIES,
                "ExcludeWUDriversFromQualityUpdates",
            )? || Self::mdm_says(ctx, "ExcludeWUDriversInQualityUpdate", |val| {
                match val.to_native() {
                    Ok(RegNative::Dword(n)) => Some(n != 0),
                    _ => None,
                }
            })? {
                return Ok(Some(
                    "A policy keeps drivers out of Windows Update here".to_string(),
                ));
            }
            let use_class_source =
                Self::reg_is_dword_1(ctx, &au_key, "UseUpdateClassPolicySource")?;
            let gp_driver_source_not_wu = use_class_source
                && !Self::reg_is_dword_0(
                    ctx,
                    Self::WINDOWS_UPDATE_POLICIES,
                    "SetPolicyDrivenUpdateSourceForDriverUpdates",
                )?;
            let resolved_driver_wsus = Self::reg_is_dword_1(
                ctx,
                Self::UPDATE_POLICY_STATE,
                "SetPolicyDrivenUpdateSourceForDriverUpdates",
            )?;
            if gp_driver_source_not_wu || resolved_driver_wsus {
                return Ok(Some(
                    "An administrator gets drivers from a company server; Zeroframe doesn't go around it"
                        .to_string(),
                ));
            }
            Ok(None)
        };

        match check() {
            Ok(res) => res,
            Err(PlatformError::PermissionDenied(_) | PlatformError::Io(_)) => Some(
                "Zeroframe can't read this PC's Windows Update policies, so it doesn't install drivers here"
                    .to_string(),
            ),
            Err(_) => Some(
                "Zeroframe can't read this PC's Windows Update policies, so it doesn't install drivers here"
                    .to_string(),
            ),
        }
    }

    fn reg_is_dword_1(ctx: &PlatformContext, path: &str, name: &str) -> PlatformResult<bool> {
        Ok(ctx
            .registry
            .get(RegHive::Hklm, path, name)?
            .and_then(|v| v.to_native().ok())
            == Some(RegNative::Dword(1)))
    }

    fn reg_is_dword_0(ctx: &PlatformContext, path: &str, name: &str) -> PlatformResult<bool> {
        Ok(ctx
            .registry
            .get(RegHive::Hklm, path, name)?
            .and_then(|v| v.to_native().ok())
            == Some(RegNative::Dword(0)))
    }

    fn mdm_says(
        ctx: &PlatformContext,
        policy: &str,
        means: impl FnOnce(&crate::model::RegValue) -> Option<bool>,
    ) -> PlatformResult<bool> {
        if let Some(val) = ctx
            .registry
            .get(RegHive::Hklm, Self::MDM_UPDATE_POLICIES, policy)?
        {
            Ok(means(&val).unwrap_or(true))
        } else {
            let provider_set = format!("{policy}_ProviderSet");
            Ok(ctx
                .registry
                .get(RegHive::Hklm, Self::MDM_UPDATE_POLICIES, &provider_set)?
                .is_some())
        }
    }

    fn manager(ctx: &PlatformContext) -> Option<String> {
        let organization = format!(
            "an organization manages this PC, so Zeroframe doesn't install it from Microsoft's Update Catalog. {}, or ask whoever manages this PC.",
            Self::FROM_WINDOWS_UPDATE
        );
        let check = || -> PlatformResult<Option<String>> {
            if ctx
                .registry
                .key_exists(RegHive::Hklm, Self::MDM_UPDATE_POLICIES)?
            {
                return Ok(Some(organization.clone()));
            }
            let state_u32 = |name: &str| -> PlatformResult<Option<u32>> {
                Ok(
                    match ctx
                        .registry
                        .get(RegHive::Hklm, Self::UPDATE_POLICY_STATE, name)?
                        .and_then(|v| v.to_native().ok())
                    {
                        Some(RegNative::Dword(n)) => Some(n),
                        _ => None,
                    },
                )
            };
            let wufb_class_source = ["Feature", "Quality", "Driver", "Other"].iter().try_fold(
                false,
                |acc, cls| -> PlatformResult<bool> {
                    if acc {
                        return Ok(true);
                    }
                    let key = format!("SetPolicyDrivenUpdateSourceFor{cls}Updates");
                    Ok(matches!(state_u32(&key)?, Some(0 | 1)))
                },
            )?;
            if state_u32("IsDeferralIsActive")? == Some(1)
                || state_u32("IsWUfBDualScanActive")? == Some(1)
                || state_u32("UseUpdateClassPolicySource")? == Some(1)
                || wufb_class_source
            {
                return Ok(Some(format!(
                    "Windows Update for Business policies on this PC hold back updates or choose where they come from, so Zeroframe doesn't install it from Microsoft's Update Catalog. {}.",
                    Self::FROM_WINDOWS_UPDATE
                )));
            }
            if ctx.management.enrolled_in_mdm()?
                || ctx.management.joined_to_entra()?
                || ctx.management.joined_to_domain()?
            {
                return Ok(Some(organization.clone()));
            }
            Ok(None)
        };

        match check() {
            Ok(res) => res,
            Err(_) => Some(format!(
                "Zeroframe can't tell whether an organization manages this PC, so it doesn't install it from Microsoft's Update Catalog. {}.",
                Self::FROM_WINDOWS_UPDATE
            )),
        }
    }

    fn unavailable<T>(res: PlatformResult<T>) -> Result<T, HandlerError> {
        match res {
            Ok(v) => Ok(v),
            Err(PlatformError::WindowsUpdateUnavailable { message, .. }) => {
                Err(err_skipped(message))
            }
            Err(e) => Err(err_platform(e)),
        }
    }

    fn choose(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        device: &DriverDevice,
    ) -> Result<Option<DriverOffer>, HandlerError> {
        if let Some(busy) = Self::unavailable(ctx.windows_update.cant_install_now())? {
            return Err(err_skipped(busy));
        }
        let offers = Self::unavailable(ctx.windows_update.search_drivers())?;
        let ids: HashSet<String> = device
            .hardware_ids
            .iter()
            .chain(device.compatible_ids.iter())
            .map(|id| id.to_lowercase())
            .collect();
        let for_device: Vec<DriverOffer> = offers
            .into_iter()
            .filter(|o| match o.hardware_id.as_deref() {
                None => true,
                Some(id) => ids.contains(&id.to_lowercase()),
            })
            .collect();
        if let Some(licensed) = for_device.iter().find(|o| !o.eula_accepted) {
            return Err(err_skipped(format!(
                "Windows Update's \"{}\" asks you to accept a licence, which Zeroframe never does for you. Install it yourself from {} if you want it.",
                licensed.title,
                Self::OPTIONAL_UPDATES
            )));
        }
        for offer in &for_device {
            if let Some(why) = Self::unclear(driver, offer) {
                return Err(err_skipped(format!(
                    "Windows Update offers \"{}\", which {why}, so Zeroframe installs neither it nor the Update Catalog's {}.",
                    offer.title, driver.name
                )));
            }
        }
        let listed: Vec<DriverOffer> = for_device
            .iter()
            .filter(|o| DriverUpdates::lists(driver, o.provider.as_deref()))
            .cloned()
            .collect();
        if !for_device.is_empty() && listed.is_empty() {
            return Err(err_skipped(format!(
                "Windows Update's driver is from {}, which Zeroframe doesn't install.",
                for_device[0]
                    .provider
                    .as_deref()
                    .unwrap_or("a provider it doesn't name")
            )));
        }
        let newer: Vec<DriverOffer> = listed
            .into_iter()
            .filter(|o| match (device.date, o.date) {
                (None, _) => true,
                (Some(cur), Some(offer_date)) => offer_date > cur,
                (Some(_), None) => false,
            })
            .collect();
        if newer.is_empty() {
            return Ok(None);
        }
        let newest = newer.iter().map(|o| o.date).max().flatten();
        let mut picked: Vec<DriverOffer> = newer.into_iter().filter(|o| o.date == newest).collect();
        picked.sort_by_key(|a| std::cmp::Reverse(a.revision));
        let distinct_ids: HashSet<String> =
            picked.iter().map(|o| o.update_id.to_lowercase()).collect();
        if distinct_ids.len() > 1 {
            return Err(err_skipped(format!(
                "Windows Update offers two {} updates; Zeroframe installs only one it can name.",
                driver.name
            )));
        }
        let chosen = picked.remove(0);
        if chosen.needs_input || chosen.bundled {
            return Err(err_skipped(
                "It would ask questions while installing, so Zeroframe leaves it to Windows Update.",
            ));
        }
        Ok(Some(chosen))
    }

    fn unclear(driver: &AllowedDriver, offer: &DriverOffer) -> Option<String> {
        let Some(id) = offer.hardware_id.as_deref() else {
            return Some("doesn't name the device it's for".to_string());
        };
        if !DriverUpdates::covers(driver, id) {
            return Some(format!("names this device only as {id}"));
        }
        let Some(dc) = offer.driver_class.as_deref() else {
            return Some("doesn't name its driver's class".to_string());
        };
        if !Self::class_matches(driver, Some(dc)) {
            return Some(format!(
                "is a {dc} driver for this device, not a {} one",
                driver.class_name
            ));
        }
        if offer.date.is_none() {
            return Some("doesn't date its driver".to_string());
        }
        None
    }

    fn fetch(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        device: &DriverDevice,
    ) -> Result<CatalogRecord, HandlerError> {
        let nothing = format!(
            "Windows Update doesn't offer a newer {} for this PC",
            driver.name
        );
        let Some(pin) = driver.catalog.last() else {
            return Err(err_skipped(format!("{nothing}.")));
        };
        if let Some(managed) = Self::manager(ctx) {
            return Err(err_skipped(format!("{nothing}, and {managed}")));
        }
        let catalog = ctx.driver_catalog.as_ref();
        let stem = file_stem(&pin.inf);
        let folder = catalog.new_folder(stem).map_err(err_platform)?;
        let cab = join_win_path(&folder, Self::CAB_NAME);
        let files_dir = join_win_path(&folder, Self::FILES_FOLDER);
        let refused = |why: String| {
            err_failed(format!(
                "Microsoft's Update Catalog package for the {} isn't the one Zeroframe pins ({why}), so nothing was installed.",
                driver.name
            ))
        };

        let result = (|| -> Result<CatalogRecord, HandlerError> {
            let downloaded = match catalog.download(&pin.url, pin.bytes, &cab) {
                Ok(d) => d,
                Err(PlatformError::DriverCatalogUnavailable(msg)) => {
                    return Err(err_skipped(format!(
                        "{nothing}, and Zeroframe couldn't download it from Microsoft's Update Catalog: {msg}"
                    )));
                }
                Err(e) => return Err(err_platform(e)),
            };
            if downloaded.bytes != pin.bytes {
                return Err(refused(format!(
                    "the download is {} bytes, not {}",
                    downloaded.bytes, pin.bytes
                )));
            }
            if !downloaded.sha256.eq_ignore_ascii_case(&pin.sha256) {
                return Err(refused("its SHA-256 differs".to_string()));
            }
            let cab_signer = catalog.signer(&cab).map_err(err_platform)?;
            if !Self::by_microsoft(cab_signer.as_ref()) {
                return Err(refused(format!(
                    "the cab isn't signed by the {}",
                    DriverUpdates::SIGNER
                )));
            }
            let package = catalog.expand(&cab, &files_dir).map_err(err_platform)?;
            let expanded = &package.entries;
            if expanded.len() != pin.files.len()
                || !expanded
                    .iter()
                    .all(|e| pin.files.iter().any(|p| eq_ignore_case(p, e)))
            {
                let mut sorted_expanded = expanded.clone();
                sorted_expanded.sort_by_key(|a| a.to_lowercase());
                return Err(refused(format!(
                    "the cab holds {}, not exactly {}",
                    sorted_expanded.join(", "),
                    pin.files.join(", ")
                )));
            }
            if !Self::matches_pin(&package.manifest, pin) {
                return Err(refused(
                    "its folder doesn't hold exactly the cab and its files".to_string(),
                ));
            }
            for cat in pin
                .files
                .iter()
                .filter(|f| f.len() >= 4 && f[f.len() - 4..].eq_ignore_ascii_case(".cat"))
            {
                let cat_path = join_win_path(&files_dir, cat);
                let signer = catalog.signer(&cat_path).map_err(err_platform)?;
                if !Self::by_microsoft(signer.as_ref()) {
                    return Err(refused(format!(
                        "{cat} isn't signed by the {}",
                        DriverUpdates::SIGNER
                    )));
                }
            }
            let inf_path = join_win_path(&files_dir, &pin.inf);
            let inf_text = catalog.read_text(&inf_path).map_err(err_platform)?;
            let versions = InfFile::driver_versions(&inf_text);
            let has_version_section = versions
                .iter()
                .any(|v| v.section.eq_ignore_ascii_case("Version"));
            let any_mismatch = versions
                .iter()
                .any(|v| !Self::same_version(v.version.as_deref(), &pin.version));
            if !has_version_section || any_mismatch {
                let shown = if versions.is_empty() {
                    "missing".to_string()
                } else {
                    let mut distinct = Vec::new();
                    for v in &versions {
                        let s = v.version.as_deref().unwrap_or("empty");
                        if !distinct.contains(&s) {
                            distinct.push(s);
                        }
                    }
                    distinct.join(", ")
                };
                return Err(refused(format!(
                    "{}'s DriverVer is {shown}, not {}",
                    pin.inf, pin.version
                )));
            }
            let ids: HashSet<String> = device
                .hardware_ids
                .iter()
                .chain(device.compatible_ids.iter())
                .filter(|id| DriverUpdates::covers(driver, id))
                .map(|id| id.to_lowercase())
                .collect();
            let listed = InfFile::device_ids(&inf_text);
            if !listed.iter().any(|id| ids.contains(&id.to_lowercase())) {
                let dev_id = device
                    .hardware_ids
                    .first()
                    .map(String::as_str)
                    .unwrap_or(&device.instance_id);
                return Err(refused(format!(
                    "{} doesn't list this device ({dev_id})",
                    pin.inf
                )));
            }
            if let Some(other) = Self::other_device(ctx, &listed, device).map_err(err_platform)? {
                return Err(err_skipped(format!(
                    "{nothing}, and the Update Catalog's package would also go onto {other}; Zeroframe installs it only on a PC where it lists no other device."
                )));
            }
            Ok(CatalogRecord {
                url: pin.url.clone(),
                sha256: pin.sha256.clone(),
                inf: pin.inf.clone(),
                version: pin.version.clone(),
                folder: folder.clone(),
                manifest: Some(package.manifest),
            })
        })();

        if result.is_err() {
            Self::remove_download(ctx, &folder);
        }
        result
    }

    fn other_device(
        ctx: &PlatformContext,
        listed: &[String],
        device: &DriverDevice,
    ) -> PlatformResult<Option<String>> {
        let ids: HashSet<String> = listed.iter().map(|id| id.to_lowercase()).collect();
        for id in listed {
            if Self::pci_device(id).is_none() {
                return Ok(Some(format!("any device matching {id}")));
            }
        }
        let mut seen_pci = HashSet::new();
        for id in listed {
            if let Some(pci) = Self::pci_device(id)
                && seen_pci.insert(pci.to_lowercase())
            {
                for candidate in ctx.drivers.find(&pci)? {
                    if !eq_ignore_case(&candidate.instance_id, &device.instance_id)
                        && candidate
                            .hardware_ids
                            .iter()
                            .chain(candidate.compatible_ids.iter())
                            .any(|cid| ids.contains(&cid.to_lowercase()))
                    {
                        return Ok(Some(
                            candidate
                                .hardware_ids
                                .first()
                                .cloned()
                                .unwrap_or(candidate.instance_id),
                        ));
                    }
                }
            }
        }
        Ok(None)
    }

    fn pci_device(id: &str) -> Option<String> {
        let mut parts = id.split('&');
        let vendor = parts.next()?;
        let model = parts.next()?;
        if vendor.len() >= 8
            && vendor[..8].eq_ignore_ascii_case(r"PCI\VEN_")
            && model.len() >= 4
            && model[..4].eq_ignore_ascii_case("DEV_")
        {
            Some(format!("{vendor}&{model}"))
        } else {
            None
        }
    }

    fn pin_of<'a>(driver: &'a AllowedDriver, record: &CatalogRecord) -> Option<&'a CatalogPackage> {
        driver.catalog.iter().find(|p| {
            p.url == record.url
                && p.sha256 == record.sha256
                && p.inf == record.inf
                && p.version == record.version
        })
    }

    fn matches_pin(manifest: &PackageManifest, pin: &CatalogPackage) -> bool {
        let mut expected: Vec<String> = pin
            .files
            .iter()
            .filter(|f| !f.ends_with('\\'))
            .map(|f| format!(r"{}\{f}", Self::FILES_FOLDER))
            .collect();
        expected.push(Self::CAB_NAME.to_owned());

        if manifest.files.len() != expected.len() {
            return false;
        }
        let distinct: HashSet<String> = manifest
            .files
            .iter()
            .map(|f| f.path.to_lowercase())
            .collect();
        if distinct.len() != expected.len() {
            return false;
        }
        if !manifest
            .files
            .iter()
            .all(|f| expected.iter().any(|e| eq_ignore_case(e, &f.path)))
        {
            return false;
        }
        let Some(cab) = manifest
            .files
            .iter()
            .find(|f| eq_ignore_case(&f.path, Self::CAB_NAME))
        else {
            return false;
        };
        cab.bytes == pin.bytes && cab.sha256.eq_ignore_ascii_case(&pin.sha256)
    }

    fn lists_inf(manifest: &PackageManifest, exported_inf: &str, export_root: &Path) -> bool {
        let Ok(folder) = DriverExportPaths::export_folder_in(export_root, exported_inf) else {
            return false;
        };
        let Ok(full) = DriverExportPaths::exported_inf_in(export_root, exported_inf) else {
            return false;
        };
        let folder_str = folder.to_string_lossy();
        let full_str = full.to_string_lossy();
        let prefix = format!(r"{folder_str}\");
        if full_str.len() <= prefix.len() || !full_str[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            return false;
        }
        let rel = &full_str[prefix.len()..];
        manifest.files.iter().any(|f| eq_ignore_case(&f.path, rel))
    }

    fn is_catalog_folder(folder: &str, export_root: &Path) -> bool {
        let Ok(full) = DriverExportPaths::under_export_root_in(export_root, folder) else {
            return false;
        };
        let full_str = full.to_string_lossy();
        let root_str = export_root.to_string_lossy().replace('/', "\\");
        let root_trimmed = root_str.trim_end_matches('\\');
        let Some((parent, name)) = split_last_win_sep(&full_str) else {
            return false;
        };
        parent.eq_ignore_ascii_case(root_trimmed) && name.contains("-catalog-")
    }

    fn is_copy_of(exported_inf: &str, package: &DriverPackage, export_root: &Path) -> bool {
        let Ok(folder) = DriverExportPaths::export_folder_in(export_root, exported_inf) else {
            return false;
        };
        let inf_name = win_file_name(exported_inf);
        let folder_str = folder.to_string_lossy();
        let folder_name = win_file_name(&folder_str);
        let suffix = format!("-{}", package.package_id);
        eq_ignore_case(inf_name, &package.original_inf)
            && folder_name.len() >= suffix.len()
            && folder_name[folder_name.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
    }

    fn by_microsoft(signer: Option<&FileSigner>) -> bool {
        signer.is_some_and(|s| {
            s.name == DriverUpdates::SIGNER
                && s.root.eq_ignore_ascii_case(DriverUpdates::MICROSOFT_ROOT)
        })
    }

    fn before(s: &DriverUpdateSnapshot, package: &StorePackage) -> bool {
        s.store_before
            .iter()
            .any(|id| eq_ignore_case(id, &package.package_id))
    }

    fn installer(s: &DriverUpdateSnapshot) -> &'static str {
        match s.source {
            DriverSource::Catalog => "pnputil",
            DriverSource::WindowsUpdate => "Windows Update",
        }
    }

    fn whose(s: &DriverUpdateSnapshot) -> &'static str {
        match s.source {
            DriverSource::Catalog => "the Update Catalog's",
            DriverSource::WindowsUpdate => "Windows Update's",
        }
    }

    fn package_of(
        ctx: &PlatformContext,
        device: &DriverDevice,
    ) -> PlatformResult<Option<StorePackage>> {
        match device.published_inf.as_deref() {
            Some(inf) => ctx.drivers.package(inf),
            None => Ok(None),
        }
    }

    fn on_package(
        ctx: &PlatformContext,
        device: &DriverDevice,
        package_id: &str,
    ) -> PlatformResult<bool> {
        Ok(Self::package_of(ctx, device)?
            .is_some_and(|p| eq_ignore_case(&p.package_id, package_id)))
    }

    fn in_store(ctx: &PlatformContext, package: &DriverPackage) -> PlatformResult<bool> {
        if is_oem(&package.published_name) {
            Ok(ctx
                .drivers
                .store()?
                .iter()
                .any(|p| eq_ignore_case(&p.package_id, &package.package_id)))
        } else {
            Ok(ctx
                .drivers
                .package(&package.published_name)?
                .is_some_and(|p| eq_ignore_case(&p.package_id, &package.package_id)))
        }
    }

    fn added(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        s: &DriverUpdateSnapshot,
    ) -> PlatformResult<Vec<StorePackage>> {
        Ok(ctx
            .drivers
            .store()?
            .into_iter()
            .filter(|p| {
                !Self::before(s, p)
                    && driver
                        .inf_names
                        .iter()
                        .any(|i| eq_ignore_case(i, &p.original_inf))
            })
            .collect())
    }

    fn ours(
        driver: &AllowedDriver,
        s: &DriverUpdateSnapshot,
        current: &StorePackage,
        device: &DriverDevice,
    ) -> bool {
        !Self::before(s, current)
            && driver
                .inf_names
                .iter()
                .any(|i| eq_ignore_case(i, &current.original_inf))
            && DriverUpdates::lists(driver, device.provider.as_deref())
            && Self::same_class(driver, device) == Some(true)
    }

    fn unverified(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        s: &DriverUpdateSnapshot,
        now: &StorePackage,
        device: &DriverDevice,
    ) -> Option<String> {
        if !driver
            .inf_names
            .iter()
            .any(|i| eq_ignore_case(i, &now.original_inf))
        {
            return Some(format!(
                "{} installed {}, not {}.",
                Self::installer(s),
                now.original_inf,
                driver.inf_names.join(" or ")
            ));
        }
        if !DriverUpdates::lists(driver, device.provider.as_deref()) {
            return Some(format!(
                "{} installed a driver from {}, not {}.",
                Self::installer(s),
                device
                    .provider
                    .as_deref()
                    .unwrap_or("a provider it doesn't name"),
                driver.publisher
            ));
        }
        if Self::same_class(driver, device) != Some(true) {
            return Some(format!(
                "{} installed a {} driver, not a {} one.",
                Self::installer(s),
                device.class_name.as_deref().unwrap_or("classless"),
                driver.class_name
            ));
        }
        if device.problem != Some(Self::NEEDS_RESTART)
            && !Self::at_floor(
                driver,
                device.version.as_deref().and_then(parse_dotnet_version),
            )
        {
            return Some(format!(
                "{} installed {} {}, below {}.",
                Self::installer(s),
                driver.name,
                device.version.as_deref().unwrap_or("of no version"),
                driver.min_version
            ));
        }
        if s.source == DriverSource::WindowsUpdate {
            return Self::unverified_wu_catalog(ctx, now);
        }
        None
    }

    fn unverified_wu_catalog(ctx: &PlatformContext, package: &StorePackage) -> Option<String> {
        let catalog = match ctx.drivers.catalog_file(package) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Some(
                    "Windows Update installed a driver without an applicable catalog declaration."
                        .to_string(),
                );
            }
            Err(e) => {
                return Some(format!(
                    "Windows Update installed a driver whose catalog could not be verified: {}.",
                    e.to_string().trim_end_matches('.')
                ));
            }
        };
        match ctx.driver_catalog.signer(&catalog) {
            Ok(signer) if Self::by_microsoft(signer.as_ref()) => None,
            Ok(_) => Some(
                "Windows Update installed a driver whose catalog signature does not match the required Microsoft publisher and root."
                    .to_string(),
            ),
            Err(e) => Some(format!(
                "Windows Update installed a driver whose catalog could not be verified: {}.",
                e.to_string().trim_end_matches('.')
            )),
        }
    }

    fn remove_download(ctx: &PlatformContext, folder: &str) {
        let _ = ctx.driver_catalog.remove(folder);
    }

    fn remove_export(ctx: &PlatformContext, export: &str) {
        let _ = ctx.drivers.remove_export(export);
    }

    fn remove_export_opt(ctx: &PlatformContext, s: &DriverUpdateSnapshot) {
        if let Some(ref export) = s.export_inf {
            Self::remove_export(ctx, export);
        }
    }

    fn refresh_net(ctx: &PlatformContext, driver: &AllowedDriver) -> PlatformResult<()> {
        if driver.class_guid == DriverUpdates::NET {
            ctx.net_adapters.refresh()?;
        }
        Ok(())
    }

    fn make_driver_package(package: &StorePackage, device: &DriverDevice) -> DriverPackage {
        DriverPackage {
            published_name: package.published_name.clone(),
            package_id: package.package_id.clone(),
            original_inf: package.original_inf.clone(),
            version: device.version.clone(),
            date: device.date,
            provider: device.provider.clone(),
        }
    }

    fn install_from_catalog(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        s: DriverUpdateSnapshot,
        catalog: CatalogRecord,
    ) -> Result<AppliedChange, HandlerError> {
        let export_root = ctx.drivers.export_root();
        let last_pin = driver.catalog.last();
        let Some(pin) = Self::pin_of(driver, &catalog)
            .filter(|p| last_pin == Some(*p))
            .filter(|_| Self::is_catalog_folder(&catalog.folder, &export_root))
        else {
            return Err(err_failed(Self::NOT_PINNED));
        };
        let Some(manifest) = catalog
            .manifest
            .as_ref()
            .filter(|m| Self::matches_pin(m, pin))
        else {
            return Err(err_failed(Self::NOT_PINNED));
        };

        let inf_path = join_win_path(
            &join_win_path(&catalog.folder, Self::FILES_FOLDER),
            &pin.inf,
        );
        let stage_res = ctx.drivers.stage_and_install(&inf_path, manifest);
        let code = match stage_res {
            Ok(c) => {
                Self::remove_download(ctx, &catalog.folder);
                c
            }
            Err(err) if is_timeout_error(&err) => {
                let mut running_snap = s;
                running_snap.installer_running = true;
                let json = serialize_snapshot(&running_snap)?;
                return Err(err_recorded(err.to_string(), Some(json)));
            }
            Err(err) => {
                Self::remove_download(ctx, &catalog.folder);
                return Err(err_platform(err));
            }
        };

        if code == Self::NO_DEVICE_TOOK_IT {
            let device = ctx.drivers.get(&s.instance_id).map_err(err_platform)?;
            Self::remove_staged(ctx, &s, pin, device.as_ref())?;
            if let Some(ref d) = device
                && Self::on_package(ctx, d, &s.previous.package_id).map_err(err_platform)?
            {
                return Err(err_skipped(format!(
                    "Windows Update doesn't offer a newer {} for this PC, and Windows ranks the driver it has above the Update Catalog's; nothing was installed.",
                    driver.name
                )));
            }
            let mut not_installed = s;
            not_installed.not_installed = true;
            let json = serialize_snapshot(&not_installed)?;
            let msg = match device {
                None => {
                    "The device went away while pnputil installed its driver; nothing was installed."
                        .to_string()
                }
                Some(d) => format!(
                    "Windows moved the device to another driver ({}) while pnputil ran; nothing was installed.",
                    d.version.as_deref().unwrap_or("")
                ),
            };
            return Err(err_recorded(msg, Some(json)));
        }

        Self::settle(ctx, driver, s, code == Self::RESTART_REQUIRED, None)
    }

    fn remove_staged(
        ctx: &PlatformContext,
        s: &DriverUpdateSnapshot,
        pin: &CatalogPackage,
        device: Option<&DriverDevice>,
    ) -> Result<(), HandlerError> {
        let running = match device {
            Some(d) => Self::package_of(ctx, d)
                .map_err(err_platform)?
                .map(|p| p.package_id),
            None => None,
        };
        let store = ctx.drivers.store().map_err(err_platform)?;
        for added in store.into_iter().filter(|p| {
            !Self::before(s, p)
                && eq_ignore_case(&p.original_inf, &pin.inf)
                && running
                    .as_deref()
                    .is_none_or(|r| !eq_ignore_case(&p.package_id, r))
        }) {
            if let Err(err) = ctx.drivers.delete(&added.published_name) {
                let mut not_installed = s.clone();
                not_installed.not_installed = true;
                let json = serialize_snapshot(&not_installed)?;
                return Err(err_recorded(
                    format!(
                        "No device took the Update Catalog's driver, and Zeroframe couldn't take {} back out of the driver store ({}). Remove it with: pnputil /delete-driver {}",
                        added.published_name,
                        err.to_string().trim_end_matches('.'),
                        added.published_name
                    ),
                    Some(json),
                ));
            }
        }
        Ok(())
    }

    fn settle(
        ctx: &PlatformContext,
        driver: &AllowedDriver,
        s: DriverUpdateSnapshot,
        reboot_required: bool,
        failure: Option<PlatformError>,
    ) -> Result<AppliedChange, HandlerError> {
        let prev_pkg_id = s.previous.package_id.clone();
        let limit = if reboot_required {
            Self::SETTLE_BEFORE_RESTART
        } else {
            Self::SETTLE_TIME
        };
        let device = ctx
            .drivers
            .wait_for(
                &s.instance_id,
                &mut |d| match d {
                    None => true,
                    Some(dev) if dev.problem == Some(Self::NEEDS_RESTART) => true,
                    Some(dev) => !Self::on_package(ctx, dev, &prev_pkg_id).unwrap_or(false),
                },
                limit,
            )
            .map_err(err_platform)?;

        let Some(device) = device else {
            return Err(err_failed(format!(
                "The device went away while {} installed its driver. Undo once it's back.",
                Self::installer(&s)
            )));
        };

        if Self::on_package(ctx, &device, &s.previous.package_id).map_err(err_platform)? {
            let waits = reboot_required || device.problem == Some(Self::NEEDS_RESTART);
            if failure.is_none() && waits {
                let mut waiting = s;
                waiting.awaiting_restart = true;
                return Ok(applied_with(Some(serialize_snapshot(&waiting)?), true));
            }
            if let Some(err) = failure {
                if waits {
                    return Err(err_platform(err));
                }
                if let PlatformError::WindowsUpdateUnavailable { message, .. } = err {
                    return Err(err_skipped(message));
                }
                let mut unchanged = s;
                unchanged.not_installed = true;
                let json = serialize_snapshot(&unchanged)?;
                return Err(err_recorded(err.to_string(), Some(json)));
            }
            let installer_name = Self::installer(&s);
            let mut unchanged = s;
            unchanged.not_installed = true;
            let json = serialize_snapshot(&unchanged)?;
            return Err(err_recorded(
                format!(
                    "{installer_name} finished, but the device kept its driver; nothing changed."
                ),
                Some(json),
            ));
        }

        Self::refresh_net(ctx, driver).map_err(err_platform)?;
        let Some(now) = Self::package_of(ctx, &device).map_err(err_platform)? else {
            return Err(err_failed(Self::NO_DRIVER));
        };
        if Self::before(&s, &now) {
            let whose = Self::whose(&s);
            let mut not_installed = s;
            not_installed.not_installed = true;
            let json = serialize_snapshot(&not_installed)?;
            return Err(err_recorded(
                format!(
                    "The device moved to {}, a package that was there before, not {whose} new one.",
                    now.original_inf
                ),
                Some(json),
            ));
        }

        let mut installed = InstalledDriver {
            package: Self::make_driver_package(&now, &device),
            verified: false,
            problem: device.problem,
        };
        if let Some(why) = Self::unverified(ctx, driver, &s, &now, &device) {
            let mut snap = s;
            snap.installed = Some(installed);
            let json = serialize_snapshot(&snap)?;
            return Err(err_recorded(why, Some(json)));
        }
        installed.verified = true;
        let restart = reboot_required || device.problem == Some(Self::NEEDS_RESTART);
        let mut snap = s;
        snap.installed = Some(installed);
        Ok(applied_with(Some(serialize_snapshot(&snap)?), restart))
    }

    fn roll_back(
        ctx: &PlatformContext,
        requires_closed: &[String],
        driver: &AllowedDriver,
        s: DriverUpdateSnapshot,
        current: &StorePackage,
    ) -> Result<RestoreOutcome, HandlerError> {
        Self::require_closed(requires_closed, ctx, "undoing")?;
        let mut target = s.previous.package_id.clone();
        if !Self::in_store(ctx, &s.previous).map_err(err_platform)? {
            let Some(ref export_inf) = s.export_inf else {
                return Err(err_failed(format!(
                    "The driver from before ({}) is gone from Windows' driver store and Zeroframe has no copy; nothing was undone. The new driver stays.",
                    s.previous.version.as_deref().unwrap_or("")
                )));
            };
            let Some(ref manifest) = s.export_manifest else {
                return Err(err_failed(format!(
                    "The driver from before ({}) is gone from Windows' driver store, and Zeroframe's copy of it has no record of its files, so Zeroframe doesn't reinstall it; nothing was undone. The new driver stays.",
                    s.previous.version.as_deref().unwrap_or("")
                )));
            };
            let before_names: HashSet<String> = ctx
                .drivers
                .store()
                .map_err(err_platform)?
                .into_iter()
                .map(|p| p.published_name.to_lowercase())
                .collect();
            if let Err(err) = ctx.drivers.stage(export_inf, manifest) {
                return Err(err_failed(format!(
                    "The driver from before ({}) is gone from Windows' driver store, and Zeroframe's copy of it couldn't go back ({}); nothing was undone. The new driver stays.",
                    s.previous.version.as_deref().unwrap_or(""),
                    err.to_string().trim_end_matches('.')
                )));
            }
            target = ctx
                .drivers
                .store()
                .map_err(err_platform)?
                .into_iter()
                .find(|p| {
                    !before_names.contains(&p.published_name.to_lowercase())
                        && eq_ignore_case(&p.original_inf, &s.previous.original_inf)
                })
                .map(|p| p.package_id)
                .ok_or_else(|| {
                    err_failed(format!(
                        "Windows didn't take back Zeroframe's copy of the driver from before ({}); nothing was undone.",
                        s.previous.version.as_deref().unwrap_or("")
                    ))
                })?;
        }
        let code = ctx
            .drivers
            .delete(&current.published_name)
            .map_err(err_platform)?;
        Self::finish(ctx, requires_closed, driver, s, &target, code)
    }

    fn finish(
        ctx: &PlatformContext,
        requires_closed: &[String],
        driver: &AllowedDriver,
        s: DriverUpdateSnapshot,
        target: &str,
        code: i32,
    ) -> Result<RestoreOutcome, HandlerError> {
        let prev_ver_str = s.previous.version.as_deref().unwrap_or("");
        let by_hand = format!(
            "In Device Manager: the device > Update driver > Browse my computer > Let me pick > {prev_ver_str}."
        );
        let removed_msg = |d: Option<&DriverDevice>| {
            format!(
                "Removed {} driver, but the device now runs {} rather than {prev_ver_str}",
                Self::whose(&s),
                d.and_then(|x| x.version.as_deref()).unwrap_or("no driver")
            )
        };
        let is_back = |d: Option<&DriverDevice>| -> bool {
            let Some(dev) = d else {
                return false;
            };
            let on_target = Self::on_package(ctx, dev, target).unwrap_or(false)
                || Self::on_package(ctx, dev, &s.previous.package_id).unwrap_or(false);
            on_target && dev.version == s.previous.version
        };

        let mut device: Option<DriverDevice> =
            match ctx
                .drivers
                .wait_for(&s.instance_id, &mut |d| is_back(d), Self::SETTLE_TIME)
            {
                Ok(d) => d,
                Err(err) => return Err(Self::unfinished(ctx, &s, err.to_string())),
            };

        if !is_back(device.as_ref())
            && let Some(ref export_inf) = s.export_inf
        {
            let Some(ref manifest) = s.export_manifest else {
                return Err(Self::unfinished(
                    ctx,
                    &s,
                    format!(
                        "{}, and Zeroframe's copy of the driver from before has no record of its files, so Zeroframe doesn't reinstall it. {by_hand}",
                        removed_msg(device.as_ref())
                    ),
                ));
            };
            if let Err(err) = Self::require_closed(requires_closed, ctx, "undoing") {
                return Err(Self::unfinished(ctx, &s, err.message().to_owned()));
            }
            match ctx.drivers.stage_and_install(export_inf, manifest) {
                Ok(_) => {}
                Err(PlatformError::PackageChanged(msg)) => {
                    let cur_dev = ctx.drivers.get(&s.instance_id).ok().flatten();
                    return Err(Self::unfinished(
                        ctx,
                        &s,
                        format!(
                            "{}, and Zeroframe's copy of the driver from before changed since Zeroframe made it, so it can't be used again ({}). {by_hand}",
                            removed_msg(cur_dev.as_ref()),
                            msg.trim_end_matches('.')
                        ),
                    ));
                }
                Err(err) => return Err(Self::unfinished(ctx, &s, err.to_string())),
            }
            device =
                match ctx
                    .drivers
                    .wait_for(&s.instance_id, &mut |d| is_back(d), Self::SETTLE_TIME)
                {
                    Ok(d) => d,
                    Err(err) => return Err(Self::unfinished(ctx, &s, err.to_string())),
                };
        }

        Self::refresh_net(ctx, driver).map_err(err_platform)?;
        if !is_back(device.as_ref()) {
            return Err(Self::unfinished(
                ctx,
                &s,
                format!(
                    "{}. Undo again to retry, or in Device Manager: the device > Update driver > Browse my computer > Let me pick > {prev_ver_str}.",
                    removed_msg(device.as_ref())
                ),
            ));
        }

        Self::remove_export_opt(ctx, &s);
        let restart = code == Self::RESTART_REQUIRED
            || device
                .as_ref()
                .is_some_and(|d| d.problem == Some(Self::NEEDS_RESTART));
        Ok(restore_with(restart, None, None))
    }

    fn unfinished(
        ctx: &PlatformContext,
        s: &DriverUpdateSnapshot,
        message: String,
    ) -> HandlerError {
        let current_pkg = ctx
            .drivers
            .get(&s.instance_id)
            .ok()
            .flatten()
            .and_then(|d| Self::package_of(ctx, &d).ok().flatten())
            .map(|p| p.package_id)
            .unwrap_or_default();
        let mut updated = s.clone();
        updated.undone = Some(current_pkg);
        let json = serde_json::to_string(&updated).ok();
        err_recorded(message, json)
    }
}

impl OperationHandler for DriverUpdateHandler {
    fn kind(&self) -> &'static str {
        "driverUpdate"
    }

    fn is_install_operation(&self) -> bool {
        true
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::DriverUpdate { driver, .. } = op else {
            return format!("Invalid driverUpdate op: {}", op.op_kind_name());
        };
        match DriverUpdates::find(driver) {
            Some(entry) => {
                let source = if entry.catalog.is_empty() {
                    "Windows Update"
                } else {
                    "Windows Update or Microsoft's Update Catalog"
                };
                let keep = if entry.undo == DriverUndo::Keep {
                    " (stays installed on undo)"
                } else {
                    ""
                };
                format!(
                    "Install {} {} or newer from {source}{keep}",
                    entry.name, entry.min_version
                )
            }
            None => format!("Install driver {driver} from Windows Update"),
        }
    }

    // Read-only: never queries Windows Update or the Update Catalog.
    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::DriverUpdate {
            driver: driver_id,
            requires_closed,
        } = op
        else {
            return eval_unknown("Invalid operation for DriverUpdateHandler");
        };
        let driver = match Self::entry(driver_id, requires_closed) {
            Ok(d) => d,
            Err(e) => return eval_unknown(e.to_string()),
        };
        let (device, absent) = match Self::device(ctx, driver) {
            Ok(r) => r,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let Some(device) = device else {
            return eval_not_applicable(absent.unwrap_or_default());
        };
        if Self::same_class(driver, &device) == Some(false) {
            return eval_not_applicable(format!(
                "Blocked: the device runs a {} driver",
                device.class_name.as_deref().unwrap_or("different")
            ));
        }
        let target = format!("{} or newer", driver.min_version);
        let version = device.version.as_deref().and_then(parse_dotnet_version);
        let listed = DriverUpdates::lists(driver, device.provider.as_deref());
        if listed && Self::at_floor(driver, version) {
            let note = Self::notes(&[
                (device.problem == Some(Self::NEEDS_RESTART))
                    .then(|| "Restart Windows to finish installing it.".to_string()),
                (driver.undo == DriverUndo::Keep).then(|| {
                    format!(
                        "Stays installed on undo: {}.",
                        driver.keep_reason.as_deref().unwrap_or("")
                    )
                }),
            ]);
            return eval_of(true, device.version.as_deref().unwrap_or(""), target, note);
        }
        if device.problem == Some(Self::NEEDS_RESTART) {
            return eval_unknown("Restart Windows to finish installing its driver");
        }
        if listed && version.is_none() {
            return eval_unknown("Windows doesn't report the driver's version");
        }
        if let Some(blocked) = Self::blocker(ctx) {
            return eval_not_applicable(blocked);
        }
        let close_note = match Self::running(requires_closed, ctx) {
            Ok(Some(running)) => Some(format!("Close {running} before applying.")),
            Ok(None) => None,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let note = Self::notes(&[
            if listed {
                driver.floor_note.clone()
            } else {
                None
            },
            close_note,
        ]);
        eval_of(
            false,
            format!(
                "{} ({})",
                device.version.as_deref().unwrap_or("no driver"),
                device.provider.as_deref().unwrap_or("no provider")
            ),
            target,
            note,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::DriverUpdate {
            driver: driver_id,
            requires_closed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let driver = Self::entry(driver_id, requires_closed)?;
        if !ctx.is_elevated {
            return Err(err_permission("Installing a driver needs admin."));
        }
        if ctx.windows_update.runs_as_system() {
            return Err(err_failed(WindowsUpdateInfo::FROM_SERVICE));
        }
        let (device, absent) = Self::device(ctx, driver).map_err(err_platform)?;
        let Some(device) = device else {
            return Err(err_failed(format!("{}.", absent.unwrap_or_default())));
        };
        Self::require_closed(requires_closed, ctx, "installing")?;
        if let Some(blocked) = Self::blocker(ctx) {
            return Err(err_skipped(format!("{blocked}.")));
        }
        let Some(previous) = Self::package_of(ctx, &device).map_err(err_platform)? else {
            return Err(err_skipped(
                "The current driver's package isn't in Windows' driver store, so undo couldn't put it back. Zeroframe leaves it.",
            ));
        };

        // Windows Update first; only when it offers nothing newer, the pinned Update Catalog package.
        let offer = Self::choose(ctx, driver, &device)?;
        let catalog = if offer.is_none() {
            Some(Self::fetch(ctx, driver, &device)?)
        } else {
            None
        };

        let mut export_inf: Option<String> = None;
        let mut export_manifest: Option<PackageManifest> = None;

        let build = (|| -> Result<String, HandlerError> {
            if let Some(ref o) = offer
                && !o.downloaded
            {
                Self::unavailable(ctx.windows_update.download(&o.update_id, o.revision))?;
            }
            if driver.undo == DriverUndo::RollBack && is_oem(&previous.published_name) {
                match ctx.drivers.export(&previous.published_name) {
                    Ok(exported) => {
                        export_inf = Some(exported.inf);
                        export_manifest = Some(exported.manifest);
                    }
                    Err(e) => {
                        return Err(err_failed(format!(
                            "Couldn't save a copy of the current driver, so nothing was installed: {e}"
                        )));
                    }
                }
            }
            let store_before: Vec<String> = ctx
                .drivers
                .store()
                .map_err(err_platform)?
                .into_iter()
                .map(|p| p.package_id)
                .collect();
            let offer_record = offer.as_ref().map(|o| OfferRecord {
                update_id: o.update_id.clone(),
                revision: o.revision,
                title: o.title.clone(),
                hardware_id: o.hardware_id.clone().unwrap_or_default(),
                provider: o.provider.clone(),
                date: o.date,
            });
            let source = if catalog.is_some() {
                DriverSource::Catalog
            } else {
                DriverSource::WindowsUpdate
            };
            serialize_snapshot(&DriverUpdateSnapshot {
                instance_id: device.instance_id.clone(),
                previous: Self::make_driver_package(&previous, &device),
                store_before,
                offer: offer_record,
                export_inf: export_inf.clone(),
                at: clock.now_utc(),
                installed: None,
                awaiting_restart: false,
                source,
                catalog: catalog.clone(),
                not_installed: false,
                installer_running: false,
                undone: None,
                kept_on_undo: false,
                export_manifest: export_manifest.clone(),
            })
        })();

        if build.is_err() {
            if let Some(ref cat) = catalog {
                Self::remove_download(ctx, &cat.folder);
            }
            if let Some(ref exp) = export_inf {
                Self::remove_export(ctx, exp);
            }
        }
        build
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
        let Operation::DriverUpdate {
            driver: driver_id,
            requires_closed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let driver = Self::entry(driver_id, requires_closed)?;
        let s = Self::read_snapshot(captured_snapshot)?;
        Self::require_closed(requires_closed, ctx, "installing")?;

        if let Some(catalog) = s.catalog.clone() {
            return Self::install_from_catalog(ctx, driver, s, catalog);
        }
        let offer = s
            .offer
            .as_ref()
            .ok_or_else(|| err_failed("Driver update snapshot is missing Windows Update offer."))?;
        let install_res = ctx.windows_update.install(&offer.update_id, offer.revision);
        let result = match install_res {
            Ok(r) => r,
            Err(PlatformError::WindowsUpdateUnavailable { message, .. })
                if ctx
                    .drivers
                    .get(&s.instance_id)
                    .ok()
                    .flatten()
                    .is_some_and(|d| {
                        Self::on_package(ctx, &d, &s.previous.package_id).unwrap_or(false)
                    }) =>
            {
                return Err(err_skipped(message));
            }
            Err(e) => return Err(err_platform(e)),
        };
        let failure = if result.succeeded {
            None
        } else {
            Some(WindowsUpdateInfo::describe(result.hresult, "install it"))
        };
        Self::settle(ctx, driver, s, result.reboot_required, failure)
    }

    fn restore(
        &self,
        op: &Operation,
        snapshot: &str,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
        _writes: Option<&mut RegistryWrites>,
        checkpoint: Option<&mut dyn RestoreCheckpoint>,
    ) -> Result<RestoreOutcome, HandlerError> {
        let Operation::DriverUpdate {
            driver: driver_id,
            requires_closed,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let driver = Self::entry(driver_id, requires_closed)?;
        let mut s = Self::read_snapshot(snapshot)?;

        let export_root = ctx.drivers.export_root();
        // Validate catalog pin and folder before touching anything.
        if let Some(ref catalog) = s.catalog
            && (Self::pin_of(driver, catalog).is_none()
                || !Self::is_catalog_folder(&catalog.folder, &export_root))
        {
            return Err(err_failed(Self::NOT_PINNED));
        }
        // Validate export copy path and manifest.
        if let Some(ref export) = s.export_inf
            && (!Self::is_copy_of(export, &s.previous, &export_root)
                || s.export_manifest
                    .as_ref()
                    .is_some_and(|files| !Self::lists_inf(files, export, &export_root)))
        {
            return Err(err_failed(Self::NOT_THE_ENTRYS));
        }
        if ctx.windows_update.runs_as_system() {
            return Err(err_failed("Undo this from the Zeroframe app."));
        }
        if s.installer_running && ctx.processes.is_running("pnputil").map_err(err_platform)? {
            return Err(err_failed(
                "pnputil is still installing the driver. Undo this again once it has finished.",
            ));
        }
        if let Some(ref left) = s.catalog {
            Self::remove_download(ctx, &left.folder);
        }
        let device = ctx
            .drivers
            .get(&s.instance_id)
            .map_err(err_platform)?
            .ok_or_else(|| err_failed("The device isn't connected; undo again once it is."))?;
        if !device
            .hardware_ids
            .iter()
            .any(|id| DriverUpdates::covers(driver, id))
        {
            return Err(err_failed(Self::NOT_THE_ENTRYS));
        }
        let (only, problem) = Self::device(ctx, driver).map_err(err_platform)?;
        if only
            .as_ref()
            .is_none_or(|o| !eq_ignore_case(&o.instance_id, &device.instance_id))
        {
            return Err(err_failed(match problem {
                None => Self::NOT_THE_ENTRYS.to_string(),
                Some(p) => format!("{p}; nothing was undone."),
            }));
        }

        if Self::on_package(ctx, &device, &s.previous.package_id).map_err(err_platform)? {
            let pending_restart = ctx.drivers.started_at() <= s.at
                && (s.awaiting_restart
                    || (s.installed.is_none()
                        && !s.not_installed
                        && !Self::added(ctx, driver, &s)
                            .map_err(err_platform)?
                            .is_empty()));
            if pending_restart {
                return Err(err_failed(
                    "Windows finishes installing the new driver when it restarts. Restart Windows, then undo this again.",
                ));
            }
            Self::remove_export_opt(ctx, &s);
            return Ok(restore_ok());
        }

        if let Some(ref after) = s.undone {
            let cur_pkg_id = Self::package_of(ctx, &device)
                .map_err(err_platform)?
                .map(|p| p.package_id)
                .unwrap_or_default();
            if eq_ignore_case(&cur_pkg_id, after) {
                let target = s.previous.package_id.clone();
                return Self::finish(ctx, requires_closed, driver, s, &target, 0);
            }
        }

        let Some(current) = Self::package_of(ctx, &device).map_err(err_platform)? else {
            return Err(err_failed(Self::NO_DRIVER));
        };

        let verified = if let Some(ref installed) = s.installed
            && eq_ignore_case(&current.package_id, &installed.package.package_id)
            && !Self::before(&s, &current)
        {
            installed.verified
        } else if s.installed.is_none()
            && !s.not_installed
            && Self::ours(driver, &s, &current, &device)
        {
            Self::unverified(ctx, driver, &s, &current, &device).is_none()
        } else {
            Self::remove_export_opt(ctx, &s);
            return Ok(restore_with(
                false,
                Some(format!(
                    "It runs another driver now ({}); Zeroframe leaves it.",
                    device.version.as_deref().unwrap_or("")
                )),
                None,
            ));
        };

        if driver.undo == DriverUndo::Keep && verified {
            s.kept_on_undo = true;
            let json = serialize_snapshot(&s)?;
            return Ok(restore_with(
                device.problem == Some(Self::NEEDS_RESTART),
                Some(format!(
                    "{} {} stays installed: {}.",
                    driver.name,
                    device.version.as_deref().unwrap_or(""),
                    driver.keep_reason.as_deref().unwrap_or("")
                )),
                Some(json),
            ));
        }

        if !verified && s.installed.is_none() && s.source == DriverSource::WindowsUpdate {
            // Persist this rejection before mutating the PC so a retry after crash/failure
            // cannot grant Keep on a later fresh trust check.
            s.installed = Some(InstalledDriver {
                package: Self::make_driver_package(&current, &device),
                verified: false,
                problem: device.problem,
            });
            let json = serialize_snapshot(&s)?;
            save_checkpoint(checkpoint, json)?;
        }

        Self::roll_back(ctx, requires_closed, driver, s, &current)
    }
}

fn is_oem(published_name: &str) -> bool {
    published_name.len() >= 7
        && published_name[..3].eq_ignore_ascii_case("oem")
        && published_name[published_name.len() - 4..].eq_ignore_ascii_case(".inf")
}

fn is_timeout_error(err: &PlatformError) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("still running") || lower.contains("timed out") || lower.contains("timeout")
}

fn join_win_path(base: &str, child: &str) -> String {
    format!(r"{}\{child}", base.trim_end_matches(['\\', '/']))
}

fn split_last_win_sep(path: &str) -> Option<(&str, &str)> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let idx = trimmed.rfind(['\\', '/'])?;
    Some((&trimmed[..idx], &trimmed[idx + 1..]))
}

fn win_file_name(path: &str) -> &str {
    match split_last_win_sep(path) {
        Some((_, name)) => name,
        None => path,
    }
}

fn file_stem(name: &str) -> &str {
    let fname = win_file_name(name);
    match fname.rfind('.') {
        Some(idx) if idx > 0 => &fname[..idx],
        _ => fname,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PackageFile;
    use std::path::PathBuf;

    #[test]
    fn driver_export_helpers_honor_custom_export_root() {
        let custom_root = PathBuf::from(r"D:\CustomProgramData\Zeroframe\drivers");
        let catalog_folder = r"D:\CustomProgramData\Zeroframe\drivers\amdpsp-catalog-abc";
        assert!(DriverUpdateHandler::is_catalog_folder(
            catalog_folder,
            &custom_root
        ));
        assert!(!DriverUpdateHandler::is_catalog_folder(
            r"C:\ProgramData\Zeroframe\drivers\amdpsp-catalog-abc",
            &custom_root
        ));

        let pkg = DriverPackage {
            published_name: "oem10.inf".to_owned(),
            package_id: "amdpsp.inf_amd64_12345678".to_owned(),
            original_inf: "amdpsp.inf".to_owned(),
            version: Some("5.16.0.0".to_owned()),
            date: None,
            provider: Some("AMD".to_owned()),
        };
        let exported_inf =
            r"D:\CustomProgramData\Zeroframe\drivers\2026-amdpsp.inf_amd64_12345678\amdpsp.inf";
        assert!(DriverUpdateHandler::is_copy_of(
            exported_inf,
            &pkg,
            &custom_root
        ));
        assert!(!DriverUpdateHandler::is_copy_of(
            r"C:\ProgramData\Zeroframe\drivers\2026-amdpsp.inf_amd64_12345678\amdpsp.inf",
            &pkg,
            &custom_root
        ));

        let manifest = PackageManifest {
            files: vec![PackageFile {
                path: "amdpsp.inf".to_owned(),
                bytes: 123,
                sha256: "AA".to_owned(),
            }],
        };
        assert!(DriverUpdateHandler::lists_inf(
            &manifest,
            exported_inf,
            &custom_root
        ));
        assert!(!DriverUpdateHandler::lists_inf(
            &manifest,
            r"C:\ProgramData\Zeroframe\drivers\2026-amdpsp.inf_amd64_12345678\amdpsp.inf",
            &custom_root
        ));
    }
}
