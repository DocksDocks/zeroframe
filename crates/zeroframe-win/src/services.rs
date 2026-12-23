//! Windows Service Control Manager + Registry hybrid adapter.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsServices.cs` plus
//! `EnumServicesStatusExW` enumerators for `scan_sources.rs`.

use std::ffi::c_void;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_STATUSW, ENUM_SERVICE_TYPE, EnumDependentServicesW,
    EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfigW, QueryServiceStatusEx, SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ACTIVE, SERVICE_AUTO_START,
    SERVICE_BOOT_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
    SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START, SERVICE_DISABLED,
    SERVICE_DRIVER, SERVICE_ENUMERATE_DEPENDENTS, SERVICE_ERROR, SERVICE_NO_CHANGE,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_START_TYPE, SERVICE_STATE_ALL, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_SYSTEM_START, SERVICE_WIN32, StartServiceW,
};
use windows::core::{BOOL, Error as WinError, PCWSTR, PWSTR};
use zeroframe_core::model::{RegHive, RegKind, RegNative, ServiceStart};
use zeroframe_core::platform::{
    PlatformError, PlatformResult, Registry, ServiceRegistry, ServiceState, Services,
};

const WAIT_TIMEOUT: Duration = Duration::from_secs(30);

struct ScHandleGuard(SC_HANDLE);

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid SC_HANDLE owned solely by this guard.
            let _ = unsafe { CloseServiceHandle(self.0) };
        }
    }
}

/// Summary of an installed Win32 service returned by [`list_services`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumeratedService {
    pub name: String,
    pub display_name: String,
    pub running: bool,
    pub service_type: u32,
}

/// Summary of an installed kernel/file-system driver returned by [`list_drivers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumeratedDriver {
    pub name: String,
    pub display_name: String,
    pub running: bool,
    pub start_type: String,
    pub service_type: u32,
}

/// Live Windows implementation of [`Services`].
pub struct WindowsServices {
    registry: Arc<dyn Registry>,
}

impl WindowsServices {
    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }
}

/// Reads the start type from `HKLM\SYSTEM\CurrentControlSet\Services\<name>`:
/// - `Ok(None)` when the key holds no DWORD `Start` value (service is not installed).
/// - `Ok(Some(None))` for boot (`0`) or system (`1`) driver start types.
/// - `Ok(Some(Some(start)))` for Automatic, AutomaticDelayed, Manual, or Disabled.
pub fn try_read_start(
    registry: &dyn Registry,
    name: &str,
) -> PlatformResult<Option<Option<ServiceStart>>> {
    let key = ServiceRegistry::key(name);
    let Some(start_val) = registry.get(RegHive::Hklm, &key, ServiceRegistry::START_VALUE)? else {
        return Ok(None);
    };
    if start_val.kind != RegKind::Dword {
        return Ok(None);
    }
    let Ok(RegNative::Dword(raw_start)) = start_val.to_native() else {
        return Ok(None);
    };

    let delayed = matches!(
        registry.get(RegHive::Hklm, &key, ServiceRegistry::DELAYED_VALUE)?,
        Some(v) if v.kind == RegKind::Dword && matches!(v.to_native(), Ok(RegNative::Dword(1)))
    );

    let mapped = match raw_start {
        2 => Some(if delayed {
            ServiceStart::AutomaticDelayed
        } else {
            ServiceStart::Automatic
        }),
        3 => Some(ServiceStart::Manual),
        4 => Some(ServiceStart::Disabled),
        _ => None,
    };
    Ok(Some(mapped))
}

