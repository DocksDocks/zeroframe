//! Windows security primitives, NTFS ACL enforcement, secure storage filesystem (`WinSecureFs`),
//! admin-only registry backups (`WindowsRegistryBackups`), and handle-pinned driver package
//! folders (`driver_folders`).
//!
//! Faithful Rust port of:
//! - `Zeroframe.Core/Storage/SecureDirectory.cs`
//! - `Zeroframe.Core/Storage/SecureFile.cs`
//! - `Zeroframe.Core/Storage/LeaseOwnerFile.cs`
//! - `Zeroframe.Core/Storage/JsonChangeLog.cs` (file/lock primitives)
//! - `Zeroframe.Core/Platform/Windows/WindowsRegistryBackups.cs`
//! - `Zeroframe.Core/Platform/Windows/DriverFolders.cs`

use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::{ManuallyDrop, offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf};
use std::ptr::{self, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS,
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL,
    LocalFree, SYSTEMTIME, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorControl,
    GetTokenInformation, IsWellKnownSid, LookupAccountSidW, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SID_NAME_USE,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAG_SEQUENTIAL_SCAN, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_NONE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, FileDispositionInfoEx, FileRenameInfo,
    GetFileInformationByHandle, GetFinalPathNameByHandleW, GetFullPathNameW, OPEN_EXISTING,
    READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::{ComputerNamePhysicalNetBIOS, GetComputerNameExW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{BOOL, PCWSTR, PWSTR};

use zeroframe_core::model::time::{
    UtcTime, is_valid_batch_id, set_entropy_source, set_local_offset_source,
};
use zeroframe_core::platform::{PlatformError, PlatformResult, RegistryBackups};
use zeroframe_core::storage::sqlite_trait::{FileIdentity, HeldLockFile, LeaseFileProbe, SecureFs};

/// SDDL for admin-only directories (`SecureDirectory.PackageSecurity`):
/// Owner = Administrators, protected DACL, SYSTEM:FA (OICI), Administrators:FA (OICI).
pub const SDDL_ADMIN_ONLY: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// SDDL for admin-only files (`SecureFile.Security`):
/// Owner = Administrators, protected DACL, SYSTEM:FA, Administrators:FA.
pub const SDDL_FILE_ADMIN_ONLY: &str = "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)";

/// SDDL for shared data directories (`SecureDirectory.EnsureSecurity(writer: null)`):
/// Owner = Administrators, protected DACL, SYSTEM:FA (OICI), Administrators:FA (OICI),
/// Users: ReadAndExecute|Synchronize (`0x1200a9`, OICI).
pub const SDDL_USERS_READ: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

/// `FileSystemRights.ReadAndExecute | FileSystemRights.Synchronize` (`0x001200A9`).
const READ_ONLY_RIGHTS: u32 = 0x0012_00A9;

const ACCESS_ALLOWED_ACE_TYPE_U8: u8 = 0;
const ACCESS_DENIED_ACE_TYPE_U8: u8 = 1;

const MAXIMUM_PATH_CHARS: usize = 32_767;
const STACK_PATH_CHARS: usize = 512;
const SIDE_FILE_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(5);

// ---------------------------------------------------------------------------
// RAII Win32 handle & memory guards
// ---------------------------------------------------------------------------

pub(crate) struct OwnedHandle(HANDLE);

// SAFETY: A Win32 kernel file/token handle is an opaque OS handle that can be moved between
// threads safely (`OwnedHandle` provides exclusive ownership).
unsafe impl Send for OwnedHandle {}

impl OwnedHandle {
    fn as_raw(&self) -> HANDLE {
        self.0
    }

    fn into_file(self) -> File {
        let raw = self.0;
        let _ = ManuallyDrop::new(self);
        // SAFETY: Ownership of the valid Win32 file handle transfers to `std::fs::File`, and
        // `ManuallyDrop` prevents double-closing in `OwnedHandle::drop`.
        unsafe { File::from_raw_handle(raw.0) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `self.0` is a live kernel handle exclusively owned by `self`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

struct LocalSd(PSECURITY_DESCRIPTOR);

impl Drop for LocalSd {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // or `GetSecurityInfo` and must be freed via `LocalFree`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0)));
            }
            self.0 = PSECURITY_DESCRIPTOR::default();
        }
    }
}

struct LocalPwstr(PWSTR);

impl Drop for LocalPwstr {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertSidToStringSidW` and must be freed via
            // `LocalFree`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0.cast::<c_void>())));
            }
            self.0 = PWSTR::null();
        }
    }
}

// ---------------------------------------------------------------------------
// Process privilege, identity, CSPRNG & timezone functions
// ---------------------------------------------------------------------------

/// Registers Windows CSPRNG (`random_fill`) and timezone (`local_utc_offset_minutes`) hooks into
/// `zeroframe-core`.
pub fn register_core_hooks() {
    set_entropy_source(random_fill);
    set_local_offset_source(local_utc_offset_minutes);
}

/// Queries whether the current process token is elevated, returning any Win32 error explicitly.
pub fn is_elevated_checked() -> Result<bool, String> {
    let token = open_current_process_token()?;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: `token` is a valid `TOKEN_QUERY` handle and `elevation` is a writable output buffer.
    unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    }
    .map_err(|err| format!("GetTokenInformation(TokenElevation) failed: {err}"))?;
    Ok(elevation.TokenIsElevated != 0)
}

/// Returns whether the current process token is elevated (`false` if token query fails).
pub fn is_elevated() -> bool {
    is_elevated_checked().unwrap_or(false)
}

/// Returns whether the current process runs as `NT AUTHORITY\SYSTEM`.
pub fn is_system() -> bool {
    let Ok(buf) = query_current_token_user() else {
        return false;
    };
    let sid = token_user_sid(&buf);
    if sid.0.is_null() {
        return false;
    }
    // SAFETY: `sid` points inside `buf` for the duration of this call.
    unsafe { IsWellKnownSid(sid, WinLocalSystemSid).as_bool() }
}

/// Returns the current process user's SID string (e.g. `"S-1-5-21-..."`), or `None` on failure.
pub fn current_user_sid() -> Option<String> {
    let buf = query_current_token_user().ok()?;
    let sid = token_user_sid(&buf);
    if sid.0.is_null() {
        return None;
    }
    let mut raw = PWSTR::null();
    // SAFETY: `sid` points into `buf` and `raw` receives a `LocalAlloc`-allocated wide string.
    unsafe { ConvertSidToStringSidW(sid, &mut raw) }.ok()?;
    if raw.is_null() {
        return None;
    }
    let guard = LocalPwstr(raw);
    // SAFETY: `guard.0` is a valid NUL-terminated UTF-16 string returned by `ConvertSidToStringSidW`.
    let wide = unsafe { guard.0.as_wide() };
    Some(String::from_utf16_lossy(wide))
}

/// Returns the current process account name (without domain prefix, matching .NET `Environment.UserName`).
pub fn current_user_name() -> String {
    if let Some(name) = lookup_current_user_account_name()
        && !name.is_empty()
    {
        return name;
    }
    std::env::var("USERNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Returns the local computer's NetBIOS machine name (matching .NET `Environment.MachineName`).
pub fn machine_name() -> String {
    let mut len: u32 = 0;
    // SAFETY: First call queries required buffer length in UTF-16 code units (including NUL).
    let _ = unsafe { GetComputerNameExW(ComputerNamePhysicalNetBIOS, None, &mut len) };
    if len > 1 {
        let mut buf = vec![0u16; len as usize];
        // SAFETY: `buf` has capacity `len` UTF-16 code units.
        if unsafe {
            GetComputerNameExW(
                ComputerNamePhysicalNetBIOS,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
            )
        }
        .is_ok()
        {
            let slice = &buf[..(len as usize).min(buf.len())];
            let name = String::from_utf16_lossy(slice);
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Fills `buf` with cryptographically strong random bytes via `BCryptGenRandom`
/// (`BCRYPT_USE_SYSTEM_PREFERRED_RNG`). Compatible with `zeroframe_core::model::time::set_entropy_source`.
pub fn random_fill(buf: &mut [u8]) {
    if buf.is_empty() {
        return;
    }
    for chunk in buf.chunks_mut(u32::MAX as usize) {
        // SAFETY: `chunk` is a valid mutable byte slice; `BCRYPT_USE_SYSTEM_PREFERRED_RNG` uses
        // Windows' system-preferred CSPRNG without requiring an algorithm handle.
        let status = unsafe { BCryptGenRandom(None, chunk, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        assert!(
            status.is_ok(),
            "BCryptGenRandom(BCRYPT_USE_SYSTEM_PREFERRED_RNG) failed with NTSTATUS 0x{:08X}",
            status.0 as u32
        );
    }
}

/// Generates `byte_len` CSPRNG bytes formatted as lowercase hex (`2 * byte_len` chars).
pub fn unguessable_hex(byte_len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = vec![0u8; byte_len];
    random_fill(&mut bytes);
    let mut out = String::with_capacity(byte_len * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[repr(C)]
#[allow(non_snake_case)]
struct TimeZoneInformation {
    Bias: i32,
    StandardName: [u16; 32],
    StandardDate: SYSTEMTIME,
    StandardBias: i32,
    DaylightName: [u16; 32],
    DaylightDate: SYSTEMTIME,
    DaylightBias: i32,
}

impl Default for TimeZoneInformation {
    fn default() -> Self {
        // SAFETY: `TimeZoneInformation` consists purely of integer fields and `SYSTEMTIME`.
        unsafe { std::mem::zeroed() }
    }
}

/// Returns the local timezone's signed offset from UTC in minutes (e.g. `-300` for UTC-5, `+60`
/// for UTC+1), suitable for `zeroframe_core::model::time::set_local_offset_source`.
pub fn local_utc_offset_minutes() -> i32 {
    const TIME_ZONE_ID_UNKNOWN: u32 = 0;
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

    windows_core::link!(
        "kernel32.dll" "system" fn GetTimeZoneInformation(
            lptimezoneinformation: *mut TimeZoneInformation
        ) -> u32
    );

    let mut tzi = TimeZoneInformation::default();
    // SAFETY: `tzi` is a properly sized and aligned `TIME_ZONE_INFORMATION` struct.
    let id = unsafe { GetTimeZoneInformation(&mut tzi) };
    // Windows defines `UTC = local + bias`, whereas `Clock::offset_minutes_local` defines
    // `local = UTC + offset`, so `offset = -total_bias`.
    let bias = match id {
        TIME_ZONE_ID_STANDARD => tzi.Bias.saturating_add(tzi.StandardBias),
        TIME_ZONE_ID_DAYLIGHT => tzi.Bias.saturating_add(tzi.DaylightBias),
        TIME_ZONE_ID_UNKNOWN => tzi.Bias,
        _ => return 0,
    };
    bias.saturating_neg()
}

fn open_current_process_token() -> Result<OwnedHandle, String> {
    let mut raw = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `OpenProcessToken` writes a new token
    // handle into `raw` on success.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) }
        .map_err(|err| format!("OpenProcessToken failed: {err}"))?;
    if raw.is_invalid() {
        return Err("OpenProcessToken returned an invalid handle".to_string());
    }
    Ok(OwnedHandle(raw))
}

fn query_current_token_user() -> Result<Vec<u64>, String> {
    let token = open_current_process_token()?;
    let mut needed: u32 = 0;
    // SAFETY: Sizing query with `None` buffer writes the required byte count into `needed`.
    let _ = unsafe { GetTokenInformation(token.as_raw(), TokenUser, None, 0, &mut needed) };
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return Err("GetTokenInformation(TokenUser) returned an invalid size".to_string());
    }
    let words = (needed as usize).div_ceil(size_of::<u64>());
    let byte_len = words
        .checked_mul(size_of::<u64>())
        .and_then(|b| u32::try_from(b).ok())
        .ok_or_else(|| "GetTokenInformation(TokenUser) size overflow".to_string())?;
    let mut buf = vec![0u64; words];
    let mut written: u32 = 0;
    // SAFETY: `buf` is 8-byte aligned with `byte_len >= needed` bytes for `TOKEN_USER`.
    unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenUser,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            byte_len,
            &mut written,
        )
    }
    .map_err(|err| format!("GetTokenInformation(TokenUser) failed: {err}"))?;
    if (written as usize) < size_of::<TOKEN_USER>() {
        return Err("GetTokenInformation(TokenUser) returned a truncated buffer".to_string());
    }
    Ok(buf)
}

fn token_user_sid(buf: &[u64]) -> PSID {
    if std::mem::size_of_val(buf) < size_of::<TOKEN_USER>() {
        return PSID::default();
    }
    // SAFETY: `buf` is 8-byte aligned, populated by `GetTokenInformation(TokenUser)`, and holds at
    // least `size_of::<TOKEN_USER>()` bytes.
    let tu = unsafe { ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_USER>()) };
    tu.User.Sid
}

fn lookup_current_user_account_name() -> Option<String> {
    let buf = query_current_token_user().ok()?;
    let sid = token_user_sid(&buf);
    if sid.0.is_null() {
        return None;
    }
    let mut name_len: u32 = 0;
    let mut domain_len: u32 = 0;
    let mut use_kind = SID_NAME_USE::default();
    // SAFETY: First call queries required `name_len` and `domain_len` (including NUL).
    let _ = unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            sid,
            None,
            &mut name_len,
            None,
            &mut domain_len,
            &mut use_kind,
        )
    };
    if name_len == 0 {
        return None;
    }
    let mut name_buf = vec![0u16; name_len as usize];
    let mut domain_buf = vec![0u16; domain_len.max(1) as usize];
    // SAFETY: Both buffers are sized to the lengths reported by `LookupAccountSidW`.
    unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            sid,
            Some(PWSTR(name_buf.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain_buf.as_mut_ptr())),
            &mut domain_len,
            &mut use_kind,
        )
    }
    .ok()?;
    let slice = &name_buf[..(name_len as usize).min(name_buf.len())];
    Some(String::from_utf16_lossy(slice))
}

// ---------------------------------------------------------------------------
// Path, SDDL, ACL, and Win32 file-handle helpers
// ---------------------------------------------------------------------------

fn to_wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn str_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_win32_error() -> WIN32_ERROR {
    // SAFETY: `GetLastError` is always safe to query on the current thread.
    unsafe { GetLastError() }
}

fn io_from_win32(code: WIN32_ERROR, context: impl Into<String>) -> io::Error {
    let kind = match code {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => io::ErrorKind::NotFound,
        ERROR_ACCESS_DENIED => io::ErrorKind::PermissionDenied,
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => io::ErrorKind::AlreadyExists,
        ERROR_SHARING_VIOLATION => io::ErrorKind::WouldBlock,
        _ => io::Error::from_raw_os_error(code.0 as i32).kind(),
    };
    let os_msg = io::Error::from_raw_os_error(code.0 as i32).to_string();
    io::Error::new(kind, format!("{} ({os_msg})", context.into()))
}

fn full_path(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "path is empty"));
    }
    let wide = to_wide_z(path.as_os_str());
    let mut buf = vec![0u16; STACK_PATH_CHARS];
    // SAFETY: `wide` is NUL-terminated and `buf` is a writable UTF-16 buffer.
    let mut len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
    if len == 0 {
        return Err(io_from_win32(
            last_win32_error(),
            format!("GetFullPathNameW failed for `{}`", path.display()),
        ));
    }
    if len >= buf.len() {
        if len > MAXIMUM_PATH_CHARS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path exceeds maximum length",
            ));
        }
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now holds at least `len + 1` UTF-16 code units.
        len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
        if len == 0 || len >= buf.len() {
            return Err(io_from_win32(
                last_win32_error(),
                format!("GetFullPathNameW failed for `{}`", path.display()),
            ));
        }
    }
    let os = OsString::from_wide(&buf[..len]);
    Ok(PathBuf::from(os))
}

fn parse_sddl(sddl: &str) -> io::Result<LocalSd> {
    let wide = str_wide_z(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `wide` is NUL-terminated SDDL; `sd` receives a `LocalAlloc` descriptor.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid SDDL security descriptor: {err}"),
        )
    })?;
    if sd.0.is_null() {
        return Err(io::Error::other("SDDL conversion returned null descriptor"));
    }
    Ok(LocalSd(sd))
}

pub(crate) fn is_admin_sid(sid: PSID) -> bool {
    if sid.0.is_null() {
        return false;
    }
    // SAFETY: Caller passes a valid non-null `PSID`.
    unsafe {
        IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
    }
}

fn is_locked_security_descriptor(
    sd: PSECURITY_DESCRIPTOR,
    owner_sid: PSID,
    dacl: *const ACL,
    require_protected: bool,
    admin_only: bool,
) -> bool {
    is_locked_security_descriptor_with(
        sd,
        owner_sid,
        dacl,
        require_protected,
        admin_only,
        &is_admin_sid,
    )
}

fn is_locked_security_descriptor_with<F>(
    sd: PSECURITY_DESCRIPTOR,
    owner_sid: PSID,
    dacl: *const ACL,
    require_protected: bool,
    admin_only: bool,
    trusted_sid: &F,
) -> bool
where
    F: Fn(PSID) -> bool,
{
    if sd.0.is_null() || dacl.is_null() || !trusted_sid(owner_sid) {
        return false;
    }

    if require_protected {
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        // SAFETY: `sd` is a valid security descriptor owned by the caller.
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) }.is_err() {
            return false;
        }
        if (control & SE_DACL_PROTECTED.0) == 0 {
            return false;
        }
    }

    let mut size_info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` is a valid non-null ACL pointer inside `sd`.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok.is_err() {
        return false;
    }

    for idx in 0..size_info.AceCount {
        let mut ace_ptr: *mut c_void = null_mut();
        // SAFETY: `idx < size_info.AceCount` on a valid ACL.
        if unsafe { GetAce(dacl, idx, &mut ace_ptr) }.is_err() || ace_ptr.is_null() {
            return false;
        }
        // SAFETY: Every ACE begins with an `ACE_HEADER`.
        let header = unsafe { ace_ptr.cast::<ACE_HEADER>().read_unaligned() };
        match header.AceType {
            ACCESS_DENIED_ACE_TYPE_U8 => {
                // Deny ACEs only remove permissions, matching `SecureDirectory.OnlyAdminsWrite`.
                continue;
            }
            ACCESS_ALLOWED_ACE_TYPE_U8 => {
                if (header.AceSize as usize) < size_of::<ACCESS_ALLOWED_ACE>() {
                    return false;
                }
                // SAFETY: `AceType == ACCESS_ALLOWED_ACE_TYPE` and `AceSize >= size_of::<ACCESS_ALLOWED_ACE>()`
                // guarantee `Mask` and `SidStart` lie within the ACE; raw pointer arithmetic avoids
                // forming an `&ACCESS_ALLOWED_ACE` reference over variable-length SID bytes.
                let (mask, sid) = unsafe {
                    let mask = ptr::addr_of!((*ace_ptr.cast::<ACCESS_ALLOWED_ACE>()).Mask)
                        .read_unaligned();
                    let sid_ptr = ace_ptr
                        .cast::<u8>()
                        .add(offset_of!(ACCESS_ALLOWED_ACE, SidStart))
                        .cast::<c_void>();
                    (mask, PSID(sid_ptr))
                };
                if trusted_sid(sid) {
                    continue;
                }
                if admin_only {
                    return false;
                }
                if (mask & !READ_ONLY_RIGHTS) != 0 {
                    return false;
                }
            }
            _ => {
                // Reject callback ACEs, compound ACEs, and any other non-standard ACE types.
                return false;
            }
        }
    }

    true
}

fn check_handle_security(
    handle: HANDLE,
    require_protected: bool,
    admin_only: bool,
) -> io::Result<bool> {
    let mut owner_sid = PSID::default();
    let mut dacl: *mut ACL = null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle` is open with `READ_CONTROL`; `sd` is freed by `LocalSd`.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd),
        )
    };
    if status != ERROR_SUCCESS || sd.0.is_null() {
        return Err(io_from_win32(
            status,
            "Couldn't read who may change a file or folder of Zeroframe's",
        ));
    }
    let _sd_guard = LocalSd(sd);
    Ok(is_locked_security_descriptor(
        sd,
        owner_sid,
        dacl,
        require_protected,
        admin_only,
    ))
}

fn is_handle_admin_owned(handle: HANDLE) -> bool {
    let mut owner_sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle` is open with `READ_CONTROL`; `sd` is freed by `LocalSd`.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    if status != ERROR_SUCCESS || sd.0.is_null() {
        return false;
    }
    let _sd_guard = LocalSd(sd);
    is_admin_sid(owner_sid)
}

fn get_file_info(handle: HANDLE) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is a valid file/directory handle and `info` is a writable output struct.
    unsafe { GetFileInformationByHandle(handle, &mut info) }
        .map_err(|_| io_from_win32(last_win32_error(), "GetFileInformationByHandle failed"))?;
    Ok(info)
}

fn identity_from_info(info: &BY_HANDLE_FILE_INFORMATION) -> FileIdentity {
    FileIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        index_high: info.nFileIndexHigh,
        index_low: info.nFileIndexLow,
    }
}

