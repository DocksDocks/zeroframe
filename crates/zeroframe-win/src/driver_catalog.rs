//! Microsoft Update Catalog downloads (WinHTTP), offline Authenticode verification
//! (`wintrust.dll` + `crypt32.dll`), and CAB expansion (`%SystemRoot%\System32\expand.exe`).
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsDriverCatalog.cs`.
//! Downloads go strictly over HTTPS on port 443 to `catalog.s.download.windowsupdate.com` with
//! redirects and cookies disabled, a 30s connect timeout, a 5m total timeout, and a hard byte
//! ceiling streamed directly into `sha2::Sha256`.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::{self, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{
    GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
use windows::Win32::Security::Cryptography::{
    CERT_CHAIN_CONTEXT, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_SHA1_HASH_PROP_ID,
    CertGetCertificateContextProperty, CertGetNameStringW,
};
use windows::Win32::Security::WinTrust::{
    CRYPT_PROVIDER_SGNR, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{BOOL, GUID, PCWSTR};

use zeroframe_core::catalog::DriverUpdates;
use zeroframe_core::model::{UtcTime, hex_encode_upper};
use zeroframe_core::platform::{
    DownloadedFile, DriverCatalog, ExpandedPackage, FileSigner, PlatformError, PlatformResult,
};
use zeroframe_core::storage::sqlite_trait::SecureFs;

use crate::device_drivers::{
    CREATE_NO_WINDOW, WindowsDeviceDrivers, create_new_admin_dir, default_data_dir, entries,
    require_no_links, system_directory, under_export_root,
};
use crate::devnodes::to_wide_z;
use crate::security::{WinSecureFs, driver_folders, unguessable_hex};
use crate::windows_update::refuse_system;

const CONNECT_TIMEOUT_MS: i32 = 30_000;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const EXPAND_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const READ_CHUNK_BYTES: usize = 81_920;
const ERROR_WINHTTP_TIMEOUT: u32 = 12_002;
const HTTPS_DEFAULT_PORT: u16 = 443;

const OFFLINE: &str =
    "Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.";

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a live `HINTERNET` handle exclusively owned by `self`.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = null_mut();
        }
    }
}

struct WinTrustStateGuard<'a> {
    hwnd: HWND,
    action: &'a mut GUID,
    data: &'a mut WINTRUST_DATA,
}

impl Drop for WinTrustStateGuard<'_> {
    fn drop(&mut self) {
        self.data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: Releases state allocated by `WTD_STATEACTION_VERIFY` for `self.data`.
        unsafe {
            let _ = WinVerifyTrust(
                self.hwnd,
                self.action as *mut GUID,
                (self.data as *mut WINTRUST_DATA).cast::<c_void>(),
            );
        }
    }
}

/// Windows implementation of [`DriverCatalog`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsDriverCatalog;

impl WindowsDriverCatalog {
    pub const fn new() -> Self {
        Self
    }

    /// Validates that `url` is an HTTPS link to [`DriverUpdates::CATALOG_HOST`] on default port 443
    /// ending in `.cab`, returning `(host, object_path)`.
    pub(crate) fn parse_catalog_url(url: &str) -> PlatformResult<(String, String)> {
        if !DriverUpdates::is_catalog_url(url) {
            return Err(PlatformError::invalid_data(format!(
                "{url} isn't an https link on {}; Zeroframe downloads drivers only from there.",
                DriverUpdates::CATALOG_HOST
            )));
        }
        // `is_catalog_url` verified `https://`, no userinfo/query/fragment/backslash, pinned host,
        // optional `:443`, and a `/.../*.cab` path.
        let rest = &url["https://".len()..];
        let slash = rest.find('/').ok_or_else(|| {
            PlatformError::invalid_data(format!(
                "{url} isn't an https link on {}; Zeroframe downloads drivers only from there.",
                DriverUpdates::CATALOG_HOST
            ))
        })?;
        let authority = &rest[..slash];
        let host = authority
            .split_once(':')
            .map_or(authority, |(h, _)| h)
            .to_string();
        let object_path = rest[slash..].to_string();
        Ok((host, object_path))
    }

    /// Validates and builds `expand.exe` arguments: `[source_cab, "-F:*", destination_folder]`.
    pub(crate) fn expand_arguments(cab: &str, folder: &str) -> PlatformResult<Vec<String>> {
        let source = under_export_root(cab)?;
        let destination = under_export_root(folder)?;
        let source_str = source.to_string_lossy().into_owned();
        if source_str.len() < 4 || !source_str[source_str.len() - 4..].eq_ignore_ascii_case(".cab")
        {
            return Err(PlatformError::invalid_data(format!("{cab} isn't a cab.")));
        }
        Ok(vec![
            source_str,
            "-F:*".to_string(),
            destination.to_string_lossy().into_owned(),
        ])
    }

    /// Copies from `source` to `target` while streaming SHA-256, never reading more than
    /// 1 byte past `max_bytes`.
    #[cfg(test)]
    pub(crate) fn copy_capped<R: io::Read, W: io::Write>(
        source: &mut R,
        target: &mut W,
        max_bytes: i64,
    ) -> PlatformResult<DownloadedFile> {
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; READ_CHUNK_BYTES];
        let mut total: i64 = 0;

        loop {
            let cap = max_bytes
                .saturating_add(1)
                .saturating_sub(total)
                .clamp(1, buf.len() as i64) as usize;
            let read = source.read(&mut buf[..cap]).map_err(PlatformError::from)?;
            if read == 0 {
                break;
            }
            total = total
                .checked_add(read as i64)
                .ok_or_else(|| PlatformError::other(too_large(max_bytes)))?;
            if total > max_bytes {
                return Err(PlatformError::other(too_large(max_bytes)));
            }
            hasher.update(&buf[..read]);
            target
                .write_all(&buf[..read])
                .map_err(PlatformError::from)?;
        }

        Ok(DownloadedFile {
            bytes: total,
            sha256: hex_encode_upper(&hasher.finalize()),
        })
    }
}

