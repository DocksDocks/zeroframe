//! CI-only elevated machine tests (all 27 `[MachineFact]` ports from `Zeroframe.Core.Tests`).
//!
//! Every test checks `machine_tests_enabled()` (`GITHUB_ACTIONS=true && ZEROFRAME_MACHINE_TESTS=1`).
//! On developer PCs, each test prints a skip notice and returns immediately without touching
//! Windows state, power schemes, or NTFS ACLs.

#![cfg(windows)]

use std::ffi::{OsStr, c_void};
use std::fs;
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, symlink_dir, symlink_file};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{self, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    CreateRestrictedToken, CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
    GetAce, GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorOwner, GetTokenInformation, ImpersonateLoggedOnUser, IsWellKnownSid,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    RevertToSelf, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE,
    TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_USER, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, CreateHardLinkW, DELETE,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    OPEN_EXISTING,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, PCWSTR, PWSTR};

use zeroframe_core::catalog::power_settings::PowerSchemes;
use zeroframe_core::engine::change_event::{
    ChangeDiagnostic, ChangeEvent, ChangeEventKind, ChangeMessage, ChangeOutcome, ChangeProcess,
    ChangeRunKind, ChangeWriteStatus,
};
use zeroframe_core::engine::registry_backup::FILE_NAME as REGISTRY_BACKUP_FILE_NAME;
use zeroframe_core::model::{BatchKind, FixedClock, Guid, UtcTime};
use zeroframe_core::platform::{DeviceDrivers, Power, RegistryBackups, StorePackage};
use zeroframe_core::storage::sqlite_trait::{FileIdentity, SecureFs};
use zeroframe_core::storage::{
    ChangeLease, JsonChangeLog, LeasePurpose, LeaseRequest, LeaseResult, OWNER_FILE_SUFFIX,
    ZeroframeDatabase,
};
use zeroframe_win::device_drivers::{WindowsDeviceDrivers, native_catalog_file};
use zeroframe_win::power::WindowsPower;
use zeroframe_win::registry::WindowsRegistry;
use zeroframe_win::security::{
    SDDL_ADMIN_ONLY, SDDL_USERS_READ, WinSecureFs, WindowsRegistryBackups, driver_folders,
    encode_reg_utf16le, is_elevated, random_fill,
};
use zeroframe_win::winsqlite3::WinSqliteBackend;

const TEST_FILE_CAP: u64 = 1_024;
const FULL_CONTROL_MASK: u32 = 0x001F_01FF;

static MACHINE_SEQ: AtomicUsize = AtomicUsize::new(0);

fn machine_tests_enabled() -> bool {
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("ZEROFRAME_MACHINE_TESTS").as_deref() == Ok("1")
    {
        true
    } else {
        println!(
            "SKIPPED: requires elevated GitHub Actions VM (GITHUB_ACTIONS=true && ZEROFRAME_MACHINE_TESTS=1)"
        );
        false
    }
}

// ---------------------------------------------------------------------------
// RAII helpers for Win32 handles, impersonation, and temp directories
// ---------------------------------------------------------------------------

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `self.0` is an exclusively owned valid Win32 handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a Win32 LocalAlloc-family API.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

struct ImpersonationGuard;

impl Drop for ImpersonationGuard {
    fn drop(&mut self) {
        // SAFETY: Reverts thread impersonation established by `ImpersonateLoggedOnUser`.
        unsafe {
            let _ = RevertToSelf();
        }
    }
}

struct MachineTempDir {
    path: PathBuf,
}

impl MachineTempDir {
    fn new(tag: &str) -> Self {
        let seq = MACHINE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("zf-mt-{tag}-{}-{seq}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create machine test temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MachineTempDir {
    fn drop(&mut self) {
        // Clean up any directory symlinks first without traversing them.
        cleanup_reparse_safe(&self.path);
    }
}

fn cleanup_reparse_safe(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        let _ = fs::remove_dir(dir);
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
        if is_reparse {
            if meta.is_dir() {
                let _ = fs::remove_dir(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        } else if meta.is_dir() {
            cleanup_reparse_safe(&p);
        } else {
            let _ = fs::remove_file(&p);
        }
    }
    let _ = fs::remove_dir(dir);
}

fn to_wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn create_hard_link(alias: &Path, existing: &Path) -> io::Result<()> {
    let alias_w = to_wide_z(alias.as_os_str());
    let existing_w = to_wide_z(existing.as_os_str());
    // SAFETY: Both paths are NUL-terminated UTF-16 strings; lpSecurityAttributes is reserved (None).
    unsafe { CreateHardLinkW(PCWSTR(alias_w.as_ptr()), PCWSTR(existing_w.as_ptr()), None) }
        .map_err(|_| io::Error::last_os_error())
}

fn file_identity(path: &Path) -> FileIdentity {
    let f = fs::OpenOptions::new()
        .read(true)
        .open(path)
        .expect("open for identity");
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `f.as_raw_handle()` is a live OS file handle and `info` is a writable output struct.
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }
        .expect("GetFileInformationByHandle");
    FileIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        index_high: info.nFileIndexHigh,
        index_low: info.nFileIndexLow,
    }
}

fn read_sddl(path: &Path) -> String {
    let wide = to_wide_z(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `wide` is NUL-terminated UTF-16; returned `sd` is freed by `LocalAllocGuard`.
    let err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut sd,
        )
    };
    assert_eq!(err, ERROR_SUCCESS, "GetNamedSecurityInfoW({path:?})");
    let _sd_guard = LocalAllocGuard(sd.0);

    let mut out = PWSTR::null();
    // SAFETY: `sd` is valid; `out` is LocalAlloc'd and freed by `LocalAllocGuard`.
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut out,
            None,
        )
    }
    .expect("ConvertSecurityDescriptorToStringSecurityDescriptorW");
    let _str_guard = LocalAllocGuard(out.0.cast());
    // SAFETY: `out` is a valid NUL-terminated UTF-16 string returned by Win32.
    String::from_utf16_lossy(unsafe { out.as_wide() })
}

