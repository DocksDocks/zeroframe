//! Windows power plan and setting adapter using `powrprof.dll` and `powercfg.exe`.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsPower.cs`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::Arc;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, GetLastError,
    HLOCAL, LocalFree, WIN32_ERROR,
};
use windows::Win32::System::Power::{
    GetPwrCapabilities, PowerDeleteScheme, PowerGetActiveScheme, PowerReadACValueIndex,
    PowerReadDCValueIndex, PowerReadDescription, PowerSetActiveScheme, PowerWriteACValueIndex,
    PowerWriteDCValueIndex, SYSTEM_POWER_CAPABILITIES,
};
use windows::core::GUID;
use zeroframe_core::model::{Guid, RegHive};
use zeroframe_core::platform::{PlatformError, PlatformResult, Power, Registry};

const SCHEMES_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct LocalFreeGuard(*mut GUID);

impl Drop for LocalFreeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pointer was allocated by PowerGetActiveScheme and must be released via LocalFree.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.cast()))) };
        }
    }
}

/// Live Windows implementation of [`Power`].
pub struct WindowsPower {
    registry: Arc<dyn Registry>,
}

impl WindowsPower {
    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }
}

impl Power for WindowsPower {
    fn scheme_exists(&self, scheme: Guid) -> PlatformResult<bool> {
        self.registry
            .key_exists(RegHive::Hklm, &format!(r"{SCHEMES_KEY}\{scheme}"))
    }

    fn duplicate_scheme(
        &self,
        source: Guid,
        destination: Guid,
        name: &str,
        description: Option<&str>,
    ) -> PlatformResult<()> {
        let src = source.to_string();
        let dst = destination.to_string();
        run_powercfg(&["/duplicatescheme", &src, &dst])?;
        match description {
            Some(desc) => run_powercfg(&["/changename", &dst, name, desc]),
            None => run_powercfg(&["/changename", &dst, name]),
        }
    }

    fn read_description(&self, scheme: Guid) -> PlatformResult<Option<String>> {
        if !self.scheme_exists(scheme)? {
            return Ok(None);
        }
        const ACTION: &str = "read the power plan's description";
        let win_scheme = to_win_guid(scheme);
        let mut size: u32 = 0;

        // SAFETY: Passing None for buffer queries the required byte length into `size`.
        let err =
            unsafe { PowerReadDescription(None, Some(&win_scheme), None, None, None, &mut size) };
        check_win32(err, ACTION)?;

        if size == 0 {
            return Ok(Some(String::new()));
        }

        // PowerReadDescription's buffer is bytes (PUCHAR). It may report ERROR_MORE_DATA or
        // return ERROR_SUCCESS with a larger `needed` if the description grew; retry once.
        for attempt in 0..2 {
            let mut buffer = vec![0u8; size as usize];
            let mut needed = size;
            // SAFETY: `buffer` has `size` writable bytes and `win_scheme` is a valid GUID pointer.
            let err = unsafe {
                PowerReadDescription(
                    None,
                    Some(&win_scheme),
                    None,
                    None,
                    Some(buffer.as_mut_ptr()),
                    &mut needed,
                )
            };
            if attempt == 0
                && (err == ERROR_MORE_DATA
                    || (err == ERROR_SUCCESS && needed as usize > buffer.len()))
            {
                size = needed;
                if size == 0 {
                    return Ok(Some(String::new()));
                }
                continue;
            }
            check_win32(err, ACTION)?;
            let used = (needed as usize).min(buffer.len());
            return Ok(Some(decode_utf16_bytes(&buffer[..used])));
        }

        Err(PlatformError::Io(format!("Couldn't {ACTION}.")))
    }

    fn delete_scheme(&self, scheme: Guid) -> PlatformResult<()> {
        let win_scheme = to_win_guid(scheme);
        // SAFETY: `win_scheme` is a valid pointer to the scheme GUID; root key is reserved (None).
        let err = unsafe { PowerDeleteScheme(None, &win_scheme) };
        check_win32(err, "delete power plan")
    }

    fn get_active(&self) -> PlatformResult<Guid> {
        let mut ptr: *mut GUID = ptr::null_mut();
        // SAFETY: `ptr` receives a LocalAlloc'd GUID pointer on success, freed by LocalFreeGuard.
        let err = unsafe { PowerGetActiveScheme(None, &mut ptr) };
        let _guard = LocalFreeGuard(ptr);
        check_win32(err, "read the active power plan")?;
        if ptr.is_null() {
            return Err(PlatformError::Io(
                "PowerGetActiveScheme returned a null GUID pointer.".to_string(),
            ));
        }
        // SAFETY: PowerGetActiveScheme succeeded and returned a valid non-null GUID pointer.
        let win_guid = unsafe { *ptr };
        Ok(from_win_guid(win_guid))
    }

    fn set_active(&self, scheme: Guid) -> PlatformResult<()> {
        let win_scheme = to_win_guid(scheme);
        // SAFETY: `win_scheme` is a valid pointer to the scheme GUID; root key is reserved (None).
        let err = unsafe { PowerSetActiveScheme(None, Some(&win_scheme)) };
        check_win32(err, "activate power plan")
    }

