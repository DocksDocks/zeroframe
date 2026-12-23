//! Complete deterministic in-memory platform fakes implementing all 27 `PlatformContext` traits,
//! `ScanSources`, `ChecklistSources`, `BootInfo`, `ConsoleUser`, `ProcessEvents`, and `SystemReader`.
//!
//! Port of `tests/Zeroframe.Core.Tests/Fakes/FakePlatform.cs`, `FakeDrivers.cs`,
//! `FakeDeviceControl.cs`, `FakeScanSources.cs`, `FakeChecklistSources.cs`, and `FakeSessionPlatform.cs`.
//! All collections use `BTreeMap`/`BTreeSet` (or deterministic sorted dumps) so `FakePlatform::dump()`
//! is 100% deterministic byte-for-byte.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::catalog::TweakCatalog;
use crate::catalog::driver_updates::{AllowedDriver, CatalogPackage, DriverUpdates};
use crate::catalog::facts::Facts;
use crate::catalog::guardrails::Guardrails;
use crate::catalog::nvidia_settings::NvidiaSettings;
use crate::catalog::power_settings::{PowerSchemes, PowerSettings};
use crate::engine::new_users;
use crate::engine::registry_backup::FILE_NAME as REGISTRY_BACKUP_FILE_NAME;
use crate::model::{
    DateOnly, DriverUndo, Duration, FeatureState, Guid, MsiKeys, Operation, RegHive, RegValue,
    ServiceStart, ShellRestart, Tweak, UtcTime, hex_decode, hex_encode_upper,
};
use crate::platform::{
    ActiveDisplay, AdapterBindings, Appx, AppxPackage, BootElement, BootFirmware, BootInfo,
    ChecklistDisplay, ChecklistSources, ConsoleUser, CpuPowerInfo, DefenderExclusions,
    DeviceControl, DeviceDrivers, DeviceFilter, DeviceNodeState, DevicePower, DevicePowerEntry,
    DisplayInfo, DisplayRefreshRates, Displays, DownloadedFile, DriverCatalog, DriverDevice,
    DriverExportPaths, DriverInfo, DriverInstallResult, DriverOffer, DriverOwner, ExpandedPackage,
    ExportedDriver, FileSigner, FirewallRule, FirewallRules, FirmwareInfo, GpuInfo, GpuMemory,
    IniFiles, InstalledProgram, LinkCounters, LinkDuplex, LoggedEvent, Management, MemoryAgent,
    MemoryModule, MsiSetting, NetAdapterProperty, NetAdapters, NetworkBinding, NetworkComponent,
    NetworkLink, NvidiaAppSafety, NvidiaAppSafetyBinding, NvidiaAppSetting, NvidiaBinding,
    NvidiaDisplayInfo, NvidiaDriverInfo, NvidiaLookup, NvidiaProfile, NvidiaProfileRead,
    NvidiaProfiles, NvidiaProgram, NvidiaSettingSource, NvidiaSettingValue, NvidiaSnapshot,
    NvidiaSnapshotProfile, NvidiaStoredSetting, NvidiaTypedValue, OneDriveSetup, OptionalFeatures,
    OsBuild, OsInfo, OtherAccount, PackageFile, PackageManifest, PciDevice, PciDevices,
    PciInterruptSupport, PlatformContext, PlatformError, PlatformResult, Pointer, PointerState,
    Power, ProcessEvent, ProcessEvents, Processes, ProcessorInfo, ProvisionedAppx, QosPolicies,
    QosPolicy, Registry, RegistryBackups, RegistryHold, RestorePoints, RunningProcess, ScanSources,
    ScheduledTasks, ServiceInfo, ServiceState, Services, SessionPlatform, Shell, StorePackage,
    SystemReader, TpmInfo, WindowsUpdate, WindowsUpdateInfo,
};

const APPX_DEPROVISIONED_ROOT: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";
const DIRECTX_KEY_PATH: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const DIRECTX_VALUE_NAME: &str = "DirectXUserGlobalSettings";
const VALORANT_UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Riot Game valorant.live";
const ONEDRIVE_UNINSTALL_ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const ONEDRIVE_UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\OneDriveSetup.exe";
const ONEDRIVE_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const ONEDRIVE_DISPLAY_NAME: &str = "Microsoft OneDrive";
const ONEDRIVE_EXE: &str = r"C:\Users\u\AppData\Local\Microsoft\OneDrive\OneDrive.exe";
const BACKUP_ROOT: &str = r"C:\ProgramData\Zeroframe\backups";
const BACKUP_PARTIAL_SUFFIX: &str = ".partial";
const HYPERVISOR_LAUNCH_TYPE: u32 = 0x2500_00F0;

// ---------------------------------------------------------------------------
// FakePlatform aggregate
// ---------------------------------------------------------------------------

/// An in-memory Windows platform. Each adapter keeps deterministic state that tests seed, inspect, and dump.
#[derive(Clone)]
pub struct FakePlatform {
    pub is_elevated: bool,
    pub other_account: Option<OtherAccount>,
    pub facts: BTreeSet<String>,
    pub registry: Arc<FakeRegistry>,
    pub services: Arc<FakeServices>,
    pub tasks: Arc<FakeTasks>,
    pub appx: Arc<FakeAppx>,
    pub features: Arc<FakeFeatures>,
    pub power: Arc<FakePower>,
    pub net_adapters: Arc<FakeNetAdapters>,
    pub device_power: Arc<FakeDevicePower>,
    pub restore_points: Arc<FakeRestorePoints>,
    pub pointer: Arc<FakePointer>,
    pub qos: Arc<FakeQos>,
    pub memory_agent: Arc<FakeMemoryAgent>,
    pub ini: Arc<FakeIniFiles>,
    pub processes: Arc<FakeProcesses>,
    pub nvidia: Arc<FakeNvidia>,
    pub pci_devices: Arc<FakePciDevices>,
    pub displays: Arc<FakeDisplays>,
    pub firewall: Arc<FakeFirewall>,
    pub defender: Arc<FakeDefender>,
    pub one_drive: Arc<FakeOneDriveSetup>,
    pub shell: Arc<FakeShell>,
    pub drivers: Arc<FakeDeviceDrivers>,
    pub windows_update: Arc<FakeWindowsUpdate>,
    pub driver_catalog: Arc<FakeDriverCatalog>,
    pub management: Arc<FakeManagement>,
    pub device_control: Arc<FakeDeviceControl>,
    pub backups: Arc<FakeRegistryBackups>,
}

impl Default for FakePlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePlatform {
    pub fn new() -> Self {
        let registry = Arc::new(FakeRegistry::new());
        let one_drive = Arc::new(FakeOneDriveSetup::new(Arc::clone(&registry)));
        let drivers = Arc::new(FakeDeviceDrivers::new());
        let windows_update = Arc::new(FakeWindowsUpdate::new(Arc::clone(&drivers)));
        let driver_catalog = Arc::new(FakeDriverCatalog::new(Arc::clone(&drivers)));
        let facts: BTreeSet<String> = [
            Facts::GPU_NVIDIA,
            Facts::CPU_AMD,
            Facts::NIC_REALTEK,
            Facts::DESKTOP,
            Facts::EDITION_PRO,
            "app.valorant",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        Self {
            is_elevated: true,
            other_account: None,
            facts,
            registry,
            services: Arc::new(FakeServices::new()),
            tasks: Arc::new(FakeTasks::new()),
            appx: Arc::new(FakeAppx::new()),
            features: Arc::new(FakeFeatures::new()),
            power: Arc::new(FakePower::new()),
            net_adapters: Arc::new(FakeNetAdapters::new()),
            device_power: Arc::new(FakeDevicePower::new()),
            restore_points: Arc::new(FakeRestorePoints::new()),
            pointer: Arc::new(FakePointer::new()),
            qos: Arc::new(FakeQos::new()),
            memory_agent: Arc::new(FakeMemoryAgent::new()),
            ini: Arc::new(FakeIniFiles::new()),
            processes: Arc::new(FakeProcesses::new()),
            nvidia: Arc::new(FakeNvidia::new()),
            pci_devices: Arc::new(FakePciDevices::new()),
            displays: Arc::new(FakeDisplays::new()),
            firewall: Arc::new(FakeFirewall::new()),
            defender: Arc::new(FakeDefender::new()),
            one_drive,
            shell: Arc::new(FakeShell::new()),
            drivers,
            windows_update,
            driver_catalog,
            management: Arc::new(FakeManagement::new()),
            device_control: Arc::new(FakeDeviceControl::new()),
            backups: Arc::new(FakeRegistryBackups::new()),
        }
    }

    pub fn context(&self) -> PlatformContext {
        PlatformContext {
            is_elevated: self.is_elevated,
            facts: self.facts.clone(),
            other_account: self.other_account.clone(),
            registry: Arc::clone(&self.registry) as Arc<dyn Registry>,
            services: Arc::clone(&self.services) as Arc<dyn Services>,
            tasks: Arc::clone(&self.tasks) as Arc<dyn ScheduledTasks>,
            appx: Arc::clone(&self.appx) as Arc<dyn Appx>,
            features: Arc::clone(&self.features) as Arc<dyn OptionalFeatures>,
            power: Arc::clone(&self.power) as Arc<dyn Power>,
            net_adapters: Arc::clone(&self.net_adapters) as Arc<dyn NetAdapters>,
            device_power: Arc::clone(&self.device_power) as Arc<dyn DevicePower>,
            restore_points: Arc::clone(&self.restore_points) as Arc<dyn RestorePoints>,
            pointer: Arc::clone(&self.pointer) as Arc<dyn Pointer>,
            qos: Arc::clone(&self.qos) as Arc<dyn QosPolicies>,
            memory_agent: Arc::clone(&self.memory_agent) as Arc<dyn MemoryAgent>,
            ini: Arc::clone(&self.ini) as Arc<dyn IniFiles>,
            processes: Arc::clone(&self.processes) as Arc<dyn Processes>,
            nvidia: Arc::clone(&self.nvidia) as Arc<dyn NvidiaProfiles>,
            pci_devices: Arc::clone(&self.pci_devices) as Arc<dyn PciDevices>,
            displays: Arc::clone(&self.displays) as Arc<dyn Displays>,
            firewall: Arc::clone(&self.firewall) as Arc<dyn FirewallRules>,
            defender: Arc::clone(&self.defender) as Arc<dyn DefenderExclusions>,
            one_drive: Arc::clone(&self.one_drive) as Arc<dyn OneDriveSetup>,
            shell: Arc::clone(&self.shell) as Arc<dyn Shell>,
            drivers: Arc::clone(&self.drivers) as Arc<dyn DeviceDrivers>,
            windows_update: Arc::clone(&self.windows_update) as Arc<dyn WindowsUpdate>,
            driver_catalog: Arc::clone(&self.driver_catalog) as Arc<dyn DriverCatalog>,
            management: Arc::clone(&self.management) as Arc<dyn Management>,
            device_control: Arc::clone(&self.device_control) as Arc<dyn DeviceControl>,
            backups: Arc::clone(&self.backups) as Arc<dyn RegistryBackups>,
        }
    }

    /// A clean Windows 11 install as far as `catalog` can tell: every service, task, app, feature,
    /// adapter property, power setting, display, INI file, NVIDIA profile, and rollback driver it
    /// touches exists in the opposite state, and no policy is set.
    pub fn fresh_install(catalog: &TweakCatalog) -> Self {
        Self::fresh_install_with_guardrail(catalog.tweaks(), |op| Guardrails::check(op).is_none())
    }

    /// Seeds a clean Windows 11 install for every operation in `tweaks` (with a guardrail predicate
    /// so blocked operations are skipped).
    pub fn fresh_install_with_guardrail<F>(tweaks: &[Tweak], is_allowed: F) -> Self
    where
        F: Fn(&Operation) -> bool,
    {
        let fake = Self::new();
        for key in [
            "SOFTWARE",
            r"SOFTWARE\Policies\Microsoft",
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            APPX_DEPROVISIONED_ROOT,
            r"SYSTEM\CurrentControlSet\Control",
        ] {
            let _ = fake.registry.create_key(RegHive::Hklm, key);
        }
        let _ = fake.registry.create_key(RegHive::Hkcu, DIRECTX_KEY_PATH);
        let _ = fake.registry.set(
            RegHive::Hkcu,
            DIRECTX_KEY_PATH,
            DIRECTX_VALUE_NAME,
            &RegValue::string("VRROptimizeEnable=0;"),
        );

        let mask = hex_decode("9E1E078012000000").expect("valid hex");
        for hive in [RegHive::Hkcu, RegHive::DefaultUser] {
            let _ = fake.registry.set(
                hive,
                r"Control Panel\Desktop",
                "UserPreferencesMask",
                &RegValue::binary(&mask),
            );
        }

        fake.power.add_scheme(PowerSchemes::BALANCED);
        fake.power.add_scheme(PowerSchemes::HIGH_PERFORMANCE);
        fake.power.set_active_raw(PowerSchemes::BALANCED);

        fake.device_power.set_enabled(r"USB\ROOT_HUB30\1", true);
        fake.device_power
            .set_enabled(r"PCI\VEN_10EC&DEV_8168\1", true);

        fake.pci_devices.add(
            "GPU",
            Some(0x0300),
            PciInterruptSupport::LINE_BASED | PciInterruptSupport::MSI,
            None,
            MsiKeys::HardwareKey,
            Some("driver.inf 1.0"),
            None,
        );
        fake.pci_devices.add(
            "HD Audio",
            Some(0x0403),
            PciInterruptSupport::LINE_BASED | PciInterruptSupport::MSI,
            Some(0),
            MsiKeys::Properties,
            Some("driver.inf 1.0"),
            None,
        );
        fake.pci_devices.add(
            "NVMe",
            Some(0x0108),
            PciInterruptSupport::MSI | PciInterruptSupport::MSI_X,
            None,
            MsiKeys::HardwareKey,
            Some("driver.inf 1.0"),
            None,
        );
        fake.pci_devices.add(
            "NIC",
            Some(0x0200),
            PciInterruptSupport::MSI,
            Some(1),
            MsiKeys::Properties,
            Some("driver.inf 1.0"),
            None,
        );

        for tweak in tweaks {
            let mut all_ops = tweak.operations.clone();
            if let Ok(replayed) = new_users::replay(tweak, fake.registry.as_ref()) {
                all_ops.extend(replayed);
            }
            for op in all_ops {
                if !is_allowed(&op) {
                    continue;
                }
                match op {
                    Operation::Service { name, .. } => {
                        fake.services.set_state(
                            &name,
                            ServiceState {
                                start: Some(ServiceStart::Automatic),
                                running: true,
                            },
                        );
                    }
                    Operation::ScheduledTask { path, enabled } => {
                        fake.tasks.set_task(&path, !enabled);
                    }
                    Operation::AppxRemove { name } => {
                        fake.appx.add_installed(FakeAppx::package(&name));
                    }
                    Operation::OptionalFeature { name, enabled } => {
                        fake.features.set_state(
                            &name,
                            if enabled {
                                FeatureState::Disabled
                            } else {
                                FeatureState::Enabled
                            },
                        );
                    }
                    Operation::PowerSetting {
                        subgroup,
                        setting,
                        ac,
                        dc,
                        ..
                    } => {
                        for scheme in [PowerSchemes::BALANCED, PowerSchemes::HIGH_PERFORMANCE] {
                            let ac_val = ac.or(dc).unwrap_or(0).saturating_add(1);
                            let dc_val = dc.or(ac).unwrap_or(0).saturating_add(1);
                            let _ = fake.power.write(scheme, subgroup, setting, true, ac_val);
                            let _ = fake.power.write(scheme, subgroup, setting, false, dc_val);
                        }
                    }
                    Operation::Hibernation { enabled } => {
                        fake.power.set_hibernation_raw(!enabled);
                    }
                    Operation::FirewallRule { service, .. } => {
                        let rule_name = format!("Windows-{service}");
                        fake.firewall.insert_rule(FirewallRule {
                            name: rule_name,
                            display_name: service.clone(),
                            service,
                            outbound: true,
                            block: false,
                            enabled: true,
                            profile: "Any".to_owned(),
                            description: FirewallRule::ZEROFRAME_DESCRIPTION.to_owned(),
                            other_conditions: false,
                        });
                    }
                    Operation::DefenderExclusion { .. } => {
                        let _ = fake.registry.set(
                            RegHive::Hkcu,
                            VALORANT_UNINSTALL_KEY,
                            "InstallLocation",
                            &RegValue::string("C:/Riot Games/VALORANT/live"),
                        );
                        fake.defender.add_raw_path(r"D:\Builds");
                    }
                    Operation::OneDriveUninstall => {
                        fake.one_drive.install();
                    }
                    Operation::Registry {
                        hive: RegHive::DefaultUser,
                        path,
                        name,
                        delete: true,
                        ..
                    } => {
                        let _ = fake.registry.set(
                            RegHive::DefaultUser,
                            &path,
                            &name,
                            &RegValue::string("from Windows"),
                        );
                    }
                    Operation::NetAdapterProperty { keyword, .. } => {
                        fake.net_adapters.add_property(NetAdapterProperty {
                            adapter: "Ethernet".to_owned(),
                            keyword,
                            value: Some("1".to_owned()),
                            valid_values: vec!["0".to_owned(), "1".to_owned()],
                            default: None,
                            driver_key: None,
                        });
                    }
                    Operation::RegistryFlags {
                        hive,
                        path,
                        name,
                        clear,
                        set,
                        ..
                    } => {
                        if matches!(fake.registry.get(hive, &path, &name), Ok(None)) {
                            let seeded = (clear | 0x2) & !set;
                            let _ = fake.registry.set(
                                hive,
                                &path,
                                &name,
                                &RegValue::string(seeded.to_string()),
                            );
                        }
                    }
                    Operation::Ini {
                        path,
                        section,
                        key,
                        value,
                        ..
                    } => {
                        let _ = fake.ini.set(
                            &path.replace('*', "account1"),
                            &section,
                            &key,
                            Some(&format!("other-{value}")),
                        );
                        fake.ini.add_file(&path.replace('*', "account2"));
                    }
                    Operation::NvidiaSetting {
                        app: Some(app),
                        setting,
                        value,
                        also_done,
                        ..
                    } => {
                        fake.nvidia.ensure_profile_for_app(&app);
                        if let Some(info) = NvidiaSettings::find(&setting)
                            && let Some(target) = info.parse(&value)
                            && target == info.default
                            && let Some(other) = info.values.iter().find(|v| {
                                v.value != target && !also_done.iter().any(|d| d == v.name)
                            })
                        {
                            fake.nvidia.set_global_user(info.id, other.value);
                        }
                    }
                    Operation::DisplayRefresh { .. } => {
                        if fake.displays.screen_count() == 0 {
                            fake.displays.add(
                                "LG ULTRAGEAR",
                                1920,
                                1080,
                                60,
                                &[60, 120, 144, 239, 240],
                                false,
                            );
                            fake.displays.add(
                                "DELL AW2518HF",
                                1920,
                                1080,
                                240,
                                &[60, 144, 240],
                                false,
                            );
                            fake.displays
                                .add("ParsecVDA", 1920, 1080, 60, &[30, 60, 240], true);
                        }
                    }
                    Operation::DriverUpdate { driver, .. } => {
                        if let Some(allowed) = DriverUpdates::find(&driver)
                            && allowed.undo == DriverUndo::RollBack
                        {
                            let inf = &allowed.inf_names[0];
                            let old = fake.drivers.add_package(
                                None,
                                &format!("{inf}_amd64_old"),
                                inf,
                                &allowed.hardware_id,
                                &allowed.class_name,
                                allowed.class_guid,
                                &allowed.providers[0],
                                "1.0.0.0",
                                DateOnly::new(2022, 1, 19).unwrap(),
                            );
                            let _ = fake.drivers.add_device(
                                &format!(r"{}&SUBSYS_00000000&REV_00\1", allowed.hardware_id),
                                &old.store.published_name,
                                None,
                            );
                            fake.windows_update.add_offer(
                                &format!("{inf}_amd64_new"),
                                inf,
                                &allowed.hardware_id,
                                &allowed.class_name,
                                allowed.class_guid,
                                &allowed.providers[0],
                                &allowed.min_version,
                                DateOnly::new(2025, 7, 14).unwrap(),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        fake
    }

    /// Deterministic sorted dump of every machine setting across all adapters (excluding Zeroframe's
    /// own backup files), for exact before/after comparisons.
    pub fn dump(&self) -> String {
        let mut lines = Vec::new();
        lines.extend(self.registry.dump());
        lines.extend(self.services.dump());
        lines.extend(self.tasks.dump());
        lines.extend(self.appx.dump());
        lines.extend(self.features.dump());
        lines.extend(self.power.dump());
        lines.extend(self.net_adapters.dump());
        lines.extend(self.device_power.dump());
        lines.extend(self.pointer.dump());
        lines.extend(self.qos.dump());
        lines.extend(self.memory_agent.dump());
        lines.extend(self.ini.dump());
        lines.extend(self.nvidia.dump());
        lines.extend(self.pci_devices.dump());
        lines.extend(self.displays.dump());
        lines.extend(self.firewall.dump());
        lines.extend(self.defender.dump());
        lines.extend(self.drivers.dump());
        lines.extend(self.driver_catalog.dump());
        lines.extend(self.device_control.dump());
        lines.sort();
        lines.join("\n")
    }
}

// ---------------------------------------------------------------------------
// 1. FakeRegistry
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeRegistryState {
    keys: BTreeMap<String, String>,
    values: BTreeMap<String, (String, RegValue)>,
    unreadable: BTreeSet<String>,
    undeletable: BTreeSet<String>,
    fail_default_user_writes: Option<String>,
    default_user_locked: bool,
    default_user_privilege_removed: bool,
}

#[derive(Default)]
pub struct FakeRegistry {
    state: Mutex<FakeRegistryState>,
    default_user_holds: Arc<AtomicUsize>,
}

impl FakeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn default_user_holds(&self) -> usize {
        self.default_user_holds.load(Ordering::SeqCst)
    }

    pub fn set_default_user_locked(&self, locked: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .default_user_locked = locked;
    }

    pub fn set_default_user_privilege_removed(&self, removed: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .default_user_privilege_removed = removed;
    }

    pub fn set_fail_default_user_writes(&self, msg: Option<String>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fail_default_user_writes = msg;
    }

    pub fn add_unreadable(&self, path: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unreadable
            .insert(path.to_ascii_lowercase());
    }

    pub fn add_undeletable(&self, path: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .undeletable
            .insert(path.to_ascii_lowercase());
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(st.keys.len() + st.values.len());
        for display in st.keys.values() {
            out.push(format!("key {display}"));
        }
        for (display, val) in st.values.values() {
            out.push(format!(
                "value {display} = {:?} {}",
                val.kind,
                val.display()
            ));
        }
        out
    }

    fn key_for(st: &FakeRegistryState, hive: RegHive, path: &str) -> PlatformResult<String> {
        if hive == RegHive::DefaultUser {
            if st.default_user_locked {
                return Err(PlatformError::permission_denied(
                    "Loading the Default user's profile needs admin.",
                ));
            }
            if st.default_user_privilege_removed {
                return Err(PlatformError::permission_denied("SeBackupPrivilege"));
            }
        }
        Ok(format!(r"{hive}\{path}"))
    }

    fn readable(st: &FakeRegistryState, hive: RegHive, path: &str) -> PlatformResult<String> {
        if st.unreadable.contains(&path.to_ascii_lowercase()) {
            return Err(PlatformError::permission_denied(
                "Requested registry access is not allowed.",
            ));
        }
        Self::key_for(st, hive, path)
    }

    fn create_key_locked(
        st: &mut FakeRegistryState,
        hive: RegHive,
        path: &str,
    ) -> PlatformResult<()> {
        let mut current = path;
        while !current.is_empty() {
            let full = Self::key_for(st, hive, current)?;
            let lower = full.to_ascii_lowercase();
            st.keys.entry(lower).or_insert(full);
            current = match current.rfind('\\') {
                Some(idx) => &current[..idx],
                None => "",
            };
        }
        Ok(())
    }
}

impl Registry for FakeRegistry {
    fn key_exists(&self, hive: RegHive, path: &str) -> PlatformResult<bool> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::readable(&st, hive, path)?.to_ascii_lowercase();
        Ok(st.keys.contains_key(&key))
    }

    fn sub_key_names(&self, hive: RegHive, path: &str) -> PlatformResult<Vec<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let prefix_display = format!(r"{}\", Self::readable(&st, hive, path)?);
        let prefix_lower = prefix_display.to_ascii_lowercase();
        let mut names = Vec::new();
        for (lower, display) in &st.keys {
            if let Some(rest) = lower.strip_prefix(&prefix_lower)
                && !rest.contains('\\')
            {
                names.push(display[prefix_display.len()..].to_owned());
            }
        }
        Ok(names)
    }

    fn get(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<Option<RegValue>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let vkey = format!("{}|{name}", Self::readable(&st, hive, path)?).to_ascii_lowercase();
        Ok(st.values.get(&vkey).map(|(_, v)| v.clone()))
    }

    fn set(&self, hive: RegHive, path: &str, name: &str, value: &RegValue) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if hive == RegHive::DefaultUser
            && let Some(ref failure) = st.fail_default_user_writes
        {
            return Err(PlatformError::Io(failure.clone()));
        }
        Self::create_key_locked(&mut st, hive, path)?;
        let display = format!("{}|{name}", Self::key_for(&st, hive, path)?);
        let lower = display.to_ascii_lowercase();
        st.values.insert(lower, (display, value.clone()));
        Ok(())
    }

    fn delete(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let vkey = format!("{}|{name}", Self::key_for(&st, hive, path)?).to_ascii_lowercase();
        st.values.remove(&vkey);
        Ok(())
    }

    fn create_key(&self, hive: RegHive, path: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::create_key_locked(&mut st, hive, path)
    }

    fn delete_key_if_empty(&self, hive: RegHive, path: &str) -> PlatformResult<bool> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let key_lower = Self::key_for(&st, hive, path)?.to_ascii_lowercase();
        if !st.keys.contains_key(&key_lower) {
            return Ok(true);
        }
        if st.undeletable.contains(&path.to_ascii_lowercase()) {
            return Err(PlatformError::permission_denied(format!(
                "Access to the registry key {path} is denied."
            )));
        }
        let child_prefix = format!(r"{key_lower}\");
        let val_prefix = format!("{key_lower}|");
        if st.keys.keys().any(|k| k.starts_with(&child_prefix))
            || st.values.keys().any(|v| v.starts_with(&val_prefix))
        {
            return Ok(false);
        }
        st.keys.remove(&key_lower);
        Ok(true)
    }

    fn hold(&self, hive: RegHive) -> PlatformResult<RegistryHold> {
        if hive != RegHive::DefaultUser {
            return Ok(RegistryHold::noop());
        }
        self.default_user_holds.fetch_add(1, Ordering::SeqCst);
        let counter = Arc::clone(&self.default_user_holds);
        Ok(RegistryHold::new(move || {
            counter.fetch_sub(1, Ordering::SeqCst);
        }))
    }
}

// ---------------------------------------------------------------------------
// 2. FakeServices
// ---------------------------------------------------------------------------

type ServiceStartedHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct FakeServicesState {
    state: BTreeMap<String, (String, ServiceState)>,
    dependents: BTreeMap<String, Vec<String>>,
    set_start_calls: usize,
    started: Option<ServiceStartedHook>,
}

#[derive(Default)]
pub struct FakeServices {
    state: Mutex<FakeServicesState>,
}

impl FakeServices {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_state(&self, name: &str, service_state: ServiceState) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.state
            .insert(name.to_ascii_lowercase(), (name.to_owned(), service_state));
    }

    pub fn set_dependents(&self, name: &str, deps: Vec<String>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dependents.insert(name.to_ascii_lowercase(), deps);
    }

    pub fn set_started_hook(&self, hook: Option<ServiceStartedHook>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).started = hook;
    }

    pub fn set_start_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_start_calls
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.state
            .values()
            .map(|(name, s)| format!("service {name} {:?} running={}", s.start, s.running))
            .collect()
    }
}

impl Services for FakeServices {
    fn get(&self, name: &str) -> PlatformResult<Option<ServiceState>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .state
            .get(&name.to_ascii_lowercase())
            .map(|(_, s)| s.clone()))
    }

    fn set_start(&self, name: &str, start: ServiceStart) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.set_start_calls += 1;
        let entry = st
            .state
            .get_mut(&name.to_ascii_lowercase())
            .ok_or_else(|| PlatformError::other(format!("Service {name} is not installed.")))?;
        entry.1.start = Some(start);
        Ok(())
    }

    fn stop(&self, name: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let key = name.to_ascii_lowercase();
        let deps: Vec<String> = st
            .dependents
            .get(&key)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| {
                st.state
                    .get(&d.to_ascii_lowercase())
                    .is_some_and(|(_, s)| s.running)
            })
            .collect();
        for dep in deps {
            if let Some((_, dep_state)) = st.state.get_mut(&dep.to_ascii_lowercase()) {
                dep_state.running = false;
            }
        }
        let entry = st
            .state
            .get_mut(&key)
            .ok_or_else(|| PlatformError::other(format!("Service {name} is not installed.")))?;
        entry.1.running = false;
        Ok(())
    }

    fn start(&self, name: &str) -> PlatformResult<()> {
        let hook = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = st
                .state
                .get_mut(&name.to_ascii_lowercase())
                .ok_or_else(|| PlatformError::other(format!("Service {name} is not installed.")))?;
            if entry.1.start == Some(ServiceStart::Disabled) {
                return Err(PlatformError::other(format!("{name} is disabled.")));
            }
            entry.1.running = true;
            st.started.clone()
        };
        if let Some(cb) = hook {
            cb(name);
        }
        Ok(())
    }

    fn running_dependents(&self, name: &str) -> PlatformResult<Vec<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let out = st
            .dependents
            .get(&name.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| {
                st.state
                    .get(&d.to_ascii_lowercase())
                    .is_some_and(|(_, s)| s.running)
            })
            .collect();
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// 3. FakeTasks
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeTasksState {
    enabled: BTreeMap<String, (String, bool)>,
    fail_to_disable: Option<String>,
}