fn apply_sddl(path: &Path, sddl: &str, protect_dacl: Option<bool>) {
    let sddl_w = to_wide_z(OsStr::new(sddl));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl_w` is NUL-terminated UTF-16; `sd` is freed by `LocalAllocGuard`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .expect("ConvertStringSecurityDescriptorToSecurityDescriptorW");
    let _sd_guard = LocalAllocGuard(sd.0);

    let mut owner = PSID::default();
    let mut owner_defaulted = BOOL(0);
    // SAFETY: `sd` is a valid security descriptor; `owner` borrows from `sd`.
    unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut owner_defaulted) }
        .expect("GetSecurityDescriptorOwner");

    let mut dacl_present = BOOL(0);
    let mut dacl: *mut ACL = null_mut();
    let mut dacl_defaulted = BOOL(0);
    // SAFETY: `sd` is valid; `dacl` borrows from `sd`.
    unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) }
        .expect("GetSecurityDescriptorDacl");

    let mut flags = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    if let Some(protect) = protect_dacl {
        flags |= if protect {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
    }

    let path_w = to_wide_z(path.as_os_str());
    // SAFETY: `path_w`, `owner`, and `dacl` remain live for the duration of `SetNamedSecurityInfoW`.
    let err = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            flags,
            Some(owner),
            None,
            Some(dacl),
            None,
        )
    };
    assert_eq!(err, ERROR_SUCCESS, "SetNamedSecurityInfoW({path:?})");
}

fn create_dir_with_sddl(path: &Path, sddl: &str) {
    let sddl_w = to_wide_z(OsStr::new(sddl));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl_w` is NUL-terminated UTF-16; `sd` is freed by `LocalAllocGuard`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .expect("parse SDDL");
    let _sd_guard = LocalAllocGuard(sd.0);
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: BOOL(0),
    };
    let path_w = to_wide_z(path.as_os_str());
    // SAFETY: `path_w` is NUL-terminated UTF-16 and `sa` points to live `sd`.
    unsafe { CreateDirectoryW(PCWSTR(path_w.as_ptr()), Some(&sa)) }.expect("CreateDirectoryW");
}

fn set_owner_to_current_user(path: &Path) {
    let mut raw_token = HANDLE::default();
    // SAFETY: Queries the current process token with `TOKEN_QUERY`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }
        .expect("OpenProcessToken");
    let token = HandleGuard(raw_token);

    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size for `TokenUser`.
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
    let words = (needed as usize).div_ceil(size_of::<u64>());
    let mut buf = vec![0u64; words];
    let mut written = 0u32;
    // SAFETY: `buf` is 8-byte aligned with at least `needed` writable bytes for `TOKEN_USER`.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            (words * size_of::<u64>()) as u32,
            &mut written,
        )
    }
    .expect("GetTokenInformation(TokenUser)");
    assert!(written as usize >= size_of::<TOKEN_USER>());
    // SAFETY: `buf` is 8-byte aligned and starts with a properly initialized `TOKEN_USER`.
    let user_sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };

    let path_w = to_wide_z(path.as_os_str());
    // SAFETY: `user_sid` points inside `buf`, live across `SetNamedSecurityInfoW`.
    let err = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(user_sid),
            None,
            None,
            None,
        )
    };
    assert_eq!(err, ERROR_SUCCESS, "SetNamedSecurityInfoW(owner)");
}

fn assert_private_acl(path: &Path) {
    let wide = to_wide_z(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = null_mut();
    // SAFETY: `wide` is NUL-terminated UTF-16; `sd` is freed by `LocalAllocGuard`.
    let err = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        )
    };
    assert_eq!(err, ERROR_SUCCESS, "GetNamedSecurityInfoW({path:?})");
    let _sd_guard = LocalAllocGuard(sd.0);

    // SAFETY: `owner` borrows from live `sd`.
    let is_admins = unsafe { IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool() };
    assert!(is_admins, "owner must be Administrators for {path:?}");

    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: `sd` is valid.
    unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) }
        .expect("GetSecurityDescriptorControl");
    assert!(
        (control & SE_DACL_PROTECTED.0) != 0,
        "DACL must be protected for {path:?}"
    );
    assert!(!dacl.is_null(), "DACL must be non-null for {path:?}");

    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points inside live `sd`.
    unsafe {
        GetAclInformation(
            dacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    }
    .expect("GetAclInformation");

    let mut saw_system = false;
    let mut saw_admins = false;
    for i in 0..info.AceCount {
        let mut ace_ptr: *mut c_void = null_mut();
        // SAFETY: `i < info.AceCount` on valid `dacl`.
        unsafe { GetAce(dacl, i, &mut ace_ptr) }.expect("GetAce");
        // SAFETY: Every ACE begins with `ACE_HEADER`.
        let header = unsafe { ace_ptr.cast::<ACE_HEADER>().read_unaligned() };
        assert_eq!(header.AceType, 0, "expected ACCESS_ALLOWED_ACE only");
        assert!(header.AceSize as usize >= size_of::<ACCESS_ALLOWED_ACE>());
        // SAFETY: `AceType == 0` and `AceSize >= size_of::<ACCESS_ALLOWED_ACE>()` guarantee
        // `Mask` and `SidStart` lie within the ACE without forming `&ACCESS_ALLOWED_ACE`.
        let (mask, sid) = unsafe {
            let mask = ptr::addr_of!((*ace_ptr.cast::<ACCESS_ALLOWED_ACE>()).Mask).read_unaligned();
            let sid_ptr = ace_ptr
                .cast::<u8>()
                .add(offset_of!(ACCESS_ALLOWED_ACE, SidStart))
                .cast::<c_void>();
            (mask, PSID(sid_ptr))
        };
        assert_eq!(mask & FULL_CONTROL_MASK, FULL_CONTROL_MASK);
        // SAFETY: `sid` points inside the ACE within live `sd`.
        if unsafe { IsWellKnownSid(sid, WinLocalSystemSid).as_bool() } {
            saw_system = true;
        // SAFETY: `sid` points inside the ACE within live `sd`.
        } else if unsafe { IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool() } {
            saw_admins = true;
        } else {
            panic!("unexpected principal in private DACL of {path:?}");
        }
    }
    assert!(
        saw_system && saw_admins,
        "private DACL must grant SY and BA"
    );
}

