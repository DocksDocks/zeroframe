//! Live Windows platform assembly (`WindowsPlatform`), hardware/system fact detection,
//! and `LiveBackendDeps` / `LiveBackend` wiring for the desktop app and CLI.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsPlatform.cs` and
//! `Zeroframe.Host/HostServices.cs`.

use std::collections::BTreeSet;
use std::sync::{Arc, Once};

use zeroframe_core::api::{LiveBackend, LiveBackendDeps};
use zeroframe_core::catalog::facts::Facts;
use zeroframe_core::engine::change_event::{ChangeLog, ChangeProcess};
use zeroframe_core::games::GameModules;
use zeroframe_core::model::{Clock, RegHive, RegNative, SystemClock};
use zeroframe_core::platform::{
    ChecklistSources, FileIniFiles, NvidiaProfiles, PlatformContext, PlatformError, PlatformResult,
    Registry, ScanSources, SystemReader,
};
use zeroframe_core::storage::{JsonChangeLog, SecureFs, SqliteBackend};

use crate::accounts;
use crate::appx::{TimingCallback, WindowsAppx};
use crate::checklist_sources::WindowsChecklistSources;
use crate::defender::WindowsDefenderExclusions;
use crate::device_control::WindowsDeviceControl;
use crate::device_drivers::WindowsDeviceDrivers;
use crate::displays::{self, WindowsDisplays};
use crate::driver_catalog::WindowsDriverCatalog;
use crate::firewall::WindowsFirewallRules;
use crate::management::WindowsManagement;
use crate::memory_agent::WindowsMemoryAgent;
use crate::net_adapters::WindowsNetAdapters;
use crate::nvapi::WindowsNvidiaProfiles;
use crate::onedrive::WindowsOneDriveSetup;
use crate::optional_features::WindowsOptionalFeatures;
use crate::pci_devices::WindowsPciDevices;
use crate::pointer::WindowsPointer;
use crate::power::WindowsPower;
use crate::processes::WindowsProcesses;
use crate::qos::WindowsQosPolicies;
use crate::registry::WindowsRegistry;
use crate::restart;
use crate::scan_sources::WindowsScanSources;
use crate::scheduled_tasks::WindowsScheduledTasks;
use crate::security::{self, WinSecureFs, WindowsRegistryBackups};
use crate::services::WindowsServices;
use crate::shell::WindowsShell;
use crate::windows_update::WindowsUpdateAgent;
use crate::winsqlite3::WinSqliteBackend;
use crate::wmi::{self, WindowsDevicePower, WindowsRestorePoints, WindowsSystemInfo};

const CIMV2: &str = r"root\cimv2";
const CURRENT_VERSION_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

// SMBIOS chassis types: portable, laptop, notebook, hand held, sub notebook, tablet, convertible, detachable.
const PORTABLE_CHASSIS: [u32; 8] = [8, 9, 10, 11, 14, 30, 31, 32];

// Each printer is a subkey here. With the spooler disabled only the SOFTWARE key exists, so both are read.
const PRINTER_KEYS: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Print\Printers",
    r"SYSTEM\CurrentControlSet\Control\Print\Printers",
];

// Virtual ports that print nothing on paper (Microsoft Print to PDF, XPS Document Writer).
const FILE_PORTS: [&str; 3] = ["PORTPROMPT:", "NUL", "NUL:"];

static CORE_HOOKS_REGISTERED: Once = Once::new();

fn ensure_core_hooks() {
    CORE_HOOKS_REGISTERED.call_once(security::register_core_hooks);
}

/// Factory for live Windows [`PlatformContext`] instances and hardware/system fact detection.
pub struct WindowsPlatform;

impl WindowsPlatform {
    /// Whether the current process token is elevated.
    pub fn is_elevated() -> bool {
        security::is_elevated()
    }

    /// Creates a fresh [`PlatformContext`] with all 27 live Windows adapters, freshly detected
    /// hardware/game facts, G-SYNC state, elevation status, and elevated other-account detection.
    pub fn create() -> PlatformContext {
        Self::create_with_facts(None, None)
    }

    /// Creates a fresh [`PlatformContext`].
    ///
    /// When `facts` is `Some`, hardware WMI queries are skipped and the provided fact set is reused,
    /// while G-SYNC (`nvidia.gsync` / `nvidia.gsync-unknown`) is always re-checked because the user
    /// can toggle it in the NVIDIA app while Zeroframe runs.
    pub fn create_with_facts(
        facts: Option<&BTreeSet<String>>,
        appx_timing: Option<TimingCallback>,
    ) -> PlatformContext {
        Self::create_internal(facts, gsync_on_game_screen, appx_timing)
    }

