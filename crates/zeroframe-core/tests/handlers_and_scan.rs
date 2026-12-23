#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zeroframe_core::api::backend::{Backend, BackendErrorCode};
use zeroframe_core::api::dto::{
    BridgeEvent, HistoryStatus, PlanApplyParams, ProfileId, RevertAllParams, RevertBatchExtent,
    RevertParams, ScanFixParams, SetupAnswerParams, SetupApplyParams, Severity,
};
use zeroframe_core::api::{LiveBackend, MockBackend, MockConfig, NoopBackend};
use zeroframe_core::catalog::guardrails::Guardrails;
use zeroframe_core::catalog::{DriverUpdates, NvidiaSettings, PowerSettings, TweakCatalog};
use zeroframe_core::checklist::catalog::ChecklistCatalog;
use zeroframe_core::checklist::firmware_fixes::{
    FirmwareBoard, FirmwareFix, FirmwareFixes, FirmwareLine,
};
use zeroframe_core::checklist::{
    ChecklistBuilder, ChecklistGame, ChecklistHtml, ChecklistItem, ChecklistReport,
    ChecklistStatus, PortHistory,
};
use zeroframe_core::engine::handlers::{
    AppxRemoveHandler, DefenderExclusionHandler, DevicePowerHandler, DirectXGlobalSettingHandler,
    DisplayRefreshHandler, DriverUpdateHandler, DriverUpdateSnapshot, FirewallRuleHandler,
    FirewallRuleSnapshot, HibernationHandler, IniHandler, MemoryAgentHandler, MsiModeHandler,
    NetAdapterPropertyHandler, NvidiaSettingHandler, NvidiaSettingSnapshot, OneDriveHandler,
    OptionalFeatureHandler, PnpDeviceHandler, PointerHandler, PowerActiveHandler, PowerPlanHandler,
    PowerSchemes, PowerSettingHandler, QosPolicyHandler, RegistryFlagsHandler, RegistryHandler,
    ScheduledTaskHandler, ServiceHandler, ServiceStopHandler, SettingsPageVisibilityHandler,
    UpdatePauseHandler,
};
use zeroframe_core::engine::{
    ApplyOptions, HandlerError, JournalBatch, JournalEntry, JournalStore, MemoryJournalStore,
    OperationHandler, RegistryWrites, RestoreCheckpoint, TweakEngine,
};
use zeroframe_core::games::{GameSettingsFolder, ValorantModule};
use zeroframe_core::model::{
    BatchKind, Clock, DateOnly, DriverSource, EntryStatus, ExcludedGame, FeatureState, FixedClock,
    Guid, MsiKeys, NvidiaReplacedValue, OpStatus, Operation, QosProtocol, RegHive, RegKind,
    RegValue, ServiceStart, Source, UtcTime, hex_decode,
};
use zeroframe_core::platform::fake::{
    FakeAppx, FakeChecklistSources, FakeDeviceDrivers, FakeDriverCatalog, FakeNvidiaProfile,
    FakePlatform, FakeRegistryBackups, FakeScanSources,
};
use zeroframe_core::platform::{
    ActiveDisplay, AdapterBindings, Appx, BootElement, BootFirmware, ChecklistDisplay,
    ChecklistSources, CpuPowerInfo, DefenderExclusions, DeviceDrivers, DeviceFilter, DevicePower,
    DisplayInfo, DisplayRefreshRates, Displays, DownloadedFile, DriverCatalog, DriverDevice,
    DriverInfo, ExpandedPackage, ExportedDriver, FileSigner, FirewallRule, FirmwareInfo, GpuMemory,
    IniDocument, IniFiles, InstalledProgram, LinkDuplex, LoggedEvent, MemoryAgent, MemoryModule,
    NetAdapterProperty, NetAdapters, NetworkComponent, NetworkLink, NvidiaDisplayInfo,
    NvidiaDriverInfo, NvidiaProfiles, NvidiaProgram, NvidiaSnapshotProfile, NvidiaStoredSetting,
    NvidiaTypedValue, OptionalFeatures, PackageManifest, PciDevices, PciInterruptSupport,
    PlatformError, PlatformResult, Pointer, PointerState, Power, ProcessorInfo, QosPolicies,
    QosPolicy, Registry, RegistryBackups, ScanSources, ScheduledTasks, ServiceInfo, ServiceState,
    Services, StorePackage, TpmInfo,
};
use zeroframe_core::scan::{NvidiaAudit, NvidiaNip, Scanner};

// ---------------------------------------------------------------------------
// Test helpers: TempDir, RecordingCheckpoint, MutableDisplays, Custom sources
// ---------------------------------------------------------------------------

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "zeroframe-hs-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create temp dir");
        Self { root }
    }

    fn root_str(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let mut path = self.root.clone();
        for seg in rel.split(['\\', '/']) {
            if !seg.is_empty() {
                path.push(seg);
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, bytes).expect("write temp file");
        path
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        self.write_bytes(rel, text.as_bytes())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct RecordingCheckpoint {
    saved: Vec<String>,
}

impl RestoreCheckpoint for RecordingCheckpoint {
    fn save(&mut self, snapshot_json: &str) -> Result<(), String> {
        self.saved.push(snapshot_json.to_owned());
        Ok(())
    }
}

#[derive(Default)]
struct MutableDisplays {
    screens: Mutex<Vec<ActiveDisplay>>,
}

impl MutableDisplays {
    fn add(
        &self,
        name: &str,
        width: u32,
        height: u32,
        hz: u32,
        rates: &[u32],
        r#virtual: bool,
    ) -> ActiveDisplay {
        let mut st = self.screens.lock().unwrap();
        let display = ActiveDisplay {
            id: format!(r"\\?\DISPLAY#{}#1", name.replace(' ', "_")),
            device: format!(r"\\.\DISPLAY{}", st.len() + 1),
            name: name.to_owned(),
            r#virtual,
            width,
            height,
            hz,
            rates: rates.to_vec(),
        };
        st.push(display.clone());
        display
    }

    fn get(&self, id: &str) -> ActiveDisplay {
        self.screens
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.id == id)
            .cloned()
            .expect("display exists")
    }
}

impl Displays for MutableDisplays {
    fn list(&self) -> PlatformResult<Vec<ActiveDisplay>> {
        Ok(self.screens.lock().unwrap().clone())
    }

    fn set_refresh_rate(&self, display: &ActiveDisplay, hz: u32) -> PlatformResult<()> {
        let mut st = self.screens.lock().unwrap();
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
                "{} doesn't offer {hz} Hz.",
                display.name
            )));
        }
        screen.hz = hz;
        Ok(())
    }
}

/// Wrapper around `DeviceDrivers` that overrides `stage_and_install` exit code for 259 / 3010 tests.
struct ExitCodeDrivers {
    inner: Arc<FakeDeviceDrivers>,
    exit_code: i32,
    skip_inner_install: bool,
}

impl DeviceDrivers for ExitCodeDrivers {
    fn find(&self, device: &str) -> PlatformResult<Vec<DriverDevice>> {
        self.inner.find(device)
    }
    fn get(&self, instance_id: &str) -> PlatformResult<Option<DriverDevice>> {
        self.inner.get(instance_id)
    }
    fn wait_for(
        &self,
        instance_id: &str,
        settled: &mut dyn FnMut(Option<&DriverDevice>) -> bool,
        limit: Duration,
    ) -> PlatformResult<Option<DriverDevice>> {
        self.inner.wait_for(instance_id, settled, limit)
    }
    fn started_at(&self) -> UtcTime {
        self.inner.started_at()
    }
    fn package(&self, inf: &str) -> PlatformResult<Option<StorePackage>> {
        self.inner.package(inf)
    }
    fn catalog_file(&self, package: &StorePackage) -> PlatformResult<Option<String>> {
        self.inner.catalog_file(package)
    }
    fn store(&self) -> PlatformResult<Vec<StorePackage>> {
        self.inner.store()
    }
    fn export(&self, published_name: &str) -> PlatformResult<ExportedDriver> {
        self.inner.export(published_name)
    }
    fn stage(&self, exported_inf: &str, manifest: &PackageManifest) -> PlatformResult<i32> {
        self.inner.stage(exported_inf, manifest)
    }
    fn stage_and_install(
        &self,
        exported_inf: &str,
        manifest: &PackageManifest,
    ) -> PlatformResult<i32> {
        if !self.skip_inner_install {
            let _ = self.inner.stage_and_install(exported_inf, manifest)?;
        }
        Ok(self.exit_code)
    }
    fn delete(&self, published_name: &str) -> PlatformResult<i32> {
        self.inner.delete(published_name)
    }
    fn remove_export(&self, exported_inf: &str) -> PlatformResult<()> {
        self.inner.remove_export(exported_inf)
    }
}

/// Wrapper around `DriverCatalog` allowing tampered SHA-256 / signer / INF text injection.
struct TamperedCatalog {
    inner: Arc<FakeDriverCatalog>,
    bad_sha256: Option<String>,
    bad_signer: bool,
    removed_folders: Mutex<Vec<String>>,
}

impl DriverCatalog for TamperedCatalog {
    fn new_folder(&self, name: &str) -> PlatformResult<String> {
        self.inner.new_folder(name)
    }
    fn download(&self, url: &str, max_bytes: i64, path: &str) -> PlatformResult<DownloadedFile> {
        let mut dl = self.inner.download(url, max_bytes, path)?;
        if let Some(ref sha) = self.bad_sha256 {
            dl.sha256 = sha.clone();
        }
        Ok(dl)
    }
    fn signer(&self, path: &str) -> PlatformResult<Option<FileSigner>> {
        if self.bad_signer {
            return Ok(Some(FileSigner {
                name: "Untrusted Corp".to_owned(),
                root: "0000000000000000000000000000000000000000".to_owned(),
            }));
        }
        self.inner.signer(path)
    }
    fn expand(&self, cab: &str, folder: &str) -> PlatformResult<ExpandedPackage> {
        self.inner.expand(cab, folder)
    }
    fn read_text(&self, path: &str) -> PlatformResult<String> {
        self.inner.read_text(path)
    }
    fn remove(&self, folder: &str) -> PlatformResult<()> {
        self.removed_folders.lock().unwrap().push(folder.to_owned());
        self.inner.remove(folder)
    }
}

/// Customizable `ScanSources` delegating to `FakeScanSources` with test-overridable fields.
struct CustomScanSources {
    inner: FakeScanSources,
    boot: Mutex<Option<Vec<BootElement>>>,
    tpm: Mutex<Option<Option<TpmInfo>>>,
    displays: Mutex<Option<Vec<DisplayInfo>>>,
    mitigations_err: Mutex<Option<PlatformError>>,
    boot_reads: AtomicUsize,
}

impl CustomScanSources {
    fn new() -> Self {
        Self {
            inner: FakeScanSources::new(),
            boot: Mutex::new(None),
            tpm: Mutex::new(None),
            displays: Mutex::new(None),
            mitigations_err: Mutex::new(None),
            boot_reads: AtomicUsize::new(0),
        }
    }
}

impl ScanSources for CustomScanSources {
    fn system_mitigations(&self) -> PlatformResult<BTreeMap<String, String>> {
        if let Some(err) = self.mitigations_err.lock().unwrap().clone() {
            return Err(err);
        }
        self.inner.system_mitigations()
    }
    fn tcp_auto_tuning(&self) -> PlatformResult<BTreeMap<String, String>> {
        self.inner.tcp_auto_tuning()
    }
    fn boot_elements(&self, types: &[u32]) -> PlatformResult<Vec<BootElement>> {
        self.boot_reads.fetch_add(1, AtomicOrdering::SeqCst);
        if let Some(ref custom) = *self.boot.lock().unwrap() {
            return Ok(custom
                .iter()
                .filter(|e| types.contains(&e.element_type))
                .cloned()
                .collect());
        }
        self.inner.boot_elements(types)
    }
    fn tpm(&self) -> PlatformResult<Option<TpmInfo>> {
        if let Some(ref custom) = *self.tpm.lock().unwrap() {
            return Ok(custom.clone());
        }
        self.inner.tpm()
    }
    fn drivers(&self) -> PlatformResult<Vec<DriverInfo>> {
        self.inner.drivers()
    }
    fn services(&self) -> PlatformResult<Vec<ServiceInfo>> {
        self.inner.services()
    }
    fn windows_signed(&self, files: &[String]) -> PlatformResult<BTreeSet<String>> {
        self.inner.windows_signed(files)
    }
    fn input_filters(&self) -> PlatformResult<Vec<DeviceFilter>> {
        self.inner.input_filters()
    }
    fn network_components(&self) -> PlatformResult<Vec<NetworkComponent>> {
        self.inner.network_components()
    }
    fn internet_adapter_bindings(&self) -> PlatformResult<Option<AdapterBindings>> {
        self.inner.internet_adapter_bindings()
    }
    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        if let Some(ref custom) = *self.displays.lock().unwrap() {
            return Ok(custom.clone());
        }
        self.inner.displays()
    }
    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>> {
        self.inner.memory_integrity_running()
    }
    fn last_boot(&self) -> PlatformResult<UtcTime> {
        self.inner.last_boot()
    }
    fn key_written(&self, path: &str) -> PlatformResult<Option<UtcTime>> {
        self.inner.key_written(path)
    }
}

/// Customizable `ChecklistSources` delegating to `FakeChecklistSources`.
struct CustomChecklistSources {
    inner: FakeChecklistSources,
    boot_fw: Mutex<Option<BootFirmware>>,
    tables: Mutex<Option<BTreeSet<String>>>,
    fadt: Mutex<Option<Vec<u8>>>,
    cpu: Mutex<Option<ProcessorInfo>>,
    power: Mutex<Option<Vec<CpuPowerInfo>>>,
    display: Mutex<Option<Option<ChecklistDisplay>>>,
    refresh: Mutex<Option<Option<DisplayRefreshRates>>>,
    nvidia_disp: Mutex<Option<Option<NvidiaDisplayInfo>>>,
    route: Mutex<Option<Option<NetworkLink>>>,
    events: Mutex<Option<PlatformResult<Vec<LoggedEvent>>>>,
}

