//! Appx package management through the Appx/DISM PowerShell cmdlets and WinRT `PackageManager`
//! (for display names). Package inventory is read once per instance and cached.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsAppx.cs`.

use crate::powershell;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroframe_core::platform::{Appx, AppxPackage, PlatformError, PlatformResult, ProvisionedAppx};

const INVENTORY_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InventoryData {
    #[serde(default)]
    installed: Vec<AppxPackage>,
    #[serde(default)]
    provisioned: Option<Vec<ProvisionedAppx>>,
}

struct Inventory {
    installed: Vec<AppxPackage>,
    installed_by_name: HashMap<String, Vec<AppxPackage>>,
    provisioned: Option<Vec<ProvisionedAppx>>,
    provisioned_by_name: Option<HashMap<String, Vec<ProvisionedAppx>>>,
}

impl Inventory {
    fn from_data(data: InventoryData) -> Self {
        let mut installed_by_name: HashMap<String, Vec<AppxPackage>> = HashMap::new();
        for package in &data.installed {
            installed_by_name
                .entry(package.name.to_lowercase())
                .or_default()
                .push(package.clone());
        }

        let (provisioned, provisioned_by_name) = match data.provisioned {
            Some(list) => {
                let mut by_name: HashMap<String, Vec<ProvisionedAppx>> = HashMap::new();
                for pkg in &list {
                    by_name
                        .entry(pkg.display_name.to_lowercase())
                        .or_default()
                        .push(pkg.clone());
                }
                (Some(list), Some(by_name))
            }
            None => (None, None),
        };

        Self {
            installed: data.installed,
            installed_by_name,
            provisioned,
            provisioned_by_name,
        }
    }

    fn remove_installed(&mut self, full_name: &str) {
        let mut removed_names = Vec::new();
        self.installed.retain(|p| {
            if p.full_name.eq_ignore_ascii_case(full_name) {
                removed_names.push(p.name.to_lowercase());
                false
            } else {
                true
            }
        });
        for key in removed_names {
            if let Some(list) = self.installed_by_name.get_mut(&key) {
                list.retain(|p| !p.full_name.eq_ignore_ascii_case(full_name));
                if list.is_empty() {
                    self.installed_by_name.remove(&key);
                }
            }
        }
    }

    fn remove_provisioned(&mut self, package_name: &str) {
        let (Some(provisioned), Some(by_name)) =
            (self.provisioned.as_mut(), self.provisioned_by_name.as_mut())
        else {
            return;
        };
        let mut removed_names = Vec::new();
        provisioned.retain(|p| {
            if p.package_name.eq_ignore_ascii_case(package_name) {
                removed_names.push(p.display_name.to_lowercase());
                false
            } else {
                true
            }
        });
        for key in removed_names {
            if let Some(list) = by_name.get_mut(&key) {
                list.retain(|p| !p.package_name.eq_ignore_ascii_case(package_name));
                if list.is_empty() {
                    by_name.remove(&key);
                }
            }
        }
    }
}

/// Optional timing trace hook receiving stage messages (matches `Action<string>? readTiming`).
pub type TimingCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Appx packages through the Appx/DISM PowerShell cmdlets. The package list is read once per
/// instance and cached.
pub struct WindowsAppx {
    elevated: bool,
    read_timing: Option<TimingCallback>,
    inventory: Mutex<Option<Inventory>>,
}

impl WindowsAppx {
    pub fn new(elevated: bool) -> Self {
        Self {
            elevated,
            read_timing: None,
            inventory: Mutex::new(None),
        }
    }

    pub fn with_timing(elevated: bool, read_timing: TimingCallback) -> Self {
        Self {
            elevated,
            read_timing: Some(read_timing),
            inventory: Mutex::new(None),
        }
    }

    fn with_inventory<T>(&self, f: impl FnOnce(&Inventory) -> T) -> PlatformResult<T> {
        let mut guard = self
            .inventory
            .lock()
            .map_err(|_| PlatformError::other("Appx inventory cache lock poisoned."))?;
        if guard.is_none() {
            *guard = Some(self.read_inventory()?);
        }
        Ok(f(guard.as_ref().expect("inventory just loaded")))
    }

    fn read_inventory(&self) -> PlatformResult<Inventory> {
        let script = build_inventory_script(self.elevated);
        let Some(ref timing) = self.read_timing else {
            let data: InventoryData = powershell::run_json(&script, Some(INVENTORY_TIMEOUT))?;
            return Ok(Inventory::from_data(data));
        };

        let start = Instant::now();
        trace(timing, "start", start);
        let result = powershell::run_json::<InventoryData>(&script, Some(INVENTORY_TIMEOUT))
            .map(Inventory::from_data);
        trace(timing, "end", start);
        result
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.inventory.lock() {
            *guard = None;
        }
    }
}

impl Appx for WindowsAppx {
    fn get_installed(&self, name: &str) -> PlatformResult<Vec<AppxPackage>> {
        let key = name.to_lowercase();
        self.with_inventory(|inv| inv.installed_by_name.get(&key).cloned().unwrap_or_default())
    }

    fn get_provisioned(&self, name: &str) -> PlatformResult<Option<Vec<ProvisionedAppx>>> {
        let key = name.to_lowercase();
        self.with_inventory(|inv| {
            inv.provisioned_by_name
                .as_ref()
                .map(|map| map.get(&key).cloned().unwrap_or_default())
        })
    }

    fn list_installed(&self) -> PlatformResult<Vec<AppxPackage>> {
        self.with_inventory(|inv| inv.installed.clone())
    }

    fn list_provisioned(&self) -> PlatformResult<Option<Vec<ProvisionedAppx>>> {
        self.with_inventory(|inv| inv.provisioned.clone())
    }

