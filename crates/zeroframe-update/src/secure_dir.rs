//! Secure directory creation and verification mirroring `Zeroframe.Core/Storage/SecureDirectory.cs`.
//!
//! On Windows, directories read or replayed by elevated Zeroframe processes MUST:
//! - Resolve `%ProgramData%` exclusively via `SHGetKnownFolderPath(&FOLDERID_ProgramData, ...)`
//!   (never trusting mutable process environment variables).
//! - Be created atomically via `CreateDirectoryW` with a protected DACL (`SE_DACL_PROTECTED`)
//!   owned by `Administrators` (`O:BA`) granting `FullControl` only to `SYSTEM` and
//!   `Administrators` (plus `Users: ReadAndExecute` when `!admin_only`).
//! - Never adopt an existing directory that is a reparse point, owned by a non-admin account,
//!   has an unprotected/inherited DACL, or grants non-admin write access — instead moving it aside
//!   to `<name>.untrusted-<unique>` via handle-based `FileRenameInfo` and recreating cleanly.
//! - Create fresh, unguessable staging directories via `CreateDirectoryW` without ever reusing
//!   an existing directory.

use crate::{is_reparse_point_metadata, reject_reparse_points_along};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::BuildHasher;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

/// SDDL for admin-only directories (`SecureDirectory.PackageSecurity`):
/// Owner = Administrators, protected DACL, SYSTEM:FA (OICI), Administrators:FA (OICI).
pub(crate) const SDDL_ADMIN_ONLY: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// SDDL for shared data directories (`SecureDirectory.EnsureSecurity(writer: null)`):
/// Owner = Administrators, protected DACL, SYSTEM:FA (OICI), Administrators:FA (OICI),
/// Users: ReadAndExecute|Synchronize (`0x1200a9`, OICI).
pub(crate) const SDDL_USERS_READ: &str =
    "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

/// SDDL for swapped executables normalized after an elevated update:
/// Owner = Administrators, protected DACL, SYSTEM:FA, Administrators:FA,
/// Users: ReadAndExecute|Synchronize (`0x1200a9`) only — no Users write and no admin-only lockout.
pub(crate) const SDDL_EXE_USERS_READ: &str = "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)";

/// `FileSystemRights.ReadAndExecute | FileSystemRights.Synchronize` (`0x001200A9`).
pub(crate) const READ_ONLY_RIGHTS: u32 = 0x0012_00A9;

