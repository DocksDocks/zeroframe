//! PCI device drivers through `cfgmgr32.dll`, driver store metadata through `setupapi.dll`,
//! and driver export/stage/install/delete through `%SystemRoot%\System32\pnputil.exe`.
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsDeviceDrivers.cs`.
//! Refuses `SYSTEM`; `pnputil.exe` arguments come strictly from validated builders that never
//! emit `/force` or `/reboot`, and a timed-out `pnputil.exe` is detached rather than killed
//! while holding its `driver_folders` locks until exit.

use std::ffi::{OsStr, OsString, c_void};
use std::fs;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    INFINFO_INF_NAME_IS_ABSOLUTE, SP_INF_INFORMATION, SP_ORIGINAL_FILE_INFO_W,
    SetupGetInfDriverStoreLocationW, SetupGetInfInformationW,
    SetupQueryInfOriginalFileInformationW,
};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, GetFullPathNameW,
};
use windows::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GetTickCount64, GetWindowsDirectoryW,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{BOOL, PCWSTR};

use zeroframe_core::model::UtcTime;
use zeroframe_core::platform::{
    DeviceDrivers, DriverDevice, DriverExportPaths, ExportedDriver, PackageManifest, PlatformError,
    PlatformResult, StorePackage,
};
use zeroframe_core::storage::sqlite_trait::SecureFs;

use crate::devnodes::{self, to_wide_z};
use crate::security::{
    SDDL_ADMIN_ONLY, WinSecureFs,
    driver_folders::{self, HeldFolder},
    unguessable_hex,
};
use crate::windows_update::refuse_system;

/// `CREATE_NO_WINDOW` process creation flag.
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SUCCESS: i32 = 0;
const NO_MORE_ITEMS: i32 = 259;
const SUCCESS_REBOOT_REQUIRED: i32 = 3010;

const PNPUTIL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const SETTLE_INTERVAL: Duration = Duration::from_millis(500);

const MAX_PATH_CHARS: usize = 260;
const INF_INFORMATION_HEADER_BYTES: u32 = 2 * size_of::<u32>() as u32;
const MAX_INF_INFORMATION_BYTES: u32 = 1024 * 1024;

struct LocalSd(PSECURITY_DESCRIPTOR);

impl Drop for LocalSd {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0)));
            }
            self.0 = PSECURITY_DESCRIPTOR::default();
        }
    }
}

enum PnputilError {
    Timeout(String),
    Other(PlatformError),
}

impl From<PnputilError> for PlatformError {
    fn from(err: PnputilError) -> Self {
        match err {
            PnputilError::Timeout(msg) => PlatformError::other(msg),
            PnputilError::Other(e) => e,
        }
    }
}

/// Windows implementation of [`DeviceDrivers`] using `cfgmgr32.dll`, `setupapi.dll`,
/// and `%SystemRoot%\System32\pnputil.exe`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsDeviceDrivers;

impl WindowsDeviceDrivers {
    pub const fn new() -> Self {
        Self
    }

    /// Resolves `%ProgramData%\Zeroframe\drivers` via `SHGetKnownFolderPath`.
    pub fn export_root() -> PlatformResult<PathBuf> {
        Ok(default_data_dir()?.join("drivers"))
    }

    fn lists(node: u32, device_id: &str) -> PlatformResult<bool> {
        let hw = devnodes::read_strings(node, &devnodes::HARDWARE_IDS)?;
        if hw.iter().any(|s| s.eq_ignore_ascii_case(device_id)) {
            return Ok(true);
        }
        let compat = devnodes::read_strings(node, &devnodes::COMPATIBLE_IDS)?;
        Ok(compat.iter().any(|s| s.eq_ignore_ascii_case(device_id)))
    }

    /// Strict `/delete-driver <oemNN.inf> /uninstall` argument builder (never `/force` or `/reboot`).
    pub(crate) fn delete_arguments(published_name: &str) -> PlatformResult<Vec<String>> {
        let name = oem_name(published_name)?;
        Ok(vec![
            "/delete-driver".to_string(),
            name.to_string(),
            "/uninstall".to_string(),
        ])
    }

    /// Strict `/export-driver <oemNN.inf> <folder>` argument builder.
    pub(crate) fn export_arguments(
        published_name: &str,
        folder: &str,
    ) -> PlatformResult<Vec<String>> {
        let name = oem_name(published_name)?;
        let dest = under_export_root(folder)?;
        Ok(vec![
            "/export-driver".to_string(),
            name.to_string(),
            dest.to_string_lossy().into_owned(),
        ])
    }

    /// Strict `/add-driver <exportedInf>` argument builder.
    pub(crate) fn stage_arguments(exported_inf: &str) -> PlatformResult<Vec<String>> {
        let inf = exported_inf_path(exported_inf)?;
        Ok(vec![
            "/add-driver".to_string(),
            inf.to_string_lossy().into_owned(),
        ])
    }

    /// Strict `/add-driver <exportedInf> /install` argument builder (never `/reboot`).
    pub(crate) fn install_arguments(exported_inf: &str) -> PlatformResult<Vec<String>> {
        let inf = exported_inf_path(exported_inf)?;
        Ok(vec![
            "/add-driver".to_string(),
            inf.to_string_lossy().into_owned(),
            "/install".to_string(),
        ])
    }

    fn held_verified(exported_inf: &str, manifest: &PackageManifest) -> PlatformResult<HeldFolder> {
        let data_dir = default_data_dir()?;
        let folder = export_folder(exported_inf)?;
        let held = driver_folders::hold(&folder, &data_dir, driver_folders::by_admins)
            .map_err(PlatformError::from)?;
        held.require(manifest)?;
        Ok(held)
    }

    /// Runs `%SystemRoot%\System32\pnputil.exe` with `CREATE_NO_WINDOW` and a 5-minute timeout.
    /// On timeout, `pnputil.exe` is **detached** (NEVER killed) on a background thread that keeps
    /// `held` alive until `pnputil.exe` exits.
    fn run_pnputil(
        arguments: &[String],
        held: Option<HeldFolder>,
        accepted: &[i32],
    ) -> Result<i32, PnputilError> {
        refuse_system().map_err(PnputilError::Other)?;
        if !cfg!(target_pointer_width = "64") {
            return Err(PnputilError::Other(PlatformError::other(
                "Zeroframe changes drivers only as a 64-bit process.",
            )));
        }

        let exe = system_directory()
            .map_err(PnputilError::Other)?
            .join("pnputil.exe");

        let mut child = Command::new(&exe)
            .args(arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                PnputilError::Other(PlatformError::other(format!(
                    "Couldn't start pnputil ({e})."
                )))
            })?;

        // Drain stdout and stderr concurrently so pnputil never stalls on a full pipe buffer.
        if let Some(mut stdout) = child.stdout.take() {
            let _ = thread::Builder::new()
                .name("zeroframe-pnputil-stdout".to_string())
                .spawn(move || {
                    let _ = io::copy(&mut stdout, &mut io::sink());
                });
        }
        if let Some(mut stderr) = child.stderr.take() {
            let _ = thread::Builder::new()
                .name("zeroframe-pnputil-stderr".to_string())
                .spawn(move || {
                    let _ = io::copy(&mut stderr, &mut io::sink());
                });
        }

        let raw_handle = HANDLE(child.as_raw_handle());
        let timeout_ms = PNPUTIL_TIMEOUT.as_millis() as u32;
        // SAFETY: `raw_handle` is the live Win32 process handle owned by `child`.
        let wait = unsafe { WaitForSingleObject(raw_handle, timeout_ms) };
        if wait == WAIT_TIMEOUT {
            let verb = arguments.first().map(String::as_str).unwrap_or("");
            // Stopping pnputil mid-operation could leave a device without a driver: detach it
            // and keep `held` pinned until it finishes (or Zeroframe exits).
            let _ = thread::Builder::new()
                .name("zeroframe-pnputil-detach".to_string())
                .spawn(move || {
                    let _held_guard = held;
                    let _ = child.wait();
                });
            return Err(PnputilError::Timeout(format!(
                "pnputil {verb} is still running after 5 minutes; Zeroframe left it to finish. Try again once it has."
            )));
        }
        if wait != WAIT_OBJECT_0 {
            let err = io::Error::last_os_error();
            let _ = thread::Builder::new()
                .name("zeroframe-pnputil-detach".to_string())
                .spawn(move || {
                    let _held_guard = held;
                    let _ = child.wait();
                });
            return Err(PnputilError::Other(PlatformError::other(format!(
                "Couldn't wait for pnputil ({err})."
            ))));
        }

        let status = child.wait().map_err(|e| {
            PnputilError::Other(PlatformError::other(format!(
                "Couldn't read pnputil exit code ({e})."
            )))
        })?;
        drop(held);

        let code = status.code().unwrap_or(-1);
        if accepted.contains(&code) {
            Ok(code)
        } else {
            let verb = arguments.first().map(String::as_str).unwrap_or("");
            Err(PnputilError::Other(PlatformError::other(format!(
                "pnputil {verb} failed ({code})."
            ))))
        }
    }
}

impl DeviceDrivers for WindowsDeviceDrivers {
    fn export_root(&self) -> PathBuf {
        Self::export_root().unwrap_or_else(|_| DriverExportPaths::export_root())
    }

    fn find(&self, device: &str) -> PlatformResult<Vec<DriverDevice>> {
        let mut found = Vec::new();
        for id in devnodes::present_devices("PCI")? {
            let Some(node) = devnodes::locate(&id, false)? else {
                continue;
            };
            if Self::lists(node, device)?
                && let Some(info) = self.get(&id)?
            {
                found.push(info);
            }
        }
        Ok(found)
    }

    fn get(&self, instance_id: &str) -> PlatformResult<Option<DriverDevice>> {
        let Some(node) = devnodes::locate(instance_id, false)? else {
            return Ok(None);
        };
        let hardware_ids = devnodes::read_strings(node, &devnodes::HARDWARE_IDS)?;
        let compatible_ids = devnodes::read_strings(node, &devnodes::COMPATIBLE_IDS)?;
        let class_name = devnodes::read_string(node, &devnodes::CLASS)?;
        let class_guid = devnodes::read_guid(node, &devnodes::CLASS_GUID)?;
        let published_inf = devnodes::read_string(node, &devnodes::DRIVER_INF_PATH)?;
        let provider = devnodes::read_string(node, &devnodes::DRIVER_PROVIDER)?;
        let version = devnodes::read_string(node, &devnodes::DRIVER_VERSION)?;
        let date = devnodes::read_filetime(node, &devnodes::DRIVER_DATE)?.map(UtcTime::date);
        let problem = devnodes::problem(node);

        Ok(Some(DriverDevice {
            instance_id: instance_id.to_string(),
            hardware_ids,
            compatible_ids,
            class_name,
            class_guid,
            published_inf,
            provider,
            version,
            date,
            problem,
        }))
    }

    fn wait_for(
        &self,
        instance_id: &str,
        settled: &mut dyn FnMut(Option<&DriverDevice>) -> bool,
        limit: Duration,
    ) -> PlatformResult<Option<DriverDevice>> {
        let deadline = Instant::now() + limit;
        let mut device = self.get(instance_id)?;
        while !settled(device.as_ref()) && Instant::now() < deadline {
            thread::sleep(SETTLE_INTERVAL);
            device = self.get(instance_id)?;
        }
        Ok(device)
    }

    fn started_at(&self) -> UtcTime {
        // SAFETY: `GetTickCount64` takes no arguments and returns milliseconds since boot
        // (including sleep/hibernation time).
        let uptime_ms = unsafe { GetTickCount64() };
        UtcTime::now() - Duration::from_millis(uptime_ms)
    }

    fn package(&self, inf: &str) -> PlatformResult<Option<StorePackage>> {
        // Only a bare filename in `%windir%\INF`: a path could name an arbitrary INF.
        if !is_bare_inf_name(inf) {
            return Err(PlatformError::invalid_data(format!(
                "\"{inf}\" isn't the name of an INF in Windows' INF folder."
            )));
        }

        let wide_inf = to_wide_z(inf);
        let mut buffer = [0u16; MAX_PATH_CHARS];
        let mut required: u32 = 0;
        // SAFETY: `wide_inf` is NUL-terminated UTF-16 and `buffer` has `MAX_PATH_CHARS` UTF-16 slots.
        let res = unsafe {
            SetupGetInfDriverStoreLocationW(
                PCWSTR(wide_inf.as_ptr()),
                None,
                PCWSTR::null(),
                &mut buffer,
                Some(&mut required),
            )
        };
        if res.is_err() {
            // SAFETY: Querying thread-local Win32 last error immediately after a failed API call.
            let err = unsafe { GetLastError() };
            if err == ERROR_INSUFFICIENT_BUFFER {
                return Err(PlatformError::other(format!(
                    "The driver store's path for {inf} is longer than Windows allows."
                )));
            }
            return Ok(None);
        }

        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        let store_inf = String::from_utf16_lossy(&buffer[..end]);
        let store_path = Path::new(&store_inf);
        let original_inf = store_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let package_id = store_path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        Ok(Some(StorePackage {
            published_name: inf.to_string(),
            package_id,
            original_inf,
            store_inf,
        }))
    }

    fn catalog_file(&self, package: &StorePackage) -> PlatformResult<Option<String>> {
        if !plain_file_name(&package.published_name)
            || !ends_with_ignore_ascii_case(&package.published_name, ".inf")
        {
            return Err(PlatformError::invalid_data(
                "The package must name an installed INF, not a path.",
            ));
        }

        let actual = self.package(&package.published_name)?;
        let Some(actual) = actual else {
            return Err(PlatformError::invalid_data(
                "The package no longer matches Windows' driver store.",
            ));
        };
        if !actual
            .published_name
            .eq_ignore_ascii_case(&package.published_name)
            || !actual.package_id.eq_ignore_ascii_case(&package.package_id)
            || !actual
                .original_inf
                .eq_ignore_ascii_case(&package.original_inf)
            || !actual.store_inf.eq_ignore_ascii_case(&package.store_inf)
        {
            return Err(PlatformError::invalid_data(
                "The package no longer matches Windows' driver store.",
            ));
        }

        let inf = local_inf_path(&actual.store_inf)?;
        let expected_dir = system_directory()?
            .join("DriverStore")
            .join("FileRepository")
            .join(&actual.package_id);
        let inf_path = Path::new(&inf);
        let actual_dir = inf_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let actual_name = inf_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        if !plain_file_name(&actual.package_id)
            || !plain_file_name(&actual.original_inf)
            || !actual_dir.eq_ignore_ascii_case(&expected_dir.to_string_lossy())
            || !actual_name.eq_ignore_ascii_case(&actual.original_inf)
        {
            return Err(PlatformError::invalid_data(
                "Windows' package identity does not name an INF in its driver-store directory.",
            ));
        }

        native_catalog_file(&inf)
    }

    fn store(&self) -> PlatformResult<Vec<StorePackage>> {
        let inf_dir = windows_directory()?.join("INF");
        let mut packages = Vec::new();
        for entry in fs::read_dir(&inf_dir).map_err(PlatformError::from)? {
            let entry = entry.map_err(PlatformError::from)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_oem_inf(&name)
                && let Some(pkg) = self.package(&name)?
            {
                packages.push(pkg);
            }
        }
        Ok(packages)
    }

    fn export(&self, published_name: &str) -> PlatformResult<ExportedDriver> {
        let oem = oem_name(published_name)?;
        let package = self.package(oem)?.ok_or_else(|| {
            PlatformError::other(format!("{published_name} isn't in Windows' driver store."))
        })?;

        let data_dir = default_data_dir()?;
        let root = data_dir.join("drivers");
        WinSecureFs
            .ensure_data_dir(&data_dir, true)
            .map_err(PlatformError::from)?;
        WinSecureFs
            .ensure_private_dir(&root, true)
            .map_err(PlatformError::from)?;

        let (y, mo, d, h, mi, s, _) = UtcTime::now().to_ymdhms_nanos();
        let folder_name = format!(
            "{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{}-{}",
            unguessable_hex(8),
            package.package_id
        );
        let folder = root.join(folder_name);
        create_new_admin_dir(&folder)?;

        let folder_str = folder.to_string_lossy().into_owned();
        let export_result: Result<ExportedDriver, PnputilError> = (|| {
            let chain = driver_folders::hold_chain(&folder, &data_dir, driver_folders::by_admins)
                .map_err(|e| PnputilError::Other(PlatformError::from(e)))?;
            let args =
                Self::export_arguments(published_name, &folder_str).map_err(PnputilError::Other)?;
            Self::run_pnputil(&args, Some(chain), &[SUCCESS])?;
            let held = driver_folders::hold(&folder, &data_dir, driver_folders::by_admins)
                .map_err(|e| PnputilError::Other(PlatformError::from(e)))?;
            let manifest = held.manifest();

            let infs: Vec<&str> = manifest
                .files
                .iter()
                .filter(|f| {
                    Path::new(&f.path).file_name().is_some_and(|n| {
                        n.to_string_lossy()
                            .eq_ignore_ascii_case(&package.original_inf)
                    })
                })
                .map(|f| f.path.as_str())
                .collect();

            if infs.len() == 1 {
                let inf_full = folder.join(infs[0]).to_string_lossy().into_owned();
                Ok(ExportedDriver {
                    inf: inf_full,
                    manifest,
                })
            } else {
                Err(PnputilError::Other(PlatformError::other(format!(
                    "pnputil's copy of {published_name} holds {} {} files, not one.",
                    infs.len(),
                    package.original_inf
                ))))
            }
        })();

        match export_result {
            Ok(exported) => Ok(exported),
            Err(PnputilError::Timeout(msg)) => {
                // Leave the folder untouched because detached pnputil is still writing into it.
                Err(PlatformError::other(msg))
            }
            Err(PnputilError::Other(err)) => {
                let _ = driver_folders::delete(&folder, &data_dir, driver_folders::by_admins);
                Err(err)
            }
        }
    }

    fn stage(&self, exported_inf: &str, manifest: &PackageManifest) -> PlatformResult<i32> {
        let args = Self::stage_arguments(exported_inf)?;
        require_no_links(Path::new(exported_inf))?;
        let held = Self::held_verified(exported_inf, manifest)?;
        Self::run_pnputil(
            &args,
            Some(held),
            &[SUCCESS, SUCCESS_REBOOT_REQUIRED, NO_MORE_ITEMS],
        )
        .map_err(PlatformError::from)
    }

    fn stage_and_install(
        &self,
        exported_inf: &str,
        manifest: &PackageManifest,
    ) -> PlatformResult<i32> {
        let args = Self::install_arguments(exported_inf)?;
        require_no_links(Path::new(exported_inf))?;
        let held = Self::held_verified(exported_inf, manifest)?;
        Self::run_pnputil(
            &args,
            Some(held),
            &[SUCCESS, SUCCESS_REBOOT_REQUIRED, NO_MORE_ITEMS],
        )
        .map_err(PlatformError::from)
    }

    fn delete(&self, published_name: &str) -> PlatformResult<i32> {
        let args = Self::delete_arguments(published_name)?;
        Self::run_pnputil(&args, None, &[SUCCESS, SUCCESS_REBOOT_REQUIRED])
            .map_err(PlatformError::from)
    }

    fn remove_export(&self, exported_inf: &str) -> PlatformResult<()> {
        let data_dir = default_data_dir()?;
        let folder = export_folder(exported_inf)?;
        driver_folders::delete(&folder, &data_dir, driver_folders::by_admins)
            .map_err(PlatformError::from)
    }
}

// ---------------------------------------------------------------------------
// Shared internal helpers (also used by `driver_catalog.rs`)
// ---------------------------------------------------------------------------

pub(crate) fn default_data_dir() -> PlatformResult<PathBuf> {
    WinSecureFs.default_data_dir().map_err(PlatformError::from)
}

pub(crate) fn system_directory() -> PlatformResult<PathBuf> {
    let mut buf = vec![0u16; MAX_PATH_CHARS];
    // SAFETY: `buf` is a writable UTF-16 slice.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        return Err(PlatformError::from(io::Error::last_os_error()));
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now has capacity `len + 1`.
        let len2 = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len2 == 0 || len2 >= buf.len() {
            return Err(PlatformError::from(io::Error::last_os_error()));
        }
        return Ok(PathBuf::from(OsString::from_wide(&buf[..len2])));
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])))
}

fn windows_directory() -> PlatformResult<PathBuf> {
    let mut buf = vec![0u16; MAX_PATH_CHARS];
    // SAFETY: `buf` is a writable UTF-16 slice.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        return Err(PlatformError::from(io::Error::last_os_error()));
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now has capacity `len + 1`.
        let len2 = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
        if len2 == 0 || len2 >= buf.len() {
            return Err(PlatformError::from(io::Error::last_os_error()));
        }
        return Ok(PathBuf::from(OsString::from_wide(&buf[..len2])));
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])))
}

pub(crate) fn under_export_root(path: &str) -> PlatformResult<PathBuf> {
    let root = WindowsDeviceDrivers::export_root()?;
    DriverExportPaths::under_export_root_in(&root, path)
}

pub(crate) fn exported_inf_path(path: &str) -> PlatformResult<PathBuf> {
    let root = WindowsDeviceDrivers::export_root()?;
    DriverExportPaths::exported_inf_in(&root, path)
}

pub(crate) fn export_folder(exported_inf: &str) -> PlatformResult<PathBuf> {
    let root = WindowsDeviceDrivers::export_root()?;
    DriverExportPaths::export_folder_in(&root, exported_inf)
}

/// Creates a brand-new directory with an atomic `SDDL_ADMIN_ONLY` descriptor (`SYSTEM` and
/// `Administrators` full control, protected DACL). Fails if the directory already exists.
pub(crate) fn create_new_admin_dir(path: &Path) -> PlatformResult<()> {
    let sddl_w = to_wide_z(SDDL_ADMIN_ONLY);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl_w` is NUL-terminated SDDL; `sd` is freed by `LocalSd`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .map_err(|e| {
        PlatformError::other(format!("Couldn't build package security descriptor: {e}"))
    })?;
    let sd_guard = LocalSd(sd);

    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd_guard.0.0,
        bInheritHandle: BOOL(0),
    };
    let path_w: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `path_w` is NUL-terminated UTF-16 and `sa` points to the live `sd_guard`.
    let res = unsafe { CreateDirectoryW(PCWSTR(path_w.as_ptr()), Some(&sa)) };
    match res {
        Ok(()) => Ok(()),
        Err(_) => {
            // SAFETY: Reading thread-local Win32 error immediately after `CreateDirectoryW`.
            let code = unsafe { GetLastError() };
            if code == ERROR_ALREADY_EXISTS {
                Err(PlatformError::Io(format!(
                    "`{}` exists already.",
                    path.display()
                )))
            } else {
                Err(PlatformError::from(io::Error::from_raw_os_error(
                    code.0 as i32,
                )))
            }
        }
    }
}