fn run_as_standard_token<F: FnOnce()>(f: F) {
    let mut raw_token = HANDLE::default();
    // SAFETY: Opens current process token for duplication and impersonation.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE,
            &mut raw_token,
        )
    }
    .expect("OpenProcessToken");
    let token = HandleGuard(raw_token);

    let mut admin_sid_buf = [0u8; 68];
    let mut sid_len = admin_sid_buf.len() as u32;
    let admin_sid = PSID(admin_sid_buf.as_mut_ptr().cast::<c_void>());
    // SAFETY: `admin_sid_buf` is large enough for any well-known SID (`SECURITY_MAX_SID_SIZE = 68`).
    unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(admin_sid),
            &mut sid_len,
        )
    }
    .expect("CreateWellKnownSid(BA)");

    let sids_to_disable = [SID_AND_ATTRIBUTES {
        Sid: admin_sid,
        Attributes: 0,
    }];
    let mut restricted_raw = HANDLE::default();
    // SAFETY: `token.0` is a valid token and `sids_to_disable` points into live `admin_sid_buf`.
    unsafe {
        CreateRestrictedToken(
            token.0,
            DISABLE_MAX_PRIVILEGE,
            Some(&sids_to_disable),
            None,
            None,
            &mut restricted_raw,
        )
    }
    .expect("CreateRestrictedToken");
    let restricted = HandleGuard(restricted_raw);

    // SAFETY: Impersonates the restricted token; `ImpersonationGuard` guarantees `RevertToSelf`.
    unsafe { ImpersonateLoggedOnUser(restricted.0) }.expect("ImpersonateLoggedOnUser");
    let _revert = ImpersonationGuard;
    f();
}

fn new_random_guid() -> Guid {
    let mut b = [0u8; 16];
    random_fill(&mut b);
    // RFC 4122 version 4 variant.
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    let d4 = [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]];
    Guid::from_windows_fields(d1, d2, d3, d4)
}

fn completed_event(batch_id: &str) -> ChangeEvent {
    ChangeEvent {
        batch_id: Some(batch_id.to_string()),
        batch_kind: Some(BatchKind::Tweaks),
        run_kind: ChangeRunKind::Apply,
        event: ChangeEventKind::Tweak,
        status: ChangeOutcome::Succeeded,
        tweak_id: Some("tweak-0".to_string()),
        diagnostic: ChangeDiagnostic::new(ChangeMessage::Completed, None),
        duration: Some(Duration::ZERO),
        run_id: None,
    }
}

fn prepare_private_log(data_dir: &Path) -> JsonChangeLog {
    assert!(is_elevated(), "machine tests must run elevated");
    let clock = Arc::new(FixedClock::new(
        UtcTime::parse_iso8601("2026-11-15T18:09:35Z").unwrap(),
    ));
    let log = JsonChangeLog::with_options(
        data_dir,
        ChangeProcess::App,
        Arc::new(WinSecureFs::new()),
        Some(clock),
        true,
        TEST_FILE_CAP,
        Duration::from_millis(250),
        None,
    );
    for i in 0..12 {
        assert_eq!(
            log.try_write_status(&completed_event(&format!("batch-{i:02}"))),
            ChangeWriteStatus::Written
        );
    }
    for leaf in log_leaves(data_dir) {
        assert!(leaf.exists(), "expected leaf {leaf:?} to exist");
    }
    log
}

fn log_leaves(data_dir: &Path) -> [PathBuf; 3] {
    [
        JsonChangeLog::current_log_path(data_dir),
        JsonChangeLog::previous_log_path(data_dir),
        JsonChangeLog::lock_file_path(data_dir),
    ]
}

fn open_secure_db(dir: &Path) -> (PathBuf, Arc<ZeroframeDatabase>) {
    let db_path = dir.join("zeroframe.db");
    let db = Arc::new(
        ZeroframeDatabase::open(
            &db_path,
            true,
            Arc::new(WinSqliteBackend::new()),
            Arc::new(WinSecureFs::new()),
        )
        .expect("open secure ZeroframeDatabase"),
    );
    (db_path, db)
}

// ===========================================================================
// A. WindowsPower (2 tests)
// ===========================================================================

struct SchemeCleanup<'a> {
    power: &'a WindowsPower,
    scheme: Guid,
}

impl Drop for SchemeCleanup<'_> {
    fn drop(&mut self) {
        let _ = self.power.delete_scheme(self.scheme);
    }
}

#[test]
fn windows_power_01_copy_description_reads_back_as_written() {
    if !machine_tests_enabled() {
        return;
    }
    let power = WindowsPower::new(Arc::new(WindowsRegistry::new()));
    let copy = new_random_guid();
    let description = PowerSchemes::description(&PowerSchemes::new_token());
    power
        .duplicate_scheme(
            PowerSchemes::BALANCED,
            copy,
            "Zeroframe test",
            Some(&description),
        )
        .expect("duplicate_scheme with description");
    {
        let _guard = SchemeCleanup {
            power: &power,
            scheme: copy,
        };
        let read = power.read_description(copy).expect("read_description");
        assert_eq!(read.as_deref(), Some(description.as_str()));
        assert!(PowerSchemes::token_of(read.as_deref()).is_some());
    }
    assert_eq!(power.read_description(copy).expect("after delete"), None);
}

#[test]
fn windows_power_02_copy_without_description_keeps_source() {
    if !machine_tests_enabled() {
        return;
    }
    let power = WindowsPower::new(Arc::new(WindowsRegistry::new()));
    let copy = new_random_guid();
    power
        .duplicate_scheme(PowerSchemes::BALANCED, copy, "Zeroframe test", None)
        .expect("duplicate_scheme without description");
    let _guard = SchemeCleanup {
        power: &power,
        scheme: copy,
    };
    let source = power
        .read_description(PowerSchemes::BALANCED)
        .expect("read Balanced description");
    assert!(source.as_deref().is_some_and(|s| !s.is_empty()));
    assert_eq!(power.read_description(copy).expect("read copy"), source);
    assert!(PowerSchemes::token_of(source.as_deref()).is_none());
}