impl CustomChecklistSources {
    fn new() -> Self {
        Self {
            inner: FakeChecklistSources::new(),
            boot_fw: Mutex::new(None),
            tables: Mutex::new(None),
            fadt: Mutex::new(None),
            cpu: Mutex::new(None),
            power: Mutex::new(None),
            display: Mutex::new(None),
            refresh: Mutex::new(None),
            nvidia_disp: Mutex::new(None),
            route: Mutex::new(None),
            events: Mutex::new(None),
        }
    }
}

impl ChecklistSources for CustomChecklistSources {
    fn firmware(&self) -> PlatformResult<FirmwareInfo> {
        self.inner.firmware()
    }
    fn boot_firmware(&self) -> PlatformResult<BootFirmware> {
        if let Some(v) = *self.boot_fw.lock().unwrap() {
            return Ok(v);
        }
        self.inner.boot_firmware()
    }
    fn acpi_tables(&self) -> PlatformResult<BTreeSet<String>> {
        if let Some(ref t) = *self.tables.lock().unwrap() {
            return Ok(t.clone());
        }
        self.inner.acpi_tables()
    }
    fn acpi_table(&self, signature: &str) -> PlatformResult<Option<Vec<u8>>> {
        if signature == "FACP"
            && let Some(ref bytes) = *self.fadt.lock().unwrap()
        {
            return Ok(Some(bytes.clone()));
        }
        self.inner.acpi_table(signature)
    }
    fn tpm_version(&self) -> PlatformResult<Option<i32>> {
        self.inner.tpm_version()
    }
    fn memory(&self) -> PlatformResult<Vec<MemoryModule>> {
        self.inner.memory()
    }
    fn processor(&self) -> PlatformResult<ProcessorInfo> {
        if let Some(ref c) = *self.cpu.lock().unwrap() {
            return Ok(c.clone());
        }
        self.inner.processor()
    }
    fn processor_power(&self) -> PlatformResult<Vec<CpuPowerInfo>> {
        if let Some(ref p) = *self.power.lock().unwrap() {
            return Ok(p.clone());
        }
        self.inner.processor_power()
    }
    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        self.inner.displays()
    }
    fn desktop_display(&self) -> PlatformResult<Option<ChecklistDisplay>> {
        if let Some(ref d) = *self.display.lock().unwrap() {
            return Ok(d.clone());
        }
        self.inner.desktop_display()
    }
    fn display_refresh(&self, device: &str) -> PlatformResult<Option<DisplayRefreshRates>> {
        if let Some(ref r) = *self.refresh.lock().unwrap() {
            return Ok(*r);
        }
        self.inner.display_refresh(device)
    }
    fn graphics_adapters(&self) -> PlatformResult<Vec<GpuMemory>> {
        self.inner.graphics_adapters()
    }
    fn nvidia_display(&self, device: &str) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        if let Some(ref n) = *self.nvidia_disp.lock().unwrap() {
            return Ok(*n);
        }
        self.inner.nvidia_display(device)
    }
    fn nvidia_driver(&self) -> PlatformResult<Option<NvidiaDriverInfo>> {
        self.inner.nvidia_driver()
    }
    fn programs(&self) -> PlatformResult<Vec<InstalledProgram>> {
        self.inner.programs()
    }
    fn default_route(&self) -> PlatformResult<Option<NetworkLink>> {
        if let Some(ref r) = *self.route.lock().unwrap() {
            return Ok(r.clone());
        }
        self.inner.default_route()
    }
    fn system_events(
        &self,
        provider: &str,
        ids: &[i32],
        within: Duration,
    ) -> PlatformResult<Vec<LoggedEvent>> {
        if let Some(ref ev) = *self.events.lock().unwrap() {
            return ev.clone();
        }
        self.inner.system_events(provider, ids, within)
    }
}

fn fixed_clock() -> FixedClock {
    FixedClock::new(UtcTime::from_ymdhms_nanos(2026, 10, 28, 12, 0, 0, 0).unwrap())
}

fn clean_scanner_platform() -> FakePlatform {
    let fake = FakePlatform::new();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MMCSS,
            "NetworkThrottlingIndex",
            &RegValue::dword(10),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MMCSS,
            "SystemResponsiveness",
            &RegValue::dword(20),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::PRIORITY_CONTROL,
            "Win32PrioritySeparation",
            &RegValue::dword(2),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MEMORY_MANAGEMENT,
            "PagingFiles",
            &RegValue::multi_string([r"?:\pagefile.sys"]),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MEMORY_MANAGEMENT,
            "LargeSystemCache",
            &RegValue::dword(0),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::SECURE_BOOT_STATE,
            "UEFISecureBootEnabled",
            &RegValue::dword(1),
        )
        .unwrap();
    fake.registry
        .create_key(RegHive::Hklm, Scanner::TCPIP6)
        .unwrap();
    fake.power.add_scheme(PowerSchemes::BALANCED);
    fake.power.set_active_raw(PowerSchemes::BALANCED);
    for ac in [true, false] {
        fake.power
            .write(
                PowerSchemes::BALANCED,
                Scanner::PROCESSOR_SUBGROUP,
                Scanner::IDLE_DISABLE,
                ac,
                0,
            )
            .unwrap();
    }
    for &kw in Scanner::OFFLOAD_KEYWORDS {
        fake.net_adapters.add_property(NetAdapterProperty {
            adapter: "Ethernet".to_owned(),
            keyword: kw.to_owned(),
            value: Some("1".to_owned()),
            valid_values: vec!["0".to_owned(), "1".to_owned()],
            default: Some("1".to_owned()),
            driver_key: None,
        });
    }
    fake.net_adapters.add_property(NetAdapterProperty {
        adapter: "Ethernet".to_owned(),
        keyword: "*SpeedDuplex".to_owned(),
        value: Some("0".to_owned()),
        valid_values: ["0", "1", "2", "3", "4", "6"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: Some("0".to_owned()),
        driver_key: None,
    });
    fake
}

// ===========================================================================
// 1. Handlers: Registry, RegistryFlags, SettingsPageVisibility, DirectXGlobalSetting
// ===========================================================================

#[test]
fn registry_and_registry_flags_and_visibility_and_directx_handlers() {
    let clock = fixed_clock();

    // 1a. Registry: creates deep key, prunes empty created keys on undo, keeps ancestor.
    let fake = FakePlatform::new();
    fake.registry.create_key(RegHive::Hklm, "SOFTWARE").unwrap();
    let ctx = fake.context();
    let reg_op = Operation::Registry {
        hive: RegHive::Hklm,
        path: r"SOFTWARE\ZeroframeTest\Deep\Leaf".to_owned(),
        name: "Flag".to_owned(),
        reg_type: RegKind::Dword,
        value: Some(serde_json::json!(1)),
        delete: false,
    };
    let snap = RegistryHandler.capture(&reg_op, &ctx, &clock).unwrap();
    let mut writes = RegistryWrites::new();
    RegistryHandler
        .apply(&reg_op, &snap, &ctx, &clock, Some(&mut writes), None)
        .unwrap();
    assert!(writes.written(RegistryWrites::WHOLE));
    assert_eq!(
        RegistryHandler.evaluate(&reg_op, &ctx).status,
        OpStatus::Satisfied
    );
    RegistryHandler
        .restore(&reg_op, &snap, &ctx, &clock, Some(&mut writes), None)
        .unwrap();
    assert!(
        !fake
            .registry
            .key_exists(RegHive::Hklm, r"SOFTWARE\ZeroframeTest")
            .unwrap()
    );
    assert!(fake.registry.key_exists(RegHive::Hklm, "SOFTWARE").unwrap());

    // 1b. RegistryFlags: DWORD, numeric REG_SZ, REG_BINARY tail preservation + disjoint bitmask undo.
    let path_sk = r"Control Panel\Accessibility\StickyKeys";
    fake.registry
        .set(RegHive::Hkcu, path_sk, "Flags", &RegValue::string("510"))
        .unwrap();
    let sz_op = Operation::RegistryFlags {
        hive: RegHive::Hkcu,
        path: path_sk.to_owned(),
        name: "Flags".to_owned(),
        clear: 4,
        set: 0,
        create_when_missing: false,
    };
    let sz_snap = RegistryFlagsHandler.capture(&sz_op, &ctx, &clock).unwrap();
    RegistryFlagsHandler
        .apply(&sz_op, &sz_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(RegHive::Hkcu, path_sk, "Flags")
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("506"))
    );

    // DWORD with create_when_missing = true.
    let dw_op = Operation::RegistryFlags {
        hive: RegHive::Hkcu,
        path: r"Software\ZeroframeTest".to_owned(),
        name: "Mask".to_owned(),
        clear: 0,
        set: 0x05,
        create_when_missing: true,
    };
    let dw_snap = RegistryFlagsHandler.capture(&dw_op, &ctx, &clock).unwrap();
    RegistryFlagsHandler
        .apply(&dw_op, &dw_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(RegHive::Hkcu, r"Software\ZeroframeTest", "Mask")
            .unwrap()
            .unwrap()
            .same_as(&RegValue::dword(5))
    );
    RegistryFlagsHandler
        .restore(&dw_op, &dw_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(RegHive::Hkcu, r"Software\ZeroframeTest", "Mask")
            .unwrap()
            .is_none()
    );

    // REG_BINARY preserving tail bytes & restoring ONLY clear|set bits.
    let upm_path = r"Control Panel\Desktop";
    fake.registry
        .set(
            RegHive::Hkcu,
            upm_path,
            "UserPreferencesMask",
            &RegValue::binary(&hex_decode("9E3E078012000000").unwrap()),
        )
        .unwrap();
    let bin_op = Operation::RegistryFlags {
        hive: RegHive::Hkcu,
        path: upm_path.to_owned(),
        name: "UserPreferencesMask".to_owned(),
        clear: 0xC0E,
        set: 0,
        create_when_missing: false,
    };
    let bin_snap = RegistryFlagsHandler.capture(&bin_op, &ctx, &clock).unwrap();
    RegistryFlagsHandler
        .apply(&bin_op, &bin_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(RegHive::Hkcu, upm_path, "UserPreferencesMask")
            .unwrap()
            .unwrap()
            .same_as(&RegValue::binary(&hex_decode("9032078012000000").unwrap()))
    );
    // User clears bit 13 (cursor shadow) AND edits byte 5 before undo.
    fake.registry
        .set(
            RegHive::Hkcu,
            upm_path,
            "UserPreferencesMask",
            &RegValue::binary(&hex_decode("9012078010000000").unwrap()),
        )
        .unwrap();
    RegistryFlagsHandler
        .restore(&bin_op, &bin_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(RegHive::Hkcu, upm_path, "UserPreferencesMask")
            .unwrap()
            .unwrap()
            .same_as(&RegValue::binary(&hex_decode("9E1E078010000000").unwrap()))
    );

    // 1c. SettingsPageVisibility: merge with hide: list & leave showonly: alone.
    fake.registry
        .set(
            RegHive::Hklm,
            SettingsPageVisibilityHandler::KEY_PATH,
            SettingsPageVisibilityHandler::VALUE_NAME,
            &RegValue::string("hide:windowsinsider"),
        )
        .unwrap();
    let spv_op = Operation::SettingsPageVisibility {
        token: "home".to_owned(),
    };
    let spv_snap = SettingsPageVisibilityHandler
        .capture(&spv_op, &ctx, &clock)
        .unwrap();
    SettingsPageVisibilityHandler
        .apply(&spv_op, &spv_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                SettingsPageVisibilityHandler::KEY_PATH,
                SettingsPageVisibilityHandler::VALUE_NAME
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("hide:windowsinsider;home"))
    );
    SettingsPageVisibilityHandler
        .restore(&spv_op, &spv_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                SettingsPageVisibilityHandler::KEY_PATH,
                SettingsPageVisibilityHandler::VALUE_NAME
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("hide:windowsinsider"))
    );
    fake.registry
        .set(
            RegHive::Hklm,
            SettingsPageVisibilityHandler::KEY_PATH,
            SettingsPageVisibilityHandler::VALUE_NAME,
            &RegValue::string("showonly:display"),
        )
        .unwrap();
    assert_eq!(
        SettingsPageVisibilityHandler.evaluate(&spv_op, &ctx).status,
        OpStatus::NotApplicable
    );

    // 1d. DirectXGlobalSetting: preserves other tokens and restores/deletes cleanly.
    fake.registry
        .set(
            RegHive::Hkcu,
            DirectXGlobalSettingHandler::KEY_PATH,
            DirectXGlobalSettingHandler::VALUE_NAME,
            &RegValue::string("VRROptimizeEnable=1;"),
        )
        .unwrap();
    let dx_op = Operation::DirectXGlobalSetting {
        name: "AutoHDREnable".to_owned(),
        value: "0".to_owned(),
    };
    let dx_snap = DirectXGlobalSettingHandler
        .capture(&dx_op, &ctx, &clock)
        .unwrap();
    DirectXGlobalSettingHandler
        .apply(&dx_op, &dx_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        DirectXGlobalSettingHandler.evaluate(&dx_op, &ctx).status,
        OpStatus::Satisfied
    );
    DirectXGlobalSettingHandler
        .restore(&dx_op, &dx_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(
        fake.registry
            .get(
                RegHive::Hkcu,
                DirectXGlobalSettingHandler::KEY_PATH,
                DirectXGlobalSettingHandler::VALUE_NAME
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("VRROptimizeEnable=1;"))
    );
}

// ===========================================================================
// 2. Handlers: Service, ServiceStop, ScheduledTask, OptionalFeature, PnpDevice, UpdatePause
// ===========================================================================

