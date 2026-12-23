//! Read-only MDM enrollment, Microsoft Entra join, and AD domain join detection.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsManagement.cs`.

use std::ffi::c_void;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Management::MobileDeviceManagementRegistration::IsDeviceRegisteredWithManagement;
use windows::Win32::NetworkManagement::NetManagement::{
    DSREG_DEVICE_JOIN, DSREG_JOIN_INFO, NETSETUP_JOIN_STATUS, NetApiBufferFree,
    NetFreeAadJoinInformation, NetGetAadJoinInformation, NetGetJoinInformation, NetSetupDomainName,
};
use windows_core::{BOOL, PCWSTR, PWSTR};
use zeroframe_core::platform::{Management, PlatformError, PlatformResult};

/// MDM enrollment (`mdmregistration`), Microsoft Entra join, and domain join (`netapi32`).
/// Reads only the boolean yes/no: never the user's UPN, tenant, domain name, or join certificate.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsManagement;

impl WindowsManagement {
    pub const fn new() -> Self {
        Self
    }
}

struct AadJoinGuard(*mut DSREG_JOIN_INFO);

impl Drop for AadJoinGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `NetGetAadJoinInformation` and must be released
            // with `NetFreeAadJoinInformation`.
            unsafe {
                NetFreeAadJoinInformation(Some(self.0));
            }
        }
    }
}

struct NetApiBufferGuard(PWSTR);

impl Drop for NetApiBufferGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `NetGetJoinInformation` and must be freed via
            // `NetApiBufferFree`.
            unsafe {
                let _ = NetApiBufferFree(Some(self.0.as_ptr().cast::<c_void>()));
            }
        }
    }
}

impl Management for WindowsManagement {
    fn enrolled_in_mdm(&self) -> PlatformResult<bool> {
        let mut registered = BOOL(0);
        // SAFETY: Passing `None` for the UPN buffer passes `cchUpn = 0, pszUpn = null`, so only
        // the boolean registration state is written to `&mut registered`.
        unsafe { IsDeviceRegisteredWithManagement(&mut registered, None) }.map_err(|e| {
            PlatformError::other(format!(
                "IsDeviceRegisteredWithManagement failed (0x{:08X}): {e}",
                e.code().0 as u32
            ))
        })?;
        Ok(registered.as_bool())
    }

    fn joined_to_entra(&self) -> PlatformResult<bool> {
        // SAFETY: `PCWSTR::null()` queries the default join state for the local machine.
        // Positive HRESULTs (including `S_FALSE` when unjoined) map to `Ok(null_mut())`.
        let info = unsafe { NetGetAadJoinInformation(PCWSTR::null()) }.map_err(|e| {
            PlatformError::other(format!(
                "NetGetAadJoinInformation failed (0x{:08X}): {e}",
                e.code().0 as u32
            ))
        })?;
        let _guard = AadJoinGuard(info);
        if info.is_null() {
            return Ok(false);
        }
        // SAFETY: `info` is non-null and initialized by `NetGetAadJoinInformation`, valid until
        // `_guard` drops.
        let join_type = unsafe { (*info).joinType };
        Ok(join_type == DSREG_DEVICE_JOIN)
    }

    fn joined_to_domain(&self) -> PlatformResult<bool> {
        let mut name = PWSTR::null();
        let mut status = NETSETUP_JOIN_STATUS(0);
        // SAFETY: `PCWSTR::null()` queries the local machine; `name` and `status` are valid out
        // pointers. `name` is always freed by `_guard` if non-null.
        let error = unsafe { NetGetJoinInformation(PCWSTR::null(), &mut name, &mut status) };
        let _guard = NetApiBufferGuard(name);
        if error != ERROR_SUCCESS.0 {
            return Err(PlatformError::other(format!(
                "Can't read whether this PC is joined to a domain (error {error})."
            )));
        }
        Ok(status == NetSetupDomainName)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_queries_succeed_read_only() {
        let mgmt = WindowsManagement::new();
        let _ = mgmt.enrolled_in_mdm().unwrap();
        let _ = mgmt.joined_to_entra().unwrap();
        let _ = mgmt.joined_to_domain().unwrap();
    }
}