// ===========================================================================
// B. ChangeLogSecurity (16 tests)
// ===========================================================================

#[test]
fn changelog_sec_01_private_dir_and_leaves_deny_standard_token() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-01");
    let data = tmp.path().join("data");
    let _log = prepare_private_log(&data);
    let logs_dir = data.join("logs");
    assert_private_acl(&logs_dir);
    for leaf in log_leaves(&data) {
        assert_private_acl(&leaf);
    }
    let squat = logs_dir.join("squatted");

    run_as_standard_token(|| {
        assert!(
            fs::read_dir(&logs_dir).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
        );
        for leaf in log_leaves(&data) {
            assert!(
                fs::File::open(&leaf).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
            );
            assert!(
                fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&leaf)
                    .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
            );
        }
        assert!(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&squat)
                .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
        );
    });
    assert!(!squat.exists());
}

fn assert_unsafe_leaf_untouched(make_unsafe: impl Fn(&Path)) {
    for leaf_idx in 0..3 {
        let tmp = MachineTempDir::new("cl-leaf");
        let data = tmp.path().join("data");
        let log = prepare_private_log(&data);
        let leaves = log_leaves(&data);
        make_unsafe(&leaves[leaf_idx]);
        let before: Vec<Vec<u8>> = leaves.iter().map(|p| fs::read(p).unwrap()).collect();
        let sddl_before = read_sddl(&leaves[leaf_idx]);

        assert_eq!(
            log.try_write_status(&completed_event("refused")),
            ChangeWriteStatus::UnsafePath
        );
        assert_eq!(read_sddl(&leaves[leaf_idx]), sddl_before);
        for (i, p) in leaves.iter().enumerate() {
            assert_eq!(fs::read(p).unwrap(), before[i]);
        }
    }
}

#[test]
fn changelog_sec_02_user_owned_leaf_refused_untouched() {
    if !machine_tests_enabled() {
        return;
    }
    assert_unsafe_leaf_untouched(set_owner_to_current_user);
}

#[test]
fn changelog_sec_03_users_readable_or_writable_leaf_refused_untouched() {
    if !machine_tests_enabled() {
        return;
    }
    for sddl in [
        "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)",
        "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1301bf;;;BU)",
    ] {
        assert_unsafe_leaf_untouched(|p| apply_sddl(p, sddl, Some(true)));
    }
}

#[test]
fn changelog_sec_04_unprotected_leaf_dacl_refused_untouched() {
    if !machine_tests_enabled() {
        return;
    }
    assert_unsafe_leaf_untouched(|p| {
        apply_sddl(p, "O:BAD:(A;;FA;;;SY)(A;;FA;;;BA)", Some(false));
    });
}

#[test]
fn changelog_sec_05_directory_at_any_leaf_refused_untouched() {
    if !machine_tests_enabled() {
        return;
    }
    for leaf_idx in 0..3 {
        let tmp = MachineTempDir::new("cl-05");
        let data = tmp.path().join("data");
        let log = prepare_private_log(&data);
        let leaves = log_leaves(&data);
        let before: Vec<Vec<u8>> = leaves.iter().map(|p| fs::read(p).unwrap()).collect();
        let saved = data.join("original-leaf");
        fs::rename(&leaves[leaf_idx], &saved).unwrap();
        fs::create_dir(&leaves[leaf_idx]).unwrap();

        assert_eq!(
            log.try_write_status(&completed_event("refused")),
            ChangeWriteStatus::UnsafePath
        );
        assert!(leaves[leaf_idx].is_dir());
        assert_eq!(fs::read(&saved).unwrap(), before[leaf_idx]);
        for (i, p) in leaves.iter().enumerate() {
            if i != leaf_idx {
                assert_eq!(fs::read(p).unwrap(), before[i]);
            }
        }
    }
}

#[test]
fn changelog_sec_06_reparse_leaf_refused_even_with_trusted_target() {
    if !machine_tests_enabled() {
        return;
    }
    for leaf_idx in 0..3 {
        let tmp = MachineTempDir::new("cl-06");
        let data = tmp.path().join("data");
        let log = prepare_private_log(&data);
        let leaves = log_leaves(&data);
        let before: Vec<Vec<u8>> = leaves.iter().map(|p| fs::read(p).unwrap()).collect();
        let target = data.join("trusted-target");
        fs::rename(&leaves[leaf_idx], &target).unwrap();
        symlink_file(&target, &leaves[leaf_idx]).expect("create file symlink");
        assert_private_acl(&target);

        assert_eq!(
            log.try_write_status(&completed_event("refused")),
            ChangeWriteStatus::UnsafePath
        );
        let meta = fs::symlink_metadata(&leaves[leaf_idx]).unwrap();
        assert_ne!(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0, 0);
        assert_eq!(fs::read(&target).unwrap(), before[leaf_idx]);
        for (i, p) in leaves.iter().enumerate() {
            if i != leaf_idx {
                assert_eq!(fs::read(p).unwrap(), before[i]);
            }
        }
    }
}

#[test]
fn changelog_sec_07_hardlinked_leaf_refused_and_recovers_after_unlink() {
    if !machine_tests_enabled() {
        return;
    }
    for leaf_idx in 0..3 {
        let tmp = MachineTempDir::new("cl-07");
        let data = tmp.path().join("data");
        let log = prepare_private_log(&data);
        let leaves = log_leaves(&data);
        let before: Vec<Vec<u8>> = leaves.iter().map(|p| fs::read(p).unwrap()).collect();
        let alias = data.join("other-name");
        create_hard_link(&alias, &leaves[leaf_idx]).expect("create hardlink");

        assert_eq!(
            log.try_write_status(&completed_event("refused")),
            ChangeWriteStatus::UnsafePath
        );
        assert!(leaves[leaf_idx].exists());
        assert!(alias.exists());
        assert_eq!(fs::read(&alias).unwrap(), before[leaf_idx]);

        fs::remove_file(&alias).unwrap();
        assert_eq!(
            log.try_write_status(&completed_event("recovered")),
            ChangeWriteStatus::Written
        );
    }
}

