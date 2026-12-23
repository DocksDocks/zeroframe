//! Windows Optional Features adapter: reads via WMI (`Win32_OptionalFeature`, works unelevated)
//! and toggles via PowerShell DISM cmdlets (10-minute timeout).
//! Faithful Rust port of `WindowsOptionalFeatures` in `Zeroframe.Core/Platform/Windows/WindowsWmi.cs`.

use crate::{powershell, wmi};
use std::time::Duration;
use zeroframe_core::model::FeatureState;
use zeroframe_core::platform::{OptionalFeatures, PlatformResult};

const DISM_TIMEOUT: Duration = Duration::from_secs(600);

/// Reads Windows optional features through WMI and changes them with DISM PowerShell cmdlets.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsOptionalFeatures;

impl WindowsOptionalFeatures {
    pub const fn new() -> Self {
        Self
    }

    /// Maps `Win32_OptionalFeature.InstallState` (`1` = Enabled, `2` = Disabled, `3` = Absent).
    pub fn read_install_state(state: Option<u32>) -> FeatureState {
        wmi::map_install_state(state)
    }
}

impl OptionalFeatures for WindowsOptionalFeatures {
    fn get(&self, name: &str) -> PlatformResult<FeatureState> {
        wmi::read_optional_feature_state(name)
    }

    fn set(&self, name: &str, enabled: bool) -> PlatformResult<()> {
        let quoted = powershell::quote(name);
        let script = if enabled {
            format!(
                "Enable-WindowsOptionalFeature -Online -FeatureName {quoted} -All -NoRestart | Out-Null"
            )
        } else {
            format!(
                "Disable-WindowsOptionalFeature -Online -FeatureName {quoted} -NoRestart | Out-Null"
            )
        };
        powershell::run_ok(&script, Some(DISM_TIMEOUT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_state_mapping_matches_wmi_docs() {
        assert_eq!(
            WindowsOptionalFeatures::read_install_state(Some(1)),
            FeatureState::Enabled
        );
        assert_eq!(
            WindowsOptionalFeatures::read_install_state(Some(2)),
            FeatureState::Disabled
        );
        assert_eq!(
            WindowsOptionalFeatures::read_install_state(Some(3)),
            FeatureState::Absent
        );
        assert_eq!(
            WindowsOptionalFeatures::read_install_state(None),
            FeatureState::Unknown
        );
    }
}
