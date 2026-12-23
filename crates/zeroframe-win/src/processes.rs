//! Vanguard-safe process enumeration via Toolhelp snapshots (`CreateToolhelp32Snapshot`).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsProcesses.cs`.
//!
//! NEVER calls `OpenProcess`: Vanguard monitors handles opened to VALORANT/Riot processes.

use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use zeroframe_core::platform::{PlatformError, PlatformResult, Processes, RunningProcess};

struct SnapshotGuard(HANDLE);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid snapshot handle returned by `CreateToolhelp32Snapshot`
        // and owned exclusively by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Reads image names from a Toolhelp snapshot. Never opens a handle to any process.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsProcesses;

impl WindowsProcesses {
    pub const fn new() -> Self {
        Self
    }
}

impl Processes for WindowsProcesses {
    fn is_running(&self, name: &str) -> PlatformResult<bool> {
        // SAFETY: `TH32CS_SNAPPROCESS` with process id 0 enumerates processes without opening
        // handles to any process.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
            .map_err(|e| PlatformError::other(format!("Can't list running programs: {e}")))?;
        let _guard = SnapshotGuard(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        // SAFETY: `snapshot` is a valid Toolhelp snapshot handle and `entry.dwSize` is initialized
        // to `size_of::<PROCESSENTRY32W>()`.
        let mut status = unsafe { Process32FirstW(snapshot, &mut entry) };
        while status.is_ok() {
            let exe = wide_z_to_string(&entry.szExeFile);
            if matches_image(&exe, name) {
                return Ok(true);
            }
            // SAFETY: `snapshot` is still valid and `entry.dwSize` remains set.
            status = unsafe { Process32NextW(snapshot, &mut entry) };
        }

        if let Err(err) = status
            && err.code() != ERROR_NO_MORE_FILES.to_hresult()
        {
            return Err(PlatformError::other(format!(
                "Can't list running programs: {err}"
            )));
        }

        Ok(false)
    }
}

/// Walks the Toolhelp process snapshot and returns processes accepted by `wanted`.
/// Never calls `OpenProcess`.
pub fn walk_processes<F>(mut wanted: F) -> PlatformResult<Vec<RunningProcess>>
where
    F: FnMut(&str) -> bool,
{
    // SAFETY: `TH32CS_SNAPPROCESS` with process id 0 enumerates processes without opening
    // handles to any process.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| PlatformError::other(format!("Can't list running programs: {e}")))?;
    let _guard = SnapshotGuard(snapshot);

    let mut found = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    // SAFETY: `snapshot` is a valid Toolhelp snapshot handle and `entry.dwSize` is initialized.
    let mut status = unsafe { Process32FirstW(snapshot, &mut entry) };
    while status.is_ok() {
        let exe = wide_z_to_string(&entry.szExeFile);
        if wanted(&exe) {
            found.push(RunningProcess {
                name: exe,
                pid: entry.th32ProcessID,
            });
        }
        // SAFETY: `snapshot` is still valid and `entry.dwSize` remains set.
        status = unsafe { Process32NextW(snapshot, &mut entry) };
    }

    if let Err(err) = status
        && err.code() != ERROR_NO_MORE_FILES.to_hresult()
    {
        return Err(PlatformError::other(format!(
            "Can't list running programs: {err}"
        )));
    }

    Ok(found)
}

/// Case-insensitive image name comparison matching `WindowsProcesses.MatchesImage` in C#.
pub fn matches_image(exe: &str, name: &str) -> bool {
    if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe") {
        return exe.eq_ignore_ascii_case(name);
    }
    exe.len() == name.len() + 4
        && exe[..name.len()].eq_ignore_ascii_case(name)
        && exe[name.len()..].eq_ignore_ascii_case(".exe")
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_image_handles_with_and_without_exe_suffix() {
        assert!(matches_image(
            "VALORANT-Win64-Shipping.exe",
            "VALORANT-Win64-Shipping"
        ));
        assert!(matches_image(
            "valorant-win64-shipping.EXE",
            "VALORANT-Win64-Shipping.exe"
        ));
        assert!(!matches_image("VALORANT.exe", "VALORANT-Win64-Shipping"));
        assert!(!matches_image("notepad.exe", "note"));
    }

    #[test]
    fn walk_processes_finds_current_pid_read_only() {
        let my_pid = std::process::id();
        let all = walk_processes(|_| true).unwrap();
        assert!(all.iter().any(|p| p.pid == my_pid));
    }
}
