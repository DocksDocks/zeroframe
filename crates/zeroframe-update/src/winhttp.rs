use crate::{
    APP_DOWNLOAD_URL_PREFIX, APP_RELEASES_URL_PREFIX, AppUpdateInfo, MAX_REDIRECT_HOPS,
    MAX_UPDATE_ZIP_BYTES, MIN_UPDATE_ZIP_BYTES, UpdateApplyError, decode_sha256_hex,
    reject_reparse_points_along,
};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(600);
const ZIP_LOCAL_FILE_HEADER_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
const UPDATE_ZIP_TMP_PREFIX: &str = "Zeroframe-update.";

static DOWNLOAD_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Metadata response returned by the GitHub Releases API check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataResponse {
    pub status: u32,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

/// Builds a sanitized `Zeroframe/<version>` User-Agent string.
pub(crate) fn user_agent_for_version(current_version: &str) -> String {
    let ver = current_version.trim();
    if !ver.is_empty()
        && ver.len() <= 32
        && ver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        format!("Zeroframe/{ver}")
    } else {
        concat!("Zeroframe/", env!("CARGO_PKG_VERSION")).to_owned()
    }
}

/// Strictly parses an absolute `https://` URL into `(lowercase_host, port, path_and_query)`.
///
/// Rejects `http://`, userinfo (`@`), whitespace/control characters, non-ASCII or malformed
/// hostnames, leading/trailing dots, consecutive dots, and invalid ports.
pub fn parse_https_url(url: &str) -> Option<(String, u16, String)> {
    if url
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }

    let rest = url.strip_prefix("https://")?;
    let (authority, raw_path) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let (host_raw, port) = if let Some((h, p_str)) = authority.rsplit_once(':') {
        if h.contains(':') || p_str.is_empty() || !p_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = p_str.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        (h, port)
    } else {
        (authority, 443u16)
    };

    if !is_valid_ascii_hostname(host_raw) {
        return None;
    }

    let path_without_fragment = raw_path.split('#').next().unwrap_or("/");
    if path_without_fragment.contains('\\') {
        return None;
    }
    let path = if path_without_fragment.is_empty() {
        "/".to_owned()
    } else if path_without_fragment.starts_with('?') {
        format!("/{path_without_fragment}")
    } else {
        path_without_fragment.to_owned()
    };

    Some((host_raw.to_ascii_lowercase(), port, path))
}

fn is_valid_ascii_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    true
}

fn has_path_traversal(path_and_query: &str) -> bool {
    let path = path_and_query.split('?').next().unwrap_or(path_and_query);
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return true;
    }
    path.split('/').any(|seg| seg == "." || seg == "..")
}

/// Validates that a release page URL belongs to Zeroframe's GitHub Releases over HTTPS.
pub fn is_allowed_release_url(url: &str) -> bool {
    url.starts_with(APP_RELEASES_URL_PREFIX)
        && parse_https_url(url).is_some_and(|(host, port, path)| {
            host == "github.com" && port == 443 && !has_path_traversal(&path)
        })
}

/// Validates that an initial download URL points to Zeroframe's GitHub release assets over HTTPS.
pub fn is_allowed_download_url(url: &str) -> bool {
    url.starts_with(APP_DOWNLOAD_URL_PREFIX)
        && parse_https_url(url).is_some_and(|(host, port, path)| {
            host == "github.com" && port == 443 && !has_path_traversal(&path)
        })
}

/// Validates that a redirect target host is GitHub or an exact release CDN host
/// (`objects.githubusercontent.com`, `release-assets.githubusercontent.com`, or dot-boundary
/// subdomains of those two CDN hosts — never arbitrary `*.githubusercontent.com`).
pub fn is_allowed_redirect_host(host: &str) -> bool {
    if !is_valid_ascii_hostname(host) {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
    ) || lower.ends_with(".objects.githubusercontent.com")
        || lower.ends_with(".release-assets.githubusercontent.com")
}

