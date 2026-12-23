use crate::{
    APP_DOWNLOAD_URL_PREFIX, APP_RELEASES_URL_PREFIX, MAX_REDIRECT_HOPS, MAX_UPDATE_EXE_BYTES,
    MIN_UPDATE_EXE_BYTES, UpdateApplyError, decode_sha256_hex, ensure_not_reparse_point,
    reject_reparse_points_along,
};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(600);
const PE_DOS_MAGIC: [u8; 2] = [0x4D, 0x5A];
const PE_SIGNATURE: [u8; 4] = [0x50, 0x45, 0x00, 0x00];
const PE_MACHINE_AMD64: u16 = 0x8664;
const PE_OPTIONAL_MAGIC_PE32PLUS: u16 = 0x020B;
const PE_DOS_HEADER_LEN: usize = 64;
const PE_LFANEW_OFFSET: usize = 0x3C;
const PE_MIN_NT_HEADER_BYTES: u64 = 26;
const UPDATE_EXE_TMP_PREFIX: &str = "Zeroframe-update.";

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

fn create_temp_exe_file(dest_dir: &Path) -> Result<(PathBuf, File), UpdateApplyError> {
    reject_reparse_points_along(dest_dir)?;
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = DOWNLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dest_dir.join(format!("{UPDATE_EXE_TMP_PREFIX}{pid}.{seq}.exe.tmp"));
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

/// Validates that an already-open `file` handle contains a valid 64-bit AMD64 PE32+ executable
/// header: `MZ` DOS magic, file length >= 64, `e_lfanew` within bounds (`64..=len - 26`),
/// `PE\0\0` signature, COFF `Machine == 0x8664`, and Optional Header magic `0x020B`.
pub(crate) fn verify_pe64_amd64_file(file: &mut File) -> Result<(), UpdateApplyError> {
    let meta = file.metadata().map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to inspect downloaded executable metadata ({err})."
        ))
    })?;
    if !meta.is_file() {
        return Err(UpdateApplyError::Integrity(
            "Downloaded executable is not a regular file.".into(),
        ));
    }
    let len = meta.len();
    if len < PE_DOS_HEADER_LEN as u64 {
        return Err(UpdateApplyError::Integrity(
            "Downloaded executable is truncated (shorter than 64-byte DOS header).".into(),
        ));
    }

    file.seek(SeekFrom::Start(0)).map_err(|err| {
        UpdateApplyError::Integrity(format!(
            "Failed to seek to DOS header in downloaded executable ({err})."
        ))
    })?;
    let mut dos_header = [0u8; PE_DOS_HEADER_LEN];
    file.read_exact(&mut dos_header).map_err(|err| {
        UpdateApplyError::Integrity(format!(
            "Failed to read DOS header from downloaded executable ({err})."
        ))
    })?;
    if dos_header[..2] != PE_DOS_MAGIC {
        return Err(UpdateApplyError::Integrity(
            "Downloaded file does not have a valid MZ executable header.".into(),
        ));
    }

    let e_lfanew = u32::from_le_bytes([
        dos_header[PE_LFANEW_OFFSET],
        dos_header[PE_LFANEW_OFFSET + 1],
        dos_header[PE_LFANEW_OFFSET + 2],
        dos_header[PE_LFANEW_OFFSET + 3],
    ]) as u64;
    if e_lfanew < PE_DOS_HEADER_LEN as u64 || e_lfanew > len - PE_MIN_NT_HEADER_BYTES {
        return Err(UpdateApplyError::Integrity(format!(
            "Downloaded executable has out-of-bounds PE header offset (e_lfanew={e_lfanew}, len={len})."
        )));
    }

    file.seek(SeekFrom::Start(e_lfanew)).map_err(|err| {
        UpdateApplyError::Integrity(format!(
            "Failed to seek to PE header in downloaded executable ({err})."
        ))
    })?;
    let mut nt_header = [0u8; PE_MIN_NT_HEADER_BYTES as usize];
    file.read_exact(&mut nt_header).map_err(|err| {
        UpdateApplyError::Integrity(format!(
            "Failed to read PE header from downloaded executable ({err})."
        ))
    })?;

    if nt_header[..4] != PE_SIGNATURE {
        return Err(UpdateApplyError::Integrity(
            "Downloaded executable does not have a valid PE\\0\\0 signature.".into(),
        ));
    }

    let machine = u16::from_le_bytes([nt_header[4], nt_header[5]]);
    if machine != PE_MACHINE_AMD64 {
        return Err(UpdateApplyError::Integrity(format!(
            "Downloaded executable targets unsupported architecture (0x{machine:04X}; expected AMD64 0x{PE_MACHINE_AMD64:04X})."
        )));
    }

    let opt_magic = u16::from_le_bytes([nt_header[24], nt_header[25]]);
    if opt_magic != PE_OPTIONAL_MAGIC_PE32PLUS {
        return Err(UpdateApplyError::Integrity(format!(
            "Downloaded executable is not a PE32+ (64-bit) image (magic 0x{opt_magic:04X}; expected 0x{PE_OPTIONAL_MAGIC_PE32PLUS:04X})."
        )));
    }

    Ok(())
}

