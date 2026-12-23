//! Read-only hardware, firmware, display, GPU, network, and System event log sources for the
//! Zeroframe checklist.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsChecklistSources.cs`.
//!
//! Nothing in this module writes system state, requires elevation, or opens another process.
//! Each read (except `system_events`) is cached for the lifetime of a [`WindowsChecklistSources`]
//! instance; create a new instance to re-read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
    GetLastError,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
    IDXGIFactory1,
};
use windows::Win32::NetworkManagement::IpHelper::GetBestInterfaceEx;
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR, SOCKADDR_IN,
    SOCKADDR_IN6,
};
use windows::Win32::System::EventLog::{
    EVT_HANDLE, EVT_VARIANT, EVT_VARIANT_TYPE, EVT_VARIANT_TYPE_ARRAY, EVT_VARIANT_TYPE_MASK,
    EvtClose, EvtCreateRenderContext, EvtNext, EvtQuery, EvtQueryChannelPath,
    EvtQueryReverseDirection, EvtRender, EvtRenderContextSystem, EvtRenderContextValues,
    EvtRenderEventValues, EvtSystemEventID, EvtSystemProviderName, EvtSystemTimeCreated,
    EvtVarTypeByte, EvtVarTypeFileTime, EvtVarTypeHexInt32, EvtVarTypeHexInt64, EvtVarTypeInt16,
    EvtVarTypeInt32, EvtVarTypeInt64, EvtVarTypeNull, EvtVarTypeSByte, EvtVarTypeString,
    EvtVarTypeUInt16, EvtVarTypeUInt32, EvtVarTypeUInt64,
};
use windows::Win32::System::SystemInformation::{
    ACPI, EnumSystemFirmwareTables, FIRMWARE_TYPE, FirmwareTypeBios, FirmwareTypeUefi,
    GetFirmwareType, GetSystemFirmwareTable, GetTickCount64,
};
use windows::Win32::System::Threading::GetActiveProcessorCount;
use windows::Win32::System::TpmBaseServices::{
    TPM_DEVICE_INFO, TPM_VERSION_12, TPM_VERSION_20, Tbsi_GetDeviceInfo,
};
use windows_core::PCWSTR;
use zeroframe_core::model::{DateOnly, Duration, RegHive, UtcTime};
use zeroframe_core::platform::{
    BootFirmware, ChecklistDisplay, ChecklistSources, CpuPowerInfo, DisplayInfo,
    DisplayRefreshRates, FirmwareInfo, GpuMemory, InstalledProgram, LinkCounters, LinkDuplex,
    LoggedEvent, MemoryModule, NetAdapterProperty, NetworkLink, NvidiaDisplayInfo,
    NvidiaDriverInfo, PlatformError, PlatformResult, ProcessorInfo,
};

use crate::displays;
use crate::nvapi::WindowsNvidiaProfiles;
use crate::registry::{self, RegKey};
use crate::wmi::{self, WmiValue};

const CIMV2: &str = r"root\cimv2";
const STANDARD_CIMV2: &str = r"root\StandardCimv2";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const PROCESSOR_POWER_PROVIDER: &str = "Microsoft-Windows-Kernel-Processor-Power";
const PROCESSOR_POWER_EVENT: i32 = 55;

// NDIS_STATISTICS_FLAGS for directed/multicast/broadcast frames and errors from ntddndis.h.
const RECEIVE_FRAMES_COUNTED: u32 = 0x007;
const SEND_FRAMES_COUNTED: u32 = 0x1C0;
const RECEIVE_ERRORS_COUNTED: u32 = 0x020;
const SEND_ERRORS_COUNTED: u32 = 0x400;

// TBS_RESULT codes from tbs.h.
const TBS_SUCCESS: u32 = 0;
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

// Event 55's fields, read by name: CPU Number within processor Group, IdleStateCount,
// PerformanceImplementation (3 = ACPI CPPC).
const POWER_FIELDS: [&str; 4] = [
    "Event/EventData/Data[@Name='Group']",
    "Event/EventData/Data[@Name='Number']",
    "Event/EventData/Data[@Name='IdleStateCount']",
    "Event/EventData/Data[@Name='PerformanceImplementation']",
];

// What boards leave in SMBIOS strings the maker didn't fill in.
const SMBIOS_PLACEHOLDERS: [&str; 2] = ["Default string", "To be filled by O.E.M."];

// Documentation addresses (RFC 5737 TEST-NET-3, RFC 3849): public, so the routing lookup follows
// whatever carries internet traffic and no real service has a route of its own.
const PUBLIC_IPV4: [u8; 4] = [203, 0, 113, 1];
const PUBLIC_IPV6: [u8; 16] = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

/// Live Windows implementation of [`ChecklistSources`].
///
/// Caches each hardware/OS reading for the instance's lifetime (except `system_events`), because
/// multiple checklist rules inspect the same source.
#[derive(Default)]
pub struct WindowsChecklistSources {
    firmware: OnceLock<PlatformResult<FirmwareInfo>>,
    boot_firmware: OnceLock<PlatformResult<BootFirmware>>,
    acpi_tables: OnceLock<PlatformResult<BTreeSet<String>>>,
    acpi_table_cache: Mutex<HashMap<String, Vec<u8>>>,
    tpm_version: OnceLock<PlatformResult<Option<i32>>>,
    memory: OnceLock<PlatformResult<Vec<MemoryModule>>>,
    processor: OnceLock<PlatformResult<ProcessorInfo>>,
    processor_power: OnceLock<PlatformResult<Vec<CpuPowerInfo>>>,
    displays: OnceLock<PlatformResult<Vec<DisplayInfo>>>,
    desktop_display: OnceLock<PlatformResult<Option<ChecklistDisplay>>>,
    display_refresh: OnceLock<PlatformResult<Option<DisplayRefreshRates>>>,
    graphics_adapters: OnceLock<PlatformResult<Vec<GpuMemory>>>,
    nvidia_display: OnceLock<PlatformResult<Option<NvidiaDisplayInfo>>>,
    nvidia_driver: OnceLock<PlatformResult<Option<NvidiaDriverInfo>>>,
    programs: OnceLock<PlatformResult<Vec<InstalledProgram>>>,
    default_route: OnceLock<PlatformResult<Option<NetworkLink>>>,
    speed_duplex_cache: Mutex<HashMap<String, Option<NetAdapterProperty>>>,
}

