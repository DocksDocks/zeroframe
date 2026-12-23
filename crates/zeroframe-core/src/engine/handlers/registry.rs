//! Registry-based operation handlers:
//! - `RegistryHandler` (`"registry"`)
//! - `RegistryFlagsHandler` (`"registryFlags"`)
//! - `SettingsPageVisibilityHandler` (`"settingsPageVisibility"`)
//! - `DirectXGlobalSettingHandler` (`"directxGlobalSetting"`)

use super::{
    applied_none, deserialize_snapshot, eq_ignore_case, err_failed, err_platform,
    eval_not_applicable, eval_of, eval_unknown, restore_ok, serialize_snapshot, why_unread,
    wrong_op,
};
use crate::engine::handler::{
    AppliedChange, HandlerError, OpEval, OperationHandler, RegistryWrites, RestoreCheckpoint,
    RestoreOutcome,
};
use crate::model::{Clock, Operation, RegHive, RegKind, RegNative, RegValue};
use crate::platform::{PlatformContext, PlatformResult, Registry};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 1. RegistryHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`RegistryHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistrySnapshot {
    /// The value before the change; `None` when it was absent.
    #[serde(default)]
    pub previous: Option<RegValue>,
    /// When the key itself didn't exist, the deepest ancestor that did (`""` for the hive root),
    /// so undo can remove the keys the change created. `None` when the key existed.
    #[serde(default)]
    pub existing_ancestor: Option<String>,
}

/// Sets or deletes a single registry value and prunes empty keys created by the change on undo.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegistryHandler;

impl RegistryHandler {
    pub fn full_path(hive: RegHive, path: &str, name: &str) -> String {
        let hive_label = if hive == RegHive::DefaultUser {
            "Default user"
        } else {
            hive.as_str()
        };
        let value_label = if name.is_empty() { "(Default)" } else { name };
        format!(r"{hive_label}\{path}\{value_label}")
    }

    pub fn target(
        hive: RegHive,
        path: &str,
        name: &str,
        reg_type: RegKind,
        value: Option<&serde_json::Value>,
    ) -> Result<RegValue, HandlerError> {
        match value {
            Some(v) => Ok(RegValue::new(reg_type, v.clone())),
            None => Err(err_failed(format!(
                "Registry operation {} has no value.",
                Self::full_path(hive, path, name)
            ))),
        }
    }

    pub fn deepest_existing_ancestor(
        registry: &dyn Registry,
        hive: RegHive,
        path: &str,
    ) -> PlatformResult<String> {
        let mut current = parent_key(path);
        while !current.is_empty() {
            if registry.key_exists(hive, current)? {
                return Ok(current.to_string());
            }
            current = parent_key(current);
        }
        Ok(String::new())
    }

    /// Deletes empty keys from `path` upward, stopping at `ancestor`.
    pub fn prune_created_keys(
        registry: &dyn Registry,
        hive: RegHive,
        path: &str,
        ancestor: &str,
    ) -> PlatformResult<()> {
        let mut current = path;
        while current.len() > ancestor.len() {
            if !registry.delete_key_if_empty(hive, current)? {
                return Ok(());
            }
            current = parent_key(current);
        }
        Ok(())
    }
}

pub(crate) fn parent_key(path: &str) -> &str {
    match path.rfind('\\') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

impl OperationHandler for RegistryHandler {
    fn kind(&self) -> &'static str {
        "registry"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::Registry {
            hive,
            path,
            name,
            reg_type,
            value,
            delete,
        } = op
        else {
            return format!("Invalid registry op: {}", op.op_kind_name());
        };
        if *delete {
            format!("Delete {}", Self::full_path(*hive, path, name))
        } else {
            let shown = Self::target(*hive, path, name, *reg_type, value.as_ref())
                .map(|v| v.display())
                .unwrap_or_else(|_| "(missing value)".to_string());
            format!("{} = {shown}", Self::full_path(*hive, path, name))
        }
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::Registry {
            hive,
            path,
            name,
            reg_type,
            value,
            delete,
        } = op
        else {
            return eval_unknown("Invalid operation for RegistryHandler");
        };
        let current = match ctx.registry.get(*hive, path, name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let current_text = current
            .as_ref()
            .map(RegValue::display)
            .unwrap_or_else(|| "(absent)".to_string());
        if *delete {
            return eval_of(current.is_none(), current_text, "(absent)", None);
        }
        let target = match Self::target(*hive, path, name, *reg_type, value.as_ref()) {
            Ok(t) => t,
            Err(e) => return eval_unknown(e.to_string()),
        };
        let satisfied = current.as_ref().is_some_and(|c| c.same_as(&target));
        eval_of(satisfied, current_text, target.display(), None)
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::Registry {
            hive, path, name, ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let previous = ctx.registry.get(*hive, path, name).map_err(err_platform)?;
        let existing_ancestor = if ctx.registry.key_exists(*hive, path).map_err(err_platform)? {
            None
        } else {
            Some(
                Self::deepest_existing_ancestor(ctx.registry.as_ref(), *hive, path)
                    .map_err(err_platform)?,
            )
        };
        serialize_snapshot(&RegistrySnapshot {
            previous,
            existing_ancestor,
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
        let Operation::Registry {
            hive,
            path,
            name,
            reg_type,
            value,
            delete,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        if *delete {
            ctx.registry
                .delete(*hive, path, name)
                .map_err(err_platform)?;
        } else {
            let target = Self::target(*hive, path, name, *reg_type, value.as_ref())?;
            ctx.registry
                .set(*hive, path, name, &target)
                .map_err(err_platform)?;
        }
        if let Some(w) = writes {
            w.wrote(RegistryWrites::WHOLE);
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
        let Operation::Registry {
            hive, path, name, ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: RegistrySnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if let Some(prev) = snap.previous {
            ctx.registry
                .set(*hive, path, name, &prev)
                .map_err(err_platform)?;
            if let Some(w) = writes.as_deref_mut() {
                w.undid(RegistryWrites::WHOLE);
            }
            return Ok(restore_ok());
        }

        ctx.registry
            .delete(*hive, path, name)
            .map_err(err_platform)?;
        if let Some(w) = writes.as_deref_mut() {
            w.undid(RegistryWrites::WHOLE);
        }
        if let Some(ancestor) = snap.existing_ancestor {
            Self::prune_created_keys(ctx.registry.as_ref(), *hive, path, &ancestor)
                .map_err(err_platform)?;
        }
        if let Some(w) = writes {
            w.undid(RegistryWrites::keys_of(RegistryWrites::WHOLE));
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 2. RegistryFlagsHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`RegistryFlagsHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryFlagsSnapshot {
    #[serde(default)]
    pub previous: Option<RegValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_ancestor: Option<String>,
}

