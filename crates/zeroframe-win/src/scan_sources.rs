//! Read-only system scanner sources (mitigations, TCP auto-tuning, BCD elements, TPM, kernel
//! drivers, Win32 services, Authenticode OS-binary verification, input/network filters, displays,
//! HVCI state, last boot time, and registry key write timestamps).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsScanSources.cs`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;

use serde::Deserialize;
use windows::Win32::Storage::FileSystem::{
    FILE_VER_GET_LOCALISED, FILE_VER_GET_NEUTRAL, GetFileVersionInfoExW, GetFileVersionInfoSizeExW,
    GetFullPathNameW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_core::PCWSTR;
use zeroframe_core::model::{RegHive, RegNative, ServiceStart, UtcTime};
use zeroframe_core::platform::{
    AdapterBindings, BootElement, DeviceFilter, DisplayInfo, DriverInfo, DriverOwner,
    NetworkBinding, NetworkComponent, PlatformError, PlatformResult, Registry, ScanSources,
    ServiceInfo, TpmInfo, expand_env_vars,
};

use crate::checklist_sources;
use crate::displays;
use crate::powershell;
use crate::registry::{self, WindowsRegistry};
use crate::services;
use crate::wmi::{self, WindowsSystemInfo, WmiValue};

// `{current}`: the well-known alias for the running OS's boot entry.
const CURRENT_BOOT_ENTRY: &str = "{fa926493-6f1c-4193-a414-58f0b2456d1e}";

const CIMV2: &str = r"root\cimv2";
const STANDARD_CIMV2: &str = r"root\StandardCimv2";
const TPM_NS: &str = r"root\cimv2\security\microsofttpm";

const SERVICES_KEY: &str = r"SYSTEM\CurrentControlSet\Services";
const CLASS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Class";
const ENUM_KEY: &str = r"SYSTEM\CurrentControlSet\Enum";
const NETWORK_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Network";

// Device setup classes from devguid.h.
const INPUT_CLASSES: [(&str, &str); 4] = [
    ("mouse", "{4d36e96f-e325-11ce-bfc1-08002be10318}"),
    ("keyboard", "{4d36e96b-e325-11ce-bfc1-08002be10318}"),
    ("HID device", "{745a17a0-74d3-11d0-b6fe-00a0c90f57da}"),
    (
        "USB controller and hub",
        "{36fc9e60-c465-11cf-8056-444553540000}",
    ),
];

// Network services (filters), transports (protocols), and clients.
const NETWORK_CLASSES: [&str; 3] = [
    "{4d36e974-e325-11ce-bfc1-08002be10318}",
    "{4d36e975-e325-11ce-bfc1-08002be10318}",
    "{4d36e973-e325-11ce-bfc1-08002be10318}",
];

#[derive(Deserialize)]
struct BootRow {
    #[serde(rename = "type")]
    element_type: u32,
    boolean: Option<bool>,
    integer: Option<String>,
}

/// Live Windows implementation of [`ScanSources`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsScanSources;

impl WindowsScanSources {
    pub const fn new() -> Self {
        Self
    }
}

impl ScanSources for WindowsScanSources {
    fn system_mitigations(&self) -> PlatformResult<BTreeMap<String, String>> {
        let script = r#"
$m = Get-ProcessMitigation -System
ConvertTo-Json -Compress -InputObject @{
  'Cfg.Enable' = "$($m.Cfg.Enable)"; 'Dep.Enable' = "$($m.Dep.Enable)";
  'Aslr.BottomUp' = "$($m.Aslr.BottomUp)"; 'Aslr.HighEntropy' = "$($m.Aslr.HighEntropy)";
  'Sehop.Enable' = "$($m.Sehop.Enable)"; 'Heap.TerminateOnError' = "$($m.Heap.TerminateOnError)" }
"#;
        powershell::run_json::<BTreeMap<String, String>>(script, None)
    }

    fn tcp_auto_tuning(&self) -> PlatformResult<BTreeMap<String, String>> {
        let mut map = BTreeMap::new();
        let rows = wmi::query(
            STANDARD_CIMV2,
            "SELECT SettingName, AutoTuningLevelLocal FROM MSFT_NetTCPSetting",
            &["SettingName", "AutoTuningLevelLocal"],
        )?;
        for row in rows {
            // Disabled is enum value 0, so test presence rather than non-zero.
            if let (Some(name), Some(level)) = (
                row.get_str("SettingName"),
                row.get_u32("AutoTuningLevelLocal"),
            ) && let Ok(byte) = u8::try_from(level)
            {
                map.insert(name.to_owned(), format_auto_tuning_level(byte));
            }
        }
        Ok(map)
    }

    fn boot_elements(&self, types: &[u32]) -> PlatformResult<Vec<BootElement>> {
        if types.is_empty() {
            return Ok(Vec::new());
        }
        // WMI BCD provider (root\WMI BcdStore), so nothing depends on bcdedit's localized output.
        // GetElement fails or returns false for an element that isn't set; both mean "not set".
        let list = types
            .iter()
            .map(|t| format!("0x{t:08X}"))
            .collect::<Vec<_>>()
            .join(", ");
        let script = format!(
            "$open = Invoke-CimMethod -Namespace root\\WMI -ClassName BcdStore -MethodName OpenStore -Arguments @{{ File = '' }}\n\
             if (-not $open.ReturnValue) {{ throw 'Could not open the boot configuration.' }}\n\
             $entry = Invoke-CimMethod -InputObject $open.Store -MethodName OpenObject -Arguments @{{ Id = '{CURRENT_BOOT_ENTRY}' }}\n\
             if (-not $entry.ReturnValue) {{ throw 'Could not open the current boot entry.' }}\n\
             $rows = @(foreach ($type in @({list})) {{\n\
               try {{ $result = Invoke-CimMethod -InputObject $entry.Object -MethodName GetElement -Arguments @{{ Type = [uint32]$type }} }} catch {{ continue }}\n\
               if ($result.ReturnValue -and $result.Element) {{\n\
                 $integer = $result.Element.Integer\n\
                 @{{ type = [uint32]$type; boolean = $result.Element.Boolean; integer = $(if ($null -ne $integer) {{ \"$integer\" }} else {{ $null }}) }}\n\
               }}\n\
             }})\n\
             ConvertTo-Json -Compress -InputObject $rows"
        );
        let value = powershell::run_json::<serde_json::Value>(&script, None)?;
        let rows: Vec<BootRow> = match value {
            serde_json::Value::Null => Vec::new(),
            serde_json::Value::Array(_) => serde_json::from_value(value).map_err(|e| {
                PlatformError::invalid_data(format!("Invalid BCD element JSON array: {e}"))
            })?,
            serde_json::Value::Object(_) => {
                let single: BootRow = serde_json::from_value(value).map_err(|e| {
                    PlatformError::invalid_data(format!("Invalid BCD element JSON object: {e}"))
                })?;
                vec![single]
            }
            _ => {
                return Err(PlatformError::invalid_data(
                    "Unexpected JSON shape returned for BCD boot elements.",
                ));
            }
        };
        Ok(rows
            .into_iter()
            .map(|r| BootElement {
                element_type: r.element_type,
                boolean: r.boolean,
                integer: r.integer.as_deref().and_then(|s| s.parse::<u64>().ok()),
            })
            .collect())
    }

    fn tpm(&self) -> PlatformResult<Option<TpmInfo>> {
        let rows = wmi::query(
            TPM_NS,
            "SELECT SpecVersion, IsEnabled_InitialValue, IsActivated_InitialValue FROM Win32_Tpm",
            &[
                "SpecVersion",
                "IsEnabled_InitialValue",
                "IsActivated_InitialValue",
            ],
        )?;
        Ok(rows.first().map(|o| TpmInfo {
            spec_version: o.get_str("SpecVersion").unwrap_or("").to_owned(),
            enabled: o.get_bool("IsEnabled_InitialValue") == Some(true),
            activated: o.get_bool("IsActivated_InitialValue") == Some(true),
        }))
    }

    fn drivers(&self) -> PlatformResult<Vec<DriverInfo>> {
        let windows = windows_directory();
        let services_key = registry::open_key_64(RegHive::Hklm, SERVICES_KEY)?
            .ok_or_else(|| PlatformError::other("Can't read the service list."))?;

        let enumerated = services::list_drivers()?;
        let mut drivers = Vec::with_capacity(enumerated.len());
        for device in enumerated {
            // A key Windows locks down (or one removed since the listing) is left out rather than failing the rest.
            let key = match services_key.open_subkey(&device.name) {
                Ok(Some(k)) => k,
                Ok(None) | Err(PlatformError::PermissionDenied(_)) => continue,
                Err(e) => return Err(e),
            };
            let image_path = key.get_string("ImagePath").ok().flatten();
            let file = driver_path(image_path.as_deref(), &device.name, &windows);
            let file_exists = !file.contains('\0') && Path::new(&file).is_file();
            let meta = if file_exists {
                read_file_version_meta(&file)
            } else {
                None
            };

            // "*" (seen next to NVIDIA's oem INF) names no package. Removed VirtualBox drivers
            // kept their driver store folder names with a leading "!", so drop it and check the folder.
            let owners = key
                .get_multi_string("Owners")
                .ok()
                .flatten()
                .unwrap_or_default()
                .into_iter()
                .map(|o| o.trim().trim_start_matches('!').to_owned())
                .filter(|o| !o.is_empty() && o != "*")
                .map(|o| {
                    let installed = package_exists(&o, &windows);
                    DriverOwner { inf: o, installed }
                })
                .collect();

            let (company, version) = match meta {
                Some(m) => (m.company, m.version),
                None => (None, None),
            };

            drivers.push(DriverInfo {
                name: device.name,
                display_name: device.display_name,
                file,
                file_exists,
                company,
                version,
                running: device.running,
                start: device.start_type,
                owners,
            });
        }
        Ok(drivers)
    }

    fn services(&self) -> PlatformResult<Vec<ServiceInfo>> {
        let installed = services::list_services()?;
        let reg = WindowsRegistry::new();
        Ok(services_with_registry(
            installed.into_iter().map(|s| (s.name, s.display_name)),
            &reg,
        ))
    }

    fn windows_signed(&self, files: &[String]) -> PlatformResult<BTreeSet<String>> {
        if files.is_empty() {
            return Ok(BTreeSet::new());
        }
        // Inbox drivers are signed through Windows' catalogs, which WinVerifyTrust's catalog
        // lookup (via Get-AuthenticodeSignature) validates.
        let list = files
            .iter()
            .map(|f| powershell::quote(f))
            .collect::<Vec<_>>()
            .join(", ");
        let script = format!(
            "# A file that can't be read (gone since it was listed) just counts as not signed by Windows.\n\
             $paths = @(Get-AuthenticodeSignature -LiteralPath @({list}) -ErrorAction SilentlyContinue | Where-Object {{ $_.Status -eq 'Valid' -and $_.IsOSBinary }} | ForEach-Object {{ $_.Path }})\n\
             ConvertTo-Json -Compress -InputObject $paths"
        );
        let value = powershell::run_json::<serde_json::Value>(&script, None)?;
        let mut signed = BTreeSet::new();
        match value {
            serde_json::Value::Null => {}
            serde_json::Value::String(s) => {
                signed.insert(s);
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    if let Some(s) = item.as_str() {
                        signed.insert(s.to_owned());
                    }
                }
            }
            _ => {
                return Err(PlatformError::invalid_data(
                    "Unexpected JSON shape returned for Authenticode signatures.",
                ));
            }
        }
        Ok(signed)
    }

    fn input_filters(&self) -> PlatformResult<Vec<DeviceFilter>> {
        let reg = WindowsRegistry::new();
        Ok(input_filters_from_registry(&reg))
    }

    fn network_components(&self) -> PlatformResult<Vec<NetworkComponent>> {
        let mut components = Vec::new();
        for guid in NETWORK_CLASSES {
            let class_path = format!(r"{NETWORK_KEY}\{guid}");
            let class_key = match registry::open_key_64(RegHive::Hklm, &class_path) {
                Ok(Some(k)) => k,
                Ok(None) | Err(PlatformError::PermissionDenied(_)) => continue,
                Err(e) => return Err(e),
            };
            let ids = match class_key.subkey_names() {
                Ok(n) => n,
                Err(PlatformError::PermissionDenied(_)) => continue,
                Err(e) => return Err(e),
            };
            for id in ids {
                let key = match class_key.open_subkey(&id) {
                    Ok(Some(k)) => k,
                    Ok(None) | Err(PlatformError::PermissionDenied(_)) => continue,
                    Err(e) => return Err(e),
                };
                let Some(component_id) = key.get_string("ComponentId").ok().flatten() else {
                    continue;
                };
                let inf = key.get_string("InfPath").ok().flatten();
                let service = match key.open_subkey("Ndi") {
                    Ok(Some(ndi)) => ndi.get_string("Service").ok().flatten(),
                    _ => None,
                };
                components.push(NetworkComponent {
                    id: component_id,
                    inf,
                    service,
                });
            }
        }
        Ok(components)
    }

    fn internet_adapter_bindings(&self) -> PlatformResult<Option<AdapterBindings>> {
        let Some(index) = checklist_sources::internet_interface() else {
            return Ok(None);
        };
        let adapters = wmi::query_with_context(
            STANDARD_CIMV2,
            &format!(
                "SELECT Name, InterfaceDescription FROM MSFT_NetAdapter WHERE InterfaceIndex = {index}"
            ),
            &["Name", "InterfaceDescription"],
            &[("IncludeHidden", WmiValue::Bool(true))],
        )?;
        let Some(adapter) = adapters.first() else {
            return Ok(None);
        };
        let name = adapter.get_str("Name").unwrap_or("").to_owned();
        let description = adapter
            .get_str("InterfaceDescription")
            .unwrap_or("")
            .to_owned();

        // IncludeHidden + AllBindings match Get-NetAdapterBinding -AllBindings -IncludeHidden,
        // including hidden bindings (WFP and NDIS capture filters) that the adapter's UI hides.
        let binding_rows = wmi::query_with_context(
            STANDARD_CIMV2,
            &format!(
                "SELECT ComponentID, DisplayName, ComponentClassName, Enabled \
                 FROM MSFT_NetAdapterBindingSettingData WHERE InterfaceDescription = '{}'",
                wmi::escape(&description)
            ),
            &[
                "ComponentID",
                "DisplayName",
                "ComponentClassName",
                "Enabled",
            ],
            &[
                ("IncludeHidden", WmiValue::Bool(true)),
                ("AllBindings", WmiValue::Bool(true)),
            ],
        )?;
        let bindings = binding_rows
            .into_iter()
            .map(|o| NetworkBinding {
                component_id: o.get_str("ComponentID").unwrap_or("").to_owned(),
                display_name: o.get_str("DisplayName").unwrap_or("").to_owned(),
                kind: o.get_str("ComponentClassName").unwrap_or("").to_owned(),
                enabled: o.get_bool("Enabled") == Some(true),
            })
            .collect();

        Ok(Some(AdapterBindings {
            name,
            description,
            bindings,
        }))
    }

    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>> {
        displays::read_scan_displays()
    }

    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>> {
        WindowsSystemInfo::read_memory_integrity_running()
    }

    fn last_boot(&self) -> PlatformResult<UtcTime> {
        let rows = wmi::query(
            CIMV2,
            "SELECT LastBootUpTime FROM Win32_OperatingSystem",
            &["LastBootUpTime"],
        )?;
        let text = rows
            .iter()
            .find_map(|r| r.get_trimmed("LastBootUpTime"))
            .ok_or_else(|| PlatformError::other("Windows didn't say when it last started."))?;
        wmi::parse_dmtf_datetime(text)
    }

    fn key_written(&self, path: &str) -> PlatformResult<Option<UtcTime>> {
        registry::key_last_write_utc(RegHive::Hklm, path)
    }
}