/// Validates that `path` is a regular file containing a valid 64-bit AMD64 PE32+ executable
/// header: `MZ` DOS magic, file length >= 64, `e_lfanew` within bounds (`64..=len - 26`),
/// `PE\0\0` signature, COFF `Machine == 0x8664`, and Optional Header magic `0x020B`.
pub fn verify_pe64_amd64(path: &Path) -> Result<(), UpdateApplyError> {
    ensure_not_reparse_point(path)?;
    let mut file = File::open(path).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to open downloaded executable `{}` for PE verification ({err}).",
            path.display()
        ))
    })?;
    verify_pe64_amd64_file(&mut file)
}

pub(crate) struct StreamVerifySpec {
    pub expected_sha256: [u8; 32],
    pub expected_size: u64,
    pub min_bytes: u64,
    pub deadline: Instant,
}

/// Streams a download reader into a unique temp file in `dest_dir`, verifying `MZ` prefix,
/// size bounds, cancellation, deadline, SHA-256, and PE64 AMD64 headers before returning
/// the verified path.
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
    if !(min_bytes..=MAX_UPDATE_EXE_BYTES).contains(&expected_size) {
        return Err(UpdateApplyError::Integrity(
            "Reported update executable size is outside allowed bounds.".into(),
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(UpdateApplyError::Cancelled);
    }

    let (staged_path, file) = create_temp_exe_file(dest_dir)?;
    let guard = TempFileGuard::new(staged_path);

    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut magic = [0u8; 2];
    let mut magic_seen = 0usize;

    on_progress(0, Some(expected_size));

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateApplyError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(UpdateApplyError::Network(
                "Timed out while downloading update executable.".into(),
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
        if magic_seen < PE_DOS_MAGIC.len() {
            let need = (PE_DOS_MAGIC.len() - magic_seen).min(chunk.len());
            magic[magic_seen..magic_seen + need].copy_from_slice(&chunk[..need]);
            magic_seen += need;
            if magic_seen == PE_DOS_MAGIC.len() && magic != PE_DOS_MAGIC {
                return Err(UpdateApplyError::Integrity(
                    "Downloaded file does not have a valid MZ executable header.".into(),
                ));
            }
        }

        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_UPDATE_EXE_BYTES || downloaded > expected_size {
            return Err(UpdateApplyError::Integrity(
                "Downloaded executable exceeded expected release size.".into(),
            ));
        }

        writer.write_all(chunk).map_err(|err| {
            UpdateApplyError::Apply(format!("Failed to write update executable ({err})."))
        })?;
        hasher.update(chunk);
        on_progress(downloaded, Some(expected_size));
    }

    writer.flush().map_err(|err| {
        UpdateApplyError::Apply(format!("Failed to flush update executable ({err})."))
    })?;
    let file = writer.into_inner().map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to finalize update executable buffer ({}).",
            err.error()
        ))
    })?;
    file.sync_data().map_err(|err| {
        UpdateApplyError::Apply(format!("Failed to sync update executable ({err})."))
    })?;
    drop(file);

    if magic_seen < PE_DOS_MAGIC.len() || magic != PE_DOS_MAGIC {
        return Err(UpdateApplyError::Integrity(
            "Downloaded file is truncated or not a valid Windows executable.".into(),
        ));
    }
    if downloaded < min_bytes || downloaded != expected_size {
        return Err(UpdateApplyError::Integrity(
            "Downloaded executable size does not match release metadata.".into(),
        ));
    }

    let actual_hash: [u8; 32] = hasher.finalize().into();
    if actual_hash != expected_sha256 {
        return Err(UpdateApplyError::Integrity(
            "SHA-256 verification failed; downloaded executable was discarded.".into(),
        ));
    }

    verify_pe64_amd64(&guard.path)?;

    Ok(guard.disarm())
}