    fn create_internal<F>(
        facts: Option<&BTreeSet<String>>,
        gsync_probe: F,
        appx_timing: Option<TimingCallback>,
    ) -> PlatformContext
    where
        F: FnOnce() -> Option<bool>,
    {
        ensure_core_hooks();

        let elevated = Self::is_elevated();
        let other_account = accounts::other_account_for_current_process();
        let registry: Arc<dyn Registry> = Arc::new(WindowsRegistry::new());
        let base_facts = match facts {
            Some(cached) => cached.clone(),
            None => Self::detect_facts(registry.as_ref()),
        };
        let resolved_facts = with_gsync(base_facts, gsync_probe);

        let appx = match appx_timing {
            Some(cb) => Arc::new(WindowsAppx::with_timing(elevated, cb)),
            None => Arc::new(WindowsAppx::new(elevated)),
        };

        PlatformContext {
            is_elevated: elevated,
            facts: resolved_facts,
            other_account,
            registry: Arc::clone(&registry),
            services: Arc::new(WindowsServices::new(Arc::clone(&registry))),
            tasks: Arc::new(WindowsScheduledTasks::new()),
            appx,
            features: Arc::new(WindowsOptionalFeatures::new()),
            power: Arc::new(WindowsPower::new(Arc::clone(&registry))),
            net_adapters: Arc::new(WindowsNetAdapters::new()),
            device_power: Arc::new(WindowsDevicePower::new()),
            restore_points: Arc::new(WindowsRestorePoints::new(Arc::clone(&registry))),
            pointer: Arc::new(WindowsPointer::new()),
            qos: Arc::new(WindowsQosPolicies::new()),
            memory_agent: Arc::new(WindowsMemoryAgent::new()),
            ini: Arc::new(FileIniFiles),
            processes: Arc::new(WindowsProcesses::new()),
            nvidia: Arc::new(WindowsNvidiaProfiles::new()),
            pci_devices: Arc::new(WindowsPciDevices::new()),
            displays: Arc::new(WindowsDisplays::new()),
            firewall: Arc::new(WindowsFirewallRules::new()),
            defender: Arc::new(WindowsDefenderExclusions::new(elevated)),
            one_drive: Arc::new(WindowsOneDriveSetup::new(Arc::clone(&registry))),
            shell: Arc::new(WindowsShell::new()),
            drivers: Arc::new(WindowsDeviceDrivers::new()),
            windows_update: Arc::new(WindowsUpdateAgent::new()),
            driver_catalog: Arc::new(WindowsDriverCatalog::new()),
            management: Arc::new(WindowsManagement::new()),
            device_control: Arc::new(WindowsDeviceControl::new()),
            backups: Arc::new(WindowsRegistryBackups::new()),
        }
    }

