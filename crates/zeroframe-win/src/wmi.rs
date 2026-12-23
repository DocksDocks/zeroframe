//! Native WMI COM client (`IWbemLocator` / `IWbemServices` / `IWbemContext`) with automatic MTA
//! apartment handling (transparently dispatching to a dedicated MTA worker thread when called from
//! an STA thread such as the Rune UI thread).
//!
//! Also implements:
//! - [`WindowsDevicePower`] (`root\wmi` `MSPower_DeviceEnable`)
//! - [`WindowsRestorePoints`] (`\\.\root\default` `SystemRestore::CreateRestorePoint`)
//! - [`read_optional_feature_state`] (`root\cimv2` `Win32_OptionalFeature.InstallState`)
//! - [`WindowsBootInfo`] (`Win32_OperatingSystem.LastBootUpTime`, `CurrentBuild`/`UBR`, `HiberbootEnabled`)
//! - [`WindowsSystemInfo`] (`Win32_OperatingSystem`, `Win32_VideoController`, `Win32_DeviceGuard`)

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, align_of, size_of};
use std::ops::Deref;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::thread;
use windows::Win32::Foundation::{
    E_ACCESSDENIED, RPC_E_CHANGED_MODE, RPC_E_TOO_LATE, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_BYREF, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8,
    VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_VARIANT, VT_VECTOR,
    VariantClear,
};
use windows::Win32::System::Wmi::{
    CIM_SINT64, CIM_UINT16, CIM_UINT32, CIM_UINT64, IEnumWbemClassObject, IWbemClassObject,
    IWbemContext, IWbemLocator, IWbemServices, WBEM_E_ACCESS_DENIED, WBEM_E_NOT_FOUND,
    WBEM_FLAG_CREATE_OR_UPDATE, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_NONSYSTEM_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE, WBEM_S_FALSE,
    WBEM_S_NO_ERROR, WbemContext, WbemLocator,
};
use windows_core::{BSTR, Error as WinError, PCWSTR, PWSTR};
use zeroframe_core::model::{FeatureState, RegHive, RegNative, RegValue, UtcTime};
use zeroframe_core::platform::{
    BootInfo, DevicePower, DevicePowerEntry, GpuInfo, OsBuild, OsInfo, PlatformError,
    PlatformResult, Registry, RestorePoints, SystemReader,
};

const CIMV2: &str = r"root\cimv2";
const ROOT_WMI: &str = r"root\wmi";
const ROOT_DEFAULT: &str = r"\\.\root\default";
const DEVICE_GUARD_NS: &str = r"root\Microsoft\Windows\DeviceGuard";
const CURRENT_VERSION_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const SYSTEM_RESTORE_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore";
const RESTORE_FREQUENCY_VALUE: &str = "SystemRestorePointCreationFrequency";

/// The registry key holding `HiberbootEnabled` (Control Panel's "Turn on fast startup").
pub const FAST_STARTUP_POWER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Power";

// ---------------------------------------------------------------------------
// MTA COM initialization & worker dispatch
// ---------------------------------------------------------------------------

static COM_SECURITY_INIT: Once = Once::new();

fn ensure_com_security() {
    COM_SECURITY_INIT.call_once(|| {
        // SAFETY: Process-wide COM security initialization for WMI; RPC_E_TOO_LATE is expected
        // when COM security was already configured earlier in the process lifetime.
        let result = unsafe {
            CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_DEFAULT,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            )
        };
        if let Err(err) = result
            && err.code() != RPC_E_TOO_LATE
        {
            // Continue anyway; individual proxies still receive CoSetProxyBlanket.
        }
    });
}

/// RAII guard for a thread-local `CoInitializeEx(COINIT_MULTITHREADED)` call.
struct MtaComGuard {
    should_uninit: bool,
}

impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches a preceding successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

type MtaJob = Box<dyn FnOnce() + Send + 'static>;

struct MtaWorker {
    tx: Mutex<Sender<MtaJob>>,
}

static MTA_WORKER: OnceLock<MtaWorker> = OnceLock::new();

fn mta_worker() -> &'static MtaWorker {
    MTA_WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<MtaJob>();
        thread::Builder::new()
            .name("zeroframe-wmi-mta".to_string())
            .spawn(move || {
                // SAFETY: Dedicated worker thread initializes COM in MTA mode once and holds it
                // for the lifetime of the thread.
                let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let _guard = MtaComGuard {
                    should_uninit: hr.is_ok(),
                };
                ensure_com_security();
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("spawn zeroframe-wmi-mta thread");
        MtaWorker { tx: Mutex::new(tx) }
    })
}

/// Executes `f` on a COM Multi-Threaded Apartment (MTA) thread.
///
/// If the calling thread is uninitialized or already MTA, `f` runs inline with an RAII COM guard.
/// If the calling thread is STA (`RPC_E_CHANGED_MODE`, e.g. a UI thread), `f` is synchronously
/// dispatched to a dedicated persistent MTA helper thread.
pub fn run_on_mta<T, F>(f: F) -> PlatformResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> PlatformResult<T> + Send + 'static,
{
    // SAFETY: Probes or enters MTA on the current thread; if already STA, returns RPC_E_CHANGED_MODE.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_ok() {
        let _guard = MtaComGuard {
            should_uninit: true,
        };
        ensure_com_security();
        return f();
    }
    if hr == RPC_E_CHANGED_MODE {
        let (reply_tx, reply_rx) = mpsc::sync_channel::<PlatformResult<T>>(1);
        let job: MtaJob = Box::new(move || {
            let result = f();
            let _ = reply_tx.send(result);
        });
        let worker = mta_worker();
        worker
            .tx
            .lock()
            .map_err(|_| PlatformError::other("WMI worker queue lock poisoned."))?
            .send(job)
            .map_err(|_| PlatformError::other("WMI worker thread stopped unexpectedly."))?;
        return reply_rx
            .recv()
            .map_err(|_| PlatformError::other("WMI worker thread dropped reply."))?;
    }
    Err(PlatformError::other(format!(
        "Couldn't initialize COM for WMI (0x{:08X}).",
        hr.0 as u32
    )))
}

// ---------------------------------------------------------------------------
// Typed WMI values and rows
// ---------------------------------------------------------------------------

/// Typed value decoded from a WMI `VARIANT` property.
#[derive(Debug, Clone, PartialEq)]
pub enum WmiValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(String),
    Strings(Vec<String>),
    U32s(Vec<u32>),
}

