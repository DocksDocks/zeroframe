//! NVIDIA Driver Settings (NVAPI DRS) and read-only display/driver queries.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/NvApi.cs` and `WindowsNvidiaProfiles.cs`.
//!
//! Safety invariants:
//! - Loads `nvapi64.dll` strictly from System32 (`LOAD_LIBRARY_SEARCH_SYSTEM32`) and resolves
//!   only `nvapi_QueryInterface`.
//! - Serializes ALL NVAPI calls behind a process-wide `Mutex<()>` (`NVAPI_GATE`).
//! - Heap-allocates all large NVAPI structs directly via `alloc_zeroed` (never on the stack).
//! - Never takes Rust references to fields of `#[repr(C, packed(4))]` structs (uses raw
//!   pointers with `addr_of!` / `addr_of_mut!` / `read_unaligned` / `write_unaligned`).

use std::alloc::{Layout, alloc_zeroed, handle_alloc_error};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Globalization::{
    CP_ACP, CP_UTF8, GetACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar,
    WC_NO_BEST_FIT_CHARS, WideCharToMultiByte,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_core::{BOOL, PCSTR, s, w};
use zeroframe_core::model::NvidiaAppTarget;
use zeroframe_core::platform::{
    NvidiaAppSafety, NvidiaAppSafetyBinding, NvidiaAppSetting, NvidiaBinding, NvidiaDisplayInfo,
    NvidiaDriverInfo, NvidiaLookup, NvidiaProfile, NvidiaProfileRead, NvidiaProfiles,
    NvidiaProgram, NvidiaSettingSource, NvidiaSettingValue, NvidiaSnapshot, NvidiaSnapshotProfile,
    NvidiaStoredSetting, NvidiaTypedValue, PlatformError, PlatformResult,
};

// NVAPI status codes
const NVAPI_OK: i32 = 0;
const NVAPI_END_ENUMERATION: i32 = -7;
const NVAPI_INVALID_USER_PRIVILEGE: i32 = -137;
const NVAPI_SETTING_NOT_FOUND: i32 = -160;
const NVAPI_PROFILE_NOT_FOUND: i32 = -163;
const NVAPI_EXECUTABLE_NOT_FOUND: i32 = -166;
const NVAPI_EXECUTABLE_PATH_AMBIGUOUS: i32 = -182;

// NVDRS constants
const UNICODE_STRING_MAX: usize = 2048;
const SHORT_STRING_MAX: usize = 64;
const DWORD_TYPE: u32 = 0;
const BINARY_TYPE: u32 = 1;
const STRING_TYPE: u32 = 2;
const WIDE_STRING_TYPE: u32 = 3;
const QWORD_TYPE: u32 = 4;
const FLOAT_TYPE: u32 = 5;
const CURRENT_PROFILE_LOCATION: u32 = 0;
const BINARY_DATA_MAX: u32 = 4096;
const VALUE_SIZE: usize = 4100;
const SETTING_MAX_VALUES: usize = 100;
const DISPLAY_NAME_MAX: usize = 32;
const SETTING_BATCH: u32 = 64;
const PROGRAM_BATCH: u32 = 32;
const MAX_PROFILES: u32 = 32_768;
const MAX_ENTRIES: u32 = 65_536;
const MAX_SCAN_BINDINGS: u32 = 200_000;

// Exact nvapi_QueryInterface ordinals (all 22 from NvApi.cs)
const QI_INITIALIZE: u32 = 0x0150_E828;
const QI_SYS_GET_DRIVER_AND_BRANCH_VERSION: u32 = 0x2926_AAAD;
const QI_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME: u32 = 0xAE45_7190;
const QI_DISP_GET_VRR_INFO: u32 = 0xDF8F_DA57;
const QI_GET_ERROR_MESSAGE: u32 = 0x6C2D_048C;
const QI_DRS_CREATE_SESSION: u32 = 0x0694_D52E;
const QI_DRS_DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const QI_DRS_LOAD_SETTINGS: u32 = 0x375D_BD6B;
const QI_DRS_SAVE_SETTINGS: u32 = 0xFCBC_7E14;
const QI_DRS_GET_BASE_PROFILE: u32 = 0xDA84_66A0;
const QI_DRS_GET_CURRENT_GLOBAL_PROFILE: u32 = 0x617B_FF9F;
const QI_DRS_GET_PROFILE_INFO: u32 = 0x61CD_6FD6;
const QI_DRS_FIND_PROFILE_BY_NAME: u32 = 0x7E4A_9A0B;
const QI_DRS_FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const QI_DRS_ENUM_PROFILES: u32 = 0xBC37_1EE0;
const QI_DRS_ENUM_APPLICATIONS: u32 = 0x7FA2_173A;
const QI_DRS_ENUM_SETTINGS: u32 = 0xAE30_39DA;
const QI_DRS_ENUM_AVAILABLE_SETTING_VALUES: u32 = 0x2EC3_9F90;
const QI_DRS_SET_SETTING: u32 = 0x577D_D202;
const QI_DRS_GET_SETTING: u32 = 0x73BF_8338;
const QI_DRS_DELETE_PROFILE_SETTING: u32 = 0xE4A2_6362;
const QI_DRS_RESTORE_PROFILE_DEFAULT_SETTING: u32 = 0x53F0_381E;

/// Process-wide mutex serializing every NVAPI call (NVAPI is not documented as thread-safe).
static NVAPI_GATE: Mutex<()> = Mutex::new(());

/// Process-wide lazily loaded NVAPI dispatch table, initialized only while holding `NVAPI_GATE`.
static NVAPI_LOADED: OnceLock<Result<Option<NvApi>, PlatformError>> = OnceLock::new();

// ---------------------------------------------------------------------------
// Native NVAPI structs (#pragma pack(4))
// ---------------------------------------------------------------------------

/// `NVDRS_SETTING_V1` (12,320 bytes).
#[repr(C, packed(4))]
pub(crate) struct DrsSetting {
    pub version: u32,
    pub setting_name: [u16; UNICODE_STRING_MAX],
    pub setting_id: u32,
    pub setting_type: u32,
    pub setting_location: u32,
    pub is_current_predefined: u32,
    pub is_predefined_valid: u32,
    pub predefined_bytes: [u8; VALUE_SIZE],
    pub current_bytes: [u8; VALUE_SIZE],
}

impl DrsSetting {
    const VERSION_1: u32 = (size_of::<Self>() as u32) | (1u32 << 16);
}

/// `NVDRS_PROFILE_V1` (4,116 bytes).
#[repr(C, packed(4))]
pub(crate) struct DrsProfile {
    pub version: u32,
    pub profile_name: [u16; UNICODE_STRING_MAX],
    pub gpu_support: u32,
    pub is_predefined: u32,
    pub num_of_apps: u32,
    pub num_of_settings: u32,
}

impl DrsProfile {
    const VERSION_1: u32 = (size_of::<Self>() as u32) | (1u32 << 16);
}

/// `NVDRS_APPLICATION_V4` (20,492 bytes).
#[repr(C, packed(4))]
pub(crate) struct DrsApplication {
    pub version: u32,
    pub is_predefined: u32,
    pub app_name: [u16; UNICODE_STRING_MAX],
    pub user_friendly_name: [u16; UNICODE_STRING_MAX],
    pub launcher: [u16; UNICODE_STRING_MAX],
    pub file_in_folder: [u16; UNICODE_STRING_MAX],
    pub flags: u32,
    pub command_line: [u16; UNICODE_STRING_MAX],
}

impl DrsApplication {
    const VERSION_4: u32 = (size_of::<Self>() as u32) | (4u32 << 16);
}

/// `NVDRS_SETTING_VALUES` (414,112 bytes).
#[repr(C, packed(4))]
pub(crate) struct DrsSettingValues {
    pub version: u32,
    pub num_setting_values: u32,
    pub setting_type: u32,
    pub default_value: [u8; VALUE_SIZE],
    pub setting_values: [u8; SETTING_MAX_VALUES * VALUE_SIZE],
}

impl DrsSettingValues {
    const VERSION_1: u32 = (size_of::<Self>() as u32) | (1u32 << 16);
}

/// `NV_GET_VRR_INFO_V1` (24 bytes).
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub(crate) struct VrrInfo {
    pub version: u32,
    pub flags: u32,
    pub reserved: [u32; 4],
}

impl VrrInfo {
    const VERSION_1: u32 = (size_of::<Self>() as u32) | (1u32 << 16);

    const fn possible(self) -> bool {
        (self.flags & 2) != 0
    }

    const fn requested(self) -> bool {
        (self.flags & 4) != 0
    }
}

// Compile-time struct size & field offset verification.
const _: () = {
    assert!(size_of::<DrsSetting>() == 12320);
    assert!(offset_of!(DrsSetting, version) == 0);
    assert!(offset_of!(DrsSetting, setting_name) == 4);
    assert!(offset_of!(DrsSetting, setting_id) == 4100);
    assert!(offset_of!(DrsSetting, setting_type) == 4104);
    assert!(offset_of!(DrsSetting, setting_location) == 4108);
    assert!(offset_of!(DrsSetting, is_current_predefined) == 4112);
    assert!(offset_of!(DrsSetting, is_predefined_valid) == 4116);
    assert!(offset_of!(DrsSetting, predefined_bytes) == 4120);
    assert!(offset_of!(DrsSetting, current_bytes) == 8220);

    assert!(size_of::<DrsProfile>() == 4116);
    assert!(offset_of!(DrsProfile, profile_name) == 4);
    assert!(offset_of!(DrsProfile, num_of_settings) == 4112);

    assert!(size_of::<DrsApplication>() == 20492);
    assert!(offset_of!(DrsApplication, app_name) == 8);
    assert!(offset_of!(DrsApplication, flags) == 16392);
    assert!(offset_of!(DrsApplication, command_line) == 16396);

    assert!(size_of::<DrsSettingValues>() == 414112);
    assert!(offset_of!(DrsSettingValues, default_value) == 12);
    assert!(offset_of!(DrsSettingValues, setting_values) == 4112);

    assert!(size_of::<VrrInfo>() == 24);
};

// ---------------------------------------------------------------------------
// Direct heap zero-allocation helpers (no stack temporaries even in Debug)
// ---------------------------------------------------------------------------

fn alloc_zeroed_box<T>() -> Box<T> {
    let layout = Layout::new::<T>();
    assert!(layout.size() > 0);
    // SAFETY: `layout` has non-zero size. `alloc_zeroed` returns properly aligned zeroed
    // memory suitable for plain-old-data C structs, which we wrap into `Box<T>` after null check.
    unsafe {
        let ptr = alloc_zeroed(layout).cast::<T>();
        if ptr.is_null() {
            handle_alloc_error(layout);
        }
        Box::from_raw(ptr)
    }
}

fn alloc_zeroed_slice<T>(len: usize) -> Box<[T]> {
    let layout = Layout::array::<T>(len).expect("NVAPI buffer layout overflow");
    assert!(layout.size() > 0);
    // SAFETY: `layout` matches `[T; len]` with non-zero size. `alloc_zeroed` initializes all
    // bytes to zero, valid for plain-old-data C structs, and `Box::from_raw` owns the allocation.
    unsafe {
        let ptr = alloc_zeroed(layout).cast::<T>();
        if ptr.is_null() {
            handle_alloc_error(layout);
        }
        Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len))
    }
}