#[derive(Default)]
pub struct FakeTasks {
    state: Mutex<FakeTasksState>,
}

impl FakeTasks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_task(&self, path: &str, enabled: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enabled
            .insert(path.to_ascii_lowercase(), (path.to_owned(), enabled));
    }

    pub fn set_fail_to_disable(&self, path: Option<String>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fail_to_disable = path;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enabled
            .values()
            .map(|(path, en)| format!("task {path} enabled={en}"))
            .collect()
    }
}

impl ScheduledTasks for FakeTasks {
    fn get_enabled(&self, path: &str) -> PlatformResult<Option<bool>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.enabled.get(&path.to_ascii_lowercase()).map(|(_, e)| *e))
    }

    fn set_enabled(&self, path: &str, enabled: bool) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !enabled
            && st
                .fail_to_disable
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case(path))
        {
            return Err(PlatformError::other(format!(
                "Task Scheduler refused to disable {path}."
            )));
        }
        let key = path.to_ascii_lowercase();
        let entry = st
            .enabled
            .get_mut(&key)
            .ok_or_else(|| PlatformError::other(format!("Task {path} not found.")))?;
        entry.1 = enabled;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 4. FakeAppx
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeAppxState {
    installed: Vec<AppxPackage>,
    provisioned: Vec<ProvisionedAppx>,
    removed: Vec<AppxPackage>,
    files_deleted: bool,
    provisioned_unavailable: bool,
}

#[derive(Default)]
pub struct FakeAppx {
    state: Mutex<FakeAppxState>,
}

impl FakeAppx {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn package(name: &str) -> AppxPackage {
        Self::package_with(name, false, None, false, false)
    }

    pub fn package_with(
        name: &str,
        non_removable: bool,
        display_name: Option<String>,
        framework: bool,
        system_signed: bool,
    ) -> AppxPackage {
        AppxPackage {
            name: name.to_owned(),
            full_name: format!("{name}_1.0.0.0_x64__8wekyb3d8bbwe"),
            family_name: format!("{name}_8wekyb3d8bbwe"),
            install_location: Some(format!(
                r"C:\Program Files\WindowsApps\{name}_1.0.0.0_x64__8wekyb3d8bbwe"
            )),
            non_removable,
            display_name,
            framework,
            system_signed,
        }
    }

    pub fn provisioning(name: &str) -> ProvisionedAppx {
        ProvisionedAppx {
            display_name: name.to_owned(),
            package_name: format!("{name}_1.0.0.0_neutral_~_8wekyb3d8bbwe"),
        }
    }

    pub fn add_installed(&self, pkg: AppxPackage) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .installed
            .push(pkg);
    }

    pub fn add_provisioned(&self, pkg: ProvisionedAppx) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .provisioned
            .push(pkg);
    }

    pub fn set_files_deleted(&self, deleted: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .files_deleted = deleted;
    }

    pub fn set_provisioned_unavailable(&self, unavailable: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .provisioned_unavailable = unavailable;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(st.installed.len() + st.provisioned.len());
        for p in &st.installed {
            out.push(format!("appx {}", p.full_name));
        }
        for p in &st.provisioned {
            out.push(format!("provisioned {}", p.package_name));
        }
        out
    }
}

impl Appx for FakeAppx {
    fn get_installed(&self, name: &str) -> PlatformResult<Vec<AppxPackage>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .installed
            .iter()
            .filter(|p| p.name.eq_ignore_ascii_case(name))
            .cloned()
            .collect())
    }

    fn get_provisioned(&self, name: &str) -> PlatformResult<Option<Vec<ProvisionedAppx>>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.provisioned_unavailable {
            return Ok(None);
        }
        Ok(Some(
            st.provisioned
                .iter()
                .filter(|p| p.display_name.eq_ignore_ascii_case(name))
                .cloned()
                .collect(),
        ))
    }

    fn list_installed(&self) -> PlatformResult<Vec<AppxPackage>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.installed.clone())
    }

    fn list_provisioned(&self) -> PlatformResult<Option<Vec<ProvisionedAppx>>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.provisioned_unavailable {
            return Ok(None);
        }
        Ok(Some(st.provisioned.clone()))
    }

    fn remove(&self, package: &AppxPackage) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = st
            .installed
            .iter()
            .position(|p| p == package)
            .ok_or_else(|| {
                PlatformError::other(format!("{} is not installed.", package.full_name))
            })?;
        let removed = st.installed.remove(idx);
        st.removed.push(removed);
        Ok(())
    }

    fn remove_provisioned(&self, package: &ProvisionedAppx) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.provisioned.iter().position(|p| p == package) {
            st.provisioned.remove(idx);
        }
        Ok(())
    }

    fn register(&self, install_location: &str) -> PlatformResult<bool> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.files_deleted {
            return Ok(false);
        }
        let Some(idx) = st
            .removed
            .iter()
            .rposition(|p| p.install_location.as_deref() == Some(install_location))
        else {
            return Ok(false);
        };
        let pkg = st.removed.remove(idx);
        st.installed.push(pkg);
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// 5. FakeOneDriveSetup
// ---------------------------------------------------------------------------

struct FakeOneDriveState {
    present: bool,
    uninstalls: usize,
}

pub struct FakeOneDriveSetup {
    registry: Arc<FakeRegistry>,
    state: Mutex<FakeOneDriveState>,
}

impl FakeOneDriveSetup {
    pub const UNINSTALL_KEY: &'static str = ONEDRIVE_UNINSTALL_KEY;

    pub fn new(registry: Arc<FakeRegistry>) -> Self {
        Self {
            registry,
            state: Mutex::new(FakeOneDriveState {
                present: true,
                uninstalls: 0,
            }),
        }
    }

    pub fn set_present(&self, present: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).present = present;
    }

    pub fn uninstalls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .uninstalls
    }

    pub fn install(&self) {
        let _ = self.registry.set(
            RegHive::Hkcu,
            ONEDRIVE_UNINSTALL_KEY,
            "DisplayName",
            &RegValue::string(ONEDRIVE_DISPLAY_NAME),
        );
        let _ = self.registry.set(
            RegHive::Hkcu,
            ONEDRIVE_UNINSTALL_KEY,
            "UninstallString",
            &RegValue::string(
                r"C:\Users\u\AppData\Local\Microsoft\OneDrive\25.1\OneDriveSetup.exe /uninstall",
            ),
        );
        let _ = self.registry.set(
            RegHive::Hkcu,
            ONEDRIVE_RUN_KEY,
            "OneDrive",
            &RegValue::string(format!("\"{ONEDRIVE_EXE}\" /background")),
        );
    }
}

impl OneDriveSetup for FakeOneDriveSetup {
    fn find(&self) -> PlatformResult<Option<String>> {
        let present = self.state.lock().unwrap_or_else(|e| e.into_inner()).present;
        Ok(present.then(|| r"C:\Windows\System32\OneDriveSetup.exe".to_owned()))
    }

    fn uninstall(&self) -> PlatformResult<()> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .uninstalls += 1;
        for name in ["DisplayName", "UninstallString"] {
            self.registry
                .delete(RegHive::Hkcu, ONEDRIVE_UNINSTALL_KEY, name)?;
        }
        let _ = self
            .registry
            .delete_key_if_empty(RegHive::Hkcu, ONEDRIVE_UNINSTALL_KEY)?;
        self.registry
            .delete(RegHive::Hkcu, ONEDRIVE_RUN_KEY, "OneDrive")?;
        let _ = self
            .registry
            .delete_key_if_empty(RegHive::Hkcu, ONEDRIVE_UNINSTALL_ROOT);
        Ok(())
    }

    fn install_at_next_sign_in(&self) -> PlatformResult<()> {
        let present = self.state.lock().unwrap_or_else(|e| e.into_inner()).present;
        if !present {
            return Err(PlatformError::not_found(
                "Windows has no OneDriveSetup.exe.",
            ));
        }
        self.install();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 6. FakeFeatures
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeFeatures {
    state: Mutex<BTreeMap<String, (String, FeatureState)>>,
}

impl FakeFeatures {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_state(&self, name: &str, feature_state: FeatureState) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_ascii_lowercase(), (name.to_owned(), feature_state));
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.values()
            .map(|(name, s)| format!("feature {name} {s:?}"))
            .collect()
    }
}