impl WindowsChecklistSources {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the `*SpeedDuplex` advanced property for `adapter` via WMI with `AllProperties = true`,
    /// caching the result per adapter name (case-insensitively).
    pub fn speed_duplex(&self, adapter: &str) -> Option<NetAdapterProperty> {
        let key = adapter.to_ascii_lowercase();
        if let Ok(cache) = self.speed_duplex_cache.lock()
            && let Some(cached) = cache.get(&key)
        {
            return cached.clone();
        }
        let value = read_speed_duplex(adapter);
        if let Ok(mut cache) = self.speed_duplex_cache.lock() {
            cache.insert(key, value.clone());
        }
        value
    }

    fn is_desktop_source(&self, device: &str) -> PlatformResult<bool> {
        Ok(self
            .desktop_display()?
            .is_some_and(|d| d.device.eq_ignore_ascii_case(device)))
    }
}

impl ChecklistSources for WindowsChecklistSources {
    fn firmware(&self) -> PlatformResult<FirmwareInfo> {
        self.firmware.get_or_init(read_firmware).clone()
    }

    fn boot_firmware(&self) -> PlatformResult<BootFirmware> {
        self.boot_firmware.get_or_init(read_boot_firmware).clone()
    }

    fn acpi_tables(&self) -> PlatformResult<BTreeSet<String>> {
        self.acpi_tables.get_or_init(read_acpi_tables).clone()
    }

    fn acpi_table(&self, signature: &str) -> PlatformResult<Option<Vec<u8>>> {
        if signature.len() != 4 || !signature.is_ascii() {
            return Err(PlatformError::invalid_data(format!(
                "An ACPI table signature is four ASCII characters, not \"{signature}\"."
            )));
        }
        if !self.acpi_tables()?.contains(signature) {
            return Ok(None);
        }
        if let Ok(cache) = self.acpi_table_cache.lock()
            && let Some(existing) = cache.get(signature)
        {
            return Ok(Some(existing.clone()));
        }
        let bytes = read_acpi_table(signature)?;
        if let Ok(mut cache) = self.acpi_table_cache.lock() {
            cache.insert(signature.to_owned(), bytes.clone());
        }
        Ok(Some(bytes))
    }

    fn tpm_version(&self) -> PlatformResult<Option<i32>> {
        self.tpm_version.get_or_init(read_tpm_version).clone()
    }

    fn memory(&self) -> PlatformResult<Vec<MemoryModule>> {
        self.memory.get_or_init(read_memory).clone()
    }

    fn processor(&self) -> PlatformResult<ProcessorInfo> {
        self.processor.get_or_init(read_processor).clone()
    }

    fn processor_power(&self) -> PlatformResult<Vec<CpuPowerInfo>> {
        self.processor_power
            .get_or_init(read_processor_power)
            .clone()
    }

    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        self.displays
            .get_or_init(displays::read_checklist_displays)
            .clone()
    }

    fn desktop_display(&self) -> PlatformResult<Option<ChecklistDisplay>> {
        self.desktop_display
            .get_or_init(displays::read_desktop_display)
            .clone()
    }

    fn display_refresh(&self, device: &str) -> PlatformResult<Option<DisplayRefreshRates>> {
        if !self.is_desktop_source(device)? {
            return Ok(None);
        }
        self.display_refresh
            .get_or_init(|| match self.desktop_display()? {
                Some(display) => Ok(displays::read_display_refresh(&display)),
                None => Ok(None),
            })
            .clone()
    }

    fn graphics_adapters(&self) -> PlatformResult<Vec<GpuMemory>> {
        self.graphics_adapters
            .get_or_init(read_graphics_adapters)
            .clone()
    }

    fn nvidia_display(&self, device: &str) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        if !self.is_desktop_source(device)? {
            return Ok(None);
        }
        self.nvidia_display
            .get_or_init(|| match self.desktop_display()? {
                Some(display) => Ok(WindowsNvidiaProfiles::new()
                    .nvidia_display(&display.device)
                    .ok()
                    .flatten()),
                None => Ok(None),
            })
            .clone()
    }

    fn nvidia_driver(&self) -> PlatformResult<Option<NvidiaDriverInfo>> {
        self.nvidia_driver
            .get_or_init(|| WindowsNvidiaProfiles::new().driver_info())
            .clone()
    }

    fn programs(&self) -> PlatformResult<Vec<InstalledProgram>> {
        self.programs.get_or_init(read_programs).clone()
    }

    fn default_route(&self) -> PlatformResult<Option<NetworkLink>> {
        self.default_route.get_or_init(read_default_route).clone()
    }

    fn system_events(
        &self,
        provider: &str,
        ids: &[i32],
        within: Duration,
    ) -> PlatformResult<Vec<LoggedEvent>> {
        let now = UtcTime::now();
        let min_time =
            UtcTime::from_ymdhms_nanos(1, 1, 1, 0, 0, 0, 0).unwrap_or(UtcTime::UNIX_EPOCH);
        let since = match now.checked_sub(within) {
            Some(t) if t >= min_time => t,
            _ => min_time,
        };
        let mut events = read_system_log_events(provider, ids, since)?;
        order_by_event_time(&mut events);
        Ok(events)
    }
}

// ---------------------------------------------------------------------------
// Firmware, ACPI & TPM
// ---------------------------------------------------------------------------

fn read_firmware() -> PlatformResult<FirmwareInfo> {
    let bios_rows = wmi::query(
        CIMV2,
        "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS",
        &["SMBIOSBIOSVersion", "ReleaseDate"],
    )?;
    let board_rows = wmi::query(
        CIMV2,
        "SELECT Manufacturer, Product FROM Win32_BaseBoard",
        &["Manufacturer", "Product"],
    )?;

    let bios = bios_rows.first();
    let board = board_rows.first();

    let bios_version = bios.and_then(|r| smbios(r.get_str("SMBIOSBIOSVersion")));
    // ReleaseDate is a CIM datetime (yyyyMMddHHmmss.ffffff+zzz) built from the SMBIOS date, which
    // carries no time or timezone; take the YYYYMMDD prefix as written.
    let bios_date = bios
        .and_then(|r| r.get_str("ReleaseDate"))
        .and_then(|text| text.get(..8))
        .and_then(DateOnly::parse_compact_ymd);
    let board_maker = board.and_then(|r| smbios(r.get_str("Manufacturer")));
    let board_product = board.and_then(|r| smbios(r.get_str("Product")));

    Ok(FirmwareInfo {
        bios_version,
        bios_date,
        board_maker,
        board_product,
    })
}