impl DriverCatalog for WindowsDriverCatalog {
    fn new_folder(&self, name: &str) -> PlatformResult<String> {
        if !is_valid_folder_name(name) {
            return Err(PlatformError::invalid_data(format!(
                "\"{name}\" isn't a name for a folder of Zeroframe's."
            )));
        }
        let data_dir = default_data_dir()?;
        let root = data_dir.join("drivers");
        WinSecureFs
            .ensure_data_dir(&data_dir, true)
            .map_err(PlatformError::from)?;
        WinSecureFs
            .ensure_private_dir(&root, true)
            .map_err(PlatformError::from)?;

        let (y, mo, d, h, mi, s, _) = UtcTime::now().to_ymdhms_nanos();
        let folder = root.join(format!(
            "{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{}-catalog-{name}",
            unguessable_hex(8)
        ));
        create_new_admin_dir(&folder)?;
        Ok(folder.to_string_lossy().into_owned())
    }

    fn download(&self, url: &str, max_bytes: i64, path: &str) -> PlatformResult<DownloadedFile> {
        refuse_system()?;
        let (host, object_path) = Self::parse_catalog_url(url)?;
        if max_bytes < 0 {
            return Err(PlatformError::invalid_data(
                "Download byte limit must be non-negative.",
            ));
        }

        let target = under_export_root(path)?;
        let parent = target.parent().ok_or_else(|| {
            PlatformError::invalid_data(format!("{path} has no parent directory."))
        })?;
        require_no_links(parent)?;

        let deadline = Instant::now() + DOWNLOAD_TIMEOUT;

        let agent_w = to_wide_z("Zeroframe");
        // SAFETY: `agent_w` is NUL-terminated UTF-16; returns NULL on failure.
        let mut session_raw = unsafe {
            WinHttpOpen(
                PCWSTR(agent_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if session_raw.is_null() {
            // SAFETY: Fallback to `WINHTTP_ACCESS_TYPE_DEFAULT_PROXY` on environments without automatic proxy.
            session_raw = unsafe {
                WinHttpOpen(
                    PCWSTR(agent_w.as_ptr()),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            };
        }
        if session_raw.is_null() {
            return Err(PlatformError::driver_catalog_unavailable(OFFLINE));
        }
        let session = WinHttpHandle(session_raw);

        let initial_recv_ms = remaining_timeout_ms(deadline)?;
        // SAFETY: `session.raw()` is a live WinHTTP session handle.
        unsafe {
            WinHttpSetTimeouts(
                session.raw(),
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS,
                initial_recv_ms,
            )
        }
        .map_err(|_| PlatformError::driver_catalog_unavailable(OFFLINE))?;

        let host_w = to_wide_z(&host);
        // SAFETY: `session.raw()` is valid and `host_w` is the pinned catalog host on port 443.
        let connect_raw = unsafe {
            WinHttpConnect(
                session.raw(),
                PCWSTR(host_w.as_ptr()),
                HTTPS_DEFAULT_PORT,
                0,
            )
        };
        if connect_raw.is_null() {
            return Err(PlatformError::driver_catalog_unavailable(OFFLINE));
        }
        let connect = WinHttpHandle(connect_raw);

        let verb_w = to_wide_z("GET");
        let object_w = to_wide_z(&object_path);
        let version_w = to_wide_z("HTTP/1.1");
        // SAFETY: `connect.raw()` is valid, strings are NUL-terminated UTF-16, and `WINHTTP_FLAG_SECURE` enforces HTTPS.
        let request_raw = unsafe {
            WinHttpOpenRequest(
                connect.raw(),
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(object_w.as_ptr()),
                PCWSTR(version_w.as_ptr()),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if request_raw.is_null() {
            return Err(PlatformError::driver_catalog_unavailable(OFFLINE));
        }
        let request = WinHttpHandle(request_raw);

        // Disable automatic redirects (never follow redirects, even to the same host).
        let redirect_never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
        // SAFETY: `request.raw()` is valid and `redirect_never` is a 4-byte DWORD option value.
        unsafe {
            WinHttpSetOption(
                Some(request.raw().cast_const()),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_never),
            )
        }
        .map_err(|_| PlatformError::driver_catalog_unavailable(OFFLINE))?;

        // Disable cookies.
        let disable_cookies = WINHTTP_DISABLE_COOKIES.to_le_bytes();
        // SAFETY: `request.raw()` is valid and `disable_cookies` is a 4-byte DWORD option value.
        unsafe {
            WinHttpSetOption(
                Some(request.raw().cast_const()),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disable_cookies),
            )
        }
        .map_err(|_| PlatformError::driver_catalog_unavailable(OFFLINE))?;

        // Apply per-request timeouts bounded by the 5-minute total deadline.
        let send_recv_ms = remaining_timeout_ms(deadline)?;
        // SAFETY: `request.raw()` is a live WinHTTP request handle.
        unsafe {
            WinHttpSetTimeouts(
                request.raw(),
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS.min(send_recv_ms),
                send_recv_ms,
            )
        }
        .map_err(|_| PlatformError::driver_catalog_unavailable(OFFLINE))?;

        // SAFETY: `request.raw()` is a configured GET request with no optional body.
        if unsafe { WinHttpSendRequest(request.raw(), None, None, 0, 0, 0) }.is_err() {
            return Err(map_winhttp_error(deadline));
        }

        // SAFETY: `request.raw()` has sent its request; waits for response headers.
        if unsafe { WinHttpReceiveResponse(request.raw(), null_mut()) }.is_err() {
            return Err(map_winhttp_error(deadline));
        }

        let status = query_status_code(request.raw())?;
        if (300..400).contains(&status) {
            return Err(PlatformError::other(format!(
                "Microsoft's Update Catalog sent the download elsewhere ({status}); Zeroframe downloads drivers only from {}.",
                DriverUpdates::CATALOG_HOST
            )));
        }
        if !(200..300).contains(&status) {
            return Err(PlatformError::driver_catalog_unavailable(format!(
                "Microsoft's Update Catalog answered {status} for the download. Try again later."
            )));
        }

        if let Some(content_len) = query_content_length(request.raw())
            && content_len > max_bytes
        {
            return Err(PlatformError::other(too_large(max_bytes)));
        }

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(PlatformError::from)?;

        let result = stream_winhttp_capped(request.raw(), &mut file, max_bytes, deadline);
        if result.is_err() {
            drop(file);
            let _ = fs::remove_file(&target);
        }
        result
    }

    fn signer(&self, path: &str) -> PlatformResult<Option<FileSigner>> {
        if !is_local_drive_path(path) {
            return Err(PlatformError::invalid_data(format!(
                "{path} isn't a local drive path."
            )));
        }

        let wide_path = to_wide_z(path);
        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(wide_path.as_ptr()),
            hFile: HANDLE::default(),
            pgKnownSubject: null_mut(),
        };

        let mut data = WINTRUST_DATA {
            cbStruct: size_of::<WINTRUST_DATA>() as u32,
            pPolicyCallbackData: null_mut(),
            pSIPClientData: null_mut(),
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            hWVTStateData: HANDLE::default(),
            pwszURLReference: windows::core::PWSTR::null(),
            dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
            dwUIContext: Default::default(),
            pSignatureSettings: null_mut(),
        };

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let hwnd = HWND(INVALID_HANDLE_VALUE.0);

        // SAFETY: `file_info` and `data` remain alive and pinned on the stack while `WinVerifyTrust`
        // runs and until `state_guard` invokes `WTD_STATEACTION_CLOSE`.
        let status = unsafe {
            WinVerifyTrust(
                hwnd,
                &mut action as *mut GUID,
                (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
            )
        };
        let state_guard = WinTrustStateGuard {
            hwnd,
            action: &mut action,
            data: &mut data,
        };

        if status != 0 {
            return Ok(None);
        }

        // Link directly from `wintrust.dll` because `windows` gates these two helpers on
        // `Win32_Security_Cryptography_Sip` while `CRYPT_PROVIDER_SGNR` is already available.
        windows_core::link!(
            "wintrust.dll" "system" fn WTHelperProvDataFromStateData(
                hstatedata: HANDLE
            ) -> *mut c_void
        );
        windows_core::link!(
            "wintrust.dll" "system" fn WTHelperGetProvSignerFromChain(
                pprovdata: *mut c_void,
                idxsigner: u32,
                fcountersigner: BOOL,
                idxcountersigner: u32
            ) -> *mut CRYPT_PROVIDER_SGNR
        );

        // SAFETY: `hWVTStateData` is valid while `state_guard` has not closed it yet.
        let prov_data = unsafe { WTHelperProvDataFromStateData(state_guard.data.hWVTStateData) };
        if prov_data.is_null() {
            return Ok(None);
        }

        // SAFETY: `prov_data` is a non-null `CRYPT_PROVIDER_DATA` returned by WinTrust.
        let signer_ptr = unsafe { WTHelperGetProvSignerFromChain(prov_data, 0, BOOL(0), 0) };
        if signer_ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: `signer_ptr` points to a valid `CRYPT_PROVIDER_SGNR` owned by WinTrust state.
        let signer = unsafe { &*signer_ptr };
        if (signer.cbStruct as usize) < size_of::<CRYPT_PROVIDER_SGNR>()
            || signer.pChainContext.is_null()
        {
            return Ok(None);
        }

        let extracted = extract_signer_from_chain(signer.pChainContext);
        Ok(extracted)
    }

    fn expand(&self, cab: &str, folder: &str) -> PlatformResult<ExpandedPackage> {
        refuse_system()?;
        let arguments = Self::expand_arguments(cab, folder)?;
        let cab_path = PathBuf::from(&arguments[0]);
        let dest_path = PathBuf::from(&arguments[2]);

        require_no_links(&cab_path)?;
        require_no_links(&dest_path)?;

        let export_root = WindowsDeviceDrivers::export_root()?;
        let package = cab_path.parent().ok_or_else(|| {
            PlatformError::invalid_data(format!(
                "{folder} isn't beside {cab} in a package's folder of Zeroframe's."
            ))
        })?;
        let dest_parent = dest_path.parent().ok_or_else(|| {
            PlatformError::invalid_data(format!(
                "{folder} isn't beside {cab} in a package's folder of Zeroframe's."
            ))
        })?;
        let pkg_parent = package.parent().ok_or_else(|| {
            PlatformError::invalid_data(format!(
                "{folder} isn't beside {cab} in a package's folder of Zeroframe's."
            ))
        })?;

        if !package
            .to_string_lossy()
            .eq_ignore_ascii_case(&dest_parent.to_string_lossy())
            || !pkg_parent
                .to_string_lossy()
                .eq_ignore_ascii_case(&export_root.to_string_lossy())
        {
            return Err(PlatformError::invalid_data(format!(
                "{folder} isn't beside {cab} in a package's folder of Zeroframe's."
            )));
        }

        let data_dir = default_data_dir()?;
        let _chain = driver_folders::hold_chain(package, &data_dir, driver_folders::by_admins)
            .map_err(PlatformError::from)?;

        create_new_admin_dir(&dest_path)?;

        if !cfg!(target_pointer_width = "64") {
            return Err(PlatformError::other(
                "Zeroframe changes drivers only as a 64-bit process.",
            ));
        }

        let exe = system_directory()?.join("expand.exe");
        let mut child = Command::new(&exe)
            .args(&arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| PlatformError::other(format!("Couldn't start expand ({e}).")))?;

        let stdout_drain = child.stdout.take().map(|mut s| {
            thread::spawn(move || {
                let _ = io::copy(&mut s, &mut io::sink());
            })
        });
        let stderr_drain = child.stderr.take().map(|mut s| {
            thread::spawn(move || {
                let _ = io::copy(&mut s, &mut io::sink());
            })
        });

        let raw_handle = HANDLE(child.as_raw_handle());
        let timeout_ms = EXPAND_TIMEOUT.as_millis() as u32;
        // SAFETY: `raw_handle` is the live Win32 process handle owned by `child`.
        let wait = unsafe { WaitForSingleObject(raw_handle, timeout_ms) };
        if wait == WAIT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(t) = stdout_drain {
                let _ = t.join();
            }
            if let Some(t) = stderr_drain {
                let _ = t.join();
            }
            return Err(PlatformError::other(
                "expand is still running after 2 minutes; nothing was installed.",
            ));
        }
        if wait != WAIT_OBJECT_0 {
            let err = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            if let Some(t) = stdout_drain {
                let _ = t.join();
            }
            if let Some(t) = stderr_drain {
                let _ = t.join();
            }
            return Err(PlatformError::other(format!(
                "Couldn't wait for expand ({err}); nothing was installed."
            )));
        }

        let status = child
            .wait()
            .map_err(|e| PlatformError::other(format!("Couldn't read expand exit code ({e}).")))?;
        if let Some(t) = stdout_drain {
            let _ = t.join();
        }
        if let Some(t) = stderr_drain {
            let _ = t.join();
        }

        let code = status.code().unwrap_or(-1);
        if code != 0 {
            return Err(PlatformError::other(format!(
                "expand couldn't unpack the driver's cab ({code}); nothing was installed."
            )));
        }

        // Re-hash the entire package folder (including the downloaded cab) from disk.
        let held = driver_folders::hold(package, &data_dir, driver_folders::by_admins)
            .map_err(PlatformError::from)?;
        let manifest = held.manifest();

        let dest_prefix = format!("{}\\", dest_path.to_string_lossy().trim_end_matches('\\'));
        let mut rel_entries = Vec::new();
        for (entry_path, is_dir) in entries(&dest_path)? {
            let s = entry_path.to_string_lossy();
            let rel = if s.len() > dest_prefix.len()
                && s[..dest_prefix.len()].eq_ignore_ascii_case(&dest_prefix)
            {
                &s[dest_prefix.len()..]
            } else {
                s.as_ref()
            };
            if is_dir {
                rel_entries.push(format!("{rel}\\"));
            } else {
                rel_entries.push(rel.to_string());
            }
        }

        Ok(ExpandedPackage {
            entries: rel_entries,
            manifest,
        })
    }

    fn read_text(&self, path: &str) -> PlatformResult<String> {
        let full = under_export_root(path)?;
        require_no_links(&full)?;
        let bytes = fs::read(&full).map_err(PlatformError::from)?;
        Ok(decode_inf_text(&bytes))
    }

    fn remove(&self, folder: &str) -> PlatformResult<()> {
        let full = under_export_root(folder)?;
        let export_root = WindowsDeviceDrivers::export_root()?;
        let parent_ok = full.parent().is_some_and(|p| {
            p.to_string_lossy()
                .eq_ignore_ascii_case(&export_root.to_string_lossy())
        });
        let name_ok = full
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains("-catalog-"));
        if !parent_ok || !name_ok {
            return Err(PlatformError::invalid_data(format!(
                "{folder} isn't a folder of Zeroframe's for an Update Catalog package."
            )));
        }
        let data_dir = default_data_dir()?;
        driver_folders::delete(&full, &data_dir, driver_folders::by_admins)
            .map_err(PlatformError::from)
    }
}

// ---------------------------------------------------------------------------
// WinHTTP & CryptoAPI helpers
// ---------------------------------------------------------------------------

fn remaining_timeout_ms(deadline: Instant) -> PlatformResult<i32> {
    let now = Instant::now();
    if now >= deadline {
        return Err(timed_out());
    }
    let ms = deadline.saturating_duration_since(now).as_millis();
    Ok(ms.clamp(1, i32::MAX as u128) as i32)
}

fn map_winhttp_error(deadline: Instant) -> PlatformError {
    // SAFETY: Reading thread-local Win32 error immediately after a failed WinHTTP call.
    let err = unsafe { GetLastError() };
    if Instant::now() >= deadline || err.0 == ERROR_WINHTTP_TIMEOUT {
        timed_out()
    } else {
        PlatformError::driver_catalog_unavailable(OFFLINE)
    }
}

fn query_status_code(request: *mut c_void) -> PlatformResult<u32> {
    let mut status: u32 = 0;
    let mut len = size_of::<u32>() as u32;
    let mut index: u32 = 0;
    // SAFETY: `request` is a valid WinHTTP handle after `WinHttpReceiveResponse`; `status` is 4 bytes.
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut len,
            &mut index,
        )
    }
    .map_err(|_| PlatformError::driver_catalog_unavailable(OFFLINE))?;
    Ok(status)
}