/// Refuses any reparse point on `path` or any ancestor inside Zeroframe's data directory.
pub(crate) fn require_no_links(path: &Path) -> PlatformResult<()> {
    let data_dir = default_data_dir()?;
    let data_str = data_dir.to_string_lossy();
    let full = full_win32_path(path)?;
    let mut current: Option<PathBuf> = Some(full);

    while let Some(cur) = current {
        let cur_str = cur.to_string_lossy();
        if cur_str.len() < data_str.len()
            || !cur_str[..data_str.len()].eq_ignore_ascii_case(&data_str)
        {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return Err(PlatformError::Io(format!(
                "{} is a link; Zeroframe uses only its own copies of drivers.",
                cur.display()
            )));
        }
        current = cur.parent().map(Path::to_path_buf);
    }
    Ok(())
}

/// Recursively lists all entries under `folder` as `(full_path, is_dir)`, refusing any reparse point.
pub(crate) fn entries(folder: &Path) -> PlatformResult<Vec<(PathBuf, bool)>> {
    let mut out = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(&dir).map_err(PlatformError::from)? {
            let path = item.map_err(PlatformError::from)?.path();
            let meta = fs::symlink_metadata(&path).map_err(PlatformError::from)?;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                return Err(PlatformError::Io(format!(
                    "{} is a link; Zeroframe uses only its own copies of drivers.",
                    path.display()
                )));
            }
            let is_dir = meta.is_dir();
            out.push((path.clone(), is_dir));
            if is_dir {
                stack.push(path);
            }
        }
    }
    Ok(out)
}