/// Validates a redirect step, enforcing hop limits, HTTPS-only URLs, port 443, and host allowlist.
pub(crate) fn validate_redirect_step(
    hop: usize,
    location: &str,
) -> Result<(String, u16, String), UpdateApplyError> {
    if hop >= MAX_REDIRECT_HOPS {
        return Err(UpdateApplyError::Network(
            "Too many redirects while downloading update.".into(),
        ));
    }
    let (host, port, path) = parse_https_url(location.trim()).ok_or_else(|| {
        UpdateApplyError::Integrity(
            "Invalid or non-HTTPS redirect target while downloading update.".into(),
        )
    })?;
    if port != 443 || !is_allowed_redirect_host(&host) {
        return Err(UpdateApplyError::Integrity(format!(
            "Redirect host `{host}` is not allowed for Zeroframe updates."
        )));
    }
    Ok((host, port, path))
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(mut self) -> PathBuf {
        self.armed = false;
        std::mem::take(&mut self.path)
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed && !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn create_temp_zip_file(dest_dir: &Path) -> Result<(PathBuf, File), UpdateApplyError> {
    reject_reparse_points_along(dest_dir)?;
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = DOWNLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dest_dir.join(format!("{UPDATE_ZIP_TMP_PREFIX}{pid}.{seq}.zip.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(5) =>
            {
                return Err(UpdateApplyError::NotWritable(format!(
                    "Destination directory `{}` is not writable ({err}).",
                    dest_dir.display()
                )));
            }
            Err(err) => {
                return Err(UpdateApplyError::Apply(format!(
                    "Failed to create temporary download file ({err})."
                )));
            }
        }
    }
    Err(UpdateApplyError::Apply(
        "Failed to allocate a unique temporary download file.".into(),
    ))
}

pub(crate) struct StreamVerifySpec {
    pub expected_sha256: [u8; 32],
    pub expected_size: u64,
    pub min_bytes: u64,
    pub deadline: Instant,
}

/// Streams a download reader into a unique temp file in `dest_dir`, verifying ZIP magic,
/// size bounds, cancellation, deadline, and SHA-256 before returning the verified path.
///
/// On any error or cancellation, the temporary file is deleted automatically.
pub(crate) fn stream_and_verify_to_temp_file<R, F>(
    mut reader: R,
    dest_dir: &Path,
    spec: StreamVerifySpec,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<PathBuf, UpdateApplyError>
where
    R: Read,
    F: FnMut(u64, Option<u64>),
{
    let StreamVerifySpec {
        expected_sha256,
        expected_size,
        min_bytes,
        deadline,
    } = spec;
    if !(min_bytes..=MAX_UPDATE_ZIP_BYTES).contains(&expected_size) {
        return Err(UpdateApplyError::Integrity(
            "Reported update archive size is outside allowed bounds.".into(),
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(UpdateApplyError::Cancelled);
    }

    let (staged_path, file) = create_temp_zip_file(dest_dir)?;
    let guard = TempFileGuard::new(staged_path);

    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut magic = [0u8; 4];
    let mut magic_seen = 0usize;

    on_progress(0, Some(expected_size));

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateApplyError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(UpdateApplyError::Network(
                "Timed out while downloading update archive.".into(),
            ));
        }

        let read_len = reader.read(&mut buf).map_err(|err| {
            UpdateApplyError::Network(format!(
                "Download interrupted while reading stream ({err})."
            ))
        })?;
        if read_len == 0 {
            break;
        }

        let chunk = &buf[..read_len];
        if magic_seen < ZIP_LOCAL_FILE_HEADER_MAGIC.len() {
            let need = (ZIP_LOCAL_FILE_HEADER_MAGIC.len() - magic_seen).min(chunk.len());
            magic[magic_seen..magic_seen + need].copy_from_slice(&chunk[..need]);
            magic_seen += need;
            if magic_seen == ZIP_LOCAL_FILE_HEADER_MAGIC.len()
                && magic != ZIP_LOCAL_FILE_HEADER_MAGIC
            {
                return Err(UpdateApplyError::Integrity(
                    "Downloaded file does not have a valid ZIP header.".into(),
                ));
            }
        }

        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_UPDATE_ZIP_BYTES || downloaded > expected_size {
            return Err(UpdateApplyError::Integrity(
                "Downloaded archive exceeded expected release size.".into(),
            ));
        }

        writer.write_all(chunk).map_err(|err| {
            UpdateApplyError::Apply(format!("Failed to write update archive ({err})."))
        })?;
        hasher.update(chunk);
        on_progress(downloaded, Some(expected_size));
    }

    writer.flush().map_err(|err| {
        UpdateApplyError::Apply(format!("Failed to flush update archive ({err})."))
    })?;
    let file = writer.into_inner().map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to finalize update archive buffer ({}).",
            err.error()
        ))
    })?;
    file.sync_data().map_err(|err| {
        UpdateApplyError::Apply(format!("Failed to sync update archive ({err})."))
    })?;
    drop(file);

    if magic_seen < ZIP_LOCAL_FILE_HEADER_MAGIC.len() || magic != ZIP_LOCAL_FILE_HEADER_MAGIC {
        return Err(UpdateApplyError::Integrity(
            "Downloaded file is truncated or not a valid ZIP archive.".into(),
        ));
    }
    if downloaded < min_bytes || downloaded != expected_size {
        return Err(UpdateApplyError::Integrity(
            "Downloaded archive size does not match release metadata.".into(),
        ));
    }

    let actual_hash: [u8; 32] = hasher.finalize().into();
    if actual_hash != expected_sha256 {
        return Err(UpdateApplyError::Integrity(
            "SHA-256 verification failed; downloaded archive was discarded.".into(),
        ));
    }

    Ok(guard.disarm())
}