fn final_path_raw(handle: HANDLE) -> io::Result<String> {
    let mut buf = vec![0u16; STACK_PATH_CHARS];
    // SAFETY: `handle` is a valid file/directory handle and `buf` is a writable UTF-16 buffer.
    let mut len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, VOLUME_NAME_DOS) } as usize;
    if len == 0 {
        return Err(io_from_win32(
            last_win32_error(),
            "GetFinalPathNameByHandleW failed",
        ));
    }
    if len >= buf.len() {
        if len > MAXIMUM_PATH_CHARS {
            return Err(unsafe_path_error());
        }
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now has capacity `len + 1` UTF-16 code units.
        len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, VOLUME_NAME_DOS) } as usize;
        if len == 0 {
            return Err(io_from_win32(
                last_win32_error(),
                "GetFinalPathNameByHandleW failed",
            ));
        }
        if len >= buf.len() {
            return Err(unsafe_path_error());
        }
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}

fn strip_extended_prefix(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}

fn long_path_name(path: &Path) -> PathBuf {
    windows_core::link!(
        "kernel32.dll" "system" fn GetLongPathNameW(
            lpszshortpath: PCWSTR,
            lpszlongpath: PWSTR,
            cchbuffer: u32
        ) -> u32
    );

    if path.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    let wide = to_wide_z(path.as_os_str());
    let mut buf = vec![0u16; STACK_PATH_CHARS];
    // SAFETY: `wide` is NUL-terminated and `buf` is a writable UTF-16 buffer of `buf.len()` code units.
    let mut len = unsafe {
        GetLongPathNameW(
            PCWSTR(wide.as_ptr()),
            PWSTR(buf.as_mut_ptr()),
            buf.len() as u32,
        )
    } as usize;
    if len == 0 {
        return path.to_path_buf();
    }
    if len >= buf.len() {
        if len > MAXIMUM_PATH_CHARS {
            return path.to_path_buf();
        }
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now holds at least `len + 1` UTF-16 code units.
        len = unsafe {
            GetLongPathNameW(
                PCWSTR(wide.as_ptr()),
                PWSTR(buf.as_mut_ptr()),
                buf.len() as u32,
            )
        } as usize;
        if len == 0 || len >= buf.len() {
            return path.to_path_buf();
        }
    }
    PathBuf::from(OsString::from_wide(&buf[..len]))
}

fn require_final_path(handle: HANDLE, expected: &Path) -> io::Result<()> {
    let resolved = final_path_raw(handle)?;
    // Expand 8.3 short aliases (e.g. `RUNNER~1` -> `runneradmin`) without traversing reparse points
    // so comparisons against `GetFinalPathNameByHandleW` match on Windows profiles with long names.
    let expected_long = long_path_name(expected);
    let expected_str = expected_long.to_string_lossy();
    let expected_trimmed = expected_str.trim_end_matches('\\');
    let resolved_trimmed = resolved.trim_end_matches('\\');

    let matches = if expected_trimmed.starts_with(r"\\?\") {
        resolved_trimmed.eq_ignore_ascii_case(expected_trimmed)
    } else if let Some(unc_rest) = expected_trimmed.strip_prefix(r"\\") {
        resolved_trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\"))
            && resolved_trimmed[8..].eq_ignore_ascii_case(unc_rest)
    } else {
        resolved_trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\"))
            && resolved_trimmed[4..].eq_ignore_ascii_case(expected_trimmed)
    };

    if !matches {
        return Err(unsafe_path_error());
    }
    Ok(())
}