fn read_boot_firmware() -> PlatformResult<BootFirmware> {
    let mut firmware_type = FIRMWARE_TYPE::default();
    // SAFETY: `&mut firmware_type` is a valid out-pointer for `GetFirmwareType`.
    unsafe { GetFirmwareType(&mut firmware_type) }
        .map_err(|e| PlatformError::other(format!("Can't read the firmware type: {e}")))?;

    #[allow(non_upper_case_globals)]
    let firmware = match firmware_type {
        FirmwareTypeUefi => BootFirmware::Uefi,
        FirmwareTypeBios => BootFirmware::Bios,
        _ => BootFirmware::Unknown,
    };
    Ok(firmware)
}

fn read_acpi_tables() -> PlatformResult<BTreeSet<String>> {
    let mut tables = BTreeSet::new();
    // SAFETY: `None` buffer queries the required byte size for the ACPI firmware table ID list.
    let size = unsafe { EnumSystemFirmwareTables(ACPI, None) };
    if size == 0 {
        // SAFETY: Reads the calling thread's last Win32 error set by `EnumSystemFirmwareTables`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SUCCESS {
            return Ok(tables);
        }
        return Err(PlatformError::other(format!(
            "Can't list the ACPI tables (error {}).",
            err.0
        )));
    }

    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` has `size` writable bytes for the ACPI table ID array.
    let written = unsafe { EnumSystemFirmwareTables(ACPI, Some(&mut buffer)) };
    if written == 0 || written > size {
        // SAFETY: Reads the calling thread's last Win32 error set by `EnumSystemFirmwareTables`.
        let err = unsafe { GetLastError() };
        return Err(PlatformError::other(format!(
            "Can't list the ACPI tables (error {}).",
            err.0
        )));
    }

    for chunk in buffer[..written as usize].as_chunks::<4>().0 {
        let sig: String = chunk
            .iter()
            .map(|&b| if b <= 0x7F { b as char } else { '?' })
            .collect();
        tables.insert(sig);
    }
    Ok(tables)
}

fn read_acpi_table(signature: &str) -> PlatformResult<Vec<u8>> {
    let b = signature.as_bytes();
    let table_id = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);

    // SAFETY: `None` buffer queries the required byte size for the ACPI table.
    let size = unsafe { GetSystemFirmwareTable(ACPI, table_id, None) };
    if size == 0 {
        // SAFETY: Reads the calling thread's last Win32 error set by `GetSystemFirmwareTable`.
        let err = unsafe { GetLastError() };
        return Err(PlatformError::other(format!(
            "Can't read the ACPI {signature} table (error {}).",
            err.0
        )));
    }

    let mut table = vec![0u8; size as usize];
    // SAFETY: `table` has `size` writable bytes for `GetSystemFirmwareTable`.
    let written = unsafe { GetSystemFirmwareTable(ACPI, table_id, Some(&mut table)) };
    if written == 0 || written > size {
        // SAFETY: Reads the calling thread's last Win32 error set by `GetSystemFirmwareTable`.
        let err = unsafe { GetLastError() };
        return Err(PlatformError::other(format!(
            "Can't read the ACPI {signature} table (error {}).",
            err.0
        )));
    }
    table.truncate(written as usize);
    Ok(table)
}

fn read_tpm_version() -> PlatformResult<Option<i32>> {
    let mut info = TPM_DEVICE_INFO {
        structVersion: 1,
        ..Default::default()
    };
    // SAFETY: `info` is a valid `TPM_DEVICE_INFO` struct and `size_of::<TPM_DEVICE_INFO>()` matches its size.
    let result = unsafe {
        Tbsi_GetDeviceInfo(
            size_of::<TPM_DEVICE_INFO>() as u32,
            (&mut info as *mut TPM_DEVICE_INFO).cast::<c_void>(),
        )
    };
    if result == TBS_E_TPM_NOT_FOUND {
        return Ok(None);
    }
    if result != TBS_SUCCESS {
        return Err(PlatformError::other(format!(
            "Windows' TPM service couldn't describe the TPM (TBS error 0x{result:08X})."
        )));
    }
    Ok(match info.tpmVersion {
        TPM_VERSION_20 => Some(2),
        TPM_VERSION_12 => Some(1),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Memory & Processor
// ---------------------------------------------------------------------------

fn read_memory() -> PlatformResult<Vec<MemoryModule>> {
    let rows = wmi::query(
        CIMV2,
        "SELECT Capacity FROM Win32_PhysicalMemory",
        &["Capacity"],
    )?;
    Ok(rows
        .into_iter()
        .map(|row| MemoryModule {
            bytes: row.get_u64("Capacity").unwrap_or(0),
        })
        .collect())
}

fn read_processor() -> PlatformResult<ProcessorInfo> {
    let socket_rows = wmi::query(
        CIMV2,
        "SELECT Name, NumberOfCores, NumberOfLogicalProcessors, VirtualizationFirmwareEnabled, VMMonitorModeExtensions FROM Win32_Processor",
        &[
            "Name",
            "NumberOfCores",
            "NumberOfLogicalProcessors",
            "VirtualizationFirmwareEnabled",
            "VMMonitorModeExtensions",
        ],
    )?;
    let system_rows = wmi::query(
        CIMV2,
        "SELECT HypervisorPresent, Manufacturer, Model FROM Win32_ComputerSystem",
        &["HypervisorPresent", "Manufacturer", "Model"],
    )?;

    let name = socket_rows
        .iter()
        .find_map(|r| r.get_trimmed("Name"))
        .unwrap_or("")
        .to_owned();
    let cores: i32 = socket_rows
        .iter()
        .map(|r| r.get_u32("NumberOfCores").unwrap_or(0) as i32)
        .sum();
    let logical_processors: i32 = socket_rows
        .iter()
        .map(|r| r.get_u32("NumberOfLogicalProcessors").unwrap_or(0) as i32)
        .sum();

    let virt_values: Vec<Option<bool>> = socket_rows
        .iter()
        .map(|r| r.get_bool("VirtualizationFirmwareEnabled"))
        .collect();
    let virtualization_enabled = if virt_values.contains(&Some(false)) {
        Some(false)
    } else if !virt_values.is_empty() && virt_values.iter().all(|v| *v == Some(true)) {
        Some(true)
    } else {
        None
    };

    let ext_values: Vec<Option<bool>> = socket_rows
        .iter()
        .map(|r| r.get_bool("VMMonitorModeExtensions"))
        .collect();
    let virtualization_supported =
        if !ext_values.is_empty() && ext_values.iter().all(|v| *v == Some(true)) {
            Some(true)
        } else if ext_values.contains(&Some(false)) {
            Some(false)
        } else {
            None
        };

    let system = system_rows.first();
    let hypervisor_present = system
        .and_then(|r| r.get_bool("HypervisorPresent"))
        .unwrap_or(false);
    let maker = system.and_then(|r| r.get_trimmed("Manufacturer"));
    let model = system.and_then(|r| r.get_trimmed("Model"));

    Ok(ProcessorInfo {
        name,
        cores,
        logical_processors,
        virtualization_enabled,
        hypervisor_present,
        virtual_machine: is_virtual_machine(maker, model),
        virtualization_supported,
    })
}

/// Whether `Win32_ComputerSystem`'s manufacturer and model match a known hypervisor VM.
pub fn is_virtual_machine(maker: Option<&str>, model: Option<&str>) -> bool {
    let has =
        |text: Option<&str>, part: &str| text.is_some_and(|t| contains_ignore_ascii_case(t, part));
    (has(maker, "Microsoft") && has(model, "Virtual Machine"))
        || has(maker, "VMware")
        || has(model, "VMware")
        || has(maker, "innotek")
        || has(model, "VirtualBox")
        || has(maker, "QEMU")
        || has(model, "QEMU")
        || model.is_some_and(|m| starts_with_ignore_ascii_case(m, "KVM"))
        || maker.is_some_and(|m| m.eq_ignore_ascii_case("Xen"))
        || has(model, "HVM domU")
        || has(maker, "Parallels")
        || has(model, "Parallels")
}

// ---------------------------------------------------------------------------
// DXGI Graphics Adapters
// ---------------------------------------------------------------------------

fn read_graphics_adapters() -> PlatformResult<Vec<GpuMemory>> {
    // SAFETY: `CreateDXGIFactory1` creates a read-only DXGI 1.1 factory; no device is created.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
        .map_err(|e| PlatformError::other(format!("Can't create DXGI factory: {e}")))?;

    let mut adapters = Vec::new();
    for index in 0u32.. {
        // SAFETY: `factory` is a valid `IDXGIFactory1` interface.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                return Err(PlatformError::other(format!(
                    "Can't enumerate graphics adapters: {e}"
                )));
            }
        };
        // SAFETY: `adapter` is a valid `IDXGIAdapter1` interface.
        let desc = unsafe { adapter.GetDesc1() }
            .map_err(|e| PlatformError::other(format!("Can't read graphics adapter info: {e}")))?;
        if let Some(gpu) = hardware_adapter(&desc) {
            adapters.push(gpu);
        }
    }
    Ok(adapters)
}

fn hardware_adapter(desc: &DXGI_ADAPTER_DESC1) -> Option<GpuMemory> {
    if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
        return None;
    }
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..end])
        .trim()
        .to_owned();
    Some(GpuMemory {
        name,
        dedicated_bytes: desc.DedicatedVideoMemory as u64,
    })
}

// ---------------------------------------------------------------------------
// Installed Programs (Uninstall registry keys)
// ---------------------------------------------------------------------------

fn read_programs() -> PlatformResult<Vec<InstalledProgram>> {
    let mut programs = Vec::new();
    let roots = [
        open_uninstall_or_none(RegHive::Hklm, false)?,
        open_uninstall_or_none(RegHive::Hklm, true)?,
        open_uninstall_or_none(RegHive::Hkcu, false)?,
    ];
    for uninstall in roots.into_iter().flatten() {
        let names = match uninstall.subkey_names() {
            Ok(n) => n,
            Err(PlatformError::PermissionDenied(_)) => continue,
            Err(e) => return Err(e),
        };
        for name in names {
            let subkey = match uninstall.open_subkey(&name) {
                Ok(Some(k)) => k,
                Ok(None) | Err(PlatformError::PermissionDenied(_)) => continue,
                Err(e) => return Err(e),
            };
            let display_name = subkey
                .get_string("DisplayName")
                .ok()
                .flatten()
                .and_then(trim_non_empty);
            let display_version = subkey
                .get_string("DisplayVersion")
                .ok()
                .flatten()
                .and_then(trim_non_empty);
            programs.push(InstalledProgram {
                key: name,
                name: display_name,
                version: display_version,
            });
        }
    }
    Ok(programs)
}

fn open_uninstall_or_none(hive: RegHive, view32: bool) -> PlatformResult<Option<RegKey>> {
    let result = if view32 {
        registry::open_key_32(hive, UNINSTALL_KEY)
    } else {
        registry::open_key_64(hive, UNINSTALL_KEY)
    };
    match result {
        Ok(opt) => Ok(opt),
        Err(PlatformError::PermissionDenied(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Routing & Network Link
// ---------------------------------------------------------------------------

/// Interface index of Windows' best route to a public address (IPv4 first, then IPv6 fallback).
/// Looks up the routing table only; sends no packets. Returns `None` when nothing routes out.
pub fn internet_interface() -> Option<u32> {
    best_interface_ipv4(PUBLIC_IPV4).or_else(|| best_interface_ipv6(PUBLIC_IPV6))
}

fn best_interface_ipv4(octets: [u8; 4]) -> Option<u32> {
    let addr = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: 0,
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(octets),
            },
        },
        sin_zero: [0; 8],
    };
    let mut index = 0u32;
    // SAFETY: `SOCKADDR_IN` starts with `sin_family: ADDRESS_FAMILY`, layout-compatible with
    // `SOCKADDR` as required by `GetBestInterfaceEx`; `&mut index` is a valid out-pointer.
    let err =
        unsafe { GetBestInterfaceEx((&addr as *const SOCKADDR_IN).cast::<SOCKADDR>(), &mut index) };
    (err == ERROR_SUCCESS.0).then_some(index)
}

fn best_interface_ipv6(octets: [u8; 16]) -> Option<u32> {
    let addr = SOCKADDR_IN6 {
        sin6_family: AF_INET6,
        sin6_port: 0,
        sin6_flowinfo: 0,
        sin6_addr: IN6_ADDR {
            u: IN6_ADDR_0 { Byte: octets },
        },
        ..Default::default()
    };
    let mut index = 0u32;
    // SAFETY: `SOCKADDR_IN6` starts with `sin6_family: ADDRESS_FAMILY`, layout-compatible with
    // `SOCKADDR` as required by `GetBestInterfaceEx`; `&mut index` is a valid out-pointer.
    let err = unsafe {
        GetBestInterfaceEx(
            (&addr as *const SOCKADDR_IN6).cast::<SOCKADDR>(),
            &mut index,
        )
    };
    (err == ERROR_SUCCESS.0).then_some(index)
}

fn read_default_route() -> PlatformResult<Option<NetworkLink>> {
    let Some(index) = internet_interface() else {
        return Ok(None);
    };

    let iface_rows = wmi::query(
        STANDARD_CIMV2,
        &format!("SELECT InterfaceAlias FROM MSFT_NetIPInterface WHERE InterfaceIndex = {index}"),
        &["InterfaceAlias"],
    )?;
    let alias = iface_rows
        .iter()
        .find_map(|r| r.get_trimmed("InterfaceAlias"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Interface {index}"));

    let adapter_rows = wmi::query(
        STANDARD_CIMV2,
        &format!(
            "SELECT Name, InterfaceDescription, InstanceID, NdisPhysicalMedium, HardwareInterface, Virtual, MediaConnectState, ReceiveLinkSpeed, TransmitLinkSpeed, MediaDuplexState \
             FROM MSFT_NetAdapter WHERE InterfaceIndex = {index}"
        ),
        &[
            "Name",
            "InterfaceDescription",
            "InstanceID",
            "NdisPhysicalMedium",
            "HardwareInterface",
            "Virtual",
            "MediaConnectState",
            "ReceiveLinkSpeed",
            "TransmitLinkSpeed",
            "MediaDuplexState",
        ],
    )?;

    let Some(adapter) = adapter_rows.first() else {
        // Route through an interface MSFT_NetAdapter does not list (e.g. some VPN tunnels).
        return Ok(Some(NetworkLink {
            name: alias,
            description: String::new(),
            medium: 0,
            hardware: false,
            connected: true,
            receive_bits_per_second: 0,
            transmit_bits_per_second: 0,
            duplex: LinkDuplex::Unknown,
            counters: None,
        }));
    };

    let name = adapter
        .get_trimmed("Name")
        .map(str::to_owned)
        .unwrap_or(alias);
    let description = adapter
        .get_trimmed("InterfaceDescription")
        .unwrap_or("")
        .to_owned();
    let medium = adapter.get_u32("NdisPhysicalMedium").unwrap_or(0);
    let hardware = adapter.get_bool("HardwareInterface") == Some(true)
        && adapter.get_bool("Virtual") != Some(true);
    let connected = adapter.get_u32("MediaConnectState") == Some(1);
    let receive_bits_per_second = adapter.get_u64("ReceiveLinkSpeed").unwrap_or(0);
    let transmit_bits_per_second = adapter.get_u64("TransmitLinkSpeed").unwrap_or(0);
    let duplex = match adapter.get_u32("MediaDuplexState").unwrap_or(0) {
        1 => LinkDuplex::Half,
        2 => LinkDuplex::Full,
        _ => LinkDuplex::Unknown,
    };
    let counters = adapter
        .get_trimmed("InstanceID")
        .and_then(read_link_counters);

    Ok(Some(NetworkLink {
        name,
        description,
        medium,
        hardware,
        connected,
        receive_bits_per_second,
        transmit_bits_per_second,
        duplex,
        counters,
    }))
}

fn read_link_counters(adapter_instance: &str) -> Option<LinkCounters> {
    let wql = format!(
        "SELECT SupportedStatistics, ReceivedPacketErrors, OutboundPacketErrors, \
         ReceivedUnicastPackets, ReceivedMulticastPackets, ReceivedBroadcastPackets, \
         SentUnicastPackets, SentMulticastPackets, SentBroadcastPackets \
         FROM MSFT_NetAdapterStatisticsSettingData WHERE InstanceID = '{}'",
        wmi::escape(adapter_instance)
    );
    let rows = wmi::query(
        STANDARD_CIMV2,
        &wql,
        &[
            "SupportedStatistics",
            "ReceivedPacketErrors",
            "OutboundPacketErrors",
            "ReceivedUnicastPackets",
            "ReceivedMulticastPackets",
            "ReceivedBroadcastPackets",
            "SentUnicastPackets",
            "SentMulticastPackets",
            "SentBroadcastPackets",
        ],
    )
    .ok()?;
    let stats = rows.first()?;
    const REQUIRED: u32 =
        RECEIVE_FRAMES_COUNTED | SEND_FRAMES_COUNTED | RECEIVE_ERRORS_COUNTED | SEND_ERRORS_COUNTED;
    if (stats.get_u32("SupportedStatistics").unwrap_or(0) & REQUIRED) != REQUIRED {
        return None;
    }
    let receive_errors = stats.get_u64("ReceivedPacketErrors")?;
    let send_errors = stats.get_u64("OutboundPacketErrors")?;
    let received_unicast = stats.get_u64("ReceivedUnicastPackets")?;
    let received_multicast = stats.get_u64("ReceivedMulticastPackets")?;
    let received_broadcast = stats.get_u64("ReceivedBroadcastPackets")?;
    let sent_unicast = stats.get_u64("SentUnicastPackets")?;
    let sent_multicast = stats.get_u64("SentMulticastPackets")?;
    let sent_broadcast = stats.get_u64("SentBroadcastPackets")?;

    Some(LinkCounters {
        receive_errors,
        send_errors,
        received: u128::from(received_unicast)
            + u128::from(received_multicast)
            + u128::from(received_broadcast),
        sent: u128::from(sent_unicast) + u128::from(sent_multicast) + u128::from(sent_broadcast),
    })
}

fn read_speed_duplex(adapter: &str) -> Option<NetAdapterProperty> {
    let wql = format!(
        "SELECT RegistryValue, ValidRegistryValues, DefaultRegistryValue \
         FROM MSFT_NetAdapterAdvancedPropertySettingData \
         WHERE Name = '{}' AND RegistryKeyword = '*SpeedDuplex'",
        wmi::escape(adapter)
    );
    let rows = wmi::query_with_context(
        STANDARD_CIMV2,
        &wql,
        &[
            "RegistryValue",
            "ValidRegistryValues",
            "DefaultRegistryValue",
        ],
        &[("AllProperties", WmiValue::Bool(true))],
    )
    .ok()?;
    let row = rows.first()?;
    let value = row.get("RegistryValue").and_then(join_wmi_registry_value);
    let valid_values = row
        .get_strings("ValidRegistryValues")
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let default = row
        .get("DefaultRegistryValue")
        .and_then(join_wmi_registry_value);
    Some(NetAdapterProperty {
        adapter: adapter.to_owned(),
        keyword: "*SpeedDuplex".to_owned(),
        value,
        valid_values,
        default,
        driver_key: None,
    })
}

fn join_wmi_registry_value(value: &WmiValue) -> Option<String> {
    match value {
        WmiValue::Strings(items) if !items.is_empty() => {
            let joined = items.join(",");
            (!joined.is_empty()).then_some(joined)
        }
        WmiValue::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Windows Event Log (wevtapi.dll)
// ---------------------------------------------------------------------------

struct EvtHandleGuard(EVT_HANDLE);

impl Drop for EvtHandleGuard {
    fn drop(&mut self) {
        if self.0.0 != 0 {
            // SAFETY: `self.0` is a valid non-null `EVT_HANDLE` owned exclusively by this guard.
            unsafe {
                let _ = EvtClose(self.0);
            }
            self.0 = EVT_HANDLE(0);
        }
    }
}

fn read_processor_power() -> PlatformResult<Vec<CpuPowerInfo>> {
    // SAFETY: `GetTickCount64` returns uptime including sleep/hibernation in milliseconds.
    let uptime_ms = unsafe { GetTickCount64() };
    let boot = UtcTime::now()
        .checked_sub(Duration::from_millis(uptime_ms))
        .and_then(|t| t.checked_sub(Duration::from_secs(60)))
        .unwrap_or(UtcTime::UNIX_EPOCH);

    let filter = system_log_filter(PROCESSOR_POWER_PROVIDER, &[PROCESSOR_POWER_EVENT], boot)?;
    let query = open_system_log_query(&filter)?;

    let wide_paths: Vec<Vec<u16>> = POWER_FIELDS.iter().map(|p| to_wide_z(p)).collect();
    let pcwstrs: Vec<PCWSTR> = wide_paths.iter().map(|w| PCWSTR(w.as_ptr())).collect();
    // SAFETY: `pcwstrs` points into `wide_paths`, which stay alive for the duration of this call.
    let ctx_handle = unsafe { EvtCreateRenderContext(Some(&pcwstrs), EvtRenderContextValues.0) }
        .map_err(|e| PlatformError::other(format!("Can't create Event Log render context: {e}")))?;
    let ctx = EvtHandleGuard(ctx_handle);

    let mut newest: BTreeMap<(i32, i32), (i32, bool)> = BTreeMap::new();
    let mut render_buf: Vec<u64> = Vec::new();

    for_each_event(query.0, |event_handle| {
        let count = render_event_values(ctx.0, event_handle, &mut render_buf)?;
        if count < POWER_FIELDS.len() {
            return Ok(());
        }
        let variants = as_evt_variants(&render_buf, count);
        let (Some(group), Some(number), Some(idle_states), Some(perf_impl)) = (
            evt_variant_as_i32(&variants[0]),
            evt_variant_as_i32(&variants[1]),
            evt_variant_as_i32(&variants[2]),
            evt_variant_as_i32(&variants[3]),
        ) else {
            return Ok(());
        };
        // Query runs newest first, so keep the first event seen for each (group, number).
        newest
            .entry((group, number))
            .or_insert((idle_states, perf_impl == 3));
        Ok(())
    })?;

    // Windows numbers logical CPUs across processor groups: group 1 starts after all of group 0.
    let mut group_starts: HashMap<i32, i32> = HashMap::new();
    for &(group, _) in newest.keys() {
        group_starts.entry(group).or_insert_with(|| {
            let mut sum = 0i32;
            for g in 0..group {
                if let Ok(group_u16) = u16::try_from(g) {
                    // SAFETY: `GetActiveProcessorCount` is a read-only kernel32 query.
                    sum += unsafe { GetActiveProcessorCount(group_u16) } as i32;
                }
            }
            sum
        });
    }

    Ok(newest
        .into_iter()
        .map(|((group, number), (idle_states, cppc))| CpuPowerInfo {
            cpu: group_starts.get(&group).copied().unwrap_or(0) + number,
            idle_states,
            cppc,
        })
        .collect())
}

fn read_system_log_events(
    provider: &str,
    ids: &[i32],
    since_utc: UtcTime,
) -> PlatformResult<Vec<LoggedEvent>> {
    let filter = system_log_filter(provider, ids, since_utc)?;
    let query = open_system_log_query(&filter)?;

    // SAFETY: `EvtRenderContextSystem` requests the standard `EVT_SYSTEM_PROPERTY_ID` array.
    let ctx_handle =
        unsafe { EvtCreateRenderContext(None, EvtRenderContextSystem.0) }.map_err(|e| {
            PlatformError::other(format!("Can't create System Event Log render context: {e}"))
        })?;
    let ctx = EvtHandleGuard(ctx_handle);

    let mut events = Vec::new();
    let mut render_buf: Vec<u64> = Vec::new();

    for_each_event(query.0, |event_handle| {
        let count = render_event_values(ctx.0, event_handle, &mut render_buf)?;
        let variants = as_evt_variants(&render_buf, count);
        let time = variants
            .get(EvtSystemTimeCreated.0 as usize)
            .and_then(evt_variant_as_filetime);
        let Some(time) = time else {
            return Ok(());
        };
        let ev_provider = variants
            .get(EvtSystemProviderName.0 as usize)
            .and_then(evt_variant_as_string)
            .unwrap_or_else(|| provider.to_owned());
        let id = variants
            .get(EvtSystemEventID.0 as usize)
            .and_then(evt_variant_as_i32)
            .unwrap_or(0);
        events.push(LoggedEvent {
            provider: ev_provider,
            id,
            time,
        });
        Ok(())
    })?;

    Ok(events)
}

fn open_system_log_query(filter: &str) -> PlatformResult<EvtHandleGuard> {
    let channel = to_wide_z("System");
    let query_wide = to_wide_z(filter);
    let flags = EvtQueryChannelPath.0 | EvtQueryReverseDirection.0;
    // SAFETY: `channel` and `query_wide` are valid NUL-terminated UTF-16 strings; `session` is
    // `None` for the local machine.
    let handle = unsafe {
        EvtQuery(
            None,
            PCWSTR(channel.as_ptr()),
            PCWSTR(query_wide.as_ptr()),
            flags,
        )
    }
    .map_err(|e| {
        if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            PlatformError::permission_denied(format!("Can't read the System event log: {e}"))
        } else {
            PlatformError::other(format!("Can't query the System event log: {e}"))
        }
    })?;
    Ok(EvtHandleGuard(handle))
}

fn for_each_event<F>(query: EVT_HANDLE, mut on_event: F) -> PlatformResult<()>
where
    F: FnMut(EVT_HANDLE) -> PlatformResult<()>,
{
    const BATCH_SIZE: usize = 32;
    let mut raw_handles = [0isize; BATCH_SIZE];

    loop {
        let mut returned = 0u32;
        // SAFETY: `query` is an open event log result set handle; `raw_handles` receives up to
        // `BATCH_SIZE` `EVT_HANDLE` values that are immediately wrapped in `EvtHandleGuard`.
        let res = unsafe { EvtNext(query, &mut raw_handles, u32::MAX, 0, &mut returned) };
        let count = (returned as usize).min(BATCH_SIZE);

        // Always wrap every returned handle before checking errors so nothing leaks.
        let guards: Vec<EvtHandleGuard> = raw_handles[..count]
            .iter()
            .map(|&h| EvtHandleGuard(EVT_HANDLE(h)))
            .collect();

        for guard in &guards {
            on_event(guard.0)?;
        }

        match res {
            Ok(()) => {
                if count == 0 {
                    break;
                }
            }
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(e) => {
                return Err(PlatformError::other(format!(
                    "Can't read events from the System event log: {e}"
                )));
            }
        }
    }
    Ok(())
}

fn render_event_values(
    ctx: EVT_HANDLE,
    event: EVT_HANDLE,
    aligned_buf: &mut Vec<u64>,
) -> PlatformResult<usize> {
    let mut buffer_used = 0u32;
    let mut prop_count = 0u32;

    if aligned_buf.is_empty() {
        aligned_buf.resize(64, 0);
    }

    loop {
        let cap_bytes = aligned_buf
            .len()
            .checked_mul(size_of::<u64>())
            .and_then(|b| u32::try_from(b).ok())
            .ok_or_else(|| {
                PlatformError::other("System event log render buffer exceeded 4 GiB.")
            })?;
        // SAFETY: `ctx` and `event` are valid `EVT_HANDLE`s and `aligned_buf` is 8-byte aligned
        // with `cap_bytes` writable bytes.
        let res = unsafe {
            EvtRender(
                Some(ctx),
                event,
                EvtRenderEventValues.0,
                cap_bytes,
                Some(aligned_buf.as_mut_ptr().cast::<c_void>()),
                &mut buffer_used,
                &mut prop_count,
            )
        };
        match res {
            Ok(()) => return Ok(prop_count as usize),
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => {
                let needed_words = (buffer_used as usize).div_ceil(size_of::<u64>()).max(1);
                if needed_words <= aligned_buf.len() {
                    return Err(PlatformError::other(
                        "Windows Event Log reported insufficient buffer without requesting more space.",
                    ));
                }
                aligned_buf.resize(needed_words, 0);
            }
            Err(e) => {
                return Err(PlatformError::other(format!(
                    "Can't render a System event log record: {e}"
                )));
            }
        }
    }
}

fn as_evt_variants(aligned_buf: &[u64], count: usize) -> &[EVT_VARIANT] {
    let max_count = std::mem::size_of_val(aligned_buf) / size_of::<EVT_VARIANT>();
    let n = count.min(max_count);
    // SAFETY: `EvtRender(EvtRenderEventValues)` wrote `n` initialized `EVT_VARIANT` structs at
    // the start of the 8-byte aligned buffer (`align_of::<EVT_VARIANT>() <= 8`).
    unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<EVT_VARIANT>(), n) }
}

fn evt_variant_as_string(v: &EVT_VARIANT) -> Option<String> {
    if (v.Type & EVT_VARIANT_TYPE_ARRAY) != 0 {
        return None;
    }
    let ty = EVT_VARIANT_TYPE((v.Type & EVT_VARIANT_TYPE_MASK) as i32);
    if ty != EvtVarTypeString {
        return None;
    }
    // SAFETY: `ty == EvtVarTypeString` guarantees `Anonymous.StringVal` is the active union field.
    let ptr = unsafe { v.Anonymous.StringVal };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `EvtRender` populates `StringVal` with a valid NUL-terminated UTF-16 string inside
    // the caller's render buffer.
    Some(String::from_utf16_lossy(unsafe { ptr.as_wide() }))
}

fn evt_variant_as_filetime(v: &EVT_VARIANT) -> Option<UtcTime> {
    if (v.Type & EVT_VARIANT_TYPE_ARRAY) != 0 {
        return None;
    }
    let ty = EVT_VARIANT_TYPE((v.Type & EVT_VARIANT_TYPE_MASK) as i32);
    if ty != EvtVarTypeFileTime {
        return None;
    }
    // SAFETY: `ty == EvtVarTypeFileTime` guarantees `Anonymous.FileTimeVal` is active.
    let ft = unsafe { v.Anonymous.FileTimeVal };
    Some(UtcTime::from_filetime(ft))
}

fn evt_variant_as_i32(v: &EVT_VARIANT) -> Option<i32> {
    if (v.Type & EVT_VARIANT_TYPE_ARRAY) != 0 {
        return None;
    }
    let ty = EVT_VARIANT_TYPE((v.Type & EVT_VARIANT_TYPE_MASK) as i32);
    // SAFETY: Each match arm reads only the union field matching `ty`.
    #[allow(non_upper_case_globals)]
    unsafe {
        match ty {
            EvtVarTypeNull => None,
            EvtVarTypeSByte => Some(i32::from(v.Anonymous.SByteVal)),
            EvtVarTypeByte => Some(i32::from(v.Anonymous.ByteVal)),
            EvtVarTypeInt16 => Some(i32::from(v.Anonymous.Int16Val)),
            EvtVarTypeUInt16 => Some(i32::from(v.Anonymous.UInt16Val)),
            EvtVarTypeInt32 => Some(v.Anonymous.Int32Val),
            EvtVarTypeUInt32 | EvtVarTypeHexInt32 => i32::try_from(v.Anonymous.UInt32Val).ok(),
            EvtVarTypeInt64 => i32::try_from(v.Anonymous.Int64Val).ok(),
            EvtVarTypeUInt64 | EvtVarTypeHexInt64 => i32::try_from(v.Anonymous.UInt64Val).ok(),
            EvtVarTypeString => evt_variant_as_string(v)?.trim().parse::<i32>().ok(),
            _ => None,
        }
    }
}

/// Builds the Windows Event Log XPath filter for one provider's events (any of `ids`, or all when
/// empty) since `since_utc`.
pub fn system_log_filter(
    provider: &str,
    ids: &[i32],
    since_utc: UtcTime,
) -> PlatformResult<String> {
    // An XPath 1.0 single-quoted string literal cannot hold an apostrophe.
    if provider.is_empty() || provider.contains('\'') {
        return Err(PlatformError::invalid_data(format!(
            "Not an event provider name: {provider}"
        )));
    }
    if ids.iter().any(|&id| id < 0 || id > u16::MAX as i32) {
        return Err(PlatformError::invalid_data(
            "Event IDs run from 0 to 65535.",
        ));
    }

    let mut conditions = Vec::with_capacity(3);
    conditions.push(format!("Provider[@Name='{provider}']"));
    if !ids.is_empty() {
        let joined = ids
            .iter()
            .map(|id| format!("EventID={id}"))
            .collect::<Vec<_>>()
            .join(" or ");
        conditions.push(format!("({joined})"));
    }
    let (y, mo, d, h, mi, s, nanos) = since_utc.to_ymdhms_nanos();
    let ms = nanos / 1_000_000;
    conditions.push(format!(
        "TimeCreated[@SystemTime>='{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z']"
    ));
    Ok(format!("*[System[{}]]", conditions.join(" and ")))
}

/// Ensures events are ordered newest-first (a clock correction can put record timestamps out of
/// order).
pub fn order_by_event_time(events: &mut [LoggedEvent]) {
    for i in 1..events.len() {
        if events[i - 1].time < events[i].time {
            events.sort_by_key(|a| std::cmp::Reverse(a.time));
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// String helpers
// ---------------------------------------------------------------------------

fn smbios(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty()
        || SMBIOS_PLACEHOLDERS
            .iter()
            .any(|p| p.eq_ignore_ascii_case(text))
    {
        None
    } else {
        Some(text.to_owned())
    }
}

fn trim_non_empty(s: String) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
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

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_log_filter_formats_and_validates() {
        let since = UtcTime::from_ymdhms_nanos(2026, 3, 15, 12, 34, 56, 789_000_000).unwrap();
        assert_eq!(
            system_log_filter("Tcpip", &[4227, 4231, 4266], since).unwrap(),
            "*[System[Provider[@Name='Tcpip'] and (EventID=4227 or EventID=4231 or EventID=4266) and TimeCreated[@SystemTime>='2026-03-15T12:34:56.789Z']]]"
        );
        assert_eq!(
            system_log_filter("Tcpip", &[], since).unwrap(),
            "*[System[Provider[@Name='Tcpip'] and TimeCreated[@SystemTime>='2026-03-15T12:34:56.789Z']]]"
        );
        assert!(system_log_filter("", &[1], since).is_err());
        assert!(system_log_filter("Bad'Provider", &[1], since).is_err());
        assert!(system_log_filter("Tcpip", &[-1], since).is_err());
        assert!(system_log_filter("Tcpip", &[65536], since).is_err());
    }

    #[test]
    fn order_by_event_time_sorts_only_when_out_of_order() {
        let t1 = UtcTime::from_unix_secs(100);
        let t2 = UtcTime::from_unix_secs(200);
        let t3 = UtcTime::from_unix_secs(300);
        let mut events = vec![
            LoggedEvent {
                provider: "Tcpip".into(),
                id: 4227,
                time: t2,
            },
            LoggedEvent {
                provider: "Tcpip".into(),
                id: 4231,
                time: t3,
            },
            LoggedEvent {
                provider: "Tcpip".into(),
                id: 4266,
                time: t1,
            },
        ];
        order_by_event_time(&mut events);
        assert_eq!(events[0].time, t3);
        assert_eq!(events[1].time, t2);
        assert_eq!(events[2].time, t1);
    }

    #[test]
    fn is_virtual_machine_detects_known_hypervisors() {
        assert!(is_virtual_machine(
            Some("Microsoft Corporation"),
            Some("Virtual Machine")
        ));
        assert!(!is_virtual_machine(
            Some("Microsoft Corporation"),
            Some("Surface Pro")
        ));
        assert!(is_virtual_machine(Some("VMware, Inc."), Some("VMware20,1")));
        assert!(is_virtual_machine(Some("innotek GmbH"), Some("VirtualBox")));
        assert!(is_virtual_machine(Some("QEMU"), Some("Standard PC")));
        assert!(is_virtual_machine(Some("Red Hat"), Some("KVM Guest")));
        assert!(is_virtual_machine(Some("Xen"), Some("HVM domU")));
        assert!(is_virtual_machine(Some("Parallels"), Some("Parallels")));
        assert!(!is_virtual_machine(Some("ASUS"), Some("ROG STRIX")));
    }

    #[test]
    fn smbios_filters_placeholders_and_blanks() {
        assert_eq!(smbios(None), None);
        assert_eq!(smbios(Some("   ")), None);
        assert_eq!(smbios(Some("Default string")), None);
        assert_eq!(smbios(Some("TO BE FILLED BY O.E.M.")), None);
        assert_eq!(smbios(Some("  F22d  ")), Some("F22d".to_string()));
    }

    #[test]
    fn acpi_table_rejects_invalid_signatures() {
        let sources = WindowsChecklistSources::new();
        assert!(sources.acpi_table("FAC").is_err());
        assert!(sources.acpi_table("FACP1").is_err());
        assert!(sources.acpi_table("FÄCP").is_err());
    }

    #[test]
    fn read_only_live_checklist_queries_succeed() {
        let sources = WindowsChecklistSources::new();
        let _ = sources.firmware().unwrap();
        let _ = sources.boot_firmware().unwrap();
        let tables = sources.acpi_tables().unwrap();
        assert!(!tables.is_empty());
        let proc = sources.processor().unwrap();
        assert!(proc.logical_processors > 0);
        let _ = sources.memory().unwrap();
        let _ = sources.graphics_adapters().unwrap();
        let _ = sources.programs().unwrap();
        let _ = sources.default_route().unwrap();
    }
}
