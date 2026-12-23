//! Remote Desktop Services console session reader (`WindowsConsoleUser`) and elevated
//! other-account detection (`other_account_for_current_process`).
//! Faithful Rust port of `WindowsConsoleUser.cs` and `WindowsAccounts.cs`.

use std::ffi::c_void;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, LookupAccountSidW, PSID, SID_NAME_USE, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS,
    WTS_SESSION_INFOW, WTSDomainName, WTSEnumerateSessionsW, WTSFreeMemory,
    WTSGetActiveConsoleSessionId, WTSListen, WTSQuerySessionInformationW, WTSUserName,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows_core::{PCWSTR, PWSTR};
use zeroframe_core::platform::{ConsoleUser, OtherAccount, PlatformError, PlatformResult};

const NO_CONSOLE_SESSION: u32 = 0xFFFF_FFFF;

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid kernel handle owned exclusively by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct WtsMemoryGuard(*mut c_void);

impl Drop for WtsMemoryGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `WTSQuerySessionInformationW` or
            // `WTSEnumerateSessionsW` and must be freed via `WTSFreeMemory`.
            unsafe {
                WTSFreeMemory(self.0);
            }
        }
    }
}

struct LocalFreeGuard(*mut c_void);

impl Drop for LocalFreeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertSidToStringSidW` or
            // `ConvertStringSidToSidW` and must be freed with `LocalFree`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

/// Reads the console session and signed-in sessions through Remote Desktop Services (`wtsapi32`).
/// Never enumerates processes and never calls `WTSQueryUserToken`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsConsoleUser;

impl WindowsConsoleUser {
    pub const fn new() -> Self {
        Self
    }
}

impl ConsoleUser for WindowsConsoleUser {
    fn console_session_id(&self) -> PlatformResult<Option<u32>> {
        // SAFETY: `WTSGetActiveConsoleSessionId` takes no parameters and returns `0xFFFFFFFF`
        // when no session is attached to the physical console.
        let id = unsafe { WTSGetActiveConsoleSessionId() };
        Ok((id != NO_CONSOLE_SESSION).then_some(id))
    }

    fn user_sid(&self, session_id: u32) -> PlatformResult<Option<String>> {
        let Some(user) = query_session_string(session_id, WTSUserName) else {
            return Ok(None);
        };
        if user.is_empty() {
            return Ok(None);
        }
        let domain = query_session_string(session_id, WTSDomainName);
        let account = match domain {
            Some(ref d) if !d.is_empty() => format!("{d}\\{user}"),
            _ => user,
        };
        Ok(account_name_to_sid(&account))
    }

    fn signed_in_sessions(&self) -> PlatformResult<Vec<u32>> {
        let mut sessions_ptr: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: `WTS_CURRENT_SERVER_HANDLE`, reserved = 0, version = 1 per Win32 docs.
        // The returned array is freed by `_guard` via `WTSFreeMemory`.
        unsafe {
            WTSEnumerateSessionsW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                0,
                1,
                &mut sessions_ptr,
                &mut count,
            )
        }
        .map_err(|e| {
            PlatformError::other(format!("Can't list the sessions signed in to Windows: {e}"))
        })?;
        let _guard = WtsMemoryGuard(sessions_ptr.cast::<c_void>());

        if sessions_ptr.is_null() || count == 0 {
            return Ok(Vec::new());
        }

        // SAFETY: `WTSEnumerateSessionsW` succeeded and populated `count` contiguous
        // `WTS_SESSION_INFOW` entries at `sessions_ptr`, valid until `_guard` drops.
        let sessions = unsafe { std::slice::from_raw_parts(sessions_ptr, count as usize) };
        let mut signed_in_ids = Vec::new();
        for session in sessions {
            if session.SessionId != 0
                && session.State != WTSListen
                && signed_in(
                    session.SessionId,
                    session.State,
                    query_session_string(session.SessionId, WTSUserName).as_deref(),
                )
            {
                signed_in_ids.push(session.SessionId);
            }
        }
        Ok(signed_in_ids)
    }
}

/// Whether a session has a signed-in user (including disconnected/locked sessions).
/// Session 0 (services), listener sessions (`WTSListen`), and sign-in screens (no user) never count.
pub fn signed_in(session_id: u32, state: WTS_CONNECTSTATE_CLASS, user: Option<&str>) -> bool {
    session_id != 0 && state != WTSListen && user.is_some_and(|u| !u.is_empty())
}

/// Detects whether this process runs as another account than the user signed in to its session.
/// Returns `None` if both SIDs match or if Windows cannot map the session account.
pub fn other_account_for_current_process() -> Option<OtherAccount> {
    let process_sid = current_process_user_sid()?;
    let process_name = current_process_user_name().unwrap_or_else(|| process_sid.clone());

    let mut session_id = 0u32;
    // SAFETY: `GetCurrentProcessId` takes no parameters and always succeeds.
    let pid = unsafe { GetCurrentProcessId() };
    // SAFETY: `ProcessIdToSessionId` writes this process's session ID into `&mut session_id`.
    if unsafe { ProcessIdToSessionId(pid, &mut session_id) }.is_err() {
        return None;
    }

    let console = WindowsConsoleUser::new();
    let session_sid = console.user_sid(session_id).ok().flatten()?;
    let session_name = sid_to_account_name(&session_sid).unwrap_or_else(|| session_sid.clone());
    OtherAccount::find(
        &process_sid,
        &process_name,
        Some(&session_sid),
        Some(&session_name),
    )
}

/// String SID (e.g. `"S-1-5-21-..."`) of the current process token's user.
pub fn current_process_user_sid() -> Option<String> {
    let buf = read_current_token_user()?;
    // SAFETY: `buf` is 8-byte aligned and holds a valid `TOKEN_USER` filled by `GetTokenInformation`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    sid_to_string(sid)
}

/// Account name (`"DOMAIN\\User"` or `"User"`) of the current process token's user.
pub fn current_process_user_name() -> Option<String> {
    let buf = read_current_token_user()?;
    // SAFETY: `buf` is 8-byte aligned and holds a valid `TOKEN_USER` filled by `GetTokenInformation`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    lookup_account_by_psid(sid)
}

/// Translates a string SID (`"S-1-5-21-..."`) into `"DOMAIN\\User"` (or `"User"` if no domain).
pub fn sid_to_account_name(sid_str: &str) -> Option<String> {
    let wide = to_wide_z(sid_str);
    let mut psid = PSID::default();
    // SAFETY: `wide` is NUL-terminated UTF-16; `ConvertStringSidToSidW` allocates a SID freed
    // with `LocalFree` via `_guard`.
    unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut psid) }.ok()?;
    let _guard = LocalFreeGuard(psid.0);
    lookup_account_by_psid(psid)
}

fn query_session_string(session_id: u32, info_class: WTS_INFO_CLASS) -> Option<String> {
    let mut buffer = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: `WTS_CURRENT_SERVER_HANDLE` queries the local machine; `buffer` is always freed
    // via `WTSFreeMemory` when non-null.
    unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            info_class,
            &mut buffer,
            &mut bytes,
        )
    }
    .ok()?;
    let _guard = WtsMemoryGuard(buffer.as_ptr().cast::<c_void>());

    if buffer.is_null() {
        return None;
    }

    // SAFETY: `WTSQuerySessionInformationW` returns a NUL-terminated UTF-16 string in `buffer`
    // of length `bytes` bytes, valid until `_guard` drops.
    let slice = unsafe { std::slice::from_raw_parts(buffer.as_ptr(), (bytes as usize) / 2) };
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    Some(String::from_utf16_lossy(&slice[..end]))
}

fn account_name_to_sid(account: &str) -> Option<String> {
    let wide = to_wide_z(account);
    let mut sid_len = 0u32;
    let mut domain_len = 0u32;
    let mut use_kind = SID_NAME_USE::default();

    // SAFETY: First call with `None` buffers queries the required SID and domain buffer sizes.
    let first = unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            None,
            &mut sid_len,
            None,
            &mut domain_len,
            &mut use_kind,
        )
    };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return None;
    }
    if sid_len == 0 {
        return None;
    }

    let sid_words = (sid_len as usize).div_ceil(std::mem::size_of::<u64>());
    let mut sid_buf = vec![0u64; sid_words];
    let mut sid_cap = u32::try_from(sid_words * std::mem::size_of::<u64>()).ok()?;
    let mut domain_buf = vec![0u16; domain_len.max(1) as usize];
    let psid = PSID(sid_buf.as_mut_ptr().cast::<c_void>());
    // SAFETY: `sid_buf` is 8-byte aligned with `sid_cap >= sid_len` bytes and `domain_buf` has
    // `domain_len` UTF-16 code units.
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            Some(psid),
            &mut sid_cap,
            Some(PWSTR(domain_buf.as_mut_ptr())),
            &mut domain_len,
            &mut use_kind,
        )
    }
    .ok()?;

    sid_to_string(psid)
}

fn sid_to_string(psid: PSID) -> Option<String> {
    let mut string_sid = PWSTR::null();
    // SAFETY: `psid` is a valid SID pointer; `ConvertSidToStringSidW` allocates a NUL-terminated
    // UTF-16 string freed via `LocalFree` by `_guard`.
    unsafe { ConvertSidToStringSidW(psid, &mut string_sid) }.ok()?;
    let _guard = LocalFreeGuard(string_sid.as_ptr().cast::<c_void>());
    if string_sid.is_null() {
        return None;
    }
    // SAFETY: `string_sid` is a valid NUL-terminated UTF-16 string until `_guard` drops.
    unsafe { string_sid.to_string().ok() }
}

fn lookup_account_by_psid(psid: PSID) -> Option<String> {
    let mut name_len = 0u32;
    let mut domain_len = 0u32;
    let mut use_kind = SID_NAME_USE::default();

    // SAFETY: First call queries required lengths for name and referenced domain.
    let first = unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            psid,
            None,
            &mut name_len,
            None,
            &mut domain_len,
            &mut use_kind,
        )
    };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return None;
    }
    if name_len == 0 {
        return None;
    }

    let mut name_buf = vec![0u16; name_len as usize];
    let mut domain_buf = vec![0u16; domain_len.max(1) as usize];
    // SAFETY: `name_buf` and `domain_buf` have the required UTF-16 capacities.
    unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            psid,
            Some(PWSTR(name_buf.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain_buf.as_mut_ptr())),
            &mut domain_len,
            &mut use_kind,
        )
    }
    .ok()?;

    let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
    let domain = String::from_utf16_lossy(&domain_buf[..domain_len as usize]);
    if domain.is_empty() {
        Some(name)
    } else {
        Some(format!("{domain}\\{name}"))
    }
}

fn read_current_token_user() -> Option<Vec<u64>> {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `OpenProcessToken` writes a handle
    // closed by `_guard`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    let _guard = HandleGuard(token);

    let mut needed = 0u32;
    // SAFETY: Passing `None` queries the required buffer size for `TokenUser`.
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
    // SAFETY: `buf` is 8-byte aligned and large enough for `needed` bytes.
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

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::RemoteDesktop::{WTSActive, WTSDisconnected};

    #[test]
    fn signed_in_filters_session_zero_listener_and_empty_user() {
        assert!(!signed_in(0, WTSActive, Some("SYSTEM")));
        assert!(!signed_in(1, WTSListen, Some("alice")));
        assert!(!signed_in(1, WTSActive, None));
        assert!(!signed_in(1, WTSActive, Some("")));
        assert!(signed_in(1, WTSActive, Some("alice")));
        assert!(signed_in(2, WTSDisconnected, Some("bob")));
    }

    #[test]
    fn current_process_user_sid_and_name_round_trip() {
        let sid = current_process_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"));
        let name = current_process_user_name().unwrap();
        assert!(!name.is_empty());
        assert_eq!(sid_to_account_name(&sid).as_deref(), Some(name.as_str()));
    }
}