fn unsafe_path_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "A protected storage path has an unsafe owner, descriptor, link or identity.",
    )
}

fn is_reparse_point_metadata(meta: &fs::Metadata) -> bool {
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn reject_reparse_points_along(path: &Path) -> io::Result<()> {
    let mut cumulative = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                cumulative.push(comp.as_os_str());
            }
            Component::Normal(part) => {
                cumulative.push(part);
                match fs::symlink_metadata(&cumulative) {
                    Ok(meta) => {
                        if is_reparse_point_metadata(&meta) {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!("Refusing reparse point at `{}`.", cumulative.display()),
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                    Err(err) => return Err(err),
                }
            }
            Component::CurDir | Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Refusing non-canonical path `{}`.", path.display()),
                ));
            }
        }
    }
    Ok(())
}

fn create_dir_all_no_reparse(path: &Path) -> io::Result<()> {
    let full = full_path(path)?;
    let mut cumulative = PathBuf::new();
    for comp in full.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => cumulative.push(comp.as_os_str()),
            Component::Normal(part) => {
                cumulative.push(part);
                match fs::symlink_metadata(&cumulative) {
                    Ok(meta) => {
                        if is_reparse_point_metadata(&meta) || !meta.is_dir() {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!(
                                    "Refusing unsafe existing path `{}`.",
                                    cumulative.display()
                                ),
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&cumulative) {
                            Ok(()) => {}
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                                let meta = fs::symlink_metadata(&cumulative)?;
                                if is_reparse_point_metadata(&meta) || !meta.is_dir() {
                                    return Err(io::Error::new(
                                        io::ErrorKind::PermissionDenied,
                                        format!(
                                            "Refusing unsafe existing path `{}`.",
                                            cumulative.display()
                                        ),
                                    ));
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
            Component::CurDir | Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Refusing non-canonical path `{}`.", path.display()),
                ));
            }
        }
    }
    Ok(())
}

enum CreateOutcome {
    Created,
    AlreadyExists,
}

fn try_create_dir_with_sddl(path: &Path, sddl: Option<&str>) -> io::Result<CreateOutcome> {
    let sd_guard = match sddl {
        Some(s) => Some(parse_sddl(s)?),
        None => None,
    };
    let sa = sd_guard.as_ref().map(|sd| SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: BOOL(0),
    });
    let wide = to_wide_z(path.as_os_str());
    // SAFETY: `wide` is NUL-terminated and `sa` (when present) points to a live `LocalSd`.
    let res = unsafe {
        CreateDirectoryW(
            PCWSTR(wide.as_ptr()),
            sa.as_ref().map(|a| a as *const SECURITY_ATTRIBUTES),
        )
    };
    match res {
        Ok(()) => Ok(CreateOutcome::Created),
        Err(_) => {
            let code = last_win32_error();
            if code == ERROR_ALREADY_EXISTS {
                Ok(CreateOutcome::AlreadyExists)
            } else {
                Err(io_from_win32(
                    code,
                    format!("Couldn't make `{}`", path.display()),
                ))
            }
        }
    }
}

fn create_new_dir(path: &Path, sddl: Option<&str>) -> io::Result<()> {
    match try_create_dir_with_sddl(path, sddl)? {
        CreateOutcome::Created => Ok(()),
        CreateOutcome::AlreadyExists => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("`{}` exists already.", path.display()),
        )),
    }
}

fn is_locked_folder(path: &Path, admin_only: bool) -> bool {
    let wide = to_wide_z(path.as_os_str());
    // SAFETY: Opening existing directory with `FILE_FLAG_OPEN_REPARSE_POINT` inspects the entry
    // itself without following symlinks or junctions.
    let raw = match unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(h) if !h.is_invalid() => h,
        _ => return false,
    };
    let handle = OwnedHandle(raw);
    let Ok(info) = get_file_info(handle.as_raw()) else {
        return false;
    };
    let attrs = info.dwFileAttributes;
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return false;
    }
    check_handle_security(handle.as_raw(), true, admin_only).unwrap_or(false)
}

fn rename_by_handle(
    handle: HANDLE,
    destination: &Path,
    replace_if_exists: bool,
) -> Result<(), WIN32_ERROR> {
    let dest_wide: Vec<u16> = destination.as_os_str().encode_wide().collect();
    let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
    let name_bytes = dest_wide
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|b| u32::try_from(b).ok())
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let byte_len = name_offset
        .checked_add(
            (dest_wide.len() + 1)
                .checked_mul(size_of::<u16>())
                .ok_or(ERROR_INVALID_PARAMETER)?,
        )
        .ok_or(ERROR_INVALID_PARAMETER)?
        .max(size_of::<FILE_RENAME_INFO>());
    let byte_len_u32 = u32::try_from(byte_len).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let word_len = byte_len.div_ceil(size_of::<u64>());
    let mut backing = vec![0u64; word_len];
    let buf = backing.as_mut_ptr().cast::<u8>();

    // SAFETY: `backing` is 8-byte aligned and sized for at least `size_of::<FILE_RENAME_INFO>()`
    // and the NUL-terminated UTF-16 destination path.
    let res = unsafe {
        let info = buf.cast::<FILE_RENAME_INFO>();
        (*info).Anonymous.ReplaceIfExists = replace_if_exists;
        (*info).RootDirectory = HANDLE::default();
        (*info).FileNameLength = name_bytes;
        let dst_chars = buf.add(name_offset).cast::<u16>();
        ptr::copy_nonoverlapping(dest_wide.as_ptr(), dst_chars, dest_wide.len());
        *dst_chars.add(dest_wide.len()) = 0;

        SetFileInformationByHandle(handle, FileRenameInfo, buf.cast::<c_void>(), byte_len_u32)
    };
    res.map_err(|_| last_win32_error())
}

fn delete_by_handle(handle: HANDLE) -> io::Result<()> {
    let disp = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: `handle` is open with `DELETE` access and `disp` is a valid `FILE_DISPOSITION_INFO`.
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&disp as *const FILE_DISPOSITION_INFO).cast::<c_void>(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(|_| io_from_win32(last_win32_error(), "FileDispositionInfo delete failed"))
}

fn move_aside(path: &Path, why: &str) -> io::Result<()> {
    let (y, mo, d, h, mi, s, _) = UtcTime::now().to_ymdhms_nanos();
    let suffix = format!(
        ".untrusted-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{}",
        unguessable_hex(4)
    );
    let mut aside = OsString::from(path.as_os_str());
    aside.push(&suffix);
    let aside_path = PathBuf::from(aside);

    let wide = to_wide_z(path.as_os_str());
    // SAFETY: Opening with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` renames the
    // link/file/folder itself without following reparse points.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (DELETE | SYNCHRONIZE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match raw {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => {
            let code = last_win32_error();
            return Err(move_aside_error(path, why, code));
        }
    };

    if let Err(code) = rename_by_handle(handle.as_raw(), &aside_path, false) {
        return Err(move_aside_error(path, why, code));
    }
    Ok(())
}

fn move_aside_error(path: &Path, why: &str, code: WIN32_ERROR) -> io::Error {
    if code == ERROR_ACCESS_DENIED || code == ERROR_SHARING_VIOLATION {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "`{}` {why} and is in use. Restart Windows, then run Zeroframe again.",
                path.display()
            ),
        )
    } else {
        let os_msg = io::Error::from_raw_os_error(code.0 as i32).to_string();
        io::Error::other(format!(
            "`{}` {why}, and Zeroframe couldn't move it aside ({os_msg}). Move it to the trash, then run Zeroframe again.",
            path.display()
        ))
    }
}

fn ensure_locked_dir(path: &Path, admin_only: bool) -> io::Result<()> {
    let full = full_path(path)?;
    if let Some(parent) = full.parent()
        && !parent.as_os_str().is_empty()
    {
        reject_reparse_points_along(parent)?;
    }

    let sddl = if admin_only {
        SDDL_ADMIN_ONLY
    } else {
        SDDL_USERS_READ
    };

    match try_create_dir_with_sddl(&full, Some(sddl))? {
        CreateOutcome::Created => Ok(()),
        CreateOutcome::AlreadyExists => {
            if is_locked_folder(&full, admin_only) {
                return Ok(());
            }
            let elevated = is_elevated_checked().map_err(io::Error::other)?;
            if !elevated {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "`{}` was made by another account. Run Zeroframe as administrator, which moves it aside.",
                        full.display()
                    ),
                ));
            }
            move_aside(&full, "was made by another account")?;
            create_new_dir(&full, Some(sddl))
        }
    }
}

/// Checks whether a database or side file is either absent or a real (non-reparse, non-directory)
/// file owned by SYSTEM/Administrators with no non-admin write access (matching
/// `SecureDirectory.IsTrustedFile`).
fn is_trusted_db_file(path: &Path) -> io::Result<(bool, bool)> {
    let full = full_path(path)?;
    let wide = to_wide_z(full.as_os_str());
    // SAFETY: `FILE_FLAG_OPEN_REPARSE_POINT` opens the entry itself so links are never followed.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match raw {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => {
            let code = last_win32_error();
            if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                return Ok((true, true));
            }
            return Ok((false, false));
        }
    };

    let info = get_file_info(handle.as_raw())?;
    let attrs = info.dwFileAttributes;
    let admin_owned = is_handle_admin_owned(handle.as_raw());
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        || info.nNumberOfLinks != 1
        || require_final_path(handle.as_raw(), &full).is_err()
    {
        return Ok((false, admin_owned));
    }
    let locked = check_handle_security(handle.as_raw(), false, false)?;
    Ok((locked, admin_owned))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirectoryTrust {
    PathOnly,
    DataDir,
    Private,
}

/// Opens a directory without `FILE_SHARE_DELETE` so it cannot be renamed or substituted while its
/// children are accessed (`SecureFile.PinDirectory`).
fn pin_directory(path: &Path, trust: DirectoryTrust) -> io::Result<OwnedHandle> {
    let full = full_path(path)?;
    let wide = to_wide_z(full.as_os_str());
    // SAFETY: No `FILE_SHARE_DELETE` pins the directory entry in place; `FILE_FLAG_OPEN_REPARSE_POINT`
    // rejects directory symlinks and junctions.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|_| {
        io_from_win32(
            last_win32_error(),
            format!("Couldn't pin directory `{}`", full.display()),
        )
    })?;
    let handle = OwnedHandle(raw);

    let info = get_file_info(handle.as_raw())?;
    let attrs = info.dwFileAttributes;
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return Err(unsafe_path_error());
    }
    require_final_path(handle.as_raw(), &full)?;

    match trust {
        DirectoryTrust::PathOnly => {}
        DirectoryTrust::DataDir => {
            if !check_handle_security(handle.as_raw(), true, false)? {
                return Err(unsafe_path_error());
            }
        }
        DirectoryTrust::Private => {
            if !check_handle_security(handle.as_raw(), true, true)? {
                return Err(unsafe_path_error());
            }
        }
    }
    Ok(handle)
}

/// Pins a changelog directory (`logs`), its parent data directory, and the data directory's parent
/// (when present) without `FILE_SHARE_DELETE` so none can be renamed or replaced while changelog
/// files are locked, opened, or rotated (`JsonChangeLog.WriteSerialized`).
fn pin_changelog_ancestors(parent: &Path, secure: bool) -> io::Result<Vec<OwnedHandle>> {
    let mut pins = Vec::with_capacity(3);
    if let Some(data_dir) = parent.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Some(data_parent) = data_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            pins.push(pin_directory(data_parent, DirectoryTrust::PathOnly)?);
        }
        let data_trust = if secure {
            DirectoryTrust::DataDir
        } else {
            DirectoryTrust::PathOnly
        };
        pins.push(pin_directory(data_dir, data_trust)?);
    }
    let log_trust = if secure {
        DirectoryTrust::Private
    } else {
        DirectoryTrust::PathOnly
    };
    pins.push(pin_directory(parent, log_trust)?);
    Ok(pins)
}