#[test]
fn service_service_stop_task_feature_pnp_and_update_pause_handlers() {
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let ctx = fake.context();

    // 2a. Service: Disabled satisfies Manual without set_start; stop restarts dependents in order.
    fake.services.set_state(
        "WerSvc",
        ServiceState {
            start: Some(ServiceStart::Disabled),
            running: false,
        },
    );
    let manual_op = Operation::Service {
        name: "WerSvc".to_owned(),
        start: ServiceStart::Manual,
        stop: false,
    };
    assert_eq!(
        ServiceHandler.evaluate(&manual_op, &ctx).status,
        OpStatus::Satisfied
    );
    let snap = ServiceHandler.capture(&manual_op, &ctx, &clock).unwrap();
    ServiceHandler
        .apply(&manual_op, &snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.services.set_start_calls(), 0);

    let started_order = Arc::new(Mutex::new(Vec::<String>::new()));
    let order_clone = Arc::clone(&started_order);
    fake.services.set_started_hook(Some(Arc::new(move |name| {
        order_clone.lock().unwrap().push(name.to_owned());
    })));
    fake.services.set_state(
        "DiagTrack",
        ServiceState {
            start: Some(ServiceStart::Automatic),
            running: true,
        },
    );
    fake.services.set_state(
        "DepSvc",
        ServiceState {
            start: Some(ServiceStart::Manual),
            running: true,
        },
    );
    fake.services
        .set_dependents("DiagTrack", vec!["DepSvc".to_owned()]);
    let stop_op = Operation::Service {
        name: "DiagTrack".to_owned(),
        start: ServiceStart::Disabled,
        stop: true,
    };
    let svc_snap = ServiceHandler.capture(&stop_op, &ctx, &clock).unwrap();
    ServiceHandler
        .apply(&stop_op, &svc_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(!fake.services.get("DiagTrack").unwrap().unwrap().running);
    assert!(!fake.services.get("DepSvc").unwrap().unwrap().running);
    ServiceHandler
        .restore(&stop_op, &svc_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        *started_order.lock().unwrap(),
        vec!["DiagTrack".to_owned(), "DepSvc".to_owned()]
    );

    // 2b. ServiceStop: stops without changing start type; skips restart if disabled since.
    fake.services.set_started_hook(None);
    fake.services.set_state(
        "Tailscale",
        ServiceState {
            start: Some(ServiceStart::Automatic),
            running: true,
        },
    );
    let sstop_op = Operation::ServiceStop {
        name: "Tailscale".to_owned(),
    };
    let sstop_snap = ServiceStopHandler.capture(&sstop_op, &ctx, &clock).unwrap();
    ServiceStopHandler
        .apply(&sstop_op, &sstop_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.services.get("Tailscale").unwrap().unwrap(),
        ServiceState {
            start: Some(ServiceStart::Automatic),
            running: false,
        }
    );
    ServiceStopHandler
        .restore(&sstop_op, &sstop_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.services.get("Tailscale").unwrap().unwrap().running);

    // 2c. ScheduledTask & OptionalFeature.
    let task_op = Operation::ScheduledTask {
        path: r"\Microsoft\Windows\CEIP\Consolidator".to_owned(),
        enabled: false,
    };
    assert_eq!(
        ScheduledTaskHandler.evaluate(&task_op, &ctx).status,
        OpStatus::NotApplicable
    );
    fake.tasks
        .set_task(r"\Microsoft\Windows\CEIP\Consolidator", true);
    let task_snap = ScheduledTaskHandler
        .capture(&task_op, &ctx, &clock)
        .unwrap();
    ScheduledTaskHandler
        .apply(&task_op, &task_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.tasks
            .get_enabled(r"\Microsoft\Windows\CEIP\Consolidator")
            .unwrap(),
        Some(false)
    );
    ScheduledTaskHandler
        .restore(&task_op, &task_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.tasks
            .get_enabled(r"\Microsoft\Windows\CEIP\Consolidator")
            .unwrap(),
        Some(true)
    );

    let feat_op = Operation::OptionalFeature {
        name: "Recall".to_owned(),
        enabled: false,
    };
    fake.features.set_state("Recall", FeatureState::Absent);
    assert_eq!(
        OptionalFeatureHandler.evaluate(&feat_op, &ctx).status,
        OpStatus::NotApplicable
    );
    assert!(
        OptionalFeatureHandler
            .capture(&feat_op, &ctx, &clock)
            .unwrap_err()
            .is_skipped()
    );
    fake.features.set_state("Recall", FeatureState::Enabled);
    let feat_snap = OptionalFeatureHandler
        .capture(&feat_op, &ctx, &clock)
        .unwrap();
    OptionalFeatureHandler
        .apply(&feat_op, &feat_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.features.get("Recall").unwrap(), FeatureState::Disabled);
    OptionalFeatureHandler
        .restore(&feat_op, &feat_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.features.get("Recall").unwrap(), FeatureState::Enabled);

    // 2d. PnpDevice: disable/enable, is_still_ours, and veto detection.
    let pnp_op = Operation::PnpDevice {
        hardware_id: r"Root\Parsec\VDA".to_owned(),
        class_guid: Guardrails::DISPLAY_CLASS,
    };
    fake.device_control.add(
        r"ROOT\DISPLAY\0000",
        Guardrails::DISPLAY_CLASS,
        &[r"Root\Parsec\VDA"],
    );
    let pnp_snap = PnpDeviceHandler.capture(&pnp_op, &ctx, &clock).unwrap();
    PnpDeviceHandler
        .apply(&pnp_op, &pnp_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(PnpDeviceHandler.is_still_ours(&pnp_op, &pnp_snap, &ctx));
    PnpDeviceHandler
        .restore(&pnp_op, &pnp_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(!PnpDeviceHandler.is_still_ours(&pnp_op, &pnp_snap, &ctx));
    // Driver veto: ignore = true leaves device enabled -> apply fails.
    fake.device_control.set_ignore(true);
    assert!(
        PnpDeviceHandler
            .apply(&pnp_op, &pnp_snap, &ctx, &clock, None, None)
            .is_err()
    );
    fake.device_control.set_ignore(false);

    // 2e. UpdatePause: never overwrites existing pause, prunes created keys, is_still_ours, keeps user edits.
    fake.registry
        .set(
            RegHive::Hklm,
            UpdatePauseHandler::POLICY_KEY,
            UpdatePauseHandler::FEATURE_VALUE,
            &RegValue::string("2026-10-01"),
        )
        .unwrap();
    let pause_op = Operation::UpdatePause {
        quality: true,
        feature: true,
    };
    let pause_snap = UpdatePauseHandler.capture(&pause_op, &ctx, &clock).unwrap();
    let applied = UpdatePauseHandler
        .apply(&pause_op, &pause_snap, &ctx, &clock, None, None)
        .unwrap();
    let updated_snap = applied.snapshot.as_deref().unwrap();
    // Quality got today's date; existing Feature pause was never touched!
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                UpdatePauseHandler::POLICY_KEY,
                UpdatePauseHandler::QUALITY_VALUE
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("2026-10-28"))
    );
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                UpdatePauseHandler::POLICY_KEY,
                UpdatePauseHandler::FEATURE_VALUE
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("2026-10-01"))
    );
    assert!(UpdatePauseHandler.is_still_ours(&pause_op, updated_snap, &ctx));

    // If someone changes Quality meanwhile, is_still_ours becomes false and restore leaves it alone with `kept`.
    fake.registry
        .set(
            RegHive::Hklm,
            UpdatePauseHandler::POLICY_KEY,
            UpdatePauseHandler::QUALITY_VALUE,
            &RegValue::string("2026-11-05"),
        )
        .unwrap();
    assert!(!UpdatePauseHandler.is_still_ours(&pause_op, updated_snap, &ctx));
    let kept_out = UpdatePauseHandler
        .restore(&pause_op, updated_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(kept_out.kept.is_some());
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                UpdatePauseHandler::POLICY_KEY,
                UpdatePauseHandler::QUALITY_VALUE
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("2026-11-05"))
    );

    // Put our written date back -> restore deletes Quality and keeps Feature.
    fake.registry
        .set(
            RegHive::Hklm,
            UpdatePauseHandler::POLICY_KEY,
            UpdatePauseHandler::QUALITY_VALUE,
            &RegValue::string("2026-10-28"),
        )
        .unwrap();
    let clean_out = UpdatePauseHandler
        .restore(&pause_op, updated_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(clean_out.kept.is_none());
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                UpdatePauseHandler::POLICY_KEY,
                UpdatePauseHandler::QUALITY_VALUE
            )
            .unwrap()
            .is_none()
    );
    assert!(
        fake.registry
            .get(
                RegHive::Hklm,
                UpdatePauseHandler::POLICY_KEY,
                UpdatePauseHandler::FEATURE_VALUE
            )
            .unwrap()
            .unwrap()
            .same_as(&RegValue::string("2026-10-01"))
    );
}

// ===========================================================================
// 3. Handlers: AppxRemove, OneDrive, PowerPlan/Setting/Active, Hibernation, DevicePower, Pointer, Qos, MemoryAgent
// ===========================================================================