/// Queries the native-platform `.cat` file declared by `inf_path` via `setupapi.dll`.
pub fn native_catalog_file(inf_path: &str) -> PlatformResult<Option<String>> {
    let inf = local_inf_path(inf_path)?;
    require_unredirected_catalog_path(Path::new(&inf), false)?;

    let inf_wide = to_wide_z(&inf);
    let mut required: u32 = 0;
    // SAFETY: `inf_wide` is NUL-terminated UTF-16 passed as `INFINFO_INF_NAME_IS_ABSOLUTE`.
    let res = unsafe {
        SetupGetInfInformationW(
            inf_wide.as_ptr().cast::<c_void>(),
            INFINFO_INF_NAME_IS_ABSOLUTE,
            None,
            0,
            Some(&mut required),
        )
    };
    if res.is_err() {
        let err = io::Error::last_os_error();
        return Err(PlatformError::Io(format!(
            "Couldn't read driver INF information from {inf} ({err})."
        )));
    }
    if !(INF_INFORMATION_HEADER_BYTES..=MAX_INF_INFORMATION_BYTES).contains(&required) {
        return Err(PlatformError::Io(format!(
            "Driver INF information for {inf} has an unsupported size ({required} bytes)."
        )));
    }

    // 8-byte aligned backing allocation sized to `required` bytes.
    let mut backing = vec![0u64; (required as usize).div_ceil(size_of::<u64>())];
    let info_ptr = backing.as_mut_ptr().cast::<SP_INF_INFORMATION>();
    // SAFETY: `backing` has at least `required` writable bytes with 8-byte alignment.
    let res = unsafe {
        SetupGetInfInformationW(
            inf_wide.as_ptr().cast::<c_void>(),
            INFINFO_INF_NAME_IS_ABSOLUTE,
            Some(info_ptr),
            required,
            Some(&mut required),
        )
    };
    if res.is_err() {
        let err = io::Error::last_os_error();
        return Err(PlatformError::Io(format!(
            "Couldn't read driver INF information from {inf} ({err})."
        )));
    }

    let mut original = SP_ORIGINAL_FILE_INFO_W {
        cbSize: size_of::<SP_ORIGINAL_FILE_INFO_W>() as u32,
        OriginalInfName: [0u16; MAX_PATH_CHARS],
        OriginalCatalogName: [0u16; MAX_PATH_CHARS],
    };
    // SAFETY: `info_ptr` holds a valid `SP_INF_INFORMATION` buffer and `original.cbSize` is initialized.
    let res = unsafe { SetupQueryInfOriginalFileInformationW(info_ptr, 0, None, &mut original) };
    if res.is_err() {
        let err = io::Error::last_os_error();
        return Err(PlatformError::Io(format!(
            "Couldn't query the native catalog declared by {inf} ({err})."
        )));
    }

    let Some(end) = original.OriginalCatalogName.iter().position(|&c| c == 0) else {
        return Err(PlatformError::Io(format!(
            "Windows returned an unterminated catalog filename for {inf}."
        )));
    };
    if end == 0 {
        return Ok(None);
    }

    let cat_name = String::from_utf16_lossy(&original.OriginalCatalogName[..end]);
    let catalog = catalog_path(&inf, &cat_name)?;
    // Locating a declaration does not require the CAT to exist, but an existing link must never pass.
    require_unredirected_catalog_path(Path::new(&catalog), true)?;
    Ok(Some(catalog))
}