// ---------------------------------------------------------------------------
// Pure / testable helpers
// ---------------------------------------------------------------------------

/// Maps `MSFT_NetTCPSetting.AutoTuningLevelLocal` enum values to their canonical string names.
pub fn format_auto_tuning_level(value: u8) -> String {
    match value {
        0 => "Disabled".to_owned(),
        1 => "HighlyRestricted".to_owned(),
        2 => "Restricted".to_owned(),
        3 => "Normal".to_owned(),
        4 => "Experimental".to_owned(),
        other => other.to_string(),
    }
}

/// Maps installed Win32 services against their registry start types, swallowing locked/missing keys.
pub fn services_with_registry<I>(installed: I, registry: &dyn Registry) -> Vec<ServiceInfo>
where
    I: IntoIterator<Item = (String, String)>,
{
    installed
        .into_iter()
        .map(|(name, display_name)| {
            let start = start_or_none(registry, &name);
            ServiceInfo {
                name,
                display_name,
                start,
            }
        })
        .collect()
}

fn start_or_none(registry: &dyn Registry, name: &str) -> Option<ServiceStart> {
    match services::try_read_start(registry, name) {
        Ok(Some(start)) => start,
        Ok(None)
        | Err(
            PlatformError::PermissionDenied(_) | PlatformError::Io(_) | PlatformError::NotFound(_),
        ) => None,
        Err(_) => None,
    }
}