fn validate_download_info(info: &AppUpdateInfo) -> Result<(&str, [u8; 32], u64), UpdateApplyError> {
    let initial_url = info.download_url.as_deref().ok_or_else(|| {
        UpdateApplyError::MissingMetadata(
            "Release metadata is missing a direct download URL.".into(),
        )
    })?;
    if !is_allowed_download_url(initial_url) {
        return Err(UpdateApplyError::Integrity(
            "Release download URL is not an allowed GitHub release asset URL.".into(),
        ));
    }
    let raw_sha = info.sha256.as_deref().ok_or_else(|| {
        UpdateApplyError::MissingMetadata(
            "Release metadata is missing a SHA-256 digest for verification.".into(),
        )
    })?;
    let expected_hash = decode_sha256_hex(raw_sha).ok_or_else(|| {
        UpdateApplyError::MissingMetadata("Release SHA-256 digest is malformed.".into())
    })?;
    let expected_size = info.asset_size.ok_or_else(|| {
        UpdateApplyError::MissingMetadata("Release metadata is missing the asset size.".into())
    })?;
    if !(MIN_UPDATE_ZIP_BYTES..=MAX_UPDATE_ZIP_BYTES).contains(&expected_size) {
        return Err(UpdateApplyError::Integrity(
            "Release asset size is outside the allowed range.".into(),
        ));
    }
    Ok((initial_url, expected_hash, expected_size))
}

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::{APP_RELEASES_API_HOST, APP_RELEASES_API_PATH, MAX_METADATA_BYTES};
    use core::ffi::c_void;
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_PROTOCOL_FLAG_HTTP2,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct WinHttpHandle(*mut c_void);

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_session(
        user_agent: &str,
        connect_timeout_ms: i32,
        receive_timeout_ms: i32,
    ) -> Result<WinHttpHandle, String> {
        let ua_w = to_wide_z(user_agent);
        let mut h_session = unsafe {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if h_session.is_null() {
            h_session = unsafe {
                WinHttpOpen(
                    PCWSTR(ua_w.as_ptr()),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            };
        }
        if h_session.is_null() {
            return Err("Failed to initialize WinHTTP session.".into());
        }

        let handle = WinHttpHandle(h_session);
        unsafe {
            let _ = WinHttpSetTimeouts(
                handle.0,
                connect_timeout_ms,
                connect_timeout_ms,
                15_000,
                receive_timeout_ms,
            );
            let http2_flags = WINHTTP_PROTOCOL_FLAG_HTTP2.to_ne_bytes();
            let _ = WinHttpSetOption(
                Some(handle.0),
                WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
                Some(&http2_flags),
            );
            let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            let _ = WinHttpSetOption(
                Some(handle.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_policy),
            );
        }
        Ok(handle)
    }

    fn disable_request_redirects(h_req: *mut c_void) -> Result<(), String> {
        let disable = WINHTTP_DISABLE_REDIRECTS.to_ne_bytes();
        unsafe { WinHttpSetOption(Some(h_req), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable)) }
            .map_err(|err| format!("Failed to disable automatic WinHTTP redirects ({err})."))
    }

    fn query_status_code(h_req: *mut c_void) -> Result<u32, String> {
        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut header_idx: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status_code).cast()),
                &mut status_len,
                &mut header_idx,
            )
        }
        .map_err(|err| format!("Failed to read HTTP status code ({err})."))?;
        Ok(status_code)
    }

    fn query_standard_header(h_req: *mut c_void, info_level: u32) -> Option<String> {
        let mut stack_buf = [0u16; 512];
        let mut byte_len = (stack_buf.len() * 2) as u32;
        let mut idx: u32 = 0;
        let res = unsafe {
            WinHttpQueryHeaders(
                h_req,
                info_level,
                PCWSTR::null(),
                Some(stack_buf.as_mut_ptr().cast()),
                &mut byte_len,
                &mut idx,
            )
        };
        if res.is_ok() && byte_len > 0 {
            let u16_len = (byte_len as usize / 2).min(stack_buf.len());
            let s = String::from_utf16_lossy(&stack_buf[..u16_len])
                .trim()
                .to_owned();
            return (!s.is_empty()).then_some(s);
        }
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER
            || byte_len == 0
            || byte_len > 16_384
        {
            return None;
        }
        let mut heap_buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let mut heap_byte_len = (heap_buf.len() * 2) as u32;
        idx = 0;
        let res2 = unsafe {
            WinHttpQueryHeaders(
                h_req,
                info_level,
                PCWSTR::null(),
                Some(heap_buf.as_mut_ptr().cast()),
                &mut heap_byte_len,
                &mut idx,
            )
        };
        if res2.is_ok() && heap_byte_len > 0 {
            let u16_len = (heap_byte_len as usize / 2).min(heap_buf.len());
            let s = String::from_utf16_lossy(&heap_buf[..u16_len])
                .trim()
                .to_owned();
            (!s.is_empty()).then_some(s)
        } else {
            None
        }
    }

    fn sanitize_etag(raw: Option<String>) -> Option<String> {
        let s = raw?;
        let trimmed = s.trim();
        if trimmed.is_empty()
            || trimmed.len() > 256
            || trimmed.bytes().any(|b| b.is_ascii_control())
        {
            return None;
        }
        Some(trimmed.to_owned())
    }

    pub(crate) fn fetch_latest_release_json(
        if_none_match: Option<&str>,
        current_version: &str,
    ) -> Result<MetadataResponse, String> {
        let ua = user_agent_for_version(current_version);
        let session = open_session(&ua, 10_000, 15_000)?;

        let host_w = to_wide_z(APP_RELEASES_API_HOST);
        let h_conn = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0) };
        if h_conn.is_null() {
            return Err("Failed to connect to api.github.com.".into());
        }
        let conn = WinHttpHandle(h_conn);

        let method_w = to_wide_z("GET");
        let path_w = to_wide_z(APP_RELEASES_API_PATH);
        let h_req = unsafe {
            WinHttpOpenRequest(
                conn.0,
                PCWSTR(method_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if h_req.is_null() {
            return Err("Failed to open HTTPS request for GitHub Releases.".into());
        }
        let req = WinHttpHandle(h_req);
        disable_request_redirects(req.0)?;

        let mut headers = String::from(
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        );
        if let Some(etag) = if_none_match
            && !etag.is_empty()
            && etag.len() <= 256
            && !etag.bytes().any(|b| b.is_ascii_control())
        {
            headers.push_str("If-None-Match: ");
            headers.push_str(etag);
            headers.push_str("\r\n");
        }
        let headers_utf16: Vec<u16> = headers.encode_utf16().collect();

        unsafe { WinHttpSendRequest(req.0, Some(&headers_utf16), None, 0, 0, 0) }
            .map_err(|err| format!("Failed to send GitHub Releases request ({err})."))?;
        unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
            .map_err(|err| format!("Timed out waiting for GitHub Releases response ({err})."))?;

        let status = query_status_code(req.0)?;
        let etag = sanitize_etag(query_standard_header(req.0, WINHTTP_QUERY_ETAG));

        if status == 304 {
            return Ok(MetadataResponse {
                status,
                etag,
                body: Vec::new(),
            });
        }

        let mut body = Vec::new();
        let mut chunk = [0u8; 8 * 1024];
        loop {
            let mut read_bytes: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read_bytes,
                )
            }
            .map_err(|err| format!("Failed to read GitHub Releases body ({err})."))?;
            if read_bytes == 0 {
                break;
            }
            let n = read_bytes as usize;
            if body.len().saturating_add(n) > MAX_METADATA_BYTES {
                return Err("GitHub Releases metadata response exceeded 256 KiB limit.".into());
            }
            body.extend_from_slice(&chunk[..n]);
        }

        Ok(MetadataResponse { status, etag, body })
    }

    struct WinHttpReader {
        h_req: *mut c_void,
    }

    impl Read for WinHttpReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let to_read = buf.len().min(u32::MAX as usize) as u32;
            let mut read_bytes: u32 = 0;
            unsafe {
                WinHttpReadData(
                    self.h_req,
                    buf.as_mut_ptr().cast(),
                    to_read,
                    &mut read_bytes,
                )
            }
            .map_err(|err| io::Error::other(err.to_string()))?;
            Ok(read_bytes as usize)
        }
    }

    pub(crate) fn download_and_verify_zip<F>(
        info: &AppUpdateInfo,
        dest_dir: &Path,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> Result<PathBuf, UpdateApplyError>
    where
        F: FnMut(u64, Option<u64>),
    {
        let (initial_url, expected_hash, expected_size) = validate_download_info(info)?;
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateApplyError::Cancelled);
        }

        let ua = user_agent_for_version(env!("CARGO_PKG_VERSION"));
        let session = open_session(&ua, 10_000, 30_000).map_err(UpdateApplyError::Network)?;

        let deadline = Instant::now() + DOWNLOAD_DEADLINE;
        let method_w = to_wide_z("GET");
        let headers_utf16: Vec<u16> = "Accept: application/octet-stream\r\n"
            .encode_utf16()
            .collect();

        let (mut host, mut port, mut path) = parse_https_url(initial_url).ok_or_else(|| {
            UpdateApplyError::Integrity("Invalid HTTPS download URL in release metadata.".into())
        })?;

        let mut active_conn: Option<WinHttpHandle> = None;
        let mut active_req: Option<WinHttpHandle> = None;

        for hop in 0..=MAX_REDIRECT_HOPS {
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateApplyError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(UpdateApplyError::Network(
                    "Timed out while downloading update archive.".into(),
                ));
            }

            // Close child request before its parent connection.
            drop(active_req.take());
            drop(active_conn.take());

            let host_w = to_wide_z(&host);
            let h_conn = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) };
            if h_conn.is_null() {
                return Err(UpdateApplyError::Network(format!(
                    "Failed to connect to download host `{host}`."
                )));
            }
            active_conn = Some(WinHttpHandle(h_conn));

            let path_w = to_wide_z(&path);
            let h_req = unsafe {
                WinHttpOpenRequest(
                    h_conn,
                    PCWSTR(method_w.as_ptr()),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            };
            if h_req.is_null() {
                return Err(UpdateApplyError::Network(
                    "Failed to open HTTPS download request.".into(),
                ));
            }
            active_req = Some(WinHttpHandle(h_req));
            disable_request_redirects(h_req).map_err(UpdateApplyError::Network)?;

            unsafe { WinHttpSendRequest(h_req, Some(&headers_utf16), None, 0, 0, 0) }.map_err(
                |err| {
                    UpdateApplyError::Network(format!("Failed to send download request ({err})."))
                },
            )?;
            unsafe { WinHttpReceiveResponse(h_req, std::ptr::null_mut()) }.map_err(|err| {
                UpdateApplyError::Network(format!(
                    "Timed out waiting for download server response ({err})."
                ))
            })?;

            let status_code = query_status_code(h_req).map_err(UpdateApplyError::Network)?;
            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                let location =
                    query_standard_header(h_req, WINHTTP_QUERY_LOCATION).ok_or_else(|| {
                        UpdateApplyError::Network(
                            "Redirect response missing Location header while downloading update."
                                .into(),
                        )
                    })?;
                let next = validate_redirect_step(hop, &location)?;
                host = next.0;
                port = next.1;
                path = next.2;
                continue;
            }

            if status_code != 200 {
                return Err(UpdateApplyError::Network(format!(
                    "Download server returned HTTP {status_code}."
                )));
            }
            break;
        }

        let h_req = active_req.as_ref().map(|h| h.0).ok_or_else(|| {
            UpdateApplyError::Network("Failed to complete download request.".into())
        })?;

        if let Some(cl_raw) = query_standard_header(h_req, WINHTTP_QUERY_CONTENT_LENGTH)
            && let Ok(cl) = cl_raw.parse::<u64>()
            && (cl > MAX_UPDATE_ZIP_BYTES || cl != expected_size)
        {
            return Err(UpdateApplyError::Integrity(
                "Server Content-Length does not match release metadata.".into(),
            ));
        }

        let reader = WinHttpReader { h_req };
        stream_and_verify_to_temp_file(
            reader,
            dest_dir,
            StreamVerifySpec {
                expected_sha256: expected_hash,
                expected_size,
                min_bytes: MIN_UPDATE_ZIP_BYTES,
                deadline,
            },
            cancel,
            on_progress,
        )
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub(crate) fn fetch_latest_release_json(
        _if_none_match: Option<&str>,
        _current_version: &str,
    ) -> Result<MetadataResponse, String> {
        Err("Update checks are only supported on Windows.".into())
    }

    pub(crate) fn download_and_verify_zip<F>(
        _info: &AppUpdateInfo,
        _dest_dir: &Path,
        _cancel: &AtomicBool,
        _on_progress: F,
    ) -> Result<PathBuf, UpdateApplyError>
    where
        F: FnMut(u64, Option<u64>),
    {
        Err(UpdateApplyError::Network(
            "In-app update downloads are only supported on Windows.".into(),
        ))
    }
}

