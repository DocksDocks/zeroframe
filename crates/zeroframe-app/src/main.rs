#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    zeroframe_app::platform::harden_dll_search_order();

    let args_os: Vec<OsString> = std::env::args_os().skip(1).collect();
    if zeroframe_app::is_gui_invocation(&args_os) {
        return zeroframe_app::run_gui();
    }

    run_cli(&args_os)
}

#[cfg(windows)]
fn run_cli(args_os: &[OsString]) -> ExitCode {
    let _console_guard = win_console::attach_parent_console_preserving_redirections();

    let args: Vec<String> = args_os
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let licenses = zeroframe_app::chrome::embedded_licenses_text();
    let code = zeroframe_cli::run_live(&args, &licenses);
    ExitCode::from(code.clamp(0, 255) as u8)
}

#[cfg(not(windows))]
fn run_cli(_args_os: &[OsString]) -> ExitCode {
    ExitCode::from(1)
}

#[cfg(windows)]
mod win_console {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, CONSOLE_MODE, GetConsoleMode, GetConsoleOutputCP,
        GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetConsoleOutputCP, SetStdHandle,
    };

    const CP_UTF8: u32 = 65001;

    pub(super) struct ConsoleCodePageGuard {
        previous_cp: Option<u32>,
    }

    impl Drop for ConsoleCodePageGuard {
        fn drop(&mut self) {
            if let Some(cp) = self.previous_cp {
                let _ = unsafe { SetConsoleOutputCP(cp) };
            }
        }
    }

    fn valid_std_handle(id: STD_HANDLE) -> Option<HANDLE> {
        let handle = unsafe { GetStdHandle(id) }.ok()?;
        if handle.is_invalid() || handle.0.is_null() {
            return None;
        }
        let file_type = unsafe { GetFileType(handle) };
        if file_type == FILE_TYPE_UNKNOWN {
            return None;
        }
        Some(handle)
    }

    fn is_console_handle(id: STD_HANDLE) -> bool {
        let Ok(handle) = (unsafe { GetStdHandle(id) }) else {
            return false;
        };
        if handle.is_invalid() || handle.0.is_null() {
            return false;
        }
        let mut mode = CONSOLE_MODE(0);
        unsafe { GetConsoleMode(handle, &mut mode) }.is_ok()
    }

    pub(super) fn attach_parent_console_preserving_redirections() -> ConsoleCodePageGuard {
        let saved_in = valid_std_handle(STD_INPUT_HANDLE);
        let saved_out = valid_std_handle(STD_OUTPUT_HANDLE);
        let saved_err = valid_std_handle(STD_ERROR_HANDLE);

        if saved_out.is_none() || saved_err.is_none() {
            let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
            if attached {
                // `AttachConsole` replaces all three std handles with the parent console, so
                // immediately restore any handles that were already redirected to a file or pipe.
                if let Some(h) = saved_in {
                    let _ = unsafe { SetStdHandle(STD_INPUT_HANDLE, h) };
                } else if saved_out.is_some() {
                    // When stdout is redirected while stdin is not, do not expose the parent
                    // console as an interactive stdin prompt.
                    let _ = unsafe { SetStdHandle(STD_INPUT_HANDLE, HANDLE::default()) };
                }
                if let Some(h) = saved_out {
                    let _ = unsafe { SetStdHandle(STD_OUTPUT_HANDLE, h) };
                }
                if let Some(h) = saved_err {
                    let _ = unsafe { SetStdHandle(STD_ERROR_HANDLE, h) };
                }
            }
        }

        let previous_cp =
            if is_console_handle(STD_OUTPUT_HANDLE) || is_console_handle(STD_ERROR_HANDLE) {
                let prev = unsafe { GetConsoleOutputCP() };
                if prev != 0 && prev != CP_UTF8 && unsafe { SetConsoleOutputCP(CP_UTF8) }.is_ok() {
                    Some(prev)
                } else {
                    None
                }
            } else {
                None
            };

        ConsoleCodePageGuard { previous_cp }
    }
}