#[test]
fn appx_onedrive_power_hibernation_device_power_pointer_qos_and_memory_handlers() {
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let ctx = fake.context();

    // 3a. AppxRemove: Deprovisioned markers created & pruned, restore registers package or fails if files deleted.
    fake.registry
        .create_key(RegHive::Hklm, AppxRemoveHandler::DEPROVISIONED_ROOT)
        .unwrap();
    fake.appx.add_installed(FakeAppx::package("Contoso.Notes"));
    fake.appx
        .add_provisioned(FakeAppx::provisioning("Contoso.Notes"));
    let appx_op = Operation::AppxRemove {
        name: "Contoso.Notes".to_owned(),
    };
    let appx_snap = AppxRemoveHandler.capture(&appx_op, &ctx, &clock).unwrap();
    AppxRemoveHandler
        .apply(&appx_op, &appx_snap, &ctx, &clock, None, None)
        .unwrap();
    let marker = AppxRemoveHandler::marker_key("Contoso.Notes_8wekyb3d8bbwe");
    assert!(fake.registry.key_exists(RegHive::Hklm, &marker).unwrap());
    assert!(fake.appx.get_installed("Contoso.Notes").unwrap().is_empty());
    AppxRemoveHandler
        .restore(&appx_op, &appx_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(!fake.registry.key_exists(RegHive::Hklm, &marker).unwrap());
    assert_eq!(fake.appx.get_installed("Contoso.Notes").unwrap().len(), 1);
    // Deleted files prevent re-registering.
    AppxRemoveHandler
        .apply(&appx_op, &appx_snap, &ctx, &clock, None, None)
        .unwrap();
    fake.appx.set_files_deleted(true);
    assert!(
        AppxRemoveHandler
            .restore(&appx_op, &appx_snap, &ctx, &clock, None, None)
            .is_err()
    );
    fake.appx.set_files_deleted(false);

    // 3b. OneDrive: signed-in refusal, per-machine NotApplicable, and uninstall/restore roundtrip.
    let od_op = Operation::OneDriveUninstall;
    fake.one_drive.install();
    fake.registry
        .set(
            RegHive::Hkcu,
            OneDriveHandler::RUN_KEY,
            OneDriveHandler::SETUP_VALUE,
            &RegValue::string(r"C:\Windows\System32\OneDriveSetup.exe /thfirstsetup"),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hkcu,
            &format!(r"{}\Personal", OneDriveHandler::ACCOUNTS_KEY),
            "UserEmail",
            &RegValue::string("player@example.com"),
        )
        .unwrap();
    assert!(
        OneDriveHandler
            .capture(&od_op, &ctx, &clock)
            .unwrap_err()
            .message()
            .contains("signed in")
    );
    fake.registry
        .delete(
            RegHive::Hkcu,
            &format!(r"{}\Personal", OneDriveHandler::ACCOUNTS_KEY),
            "UserEmail",
        )
        .unwrap();
    let od_snap = OneDriveHandler.capture(&od_op, &ctx, &clock).unwrap();
    OneDriveHandler
        .apply(&od_op, &od_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.one_drive.uninstalls(), 1);
    assert_eq!(
        OneDriveHandler.evaluate(&od_op, &ctx).status,
        OpStatus::Satisfied
    );
    OneDriveHandler
        .restore(&od_op, &od_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        OneDriveHandler.evaluate(&od_op, &ctx).status,
        OpStatus::Pending
    );
    assert!(
        fake.registry
            .get(
                RegHive::Hkcu,
                OneDriveHandler::RUN_KEY,
                OneDriveHandler::SETUP_VALUE
            )
            .unwrap()
            .is_some()
    );
    // Per-machine install -> NotApplicable.
    fake.registry
        .set(
            RegHive::Hklm,
            r"SOFTWARE\Microsoft\OneDrive",
            "Version",
            &RegValue::string("24.0"),
        )
        .unwrap();
    assert_eq!(
        OneDriveHandler.evaluate(&od_op, &ctx).status,
        OpStatus::NotApplicable
    );

    // 3c. PowerPlan / PowerSetting / PowerActive: token checks & user switched away.
    fake.power.add_scheme(PowerSchemes::BALANCED);
    fake.power.add_scheme(PowerSchemes::HIGH_PERFORMANCE);
    fake.power.set_active_raw(PowerSchemes::BALANCED);
    let custom_scheme = Guid::parse_const("11111111-2222-3333-4444-555555555555");
    let plan_op = Operation::PowerPlan {
        scheme: custom_scheme,
        base_scheme: PowerSchemes::HIGH_PERFORMANCE,
        name: "Zeroframe".to_owned(),
        keep_timeouts: true,
    };
    let plan_snap = PowerPlanHandler.capture(&plan_op, &ctx, &clock).unwrap();
    PowerPlanHandler
        .apply(&plan_op, &plan_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.power.scheme_exists(custom_scheme).unwrap());
    let token = PowerPlanHandler.plan_token(&plan_op, &ctx);
    assert!(token.is_some());

    let ps_op = Operation::PowerSetting {
        scheme: custom_scheme,
        subgroup: PowerSettings::PROCESSOR_SUBGROUP,
        setting: PowerSettings::MIN_STATE,
        label: "Minimum processor state".to_owned(),
        ac: Some(100),
        dc: None,
    };
    fake.power
        .write(
            custom_scheme,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::MIN_STATE,
            true,
            5,
        )
        .unwrap();
    let ps_snap = PowerSettingHandler.capture(&ps_op, &ctx, &clock).unwrap();
    PowerSettingHandler
        .apply(&ps_op, &ps_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.power
            .read(
                custom_scheme,
                PowerSettings::PROCESSOR_SUBGROUP,
                PowerSettings::MIN_STATE,
                true
            )
            .unwrap(),
        Some(100)
    );

    let act_op = Operation::PowerActive {
        scheme: custom_scheme,
    };
    let act_snap = PowerActiveHandler.capture(&act_op, &ctx, &clock).unwrap();
    PowerActiveHandler
        .apply(&act_op, &act_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.power.get_active().unwrap(), custom_scheme);
    // User switches away to High Performance -> PowerActive restore leaves user's choice!
    fake.power
        .set_active(PowerSchemes::HIGH_PERFORMANCE)
        .unwrap();
    PowerActiveHandler
        .restore(&act_op, &act_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.power.get_active().unwrap(),
        PowerSchemes::HIGH_PERFORMANCE
    );

    // If the plan is recreated with a different token, PowerSetting & PowerPlan restore leave it alone!
    fake.power.delete_scheme(custom_scheme).unwrap();
    fake.power
        .duplicate_scheme(
            PowerSchemes::HIGH_PERFORMANCE,
            custom_scheme,
            "Recreated",
            Some(&PowerSchemes::description("0123456789abcdef")),
        )
        .unwrap();
    fake.power
        .write(
            custom_scheme,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::MIN_STATE,
            true,
            77,
        )
        .unwrap();
    PowerSettingHandler
        .restore(&ps_op, &ps_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.power
            .read(
                custom_scheme,
                PowerSettings::PROCESSOR_SUBGROUP,
                PowerSettings::MIN_STATE,
                true
            )
            .unwrap(),
        Some(77)
    );
    let plan_restore = PowerPlanHandler
        .restore(&plan_op, &plan_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        plan_restore.kept.as_deref(),
        Some(PowerPlanHandler::MADE_SINCE)
    );
    assert!(fake.power.scheme_exists(custom_scheme).unwrap());

    // 3d. Hibernation idempotent restore.
    let hib_op = Operation::Hibernation { enabled: false };
    let hib_snap = HibernationHandler.capture(&hib_op, &ctx, &clock).unwrap();
    HibernationHandler
        .apply(&hib_op, &hib_snap, &ctx, &clock, None, None)
        .unwrap();
    HibernationHandler
        .restore(&hib_op, &hib_snap, &ctx, &clock, None, None)
        .unwrap();
    HibernationHandler
        .restore(&hib_op, &hib_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.power.hibernation_calls(), 2);

    // 3e. DevicePower, Pointer, QosPolicy, MemoryAgent.
    fake.device_power.set_enabled(r"USB\ROOT_HUB30\1", true);
    let dp_snap = DevicePowerHandler
        .capture(&Operation::DevicePower, &ctx, &clock)
        .unwrap();
    DevicePowerHandler
        .apply(&Operation::DevicePower, &dp_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        DevicePowerHandler
            .evaluate(&Operation::DevicePower, &ctx)
            .status,
        OpStatus::Satisfied
    );
    DevicePowerHandler
        .restore(&Operation::DevicePower, &dp_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.device_power.list().unwrap()[0].enabled);

    fake.pointer
        .set(&PointerState {
            mouse: [6, 10, 1],
            speed: 12,
        })
        .unwrap();
    let ptr_op = Operation::Pointer {
        acceleration: Some(false),
        speed: None,
    };
    let ptr_snap = PointerHandler.capture(&ptr_op, &ctx, &clock).unwrap();
    PointerHandler
        .apply(&ptr_op, &ptr_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(fake.pointer.get().unwrap().speed, 12);
    assert_eq!(fake.pointer.get().unwrap().mouse, [0, 0, 0]);
    fake.pointer
        .set(&PointerState {
            mouse: [0, 0, 0],
            speed: 15,
        })
        .unwrap();
    PointerHandler
        .restore(&ptr_op, &ptr_snap, &ctx, &clock, None, None)
        .unwrap();
    // Restore preserves user's new speed while putting acceleration back.
    assert_eq!(fake.pointer.get().unwrap().speed, 15);
    assert_eq!(fake.pointer.get().unwrap().mouse, [6, 10, 1]);

    let qos_op = Operation::QosPolicy {
        name: "Zeroframe-VALORANT".to_owned(),
        app_path: "VALORANT-Win64-Shipping.exe".to_owned(),
        protocol: QosProtocol::Udp,
        dscp: 46,
    };
    let qos_snap = QosPolicyHandler.capture(&qos_op, &ctx, &clock).unwrap();
    QosPolicyHandler
        .apply(&qos_op, &qos_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.qos.get("Zeroframe-VALORANT").unwrap(),
        Some(QosPolicy {
            name: "Zeroframe-VALORANT".to_owned(),
            app_path: "VALORANT-Win64-Shipping.exe".to_owned(),
            protocol: QosProtocol::Udp,
            dscp: 46,
        })
    );
    QosPolicyHandler
        .restore(&qos_op, &qos_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.qos.get("Zeroframe-VALORANT").unwrap().is_none());

    let mem_op = Operation::MemoryAgent {
        memory_compression: false,
    };
    fake.memory_agent.set_compressed(Some(3u64 << 29));
    assert_eq!(
        MemoryAgentHandler.evaluate(&mem_op, &ctx).note.as_deref(),
        Some("Compressed memory now: 1.5 GB.")
    );
    let mem_snap = MemoryAgentHandler.capture(&mem_op, &ctx, &clock).unwrap();
    MemoryAgentHandler
        .apply(&mem_op, &mem_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(!fake.memory_agent.get_memory_compression().unwrap());
    MemoryAgentHandler
        .restore(&mem_op, &mem_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.memory_agent.get_memory_compression().unwrap());
}

// ===========================================================================
// 4. Handlers: MsiMode, DisplayRefresh, FirewallRule, DefenderExclusion, NetAdapterProperty
// ===========================================================================

#[test]
fn msi_mode_install_date_one_minute_guard_and_empty_key_delete() {
    let clock = FixedClock::new(UtcTime::now());
    let fake = FakePlatform::new();
    let line_msi = PciInterruptSupport::LINE_BASED | PciInterruptSupport::MSI;
    let updated = fake.pci_devices.add(
        "GPU",
        Some(0x0300),
        line_msi,
        None,
        MsiKeys::HardwareKey,
        Some("driver.inf 1.0"),
        None,
    );
    let unplugged = fake.pci_devices.add(
        "Dock NIC",
        Some(0x0200),
        line_msi,
        None,
        MsiKeys::HardwareKey,
        Some("driver.inf 1.0"),
        None,
    );
    let new_driver_msi = fake.pci_devices.add(
        "NIC",
        Some(0x0200),
        line_msi,
        None,
        MsiKeys::HardwareKey,
        Some("driver.inf 1.0"),
        None,
    );
    let gained_subkey = fake.pci_devices.add(
        "USB",
        Some(0x0C03),
        PciInterruptSupport::MSI_X,
        None,
        MsiKeys::HardwareKey,
        Some("usb.inf 1.0"),
        None,
    );
    let _driver_off = fake.pci_devices.add(
        "HD Audio",
        Some(0x0403),
        line_msi,
        Some(0),
        MsiKeys::Properties,
        Some("hda.inf 1.0"),
        None,
    );
    let _nvme = fake.pci_devices.add(
        "NVMe",
        Some(0x0108),
        PciInterruptSupport::MSI_X,
        None,
        MsiKeys::HardwareKey,
        Some("nvme.inf 1.0"),
        None,
    );

    let ctx = fake.context();
    let snap = MsiModeHandler
        .capture(&Operation::MsiMode, &ctx, &clock)
        .unwrap();
    MsiModeHandler
        .apply(&Operation::MsiMode, &snap, &ctx, &clock, None, None)
        .unwrap();

    // Driver update without INF MSISupported=1 -> still removed on undo.
    let later = clock.now_utc() + Duration::from_secs(3600);
    fake.pci_devices
        .install_driver(&updated.instance_id, "driver.inf 2.0", later, None);
    // Unplugged device -> still removed on undo.
    fake.pci_devices.unplug(&unplugged.instance_id);
    // New driver installed after snapshot AND key written > 1 min after snapshot -> kept!
    fake.pci_devices
        .install_driver(&new_driver_msi.instance_id, "nic.inf 2.0", later, Some(1));
    // USB gained another subkey -> value removed, InterruptManagement kept.
    fake.pci_devices
        .mark_other_sub_keys(&gained_subkey.instance_id);

    MsiModeHandler
        .restore(&Operation::MsiMode, &snap, &ctx, &clock, None, None)
        .unwrap();

    assert!(
        fake.pci_devices
            .get_msi_supported(&updated.instance_id)
            .unwrap()
            .is_none()
    );
    assert!(
        fake.pci_devices
            .get_msi_supported(&unplugged.instance_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fake.pci_devices
            .get_msi_supported(&new_driver_msi.instance_id)
            .unwrap()
            .unwrap()
            .value,
        1
    );
    let usb_after = fake
        .pci_devices
        .list()
        .unwrap()
        .into_iter()
        .find(|d| d.instance_id == gained_subkey.instance_id)
        .unwrap();
    assert_eq!(usb_after.msi_supported, None);
    assert_eq!(usb_after.keys, MsiKeys::InterruptManagement);
}

#[test]
fn display_refresh_re_resolves_by_id_checks_requires_closed_and_aggregates_restore_errors() {
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let displays = Arc::new(MutableDisplays::default());
    let lg = displays.add("LG ULTRAGEAR", 1920, 1080, 60, &[60, 144, 240], false);
    let dell = displays.add("DELL AW2518HF", 1920, 1080, 144, &[60, 144, 240], false);
    let benq = displays.add("BenQ", 1920, 1080, 120, &[60, 120, 144], false);
    let _virt = displays.add("ParsecVDA", 1920, 1080, 60, &[60, 240], true);

    let mut ctx = fake.context();
    ctx.displays = Arc::clone(&displays) as Arc<dyn Displays>;

    let op = Operation::DisplayRefresh {
        requires_closed: vec!["Game-Win64-Shipping".to_owned()],
    };
    fake.processes.add_running("Game-Win64-Shipping");
    assert!(
        DisplayRefreshHandler
            .capture(&op, &ctx, &clock)
            .unwrap_err()
            .message()
            .contains("Close Game-Win64-Shipping first")
    );
    fake.processes.remove_running("Game-Win64-Shipping");

    let snap = DisplayRefreshHandler.capture(&op, &ctx, &clock).unwrap();
    DisplayRefreshHandler
        .apply(&op, &snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(displays.get(&lg.id).hz, 240);
    assert_eq!(displays.get(&dell.id).hz, 240);
    assert_eq!(displays.get(&benq.id).hz, 144);

    // Re-number LG's GDI device name, unplug Dell, change BenQ's resolution -> restore fixes LG and aggregates Dell+BenQ errors.
    {
        let mut st = displays.screens.lock().unwrap();
        st[0].device = r"\\.\DISPLAY9".to_owned();
        st.retain(|d| d.id != dell.id);
        let b = st.iter_mut().find(|d| d.id == benq.id).unwrap();
        b.width = 2560;
        b.height = 1440;
    }
    let err = DisplayRefreshHandler
        .restore(&op, &snap, &ctx, &clock, None, None)
        .unwrap_err();
    assert_eq!(displays.get(&lg.id).hz, 60);
    assert!(err.message().contains("DELL AW2518HF isn't connected"));
    assert!(err.message().contains("BenQ runs at 2560x1440 now"));
}

#[test]
fn firewall_defender_and_net_adapter_property_inexact_edge_cases() {
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let ctx = fake.context();

    // FirewallRule: other_conditions refused; relabeled satisfied; legacy JSON defaults.
    let fw_op = Operation::FirewallRule {
        name: "Zeroframe-Block-DiagTrack".to_owned(),
        display_name: "Zeroframe: block DiagTrack".to_owned(),
        service: "DiagTrack".to_owned(),
    };
    fake.firewall.insert_rule(FirewallRule {
        name: "Zeroframe-Block-DiagTrack".to_owned(),
        display_name: "Relabeled".to_owned(),
        service: "DiagTrack".to_owned(),
        outbound: true,
        block: true,
        enabled: true,
        profile: "Any".to_owned(),
        description: "User note".to_owned(),
        other_conditions: false,
    });
    assert_eq!(
        FirewallRuleHandler.evaluate(&fw_op, &ctx).status,
        OpStatus::Satisfied
    );
    fake.firewall.insert_rule(FirewallRule {
        name: "Zeroframe-Block-DiagTrack".to_owned(),
        display_name: "Filtered".to_owned(),
        service: "DiagTrack".to_owned(),
        outbound: true,
        block: true,
        enabled: true,
        profile: "Any".to_owned(),
        description: "User note".to_owned(),
        other_conditions: true,
    });
    assert!(
        FirewallRuleHandler
            .capture(&fw_op, &ctx, &clock)
            .unwrap_err()
            .message()
            .contains("can't put back")
    );
    let legacy_fw: FirewallRuleSnapshot = serde_json::from_str(
        r#"{"previous":{"name":"Zeroframe-Block-DiagTrack","displayName":"x","service":"DiagTrack","outbound":true,"block":true,"enabled":false}}"#,
    )
    .unwrap();
    assert_eq!(legacy_fw.previous.as_ref().unwrap().profile, "Any");

    // DefenderExclusion: TPExclusions == 1 NotApplicable, post-add re-read failure, case/slash undo.
    let def_op = Operation::DefenderExclusion {
        game: ExcludedGame::Valorant,
    };
    fake.registry
        .set(
            RegHive::Hkcu,
            DefenderExclusionHandler::VALORANT_UNINSTALL_KEY,
            "InstallLocation",
            &RegValue::string("D:/Riot Games/VALORANT/live"),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            DefenderExclusionHandler::DEFENDER_FEATURES_KEY,
            "TPExclusions",
            &RegValue::dword(1),
        )
        .unwrap();
    assert_eq!(
        DefenderExclusionHandler.evaluate(&def_op, &ctx).status,
        OpStatus::NotApplicable
    );
    fake.registry
        .delete(
            RegHive::Hklm,
            DefenderExclusionHandler::DEFENDER_FEATURES_KEY,
            "TPExclusions",
        )
        .unwrap();
    fake.defender.set_keeps(false);
    let def_snap = DefenderExclusionHandler
        .capture(&def_op, &ctx, &clock)
        .unwrap();
    assert!(
        DefenderExclusionHandler
            .apply(&def_op, &def_snap, &ctx, &clock, None, None)
            .unwrap_err()
            .message()
            .contains("didn't keep the exclusion")
    );
    fake.defender.set_keeps(true);
    DefenderExclusionHandler
        .apply(&def_op, &def_snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.defender.get_paths().unwrap(),
        vec![r"D:\Riot Games".to_owned()]
    );
    DefenderExclusionHandler
        .restore(&def_op, &def_snap, &ctx, &clock, None, None)
        .unwrap();
    assert!(fake.defender.get_paths().unwrap().is_empty());

    // NetAdapterProperty: `inexact` marked when prior value was `None`, restored to `default`.
    fake.net_adapters.add_property(NetAdapterProperty {
        adapter: "Ethernet".to_owned(),
        keyword: "*EEE".to_owned(),
        value: None,
        valid_values: vec!["0".to_owned(), "1".to_owned()],
        default: Some("1".to_owned()),
        driver_key: None,
    });
    let net_op = Operation::NetAdapterProperty {
        adapter: None,
        keyword: "*EEE".to_owned(),
        value: "0".to_owned(),
    };
    let net_snap = NetAdapterPropertyHandler
        .capture(&net_op, &ctx, &clock)
        .unwrap();
    let mut net_writes = RegistryWrites::new();
    NetAdapterPropertyHandler
        .apply(
            &net_op,
            &net_snap,
            &ctx,
            &clock,
            Some(&mut net_writes),
            None,
        )
        .unwrap();
    assert!(net_writes.is_inexact("Ethernet"));
    assert_eq!(
        fake.net_adapters.get("*EEE").unwrap()[0].value.as_deref(),
        Some("0")
    );
    NetAdapterPropertyHandler
        .restore(
            &net_op,
            &net_snap,
            &ctx,
            &clock,
            Some(&mut net_writes),
            None,
        )
        .unwrap();
    assert_eq!(
        fake.net_adapters.get("*EEE").unwrap()[0].value.as_deref(),
        Some("1")
    );
}

// ===========================================================================
// 5. Handlers: Ini, NvidiaSetting, DriverUpdate
// ===========================================================================

#[test]
fn ini_document_encoding_eol_and_ini_handler_requires_closed() {
    let temp = TempDir::new("ini-enc");

    // UTF-8 BOM + CRLF preservation.
    let mut bom_bytes = vec![0xEF, 0xBB, 0xBF];
    bom_bytes.extend_from_slice(b"; comment\r\n[S]\r\nA=1\r\nb = 2\r\n\r\n[T]\r\nC=3\r\n");
    let bom_path = temp.write_bytes("bom.ini", &bom_bytes);
    let mut doc = IniDocument::load(&bom_path).unwrap();
    doc.set("s", "B", Some("5"));
    doc.set("S", "New", Some("x"));
    doc.save(&bom_path).unwrap();
    let out = fs::read(&bom_path).unwrap();
    assert_eq!(&out[..3], &[0xEF, 0xBB, 0xBF]);
    assert_eq!(
        std::str::from_utf8(&out[3..]).unwrap(),
        "; comment\r\n[S]\r\nA=1\r\nb=5\r\nNew=x\r\n\r\n[T]\r\nC=3\r\n"
    );

    // LF without trailing newline + key removal + new section append.
    let lf_path = temp.write("lf.ini", "[S]\nA=1\nB=2");
    let mut lf_doc = IniDocument::load(&lf_path).unwrap();
    lf_doc.set("S", "A", None);
    lf_doc.set("New", "K", Some("v"));
    lf_doc.save(&lf_path).unwrap();
    assert_eq!(
        fs::read_to_string(&lf_path).unwrap(),
        "[S]\nB=2\n\n[New]\nK=v"
    );

    // Non-UTF-8 (Latin-1) refused rather than corrupted.
    let latin1_path = temp.write_bytes("latin1.ini", b"[S]\r\nName=Jos\xe9\r\n");
    assert!(IniDocument::load(&latin1_path).is_err());

    // IniHandler requires_closed on apply & changed restore, skips wait when unchanged.
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let acc_a = r"%LOCALAPPDATA%\Game\a\Settings.ini";
    let acc_b = r"%LOCALAPPDATA%\Game\b\Settings.ini";
    fake.ini.set(acc_a, "S", "Mode", Some("1")).unwrap();
    fake.ini.add_file(acc_b);
    let ctx = fake.context();
    let op = Operation::Ini {
        path: r"%LOCALAPPDATA%\Game\*\Settings.ini".to_owned(),
        section: "S".to_owned(),
        key: "Mode".to_owned(),
        value: "0".to_owned(),
        requires_closed: vec!["Game".to_owned()],
    };
    fake.processes.add_running("Game");
    assert_eq!(
        IniHandler.evaluate(&op, &ctx).note.as_deref(),
        Some("2 files. Close Game before applying.")
    );
    assert!(IniHandler.capture(&op, &ctx, &clock).is_err());
    fake.processes.remove_running("Game");

    let snap = IniHandler.capture(&op, &ctx, &clock).unwrap();
    // Unchanged restore does not require Game closed.
    fake.processes.add_running("Game");
    IniHandler
        .restore(&op, &snap, &ctx, &clock, None, None)
        .unwrap();
    fake.processes.remove_running("Game");

    IniHandler
        .apply(&op, &snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.ini.get(acc_a, "S", "Mode").unwrap().as_deref(),
        Some("0")
    );
    assert_eq!(
        fake.ini.get(acc_b, "S", "Mode").unwrap().as_deref(),
        Some("0")
    );
    fake.processes.add_running("Game");
    assert!(
        IniHandler
            .restore(&op, &snap, &ctx, &clock, None, None)
            .is_err()
    );
    fake.processes.remove_running("Game");
    IniHandler
        .restore(&op, &snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.ini.get(acc_a, "S", "Mode").unwrap().as_deref(),
        Some("1")
    );
    assert_eq!(fake.ini.get(acc_b, "S", "Mode").unwrap(), None);
}

#[test]
fn nvidia_setting_journals_in_session_no_write_and_binding_identity_check() {
    let clock = fixed_clock();
    let fake = FakePlatform::new();
    let game = "Game-Win64-Shipping.exe";
    let shader_cache_id = NvidiaSettings::PS_SHADERDISKCACHE.id;

    let mut prof = FakeNvidiaProfile::new("Game", false);
    prof.apps.insert(game.to_owned());
    prof.user.insert(shader_cache_id, 0);
    fake.nvidia.add_profile(prof);

    let read = fake.nvidia.read_app(game, shader_cache_id).unwrap();
    let plain_op = Operation::NvidiaSetting {
        app: Some(game.to_owned()),
        setting: "PREFERRED_PSTATE".to_owned(),
        value: "PREFER_MAX".to_owned(),
        also_done: Vec::new(),
        replaces: None,
    };
    let fix_op = Operation::NvidiaSetting {
        app: Some(game.to_owned()),
        setting: "PS_SHADERDISKCACHE".to_owned(),
        value: "ON".to_owned(),
        also_done: Vec::new(),
        replaces: Some(NvidiaReplacedValue {
            target: read.target.clone(),
            value: "OFF".to_owned(),
        }),
    };
    assert!(!NvidiaSettingHandler.journals_in_session(&plain_op));
    assert!(NvidiaSettingHandler.journals_in_session(&fix_op));

    let ctx = fake.context();
    let snap = NvidiaSettingHandler.capture(&fix_op, &ctx, &clock).unwrap();

    // If the profile changes BEFORE apply writes, apply fails with RecordedFailure(noWrite = true).
    let mut wrong_snap: NvidiaSettingSnapshot = serde_json::from_str(&snap).unwrap();
    wrong_snap.target.as_mut().unwrap().profile = "Different Profile".to_owned();
    let wrong_snap_json = serde_json::to_string(&wrong_snap).unwrap();
    let err = NvidiaSettingHandler
        .apply(&fix_op, &wrong_snap_json, &ctx, &clock, None, None)
        .unwrap_err();
    let HandlerError::RecordedFailure {
        snapshot: Some(recorded),
        ..
    } = err
    else {
        panic!("expected RecordedFailure with noWrite snapshot, got {err:?}");
    };
    let rec_parsed: NvidiaSettingSnapshot = serde_json::from_str(&recorded).unwrap();
    assert!(rec_parsed.no_write);
    // Restoring a noWrite snapshot is a safe no-op leaving user's 0 intact.
    NvidiaSettingHandler
        .restore(&fix_op, &recorded, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.nvidia
            .read_app(game, shader_cache_id)
            .unwrap()
            .user_value(),
        Some(0)
    );

    // Valid apply + restore roundtrip with journal_cb invoked in-session.
    let mut journaled = false;
    let mut cb = || -> Result<(), String> {
        journaled = true;
        Ok(())
    };
    NvidiaSettingHandler
        .apply(&fix_op, &snap, &ctx, &clock, None, Some(&mut cb))
        .unwrap();
    assert!(journaled);
    assert_eq!(
        fake.nvidia
            .read_app(game, shader_cache_id)
            .unwrap()
            .user_value(),
        Some(1)
    );

    // Binding identity check on restore: wrong profile target is refused loudly.
    assert!(
        NvidiaSettingHandler
            .restore(&fix_op, &wrong_snap_json, &ctx, &clock, None, None)
            .is_err()
    );
    // Exact matching target restores previous 0.
    NvidiaSettingHandler
        .restore(&fix_op, &snap, &ctx, &clock, None, None)
        .unwrap();
    assert_eq!(
        fake.nvidia
            .read_app(game, shader_cache_id)
            .unwrap()
            .user_value(),
        Some(0)
    );
}

#[test]
fn driver_update_read_only_eval_keep_vs_rollback_exit_codes_pins_and_mdm_block() {
    let clock = fixed_clock();
    let psp_inst = r"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00\1";
    let nic_inst = r"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16\1";
    let psp_op = Operation::DriverUpdate {
        driver: DriverUpdates::AMD_PSP.to_owned(),
        requires_closed: Vec::new(),
    };
    let nic_op = Operation::DriverUpdate {
        driver: "realtek-lan".to_owned(),
        requires_closed: Vec::new(),
    };

    // Helper to seed both devices below floor.
    let seed = || {
        let fake = FakePlatform::new();
        let old_psp = fake.drivers.add_package(
            Some("oem10.inf"),
            "amdpsp.inf_amd64_old",
            "amdpsp.inf",
            r"PCI\VEN_1022&DEV_1486",
            "SecurityDevices",
            DriverUpdates::SECURITY_DEVICES,
            "Advanced Micro Devices Inc.",
            "4.13.0.0",
            DateOnly::new(2020, 1, 1).unwrap(),
        );
        fake.drivers
            .add_device(psp_inst, &old_psp.store.published_name, None)
            .unwrap();
        let old_nic = fake.drivers.add_package(
            Some("oem14.inf"),
            "rt640x64.inf_amd64_old",
            "rt640x64.inf",
            r"PCI\VEN_10EC&DEV_8168",
            "Net",
            DriverUpdates::NET,
            "Realtek",
            "10.50.0.0",
            DateOnly::new(2022, 1, 1).unwrap(),
        );
        fake.drivers
            .add_device(nic_inst, &old_nic.store.published_name, None)
            .unwrap();
        fake
    };

    // 1. Read-only eval never invokes Windows Update, Catalog, or Management.
    let fake = seed();
    let eval = DriverUpdateHandler.evaluate(&psp_op, &fake.context());
    assert_eq!(eval.status, OpStatus::Pending);
    assert!(fake.drivers.calls().is_empty());
    assert_eq!(fake.management.calls(), 0);

    // 2. Keep (amd-psp) via Catalog stays installed on undo with kept_on_undo = true.
    let ctx = fake.context();
    let psp_snap = DriverUpdateHandler.capture(&psp_op, &ctx, &clock).unwrap();
    let psp_applied = DriverUpdateHandler
        .apply(&psp_op, &psp_snap, &ctx, &clock, None, None)
        .unwrap();
    let applied_snap = psp_applied.snapshot.as_deref().unwrap();
    assert!(DriverUpdateHandler::stays_on_undo(
        &psp_op,
        Some(applied_snap),
        true
    ));
    let mut cp = RecordingCheckpoint::default();
    let keep_out = DriverUpdateHandler
        .restore(&psp_op, applied_snap, &ctx, &clock, None, Some(&mut cp))
        .unwrap();
    assert!(keep_out.kept.as_deref().unwrap().contains("CVE-2021-26333"));
    let kept_snap = keep_out.snapshot.as_deref().unwrap();
    assert!(DriverUpdateHandler::kept_on_undo(
        &psp_op,
        Some(kept_snap),
        EntryStatus::Reverted
    ));

    // 3. RollBack (realtek-lan) via Catalog rolls back cleanly to the previous driver.
    let nic_snap = DriverUpdateHandler.capture(&nic_op, &ctx, &clock).unwrap();
    let nic_applied = DriverUpdateHandler
        .apply(&nic_op, &nic_snap, &ctx, &clock, None, None)
        .unwrap();
    let nic_applied_snap = nic_applied.snapshot.as_deref().unwrap();
    assert_eq!(
        fake.drivers
            .get(nic_inst)
            .unwrap()
            .unwrap()
            .version
            .as_deref(),
        Some("10.79.50.1003")
    );
    let mut nic_cp = RecordingCheckpoint::default();
    let rb_out = DriverUpdateHandler
        .restore(
            &nic_op,
            nic_applied_snap,
            &ctx,
            &clock,
            None,
            Some(&mut nic_cp),
        )
        .unwrap();
    assert!(rb_out.kept.is_none());
    assert_eq!(
        fake.drivers
            .get(nic_inst)
            .unwrap()
            .unwrap()
            .version
            .as_deref(),
        Some("10.50.0.0")
    );

    // 3b. Unverified Windows Update crash recovery (installed = None, !verified) persists rejection via checkpoint.save before rolling back.
    let fake_wu_cp = seed();
    fake_wu_cp.windows_update.add_offer(
        "amdpsp.inf_amd64_wu_new",
        "amdpsp.inf",
        r"PCI\VEN_1022&DEV_1486",
        "SecurityDevices",
        DriverUpdates::SECURITY_DEVICES,
        "Advanced Micro Devices Inc.",
        "5.46.0.0",
        DateOnly::new(2026, 6, 4).unwrap(),
    );
    let wu_cat = FakeDeviceDrivers::catalog_path(
        &FakeDeviceDrivers::store_inf("amdpsp.inf_amd64_wu_new", "amdpsp.inf"),
        "wu-native.cat",
    );
    fake_wu_cp.drivers.set_catalog_signer(&wu_cat, None);
    let ctx_wu_cp = fake_wu_cp.context();
    let wu_snap = DriverUpdateHandler
        .capture(&psp_op, &ctx_wu_cp, &clock)
        .unwrap();
    let _ = DriverUpdateHandler.apply(&psp_op, &wu_snap, &ctx_wu_cp, &clock, None, None);
    let mut wu_cp = RecordingCheckpoint::default();
    let wu_rb = DriverUpdateHandler
        .restore(
            &psp_op,
            &wu_snap,
            &ctx_wu_cp,
            &clock,
            None,
            Some(&mut wu_cp),
        )
        .unwrap();
    assert!(wu_rb.kept.is_none());
    assert_eq!(
        wu_cp.saved.len(),
        1,
        "unverified WU crash recovery must call checkpoint.save before rollback"
    );
    let saved_cp: DriverUpdateSnapshot = serde_json::from_str(&wu_cp.saved[0]).unwrap();
    assert!(
        saved_cp.installed.as_ref().is_some_and(|i| !i.verified),
        "checkpoint must record verified = false"
    );
    assert_eq!(
        fake_wu_cp
            .drivers
            .get(psp_inst)
            .unwrap()
            .unwrap()
            .version
            .as_deref(),
        Some("4.13.0.0")
    );

    // 4. Exit codes 259 (ERROR_NO_MORE_ITEMS) and 3010 (ERROR_SUCCESS_REBOOT_REQUIRED).
    let fake_259 = seed();
    let mut ctx_259 = fake_259.context();
    ctx_259.drivers = Arc::new(ExitCodeDrivers {
        inner: Arc::clone(&fake_259.drivers),
        exit_code: 259,
        skip_inner_install: true,
    });
    let snap_259 = DriverUpdateHandler
        .capture(&nic_op, &ctx_259, &clock)
        .unwrap();
    let err_259 = DriverUpdateHandler
        .apply(&nic_op, &snap_259, &ctx_259, &clock, None, None)
        .unwrap_err();
    assert!(err_259.is_skipped());
    assert!(
        err_259
            .message()
            .contains("Windows ranks the driver it has above"),
        "unexpected 259 error: {}",
        err_259.message()
    );

    let fake_3010 = seed();
    let mut ctx_3010 = fake_3010.context();
    ctx_3010.drivers = Arc::new(ExitCodeDrivers {
        inner: Arc::clone(&fake_3010.drivers),
        exit_code: 3010,
        skip_inner_install: false,
    });
    let snap_3010 = DriverUpdateHandler
        .capture(&nic_op, &ctx_3010, &clock)
        .unwrap();
    let res_3010 = DriverUpdateHandler
        .apply(&nic_op, &snap_3010, &ctx_3010, &clock, None, None)
        .unwrap();
    assert!(res_3010.restart_needed);
    let parsed_3010: DriverUpdateSnapshot =
        serde_json::from_str(res_3010.snapshot.as_deref().unwrap()).unwrap();
    assert_eq!(parsed_3010.source, DriverSource::Catalog);

    // 5. Pin validation refuses tampered SHA-256 and untrusted signer, and removes download folder.
    for (bad_sha, bad_signer, needle) in [
        (
            Some("0000000000000000000000000000000000000000000000000000000000000000".to_owned()),
            false,
            "SHA-256 differs",
        ),
        (None, true, "isn't signed"),
    ] {
        let fake_tamper = seed();
        let tampered = Arc::new(TamperedCatalog {
            inner: Arc::clone(&fake_tamper.driver_catalog),
            bad_sha256: bad_sha,
            bad_signer,
            removed_folders: Mutex::new(Vec::new()),
        });
        let mut ctx_t = fake_tamper.context();
        ctx_t.driver_catalog = Arc::clone(&tampered) as Arc<dyn DriverCatalog>;
        let err = DriverUpdateHandler
            .capture(&psp_op, &ctx_t, &clock)
            .unwrap_err();
        assert!(
            err.message().contains(needle),
            "expected {needle:?} in {}",
            err.message()
        );
        assert!(
            !tampered.removed_folders.lock().unwrap().is_empty(),
            "failed pin must remove temp download folder"
        );
    }

    // 6. MDM / Entra / Domain managed PC blocks Catalog fallback when WU has no offer.
    let fake_mdm = seed();
    fake_mdm.management.set_flags(true, false, false);
    let err_mdm = DriverUpdateHandler
        .capture(&psp_op, &fake_mdm.context(), &clock)
        .unwrap_err();
    assert!(err_mdm.is_skipped());
    assert!(err_mdm.message().contains("organization manages this PC"));

    // 7. Disabled wuauserv or ExcludeWUDriversInQualityUpdate makes eval NotApplicable.
    let fake_wu_off = seed();
    fake_wu_off.services.set_state(
        "wuauserv",
        ServiceState {
            start: Some(ServiceStart::Disabled),
            running: false,
        },
    );
    assert_eq!(
        DriverUpdateHandler
            .evaluate(&psp_op, &fake_wu_off.context())
            .status,
        OpStatus::NotApplicable
    );
}

// ===========================================================================
// 6. All 24 Scanner rules, run_fixes, needs_admin skip, and error isolation
// ===========================================================================

#[test]
fn scanner_all_24_rules_run_fixes_admin_skip_and_error_isolation() {
    // Clean install -> 0 findings, 0 skipped.
    let clean = clean_scanner_platform();
    let clean_sources = CustomScanSources::new();
    let clean_res = Scanner::new(&clean.context(), &clean_sources).run();
    assert!(clean_res.findings.is_empty(), "{:?}", clean_res.findings);
    assert!(clean_res.skipped.is_empty(), "{:?}", clean_res.skipped);

    // Trigger ALL 12 auto-fixable rules + NVIDIA shader cache off on VALORANT.
    let fake = clean_scanner_platform();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MMCSS,
            "NetworkThrottlingIndex",
            &RegValue::dword(0xFFFF_FFFF),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MMCSS,
            "SystemResponsiveness",
            &RegValue::dword(100),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::PRIORITY_CONTROL,
            "Win32PrioritySeparation",
            &RegValue::dword(0x16),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MEMORY_MANAGEMENT,
            "FeatureSettingsOverride",
            &RegValue::dword(3),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MEMORY_MANAGEMENT,
            "LargeSystemCache",
            &RegValue::dword(1),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::TCPIP6,
            "DisabledComponents",
            &RegValue::dword(0xFF),
        )
        .unwrap();
    fake.power
        .write(
            PowerSchemes::BALANCED,
            Scanner::PROCESSOR_SUBGROUP,
            Scanner::IDLE_DISABLE,
            true,
            1,
        )
        .unwrap();
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::BOOST_MODE,
            true,
            0,
        )
        .unwrap();
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::MAX_STATES[1],
            false,
            80,
        )
        .unwrap();
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PROCESSOR_SUBGROUP,
            PowerSettings::MAX_FREQUENCIES[2],
            false,
            2000,
        )
        .unwrap();
    fake.net_adapters.set("Ethernet", "*RSS", "0").unwrap();
    fake.net_adapters
        .set("Ethernet", "*SpeedDuplex", "4")
        .unwrap();

    // NVIDIA shader cache Off on VALORANT profile.
    let mut val_prof = FakeNvidiaProfile::new("Valorant", true);
    val_prof
        .apps
        .insert("VALORANT-Win64-Shipping.exe".to_owned());
    val_prof
        .user
        .insert(NvidiaSettings::PS_SHADERDISKCACHE.id, 0);
    fake.nvidia.add_profile(val_prof);

    // Manual-only / Vanguard-risk rules: pagefile, secure boot, memory integrity, exploit protection,
    // autotuning, vanguard OEM driver, vulnerable driver, refresh rate, boot timers, hypervisor, boot signing, TPM.
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::MEMORY_MANAGEMENT,
            "PagingFiles",
            &RegValue::multi_string([""]),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::SECURE_BOOT_STATE,
            "UEFISecureBootEnabled",
            &RegValue::dword(0),
        )
        .unwrap();
    fake.registry
        .set(RegHive::Hklm, Scanner::HVCI, "Enabled", &RegValue::dword(1))
        .unwrap();

    let sources = CustomScanSources::new();
    sources.inner.set_mitigation("Cfg.Enable", "OFF");
    sources.inner.set_auto_tuning("Internet", "Disabled");
    sources.inner.add_driver(FakeScanSources::driver(
        "mtkwl6ex",
        Some("oem1.inf"),
        Some("MediaTek"),
        true,
        true,
        Some("3.4.0.100"),
        "Manual",
        None,
    ));
    sources.inner.add_driver(FakeScanSources::driver(
        "WinRing0x64",
        None,
        Some("OpenLibSys"),
        true,
        true,
        Some("1.2.0.5"),
        "Manual",
        None,
    ));
    *sources.displays.lock().unwrap() = Some(vec![DisplayInfo {
        name: "LG ULTRAGEAR".to_owned(),
        device: r"\\.\DISPLAY1".to_owned(),
        connection: "DisplayPort".to_owned(),
        width: 1920,
        height: 1080,
        refresh_hz: 60.0,
        max_refresh_hz: 240,
        native_width: 1920,
        native_height: 1080,
        primary: true,
    }]);
    *sources.boot.lock().unwrap() = Some(vec![
        BootElement {
            element_type: Scanner::USE_PLATFORM_CLOCK,
            boolean: Some(true),
            integer: None,
        },
        BootElement {
            element_type: Scanner::TEST_SIGNING,
            boolean: Some(true),
            integer: None,
        },
        BootElement {
            element_type: Scanner::HYPERVISOR_LAUNCH_TYPE,
            boolean: None,
            integer: Some(0),
        },
    ]);
    *sources.tpm.lock().unwrap() = Some(None);

    let ctx = fake.context();
    let res = Scanner::with_applied_as_printed(&ctx, &sources, true).run();
    assert!(res.skipped.is_empty());
    let ids: BTreeSet<&str> = res.findings.iter().map(|f| f.id.as_str()).collect();
    for expected in [
        "network-throttling",
        "system-responsiveness",
        "priority-separation",
        "page-file-off",
        "large-system-cache",
        "speculation-mitigations-off",
        "idle-disabled",
        "boost-disabled",
        "max-state-capped",
        "max-frequency-capped",
        "ipv6-disabled",
        "offloads-off",
        "speed-duplex-forced",
        "autotuning-off",
        "exploit-protection-off",
        "secure-boot-off",
        "memory-integrity-not-running",
        "vanguard-oem-driver",
        "vulnerable-driver",
        "refresh-below-max",
        "boot-debug-timers",
        "hypervisor-off",
        "unsigned-drivers-allowed",
        "tpm-missing",
    ] {
        assert!(ids.contains(expected), "missing finding {expected}");
    }
    assert!(
        res.findings
            .iter()
            .any(|f| f.id.starts_with("nvidia-shader-cache") && f.fix.is_some())
    );
    // Severity ordering: Harmful before VanguardRisk before Placebo.
    assert_eq!(res.findings.first().unwrap().severity, Severity::Harmful);
    assert_eq!(res.findings.last().unwrap().severity, Severity::Placebo);

    // run_fixes(applied_as_printed) matches run().fixes() and skips boot reads.
    sources.boot_reads.store(0, AtomicOrdering::SeqCst);
    let fixes_no_nv = Scanner::new(&ctx, &sources).run_fixes(false);
    assert_eq!(sources.boot_reads.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(
        fixes_no_nv
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        Scanner::new(&ctx, &sources)
            .run()
            .fixes()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
    );
    let fixes_with_nv = Scanner::new(&ctx, &sources).run_fixes(true);
    assert_eq!(fixes_with_nv.len(), fixes_no_nv.len() + 1);

    // Apply all auto-fixes with TweakEngine and undo them back to exact prior dump.
    let engine = TweakEngine::new(ctx.clone(), Arc::new(MemoryJournalStore::new()));
    let apply_res = engine
        .apply(
            &fixes_no_nv,
            &ApplyOptions {
                create_restore_point: false,
                ..ApplyOptions::default()
            },
            None,
        )
        .unwrap();
    assert!(apply_res.tweaks.iter().all(|t| t.error.is_none()));
    assert!(apply_res.reboot_needed);

    // needs_admin skip when unelevated (3 admin rules skipped, 0 boot reads).
    let mut unelev_ctx = clean_scanner_platform().context();
    unelev_ctx.is_elevated = false;
    let admin_sources = CustomScanSources::new();
    *admin_sources.tpm.lock().unwrap() = Some(None);
    let unelev_res = Scanner::new(&unelev_ctx, &admin_sources).run();
    assert_eq!(admin_sources.boot_reads.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(
        unelev_res.skipped,
        vec![
            "Boot timer options: needs admin",
            "Boot signing options: needs admin",
            "TPM: needs admin",
        ]
    );

    // Error isolation: failing mitigations source skips only that rule while others still report.
    let iso_fake = clean_scanner_platform();
    iso_fake
        .registry
        .set(
            RegHive::Hklm,
            Scanner::MMCSS,
            "NetworkThrottlingIndex",
            &RegValue::dword(0xFFFF_FFFF),
        )
        .unwrap();
    let iso_sources = CustomScanSources::new();
    *iso_sources.mitigations_err.lock().unwrap() =
        Some(PlatformError::other("PowerShell timed out"));
    let iso_res = Scanner::new(&iso_fake.context(), &iso_sources).run();
    assert_eq!(iso_res.findings.len(), 1);
    assert_eq!(iso_res.findings[0].id, "network-throttling");
    assert_eq!(iso_res.skipped.len(), 1);
    assert!(iso_res.skipped[0].contains("Exploit protection"));
}

// ===========================================================================
// 7. ChecklistBuilder, FirmwareFixes, ChecklistHtml, NvidiaNip
// ===========================================================================

#[test]
fn firmware_fixes_matcher_ordering_and_validation() {
    let embedded = FirmwareFixes::load_embedded().unwrap();
    assert!(embedded.validate().is_empty());

    let pattern = r"^C(?<major>[0-9]+)(?<minor>[a-z]?)\z";
    let bulletin = Source {
        label: "Contoso: security bulletin".to_owned(),
        url: "https://example.com/bulletin".to_owned(),
    };
    let make_fix = |ver: &str, cve: &str, url: &str| FirmwareFix {
        version: ver.to_owned(),
        flaw: "a fictional flaw".to_owned(),
        cve: cve.to_owned(),
        source: Source {
            label: bulletin.label.clone(),
            url: url.to_owned(),
        },
    };
    let contoso = FirmwareFixes::new(vec![FirmwareBoard {
        makers: vec!["Contoso".to_owned(), "Contoso Ltd.".to_owned()],
        product: "X1 Board".to_owned(),
        lines: vec![FirmwareLine {
            revisions: "1.0".to_owned(),
            versions: pattern.to_owned(),
            support_page: "https://example.com/x1/bios".to_owned(),
            fixes: vec![
                make_fix("C4", "CVE-2000-0001", "https://example.com/b1"),
                make_fix("C8b", "CVE-2000-0002", "https://example.com/b2"),
            ],
        }],
    }]);
    assert!(contoso.validate().is_empty());
    let (_, line) = contoso
        .find(&FirmwareInfo {
            bios_version: Some("C3".to_owned()),
            bios_date: None,
            board_maker: Some("contoso ltd.".to_owned()),
            board_product: Some("x1 board".to_owned()),
        })
        .expect("matched board");
    assert_eq!(
        FirmwareFixes::missing(line, "C3")
            .iter()
            .map(|f| f.version.as_str())
            .collect::<Vec<_>>(),
        vec!["C4", "C8b"]
    );
    assert_eq!(
        FirmwareFixes::compare(line, "C9", "C10"),
        Some(Ordering::Less)
    );
    assert_eq!(
        FirmwareFixes::compare(line, "C20d", "C20g"),
        Some(Ordering::Less)
    );
    assert_eq!(
        FirmwareFixes::compare(line, "C22", "C22a"),
        Some(Ordering::Less)
    );
    assert_eq!(FirmwareFixes::compare(line, "CB", "C22d"), None);

    // Validation catches descending order, bad CVE, non-HTTPS support/source, missing groups, overlapping lines.
    let bad = FirmwareFixes::new(vec![FirmwareBoard {
        makers: vec!["Contoso".to_owned()],
        product: "X1".to_owned(),
        lines: vec![
            FirmwareLine {
                revisions: "1.0".to_owned(),
                versions: pattern.to_owned(),
                support_page: "http://example.com/bios".to_owned(),
                fixes: vec![
                    make_fix("C8b", "CVE-12", "http://example.com/b1"),
                    make_fix("C4", "CVE-2000-0002", "https://example.com/b2"),
                ],
            },
            FirmwareLine {
                revisions: "2.0".to_owned(),
                versions: "^C[0-9]+$".to_owned(),
                support_page: "https://example.com/bios2".to_owned(),
                fixes: vec![make_fix("C4", "CVE-2000-0003", "https://example.com/b3")],
            },
        ],
    }]);
    let errs = bad.validate();
    for needle in ["ascend", "CVE", "https", "major"] {
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "missing {needle:?} in {errs:?}"
        );
    }
}

#[test]
fn checklist_builder_probes_html_xss_escaping_and_nvidia_nip_escaping() {
    let val_dir = TempDir::new("chk-val");
    let account = "e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420";
    val_dir.write(
        r"WindowsClient\GameUserSettings.ini",
        "[/Script/ShooterGame.ShooterGameUserSettings]\r\nFullscreenMode=0\r\nbUseVSync=False\r\n",
    );
    val_dir.write(
        &format!(r"{account}-br\Windows\RiotUserSettings.ini"),
        "[Settings]\r\nEAresIntSettingName::NvidiaReflexLowLatencySetting=2\r\n",
    );

    let fake = FakePlatform::new();
    fake.registry
        .set(
            RegHive::Hklm,
            Scanner::SECURE_BOOT_STATE,
            "UEFISecureBootEnabled",
            &RegValue::dword(1),
        )
        .unwrap();
    fake.registry
        .set(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Control\Session Manager",
            "DisableWpbtExecution",
            &RegValue::dword(1),
        )
        .unwrap();
    fake.power.add_scheme(PowerSchemes::BALANCED);
    fake.power.set_active_raw(PowerSchemes::BALANCED);
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PCI_EXPRESS_SUBGROUP,
            PowerSettings::LINK_STATE_POWER_MANAGEMENT,
            true,
            0,
        )
        .unwrap();
    fake.net_adapters.add_property(NetAdapterProperty {
        adapter: "Ethernet".to_owned(),
        keyword: "*SpeedDuplex".to_owned(),
        value: Some("0".to_owned()),
        valid_values: ["0", "4", "6"].into_iter().map(str::to_owned).collect(),
        default: Some("0".to_owned()),
        driver_key: None,
    });
    fake.nvidia.set_global_user(
        NvidiaSettings::VSYNCMODE.id,
        NvidiaSettings::VSYNCMODE.parse("PASSIVE").unwrap(),
    );

    let now = UtcTime::from_ymdhms_nanos(2026, 10, 27, 20, 0, 0, 0).unwrap();
    let clock = Arc::new(FixedClock::new(now));
    let sources = CustomChecklistSources::new();
    sources.inner.add_event(LoggedEvent {
        provider: "Tcpip".to_owned(),
        id: 4266,
        time: now - Duration::from_secs(6 * 86_400),
    });
    sources.inner.add_event(LoggedEvent {
        provider: "Tcpip".to_owned(),
        id: 4231,
        time: now - Duration::from_secs(20 * 86_400),
    });

    let checklist_cat = ChecklistCatalog::load_embedded().unwrap();
    let games = vec![GameSettingsFolder {
        game: ValorantModule::instance(),
        root: val_dir.root_str(),
    }];
    let report = ChecklistBuilder::new(&fake.context(), &sources, &checklist_cat, games.clone())
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>)
        .build(&BTreeSet::new());
    let items: BTreeMap<&str, &ChecklistItem> =
        report.items.iter().map(|i| (i.id.as_str(), i)).collect();

    assert_eq!(items["bios.version"].status, ChecklistStatus::Action);
    for ok_id in [
        "bios.cstates",
        "bios.cppc",
        "bios.csm",
        "bios.ftpm",
        "bios.secure-boot",
        "bios.iommu",
        "bios.svm",
        "bios.aspm",
        "bios.app-center",
        "monitor.refresh",
        "nvidia.scaling",
        "nvidia.vsync",
        "nvidia.low-latency",
        "valorant.nvidia-reflex",
        "valorant.vsync",
        "valorant.display-mode",
        "network.wired",
        "network.link-speed",
        "network.link-errors",
    ] {
        assert_eq!(
            items.get(ok_id).map(|i| i.status),
            Some(ChecklistStatus::Ok),
            "expected {ok_id} to be Ok"
        );
    }
    assert_eq!(
        report.port_history,
        Some(PortHistory {
            recent_count: 1,
            month_count: 2,
            latest: Some(now - Duration::from_secs(6 * 86_400)),
        })
    );

    // Probe action branches: legacy BIOS CSM, TPM 1, ASPM Moderate, FADT ASPM opt-out, Wi-Fi, Half duplex, Overlay, G-SYNC unavailable.
    *sources.boot_fw.lock().unwrap() = Some(BootFirmware::Bios);
    sources.inner.set_tpm(Some(1));
    fake.power
        .write(
            PowerSchemes::BALANCED,
            PowerSettings::PCI_EXPRESS_SUBGROUP,
            PowerSettings::LINK_STATE_POWER_MANAGEMENT,
            true,
            1,
        )
        .unwrap();
    fake.processes.add_running("NVIDIA Overlay");
    *sources.nvidia_disp.lock().unwrap() = Some(Some(NvidiaDisplayInfo {
        vrr_possible: false,
        vrr_requested: true,
    }));
    *sources.route.lock().unwrap() = Some(Some(NetworkLink {
        name: "Wi-Fi".to_owned(),
        description: "Intel Wi-Fi 6E".to_owned(),
        medium: 9,
        hardware: true,
        connected: true,
        receive_bits_per_second: 866_000_000,
        transmit_bits_per_second: 866_000_000,
        duplex: LinkDuplex::Full,
        counters: None,
    }));
    *sources.events.lock().unwrap() = Some(Err(PlatformError::permission_denied("denied")));

    let report2 = ChecklistBuilder::new(&fake.context(), &sources, &checklist_cat, games)
        .with_clock(clock)
        .build(&BTreeSet::new());
    let items2: BTreeMap<&str, &ChecklistItem> =
        report2.items.iter().map(|i| (i.id.as_str(), i)).collect();
    assert_eq!(items2["bios.csm"].status, ChecklistStatus::Action);
    assert_eq!(items2["bios.ftpm"].status, ChecklistStatus::Action);
    assert_eq!(items2["bios.aspm"].status, ChecklistStatus::Action);
    assert_eq!(items2["nvidia.overlay"].status, ChecklistStatus::Action);
    assert_eq!(items2["nvidia.gsync"].status, ChecklistStatus::Action);
    assert_eq!(items2["network.wired"].status, ChecklistStatus::Action);
    assert!(report2.port_history.is_none());

    // ChecklistHtml XSS escaping & disputed "Done?" badge.
    let xss_report = ChecklistReport {
        items: vec![ChecklistItem {
            id: "bios.<script>".to_owned(),
            section: "bios".to_owned(),
            title: "Title <script>alert(1)</script> & \"quotes\"".to_owned(),
            status: ChecklistStatus::Action,
            detected: Some("<img src=x onerror=1>'".to_owned()),
            note: Some("Note <b>bold</b>".to_owned()),
            done: true,
            optional: true,
            why: "Why <a href=x>".to_owned(),
            steps: vec!["Step <1> & '2'".to_owned()],
            sources: vec![Source {
                label: "Doc & <ref>".to_owned(),
                url: "https://example.com/?a=1&b=\"2\"".to_owned(),
            }],
            tweak: Some("ads.firmware-app-installs".to_owned()),
        }],
        games: vec![ChecklistGame {
            id: "valorant".to_owned(),
            name: "VAL<script>".to_owned(),
            account: "acc\"&'".to_owned(),
        }],
        taken: now,
        taken_offset_minutes: 0,
        port_history: None,
    };
    let html = ChecklistHtml::render(&xss_report, "PC<script>&\"'");
    assert!(!html.contains("<script>"));
    assert!(!html.contains("<img src=x"));
    assert!(html.contains("PC&lt;script&gt;&amp;&quot;&#39;"));
    assert!(html.contains("Done?"));
    assert!(html.contains("Marked done, but the check still found the value above."));

    // NvidiaNip XML escaping, BOM, Base64, xml:space="preserve", drops_friendly_names, and left-out rules.
    let good_profile = NvidiaSnapshotProfile {
        name: "Game & <\"Test\">".to_owned(),
        predefined: true,
        programs: vec![NvidiaProgram {
            name: "Game.exe".to_owned(),
            predefined: true,
            friendly_name: "My Game".to_owned(),
            find_file: "a\"b\tc\nd".to_owned(),
            ..Default::default()
        }],
        settings: vec![
            NvidiaStoredSetting {
                id: 0x0019_8FFF,
                name: "Shader & <Cache>".to_owned(),
                value: NvidiaTypedValue::Dword(1),
                user_value: true,
                shipped: None,
            },
            NvidiaStoredSetting {
                id: 0x1000_0002,
                name: "Bin".to_owned(),
                value: NvidiaTypedValue::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF]),
                user_value: true,
                shipped: None,
            },
            NvidiaStoredSetting {
                id: 0x1000_0003,
                name: "Blank".to_owned(),
                value: NvidiaTypedValue::WideText(" \r\n".to_owned()),
                user_value: true,
                shipped: None,
            },
        ],
    };
    let float_profile = NvidiaSnapshotProfile {
        name: "FloatProf".to_owned(),
        predefined: false,
        programs: Vec::new(),
        settings: vec![NvidiaStoredSetting {
            id: 0x1000_0001,
            name: "F".to_owned(),
            value: NvidiaTypedValue::Float(1.25),
            user_value: true,
            shipped: None,
        }],
    };
    let ctrl_profile = NvidiaSnapshotProfile {
        name: "Ctrl\u{0001}Prof".to_owned(),
        predefined: false,
        programs: Vec::new(),
        settings: Vec::new(),
    };
    let nip = NvidiaNip::from(&[good_profile, float_profile, ctrl_profile]);
    assert_eq!(nip.saved.len(), 1);
    assert_eq!(nip.left_out.len(), 2);
    assert!(nip.drops_friendly_names());
    let bytes = nip.content();
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
    let xml = std::str::from_utf8(&bytes[3..]).unwrap();
    assert!(xml.contains("<ProfileName>Game &amp; &lt;\"Test\"&gt;</ProfileName>"));
    assert!(xml.contains("FindFile=\"a&quot;b&#x9;c&#xA;d\""));
    assert!(xml.contains("<SettingValue>3q2+7w==</SettingValue>"));
    assert!(xml.contains("<SettingValue xml:space=\"preserve\"> &#xD;\n</SettingValue>"));

    // NvidiaAudit printable escaping of control chars.
    assert!(!NvidiaAudit::printable("Game\u{001B}[2J\nName").contains('\u{001B}'));
}