fn validate_file_handle(
    handle: HANDLE,
    expected_full: &Path,
    secure: bool,
) -> io::Result<FileIdentity> {
    let info = get_file_info(handle)?;
    let attrs = info.dwFileAttributes;
    if (attrs & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0)) != 0 {
        return Err(unsafe_path_error());
    }
    if secure && !check_handle_security(handle, true, true)? {
        return Err(unsafe_path_error());
    }
    if info.nNumberOfLinks != 1 {
        return Err(unsafe_path_error());
    }
    require_final_path(handle, expected_full)?;
    Ok(identity_from_info(&info))
}

fn create_new_exclusive_file(
    full: &Path,
    secure: bool,
) -> Result<(OwnedHandle, FileIdentity), (WIN32_ERROR, io::Error)> {
    let sd_guard = if secure {
        match parse_sddl(SDDL_FILE_ADMIN_ONLY) {
            Ok(sd) => Some(sd),
            Err(err) => return Err((ERROR_INVALID_PARAMETER, err)),
        }
    } else {
        None
    };
    let sa = sd_guard.as_ref().map(|sd| SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: BOOL(0),
    });
    let access = if secure {
        FILE_ALL_ACCESS.0
    } else {
        (FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE).0
    };
    let wide = to_wide_z(full.as_os_str());
    // SAFETY: `CREATE_NEW` with `FILE_SHARE_NONE` creates a brand-new exclusive file with the
    // protected ACL applied atomically at creation time when `secure` is true.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_NONE,
            sa.as_ref().map(|a| a as *const SECURITY_ATTRIBUTES),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match raw {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => {
            let code = last_win32_error();
            return Err((
                code,
                io_from_win32(
                    code,
                    format!(
                        "Couldn't create protected storage file `{}`",
                        full.display()
                    ),
                ),
            ));
        }
    };

    match validate_file_handle(handle.as_raw(), full, secure) {
        Ok(id) => Ok((handle, id)),
        Err(err) => {
            let _ = delete_by_handle(handle.as_raw());
            Err((ERROR_ACCESS_DENIED, err))
        }
    }
}

/// Opens an existing file exclusively (`acquire == false`: missing returns `Ok(None)`), or opens
/// / creates a stable lock file (`acquire == true`: `ERROR_SHARING_VIOLATION` returns `Ok(None)`).
fn open_secure_file(
    full: &Path,
    secure: bool,
    acquire: bool,
) -> io::Result<Option<(OwnedHandle, FileIdentity)>> {
    let mut creation_raced = false;
    let wide = to_wide_z(full.as_os_str());

    loop {
        // SAFETY: Open metadata handle with `FILE_FLAG_OPEN_REPARSE_POINT` first so we validate
        // identity and security before requesting exclusive data access.
        let meta_raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };

        let meta_handle = match meta_raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code != ERROR_FILE_NOT_FOUND {
                    return Err(io_from_win32(
                        code,
                        format!("Couldn't open protected storage `{}`", full.display()),
                    ));
                }
                if !acquire {
                    return Ok(None);
                }
                if creation_raced {
                    return Err(unsafe_path_error());
                }
                match create_new_exclusive_file(full, secure) {
                    Ok((handle, id)) => return Ok(Some((handle, id))),
                    Err((code, _))
                        if code == ERROR_ALREADY_EXISTS
                            || code == ERROR_FILE_EXISTS
                            || code == ERROR_SHARING_VIOLATION =>
                    {
                        creation_raced = true;
                        continue;
                    }
                    Err((_, err)) => return Err(err),
                }
            }
        };

        let identity = validate_file_handle(meta_handle.as_raw(), full, secure)?;
        let access = if secure {
            FILE_ALL_ACCESS.0
        } else {
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE).0
        };
        // SAFETY: Keep `meta_handle` open while acquiring the exclusive handle so any path swap
        // changes the file identity and is caught immediately below.
        let excl_raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        let excl_handle = match excl_raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if acquire && code == ERROR_SHARING_VIOLATION {
                    return Ok(None);
                }
                return Err(io_from_win32(
                    code,
                    format!("Couldn't open protected storage `{}`", full.display()),
                ));
            }
        };

        if validate_file_handle(excl_handle.as_raw(), full, secure)? != identity {
            return Err(unsafe_path_error());
        }
        return Ok(Some((excl_handle, identity)));
    }
}

// ---------------------------------------------------------------------------
// HeldLockFile & WinSecureFs
// ---------------------------------------------------------------------------

struct WinHeldLockFile {
    file: Option<File>,
    identity: FileIdentity,
    path: Option<PathBuf>,
    secure: bool,
    needs_recreate: bool,
}

impl WinHeldLockFile {
    fn new(file: File, identity: FileIdentity) -> Self {
        Self {
            file: Some(file),
            identity,
            path: None,
            secure: false,
            needs_recreate: false,
        }
    }

    fn for_lease(
        file: File,
        identity: FileIdentity,
        path: PathBuf,
        secure: bool,
        needs_recreate: bool,
    ) -> Self {
        Self {
            file: Some(file),
            identity,
            path: Some(path),
            secure,
            needs_recreate,
        }
    }

    fn file_mut(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "protected lock file handle is closed",
            )
        })
    }
}

impl HeldLockFile for WinHeldLockFile {
    fn identity(&self) -> FileIdentity {
        self.identity
    }

    fn prepare_acquisition(&mut self) -> io::Result<()> {
        if !self.needs_recreate {
            return Ok(());
        }
        let full = self.path.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "prepare_acquisition is only supported on lease owner files",
            )
        })?;
        let parent = full.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "lease owner file path must have a parent",
            )
        })?;
        let trust = if self.secure {
            DirectoryTrust::DataDir
        } else {
            DirectoryTrust::PathOnly
        };
        let _pinned_parent = pin_directory(parent, trust)?;

        let old_identity = self.identity;
        let old_file = self.file.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "lease owner file handle was already closed",
            )
        })?;
        let raw = HANDLE(old_file.as_raw_handle());
        if validate_file_handle(raw, full, self.secure)? != old_identity {
            self.file = Some(old_file);
            return Err(unsafe_path_error());
        }
        if let Err(err) = delete_by_handle(raw) {
            self.file = Some(old_file);
            return Err(err);
        }
        // Dropping the exclusive handle completes deletion so CREATE_NEW gets a fresh NTFS FileIdentity.
        drop(old_file);

        let (replacement, new_identity) =
            create_new_exclusive_file(full, self.secure).map_err(|(_, e)| e)?;
        if new_identity == old_identity {
            let _ = delete_by_handle(replacement.as_raw());
            return Err(io::Error::other(format!(
                "The change ownership file did not receive a new acquisition identity: `{}`.",
                full.display()
            )));
        }
        self.file = Some(replacement.into_file());
        self.identity = new_identity;
        self.needs_recreate = false;
        Ok(())
    }

    fn write_all_truncate(&mut self, bytes: &[u8]) -> io::Result<()> {
        let file = self.file_mut()?;
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(bytes)?;
        file.flush()
    }

    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let file = self.file_mut()?;
        file.seek(SeekFrom::Start(0))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn seek_append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let file = self.file_mut()?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(bytes)?;
        file.flush()
    }

    fn file_len(&mut self) -> io::Result<u64> {
        Ok(self.file_mut()?.metadata()?.len())
    }

    fn sync_data(&mut self) -> io::Result<()> {
        self.file_mut()?.sync_data()
    }
}

/// Windows NTFS security implementation of [`SecureFs`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSecureFs;

impl WinSecureFs {
    pub const fn new() -> Self {
        Self
    }

    /// Resolves Windows' `%ProgramData%` known folder exclusively via `SHGetKnownFolderPath`
    /// (never reading the mutable `ProgramData` environment variable).
    pub fn program_data_dir() -> io::Result<PathBuf> {
        // SAFETY: `SHGetKnownFolderPath` allocates a wide string with COM task memory that we
        // unconditionally free via `CoTaskMemFree`.
        let raw = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }
            .map_err(|err| {
                io::Error::other(format!(
                    "SHGetKnownFolderPath(FOLDERID_ProgramData) failed: {err}"
                ))
            })?;
        if raw.is_null() {
            return Err(io::Error::other(
                "SHGetKnownFolderPath(FOLDERID_ProgramData) returned null",
            ));
        }
        // SAFETY: `raw` is a non-null NUL-terminated UTF-16 string owned by us until `CoTaskMemFree`.
        let os = unsafe {
            let wide = raw.as_wide();
            let os = OsString::from_wide(wide);
            CoTaskMemFree(Some(raw.0.cast::<c_void>()));
            os
        };
        if os.is_empty() {
            return Err(io::Error::other(
                "SHGetKnownFolderPath(FOLDERID_ProgramData) returned an empty path",
            ));
        }
        Ok(PathBuf::from(os))
    }
}

impl SecureFs for WinSecureFs {
    fn default_data_dir(&self) -> io::Result<PathBuf> {
        Ok(Self::program_data_dir()?.join("Zeroframe"))
    }

    fn ensure_data_dir(&self, path: &Path, secure: bool) -> io::Result<()> {
        if secure {
            ensure_locked_dir(path, false)
        } else {
            create_dir_all_no_reparse(path)
        }
    }

    fn ensure_private_dir(&self, path: &Path, secure: bool) -> io::Result<()> {
        if secure {
            ensure_locked_dir(path, true)
        } else {
            create_dir_all_no_reparse(path)
        }
    }