pub(crate) fn fetch_latest_release_json(
    if_none_match: Option<&str>,
    current_version: &str,
) -> Result<MetadataResponse, String> {
    platform::fetch_latest_release_json(if_none_match, current_version)
}

/// Downloads the release ZIP over HTTPS (validating redirects, size bounds, ZIP magic, and
/// SHA-256) into a temporary file inside `dest_dir` and returns the verified temp path.
pub fn download_and_verify_zip(
    info: &AppUpdateInfo,
    dest_dir: &Path,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, UpdateApplyError> {
    platform::download_and_verify_zip(info, dest_dir, cancel, on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_valid_https_urls_and_rejects_unsafe_ones() {
        assert_eq!(
            parse_https_url("https://github.com/DocksDocks/zeroframe/releases/tag/v1.0.0"),
            Some((
                "github.com".to_owned(),
                443,
                "/DocksDocks/zeroframe/releases/tag/v1.0.0".to_owned()
            ))
        );
        assert_eq!(
            parse_https_url("https://Objects.GitHubUserContent.com:443/path?token=1#frag"),
            Some((
                "objects.githubusercontent.com".to_owned(),
                443,
                "/path?token=1".to_owned()
            ))
        );

        let rejected = [
            "http://github.com/DocksDocks/zeroframe/releases/latest",
            "https://user:pass@github.com/DocksDocks/zeroframe",
            "https://github.com/path with space",
            "https://github.com/path\r\nInjected: 1",
            "https://github.com:0/path",
            "https://github.com:99999/path",
            "https://github.com:/path",
            "https://.github.com/path",
            "https://github.com./path",
            "https://a..github.com/path",
            "https://github.com\\evil",
            "ftp://github.com/file.zip",
            "",
        ];
        for url in rejected {
            assert_eq!(
                parse_https_url(url),
                None,
                "expected `{url}` to be rejected"
            );
        }
    }

    #[test]
    fn enforces_redirect_host_allowlist_and_hop_limit() {
        assert!(is_allowed_redirect_host("github.com"));
        assert!(is_allowed_redirect_host("objects.githubusercontent.com"));
        assert!(is_allowed_redirect_host(
            "release-assets.githubusercontent.com"
        ));
        assert!(is_allowed_redirect_host(
            "cdn.objects.githubusercontent.com"
        ));
        assert!(is_allowed_redirect_host(
            "us-east.release-assets.githubusercontent.com"
        ));

        // Arbitrary *.githubusercontent.com hosts MUST be rejected.
        assert!(!is_allowed_redirect_host("raw.githubusercontent.com"));
        assert!(!is_allowed_redirect_host("gist.githubusercontent.com"));
        assert!(!is_allowed_redirect_host(
            "user-images.githubusercontent.com"
        ));
        assert!(!is_allowed_redirect_host(
            "evilobjects.githubusercontent.com"
        ));
        assert!(!is_allowed_redirect_host(
            "evilrelease-assets.githubusercontent.com"
        ));
        assert!(!is_allowed_redirect_host("evilgithubusercontent.com"));
        assert!(!is_allowed_redirect_host("githubusercontent.com"));
        assert!(!is_allowed_redirect_host(".githubusercontent.com"));
        assert!(!is_allowed_redirect_host("github.com.evil.com"));
        assert!(!is_allowed_redirect_host("example.com"));

        // Redirect step validation: allow up to 5 hops (indices 0..5), reject hop 5 (>5 hops).
        assert!(
            validate_redirect_step(
                0,
                "https://release-assets.githubusercontent.com/github-production-release-asset/1"
            )
            .is_ok()
        );
        assert!(
            validate_redirect_step(4, "https://objects.githubusercontent.com/asset.zip").is_ok()
        );
        assert!(matches!(
            validate_redirect_step(5, "https://objects.githubusercontent.com/asset.zip"),
            Err(UpdateApplyError::Network(_))
        ));
        assert!(matches!(
            validate_redirect_step(0, "http://objects.githubusercontent.com/asset.zip"),
            Err(UpdateApplyError::Integrity(_))
        ));
        assert!(matches!(
            validate_redirect_step(0, "https://evilgithubusercontent.com/asset.zip"),
            Err(UpdateApplyError::Integrity(_))
        ));
        assert!(matches!(
            validate_redirect_step(0, "https://user@objects.githubusercontent.com/asset.zip"),
            Err(UpdateApplyError::Integrity(_))
        ));
        assert!(matches!(
            validate_redirect_step(0, "https://objects.githubusercontent.com:8443/asset.zip"),
            Err(UpdateApplyError::Integrity(_))
        ));
        assert!(matches!(
            validate_redirect_step(
                0,
                "https://raw.githubusercontent.com/attacker/repo/main/a.zip"
            ),
            Err(UpdateApplyError::Integrity(_))
        ));
    }

    #[test]
    fn release_and_download_urls_reject_path_traversal_and_encoded_dots() {
        assert!(is_allowed_release_url(
            "https://github.com/DocksDocks/zeroframe/releases/tag/v1.0.0"
        ));
        assert!(is_allowed_download_url(
            "https://github.com/DocksDocks/zeroframe/releases/download/v1.0.0/Zeroframe-win-x64.zip"
        ));

        let bad_release = [
            "https://github.com/DocksDocks/zeroframe/releases/../../attacker/repo/releases/tag/v1",
            "https://github.com/DocksDocks/zeroframe/releases/%2e%2e/other",
            "https://github.com/DocksDocks/zeroframe/releases/%2E%2E/other",
            "https://github.com/DocksDocks/zeroframe/releases/.%2e/other",
            "https://github.com/DocksDocks/zeroframe/releases/./tag/v1",
            "https://github.com/DocksDocks/zeroframe/releases/tag/v1%2f..%2fevil",
        ];
        for url in bad_release {
            assert!(
                !is_allowed_release_url(url),
                "release URL `{url}` should be rejected"
            );
        }

        let bad_download = [
            "https://github.com/DocksDocks/zeroframe/releases/download/../../attacker/evil.zip",
            "https://github.com/DocksDocks/zeroframe/releases/download/%2e%2e/evil.zip",
            "https://github.com/DocksDocks/zeroframe/releases/download/%2E%2e/evil.zip",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/%2e/evil.zip",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/..%2fevil.zip",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/..%5cevil.zip",
        ];
        for url in bad_download {
            assert!(
                !is_allowed_download_url(url),
                "download URL `{url}` should be rejected"
            );
        }
    }

    #[test]
    fn stream_verify_rejects_sha256_mismatch_and_deletes_temp_file() {
        let dir =
            std::env::temp_dir().join(format!("zeroframe-winhttp-sha-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut payload = Vec::from(ZIP_LOCAL_FILE_HEADER_MAGIC);
        payload.extend_from_slice(&[0xAB; 1020]);
        let wrong_hash = [0xFFu8; 32];
        let cancel = AtomicBool::new(false);
        let mut progress_calls = 0usize;

        let res = stream_and_verify_to_temp_file(
            Cursor::new(&payload),
            &dir,
            StreamVerifySpec {
                expected_sha256: wrong_hash,
                expected_size: payload.len() as u64,
                min_bytes: 16,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &cancel,
            |_, _| progress_calls += 1,
        );

        assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));
        assert!(progress_calls >= 2);
        let leftover: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(
            leftover.is_empty(),
            "temp file must be deleted on SHA-256 mismatch"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_verify_succeeds_with_matching_sha256_and_handles_cancel() {
        let dir =
            std::env::temp_dir().join(format!("zeroframe-winhttp-ok-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut payload = Vec::from(ZIP_LOCAL_FILE_HEADER_MAGIC);
        payload.extend_from_slice(b"verified zip payload content");
        let good_hash: [u8; 32] = Sha256::digest(&payload).into();

        // Cancelled before start -> Cancelled error and no temp files left behind.
        let cancelled = AtomicBool::new(true);
        let cancel_res = stream_and_verify_to_temp_file(
            Cursor::new(&payload),
            &dir,
            StreamVerifySpec {
                expected_sha256: good_hash,
                expected_size: payload.len() as u64,
                min_bytes: 8,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &cancelled,
            |_, _| {},
        );
        assert_eq!(cancel_res, Err(UpdateApplyError::Cancelled));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Matching SHA-256 -> returns existing temp path with exact bytes.
        let active = AtomicBool::new(false);
        let ok_path = stream_and_verify_to_temp_file(
            Cursor::new(&payload),
            &dir,
            StreamVerifySpec {
                expected_sha256: good_hash,
                expected_size: payload.len() as u64,
                min_bytes: 8,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &active,
            |_, _| {},
        )
        .expect("matching payload should verify");
        assert_eq!(fs::read(&ok_path).unwrap(), payload);

        let _ = fs::remove_dir_all(&dir);
    }
}
