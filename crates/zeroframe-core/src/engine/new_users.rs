//! Replaying user tweaks into the Default user's profile (`NTUSER.DAT`) and its `RunOnce` key
//! so accounts created later inherit them at first sign-in.
//! Faithful Rust port of `Zeroframe.Core/Engine/NewUsers.cs`.

use crate::model::{
    Operation, RegHive, RegKind, RegNative, RegValue, Tweak, TweakScope, hex_encode_upper,
};
use crate::platform::{PlatformResult, Registry};

/// The Default user's `RunOnce` key, which each new account starts with and runs at its first sign-in.
pub const RUN_ONCE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";

/// Per-user classes live in `UsrClass.dat`, not `NTUSER.DAT`, so they go through `RunOnce`.
const CLASSES: &str = r"Software\Classes\";

/// Values Windows overwrites at a new account's first sign-in, so they get both a Default user
/// copy and a `RunOnce` command.
const SET_AT_FIRST_SIGN_IN: &[(&str, &str)] = &[
    (
        r"Software\Microsoft\Windows\CurrentVersion\Search",
        "SearchboxTaskbarMode",
    ),
    (r"Control Panel\Desktop", "UserPreferencesMask"),
];

/// Returns the `DefaultUser` copies and `RunOnce` commands for a `User`-scoped tweak; empty for
/// other scopes.
pub fn replay(tweak: &Tweak, registry: &dyn Registry) -> PlatformResult<Vec<Operation>> {
    replay_with(tweak, |path, name| {
        registry.get(RegHive::DefaultUser, path, name)
    })
}

/// Variant taking a custom reader for the Default user's existing values (useful for pure/offline
/// callers such as `SelectionResolver::leftovers`).
pub fn replay_with<F>(tweak: &Tweak, mut default_value: F) -> PlatformResult<Vec<Operation>>
where
    F: FnMut(&str, &str) -> PlatformResult<Option<RegValue>>,
{
    if tweak.scope != TweakScope::User {
        return Ok(Vec::new());
    }
    let mut copies: Vec<Operation> = Vec::new();
    let mut commands: Vec<String> = Vec::new();

    for op in &tweak.operations {
        match op {
            Operation::Registry {
                hive: RegHive::Hkcu,
                path,
                name,
                reg_type,
                value,
                delete,
            } if in_classes(path) => {
                if !*delete
                    && let Some(val) = value
                    && let Some(cmd) = reg_add(path, name, &RegValue::new(*reg_type, val.clone()))
                {
                    commands.push(cmd);
                }
            }
            Operation::Registry {
                hive: RegHive::Hkcu,
                path,
                name,
                reg_type,
                value,
                delete,
            } => {
                copies.push(Operation::Registry {
                    hive: RegHive::DefaultUser,
                    path: path.clone(),
                    name: name.clone(),
                    reg_type: *reg_type,
                    value: value.clone(),
                    delete: *delete,
                });
                if !*delete
                    && is_set_at_first_sign_in(path, name)
                    && let Some(val) = value
                    && let Some(cmd) = reg_add(path, name, &RegValue::new(*reg_type, val.clone()))
                {
                    commands.push(cmd);
                }
            }
            Operation::RegistryFlags {
                hive: RegHive::Hkcu,
                path,
                name,
                clear,
                set,
                create_when_missing,
            } if !in_classes(path) => {
                copies.push(Operation::RegistryFlags {
                    hive: RegHive::DefaultUser,
                    path: path.clone(),
                    name: name.clone(),
                    clear: *clear,
                    set: *set,
                    create_when_missing: *create_when_missing,
                });
                if is_set_at_first_sign_in(path, name) {
                    let existing = default_value(path, name)?;
                    if let Some(whole) =
                        apply_flags_result(*clear, *set, *create_when_missing, existing.as_ref())
                        && let Some(cmd) = reg_add(path, name, &whole)
                    {
                        commands.push(cmd);
                    }
                }
            }
            _ => {}
        }
    }

    let command_count = commands.len();
    for (i, command) in commands.into_iter().enumerate() {
        let name = if command_count > 1 {
            format!("Zeroframe.{}.{}", tweak.id, i + 1)
        } else {
            format!("Zeroframe.{}", tweak.id)
        };
        copies.push(Operation::Registry {
            hive: RegHive::DefaultUser,
            path: RUN_ONCE_KEY.to_string(),
            name,
            reg_type: RegKind::String,
            value: Some(serde_json::Value::String(command)),
            delete: false,
        });
    }

    Ok(copies)
}

/// Computes the resulting `RegValue` of a `RegistryFlags` edit on `existing`, preserving its
/// registry type (DWORD, decimal string, or little-endian binary bitfield).
pub fn apply_flags_result(
    clear: u32,
    set: u32,
    create_when_missing: bool,
    existing: Option<&RegValue>,
) -> Option<RegValue> {
    let target = |current: u32| (current & !clear) | set;
    match existing {
        None => {
            if create_when_missing {
                Some(RegValue::dword(target(0)))
            } else {
                None
            }
        }
        Some(value) => {
            let current = flags_number(value)?;
            Some(with_flags_number(value, target(current)))
        }
    }
}