/// Reads class-level and device-level UpperFilters/LowerFilters for mouse, keyboard, HID, and USB
/// devices from `registry`.
pub fn input_filters_from_registry(registry: &dyn Registry) -> Vec<DeviceFilter> {
    let mut filters = Vec::new();
    for (name, guid) in INPUT_CLASSES {
        add_filters(
            &mut filters,
            registry,
            &format!(r"{CLASS_KEY}\{guid}"),
            &format!("every {name}"),
        );
    }
    for enumerator in sub_keys_or_none(registry, ENUM_KEY) {
        let every_device =
            enumerator.eq_ignore_ascii_case("USB") || enumerator.eq_ignore_ascii_case("HID");
        for device_id in sub_keys_or_none(registry, &format!(r"{ENUM_KEY}\{enumerator}")) {
            for instance_id in
                sub_keys_or_none(registry, &format!(r"{ENUM_KEY}\{enumerator}\{device_id}"))
            {
                let instance = format!(r"{ENUM_KEY}\{enumerator}\{device_id}\{instance_id}");
                let setup_class = match reg_text_checked(registry, &instance, "ClassGUID") {
                    Ok(v) => v,
                    Err(PlatformError::PermissionDenied(_)) => continue,
                    Err(_) => None,
                };
                let is_input_class = setup_class.as_deref().is_some_and(|guid| {
                    INPUT_CLASSES
                        .iter()
                        .any(|(_, c)| c.eq_ignore_ascii_case(guid))
                });
                if !every_device && !is_input_class {
                    continue;
                }
                let friendly = match reg_text_checked(registry, &instance, "FriendlyName") {
                    Ok(v) => v,
                    Err(PlatformError::PermissionDenied(_)) => continue,
                    Err(_) => None,
                };
                let label = match friendly {
                    Some(f) => Some(f),
                    None => match reg_text_checked(registry, &instance, "DeviceDesc") {
                        Ok(Some(desc)) => desc.rsplit(';').next().map(str::to_owned),
                        Ok(None) => None,
                        Err(PlatformError::PermissionDenied(_)) => continue,
                        Err(_) => None,
                    },
                };
                let device_label = format!(
                    "{} ({enumerator}\\{device_id})",
                    label.as_deref().unwrap_or(&device_id)
                );
                add_filters(&mut filters, registry, &instance, &device_label);
            }
        }
    }
    filters
}