fn query_content_length(request: *mut c_void) -> Option<i64> {
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * size_of::<u16>()) as u32;
    let mut index: u32 = 0;
    // SAFETY: `request` is a valid WinHTTP handle and `buf` is a writable UTF-16 buffer.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_CONTENT_LENGTH,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut len,
            &mut index,
        )
    };
    if ok.is_err() || len == 0 {
        return None;
    }
    let units = (len as usize / size_of::<u16>()).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..units]);
    text.trim_end_matches('\0').trim().parse::<i64>().ok()
}

fn stream_winhttp_capped<W: Write>(
    request: *mut c_void,
    target: &mut W,
    max_bytes: i64,
    deadline: Instant,
) -> PlatformResult<DownloadedFile> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    let mut total: i64 = 0;

    loop {
        let recv_ms = remaining_timeout_ms(deadline)?;
        // SAFETY: `request` is a live WinHTTP request handle.
        let _ = unsafe {
            WinHttpSetTimeouts(
                request,
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS,
                CONNECT_TIMEOUT_MS.min(recv_ms),
                recv_ms,
            )
        };

        let to_read = max_bytes
            .saturating_add(1)
            .saturating_sub(total)
            .clamp(1, buf.len() as i64) as u32;
        let mut bytes_read: u32 = 0;
        // SAFETY: `request` is a live WinHTTP handle and `buf` has at least `to_read` writable bytes.
        let res = unsafe {
            WinHttpReadData(
                request,
                buf.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut bytes_read,
            )
        };
        if res.is_err() {
            return Err(map_winhttp_error(deadline));
        }
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        if bytes_read == 0 {
            break;
        }
        total = total
            .checked_add(i64::from(bytes_read))
            .ok_or_else(|| PlatformError::other(too_large(max_bytes)))?;
        if total > max_bytes {
            return Err(PlatformError::other(too_large(max_bytes)));
        }
        let chunk = &buf[..bytes_read as usize];
        hasher.update(chunk);
        target.write_all(chunk).map_err(|_| {
            if Instant::now() >= deadline {
                timed_out()
            } else {
                PlatformError::driver_catalog_unavailable(OFFLINE)
            }
        })?;
    }

    Ok(DownloadedFile {
        bytes: total,
        sha256: hex_encode_upper(&hasher.finalize()),
    })
}