    /// Detects hardware facts from PCI vendor IDs and unlocalized WMI fields, Windows edition,
    /// installed printers, and installed game modules.
    ///
    /// G-SYNC (`nvidia.gsync` / `nvidia.gsync-unknown`) is dynamic user state and is layered in
    /// by [`Self::create`] / [`Self::create_with_facts`].
    pub fn detect_facts(registry: &dyn Registry) -> BTreeSet<String> {
        let mut facts = BTreeSet::new();

        if let Ok(rows) = wmi::query(
            CIMV2,
            "SELECT PNPDeviceID FROM Win32_VideoController",
            &["PNPDeviceID"],
        ) {
            for row in rows {
                let id = row.get_str("PNPDeviceID").unwrap_or("");
                if contains_ignore_ascii_case(id, "VEN_10DE") {
                    facts.insert(Facts::GPU_NVIDIA.to_owned());
                }
                if contains_ignore_ascii_case(id, "VEN_1002") {
                    facts.insert(Facts::GPU_AMD.to_owned());
                }
                if contains_ignore_ascii_case(id, "VEN_8086") {
                    facts.insert(Facts::GPU_INTEL.to_owned());
                }
            }
        }

        if let Ok(rows) = wmi::query(
            CIMV2,
            "SELECT Manufacturer FROM Win32_Processor",
            &["Manufacturer"],
        ) {
            for row in rows {
                let mfg = row.get_str("Manufacturer").unwrap_or("");
                if contains_ignore_ascii_case(mfg, "AMD") {
                    facts.insert(Facts::CPU_AMD.to_owned());
                }
                if contains_ignore_ascii_case(mfg, "Intel") {
                    facts.insert(Facts::CPU_INTEL.to_owned());
                }
            }
        }

        if let Ok(rows) = wmi::query(
            CIMV2,
            "SELECT PNPDeviceID FROM Win32_NetworkAdapter WHERE PhysicalAdapter = TRUE",
            &["PNPDeviceID"],
        ) {
            for row in rows {
                let id = row.get_str("PNPDeviceID").unwrap_or("");
                if contains_ignore_ascii_case(id, "VEN_10EC") {
                    facts.insert(Facts::NIC_REALTEK.to_owned());
                }
                if contains_ignore_ascii_case(id, "VEN_8086") {
                    facts.insert(Facts::NIC_INTEL.to_owned());
                }
            }
        }

        // SMBIOS chassis type decides; Win32_Battery alone would count a desktop's USB UPS as a laptop battery.
        let chassis: Vec<u32> = wmi::query(
            CIMV2,
            "SELECT ChassisTypes FROM Win32_SystemEnclosure",
            &["ChassisTypes"],
        )
        .unwrap_or_default()
        .into_iter()
        .flat_map(|row| row.get_u32s("ChassisTypes").unwrap_or(&[]).to_vec())
        .collect();

        let laptop = if !chassis.is_empty() {
            chassis.iter().any(|t| PORTABLE_CHASSIS.contains(t))
        } else {
            wmi::query(CIMV2, "SELECT Name FROM Win32_Battery", &["Name"])
                .map(|rows| !rows.is_empty())
                .unwrap_or(false)
        };
        facts.insert(if laptop {
            Facts::LAPTOP.to_owned()
        } else {
            Facts::DESKTOP.to_owned()
        });

        let edition = registry
            .get(RegHive::Hklm, CURRENT_VERSION_KEY, "EditionID")
            .ok()
            .flatten()
            .and_then(|v| match v.to_native() {
                Ok(RegNative::String(s) | RegNative::ExpandString(s)) => Some(s),
                _ => None,
            })
            .unwrap_or_default();
        let edition_fact = if starts_with_ignore_ascii_case(&edition, "Core") {
            Facts::EDITION_HOME
        } else if starts_with_ignore_ascii_case(&edition, "Professional") {
            Facts::EDITION_PRO
        } else {
            Facts::EDITION_ENTERPRISE
        };
        facts.insert(edition_fact.to_owned());

        for game_fact in GameModules::installed_facts(registry) {
            facts.insert(game_fact);
        }

        match Self::printer_installed(registry) {
            Ok(true) => {
                facts.insert(Facts::PRINTER_INSTALLED.to_owned());
            }
            Ok(false) => {}
            Err(PlatformError::Io(_) | PlatformError::PermissionDenied(_)) => {
                // Can't tell, so the Print Spooler stays enabled.
                facts.insert(Facts::PRINTER_INSTALLED.to_owned());
            }
            Err(_) => {
                facts.insert(Facts::PRINTER_INSTALLED.to_owned());
            }
        }

        facts
    }

    /// Whether a printer other than Print to PDF / XPS Document Writer is installed (or connected
    /// under `HKCU\Printers\Connections`). A printer without a `Port` value, or on a port other
    /// than `PORTPROMPT:`, `NUL`, or `NUL:`, counts as installed.
    pub fn printer_installed(registry: &dyn Registry) -> PlatformResult<bool> {
        for root in PRINTER_KEYS {
            for printer in registry.sub_key_names(RegHive::Hklm, root)? {
                let port = registry
                    .get(RegHive::Hklm, &format!(r"{root}\{printer}"), "Port")?
                    .and_then(|v| match v.to_native() {
                        Ok(RegNative::String(s) | RegNative::ExpandString(s)) => Some(s),
                        _ => None,
                    });
                let is_file_port = port.as_deref().is_some_and(|p| {
                    let trimmed = p.trim();
                    FILE_PORTS.iter().any(|fp| fp.eq_ignore_ascii_case(trimmed))
                });
                if !is_file_port {
                    return Ok(true);
                }
            }
        }
        Ok(!registry
            .sub_key_names(RegHive::Hkcu, r"Printers\Connections")?
            .is_empty())
    }
}

