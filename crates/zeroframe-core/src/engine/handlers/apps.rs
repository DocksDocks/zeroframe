//! Application removal handlers:
//! - `AppxRemoveHandler` (`"appxRemove"`)
//! - `OneDriveHandler` (`"oneDriveUninstall"`)

use super::{
    applied_none, deserialize_snapshot, err_failed, err_platform, eval_not_applicable, eval_of,
    eval_unknown, restore_ok, serialize_snapshot, why_unread, wrong_op,
};
use crate::catalog::Guardrails;
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, Operation, RegHive, RegNative, RegValue};
use crate::platform::{Appx, AppxPackage, PlatformContext, PlatformResult, ProvisionedAppx};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

// ---------------------------------------------------------------------------
// 9. AppxRemoveHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`AppxRemoveHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppxSnapshot {
    /// Packages that were installed for any user.
    pub installed: Vec<AppxPackage>,
    /// Copies that were in the OS image. These cannot be restored offline.
    pub provisioned: Vec<ProvisionedAppx>,
    /// Deprovisioned marker keys that were absent before and got created.
    pub deprovisioned_keys: Vec<String>,
}

/// Removes an AppX package for all users and creates `Deprovisioned` marker keys first so
/// Windows feature updates do not reinstall it.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppxRemoveHandler;

impl AppxRemoveHandler {
    pub const DEPROVISIONED_ROOT: &'static str = Guardrails::APPX_DEPROVISIONED_ROOT;

    pub fn marker_key(family: &str) -> String {
        format!(r"{}\{family}", Self::DEPROVISIONED_ROOT)
    }

    /// The Deprovisioned marker keys applying the op ensures: one per family of the package
    /// installed or provisioned now.
    pub fn marker_keys(appx: &dyn Appx, name: &str) -> PlatformResult<Vec<String>> {
        let installed = appx.get_installed(name)?;
        let provisioned = appx.get_provisioned(name)?.unwrap_or_default();
        Ok(Self::families(&installed, &provisioned)
            .into_iter()
            .map(|f| Self::marker_key(&f))
            .collect())
    }

    /// Package family name from a full name: `Name_Version_Arch_ResourceId_PublisherId` -> `Name_PublisherId`.
    pub fn family_from_full_name(full_name: &str) -> String {
        let parts: Vec<&str> = full_name.split('_').collect();
        if parts.len() >= 5 {
            format!("{}_{}", parts[0], parts[parts.len() - 1])
        } else {
            full_name.to_owned()
        }
    }

    fn families(installed: &[AppxPackage], provisioned: &[ProvisionedAppx]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for p in installed {
            if seen.insert(p.family_name.to_lowercase()) {
                out.push(p.family_name.clone());
            }
        }
        for p in provisioned {
            let fam = Self::family_from_full_name(&p.package_name);
            if seen.insert(fam.to_lowercase()) {
                out.push(fam);
            }
        }
        out
    }
}