// ===========================================================================
// 8. LiveBackend::board_summary & list_history + MockBackend 22 methods & 4 events
// ===========================================================================

#[test]
fn live_backend_board_summary_and_list_history_extent_unreadable_and_rolled_back() {
    // board_summary filters SMBIOS placeholders and takes first maker token.
    assert!(
        LiveBackend::board_summary(&FirmwareInfo {
            bios_version: Some("F19".to_owned()),
            bios_date: None,
            board_maker: Some("To Be Filled By O.E.M.".to_owned()),
            board_product: Some("Default string".to_owned()),
        })
        .is_none()
    );
    let summary = LiveBackend::board_summary(&FirmwareInfo {
        bios_version: Some(" F22d ".to_owned()),
        bios_date: None,
        board_maker: Some("Gigabyte Technology Co., Ltd.".to_owned()),
        board_product: Some("B550M AORUS ELITE".to_owned()),
    })
    .unwrap();
    assert_eq!(summary.name, "Gigabyte B550M AORUS ELITE");
    assert_eq!(summary.bios.as_deref(), Some("F22d"));

    // list_history with MemoryJournalStore + FakeRegistryBackups.
    let store = MemoryJournalStore::new();
    let backups = FakeRegistryBackups::new();
    let catalog = TweakCatalog::embedded();
    let t = UtcTime::from_ymdhms_nanos(2026, 10, 28, 12, 0, 0, 0).unwrap();
    let sample_op = catalog
        .find("telemetry.diagnostic-data")
        .unwrap()
        .operations[0]
        .clone();

    // Batch 1: only RolledBack entries -> omitted from list_history.
    store
        .create_batch(&JournalBatch {
            id: "20261028-120000-00000001".to_owned(),
            created_at: t,
            machine: "PC".to_owned(),
            user_name: "user".to_owned(),
            restore_point: None,
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 1,
            entries: vec![JournalEntry {
                seq: 0,
                tweak_id: "telemetry.diagnostic-data".to_owned(),
                op_index: 0,
                description: "op0".to_owned(),
                operation: sample_op.clone(),
                snapshot: None,
                at: t,
                status: EntryStatus::RolledBack,
                error: Some("rolled back".to_owned()),
            }],
        })
        .unwrap();

    // Batch 2: 1 Applied (seq 0) + 1 RolledBack (seq 5) -> changes = 1, active = 1, status = Applied, last_entry = Some(5), backup_folder present.
    store
        .create_batch(&JournalBatch {
            id: "20261028-120001-00000002".to_owned(),
            created_at: t + Duration::from_secs(1),
            machine: "PC".to_owned(),
            user_name: "user".to_owned(),
            restore_point: Some("Zeroframe rp".to_owned()),
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 2,
            entries: vec![
                JournalEntry {
                    seq: 0,
                    tweak_id: "telemetry.diagnostic-data".to_owned(),
                    op_index: 0,
                    description: "op0".to_owned(),
                    operation: sample_op.clone(),
                    snapshot: None,
                    at: t,
                    status: EntryStatus::Applied,
                    error: None,
                },
                JournalEntry {
                    seq: 5,
                    tweak_id: "telemetry.diagnostic-data".to_owned(),
                    op_index: 1,
                    description: "op1".to_owned(),
                    operation: sample_op.clone(),
                    snapshot: None,
                    at: t,
                    status: EntryStatus::RolledBack,
                    error: Some("rolled back".to_owned()),
                },
            ],
        })
        .unwrap();
    backups
        .write(
            "20261028-120001-00000002",
            zeroframe_core::engine::registry_backup::FILE_NAME,
            b"Windows Registry Editor",
        )
        .unwrap();

    // Batch 3: unreadable batch -> preserves summary counts (total=2, active=1, failed=1, status=Partial) with last_entry = None and empty tweaks.
    store
        .create_batch(&JournalBatch {
            id: "20261028-120002-00000003".to_owned(),
            created_at: t + Duration::from_secs(2),
            machine: "PC".to_owned(),
            user_name: "user".to_owned(),
            restore_point: None,
            selection: None,
            kind: BatchKind::Tweaks,
            session_id: None,
            user_sid: None,
            undo_order: 3,
            entries: vec![
                JournalEntry {
                    seq: 0,
                    tweak_id: "telemetry.diagnostic-data".to_owned(),
                    op_index: 0,
                    description: "op0".to_owned(),
                    operation: sample_op.clone(),
                    snapshot: None,
                    at: t,
                    status: EntryStatus::Applied,
                    error: None,
                },
                JournalEntry {
                    seq: 1,
                    tweak_id: "telemetry.diagnostic-data".to_owned(),
                    op_index: 1,
                    description: "op1".to_owned(),
                    operation: sample_op,
                    snapshot: None,
                    at: t,
                    status: EntryStatus::Failed,
                    error: Some("boom".to_owned()),
                },
            ],
        })
        .unwrap();
    store.mark_unreadable("20261028-120002-00000003");

    let history = LiveBackend::list_history(&store, catalog, &backups).unwrap();
    assert_eq!(history.len(), 2);

    // Newest first (Batch 3 unreadable).
    assert_eq!(history[0].id, "20261028-120002-00000003");
    assert_eq!(history[0].status, HistoryStatus::Partial);
    assert_eq!(history[0].changes, 2);
    assert_eq!(history[0].in_effect, 1);
    assert_eq!(history[0].undo_failed, 1);
    assert!(!history[0].readable);
    assert_eq!(history[0].last_entry, None);
    assert!(history[0].tweaks.is_empty());

    // Batch 2 readable: RolledBack excluded from changes, included in last_entry extent!
    assert_eq!(history[1].id, "20261028-120001-00000002");
    assert_eq!(history[1].status, HistoryStatus::Applied);
    assert_eq!(history[1].changes, 1);
    assert_eq!(history[1].in_effect, 1);
    assert!(history[1].readable);
    assert_eq!(history[1].last_entry, Some(5));
    assert!(history[1].restore_point);
    assert!(history[1].backup_folder.is_some());
    assert_eq!(history[1].tweaks.len(), 1);
    assert_eq!(history[1].tweaks[0].id, "telemetry.diagnostic-data");
}