/// Builds the live Windows [`LiveBackendDeps`] wiring all real platform, scan, checklist,
/// system-info, winsqlite3, secure-fs, clock, change-log, and restart implementations.
pub fn live_backend_deps() -> Result<LiveBackendDeps, String> {
    live_backend_deps_with_timing(None)
}

/// Builds the live Windows [`LiveBackendDeps`] with an optional read-timing sink forwarded to
/// both `LiveBackend` and `WindowsAppx`.
pub fn live_backend_deps_with_timing(
    read_timing: Option<TimingCallback>,
) -> Result<LiveBackendDeps, String> {
    ensure_core_hooks();

    let registry: Arc<dyn Registry> = Arc::new(WindowsRegistry::new());
    let base_facts = WindowsPlatform::detect_facts(registry.as_ref());
    let facts_for_factory = base_facts.clone();
    let timing_for_factory = read_timing.clone();

    let platform_factory: Arc<dyn Fn() -> PlatformContext + Send + Sync> = Arc::new(move || {
        WindowsPlatform::create_with_facts(Some(&facts_for_factory), timing_for_factory.clone())
    });
    let scan_sources_factory: Arc<dyn Fn() -> Arc<dyn ScanSources> + Send + Sync> =
        Arc::new(|| Arc::new(WindowsScanSources::new()));
    let checklist_sources_factory: Arc<dyn Fn() -> Arc<dyn ChecklistSources> + Send + Sync> =
        Arc::new(|| Arc::new(WindowsChecklistSources::new()));

    let reg_for_sys = Arc::clone(&registry);
    let system_reader_factory: Arc<dyn Fn() -> Arc<dyn SystemReader> + Send + Sync> =
        Arc::new(move || Arc::new(WindowsSystemInfo::new(Arc::clone(&reg_for_sys))));

    let sqlite_backend: Arc<dyn SqliteBackend> = Arc::new(WinSqliteBackend::new());
    let secure_fs: Arc<dyn SecureFs> = Arc::new(WinSecureFs::new());
    let data_dir = secure_fs
        .default_data_dir()
        .map_err(|e| format!("Can't resolve Zeroframe's ProgramData folder: {e}"))?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let restart_fn: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = Arc::new(|| {
        restart::restart_windows_now()
            .map_err(|err| format!("{err} {}", restart::restart_advice(&err)))
    });

    let change_log: Arc<dyn ChangeLog> = Arc::new(JsonChangeLog::create(
        ChangeProcess::App,
        Arc::clone(&secure_fs),
        Some(Arc::clone(&clock)),
        None,
    ));

    let deps = LiveBackendDeps::new(
        platform_factory,
        scan_sources_factory,
        checklist_sources_factory,
        system_reader_factory,
        sqlite_backend,
        secure_fs,
        data_dir,
        clock,
        restart_fn,
    )?
    .with_elevated(WindowsPlatform::is_elevated())
    .with_other_account(accounts::other_account_for_current_process())
    .with_facts(base_facts)
    .with_registry(registry)
    .with_processes(Arc::new(WindowsProcesses::new()))
    .with_backups(Arc::new(WindowsRegistryBackups::new()))
    .with_change_log(Some(change_log))
    .with_read_timing(read_timing);

    Ok(deps)
}

/// Convenience constructor returning a ready-to-use live Windows [`LiveBackend`] for `zeroframe-app`.
pub fn new_live_backend() -> Result<LiveBackend, String> {
    new_live_backend_with_timing(None)
}

/// Convenience constructor returning a live Windows [`LiveBackend`] with an optional read-timing sink.
pub fn new_live_backend_with_timing(
    read_timing: Option<TimingCallback>,
) -> Result<LiveBackend, String> {
    live_backend_deps_with_timing(read_timing).map(LiveBackend::new)
}

// ---------------------------------------------------------------------------
// G-SYNC fact detection
// ---------------------------------------------------------------------------

fn with_gsync<F>(mut facts: BTreeSet<String>, gsync_probe: F) -> BTreeSet<String>
where
    F: FnOnce() -> Option<bool>,
{
    let gsync = if facts.contains(Facts::GPU_NVIDIA) {
        gsync_probe()
    } else {
        Some(false)
    };
    if gsync == Some(true) {
        facts.insert(Facts::NVIDIA_GSYNC.to_owned());
    } else {
        facts.remove(Facts::NVIDIA_GSYNC);
    }
    if gsync.is_none() {
        facts.insert(Facts::NVIDIA_GSYNC_UNKNOWN.to_owned());
    } else {
        facts.remove(Facts::NVIDIA_GSYNC_UNKNOWN);
    }
    facts
}