impl OptionalFeatures for FakeFeatures {
    fn get(&self, name: &str) -> PlatformResult<FeatureState> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .get(&name.to_ascii_lowercase())
            .map(|(_, s)| *s)
            .unwrap_or(FeatureState::Absent))
    }

    fn set(&self, name: &str, enabled: bool) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = st
            .get_mut(&name.to_ascii_lowercase())
            .ok_or_else(|| PlatformError::other(format!("Feature {name} is not present.")))?;
        entry.1 = if enabled {
            FeatureState::Enabled
        } else {
            FeatureState::Disabled
        };
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 7. FakePower
// ---------------------------------------------------------------------------

struct FakePowerState {
    schemes: BTreeMap<Guid, BTreeMap<(Guid, Guid, bool), u32>>,
    names: BTreeMap<Guid, String>,
    descriptions: BTreeMap<Guid, String>,
    active: Guid,
    missing: BTreeSet<(Guid, Guid)>,
    hibernation: bool,
    hibernation_calls: usize,
}

impl Default for FakePowerState {
    fn default() -> Self {
        Self {
            schemes: BTreeMap::new(),
            names: BTreeMap::new(),
            descriptions: BTreeMap::new(),
            active: Guid::ZERO,
            missing: BTreeSet::new(),
            hibernation: true,
            hibernation_calls: 0,
        }
    }
}

#[derive(Default)]
pub struct FakePower {
    state: Mutex<FakePowerState>,
}

impl FakePower {
    /// Processor values every inbox Windows 11 plan carries.
    pub const INBOX_PROCESSOR: [(Guid, u32); 8] = [
        (PowerSettings::BOOST_MODE, 2),
        (PowerSettings::MAX_STATE, 100),
        (PowerSettings::MAX_FREQUENCY, 0),
        (PowerSettings::IDLE_DISABLE, 0),
        (PowerSettings::MAX_STATES[1], 100),
        (PowerSettings::MAX_STATES[2], 100),
        (PowerSettings::MAX_FREQUENCIES[1], 0),
        (PowerSettings::MAX_FREQUENCIES[2], 0),
    ];

    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_scheme(&self, scheme: Guid) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut values = BTreeMap::new();
        for (setting, val) in Self::INBOX_PROCESSOR {
            values.insert((PowerSettings::PROCESSOR_SUBGROUP, setting, true), val);
            values.insert((PowerSettings::PROCESSOR_SUBGROUP, setting, false), val);
        }
        st.schemes.insert(scheme, values);
    }

    pub fn set_active_raw(&self, scheme: Guid) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active = scheme;
    }

    pub fn set_hibernation_raw(&self, enabled: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hibernation = enabled;
    }

    pub fn add_missing(&self, subgroup: Guid, setting: Guid) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .missing
            .insert((subgroup, setting));
    }

    pub fn hibernation_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hibernation_calls
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (scheme, values) in &st.schemes {
            for ((subgroup, setting, ac), val) in values {
                out.push(format!(
                    "power {scheme} {subgroup} {setting} ac={ac} = {val}"
                ));
            }
            let name = st.names.get(scheme).map(String::as_str).unwrap_or("");
            let desc = st
                .descriptions
                .get(scheme)
                .map(String::as_str)
                .unwrap_or("");
            out.push(format!("power scheme {scheme} {name}: {desc}"));
        }
        out.push(format!("power active {}", st.active));
        out.push(format!("power hibernation={}", st.hibernation));
        out
    }
}

impl Power for FakePower {
    fn scheme_exists(&self, scheme: Guid) -> PlatformResult<bool> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .schemes
            .contains_key(&scheme))
    }

    fn duplicate_scheme(
        &self,
        source: Guid,
        destination: Guid,
        name: &str,
        description: Option<&str>,
    ) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(values) = st.schemes.get(&source).cloned() else {
            return Err(PlatformError::other("Can't duplicate the power scheme."));
        };
        if st.schemes.contains_key(&destination) {
            return Err(PlatformError::other("Can't duplicate the power scheme."));
        }
        let desc = match description {
            Some(d) => d.to_owned(),
            None => st.descriptions.get(&source).cloned().unwrap_or_default(),
        };
        st.schemes.insert(destination, values);
        st.names.insert(destination, name.to_owned());
        st.descriptions.insert(destination, desc);
        Ok(())
    }

    fn read_description(&self, scheme: Guid) -> PlatformResult<Option<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.schemes.contains_key(&scheme) {
            return Ok(None);
        }
        Ok(Some(
            st.descriptions.get(&scheme).cloned().unwrap_or_default(),
        ))
    }

    fn delete_scheme(&self, scheme: Guid) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if scheme == st.active {
            return Err(PlatformError::other(
                "Windows refuses to delete the active scheme.",
            ));
        }
        st.schemes.remove(&scheme);
        st.names.remove(&scheme);
        st.descriptions.remove(&scheme);
        Ok(())
    }

    fn get_active(&self) -> PlatformResult<Guid> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).active)
    }

    fn set_active(&self, scheme: Guid) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.schemes.contains_key(&scheme) {
            return Err(PlatformError::other(format!("No scheme {scheme}.")));
        }
        st.active = scheme;
        Ok(())
    }

    fn read(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
    ) -> PlatformResult<Option<u32>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(values) = st.schemes.get(&scheme) else {
            return Ok(None);
        };
        if st.missing.contains(&(subgroup, setting)) {
            return Err(PlatformError::power_setting_missing(subgroup, setting));
        }
        Ok(Some(
            values.get(&(subgroup, setting, ac)).copied().unwrap_or(0),
        ))
    }

    fn write(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
        value: u32,
    ) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let values = st
            .schemes
            .get_mut(&scheme)
            .ok_or_else(|| PlatformError::other(format!("No scheme {scheme}.")))?;
        values.insert((subgroup, setting, ac), value);
        Ok(())
    }

    fn hibernation_enabled(&self) -> PlatformResult<bool> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hibernation)
    }

    fn set_hibernation(&self, enabled: bool) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.hibernation_calls += 1;
        st.hibernation = enabled;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 8. FakeNetAdapters
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeNetAdaptersState {
    properties: Vec<NetAdapterProperty>,
    refreshes: usize,
}

#[derive(Default)]
pub struct FakeNetAdapters {
    state: Mutex<FakeNetAdaptersState>,
}

impl FakeNetAdapters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_property(&self, prop: NetAdapterProperty) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .properties
            .push(prop);
    }

    pub fn refreshes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refreshes
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.properties
            .iter()
            .map(|p| {
                format!(
                    "nic {} {} = {}",
                    p.adapter,
                    p.keyword,
                    p.value.as_deref().unwrap_or("")
                )
            })
            .collect()
    }
}

impl NetAdapters for FakeNetAdapters {
    fn get(&self, keyword: &str) -> PlatformResult<Vec<NetAdapterProperty>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .properties
            .iter()
            .filter(|p| p.keyword.eq_ignore_ascii_case(keyword))
            .cloned()
            .collect())
    }

    fn set(&self, adapter: &str, keyword: &str, value: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let prop = st
            .properties
            .iter_mut()
            .find(|p| p.adapter == adapter && p.keyword.eq_ignore_ascii_case(keyword))
            .ok_or_else(|| PlatformError::other(format!("{adapter} has no property {keyword}.")))?;
        prop.value = Some(value.to_owned());
        Ok(())
    }

    fn refresh(&self) -> PlatformResult<()> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refreshes += 1;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 9. FakeDevicePower
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeDevicePower {
    enabled: Mutex<BTreeMap<String, (String, bool)>>,
}

impl FakeDevicePower {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_enabled(&self, instance_name: &str, enabled: bool) {
        self.enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                instance_name.to_ascii_lowercase(),
                (instance_name.to_owned(), enabled),
            );
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.enabled.lock().unwrap_or_else(|e| e.into_inner());
        st.values()
            .map(|(name, en)| format!("device {name} power-off={en}"))
            .collect()
    }
}

impl DevicePower for FakeDevicePower {
    fn list(&self) -> PlatformResult<Vec<DevicePowerEntry>> {
        let st = self.enabled.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .values()
            .map(|(name, en)| DevicePowerEntry {
                instance_name: name.clone(),
                enabled: *en,
            })
            .collect())
    }

    fn set(&self, instance_name: &str, enabled: bool) -> PlatformResult<()> {
        self.set_enabled(instance_name, enabled);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 10. FakeDeviceControl
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct FakeDeviceNode {
    pub instance_id: String,
    pub hardware_ids: Vec<String>,
    pub class_guid: Guid,
    pub problem: Option<u32>,
}

#[derive(Default)]
struct FakeDeviceControlState {
    devices: Vec<FakeDeviceNode>,
    failure: Option<PlatformError>,
    ignore: bool,
    disables: usize,
    enables: usize,
}

#[derive(Default)]
pub struct FakeDeviceControl {
    state: Mutex<FakeDeviceControlState>,
}

impl FakeDeviceControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, instance_id: &str, class_guid: Guid, hardware_ids: &[&str]) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .devices
            .push(FakeDeviceNode {
                instance_id: instance_id.to_owned(),
                hardware_ids: hardware_ids.iter().map(|s| (*s).to_owned()).collect(),
                class_guid,
                problem: None,
            });
    }

    pub fn set_failure(&self, failure: Option<PlatformError>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }

    pub fn set_ignore(&self, ignore: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).ignore = ignore;
    }

    pub fn disables(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .disables
    }

    pub fn enables(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).enables
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.devices
            .iter()
            .map(|d| {
                let prob = d
                    .problem
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "none".to_owned());
                format!("device {} {} problem={prob}", d.instance_id, d.class_guid)
            })
            .collect()
    }

    fn change(
        &self,
        instance_id: &str,
        problem: Option<u32>,
        is_disable: bool,
    ) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_disable {
            st.disables += 1;
        } else {
            st.enables += 1;
        }
        if let Some(ref failure) = st.failure {
            return Err(failure.clone());
        }
        let ignore = st.ignore;
        let device = st
            .devices
            .iter_mut()
            .find(|d| d.instance_id.eq_ignore_ascii_case(instance_id))
            .ok_or_else(|| PlatformError::other(format!("{instance_id} isn't present.")))?;
        if !ignore {
            device.problem = problem;
        }
        Ok(())
    }
}

impl DeviceControl for FakeDeviceControl {
    fn find(&self, hardware_id: &str, class_guid: Guid) -> PlatformResult<Vec<DeviceNodeState>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .devices
            .iter()
            .filter(|d| {
                d.class_guid == class_guid
                    && d.hardware_ids
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case(hardware_id))
            })
            .map(|d| DeviceNodeState {
                instance_id: d.instance_id.clone(),
                problem: d.problem,
            })
            .collect())
    }

    fn disable(&self, instance_id: &str) -> PlatformResult<()> {
        self.change(instance_id, Some(DeviceNodeState::DISABLED_PROBLEM), true)
    }

    fn enable(&self, instance_id: &str) -> PlatformResult<()> {
        self.change(instance_id, None, false)
    }
}

// ---------------------------------------------------------------------------
// 11. FakePciDevices
// ---------------------------------------------------------------------------

type PciHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct FakePciDevicesState {
    devices: Vec<PciDevice>,
    unplugged: Vec<PciDevice>,
    written: BTreeMap<String, UtcTime>,
    installed: BTreeMap<String, UtcTime>,
    locked: BTreeSet<String>,
    no_install_date: BTreeSet<String>,
    other_values: BTreeSet<String>,
    other_sub_keys: BTreeSet<String>,
    setting: Option<PciHook>,
    pruning: Option<PciHook>,
}

#[derive(Default)]
pub struct FakePciDevices {
    state: Mutex<FakePciDevicesState>,
}

impl FakePciDevices {
    /// Deterministic baseline install date for seeded PCI devices.
    pub fn drivers_installed() -> UtcTime {
        UtcTime::from_ymdhms_nanos(2026, 9, 28, 0, 0, 0, 0).expect("valid date")
    }

    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        name: &str,
        class_code: Option<u16>,
        supports: PciInterruptSupport,
        msi_supported: Option<u32>,
        keys: MsiKeys,
        driver: Option<&str>,
        problem: Option<u32>,
    ) -> PciDevice {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let instance_id = format!(r"PCI\VEN_{}\1", name.replace(' ', "_"));
        let on_msi = msi_supported == Some(1);
        let device = PciDevice {
            instance_id: instance_id.clone(),
            name: name.to_owned(),
            class_code,
            supports,
            driver: driver.map(str::to_owned),
            msi_supported,
            keys,
            messages: if on_msi { 1 } else { 0 },
            lines: if on_msi {
                Vec::new()
            } else {
                vec![16 + st.devices.len() as u32]
            },
            problem,
        };
        st.devices.push(device.clone());
        if keys == MsiKeys::Properties {
            st.written
                .insert(instance_id.to_ascii_lowercase(), Self::drivers_installed());
        }
        device
    }

    pub fn install_driver(
        &self,
        instance_id: &str,
        driver: &str,
        at: UtcTime,
        msi_supported: Option<u32>,
    ) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dev) = Self::find_mut(&mut st, instance_id) {
            dev.driver = Some(driver.to_owned());
            if let Some(v) = msi_supported {
                dev.msi_supported = Some(v);
                dev.keys = MsiKeys::Properties;
            }
        }
        let lower = instance_id.to_ascii_lowercase();
        st.installed.insert(lower.clone(), at);
        if msi_supported.is_some() {
            st.written.insert(lower, at);
        }
    }

    pub fn reinstall(&self, instance_id: &str, at: UtcTime) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dev) = Self::find_mut(&mut st, instance_id) {
            dev.msi_supported = None;
            dev.keys = MsiKeys::HardwareKey;
        }
        let lower = instance_id.to_ascii_lowercase();
        st.installed.insert(lower.clone(), at);
        st.written.remove(&lower);
    }

    pub fn rewrite(&self, instance_id: &str, at: UtcTime) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .written
            .insert(instance_id.to_ascii_lowercase(), at);
    }

    pub fn unplug(&self, instance_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st
            .devices
            .iter()
            .position(|d| d.instance_id.eq_ignore_ascii_case(instance_id))
        {
            let dev = st.devices.remove(idx);
            st.unplugged.push(dev);
        }
    }

    pub fn lock_device(&self, instance_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .locked
            .insert(instance_id.to_ascii_lowercase());
    }

    pub fn mark_other_values(&self, instance_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .other_values
            .insert(instance_id.to_ascii_lowercase());
    }

    pub fn mark_other_sub_keys(&self, instance_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .other_sub_keys
            .insert(instance_id.to_ascii_lowercase());
    }

    pub fn set_setting_hook(&self, hook: Option<PciHook>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).setting = hook;
    }

    pub fn set_pruning_hook(&self, hook: Option<PciHook>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).pruning = hook;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let fmt_dev = |d: &PciDevice, suffix: &str| {
            let class = d.class_code.map(|c| format!("{c:04X}")).unwrap_or_default();
            let driver = d.driver.as_deref().unwrap_or("");
            let msi = d
                .msi_supported
                .map(|v| v.to_string())
                .unwrap_or_else(|| "absent".to_owned());
            format!(
                "pci {}{suffix} class={class} driver={driver} msi={msi} keys={:?}",
                d.instance_id, d.keys
            )
        };
        st.devices
            .iter()
            .map(|d| fmt_dev(d, ""))
            .chain(st.unplugged.iter().map(|d| fmt_dev(d, " unplugged")))
            .collect()
    }

    fn find<'a>(st: &'a FakePciDevicesState, instance_id: &str) -> Option<&'a PciDevice> {
        st.devices
            .iter()
            .chain(st.unplugged.iter())
            .find(|d| d.instance_id.eq_ignore_ascii_case(instance_id))
    }

    fn find_mut<'a>(
        st: &'a mut FakePciDevicesState,
        instance_id: &str,
    ) -> Option<&'a mut PciDevice> {
        st.devices
            .iter_mut()
            .chain(st.unplugged.iter_mut())
            .find(|d| d.instance_id.eq_ignore_ascii_case(instance_id))
    }
}

