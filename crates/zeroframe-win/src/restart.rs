//! Graceful Windows restart via `SeShutdownPrivilege` + `InitiateShutdownW`.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsRestart.cs`.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, ERROR_SUCCESS, GetLastError, HANDLE, LUID,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Shutdown::{
    InitiateShutdownW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OPERATINGSYSTEM,
    SHTDN_REASON_MINOR_RECONFIG, SHUTDOWN_REASON, SHUTDOWN_RESTART,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_core::PCWSTR;
use zeroframe_core::platform::{PlatformError, PlatformResult};

/// `SHTDN_REASON_MAJOR_OPERATINGSYSTEM | SHTDN_REASON_MINOR_RECONFIG | SHTDN_REASON_FLAG_PLANNED` (`0x80020004`).
pub const REASON_PLANNED_RECONFIGURATION: u32 = SHTDN_REASON_MAJOR_OPERATINGSYSTEM.0
    | SHTDN_REASON_MINOR_RECONFIG.0
    | SHTDN_REASON_FLAG_PLANNED.0;

const _: () = assert!(REASON_PLANNED_RECONFIGURATION == 0x8002_0004);

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid kernel handle owned exclusively by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Asks Windows to restart now, as a planned reconfiguration (`0x80020004`).
/// Programs are asked to close gracefully (not forced), and Windows refuses if other users are signed in.
pub fn restart_windows_now() -> PlatformResult<()> {
    enable_shutdown_privilege()?;

    // SAFETY: `InitiateShutdownW` with null machine/message, 0 grace period, `SHUTDOWN_RESTART`,
    // and planned reconfiguration reason asks the local OS to restart gracefully.
    let error = unsafe {
        InitiateShutdownW(
            PCWSTR::null(),
            PCWSTR::null(),
            0,
            SHUTDOWN_RESTART,
            SHUTDOWN_REASON(REASON_PLANNED_RECONFIGURATION),
        )
    };
    if error != ERROR_SUCCESS.0 {
        return Err(PlatformError::other(format!(
            "Windows didn't accept the restart request (error {error})."
        )));
    }
    Ok(())
}

/// Guidance shown to the user when [`restart_windows_now`] fails.
pub fn restart_advice(err: &PlatformError) -> &'static str {
    match err {
        PlatformError::PermissionDenied(_) => "Ask whoever manages this PC to restart it.",
        _ => "Restart it from the Start menu.",
    }
}

/// Guidance shown for a raw Win32 error code from [`restart_windows_now`].
pub const fn restart_advice_for_code(win32_error: u32) -> &'static str {
    if win32_error == ERROR_NOT_ALL_ASSIGNED.0 {
        "Ask whoever manages this PC to restart it."
    } else {
        "Restart it from the Start menu."
    }
}

fn enable_shutdown_privilege() -> PlatformResult<()> {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle that does not need to be closed;
    // `OpenProcessToken` writes a newly opened token handle into `&mut token`.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .map_err(|e| PlatformError::other(format!("Can't open the process token: {e}")))?;
    let _token_guard = HandleGuard(token);

    let mut luid = LUID::default();
    // SAFETY: `SE_SHUTDOWN_NAME` is a valid static NUL-terminated UTF-16 privilege name.
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid) }
        .map_err(|e| PlatformError::other(format!("Can't look up the shutdown privilege: {e}")))?;

    let enable = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };

    // SAFETY: `token` is open with `TOKEN_ADJUST_PRIVILEGES` and `enable` is a valid 1-entry
    // `TOKEN_PRIVILEGES` struct.
    unsafe { AdjustTokenPrivileges(token, false, Some(&enable), 0, None, None) }
        .map_err(|e| PlatformError::other(format!("Can't turn on the shutdown privilege: {e}")))?;

    // `AdjustTokenPrivileges` returns TRUE even when `ERROR_NOT_ALL_ASSIGNED` occurred.
    // SAFETY: `GetLastError` reads the calling thread's last Win32 error set by `AdjustTokenPrivileges`.
    if unsafe { GetLastError() } == ERROR_NOT_ALL_ASSIGNED {
        return Err(PlatformError::permission_denied(
            "This account isn't allowed to restart Windows.",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_constant_and_advice_match_spec() {
        assert_eq!(REASON_PLANNED_RECONFIGURATION, 0x8002_0004);
        assert_eq!(
            restart_advice(&PlatformError::permission_denied("denied")),
            "Ask whoever manages this PC to restart it."
        );
        assert_eq!(
            restart_advice(&PlatformError::other("busy")),
            "Restart it from the Start menu."
        );
        assert_eq!(
            restart_advice_for_code(ERROR_NOT_ALL_ASSIGNED.0),
            "Ask whoever manages this PC to restart it."
        );
        assert_eq!(
            restart_advice_for_code(1190),
            "Restart it from the Start menu."
        );
    }
}