    fn remove(&self, package: &AppxPackage) -> PlatformResult<()> {
        let script = format!(
            "Remove-AppxPackage -Package {} -AllUsers",
            powershell::quote(&package.full_name)
        );
        match powershell::run_ok(&script, None) {
            Ok(()) => {
                if let Ok(mut guard) = self.inventory.lock()
                    && let Some(inv) = guard.as_mut()
                {
                    inv.remove_installed(&package.full_name);
                }
                Ok(())
            }
            Err(err) => {
                self.clear_cache();
                Err(err)
            }
        }
    }

    fn remove_provisioned(&self, package: &ProvisionedAppx) -> PlatformResult<()> {
        let script = format!(
            "Remove-AppxProvisionedPackage -Online -PackageName {} | Out-Null",
            powershell::quote(&package.package_name)
        );
        match powershell::run_ok(&script, None) {
            Ok(()) => {
                if let Ok(mut guard) = self.inventory.lock()
                    && let Some(inv) = guard.as_mut()
                {
                    inv.remove_provisioned(&package.package_name);
                }
                Ok(())
            }
            Err(err) => {
                self.clear_cache();
                Err(err)
            }
        }
    }

    fn register(&self, install_location: &str) -> PlatformResult<bool> {
        let manifest = Path::new(install_location).join("AppxManifest.xml");
        if !manifest.is_file() {
            return Ok(false);
        }
        let manifest_str = manifest.to_string_lossy();
        let script = format!(
            "Add-AppxPackage -Register {} -DisableDevelopmentMode",
            powershell::quote(&manifest_str)
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result?;
        Ok(true)
    }
}

fn build_inventory_script(elevated: bool) -> String {
    let all_users = if elevated { "-AllUsers" } else { "" };
    let provisioned = if elevated {
        "@(Get-AppxProvisionedPackage -Online | ForEach-Object { @{ displayName = $_.DisplayName; packageName = $_.PackageName } })"
    } else {
        "$null"
    };
    let find_packages = if elevated {
        "$manager.FindPackages()"
    } else {
        "$manager.FindPackagesForUser('')"
    };
    format!(
        "$names = @{{}}\n\
         try {{\n\
           $null = [Windows.Management.Deployment.PackageManager, Windows.Management.Deployment, ContentType = WindowsRuntime]\n\
           $manager = New-Object Windows.Management.Deployment.PackageManager\n\
           foreach ($package in {find_packages}) {{\n\
             try {{ if ($package.DisplayName) {{ $names[$package.Id.FullName] = $package.DisplayName }} }} catch {{ }}\n\
           }}\n\
         }} catch {{ }}\n\
         $installed = @(Get-AppxPackage {all_users} | ForEach-Object {{\n\
           @{{ name = $_.Name; fullName = $_.PackageFullName; familyName = $_.PackageFamilyName;\n\
              installLocation = $_.InstallLocation; nonRemovable = [bool]$_.NonRemovable;\n\
              displayName = $names[$_.PackageFullName]; framework = [bool]$_.IsFramework; systemSigned = $_.SignatureKind -eq 'System' }}\n\
         }})\n\
         ConvertTo-Json -Depth 4 -Compress -InputObject @{{ installed = $installed; provisioned = {provisioned} }}"
    )
}

fn trace(callback: &TimingCallback, stage: &str, since: Instant) {
    let elapsed_ms = since.elapsed().as_secs_f64() * 1000.0;
    let msg = format!("Core read Appx inventory: command-{stage} ({elapsed_ms:.0} ms)");
    callback(&msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_indexes_case_insensitively_and_removes_entries() {
        let data = InventoryData {
            installed: vec![AppxPackage {
                name: "Microsoft.XboxApp".to_string(),
                full_name: "Microsoft.XboxApp_1.0_x64__8wekyb3d8bbwe".to_string(),
                family_name: "Microsoft.XboxApp_8wekyb3d8bbwe".to_string(),
                install_location: Some(r"C:\Program Files\WindowsApps\Xbox".to_string()),
                non_removable: false,
                display_name: Some("Xbox".to_string()),
                framework: false,
                system_signed: false,
            }],
            provisioned: Some(vec![ProvisionedAppx {
                display_name: "Microsoft.XboxApp".to_string(),
                package_name: "Microsoft.XboxApp_1.0_neutral_~_8wekyb3d8bbwe".to_string(),
            }]),
        };

        let mut inv = Inventory::from_data(data);
        assert_eq!(
            inv.installed_by_name
                .get("microsoft.xboxapp")
                .unwrap()
                .len(),
            1
        );
        inv.remove_installed("MICROSOFT.XBOXAPP_1.0_X64__8WEKYB3D8BBWE");
        assert!(inv.installed.is_empty());
        assert!(!inv.installed_by_name.contains_key("microsoft.xboxapp"));

        inv.remove_provisioned("microsoft.xboxapp_1.0_neutral_~_8wekyb3d8bbwe");
        assert!(inv.provisioned.as_ref().unwrap().is_empty());
        assert!(
            !inv.provisioned_by_name
                .as_ref()
                .unwrap()
                .contains_key("microsoft.xboxapp")
        );
    }

    #[test]
    fn build_inventory_script_respects_elevation_flag() {
        let elev = build_inventory_script(true);
        assert!(elev.contains("-AllUsers"));
        assert!(elev.contains("Get-AppxProvisionedPackage -Online"));
        assert!(elev.contains("$manager.FindPackages()"));

        let user = build_inventory_script(false);
        assert!(!user.contains("-AllUsers"));
        assert!(user.contains("provisioned = $null"));
        assert!(user.contains("$manager.FindPackagesForUser('')"));
    }
}