/// Checks the fastest non-virtual display for requested and available G-SYNC via NVAPI.
///
/// - `Some(true)`: NVIDIA drives that screen and VRR is both possible and requested.
/// - `Some(false)`: NVAPI is loaded, and either NVIDIA does not drive that screen or VRR is off.
/// - `None`: no real screen, no NVAPI, driver older than R525 (no VRR call), or VRR call failed.
fn gsync_on_game_screen() -> Option<bool> {
    let displays = displays::read_scan_displays().ok()?;
    let screen = displays
        .into_iter()
        .filter(|d| !d.is_virtual())
        .max_by_key(|d| d.max_refresh_hz)?;

    let nv = WindowsNvidiaProfiles::new();
    if !nv.is_available() {
        return None;
    }
    let Some(display_id) = nv.display_id(&screen.device) else {
        return Some(false);
    };
    match nv.vrr(display_id) {
        Ok(Some(vrr)) => Some(vrr.vrr_requested && vrr.vrr_possible),
        Ok(None) | Err(_) => None,
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len() && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroframe_core::model::RegValue;
    use zeroframe_core::platform::fake::FakeRegistry;

    #[test]
    fn printer_installed_ignores_pdf_and_xps_file_ports() {
        let reg = FakeRegistry::new();
        reg.set(
            RegHive::Hklm,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Print\Printers\Microsoft Print to PDF",
            "Port",
            &RegValue::string("PORTPROMPT:"),
        )
        .unwrap();
        reg.set(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Control\Print\Printers\Microsoft XPS Document Writer",
            "Port",
            &RegValue::string("nul:"),
        )
        .unwrap();
        assert!(!WindowsPlatform::printer_installed(&reg).unwrap());

        reg.set(
            RegHive::Hklm,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Print\Printers\Brother Laser",
            "Port",
            &RegValue::string("USB001"),
        )
        .unwrap();
        assert!(WindowsPlatform::printer_installed(&reg).unwrap());
    }

    #[test]
    fn printer_installed_counts_hkcu_network_printer_connections() {
        let reg = FakeRegistry::new();
        reg.create_key(RegHive::Hkcu, r"Printers\Connections\,,server,printer")
            .unwrap();
        assert!(WindowsPlatform::printer_installed(&reg).unwrap());
    }

    #[test]
    fn with_gsync_sets_and_clears_dynamic_facts() {
        let mut base = BTreeSet::new();
        base.insert(Facts::GPU_NVIDIA.to_owned());

        let on = with_gsync(base.clone(), || Some(true));
        assert!(on.contains(Facts::NVIDIA_GSYNC));
        assert!(!on.contains(Facts::NVIDIA_GSYNC_UNKNOWN));

        let off = with_gsync(on.clone(), || Some(false));
        assert!(!off.contains(Facts::NVIDIA_GSYNC));
        assert!(!off.contains(Facts::NVIDIA_GSYNC_UNKNOWN));

        let unknown = with_gsync(base, || None);
        assert!(!unknown.contains(Facts::NVIDIA_GSYNC));
        assert!(unknown.contains(Facts::NVIDIA_GSYNC_UNKNOWN));

        // Without gpu.nvidia, probe is not consulted and both facts stay off.
        let non_nvidia = with_gsync(BTreeSet::new(), || {
            panic!("should not probe without NVIDIA")
        });
        assert!(!non_nvidia.contains(Facts::NVIDIA_GSYNC));
        assert!(!non_nvidia.contains(Facts::NVIDIA_GSYNC_UNKNOWN));
    }

    #[test]
    fn live_backend_deps_uses_zeroframe_data_dir() {
        let deps = live_backend_deps().unwrap();
        assert_eq!(
            deps.data_dir.file_name(),
            Some(std::ffi::OsStr::new("Zeroframe"))
        );
    }

    #[test]
    fn windows_platform_create_and_live_backend_construct_read_only() {
        let ctx = WindowsPlatform::create();
        assert!(ctx.facts.contains(Facts::DESKTOP) || ctx.facts.contains(Facts::LAPTOP));
        let _backend = new_live_backend().unwrap();
    }
}