    fn check_db_and_side_files(&self, db_path: &Path, secure: bool) -> io::Result<()> {
        if !secure {
            return Ok(());
        }
        let full = full_path(db_path)?;
        for suffix in SIDE_FILE_SUFFIXES {
            let mut side = OsString::from(full.as_os_str());
            side.push(suffix);
            let side_path = PathBuf::from(side);
            let (trusted, _) = is_trusted_db_file(&side_path)?;
            if !trusted {
                move_aside(&side_path, "can be changed by another account")?;
            }
        }
        let (trusted, admin_owned) = is_trusted_db_file(&full)?;
        if !trusted {
            let msg = if admin_owned {
                format!(
                    "`{}` can be changed by accounts other than Administrators; refusing to trust its undo history.",
                    full.display()
                )
            } else {
                format!(
                    "`{}` isn't owned by Administrators; refusing to trust its undo history.",
                    full.display()
                )
            };
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg));
        }
        Ok(())
    }

    fn try_open_lease_owner_file(&self, path: &Path, secure: bool) -> io::Result<LeaseFileProbe> {
        let full = full_path(path)?;
        let parent = full.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "lease owner file path must have a parent",
            )
        })?;
        let trust = if secure {
            DirectoryTrust::DataDir
        } else {
            DirectoryTrust::PathOnly
        };
        let _pinned_parent = pin_directory(parent, trust)?;
        let wide = to_wide_z(full.as_os_str());
        let excl_access = if secure {
            FILE_ALL_ACCESS.0
        } else {
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE).0
        };

        for _attempt in 0..4 {
            // SAFETY: Open metadata handle first without following reparse points.
            let existing_raw = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    None,
                )
            };

            let meta_handle = match existing_raw {
                Ok(h) if !h.is_invalid() => OwnedHandle(h),
                _ => {
                    let code = last_win32_error();
                    if code != ERROR_FILE_NOT_FOUND {
                        return Err(io_from_win32(
                            code,
                            format!(
                                "Couldn't open the change ownership file `{}`",
                                full.display()
                            ),
                        ));
                    }
                    match create_new_exclusive_file(&full, secure) {
                        Ok((handle, identity)) => {
                            return Ok(LeaseFileProbe::Acquired(Box::new(
                                WinHeldLockFile::for_lease(
                                    handle.into_file(),
                                    identity,
                                    full,
                                    secure,
                                    false,
                                ),
                            )));
                        }
                        Err((code, _))
                            if code == ERROR_ALREADY_EXISTS
                                || code == ERROR_FILE_EXISTS
                                || code == ERROR_SHARING_VIOLATION =>
                        {
                            continue;
                        }
                        Err((_, err)) => return Err(err),
                    }
                }
            };

            let existing_identity = validate_file_handle(meta_handle.as_raw(), &full, secure)?;

            // SAFETY: Keep `meta_handle` open while requesting the exclusive handle so a path swap
            // changes identity and is caught below.
            let excl_raw = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    excl_access,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    None,
                )
            };
            let excl_handle = match excl_raw {
                Ok(h) if !h.is_invalid() => OwnedHandle(h),
                _ => {
                    let code = last_win32_error();
                    if code == ERROR_SHARING_VIOLATION {
                        drop(meta_handle);
                        // Re-open metadata read-only without deleting so we observe the active
                        // holder's exact validated identity even if it just recreated the file.
                        // SAFETY: Non-reparse read-only metadata open of the held owner file.
                        let held_raw = unsafe {
                            CreateFileW(
                                PCWSTR(wide.as_ptr()),
                                (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
                                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                None,
                                OPEN_EXISTING,
                                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                                None,
                            )
                        };
                        match held_raw {
                            Ok(h) if !h.is_invalid() => {
                                let held_handle = OwnedHandle(h);
                                let held_id =
                                    validate_file_handle(held_handle.as_raw(), &full, secure)?;
                                return Ok(LeaseFileProbe::Held(held_id));
                            }
                            _ => {
                                let held_code = last_win32_error();
                                if held_code == ERROR_FILE_NOT_FOUND {
                                    continue;
                                }
                                return Err(io_from_win32(
                                    held_code,
                                    format!(
                                        "Couldn't inspect the held change ownership file `{}`",
                                        full.display()
                                    ),
                                ));
                            }
                        }
                    }
                    if code == ERROR_FILE_NOT_FOUND {
                        continue;
                    }
                    return Err(io_from_win32(
                        code,
                        format!(
                            "Couldn't open the change ownership file `{}`",
                            full.display()
                        ),
                    ));
                }
            };

            if validate_file_handle(excl_handle.as_raw(), &full, secure)? != existing_identity {
                return Err(io::Error::other(format!(
                    "The change ownership file changed identity: `{}`.",
                    full.display()
                )));
            }

            // Do NOT delete the existing file yet; `prepare_acquisition` recreates it only when
            // the SQLite transaction is ready to commit a new lease.
            return Ok(LeaseFileProbe::Acquired(Box::new(
                WinHeldLockFile::for_lease(
                    excl_handle.into_file(),
                    existing_identity,
                    full,
                    secure,
                    true,
                ),
            )));
        }

        Err(unsafe_path_error())
    }

    fn open_changelog_lock(
        &self,
        path: &Path,
        secure: bool,
        timeout: Duration,
    ) -> io::Result<Box<dyn HeldLockFile>> {
        let full = full_path(path)?;
        let parent = full.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "lock file path must have a parent",
            )
        })?;
        let _pinned = pin_changelog_ancestors(parent, secure)?;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((handle, identity)) = open_secure_file(&full, secure, true)? {
                return Ok(Box::new(WinHeldLockFile::new(handle.into_file(), identity)));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out waiting for lock: `{}`", full.display()),
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            thread::sleep(remaining.min(LOCK_RETRY_DELAY));
        }
    }

    fn open_private_append_file(
        &self,
        path: &Path,
        secure: bool,
        max_bytes: u64,
    ) -> io::Result<Box<dyn HeldLockFile>> {
        let full = full_path(path)?;
        let parent = full.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "file path must have a parent")
        })?;
        let _pinned = pin_changelog_ancestors(parent, secure)?;

        let (handle, identity) = match open_secure_file(&full, secure, false)? {
            Some(found) => found,
            None => create_new_exclusive_file(&full, secure).map_err(|(_, e)| e)?,
        };

        let mut file = handle.into_file();
        let len = file.metadata()?.len();
        if len > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "An existing diagnostic generation exceeds its byte limit ({len} > {max_bytes}): `{}`.",
                    full.display()
                ),
            ));
        }
        if len > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "A diagnostic generation has an incomplete final line: `{}`.",
                        full.display()
                    ),
                ));
            }
        }
        Ok(Box::new(WinHeldLockFile::new(file, identity)))
    }

    fn rotate_private_file(&self, current: &Path, previous: &Path, secure: bool) -> io::Result<()> {
        let curr_full = full_path(current)?;
        let prev_full = full_path(previous)?;
        let parent = curr_full.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "current path must have a parent",
            )
        })?;
        if prev_full.parent() != Some(parent) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "rotate_private_file requires current and previous in the same directory",
            ));
        }
        let _pinned = pin_changelog_ancestors(parent, secure)?;

        if let Some((prev_handle, _)) = open_secure_file(&prev_full, secure, false)? {
            delete_by_handle(prev_handle.as_raw())?;
            drop(prev_handle);
        }

        let Some((curr_handle, _)) = open_secure_file(&curr_full, secure, false)? else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("cannot rotate missing file `{}`", curr_full.display()),
            ));
        };

        rename_by_handle(curr_handle.as_raw(), &prev_full, false).map_err(|code| {
            io_from_win32(
                code,
                format!(
                    "Couldn't rotate `{}` to `{}`",
                    curr_full.display(),
                    prev_full.display()
                ),
            )
        })
    }

    fn is_elevated(&self) -> bool {
        is_elevated()
    }

    fn is_system(&self) -> bool {
        is_system()
    }

    fn current_user_sid(&self) -> Option<String> {
        current_user_sid()
    }

    fn current_user_name(&self) -> String {
        current_user_name()
    }

    fn machine_name(&self) -> String {
        machine_name()
    }

    fn process_id(&self) -> u32 {
        std::process::id()
    }
}

// ---------------------------------------------------------------------------
// WindowsRegistryBackups
// ---------------------------------------------------------------------------

/// Encodes `.reg` text as UTF-16 LE with BOM (`0xFF, 0xFE`) and CRLF (`\r\n`) line endings,
/// matching Windows `regedit` and `reg.exe` conventions.
pub fn encode_reg_utf16le(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2 + 16);
    out.extend_from_slice(&[0xFF, 0xFE]);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            for unit in "\r\n".encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        } else if ch == '\n' {
            for unit in "\r\n".encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
    }
    out
}

/// Decodes a UTF-16 LE `.reg` file (stripping the leading `0xFF, 0xFE` BOM if present).
pub fn decode_reg_utf16le(bytes: &[u8]) -> PlatformResult<String> {
    let body = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
    if !body.len().is_multiple_of(2) {
        return Err(PlatformError::invalid_data(
            "UTF-16 LE registry backup has an odd byte length.",
        ));
    }
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    String::from_utf16(&units).map_err(|err| {
        PlatformError::invalid_data(format!("Invalid UTF-16 LE in registry backup: {err}"))
    })
}

/// Admin-only `%ProgramData%\Zeroframe\backups\<batchId>` storage matching
/// `Zeroframe.Core/Platform/Windows/WindowsRegistryBackups.cs`.
#[derive(Debug, Clone)]
pub struct WindowsRegistryBackups {
    data_dir: Option<PathBuf>,
    secure: bool,
}

impl Default for WindowsRegistryBackups {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsRegistryBackups {
    /// Suffix added while writing a backup file so incomplete writes are never mistaken for valid backups.
    pub const PARTIAL_SUFFIX: &'static str = ".partial";

    /// Production constructor using `%ProgramData%\Zeroframe` (resolved lazily via `SHGetKnownFolderPath`).
    pub fn new() -> Self {
        Self {
            data_dir: None,
            secure: true,
        }
    }

    /// Isolated constructor for tests or custom roots.
    pub fn with_data_dir(data_dir: impl Into<PathBuf>, secure: bool) -> Self {
        Self {
            data_dir: Some(data_dir.into()),
            secure,
        }
    }

    fn resolve_data_dir(&self) -> PlatformResult<PathBuf> {
        match &self.data_dir {
            Some(dir) => Ok(dir.clone()),
            None => WinSecureFs.default_data_dir().map_err(PlatformError::from),
        }
    }

    fn validate_batch_id(batch_id: &str) -> PlatformResult<&str> {
        if is_valid_batch_id(batch_id) {
            Ok(batch_id)
        } else {
            Err(PlatformError::invalid_data(format!(
                "\"{batch_id}\" isn't a batch id."
            )))
        }
    }

    fn validate_file_name(file_name: &str) -> PlatformResult<&str> {
        let valid = !file_name.is_empty()
            && file_name != "."
            && file_name != ".."
            && !file_name.contains(['\\', '/', ':', '*', '?'])
            && Path::new(file_name).file_name() == Some(OsStr::new(file_name));
        if valid {
            Ok(file_name)
        } else {
            Err(PlatformError::invalid_data(format!(
                "\"{file_name}\" isn't a file name."
            )))
        }
    }

    fn folder_for(&self, batch_id: &str) -> PlatformResult<(PathBuf, PathBuf, PathBuf)> {
        let batch_id = Self::validate_batch_id(batch_id)?;
        let data_dir = self.resolve_data_dir()?;
        let root = data_dir.join("backups");
        let folder = root.join(batch_id);
        Ok((data_dir, root, folder))
    }

    fn is_plain_dir(path: &Path) -> bool {
        fs::symlink_metadata(path)
            .map(|m| m.is_dir() && !is_reparse_point_metadata(&m))
            .unwrap_or(false)
    }

    fn is_plain_file(path: &Path) -> bool {
        fs::symlink_metadata(path)
            .map(|m| m.is_file() && !is_reparse_point_metadata(&m))
            .unwrap_or(false)
    }

    fn write_partial_atomic(&self, partial: &Path, content: &[u8]) -> io::Result<File> {
        let full = full_path(partial)?;
        let (handle, _) = create_new_exclusive_file(&full, self.secure).map_err(|(_, e)| e)?;
        let mut file = handle.into_file();
        if let Err(err) = file.write_all(content).and_then(|()| file.sync_all()) {
            let _ = delete_by_handle(HANDLE(file.as_raw_handle()));
            return Err(err);
        }
        Ok(file)
    }

