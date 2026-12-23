//! Kernel driver, input filter, and network binding auditor.
//! Faithful Rust port of `Zeroframe.Core/Scan/DriverAudit.cs`.

pub use crate::api::dto::{BlockerKind, MemoryIntegrityBlocker};
use crate::platform::{
    AdapterBindings, DeviceFilter, DriverInfo, NetworkBinding, NetworkComponent, PlatformResult,
    ScanSources,
};
use crate::scan::known_drivers::{DriverProblem, KnownDriver, KnownDrivers, file_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Where a driver came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverOrigin {
    /// A third-party driver package (`oemNN.inf`), from Windows Update or a vendor installer.
    Package,
    /// A program created the service itself, with no driver package.
    App,
    /// Its driver package is gone but the service entry stayed.
    Leftover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedDriver {
    pub driver: DriverInfo,
    pub origin: DriverOrigin,
    /// For a leftover: what is missing.
    pub why: Option<String>,
    /// A documented problem with this driver.
    pub known: Option<&'static KnownDriver>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedFilter {
    pub filter: DeviceFilter,
    /// The filter's driver; `None` when its service entry is missing.
    pub driver: Option<AuditedDriver>,
}

/// Non-inbox kernel drivers and input filters on the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverReport {
    /// Drivers that didn't come with Windows, sorted by name (case-insensitive).
    pub drivers: Vec<AuditedDriver>,
    /// Filters from outside Windows on mouse, keyboard, HID and USB devices.
    pub input_filters: Vec<AuditedFilter>,
}

impl DriverReport {
    /// Non-leftover third-party drivers currently running.
    pub fn loaded(&self) -> Vec<&AuditedDriver> {
        self.drivers
            .iter()
            .filter(|d| d.origin != DriverOrigin::Leftover && d.driver.running)
            .collect()
    }

    /// Non-leftover third-party drivers installed but not currently running.
    pub fn installed_not_loaded(&self) -> Vec<&AuditedDriver> {
        self.drivers
            .iter()
            .filter(|d| d.origin != DriverOrigin::Leftover && !d.driver.running)
            .collect()
    }

    /// Leftover driver services whose package or file is gone.
    pub fn left_behind(&self) -> Vec<&AuditedDriver> {
        self.drivers
            .iter()
            .filter(|d| d.origin == DriverOrigin::Leftover)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedBinding {
    pub binding: NetworkBinding,
    /// The installed component it belongs to; `None` when Windows lists none with its ID.
    pub component: Option<NetworkComponent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkReport {
    /// The adapter carrying internet traffic; `None` when nothing routes there.
    pub adapter: Option<AdapterBindings>,
    /// Its filters, protocols and clients from outside Windows, in the adapter's order.
    pub bindings: Vec<AuditedBinding>,
}

/// Lists the kernel drivers and filters that didn't come with Windows.
pub struct DriverAudit;

impl DriverAudit {
    /// The tweak that turns Memory integrity on.
    pub const MEMORY_INTEGRITY_TWEAK: &'static str = "security.memory-integrity";

    pub fn run(sources: &dyn ScanSources) -> PlatformResult<DriverReport> {
        let windows_folder = default_windows_folder();
        Self::run_with_windows_folder(sources, &windows_folder)
    }

    pub fn run_with_windows_folder(
        sources: &dyn ScanSources,
        windows_folder: &str,
    ) -> PlatformResult<DriverReport> {
        let drivers = sources.drivers()?;
        let unplaced: Vec<String> = drivers
            .iter()
            .filter(|d| {
                file_decides(d) && d.file_exists && !microsoft_in_windows_folder(d, windows_folder)
            })
            .map(|d| d.file.clone())
            .collect();
        let signed = if !unplaced.is_empty() {
            sources.windows_signed(&unplaced)?
        } else {
            BTreeSet::new()
        };

        let mut audited: Vec<AuditedDriver> = drivers
            .iter()
            .filter_map(|d| Self::classify_in(d, &signed, windows_folder))
            .collect();

        let mut by_name: HashMap<String, AuditedDriver> = HashMap::with_capacity(audited.len());
        for a in &audited {
            by_name.insert(a.driver.name.to_ascii_lowercase(), a.clone());
        }
        let known: HashSet<String> = drivers
            .iter()
            .map(|d| d.name.to_ascii_lowercase())
            .collect();

        let input_filters: Vec<AuditedFilter> = sources
            .input_filters()?
            .into_iter()
            .filter(|f| {
                let key = f.service.to_ascii_lowercase();
                by_name.contains_key(&key) || !known.contains(&key)
            })
            .map(|f| {
                let drv = by_name.get(&f.service.to_ascii_lowercase()).cloned();
                AuditedFilter {
                    filter: f,
                    driver: drv,
                }
            })
            .collect();

        audited.sort_by(|a, b| cmp_ascii_case_insensitive(&a.driver.name, &b.driver.name));
        Ok(DriverReport {
            drivers: audited,
            input_filters,
        })
    }

    /// Installed drivers Memory integrity may keep from loading.
    /// Drivers with a known hole come first, then filters from outside Windows on input and USB devices.
    pub fn memory_integrity_blockers(
        sources: &dyn ScanSources,
    ) -> PlatformResult<Vec<MemoryIntegrityBlocker>> {
        let report = Self::run(sources)?;
        Ok(Self::memory_integrity_blockers_from_report(&report))
    }

    pub fn memory_integrity_blockers_from_report(
        report: &DriverReport,
    ) -> Vec<MemoryIntegrityBlocker> {
        let mut out = Vec::new();
        for d in &report.drivers {
            if let Some(known) = d.known
                && known.problem == DriverProblem::Vulnerable
                && d.driver.file_exists
            {
                out.push(MemoryIntegrityBlocker {
                    file: file_name(&d.driver.file).to_string(),
                    what: known.what.clone(),
                    kind: BlockerKind::KnownHole,
                });
            }
        }

        // Preserve first-seen order per driver file (case-insensitive), matching LINQ GroupBy.
        let mut group_order: Vec<String> = Vec::new();
        let mut group_file: HashMap<String, String> = HashMap::new();
        let mut group_devices: HashMap<String, Vec<String>> = HashMap::new();

        for f in &report.input_filters {
            let Some(drv) = &f.driver else {
                continue;
            };
            if !drv.driver.file_exists {
                continue;
            }
            if drv
                .known
                .is_some_and(|k| k.problem == DriverProblem::Vulnerable)
            {
                continue;
            }
            let key = drv.driver.file.to_ascii_lowercase();
            let entry = group_devices.entry(key.clone()).or_insert_with(|| {
                group_order.push(key.clone());
                group_file.insert(key.clone(), drv.driver.file.clone());
                Vec::new()
            });
            if !entry
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&f.filter.device))
            {
                entry.push(f.filter.device.clone());
            }
        }

        for key in group_order {
            let file = &group_file[&key];
            let devices = &group_devices[&key];
            out.push(MemoryIntegrityBlocker {
                file: file_name(file).to_string(),
                what: devices.join(", "),
                kind: BlockerKind::InputFilter,
            });
        }

        out
    }

    /// What from outside Windows is bound to the adapter carrying internet traffic.
    pub fn network(sources: &dyn ScanSources) -> PlatformResult<NetworkReport> {
        let Some(adapter) = sources.internet_adapter_bindings()? else {
            return Ok(NetworkReport {
                adapter: None,
                bindings: Vec::new(),
            });
        };
        let mut components: HashMap<String, NetworkComponent> = HashMap::new();
        for comp in sources.network_components()? {
            components
                .entry(comp.id.to_ascii_lowercase())
                .or_insert(comp);
        }
        let bindings = adapter
            .bindings
            .iter()
            .map(|b| AuditedBinding {
                binding: b.clone(),
                component: components
                    .get(&b.component_id.to_ascii_lowercase())
                    .cloned(),
            })
            .filter(|b| match &b.component {
                None => true,
                Some(c) => c.inf.as_deref().is_some_and(is_oem_inf),
            })
            .collect();
        Ok(NetworkReport {
            adapter: Some(adapter),
            bindings,
        })
    }

    /// `None` for a driver that ships with Windows, or one whose origin can't be told (no package, no file).
    pub fn classify(d: &DriverInfo, windows_signed: &BTreeSet<String>) -> Option<AuditedDriver> {
        let windows_folder = default_windows_folder();
        Self::classify_in(d, windows_signed, &windows_folder)
    }

    pub(crate) fn classify_in(
        d: &DriverInfo,
        windows_signed: &BTreeSet<String>,
        windows_folder: &str,
    ) -> Option<AuditedDriver> {
        let third_party = d.owners.iter().any(|o| !is_inbox(&o.inf));
        if !third_party && d.owners.iter().any(|o| o.installed) {
            return None;
        }
        if file_decides(d) {
            let is_windows = if d.file_exists {
                microsoft_in_windows_folder(d, windows_folder)
                    || windows_signed.contains(&d.file)
                    || windows_signed
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(&d.file))
            } else {
                !third_party
            };
            if is_windows {
                return None;
            }
        }

        let known = KnownDrivers::find(d);
        if d.owners.is_empty() {
            return Some(AuditedDriver {
                driver: d.clone(),
                origin: DriverOrigin::App,
                why: None,
                known,
            });
        }
        if d.owners.iter().all(|o| !o.installed) {
            return if d.running {
                Some(AuditedDriver {
                    driver: d.clone(),
                    origin: DriverOrigin::Package,
                    why: Some("its driver package was removed, but it's still loaded".to_string()),
                    known,
                })
            } else {
                Some(AuditedDriver {
                    driver: d.clone(),
                    origin: DriverOrigin::Leftover,
                    why: Some("its driver package was removed".to_string()),
                    known,
                })
            };
        }
        if !d.file_exists && !d.running {
            return Some(AuditedDriver {
                driver: d.clone(),
                origin: DriverOrigin::Leftover,
                why: Some("its file is gone".to_string()),
                known,
            });
        }
        Some(AuditedDriver {
            driver: d.clone(),
            origin: DriverOrigin::Package,
            why: None,
            known,
        })
    }
}

fn file_decides(d: &DriverInfo) -> bool {
    let windows_inf = d.owners.iter().any(|o| is_inbox(&o.inf) && o.installed);
    if d.owners.iter().any(|o| !is_inbox(&o.inf)) {
        windows_inf
    } else {
        !windows_inf
    }
}

fn is_inbox(inf: &str) -> bool {
    !is_oem_inf(inf) && !is_driver_store_folder(inf)
}

/// Linear-time matcher for `^oem\d+\.inf$` (ASCII case-insensitive).
pub(crate) fn is_oem_inf(inf: &str) -> bool {
    let b = inf.as_bytes();
    if b.len() < 8 {
        return false;
    }
    if !b[..3].eq_ignore_ascii_case(b"oem") || !b[b.len() - 4..].eq_ignore_ascii_case(b".inf") {
        return false;
    }
    b[3..b.len() - 4].iter().all(|c| c.is_ascii_digit())
}

/// Linear-time matcher for `\.inf_[a-z0-9]+_[0-9a-f]{16}$` (ASCII case-insensitive).
pub(crate) fn is_driver_store_folder(inf: &str) -> bool {
    let b = inf.as_bytes();
    // Minimum: ".inf_" (5) + 1 alnum + "_" (1) + 16 hex = 23 bytes
    if b.len() < 23 {
        return false;
    }
    let hash_start = b.len() - 16;
    if !b[hash_start..].iter().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    if b[hash_start - 1] != b'_' {
        return false;
    }
    let mut pos = hash_start - 1;
    let arch_end = pos;
    while pos > 0 && b[pos - 1].is_ascii_alphanumeric() {
        pos -= 1;
    }
    if pos == arch_end || pos < 5 {
        return false;
    }
    b[pos - 5..pos].eq_ignore_ascii_case(b".inf_")
}

fn microsoft_in_windows_folder(d: &DriverInfo, windows_folder: &str) -> bool {
    let is_ms = d.company.as_deref().is_some_and(|c| {
        let cb = c.as_bytes();
        cb.len() >= 9 && cb[..9].eq_ignore_ascii_case(b"Microsoft")
    });
    if !is_ms {
        return false;
    }
    let fb = d.file.as_bytes();
    let wb = windows_folder.as_bytes();
    fb.len() >= wb.len() && fb[..wb.len()].eq_ignore_ascii_case(wb)
}

fn default_windows_folder() -> String {
    let raw = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| r"C:\Windows".to_string());
    format!("{}\\", raw.trim_end_matches('\\'))
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    for (ca, cb) in a.chars().zip(b.chars()) {
        let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::DriverOwner;

    #[test]
    fn matches_oem_inf_and_driver_store_folder() {
        assert!(is_oem_inf("oem12.inf"));
        assert!(is_oem_inf("OEM0.INF"));
        assert!(!is_oem_inf("oem.inf"));
        assert!(!is_oem_inf("usbport.inf"));

        assert!(is_driver_store_folder("x.inf_amd64_0123456789abcdef"));
        assert!(is_driver_store_folder(
            "nv_dispi.INF_ARM64_ABCDEF0123456789"
        ));
        assert!(!is_driver_store_folder("x.inf_amd64_0123456789abcde"));
        assert!(!is_driver_store_folder("x.inf__0123456789abcdef"));
    }

    #[test]
    fn classifies_inbox_app_package_and_leftover() {
        let signed = BTreeSet::new();
        let inbox = DriverInfo {
            name: "usbxhci".into(),
            display_name: "USB".into(),
            file: r"C:\Windows\System32\drivers\usbxhci.sys".into(),
            file_exists: true,
            company: Some("Microsoft Corporation".into()),
            version: Some("10.0".into()),
            running: true,
            start: "Boot".into(),
            owners: vec![DriverOwner {
                inf: "usbxhci.inf".into(),
                installed: true,
            }],
        };
        assert!(DriverAudit::classify_in(&inbox, &signed, r"C:\Windows\").is_none());

        let leftover = DriverInfo {
            name: "olddrv".into(),
            display_name: "Old".into(),
            file: r"C:\Windows\System32\drivers\olddrv.sys".into(),
            file_exists: true,
            company: Some("Vendor".into()),
            version: None,
            running: false,
            start: "Manual".into(),
            owners: vec![DriverOwner {
                inf: "oem42.inf".into(),
                installed: false,
            }],
        };
        let res = DriverAudit::classify_in(&leftover, &signed, r"C:\Windows\").unwrap();
        assert_eq!(res.origin, DriverOrigin::Leftover);
        assert_eq!(res.why.as_deref(), Some("its driver package was removed"));
    }
}
