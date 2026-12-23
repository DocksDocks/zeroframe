//! Microsoft Defender Antivirus path exclusions via `Get-MpPreference`, `Add-MpPreference`,
//! and `Remove-MpPreference`. `Set-MpPreference` is never used because it replaces the whole list.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsDefenderExclusions.cs`.

use crate::powershell;
use std::sync::Mutex;
use zeroframe_core::platform::{DefenderExclusions, PlatformError, PlatformResult};

// What Get-MpPreference lists in place of exclusions when the caller cannot see them.
const HIDDEN_MARKER: &str = "N/A";

/// Microsoft Defender path exclusions with per-instance caching.
pub struct WindowsDefenderExclusions {
    elevated: bool,
    paths: Mutex<Option<Vec<String>>>,
}

impl WindowsDefenderExclusions {
    pub fn new(elevated: bool) -> Self {
        Self {
            elevated,
            paths: Mutex::new(None),
        }
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.paths.lock() {
            *guard = None;
        }
    }
}

impl DefenderExclusions for WindowsDefenderExclusions {
    fn get_paths(&self) -> PlatformResult<Vec<String>> {
        let mut guard = self
            .paths
            .lock()
            .map_err(|_| PlatformError::other("Defender exclusions cache lock poisoned."))?;
        if let Some(ref cached) = *guard {
            return Ok(cached.clone());
        }
        if !self.elevated {
            return Err(PlatformError::permission_denied(
                "Defender shows its exclusions only to admins.",
            ));
        }

        let paths: Vec<String> = powershell::run_json(
            "ConvertTo-Json -Compress -InputObject @((Get-MpPreference).ExclusionPath | Where-Object { $_ })",
            None,
        )?;
        // HideExclusionsFromLocalAdmins (Defender CSP) hides them from admins too.
        if paths.iter().any(|p| p.starts_with(HIDDEN_MARKER)) {
            return Err(PlatformError::other(
                "Defender hides its exclusions on this PC.",
            ));
        }
        *guard = Some(paths.clone());
        Ok(paths)
    }

    fn add_path(&self, path: &str) -> PlatformResult<()> {
        let script = format!(
            "Add-MpPreference -ExclusionPath {}",
            powershell::quote(path)
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }

    fn remove_path(&self, path: &str) -> PlatformResult<()> {
        let script = format!(
            "Remove-MpPreference -ExclusionPath {}",
            powershell::quote(path)
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_paths_requires_elevation() {
        let defender = WindowsDefenderExclusions::new(false);
        assert!(matches!(
            defender.get_paths(),
            Err(PlatformError::PermissionDenied(_))
        ));
    }
}