fn flags_number(value: &RegValue) -> Option<u32> {
    match value.to_native().ok()? {
        RegNative::Dword(v) => Some(v),
        RegNative::String(text) => text.parse::<u32>().ok(),
        RegNative::Binary(bytes) => {
            let mut acc = 0u32;
            for (i, &b) in bytes.iter().take(4).enumerate() {
                acc |= u32::from(b) << (8 * i);
            }
            Some(acc)
        }
        _ => None,
    }
}

fn with_flags_number(like: &RegValue, value: u32) -> RegValue {
    match like.to_native() {
        Ok(RegNative::Binary(bytes)) => {
            let needed = (32 - value.leading_zeros()).div_ceil(8) as usize;
            let len = bytes.len().max(needed);
            let mut out = vec![0u8; len];
            out[..bytes.len()].copy_from_slice(&bytes);
            for (i, slot) in out.iter_mut().take(4).enumerate() {
                *slot = (value >> (8 * i)) as u8;
            }
            RegValue::binary(&out)
        }
        Ok(RegNative::String(_)) => RegValue::string(value.to_string()),
        _ => RegValue::dword(value),
    }
}

fn in_classes(path: &str) -> bool {
    let classes_no_slash = &CLASSES[..CLASSES.len() - 1];
    path.eq_ignore_ascii_case(classes_no_slash)
        || (path.len() >= CLASSES.len()
            && path.is_char_boundary(CLASSES.len())
            && path[..CLASSES.len()].eq_ignore_ascii_case(CLASSES))
}

fn is_set_at_first_sign_in(path: &str, name: &str) -> bool {
    SET_AT_FIRST_SIGN_IN
        .iter()
        .any(|(p, n)| p.eq_ignore_ascii_case(path) && n.eq_ignore_ascii_case(name))
}

/// Builds the `reg add` command that sets `value` in the account that runs it.
/// Returns `None` for values one command line cannot safely hold or exceeding 260 UTF-16 code units.
pub fn reg_add(path: &str, name: &str, value: &RegValue) -> Option<String> {
    let (ty, data) = match value.to_native().ok()? {
        RegNative::Dword(dword) => ("REG_DWORD", dword.to_string()),
        RegNative::Binary(bytes) => ("REG_BINARY", hex_encode_upper(&bytes)),
        RegNative::String(text) if value.kind == RegKind::String => ("REG_SZ", text),
        _ => return None,
    };

    let key = argument(&format!(r"HKCU\{path}"))?;
    let value_name = argument(name)?;
    let arg = argument(&data)?;

    let value_part = if name.is_empty() {
        "/ve".to_string()
    } else {
        format!("/v {value_name}")
    };
    let data_part = if data.is_empty() {
        String::new()
    } else {
        format!(" /d {arg}")
    };
    let command = format!("reg add {key} {value_part} /t {ty}{data_part} /f");
    if command.encode_utf16().count() <= 260 {
        Some(command)
    } else {
        None
    }
}

fn argument(text: &str) -> Option<String> {
    if text
        .chars()
        .any(|c| matches!(c, '"' | '%') || c.is_control())
    {
        return None;
    }
    if !text.contains(' ') {
        return Some(text.to_owned());
    }
    if text.ends_with('\\') {
        return None;
    }
    Some(format!("\"{text}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reg_add_formats_dword_binary_and_default_empty_string() {
        assert_eq!(
            reg_add(
                r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32",
                "",
                &RegValue::string("")
            )
            .as_deref(),
            Some(
                r"reg add HKCU\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32 /ve /t REG_SZ /f"
            )
        );
        assert_eq!(
            reg_add(
                r"Software\Microsoft\Windows\CurrentVersion\Search",
                "SearchboxTaskbarMode",
                &RegValue::dword(0)
            )
            .as_deref(),
            Some(
                r"reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Search /v SearchboxTaskbarMode /t REG_DWORD /d 0 /f"
            )
        );
        assert_eq!(
            reg_add(
                r"Control Panel\Desktop",
                "UserPreferencesMask",
                &RegValue::binary(&[0x90, 0x12])
            )
            .as_deref(),
            Some(
                r#"reg add "HKCU\Control Panel\Desktop" /v UserPreferencesMask /t REG_BINARY /d 9012 /f"#
            )
        );
        // Rejects quotes, %, and control characters.
        assert!(reg_add("Software\\Test", "Name", &RegValue::string("%PATH%")).is_none());
        assert!(reg_add("Software\\Test", "Name", &RegValue::string("a\"b")).is_none());
    }

    #[test]
    fn apply_flags_edits_binary_bytes_preserving_tail() {
        let before = RegValue::binary(&[0x9E, 0x3E, 0x07, 0x80, 0x12, 0x00, 0x00, 0x00]);
        let after = apply_flags_result(0x0000_000E, 0, false, Some(&before)).unwrap();
        assert_eq!(
            after,
            RegValue::binary(&[0x90, 0x3E, 0x07, 0x80, 0x12, 0x00, 0x00, 0x00])
        );
    }
}