/// Bit edits on a numeric registry value (`REG_DWORD`, numeric `REG_SZ`, or the first 4 LE bytes
/// of `REG_BINARY`, preserving tail bytes); undo restores only `clear | set` bits.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegistryFlagsHandler;

impl RegistryFlagsHandler {
    fn target_bits(clear: u32, set: u32, current: u32) -> u32 {
        (current & !clear) | set
    }

    fn number(value: Option<&RegValue>) -> Option<u32> {
        let native = value?.to_native().ok()?;
        match native {
            RegNative::Dword(d) => Some(d),
            RegNative::String(text) => text.trim().parse::<u32>().ok(),
            RegNative::Binary(bytes) => {
                let mut sum = 0u32;
                for (i, &b) in bytes.iter().take(4).enumerate() {
                    sum |= (b as u32) << (8 * i);
                }
                Some(sum)
            }
            _ => None,
        }
    }

    /// Formats `value` in `like`'s type: accessibility flags are `REG_SZ` numbers,
    /// `UserPreferencesMask` is `REG_BINARY`, others are `REG_DWORD`.
    /// A binary value keeps bytes past index 3 and grows only for a bit it lacks.
    fn with_number(like: &RegValue, value: u32) -> RegValue {
        match like.to_native() {
            Ok(RegNative::Binary(bytes)) => {
                let min_len = (32 - value.leading_zeros()).div_ceil(8) as usize;
                let mut result = vec![0u8; bytes.len().max(min_len)];
                result[..bytes.len()].copy_from_slice(&bytes);
                let write_len = result.len().min(4);
                for (i, slot) in result.iter_mut().take(write_len).enumerate() {
                    *slot = (value >> (8 * i)) as u8;
                }
                RegValue::binary(&result)
            }
            Ok(RegNative::String(_)) => RegValue::string(value.to_string()),
            _ => RegValue::dword(value),
        }
    }