impl PciDevices for FakePciDevices {
    fn list(&self) -> PlatformResult<Vec<PciDevice>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .devices
            .clone())
    }

    fn get_msi_supported(&self, instance_id: &str) -> PlatformResult<Option<MsiSetting>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dev) = Self::find(&st, instance_id) else {
            return Ok(None);
        };
        let Some(value) = dev.msi_supported else {
            return Ok(None);
        };
        let lower = instance_id.to_ascii_lowercase();
        let written = st
            .written
            .get(&lower)
            .copied()
            .unwrap_or_else(Self::drivers_installed);
        let installed = if st.no_install_date.contains(&lower) {
            None
        } else {
            Some(
                st.installed
                    .get(&lower)
                    .copied()
                    .unwrap_or_else(Self::drivers_installed),
            )
        };
        Ok(Some(MsiSetting {
            value,
            written,
            installed,
        }))
    }

    fn get_msi_keys(&self, instance_id: &str) -> PlatformResult<MsiKeys> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Self::find(&st, instance_id)
            .map(|d| d.keys)
            .unwrap_or(MsiKeys::None))
    }

    fn set_msi_supported(&self, instance_id: &str, value: Option<u32>) -> PlatformResult<()> {
        let hook = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .setting
            .clone();
        if let Some(cb) = hook {
            cb(instance_id);
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let lower = instance_id.to_ascii_lowercase();
        if st.locked.contains(&lower) {
            return Err(PlatformError::permission_denied(format!(
                "Windows refused to change {instance_id}'s settings."
            )));
        }
        let keys_after = {
            let dev = Self::find_mut(&mut st, instance_id).ok_or_else(|| {
                PlatformError::other(format!("Device {instance_id} isn't installed."))
            })?;
            dev.msi_supported = value;
            if value.is_some() {
                dev.keys = MsiKeys::Properties;
            }
            dev.keys
        };
        if keys_after == MsiKeys::Properties {
            st.written.insert(lower, UtcTime::now());
        }
        Ok(())
    }

    fn delete_empty_keys(&self, instance_id: &str, keep: MsiKeys) -> PlatformResult<()> {
        let hook = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if Self::find(&st, instance_id).is_none() {
                return Ok(());
            }
            st.pruning.clone()
        };
        if let Some(cb) = hook {
            cb(instance_id);
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let lower = instance_id.to_ascii_lowercase();
        if st.locked.contains(&lower) {
            return Err(PlatformError::permission_denied(format!(
                "Windows refused to change {instance_id}'s settings."
            )));
        }
        let has_other_values = st.other_values.contains(&lower);
        let has_other_subkeys = st.other_sub_keys.contains(&lower);
        if let Some(dev) = Self::find_mut(&mut st, instance_id) {
            if dev.keys == MsiKeys::Properties
                && keep < MsiKeys::Properties
                && dev.msi_supported.is_none()
                && !has_other_values
            {
                dev.keys = MsiKeys::InterruptManagement;
            }
            if dev.keys == MsiKeys::InterruptManagement
                && keep < MsiKeys::InterruptManagement
                && !has_other_subkeys
            {
                dev.keys = MsiKeys::HardwareKey;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 12. FakeDeviceDrivers, FakeWindowsUpdate, FakeDriverCatalog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct FakeDriverPackage {
    pub store: StorePackage,
    pub hardware_id: String,
    pub class_name: String,
    pub class_guid: Guid,
    pub provider: String,
    pub version: String,
    pub date: DateOnly,
}

type DriverHook = Arc<dyn Fn() + Send + Sync>;
type DriverNameHook = Arc<dyn Fn(&str) + Send + Sync>;

struct FakeDeviceDriversState {
    exports_seq: usize,
    devices: BTreeMap<String, DriverDevice>,
    packages: BTreeMap<String, FakeDriverPackage>,
    catalog_files: BTreeMap<String, Option<String>>,
    catalog_file_failures: BTreeMap<String, PlatformError>,
    catalog_signers: BTreeMap<String, Option<FileSigner>>,
    catalog_signer_failures: BTreeMap<String, PlatformError>,
    catalog_file_calls: Vec<StorePackage>,
    exports: BTreeMap<String, (String, FakeDriverPackage)>,
    manifests: BTreeMap<String, PackageManifest>,
    calls: Vec<Vec<String>>,
    delete_needs_restart: bool,
    pick_instead_after_delete: Option<String>,
    started_at: UtcTime,
    store_fails: bool,
    has_better_driver: bool,
    installs_at_restart: bool,
    at_restart: Vec<String>,
    times_out: bool,
    running: Vec<String>,
    delete_fails: Option<String>,
    remove_export_fails: bool,
    after_export: Option<DriverHook>,
    while_installing: Option<DriverHook>,
    before_delete: Option<DriverNameHook>,
}

impl Default for FakeDeviceDriversState {
    fn default() -> Self {
        Self {
            exports_seq: 0,
            devices: BTreeMap::new(),
            packages: BTreeMap::new(),
            catalog_files: BTreeMap::new(),
            catalog_file_failures: BTreeMap::new(),
            catalog_signers: BTreeMap::new(),
            catalog_signer_failures: BTreeMap::new(),
            catalog_file_calls: Vec::new(),
            exports: BTreeMap::new(),
            manifests: BTreeMap::new(),
            calls: Vec::new(),
            delete_needs_restart: false,
            pick_instead_after_delete: None,
            started_at: UtcTime::from_ymdhms_nanos(2026, 10, 27, 0, 0, 0, 0).expect("valid date"),
            store_fails: false,
            has_better_driver: false,
            installs_at_restart: false,
            at_restart: Vec::new(),
            times_out: false,
            running: Vec::new(),
            delete_fails: None,
            remove_export_fails: false,
            after_export: None,
            while_installing: None,
            before_delete: None,
        }
    }
}

#[derive(Default)]
pub struct FakeDeviceDrivers {
    state: Mutex<FakeDeviceDriversState>,
}

impl FakeDeviceDrivers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store_inf(package_id: &str, original_inf: &str) -> String {
        format!(r"C:\Windows\System32\DriverStore\FileRepository\{package_id}\{original_inf}")
    }

    pub fn catalog_path(store_inf: &str, file_name: &str) -> String {
        match store_inf.rfind(['\\', '/']) {
            Some(idx) => format!(r"{}\{file_name}", &store_inf[..idx]),
            None => file_name.to_owned(),
        }
    }

    pub fn file_of(path: &str, text: &str) -> PackageFile {
        let hash = Sha256::digest(text.as_bytes());
        PackageFile {
            path: path.to_owned(),
            bytes: text.len() as i64,
            sha256: hex_encode_upper(&hash),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_package(
        &self,
        published_name: Option<&str>,
        package_id: &str,
        original_inf: &str,
        hardware_id: &str,
        class_name: &str,
        class_guid: Guid,
        provider: &str,
        version: &str,
        date: DateOnly,
    ) -> FakeDriverPackage {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let name = published_name
            .map(str::to_owned)
            .unwrap_or_else(|| Self::next_oem(&st));
        let pkg = FakeDriverPackage {
            store: StorePackage {
                published_name: name.clone(),
                package_id: package_id.to_owned(),
                original_inf: original_inf.to_owned(),
                store_inf: Self::store_inf(package_id, original_inf),
            },
            hardware_id: hardware_id.to_owned(),
            class_name: class_name.to_owned(),
            class_guid,
            provider: provider.to_owned(),
            version: version.to_owned(),
            date,
        };
        st.packages.insert(name.to_ascii_lowercase(), pkg.clone());
        pkg
    }

    pub fn add_device(
        &self,
        instance_id: &str,
        published_name: &str,
        problem: Option<u32>,
    ) -> PlatformResult<DriverDevice> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pkg = Self::require_package(&st, published_name, "add the device")?.clone();
        let hardware_id = match instance_id.rfind('\\') {
            Some(idx) => instance_id[..idx].to_owned(),
            None => instance_id.to_owned(),
        };
        let compat_id = hardware_id.split('&').take(2).collect::<Vec<_>>().join("&");
        let base = DriverDevice {
            instance_id: instance_id.to_owned(),
            hardware_ids: vec![hardware_id],
            compatible_ids: vec![compat_id],
            class_name: None,
            class_guid: None,
            published_inf: None,
            provider: None,
            version: None,
            date: None,
            problem,
        };
        let dev = Self::apply_package(base, &pkg);
        st.devices
            .insert(instance_id.to_ascii_lowercase(), dev.clone());
        Ok(dev)
    }

    pub fn install_device(&self, instance_id: &str, published_name: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pkg = Self::require_package(&st, published_name, "install it")?.clone();
        let lower = instance_id.to_ascii_lowercase();
        let dev = st
            .devices
            .get(&lower)
            .cloned()
            .ok_or_else(|| PlatformError::not_found(format!("No device {instance_id}.")))?;
        st.devices.insert(lower, Self::apply_package(dev, &pkg));
        Ok(())
    }

    pub fn set_catalog_file(&self, package_id: &str, catalog: Option<String>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog_files
            .insert(package_id.to_ascii_lowercase(), catalog);
    }

    pub fn set_catalog_signer(&self, path: &str, signer: Option<FileSigner>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .catalog_signers
            .insert(path.to_ascii_lowercase(), signer);
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    pub fn set_delete_needs_restart(&self, val: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .delete_needs_restart = val;
    }

    pub fn set_store_fails(&self, val: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .store_fails = val;
    }

    pub fn restart(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let queued = std::mem::take(&mut st.at_restart);
        Self::move_devices_to(&mut st, &queued);
        st.started_at = UtcTime::now();
    }

    pub fn finish_installs(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let queued = std::mem::take(&mut st.running);
        Self::move_devices_to(&mut st, &queued);
    }

    pub fn tamper(&self, inf: &str) -> PlatformResult<()> {
        let folder = DriverExportPaths::export_folder(inf)?;
        let folder_str = folder.to_string_lossy().to_string();
        let rel = inf
            .strip_prefix(&format!(r"{folder_str}\"))
            .unwrap_or(inf)
            .to_owned();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(manifest) = st.manifests.get_mut(&folder_str.to_ascii_lowercase()) {
            for f in &mut manifest.files {
                if f.path.eq_ignore_ascii_case(&rel) {
                    *f = Self::file_of(&rel, "swapped");
                }
            }
        }
        Ok(())
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for d in st.devices.values() {
            let pkg_id = d
                .published_inf
                .as_deref()
                .and_then(|inf| st.packages.get(&inf.to_ascii_lowercase()))
                .map(|p| p.store.package_id.as_str())
                .unwrap_or("");
            let ver = d.version.as_deref().unwrap_or("");
            out.push(format!("driver|{}|{pkg_id}|{ver}", d.instance_id));
        }
        for p in st.packages.values() {
            out.push(format!("store|{}", p.store.package_id));
        }
        for (orig_path, _) in st.exports.values() {
            out.push(format!("export|{orig_path}"));
        }
        out
    }

    fn matches(device: &DriverDevice, package: &FakeDriverPackage) -> bool {
        device
            .hardware_ids
            .iter()
            .chain(device.compatible_ids.iter())
            .any(|id| id.eq_ignore_ascii_case(&package.hardware_id))
    }

    fn apply_package(mut device: DriverDevice, package: &FakeDriverPackage) -> DriverDevice {
        device.class_name = Some(package.class_name.clone());
        device.class_guid = Some(package.class_guid);
        device.published_inf = Some(package.store.published_name.clone());
        device.provider = Some(package.provider.clone());
        device.version = Some(package.version.clone());
        device.date = Some(package.date);
        device
    }

    fn move_devices_to(st: &mut FakeDeviceDriversState, published_names: &[String]) {
        for published in published_names {
            let Some(pkg) = st.packages.get(&published.to_ascii_lowercase()).cloned() else {
                continue;
            };
            let matching: Vec<String> = st
                .devices
                .iter()
                .filter(|(_, d)| Self::matches(d, &pkg))
                .map(|(k, _)| k.clone())
                .collect();
            for key in matching {
                if let Some(dev) = st.devices.get(&key).cloned() {
                    st.devices.insert(key, Self::apply_package(dev, &pkg));
                }
            }
        }
    }

    fn next_oem(st: &FakeDeviceDriversState) -> String {
        let max_num = st
            .packages
            .values()
            .filter_map(|p| {
                let lower = p.store.published_name.to_ascii_lowercase();
                lower
                    .strip_prefix("oem")
                    .and_then(|s| s.strip_suffix(".inf"))
                    .and_then(|n| n.parse::<u32>().ok())
            })
            .max()
            .unwrap_or(0);
        format!("oem{}.inf", max_num + 1)
    }

    fn require_package<'a>(
        st: &'a FakeDeviceDriversState,
        published_name: &str,
        action: &str,
    ) -> PlatformResult<&'a FakeDriverPackage> {
        st.packages
            .get(&published_name.to_ascii_lowercase())
            .ok_or_else(|| {
                PlatformError::other(format!(
                    "Can't {action}: the store has no {published_name}."
                ))
            })
    }

    fn verify_held(
        st: &FakeDeviceDriversState,
        inf: &str,
        manifest: &PackageManifest,
    ) -> PlatformResult<()> {
        let folder = DriverExportPaths::export_folder(inf)?;
        let folder_lower = folder.to_string_lossy().to_ascii_lowercase();
        let actual = st
            .manifests
            .get(&folder_lower)
            .map(|m| m.files.as_slice())
            .unwrap_or(&[]);
        if actual.len() != manifest.files.len() {
            return Err(PlatformError::package_changed(
                "Zeroframe's copy of the driver changed before pnputil ran.",
            ));
        }
        for expected in &manifest.files {
            let found = actual.iter().find(|f| {
                f.path.eq_ignore_ascii_case(&expected.path)
                    && f.bytes == expected.bytes
                    && f.sha256.eq_ignore_ascii_case(&expected.sha256)
            });
            if found.is_none() {
                return Err(PlatformError::package_changed(
                    "Zeroframe's copy of the driver changed before pnputil ran.",
                ));
            }
        }
        Ok(())
    }

    fn restage(
        st: &mut FakeDeviceDriversState,
        exported_inf: &str,
    ) -> PlatformResult<FakeDriverPackage> {
        let (_, copy) = st
            .exports
            .get(&exported_inf.to_ascii_lowercase())
            .cloned()
            .ok_or_else(|| {
                PlatformError::not_found(format!(
                    "Zeroframe has no such copy of a driver: {exported_inf}"
                ))
            })?;
        if let Some(present) = st
            .packages
            .values()
            .find(|p| {
                p.store
                    .package_id
                    .eq_ignore_ascii_case(&copy.store.package_id)
            })
            .cloned()
        {
            return Ok(present);
        }
        let name = Self::next_oem(st);
        let mut staged = copy;
        staged.store.published_name = name.clone();
        st.packages
            .insert(name.to_ascii_lowercase(), staged.clone());
        Ok(staged)
    }
}

impl DeviceDrivers for FakeDeviceDrivers {
    fn find(&self, device: &str) -> PlatformResult<Vec<DriverDevice>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .devices
            .values()
            .filter(|d| {
                d.hardware_ids
                    .iter()
                    .chain(d.compatible_ids.iter())
                    .any(|id| id.eq_ignore_ascii_case(device))
            })
            .cloned()
            .collect())
    }

    fn get(&self, instance_id: &str) -> PlatformResult<Option<DriverDevice>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st.devices.get(&instance_id.to_ascii_lowercase()).cloned())
    }

    fn wait_for(
        &self,
        instance_id: &str,
        _settled: &mut dyn FnMut(Option<&DriverDevice>) -> bool,
        _limit: Duration,
    ) -> PlatformResult<Option<DriverDevice>> {
        self.get(instance_id)
    }

    fn started_at(&self) -> UtcTime {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .started_at
    }

    fn package(&self, inf: &str) -> PlatformResult<Option<StorePackage>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .packages
            .get(&inf.to_ascii_lowercase())
            .map(|p| p.store.clone()))
    }

    fn catalog_file(&self, package: &StorePackage) -> PlatformResult<Option<String>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let actual = st
            .packages
            .get(&package.published_name.to_ascii_lowercase())
            .map(|p| p.store.clone());
        let Some(actual) = actual else {
            return Err(PlatformError::invalid_data(
                "The package no longer matches Windows' driver store.",
            ));
        };
        if !actual
            .published_name
            .eq_ignore_ascii_case(&package.published_name)
            || !actual.package_id.eq_ignore_ascii_case(&package.package_id)
            || !actual
                .original_inf
                .eq_ignore_ascii_case(&package.original_inf)
            || !actual.store_inf.eq_ignore_ascii_case(&package.store_inf)
        {
            return Err(PlatformError::invalid_data(
                "The package no longer matches Windows' driver store.",
            ));
        }
        st.catalog_file_calls.push(actual.clone());
        let pkg_lower = actual.package_id.to_ascii_lowercase();
        if let Some(failure) = st.catalog_file_failures.get(&pkg_lower) {
            return Err(failure.clone());
        }
        let Some(Some(catalog)) = st.catalog_files.get(&pkg_lower) else {
            return Ok(None);
        };
        let file_name = catalog
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(catalog.as_str());
        let expected = Self::catalog_path(&actual.store_inf, file_name);
        if catalog.eq_ignore_ascii_case(&expected) {
            Ok(Some(expected))
        } else {
            Err(PlatformError::invalid_data(
                "The catalog must be beside its INF in the exact package directory.",
            ))
        }
    }

    fn store(&self) -> PlatformResult<Vec<StorePackage>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.store_fails {
            return Err(PlatformError::Io(
                r"Access to the path 'C:\Windows\INF' is denied.".to_owned(),
            ));
        }
        Ok(st
            .packages
            .values()
            .filter(|p| {
                p.store.published_name.len() >= 3
                    && p.store.published_name[..3].eq_ignore_ascii_case("oem")
            })
            .map(|p| p.store.clone())
            .collect())
    }

    fn export(&self, published_name: &str) -> PlatformResult<ExportedDriver> {
        let (exported, hook) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let package = Self::require_package(&st, published_name, "export it")?.clone();
            st.exports_seq += 1;
            let root = DriverExportPaths::export_root();
            let folder = format!(
                r"{}\{}-{}",
                root.to_string_lossy(),
                st.exports_seq,
                package.store.package_id
            );
            st.calls.push(vec![
                "/export-driver".to_owned(),
                published_name.to_owned(),
                folder.clone(),
            ]);
            let inf = format!(r"{folder}\{}", package.store.original_inf);
            let manifest = PackageManifest {
                files: vec![Self::file_of(
                    &package.store.original_inf,
                    &package.store.package_id,
                )],
            };
            st.exports
                .insert(inf.to_ascii_lowercase(), (inf.clone(), package));
            st.manifests
                .insert(folder.to_ascii_lowercase(), manifest.clone());
            (ExportedDriver { inf, manifest }, st.after_export.clone())
        };
        if let Some(cb) = hook {
            cb();
        }
        Ok(exported)
    }

    fn stage(&self, exported_inf: &str, manifest: &PackageManifest) -> PlatformResult<i32> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::verify_held(&st, exported_inf, manifest)?;
        st.calls
            .push(vec!["/add-driver".to_owned(), exported_inf.to_owned()]);
        let _ = Self::restage(&mut st, exported_inf)?;
        Ok(0)
    }

    fn stage_and_install(
        &self,
        exported_inf: &str,
        manifest: &PackageManifest,
    ) -> PlatformResult<i32> {
        let hook = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Self::verify_held(&st, exported_inf, manifest)?;
            st.calls.push(vec![
                "/add-driver".to_owned(),
                exported_inf.to_owned(),
                "/install".to_owned(),
            ]);
            st.while_installing.clone()
        };
        if let Some(cb) = hook {
            cb();
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let package = Self::restage(&mut st, exported_inf)?;
        if st.times_out {
            st.running.push(package.store.published_name);
            return Err(PlatformError::other(
                "pnputil /add-driver is still running after 5 minutes; Zeroframe left it to finish. Try again once it has.",
            ));
        }
        let matching: Vec<String> = st
            .devices
            .iter()
            .filter(|(_, d)| Self::matches(d, &package))
            .map(|(k, _)| k.clone())
            .collect();
        if st.pick_instead_after_delete.is_some() || st.has_better_driver || matching.is_empty() {
            return Ok(259);
        }
        if st.installs_at_restart {
            st.at_restart.push(package.store.published_name);
            return Ok(3010);
        }
        for key in matching {
            if let Some(dev) = st.devices.get(&key).cloned() {
                st.devices.insert(key, Self::apply_package(dev, &package));
            }
        }
        Ok(0)
    }

    fn delete(&self, published_name: &str) -> PlatformResult<i32> {
        let hook = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.calls.push(vec![
                "/delete-driver".to_owned(),
                published_name.to_owned(),
                "/uninstall".to_owned(),
            ]);
            st.before_delete.clone()
        };
        if let Some(cb) = hook {
            cb(published_name);
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st
            .delete_fails
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case(published_name))
        {
            return Err(PlatformError::other("pnputil /delete-driver failed (5)."));
        }
        if st
            .packages
            .remove(&published_name.to_ascii_lowercase())
            .is_none()
        {
            return Err(PlatformError::other("pnputil /delete-driver failed (2)."));
        }
        let affected: Vec<String> = st
            .devices
            .iter()
            .filter(|(_, d)| {
                d.published_inf
                    .as_deref()
                    .is_some_and(|inf| inf.eq_ignore_ascii_case(published_name))
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in affected {
            let dev = st.devices.get(&key).cloned().unwrap();
            let next = st
                .pick_instead_after_delete
                .as_deref()
                .and_then(|pick| st.packages.get(&pick.to_ascii_lowercase()).cloned())
                .or_else(|| {
                    st.packages
                        .values()
                        .filter(|p| Self::matches(&dev, p))
                        .max_by(|a, b| {
                            a.date
                                .cmp(&b.date)
                                .then_with(|| parse_ver4(&a.version).cmp(&parse_ver4(&b.version)))
                        })
                        .cloned()
                });
            let updated = match next {
                Some(pkg) => Self::apply_package(dev, &pkg),
                None => DriverDevice {
                    class_name: None,
                    class_guid: None,
                    published_inf: None,
                    provider: None,
                    version: None,
                    date: None,
                    ..dev
                },
            };
            st.devices.insert(key, updated);
        }
        Ok(if st.delete_needs_restart { 3010 } else { 0 })
    }

    fn remove_export(&self, exported_inf: &str) -> PlatformResult<()> {
        let folder = DriverExportPaths::export_folder(exported_inf)?;
        let folder_str = folder.to_string_lossy().to_string();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.remove_export_fails {
            return Err(PlatformError::Io(format!(
                "The process cannot access the file '{folder_str}' because it is being used by another process."
            )));
        }
        let prefix = format!(r"{}\", folder_str.to_ascii_lowercase());
        st.exports.retain(|k, _| !k.starts_with(&prefix));
        st.manifests.remove(&folder_str.to_ascii_lowercase());
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct FakeCab {
    pub bytes: i64,
    pub sha256: String,
    pub signer: Option<FileSigner>,
    pub files: BTreeMap<String, (String, String)>,
    pub signers: BTreeMap<String, Option<FileSigner>>,
    pub package: FakeDriverPackage,
}

struct FakeDriverCatalogState {
    cabs: BTreeMap<String, FakeCab>,
    downloads: BTreeMap<String, FakeCab>,
    expanded: BTreeMap<String, (FakeCab, String)>,
    calls: Vec<String>,
    signer_files: Vec<String>,
    present: BTreeSet<String>,
    folders: usize,
    offline: bool,
    expand_fails: bool,
}

pub struct FakeDriverCatalog {
    drivers: Arc<FakeDeviceDrivers>,
    state: Mutex<FakeDriverCatalogState>,
}

impl FakeDriverCatalog {
    pub fn microsoft_signer() -> FileSigner {
        FileSigner {
            name: DriverUpdates::SIGNER.to_owned(),
            root: DriverUpdates::MICROSOFT_ROOT.to_owned(),
        }
    }

    pub fn new(drivers: Arc<FakeDeviceDrivers>) -> Self {
        let catalog = Self {
            drivers,
            state: Mutex::new(FakeDriverCatalogState {
                cabs: BTreeMap::new(),
                downloads: BTreeMap::new(),
                expanded: BTreeMap::new(),
                calls: Vec::new(),
                signer_files: Vec::new(),
                present: BTreeSet::new(),
                folders: 0,
                offline: false,
                expand_fails: false,
            }),
        };
        if let Some(amd) = DriverUpdates::find(DriverUpdates::AMD_PSP) {
            catalog.serve(amd, DateOnly::new(2026, 6, 4).unwrap(), "5.46.0.0");
        }
        if let Some(realtek) = DriverUpdates::find("realtek-lan") {
            catalog.serve(
                realtek,
                DateOnly::new(2025, 10, 3).unwrap(),
                "10.079.50.1003",
            );
        }
        catalog
    }

    pub fn serve(&self, driver: &AllowedDriver, date: DateOnly, inf_version: &str) -> FakeCab {
        let pin = driver.catalog.last().expect("driver has catalog pin");
        let mut files = BTreeMap::new();
        let mut signers = BTreeMap::new();
        for f in &pin.files {
            let content = if f.eq_ignore_ascii_case(&pin.inf) {
                Self::inf_text(driver, pin, date, inf_version)
            } else {
                String::new()
            };
            files.insert(f.to_ascii_lowercase(), (f.clone(), content));
            if f.len() >= 4 && f[f.len() - 4..].eq_ignore_ascii_case(".cat") {
                signers.insert(f.to_ascii_lowercase(), Some(Self::microsoft_signer()));
            }
        }
        let package = FakeDriverPackage {
            store: StorePackage {
                published_name: String::new(),
                package_id: format!("{}_amd64_catalog", pin.inf),
                original_inf: pin.inf.clone(),
                store_inf: String::new(),
            },
            hardware_id: driver.hardware_id.clone(),
            class_name: driver.class_name.clone(),
            class_guid: driver.class_guid,
            provider: driver.providers[0].clone(),
            version: pin.version.clone(),
            date,
        };
        let cab = FakeCab {
            bytes: pin.bytes,
            sha256: pin.sha256.clone(),
            signer: Some(Self::microsoft_signer()),
            files,
            signers,
            package,
        };
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cabs
            .insert(pin.url.clone(), cab.clone());
        cab
    }

    pub fn set_offline(&self, offline: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).offline = offline;
    }

    pub fn set_expand_fails(&self, fails: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expand_fails = fails;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.present.iter().map(|p| format!("catalog|{p}")).collect()
    }

    fn inf_text(
        driver: &AllowedDriver,
        pin: &CatalogPackage,
        date: DateOnly,
        version: &str,
    ) -> String {
        let cat = pin
            .files
            .iter()
            .find(|f| f.len() >= 4 && f[f.len() - 4..].eq_ignore_ascii_case(".cat"))
            .map(String::as_str)
            .unwrap_or("driver.cat");
        format!(
            "; Written for Zeroframe's tests.\n\
[Version]\n\
Signature   = \"$WINDOWS NT$\"\n\
Class       = {}\n\
ClassGuid   = {}\n\
Provider    = %Provider%\n\
CatalogFile = {cat}\n\
DriverVer   = {:02}/{:02}/{:04},{version}\n\
\n\
[Manufacturer]\n\
%Provider% = Models, NTamd64.10.0\n\
\n\
[Models.NTamd64.10.0]\n\
%Device.Desc% = Device_Install, {}\n\
\n\
[Strings]\n\
Provider    = \"{}\"\n\
Device.Desc = \"{}\"\n",
            driver.class_name,
            driver.class_guid.to_braced_string(),
            date.month(),
            date.day(),
            date.year(),
            driver.hardware_id,
            driver.providers[0],
            driver.name,
        )
    }
}

impl DriverCatalog for FakeDriverCatalog {
    fn new_folder(&self, name: &str) -> PlatformResult<String> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls.push(format!("folder {name}"));
        st.folders += 1;
        let folder = format!(
            r"{}\{}-catalog-{name}",
            DriverExportPaths::export_root().to_string_lossy(),
            st.folders
        );
        st.present.insert(folder.clone());
        Ok(folder)
    }

    fn download(&self, url: &str, max_bytes: i64, path: &str) -> PlatformResult<DownloadedFile> {
        if !DriverUpdates::is_catalog_url(url) {
            return Err(PlatformError::invalid_data(format!(
                "{url} isn't an https link on {}.",
                DriverUpdates::CATALOG_HOST
            )));
        }
        let file = DriverExportPaths::under_export_root(path)?
            .to_string_lossy()
            .to_string();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls.push(format!("download {url}"));
        if st.offline {
            return Err(PlatformError::driver_catalog_unavailable(
                "Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.",
            ));
        }
        let Some(cab) = st.cabs.get(url).cloned() else {
            return Err(PlatformError::driver_catalog_unavailable(
                "Microsoft's Update Catalog answered 404 for the download. Try again later.",
            ));
        };
        if cab.bytes > max_bytes {
            return Err(PlatformError::other(format!(
                "The download is larger than the {max_bytes} bytes Zeroframe expects; it stopped reading, and nothing was installed."
            )));
        }
        st.present.insert(file.clone());
        st.downloads.insert(file.to_ascii_lowercase(), cab.clone());
        Ok(DownloadedFile {
            bytes: cab.bytes,
            sha256: cab.sha256,
        })
    }

    fn signer(&self, path: &str) -> PlatformResult<Option<FileSigner>> {
        let file_name = path.rsplit(['\\', '/']).next().unwrap_or(path);
        let lower = path.to_ascii_lowercase();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.calls.push(format!("signer {file_name}"));
            st.signer_files.push(path.to_owned());
            if let Some(cab) = st.downloads.get(&lower) {
                return Ok(cab.signer.clone());
            }
            if let Some((cab, name)) = st.expanded.get(&lower) {
                return Ok(cab
                    .signers
                    .get(&name.to_ascii_lowercase())
                    .cloned()
                    .flatten());
            }
        }
        let dst = self.drivers.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(failure) = dst.catalog_signer_failures.get(&lower) {
            return Err(failure.clone());
        }
        dst.catalog_signers
            .get(&lower)
            .cloned()
            .ok_or_else(|| PlatformError::not_found(format!("Zeroframe has no such file: {path}")))
    }

    fn expand(&self, cab: &str, folder: &str) -> PlatformResult<ExpandedPackage> {
        let cab_full = DriverExportPaths::under_export_root(cab)?
            .to_string_lossy()
            .to_string();
        let folder_full = DriverExportPaths::under_export_root(folder)?
            .to_string_lossy()
            .to_string();
        let cab_name = cab_full.rsplit(['\\', '/']).next().unwrap_or(&cab_full);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls.push(format!("expand {cab_name}"));
        let served = st
            .downloads
            .get(&cab_full.to_ascii_lowercase())
            .cloned()
            .ok_or_else(|| PlatformError::not_found(format!("Zeroframe has no such cab: {cab}")))?;
        st.present.insert(folder_full.clone());

        let mut entries = Vec::new();
        for (orig_name, _) in served.files.values() {
            let full = format!(r"{folder_full}\{orig_name}");
            st.present.insert(full.trim_end_matches('\\').to_owned());
            st.expanded.insert(
                full.to_ascii_lowercase(),
                (served.clone(), orig_name.clone()),
            );
            entries.push(orig_name.clone());
            if orig_name.eq_ignore_ascii_case(&served.package.store.original_inf) {
                let mut dst = self.drivers.state.lock().unwrap_or_else(|e| e.into_inner());
                dst.exports.insert(
                    full.to_ascii_lowercase(),
                    (full.clone(), served.package.clone()),
                );
            }
        }
        if st.expand_fails {
            return Err(PlatformError::other(
                "expand couldn't unpack the driver's cab (1); nothing was installed.",
            ));
        }

        let package_dir = cab_full
            .rfind('\\')
            .map(|i| &cab_full[..i])
            .unwrap_or(&folder_full);
        let prefix = format!(r"{package_dir}\");
        let rel_of = |p: &str| -> String {
            if p.len() >= prefix.len() && p[..prefix.len()].eq_ignore_ascii_case(&prefix) {
                p[prefix.len()..].to_owned()
            } else {
                p.to_owned()
            }
        };
        let mut manifest_files = vec![PackageFile {
            path: rel_of(&cab_full),
            bytes: served.bytes,
            sha256: served.sha256.clone(),
        }];
        for (orig_name, content) in served.files.values() {
            if !orig_name.ends_with('\\') {
                let full = format!(r"{folder_full}\{orig_name}");
                manifest_files.push(FakeDeviceDrivers::file_of(&rel_of(&full), content));
            }
        }
        let manifest = PackageManifest {
            files: manifest_files,
        };
        self.drivers
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .manifests
            .insert(package_dir.to_ascii_lowercase(), manifest.clone());
        Ok(ExpandedPackage { entries, manifest })
    }

    fn read_text(&self, path: &str) -> PlatformResult<String> {
        let full = DriverExportPaths::under_export_root(path)?
            .to_string_lossy()
            .to_string();
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls.push(format!("read {name}"));
        let Some((cab, entry_name)) = st.expanded.get(&full.to_ascii_lowercase()) else {
            return Err(PlatformError::not_found(format!(
                "Zeroframe has no such file: {path}"
            )));
        };
        Ok(cab
            .files
            .get(&entry_name.to_ascii_lowercase())
            .map(|(_, content)| content.clone())
            .unwrap_or_default())
    }

    fn remove(&self, folder: &str) -> PlatformResult<()> {
        let full = DriverExportPaths::under_export_root(folder)?
            .to_string_lossy()
            .to_string();
        let root = DriverExportPaths::export_root()
            .to_string_lossy()
            .to_string();
        let parent = full.rfind('\\').map(|i| &full[..i]).unwrap_or("");
        let leaf = full.rsplit('\\').next().unwrap_or("");
        if !parent.eq_ignore_ascii_case(&root) || !leaf.contains("-catalog-") {
            return Err(PlatformError::invalid_data(format!(
                "{folder} isn't a folder of Zeroframe's for an Update Catalog package."
            )));
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls.push("remove".to_owned());
        let full_lower = full.to_ascii_lowercase();
        let prefix = format!(r"{full_lower}\");
        let inside = |p: &str| {
            let pl = p.to_ascii_lowercase();
            pl == full_lower || pl.starts_with(&prefix)
        };
        st.present.retain(|p| !inside(p));
        st.downloads.retain(|k, _| !inside(k));
        st.expanded.retain(|k, _| !inside(k));
        let mut dst = self.drivers.state.lock().unwrap_or_else(|e| e.into_inner());
        dst.exports.retain(|k, _| !inside(k));
        dst.manifests.remove(&full_lower);
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct FakeDriverOffer {
    pub offer: DriverOffer,
    pub package: FakeDriverPackage,
}

type WuInstallHook = Arc<dyn Fn(&DriverOffer) + Send + Sync>;

struct FakeWindowsUpdateState {
    offers: Vec<FakeDriverOffer>,
    staged: Vec<String>,
    hung: bool,
    runs_as_system: bool,
    offline: bool,
    busy: bool,
    restart_pending: bool,
    hang_download: bool,
    fail_install: bool,
    install_error: i32,
    busy_at_install: bool,
    reboot_required: bool,
    switches_at_restart: bool,
    on_install: Option<WuInstallHook>,
    searches: usize,
    downloads: usize,
    installs: usize,
}

pub struct FakeWindowsUpdate {
    drivers: Arc<FakeDeviceDrivers>,
    state: Mutex<FakeWindowsUpdateState>,
}

impl FakeWindowsUpdate {
    const INSTALLER_FAILURE: i32 = 0x8024_200Bu32 as i32;

    pub fn new(drivers: Arc<FakeDeviceDrivers>) -> Self {
        Self {
            drivers,
            state: Mutex::new(FakeWindowsUpdateState {
                offers: Vec::new(),
                staged: Vec::new(),
                hung: false,
                runs_as_system: false,
                offline: false,
                busy: false,
                restart_pending: false,
                hang_download: false,
                fail_install: false,
                install_error: Self::INSTALLER_FAILURE,
                busy_at_install: false,
                reboot_required: false,
                switches_at_restart: false,
                on_install: None,
                searches: 0,
                downloads: 0,
                installs: 0,
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_offer(
        &self,
        package_id: &str,
        original_inf: &str,
        hardware_id: &str,
        class_name: &str,
        class_guid: Guid,
        provider: &str,
        version: &str,
        date: DateOnly,
    ) -> DriverOffer {
        let package = FakeDriverPackage {
            store: StorePackage {
                published_name: String::new(),
                package_id: package_id.to_owned(),
                original_inf: original_inf.to_owned(),
                store_inf: String::new(),
            },
            hardware_id: hardware_id.to_owned(),
            class_name: class_name.to_owned(),
            class_guid,
            provider: provider.to_owned(),
            version: version.to_owned(),
            date,
        };
        let cat = FakeDeviceDrivers::catalog_path(
            &FakeDeviceDrivers::store_inf(package_id, original_inf),
            "wu-native.cat",
        );
        self.drivers.set_catalog_file(package_id, Some(cat.clone()));
        self.drivers
            .set_catalog_signer(&cat, Some(FakeDriverCatalog::microsoft_signer()));

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = Guid::from_windows_fields((st.offers.len() + 1) as u32, 0, 0, [0; 8]).to_string();
        let offer = DriverOffer {
            update_id: id,
            revision: 1,
            title: format!("{provider} - {class_name} - {version}"),
            hardware_id: Some(hardware_id.to_owned()),
            driver_class: Some(class_name.to_owned()),
            provider: Some(provider.to_owned()),
            date: Some(date),
            browse_only: false,
            eula_accepted: true,
            needs_input: false,
            bundled: false,
            downloaded: false,
            max_download_bytes: None,
        };
        st.offers.push(FakeDriverOffer {
            offer: offer.clone(),
            package,
        });
        offer
    }

    pub fn set_offline(&self, offline: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).offline = offline;
    }

    pub fn set_runs_as_system(&self, val: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs_as_system = val;
    }

    pub fn set_busy(&self, val: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).busy = val;
    }

    pub fn set_restart_pending(&self, val: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .restart_pending = val;
    }

    pub fn restart(&self) {
        let staged = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.staged)
        };
        let mut dst = self.drivers.state.lock().unwrap_or_else(|e| e.into_inner());
        FakeDeviceDrivers::move_devices_to(&mut dst, &staged);
        dst.started_at = UtcTime::now();
    }

    fn check_ready(st: &FakeWindowsUpdateState) -> PlatformResult<()> {
        if st.runs_as_system {
            return Err(PlatformError::other(WindowsUpdateInfo::FROM_SERVICE));
        }
        if st.hung {
            return Err(PlatformError::windows_update_unavailable(
                "Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.",
                0,
            ));
        }
        Ok(())
    }

    fn check_reachable(st: &FakeWindowsUpdateState) -> PlatformResult<()> {
        Self::check_ready(st)?;
        if st.offline {
            return Err(WindowsUpdateInfo::describe(
                WindowsUpdateInfo::NO_CONNECTION,
                "reach Windows Update",
            ));
        }
        Ok(())
    }
}

impl WindowsUpdate for FakeWindowsUpdate {
    fn runs_as_system(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs_as_system
    }

    fn cant_install_now(&self) -> PlatformResult<Option<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::check_ready(&st)?;
        if st.restart_pending {
            Ok(Some(
                "Restart Windows first: an earlier update is waiting for it.".to_owned(),
            ))
        } else if st.busy {
            Ok(Some(
                "Windows Update is installing something else. Run setup again once it's done."
                    .to_owned(),
            ))
        } else {
            Ok(None)
        }
    }

    fn search_drivers(&self) -> PlatformResult<Vec<DriverOffer>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.searches += 1;
        Self::check_reachable(&st)?;
        Ok(st.offers.iter().map(|o| o.offer.clone()).collect())
    }

    fn download(&self, update_id: &str, revision: i32) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.downloads += 1;
        Self::check_reachable(&st)?;
        if st.hang_download {
            st.hung = true;
            return Err(PlatformError::windows_update_unavailable(
                "Windows Update didn't answer in 10 minutes; nothing was changed. Try again later.",
                0,
            ));
        }
        let offer = st
            .offers
            .iter_mut()
            .find(|o| {
                o.offer.update_id.eq_ignore_ascii_case(update_id) && o.offer.revision == revision
            })
            .ok_or_else(|| {
                PlatformError::windows_update_unavailable(
                    "Windows Update no longer offers that driver. Run setup again.",
                    0,
                )
            })?;
        offer.offer.downloaded = true;
        Ok(())
    }

    fn install(&self, update_id: &str, revision: i32) -> PlatformResult<DriverInstallResult> {
        let (offer, hook, switches_at_restart, reboot_required) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.installs += 1;
            Self::check_ready(&st)?;
            if st.busy_at_install {
                return Err(PlatformError::windows_update_unavailable(
                    "Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.",
                    0,
                ));
            }
            let idx = st
                .offers
                .iter()
                .position(|o| {
                    o.offer.update_id.eq_ignore_ascii_case(update_id)
                        && o.offer.revision == revision
                })
                .ok_or_else(|| {
                    PlatformError::windows_update_unavailable(
                        "Windows Update no longer offers that driver. Run setup again.",
                        0,
                    )
                })?;
            if !st.offers[idx].offer.eula_accepted {
                return Err(PlatformError::windows_update_unavailable(
                    "Windows Update asks for a licence to be accepted for that driver, which Zeroframe never does for you.",
                    0,
                ));
            }
            if st.fail_install {
                return Ok(DriverInstallResult {
                    succeeded: false,
                    result_code: 4,
                    hresult: st.install_error,
                    reboot_required: false,
                });
            }
            let removed = st.offers.remove(idx);
            (
                removed,
                st.on_install.clone(),
                st.switches_at_restart,
                st.reboot_required,
            )
        };

        let p = &offer.package;
        let added = self.drivers.add_package(
            None,
            &p.store.package_id,
            &p.store.original_inf,
            &p.hardware_id,
            &p.class_name,
            p.class_guid,
            &p.provider,
            &p.version,
            p.date,
        );
        if switches_at_restart {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .staged
                .push(added.store.published_name);
        } else {
            let mut dst = self.drivers.state.lock().unwrap_or_else(|e| e.into_inner());
            FakeDeviceDrivers::move_devices_to(&mut dst, &[added.store.published_name]);
        }
        if let Some(cb) = hook {
            cb(&offer.offer);
        }
        Ok(DriverInstallResult {
            succeeded: true,
            result_code: 2,
            hresult: 0,
            reboot_required: reboot_required || switches_at_restart,
        })
    }
}

// ---------------------------------------------------------------------------
// 13. FakeManagement, FakeRestorePoints, FakeRegistryBackups
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeManagementState {
    mdm: bool,
    entra: bool,
    domain: bool,
    failure: Option<PlatformError>,
    calls: usize,
}

#[derive(Default)]
pub struct FakeManagement {
    state: Mutex<FakeManagementState>,
}

impl FakeManagement {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_flags(&self, mdm: bool, entra: bool, domain: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.mdm = mdm;
        st.entra = entra;
        st.domain = domain;
    }

    pub fn set_failure(&self, failure: Option<PlatformError>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }

    pub fn calls(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).calls
    }
}