#[test]
fn changelog_sec_08_untrusted_data_dir_moved_aside_without_relocking() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-08");
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let planted = data.join("planted.txt");
    fs::write(&planted, "private content belonging to the old directory").unwrap();
    set_owner_to_current_user(&data);
    let sddl_before = read_sddl(&data);

    let log = JsonChangeLog::with_options(
        &data,
        ChangeProcess::App,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::from_millis(250),
        None,
    );
    assert_eq!(
        log.try_write_status(&completed_event("fresh")),
        ChangeWriteStatus::Written
    );

    let asides: Vec<PathBuf> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("data.untrusted-"))
        })
        .collect();
    assert_eq!(asides.len(), 1);
    assert_eq!(read_sddl(&asides[0]), sddl_before);
    assert_eq!(
        fs::read_to_string(asides[0].join("planted.txt")).unwrap(),
        "private content belonging to the old directory"
    );
    assert!(!planted.exists());
    assert_private_acl(&data.join("logs"));
}

#[test]
fn changelog_sec_09_users_readable_logs_parent_moved_aside() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-09");
    let data = tmp.path().join("data");
    WinSecureFs::new().ensure_data_dir(&data, true).unwrap();
    let logs = data.join("logs");
    create_dir_with_sddl(&logs, SDDL_USERS_READ);
    let planted = logs.join("planted.txt");
    fs::write(&planted, "old readable log").unwrap();
    let sddl_before = read_sddl(&logs);

    let log = JsonChangeLog::with_options(
        &data,
        ChangeProcess::App,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::from_millis(250),
        None,
    );
    assert_eq!(
        log.try_write_status(&completed_event("fresh")),
        ChangeWriteStatus::Written
    );

    let asides: Vec<PathBuf> = fs::read_dir(&data)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("logs.untrusted-"))
        })
        .collect();
    assert_eq!(asides.len(), 1);
    assert_eq!(read_sddl(&asides[0]), sddl_before);
    assert_eq!(
        fs::read_to_string(asides[0].join("planted.txt")).unwrap(),
        "old readable log"
    );
    assert!(!planted.exists());
    assert_private_acl(&logs);
}

#[test]
fn changelog_sec_10_unsafe_parent_that_cannot_move_aside_refused() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-10");
    let data = tmp.path().join("data");
    WinSecureFs::new().ensure_data_dir(&data, true).unwrap();
    let logs = data.join("logs");
    create_dir_with_sddl(&logs, SDDL_USERS_READ);
    let planted = logs.join("planted.txt");
    fs::write(&planted, "still owned by the old directory").unwrap();
    let sddl_before = read_sddl(&logs);

    let log = JsonChangeLog::with_options(
        &data,
        ChangeProcess::App,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::ZERO,
        None,
    );
    {
        // Hold an open handle inside `logs/` so moving `logs/` aside fails.
        let _held = fs::File::open(&planted).unwrap();
        let status = log.try_write_status(&completed_event("blocked"));
        assert!(matches!(
            status,
            ChangeWriteStatus::UnsafePath | ChangeWriteStatus::Unavailable
        ));
    }

    assert_eq!(read_sddl(&logs), sddl_before);
    assert_eq!(
        fs::read_to_string(&planted).unwrap(),
        "still owned by the old directory"
    );
    assert!(!JsonChangeLog::current_log_path(&data).exists());
    assert!(!JsonChangeLog::lock_file_path(&data).exists());
}

#[test]
fn changelog_sec_11_redirected_logs_parent_moved_aside_as_link() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-11");
    let data = tmp.path().join("data");
    WinSecureFs::new().ensure_data_dir(&data, true).unwrap();
    let target = tmp.path().join("trusted-target");
    create_dir_with_sddl(&target, SDDL_ADMIN_ONLY);
    let marker = target.join("marker.txt");
    fs::write(&marker, "leave this target alone").unwrap();
    let target_sddl = read_sddl(&target);

    let logs = data.join("logs");
    symlink_dir(&target, &logs).expect("symlink logs -> target");

    let log = JsonChangeLog::with_options(
        &data,
        ChangeProcess::App,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::from_millis(250),
        None,
    );
    assert_eq!(
        log.try_write_status(&completed_event("fresh")),
        ChangeWriteStatus::Written
    );

    let asides: Vec<PathBuf> = fs::read_dir(&data)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("logs.untrusted-"))
        })
        .collect();
    assert_eq!(asides.len(), 1);
    assert_ne!(
        fs::symlink_metadata(&asides[0]).unwrap().file_attributes()
            & FILE_ATTRIBUTE_REPARSE_POINT.0,
        0
    );
    assert_eq!(
        fs::symlink_metadata(&logs).unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0,
        0
    );
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "leave this target alone"
    );
    assert_eq!(read_sddl(&target), target_sddl);
    assert_private_acl(&logs);
}

#[test]
fn changelog_sec_12_ancestor_alias_refused_before_creating_files() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-12");
    let data = tmp.path().join("data");
    WinSecureFs::new().ensure_data_dir(&data, true).unwrap();
    let nested = data.join("nested");
    create_dir_with_sddl(&nested, SDDL_ADMIN_ONLY);
    let nested_logs = nested.join("logs");
    create_dir_with_sddl(&nested_logs, SDDL_ADMIN_ONLY);
    let marker = nested_logs.join("marker.txt");
    fs::write(&marker, "must not create a sidecar here").unwrap();

    let alias = tmp.path().join("ancestor-alias");
    symlink_dir(&data, &alias).expect("symlink ancestor-alias");

    let log = JsonChangeLog::with_options(
        alias.join("nested"),
        ChangeProcess::Cli,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::from_millis(250),
        None,
    );
    assert_eq!(
        log.try_write_status(&completed_event("aliased")),
        ChangeWriteStatus::UnsafePath
    );

    let files: Vec<String> = fs::read_dir(&nested_logs)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec!["marker.txt"]);
}