    fn verify_existing_secure_tree(
        &self,
        data_dir: &Path,
        root: &Path,
        folder: &Path,
    ) -> io::Result<Option<(PathBuf, PathBuf, PathBuf)>> {
        let data_full = full_path(data_dir)?;
        let root_full = full_path(root)?;
        let folder_full = full_path(folder)?;
        if self.secure {
            reject_reparse_points_along(&folder_full)?;
            match fs::symlink_metadata(&data_full) {
                Ok(_) => {
                    if !is_locked_folder(&data_full, false) {
                        return Err(unsafe_path_error());
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
            match fs::symlink_metadata(&root_full) {
                Ok(_) => {
                    if !is_locked_folder(&root_full, true) {
                        return Err(unsafe_path_error());
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
            match fs::symlink_metadata(&folder_full) {
                Ok(meta) => {
                    if !meta.is_dir() || is_reparse_point_metadata(&meta) {
                        return Err(unsafe_path_error());
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
            Ok(Some((data_full, root_full, folder_full)))
        } else if Self::is_plain_dir(&folder_full) {
            Ok(Some((data_full, root_full, folder_full)))
        } else {
            Ok(None)
        }
    }

    fn delete_plain_file_if_present(path: &Path) -> io::Result<()> {
        let wide = to_wide_z(path.as_os_str());
        // SAFETY: `FILE_FLAG_OPEN_REPARSE_POINT` opens the entry itself so symlinks are never followed.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        };
        let handle = match raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                    return Ok(());
                }
                return Err(io_from_win32(
                    code,
                    format!("Couldn't open `{}` for delete", path.display()),
                ));
            }
        };
        let info = get_file_info(handle.as_raw())?;
        if (info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0))
            != 0
        {
            return Ok(());
        }
        delete_by_handle(handle.as_raw())
    }

    fn delete_empty_plain_dir(path: &Path) -> io::Result<()> {
        let mut entries = match fs::read_dir(path) {
            Ok(it) => it,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if entries.next().is_some() {
            return Ok(());
        }
        drop(entries);

        let wide = to_wide_z(path.as_os_str());
        // SAFETY: Opens directory itself with `FILE_FLAG_OPEN_REPARSE_POINT` so junctions are never followed.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        };
        let handle = match raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                    return Ok(());
                }
                return Err(io_from_win32(
                    code,
                    format!("Couldn't open `{}` for delete", path.display()),
                ));
            }
        };
        let info = get_file_info(handle.as_raw())?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return Ok(());
        }
        delete_by_handle(handle.as_raw())
    }
}

impl RegistryBackups for WindowsRegistryBackups {
    fn write(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<String> {
        let file_name = Self::validate_file_name(file_name)?;
        let (data_dir, root, folder) = self.folder_for(batch_id)?;
        let file = folder.join(file_name);
        let partial = folder.join(format!("{file_name}{}", Self::PARTIAL_SUFFIX));

        WinSecureFs
            .ensure_data_dir(&data_dir, self.secure)
            .map_err(PlatformError::from)?;
        WinSecureFs
            .ensure_private_dir(&root, self.secure)
            .map_err(PlatformError::from)?;
        let folder_full = full_path(&folder).map_err(PlatformError::from)?;
        create_new_dir(&folder_full, self.secure.then_some(SDDL_ADMIN_ONLY))
            .map_err(PlatformError::from)?;

        let result = (|| -> io::Result<()> {
            let folder_trust = if self.secure {
                DirectoryTrust::Private
            } else {
                DirectoryTrust::PathOnly
            };
            let _pinned_folder = pin_directory(&folder_full, folder_trust)?;
            let file_full = full_path(&file)?;
            let partial_file = self.write_partial_atomic(&partial, content)?;
            if let Err(code) =
                rename_by_handle(HANDLE(partial_file.as_raw_handle()), &file_full, false)
            {
                let _ = delete_by_handle(HANDLE(partial_file.as_raw_handle()));
                return Err(io_from_win32(
                    code,
                    format!(
                        "Couldn't rename `{}` to `{}`",
                        partial.display(),
                        file.display()
                    ),
                ));
            }
            Ok(())
        })();

        if let Err(err) = result {
            let _ = Self::delete_plain_file_if_present(&partial);
            let _ = Self::delete_empty_plain_dir(&folder_full);
            return Err(PlatformError::from(err));
        }

        Ok(folder_full.to_string_lossy().into_owned())
    }

    fn find(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<String>> {
        if !is_valid_batch_id(batch_id) {
            return Ok(None);
        }
        let file_name = Self::validate_file_name(file_name)?;
        let (_, _, folder) = self.folder_for(batch_id)?;
        let file = folder.join(file_name);
        if Self::is_plain_dir(&folder) && Self::is_plain_file(&file) {
            Ok(Some(folder.to_string_lossy().into_owned()))
        } else {
            Ok(None)
        }
    }

    fn read(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<Vec<u8>>> {
        let file_name = Self::validate_file_name(file_name)?;
        let (data_dir, root, folder) = self.folder_for(batch_id)?;
        let Some((_, _, folder_full)) = self
            .verify_existing_secure_tree(&data_dir, &root, &folder)
            .map_err(PlatformError::from)?
        else {
            return Ok(None);
        };

        let trust = if self.secure {
            DirectoryTrust::Private
        } else {
            DirectoryTrust::PathOnly
        };
        let _pinned_folder = pin_directory(&folder_full, trust).map_err(PlatformError::from)?;

        let file_full = full_path(&folder_full.join(file_name)).map_err(PlatformError::from)?;
        let wide = to_wide_z(file_full.as_os_str());
        // SAFETY: Open with `FILE_FLAG_OPEN_REPARSE_POINT` and `READ_CONTROL` so symlinks are
        // never followed and `validate_file_handle` can verify descriptor, link count, and path.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE).0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN,
                None,
            )
        };
        let handle = match raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                    return Ok(None);
                }
                return Err(PlatformError::from(io_from_win32(
                    code,
                    format!("Couldn't open registry backup `{}`", file_full.display()),
                )));
            }
        };
        validate_file_handle(handle.as_raw(), &file_full, self.secure)
            .map_err(PlatformError::from)?;
        let mut f = handle.into_file();
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).map_err(PlatformError::from)?;
        Ok(Some(bytes))
    }

    fn replace(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<()> {
        let file_name = Self::validate_file_name(file_name)?;
        let (data_dir, root, folder) = self.folder_for(batch_id)?;
        let data_full = full_path(&data_dir).map_err(PlatformError::from)?;
        let root_full = full_path(&root).map_err(PlatformError::from)?;
        let folder_full = full_path(&folder).map_err(PlatformError::from)?;
        let file_full = full_path(&folder_full.join(file_name)).map_err(PlatformError::from)?;
        let partial_full =
            full_path(&folder_full.join(format!("{file_name}{}", Self::PARTIAL_SUFFIX)))
                .map_err(PlatformError::from)?;

        if self.secure {
            reject_reparse_points_along(&folder_full).map_err(PlatformError::from)?;
            if !is_locked_folder(&data_full, false) || !is_locked_folder(&root_full, true) {
                return Err(PlatformError::from(unsafe_path_error()));
            }
        } else if !Self::is_plain_dir(&folder_full) {
            return Err(PlatformError::Io(format!(
                "`{}` isn't a backup Zeroframe wrote.",
                file_full.display()
            )));
        }

        let trust = if self.secure {
            DirectoryTrust::Private
        } else {
            DirectoryTrust::PathOnly
        };
        let _pinned_folder = pin_directory(&folder_full, trust).map_err(PlatformError::from)?;

        if !Self::is_plain_file(&file_full) {
            return Err(PlatformError::Io(format!(
                "`{}` isn't a backup Zeroframe wrote.",
                file_full.display()
            )));
        }
        if self.secure {
            let file_wide = to_wide_z(file_full.as_os_str());
            // SAFETY: Non-reparse metadata open validates the existing target backup before replacing.
            let target_raw = unsafe {
                CreateFileW(
                    PCWSTR(file_wide.as_ptr()),
                    (READ_CONTROL | FILE_READ_ATTRIBUTES).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    None,
                )
            }
            .map_err(|_| {
                PlatformError::from(io_from_win32(
                    last_win32_error(),
                    format!("Couldn't inspect registry backup `{}`", file_full.display()),
                ))
            })?;
            let target_handle = OwnedHandle(target_raw);
            validate_file_handle(target_handle.as_raw(), &file_full, true)
                .map_err(PlatformError::from)?;
        }

        if let Ok(meta) = fs::symlink_metadata(&partial_full) {
            if is_reparse_point_metadata(&meta) {
                return Err(PlatformError::Io(format!(
                    "`{}` is a link.",
                    partial_full.display()
                )));
            }
            Self::delete_plain_file_if_present(&partial_full).map_err(PlatformError::from)?;
        }

        let result = (|| -> io::Result<()> {
            let partial_file = self.write_partial_atomic(&partial_full, content)?;
            if let Err(code) =
                rename_by_handle(HANDLE(partial_file.as_raw_handle()), &file_full, true)
            {
                let _ = delete_by_handle(HANDLE(partial_file.as_raw_handle()));
                return Err(io_from_win32(
                    code,
                    format!(
                        "Couldn't replace `{}` with `{}`",
                        file_full.display(),
                        partial_full.display()
                    ),
                ));
            }
            Ok(())
        })();

        if let Err(err) = result {
            let _ = Self::delete_plain_file_if_present(&partial_full);
            return Err(PlatformError::from(err));
        }
        Ok(())
    }

    fn remove(&self, batch_id: &str, file_name: &str) -> PlatformResult<()> {
        let file_name = Self::validate_file_name(file_name)?;
        let (data_dir, root, folder) = self.folder_for(batch_id)?;
        let Some((_, root_full, folder_full)) = self
            .verify_existing_secure_tree(&data_dir, &root, &folder)
            .map_err(PlatformError::from)?
        else {
            return Ok(());
        };

        let trust = if self.secure {
            DirectoryTrust::Private
        } else {
            DirectoryTrust::PathOnly
        };
        let _pinned_root = pin_directory(&root_full, trust).map_err(PlatformError::from)?;
        let pinned_folder = pin_directory(&folder_full, trust).map_err(PlatformError::from)?;

        let main_file = folder_full.join(file_name);
        let partial_file = folder_full.join(format!("{file_name}{}", Self::PARTIAL_SUFFIX));
        Self::delete_plain_file_if_present(&main_file).map_err(PlatformError::from)?;
        Self::delete_plain_file_if_present(&partial_file).map_err(PlatformError::from)?;
        // Release the folder pin before attempting to remove `folder_full` while `_pinned_root` remains held.
        drop(pinned_folder);
        Self::delete_empty_plain_dir(&folder_full).map_err(PlatformError::from)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// driver_folders: handle-pinned driver package verification & deletion
// ---------------------------------------------------------------------------

/// Handle-pinned verification, streaming SHA-256 hashing, and reparse-safe tree deletion for
/// Zeroframe's driver export and Update Catalog folders (`DriverFolders.cs`).
pub mod driver_folders {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::{HashMap, HashSet};
    use zeroframe_core::platform::{PackageFile, PackageManifest};

    const HASH_CHUNK_BYTES: usize = 81_920;

    /// Handles pinned on a driver package folder, every ancestor folder up to `top`, and (when
    /// created via [`hold`]) every inner folder and file in the package. Handles are released in
    /// reverse order on drop so inner entries close before their parents.
    pub struct HeldFolder {
        folder: PathBuf,
        handles: Vec<OwnedHandle>,
        files: Vec<PackageFile>,
    }

    impl HeldFolder {
        /// The pinned driver package folder path.
        pub fn folder(&self) -> &Path {
            &self.folder
        }

        /// Every file hashed through its held handle (`empty` for [`hold_chain`] alone).
        pub fn manifest(&self) -> PackageManifest {
            PackageManifest {
                files: self.files.clone(),
            }
        }

        /// Refuses unless the held folder contains exactly `expected`'s files with matching byte
        /// counts and SHA-256 digests.
        pub fn require(&self, expected: &PackageManifest) -> PlatformResult<()> {
            for f in &expected.files {
                if !self.is_inside(&f.path) {
                    return Err(PlatformError::invalid_data(format!(
                        "{} isn't a file in {}.",
                        f.path,
                        self.folder.display()
                    )));
                }
            }

            let mut held: HashMap<String, &PackageFile> = HashMap::with_capacity(self.files.len());
            for f in &self.files {
                held.insert(f.path.to_ascii_uppercase(), f);
            }

            let mut expected_keys = HashSet::with_capacity(expected.files.len());
            for f in &expected.files {
                expected_keys.insert(f.path.to_ascii_uppercase());
            }

            if expected_keys.len() != held.len()
                || expected.files.len() != held.len()
                || expected
                    .files
                    .iter()
                    .any(|f| !held.contains_key(&f.path.to_ascii_uppercase()))
            {
                return Err(PlatformError::package_changed(format!(
                    "{} doesn't hold exactly the files Zeroframe checked, so Zeroframe doesn't give it to pnputil.",
                    self.folder.display()
                )));
            }

            for f in &expected.files {
                let now = held[&f.path.to_ascii_uppercase()];
                if now.bytes != f.bytes || !now.sha256.eq_ignore_ascii_case(&f.sha256) {
                    return Err(PlatformError::package_changed(format!(
                        "{} changed after Zeroframe checked it, so Zeroframe doesn't give it to pnputil.",
                        self.folder.join(&f.path).display()
                    )));
                }
            }
            Ok(())
        }

        fn is_inside(&self, rel: &str) -> bool {
            if rel.is_empty()
                || rel.contains([':', '*', '?'])
                || rel.starts_with(['\\', '/'])
                || rel.split(['\\', '/']).any(|seg| seg == "..")
            {
                return false;
            }
            let joined = self.folder.join(rel);
            let Ok(resolved) = full_path(&joined) else {
                return false;
            };
            let folder_prefix =
                format!("{}\\", self.folder.to_string_lossy().trim_end_matches('\\'));
            let resolved_str = resolved.to_string_lossy();
            resolved_str.len() > folder_prefix.len()
                && resolved_str[..folder_prefix.len()].eq_ignore_ascii_case(&folder_prefix)
        }
    }

    impl Drop for HeldFolder {
        fn drop(&mut self) {
            // Release in reverse order: inner files -> inner dirs -> package folder -> ancestors.
            while let Some(handle) = self.handles.pop() {
                drop(handle);
            }
        }
    }

    /// Trust predicate accepting `SYSTEM` or `Administrators` (`DriverFolders.ByAdmins`).
    pub fn by_admins(owner: PSID) -> bool {
        is_admin_sid(owner)
    }

    /// Holds `top` and every folder down to `folder` without delete sharing, verifying no entry is
    /// a reparse point, every owner passes `trusted`, and `folder`'s final path matches `folder`.
    pub fn hold_chain<F>(folder: &Path, top: &Path, trusted: F) -> io::Result<HeldFolder>
    where
        F: Fn(PSID) -> bool,
    {
        let full = full_path(folder)?;
        let root_full = full_path(top)?;
        let full_str = full.to_string_lossy();
        let root_trimmed = root_full.to_string_lossy();
        let root_trimmed = root_trimmed.trim_end_matches('\\');
        let prefix = format!(r"{root_trimmed}\");
        if full_str.len() <= prefix.len() || !full_str[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{}` isn't in `{}`.", folder.display(), top.display()),
            ));
        }

        let mut held = HeldFolder {
            folder: full.clone(),
            handles: Vec::new(),
            files: Vec::new(),
        };

        let mut current = PathBuf::from(root_trimmed);
        held.handles
            .push(open_held(&current, true, &trusted, false)?);

        let rel = &full_str[prefix.len()..];
        for seg in rel.split('\\').filter(|s| !s.is_empty()) {
            current.push(seg);
            held.handles
                .push(open_held(&current, true, &trusted, true)?);
        }

        let last = held
            .handles
            .last()
            .expect("hold_chain always opens at least root");
        let resolved = final_path_from_handle(last.as_raw())?;
        let full_clean = full_str.trim_end_matches('\\');
        let full_long = long_path_name(Path::new(full_clean));
        if !resolved
            .to_string_lossy()
            .eq_ignore_ascii_case(full_long.to_string_lossy().trim_end_matches('\\'))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{full_clean} leads somewhere else ({}), so Zeroframe doesn't give it to pnputil.",
                    resolved.display()
                ),
            ));
        }

        Ok(held)
    }

    /// Calls [`hold_chain`], then pins every subdirectory (parents before children) and every file
    /// (sharing only `FILE_SHARE_READ`) while streaming SHA-256 over each held file handle.
    pub fn hold<F>(folder: &Path, top: &Path, trusted: F) -> io::Result<HeldFolder>
    where
        F: Fn(PSID) -> bool,
    {
        let mut held = hold_chain(folder, top, &trusted)?;

        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<PathBuf> = Vec::new();
        collect_tree_entries(&held.folder, &mut dirs, &mut files)?;

        // Pin parent directories before deeper subdirectories.
        dirs.sort_by_key(|p| p.as_os_str().len());
        for dir in dirs {
            held.handles.push(open_held(&dir, true, &trusted, true)?);
        }

        let base_prefix = format!("{}\\", held.folder.to_string_lossy().trim_end_matches('\\'));
        for file in files {
            let handle = open_held(&file, false, &trusted, true)?;
            let file_str = file.to_string_lossy();
            let rel = if file_str.len() > base_prefix.len()
                && file_str[..base_prefix.len()].eq_ignore_ascii_case(&base_prefix)
            {
                &file_str[base_prefix.len()..]
            } else {
                file_str.as_ref()
            };
            let hashed = hash_handle(handle.as_raw(), rel)?;
            held.handles.push(handle);
            held.files.push(hashed);
        }

        Ok(held)
    }

    /// Streams SHA-256 directly over a held synchronous file handle from offset 0, returning a
    /// [`PackageFile`] with exact byte count and uppercase 64-char hex digest.
    pub fn hash_handle(handle: HANDLE, relative: &str) -> io::Result<PackageFile> {
        windows_core::link!(
            "kernel32.dll" "system" fn ReadFile(
                hfile: HANDLE,
                lpbuffer: *mut u8,
                nnumberofbytestoread: u32,
                lpnumberofbytesread: *mut u32,
                lpoverlapped: *mut c_void
            ) -> BOOL
        );

        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; HASH_CHUNK_BYTES];
        let mut total: i64 = 0;

        loop {
            let mut read: u32 = 0;
            // SAFETY: `handle` is a valid synchronous file handle with `FILE_READ_DATA`, `buf` is
            // writable for `buf.len()` bytes, and `lpoverlapped` is NULL.
            let ok = unsafe {
                ReadFile(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut read,
                    null_mut(),
                )
            };
            if !ok.as_bool() {
                return Err(io_from_win32(
                    last_win32_error(),
                    format!("ReadFile failed while hashing `{relative}`"),
                ));
            }
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read as usize]);
            total = total
                .checked_add(i64::from(read))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "file size overflow"))?;
        }

        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
        for b in digest {
            hex.push(HEX_UPPER[(b >> 4) as usize] as char);
            hex.push(HEX_UPPER[(b & 0x0F) as usize] as char);
        }

        Ok(PackageFile {
            path: relative.to_string(),
            bytes: total,
            sha256: hex,
        })
    }

    /// Resolves the final normalized Win32 path of `path` (without the `\\?\` prefix).
    pub fn final_path(path: &Path) -> io::Result<PathBuf> {
        let full = full_path(path)?;
        let handle = open_held(&full, true, &|_| true, false)?;
        final_path_from_handle(handle.as_raw())
    }

    /// Deletes `folder` and its contents while pinning every ancestor up to `top` so deletion
    /// never traverses a link. No-op when `folder`'s parent does not exist.
    pub fn delete<F>(folder: &Path, top: &Path, trusted: F) -> io::Result<()>
    where
        F: Fn(PSID) -> bool,
    {
        let full = full_path(folder)?;
        let parent = full.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{}` has no parent directory.", folder.display()),
            )
        })?;
        let top_full = full_path(top)?;
        let top_trimmed = top_full.to_string_lossy();
        let prefix = format!(r"{}\", top_trimmed.trim_end_matches('\\'));
        let parent_str = parent.to_string_lossy();
        if parent_str.len() <= prefix.len()
            || !parent_str[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "`{}` isn't in a folder in `{}`.",
                    folder.display(),
                    top.display()
                ),
            ));
        }
        if !parent.exists() {
            return Ok(());
        }
        let _above = hold_chain(parent, top, trusted)?;
        delete_tree(&full)
    }