impl Management for FakeManagement {
    fn enrolled_in_mdm(&self) -> PlatformResult<bool> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls += 1;
        if let Some(ref f) = st.failure {
            return Err(f.clone());
        }
        Ok(st.mdm)
    }

    fn joined_to_entra(&self) -> PlatformResult<bool> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls += 1;
        if let Some(ref f) = st.failure {
            return Err(f.clone());
        }
        Ok(st.entra)
    }

    fn joined_to_domain(&self) -> PlatformResult<bool> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.calls += 1;
        if let Some(ref f) = st.failure {
            return Err(f.clone());
        }
        Ok(st.domain)
    }
}

type VoidHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct FakeRestorePointsState {
    created: Vec<String>,
    failure: Option<String>,
    creating: Option<VoidHook>,
}

#[derive(Default)]
pub struct FakeRestorePoints {
    state: Mutex<FakeRestorePointsState>,
}

impl FakeRestorePoints {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn created(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .created
            .clone()
    }

    pub fn set_failure(&self, failure: Option<String>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }

    pub fn set_creating_hook(&self, hook: Option<VoidHook>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .creating = hook;
    }
}

impl RestorePoints for FakeRestorePoints {
    fn create(&self, description: &str) -> PlatformResult<()> {
        let hook = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .creating
            .clone();
        if let Some(cb) = hook {
            cb();
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref failure) = st.failure {
            return Err(PlatformError::other(failure.clone()));
        }
        st.created.push(description.to_owned());
        Ok(())
    }
}