    fn read(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
    ) -> PlatformResult<Option<u32>> {
        if !self.scheme_exists(scheme)? {
            return Ok(None);
        }
        let win_scheme = to_win_guid(scheme);
        let win_subgroup = to_win_guid(subgroup);
        let win_setting = to_win_guid(setting);
        let mut value: u32 = 0;

        let err = if ac {
            // SAFETY: All GUID pointers and `value` out pointer are valid stack addresses.
            unsafe {
                PowerReadACValueIndex(
                    None,
                    Some(&win_scheme),
                    Some(&win_subgroup),
                    Some(&win_setting),
                    &mut value,
                )
            }
        } else {
            // SAFETY: All GUID pointers and `value` out pointer are valid stack addresses.
            WIN32_ERROR(unsafe {
                PowerReadDCValueIndex(
                    None,
                    Some(&win_scheme),
                    Some(&win_subgroup),
                    Some(&win_setting),
                    &mut value,
                )
            })
        };

        // The scheme exists, so ERROR_FILE_NOT_FOUND (2) means this PC does not have the setting.
        if err == ERROR_FILE_NOT_FOUND {
            return Err(PlatformError::power_setting_missing(subgroup, setting));
        }
        check_win32(err, "read power setting")?;
        Ok(Some(value))
    }

    fn write(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
        value: u32,
    ) -> PlatformResult<()> {
        let win_scheme = to_win_guid(scheme);
        let win_subgroup = to_win_guid(subgroup);
        let win_setting = to_win_guid(setting);

        let err = if ac {
            // SAFETY: All GUID pointers are valid stack addresses; root key is reserved (None).
            unsafe {
                PowerWriteACValueIndex(
                    None,
                    &win_scheme,
                    Some(&win_subgroup),
                    Some(&win_setting),
                    value,
                )
            }
        } else {
            // SAFETY: All GUID pointers are valid stack addresses; root key is reserved (None).
            WIN32_ERROR(unsafe {
                PowerWriteDCValueIndex(
                    None,
                    &win_scheme,
                    Some(&win_subgroup),
                    Some(&win_setting),
                    value,
                )
            })
        };

        if err == ERROR_FILE_NOT_FOUND {
            return Err(PlatformError::power_setting_missing(subgroup, setting));
        }
        check_win32(err, "write power setting")
    }

    fn hibernation_enabled(&self) -> PlatformResult<bool> {
        let mut caps = SYSTEM_POWER_CAPABILITIES::default();
        // SAFETY: `caps` is a valid initialized SYSTEM_POWER_CAPABILITIES struct out parameter.
        if unsafe { GetPwrCapabilities(&mut caps) } {
            Ok(caps.HiberFilePresent)
        } else {
            // SAFETY: Reads the calling thread's last-error code from GetPwrCapabilities.
            let err = unsafe { GetLastError() };
            Err(PlatformError::Io(format!(
                "Couldn't read the power capabilities (Win32 error {}).",
                err.0
            )))
        }
    }

    fn set_hibernation(&self, enabled: bool) -> PlatformResult<()> {
        run_powercfg(&["/hibernate", if enabled { "on" } else { "off" }])
    }
}

fn to_win_guid(guid: Guid) -> GUID {
    let (d1, d2, d3, d4) = guid.to_windows_fields();
    GUID::from_values(d1, d2, d3, d4)
}

fn from_win_guid(guid: GUID) -> Guid {
    Guid::from_windows_fields(guid.data1, guid.data2, guid.data3, guid.data4)
}

fn check_win32(err: WIN32_ERROR, action: &str) -> PlatformResult<()> {
    if err == ERROR_SUCCESS {
        Ok(())
    } else if err == ERROR_ACCESS_DENIED {
        Err(PlatformError::PermissionDenied(format!(
            "Couldn't {action}: access denied."
        )))
    } else {
        Err(PlatformError::Io(format!(
            "Couldn't {action} (Win32 error {}).",
            err.0
        )))
    }
}

fn decode_utf16_bytes(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let trimmed = match units.iter().rposition(|&c| c != 0) {
        Some(last) => &units[..=last],
        None => &[],
    };
    String::from_utf16_lossy(trimmed)
}

fn powercfg_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join("powercfg.exe")
}

fn run_powercfg(args: &[&str]) -> PlatformResult<()> {
    let output = Command::new(powercfg_path())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| PlatformError::Io(format!("Couldn't start powercfg: {e}")))?;

    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_arg = args.first().copied().unwrap_or("");
        return Err(PlatformError::Other(format!(
            "powercfg {first_arg} failed ({code}): {}",
            stderr.trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::WindowsRegistry;

    #[test]
    fn guid_conversion_roundtrips() {
        let balanced = Guid::parse_const("381b4222-f694-41f0-9685-ff5bb260df2e");
        let win = to_win_guid(balanced);
        assert_eq!(win.data1, 0x381b_4222);
        assert_eq!(win.data2, 0xf694);
        assert_eq!(win.data3, 0x41f0);
        assert_eq!(from_win_guid(win), balanced);
    }

    #[test]
    fn read_only_power_queries() {
        let power = WindowsPower::new(Arc::new(WindowsRegistry::new()));
        let active = power.get_active().unwrap();
        assert_ne!(active, Guid::ZERO);
        assert!(power.scheme_exists(active).unwrap());
        let _desc = power.read_description(active).unwrap();
        let _hiber = power.hibernation_enabled().unwrap();

        let missing_scheme = Guid::parse_const("00000000-0000-0000-0000-000000000001");
        assert!(!power.scheme_exists(missing_scheme).unwrap());
        assert_eq!(power.read_description(missing_scheme).unwrap(), None);

        let missing_setting = Guid::parse_const("00000000-0000-0000-0000-000000000002");
        let err = power
            .read(active, missing_setting, missing_setting, true)
            .unwrap_err();
        assert_eq!(
            err,
            PlatformError::PowerSettingMissing {
                subgroup: missing_setting,
                setting: missing_setting,
            }
        );
    }
}