fn sub_keys_or_none(registry: &dyn Registry, path: &str) -> Vec<String> {
    match registry.sub_key_names(RegHive::Hklm, path) {
        Ok(names) => names,
        Err(PlatformError::PermissionDenied(_)) => Vec::new(),
        Err(_) => Vec::new(),
    }
}

fn reg_text_checked(
    registry: &dyn Registry,
    path: &str,
    name: &str,
) -> PlatformResult<Option<String>> {
    let Some(val) = registry.get(RegHive::Hklm, path, name)? else {
        return Ok(None);
    };
    Ok(match val.to_native() {
        Ok(RegNative::String(s) | RegNative::ExpandString(s)) => Some(s),
        _ => None,
    })
}

fn add_filters(filters: &mut Vec<DeviceFilter>, registry: &dyn Registry, key: &str, device: &str) {
    for (value_name, upper) in [("UpperFilters", true), ("LowerFilters", false)] {
        let Ok(Some(val)) = registry.get(RegHive::Hklm, key, value_name) else {
            continue;
        };
        if let Ok(RegNative::MultiString(services)) = val.to_native() {
            for service in services {
                let trimmed = service.trim();
                if !trimmed.is_empty() {
                    filters.push(DeviceFilter {
                        device: device.to_owned(),
                        service: trimmed.to_owned(),
                        upper,
                    });
                }
            }
        }
    }
}