fn zero_slice_prefix<T>(slice: &mut [T], count: usize) {
    let n = count.min(slice.len());
    // SAFETY: `slice` holds `n` contiguous plain-old-data structs; zeroing `n` elements is sound.
    unsafe {
        std::ptr::write_bytes(slice.as_mut_ptr(), 0, n);
    }
}

// ---------------------------------------------------------------------------
// Function pointer types & NvApi dispatch table
// ---------------------------------------------------------------------------

type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *const std::ffi::c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type GetErrorMessageFn = unsafe extern "C" fn(i32, *mut u8) -> i32;
type CreateSessionFn = unsafe extern "C" fn(*mut isize) -> i32;
type DestroySessionFn = unsafe extern "C" fn(isize) -> i32;
type LoadSettingsFn = unsafe extern "C" fn(isize) -> i32;
type SaveSettingsFn = unsafe extern "C" fn(isize) -> i32;
type GetBaseProfileFn = unsafe extern "C" fn(isize, *mut isize) -> i32;
type GetCurrentGlobalProfileFn = unsafe extern "C" fn(isize, *mut isize) -> i32;
type GetProfileInfoFn = unsafe extern "C" fn(isize, isize, *mut DrsProfile) -> i32;
type FindProfileByNameFn = unsafe extern "C" fn(isize, *mut u16, *mut isize) -> i32;
type FindApplicationByNameFn =
    unsafe extern "C" fn(isize, *mut u16, *mut isize, *mut DrsApplication) -> i32;
type EnumProfilesFn = unsafe extern "C" fn(isize, u32, *mut isize) -> i32;
type EnumApplicationsFn =
    unsafe extern "C" fn(isize, isize, u32, *mut u32, *mut DrsApplication) -> i32;
type EnumSettingsFn = unsafe extern "C" fn(isize, isize, u32, *mut u32, *mut DrsSetting) -> i32;
type EnumAvailableSettingValuesFn =
    unsafe extern "C" fn(u32, *mut u32, *mut DrsSettingValues) -> i32;
type SetSettingFn = unsafe extern "C" fn(isize, isize, *const DrsSetting) -> i32;
type GetSettingFn = unsafe extern "C" fn(isize, isize, u32, *mut DrsSetting) -> i32;
type DeleteProfileSettingFn = unsafe extern "C" fn(isize, isize, u32) -> i32;
type RestoreProfileDefaultSettingFn = unsafe extern "C" fn(isize, isize, u32) -> i32;
type GetDriverAndBranchVersionFn = unsafe extern "C" fn(*mut u32, *mut u8) -> i32;
type GetDisplayIdByDisplayNameFn = unsafe extern "C" fn(*const u8, *mut u32) -> i32;
type GetVrrInfoFn = unsafe extern "C" fn(u32, *mut VrrInfo) -> i32;

struct NvApi {
    get_error_message: GetErrorMessageFn,
    create_session: CreateSessionFn,
    destroy_session: DestroySessionFn,
    load_settings: LoadSettingsFn,
    save_settings: SaveSettingsFn,
    get_base_profile: GetBaseProfileFn,
    get_current_global_profile: GetCurrentGlobalProfileFn,
    get_profile_info: GetProfileInfoFn,
    find_profile_by_name: FindProfileByNameFn,
    find_application_by_name: FindApplicationByNameFn,
    enum_profiles: Option<EnumProfilesFn>,
    enum_applications: Option<EnumApplicationsFn>,
    enum_settings: Option<EnumSettingsFn>,
    enum_available_setting_values: Option<EnumAvailableSettingValuesFn>,
    set_setting: SetSettingFn,
    get_setting: GetSettingFn,
    delete_profile_setting: DeleteProfileSettingFn,
    restore_profile_default_setting: RestoreProfileDefaultSettingFn,
    get_driver_and_branch_version: Option<GetDriverAndBranchVersionFn>,
    get_display_id_by_display_name: Option<GetDisplayIdByDisplayNameFn>,
    get_vrr_info: Option<GetVrrInfoFn>,
}

struct StoredSetting {
    value: NvidiaSettingValue,
    shipped: bool,
}

