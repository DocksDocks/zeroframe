//! Safe Explorer restart via `GetShellWindow` + image/SID verification + `TerminateProcess`.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsShell.cs`.
//!
//! Only terminates the process that owns the shell desktop window, and ONLY after verifying
//! it is `%windir%\explorer.exe` running under the current process's user SID. Never launches
//! `explorer.exe` directly (relies on Winlogon's `AutoRestartShell`) and never opens a game process.

use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows::Win32::Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows_core::PWSTR;
use zeroframe_core::model::ShellRestart;
use zeroframe_core::platform::{PlatformError, PlatformResult, Shell};

const EXIT_WAIT_MS: u32 = 5_000;
const START_WAIT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const KILLED_EXIT_CODE: u32 = 0xFFFF_FFFF;

pub(crate) struct HandleGuard(pub(crate) HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid kernel handle owned exclusively by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Restarts Windows Explorer by terminating the verified shell desktop process and waiting
/// for Windows (`AutoRestartShell`) to bring a new shell window back.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsShell;

impl WindowsShell {
    pub const fn new() -> Self {
        Self
    }
}

impl Shell for WindowsShell {
    fn restart_explorer(&self) -> PlatformResult<ShellRestart> {
        let Some((process, process_id)) = open_explorer(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)
        else {
            return Ok(ShellRestart::NoExplorer);
        };

        // SAFETY: `process.0` was opened with `PROCESS_TERMINATE` after verifying it is
        // `%windir%\explorer.exe` running as the current user.
        unsafe { TerminateProcess(process.0, KILLED_EXIT_CODE) }
            .map_err(|e| PlatformError::other(format!("Windows didn't end Explorer: {e}")))?;

        // SAFETY: `process.0` was opened with `PROCESS_SYNCHRONIZE`.
        unsafe {
            let _ = WaitForSingleObject(process.0, EXIT_WAIT_MS);
        }

        // Keep `process` open while polling so Windows cannot reuse `process_id` for the new shell.
        let deadline = Instant::now() + START_WAIT;
        while Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
            // SAFETY: `GetShellWindow` is a read-only User32 query.
            let shell = unsafe { GetShellWindow() };
            if !shell.0.is_null() {
                let mut id = 0u32;
                // SAFETY: `shell` is a non-null HWND and `&mut id` is valid.
                let tid = unsafe { GetWindowThreadProcessId(shell, Some(&mut id)) };
                if tid != 0 && id != process_id {
                    return Ok(ShellRestart::Restarted);
                }
            }
        }

        Ok(ShellRestart::NotBack)
    }
}

/// Opens the process owning the shell desktop window only when it is `%windir%\explorer.exe`
/// running under the current user's SID.
pub(crate) fn open_explorer(access: PROCESS_ACCESS_RIGHTS) -> Option<(HandleGuard, u32)> {
    // SAFETY: `GetShellWindow` takes no arguments and returns NULL if no shell is running.
    let shell = unsafe { GetShellWindow() };
    if shell.0.is_null() {
        return None;
    }

    let mut process_id = 0u32;
    // SAFETY: `shell` is a non-null HWND and `&mut process_id` is valid.
    let tid = unsafe { GetWindowThreadProcessId(shell, Some(&mut process_id)) };
    if tid == 0 || process_id == 0 {
        return None;
    }

    // SAFETY: `process_id` came from the desktop shell window (never a game process name).
    let handle = unsafe {
        OpenProcess(
            access | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            process_id,
        )
    }
    .ok()?;
    let guard = HandleGuard(handle);

    if is_windows_explorer(guard.0) && runs_as_this_user(guard.0) {
        Some((guard, process_id))
    } else {
        None
    }
}

fn is_windows_explorer(process: HANDLE) -> bool {
    let mut buf = vec![0u16; 1024];
    let mut size = buf.len() as u32;
    // SAFETY: `process` is a valid handle with `PROCESS_QUERY_LIMITED_INFORMATION` and `buf`
    // has capacity `size` UTF-16 code units.
    if unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    }
    .is_err()
    {
        return false;
    }

    let image_path = String::from_utf16_lossy(&buf[..size as usize]);
    let Some(win_dir) = windows_directory() else {
        return false;
    };
    let expected = format!("{}\\explorer.exe", win_dir.trim_end_matches('\\'));
    image_path.eq_ignore_ascii_case(&expected)
}

fn windows_directory() -> Option<String> {
    let mut buf = vec![0u16; 260];
    // SAFETY: `GetWindowsDirectoryW` writes at most `buf.len()` UTF-16 code units into `buf`.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        return None;
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` is resized to the required capacity reported by Windows (plus NUL).
        let len2 = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
        if len2 == 0 || len2 >= buf.len() {
            return None;
        }
        return Some(String::from_utf16_lossy(&buf[..len2]));
    }
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn runs_as_this_user(process: HANDLE) -> bool {
    let mut target_token = HANDLE::default();
    // SAFETY: `process` is valid; `OpenProcessToken` writes a newly opened handle on success.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut target_token) }.is_err() {
        return false;
    }
    let target_guard = HandleGuard(target_token);

    let mut self_token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `OpenProcessToken` opens our token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut self_token) }.is_err() {
        return false;
    }
    let self_guard = HandleGuard(self_token);

    let Some(target_buf) = read_token_user(target_guard.0) else {
        return false;
    };
    let Some(self_buf) = read_token_user(self_guard.0) else {
        return false;
    };

    // SAFETY: Both buffers are `Vec<u64>` (8-byte aligned) filled by `GetTokenInformation(TokenUser)`,
    // so their leading bytes are valid `TOKEN_USER` structs whose `User.Sid` pointers point within
    // the respective buffers.
    unsafe {
        let target_user = &*(target_buf.as_ptr().cast::<TOKEN_USER>());
        let self_user = &*(self_buf.as_ptr().cast::<TOKEN_USER>());
        EqualSid(target_user.User.Sid, self_user.User.Sid).is_ok()
    }
}

fn read_token_user(token: HANDLE) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: Passing `None` queries the required byte length for `TokenUser`.
    let first = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return None;
    }
    if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
        return None;
    }

    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let byte_len = u32::try_from(words.checked_mul(std::mem::size_of::<u64>())?).ok()?;
    let mut buf = vec![0u64; words];
    let mut written = 0u32;
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            byte_len,
            &mut written,
        )
    }
    .ok()?;
    if (written as usize) < std::mem::size_of::<TOKEN_USER>() {
        return None;
    }
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_directory_is_non_empty() {
        let dir = windows_directory().unwrap();
        assert!(!dir.is_empty());
    }
}