    /// Deletes a file, link, or directory tree strictly via handle-based
    /// `SetFileInformationByHandle(FileDispositionInfoEx)` (POSIX delete + ignore read-only),
    /// falling back to `FileDispositionInfo` on filesystems that do not support `InfoEx`.
    /// Reparse points are deleted themselves without ever recursing into their targets.
    pub fn delete_tree(path: &Path) -> io::Result<()> {
        let wide = to_wide_z(path.as_os_str());
        // SAFETY: No `FILE_SHARE_DELETE` prevents concurrent renames while children are enumerated;
        // `FILE_FLAG_OPEN_REPARSE_POINT` guarantees links are deleted themselves, never targets.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        };
        let handle = match raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                    return Ok(());
                }
                if code == ERROR_SHARING_VIOLATION {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "Another program has `{}` open, so Zeroframe left it.",
                            path.display()
                        ),
                    ));
                }
                return Err(io_from_win32(
                    code,
                    format!("Couldn't delete `{}`", path.display()),
                ));
            }
        };

        let info = get_file_info(handle.as_raw())?;
        let attrs = info.dwFileAttributes;
        if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
            && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
        {
            let mut children = Vec::new();
            for entry in fs::read_dir(path)? {
                children.push(entry?.path());
            }
            for child in children {
                delete_tree(&child)?;
            }
        }

        let disp_ex = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0
                    | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                    | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
            ),
        };
        // SAFETY: `handle` has `DELETE` access and `disp_ex` is a valid `FILE_DISPOSITION_INFO_EX`.
        let ex_res = unsafe {
            SetFileInformationByHandle(
                handle.as_raw(),
                FileDispositionInfoEx,
                (&disp_ex as *const FILE_DISPOSITION_INFO_EX).cast::<c_void>(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        if ex_res.is_ok() {
            return Ok(());
        }

        let failure = last_win32_error();
        if failure == ERROR_INVALID_PARAMETER
            || failure == ERROR_INVALID_FUNCTION
            || failure == ERROR_NOT_SUPPORTED
        {
            let disp = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: Classic fallback for filesystems lacking POSIX delete semantics.
            if unsafe {
                SetFileInformationByHandle(
                    handle.as_raw(),
                    FileDispositionInfo,
                    (&disp as *const FILE_DISPOSITION_INFO).cast::<c_void>(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            }
            .is_ok()
            {
                return Ok(());
            }
            let fallback_err = last_win32_error();
            return Err(io_from_win32(
                fallback_err,
                format!("Couldn't delete `{}`", path.display()),
            ));
        }

        Err(io_from_win32(
            failure,
            format!("Couldn't delete `{}`", path.display()),
        ))
    }

    fn final_path_from_handle(handle: HANDLE) -> io::Result<PathBuf> {
        let raw = final_path_raw(handle)?;
        Ok(PathBuf::from(strip_extended_prefix(&raw)))
    }

    fn open_held<F>(
        path: &Path,
        folder: bool,
        trusted: &F,
        admin_only: bool,
    ) -> io::Result<OwnedHandle>
    where
        F: Fn(PSID) -> bool,
    {
        let wide = to_wide_z(path.as_os_str());
        let (access, share, flags) = if folder {
            (
                (FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            )
        } else {
            (
                (FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE).0,
                FILE_SHARE_READ,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN,
            )
        };

        // SAFETY: Opens the entry itself without following reparse points and restricts sharing so
        // held folders cannot be renamed/deleted and held files cannot be written.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                share,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        };
        let handle = match raw {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => {
                let code = last_win32_error();
                if code == ERROR_SHARING_VIOLATION {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "Another program has `{}` open, so Zeroframe doesn't give it to pnputil. Close it or restart Windows, then try again.",
                            path.display()
                        ),
                    ));
                }
                return Err(io_from_win32(
                    code,
                    format!(
                        "Couldn't open `{}`, so Zeroframe doesn't give it to pnputil",
                        path.display()
                    ),
                ));
            }
        };

        let info = get_file_info(handle.as_raw())?;
        let attrs = info.dwFileAttributes;
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "`{}` is a link; Zeroframe uses only its own copies of drivers.",
                    path.display()
                ),
            ));
        }
        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
        if is_dir != folder {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "`{}` isn't the {} Zeroframe made, so Zeroframe doesn't give it to pnputil.",
                    path.display(),
                    if folder { "folder" } else { "file" }
                ),
            ));
        }
        if !folder && info.nNumberOfLinks != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "`{}` has another hard link; Zeroframe uses only its own copies of drivers.",
                    path.display()
                ),
            ));
        }

        let mut owner_sid = PSID::default();
        let mut dacl: *mut ACL = null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `handle` has `READ_CONTROL`; `sd` is freed via `LocalSd`.
        let status = unsafe {
            GetSecurityInfo(
                handle.as_raw(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner_sid),
                None,
                Some(&mut dacl),
                None,
                Some(&mut sd),
            )
        };
        if status != ERROR_SUCCESS || sd.0.is_null() {
            return Err(io_from_win32(
                status,
                format!("Couldn't inspect permissions of `{}`", path.display()),
            ));
        }
        let _sd_guard = LocalSd(sd);
        if !trusted(owner_sid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "`{}` isn't owned by Administrators, so Zeroframe doesn't give it to pnputil.",
                    path.display()
                ),
            ));
        }
        if !is_locked_security_descriptor_with(sd, owner_sid, dacl, false, admin_only, trusted) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "`{}` can be changed by another account, so Zeroframe doesn't give it to pnputil.",
                    path.display()
                ),
            ));
        }

        Ok(handle)
    }

    fn collect_tree_entries(
        root: &Path,
        dirs: &mut Vec<PathBuf>,
        files: &mut Vec<PathBuf>,
    ) -> io::Result<()> {
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                let meta = fs::symlink_metadata(&path)?;
                if is_reparse_point_metadata(&meta) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "`{}` is a link; Zeroframe uses only its own copies of drivers.",
                            path.display()
                        ),
                    ));
                }
                if meta.is_dir() {
                    dirs.push(path.clone());
                    stack.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Security::{GetSecurityDescriptorDacl, GetSecurityDescriptorOwner};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-win-sec-{label}-{}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed),
            unguessable_hex(4)
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn validate_sddl_matches_lock(sddl: &str, require_protected: bool, admin_only: bool) -> bool {
        let Ok(sd) = parse_sddl(sddl) else {
            return false;
        };
        let mut owner = PSID::default();
        let mut owner_defaulted = BOOL(0);
        // SAFETY: `sd.0` is a valid parsed security descriptor.
        if unsafe { GetSecurityDescriptorOwner(sd.0, &mut owner, &mut owner_defaulted) }.is_err() {
            return false;
        }
        let mut dacl_present = BOOL(0);
        let mut dacl: *mut ACL = null_mut();
        let mut dacl_defaulted = BOOL(0);
        // SAFETY: `sd.0` is a valid parsed security descriptor.
        if unsafe {
            GetSecurityDescriptorDacl(sd.0, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        }
        .is_err()
            || !dacl_present.as_bool()
        {
            return false;
        }
        is_locked_security_descriptor(sd.0, owner, dacl, require_protected, admin_only)
    }

    #[test]
    fn process_identity_entropy_and_timezone_work() {
        let _ = is_elevated();
        assert!(is_elevated_checked().is_ok());
        let _ = is_system();
        let sid = current_user_sid().expect("current_user_sid should succeed");
        assert!(sid.starts_with("S-1-"), "unexpected SID: {sid}");
        assert!(!current_user_name().is_empty());
        assert!(!machine_name().is_empty());

        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        random_fill(&mut a);
        random_fill(&mut b);
        assert_ne!(a, [0u8; 32]);
        assert_ne!(a, b);

        let offset = local_utc_offset_minutes();
        assert!(
            (-720..=840).contains(&offset),
            "unexpected UTC offset minutes: {offset}"
        );

        // Verify hook signatures match zeroframe-core.
        register_core_hooks();
    }

    #[test]
    fn sddl_descriptors_match_lock_rules() {
        assert!(validate_sddl_matches_lock(SDDL_ADMIN_ONLY, true, true));
        assert!(validate_sddl_matches_lock(SDDL_ADMIN_ONLY, true, false));
        assert!(validate_sddl_matches_lock(SDDL_FILE_ADMIN_ONLY, true, true));
        assert!(validate_sddl_matches_lock(SDDL_USERS_READ, true, false));
        assert!(!validate_sddl_matches_lock(SDDL_USERS_READ, true, true));

        // Unprotected DACL rejected when protection is required, accepted when inheriting file.
        assert!(!validate_sddl_matches_lock(
            "O:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            true,
            false
        ));
        assert!(validate_sddl_matches_lock(
            "O:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            false,
            false
        ));

        // Non-admin owner or non-admin write ACE always rejected.
        assert!(!validate_sddl_matches_lock(
            "O:BUD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            true,
            false
        ));
        assert!(!validate_sddl_matches_lock(
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)",
            true,
            false
        ));
        assert!(!validate_sddl_matches_lock(
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;WD)",
            true,
            false
        ));

        // Deny ACE on non-admin does not weaken lock.
        assert!(validate_sddl_matches_lock(
            "O:BAD:P(D;OICI;FA;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)",
            true,
            false
        ));
    }

    #[test]
    fn default_data_dir_resolves_known_folder_program_data() {
        let dir = WinSecureFs
            .default_data_dir()
            .expect("default_data_dir should resolve");
        assert!(dir.is_absolute());
        assert_eq!(dir.file_name(), Some(OsStr::new("Zeroframe")));
    }

    #[test]
    fn lease_owner_file_is_exclusive_and_recreates_fresh_identity() {
        let root = temp_test_dir("lease");
        let lease_path = root.join("zeroframe.db.change-owner");

        let mut first = match WinSecureFs
            .try_open_lease_owner_file(&lease_path, false)
            .expect("first open")
        {
            LeaseFileProbe::Acquired(f) => f,
            LeaseFileProbe::Held(_) => panic!("expected Acquired on fresh path"),
        };
        first.prepare_acquisition().expect("prepare fresh");
        let first_id = first.identity();

        match WinSecureFs
            .try_open_lease_owner_file(&lease_path, false)
            .expect("probe while held")
        {
            LeaseFileProbe::Held(held_id) => assert_eq!(held_id, first_id),
            LeaseFileProbe::Acquired(_) => panic!("expected Held while first lock is open"),
        }

        drop(first);

        let mut second = match WinSecureFs
            .try_open_lease_owner_file(&lease_path, false)
            .expect("second open after drop")
        {
            LeaseFileProbe::Acquired(f) => f,
            LeaseFileProbe::Held(_) => panic!("expected Acquired after drop"),
        };
        assert_eq!(
            second.identity(),
            first_id,
            "existing owner file must not be deleted before prepare_acquisition"
        );
        second
            .prepare_acquisition()
            .expect("prepare_acquisition must recreate");
        assert_ne!(
            second.identity(),
            first_id,
            "prepare_acquisition must produce a fresh NTFS FileIdentity"
        );
        drop(second);

        driver_folders::delete_tree(&root).expect("cleanup");
    }

    #[test]
    fn changelog_lock_private_append_and_rotate_work() {
        let root = temp_test_dir("changelog");
        let lock_path = root.join(".changes-lock");
        let current = root.join("changes.jsonl");
        let previous = root.join("changes.jsonl.1");

        let lock = WinSecureFs
            .open_changelog_lock(&lock_path, false, Duration::from_millis(50))
            .expect("acquire lock");
        let err = WinSecureFs
            .open_changelog_lock(&lock_path, false, Duration::from_millis(20))
            .err()
            .expect("contended lock must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(lock);

        {
            let mut file = WinSecureFs
                .open_private_append_file(&current, false, 1024)
                .expect("open current");
            file.seek_append(b"{\"a\":1}\n").expect("append");
            file.sync_data().expect("sync");
            assert_eq!(file.file_len().unwrap(), 8);
        }

        WinSecureFs
            .rotate_private_file(&current, &previous, false)
            .expect("rotate");
        assert!(!current.exists());
        assert_eq!(fs::read(&previous).unwrap(), b"{\"a\":1}\n");

        // Incomplete trailing line is rejected.
        fs::write(&current, b"{\"partial\":true}").unwrap();
        let err = WinSecureFs
            .open_private_append_file(&current, false, 1024)
            .err()
            .expect("incomplete line must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        driver_folders::delete_tree(&root).expect("cleanup");
    }

    #[test]
    fn changelog_pins_refuse_delete_capable_handle_on_data_and_logs() {
        let root = temp_test_dir("changelog-pins");
        let data = root.join("data");
        let logs = data.join("logs");
        fs::create_dir_all(&logs).expect("create logs dir");
        let lock_path = logs.join(".changes-lock");

        for target in [&data, &logs] {
            let wide = to_wide_z(target.as_os_str());
            // SAFETY: Opens directory with DELETE access and full sharing to verify ancestor pins.
            let raw = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    DELETE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    None,
                )
            }
            .expect("open dir with DELETE");
            let _hold = OwnedHandle(raw);

            let err = WinSecureFs
                .open_changelog_lock(&lock_path, false, Duration::from_millis(20))
                .err()
                .expect("changelog lock must refuse DELETE-capable ancestor handle");
            assert_ne!(
                err.kind(),
                io::ErrorKind::TimedOut,
                "ancestor pin must fail immediately rather than time out"
            );
            let append_err = WinSecureFs
                .open_private_append_file(&logs.join("changes.jsonl"), false, 1024)
                .err()
                .expect("changelog append must refuse DELETE-capable ancestor handle");
            assert_ne!(append_err.kind(), io::ErrorKind::TimedOut);
        }

        let lock = WinSecureFs
            .open_changelog_lock(&lock_path, false, Duration::from_millis(50))
            .expect("acquire lock after releasing DELETE handles");
        drop(lock);
        driver_folders::delete_tree(&root).expect("cleanup");
    }

    #[test]
    fn registry_backups_lifecycle_and_utf16_encoding() {
        let root = temp_test_dir("regbackups");
        let backups = WindowsRegistryBackups::with_data_dir(&root, false);
        let batch_id = "20261028-142501-3fa9c27e";
        let reg_bytes = encode_reg_utf16le(
            "Windows Registry Editor Version 5.00\n\n[HKEY_CURRENT_USER\\Test]\n",
        );
        assert_eq!(&reg_bytes[..2], &[0xFF, 0xFE]);
        let decoded = decode_reg_utf16le(&reg_bytes).expect("decode utf16le");
        assert!(decoded.contains("\r\n\r\n"));

        let folder = backups
            .write(batch_id, "undo.reg", &reg_bytes)
            .expect("write");
        assert_eq!(
            backups.find(batch_id, "undo.reg").unwrap(),
            Some(folder.clone())
        );
        assert_eq!(
            backups.read(batch_id, "undo.reg").unwrap(),
            Some(reg_bytes.clone())
        );

        let updated = encode_reg_utf16le("Windows Registry Editor Version 5.00\r\n; updated\r\n");
        backups
            .replace(batch_id, "undo.reg", &updated)
            .expect("replace");
        assert_eq!(backups.read(batch_id, "undo.reg").unwrap(), Some(updated));

        backups.remove(batch_id, "undo.reg").expect("remove");
        assert_eq!(backups.find(batch_id, "undo.reg").unwrap(), None);
        assert!(
            !Path::new(&folder).exists(),
            "empty batch folder should be removed"
        );

        // Reject invalid batch id and path traversal in file name.
        assert!(backups.write("../bad", "undo.reg", b"x").is_err());
        assert!(backups.write(batch_id, "..\\undo.reg", b"x").is_err());

        driver_folders::delete_tree(&root).expect("cleanup");
    }

    #[test]
    fn driver_folders_hold_hash_require_and_delete_tree() {
        let root = temp_test_dir("drv");
        let drivers = root.join("drivers");
        let pkg = drivers.join("pkg-1");
        let sub = pkg.join("x64");
        fs::create_dir_all(&sub).unwrap();
        fs::write(pkg.join("drv.inf"), b"[Version]\r\n").unwrap();
        let sys_path = sub.join("drv.sys");
        fs::write(&sys_path, b"driver-binary").unwrap();

        // Mark one file read-only to confirm FileDispositionInfoEx ignores read-only on delete.
        let mut perms = fs::metadata(&sys_path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&sys_path, perms).unwrap();

        let resolved = driver_folders::final_path(&pkg).expect("final_path");
        assert_eq!(
            resolved.to_string_lossy().to_ascii_lowercase(),
            long_path_name(&full_path(&pkg).unwrap())
                .to_string_lossy()
                .to_ascii_lowercase()
        );

        let held = driver_folders::hold(&pkg, &root, |_| true).expect("hold");
        let manifest = held.manifest();
        assert_eq!(manifest.files.len(), 2);
        held.require(&manifest).expect("manifest matches itself");

        let mut tampered = manifest.clone();
        tampered.files[0].bytes += 1;
        assert!(matches!(
            held.require(&tampered),
            Err(PlatformError::PackageChanged(_))
        ));

        drop(held);

        driver_folders::delete(&pkg, &root, |_| true).expect("delete pkg");
        assert!(!pkg.exists());

        driver_folders::delete_tree(&root).expect("cleanup root");
        assert!(!root.exists());
    }
}