impl Services for WindowsServices {
    fn get(&self, name: &str) -> PlatformResult<Option<ServiceState>> {
        let Some(start) = try_read_start(self.registry.as_ref(), name)? else {
            return Ok(None);
        };

        let scm = open_scm(SC_MANAGER_CONNECT)?;
        let service = match open_service(scm.0, name, SERVICE_QUERY_STATUS) {
            Ok(s) => s,
            // Registry key left behind by an uninstalled service.
            Err(PlatformError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let status = query_status_process(service.0, name)?;
        let running = status.dwCurrentState != SERVICE_STOPPED;
        Ok(Some(ServiceState { start, running }))
    }

    fn set_start(&self, name: &str, start: ServiceStart) -> PlatformResult<()> {
        let scm = open_scm(SC_MANAGER_CONNECT)?;
        let service = open_service(scm.0, name, SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG)?;

        let start_type = match start {
            ServiceStart::Automatic | ServiceStart::AutomaticDelayed => SERVICE_AUTO_START,
            ServiceStart::Manual => SERVICE_DEMAND_START,
            ServiceStart::Disabled => SERVICE_DISABLED,
        };

        // SAFETY: `service.0` is open with SERVICE_CHANGE_CONFIG; null pointers leave other fields unchanged.
        unsafe {
            ChangeServiceConfigW(
                service.0,
                ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                start_type,
                SERVICE_ERROR(SERVICE_NO_CHANGE),
                PCWSTR::null(),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
            )
        }
        .map_err(|e| map_scm_error(e, &format!("change service {name}")))?;

        if start_type == SERVICE_AUTO_START {
            let info = SERVICE_DELAYED_AUTO_START_INFO {
                fDelayedAutostart: BOOL::from(start == ServiceStart::AutomaticDelayed),
            };
            // SAFETY: `service.0` is open with SERVICE_CHANGE_CONFIG and `&info` points to a valid
            // SERVICE_DELAYED_AUTO_START_INFO for SERVICE_CONFIG_DELAYED_AUTO_START_INFO.
            unsafe {
                ChangeServiceConfig2W(
                    service.0,
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    Some((&info as *const SERVICE_DELAYED_AUTO_START_INFO).cast::<c_void>()),
                )
            }
            .map_err(|e| map_scm_error(e, &format!("set delayed start for {name}")))?;
        }

        Ok(())
    }

    fn stop(&self, name: &str) -> PlatformResult<()> {
        let scm = open_scm(SC_MANAGER_CONNECT)?;
        let service = open_service(
            scm.0,
            name,
            SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
        )?;
        let status = query_status_process(service.0, name)?;
        if matches!(
            status.dwCurrentState,
            SERVICE_STOPPED | SERVICE_STOP_PENDING
        ) {
            return Ok(());
        }

        let deadline = Instant::now() + WAIT_TIMEOUT;

        // EnumDependentServicesW returns active dependents in the order they must be stopped.
        for dep_name in enumerate_active_dependents(service.0, name)? {
            let dep = open_service(scm.0, &dep_name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
            let mut dep_status = SERVICE_STATUS::default();
            // SAFETY: `dep.0` is open with SERVICE_STOP and `dep_status` is a valid out struct.
            if let Err(err) =
                unsafe { ControlService(dep.0, SERVICE_CONTROL_STOP, &mut dep_status) }
                && err.code() != ERROR_SERVICE_NOT_ACTIVE.to_hresult()
            {
                return Err(map_scm_error(
                    err,
                    &format!("stop dependent service {dep_name}"),
                ));
            }
            wait_for_state(dep.0, &dep_name, SERVICE_STOPPED, deadline)?;
        }

        let mut svc_status = SERVICE_STATUS::default();
        // SAFETY: `service.0` is open with SERVICE_STOP and `svc_status` is a valid out struct.
        if let Err(err) =
            unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut svc_status) }
        {
            if err.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() {
                return Ok(());
            }
            return Err(map_scm_error(err, &format!("stop service {name}")));
        }

        wait_for_state(service.0, name, SERVICE_STOPPED, deadline)
    }

    fn start(&self, name: &str) -> PlatformResult<()> {
        let scm = open_scm(SC_MANAGER_CONNECT)?;
        let service = open_service(scm.0, name, SERVICE_START | SERVICE_QUERY_STATUS)?;
        let status = query_status_process(service.0, name)?;
        if matches!(
            status.dwCurrentState,
            SERVICE_RUNNING | SERVICE_START_PENDING
        ) {
            return Ok(());
        }

        let deadline = Instant::now() + WAIT_TIMEOUT;
        // SAFETY: `service.0` is open with SERVICE_START; no startup arguments are passed.
        if let Err(err) = unsafe { StartServiceW(service.0, None) } {
            if err.code() == ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
                return Ok(());
            }
            return Err(map_scm_error(err, &format!("start service {name}")));
        }

        wait_for_state(service.0, name, SERVICE_RUNNING, deadline)
    }

    fn running_dependents(&self, name: &str) -> PlatformResult<Vec<String>> {
        let scm = open_scm(SC_MANAGER_CONNECT)?;
        let service = open_service(
            scm.0,
            name,
            SERVICE_ENUMERATE_DEPENDENTS | SERVICE_QUERY_STATUS,
        )?;
        enumerate_active_dependents(service.0, name)
    }
}