/// Generates 16 lowercase hex chars (64 bits) of OS-seeded entropy mixed with PID and counter.
fn unguessable_hex() -> String {
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let r1 = RandomState::new().hash_one((std::process::id(), seq, nanos));
    let r2 = RandomState::new().hash_one((r1, seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    format!("{r1:016x}{r2:08x}")
}

/// Validates that `path` has no `.` / `..` components and no reparse points on any existing ancestor.
fn reject_reparse_points_on_ancestors(path: &Path) -> Result<(), String> {
    if path
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(format!(
            "Refusing non-canonical path `{}` containing `.` or `..`.",
            path.display()
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        reject_reparse_points_along(parent).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Resolves the Windows `%ProgramData%` known folder exclusively via `SHGetKnownFolderPath`
/// (never reading the mutable `ProgramData` environment variable).
///
/// Returns `None` on non-Windows platforms or if `SHGetKnownFolderPath` fails.
pub fn program_data_dir() -> Option<PathBuf> {
    imp::program_data_dir()
}

/// Returns whether the current process token is elevated.
///
/// Fails closed (`true`) on Windows if token elevation cannot be queried.
pub(crate) fn is_process_elevated() -> bool {
    imp::is_process_elevated()
}

/// Returns `true` when `path` exists as a real (non-reparse-point) directory owned by
/// `SYSTEM` or `Administrators` with a protected DACL granting no non-admin write access.
pub(crate) fn is_locked_data_dir(path: &Path) -> bool {
    imp::is_locked_folder(path, false)
}

/// Normalizes a swapped executable's owner and protected DACL to `SDDL_EXE_USERS_READ`
/// (`SYSTEM`/`Administrators` FullControl, `Users` Read+Execute only) via handle-based
/// `SetSecurityInfo` (rejecting reparse points and hardlinks).
pub(crate) fn set_exe_users_read_dacl(path: &Path) -> Result<(), String> {
    imp::set_exe_users_read_dacl(path)
}

/// Ensures `path` exists as a secure, admin-locked directory with a protected DACL matching
/// `Zeroframe.Core/Storage/SecureDirectory.cs`.
///
/// - When `admin_only` is `true`, only `SYSTEM` and `Administrators` receive access.
/// - When `admin_only` is `false`, `Users` additionally receives `ReadAndExecute` (`0x1200a9`).
/// - If an existing entry at `path` is a reparse point or fails owner/DACL checks:
///   - When elevated, moves it aside to `<path>.untrusted-<unique>` via a handle opened with
///     `FILE_FLAG_OPEN_REPARSE_POINT` and recreates `path` cleanly with the protected DACL.
///   - When unelevated, fails closed without using it.
pub fn ensure_secure_dir(path: &Path, admin_only: bool) -> Result<(), String> {
    imp::ensure_secure_dir(path, admin_only)
}

/// Ensures a Zeroframe data directory exists cleanly for the given elevation state.
///
/// - When `elevated` is `true`, delegates to `ensure_secure_dir(path, false)` so the folder
///   has a protected DACL (`SYSTEM`/`Administrators` full control, `Users` read-only) and any
///   untrusted/reparse directory is moved aside.
/// - When `elevated` is `false`, creates `path` without requiring Administrator ownership while
///   still rejecting reparse points along `path` and verifying `path` is a real directory.
pub fn ensure_secure_data_dir(path: &Path, elevated: bool) -> Result<(), String> {
    if elevated {
        return ensure_secure_dir(path, false);
    }
    reject_reparse_points_on_ancestors(path)?;
    reject_reparse_points_along(path).map_err(|e| e.to_string())?;
    create_dir_all_no_reparse(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("Failed to inspect directory `{}` ({err}).", path.display()))?;
    if !meta.is_dir() || is_reparse_point_metadata(&meta) {
        return Err(format!(
            "Path `{}` must be a real directory (not a reparse point).",
            path.display()
        ));
    }
    Ok(())
}

/// Creates a brand-new, unguessable staging directory inside `parent` using `CreateDirectoryW`,
/// failing on collisions and NEVER reusing an existing directory.
///
/// When `elevated` is `true`, `ensure_secure_data_dir(parent, true)` is always enforced on
/// `parent` (even when `parent` already exists) before creating the admin-only staging directory.
pub fn create_secure_staging_dir(parent: &Path, elevated: bool) -> Result<PathBuf, String> {
    reject_reparse_points_on_ancestors(parent)?;

    if elevated {
        ensure_secure_data_dir(parent, true)?;
        reject_reparse_points_along(parent).map_err(|e| e.to_string())?;
    } else {
        reject_reparse_points_along(parent).map_err(|e| e.to_string())?;
        match fs::symlink_metadata(parent) {
            Ok(meta) => {
                if !meta.is_dir() || is_reparse_point_metadata(&meta) {
                    return Err(format!(
                        "Staging parent `{}` must be a real directory (not a reparse point).",
                        parent.display()
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                ensure_secure_data_dir(parent, false)?;
            }
            Err(err) => {
                return Err(format!(
                    "Failed to inspect staging parent `{}` ({err}).",
                    parent.display()
                ));
            }
        }
    }

    let pid = std::process::id();
    for _ in 0..16 {
        let token = unguessable_hex();
        let candidate = parent.join(format!("staging-{pid}-{token}"));
        match imp::try_create_staging_dir(&candidate, elevated)? {
            CreateOutcome::Created => return Ok(candidate),
            CreateOutcome::AlreadyExists => continue,
        }
    }

    Err(format!(
        "Failed to allocate a unique staging directory inside `{}`.",
        parent.display()
    ))
}

fn create_dir_all_no_reparse(path: &Path) -> Result<(), String> {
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
                            return Err(format!(
                                "Refusing reparse point at `{}`.",
                                cumulative.display()
                            ));
                        }
                        if !meta.is_dir() {
                            return Err(format!(
                                "Expected directory at `{}`, found non-directory.",
                                cumulative.display()
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&cumulative) {
                            Ok(()) => {}
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                                let meta = fs::symlink_metadata(&cumulative).map_err(|me| {
                                    format!("Failed to inspect `{}` ({me}).", cumulative.display())
                                })?;
                                if !meta.is_dir() || is_reparse_point_metadata(&meta) {
                                    return Err(format!(
                                        "Refusing unsafe existing path `{}`.",
                                        cumulative.display()
                                    ));
                                }
                            }
                            Err(e) => {
                                return Err(format!(
                                    "Failed to create directory `{}` ({e}).",
                                    cumulative.display()
                                ));
                            }
                        }
                    }
                    Err(err) => {
                        return Err(format!(
                            "Failed to inspect `{}` ({err}).",
                            cumulative.display()
                        ));
                    }
                }
            }
            Component::CurDir | Component::ParentDir => {
                return Err(format!("Refusing non-canonical path `{}`.", path.display()));
            }
        }
    }
    Ok(())
}

enum CreateOutcome {
    Created,
    AlreadyExists,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::{OsStr, OsString, c_void};
    use std::mem::{offset_of, size_of};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::null_mut;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION,
        ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL, LocalFree,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorControl,
        GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileRenameInfo,
        GetFileInformationByHandle, OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE,
        SetFileInformationByHandle, WRITE_DAC, WRITE_OWNER,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::Shell::{FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    use windows::core::{BOOL, PCWSTR};

    const ACCESS_ALLOWED_ACE_TYPE_U8: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE_U8: u8 = 1;

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalSd(PSECURITY_DESCRIPTOR);

    impl Drop for LocalSd {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0.0)));
                }
            }
        }
    }

    fn to_wide_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn str_wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn program_data_dir() -> Option<PathBuf> {
        let raw =
            unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }.ok()?;
        if raw.is_null() {
            return None;
        }
        let path = unsafe {
            let slice = raw.as_wide();
            let os = OsString::from_wide(slice);
            CoTaskMemFree(Some(raw.0.cast()));
            PathBuf::from(os)
        };
        if path.as_os_str().is_empty() {
            None
        } else {
            Some(path)
        }
    }

    pub(super) fn is_process_elevated() -> bool {
        let mut raw_token = HANDLE::default();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
        if opened.is_err() || raw_token.is_invalid() {
            // Fail closed: treat unknown elevation as elevated.
            return true;
        }
        let token = OwnedHandle(raw_token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len: u32 = 0;
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
        };
        if ok.is_err() {
            return true;
        }
        elevation.TokenIsElevated != 0
    }

    fn parse_sddl(sddl: &str) -> Result<LocalSd, String> {
        let wide = str_wide_z(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(|e| format!("Failed to parse security descriptor SDDL ({e})."))?;
        if sd.0.is_null() {
            return Err("Security descriptor conversion returned null.".into());
        }
        Ok(LocalSd(sd))
    }

    fn try_create_with_sddl(path: &Path, sddl: Option<&str>) -> Result<CreateOutcome, String> {
        let sd_guard = match sddl {
            Some(s) => Some(parse_sddl(s)?),
            None => None,
        };
        let sa = sd_guard.as_ref().map(|sd| SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0.0,
            bInheritHandle: BOOL(0),
        });
        let path_w = to_wide_z(path.as_os_str());
        let res = unsafe {
            CreateDirectoryW(
                PCWSTR(path_w.as_ptr()),
                sa.as_ref().map(|a| a as *const SECURITY_ATTRIBUTES),
            )
        };
        match res {
            Ok(()) => Ok(CreateOutcome::Created),
            Err(err) => {
                if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                    Ok(CreateOutcome::AlreadyExists)
                } else {
                    Err(format!("Couldn't make `{}` ({err}).", path.display()))
                }
            }
        }
    }

    fn is_admin_sid(sid: PSID) -> bool {
        if sid.0.is_null() {
            return false;
        }
        unsafe {
            IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
        }
    }

    /// Evaluates an in-memory security descriptor (owner + control + DACL) against
    /// `SecureDirectory.IsLocked` rules.
    pub(crate) fn is_locked_security_descriptor(
        sd: PSECURITY_DESCRIPTOR,
        owner_sid: PSID,
        dacl: *const ACL,
        admin_only: bool,
    ) -> bool {
        if sd.0.is_null() || dacl.is_null() || !is_admin_sid(owner_sid) {
            return false;
        }

        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) }.is_err() {
            return false;
        }
        if (control & SE_DACL_PROTECTED.0) == 0 {
            return false;
        }

        let mut size_info = ACL_SIZE_INFORMATION::default();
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
            if unsafe { GetAce(dacl, idx, &mut ace_ptr) }.is_err() || ace_ptr.is_null() {
                return false;
            }
            let header = unsafe { *(ace_ptr as *const ACE_HEADER) };
            match header.AceType {
                ACCESS_DENIED_ACE_TYPE_U8 => {
                    // Deny ACEs only remove permissions, matching SecureDirectory.OnlyAdminsWrite.
                    continue;
                }
                ACCESS_ALLOWED_ACE_TYPE_U8 => {
                    let ace = unsafe { &*(ace_ptr as *const ACCESS_ALLOWED_ACE) };
                    let sid = PSID((&raw const ace.SidStart) as *mut c_void);
                    if is_admin_sid(sid) {
                        continue;
                    }
                    if admin_only {
                        return false;
                    }
                    if (ace.Mask & !READ_ONLY_RIGHTS) != 0 {
                        return false;
                    }
                }
                _ => {
                    // Reject callback ACEs, compound ACEs, and any other unexpected ACE types.
                    return false;
                }
            }
        }

        true
    }

    pub(super) fn is_locked_folder(path: &Path, admin_only: bool) -> bool {
        let path_w = to_wide_z(path.as_os_str());
        let raw_handle = match unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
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
        let handle = OwnedHandle(raw_handle);

        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(handle.0, &mut info) }.is_err() {
            return false;
        }
        let attrs = info.dwFileAttributes;
        if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0
            || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return false;
        }

        let mut owner_sid = PSID::default();
        let mut dacl: *mut ACL = null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let status = unsafe {
            GetSecurityInfo(
                handle.0,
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
            return false;
        }
        let _sd_guard = LocalSd(sd);
        is_locked_security_descriptor(sd, owner_sid, dacl, admin_only)
    }

    fn move_aside(path: &Path) -> Result<(), String> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let aside_suffix = format!(".untrusted-{ts}-{}", &unguessable_hex()[..8]);
        let mut aside = OsString::from(path.as_os_str());
        aside.push(&aside_suffix);

        let path_w = to_wide_z(path.as_os_str());
        let raw_handle = unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                (DELETE | SYNCHRONIZE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|err| {
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED || code == ERROR_SHARING_VIOLATION {
                format!(
                    "`{}` was made by another account and is in use. Restart Windows, then run Zeroframe again.",
                    path.display()
                )
            } else {
                format!(
                    "`{}` was made by another account, and Zeroframe couldn't move it aside ({err}).",
                    path.display()
                )
            }
        })?;
        let handle = OwnedHandle(raw_handle);

        let aside_wide: Vec<u16> = aside.encode_wide().collect();
        let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
        let byte_len = name_offset + (aside_wide.len() + 1) * size_of::<u16>();
        let word_len = byte_len.div_ceil(size_of::<u64>());
        let mut backing = vec![0u64; word_len];
        let buf = backing.as_mut_ptr().cast::<u8>();

        unsafe {
            let info = buf.cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.ReplaceIfExists = false;
            (*info).RootDirectory = HANDLE::default();
            (*info).FileNameLength = (aside_wide.len() * size_of::<u16>()) as u32;
            let dst_chars = buf.add(name_offset).cast::<u16>();
            std::ptr::copy_nonoverlapping(aside_wide.as_ptr(), dst_chars, aside_wide.len());
            *dst_chars.add(aside_wide.len()) = 0;

            SetFileInformationByHandle(
                handle.0,
                FileRenameInfo,
                buf.cast::<c_void>(),
                byte_len as u32,
            )
        }
        .map_err(|err| {
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED || code == ERROR_SHARING_VIOLATION {
                format!(
                    "`{}` was made by another account and is in use. Restart Windows, then run Zeroframe again.",
                    path.display()
                )
            } else {
                format!(
                    "`{}` was made by another account, and Zeroframe couldn't move it aside ({err}).",
                    path.display()
                )
            }
        })
    }

    pub(super) fn ensure_secure_dir(path: &Path, admin_only: bool) -> Result<(), String> {
        reject_reparse_points_on_ancestors(path)?;
        let sddl = if admin_only {
            SDDL_ADMIN_ONLY
        } else {
            SDDL_USERS_READ
        };
        let elevated = is_process_elevated();

        if !elevated {
            if !admin_only && is_locked_folder(path, false) {
                return Ok(());
            }
            if fs::symlink_metadata(path).is_ok() {
                return Err(format!(
                    "`{}` was made by another account. Run Zeroframe as administrator, which moves it aside.",
                    path.display()
                ));
            }
            return Err(format!(
                "Creating locked directory `{}` requires administrator privileges.",
                path.display()
            ));
        }

        match try_create_with_sddl(path, Some(sddl))? {
            CreateOutcome::Created => Ok(()),
            CreateOutcome::AlreadyExists => {
                if is_locked_folder(path, admin_only) {
                    return Ok(());
                }
                move_aside(path)?;
                match try_create_with_sddl(path, Some(sddl))? {
                    CreateOutcome::Created => Ok(()),
                    CreateOutcome::AlreadyExists => Err(format!(
                        "`{}` already exists after moving aside.",
                        path.display()
                    )),
                }
            }
        }
    }

    pub(super) fn set_exe_users_read_dacl(path: &Path) -> Result<(), String> {
        let path_w = to_wide_z(path.as_os_str());
        let raw_handle = unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                (READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES).0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|err| {
            format!(
                "Failed to open swapped executable `{}` for ACL normalization ({err}).",
                path.display()
            )
        })?;
        let handle = OwnedHandle(raw_handle);

        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle.0, &mut info) }.map_err(|err| {
            format!(
                "Failed to inspect swapped executable `{}` before ACL normalization ({err}).",
                path.display()
            )
        })?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return Err(format!(
                "Refusing to normalize ACL on non-regular swapped executable `{}`.",
                path.display()
            ));
        }
        if info.nNumberOfLinks != 1 {
            return Err(format!(
                "Refusing to normalize ACL on swapped executable `{}` with {} hard links.",
                path.display(),
                info.nNumberOfLinks
            ));
        }

        let sd = parse_sddl(SDDL_EXE_USERS_READ)?;
        let mut owner_sid = PSID::default();
        let mut owner_defaulted = BOOL(0);
        unsafe { GetSecurityDescriptorOwner(sd.0, &mut owner_sid, &mut owner_defaulted) }
            .map_err(|err| format!("Failed to extract owner SID from executable SDDL ({err})."))?;

        let mut dacl_present = BOOL(0);
        let mut dacl: *mut ACL = null_mut();
        let mut dacl_defaulted = BOOL(0);
        unsafe {
            GetSecurityDescriptorDacl(sd.0, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        }
        .map_err(|err| format!("Failed to extract DACL from executable SDDL ({err})."))?;
        if !dacl_present.as_bool() || dacl.is_null() {
            return Err("Executable SDDL did not contain a valid DACL.".into());
        }

        let status = unsafe {
            SetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                Some(owner_sid),
                None,
                Some(dacl),
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Failed to normalize DACL on swapped executable `{}` (Win32 error {}).",
                path.display(),
                status.0
            ));
        }
        Ok(())
    }

    pub(super) fn try_create_staging_dir(
        path: &Path,
        elevated: bool,
    ) -> Result<CreateOutcome, String> {
        let sddl = elevated.then_some(SDDL_ADMIN_ONLY);
        try_create_with_sddl(path, sddl)
    }

    #[cfg(test)]
    pub(crate) fn validate_sddl_matches_lock(sddl: &str, admin_only: bool) -> bool {
        let Ok(sd) = parse_sddl(sddl) else {
            return false;
        };
        let mut owner = PSID::default();
        let mut owner_defaulted = BOOL(0);
        if unsafe { GetSecurityDescriptorOwner(sd.0, &mut owner, &mut owner_defaulted) }.is_err() {
            return false;
        }
        let mut dacl_present = BOOL(0);
        let mut dacl: *mut ACL = null_mut();
        let mut dacl_defaulted = BOOL(0);
        if unsafe {
            GetSecurityDescriptorDacl(sd.0, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        }
        .is_err()
            || !dacl_present.as_bool()
        {
            return false;
        }
        is_locked_security_descriptor(sd.0, owner, dacl, admin_only)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub(super) fn program_data_dir() -> Option<PathBuf> {
        None
    }

    pub(super) fn is_process_elevated() -> bool {
        false
    }

    pub(super) fn is_locked_folder(path: &Path, _admin_only: bool) -> bool {
        fs::symlink_metadata(path)
            .map(|m| m.is_dir() && !is_reparse_point_metadata(&m))
            .unwrap_or(false)
    }

    pub(super) fn ensure_secure_dir(path: &Path, _admin_only: bool) -> Result<(), String> {
        reject_reparse_points_on_ancestors(path)?;
        create_dir_all_no_reparse(path)
    }

    pub(super) fn set_exe_users_read_dacl(_path: &Path) -> Result<(), String> {
        Ok(())
    }

    pub(super) fn try_create_staging_dir(
        path: &Path,
        _elevated: bool,
    ) -> Result<CreateOutcome, String> {
        match fs::create_dir(path) {
            Ok(()) => Ok(CreateOutcome::Created),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                Ok(CreateOutcome::AlreadyExists)
            }
            Err(err) => Err(format!("Couldn't make `{}` ({err}).", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-secure-dir-{label}-{}-{}",
            std::process::id(),
            UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(windows)]
    #[test]
    fn program_data_dir_resolves_via_known_folder_not_env() {
        let pd = program_data_dir().expect("SHGetKnownFolderPath(ProgramData) should succeed");
        assert!(pd.is_absolute());
        assert!(pd.exists());
    }

    #[cfg(windows)]
    #[test]
    fn sddl_descriptors_match_lock_policy_exactly() {
        // Admin-only SDDL passes both admin_only=true and admin_only=false.
        assert!(imp::validate_sddl_matches_lock(SDDL_ADMIN_ONLY, true));
        assert!(imp::validate_sddl_matches_lock(SDDL_ADMIN_ONLY, false));

        // Users-read SDDL passes admin_only=false, rejected for admin_only=true.
        assert!(imp::validate_sddl_matches_lock(SDDL_USERS_READ, false));
        assert!(!imp::validate_sddl_matches_lock(SDDL_USERS_READ, true));

        // Swapped-executable SDDL passes admin_only=false, rejected for admin_only=true.
        assert!(imp::validate_sddl_matches_lock(SDDL_EXE_USERS_READ, false));
        assert!(!imp::validate_sddl_matches_lock(SDDL_EXE_USERS_READ, true));

        // Unprotected (inherited) DACL rejected!
        assert!(!imp::validate_sddl_matches_lock(
            "O:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            false
        ));

        // Non-admin owner (Users / Authenticated Users) rejected!
        assert!(!imp::validate_sddl_matches_lock(
            "O:BUD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            false
        ));

        // Non-admin write ACE (Users:Modify / Everyone:FullControl) rejected!
        assert!(!imp::validate_sddl_matches_lock(
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)",
            false
        ));
        assert!(!imp::validate_sddl_matches_lock(
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;WD)",
            false
        ));

        // Deny ACE on non-admin does not weaken lock.
        assert!(imp::validate_sddl_matches_lock(
            "O:BAD:P(D;OICI;FA;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)",
            false
        ));
    }

    #[test]
    fn create_secure_staging_dir_creates_distinct_unguessable_dirs() {
        let root = make_temp_dir("staging");
        let s1 = create_secure_staging_dir(&root, false).expect("staging 1");
        let s2 = create_secure_staging_dir(&root, false).expect("staging 2");
        assert_ne!(s1, s2);
        assert!(s1.is_dir());
        assert!(s2.is_dir());
        assert_eq!(s1.parent(), Some(root.as_path()));
        assert_eq!(s2.parent(), Some(root.as_path()));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn create_secure_staging_dir_enforces_lock_on_existing_parent_when_elevated() {
        let root = make_temp_dir("existing-parent-lock");
        let parent = root.join("updates");
        fs::create_dir_all(&parent).unwrap();

        if is_process_elevated() {
            // Elevated runner: existing unlocked parent must be moved aside and recreated locked.
            let staging = create_secure_staging_dir(&parent, true)
                .expect("elevated staging dir should lock existing parent");
            assert!(is_locked_data_dir(&parent));
            assert!(staging.is_dir());
            assert!(imp::is_locked_folder(&staging, true));
        } else {
            // Unelevated runner: existing unlocked parent MUST NOT be silently accepted when elevated=true.
            let err = create_secure_staging_dir(&parent, true)
                .expect_err("elevated=true must reject existing unlocked parent when unelevated");
            assert!(
                err.contains("another account") || err.contains("administrator"),
                "unexpected error: {err}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_secure_data_dir_works_unelevated_and_rejects_traversal() {
        let root = make_temp_dir("data");
        let sub = root.join("Zeroframe");
        ensure_secure_data_dir(&sub, false).expect("create unelevated data dir");
        assert!(sub.is_dir());

        let traversal = root.join("a").join("..").join("b");
        assert!(ensure_secure_data_dir(&traversal, false).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn ensure_secure_data_dir_and_staging_reject_directory_junction() {
        let root = make_temp_dir("junction");
        let real_dir = root.join("real");
        let link_dir = root.join("link");
        fs::create_dir_all(&real_dir).unwrap();

        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&real_dir)
            .status()
            .expect("invoke mklink /J");
        if !status.success() {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        assert!(ensure_secure_data_dir(&link_dir, false).is_err());
        assert!(ensure_secure_data_dir(&link_dir.join("child"), false).is_err());
        assert!(create_secure_staging_dir(&link_dir, false).is_err());

        let _ = fs::remove_dir(&link_dir);
        let _ = fs::remove_dir_all(&root);
    }
}