struct SessionGuard<'a> {
    api: &'a NvApi,
    session: isize,
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.session` is a live DRS session handle owned exclusively by this guard,
        // and the caller holds `NVAPI_GATE`.
        unsafe {
            let _ = (self.api.destroy_session)(self.session);
        }
    }
}

unsafe fn query_optional<T: Copy>(query: QueryInterfaceFn, id: u32) -> Option<T> {
    const { assert!(size_of::<T>() == size_of::<*const std::ffi::c_void>()) };
    // SAFETY: Caller guarantees `query` is the valid `nvapi_QueryInterface` export from
    // `nvapi64.dll` and `T` matches the C ABI signature of NVAPI function `id`.
    let raw = unsafe { query(id) };
    if raw.is_null() {
        None
    } else {
        // SAFETY: `raw` is a non-null function pointer returned by `nvapi_QueryInterface(id)`
        // and `T` is a pointer-sized `extern "C" fn` type.
        Some(unsafe { std::mem::transmute_copy::<*const std::ffi::c_void, T>(&raw) })
    }
}

unsafe fn query_required<T: Copy>(query: QueryInterfaceFn, id: u32) -> PlatformResult<T> {
    // SAFETY: Caller guarantees `query` and `T` match the NVAPI ordinal `id`.
    unsafe { query_optional(query, id) }.ok_or_else(|| {
        PlatformError::other(format!(
            "This NVIDIA driver has no NVAPI function 0x{id:08X}."
        ))
    })
}

impl NvApi {
    /// Loads `nvapi64.dll` strictly from System32. Caller must hold `NVAPI_GATE`.
    fn load() -> PlatformResult<Option<Self>> {
        // SAFETY: `LOAD_LIBRARY_SEARCH_SYSTEM32` restricts the search exclusively to System32,
        // preventing DLL hijacking from the application directory or CWD. The module handle is
        // intentionally retained for the process lifetime after `NvAPI_Initialize`.
        let Ok(module) =
            (unsafe { LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) })
        else {
            return Ok(None);
        };

        // SAFETY: `module` is a valid loaded handle to `nvapi64.dll`.
        let Some(export) = (unsafe { GetProcAddress(module, s!("nvapi_QueryInterface")) }) else {
            return Ok(None);
        };

        // SAFETY: `nvapi_QueryInterface` has C signature `void* (__cdecl *)(uint32_t)`.
        let query: QueryInterfaceFn = unsafe { std::mem::transmute(export) };

        // SAFETY: `QI_INITIALIZE` is `NvAPI_Initialize() -> NvAPI_Status`.
        let Some(initialize): Option<InitializeFn> =
            (unsafe { query_optional(query, QI_INITIALIZE) })
        else {
            return Ok(None);
        };

        // SAFETY: `initialize` was returned by `nvapi_QueryInterface(0x0150E828)` and we hold `NVAPI_GATE`.
        if unsafe { initialize() } != NVAPI_OK {
            return Ok(None);
        }

        // SAFETY: All 21 remaining ordinals match NVIDIA's `nvapi_interface.h` and `NvApi.cs`.
        unsafe {
            Ok(Some(Self {
                get_driver_and_branch_version: query_optional(
                    query,
                    QI_SYS_GET_DRIVER_AND_BRANCH_VERSION,
                ),
                get_display_id_by_display_name: query_optional(
                    query,
                    QI_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME,
                ),
                get_vrr_info: query_optional(query, QI_DISP_GET_VRR_INFO),
                get_error_message: query_required(query, QI_GET_ERROR_MESSAGE)?,
                create_session: query_required(query, QI_DRS_CREATE_SESSION)?,
                destroy_session: query_required(query, QI_DRS_DESTROY_SESSION)?,
                load_settings: query_required(query, QI_DRS_LOAD_SETTINGS)?,
                save_settings: query_required(query, QI_DRS_SAVE_SETTINGS)?,
                get_base_profile: query_required(query, QI_DRS_GET_BASE_PROFILE)?,
                get_current_global_profile: query_required(
                    query,
                    QI_DRS_GET_CURRENT_GLOBAL_PROFILE,
                )?,
                get_profile_info: query_required(query, QI_DRS_GET_PROFILE_INFO)?,
                find_profile_by_name: query_required(query, QI_DRS_FIND_PROFILE_BY_NAME)?,
                find_application_by_name: query_required(query, QI_DRS_FIND_APPLICATION_BY_NAME)?,
                enum_profiles: query_optional(query, QI_DRS_ENUM_PROFILES),
                enum_applications: query_optional(query, QI_DRS_ENUM_APPLICATIONS),
                enum_settings: query_optional(query, QI_DRS_ENUM_SETTINGS),
                enum_available_setting_values: query_optional(
                    query,
                    QI_DRS_ENUM_AVAILABLE_SETTING_VALUES,
                ),
                set_setting: query_required(query, QI_DRS_SET_SETTING)?,
                get_setting: query_required(query, QI_DRS_GET_SETTING)?,
                delete_profile_setting: query_required(query, QI_DRS_DELETE_PROFILE_SETTING)?,
                restore_profile_default_setting: query_required(
                    query,
                    QI_DRS_RESTORE_PROFILE_DEFAULT_SETTING,
                )?,
            }))
        }
    }

    fn check(&self, status: i32, what: &str) -> PlatformResult<()> {
        if status == NVAPI_OK {
            return Ok(());
        }
        if status == NVAPI_INVALID_USER_PRIVILEGE {
            return Err(PlatformError::permission_denied(format!(
                "{what}: the NVIDIA driver asks for admin rights."
            )));
        }
        let mut msg = [0u8; SHORT_STRING_MAX];
        // SAFETY: `msg` is a 64-byte `NvAPI_ShortString` buffer.
        let text = if unsafe { (self.get_error_message)(status, msg.as_mut_ptr()) } == NVAPI_OK {
            let end = msg.iter().position(|&b| b == 0).unwrap_or(msg.len());
            String::from_utf8_lossy(&msg[..end]).into_owned()
        } else {
            "unknown error".to_string()
        };
        Err(PlatformError::other(format!(
            "{what}: {text} (NVAPI status {status})."
        )))
    }

    fn open_session(&self) -> PlatformResult<SessionGuard<'_>> {
        let mut session: isize = 0;
        // SAFETY: `&mut session` is a valid out-pointer and caller holds `NVAPI_GATE`.
        let status = unsafe { (self.create_session)(&mut session) };
        self.check(status, "Can't open the NVIDIA driver settings")?;
        let guard = SessionGuard { api: self, session };
        // SAFETY: `guard.session` was just created by `NvAPI_DRS_CreateSession`.
        let load_status = unsafe { (self.load_settings)(guard.session) };
        self.check(load_status, "Can't read the NVIDIA driver settings")?;
        Ok(guard)
    }

    fn save(&self, session: isize) -> PlatformResult<()> {
        // SAFETY: `session` is a valid open DRS session and caller holds `NVAPI_GATE`.
        let status = unsafe { (self.save_settings)(session) };
        self.check(status, "Can't save the NVIDIA driver settings")
    }

    fn base_profile(&self, session: isize) -> PlatformResult<isize> {
        let mut profile: isize = 0;
        // SAFETY: `session` is valid and `&mut profile` is a valid out-pointer.
        let status = unsafe { (self.get_base_profile)(session, &mut profile) };
        self.check(status, "Can't find the NVIDIA base profile")?;
        Ok(profile)
    }

    fn current_global_profile(&self, session: isize) -> PlatformResult<isize> {
        let mut profile: isize = 0;
        // SAFETY: `session` is valid and `&mut profile` is a valid out-pointer.
        let status = unsafe { (self.get_current_global_profile)(session, &mut profile) };
        self.check(status, "Can't find the NVIDIA global profile")?;
        Ok(profile)
    }

    fn find_application_by_name(
        &self,
        session: isize,
        app: &str,
    ) -> PlatformResult<(i32, isize, Box<DrsApplication>)> {
        let mut name = encode_nv_unicode(app)?;
        let mut result = alloc_zeroed_box::<DrsApplication>();
        let ptr: *mut DrsApplication = &mut *result;
        // SAFETY: `result` is heap-allocated and exclusively owned; `write_unaligned` avoids
        // taking a reference to a packed field.
        unsafe {
            addr_of_mut!((*ptr).version).write_unaligned(DrsApplication::VERSION_4);
        }
        let mut found: isize = 0;
        // SAFETY: `name` has `UNICODE_STRING_MAX` `u16` elements with NUL terminator, `found`
        // and `ptr` are valid pointers.
        let status =
            unsafe { (self.find_application_by_name)(session, name.as_mut_ptr(), &mut found, ptr) };
        Ok((status, found, result))
    }

    fn find_application(
        &self,
        session: isize,
        app: &str,
    ) -> PlatformResult<(isize, Box<DrsApplication>)> {
        let (status, profile, application) = self.find_application_by_name(session, app)?;
        if status == NVAPI_EXECUTABLE_NOT_FOUND || status == NVAPI_PROFILE_NOT_FOUND {
            return Ok((0, application));
        }
        if status == NVAPI_EXECUTABLE_PATH_AMBIGUOUS {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the driver returned an ambiguous executable",
            ));
        }
        self.check(
            status,
            &format!("Can't look up {app} in the NVIDIA profiles"),
        )?;
        Ok((profile, application))
    }

    fn look_up(&self, session: isize, app: &str) -> PlatformResult<isize> {
        let (status, profile, _) = self.find_application_by_name(session, app)?;
        if status == NVAPI_EXECUTABLE_NOT_FOUND
            || status == NVAPI_PROFILE_NOT_FOUND
            || status == NVAPI_EXECUTABLE_PATH_AMBIGUOUS
        {
            return Ok(0);
        }
        self.check(
            status,
            &format!("Cannot look up {app} in the NVIDIA profiles"),
        )?;
        Ok(profile)
    }

    fn find_profile(&self, session: isize, profile_name: &str) -> PlatformResult<isize> {
        let mut name = encode_nv_unicode(profile_name)?;
        let mut profile: isize = 0;
        // SAFETY: `name` is a NUL-terminated `NvAPI_UnicodeString` buffer and `&mut profile` is valid.
        let status =
            unsafe { (self.find_profile_by_name)(session, name.as_mut_ptr(), &mut profile) };
        if status == NVAPI_PROFILE_NOT_FOUND {
            return Ok(0);
        }
        self.check(
            status,
            &format!(
                "Can't look up NVIDIA profile \"{}\"",
                printable(profile_name)
            ),
        )?;
        Ok(profile)
    }

    fn profile_info(&self, session: isize, profile: isize) -> PlatformResult<NvidiaProfile> {
        let mut info = alloc_zeroed_box::<DrsProfile>();
        let info_ptr: *mut DrsProfile = &mut *info;
        // SAFETY: `info` is heap-allocated and exclusively owned.
        unsafe {
            addr_of_mut!((*info_ptr).version).write_unaligned(DrsProfile::VERSION_1);
        }
        // SAFETY: `session`, `profile`, and `info_ptr` are valid.
        let status = unsafe { (self.get_profile_info)(session, profile, info_ptr) };
        self.check(status, "Can't read an NVIDIA profile")?;

        let ptr: *const DrsProfile = &*info;
        // SAFETY: `ptr` points to a valid `DrsProfile`; `read_nv_unicode` and `read_unaligned`
        // avoid creating unaligned references to packed fields.
        unsafe {
            let name = read_nv_unicode_lossy(addr_of!((*ptr).profile_name).cast::<u16>());
            let predefined = addr_of!((*ptr).is_predefined).read_unaligned() != 0;
            let settings = addr_of!((*ptr).num_of_settings).read_unaligned() as i32;
            let programs = addr_of!((*ptr).num_of_apps).read_unaligned() as i32;
            Ok(NvidiaProfile {
                name,
                predefined,
                settings,
                programs,
            })
        }
    }

    fn profiles(&self, session: isize) -> PlatformResult<Vec<isize>> {
        let enum_profiles = self
            .enum_profiles
            .ok_or_else(|| PlatformError::other("This NVIDIA driver cannot list its profiles."))?;
        let mut profiles = Vec::new();
        for index in 0u32.. {
            let mut handle: isize = 0;
            // SAFETY: `session` is valid and `&mut handle` is a valid out-pointer.
            let status = unsafe { enum_profiles(session, index, &mut handle) };
            if status == NVAPI_END_ENUMERATION {
                return Ok(profiles);
            }
            self.check(status, "Cannot list the NVIDIA profiles")?;
            if index == MAX_PROFILES {
                return Err(PlatformError::other(
                    "The NVIDIA driver listed more profiles than Zeroframe reads.",
                ));
            }
            profiles.push(handle);
        }
        unreachable!()
    }

    fn dedicated_application(
        &self,
        session: isize,
        app: &str,
    ) -> PlatformResult<(isize, NvidiaAppTarget)> {
        let (handle, binding) = self.find_application(session, app)?;
        if handle == 0 {
            return Err(NvidiaAppSafety::refuse(
                app,
                "no dedicated existing profile was found",
            ));
        }
        if handle == -1
            || handle == self.base_profile(session)?
            || handle == self.current_global_profile(session)?
        {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the executable is bound to a global profile",
            ));
        }
        let profile = self.profile_info(session, handle)?;
        let names = NvidiaAppSafety::allowed_bindings(app);
        if profile.programs < 1 || (profile.programs as usize) > names.len() {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the profile is shared with another program",
            ));
        }
        let binding_ptr: *const DrsApplication = &*binding;
        if !app_same_name(binding_ptr, app)?
            || !app_is_simple(binding_ptr)
            || self.find_profile(session, &profile.name)? != handle
        {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the requested executable binding is not an unqualified, dedicated program",
            ));
        }

        let (bindings, foreign_names) = self.scan_bindings(session, app, handle, &names)?;
        let target = NvidiaAppSafety::certify(app, &profile, &bindings, &foreign_names)?;
        for listed in &bindings {
            let (matching, result) = self.find_application(session, &listed.name)?;
            let result_ptr: *const DrsApplication = &*result;
            // SAFETY: `result_ptr` points to a valid `DrsApplication`.
            let is_predefined =
                unsafe { addr_of!((*result_ptr).is_predefined).read_unaligned() != 0 };
            if matching != handle
                || !app_same_name(result_ptr, &listed.name)?
                || !app_is_simple(result_ptr)
                || is_predefined != listed.predefined
            {
                return Err(NvidiaAppSafety::refuse(
                    app,
                    "an enumerated executable did not resolve to the same binding",
                ));
            }
        }
        Ok((handle, target))
    }

    fn scan_bindings(
        &self,
        session: isize,
        app: &str,
        selected: isize,
        possible_names: &[&str],
    ) -> PlatformResult<(Vec<NvidiaAppSafetyBinding>, BTreeSet<String>)> {
        let (Some(enum_profiles), Some(enum_applications)) =
            (self.enum_profiles, self.enum_applications)
        else {
            return Err(NvidiaAppSafety::refuse(
                app,
                "the driver cannot verify all executable bindings",
            ));
        };

        let mut bindings = Vec::new();
        let mut foreign = BTreeSet::new();
        let mut remaining = MAX_SCAN_BINDINGS;
        let mut batch = alloc_zeroed_slice::<DrsApplication>(PROGRAM_BATCH as usize);

        for index in 0..MAX_PROFILES {
            let mut handle: isize = 0;
            // SAFETY: `session` is valid and `&mut handle` is a valid out-pointer.
            let result = unsafe { enum_profiles(session, index, &mut handle) };
            if result == NVAPI_END_ENUMERATION {
                return Ok((bindings, foreign));
            }
            self.check(result, "Can't verify NVIDIA profile bindings")?;

            let mut entry: u32 = 0;
            loop {
                if remaining == 0 {
                    return Err(NvidiaAppSafety::refuse(
                        app,
                        "the driver returned too many bindings to verify",
                    ));
                }
                let asked = PROGRAM_BATCH.min(remaining);
                zero_slice_prefix(&mut batch, asked as usize);
                for i in 0..asked as usize {
                    let item_ptr = addr_of_mut!(batch[i]);
                    // SAFETY: `item_ptr` points to element `i` of our heap-allocated batch.
                    unsafe {
                        addr_of_mut!((*item_ptr).version)
                            .write_unaligned(DrsApplication::VERSION_4);
                    }
                }
                let mut count = asked;
                // SAFETY: `batch` has at least `asked` elements initialized with `Version4`.
                let status = unsafe {
                    enum_applications(session, handle, entry, &mut count, batch.as_mut_ptr())
                };
                if status == NVAPI_END_ENUMERATION && count == 0 {
                    break;
                }
                if status == NVAPI_END_ENUMERATION && app_same_name(addr_of!(batch[0]), "")? {
                    break;
                }
                self.check(status, "Can't verify NVIDIA application bindings")?;
                if count == 0 || count > asked {
                    return Err(NvidiaAppSafety::refuse(
                        app,
                        "the driver returned an incomplete application list",
                    ));
                }
                remaining -= count;
                for i in 0..count as usize {
                    let item_ptr = addr_of!(batch[i]);
                    if handle == selected {
                        let name = app_name_strict(item_ptr)?;
                        let simple = app_is_simple(item_ptr);
                        // SAFETY: `item_ptr` is valid within `batch[..count]`.
                        let predefined =
                            unsafe { addr_of!((*item_ptr).is_predefined).read_unaligned() != 0 };
                        bindings.push(NvidiaAppSafetyBinding {
                            name,
                            simple,
                            predefined,
                        });
                        if bindings.len() > possible_names.len() {
                            return Err(NvidiaAppSafety::refuse(
                                app,
                                "the profile is shared with another program",
                            ));
                        }
                        continue;
                    }
                    for &candidate in possible_names {
                        if app_same_file_name(item_ptr, candidate)? {
                            foreign.insert(candidate.to_string());
                        }
                    }
                }
                if count < asked {
                    break;
                }
                entry += count;
            }
        }

        Err(NvidiaAppSafety::refuse(
            app,
            "the driver did not enumerate all executable bindings",
        ))
    }

    fn get_setting(
        &self,
        session: isize,
        profile: isize,
        id: u32,
    ) -> PlatformResult<Option<StoredSetting>> {
        let mut setting = alloc_zeroed_box::<DrsSetting>();
        let setting_ptr: *mut DrsSetting = &mut *setting;
        // SAFETY: `setting` is heap-allocated and exclusively owned.
        unsafe {
            addr_of_mut!((*setting_ptr).version).write_unaligned(DrsSetting::VERSION_1);
        }
        // SAFETY: `session`, `profile`, and `setting_ptr` are valid.
        let status = unsafe { (self.get_setting)(session, profile, id, setting_ptr) };
        if status == NVAPI_SETTING_NOT_FOUND {
            return Ok(None);
        }
        self.check(status, &format!("Can't read NVIDIA setting 0x{id:08X}"))?;

        let ptr: *const DrsSetting = &*setting;
        // SAFETY: `ptr` points to a valid `DrsSetting` filled by `NvAPI_DRS_GetSetting`.
        let (setting_type, location, is_current_predefined, is_predefined_valid, current_value) = unsafe {
            let st = addr_of!((*ptr).setting_type).read_unaligned();
            let loc = addr_of!((*ptr).setting_location).read_unaligned();
            let cur_pre = addr_of!((*ptr).is_current_predefined).read_unaligned();
            let pre_valid = addr_of!((*ptr).is_predefined_valid).read_unaligned();
            let cur_bytes = std::slice::from_raw_parts(
                addr_of!((*ptr).current_bytes).cast::<u8>(),
                size_of::<u32>(),
            );
            let cur_val =
                u32::from_le_bytes([cur_bytes[0], cur_bytes[1], cur_bytes[2], cur_bytes[3]]);
            (st, loc, cur_pre, pre_valid, cur_val)
        };

        if setting_type != DWORD_TYPE {
            return Err(PlatformError::other(format!(
                "NVIDIA setting 0x{id:08X} isn't a number."
            )));
        }
        let source = setting_source(location)?;
        Ok(Some(StoredSetting {
            value: NvidiaSettingValue {
                value: current_value,
                source,
                user_value: is_current_predefined == 0,
            },
            shipped: source == NvidiaSettingSource::Profile && is_predefined_valid != 0,
        }))
    }

    fn set_setting(
        &self,
        session: isize,
        profile: isize,
        id: u32,
        value: u32,
    ) -> PlatformResult<()> {
        let mut setting = alloc_zeroed_box::<DrsSetting>();
        let ptr: *mut DrsSetting = &mut *setting;
        // SAFETY: `ptr` is exclusively owned heap memory; writing via raw pointers avoids packed refs.
        unsafe {
            addr_of_mut!((*ptr).version).write_unaligned(DrsSetting::VERSION_1);
            addr_of_mut!((*ptr).setting_id).write_unaligned(id);
            addr_of_mut!((*ptr).setting_type).write_unaligned(DWORD_TYPE);
            let bytes = value.to_le_bytes();
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                addr_of_mut!((*ptr).current_bytes).cast::<u8>(),
                bytes.len(),
            );
        }
        // SAFETY: `session`, `profile`, and `ptr` are valid.
        let status = unsafe { (self.set_setting)(session, profile, ptr) };
        self.check(status, &format!("Can't set NVIDIA setting 0x{id:08X}"))
    }

    fn restore_setting(&self, session: isize, profile: isize, id: u32) -> PlatformResult<()> {
        // SAFETY: `session` and `profile` are valid.
        let status = unsafe { (self.restore_profile_default_setting)(session, profile, id) };
        self.check(status, &format!("Can't restore NVIDIA setting 0x{id:08X}"))
    }

    fn delete_setting(&self, session: isize, profile: isize, id: u32) -> PlatformResult<()> {
        // SAFETY: `session` and `profile` are valid.
        let status = unsafe { (self.delete_profile_setting)(session, profile, id) };
        if status != NVAPI_SETTING_NOT_FOUND {
            self.check(status, &format!("Can't remove NVIDIA setting 0x{id:08X}"))?;
        }
        Ok(())
    }

    fn driver_version(&self) -> PlatformResult<Option<(u32, String)>> {
        let Some(func) = self.get_driver_and_branch_version else {
            return Ok(None);
        };
        let mut version = 0u32;
        let mut branch = [0u8; SHORT_STRING_MAX];
        // SAFETY: `version` and `branch` (64 bytes `NvAPI_ShortString`) are valid out-buffers.
        let status = unsafe { func(&mut version, branch.as_mut_ptr()) };
        self.check(status, "Can't read the NVIDIA driver version")?;
        let end = branch.iter().position(|&b| b == 0).unwrap_or(branch.len());
        let branch_str = String::from_utf8_lossy(&branch[..end]).into_owned();
        Ok(Some((version, branch_str)))
    }

    fn display_id(&self, device: &str) -> Option<u32> {
        let func = self.get_display_id_by_display_name?;
        if device.len() >= DISPLAY_NAME_MAX || !device.is_ascii() || device.contains('\0') {
            return None;
        }
        let mut name = [0u8; DISPLAY_NAME_MAX];
        name[..device.len()].copy_from_slice(device.as_bytes());
        name[device.len()] = 0;
        let mut id = 0u32;
        // SAFETY: `name` is a NUL-terminated ASCII GDI device name and `&mut id` is valid.
        if unsafe { func(name.as_ptr(), &mut id) } == NVAPI_OK {
            Some(id)
        } else {
            None
        }
    }

    fn vrr(&self, display_id: u32) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        let Some(func) = self.get_vrr_info else {
            return Ok(None);
        };
        let mut info = VrrInfo {
            version: VrrInfo::VERSION_1,
            flags: 0,
            reserved: [0; 4],
        };
        // SAFETY: `info` is initialized with `NV_GET_VRR_INFO_V1` version header.
        let status = unsafe { func(display_id, &mut info) };
        self.check(status, "Can't read the NVIDIA G-SYNC state")?;
        Ok(Some(NvidiaDisplayInfo {
            vrr_possible: info.possible(),
            vrr_requested: info.requested(),
        }))
    }
}

// ---------------------------------------------------------------------------
// ProfileReader (reusable heap buffers for Snapshot)
// ---------------------------------------------------------------------------

struct ProfileReader<'a> {
    api: &'a NvApi,
    session: isize,
    programs_buf: Option<Box<[DrsApplication]>>,
    settings_buf: Option<Box<[DrsSetting]>>,
    values_buf: Option<Box<DrsSettingValues>>,
}

impl<'a> ProfileReader<'a> {
    fn new(api: &'a NvApi, session: isize) -> Self {
        Self {
            api,
            session,
            programs_buf: None,
            settings_buf: None,
            values_buf: None,
        }
    }

    fn programs(&mut self, profile: isize, listed: i32) -> PlatformResult<Vec<NvidiaProgram>> {
        let enum_applications = self.api.enum_applications.ok_or_else(|| {
            PlatformError::other("This NVIDIA driver cannot list the programs of a profile.")
        })?;
        let buf = self
            .programs_buf
            .get_or_insert_with(|| alloc_zeroed_slice::<DrsApplication>(PROGRAM_BATCH as usize));
        let mut programs = Vec::new();
        let mut start: u32 = 0;

        loop {
            let cap_left = u64::from(MAX_ENTRIES) - u64::from(start) + 1;
            let asked =
                (u64::from(batch_size(listed, start as i32, PROGRAM_BATCH)).min(cap_left)) as u32;
            zero_slice_prefix(buf, asked as usize);
            for i in 0..asked as usize {
                let ptr = addr_of_mut!(buf[i]);
                // SAFETY: `ptr` points into our heap-allocated `DrsApplication` slice.
                unsafe {
                    addr_of_mut!((*ptr).version).write_unaligned(DrsApplication::VERSION_4);
                }
            }
            let mut count = asked;
            // SAFETY: `buf` has at least `asked` initialized `DrsApplication` entries.
            let status = unsafe {
                enum_applications(self.session, profile, start, &mut count, buf.as_mut_ptr())
            };
            if status == NVAPI_END_ENUMERATION {
                return Ok(programs);
            }
            self.api
                .check(status, "Cannot list the programs of an NVIDIA profile")?;
            if count == 0 {
                return Err(PlatformError::other(
                    "The NVIDIA driver returned no programs before the end of enumeration.",
                ));
            }
            if count > asked {
                return Err(PlatformError::other(
                    "The NVIDIA driver listed more programs than Zeroframe asked for.",
                ));
            }
            if u64::from(start) + u64::from(count) > u64::from(MAX_ENTRIES) {
                return Err(PlatformError::other(
                    "An NVIDIA profile lists more programs than Zeroframe reads.",
                ));
            }
            for i in 0..count as usize {
                programs.push(decode_program(addr_of!(buf[i]))?);
            }
            start += count;
        }
    }

    fn settings(
        &mut self,
        profile: isize,
        stored: i32,
    ) -> PlatformResult<Vec<NvidiaStoredSetting>> {
        let enum_settings = self.api.enum_settings.ok_or_else(|| {
            PlatformError::other("This NVIDIA driver cannot list the settings of a profile.")
        })?;
        let buf = self
            .settings_buf
            .get_or_insert_with(|| alloc_zeroed_slice::<DrsSetting>(SETTING_BATCH as usize));
        let mut settings = Vec::new();
        let mut start: u32 = 0;

        loop {
            let cap_left = u64::from(MAX_ENTRIES) - u64::from(start) + 1;
            let asked =
                (u64::from(batch_size(stored, start as i32, SETTING_BATCH)).min(cap_left)) as u32;
            zero_slice_prefix(buf, asked as usize);
            let max_bytes = BINARY_DATA_MAX.to_le_bytes();
            for i in 0..asked as usize {
                let ptr = addr_of_mut!(buf[i]);
                // SAFETY: `ptr` points into our heap-allocated `DrsSetting` slice.
                // Setting `valueLength = BINARY_DATA_MAX` tells NVAPI our binary buffer capacity.
                unsafe {
                    addr_of_mut!((*ptr).version).write_unaligned(DrsSetting::VERSION_1);
                    std::ptr::copy_nonoverlapping(
                        max_bytes.as_ptr(),
                        addr_of_mut!((*ptr).predefined_bytes).cast::<u8>(),
                        max_bytes.len(),
                    );
                    std::ptr::copy_nonoverlapping(
                        max_bytes.as_ptr(),
                        addr_of_mut!((*ptr).current_bytes).cast::<u8>(),
                        max_bytes.len(),
                    );
                }
            }
            let mut count = asked;
            // SAFETY: `buf` has at least `asked` initialized `DrsSetting` entries.
            let status = unsafe {
                enum_settings(self.session, profile, start, &mut count, buf.as_mut_ptr())
            };
            if status == NVAPI_END_ENUMERATION {
                return Ok(settings);
            }
            self.api
                .check(status, "Cannot read the settings of an NVIDIA profile")?;
            if count == 0 {
                // NVAPI returns NVAPI_OK with count == 0 when no more readable settings remain.
                return Ok(settings);
            }
            if count > asked {
                return Err(PlatformError::other(
                    "The NVIDIA driver returned more settings than Zeroframe asked for.",
                ));
            }
            if u64::from(start) + u64::from(count) > u64::from(MAX_ENTRIES) {
                return Err(PlatformError::other(
                    "An NVIDIA profile stores more settings than Zeroframe reads.",
                ));
            }
            for i in 0..count as usize {
                let ptr = addr_of!(buf[i]);
                // SAFETY: `ptr` is valid within `buf[..count]`.
                let loc = unsafe { addr_of!((*ptr).setting_location).read_unaligned() };
                if loc == CURRENT_PROFILE_LOCATION {
                    settings.push(decode_stored_setting(ptr)?);
                }
            }
            start += count;
        }
    }

    fn default(&mut self, setting: u32) -> PlatformResult<Option<NvidiaTypedValue>> {
        let enum_values = self.api.enum_available_setting_values.ok_or_else(|| {
            PlatformError::other("This NVIDIA driver cannot give the defaults of its settings.")
        })?;
        let values = self
            .values_buf
            .get_or_insert_with(alloc_zeroed_box::<DrsSettingValues>);
        let ptr: *mut DrsSettingValues = &mut **values;
        // SAFETY: `ptr` points to our heap-allocated 414 KB `DrsSettingValues` struct.
        unsafe {
            std::ptr::write_bytes(ptr, 0, 1);
            addr_of_mut!((*ptr).version).write_unaligned(DrsSettingValues::VERSION_1);
            let max_bytes = BINARY_DATA_MAX.to_le_bytes();
            std::ptr::copy_nonoverlapping(
                max_bytes.as_ptr(),
                addr_of_mut!((*ptr).default_value).cast::<u8>(),
                max_bytes.len(),
            );
            let base = addr_of_mut!((*ptr).setting_values).cast::<u8>();
            for i in 0..SETTING_MAX_VALUES {
                std::ptr::copy_nonoverlapping(
                    max_bytes.as_ptr(),
                    base.add(i * VALUE_SIZE),
                    max_bytes.len(),
                );
            }
        }
        let mut count = SETTING_MAX_VALUES as u32;
        // SAFETY: `ptr` is a valid heap-allocated `DrsSettingValues` with `Version1`.
        let status = unsafe { enum_values(setting, &mut count, ptr) };
        if status == NVAPI_SETTING_NOT_FOUND {
            return Ok(None);
        }
        self.api.check(
            status,
            &format!("Cannot read the default of NVIDIA setting 0x{setting:08X}"),
        )?;

        // SAFETY: `ptr` was populated by `NvAPI_DRS_EnumAvailableSettingValues`; `[u8]` has
        // alignment 1 so creating a byte slice from `default_value` is always aligned and sound.
        let (setting_type, default_slice) = unsafe {
            let st = addr_of!((*ptr).setting_type).read_unaligned();
            let slice =
                std::slice::from_raw_parts(addr_of!((*ptr).default_value).cast::<u8>(), VALUE_SIZE);
            (st, slice)
        };
        Ok(Some(decode_value(setting, setting_type, default_slice)?))
    }
}

pub(crate) fn batch_size(counted: i32, read: i32, batch: u32) -> u32 {
    if read <= counted {
        ((i64::from(counted) - i64::from(read) + 1).min(i64::from(batch))) as u32
    } else {
        batch
    }
}

// ---------------------------------------------------------------------------
// SnapshotRead (lazy per-handle cache for Snapshot)
// ---------------------------------------------------------------------------

struct SnapshotRead<'a> {
    api: &'a NvApi,
    session: isize,
    reader: ProfileReader<'a>,
    infos: HashMap<isize, NvidiaProfile>,
    programs: HashMap<isize, Vec<NvidiaProgram>>,
    profiles: HashMap<isize, NvidiaSnapshotProfile>,
}

impl<'a> SnapshotRead<'a> {
    fn new(api: &'a NvApi, session: isize) -> Self {
        Self {
            api,
            session,
            reader: ProfileReader::new(api, session),
            infos: HashMap::new(),
            programs: HashMap::new(),
            profiles: HashMap::new(),
        }
    }

    fn take(
        &mut self,
        programs: &[String],
        settings: &[u32],
        customized: bool,
    ) -> PlatformResult<NvidiaSnapshot> {
        let version = self
            .api
            .driver_version()?
            .map(|(ver, _)| format!("{}.{:02}", ver / 100, ver % 100));

        let mut defaults = BTreeMap::new();
        for &setting in settings {
            if !defaults.contains_key(&setting)
                && let Some(val) = self.reader.default(setting)?
            {
                defaults.insert(setting, val);
            }
        }

        let base_handle = self.api.base_profile(self.session)?;
        let base_profile = self.profile(base_handle)?;
        let global_handle = self.api.current_global_profile(self.session)?;
        let mut global = self.profile(global_handle)?;
        if global.name == base_profile.name {
            global = base_profile.clone();
        }

        let all = if !programs.is_empty() || customized {
            self.api.profiles(self.session)?
        } else {
            Vec::new()
        };

        let bindings_by_file = if !programs.is_empty() {
            Some(self.index_bindings(&all, programs)?)
        } else {
            None
        };

        let mut lookups = Vec::with_capacity(programs.len());
        if let Some(ref index) = bindings_by_file {
            for program in programs {
                lookups.push(self.lookup(program, index, global_handle)?);
            }
        }

        let mut changed = Vec::new();
        if customized {
            for &handle in &all {
                let profile = self.profile(handle)?;
                if NvidiaProfileRead::is_customized(&profile) {
                    changed.push(profile);
                }
            }
        }

        Ok(NvidiaSnapshot {
            driver_version: version,
            base: base_profile,
            global,
            lookups,
            defaults,
            customized: changed,
        })
    }

    fn index_bindings(
        &mut self,
        all: &[isize],
        programs: &[String],
    ) -> PlatformResult<HashMap<String, Vec<(isize, NvidiaBinding)>>> {
        let mut index: HashMap<String, Vec<(isize, NvidiaBinding)>> = HashMap::new();
        for program in programs {
            index.entry(program.to_ascii_lowercase()).or_default();
        }
        for &handle in all {
            let profile_name = self.info(handle)?.name;
            let entries = self.programs(handle)?;
            for entry in entries {
                let tail = match entry.name.rfind(['/', '\\']) {
                    Some(i) => &entry.name[i + 1..],
                    None => &entry.name,
                };
                if let Some(list) = index.get_mut(&tail.to_ascii_lowercase()) {
                    list.push((
                        handle,
                        NvidiaBinding {
                            profile_name: profile_name.clone(),
                            program: entry,
                        },
                    ));
                }
            }
        }
        Ok(index)
    }

    fn lookup(
        &mut self,
        program: &str,
        bindings_by_file: &HashMap<String, Vec<(isize, NvidiaBinding)>>,
        global_handle: isize,
    ) -> PlatformResult<NvidiaLookup> {
        let found = bindings_by_file
            .get(&program.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let bindings: Vec<NvidiaBinding> = found.iter().map(|(_, b)| b.clone()).collect();
        if bindings.is_empty() {
            return Ok(NvidiaProfileRead::lookup(
                program,
                bindings,
                |_| unreachable!(),
                || None,
            ));
        }
        if found.len() == 1
            && found[0].1.program.name.eq_ignore_ascii_case(program)
            && found[0].1.program.simple()
        {
            let profile = self.profile(found[0].0)?;
            return Ok(NvidiaProfileRead::lookup(
                program,
                bindings,
                move |_| profile,
                || None,
            ));
        }

        let bare = match self.api.look_up(self.session, program)? {
            0 => None,
            -1 => Some(self.profile(global_handle)?),
            handle => Some(self.profile(handle)?),
        };
        Ok(NvidiaProfileRead::lookup(
            program,
            bindings,
            |_| unreachable!(),
            move || bare,
        ))
    }

    fn info(&mut self, handle: isize) -> PlatformResult<NvidiaProfile> {
        if let Some(cached) = self.infos.get(&handle) {
            return Ok(cached.clone());
        }
        let info = self.api.profile_info(self.session, handle)?;
        self.infos.insert(handle, info.clone());
        Ok(info)
    }

    fn programs(&mut self, handle: isize) -> PlatformResult<Vec<NvidiaProgram>> {
        if let Some(cached) = self.programs.get(&handle) {
            return Ok(cached.clone());
        }
        let info = self.info(handle)?;
        let list = self.reader.programs(handle, info.programs)?;
        if info.programs < 0 || list.len() != info.programs as usize {
            return Err(PlatformError::other(format!(
                "The NVIDIA driver listed {} programs of the {} in profile \"{}\".",
                list.len(),
                info.programs,
                printable(&info.name)
            )));
        }
        self.programs.insert(handle, list.clone());
        Ok(list)
    }

    fn profile(&mut self, handle: isize) -> PlatformResult<NvidiaSnapshotProfile> {
        if let Some(cached) = self.profiles.get(&handle) {
            return Ok(cached.clone());
        }
        let info = self.info(handle)?;
        let progs = self.programs(handle)?;
        let sets = self.reader.settings(handle, info.settings)?;
        let profile = NvidiaSnapshotProfile {
            name: info.name,
            predefined: info.predefined,
            programs: progs,
            settings: sets,
        };
        self.profiles.insert(handle, profile.clone());
        Ok(profile)
    }
}

// ---------------------------------------------------------------------------
// Public adapter: WindowsNvidiaProfiles
// ---------------------------------------------------------------------------

/// NVIDIA driver profile database and read-only display/driver queries through NVAPI.
/// All calls are serialized behind the process-wide `NVAPI_GATE` mutex.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsNvidiaProfiles;

impl WindowsNvidiaProfiles {
    pub const fn new() -> Self {
        Self
    }

    fn with_loaded<T, F>(&self, f: F) -> PlatformResult<T>
    where
        F: FnOnce(Option<&NvApi>) -> PlatformResult<T>,
    {
        let _gate = NVAPI_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let loaded = NVAPI_LOADED.get_or_init(NvApi::load);
        match loaded {
            Ok(opt) => f(opt.as_ref()),
            Err(err) => Err(err.clone()),
        }
    }

    fn with_session<T, F>(&self, f: F) -> PlatformResult<T>
    where
        F: FnOnce(&NvApi, isize) -> PlatformResult<T>,
    {
        self.with_loaded(|opt| {
            let api = opt.ok_or_else(|| PlatformError::other("No NVIDIA driver."))?;
            let session = api.open_session()?;
            f(api, session.session)
        })
    }

    /// Raw NVIDIA driver version (`61088` for `610.88`) and branch (`"r610_85"`).
    /// Returns `Ok(None)` when no NVIDIA driver is present or the driver lacks the call.
    pub fn driver_version(&self) -> PlatformResult<Option<(u32, String)>> {
        self.with_loaded(|opt| match opt {
            Some(api) => api.driver_version(),
            None => Ok(None),
        })
    }

    /// Formatted NVIDIA driver version (`"610.88"`) and branch for `ChecklistSources::nvidia_driver`.
    pub fn driver_info(&self) -> PlatformResult<Option<NvidiaDriverInfo>> {
        Ok(self
            .driver_version()?
            .map(|(version, branch)| NvidiaDriverInfo {
                version: format!("{}.{:02}", version / 100, version % 100),
                branch,
            }))
    }

    /// NVAPI display ID for an active GDI device name such as `\\.\DISPLAY1`.
    pub fn display_id(&self, device: &str) -> Option<u32> {
        self.with_loaded(|opt| Ok(opt.and_then(|api| api.display_id(device))))
            .ok()
            .flatten()
    }

    /// G-SYNC / VRR state for an NVAPI display ID.
    pub fn vrr(&self, display_id: u32) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        self.with_loaded(|opt| match opt {
            Some(api) => api.vrr(display_id),
            None => Ok(None),
        })
    }

    /// Combined `display_id(device)` + `vrr(id)` under a single `NVAPI_GATE` acquisition
    /// for `ChecklistSources::nvidia_display`.
    pub fn nvidia_display(&self, device: &str) -> PlatformResult<Option<NvidiaDisplayInfo>> {
        self.with_loaded(|opt| match opt {
            Some(api) => match api.display_id(device) {
                Some(id) => api.vrr(id),
                None => Ok(None),
            },
            None => Ok(None),
        })
    }
}

impl NvidiaProfiles for WindowsNvidiaProfiles {
    fn is_available(&self) -> bool {
        self.with_loaded(|opt| Ok(opt.is_some())).unwrap_or(false)
    }

    fn read_app(&self, app: &str, setting: u32) -> PlatformResult<NvidiaAppSetting> {
        self.with_session(|api, session| {
            let (handle, target) = api.dedicated_application(session, app)?;
            let effective = api.get_setting(session, handle, setting)?.map(|s| s.value);
            Ok(NvidiaAppSetting { target, effective })
        })
    }

    fn update_app(
        &self,
        app: &str,
        setting: u32,
        target: &NvidiaAppTarget,
        expected: Option<u32>,
        value: Option<u32>,
        restoring: bool,
        before_write: &mut dyn FnMut() -> PlatformResult<()>,
    ) -> PlatformResult<()> {
        self.with_session(|api, session| {
            let stage_result: PlatformResult<bool> = (|| {
                let (handle, current_target) = api.dedicated_application(session, app)?;
                let current_setting = api.get_setting(session, handle, setting)?;
                let current = NvidiaAppSetting {
                    target: current_target,
                    effective: current_setting.as_ref().map(|s| s.value.clone()),
                };
                if !NvidiaAppSafety::needs_write(app, &current, target, expected, value, restoring)?
                {
                    return Ok(false);
                }
                before_write()?;
                if let Some(number) = value {
                    api.set_setting(session, handle, setting, number)?;
                } else if api
                    .get_setting(session, handle, setting)?
                    .is_some_and(|s| s.shipped)
                {
                    api.restore_setting(session, handle, setting)?;
                } else {
                    api.delete_setting(session, handle, setting)?;
                }
                Ok(true)
            })();

            let changed = match stage_result {
                Ok(changed) => changed,
                Err(PlatformError::PermissionDenied(msg)) | Err(PlatformError::Other(msg)) => {
                    // Nothing reached Save; discard any staged change with this session.
                    return Err(PlatformError::nvidia_profile_refused(msg));
                }
                Err(other) => return Err(other),
            };

            if changed {
                // A failed Save can be ambiguous; keep its raw error for guarded recovery.
                api.save(session)?;
            }
            Ok(())
        })
    }

    fn snapshot(
        &self,
        programs: &[String],
        settings: &[u32],
        customized: bool,
    ) -> PlatformResult<NvidiaSnapshot> {
        self.with_session(|api, session| {
            let mut reader = SnapshotRead::new(api, session);
            reader.take(programs, settings, customized)
        })
    }
}

// ---------------------------------------------------------------------------
// Decoding helpers (unaligned-safe & CP_ACP ANSI round-trip)
// ---------------------------------------------------------------------------

fn encode_nv_unicode(text: &str) -> PlatformResult<Vec<u16>> {
    if text.contains('\0') {
        return Err(PlatformError::invalid_data(format!(
            "Not a valid NVIDIA profile or program name: {}",
            printable(text)
        )));
    }
    let mut buf = vec![0u16; UNICODE_STRING_MAX];
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() >= UNICODE_STRING_MAX {
        return Err(PlatformError::invalid_data(format!(
            "Not a valid NVIDIA profile or program name: {}",
            printable(text)
        )));
    }
    buf[..units.len()].copy_from_slice(&units);
    buf[units.len()] = 0;
    Ok(buf)
}

unsafe fn read_nv_unicode_strict(ptr: *const u16) -> PlatformResult<String> {
    let mut units = Vec::new();
    for i in 0..UNICODE_STRING_MAX {
        // SAFETY: Caller guarantees `ptr` points to `UNICODE_STRING_MAX` `u16` code units.
        let ch = unsafe { ptr.add(i).read_unaligned() };
        if ch == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        units.push(ch);
    }
    Err(PlatformError::other(
        "The NVIDIA driver returned a name without a terminating NUL.",
    ))
}

unsafe fn read_nv_unicode_lossy(ptr: *const u16) -> String {
    let mut units = Vec::new();
    for i in 0..UNICODE_STRING_MAX {
        // SAFETY: Caller guarantees `ptr` points to `UNICODE_STRING_MAX` `u16` code units.
        let ch = unsafe { ptr.add(i).read_unaligned() };
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    String::from_utf16_lossy(&units)
}

fn app_name_strict(ptr: *const DrsApplication) -> PlatformResult<String> {
    // SAFETY: `ptr` points to a valid `DrsApplication` containing `app_name: [u16; 2048]`.
    unsafe { read_nv_unicode_strict(addr_of!((*ptr).app_name).cast::<u16>()) }
}

fn app_same_name(ptr: *const DrsApplication, app: &str) -> PlatformResult<bool> {
    Ok(app_name_strict(ptr)?.eq_ignore_ascii_case(app))
}

fn app_same_file_name(ptr: *const DrsApplication, app: &str) -> PlatformResult<bool> {
    let full = app_name_strict(ptr)?;
    let tail = match full.rfind(['/', '\\']) {
        Some(idx) => &full[idx + 1..],
        None => &full,
    };
    Ok(tail.eq_ignore_ascii_case(app))
}

fn app_is_simple(ptr: *const DrsApplication) -> bool {
    // SAFETY: `ptr` points to a valid `DrsApplication`; `read_unaligned` avoids packed references.
    unsafe {
        let flags = addr_of!((*ptr).flags).read_unaligned();
        let launcher0 = addr_of!((*ptr).launcher).cast::<u16>().read_unaligned();
        let file0 = addr_of!((*ptr).file_in_folder)
            .cast::<u16>()
            .read_unaligned();
        let cmd0 = addr_of!((*ptr).command_line).cast::<u16>().read_unaligned();
        flags == 0 && launcher0 == 0 && file0 == 0 && cmd0 == 0
    }
}

fn decode_program(ptr: *const DrsApplication) -> PlatformResult<NvidiaProgram> {
    // SAFETY: `ptr` points to a valid `DrsApplication`.
    unsafe {
        let name = read_nv_unicode_strict(addr_of!((*ptr).app_name).cast::<u16>())?;
        let predefined = addr_of!((*ptr).is_predefined).read_unaligned() != 0;
        let friendly_name =
            read_nv_unicode_strict(addr_of!((*ptr).user_friendly_name).cast::<u16>())?;
        let find_file = read_nv_unicode_strict(addr_of!((*ptr).file_in_folder).cast::<u16>())?;
        let launcher = read_nv_unicode_strict(addr_of!((*ptr).launcher).cast::<u16>())?;
        let command_line = read_nv_unicode_strict(addr_of!((*ptr).command_line).cast::<u16>())?;
        let flags = addr_of!((*ptr).flags).read_unaligned();
        Ok(NvidiaProgram {
            name,
            predefined,
            friendly_name,
            find_file,
            launcher,
            command_line,
            metro: (flags & 1) != 0,
            matches_command_line: (flags & 2) != 0,
        })
    }
}

fn decode_stored_setting(ptr: *const DrsSetting) -> PlatformResult<NvidiaStoredSetting> {
    // SAFETY: `ptr` points to a valid `DrsSetting`; byte slices have alignment 1.
    unsafe {
        let id = addr_of!((*ptr).setting_id).read_unaligned();
        let setting_type = addr_of!((*ptr).setting_type).read_unaligned();
        let is_current_predefined = addr_of!((*ptr).is_current_predefined).read_unaligned();
        let is_predefined_valid = addr_of!((*ptr).is_predefined_valid).read_unaligned();
        let name = read_nv_unicode_strict(addr_of!((*ptr).setting_name).cast::<u16>())?;
        let current_slice =
            std::slice::from_raw_parts(addr_of!((*ptr).current_bytes).cast::<u8>(), VALUE_SIZE);
        let value = decode_value(id, setting_type, current_slice)?;
        let shipped = if is_predefined_valid != 0 {
            let pre_slice = std::slice::from_raw_parts(
                addr_of!((*ptr).predefined_bytes).cast::<u8>(),
                VALUE_SIZE,
            );
            Some(decode_value(id, setting_type, pre_slice)?)
        } else {
            None
        };
        Ok(NvidiaStoredSetting {
            id,
            name,
            value,
            user_value: is_current_predefined == 0,
            shipped,
        })
    }
}

fn decode_value(id: u32, setting_type: u32, raw: &[u8]) -> PlatformResult<NvidiaTypedValue> {
    match setting_type {
        DWORD_TYPE => Ok(NvidiaTypedValue::Dword(u32::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3],
        ]))),
        BINARY_TYPE => {
            let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if len > BINARY_DATA_MAX {
                return Err(PlatformError::other(format!(
                    "NVIDIA setting 0x{id:08X} has a binary value of {len} bytes, more than the {BINARY_DATA_MAX} that NVAPI allows."
                )));
            }
            let start = size_of::<u32>();
            Ok(NvidiaTypedValue::Binary(
                raw[start..start + len as usize].to_vec(),
            ))
        }
        STRING_TYPE => {
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            Ok(decode_ansi_roundtrip(&raw[..end]))
        }
        WIDE_STRING_TYPE => {
            let byte_len = UNICODE_STRING_MAX * size_of::<u16>();
            let mut units = Vec::new();
            let (chunks, _) = raw[..byte_len].as_chunks::<2>();
            for &chunk in chunks {
                let ch = u16::from_le_bytes(chunk);
                if ch == 0 {
                    break;
                }
                units.push(ch);
            }
            Ok(NvidiaTypedValue::WideText(String::from_utf16_lossy(&units)))
        }
        QWORD_TYPE => Ok(NvidiaTypedValue::Qword(u64::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]))),
        FLOAT_TYPE => Ok(NvidiaTypedValue::Float(f32::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3],
        ]))),
        other => Err(PlatformError::other(format!(
            "NVIDIA setting 0x{id:08X} has value type {other}, which Zeroframe cannot read."
        ))),
    }
}

/// Decodes ANSI bytes using the system ANSI code page (`CP_ACP`) via `MultiByteToWideChar`,
/// then re-encodes with `WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS)` and returns
/// `AnsiText` only if the round-trip matches `bytes` byte-for-byte; otherwise `AnsiBytes`.
pub(crate) fn decode_ansi_roundtrip(bytes: &[u8]) -> NvidiaTypedValue {
    if bytes.is_empty() {
        return NvidiaTypedValue::AnsiText(String::new());
    }

    // SAFETY: `MultiByteToWideChar` with `None` destination returns the required UTF-16 length.
    let wide_len =
        unsafe { MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None) };
    if wide_len <= 0 {
        return NvidiaTypedValue::AnsiBytes(bytes.to_vec());
    }

    let mut wide = vec![0u16; wide_len as usize];
    // SAFETY: `wide` is allocated to `wide_len` UTF-16 code units.
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut wide),
        )
    };
    if written <= 0 {
        return NvidiaTypedValue::AnsiBytes(bytes.to_vec());
    }
    wide.truncate(written as usize);

    let Ok(text) = String::from_utf16(&wide) else {
        return NvidiaTypedValue::AnsiBytes(bytes.to_vec());
    };

    // SAFETY: `GetACP` takes no parameters and returns the active system ANSI code page.
    let acp = unsafe { GetACP() };
    if acp == CP_UTF8 {
        return if text.as_bytes() == bytes {
            NvidiaTypedValue::AnsiText(text)
        } else {
            NvidiaTypedValue::AnsiBytes(bytes.to_vec())
        };
    }

    let mut used_default = BOOL(0);
    // SAFETY: `acp != CP_UTF8`, so `WC_NO_BEST_FIT_CHARS` and `lpUsedDefaultChar` are valid.
    let mb_len = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            &wide,
            None,
            PCSTR::null(),
            Some(&mut used_default),
        )
    };
    if mb_len <= 0 || used_default.as_bool() {
        return NvidiaTypedValue::AnsiBytes(bytes.to_vec());
    }

    let mut roundtrip = vec![0u8; mb_len as usize];
    used_default = BOOL(0);
    // SAFETY: `roundtrip` has capacity `mb_len` bytes and `acp != CP_UTF8`.
    let mb_written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            &wide,
            Some(&mut roundtrip),
            PCSTR::null(),
            Some(&mut used_default),
        )
    };
    if mb_written <= 0 || used_default.as_bool() {
        return NvidiaTypedValue::AnsiBytes(bytes.to_vec());
    }
    roundtrip.truncate(mb_written as usize);

    if roundtrip.as_slice() == bytes {
        NvidiaTypedValue::AnsiText(text)
    } else {
        NvidiaTypedValue::AnsiBytes(bytes.to_vec())
    }
}

fn setting_source(location: u32) -> PlatformResult<NvidiaSettingSource> {
    match location {
        0 => Ok(NvidiaSettingSource::Profile),
        1 => Ok(NvidiaSettingSource::Global),
        2 => Ok(NvidiaSettingSource::Base),
        3 => Ok(NvidiaSettingSource::Default),
        other => Err(PlatformError::other(format!(
            "NVIDIA returned unknown setting location {other}."
        ))),
    }
}

fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control()
            || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
        {
            let code = ch as u32;
            if code <= 0xFFFF {
                out.push_str(&format!("\\u{code:04X}"));
            } else {
                out.push_str(&format!("\\U{code:08X}"));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvapi_struct_sizes_and_versions_match_headers() {
        assert_eq!(size_of::<DrsSetting>(), 12320);
        assert_eq!(size_of::<DrsProfile>(), 4116);
        assert_eq!(size_of::<DrsApplication>(), 20492);
        assert_eq!(size_of::<DrsSettingValues>(), 414112);
        assert_eq!(size_of::<VrrInfo>(), 24);
        assert_eq!(DrsSetting::VERSION_1, 12320 | (1 << 16));
        assert_eq!(DrsProfile::VERSION_1, 4116 | (1 << 16));
        assert_eq!(DrsApplication::VERSION_4, 20492 | (4 << 16));
        assert_eq!(DrsSettingValues::VERSION_1, 414112 | (1 << 16));
        assert_eq!(VrrInfo::VERSION_1, 24 | (1 << 16));
    }

    #[test]
    fn heap_alloc_large_nvapi_structs_without_stack_overflow() {
        let vals = alloc_zeroed_box::<DrsSettingValues>();
        let ptr: *const DrsSettingValues = &*vals;
        // SAFETY: `ptr` is valid zeroed heap memory.
        assert_eq!(unsafe { addr_of!((*ptr).version).read_unaligned() }, 0);
        let batch = alloc_zeroed_slice::<DrsApplication>(PROGRAM_BATCH as usize);
        assert_eq!(batch.len(), PROGRAM_BATCH as usize);
    }

    #[test]
    fn ansi_roundtrip_preserves_ascii_and_empty() {
        assert_eq!(
            decode_ansi_roundtrip(b""),
            NvidiaTypedValue::AnsiText(String::new())
        );
        assert_eq!(
            decode_ansi_roundtrip(b"Valorant"),
            NvidiaTypedValue::AnsiText("Valorant".to_string())
        );
    }

    #[test]
    fn batch_size_matches_csharp_formula() {
        assert_eq!(batch_size(0, 0, 32), 1);
        assert_eq!(batch_size(5, 0, 32), 6);
        assert_eq!(batch_size(5, 5, 32), 1);
        assert_eq!(batch_size(5, 6, 32), 32);
        assert_eq!(batch_size(100, 0, 32), 32);
    }

    #[test]
    fn decode_value_handles_all_nvdrs_types() {
        let mut buf = vec![0u8; VALUE_SIZE];
        buf[..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(
            decode_value(1, DWORD_TYPE, &buf).unwrap(),
            NvidiaTypedValue::Dword(0xDEAD_BEEF)
        );

        buf.fill(0);
        buf[..4].copy_from_slice(&3u32.to_le_bytes());
        buf[4..7].copy_from_slice(&[1, 2, 3]);
        assert_eq!(
            decode_value(1, BINARY_TYPE, &buf).unwrap(),
            NvidiaTypedValue::Binary(vec![1, 2, 3])
        );

        buf.fill(0);
        buf[..8].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(
            decode_value(1, QWORD_TYPE, &buf).unwrap(),
            NvidiaTypedValue::Qword(0x0102_0304_0506_0708)
        );

        buf.fill(0);
        buf[..4].copy_from_slice(&1.5f32.to_le_bytes());
        assert_eq!(
            decode_value(1, FLOAT_TYPE, &buf).unwrap(),
            NvidiaTypedValue::Float(1.5)
        );
    }

    #[test]
    fn vrr_info_bitfields_match_header() {
        let v = VrrInfo {
            version: VrrInfo::VERSION_1,
            flags: 0b110,
            reserved: [0; 4],
        };
        assert!(v.possible());
        assert!(v.requested());
        let v2 = VrrInfo {
            version: VrrInfo::VERSION_1,
            flags: 0b010,
            reserved: [0; 4],
        };
        assert!(v2.possible());
        assert!(!v2.requested());
    }
}