#[derive(Default)]
struct FakeRegistryBackupsState {
    folders: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    failure: Option<PlatformError>,
    replace_failure: Option<PlatformError>,
}

#[derive(Default)]
pub struct FakeRegistryBackups {
    state: Mutex<FakeRegistryBackupsState>,
}

impl FakeRegistryBackups {
    pub const ROOT: &'static str = BACKUP_ROOT;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn path_of(batch_id: &str) -> String {
        format!(r"{BACKUP_ROOT}\{batch_id}")
    }

    pub fn set_failure(&self, failure: Option<PlatformError>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }

    pub fn set_replace_failure(&self, failure: Option<PlatformError>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace_failure = failure;
    }

    pub fn text(&self, batch_id: &str) -> Option<String> {
        let bytes = self.read(batch_id, REGISTRY_BACKUP_FILE_NAME).ok()??;
        let payload = if bytes.starts_with(&[0xFF, 0xFE]) {
            &bytes[2..]
        } else {
            &bytes[..]
        };
        let u16s: Vec<u16> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&u16s).ok()
    }
}

impl RegistryBackups for FakeRegistryBackups {
    fn write(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<String> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.folders.contains_key(batch_id) {
            return Err(PlatformError::Io(format!(
                "{} exists already.",
                Self::path_of(batch_id)
            )));
        }
        let partial_key = format!("{file_name}{BACKUP_PARTIAL_SUFFIX}").to_ascii_lowercase();
        let mut files = BTreeMap::new();
        files.insert(partial_key.clone(), content[..content.len() / 2].to_vec());
        st.folders.insert(batch_id.to_owned(), files);
        if let Some(failure) = st.failure.clone() {
            st.folders.remove(batch_id);
            return Err(failure);
        }
        if let Some(folder) = st.folders.get_mut(batch_id) {
            folder.remove(&partial_key);
            folder.insert(file_name.to_ascii_lowercase(), content.to_vec());
        }
        Ok(Self::path_of(batch_id))
    }

    fn find(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let found = st
            .folders
            .get(batch_id)
            .is_some_and(|f| f.contains_key(&file_name.to_ascii_lowercase()));
        Ok(found.then(|| Self::path_of(batch_id)))
    }

    fn read(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<Vec<u8>>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .folders
            .get(batch_id)
            .and_then(|f| f.get(&file_name.to_ascii_lowercase()))
            .cloned())
    }

    fn replace(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let lower = file_name.to_ascii_lowercase();
        if !st
            .folders
            .get(batch_id)
            .is_some_and(|f| f.contains_key(&lower))
        {
            return Err(PlatformError::Io(format!(
                r"{}\{file_name} isn't a backup Zeroframe wrote.",
                Self::path_of(batch_id)
            )));
        }
        if let Some(ref failure) = st.replace_failure {
            return Err(failure.clone());
        }
        if let Some(folder) = st.folders.get_mut(batch_id) {
            folder.insert(lower, content.to_vec());
        }
        Ok(())
    }

    fn remove(&self, batch_id: &str, file_name: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let remove_folder = if let Some(folder) = st.folders.get_mut(batch_id) {
            folder.remove(&file_name.to_ascii_lowercase());
            folder.remove(&format!("{file_name}{BACKUP_PARTIAL_SUFFIX}").to_ascii_lowercase());
            folder.is_empty()
        } else {
            false
        };
        if remove_folder {
            st.folders.remove(batch_id);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 14. FakePointer, FakeQos, FakeFirewall, FakeDefender, FakeMemoryAgent, FakeIniFiles, FakeProcesses
// ---------------------------------------------------------------------------

pub struct FakePointer {
    state: Mutex<PointerState>,
}

impl Default for FakePointer {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePointer {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PointerState {
                mouse: [6, 10, 1],
                speed: 6,
            }),
        }
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        vec![format!(
            "pointer mouse={},{},{} speed={}",
            st.mouse[0], st.mouse[1], st.mouse[2], st.speed
        )]
    }
}

impl Pointer for FakePointer {
    fn get(&self) -> PlatformResult<PointerState> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, state: &PointerState) -> PlatformResult<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = state.clone();
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeQos {
    policies: Mutex<BTreeMap<String, QosPolicy>>,
}

impl FakeQos {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.policies.lock().unwrap_or_else(|e| e.into_inner());
        st.values().map(|p| format!("qos {p:?}")).collect()
    }
}

impl QosPolicies for FakeQos {
    fn get(&self, name: &str) -> PlatformResult<Option<QosPolicy>> {
        Ok(self
            .policies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name.to_ascii_lowercase())
            .cloned())
    }

    fn create(&self, policy: &QosPolicy) -> PlatformResult<()> {
        let mut st = self.policies.lock().unwrap_or_else(|e| e.into_inner());
        let key = policy.name.to_ascii_lowercase();
        if st.contains_key(&key) {
            return Err(PlatformError::other(format!(
                "Policy {} exists.",
                policy.name
            )));
        }
        st.insert(key, policy.clone());
        Ok(())
    }

    fn remove(&self, name: &str) -> PlatformResult<()> {
        self.policies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&name.to_ascii_lowercase());
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeFirewall {
    rules: Mutex<BTreeMap<String, FirewallRule>>,
}

impl FakeFirewall {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_rule(&self, rule: FirewallRule) {
        self.rules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(rule.name.to_ascii_lowercase(), rule);
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        st.values().map(|r| format!("firewall {r:?}")).collect()
    }
}

impl FirewallRules for FakeFirewall {
    fn get(&self, name: &str) -> PlatformResult<Option<FirewallRule>> {
        Ok(self
            .rules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name.to_ascii_lowercase())
            .cloned())
    }

    fn create(&self, rule: &FirewallRule) -> PlatformResult<()> {
        let mut st = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        let key = rule.name.to_ascii_lowercase();
        if st.contains_key(&key) {
            return Err(PlatformError::other(format!(
                "A rule named {} exists.",
                rule.name
            )));
        }
        st.insert(key, rule.clone());
        Ok(())
    }

    fn remove(&self, name: &str) -> PlatformResult<()> {
        self.rules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&name.to_ascii_lowercase());
        Ok(())
    }
}

struct FakeDefenderState {
    paths: Vec<String>,
    keeps: bool,
    admin: bool,
}

pub struct FakeDefender {
    state: Mutex<FakeDefenderState>,
}

impl Default for FakeDefender {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDefender {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeDefenderState {
                paths: Vec::new(),
                keeps: true,
                admin: true,
            }),
        }
    }

    pub fn add_raw_path(&self, path: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.paths.iter().any(|p| p.eq_ignore_ascii_case(path)) {
            st.paths.push(path.to_owned());
        }
    }

    pub fn set_keeps(&self, keeps: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).keeps = keeps;
    }

    pub fn set_admin(&self, admin: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).admin = admin;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.paths
            .iter()
            .map(|p| format!("defender exclusion {p}"))
            .collect()
    }
}

impl DefenderExclusions for FakeDefender {
    fn get_paths(&self) -> PlatformResult<Vec<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.admin {
            return Err(PlatformError::permission_denied(
                "Defender shows its exclusions only to admins.",
            ));
        }
        Ok(st.paths.clone())
    }

    fn add_path(&self, path: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.keeps && !st.paths.iter().any(|p| p.eq_ignore_ascii_case(path)) {
            st.paths.push(path.to_owned());
        }
        Ok(())
    }

    fn remove_path(&self, path: &str) -> PlatformResult<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.paths.retain(|p| !p.eq_ignore_ascii_case(path));
        Ok(())
    }
}

struct FakeMemoryAgentState {
    compression: bool,
    compressed: Option<u64>,
}

pub struct FakeMemoryAgent {
    state: Mutex<FakeMemoryAgentState>,
}

impl Default for FakeMemoryAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeMemoryAgent {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeMemoryAgentState {
                compression: true,
                compressed: None,
            }),
        }
    }

    pub fn set_compressed(&self, bytes: Option<u64>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compressed = bytes;
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        vec![format!("memory compression={}", st.compression)]
    }
}

impl MemoryAgent for FakeMemoryAgent {
    fn get_memory_compression(&self) -> PlatformResult<bool> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compression)
    }

    fn set_memory_compression(&self, enabled: bool) -> PlatformResult<()> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compression = enabled;
        Ok(())
    }

    fn compressed_bytes(&self) -> PlatformResult<Option<u64>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .compressed)
    }
}

type IniFileMap = BTreeMap<String, (String, BTreeMap<String, (String, String)>)>;

#[derive(Default)]
pub struct FakeIniFiles {
    files: Mutex<IniFileMap>,
}

impl FakeIniFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&self, path: &str) {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(path.to_ascii_lowercase())
            .or_insert_with(|| (path.to_owned(), BTreeMap::new()));
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (orig_path, entries) in st.values() {
            out.push(format!("ini file {orig_path}"));
            for (orig_key, val) in entries.values() {
                out.push(format!("ini {orig_path} {orig_key} = {val}"));
            }
        }
        out
    }
}

impl IniFiles for FakeIniFiles {
    fn find(&self, pattern: &str) -> PlatformResult<Vec<String>> {
        let st = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let mut matches: Vec<String> = st
            .values()
            .filter(|(orig_path, _)| matches_ini_glob(pattern, orig_path))
            .map(|(orig_path, _)| orig_path.clone())
            .collect();
        matches.sort_by_key(|s| s.to_ascii_lowercase());
        Ok(matches)
    }

    fn get(&self, path: &str, section: &str, key: &str) -> PlatformResult<Option<String>> {
        let st = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let (_, entries) = st
            .get(&path.to_ascii_lowercase())
            .ok_or_else(|| PlatformError::not_found(format!("No such file: {path}")))?;
        let lookup = format!("{section}|{key}").to_ascii_lowercase();
        Ok(entries.get(&lookup).map(|(_, v)| v.clone()))
    }

    fn set(&self, path: &str, section: &str, key: &str, value: Option<&str>) -> PlatformResult<()> {
        let mut st = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let (_, entries) = st
            .entry(path.to_ascii_lowercase())
            .or_insert_with(|| (path.to_owned(), BTreeMap::new()));
        let display = format!("{section}|{key}");
        let lookup = display.to_ascii_lowercase();
        match value {
            Some(v) => {
                entries.insert(lookup, (display, v.to_owned()));
            }
            None => {
                entries.remove(&lookup);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeProcessesState {
    running: BTreeSet<String>,
    failure: Option<PlatformError>,
}

#[derive(Default)]
pub struct FakeProcesses {
    state: Mutex<FakeProcessesState>,
}

impl FakeProcesses {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_running(&self, name: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .insert(name.to_ascii_lowercase());
    }

    pub fn remove_running(&self, name: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .remove(&name.to_ascii_lowercase());
    }

    pub fn set_failure(&self, failure: Option<PlatformError>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }
}

impl Processes for FakeProcesses {
    fn is_running(&self, name: &str) -> PlatformResult<bool> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref f) = st.failure {
            return Err(f.clone());
        }
        Ok(st.running.contains(&name.to_ascii_lowercase()))
    }
}

// ---------------------------------------------------------------------------
// 15. FakeNvidia
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct FakeNvidiaProfile {
    pub name: String,
    pub predefined: bool,
    pub application_predefined: bool,
    pub predefined_applications: BTreeSet<String>,
    pub qualified: bool,
    pub is_selected_global: bool,
    pub apps: BTreeSet<String>,
    pub programs: Vec<NvidiaProgram>,
    pub shipped: BTreeMap<u32, u32>,
    pub user: BTreeMap<u32, u32>,
    pub user_typed: BTreeMap<u32, NvidiaTypedValue>,
}

impl FakeNvidiaProfile {
    pub fn new(name: impl Into<String>, predefined: bool) -> Self {
        Self {
            name: name.into(),
            predefined,
            application_predefined: false,
            predefined_applications: BTreeSet::new(),
            qualified: false,
            is_selected_global: false,
            apps: BTreeSet::new(),
            programs: Vec::new(),
            shipped: BTreeMap::new(),
            user: BTreeMap::new(),
            user_typed: BTreeMap::new(),
        }
    }

    pub fn listed(&self) -> Vec<NvidiaProgram> {
        let mut out: Vec<NvidiaProgram> = self
            .apps
            .iter()
            .map(|app| NvidiaProgram {
                name: app.clone(),
                predefined: self.application_predefined
                    || self
                        .predefined_applications
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(app)),
                friendly_name: String::new(),
                find_file: if self.qualified {
                    "condition.dat".to_owned()
                } else {
                    String::new()
                },
                launcher: String::new(),
                command_line: String::new(),
                metro: false,
                matches_command_line: false,
            })
            .collect();
        out.extend(self.programs.iter().cloned());
        out
    }

    fn setting_ids(&self) -> BTreeSet<u32> {
        self.shipped
            .keys()
            .chain(self.user.keys())
            .chain(self.user_typed.keys())
            .copied()
            .collect()
    }

    pub fn stored(&self) -> Vec<NvidiaStoredSetting> {
        self.setting_ids()
            .into_iter()
            .map(|id| {
                let user_val = if let Some(typed) = self.user_typed.get(&id) {
                    Some(typed.clone())
                } else {
                    self.user.get(&id).copied().map(NvidiaTypedValue::Dword)
                };
                let shipped_val = self.shipped.get(&id).copied().map(NvidiaTypedValue::Dword);
                let label = NvidiaSettings::find_by_id(id)
                    .map(|s| s.label.to_owned())
                    .unwrap_or_default();
                let value = user_val
                    .clone()
                    .or_else(|| shipped_val.clone())
                    .expect("setting ID present in shipped or user");
                NvidiaStoredSetting {
                    id,
                    name: label,
                    value,
                    user_value: user_val.is_some(),
                    shipped: shipped_val,
                }
            })
            .collect()
    }

    fn to_snapshot(&self) -> NvidiaSnapshotProfile {
        NvidiaSnapshotProfile {
            name: self.name.clone(),
            predefined: self.predefined,
            programs: self.listed(),
            settings: self.stored(),
        }
    }
}

type NvidiaReadHook = Arc<dyn Fn(&str) -> PlatformResult<()> + Send + Sync>;

struct FakeNvidiaState {
    available: bool,
    driver_version: Option<String>,
    defaults: BTreeMap<u32, NvidiaTypedValue>,
    profiles: Vec<FakeNvidiaProfile>,
    snapshots: usize,
    session_opening: Option<VoidHook>,
    writing: Option<VoidHook>,
    reading_app: Option<NvidiaReadHook>,
}

pub struct FakeNvidia {
    state: Mutex<FakeNvidiaState>,
}

impl Default for FakeNvidia {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeNvidia {
    pub fn new() -> Self {
        let mut defaults = BTreeMap::new();
        for s in NvidiaSettings::all() {
            defaults.insert(s.id, NvidiaTypedValue::Dword(s.default));
        }
        // Max Frame Rate (FRL_FPS), as driver 610.88 reports it.
        defaults.insert(0x1083_5002, NvidiaTypedValue::Dword(0));

        Self {
            state: Mutex::new(FakeNvidiaState {
                available: true,
                driver_version: Some("610.88".to_owned()),
                defaults,
                profiles: vec![FakeNvidiaProfile::new("Base Profile", true)],
                snapshots: 0,
                session_opening: None,
                writing: None,
                reading_app: None,
            }),
        }
    }

    pub fn set_available(&self, available: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .available = available;
    }

    pub fn ensure_profile_for_app(&self, app: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st
            .profiles
            .iter()
            .any(|p| p.apps.iter().any(|a| a.eq_ignore_ascii_case(app)))
        {
            let mut profile = FakeNvidiaProfile::new(app, false);
            profile.apps.insert(app.to_owned());
            st.profiles.push(profile);
        }
    }

    pub fn set_global_user(&self, setting_id: u32, value: u32) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(base) = st.profiles.first_mut() {
            base.user.insert(setting_id, value);
        }
    }

    pub fn add_profile(&self, profile: FakeNvidiaProfile) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .profiles
            .push(profile);
    }