impl WmiValue {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::I64(v) => Some(*v),
            Self::U64(v) => i64::try_from(*v).ok(),
            Self::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::U64(v) => Some(*v),
            Self::I64(v) => u64::try_from(*v).ok(),
            Self::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Self::U64(v) => u32::try_from(*v).ok(),
            Self::I64(v) => u32::try_from(*v).ok(),
            Self::String(s) => s.trim().parse::<u32>().ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::F64(v) => Some(*v),
            Self::I64(v) => Some(*v as f64),
            Self::U64(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_trimmed_str(&self) -> Option<&str> {
        self.as_str().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn as_strings(&self) -> Option<&[String]> {
        match self {
            Self::Strings(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn as_u32s(&self) -> Option<&[u32]> {
        match self {
            Self::U32s(v) => Some(v.as_slice()),
            _ => None,
        }
    }
}

/// Property map returned for one WMI object row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WmiRow(pub BTreeMap<String, WmiValue>);

impl WmiRow {
    pub fn get(&self, name: &str) -> Option<&WmiValue> {
        if let Some(v) = self.0.get(name) {
            return Some(v);
        }
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.get(name).and_then(WmiValue::as_bool)
    }

    pub fn get_i64(&self, name: &str) -> Option<i64> {
        self.get(name).and_then(WmiValue::as_i64)
    }

    pub fn get_u64(&self, name: &str) -> Option<u64> {
        self.get(name).and_then(WmiValue::as_u64)
    }

    pub fn get_u32(&self, name: &str) -> Option<u32> {
        self.get(name).and_then(WmiValue::as_u32)
    }

    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(WmiValue::as_str)
    }

    pub fn get_trimmed(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(WmiValue::as_trimmed_str)
    }

    pub fn get_strings(&self, name: &str) -> Option<&[String]> {
        self.get(name).and_then(WmiValue::as_strings)
    }

    pub fn get_u32s(&self, name: &str) -> Option<&[u32]> {
        self.get(name).and_then(WmiValue::as_u32s)
    }

    pub fn into_map(self) -> BTreeMap<String, WmiValue> {
        self.0
    }
}

impl Deref for WmiRow {
    type Target = BTreeMap<String, WmiValue>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// ---------------------------------------------------------------------------
// Generic WMI query / put / exec helpers
// ---------------------------------------------------------------------------

/// Escapes backslashes and single quotes for WQL string literals.
pub fn escape(value: &str) -> String {
    value.replace('\\', r"\\").replace('\'', r"\'")
}

/// Runs a WQL query against `namespace` and reads the named properties from every returned row.
pub fn query(namespace: &str, wql: &str, props: &[&str]) -> PlatformResult<Vec<WmiRow>> {
    query_with_context(namespace, wql, props, &[])
}

/// Runs a WQL query with optional `IWbemContext` entries (e.g. `("IncludeHidden", WmiValue::Bool(true))`,
/// `("AllBindings", WmiValue::Bool(true))`, `("AllProperties", WmiValue::Bool(true))`).
pub fn query_with_context(
    namespace: &str,
    wql: &str,
    props: &[&str],
    context: &[(&str, WmiValue)],
) -> PlatformResult<Vec<WmiRow>> {
    let namespace = namespace.to_owned();
    let wql = wql.to_owned();
    let props: Vec<String> = props.iter().map(|s| (*s).to_owned()).collect();
    let context: Vec<(String, WmiValue)> = context
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();

    run_on_mta(move || {
        let services = connect_namespace(&namespace)?;
        let ctx = build_context(&context)?;
        let enumerator = exec_query(&services, &wql, ctx.as_ref())?;
        let mut rows = Vec::new();
        while let Some(obj) = next_object(&enumerator)? {
            let row = if props.is_empty() {
                read_all_properties(&obj)?
            } else {
                read_properties(&obj, &props)?
            };
            rows.push(row);
        }
        Ok(rows)
    })
}

/// Runs a WQL query and reads all non-system properties of every returned WMI object.
pub fn query_all(
    namespace: &str,
    wql: &str,
    context: &[(&str, WmiValue)],
) -> PlatformResult<Vec<WmiRow>> {
    query_with_context(namespace, wql, &[], context)
}

/// Queries `wql` in `namespace`, updates `property` on the first matching instance, and writes it
/// back with `IWbemServices::PutInstance`. Returns `Ok(true)` if an instance was updated or
/// `Ok(false)` if the query returned no instances.
pub fn put_property(
    namespace: &str,
    wql: &str,
    property: &str,
    value: WmiValue,
) -> PlatformResult<bool> {
    let namespace = namespace.to_owned();
    let wql = wql.to_owned();
    let property = property.to_owned();

    run_on_mta(move || {
        let services = connect_namespace(&namespace)?;
        let enumerator = exec_query(&services, &wql, None)?;
        let Some(obj) = next_object(&enumerator)? else {
            return Ok(false);
        };
        put_object_property(&obj, &property, &value)?;
        // SAFETY: `services` and `obj` are valid COM pointers on the current MTA thread;
        // `WBEM_FLAG_CREATE_OR_UPDATE` matches .NET `ManagementObject.Put()`.
        unsafe {
            services.PutInstance(
                &obj,
                WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_CREATE_OR_UPDATE.0),
                None,
                None,
            )
        }
        .map_err(|e| map_wmi_error(e, &format!("write WMI property {property}")))?;
        Ok(true)
    })
}

/// Invokes a WMI method on `object_path` (class or instance path) in `namespace` and returns the
/// requested output properties (or all non-system output properties when `out_props` is empty).
pub fn exec_method(
    namespace: &str,
    object_path: &str,
    method_name: &str,
    in_params: &[(&str, WmiValue)],
    out_props: &[&str],
) -> PlatformResult<WmiRow> {
    let namespace = namespace.to_owned();
    let object_path = object_path.to_owned();
    let method_name = method_name.to_owned();
    let in_params: Vec<(String, WmiValue)> = in_params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    let out_props: Vec<String> = out_props.iter().map(|s| (*s).to_owned()).collect();

    run_on_mta(move || {
        let services = connect_namespace(&namespace)?;
        let path_bstr = BSTR::from(object_path.as_str());
        let method_bstr = BSTR::from(method_name.as_str());

        let in_instance = if in_params.is_empty() {
            None
        } else {
            let mut class_obj: Option<IWbemClassObject> = None;
            // SAFETY: Fetches the class definition for `object_path` to spawn input parameters.
            unsafe {
                services.GetObject(
                    &path_bstr,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&raw mut class_obj),
                    None,
                )
            }
            .map_err(|e| map_wmi_error(e, &format!("load WMI class {object_path}")))?;
            let class_obj = class_obj.ok_or_else(|| {
                PlatformError::not_found(format!("WMI class {object_path} not found."))
            })?;

            let method_wide = to_wide_z(&method_name);
            let mut in_sig: Option<IWbemClassObject> = None;
            let mut out_sig: Option<IWbemClassObject> = None;
            // SAFETY: Retrieves the input signature object for `method_name`.
            unsafe {
                class_obj.GetMethod(PCWSTR(method_wide.as_ptr()), 0, &mut in_sig, &mut out_sig)
            }
            .map_err(|e| {
                map_wmi_error(e, &format!("load WMI method {object_path}.{method_name}"))
            })?;
            let in_sig = in_sig.ok_or_else(|| {
                PlatformError::other(format!(
                    "WMI method {object_path}.{method_name} has no input parameter schema."
                ))
            })?;

            // SAFETY: Spawns an empty input parameter instance from the method signature.
            let instance = unsafe { in_sig.SpawnInstance(0) }
                .map_err(|e| map_wmi_error(e, &format!("spawn WMI params for {method_name}")))?;
            for (name, val) in &in_params {
                put_object_property(&instance, name, val)?;
            }
            Some(instance)
        };

        let mut out_obj: Option<IWbemClassObject> = None;
        // SAFETY: Invokes `method_name` on `object_path` with prepared `in_instance`.
        unsafe {
            services.ExecMethod(
                &path_bstr,
                &method_bstr,
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                in_instance.as_ref(),
                Some(&raw mut out_obj),
                None,
            )
        }
        .map_err(|e| map_wmi_error(e, &format!("invoke WMI method {object_path}.{method_name}")))?;

        match out_obj {
            Some(obj) if out_props.is_empty() => read_all_properties(&obj),
            Some(obj) => read_properties(&obj, &out_props),
            None => Ok(WmiRow::default()),
        }
    })
}

// ---------------------------------------------------------------------------
// DMTF datetime parsing
// ---------------------------------------------------------------------------

/// Parses a WMI DMTF datetime (`yyyyMMddHHmmss.ffffff[+-]zzz`) into a [`UtcTime`].
///
/// The trailing `[+-]zzz` is a signed offset in minutes from UTC (e.g. `-300` for UTC-5).
pub fn parse_dmtf_datetime(dmtf: &str) -> PlatformResult<UtcTime> {
    let s = dmtf.trim();
    let b = s.as_bytes();
    if b.len() != 25 || b[14] != b'.' || !matches!(b[21], b'+' | b'-') {
        return Err(PlatformError::invalid_data(format!(
            "Invalid WMI DMTF datetime '{dmtf}'."
        )));
    }
    let year = parse_u32_digits(&s[0..4], dmtf)? as i32;
    let month = parse_u32_digits(&s[4..6], dmtf)? as u8;
    let day = parse_u32_digits(&s[6..8], dmtf)? as u8;
    let hour = parse_u32_digits(&s[8..10], dmtf)? as u8;
    let minute = parse_u32_digits(&s[10..12], dmtf)? as u8;
    let second = parse_u32_digits(&s[12..14], dmtf)? as u8;
    let micros = if &s[15..21] == "******" {
        0u32
    } else {
        parse_u32_digits(&s[15..21], dmtf)?
    };
    let sign: i128 = if b[21] == b'+' { 1 } else { -1 };
    let offset_minutes: i128 = if &s[22..25] == "***" {
        0
    } else {
        parse_u32_digits(&s[22..25], dmtf)? as i128
    };
    if offset_minutes > 1440 {
        return Err(PlatformError::invalid_data(format!(
            "Out-of-range UTC offset in WMI DMTF datetime '{dmtf}'."
        )));
    }

    let local = UtcTime::from_ymdhms_nanos(year, month, day, hour, minute, second, micros * 1_000)
        .ok_or_else(|| {
            PlatformError::invalid_data(format!("Out-of-range WMI DMTF datetime '{dmtf}'."))
        })?;
    // Local time = UTC + offset, so UTC = local - offset.
    let offset_nanos = sign * offset_minutes * 60 * 1_000_000_000;
    Ok(UtcTime::from_unix_nanos(local.unix_nanos() - offset_nanos))
}

fn parse_u32_digits(slice: &str, full: &str) -> PlatformResult<u32> {
    if !slice.bytes().all(|c| c.is_ascii_digit()) {
        return Err(PlatformError::invalid_data(format!(
            "Invalid WMI DMTF datetime '{full}'."
        )));
    }
    slice
        .parse::<u32>()
        .map_err(|_| PlatformError::invalid_data(format!("Invalid WMI DMTF datetime '{full}'.")))
}

// ---------------------------------------------------------------------------
// Optional Features WMI reader (used by optional_features.rs)
// ---------------------------------------------------------------------------

/// Reads a Windows optional feature's `InstallState` through `root\cimv2` `Win32_OptionalFeature`.
pub fn read_all_optional_feature_states()
-> PlatformResult<std::collections::HashMap<String, FeatureState>> {
    let rows = query(
        CIMV2,
        "SELECT Name, InstallState FROM Win32_OptionalFeature",
        &["Name", "InstallState"],
    )?;
    let mut map = std::collections::HashMap::with_capacity(rows.len());
    for row in rows {
        if let Some(name) = row.get_str("Name")
            && !name.is_empty()
        {
            map.insert(
                name.to_ascii_lowercase(),
                map_install_state(row.get_u32("InstallState")),
            );
        }
    }
    Ok(map)
}

pub fn read_optional_feature_state(name: &str) -> PlatformResult<FeatureState> {
    let wql = format!(
        "SELECT InstallState FROM Win32_OptionalFeature WHERE Name = '{}'",
        escape(name)
    );
    let rows = query(CIMV2, &wql, &["InstallState"])?;
    match rows.first() {
        None => Ok(FeatureState::Absent),
        Some(row) => Ok(map_install_state(row.get_u32("InstallState"))),
    }
}

/// Maps `Win32_OptionalFeature.InstallState` (`1` = Enabled, `2` = Disabled, `3` = Absent).
pub fn map_install_state(state: Option<u32>) -> FeatureState {
    match state {
        Some(1) => FeatureState::Enabled,
        Some(2) => FeatureState::Disabled,
        Some(3) => FeatureState::Absent,
        _ => FeatureState::Unknown,
    }
}

// ---------------------------------------------------------------------------
// WindowsDevicePower
// ---------------------------------------------------------------------------

/// "Allow the computer to turn off this device to save power", through `root\wmi`
/// `MSPower_DeviceEnable`. Caches the device list until `set` is called.
#[derive(Default)]
pub struct WindowsDevicePower {
    entries: Mutex<Option<Vec<DevicePowerEntry>>>,
}

impl WindowsDevicePower {
    pub fn new() -> Self {
        Self::default()
    }
}

impl DevicePower for WindowsDevicePower {
    fn list(&self) -> PlatformResult<Vec<DevicePowerEntry>> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| PlatformError::other("DevicePower cache lock poisoned."))?;
        if let Some(ref cached) = *guard {
            return Ok(cached.clone());
        }
        let rows = query(
            ROOT_WMI,
            "SELECT InstanceName, Enable FROM MSPower_DeviceEnable",
            &["InstanceName", "Enable"],
        )?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let instance_name = row.get_str("InstanceName").unwrap_or_default().to_owned();
            let enabled = row.get_bool("Enable").unwrap_or(false);
            entries.push(DevicePowerEntry {
                instance_name,
                enabled,
            });
        }
        *guard = Some(entries.clone());
        Ok(entries)
    }