fn extract_signer_from_chain(chain_ctx: *const CERT_CHAIN_CONTEXT) -> Option<FileSigner> {
    if chain_ctx.is_null() {
        return None;
    }
    // SAFETY: `chain_ctx` is a valid `CERT_CHAIN_CONTEXT` owned by the open WinTrust state.
    let chain = unsafe { &*chain_ctx };
    if chain.cChain == 0 || chain.rgpChain.is_null() {
        return None;
    }
    // SAFETY: `chain.cChain >= 1` so `rgpChain[0]` is valid.
    let simple_ptr = unsafe { *chain.rgpChain };
    if simple_ptr.is_null() {
        return None;
    }
    // SAFETY: `simple_ptr` points to the primary `CERT_SIMPLE_CHAIN`.
    let simple = unsafe { &*simple_ptr };
    if simple.cElement < 2 || simple.rgpElement.is_null() {
        return None;
    }
    let last_idx = (simple.cElement - 1) as usize;
    // SAFETY: `simple.cElement >= 2`, so indices `0` and `last_idx` are in bounds.
    let (leaf_el, root_el) = unsafe { (*simple.rgpElement, *simple.rgpElement.add(last_idx)) };
    if leaf_el.is_null() || root_el.is_null() {
        return None;
    }
    // SAFETY: Both elements are non-null `CERT_CHAIN_ELEMENT` pointers in the active chain.
    let (leaf_cert, root_cert) = unsafe { ((*leaf_el).pCertContext, (*root_el).pCertContext) };
    if leaf_cert.is_null() || root_cert.is_null() {
        return None;
    }

    let name = cert_simple_name(leaf_cert)?;
    let root = cert_sha1_thumbprint(root_cert)?;
    Some(FileSigner { name, root })
}