/// Enumerates all Win32 services (`SERVICE_WIN32`, all states) via `EnumServicesStatusExW`.
pub fn list_services() -> PlatformResult<Vec<EnumeratedService>> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE)?;
    let raw = enum_services_ex(scm.0, SERVICE_WIN32)?;
    Ok(raw
        .into_iter()
        .map(|s| EnumeratedService {
            name: s.name,
            display_name: s.display_name,
            running: s.running,
            service_type: s.service_type,
        })
        .collect())
}

/// Enumerates all kernel and file-system drivers (`SERVICE_DRIVER`, all states) via
/// `EnumServicesStatusExW` and reads each driver's configured start type (`QueryServiceConfigW`).
pub fn list_drivers() -> PlatformResult<Vec<EnumeratedDriver>> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT)?;
    let raw = enum_services_ex(scm.0, SERVICE_DRIVER)?;
    Ok(raw
        .into_iter()
        .map(|d| {
            let start_type = query_start_type_name(scm.0, &d.name);
            EnumeratedDriver {
                name: d.name,
                display_name: d.display_name,
                running: d.running,
                start_type,
                service_type: d.service_type,
            }
        })
        .collect())
}

struct RawEnumEntry {
    name: String,
    display_name: String,
    running: bool,
    service_type: u32,
}

fn enum_services_ex(
    scm: SC_HANDLE,
    service_type: ENUM_SERVICE_TYPE,
) -> PlatformResult<Vec<RawEnumEntry>> {
    let mut bytes_needed: u32 = 0;
    let mut services_returned: u32 = 0;
    let mut resume_handle: u32 = 0;

    // Sizing call.
    // SAFETY: `scm` is open with SC_MANAGER_ENUMERATE_SERVICE; None buffer requests required size.
    let first = unsafe {
        EnumServicesStatusExW(
            scm,
            SC_ENUM_PROCESS_INFO,
            service_type,
            SERVICE_STATE_ALL,
            None,
            &mut bytes_needed,
            &mut services_returned,
            Some(&mut resume_handle),
            PCWSTR::null(),
        )
    };
    if first.is_ok() {
        return Ok(Vec::new());
    }
    if let Err(err) = first
        && err.code() != ERROR_MORE_DATA.to_hresult()
    {
        return Err(map_scm_error(err, "enumerate services"));
    }

    let mut out = Vec::new();
    let mut buf_size = (bytes_needed as usize).max(4096);
    resume_handle = 0;

    loop {
        // 8-byte aligned storage so casting to *const ENUM_SERVICE_STATUS_PROCESSW is properly aligned.
        let words = buf_size.div_ceil(std::mem::size_of::<u64>());
        let byte_len = words
            .checked_mul(std::mem::size_of::<u64>())
            .filter(|&b| u32::try_from(b).is_ok())
            .ok_or_else(|| {
                PlatformError::Io("Service enumeration buffer exceeded 4 GiB.".into())
            })?;
        let mut aligned = vec![0u64; words];
        // SAFETY: `aligned` owns `byte_len` valid initialized bytes.
        let byte_slice =
            unsafe { std::slice::from_raw_parts_mut(aligned.as_mut_ptr().cast::<u8>(), byte_len) };

        bytes_needed = 0;
        services_returned = 0;
        // SAFETY: `scm` is valid and `byte_slice` is writable for `byte_len` bytes.
        let res = unsafe {
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                service_type,
                SERVICE_STATE_ALL,
                Some(byte_slice),
                &mut bytes_needed,
                &mut services_returned,
                Some(&mut resume_handle),
                PCWSTR::null(),
            )
        };

        let more_data = match res {
            Ok(()) => false,
            Err(err) if err.code() == ERROR_MORE_DATA.to_hresult() => true,
            Err(err) => return Err(map_scm_error(err, "enumerate services")),
        };

        let max_entries = byte_len / std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
        let count = (services_returned as usize).min(max_entries);
        if count > 0 {
            let ptr = aligned.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
            // SAFETY: Win32 wrote `count` initialized ENUM_SERVICE_STATUS_PROCESSW structs at the
            // start of the 8-byte aligned buffer, with string pointers pointing inside the same buffer.
            let entries = unsafe { std::slice::from_raw_parts(ptr, count) };
            out.reserve(count);
            for entry in entries {
                // SAFETY: lpServiceName / lpDisplayName are valid NUL-terminated UTF-16 pointers in `aligned`.
                let name = unsafe { pwstr_to_string(entry.lpServiceName) };
                // SAFETY: Same buffer lifetime guarantee as lpServiceName.
                let display_name = unsafe { pwstr_to_string(entry.lpDisplayName) };
                out.push(RawEnumEntry {
                    name,
                    display_name,
                    running: entry.ServiceStatusProcess.dwCurrentState != SERVICE_STOPPED,
                    service_type: entry.ServiceStatusProcess.dwServiceType.0,
                });
            }
        }

        if !more_data {
            break;
        }
        buf_size = (bytes_needed as usize).max(buf_size);
    }

    Ok(out)
}