fn validate_download_params(
    download_url: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<([u8; 32], u64), UpdateApplyError> {
    if !is_allowed_download_url(download_url) {
        return Err(UpdateApplyError::Integrity(
            "Release download URL is not an allowed GitHub release asset URL.".into(),
        ));
    }
    let expected_hash = decode_sha256_hex(expected_sha256).ok_or_else(|| {
        UpdateApplyError::MissingMetadata("Release SHA-256 digest is malformed.".into())
    })?;
    if !(MIN_UPDATE_EXE_BYTES..=MAX_UPDATE_EXE_BYTES).contains(&expected_size) {
        return Err(UpdateApplyError::Integrity(
            "Release asset size is outside the allowed range.".into(),
        ));
    }
    Ok((expected_hash, expected_size))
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

    pub(crate) fn download_and_verify_exe<F>(
        download_url: &str,
        expected_sha256: &str,
        expected_size: u64,
        dest_dir: &Path,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> Result<PathBuf, UpdateApplyError>
    where
        F: FnMut(u64, Option<u64>),
    {
        let (expected_hash, expected_size) =
            validate_download_params(download_url, expected_sha256, expected_size)?;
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

        let (mut host, mut port, mut path) = parse_https_url(download_url).ok_or_else(|| {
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
                    "Timed out while downloading update executable.".into(),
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

        if let Some(cl_raw) = query_standard_header(h_req, WINHTTP_QUERY_CONTENT_LENGTH) {
            match cl_raw.parse::<u64>() {
                Ok(cl) if cl <= MAX_UPDATE_EXE_BYTES && cl == expected_size => {}
                _ => {
                    return Err(UpdateApplyError::Integrity(
                        "Server Content-Length does not match release metadata.".into(),
                    ));
                }
            }
        }

        let reader = WinHttpReader { h_req };
        stream_and_verify_to_temp_file(
            reader,
            dest_dir,
            StreamVerifySpec {
                expected_sha256: expected_hash,
                expected_size,
                min_bytes: MIN_UPDATE_EXE_BYTES,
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

    pub(crate) fn download_and_verify_exe<F>(
        _download_url: &str,
        _expected_sha256: &str,
        _expected_size: u64,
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

/// Downloads the portable `Zeroframe.exe` release over HTTPS (validating redirects, size bounds,
/// `MZ` prefix, SHA-256, and PE32+ AMD64 headers) into a unique temporary file inside `dest_dir`
/// (`Zeroframe-update.<pid>.<seq>.exe.tmp`) and returns the verified staged path.
pub fn download_and_verify_exe(
    download_url: &str,
    expected_sha256: &str,
    expected_size: u64,
    dest_dir: &Path,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, UpdateApplyError> {
    platform::download_and_verify_exe(
        download_url,
        expected_sha256,
        expected_size,
        dest_dir,
        cancel,
        on_progress,
    )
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
            "https://github.com/DocksDocks/zeroframe/releases/download/v1.0.0/Zeroframe.exe"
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
            "https://github.com/DocksDocks/zeroframe/releases/download/../../attacker/evil.exe",
            "https://github.com/DocksDocks/zeroframe/releases/download/%2e%2e/evil.exe",
            "https://github.com/DocksDocks/zeroframe/releases/download/%2E%2e/evil.exe",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/%2e/evil.exe",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/..%2fevil.exe",
            "https://github.com/DocksDocks/zeroframe/releases/download/v1/..%5cevil.exe",
        ];
        for url in bad_download {
            assert!(
                !is_allowed_download_url(url),
                "download URL `{url}` should be rejected"
            );
        }
    }

    fn build_minimal_pe64_amd64(e_lfanew: u32, machine: u16, opt_magic: u16) -> Vec<u8> {
        let pe_off = e_lfanew as usize;
        let total = (pe_off + 26).max(128);
        let mut buf = vec![0u8; total];
        buf[0..2].copy_from_slice(&PE_DOS_MAGIC);
        buf[PE_LFANEW_OFFSET..PE_LFANEW_OFFSET + 4].copy_from_slice(&e_lfanew.to_le_bytes());
        buf[pe_off..pe_off + 4].copy_from_slice(&PE_SIGNATURE);
        buf[pe_off + 4..pe_off + 6].copy_from_slice(&machine.to_le_bytes());
        buf[pe_off + 24..pe_off + 26].copy_from_slice(&opt_magic.to_le_bytes());
        buf
    }

    #[test]
    fn verify_pe64_amd64_accepts_valid_and_rejects_malformed_images() {
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-winhttp-pe64-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1) Valid minimal AMD64 PE32+ (exact boundary length 64 + 26 = 90 bytes).
        let exact_min_path = dir.join("valid_exact.exe");
        let mut exact_min = vec![0u8; 90];
        exact_min[0..2].copy_from_slice(b"MZ");
        exact_min[0x3C..0x40].copy_from_slice(&64u32.to_le_bytes());
        exact_min[64..68].copy_from_slice(b"PE\0\0");
        exact_min[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        exact_min[88..90].copy_from_slice(&0x020Bu16.to_le_bytes());
        fs::write(&exact_min_path, &exact_min).unwrap();
        assert!(verify_pe64_amd64(&exact_min_path).is_ok());

        // 2) Valid AMD64 PE32+ with standard e_lfanew = 0x80.
        let valid_path = dir.join("valid_std.exe");
        let valid_bytes = build_minimal_pe64_amd64(0x80, 0x8664, 0x020B);
        fs::write(&valid_path, &valid_bytes).unwrap();
        assert!(verify_pe64_amd64(&valid_path).is_ok());

        // 3) Truncated (< 64 bytes).
        let trunc_path = dir.join("truncated.exe");
        fs::write(&trunc_path, b"MZshort").unwrap();
        assert!(matches!(
            verify_pe64_amd64(&trunc_path),
            Err(UpdateApplyError::Integrity(_))
        ));

        // 4) Non-MZ header.
        let non_mz_path = dir.join("non_mz.exe");
        let mut non_mz = valid_bytes.clone();
        non_mz[0..2].copy_from_slice(b"PK");
        fs::write(&non_mz_path, &non_mz).unwrap();
        assert!(matches!(
            verify_pe64_amd64(&non_mz_path),
            Err(UpdateApplyError::Integrity(_))
        ));

        // 5) Out-of-bounds e_lfanew (beyond len - 26, u32::MAX, and < 64).
        for (label, bad_off) in [
            ("oob_exact", (exact_min.len() as u32) - 25),
            ("oob_max", u32::MAX),
            ("too_small", 0x20),
        ] {
            let p = dir.join(format!("bad_lfanew_{label}.exe"));
            let mut bad = exact_min.clone();
            bad[0x3C..0x40].copy_from_slice(&bad_off.to_le_bytes());
            fs::write(&p, &bad).unwrap();
            assert!(
                matches!(verify_pe64_amd64(&p), Err(UpdateApplyError::Integrity(_))),
                "expected bad e_lfanew `{label}` ({bad_off}) to fail"
            );
        }

        // 6) Bad PE\0\0 signature.
        let bad_sig_path = dir.join("bad_sig.exe");
        let mut bad_sig = valid_bytes.clone();
        bad_sig[0x80..0x84].copy_from_slice(b"NE\0\0");
        fs::write(&bad_sig_path, &bad_sig).unwrap();
        assert!(matches!(
            verify_pe64_amd64(&bad_sig_path),
            Err(UpdateApplyError::Integrity(_))
        ));

        // 7) x86-32 COFF Machine (0x014C) rejected.
        let x86_path = dir.join("x86.exe");
        fs::write(&x86_path, build_minimal_pe64_amd64(0x80, 0x014C, 0x020B)).unwrap();
        assert!(matches!(
            verify_pe64_amd64(&x86_path),
            Err(UpdateApplyError::Integrity(_))
        ));

        // 8) PE32 Optional Header magic (0x010B) rejected.
        let pe32_path = dir.join("pe32.exe");
        fs::write(&pe32_path, build_minimal_pe64_amd64(0x80, 0x8664, 0x010B)).unwrap();
        assert!(matches!(
            verify_pe64_amd64(&pe32_path),
            Err(UpdateApplyError::Integrity(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_verify_rejects_sha256_mismatch_and_deletes_temp_file() {
        let dir =
            std::env::temp_dir().join(format!("zeroframe-winhttp-sha-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut payload = build_minimal_pe64_amd64(0x80, 0x8664, 0x020B);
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
                min_bytes: 64,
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
    fn stream_verify_rejects_non_mz_and_invalid_pe64_and_deletes_temp_file() {
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-winhttp-badpe-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let active = AtomicBool::new(false);

        // Non-MZ stream fails fast and cleans up temp file.
        let non_mz = vec![0x50u8; 256];
        let non_mz_hash: [u8; 32] = Sha256::digest(&non_mz).into();
        let res_non_mz = stream_and_verify_to_temp_file(
            Cursor::new(&non_mz),
            &dir,
            StreamVerifySpec {
                expected_sha256: non_mz_hash,
                expected_size: non_mz.len() as u64,
                min_bytes: 64,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &active,
            |_, _| {},
        );
        assert!(matches!(res_non_mz, Err(UpdateApplyError::Integrity(_))));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Valid MZ + matching SHA-256, but x86-32 PE32 -> fails verify_pe64_amd64 and cleans up temp file.
        let bad_pe = build_minimal_pe64_amd64(0x80, 0x014C, 0x010B);
        let bad_pe_hash: [u8; 32] = Sha256::digest(&bad_pe).into();
        let res_bad_pe = stream_and_verify_to_temp_file(
            Cursor::new(&bad_pe),
            &dir,
            StreamVerifySpec {
                expected_sha256: bad_pe_hash,
                expected_size: bad_pe.len() as u64,
                min_bytes: 64,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &active,
            |_, _| {},
        );
        assert!(matches!(res_bad_pe, Err(UpdateApplyError::Integrity(_))));
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "temp file must be deleted when PE64 verification fails"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_verify_succeeds_with_matching_sha256_and_handles_cancel() {
        let dir =
            std::env::temp_dir().join(format!("zeroframe-winhttp-ok-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let payload = build_minimal_pe64_amd64(0x80, 0x8664, 0x020B);
        let good_hash: [u8; 32] = Sha256::digest(&payload).into();

        // Cancelled before start -> Cancelled error and no temp files left behind.
        let cancelled = AtomicBool::new(true);
        let cancel_res = stream_and_verify_to_temp_file(
            Cursor::new(&payload),
            &dir,
            StreamVerifySpec {
                expected_sha256: good_hash,
                expected_size: payload.len() as u64,
                min_bytes: 64,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &cancelled,
            |_, _| {},
        );
        assert_eq!(cancel_res, Err(UpdateApplyError::Cancelled));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Matching SHA-256 + valid PE64 -> returns existing .exe.tmp path with exact bytes.
        let active = AtomicBool::new(false);
        let ok_path = stream_and_verify_to_temp_file(
            Cursor::new(&payload),
            &dir,
            StreamVerifySpec {
                expected_sha256: good_hash,
                expected_size: payload.len() as u64,
                min_bytes: 64,
                deadline: Instant::now() + Duration::from_secs(30),
            },
            &active,
            |_, _| {},
        )
        .expect("matching PE64 payload should verify");
        assert!(
            ok_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(UPDATE_EXE_TMP_PREFIX) && n.ends_with(".exe.tmp"))
        );
        assert_eq!(fs::read(&ok_path).unwrap(), payload);

        let _ = fs::remove_dir_all(&dir);
    }
}