/// Validates that `catalog_name` is a single plain `.cat` filename in the exact directory of `inf_path`.
pub(crate) fn catalog_path(inf_path: &str, catalog_name: &str) -> PlatformResult<String> {
    let inf = local_inf_path(inf_path)?;
    if !plain_file_name(catalog_name)
        || catalog_name.len() <= ".cat".len()
        || !ends_with_ignore_ascii_case(catalog_name, ".cat")
    {
        return Err(PlatformError::invalid_data(
            "The catalog declaration must be one plain .cat filename.",
        ));
    }
    let directory = Path::new(&inf)
        .parent()
        .ok_or_else(|| PlatformError::invalid_data("INF path has no parent directory."))?;
    let catalog = full_win32_path(&directory.join(catalog_name))?;
    let cat_dir = catalog
        .parent()
        .ok_or_else(|| PlatformError::invalid_data("Catalog path has no parent directory."))?;
    if !cat_dir
        .to_string_lossy()
        .eq_ignore_ascii_case(&directory.to_string_lossy())
    {
        return Err(PlatformError::invalid_data(
            "The catalog must be beside its INF in the exact package directory.",
        ));
    }
    Ok(catalog.to_string_lossy().into_owned())
}

fn local_inf_path(inf_path: &str) -> PlatformResult<String> {
    let b = inf_path.as_bytes();
    if b.len() < 3
        || !b[0].is_ascii_alphabetic()
        || b[1] != b':'
        || !matches!(b[2], b'\\' | b'/')
        || inf_path[2..].contains(':')
    {
        return Err(PlatformError::invalid_data(
            "The INF must have a fully qualified local drive path.",
        ));
    }

    // Refuse unsafe segments before `GetFullPathNameW` can strip trailing dots/spaces or `..`.
    for component in inf_path[3..].split(['\\', '/']) {
        if !plain_file_name(component) {
            return Err(PlatformError::invalid_data(
                "The INF path contains an unsafe filename or directory.",
            ));
        }
    }

    let full = full_win32_path(Path::new(inf_path))?;
    let full_str = full.to_string_lossy().into_owned();
    if full_str.len() < 3 {
        return Err(PlatformError::invalid_data(
            "The INF path contains an unsafe filename or directory.",
        ));
    }
    for component in full_str[3..].split('\\') {
        if !plain_file_name(component) {
            return Err(PlatformError::invalid_data(
                "The INF path contains an unsafe filename or directory.",
            ));
        }
    }

    let file_name = Path::new(&full_str)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if file_name.len() <= ".inf".len() || !ends_with_ignore_ascii_case(&file_name, ".inf") {
        return Err(PlatformError::invalid_data(
            "The package path must name an .inf file.",
        ));
    }
    Ok(full_str)
}