impl OperationHandler for AppxRemoveHandler {
    fn kind(&self) -> &'static str {
        "appxRemove"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::AppxRemove { name } = op else {
            return format!("Invalid appxRemove op: {}", op.op_kind_name());
        };
        format!("Remove app {name} for all users")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::AppxRemove { name } = op else {
            return eval_unknown("Invalid operation for AppxRemoveHandler");
        };
        let installed = match ctx.appx.get_installed(name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if installed.iter().any(|p| p.non_removable) {
            return eval_not_applicable("System package; Windows blocks removal");
        }
        let provisioned = match ctx.appx.get_provisioned(name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let mut parts = Vec::new();
        if !installed.is_empty() {
            parts.push("installed");
        }
        if provisioned.as_ref().is_some_and(|p| !p.is_empty()) {
            parts.push("provisioned");
        }
        let note = if provisioned.is_none() {
            Some("Provisioned copies are only visible as admin".to_string())
        } else {
            None
        };
        eval_of(
            parts.is_empty(),
            if parts.is_empty() {
                "not installed".to_string()
            } else {
                parts.join(" + ")
            },
            "removed",
            note,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::AppxRemove { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let installed = ctx.appx.get_installed(name).map_err(err_platform)?;
        let provisioned = ctx
            .appx
            .get_provisioned(name)
            .map_err(err_platform)?
            .unwrap_or_default();
        let mut deprovisioned_keys = Vec::new();
        for family in Self::families(&installed, &provisioned) {
            let key = Self::marker_key(&family);
            if !ctx
                .registry
                .key_exists(RegHive::Hklm, &key)
                .map_err(err_platform)?
            {
                deprovisioned_keys.push(key);
            }
        }
        serialize_snapshot(&AppxSnapshot {
            installed,
            provisioned,
            deprovisioned_keys,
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
        let Operation::AppxRemove { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let installed = ctx.appx.get_installed(name).map_err(err_platform)?;
        let provisioned = ctx
            .appx
            .get_provisioned(name)
            .map_err(err_platform)?
            .unwrap_or_default();

        // Mark first, so a feature update that runs mid-removal can't bring the package back.
        for family in Self::families(&installed, &provisioned) {
            let key = Self::marker_key(&family);
            ctx.registry
                .create_key(RegHive::Hklm, &key)
                .map_err(err_platform)?;
            if let Some(w) = writes.as_deref_mut() {
                w.wrote(&key);
            }
        }
        for package in &provisioned {
            ctx.appx.remove_provisioned(package).map_err(err_platform)?;
        }
        for package in &installed {
            ctx.appx.remove(package).map_err(err_platform)?;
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
        let Operation::AppxRemove { name } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: AppxSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        for key in &snap.deprovisioned_keys {
            if ctx
                .registry
                .delete_key_if_empty(RegHive::Hklm, key)
                .map_err(err_platform)?
                && let Some(w) = writes.as_deref_mut()
            {
                w.undid(key);
            }
            // Deleted, or left to what else it holds: the keys the marker came with are done with.
            if let Some(w) = writes.as_deref_mut() {
                w.undid(RegistryWrites::keys_of(key));
            }
        }

        let installed = ctx.appx.get_installed(name).map_err(err_platform)?;
        let present: HashSet<String> = installed
            .iter()
            .map(|p| p.full_name.to_lowercase())
            .collect();
        // A reinstall from the Store brings a newer version of the same family: the app is back either way.
        let families: HashSet<String> = installed
            .iter()
            .map(|p| p.family_name.to_lowercase())
            .collect();

        let mut gone = Vec::new();
        let mut gone_seen = HashSet::new();
        for package in &snap.installed {
            if present.contains(&package.full_name.to_lowercase())
                || families.contains(&package.family_name.to_lowercase())
            {
                continue;
            }
            let registered = match package.install_location.as_deref() {
                Some(loc) => ctx.appx.register(loc).map_err(err_platform)?,
                None => false,
            };
            if !registered && gone_seen.insert(package.name.to_lowercase()) {
                gone.push(package.name.clone());
            }
        }
        if !gone.is_empty() {
            return Err(err_failed(format!(
                "Windows already deleted the files of {}. Reinstall it from the Microsoft Store.",
                gone.join(", ")
            )));
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 10. OneDriveHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`OneDriveHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneDriveSnapshot {
    /// OneDrive was installed for the user, so undo sets it up again.
    pub installed: bool,
    /// The `Run` entry that would set OneDrive up at the user's next sign-in; `None` when absent.
    pub run: Option<RegValue>,
    /// The same entry under `RunOnce`; `None` when absent.
    pub run_once: Option<RegValue>,
}

/// Uninstalls the signed-in user's OneDrive app with Windows' `OneDriveSetup.exe /uninstall`
/// (never per-machine installs, never while signed in).
#[derive(Debug, Clone, Copy, Default)]
pub struct OneDriveHandler;

impl OneDriveHandler {
    pub const UNINSTALL_ROOT: &'static str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    pub const DISPLAY_NAME: &'static str = "Microsoft OneDrive";
    pub const ACCOUNTS_KEY: &'static str = r"Software\Microsoft\OneDrive\Accounts";
    pub const RUN_KEY: &'static str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    pub const RUN_ONCE_KEY: &'static str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    pub const SETUP_VALUE: &'static str = "OneDriveSetup";

    const MACHINE_KEYS: &'static [&'static str] = &[
        r"SOFTWARE\Microsoft\OneDrive",
        r"SOFTWARE\WOW6432Node\Microsoft\OneDrive",
    ];

    fn installed(ctx: &PlatformContext) -> PlatformResult<bool> {
        for subkey in ctx
            .registry
            .sub_key_names(RegHive::Hkcu, Self::UNINSTALL_ROOT)?
        {
            let path = format!(r"{}\{subkey}", Self::UNINSTALL_ROOT);
            if let Some(val) = ctx.registry.get(RegHive::Hkcu, &path, "DisplayName")?
                && matches!(val.to_native(), Ok(RegNative::String(ref s)) if s == Self::DISPLAY_NAME)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn signed_in(ctx: &PlatformContext) -> PlatformResult<bool> {
        for account in ctx
            .registry
            .sub_key_names(RegHive::Hkcu, Self::ACCOUNTS_KEY)?
        {
            let path = format!(r"{}\{account}", Self::ACCOUNTS_KEY);
            if let Some(val) = ctx.registry.get(RegHive::Hkcu, &path, "UserEmail")?
                && matches!(val.to_native(), Ok(RegNative::String(ref s)) if !s.is_empty())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn waiting(ctx: &PlatformContext, key: &str) -> PlatformResult<Option<RegValue>> {
        ctx.registry.get(RegHive::Hkcu, key, Self::SETUP_VALUE)
    }
}

impl OperationHandler for OneDriveHandler {
    fn kind(&self) -> &'static str {
        "oneDriveUninstall"
    }

    fn describe(&self, _op: &Operation) -> String {
        "Uninstall the OneDrive app for this account".to_string()
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        if !matches!(op, Operation::OneDriveUninstall) {
            return eval_unknown("Invalid operation for OneDriveHandler");
        }
        for key in Self::MACHINE_KEYS {
            match ctx.registry.get(RegHive::Hklm, key, "Version") {
                Ok(Some(_)) => {
                    return eval_not_applicable(
                        "Installed for all users; uninstall it in Settings > Apps",
                    );
                }
                Ok(None) => {}
                Err(e) => return eval_unknown(why_unread(&e, ctx)),
            }
        }
        let installed = match Self::installed(ctx) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let run = match Self::waiting(ctx, Self::RUN_KEY) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let run_once = match Self::waiting(ctx, Self::RUN_ONCE_KEY) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let waiting = run.is_some() || run_once.is_some();
        let current = if installed {
            "installed"
        } else if waiting {
            "installs at next sign-in"
        } else {
            "not installed"
        };
        eval_of(!installed && !waiting, current, "not installed", None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        if !matches!(op, Operation::OneDriveUninstall) {
            return Err(wrong_op(self.kind(), op));
        }
        let installed = Self::installed(ctx).map_err(err_platform)?;
        if installed && Self::signed_in(ctx).map_err(err_platform)? {
            return Err(err_failed(
                "OneDrive is signed in. Unlink this PC in OneDrive's settings first.",
            ));
        }
        // The user's own copy, which the Uninstall entry names, is never run.
        if installed && ctx.one_drive.find().map_err(err_platform)?.is_none() {
            return Err(err_failed(
                "Windows has no OneDriveSetup.exe. Uninstall OneDrive in Settings > Apps.",
            ));
        }
        let run = Self::waiting(ctx, Self::RUN_KEY).map_err(err_platform)?;
        let run_once = Self::waiting(ctx, Self::RUN_ONCE_KEY).map_err(err_platform)?;
        serialize_snapshot(&OneDriveSnapshot {
            installed,
            run,
            run_once,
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
        if !matches!(op, Operation::OneDriveUninstall) {
            return Err(wrong_op(self.kind(), op));
        }
        if Self::installed(ctx).map_err(err_platform)? {
            ctx.one_drive.uninstall().map_err(err_platform)?;
            if Self::installed(ctx).map_err(err_platform)? {
                return Err(err_failed(
                    "OneDrive's uninstaller finished, but OneDrive is still installed.",
                ));
            }
        }
        ctx.registry
            .delete(RegHive::Hkcu, Self::RUN_KEY, Self::SETUP_VALUE)
            .map_err(err_platform)?;
        if let Some(w) = writes.as_deref_mut() {
            w.wrote(Self::RUN_KEY);
        }
        ctx.registry
            .delete(RegHive::Hkcu, Self::RUN_ONCE_KEY, Self::SETUP_VALUE)
            .map_err(err_platform)?;
        if let Some(w) = writes {
            w.wrote(Self::RUN_ONCE_KEY);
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
        if !matches!(op, Operation::OneDriveUninstall) {
            return Err(wrong_op(self.kind(), op));
        }
        let snap: OneDriveSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if let Some(run) = snap.run {
            ctx.registry
                .set(RegHive::Hkcu, Self::RUN_KEY, Self::SETUP_VALUE, &run)
                .map_err(err_platform)?;
        }
        if let Some(w) = writes.as_deref_mut() {
            w.undid(Self::RUN_KEY);
        }
        if let Some(once) = snap.run_once {
            ctx.registry
                .set(RegHive::Hkcu, Self::RUN_ONCE_KEY, Self::SETUP_VALUE, &once)
                .map_err(err_platform)?;
        }
        if let Some(w) = writes {
            w.undid(Self::RUN_ONCE_KEY);
        }
        if !snap.installed || Self::installed(ctx).map_err(err_platform)? {
            return Ok(restore_ok());
        }
        if ctx.one_drive.find().map_err(err_platform)?.is_none() {
            return Err(err_failed(
                "Windows' OneDriveSetup.exe is gone. Reinstall OneDrive from Microsoft.",
            ));
        }
        ctx.one_drive
            .install_at_next_sign_in()
            .map_err(err_platform)?;
        Ok(restore_ok())
    }
}