fn cert_simple_name(cert: *const CERT_CONTEXT) -> Option<String> {
    // SAFETY: Sizing query passes `None` output buffer for a valid `CERT_CONTEXT`.
    let len = unsafe { CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None) };
    if len <= 1 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` has capacity `len` UTF-16 code units (including terminating NUL).
    let written =
        unsafe { CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf)) };
    if written <= 1 {
        return None;
    }
    let end = buf
        .iter()
        .take(written as usize)
        .position(|&c| c == 0)
        .unwrap_or((written as usize).saturating_sub(1));
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn cert_sha1_thumbprint(cert: *const CERT_CONTEXT) -> Option<String> {
    let mut hash = [0u8; 20];
    let mut len = hash.len() as u32;
    // SAFETY: `cert` is a valid `CERT_CONTEXT` and `hash` has 20 bytes for SHA-1.
    let ok = unsafe {
        CertGetCertificateContextProperty(
            cert,
            CERT_SHA1_HASH_PROP_ID,
            Some(hash.as_mut_ptr().cast::<c_void>()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 || (len as usize) > hash.len() {
        return None;
    }
    Some(hex_encode_upper(&hash[..len as usize]))
}

fn decode_inf_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn is_valid_folder_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_local_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'\\' | b'/')
        && !path.contains('\0')
}

fn too_large(max_bytes: i64) -> String {
    format!(
        "The download is larger than the {max_bytes} bytes Zeroframe expects; it stopped reading, and nothing was installed."
    )
}

fn timed_out() -> PlatformError {
    PlatformError::driver_catalog_unavailable(
        "Microsoft's Update Catalog didn't finish the download in 5 minutes; nothing was installed. Try again later.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn catalog_url_validation_pins_host_and_https_default_port() {
        let (host, path) = WindowsDriverCatalog::parse_catalog_url(
            "https://catalog.s.download.windowsupdate.com/d/msdownload/update/driver/pkg.cab",
        )
        .expect("valid catalog URL");
        assert_eq!(host, DriverUpdates::CATALOG_HOST);
        assert_eq!(path, "/d/msdownload/update/driver/pkg.cab");

        assert!(
            WindowsDriverCatalog::parse_catalog_url(
                "http://catalog.s.download.windowsupdate.com/d/pkg.cab"
            )
            .is_err()
        );
        assert!(
            WindowsDriverCatalog::parse_catalog_url("https://evil.example.com/d/pkg.cab").is_err()
        );
        assert!(
            WindowsDriverCatalog::parse_catalog_url(
                "https://catalog.s.download.windowsupdate.com:8443/d/pkg.cab"
            )
            .is_err()
        );
    }

    #[test]
    fn copy_capped_hashes_and_stops_past_max_bytes() {
        let payload = b"zeroframe-driver-cab-bytes";
        let mut src = Cursor::new(payload.as_slice());
        let mut dst = Vec::new();
        let file = WindowsDriverCatalog::copy_capped(&mut src, &mut dst, payload.len() as i64)
            .expect("exact size should succeed");
        assert_eq!(file.bytes, payload.len() as i64);
        assert_eq!(dst, payload);
        assert_eq!(file.sha256.len(), 64);

        let mut src_over = Cursor::new(payload.as_slice());
        let mut dst_over = Vec::new();
        let err = WindowsDriverCatalog::copy_capped(
            &mut src_over,
            &mut dst_over,
            (payload.len() - 1) as i64,
        )
        .expect_err("exceeding max_bytes must fail");
        assert!(matches!(err, PlatformError::Other(msg) if msg.contains("larger than")));
    }

    #[test]
    fn signer_reads_windows_system_binary_offline() {
        let catalog = WindowsDriverCatalog::new();
        let pnputil = system_directory().unwrap().join("pnputil.exe");
        // Verify offline WinVerifyTrust executes without errors; system binaries on Windows
        // either return Some(FileSigner) or None (if catalog-signed rather than embedded).
        let res = catalog.signer(&pnputil.to_string_lossy());
        assert!(res.is_ok(), "WinVerifyTrust failed unexpectedly: {res:?}");
        if let Ok(Some(signer)) = res {
            assert!(!signer.name.is_empty());
            assert_eq!(signer.root.len(), 40);
        }
        // Relative and UNC paths are always rejected.
        assert!(catalog.signer("pnputil.exe").is_err());
        assert!(catalog.signer(r"C:pnputil.exe").is_err());
        assert!(catalog.signer(r"\\server\share\driver.cat").is_err());
        assert!(catalog.signer("//server/share/driver.cat").is_err());
        assert!(catalog.signer(r"\\?\UNC\server\share\driver.cat").is_err());
    }

    #[test]
    fn folder_name_and_bom_decoding_work() {
        assert!(is_valid_folder_name("amd-psp_1.0"));
        assert!(!is_valid_folder_name(""));
        assert!(!is_valid_folder_name("../escape"));
        assert!(!is_valid_folder_name("a b"));

        // UTF-16 LE BOM decoding for INF files.
        let mut utf16 = vec![0xFFu8, 0xFE];
        for u in "[Version]\r\n".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_inf_text(&utf16), "[Version]\r\n");
    }
}