fn plain_file_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return false;
    }
    if name.chars().any(|c| {
        (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    if stem.eq_ignore_ascii_case("CON")
        || stem.eq_ignore_ascii_case("PRN")
        || stem.eq_ignore_ascii_case("AUX")
        || stem.eq_ignore_ascii_case("NUL")
    {
        return false;
    }
    let mut chars = stem.chars();
    if let (Some(c0), Some(c1), Some(c2), Some(c3), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) {
        let prefix = [
            c0.to_ascii_uppercase(),
            c1.to_ascii_uppercase(),
            c2.to_ascii_uppercase(),
        ];
        if (prefix == ['C', 'O', 'M'] || prefix == ['L', 'P', 'T'])
            && matches!(c3, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}')
        {
            return false;
        }
    }
    true
}

fn require_unredirected_catalog_path(path: &Path, may_be_missing: bool) -> PlatformResult<()> {
    let mut current: Option<&Path> = Some(path);
    while let Some(cur) = current {
        let is_leaf = cur == path;
        let meta = match fs::symlink_metadata(cur) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound && may_be_missing && is_leaf => {
                current = cur.parent();
                continue;
            }
            Err(e) => return Err(PlatformError::from(e)),
        };
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err(PlatformError::Io(format!(
                "{} is a link; driver catalogs must stay in their package.",
                cur.display()
            )));
        }
        if meta.is_dir() != !is_leaf {
            return Err(PlatformError::Io(format!(
                "{} is not the expected driver-package {}.",
                cur.display(),
                if is_leaf { "file" } else { "directory" }
            )));
        }
        current = cur.parent();
    }
    Ok(())
}