#[test]
fn changelog_sec_13_directory_pins_refuse_delete_capable_handle_and_recover() {
    if !machine_tests_enabled() {
        return;
    }
    for parent_idx in 0..2 {
        let tmp = MachineTempDir::new("cl-13");
        let data = tmp.path().join("data");
        let log = prepare_private_log(&data);
        let parents = [data.clone(), data.join("logs")];
        let leaves = log_leaves(&data);
        let before: Vec<Vec<u8>> = leaves.iter().map(|p| fs::read(p).unwrap()).collect();

        {
            let w = to_wide_z(parents[parent_idx].as_os_str());
            // SAFETY: Opens directory with DELETE access + full sharing to test pin refusal.
            let raw = unsafe {
                CreateFileW(
                    PCWSTR(w.as_ptr()),
                    DELETE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    None,
                )
            }
            .expect("open directory with DELETE access");
            let _guard = HandleGuard(raw);

            assert_eq!(
                log.try_write_status(&completed_event("refused")),
                ChangeWriteStatus::Unavailable
            );
            for (i, p) in leaves.iter().enumerate() {
                assert_eq!(fs::read(p).unwrap(), before[i]);
            }
        }

        assert_eq!(
            log.try_write_status(&completed_event("after-pin-release")),
            ChangeWriteStatus::Written
        );
    }
}

#[test]
fn changelog_sec_14_sidecar_keeps_file_identity_across_rotation_and_writers() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-14");
    let data = tmp.path().join("data");
    let first = prepare_private_log(&data);
    let sidecar = JsonChangeLog::lock_file_path(&data);
    let identity = file_identity(&sidecar);
    let second = JsonChangeLog::with_options(
        &data,
        ChangeProcess::Cli,
        Arc::new(WinSecureFs::new()),
        None,
        true,
        TEST_FILE_CAP,
        Duration::ZERO,
        None,
    );

    for i in 0..12 {
        let writer = if i % 2 == 0 { &first } else { &second };
        assert_eq!(
            writer.try_write_status(&completed_event(&format!("rotation-{i:02}"))),
            ChangeWriteStatus::Written
        );
        assert_eq!(file_identity(&sidecar), identity);
        assert_private_acl(&sidecar);
    }

    let _held = WinSecureFs::new()
        .open_changelog_lock(&sidecar, true, Duration::ZERO)
        .unwrap();
    assert_eq!(
        second.try_write_status(&completed_event("contested")),
        ChangeWriteStatus::TimedOut
    );
    drop(_held);
    assert_eq!(file_identity(&sidecar), identity);
}

#[test]
fn changelog_sec_15_rotation_preserves_protected_change_lease() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("cl-15");
    let db_dir = tmp.path().join("db");
    let (_db_path, db) = open_secure_db(&db_dir);
    let lease = ChangeLease::new(Arc::clone(&db));
    let log_dir = tmp.path().join("log-data");

    {
        let owner = match lease
            .try_acquire(&LeaseRequest::new("log-test", LeasePurpose::Apply, vec![]))
            .expect("acquire lease")
        {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
        let _log = prepare_private_log(&log_dir);
        assert_eq!(lease.current().unwrap().unwrap().holder, owner.holder());
        let independent = ChangeLease::new(Arc::clone(&db));
        assert!(matches!(
            independent
                .try_acquire(&LeaseRequest::new(
                    "independent",
                    LeasePurpose::RevertAll,
                    vec![]
                ))
                .unwrap(),
            LeaseResult::Busy { ref holder, .. } if holder == owner.holder()
        ));
    }

    assert!(matches!(
        lease
            .try_acquire(&LeaseRequest::new(
                "after-log-test",
                LeasePurpose::RevertAll,
                vec![]
            ))
            .unwrap(),
        LeaseResult::Acquired(_)
    ));
}

#[test]
fn changelog_sec_16_unsecured_writer_still_refuses_symlinks_and_hardlinks() {
    if !machine_tests_enabled() {
        return;
    }
    for symbolic in [false, true] {
        for leaf_idx in 0..3 {
            let tmp = MachineTempDir::new("cl-16");
            let data = tmp.path().join("data");
            let log = JsonChangeLog::with_options(
                &data,
                ChangeProcess::App,
                Arc::new(WinSecureFs::new()),
                None,
                false,
                TEST_FILE_CAP,
                Duration::from_millis(250),
                None,
            );
            for i in 0..12 {
                assert_eq!(
                    log.try_write_status(&completed_event(&format!("batch-{i:02}"))),
                    ChangeWriteStatus::Written
                );
            }
            let leaves = log_leaves(&data);
            let path = &leaves[leaf_idx];
            let alias = data.join("other-name");
            let before = fs::read(path).unwrap();
            if symbolic {
                fs::rename(path, &alias).unwrap();
                symlink_file(&alias, path).expect("create symlink");
            } else {
                create_hard_link(&alias, path).expect("create hardlink");
            }

            assert_eq!(
                log.try_write_status(&completed_event("refused")),
                ChangeWriteStatus::UnsafePath
            );
            assert_eq!(fs::read(&alias).unwrap(), before);
            assert!(fs::symlink_metadata(path).is_ok());
        }
    }
}

// ===========================================================================
// C. ProtectedLeaseFile (4 tests)
// ===========================================================================