    fn set(&self, instance_name: &str, enabled: bool) -> PlatformResult<()> {
        let wql = format!(
            "SELECT * FROM MSPower_DeviceEnable WHERE InstanceName = '{}'",
            escape(instance_name)
        );
        let result = put_property(ROOT_WMI, &wql, "Enable", WmiValue::Bool(enabled));
        if let Ok(mut guard) = self.entries.lock() {
            *guard = None;
        }
        match result? {
            true => Ok(()),
            false => Err(PlatformError::other(format!(
                "Device {instance_name} not found."
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// WindowsRestorePoints
// ---------------------------------------------------------------------------

/// Creates System Restore points via `\\.\root\default` `SystemRestore::CreateRestorePoint`,
/// temporarily setting `SystemRestorePointCreationFrequency = 0` with an RAII restore guard.
pub struct WindowsRestorePoints {
    registry: Arc<dyn Registry>,
}

impl WindowsRestorePoints {
    const MODIFY_SETTINGS: u64 = 12;
    const BEGIN_SYSTEM_CHANGE: u64 = 100;

    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }
}

struct RestoreFrequencyGuard<'a> {
    registry: &'a dyn Registry,
    previous: Option<RegValue>,
}

impl Drop for RestoreFrequencyGuard<'_> {
    fn drop(&mut self) {
        match &self.previous {
            None => {
                let _ = self.registry.delete(
                    RegHive::Hklm,
                    SYSTEM_RESTORE_KEY,
                    RESTORE_FREQUENCY_VALUE,
                );
            }
            Some(prev) => {
                let _ = self.registry.set(
                    RegHive::Hklm,
                    SYSTEM_RESTORE_KEY,
                    RESTORE_FREQUENCY_VALUE,
                    prev,
                );
            }
        }
    }
}

impl RestorePoints for WindowsRestorePoints {
    fn create(&self, description: &str) -> PlatformResult<()> {
        // Windows silently skips the point if one exists from the last 24 hours, unless frequency is 0.
        let previous =
            self.registry
                .get(RegHive::Hklm, SYSTEM_RESTORE_KEY, RESTORE_FREQUENCY_VALUE)?;
        self.registry.set(
            RegHive::Hklm,
            SYSTEM_RESTORE_KEY,
            RESTORE_FREQUENCY_VALUE,
            &RegValue::dword(0),
        )?;
        let _restore_guard = RestoreFrequencyGuard {
            registry: self.registry.as_ref(),
            previous,
        };

        let out = exec_method(
            ROOT_DEFAULT,
            "SystemRestore",
            "CreateRestorePoint",
            &[
                ("Description", WmiValue::String(description.to_owned())),
                ("RestorePointType", WmiValue::U64(Self::MODIFY_SETTINGS)),
                ("EventType", WmiValue::U64(Self::BEGIN_SYSTEM_CHANGE)),
            ],
            &["ReturnValue"],
        )?;
        let code = out.get_u32("ReturnValue").unwrap_or(1);
        if code != 0 {
            return Err(PlatformError::other(format!(
                "System Restore returned 0x{code:08X}. Turn on System Protection for drive C: (Create a restore point \u{2192} Configure) and try again."
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// WindowsBootInfo
// ---------------------------------------------------------------------------

/// Reads this boot of Windows without admin: `Win32_OperatingSystem.LastBootUpTime`,
/// `CurrentBuild` / `UBR` from `CurrentVersion`, and Fast Startup's `HiberbootEnabled`.
pub struct WindowsBootInfo {
    registry: Arc<dyn Registry>,
}

impl WindowsBootInfo {
    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }

    fn read_number(&self, name: &str) -> PlatformResult<i32> {
        let Some(val) = self
            .registry
            .get(RegHive::Hklm, CURRENT_VERSION_KEY, name)?
        else {
            return Ok(0);
        };
        let n = match val.to_native() {
            Ok(RegNative::String(s) | RegNative::ExpandString(s)) => {
                s.trim().parse::<i32>().unwrap_or(0)
            }
            Ok(RegNative::Dword(v)) => v as i32,
            _ => 0,
        };
        Ok(n)
    }
}

impl BootInfo for WindowsBootInfo {
    fn last_boot_up_time(&self) -> PlatformResult<UtcTime> {
        let rows = query(
            CIMV2,
            "SELECT LastBootUpTime FROM Win32_OperatingSystem",
            &["LastBootUpTime"],
        )?;
        let dmtf = rows
            .iter()
            .find_map(|r| r.get_trimmed("LastBootUpTime"))
            .ok_or_else(|| PlatformError::other("Windows didn't say when it started."))?;
        parse_dmtf_datetime(dmtf)
    }

    fn build(&self) -> PlatformResult<OsBuild> {
        Ok(OsBuild {
            current_build: self.read_number("CurrentBuild")?,
            ubr: self.read_number("UBR")?,
        })
    }

    fn fast_startup_enabled(&self) -> PlatformResult<bool> {
        let val = self
            .registry
            .get(RegHive::Hklm, FAST_STARTUP_POWER_KEY, "HiberbootEnabled")?;
        Ok(matches!(
            val.and_then(|v| v.to_native().ok()),
            Some(RegNative::Dword(1))
        ))
    }
}

// ---------------------------------------------------------------------------
// WindowsSystemInfo
// ---------------------------------------------------------------------------

/// Read-only OS/hardware summary reader for Overview / System Info (`WindowsSystemInfo.cs`).
pub struct WindowsSystemInfo {
    registry: Arc<dyn Registry>,
}

impl WindowsSystemInfo {
    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }

    /// Reads OS caption, display version, and build (`CurrentBuild.UBR`).
    pub fn read_os_info(registry: &dyn Registry) -> PlatformResult<OsInfo> {
        let rows = query(
            CIMV2,
            "SELECT Caption FROM Win32_OperatingSystem",
            &["Caption"],
        )?;
        let raw_caption = rows
            .iter()
            .find_map(|r| r.get_trimmed("Caption"))
            .unwrap_or("Windows");
        let caption = strip_microsoft_prefix(raw_caption).to_owned();

        let reg_text = |name: &str| -> PlatformResult<Option<String>> {
            let Some(val) = registry.get(RegHive::Hklm, CURRENT_VERSION_KEY, name)? else {
                return Ok(None);
            };
            Ok(match val.to_native() {
                Ok(RegNative::String(s) | RegNative::ExpandString(s)) if !s.is_empty() => Some(s),
                Ok(RegNative::Dword(n)) => Some(n.to_string()),
                _ => None,
            })
        };

        let display_version = reg_text("DisplayVersion")?;
        let build = match reg_text("CurrentBuild")? {
            Some(number) => match reg_text("UBR")? {
                Some(revision) => Some(format!("{number}.{revision}")),
                None => Some(number),
            },
            None => None,
        };

        Ok(OsInfo {
            caption,
            display_version,
            build,
        })
    }

    /// Reads physical PCI graphics cards via `Win32_VideoController`, skipping virtual adapters.
    pub fn read_gpus() -> PlatformResult<Vec<GpuInfo>> {
        let rows = query(
            CIMV2,
            "SELECT Name, DriverVersion, PNPDeviceID FROM Win32_VideoController",
            &["Name", "DriverVersion", "PNPDeviceID"],
        )?;
        let mut gpus = Vec::new();
        for row in rows {
            let id = row.get_str("PNPDeviceID").unwrap_or_default();
            if id.len() < 4 || !id[..4].eq_ignore_ascii_case(r"PCI\") {
                continue;
            }
            let Some(name) = row.get_trimmed("Name") else {
                continue;
            };
            let driver = row.get_trimmed("DriverVersion").map(str::to_owned);
            gpus.push(GpuInfo {
                name: name.to_owned(),
                driver,
                instance_id: id.to_owned(),
            });
        }
        Ok(gpus)
    }

    /// Whether Memory integrity (HVCI) is running right now (`Win32_DeviceGuard.SecurityServicesRunning` contains `2`).
    pub fn read_memory_integrity_running() -> PlatformResult<Option<bool>> {
        let rows = query(
            DEVICE_GUARD_NS,
            "SELECT SecurityServicesRunning FROM Win32_DeviceGuard",
            &["SecurityServicesRunning"],
        )?;
        Ok(rows
            .first()
            .and_then(|r| r.get_u32s("SecurityServicesRunning"))
            .map(|running| running.contains(&2)))
    }
}

impl SystemReader for WindowsSystemInfo {
    fn os_info(&self) -> PlatformResult<OsInfo> {
        Self::read_os_info(self.registry.as_ref())
    }

    fn gpus(&self) -> PlatformResult<Vec<GpuInfo>> {
        Self::read_gpus()
    }

    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>> {
        Self::read_memory_integrity_running()
    }

    fn machine_name(&self) -> String {
        read_netbios_computer_name()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_default()
    }

    fn current_user(&self) -> String {
        crate::accounts::current_process_user_name()
            .or_else(|| std::env::var("USERNAME").ok())
            .unwrap_or_default()
    }

    fn current_user_sid(&self) -> Option<String> {
        crate::accounts::current_process_user_sid()
    }
}

fn strip_microsoft_prefix(caption: &str) -> &str {
    const PREFIX: &str = "Microsoft ";
    if caption.len() >= PREFIX.len() && caption[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        &caption[PREFIX.len()..]
    } else {
        caption
    }
}

fn read_netbios_computer_name() -> Option<String> {
    let mut size = 0u32;
    // SAFETY: Querying required UTF-16 buffer length with `None` buffer.
    let _ = unsafe { GetComputerNameExW(ComputerNameNetBIOS, None, &mut size) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u16; size as usize];
    // SAFETY: `buf` has capacity `size` UTF-16 units as reported by the previous call.
    unsafe {
        GetComputerNameExW(
            ComputerNameNetBIOS,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut size,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buf[..size as usize]))
}

// ---------------------------------------------------------------------------
// Internal COM / VARIANT / SAFEARRAY helpers
// ---------------------------------------------------------------------------

struct VariantGuard(VARIANT);

impl VariantGuard {
    fn empty() -> Self {
        Self(VARIANT::default())
    }
}

impl Drop for VariantGuard {
    fn drop(&mut self) {
        // SAFETY: Releases any BSTR / SAFEARRAY / COM interface held by this VARIANT.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

struct SafeArrayDestroyGuard(*mut SAFEARRAY);

impl Drop for SafeArrayDestroyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned SAFEARRAY returned by `IWbemClassObject::GetNames`.
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
}

struct SafeArrayAccessGuard(*const SAFEARRAY);

impl Drop for SafeArrayAccessGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Matches a preceding successful `SafeArrayAccessData` call.
            unsafe {
                let _ = SafeArrayUnaccessData(self.0);
            }
        }
    }
}

fn connect_namespace(namespace: &str) -> PlatformResult<IWbemServices> {
    // SAFETY: `WbemLocator` is a standard Windows in-process COM server; COM is initialized in MTA.
    let locator: IWbemLocator =
        unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| map_wmi_error(e, "create WMI locator"))?;
    let ns = BSTR::from(namespace);
    let empty = BSTR::new();
    // SAFETY: Connects to local WMI namespace `ns` using current user credentials.
    let services =
        unsafe { locator.ConnectServer(&ns, &empty, &empty, &empty, 0, &empty, None) }
            .map_err(|e| map_wmi_error(e, &format!("connect to WMI namespace {namespace}")))?;

    // SAFETY: Configures impersonation on the WMI proxy so providers can verify caller identity.
    unsafe {
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    }
    .map_err(|e| map_wmi_error(e, &format!("configure WMI proxy blanket for {namespace}")))?;

    Ok(services)
}

fn build_context(entries: &[(String, WmiValue)]) -> PlatformResult<Option<IWbemContext>> {
    if entries.is_empty() {
        return Ok(None);
    }
    // SAFETY: `WbemContext` is a standard Windows in-process COM server.
    let ctx: IWbemContext = unsafe { CoCreateInstance(&WbemContext, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| map_wmi_error(e, "create WMI context"))?;
    for (name, value) in entries {
        let wide = to_wide_z(name);
        let var = wmi_value_to_variant(value)?;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `var.0` is a valid initialized VARIANT.
        unsafe { ctx.SetValue(PCWSTR(wide.as_ptr()), 0, &var.0) }
            .map_err(|e| map_wmi_error(e, &format!("set WMI context value {name}")))?;
    }
    Ok(Some(ctx))
}

fn exec_query(
    services: &IWbemServices,
    wql: &str,
    ctx: Option<&IWbemContext>,
) -> PlatformResult<IEnumWbemClassObject> {
    let lang = BSTR::from("WQL");
    let query_bstr = BSTR::from(wql);
    let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
    // SAFETY: `services` is connected and proxy-blanketed on this MTA thread.
    unsafe { services.ExecQuery(&lang, &query_bstr, flags, ctx) }
        .map_err(|e| map_wmi_error(e, "run WMI query"))
}

fn next_object(enumerator: &IEnumWbemClassObject) -> PlatformResult<Option<IWbemClassObject>> {
    let mut batch: [Option<IWbemClassObject>; 1] = [None];
    let mut returned = 0u32;
    // SAFETY: Requests 1 object from the forward-only WMI enumerator.
    let hr = unsafe { enumerator.Next(WBEM_INFINITE, &mut batch, &mut returned) };
    if hr.0 == WBEM_S_NO_ERROR.0 && returned == 1 {
        return Ok(batch[0].take());
    }
    if hr.0 == WBEM_S_FALSE.0 || returned == 0 {
        return Ok(None);
    }
    Err(map_wmi_error(
        WinError::from_hresult(hr),
        "enumerate WMI query results",
    ))
}

fn read_properties(obj: &IWbemClassObject, props: &[String]) -> PlatformResult<WmiRow> {
    let mut map = BTreeMap::new();
    for name in props {
        let value = get_object_property(obj, name)?;
        map.insert(name.clone(), value);
    }
    Ok(WmiRow(map))
}

fn read_all_properties(obj: &IWbemClassObject) -> PlatformResult<WmiRow> {
    // SAFETY: `GetNames` allocates a SAFEARRAY of BSTR property names freed by `_guard`.
    let psa = unsafe { obj.GetNames(PCWSTR::null(), WBEM_FLAG_NONSYSTEM_ONLY, std::ptr::null()) }
        .map_err(|e| map_wmi_error(e, "list WMI object properties"))?;
    let _guard = SafeArrayDestroyGuard(psa);
    let names = read_bstr_safearray(psa)?;
    read_properties(obj, &names)
}

fn get_object_property(obj: &IWbemClassObject, name: &str) -> PlatformResult<WmiValue> {
    let wide = to_wide_z(name);
    let mut var = VariantGuard::empty();
    let mut cim_type = 0i32;
    // SAFETY: `wide` is NUL-terminated UTF-16; `var` receives a WMI-allocated VARIANT that
    // `VariantGuard::drop` clears via `VariantClear`.
    let res = unsafe {
        obj.Get(
            PCWSTR(wide.as_ptr()),
            0,
            &mut var.0,
            Some(&raw mut cim_type),
            None,
        )
    };
    match res {
        Ok(()) => variant_to_wmi_value(&var.0, cim_type),
        Err(e) if e.code().0 == WBEM_E_NOT_FOUND.0 => Ok(WmiValue::Null),
        Err(e) => Err(map_wmi_error(e, &format!("read WMI property {name}"))),
    }
}

fn put_object_property(obj: &IWbemClassObject, name: &str, value: &WmiValue) -> PlatformResult<()> {
    let wide = to_wide_z(name);
    let var = wmi_value_to_variant(value)?;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `var.0` is a valid VARIANT kept alive across `Put`.
    unsafe { obj.Put(PCWSTR(wide.as_ptr()), 0, &var.0, 0) }
        .map_err(|e| map_wmi_error(e, &format!("set WMI property {name}")))
}

fn wmi_value_to_variant(value: &WmiValue) -> PlatformResult<VariantGuard> {
    let mut var = VariantGuard::empty();
    // SAFETY: Initializes the union fields matching the `vt` discriminant set in the same block;
    // `VariantGuard::drop` clears any owned BSTR.
    unsafe {
        let inner = &mut var.0.Anonymous.Anonymous;
        match value {
            WmiValue::Null => {
                inner.vt = VT_NULL;
            }
            WmiValue::Bool(b) => {
                inner.vt = VT_BOOL;
                inner.Anonymous.boolVal = if *b { VARIANT_TRUE } else { VARIANT_FALSE };
            }
            WmiValue::I64(v) => {
                if let Ok(i) = i32::try_from(*v) {
                    inner.vt = VT_I4;
                    inner.Anonymous.lVal = i;
                } else {
                    inner.vt = VT_BSTR;
                    inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(v.to_string()));
                }
            }
            WmiValue::U64(v) => {
                // WMI Automation maps CIM_UINT32 to VT_I4 and CIM_UINT64 to VT_BSTR.
                if let Ok(i) = i32::try_from(*v) {
                    inner.vt = VT_I4;
                    inner.Anonymous.lVal = i;
                } else if let Ok(u) = u32::try_from(*v) {
                    inner.vt = VT_UI4;
                    inner.Anonymous.ulVal = u;
                } else {
                    inner.vt = VT_BSTR;
                    inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(v.to_string()));
                }
            }
            WmiValue::F64(v) => {
                inner.vt = VT_R8;
                inner.Anonymous.dblVal = *v;
            }
            WmiValue::String(s) => {
                inner.vt = VT_BSTR;
                inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(s.as_str()));
            }
            WmiValue::Strings(_) | WmiValue::U32s(_) => {
                return Err(PlatformError::invalid_data(
                    "Writing array WmiValue into a VARIANT is not supported.",
                ));
            }
        }
    }
    Ok(var)
}

fn variant_to_wmi_value(var: &VARIANT, cim_type: i32) -> PlatformResult<WmiValue> {
    // SAFETY: Reads the VARIANT union field matching its `vt` tag.
    unsafe {
        let inner = &var.Anonymous.Anonymous;
        let vt = inner.vt;
        if vt == VT_EMPTY || vt == VT_NULL {
            return Ok(WmiValue::Null);
        }
        if (vt.0 & (VT_BYREF.0 | VT_VECTOR.0)) != 0 {
            return Ok(WmiValue::Null);
        }
        if (vt.0 & VT_ARRAY.0) != 0 {
            let base = VARENUM(vt.0 & !VT_ARRAY.0);
            let psa = inner.Anonymous.parray;
            if psa.is_null() {
                return Ok(WmiValue::Null);
            }
            return read_safearray(psa, base);
        }
        match vt {
            VT_BOOL => Ok(WmiValue::Bool(inner.Anonymous.boolVal != VARIANT_FALSE)),
            VT_I1 => Ok(WmiValue::I64(inner.Anonymous.cVal as i64)),
            VT_UI1 => Ok(WmiValue::U64(inner.Anonymous.bVal as u64)),
            VT_I2 => {
                if cim_type == CIM_UINT16.0 {
                    Ok(WmiValue::U64(inner.Anonymous.iVal as u16 as u64))
                } else {
                    Ok(WmiValue::I64(inner.Anonymous.iVal as i64))
                }
            }
            VT_UI2 => Ok(WmiValue::U64(inner.Anonymous.uiVal as u64)),
            VT_I4 | VT_INT => {
                if cim_type == CIM_UINT32.0 {
                    Ok(WmiValue::U64(inner.Anonymous.lVal as u32 as u64))
                } else {
                    Ok(WmiValue::I64(inner.Anonymous.lVal as i64))
                }
            }
            VT_UI4 | VT_UINT => Ok(WmiValue::U64(inner.Anonymous.ulVal as u64)),
            VT_I8 => Ok(WmiValue::I64(inner.Anonymous.llVal)),
            VT_UI8 => Ok(WmiValue::U64(inner.Anonymous.ullVal)),
            VT_R4 => Ok(WmiValue::F64(inner.Anonymous.fltVal as f64)),
            VT_R8 => Ok(WmiValue::F64(inner.Anonymous.dblVal)),
            VT_BSTR => {
                let s = (*inner.Anonymous.bstrVal).to_string();
                if cim_type == CIM_UINT64.0
                    && let Ok(n) = s.trim().parse::<u64>()
                {
                    return Ok(WmiValue::U64(n));
                }
                if cim_type == CIM_SINT64.0
                    && let Ok(n) = s.trim().parse::<i64>()
                {
                    return Ok(WmiValue::I64(n));
                }
                Ok(WmiValue::String(s))
            }
            _ => Ok(WmiValue::Null),
        }
    }
}

fn read_safearray(psa: *const SAFEARRAY, base_vt: VARENUM) -> PlatformResult<WmiValue> {
    if base_vt == VT_BSTR {
        return Ok(WmiValue::Strings(read_bstr_safearray(psa)?));
    }
    let count = safearray_len(psa)?;
    if count == 0 {
        return Ok(WmiValue::U32s(Vec::new()));
    }
    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: Locks `psa` for read access; `_unlock` guarantees `SafeArrayUnaccessData`.
    unsafe { SafeArrayAccessData(psa, &mut data_ptr) }
        .map_err(|e| map_wmi_error(e, "access WMI SAFEARRAY"))?;
    let _unlock = SafeArrayAccessGuard(psa);
    if data_ptr.is_null() {
        return Ok(WmiValue::U32s(Vec::new()));
    }

    match base_vt {
        VT_I4 | VT_INT => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<i32>(psa, data_ptr, count)? };
            Ok(WmiValue::U32s(slice.iter().map(|&v| v as u32).collect()))
        }
        VT_UI4 | VT_UINT => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<u32>(psa, data_ptr, count)? };
            Ok(WmiValue::U32s(slice.to_vec()))
        }
        VT_UI2 => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<u16>(psa, data_ptr, count)? };
            Ok(WmiValue::U32s(slice.iter().map(|&v| v as u32).collect()))
        }
        VT_I2 => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<i16>(psa, data_ptr, count)? };
            Ok(WmiValue::U32s(
                slice.iter().map(|&v| v as u16 as u32).collect(),
            ))
        }
        VT_UI1 => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<u8>(psa, data_ptr, count)? };
            Ok(WmiValue::U32s(slice.iter().map(|&v| v as u32).collect()))
        }
        VT_VARIANT => {
            // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
            let slice = unsafe { safearray_as_slice::<VARIANT>(psa, data_ptr, count)? };
            let mut strings = Vec::new();
            let mut nums = Vec::new();
            for item in slice {
                match variant_to_wmi_value(item, 0)? {
                    WmiValue::String(s) => strings.push(s),
                    v => {
                        if let Some(n) = v.as_u32() {
                            nums.push(n);
                        }
                    }
                }
            }
            if !strings.is_empty() {
                Ok(WmiValue::Strings(strings))
            } else {
                Ok(WmiValue::U32s(nums))
            }
        }
        _ => Ok(WmiValue::Null),
    }
}