fn query_start_type_name(scm: SC_HANDLE, name: &str) -> String {
    let Ok(service) = open_service(scm, name, SERVICE_QUERY_CONFIG) else {
        return "Unknown".to_string();
    };
    let mut bytes_needed: u32 = 0;
    // SAFETY: `service.0` is open with SERVICE_QUERY_CONFIG; None queries required buffer size.
    let first = unsafe { QueryServiceConfigW(service.0, None, 0, &mut bytes_needed) };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return "Unknown".to_string();
    }
    if (bytes_needed as usize) < std::mem::size_of::<QUERY_SERVICE_CONFIGW>() {
        return "Unknown".to_string();
    }
    let words = (bytes_needed as usize).div_ceil(std::mem::size_of::<u64>());
    let Some(buf_bytes) = words
        .checked_mul(std::mem::size_of::<u64>())
        .and_then(|b| u32::try_from(b).ok())
    else {
        return "Unknown".to_string();
    };
    let mut aligned = vec![0u64; words];
    let ptr = aligned.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    // SAFETY: `aligned` is 8-byte aligned and holds at least `bytes_needed` (>= `size_of::<QUERY_SERVICE_CONFIGW>()`) writable bytes.
    if unsafe { QueryServiceConfigW(service.0, Some(ptr), buf_bytes, &mut bytes_needed) }.is_err() {
        return "Unknown".to_string();
    }
    // SAFETY: QueryServiceConfigW succeeded and initialized QUERY_SERVICE_CONFIGW at `ptr`.
    let start_type = unsafe { (*ptr).dwStartType };
    format_start_type(start_type).to_string()
}

fn format_start_type(start_type: SERVICE_START_TYPE) -> &'static str {
    match start_type {
        SERVICE_BOOT_START => "Boot",
        SERVICE_SYSTEM_START => "System",
        SERVICE_AUTO_START => "Automatic",
        SERVICE_DEMAND_START => "Manual",
        SERVICE_DISABLED => "Disabled",
        _ => "Unknown",
    }
}

fn open_scm(desired_access: u32) -> PlatformResult<ScHandleGuard> {
    // SAFETY: Null machine and database names connect to the local active SCM database.
    let handle = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), desired_access) }
        .map_err(|e| map_scm_error(e, "open the service manager"))?;
    Ok(ScHandleGuard(handle))
}

fn open_service(scm: SC_HANDLE, name: &str, desired_access: u32) -> PlatformResult<ScHandleGuard> {
    let wide = to_wide(name);
    // SAFETY: `scm` is a valid SC_HANDLE and `wide` is a NUL-terminated UTF-16 service name.
    let handle = unsafe { OpenServiceW(scm, PCWSTR(wide.as_ptr()), desired_access) }
        .map_err(|e| map_scm_error(e, &format!("open service {name}")))?;
    Ok(ScHandleGuard(handle))
}

fn query_status_process(service: SC_HANDLE, name: &str) -> PlatformResult<SERVICE_STATUS_PROCESS> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed: u32 = 0;
    // SAFETY: `status` is a plain repr(C) struct; viewing its bytes for QueryServiceStatusEx is sound.
    let buf = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    // SAFETY: `service` is open with SERVICE_QUERY_STATUS and `buf` holds SERVICE_STATUS_PROCESS.
    unsafe { QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, Some(buf), &mut needed) }
        .map_err(|e| map_scm_error(e, &format!("query status for service {name}")))?;
    Ok(status)
}