#[test]
fn protected_lease_01_standard_token_cannot_open_or_squat_sidecar() {
    if !machine_tests_enabled() {
        return;
    }
    assert!(is_elevated());
    let tmp = MachineTempDir::new("pl-01");
    let (db_path, db) = open_secure_db(tmp.path());
    let lease = ChangeLease::new(Arc::clone(&db));
    {
        let _owner = match lease
            .try_acquire(&LeaseRequest::new("protected", LeasePurpose::Apply, vec![]))
            .expect("acquire protected lease")
        {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
    }

    let sidecar = PathBuf::from(format!("{}{OWNER_FILE_SUFFIX}", db_path.display()));
    assert_private_acl(&sidecar);

    run_as_standard_token(|| {
        assert!(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&sidecar)
                .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
        );
        assert!(
            fs::File::open(&sidecar).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
        );
    });

    let owner = match lease
        .try_acquire(&LeaseRequest::new(
            "after-denial",
            LeasePurpose::Apply,
            vec![],
        ))
        .expect("acquire after denial")
    {
        LeaseResult::Acquired(o) => o,
        other => panic!("expected Acquired, got {other:?}"),
    };
    assert_eq!(lease.current().unwrap().unwrap().holder, owner.holder());
}

#[test]
fn protected_lease_02_existing_readable_sidecar_refused_untouched() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("pl-02");
    let (db_path, db) = open_secure_db(tmp.path());
    let sidecar = PathBuf::from(format!("{}{OWNER_FILE_SUFFIX}", db_path.display()));
    fs::write(&sidecar, "untrusted existing sidecar").unwrap();
    let sddl_before = read_sddl(&sidecar);

    assert!(
        ChangeLease::new(db)
            .try_acquire(&LeaseRequest::new("protected", LeasePurpose::Apply, vec![]))
            .is_err()
    );
    assert_eq!(read_sddl(&sidecar), sddl_before);
    assert_eq!(
        fs::read_to_string(&sidecar).unwrap(),
        "untrusted existing sidecar"
    );
}

#[test]
fn protected_lease_03_symlinked_sidecar_refused_even_with_trusted_target() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("pl-03");
    let (db_path, db) = open_secure_db(tmp.path());
    let lease = ChangeLease::new(db);
    {
        let _owner = match lease
            .try_acquire(&LeaseRequest::new("protected", LeasePurpose::Apply, vec![]))
            .unwrap()
        {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
    }

    let sidecar = PathBuf::from(format!("{}{OWNER_FILE_SUFFIX}", db_path.display()));
    let target = tmp.path().join("original-owner");
    fs::rename(&sidecar, &target).unwrap();
    symlink_file(&target, &sidecar).expect("symlink sidecar");

    assert!(
        lease
            .try_acquire(&LeaseRequest::new(
                "redirected",
                LeasePurpose::Apply,
                vec![]
            ))
            .is_err()
    );
    assert!(lease.current().is_err());
}

#[test]
fn protected_lease_04_hardlinked_sidecar_refused_and_recovers_when_unlinked() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("pl-04");
    let (db_path, db) = open_secure_db(tmp.path());
    let lease = ChangeLease::new(db);
    {
        let _owner = match lease
            .try_acquire(&LeaseRequest::new("protected", LeasePurpose::Apply, vec![]))
            .unwrap()
        {
            LeaseResult::Acquired(o) => o,
            other => panic!("expected Acquired, got {other:?}"),
        };
    }

    let sidecar = PathBuf::from(format!("{}{OWNER_FILE_SUFFIX}", db_path.display()));
    let other = tmp.path().join("other-owner-name");
    create_hard_link(&other, &sidecar).expect("create hardlink");

    assert!(
        lease
            .try_acquire(&LeaseRequest::new("aliased", LeasePurpose::Apply, vec![]))
            .is_err()
    );
    assert!(sidecar.exists());
    assert!(other.exists());

    fs::remove_file(&other).unwrap();
    assert!(matches!(
        lease
            .try_acquire(&LeaseRequest::new(
                "single-name",
                LeasePurpose::Apply,
                vec![]
            ))
            .unwrap(),
        LeaseResult::Acquired(_)
    ));
}

// ===========================================================================
// D. WindowsRegistryBackups (2 tests)
// ===========================================================================

