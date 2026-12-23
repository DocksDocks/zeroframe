//! Windows Optional Features adapter: reads via a single cached WMI query
//! (`Win32_OptionalFeature`, works unelevated) and toggles via PowerShell DISM cmdlets
//! (10-minute timeout), invalidating the cache on every write.
//! Faithful Rust port of `WindowsOptionalFeatures` in `Zeroframe.Core/Platform/Windows/WindowsWmi.cs`.

use crate::{powershell, wmi};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use zeroframe_core::model::FeatureState;
use zeroframe_core::platform::{OptionalFeatures, PlatformResult};

const DISM_TIMEOUT: Duration = Duration::from_secs(600);

/// Reads Windows optional features through one cached WMI query and changes them with DISM
/// PowerShell cmdlets.
#[derive(Debug, Default)]
pub struct WindowsOptionalFeatures {
    cache: Mutex<Option<HashMap<String, FeatureState>>>,
}

impl WindowsOptionalFeatures {
    pub const fn new() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }

    /// Maps `Win32_OptionalFeature.InstallState` (`1` = Enabled, `2` = Disabled, `3` = Absent).
    pub fn read_install_state(state: Option<u32>) -> FeatureState {
        wmi::map_install_state(state)
    }

    fn lookup_in_map(map: &HashMap<String, FeatureState>, name: &str) -> FeatureState {
        map.get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(FeatureState::Absent)
    }

    fn clear_cache(&self) {
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl OptionalFeatures for WindowsOptionalFeatures {
    fn get(&self, name: &str) -> PlatformResult<FeatureState> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(wmi::read_all_optional_feature_states()?);
        }
        Ok(Self::lookup_in_map(
            guard.as_ref().expect("optional features cache populated"),
            name,
        ))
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
        let result = powershell::run_ok(&script, Some(DISM_TIMEOUT));
        self.clear_cache();
        result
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

    #[test]
    fn cache_lookup_is_case_insensitive_defaults_absent_and_clears() {
        let features = WindowsOptionalFeatures::new();
        let mut seeded = HashMap::new();
        seeded.insert("recall".to_string(), FeatureState::Enabled);
        seeded.insert("virtualmachineplatform".to_string(), FeatureState::Disabled);
        *features.cache.lock().unwrap() = Some(seeded);

        assert_eq!(features.get("Recall").unwrap(), FeatureState::Enabled);
        assert_eq!(
            features.get("VIRTUALMACHINEPLATFORM").unwrap(),
            FeatureState::Disabled
        );
        assert_eq!(
            features.get("NonExistentFeature").unwrap(),
            FeatureState::Absent
        );

        features.clear_cache();
        assert!(features.cache.lock().unwrap().is_none());
    }
}