fn enumerate_active_dependents(service: SC_HANDLE, name: &str) -> PlatformResult<Vec<String>> {
    let mut bytes_needed: u32 = 0;
    let mut count: u32 = 0;
    // SAFETY: `service` is open with SERVICE_ENUMERATE_DEPENDENTS; None requests required size.
    let first = unsafe {
        EnumDependentServicesW(
            service,
            SERVICE_ACTIVE,
            None,
            0,
            &mut bytes_needed,
            &mut count,
        )
    };
    if first.is_ok() {
        return Ok(Vec::new());
    }
    if let Err(err) = first
        && err.code() != ERROR_MORE_DATA.to_hresult()
    {
        return Err(map_scm_error(
            err,
            &format!("list dependent services for {name}"),
        ));
    }
    if bytes_needed == 0 {
        return Ok(Vec::new());
    }

    let words = (bytes_needed as usize).div_ceil(std::mem::size_of::<u64>());
    let byte_len = words
        .checked_mul(std::mem::size_of::<u64>())
        .ok_or_else(|| PlatformError::Io("Dependent service buffer size overflow.".into()))?;
    let buf_bytes = u32::try_from(byte_len)
        .map_err(|_| PlatformError::Io("Dependent service buffer exceeded 4 GiB.".into()))?;
    let mut aligned = vec![0u64; words];
    let ptr = aligned.as_mut_ptr().cast::<ENUM_SERVICE_STATUSW>();
    // SAFETY: `aligned` is 8-byte aligned with `buf_bytes >= bytes_needed` writable bytes.
    unsafe {
        EnumDependentServicesW(
            service,
            SERVICE_ACTIVE,
            Some(ptr),
            buf_bytes,
            &mut bytes_needed,
            &mut count,
        )
    }
    .map_err(|e| map_scm_error(e, &format!("list dependent services for {name}")))?;

    let max_entries = byte_len / std::mem::size_of::<ENUM_SERVICE_STATUSW>();
    let entry_count = (count as usize).min(max_entries);
    // SAFETY: EnumDependentServicesW wrote at most `entry_count` initialized ENUM_SERVICE_STATUSW structs.
    let entries = unsafe { std::slice::from_raw_parts(ptr, entry_count) };
    let mut names = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.ServiceStatus.dwCurrentState != SERVICE_STOPPED {
            // SAFETY: lpServiceName points to a NUL-terminated UTF-16 string inside `aligned`.
            names.push(unsafe { pwstr_to_string(entry.lpServiceName) });
        }
    }
    Ok(names)
}

fn wait_for_state(
    service: SC_HANDLE,
    name: &str,
    desired: SERVICE_STATUS_CURRENT_STATE,
    deadline: Instant,
) -> PlatformResult<()> {
    loop {
        let status = query_status_process(service, name)?;
        if status.dwCurrentState == desired {
            return Ok(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(PlatformError::Other(format!(
                "Timed out waiting for service {name} to reach target state."
            )));
        }
        let hint_ms = (status.dwWaitHint / 10).clamp(50, 250) as u64;
        let sleep_for = Duration::from_millis(hint_ms).min(deadline.saturating_duration_since(now));
        thread::sleep(sleep_for);
    }
}

fn map_scm_error(err: WinError, action: &str) -> PlatformError {
    let code = err.code();
    if code == ERROR_ACCESS_DENIED.to_hresult() {
        PlatformError::PermissionDenied(format!("Couldn't {action}: access denied."))
    } else if code == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() {
        PlatformError::NotFound(format!("Couldn't {action}: service does not exist."))
    } else {
        PlatformError::Io(format!("Couldn't {action}: {err}"))
    }
}

/// # Safety
/// `ptr` must either be null or point to a valid NUL-terminated UTF-16 string.
unsafe fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Caller guarantees `ptr` points to a valid NUL-terminated UTF-16 string.
    String::from_utf16_lossy(unsafe { ptr.as_wide() })
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::WindowsRegistry;

    #[test]
    fn read_only_service_and_driver_enumeration() {
        let services = list_services().unwrap();
        assert!(!services.is_empty());
        let drivers = list_drivers().unwrap();
        assert!(!drivers.is_empty());
    }

    #[test]
    fn read_only_get_eventlog_and_missing_service() {
        let reg = Arc::new(WindowsRegistry::new());
        let svc = WindowsServices::new(reg);
        let eventlog = svc.get("EventLog").unwrap();
        assert!(eventlog.is_some());
        let missing = svc.get("ZeroframeNonExistentService_12345").unwrap();
        assert!(missing.is_none());
    }
}