#[test]
fn windows_registry_backups_01_writes_admin_only_replaces_and_removes_cleanly() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("rb-01");
    let data = tmp.path().join("data");
    let backups = WindowsRegistryBackups::with_data_dir(&data, true);
    const ID: &str = "20261119-120000-1a2b3c4d";

    let content_a = encode_reg_utf16le("A");
    let folder = backups
        .write(ID, REGISTRY_BACKUP_FILE_NAME, &content_a)
        .expect("write backup");
    let folder_path = PathBuf::from(&folder);
    let file_path = folder_path.join(REGISTRY_BACKUP_FILE_NAME);
    let other_path = folder_path.join("notes.txt");

    assert_eq!(
        backups
            .find(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .as_deref(),
        Some(folder.as_str())
    );
    assert_eq!(fs::read(&file_path).unwrap(), &[0xFF, 0xFE, b'A', 0]);
    assert_eq!(
        backups
            .read(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .as_deref(),
        Some(content_a.as_slice())
    );
    assert_private_acl(&folder_path);
    assert_private_acl(folder_path.parent().unwrap());

    // Writing a second time to the same batch id must fail.
    assert!(backups.write(ID, REGISTRY_BACKUP_FILE_NAME, &[]).is_err());

    // Replace atomically in place.
    let content_b = encode_reg_utf16le("B");
    backups
        .replace(ID, REGISTRY_BACKUP_FILE_NAME, &content_b)
        .expect("replace backup");
    assert_eq!(
        backups
            .read(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .as_deref(),
        Some(content_b.as_slice())
    );
    let listed: Vec<String> = fs::read_dir(&folder_path)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(listed, vec![REGISTRY_BACKUP_FILE_NAME]);

    // Remove leaves unrelated files and deletes the folder once empty.
    fs::write(&other_path, "someone's").unwrap();
    backups
        .remove(ID, REGISTRY_BACKUP_FILE_NAME)
        .expect("remove 1");
    assert!(!file_path.exists());
    assert!(other_path.exists());
    assert!(
        backups
            .find(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .is_none()
    );
    assert!(
        backups
            .read(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .is_none()
    );

    fs::remove_file(&other_path).unwrap();
    backups
        .remove(ID, REGISTRY_BACKUP_FILE_NAME)
        .expect("remove 2");
    assert!(!folder_path.exists());
}

#[test]
fn windows_registry_backups_02_failed_replace_keeps_original_intact() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("rb-02");
    let data = tmp.path().join("data");
    let backups = WindowsRegistryBackups::with_data_dir(&data, true);
    const ID: &str = "20261119-120001-1a2b3c4d";

    let content_a = encode_reg_utf16le("A");
    let folder = backups
        .write(ID, REGISTRY_BACKUP_FILE_NAME, &content_a)
        .expect("write initial backup");
    let folder_path = PathBuf::from(&folder);

    // Plant a symlink at `<file>.partial` so `replace` refuses it and leaves original intact.
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, "outside").unwrap();
    let partial = folder_path.join(format!(
        "{REGISTRY_BACKUP_FILE_NAME}{}",
        WindowsRegistryBackups::PARTIAL_SUFFIX
    ));
    symlink_file(&outside, &partial).expect("symlink partial");

    assert!(
        backups
            .replace(ID, REGISTRY_BACKUP_FILE_NAME, &encode_reg_utf16le("B"))
            .is_err()
    );
    assert_eq!(
        backups
            .read(ID, REGISTRY_BACKUP_FILE_NAME)
            .unwrap()
            .as_deref(),
        Some(content_a.as_slice()),
        "failed replace must keep original backup intact"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
}

// ===========================================================================
// E. WindowsDeviceDrivers (3 tests)
// ===========================================================================

fn write_synthetic_driver_package(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let top = root.join("data");
    WinSecureFs::new().ensure_data_dir(&top, true).unwrap();
    let pkg_dir = top.join("package");
    create_dir_with_sddl(&pkg_dir, SDDL_ADMIN_ONLY);
    let inf = pkg_dir.join("driver.inf");
    fs::write(
        &inf,
        encode_reg_utf16le(
            "[Version]\r\nSignature = \"$Windows NT$\"\r\nClass = System\r\n\
             ClassGuid = {4d36e97d-e325-11ce-bfc1-08002be10318}\r\n\
             Provider = \"Zeroframe synthetic test\"\r\n\
             DriverVer = 01/01/2026,1.0.0.0\r\n\
             CatalogFile = declared.cat\r\n",
        ),
    )
    .unwrap();
    apply_sddl(&inf, "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)", Some(true));
    let cat = pkg_dir.join("declared.cat");
    fs::write(&cat, b"synthetic catalog").unwrap();
    apply_sddl(&cat, "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)", Some(true));
    (top, pkg_dir, inf)
}

#[test]
fn windows_device_drivers_01_refuses_symlinked_inf() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("dd-01");
    let (top, pkg_dir, inf) = write_synthetic_driver_package(tmp.path());
    assert_eq!(
        native_catalog_file(&inf.to_string_lossy()).unwrap(),
        Some(pkg_dir.join("declared.cat").to_string_lossy().into_owned())
    );
    let link = pkg_dir.join("redirected.inf");
    symlink_file(&inf, &link).expect("symlink INF");

    assert!(
        native_catalog_file(&link.to_string_lossy()).is_err(),
        "native_catalog_file must refuse a symlinked INF"
    );
    assert!(
        driver_folders::hold(&pkg_dir, &top, driver_folders::by_admins).is_err(),
        "driver_folders::hold must refuse a symlinked INF inside the package"
    );
    let forged = StorePackage {
        published_name: "redirected.inf".to_string(),
        package_id: "package".to_string(),
        original_inf: "redirected.inf".to_string(),
        store_inf: link.to_string_lossy().into_owned(),
    };
    assert!(WindowsDeviceDrivers::new().catalog_file(&forged).is_err());
}

#[test]
fn windows_device_drivers_02_refuses_symlinked_package_dir() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("dd-02");
    let (top, pkg_dir, _inf) = write_synthetic_driver_package(tmp.path());
    let link_dir = top.join("redirected-package");
    symlink_dir(&pkg_dir, &link_dir).expect("symlink package directory");

    assert!(
        native_catalog_file(&link_dir.join("driver.inf").to_string_lossy()).is_err(),
        "native_catalog_file must refuse an INF inside a symlinked package directory"
    );
    assert!(
        driver_folders::hold(&link_dir, &top, driver_folders::by_admins).is_err(),
        "driver_folders::hold must refuse a symlinked package directory"
    );
    let forged = StorePackage {
        published_name: "driver.inf".to_string(),
        package_id: "redirected-package".to_string(),
        original_inf: "driver.inf".to_string(),
        store_inf: link_dir.join("driver.inf").to_string_lossy().into_owned(),
    };
    assert!(WindowsDeviceDrivers::new().catalog_file(&forged).is_err());
}

#[test]
fn windows_device_drivers_03_refuses_symlinked_catalog_file() {
    if !machine_tests_enabled() {
        return;
    }
    let tmp = MachineTempDir::new("dd-03");
    let (top, pkg_dir, inf) = write_synthetic_driver_package(tmp.path());
    let outside = tmp.path().join("outside-catalog.cat");
    fs::write(&outside, b"catalog outside package").unwrap();
    let cat = pkg_dir.join("declared.cat");
    fs::remove_file(&cat).unwrap();
    symlink_file(&outside, &cat).expect("symlink .cat file");

    assert!(
        native_catalog_file(&inf.to_string_lossy()).is_err(),
        "native_catalog_file must refuse a symlinked .cat catalog file"
    );
    assert!(
        driver_folders::hold(&pkg_dir, &top, driver_folders::by_admins).is_err(),
        "driver_folders::hold must refuse a symlinked .cat catalog file"
    );
    let forged = StorePackage {
        published_name: "driver.inf".to_string(),
        package_id: "package".to_string(),
        original_inf: "driver.inf".to_string(),
        store_inf: inf.to_string_lossy().into_owned(),
    };
    assert!(WindowsDeviceDrivers::new().catalog_file(&forged).is_err());
}