fn read_bstr_safearray(psa: *const SAFEARRAY) -> PlatformResult<Vec<String>> {
    let count = safearray_len(psa)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: Locks `psa` for read access; `_unlock` guarantees `SafeArrayUnaccessData`.
    unsafe { SafeArrayAccessData(psa, &mut data_ptr) }
        .map_err(|e| map_wmi_error(e, "access WMI string SAFEARRAY"))?;
    let _unlock = SafeArrayAccessGuard(psa);
    if data_ptr.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `psa` is locked with `count` elements; `safearray_as_slice` verifies element size and alignment.
    let slice = unsafe { safearray_as_slice::<BSTR>(psa, data_ptr, count)? };
    Ok(slice.iter().map(BSTR::to_string).collect())
}

/// # Safety
/// `psa` must be a valid locked `SAFEARRAY` whose `SafeArrayAccessData` returned non-null `data_ptr`
/// covering at least `count` contiguous elements.
unsafe fn safearray_as_slice<'a, T>(
    psa: *const SAFEARRAY,
    data_ptr: *const c_void,
    count: usize,
) -> PlatformResult<&'a [T]> {
    // SAFETY: Caller guarantees `psa` is a valid non-null locked SAFEARRAY.
    let cb_elements = unsafe { (*psa).cbElements as usize };
    if cb_elements != size_of::<T>() {
        return Err(PlatformError::invalid_data(format!(
            "WMI SAFEARRAY element size mismatch: expected {}, got {cb_elements}.",
            size_of::<T>()
        )));
    }
    if !(data_ptr as usize).is_multiple_of(align_of::<T>()) {
        return Err(PlatformError::invalid_data(
            "WMI SAFEARRAY data pointer is not properly aligned.",
        ));
    }
    // SAFETY: `psa` is locked with `count` elements of exact size `size_of::<T>()` and `data_ptr`
    // is non-null and aligned for `T`.
    Ok(unsafe { std::slice::from_raw_parts(data_ptr.cast::<T>(), count) })
}