fn full_win32_path(path: &Path) -> PlatformResult<PathBuf> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 512];
    // SAFETY: `wide` is NUL-terminated UTF-16 and `buf` is a writable UTF-16 slice.
    let mut len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
    if len == 0 {
        return Err(PlatformError::from(io::Error::last_os_error()));
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` now holds `len + 1` UTF-16 slots.
        len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
        if len == 0 || len >= buf.len() {
            return Err(PlatformError::from(io::Error::last_os_error()));
        }
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Validates a third-party published INF name (`^oem\d{1,5}\.inf$`, case-insensitive).
pub(crate) fn is_oem_inf(name: &str) -> bool {
    let b = name.as_bytes();
    // "oem" (3) + 1..=5 digits + ".inf" (4) => 8..=12 bytes.
    if !(8..=12).contains(&b.len()) {
        return false;
    }
    let prefix_ok = b[..3].eq_ignore_ascii_case(b"oem");
    let suffix_ok = b[b.len() - 4..].eq_ignore_ascii_case(b".inf");
    let digits = &b[3..b.len() - 4];
    prefix_ok
        && suffix_ok
        && (1..=5).contains(&digits.len())
        && digits.iter().all(u8::is_ascii_digit)
}

fn oem_name(published_name: &str) -> PlatformResult<&str> {
    if is_oem_inf(published_name) {
        Ok(published_name)
    } else {
        Err(PlatformError::invalid_data(format!(
            "\"{published_name}\" isn't a third party's driver package (oemNN.inf)."
        )))
    }
}

fn is_bare_inf_name(inf: &str) -> bool {
    !inf.is_empty()
        && !inf.contains(['\\', '/', ':'])
        && Path::new(inf).file_name() == Some(OsStr::new(inf))
        && ends_with_ignore_ascii_case(inf, ".inf")
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len() && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oem_inf_validation_matches_regex() {
        assert!(is_oem_inf("oem0.inf"));
        assert!(is_oem_inf("OEM16.INF"));
        assert!(is_oem_inf("oem12345.inf"));
        assert!(!is_oem_inf("oem.inf"));
        assert!(!is_oem_inf("oem123456.inf"));
        assert!(!is_oem_inf("hdaudbus.inf"));
        assert!(!is_oem_inf(r"C:\Windows\INF\oem16.inf"));
        assert!(!is_oem_inf("/force"));
    }

    #[test]
    fn pnputil_argument_builders_never_emit_force_or_reboot() {
        let del = WindowsDeviceDrivers::delete_arguments("oem16.inf").unwrap();
        assert_eq!(del, vec!["/delete-driver", "oem16.inf", "/uninstall"]);
        assert!(!del.iter().any(|a| a.eq_ignore_ascii_case("/force")));
        assert!(!del.iter().any(|a| a.eq_ignore_ascii_case("/reboot")));

        assert!(WindowsDeviceDrivers::delete_arguments("hdaudbus.inf").is_err());
        assert!(WindowsDeviceDrivers::delete_arguments("/force").is_err());

        let root = WindowsDeviceDrivers::export_root().unwrap();
        let inf = root.join("pkg").join("amdpsp.inf");
        let inf_str = inf.to_string_lossy().into_owned();

        let stage = WindowsDeviceDrivers::stage_arguments(&inf_str).unwrap();
        assert_eq!(stage, vec!["/add-driver", inf_str.as_str()]);

        let install = WindowsDeviceDrivers::install_arguments(&inf_str).unwrap();
        assert_eq!(install, vec!["/add-driver", inf_str.as_str(), "/install"]);
        assert!(!install.iter().any(|a| a.eq_ignore_ascii_case("/reboot")));

        // Refuse INF outside Zeroframe's export root.
        assert!(WindowsDeviceDrivers::stage_arguments(r"C:\Windows\INF\oem1.inf").is_err());
    }

    #[test]
    fn plain_file_name_rejects_reserved_and_unsafe_names() {
        assert!(plain_file_name("amdpsp.cat"));
        assert!(plain_file_name("amdpsp.inf_amd64_1234"));
        assert!(!plain_file_name(""));
        assert!(!plain_file_name("CON"));
        assert!(!plain_file_name("nul.cat"));
        assert!(!plain_file_name("COM1.inf"));
        assert!(!plain_file_name("LPT\u{00B2}.cat"));
        assert!(!plain_file_name("trailing."));
        assert!(!plain_file_name("trailing "));
        assert!(!plain_file_name("sub\\file.cat"));
    }

    #[test]
    fn readonly_driver_queries_and_started_at_work() {
        let drivers = WindowsDeviceDrivers::new();
        let boot = drivers.started_at();
        assert!(boot <= UtcTime::now());
        // Enumerating store packages is read-only and should succeed without elevation.
        let store = drivers.store().expect("store enumeration should succeed");
        if let Some(first) = store.first() {
            let roundtrip = drivers
                .package(&first.published_name)
                .expect("package lookup should succeed");
            assert!(roundtrip.is_some());
        }
    }
}