    /// Computes the value left in place of `existing`, or `None` when the op cannot apply.
    pub fn result(
        clear: u32,
        set: u32,
        create_when_missing: bool,
        existing: Option<&RegValue>,
    ) -> Option<RegValue> {
        match existing {
            None => create_when_missing.then(|| RegValue::dword(Self::target_bits(clear, set, 0))),
            Some(val) => Self::number(Some(val))
                .map(|cur| Self::with_number(val, Self::target_bits(clear, set, cur))),
        }
    }
}

impl OperationHandler for RegistryFlagsHandler {
    fn kind(&self) -> &'static str {
        "registryFlags"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::RegistryFlags {
            hive,
            path,
            name,
            clear,
            set,
            ..
        } = op
        else {
            return format!("Invalid registryFlags op: {}", op.op_kind_name());
        };
        let suffix = if *set != 0 {
            format!(", set 0x{:X}", set)
        } else {
            String::new()
        };
        format!(
            "{}: clear 0x{:X}{suffix}",
            RegistryHandler::full_path(*hive, path, name),
            clear
        )
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::RegistryFlags {
            hive,
            path,
            name,
            clear,
            set,
            create_when_missing,
        } = op
        else {
            return eval_unknown("Invalid operation for RegistryFlagsHandler");
        };
        let existing = match ctx.registry.get(*hive, path, name) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if existing.is_none() && *create_when_missing {
            return eval_of(
                false,
                "not set",
                Self::target_bits(*clear, *set, 0).to_string(),
                None,
            );
        }
        let Some(current) = Self::number(existing.as_ref()) else {
            return eval_not_applicable("Value not present");
        };
        let target = Self::target_bits(*clear, *set, current);
        let existing_ref = existing.as_ref().expect("number() required Some");
        if existing_ref.kind == RegKind::Binary {
            return eval_of(
                current == target,
                existing_ref.display(),
                Self::with_number(existing_ref, target).display(),
                None,
            );
        }
        eval_of(
            current == target,
            current.to_string(),
            target.to_string(),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::RegistryFlags {
            hive,
            path,
            name,
            create_when_missing,
            ..
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let previous = ctx.registry.get(*hive, path, name).map_err(err_platform)?;
        let existing_ancestor = if *create_when_missing
            && !ctx.registry.key_exists(*hive, path).map_err(err_platform)?
        {
            Some(
                RegistryHandler::deepest_existing_ancestor(ctx.registry.as_ref(), *hive, path)
                    .map_err(err_platform)?,
            )
        } else {
            None
        };
        serialize_snapshot(&RegistryFlagsSnapshot {
            previous,
            existing_ancestor,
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
        let Operation::RegistryFlags {
            hive,
            path,
            name,
            clear,
            set,
            create_when_missing,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let existing = ctx.registry.get(*hive, path, name).map_err(err_platform)?;
        let Some(updated) = Self::result(*clear, *set, *create_when_missing, existing.as_ref())
        else {
            let reason = if existing.is_none() {
                "value not present"
            } else {
                "value isn't a number"
            };
            return Err(err_failed(format!("{}: {reason}.", self.describe(op))));
        };
        ctx.registry
            .set(*hive, path, name, &updated)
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
        let Operation::RegistryFlags {
            hive,
            path,
            name,
            clear,
            set,
            create_when_missing,
        } = op
        else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: RegistryFlagsSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let Some(mut previous) = snap.previous else {
            if *create_when_missing {
                ctx.registry
                    .delete(*hive, path, name)
                    .map_err(err_platform)?;
                if let Some(ancestor) = snap.existing_ancestor {
                    RegistryHandler::prune_created_keys(
                        ctx.registry.as_ref(),
                        *hive,
                        path,
                        &ancestor,
                    )
                    .map_err(err_platform)?;
                }
            }
            return Ok(restore_ok());
        };
        let mask = *clear | *set;
        let now = ctx.registry.get(*hive, path, name).map_err(err_platform)?;
        if let (Some(current), Some(before)) =
            (Self::number(now.as_ref()), Self::number(Some(&previous)))
        {
            let like = match now.as_ref() {
                Some(n) if n.kind == previous.kind => n,
                _ => &previous,
            };
            previous = Self::with_number(like, (current & !mask) | (before & mask));
        }
        ctx.registry
            .set(*hive, path, name, &previous)
            .map_err(err_platform)?;
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 3. SettingsPageVisibilityHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`SettingsPageVisibilityHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPageVisibilitySnapshot {
    pub had_token: bool,
    pub value_existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_ancestor: Option<String>,
}

/// Adds a page token to `HKLM\...\Policies\Explorer\SettingsPageVisibility` (`hide:...`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsPageVisibilityHandler;

impl SettingsPageVisibilityHandler {
    pub const KEY_PATH: &'static str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    pub const VALUE_NAME: &'static str = "SettingsPageVisibility";
    const HIDE_PREFIX: &'static str = "hide:";

    fn read(ctx: &PlatformContext) -> PlatformResult<Option<String>> {
        match ctx
            .registry
            .get(RegHive::Hklm, Self::KEY_PATH, Self::VALUE_NAME)?
        {
            Some(val) if val.kind == RegKind::String => match val.to_native() {
                Ok(RegNative::String(s)) => Ok(Some(s)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn write(ctx: &PlatformContext, tokens: &[String]) -> PlatformResult<()> {
        let joined = format!("{}{}", Self::HIDE_PREFIX, tokens.join(";"));
        ctx.registry.set(
            RegHive::Hklm,
            Self::KEY_PATH,
            Self::VALUE_NAME,
            &RegValue::string(joined),
        )
    }

    fn is_hide_list(raw: &str) -> bool {
        raw.len() >= Self::HIDE_PREFIX.len()
            && raw[..Self::HIDE_PREFIX.len()].eq_ignore_ascii_case(Self::HIDE_PREFIX)
    }

    fn parse(raw: Option<&str>) -> Vec<String> {
        let Some(raw) = raw else {
            return Vec::new();
        };
        if !Self::is_hide_list(raw) {
            return Vec::new();
        }
        raw[Self::HIDE_PREFIX.len()..]
            .split(';')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

impl OperationHandler for SettingsPageVisibilityHandler {
    fn kind(&self) -> &'static str {
        "settingsPageVisibility"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::SettingsPageVisibility { token } = op else {
            return format!("Invalid settingsPageVisibility op: {}", op.op_kind_name());
        };
        format!("Hide Settings page \"{token}\"")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::SettingsPageVisibility { token } = op else {
            return eval_unknown("Invalid operation for SettingsPageVisibilityHandler");
        };
        let raw = match Self::read(ctx) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        if let Some(ref s) = raw
            && !Self::is_hide_list(s)
        {
            return eval_not_applicable("A \"showonly:\" policy is set; left alone");
        }
        let tokens = Self::parse(raw.as_deref());
        let has_token = tokens.iter().any(|t| eq_ignore_case(t, token));
        eval_of(
            has_token,
            raw.unwrap_or_else(|| "(absent)".to_string()),
            format!("hide includes {token}"),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::SettingsPageVisibility { token } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let raw = Self::read(ctx).map_err(err_platform)?;
        let had_token = Self::parse(raw.as_deref())
            .iter()
            .any(|t| eq_ignore_case(t, token));
        let existing_ancestor = if !ctx
            .registry
            .key_exists(RegHive::Hklm, Self::KEY_PATH)
            .map_err(err_platform)?
        {
            Some(
                RegistryHandler::deepest_existing_ancestor(
                    ctx.registry.as_ref(),
                    RegHive::Hklm,
                    Self::KEY_PATH,
                )
                .map_err(err_platform)?,
            )
        } else {
            None
        };
        serialize_snapshot(&SettingsPageVisibilitySnapshot {
            had_token,
            value_existed: raw.is_some(),
            existing_ancestor,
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
        let Operation::SettingsPageVisibility { token } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let raw = Self::read(ctx).map_err(err_platform)?;
        let mut tokens = Self::parse(raw.as_deref());
        if !tokens.iter().any(|t| eq_ignore_case(t, token)) {
            tokens.push(token.clone());
        }
        Self::write(ctx, &tokens).map_err(err_platform)?;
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
        let Operation::SettingsPageVisibility { token } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: SettingsPageVisibilitySnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        if snap.had_token {
            return Ok(restore_ok());
        }
        let raw = Self::read(ctx).map_err(err_platform)?;
        if let Some(ref s) = raw
            && !Self::is_hide_list(s)
        {
            return Ok(restore_ok());
        }
        let mut tokens = Self::parse(raw.as_deref());
        tokens.retain(|t| !eq_ignore_case(t, token));
        if tokens.is_empty() && !snap.value_existed {
            ctx.registry
                .delete(RegHive::Hklm, Self::KEY_PATH, Self::VALUE_NAME)
                .map_err(err_platform)?;
            if let Some(ancestor) = snap.existing_ancestor {
                RegistryHandler::prune_created_keys(
                    ctx.registry.as_ref(),
                    RegHive::Hklm,
                    Self::KEY_PATH,
                    &ancestor,
                )
                .map_err(err_platform)?;
            }
        } else {
            Self::write(ctx, &tokens).map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

// ---------------------------------------------------------------------------
// 4. DirectXGlobalSettingHandler
// ---------------------------------------------------------------------------

/// Snapshot captured by [`DirectXGlobalSettingHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectXGlobalSettingSnapshot {
    /// The token's value before; `None` when the token was absent.
    #[serde(default)]
    pub previous: Option<String>,
    pub value_existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_ancestor: Option<String>,
}

/// Edits one semicolon-delimited token of `HKCU\Software\Microsoft\DirectX\UserGpuPreferences\DirectXUserGlobalSettings`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DirectXGlobalSettingHandler;

impl DirectXGlobalSettingHandler {
    pub const KEY_PATH: &'static str = r"Software\Microsoft\DirectX\UserGpuPreferences";
    pub const VALUE_NAME: &'static str = "DirectXUserGlobalSettings";

    fn read(ctx: &PlatformContext) -> PlatformResult<Option<String>> {
        match ctx
            .registry
            .get(RegHive::Hkcu, Self::KEY_PATH, Self::VALUE_NAME)?
        {
            Some(val) if val.kind == RegKind::String => match val.to_native() {
                Ok(RegNative::String(s)) => Ok(Some(s)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn parse(raw: Option<&str>) -> Vec<(String, String)> {
        raw.unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| match t.split_once('=') {
                Some((k, v)) => (k.to_owned(), v.to_owned()),
                None => (t.to_owned(), String::new()),
            })
            .collect()
    }

    fn write(
        ctx: &PlatformContext,
        name: &str,
        value: Option<&str>,
        delete_when_empty: bool,
    ) -> PlatformResult<bool> {
        let mut tokens = Self::parse(Self::read(ctx)?.as_deref());
        tokens.retain(|(k, _)| !eq_ignore_case(k, name));
        if let Some(v) = value {
            tokens.push((name.to_owned(), v.to_owned()));
        }
        if tokens.is_empty() && delete_when_empty {
            ctx.registry
                .delete(RegHive::Hkcu, Self::KEY_PATH, Self::VALUE_NAME)?;
            Ok(true)
        } else {
            let mut out = String::new();
            for (k, v) in &tokens {
                out.push_str(k);
                out.push('=');
                out.push_str(v);
                out.push(';');
            }
            ctx.registry.set(
                RegHive::Hkcu,
                Self::KEY_PATH,
                Self::VALUE_NAME,
                &RegValue::string(out),
            )?;
            Ok(false)
        }
    }
}

impl OperationHandler for DirectXGlobalSettingHandler {
    fn kind(&self) -> &'static str {
        "directxGlobalSetting"
    }

    fn describe(&self, op: &Operation) -> String {
        let Operation::DirectXGlobalSetting { name, value } = op else {
            return format!("Invalid directxGlobalSetting op: {}", op.op_kind_name());
        };
        format!("DirectX global setting {name}={value}")
    }

    fn evaluate(&self, op: &Operation, ctx: &PlatformContext) -> OpEval {
        let Operation::DirectXGlobalSetting { name, value } = op else {
            return eval_unknown("Invalid operation for DirectXGlobalSettingHandler");
        };
        let raw = match Self::read(ctx) {
            Ok(v) => v,
            Err(e) => return eval_unknown(why_unread(&e, ctx)),
        };
        let tokens = Self::parse(raw.as_deref());
        let current = tokens
            .iter()
            .find(|(k, _)| eq_ignore_case(k, name))
            .map(|(_, v)| v.clone());
        let satisfied = current.as_deref() == Some(value.as_str());
        eval_of(
            satisfied,
            current.unwrap_or_else(|| "(default)".to_string()),
            value.as_str(),
            None,
        )
    }

    fn capture(
        &self,
        op: &Operation,
        ctx: &PlatformContext,
        _clock: &dyn Clock,
    ) -> Result<String, HandlerError> {
        let Operation::DirectXGlobalSetting { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let raw = Self::read(ctx).map_err(err_platform)?;
        let previous = Self::parse(raw.as_deref())
            .into_iter()
            .find(|(k, _)| eq_ignore_case(k, name))
            .map(|(_, v)| v);
        let existing_ancestor = if !ctx
            .registry
            .key_exists(RegHive::Hkcu, Self::KEY_PATH)
            .map_err(err_platform)?
        {
            Some(
                RegistryHandler::deepest_existing_ancestor(
                    ctx.registry.as_ref(),
                    RegHive::Hkcu,
                    Self::KEY_PATH,
                )
                .map_err(err_platform)?,
            )
        } else {
            None
        };
        serialize_snapshot(&DirectXGlobalSettingSnapshot {
            previous,
            value_existed: raw.is_some(),
            existing_ancestor,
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
        let Operation::DirectXGlobalSetting { name, value } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let _ = Self::write(ctx, name, Some(value), false).map_err(err_platform)?;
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
        let Operation::DirectXGlobalSetting { name, .. } = op else {
            return Err(wrong_op(self.kind(), op));
        };
        let snap: DirectXGlobalSettingSnapshot = deserialize_snapshot(
            snapshot,
            &format!("Journal entry for {} has no snapshot.", self.describe(op)),
        )?;
        let deleted = Self::write(ctx, name, snap.previous.as_deref(), !snap.value_existed)
            .map_err(err_platform)?;
        if deleted && let Some(ancestor) = snap.existing_ancestor {
            RegistryHandler::prune_created_keys(
                ctx.registry.as_ref(),
                RegHive::Hkcu,
                Self::KEY_PATH,
                &ancestor,
            )
            .map_err(err_platform)?;
        }
        Ok(restore_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SystemClock;
    use crate::platform::fake::FakePlatform;

    #[test]
    fn settings_page_visibility_restore_preserves_showonly_policy() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        ctx.registry
            .set(
                RegHive::Hklm,
                SettingsPageVisibilityHandler::KEY_PATH,
                SettingsPageVisibilityHandler::VALUE_NAME,
                &RegValue::string("showonly:display;sound"),
            )
            .unwrap();

        let op = Operation::SettingsPageVisibility {
            token: "home".to_owned(),
        };
        let snap = serde_json::to_string(&SettingsPageVisibilitySnapshot {
            had_token: false,
            value_existed: false,
            existing_ancestor: None,
        })
        .unwrap();

        let outcome = SettingsPageVisibilityHandler
            .restore(&op, &snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert_eq!(outcome, restore_ok());

        let after = ctx
            .registry
            .get(
                RegHive::Hklm,
                SettingsPageVisibilityHandler::KEY_PATH,
                SettingsPageVisibilityHandler::VALUE_NAME,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            after.to_native().unwrap(),
            RegNative::String("showonly:display;sound".to_owned())
        );
    }

    #[test]
    fn directx_global_setting_apply_two_tokens_and_restore_prunes_created_key() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        assert!(
            !ctx.registry
                .key_exists(RegHive::Hkcu, DirectXGlobalSettingHandler::KEY_PATH)
                .unwrap()
        );

        let swap = Operation::DirectXGlobalSetting {
            name: "SwapEffectUpgradeEnable".to_owned(),
            value: "1".to_owned(),
        };
        let hdr = Operation::DirectXGlobalSetting {
            name: "AutoHDREnable".to_owned(),
            value: "0".to_owned(),
        };

        let swap_snap = DirectXGlobalSettingHandler
            .capture(&swap, &ctx, &SystemClock)
            .unwrap();
        DirectXGlobalSettingHandler
            .apply(&swap, &swap_snap, &ctx, &SystemClock, None, None)
            .unwrap();

        let hdr_snap = DirectXGlobalSettingHandler
            .capture(&hdr, &ctx, &SystemClock)
            .unwrap();
        DirectXGlobalSettingHandler
            .apply(&hdr, &hdr_snap, &ctx, &SystemClock, None, None)
            .unwrap();

        DirectXGlobalSettingHandler
            .restore(&hdr, &hdr_snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(
            ctx.registry
                .key_exists(RegHive::Hkcu, DirectXGlobalSettingHandler::KEY_PATH)
                .unwrap()
        );

        DirectXGlobalSettingHandler
            .restore(&swap, &swap_snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(
            ctx.registry
                .get(
                    RegHive::Hkcu,
                    DirectXGlobalSettingHandler::KEY_PATH,
                    DirectXGlobalSettingHandler::VALUE_NAME,
                )
                .unwrap()
                .is_none()
        );
        assert!(
            !ctx.registry
                .key_exists(RegHive::Hkcu, DirectXGlobalSettingHandler::KEY_PATH)
                .unwrap()
        );

        // Legacy snapshots without `existingAncestor` continue to deserialize cleanly.
        let legacy: DirectXGlobalSettingSnapshot =
            serde_json::from_str(r#"{"previous":null,"valueExisted":false}"#).unwrap();
        assert_eq!(legacy.existing_ancestor, None);
    }

    #[test]
    fn settings_page_visibility_restore_prunes_created_key() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        assert!(
            !ctx.registry
                .key_exists(RegHive::Hklm, SettingsPageVisibilityHandler::KEY_PATH)
                .unwrap()
        );

        let op = Operation::SettingsPageVisibility {
            token: "home".to_owned(),
        };
        let snap = SettingsPageVisibilityHandler
            .capture(&op, &ctx, &SystemClock)
            .unwrap();
        SettingsPageVisibilityHandler
            .apply(&op, &snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(
            ctx.registry
                .key_exists(RegHive::Hklm, SettingsPageVisibilityHandler::KEY_PATH)
                .unwrap()
        );

        SettingsPageVisibilityHandler
            .restore(&op, &snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(
            ctx.registry
                .get(
                    RegHive::Hklm,
                    SettingsPageVisibilityHandler::KEY_PATH,
                    SettingsPageVisibilityHandler::VALUE_NAME,
                )
                .unwrap()
                .is_none()
        );
        assert!(
            !ctx.registry
                .key_exists(RegHive::Hklm, SettingsPageVisibilityHandler::KEY_PATH)
                .unwrap()
        );
    }

    #[test]
    fn registry_flags_create_when_missing_restore_prunes_created_key() {
        let fake = FakePlatform::new();
        let ctx = fake.context();
        let path = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";
        assert!(!ctx.registry.key_exists(RegHive::Hklm, path).unwrap());

        let op = Operation::RegistryFlags {
            hive: RegHive::Hklm,
            path: path.to_owned(),
            name: "RequirePlatformSecurityFeatures".to_owned(),
            clear: 0,
            set: 1,
            create_when_missing: true,
        };
        let snap = RegistryFlagsHandler
            .capture(&op, &ctx, &SystemClock)
            .unwrap();
        RegistryFlagsHandler
            .apply(&op, &snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(ctx.registry.key_exists(RegHive::Hklm, path).unwrap());

        RegistryFlagsHandler
            .restore(&op, &snap, &ctx, &SystemClock, None, None)
            .unwrap();
        assert!(
            ctx.registry
                .get(RegHive::Hklm, path, "RequirePlatformSecurityFeatures")
                .unwrap()
                .is_none()
        );
        assert!(!ctx.registry.key_exists(RegHive::Hklm, path).unwrap());
    }
}