    pub fn snapshots(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshots
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for p in &st.profiles {
            for (k, v) in &p.shipped {
                out.push(format!("nvidia {} shipped {k:08X} = {v}", p.name));
            }
            for (k, v) in &p.user {
                out.push(format!("nvidia {} user {k:08X} = {v}", p.name));
            }
            for (k, v) in &p.user_typed {
                out.push(format!("nvidia {} user {k:08X} = {v:?}", p.name));
            }
            let apps: Vec<&str> = p.apps.iter().map(String::as_str).collect();
            out.push(format!("nvidia profile {} apps={}", p.name, apps.join(",")));
            for prog in &p.programs {
                out.push(format!("nvidia profile {} program {prog:?}", p.name));
            }
        }
        out
    }

    fn dedicated(
        st: &FakeNvidiaState,
        app: &str,
    ) -> PlatformResult<(usize, crate::model::NvidiaAppTarget)> {
        if !st.available {
            return Err(NvidiaAppSafety::refuse(app, "no NVIDIA driver"));
        }
        let options: Vec<usize> = st
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.listed().iter().any(|e| NvidiaProfileRead::binds(e, app)))
            .map(|(idx, _)| idx)
            .collect();
        if options.is_empty() {
            return Err(NvidiaAppSafety::refuse(
                app,
                "no dedicated existing profile was found",
            ));
        }
        if options.len() != 1 {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the driver returned an ambiguous executable",
            ));
        }
        let idx = options[0];
        let p = &st.profiles[idx];
        if idx == 0 || p.is_selected_global {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the executable is bound to a global profile",
            ));
        }
        let listed = p.listed();
        let same_name_count = st
            .profiles
            .iter()
            .filter(|x| x.name.eq_ignore_ascii_case(&p.name))
            .count();
        if !listed.iter().any(|e| e.name.eq_ignore_ascii_case(app)) || same_name_count != 1 {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the executable binding is not an unqualified, dedicated program",
            ));
        }
        let profile = NvidiaProfile {
            name: p.name.clone(),
            predefined: p.predefined,
            settings: p.setting_ids().len() as i32,
            programs: listed.len() as i32,
        };
        let bindings: Vec<NvidiaAppSafetyBinding> = listed
            .iter()
            .map(|entry| {
                let bare = entry
                    .name
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(entry.name.as_str());
                NvidiaAppSafetyBinding {
                    name: entry.name.clone(),
                    simple: entry.simple() && entry.name == bare,
                    predefined: entry.predefined,
                }
            })
            .collect();
        let others: BTreeSet<String> = st
            .profiles
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .flat_map(|(_, x)| x.listed())
            .map(|e| {
                e.name
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(e.name.as_str())
                    .to_owned()
            })
            .collect();
        let target = NvidiaAppSafety::certify(app, &profile, &bindings, &others)?;
        Ok((idx, target))
    }

    fn build_snapshot(
        st: &FakeNvidiaState,
        programs: &[String],
        settings: &[u32],
        customized: bool,
    ) -> PlatformResult<NvidiaSnapshot> {
        if !st.available {
            return Err(PlatformError::other("No NVIDIA driver."));
        }
        let snap_profiles: Vec<NvidiaSnapshotProfile> = st
            .profiles
            .iter()
            .map(FakeNvidiaProfile::to_snapshot)
            .collect();
        let base = snap_profiles[0].clone();
        let global = st
            .profiles
            .iter()
            .position(|p| p.is_selected_global)
            .map(|i| snap_profiles[i].clone())
            .unwrap_or_else(|| base.clone());

        let lookups = programs
            .iter()
            .map(|program| {
                let mut found: Vec<(usize, NvidiaBinding)> = Vec::new();
                for (idx, sp) in snap_profiles.iter().enumerate() {
                    for entry in &sp.programs {
                        if NvidiaProfileRead::binds(entry, program) {
                            found.push((
                                idx,
                                NvidiaBinding {
                                    profile_name: sp.name.clone(),
                                    program: entry.clone(),
                                },
                            ));
                        }
                    }
                }
                let distinct_profiles: BTreeSet<usize> = found.iter().map(|(i, _)| *i).collect();
                let bindings: Vec<NvidiaBinding> = found.iter().map(|(_, b)| b.clone()).collect();
                NvidiaProfileRead::lookup(
                    program,
                    bindings,
                    |binding| {
                        let idx = found
                            .iter()
                            .find(|(_, b)| b == binding)
                            .map(|(i, _)| *i)
                            .unwrap_or(0);
                        snap_profiles[idx].clone()
                    },
                    || {
                        if distinct_profiles.len() == 1 {
                            distinct_profiles
                                .iter()
                                .next()
                                .map(|&i| snap_profiles[i].clone())
                        } else {
                            None
                        }
                    },
                )
            })
            .collect();

        let mut defaults = BTreeMap::new();
        for &id in settings {
            if let Some(val) = st.defaults.get(&id) {
                defaults.insert(id, val.clone());
            }
        }
        let changed = if customized {
            snap_profiles
                .into_iter()
                .filter(NvidiaProfileRead::is_customized)
                .collect()
        } else {
            Vec::new()
        };
        Ok(NvidiaSnapshot {
            driver_version: st.driver_version.clone(),
            base,
            global,
            lookups,
            defaults,
            customized: changed,
        })
    }

    fn effective(st: &FakeNvidiaState, app: &str, setting: u32) -> Option<NvidiaSettingValue> {
        let snap = Self::build_snapshot(st, &[app.to_owned()], &[setting], false).ok()?;
        let lookup = snap
            .lookups
            .iter()
            .find(|l| l.program().eq_ignore_ascii_case(app))?;
        let own = match lookup {
            NvidiaLookup::Established { profile, .. } | NvidiaLookup::Candidate { profile, .. } => {
                Some(profile)
            }
            NvidiaLookup::Unlisted { .. } => None,
            NvidiaLookup::Ambiguous { .. } => return None,
        };
        let mut chain: Vec<(&NvidiaSnapshotProfile, NvidiaSettingSource)> = Vec::new();
        if let Some(p) = own
            && p.name != snap.global.name
            && p.name != snap.base.name
        {
            chain.push((p, NvidiaSettingSource::Profile));
        }
        chain.push((&snap.global, NvidiaSettingSource::Global));
        if snap.global.name != snap.base.name {
            chain.push((&snap.base, NvidiaSettingSource::Base));
        }
        for (profile, source) in chain {
            if let Some(stored) = profile.settings.iter().find(|s| s.id == setting)
                && let NvidiaTypedValue::Dword(value) = stored.value
            {
                return Some(NvidiaSettingValue {
                    value,
                    source,
                    user_value: stored.user_value,
                });
            }
        }
        if let Some(NvidiaTypedValue::Dword(value)) = snap.defaults.get(&setting) {
            return Some(NvidiaSettingValue {
                value: *value,
                source: NvidiaSettingSource::Default,
                user_value: false,
            });
        }
        None
    }
}

impl NvidiaProfiles for FakeNvidia {
    fn is_available(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .available
    }

    fn read_app(&self, app: &str, setting: u32) -> PlatformResult<NvidiaAppSetting> {
        let hook = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reading_app
            .clone();
        if let Some(cb) = hook {
            cb(app)?;
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (_, target) = Self::dedicated(&st, app)?;
        let effective = Self::effective(&st, app, setting);
        Ok(NvidiaAppSetting { target, effective })
    }

    fn update_app(
        &self,
        app: &str,
        setting: u32,
        target: &crate::model::NvidiaAppTarget,
        expected: Option<u32>,
        value: Option<u32>,
        restoring: bool,
        before_write: &mut dyn FnMut() -> PlatformResult<()>,
    ) -> PlatformResult<()> {
        let open_hook = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_opening
            .clone();
        if let Some(cb) = open_hook {
            cb();
        }
        let (idx, write_hook) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let (idx, current_target) = Self::dedicated(&st, app)?;
            let current = NvidiaAppSetting {
                target: current_target,
                effective: Self::effective(&st, app, setting),
            };
            if !NvidiaAppSafety::needs_write(app, &current, target, expected, value, restoring)? {
                return Ok(());
            }
            (idx, st.writing.clone())
        };

        before_write().map_err(|err| match err {
            PlatformError::NvidiaProfileRefused(_) => err,
            other => PlatformError::nvidia_profile_refused(other.to_string()),
        })?;
        if let Some(cb) = write_hook {
            cb();
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(profile) = st.profiles.get_mut(idx) {
            match value {
                Some(number) => {
                    profile.user.insert(setting, number);
                }
                None => {
                    profile.user.remove(&setting);
                }
            }
        }
        Ok(())
    }

    fn snapshot(
        &self,
        programs: &[String],
        settings: &[u32],
        customized: bool,
    ) -> PlatformResult<NvidiaSnapshot> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.snapshots += 1;
        Self::build_snapshot(&st, programs, settings, customized)
    }
}

// ---------------------------------------------------------------------------
// 16. FakeDisplays & FakeShell
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeDisplays {
    screens: Mutex<Vec<ActiveDisplay>>,
}

impl FakeDisplays {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(
        &self,
        name: &str,
        width: u32,
        height: u32,
        hz: u32,
        rates: &[u32],
        virtual_display: bool,
    ) -> ActiveDisplay {
        let mut st = self.screens.lock().unwrap_or_else(|e| e.into_inner());
        let display = ActiveDisplay {
            id: format!(r"\\?\DISPLAY#{}#1", name.replace(' ', "_")),
            device: format!(r"\\.\DISPLAY{}", st.len() + 1),
            name: name.to_owned(),
            r#virtual: virtual_display,
            width,
            height,
            hz,
            rates: rates.to_vec(),
        };
        st.push(display.clone());
        display
    }

    pub fn screen_count(&self) -> usize {
        self.screens.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn dump(&self) -> Vec<String> {
        let st = self.screens.lock().unwrap_or_else(|e| e.into_inner());
        st.iter()
            .map(|d| {
                format!(
                    "display {} {} {}x{} {} Hz",
                    d.id, d.device, d.width, d.height, d.hz
                )
            })
            .collect()
    }
}

impl Displays for FakeDisplays {
    fn list(&self) -> PlatformResult<Vec<ActiveDisplay>> {
        Ok(self
            .screens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn set_refresh_rate(&self, display: &ActiveDisplay, hz: u32) -> PlatformResult<()> {
        let mut st = self.screens.lock().unwrap_or_else(|e| e.into_inner());
        let screen = st
            .iter_mut()
            .find(|d| {
                d.id.eq_ignore_ascii_case(&display.id)
                    && d.device.eq_ignore_ascii_case(&display.device)
            })
            .ok_or_else(|| {
                PlatformError::other(format!("{} isn't on the desktop.", display.name))
            })?;
        if !screen.rates.contains(&hz) {
            return Err(PlatformError::other(format!(
                "{} doesn't offer {hz} Hz at {}x{}.",
                display.name, screen.width, screen.height
            )));
        }
        screen.hz = hz;
        Ok(())
    }
}

struct FakeShellState {
    outcome: ShellRestart,
    failure: Option<String>,
    restarts: usize,
}

pub struct FakeShell {
    state: Mutex<FakeShellState>,
}

impl Default for FakeShell {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeShell {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeShellState {
                outcome: ShellRestart::Restarted,
                failure: None,
                restarts: 0,
            }),
        }
    }

    pub fn set_outcome(&self, outcome: ShellRestart) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).outcome = outcome;
    }

    pub fn set_failure(&self, failure: Option<String>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).failure = failure;
    }

    pub fn restarts(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .restarts
    }
}

impl Shell for FakeShell {
    fn restart_explorer(&self) -> PlatformResult<ShellRestart> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.restarts += 1;
        if let Some(ref f) = st.failure {
            return Err(PlatformError::other(f.clone()));
        }
        Ok(st.outcome)
    }
}

// ---------------------------------------------------------------------------
// 17. FakeScanSources
// ---------------------------------------------------------------------------

struct FakeScanSourcesState {
    mitigations: BTreeMap<String, String>,
    auto_tuning: BTreeMap<String, String>,
    boot: Vec<BootElement>,
    tpm_state: Option<TpmInfo>,
    driver_list: Vec<DriverInfo>,
    service_list: Vec<ServiceInfo>,
    signed_by_windows: BTreeSet<String>,
    signature_checks: Vec<Vec<String>>,
    filters: Vec<DeviceFilter>,
    network: Vec<NetworkComponent>,
    adapter: Option<AdapterBindings>,
    screens: Vec<DisplayInfo>,
    memory_integrity: Option<bool>,
    started: UtcTime,
    written: BTreeMap<String, Option<UtcTime>>,
    mitigations_failure: Option<PlatformError>,
    boot_failure: Option<PlatformError>,
    services_failure: Option<PlatformError>,
    boot_reads: usize,
}

pub struct FakeScanSources {
    state: Mutex<FakeScanSourcesState>,
}

impl Default for FakeScanSources {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeScanSources {
    #[allow(clippy::too_many_arguments)]
    pub fn driver(
        name: &str,
        owner: Option<&str>,
        company: Option<&str>,
        running: bool,
        file_exists: bool,
        version: Option<&str>,
        start: &str,
        file: Option<&str>,
    ) -> DriverInfo {
        let owners = match owner {
            Some(o) => vec![DriverOwner {
                inf: o.trim_start_matches('-').to_owned(),
                installed: !o.starts_with('-'),
            }],
            None => Vec::new(),
        };
        DriverInfo {
            name: name.to_owned(),
            display_name: name.to_owned(),
            file: file
                .map(str::to_owned)
                .unwrap_or_else(|| format!(r"C:\Windows\System32\drivers\{name}.sys")),
            file_exists,
            company: company.map(str::to_owned),
            version: version.map(str::to_owned),
            running,
            start: start.to_owned(),
            owners,
        }
    }

    pub fn new() -> Self {
        let mitigations = [
            ("Cfg.Enable", "NOTSET"),
            ("Dep.Enable", "NOTSET"),
            ("Aslr.BottomUp", "NOTSET"),
            ("Aslr.HighEntropy", "NOTSET"),
            ("Sehop.Enable", "NOTSET"),
            ("Heap.TerminateOnError", "NOTSET"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

        let auto_tuning = [
            ("Internet", "Normal"),
            ("InternetCustom", "Normal"),
            ("Datacenter", "Normal"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

        Self {
            state: Mutex::new(FakeScanSourcesState {
                mitigations,
                auto_tuning,
                boot: vec![BootElement {
                    element_type: HYPERVISOR_LAUNCH_TYPE,
                    boolean: None,
                    integer: Some(1),
                }],
                tpm_state: Some(TpmInfo {
                    spec_version: "2.0, 0, 1.59".to_owned(),
                    enabled: true,
                    activated: true,
                }),
                driver_list: vec![
                    Self::driver(
                        "ACPI",
                        Some("acpi.inf"),
                        Some("Microsoft Corporation"),
                        true,
                        true,
                        Some("1.0.0.0"),
                        "Boot",
                        None,
                    ),
                    Self::driver(
                        "mouclass",
                        Some("msmouse.inf"),
                        Some("Microsoft Corporation"),
                        true,
                        true,
                        Some("1.0.0.0"),
                        "Manual",
                        None,
                    ),
                ],
                service_list: Vec::new(),
                signed_by_windows: BTreeSet::new(),
                signature_checks: Vec::new(),
                filters: vec![DeviceFilter {
                    device: "every mouse".to_owned(),
                    service: "mouclass".to_owned(),
                    upper: true,
                }],
                network: vec![
                    NetworkComponent {
                        id: "ms_tcpip".to_owned(),
                        inf: Some("nettcpip.inf".to_owned()),
                        service: Some("Tcpip".to_owned()),
                    },
                    NetworkComponent {
                        id: "ms_pacer".to_owned(),
                        inf: Some("netpacer.inf".to_owned()),
                        service: Some("Psched".to_owned()),
                    },
                ],
                adapter: Some(AdapterBindings {
                    name: "Ethernet".to_owned(),
                    description: "Realtek Gaming GbE Family Controller".to_owned(),
                    bindings: vec![
                        NetworkBinding {
                            component_id: "ms_tcpip".to_owned(),
                            display_name: "Internet Protocol Version 4 (TCP/IPv4)".to_owned(),
                            kind: "Transport".to_owned(),
                            enabled: true,
                        },
                        NetworkBinding {
                            component_id: "ms_pacer".to_owned(),
                            display_name: "QoS Packet Scheduler".to_owned(),
                            kind: "Filter".to_owned(),
                            enabled: true,
                        },
                    ],
                }),
                screens: vec![DisplayInfo {
                    name: "LG ULTRAGEAR".to_owned(),
                    device: r"\\.\DISPLAY1".to_owned(),
                    connection: "DisplayPort".to_owned(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 240.0,
                    max_refresh_hz: 240,
                    native_width: 0,
                    native_height: 0,
                    primary: false,
                }],
                memory_integrity: Some(false),
                started: UtcTime::from_ymdhms_nanos(2026, 10, 28, 10, 0, 0, 0).unwrap(),
                written: BTreeMap::new(),
                mitigations_failure: None,
                boot_failure: None,
                services_failure: None,
                boot_reads: 0,
            }),
        }
    }

    pub fn set_mitigation(&self, key: &str, val: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mitigations
            .insert(key.to_owned(), val.to_owned());
    }

    pub fn set_auto_tuning(&self, key: &str, val: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .auto_tuning
            .insert(key.to_owned(), val.to_owned());
    }

    pub fn add_driver(&self, driver: DriverInfo) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .driver_list
            .push(driver);
    }

    pub fn add_service(&self, svc: ServiceInfo) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .service_list
            .push(svc);
    }

    pub fn set_memory_integrity(&self, running: Option<bool>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .memory_integrity = running;
    }

    pub fn boot_reads(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .boot_reads
    }
}

impl ScanSources for FakeScanSources {
    fn system_mitigations(&self) -> PlatformResult<BTreeMap<String, String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref f) = st.mitigations_failure {
            return Err(f.clone());
        }
        Ok(st.mitigations.clone())
    }

    fn tcp_auto_tuning(&self) -> PlatformResult<BTreeMap<String, String>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .auto_tuning
            .clone())
    }

    fn boot_elements(&self, types: &[u32]) -> PlatformResult<Vec<BootElement>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.boot_reads += 1;
        if let Some(ref f) = st.boot_failure {
            return Err(f.clone());
        }
        Ok(st
            .boot
            .iter()
            .filter(|e| types.contains(&e.element_type))
            .cloned()
            .collect())
    }

    fn tpm(&self) -> PlatformResult<Option<TpmInfo>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tpm_state
            .clone())
    }

    fn drivers(&self) -> PlatformResult<Vec<DriverInfo>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .driver_list
            .clone())
    }

    fn services(&self) -> PlatformResult<Vec<ServiceInfo>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref f) = st.services_failure {
            return Err(f.clone());
        }
        Ok(st.service_list.clone())
    }

    fn windows_signed(&self, files: &[String]) -> PlatformResult<BTreeSet<String>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.signature_checks.push(files.to_vec());
        Ok(files
            .iter()
            .filter(|f| st.signed_by_windows.contains(&f.to_ascii_lowercase()))
            .cloned()
            .collect())
    }

    fn input_filters(&self) -> PlatformResult<Vec<DeviceFilter>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .filters
            .clone())
    }

    fn network_components(&self) -> PlatformResult<Vec<NetworkComponent>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .network
            .clone())
    }

    fn internet_adapter_bindings(&self) -> PlatformResult<Option<AdapterBindings>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .adapter
            .clone())
    }

    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screens
            .clone())
    }

    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .memory_integrity)
    }

    fn last_boot(&self) -> PlatformResult<UtcTime> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).started)
    }

    fn key_written(&self, path: &str) -> PlatformResult<Option<UtcTime>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = st.written.get(&path.to_ascii_lowercase()) {
            return Ok(*at);
        }
        Ok(Some(st.started - Duration::from_secs(86_400)))
    }
}