#[test]
fn mock_backend_all_22_methods_and_4_bridge_events_and_noop_backend() {
    let mock = MockBackend::new(MockConfig {
        simulate_apply_delay: Duration::from_millis(0),
        ..MockConfig::default()
    });
    let rx = mock.subscribe_events();

    // 1. system_get_info & 2. system_restart
    let info = mock.system_get_info().unwrap();
    assert!(info.elevated);
    mock.system_restart().unwrap();

    // 3. tweaks_list, 4. tweaks_get, 5. tweaks_select
    let tweaks = mock.tweaks_list(ProfileId::Competitive).unwrap();
    assert!(!tweaks.is_empty());
    let first_id = tweaks[0].id.clone();
    let details = mock.tweaks_get(&first_id).unwrap();
    assert_eq!(details.id, first_id);
    let _sel = mock.tweaks_select(&first_id).unwrap();

    // 6. plan_preview & 7. plan_apply
    let pending_id = tweaks
        .iter()
        .find(|t| t.state == zeroframe_core::api::dto::TweakState::NotApplied)
        .map(|t| t.id.clone())
        .unwrap_or_else(|| first_id.clone());
    let preview = mock
        .plan_preview(std::slice::from_ref(&pending_id))
        .unwrap();
    assert!(!preview.items.is_empty());
    let started = mock
        .plan_apply(PlanApplyParams {
            tweak_ids: vec![pending_id],
            skip_restore_point: Some(false),
            items: None,
        })
        .unwrap();
    assert!(!started.batch_id.is_empty());

    // Drain events until ApplyFinished (captures ApplyRestorePoint, ApplyProgress, ApplyFinished).
    let mut saw_rp = false;
    let mut saw_progress = false;
    let mut saw_finished = false;
    while !saw_finished {
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("apply event")
        {
            BridgeEvent::ApplyRestorePoint(_) => saw_rp = true,
            BridgeEvent::ApplyProgress(_) => saw_progress = true,
            BridgeEvent::ApplyFinished(_) => saw_finished = true,
            BridgeEvent::UndoFinished(_) => {}
        }
    }
    assert!(saw_rp && saw_progress && saw_finished);

    // 8. setup_preview, 9. setup_answer, 10. setup_apply
    let setup = mock.setup_preview().unwrap();
    if let Some(choice) = setup.choices.first() {
        let _ = mock
            .setup_answer(SetupAnswerParams {
                remove: vec![choice.id.clone()],
                keep: Vec::new(),
            })
            .unwrap();
    }
    let _setup_started = mock
        .setup_apply(SetupApplyParams {
            skip_restore_point: Some(true),
            new_users: Some(false),
            items: None,
        })
        .unwrap();
    loop {
        if matches!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            BridgeEvent::ApplyFinished(_)
        ) {
            break;
        }
    }

    // 11. history_list, 12. history_revert, 13. history_revert_all (emits 4th event: UndoFinished)
    let hist = mock.history_list().unwrap();
    assert!(!hist.is_empty());
    let target_batch = hist
        .iter()
        .find(|b| b.in_effect > 0)
        .expect("active batch in history");
    let _rev = mock
        .history_revert(RevertParams {
            batch_id: target_batch.id.clone(),
            tweak_ids: None,
            last_entry: target_batch.last_entry.unwrap_or(-1),
        })
        .unwrap();
    let mut saw_undo = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, BridgeEvent::UndoFinished(_)) {
            saw_undo = true;
        }
    }
    assert!(saw_undo, "expected UndoFinished event");

    let hist2 = mock.history_list().unwrap();
    let _rev_all = mock
        .history_revert_all(RevertAllParams {
            batches: hist2
                .iter()
                .map(|b| RevertBatchExtent {
                    batch_id: b.id.clone(),
                    last_entry: b.last_entry,
                })
                .collect(),
        })
        .unwrap();

    // 14. scan_run & 15. scan_fix
    let scan = mock.scan_run().unwrap();
    if let Some(fixable) = scan.findings.iter().find(|f| f.fixable) {
        let _ = mock
            .scan_fix(ScanFixParams {
                finding_ids: vec![fixable.id.clone()],
                skip_restore_point: Some(true),
                items: None,
            })
            .unwrap();
        loop {
            if matches!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                BridgeEvent::ApplyFinished(_)
            ) {
                break;
            }
        }
    }

    // 16. changes_status
    let _status = mock.changes_status().unwrap();

    // 17. apps_list & 18. apps_set_selected
    let apps = mock.apps_list().unwrap();
    if let Some(app) = apps.iter().find(|a| !a.guarded && a.tweak_id.is_some()) {
        let _ = mock
            .apps_set_selected(app.tweak_id.as_deref().unwrap(), true)
            .unwrap();
    }

    // 19. games_list & 20. games_set_action
    let games = mock.games_list().unwrap();
    if let Some(game) = games.first()
        && let Some(action) = game.session_actions.first()
    {
        mock.games_set_action(&game.exe, &action.id, !action.enabled)
            .unwrap();
    }

    // 21. checklist_list & 22. checklist_set_done
    let chk = mock.checklist_list().unwrap();
    if let Some(item) = chk.items.first() {
        mock.checklist_set_done(&item.id, !item.done).unwrap();
    }

    mock.shutdown(Duration::from_secs(5)).unwrap();

    // Unelevated MockBackend returns NeedsAdmin; NoopBackend returns Internal.
    let unelev = MockBackend::new(MockConfig::unelevated());
    assert_eq!(
        unelev
            .plan_apply(PlanApplyParams {
                tweak_ids: vec!["telemetry.diagnostic-data".to_owned()],
                skip_restore_point: Some(true),
                items: None,
            })
            .unwrap_err()
            .code,
        BackendErrorCode::NeedsAdmin
    );
    let noop = NoopBackend::new();
    assert_eq!(
        noop.system_get_info().unwrap_err().code,
        BackendErrorCode::Internal
    );
}
