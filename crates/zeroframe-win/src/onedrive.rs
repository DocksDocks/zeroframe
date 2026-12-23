//! Windows' `OneDriveSetup.exe` adapter (`System32` / `SysWOW64`), handling silent `/uninstall`
//! and `HKCU\...\RunOnce` `/thfirstsetup` restoration.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsOneDriveSetup.cs`.

use crate::powershell::{CREATE_NO_WINDOW, duration_to_wait_ms, system_directory};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::SystemInformation::GetSystemWow64DirectoryW;
use windows::Win32::System::Threading::WaitForSingleObject;
use zeroframe_core::model::{RegHive, RegValue};
use zeroframe_core::platform::{OneDriveSetup, PlatformError, PlatformResult, Registry};

const RUN_ONCE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Windows' `OneDriveSetup.exe`, located in `System32` or `SysWOW64`.
pub struct WindowsOneDriveSetup {
    registry: Arc<dyn Registry>,
}

impl WindowsOneDriveSetup {
    pub fn new(registry: Arc<dyn Registry>) -> Self {
        Self { registry }
    }

    fn require(&self) -> PlatformResult<String> {
        self.find()?
            .ok_or_else(|| PlatformError::not_found("Windows has no OneDriveSetup.exe."))
    }
}

impl OneDriveSetup for WindowsOneDriveSetup {
    fn find(&self) -> PlatformResult<Option<String>> {
        let mut dirs = vec![system_directory()];
        if let Some(wow64) = system_wow64_directory() {
            dirs.push(wow64);
        }
        for dir in dirs {
            let candidate = dir.join("OneDriveSetup.exe");
            if candidate.is_file() {
                return Ok(Some(candidate.to_string_lossy().into_owned()));
            }
        }
        Ok(None)
    }

    fn uninstall(&self) -> PlatformResult<()> {
        let exe = self.require()?;
        let mut child = Command::new(&exe)
            .arg("/uninstall")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                PlatformError::other(format!("Couldn't start OneDrive's uninstaller: {e}"))
            })?;

        let raw_handle = HANDLE(child.as_raw_handle());
        let wait_ms = duration_to_wait_ms(UNINSTALL_TIMEOUT);
        // SAFETY: `raw_handle` is the valid Win32 process handle owned by `child`.
        let wait_result = unsafe { WaitForSingleObject(raw_handle, wait_ms) };
        if wait_result == WAIT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PlatformError::other(
                "OneDrive's uninstaller didn't finish in 5 minutes.",
            ));
        }
        if wait_result != WAIT_OBJECT_0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PlatformError::other(format!(
                "Failed waiting for OneDrive's uninstaller (wait status 0x{:08X}).",
                wait_result.0
            )));
        }
        // Its exit code isn't documented; the handler checks that OneDrive is gone.
        let _ = child.wait();
        Ok(())
    }

    fn install_at_next_sign_in(&self) -> PlatformResult<()> {
        let setup = self.require()?;
        let command = format_run_once_command(&setup);
        self.registry.set(
            RegHive::Hkcu,
            RUN_ONCE_KEY,
            "OneDriveSetup",
            &RegValue::string(command),
        )
    }
}

fn format_run_once_command(setup: &str) -> String {
    if setup.contains(' ') {
        format!("\"{setup}\" /thfirstsetup")
    } else {
        format!("{setup} /thfirstsetup")
    }
}

fn system_wow64_directory() -> Option<PathBuf> {
    let mut buf = vec![0u16; 260];
    // SAFETY: `GetSystemWow64DirectoryW` writes at most `buf.len()` UTF-16 units and returns 0
    // on 32-bit Windows where SysWOW64 does not exist.
    let len = unsafe { GetSystemWow64DirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        return None;
    }
    if len < buf.len() {
        return Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
    }
    buf.resize(len + 1, 0);
    // SAFETY: `buf` has been resized to at least `len + 1` UTF-16 units.
    let len2 = unsafe { GetSystemWow64DirectoryW(Some(&mut buf)) } as usize;
    (len2 > 0 && len2 < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len2])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_run_once_command_quotes_paths_with_spaces() {
        assert_eq!(
            format_run_once_command(r"C:\Windows\System32\OneDriveSetup.exe"),
            r"C:\Windows\System32\OneDriveSetup.exe /thfirstsetup"
        );
        assert_eq!(
            format_run_once_command(r"C:\Program Files\OneDriveSetup.exe"),
            r#""C:\Program Files\OneDriveSetup.exe" /thfirstsetup"#
        );
    }
}