// ---------------------------------------------------------------------------
// 18. FakeChecklistSources
// ---------------------------------------------------------------------------

struct FakeChecklistSourcesState {
    firmware: FirmwareInfo,
    boot: BootFirmware,
    tables: BTreeSet<String>,
    table_bytes: BTreeMap<String, Vec<u8>>,
    tpm: Option<i32>,
    modules: Vec<MemoryModule>,
    cpu: ProcessorInfo,
    power: Vec<CpuPowerInfo>,
    screens: Vec<DisplayInfo>,
    refresh_rates: BTreeMap<String, DisplayRefreshRates>,
    adapters: Vec<GpuMemory>,
    nvidia_state: Option<NvidiaDisplayInfo>,
    driver: Option<NvidiaDriverInfo>,
    installed: Vec<InstalledProgram>,
    route: Option<NetworkLink>,
    events: Vec<LoggedEvent>,
    now: UtcTime,
    failures: BTreeMap<String, PlatformError>,
}

pub struct FakeChecklistSources {
    state: Mutex<FakeChecklistSourcesState>,
}

impl Default for FakeChecklistSources {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeChecklistSources {
    pub const MIB: u64 = 1u64 << 20;
    pub const GPU: &'static str = r"PCI\VEN_10DE&DEV_2786&SUBSYS_51361462&REV_A1\4&00000000&0&0001";

    /// A FADT table long enough to hold `IAPC_BOOT_ARCH` at offset 109.
    pub fn fadt(boot_architecture: u16) -> Vec<u8> {
        let mut table = vec![0u8; 276];
        table[..4].copy_from_slice(b"FACP");
        table[109..111].copy_from_slice(&boot_architecture.to_le_bytes());
        table
    }

    pub fn new() -> Self {
        let tables: BTreeSet<String> = ["FACP", "APIC", "IVRS", "HPET", "TPM2", "WPBT"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut table_bytes = BTreeMap::new();
        table_bytes.insert("FACP".to_owned(), Self::fadt(0x0001));

        let mut refresh_rates = BTreeMap::new();
        refresh_rates.insert(
            r"\\.\display1".to_owned(),
            DisplayRefreshRates {
                current_hz: 240,
                max_hz: 240,
            },
        );

        Self {
            state: Mutex::new(FakeChecklistSourcesState {
                firmware: FirmwareInfo {
                    bios_version: Some("F19".to_owned()),
                    bios_date: DateOnly::new(2024, 3, 22),
                    board_maker: Some("Gigabyte Technology Co., Ltd.".to_owned()),
                    board_product: Some("B550M AORUS ELITE".to_owned()),
                },
                boot: BootFirmware::Uefi,
                tables,
                table_bytes,
                tpm: Some(2),
                modules: vec![
                    MemoryModule { bytes: 8u64 << 30 },
                    MemoryModule { bytes: 8u64 << 30 },
                ],
                cpu: ProcessorInfo {
                    name: "AMD Ryzen 7 5800X3D 8-Core Processor".to_owned(),
                    cores: 8,
                    logical_processors: 8,
                    virtualization_enabled: Some(true),
                    hypervisor_present: true,
                    virtual_machine: false,
                    virtualization_supported: Some(true),
                },
                power: (0..8)
                    .map(|cpu| CpuPowerInfo {
                        cpu,
                        idle_states: 2,
                        cppc: true,
                    })
                    .collect(),
                screens: vec![DisplayInfo {
                    name: "Test Display".to_owned(),
                    device: r"\\.\DISPLAY1".to_owned(),
                    connection: "DisplayPort".to_owned(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 240.001,
                    max_refresh_hz: 240,
                    native_width: 1920,
                    native_height: 1080,
                    primary: true,
                }],
                refresh_rates,
                adapters: vec![GpuMemory {
                    name: "NVIDIA GeForce RTX 4070".to_owned(),
                    dedicated_bytes: 12_010 * Self::MIB,
                }],
                nvidia_state: Some(NvidiaDisplayInfo {
                    vrr_possible: false,
                    vrr_requested: false,
                }),
                driver: Some(NvidiaDriverInfo {
                    version: "610.88".to_owned(),
                    branch: "r610_85".to_owned(),
                }),
                installed: vec![
                    InstalledProgram {
                        key: "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.Driver".to_owned(),
                        name: Some("NVIDIA Graphics Driver 610.88".to_owned()),
                        version: Some("610.88".to_owned()),
                    },
                    InstalledProgram {
                        key: "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp".to_owned(),
                        name: Some("NVIDIA App 11.0.8.299".to_owned()),
                        version: Some("11.0.8.299".to_owned()),
                    },
                    InstalledProgram {
                        key: "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.PhysX".to_owned(),
                        name: Some("NVIDIA PhysX System Software 9.26.0703".to_owned()),
                        version: Some("9.26.0703".to_owned()),
                    },
                ],
                route: Some(NetworkLink {
                    name: "Ethernet".to_owned(),
                    description: "Realtek Gaming GbE Family Controller".to_owned(),
                    medium: 14,
                    hardware: true,
                    connected: true,
                    receive_bits_per_second: 1_000_000_000,
                    transmit_bits_per_second: 1_000_000_000,
                    duplex: LinkDuplex::Full,
                    counters: Some(LinkCounters {
                        receive_errors: 0,
                        send_errors: 0,
                        received: 3_000_000,
                        sent: 2_000_000,
                    }),
                }),
                events: Vec::new(),
                now: UtcTime::from_ymdhms_nanos(2026, 10, 27, 20, 0, 0, 0).unwrap(),
                failures: BTreeMap::new(),
            }),
        }
    }

    pub fn set_failure(&self, method: &str, err: PlatformError) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failures
            .insert(method.to_owned(), err);
    }

    pub fn set_firmware(&self, firmware: FirmwareInfo) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .firmware = firmware;
    }

    pub fn set_tpm(&self, tpm: Option<i32>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tpm = tpm;
    }

    pub fn add_event(&self, event: LoggedEvent) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .events
            .push(event);
    }

    fn read<T>(st: &FakeChecklistSourcesState, method: &str, value: T) -> PlatformResult<T> {
        if let Some(err) = st.failures.get(method) {
            return Err(err.clone());
        }
        Ok(value)
    }
}

impl ChecklistSources for FakeChecklistSources {
    fn firmware(&self) -> PlatformResult<FirmwareInfo> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "Firmware", st.firmware.clone())
    }

    fn boot_firmware(&self) -> PlatformResult<BootFirmware> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "BootFirmware", st.boot)
    }

    fn acpi_tables(&self) -> PlatformResult<BTreeSet<String>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "AcpiTables", st.tables.clone())
    }

    fn acpi_table(&self, signature: &str) -> PlatformResult<Option<Vec<u8>>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let val = if st.tables.contains(signature) {
            st.table_bytes.get(signature).cloned()
        } else {
            None
        };
        Self::read(&st, "AcpiTable", val)
    }

    fn tpm_version(&self) -> PlatformResult<Option<i32>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "TpmVersion", st.tpm)
    }

    fn memory(&self) -> PlatformResult<Vec<MemoryModule>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "Memory", st.modules.clone())
    }

    fn processor(&self) -> PlatformResult<ProcessorInfo> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "Processor", st.cpu.clone())
    }

    fn processor_power(&self) -> PlatformResult<Vec<CpuPowerInfo>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "ProcessorPower", st.power.clone())
    }

    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "Displays", st.screens.clone())
    }

    fn desktop_display(&self) -> PlatformResult<Option<ChecklistDisplay>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let primaries: Vec<&DisplayInfo> =
            st.screens.iter().filter(|s| s.primary).take(2).collect();
        let display = if primaries.len() == 1
            && !primaries[0].is_virtual()
            && st
                .screens
                .iter()
                .filter(|s| s.device.eq_ignore_ascii_case(&primaries[0].device))
                .count()
                == 1
        {
            let s = primaries[0];
            Some(ChecklistDisplay {
                device: s.device.clone(),
                name: Some(s.name.clone()),
                connection: s.connection.clone(),
                width: s.width.max(0) as u32,
                height: s.height.max(0) as u32,
                native_width: s.native_width.max(0) as u32,
                native_height: s.native_height.max(0) as u32,
            })
        } else {
            None
        };
        Self::read(&st, "DesktopDisplay", display)
    }

    fn display_refresh(&self, device: &str) -> PlatformResult<Option<DisplayRefreshRates>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let unique = st
            .screens
            .iter()
            .filter(|s| s.device.eq_ignore_ascii_case(device))
            .count()
            == 1;
        let val = if unique {
            st.refresh_rates.get(&device.to_ascii_lowercase()).copied()
        } else {
            None
        };
        Self::read(&st, "DisplayRefresh", val)
    }

    fn graphics_adapters(&self) -> PlatformResult<Vec<GpuMemory>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "GraphicsAdapters", st.adapters.clone())
    }

    fn nvidia_display(&self, device: &str) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let val = if st.screens.iter().any(|s| s.device == device) {
            st.nvidia_state
        } else {
            None
        };
        Self::read(&st, "NvidiaDisplay", val)
    }

    fn nvidia_driver(&self) -> PlatformResult<Option<NvidiaDriverInfo>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "NvidiaDriver", st.driver.clone())
    }

    fn programs(&self) -> PlatformResult<Vec<InstalledProgram>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "Programs", st.installed.clone())
    }

    fn default_route(&self) -> PlatformResult<Option<NetworkLink>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::read(&st, "DefaultRoute", st.route.clone())
    }

    fn system_events(
        &self,
        provider: &str,
        ids: &[i32],
        within: Duration,
    ) -> PlatformResult<Vec<LoggedEvent>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<LoggedEvent> = st
            .events
            .iter()
            .filter(|e| {
                e.provider == provider
                    && (ids.is_empty() || ids.contains(&e.id))
                    && st
                        .now
                        .duration_since(e.time)
                        .is_some_and(|elapsed| elapsed <= within)
            })
            .cloned()
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.time));
        Self::read(&st, "SystemEvents", out)
    }
}

// ---------------------------------------------------------------------------
// 19. FakeBootInfo, FakeConsoleUser, FakeProcessEvents, FakeSessionPlatform
// ---------------------------------------------------------------------------

struct FakeBootInfoState {
    last_boot_up_time: UtcTime,
    build: OsBuild,
    fast_startup_enabled: bool,
}

pub struct FakeBootInfo {
    state: Mutex<FakeBootInfoState>,
}

impl Default for FakeBootInfo {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBootInfo {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeBootInfoState {
                last_boot_up_time: UtcTime::from_ymdhms_nanos(2026, 10, 30, 8, 0, 0, 0).unwrap(),
                build: OsBuild {
                    current_build: 26300,
                    ubr: 9711,
                },
                fast_startup_enabled: false,
            }),
        }
    }

    pub fn set_last_boot_up_time(&self, t: UtcTime) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_boot_up_time = t;
    }

    pub fn set_build(&self, build: OsBuild) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).build = build;
    }

    pub fn set_fast_startup_enabled(&self, enabled: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fast_startup_enabled = enabled;
    }
}

impl BootInfo for FakeBootInfo {
    fn last_boot_up_time(&self) -> PlatformResult<UtcTime> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_boot_up_time)
    }

    fn build(&self) -> PlatformResult<OsBuild> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).build)
    }

    fn fast_startup_enabled(&self) -> PlatformResult<bool> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fast_startup_enabled)
    }
}

struct FakeConsoleUserState {
    console: Option<u32>,
    users: BTreeMap<u32, String>,
    signed_in: Vec<u32>,
}

pub struct FakeConsoleUser {
    state: Mutex<FakeConsoleUserState>,
}

impl Default for FakeConsoleUser {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeConsoleUser {
    pub const USER_SID: &'static str = "S-1-5-21-1000-1000-1000-1001";

    pub fn new() -> Self {
        let mut users = BTreeMap::new();
        users.insert(1, Self::USER_SID.to_owned());
        Self {
            state: Mutex::new(FakeConsoleUserState {
                console: Some(1),
                users,
                signed_in: vec![1],
            }),
        }
    }
}

impl ConsoleUser for FakeConsoleUser {
    fn console_session_id(&self) -> PlatformResult<Option<u32>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).console)
    }

    fn user_sid(&self, session_id: u32) -> PlatformResult<Option<String>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .get(&session_id)
            .cloned())
    }

    fn signed_in_sessions(&self) -> PlatformResult<Vec<u32>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .signed_in
            .clone())
    }
}

#[derive(Default)]
pub struct FakeProcessEvents {
    running: Mutex<Vec<RunningProcess>>,
}

impl FakeProcessEvents {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&self, exe: &str, pid: u32, session_id: u32, at: UtcTime) -> ProcessEvent {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(RunningProcess {
                name: exe.to_owned(),
                pid,
            });
        ProcessEvent {
            name: exe.to_owned(),
            pid,
            session_id,
            at,
        }
    }

    pub fn stop(&self, exe: &str, pid: u32, session_id: u32, at: UtcTime) -> ProcessEvent {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| p.pid != pid);
        ProcessEvent {
            name: exe.to_owned(),
            pid,
            session_id,
            at,
        }
    }
}

impl ProcessEvents for FakeProcessEvents {
    fn watch(&self, _exes: &[String]) -> PlatformResult<()> {
        Ok(())
    }

    fn unwatch(&self) -> PlatformResult<()> {
        Ok(())
    }

    fn snapshot(&self, exes: &BTreeSet<String>) -> PlatformResult<Vec<RunningProcess>> {
        let wanted: BTreeSet<String> = exes.iter().map(|s| s.to_ascii_lowercase()).collect();
        let st = self.running.lock().unwrap_or_else(|e| e.into_inner());
        Ok(st
            .iter()
            .filter(|p| wanted.contains(&p.name.to_ascii_lowercase()))
            .cloned()
            .collect())
    }
}

#[derive(Clone)]
pub struct FakeSessionPlatform {
    pub processes: Arc<FakeProcessEvents>,
    pub boot: Arc<FakeBootInfo>,
    pub console: Arc<FakeConsoleUser>,
}

impl Default for FakeSessionPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSessionPlatform {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(FakeProcessEvents::new()),
            boot: Arc::new(FakeBootInfo::new()),
            console: Arc::new(FakeConsoleUser::new()),
        }
    }

    pub fn context(&self) -> SessionPlatform {
        SessionPlatform {
            processes: Arc::clone(&self.processes) as Arc<dyn ProcessEvents>,
            boot: Arc::clone(&self.boot) as Arc<dyn BootInfo>,
            console: Arc::clone(&self.console) as Arc<dyn ConsoleUser>,
        }
    }
}

// ---------------------------------------------------------------------------
// 20. FakeSystemReader
// ---------------------------------------------------------------------------

struct FakeSystemReaderState {
    os: OsInfo,
    gpus: Vec<GpuInfo>,
    memory_integrity_running: Option<bool>,
    machine_name: String,
    current_user: String,
    current_user_sid: Option<String>,
}

pub struct FakeSystemReader {
    state: Mutex<FakeSystemReaderState>,
}

impl Default for FakeSystemReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSystemReader {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(FakeSystemReaderState {
                os: OsInfo {
                    caption: "Windows 11 Pro".to_owned(),
                    display_version: Some("25H2".to_owned()),
                    build: Some("26200.7019".to_owned()),
                },
                gpus: vec![GpuInfo {
                    name: "NVIDIA GeForce RTX 4070".to_owned(),
                    driver: Some("32.0.16.1088".to_owned()),
                    instance_id: FakeChecklistSources::GPU.to_owned(),
                }],
                memory_integrity_running: Some(true),
                machine_name: "TEST-PC".to_owned(),
                current_user: "test-user".to_owned(),
                current_user_sid: Some(FakeConsoleUser::USER_SID.to_owned()),
            }),
        }
    }

    pub fn set_os(&self, os: OsInfo) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).os = os;
    }

    pub fn set_gpus(&self, gpus: Vec<GpuInfo>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).gpus = gpus;
    }

    pub fn set_memory_integrity_running(&self, running: Option<bool>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .memory_integrity_running = running;
    }
}

impl SystemReader for FakeSystemReader {
    fn os_info(&self) -> PlatformResult<OsInfo> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .os
            .clone())
    }

    fn gpus(&self) -> PlatformResult<Vec<GpuInfo>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gpus
            .clone())
    }

    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .memory_integrity_running)
    }

    fn machine_name(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .machine_name
            .clone()
    }

    fn current_user(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_user
            .clone()
    }

    fn current_user_sid(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_user_sid
            .clone()
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn parse_ver4(version: &str) -> (u32, u32, u32, u32) {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// Case-insensitive glob matching where `*` matches one or more non-backslash characters (`[^\\]+`).
fn matches_ini_glob(pattern: &str, text: &str) -> bool {
    let p = pattern.to_ascii_lowercase();
    let t = text.to_ascii_lowercase();
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == t;
    }
    matches_ini_segments(&parts, &t)
}

fn matches_ini_segments(segments: &[&str], text: &str) -> bool {
    let first = segments[0];
    let Some(rest) = text.strip_prefix(first) else {
        return false;
    };
    if segments.len() == 1 {
        return rest.is_empty();
    }
    let next_seg = segments[1];
    // `*` matches 1+ non-backslash chars.
    for (idx, ch) in rest.char_indices() {
        if ch == '\\' {
            break;
        }
        let after_star = &rest[idx + ch.len_utf8()..];
        if after_star.starts_with(next_seg) && matches_ini_segments(&segments[1..], after_star) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_install_seeds_catalog_and_dump_is_deterministic() {
        let catalog = TweakCatalog::load_embedded().expect("embedded catalog");
        let a = FakePlatform::fresh_install(&catalog);
        let b = FakePlatform::fresh_install(&catalog);
        let dump_a = a.dump();
        let dump_b = b.dump();
        assert_eq!(dump_a, dump_b);
        assert!(dump_a.contains("pointer mouse=6,10,1 speed=6"));
        assert!(dump_a.contains("power active 381b4222-f694-41f0-9685-ff5bb260df2e"));
        assert!(dump_a.contains(r"defender exclusion D:\Builds"));
        assert!(dump_a.contains("display "));
    }

    #[test]
    fn fake_sources_and_system_reader_return_defaults() {
        let scan = FakeScanSources::new();
        assert!(scan.tpm().unwrap().unwrap().enabled);
        assert_eq!(scan.drivers().unwrap().len(), 2);

        let checklist = FakeChecklistSources::new();
        assert_eq!(checklist.tpm_version().unwrap(), Some(2));
        assert!(checklist.desktop_display().unwrap().is_some());

        let boot = FakeBootInfo::new();
        assert_eq!(boot.build().unwrap().current_build, 26300);

        let sys = FakeSystemReader::new();
        assert_eq!(sys.os_info().unwrap().caption, "Windows 11 Pro");
        assert_eq!(sys.gpus().unwrap().len(), 1);
    }
}
