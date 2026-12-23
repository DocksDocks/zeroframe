//! Advanced properties of physical network adapters, matched by registry keyword (display names
//! are localized), backed by `NetAdapter` PowerShell cmdlets with per-instance caching.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsNetAdapters.cs`.

use crate::powershell;
use serde::Deserialize;
use std::sync::Mutex;
use zeroframe_core::platform::{NetAdapterProperty, NetAdapters, PlatformError, PlatformResult};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    adapter: String,
    keyword: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    valid: Option<Vec<String>>,
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    driver: Option<String>,
}

const LOAD_SCRIPT: &str = "\
$rows = @(Get-NetAdapter -Physical | ForEach-Object {\n\
  $name = $_.Name\n\
  $driver = [string](Get-PnpDeviceProperty -InstanceId $_.PnPDeviceID -KeyName DEVPKEY_Device_Driver -ErrorAction SilentlyContinue).Data\n\
  Get-NetAdapterAdvancedProperty -Name $name -AllProperties -ErrorAction SilentlyContinue | ForEach-Object {\n\
    @{ adapter = $name; keyword = $_.RegistryKeyword; value = ($_.RegistryValue -join ',');\n\
       valid = @(if ($_.ValidRegistryValues) { $_.ValidRegistryValues });\n\
       default = ($_.DefaultRegistryValue -join ','); driver = $driver }\n\
  }\n\
})\n\
ConvertTo-Json -Depth 4 -Compress -InputObject $rows";

/// Physical network adapter advanced properties cached per instance.
#[derive(Default)]
pub struct WindowsNetAdapters {
    rows: Mutex<Option<Vec<Row>>>,
}

impl WindowsNetAdapters {
    pub fn new() -> Self {
        Self::default()
    }

    fn load(&self) -> PlatformResult<Vec<Row>> {
        let mut guard = self
            .rows
            .lock()
            .map_err(|_| PlatformError::other("NetAdapters cache lock poisoned."))?;
        if let Some(ref cached) = *guard {
            return Ok(cached.clone());
        }
        let rows: Vec<Row> = powershell::run_json(LOAD_SCRIPT, None)?;
        *guard = Some(rows.clone());
        Ok(rows)
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.rows.lock() {
            *guard = None;
        }
    }
}

impl NetAdapters for WindowsNetAdapters {
    fn get(&self, keyword: &str) -> PlatformResult<Vec<NetAdapterProperty>> {
        let rows = self.load()?;
        Ok(rows
            .into_iter()
            .filter(|r| r.keyword.eq_ignore_ascii_case(keyword))
            .map(|r| NetAdapterProperty {
                adapter: r.adapter,
                keyword: r.keyword,
                value: null_if_empty(r.value),
                valid_values: r.valid.unwrap_or_default(),
                default: null_if_empty(r.default),
                driver_key: null_if_empty(r.driver),
            })
            .collect())
    }

    fn set(&self, adapter: &str, keyword: &str, value: &str) -> PlatformResult<()> {
        // Without -NoRestart the adapter restarts so the driver picks the value up.
        // -Name takes wildcards, so escape the adapter name with [WildcardPattern]::Escape.
        let script = format!(
            "Set-NetAdapterAdvancedProperty -Name ([WildcardPattern]::Escape({})) -RegistryKeyword {} -RegistryValue {}",
            powershell::quote(adapter),
            powershell::quote(keyword),
            powershell::quote(value),
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }

    fn refresh(&self) -> PlatformResult<()> {
        self.clear_cache();
        Ok(())
    }
}

fn null_if_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_if_empty_drops_empty_strings() {
        assert_eq!(null_if_empty(None), None);
        assert_eq!(null_if_empty(Some(String::new())), None);
        assert_eq!(null_if_empty(Some("0".to_string())), Some("0".to_string()));
    }
}
