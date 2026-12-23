//! Explorer settings read only at startup and safe shell restart handling.
//! Faithful Rust port of `Zeroframe.Core/Engine/ExplorerRestart.cs`.

use crate::model::{Operation, RegHive, RegKind, RegNative, ShellRestart};
use crate::platform::PlatformContext;
use serde::{Deserialize, Serialize};

const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const EXPLORER_POLICIES: &str = r"Software\Policies\Microsoft\Windows\Explorer";
// The key whose empty InprocServer32 brings back the classic context menu (shell.classic-context-menu).
const CLASSIC_MENU: &str = r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}";
// The key whose System.IsPinnedToNameSpaceTree unpins Gallery from Explorer's navigation pane (shell.hide-gallery).
const GALLERY: &str = r"Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}";
const WINLOGON: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
const SIGN_OUT: &str = "Sign out and back in to see the Explorer changes.";

const ADVANCED_AT_START: &[&str] = &["HideFileExt", "Hidden", "TaskbarAl"];

/// Outcome of restarting Explorer after shell-only changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerRestartResult {
    /// Explorer is back and shows the changes.
    pub restarted: bool,
    /// What the user sees: that Explorer restarted, or what to do to see the changes.
    pub message: String,
}

impl ExplorerRestartResult {
    pub fn new(restarted: bool, message: impl Into<String>) -> Self {
        Self {
            restarted,
            message: message.into(),
        }
    }
}

/// True when the change is to a value Explorer reads only when it starts.
/// Not one in the Default user's profile: an account created later starts its own Explorer.
pub fn read_at_start(op: &Operation) -> bool {
    match op {
        Operation::Registry {
            hive: RegHive::Hkcu,
            path,
            name,
            ..
        } if same(path, ADVANCED) => ADVANCED_AT_START.iter().any(|v| same(v, name)),
        Operation::Registry {
            hive: RegHive::Hkcu | RegHive::Hklm,
            path,
            name,
            ..
        } if same(path, EXPLORER_POLICIES) => same(name, "HideRecommendedSection"),
        Operation::Registry {
            hive: RegHive::Hkcu,
            path,
            ..
        } => under(path, CLASSIC_MENU) || under(path, GALLERY),
        _ => false,
    }
}

/// A run that made these changes ends with Explorer restarted, unless Windows needs a restart.
pub fn needed<'a>(changes: impl IntoIterator<Item = &'a Operation>, reboot_needed: bool) -> bool {
    !reboot_needed && changes.into_iter().any(read_at_start)
}

/// Restarts the signed-in user's Explorer so it reads its settings again. Never fails fatally:
/// the run's changes are made either way.
pub fn run(platform: &PlatformContext) -> ExplorerRestartResult {
    // Windows starts the shell again only with AutoRestartShell on (1, the default).
    match platform
        .registry
        .get(RegHive::Hklm, WINLOGON, "AutoRestartShell")
    {
        Ok(Some(value)) => {
            let is_one = value.kind == RegKind::Dword
                && matches!(value.to_native(), Ok(RegNative::Dword(1)));
            if !is_one {
                return ExplorerRestartResult::new(false, SIGN_OUT);
            }
        }
        Ok(None) => {}
        Err(err) => {
            let msg = err.to_string();
            return ExplorerRestartResult::new(
                false,
                format!(
                    "Explorer wasn't restarted: {}. {SIGN_OUT}",
                    msg.trim_end_matches('.')
                ),
            );
        }
    }

    match platform.shell.restart_explorer() {
        Ok(ShellRestart::Restarted) => {
            ExplorerRestartResult::new(true, "Explorer restarted to show the changes.")
        }
        Ok(ShellRestart::NotBack) => ExplorerRestartResult::new(
            false,
            "Explorer didn't start again. Sign out with Ctrl+Alt+Delete, then sign back in.",
        ),
        Ok(ShellRestart::NoExplorer) => ExplorerRestartResult::new(false, SIGN_OUT),
        Err(err) => {
            let msg = err.to_string();
            ExplorerRestartResult::new(
                false,
                format!(
                    "Explorer wasn't restarted: {}. {SIGN_OUT}",
                    msg.trim_end_matches('.')
                ),
            )
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn under(path: &str, key: &str) -> bool {
    if same(path, key) {
        return true;
    }
    let prefix_len = key.len();
    path.len() > prefix_len
        && path.is_char_boundary(prefix_len)
        && path[..prefix_len].eq_ignore_ascii_case(key)
        && path.as_bytes()[prefix_len] == b'\\'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_explorer_start_settings() {
        let hide_ext = Operation::Registry {
            hive: RegHive::Hkcu,
            path: ADVANCED.to_string(),
            name: "HideFileExt".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(0)),
            delete: false,
        };
        assert!(read_at_start(&hide_ext));
        assert!(needed([&hide_ext], false));
        assert!(!needed([&hide_ext], true));

        let default_user = Operation::Registry {
            hive: RegHive::DefaultUser,
            path: ADVANCED.to_string(),
            name: "HideFileExt".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(0)),
            delete: false,
        };
        assert!(!read_at_start(&default_user));

        let classic = Operation::Registry {
            hive: RegHive::Hkcu,
            path: format!(r"{CLASSIC_MENU}\InprocServer32"),
            name: String::new(),
            reg_type: RegKind::String,
            value: Some(serde_json::json!("")),
            delete: false,
        };
        assert!(read_at_start(&classic));
    }
}