/// Resolves a driver's full file path from its `ImagePath` registry value in any form Windows accepts.
pub fn driver_path(image_path: Option<&str>, service: &str, windows: &str) -> String {
    let raw = match image_path {
        Some(s) if !s.trim().is_empty() => s.trim().trim_matches('"').to_owned(),
        _ => format!(r"System32\drivers\{service}.sys"),
    };
    let stripped = raw.strip_prefix(r"\??\").unwrap_or(&raw);
    let stripped = if stripped.len() >= r"\SystemRoot\".len()
        && stripped[..r"\SystemRoot\".len()].eq_ignore_ascii_case(r"\SystemRoot\")
    {
        &stripped[r"\SystemRoot\".len()..]
    } else {
        stripped
    };
    let expanded = expand_env_vars(stripped);
    if !is_path_rooted(&expanded) {
        return format!(
            "{}\\{}",
            windows.trim_end_matches(['\\', '/']),
            expanded.trim_start_matches(['\\', '/'])
        );
    }
    if expanded.contains('\0') {
        return expanded;
    }
    full_path_name(&expanded).unwrap_or(expanded)
}

fn is_path_rooted(path: &str) -> bool {
    let b = path.as_bytes();
    if b.is_empty() {
        return false;
    }
    if matches!(b[0], b'\\' | b'/') {
        return true;
    }
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn full_path_name(path: &str) -> Option<String> {
    let wide = to_wide_z(path);
    let mut buf = vec![0u16; 260];
    // SAFETY: `wide` is NUL-terminated UTF-16 and `buf` has writable space for `GetFullPathNameW`.
    let len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
    if len == 0 {
        return None;
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` was resized to hold the required length plus NUL terminator.
        let len2 =
            unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
        if len2 == 0 || len2 >= buf.len() {
            return None;
        }
        return Some(String::from_utf16_lossy(&buf[..len2]));
    }
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn package_exists(owner: &str, windows: &str) -> bool {
    let win = Path::new(windows);
    if owner.len() >= 4 && owner[owner.len() - 4..].eq_ignore_ascii_case(".inf") {
        win.join("INF").join(owner).is_file()
    } else {
        win.join(r"System32\DriverStore\FileRepository")
            .join(owner)
            .is_dir()
    }
}

fn windows_directory() -> String {
    let mut buf = vec![0u16; 260];
    // SAFETY: `GetWindowsDirectoryW` writes at most `buf.len()` UTF-16 code units.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return String::from_utf16_lossy(&buf[..len]);
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` is resized to the required capacity reported by Windows (plus NUL).
        let len2 = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
        if len2 > 0 && len2 < buf.len() {
            return String::from_utf16_lossy(&buf[..len2]);
        }
    }
    std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned())
}

// ---------------------------------------------------------------------------
// File version info (`version.dll`)
// ---------------------------------------------------------------------------

struct FileVersionMeta {
    company: Option<String>,
    version: Option<String>,
}

fn read_file_version_meta(file: &str) -> Option<FileVersionMeta> {
    let wide = to_wide_z(file);
    let flags = FILE_VER_GET_LOCALISED | FILE_VER_GET_NEUTRAL;
    let mut handle = 0u32;

    // SAFETY: `wide` is NUL-terminated UTF-16 and `&mut handle` is a valid out-pointer.
    let size = unsafe { GetFileVersionInfoSizeExW(flags, PCWSTR(wide.as_ptr()), &mut handle) };
    if size == 0 {
        return None;
    }

    // 4-byte aligned buffer for VS_FIXEDFILEINFO and UTF-16 strings inside the version resource.
    let mut aligned = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
    let buf_bytes = (aligned.len() * size_of::<u32>()) as u32;
    // SAFETY: `aligned` has `buf_bytes >= size` writable bytes for `GetFileVersionInfoExW`.
    unsafe {
        GetFileVersionInfoExW(
            flags,
            PCWSTR(wide.as_ptr()),
            Some(0),
            buf_bytes,
            aligned.as_mut_ptr().cast::<c_void>(),
        )
    }
    .ok()?;

    let data_ptr = aligned.as_ptr().cast::<c_void>();
    let buf_start = aligned.as_ptr() as usize;
    let buf_end = buf_start.checked_add(aligned.len() * size_of::<u32>())?;
    let version = read_fixed_version(data_ptr, buf_start, buf_end);
    let company = read_company_name(data_ptr, buf_start, buf_end);
    Some(FileVersionMeta { company, version })
}

fn ptr_range_within_bounds(
    ptr: *const c_void,
    byte_len: usize,
    buf_start: usize,
    buf_end: usize,
) -> bool {
    if ptr.is_null() {
        return false;
    }
    let addr = ptr as usize;
    let Some(end) = addr.checked_add(byte_len) else {
        return false;
    };
    addr >= buf_start && end <= buf_end
}

fn read_fixed_version(data: *const c_void, buf_start: usize, buf_end: usize) -> Option<String> {
    let root = to_wide_z(r"\");
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` points to an intact version info block loaded by `GetFileVersionInfoExW`.
    let ok = unsafe { VerQueryValueW(data, PCWSTR(root.as_ptr()), &mut ptr, &mut len) };
    let byte_len = len as usize;
    if !ok.as_bool()
        || byte_len < size_of::<VS_FIXEDFILEINFO>()
        || !ptr_range_within_bounds(ptr, byte_len, buf_start, buf_end)
    {
        return None;
    }
    // SAFETY: `ptr_range_within_bounds` verified `[ptr, ptr + byte_len]` stays within `[buf_start, buf_end]`
    // and `byte_len >= size_of::<VS_FIXEDFILEINFO>()`; `read_unaligned` avoids stricter alignment assumptions.
    let fixed = unsafe { ptr.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    let major = (fixed.dwFileVersionMS >> 16) & 0xFFFF;
    let minor = fixed.dwFileVersionMS & 0xFFFF;
    let build = (fixed.dwFileVersionLS >> 16) & 0xFFFF;
    let private = fixed.dwFileVersionLS & 0xFFFF;
    if major > 0 || minor > 0 {
        Some(format!("{major}.{minor}.{build}.{private}"))
    } else {
        None
    }
}

fn read_company_name(data: *const c_void, buf_start: usize, buf_end: usize) -> Option<String> {
    let trans_path = to_wide_z(r"\VarFileInfo\Translation");
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` is a valid version info block; queries the (lang, codepage) translation table.
    let ok = unsafe { VerQueryValueW(data, PCWSTR(trans_path.as_ptr()), &mut ptr, &mut len) };
    let byte_len = len as usize;
    if ok.as_bool() && byte_len >= 4 && ptr_range_within_bounds(ptr, byte_len, buf_start, buf_end) {
        let pair_count = byte_len / 4;
        for i in 0..pair_count {
            // SAFETY: `ptr_range_within_bounds` verified `[ptr, ptr + byte_len]` lies within
            // `[buf_start, buf_end]`; each translation entry is two `u16` values (lang, codepage).
            let (lang, codepage) = unsafe {
                let p = ptr.cast::<u16>().add(i * 2);
                (p.read_unaligned(), p.add(1).read_unaligned())
            };
            if let Some(company) = query_company_for_block(data, buf_start, buf_end, lang, codepage)
            {
                return Some(company);
            }
        }
    }

    // Standard fallback blocks matching .NET FileVersionInfo when Translation is absent.
    for (lang, cp) in [(0x0409u16, 0x04B0u16), (0x0409, 0x04E4), (0x0409, 0x0000)] {
        if let Some(company) = query_company_for_block(data, buf_start, buf_end, lang, cp) {
            return Some(company);
        }
    }
    None
}

fn query_company_for_block(
    data: *const c_void,
    buf_start: usize,
    buf_end: usize,
    lang: u16,
    codepage: u16,
) -> Option<String> {
    let subblock = to_wide_z(&format!(
        r"\StringFileInfo\{lang:04X}{codepage:04X}\CompanyName"
    ));
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` is a valid version info block; `VerQueryValueW` returns a pointer and character
    // length (including NUL) for string values.
    let ok = unsafe { VerQueryValueW(data, PCWSTR(subblock.as_ptr()), &mut ptr, &mut len) };
    let char_len = len as usize;
    let byte_len = char_len.checked_mul(size_of::<u16>())?;
    if !ok.as_bool() || char_len == 0 || !ptr_range_within_bounds(ptr, byte_len, buf_start, buf_end)
    {
        return None;
    }
    let mut units = Vec::with_capacity(char_len);
    let base = ptr.cast::<u16>();
    for i in 0..char_len {
        // SAFETY: `ptr_range_within_bounds` verified `[ptr, ptr + char_len * 2]` stays inside
        // `[buf_start, buf_end]`; `read_unaligned` avoids alignment assumptions on version strings.
        let ch = unsafe { base.add(i).read_unaligned() };
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    let text = String::from_utf16_lossy(&units);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroframe_core::model::RegValue;
    use zeroframe_core::platform::fake::FakeRegistry;

    #[test]
    fn format_auto_tuning_level_matches_cdxml_enum() {
        assert_eq!(format_auto_tuning_level(0), "Disabled");
        assert_eq!(format_auto_tuning_level(1), "HighlyRestricted");
        assert_eq!(format_auto_tuning_level(2), "Restricted");
        assert_eq!(format_auto_tuning_level(3), "Normal");
        assert_eq!(format_auto_tuning_level(4), "Experimental");
        assert_eq!(format_auto_tuning_level(9), "9");
    }

    #[test]
    fn driver_path_handles_windows_image_path_forms() {
        let win = r"C:\Windows";
        assert_eq!(
            driver_path(None, "foo", win),
            r"C:\Windows\System32\drivers\foo.sys"
        );
        assert_eq!(
            driver_path(Some(r"\SystemRoot\System32\drivers\bar.sys"), "bar", win),
            r"C:\Windows\System32\drivers\bar.sys"
        );
        assert_eq!(
            driver_path(Some(r"\??\C:\Drivers\baz.sys"), "baz", win),
            r"C:\Drivers\baz.sys"
        );
        assert_eq!(
            driver_path(Some(r#""System32\drivers\qux.sys""#), "qux", win),
            r"C:\Windows\System32\drivers\qux.sys"
        );
    }

    #[test]
    fn input_filters_from_registry_reads_class_and_device_filters() {
        let reg = FakeRegistry::new();
        reg.set(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Control\Class\{4d36e96f-e325-11ce-bfc1-08002be10318}",
            "UpperFilters",
            &RegValue::multi_string(["mouclass", "custom_mouse"]),
        )
        .unwrap();
        reg.set(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Enum\HID\VID_1234\INST0",
            "DeviceDesc",
            &RegValue::string("@input.inf,%hid_device%;Gaming Mouse"),
        )
        .unwrap();
        reg.set(
            RegHive::Hklm,
            r"SYSTEM\CurrentControlSet\Enum\HID\VID_1234\INST0",
            "LowerFilters",
            &RegValue::multi_string(["hid_lower"]),
        )
        .unwrap();

        let filters = input_filters_from_registry(&reg);
        assert!(
            filters
                .iter()
                .any(|f| f.device == "every mouse" && f.service == "custom_mouse" && f.upper)
        );
        assert!(
            filters
                .iter()
                .any(|f| f.device == r"Gaming Mouse (HID\VID_1234)"
                    && f.service == "hid_lower"
                    && !f.upper)
        );
    }

    #[test]
    fn ptr_range_within_bounds_rejects_null_oob_and_overflow() {
        let buf = [0u32; 8];
        let start = buf.as_ptr() as usize;
        let end = start + std::mem::size_of_val(&buf);
        let base = buf.as_ptr().cast::<c_void>();

        assert!(!ptr_range_within_bounds(std::ptr::null(), 4, start, end));
        assert!(ptr_range_within_bounds(base, 0, start, end));
        assert!(ptr_range_within_bounds(base, 32, start, end));
        assert!(!ptr_range_within_bounds(base, 33, start, end));
        assert!(!ptr_range_within_bounds(base, usize::MAX, start, end));
        let before = std::ptr::without_provenance::<c_void>(start.saturating_sub(4));
        assert!(!ptr_range_within_bounds(before, 4, start, end));
    }

    #[test]
    fn read_file_version_meta_reads_inbox_kernel32() {
        let win = windows_directory();
        let path = format!(r"{win}\System32\kernel32.dll");
        let meta = read_file_version_meta(&path).unwrap();
        assert!(meta.version.is_some());
        assert!(
            meta.company
                .as_deref()
                .is_some_and(|c| c.contains("Microsoft"))
        );
    }

    #[test]
    fn read_only_scan_queries_succeed() {
        let sources = WindowsScanSources::new();
        let _ = sources.tcp_auto_tuning().unwrap();
        let _ = sources.last_boot().unwrap();
        let _ = sources.services().unwrap();
        let _ = sources.network_components().unwrap();
        let _ = sources.displays().unwrap();
    }
}