fn safearray_len(psa: *const SAFEARRAY) -> PlatformResult<usize> {
    if psa.is_null() {
        return Ok(0);
    }
    // SAFETY: `psa` is a valid non-null SAFEARRAY pointer.
    if unsafe { (*psa).cDims } != 1 {
        return Err(PlatformError::invalid_data(
            "Expected a 1-dimensional WMI SAFEARRAY.",
        ));
    }
    // SAFETY: `psa` is a valid non-null 1-dimensional SAFEARRAY.
    let lbound = unsafe { SafeArrayGetLBound(psa, 1) }
        .map_err(|e| map_wmi_error(e, "read SAFEARRAY lower bound"))?;
    // SAFETY: `psa` is a valid non-null 1-dimensional SAFEARRAY.
    let ubound = unsafe { SafeArrayGetUBound(psa, 1) }
        .map_err(|e| map_wmi_error(e, "read SAFEARRAY upper bound"))?;
    if ubound < lbound {
        return Ok(0);
    }
    let len_i64 = i64::from(ubound) - i64::from(lbound) + 1;
    usize::try_from(len_i64)
        .map_err(|_| PlatformError::invalid_data("WMI SAFEARRAY length overflow."))
}

fn map_wmi_error(err: WinError, action: &str) -> PlatformError {
    let hr = err.code();
    if hr.0 == WBEM_E_ACCESS_DENIED.0 || hr == E_ACCESSDENIED {
        return PlatformError::permission_denied(format!(
            "WMI access denied while trying to {action}: {err}"
        ));
    }
    if hr.0 == WBEM_E_NOT_FOUND.0 {
        return PlatformError::not_found(format!(
            "WMI object not found while trying to {action}: {err}"
        ));
    }
    PlatformError::other(format!("Couldn't {action}: {err}"))
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroframe_core::platform::fake::FakeRegistry;

    #[test]
    fn escape_doubles_backslashes_and_single_quotes() {
        assert_eq!(escape(r"PCI\VEN_10DE's"), r"PCI\\VEN_10DE\'s");
    }

    #[test]
    fn parse_dmtf_datetime_handles_positive_negative_and_zero_offsets() {
        let plus = parse_dmtf_datetime("20261028162501.500000+120").unwrap();
        assert_eq!(plus.to_iso8601_z(), "2026-10-28T14:25:01.5000000Z");

        let minus = parse_dmtf_datetime("20261028092501.123456-300").unwrap();
        assert_eq!(minus.to_iso8601_z(), "2026-10-28T14:25:01.1234560Z");

        let utc = parse_dmtf_datetime("20261028142501.000000+000").unwrap();
        assert_eq!(utc.to_iso8601_z(), "2026-10-28T14:25:01.0000000Z");

        assert!(parse_dmtf_datetime("not-a-date").is_err());
    }

    #[test]
    fn map_install_state_matches_win32_optional_feature() {
        assert_eq!(map_install_state(Some(1)), FeatureState::Enabled);
        assert_eq!(map_install_state(Some(2)), FeatureState::Disabled);
        assert_eq!(map_install_state(Some(3)), FeatureState::Absent);
        assert_eq!(map_install_state(Some(4)), FeatureState::Unknown);
        assert_eq!(map_install_state(None), FeatureState::Unknown);
    }

    #[test]
    fn strip_microsoft_prefix_is_case_insensitive() {
        assert_eq!(
            strip_microsoft_prefix("Microsoft Windows 11 Pro"),
            "Windows 11 Pro"
        );
        assert_eq!(
            strip_microsoft_prefix("microsoft Windows 11 Home"),
            "Windows 11 Home"
        );
        assert_eq!(strip_microsoft_prefix("Windows 11 Pro"), "Windows 11 Pro");
    }

    #[test]
    fn variant_to_wmi_value_rejects_byref_and_vector_before_array() {
        let mut byref_arr = VARIANT::default();
        // SAFETY: Synthetic test VARIANT with VT_ARRAY | VT_BYREF and a non-null sentinel pointer
        // that must never be dereferenced; vt is reset to VT_EMPTY before drop.
        unsafe {
            let inner = &mut *byref_arr.Anonymous.Anonymous;
            inner.vt = VARENUM(VT_ARRAY.0 | VT_BYREF.0 | VT_I4.0);
            inner.Anonymous.parray = std::ptr::without_provenance_mut(0x1000);
        }
        assert_eq!(variant_to_wmi_value(&byref_arr, 0).unwrap(), WmiValue::Null);

        let mut vec_arr = VARIANT::default();
        // SAFETY: Synthetic test VARIANT with VT_ARRAY | VT_VECTOR; must be rejected before parray.
        unsafe {
            let inner = &mut *vec_arr.Anonymous.Anonymous;
            inner.vt = VARENUM(VT_ARRAY.0 | VT_VECTOR.0 | VT_UI4.0);
            inner.Anonymous.parray = std::ptr::without_provenance_mut(0x1000);
        }
        assert_eq!(variant_to_wmi_value(&vec_arr, 0).unwrap(), WmiValue::Null);

        // Reset vt to VT_EMPTY before dropping so VARIANT's Drop calls VariantClear safely.
        // SAFETY: Clears synthetic tags before drop.
        unsafe {
            (*byref_arr.Anonymous.Anonymous).vt = VT_EMPTY;
            (*vec_arr.Anonymous.Anonymous).vt = VT_EMPTY;
        }
    }

    #[test]
    fn live_wmi_read_only_queries_succeed() {
        let reg = Arc::new(FakeRegistry::new());
        let boot = WindowsBootInfo::new(reg.clone());
        let last_boot = boot.last_boot_up_time().unwrap();
        assert!(last_boot.unix_secs() > 1_500_000_000);

        let sys = WindowsSystemInfo::new(reg);
        let os = sys.os_info().unwrap();
        assert!(!os.caption.is_empty());
        assert!(!sys.machine_name().is_empty());
        assert!(!sys.current_user().is_empty());
    }
}
