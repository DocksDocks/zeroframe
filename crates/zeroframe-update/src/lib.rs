pub mod archive;
pub mod cache;
pub mod secure_dir;
pub mod semver;
pub mod swap;
pub mod winhttp;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path};

pub use archive::extract_verified_zip;
pub use cache::{
    parse_newer_release, parse_sha256_digest, sanitize_release_notes, update_cache_dir,
};
pub use semver::{SemVer, parse_semver};
pub use swap::{
    apply_staged_update, cleanup_old_binaries, spawn_relaunch_after_update, wait_for_pid_exit,
};
pub use winhttp::{
    download_and_verify_zip, is_allowed_download_url, is_allowed_redirect_host,
    is_allowed_release_url, parse_https_url,
};

pub const APP_RELEASES_API_HOST: &str = "api.github.com";
pub const APP_RELEASES_API_PATH: &str = "/repos/DocksDocks/zeroframe/releases/latest";
pub const APP_RELEASES_URL_PREFIX: &str = "https://github.com/DocksDocks/zeroframe/releases/";
pub const APP_DOWNLOAD_URL_PREFIX: &str =
    "https://github.com/DocksDocks/zeroframe/releases/download/";
pub const APP_RELEASE_ASSET_NAME: &str = "Zeroframe-win-x64.zip";
pub const MIN_UPDATE_ZIP_BYTES: u64 = 1024 * 1024;
pub const MAX_UPDATE_ZIP_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_METADATA_BYTES: usize = 256 * 1024;
pub const MAX_REDIRECT_HOPS: usize = 5;
pub const UPDATE_CACHE_TTL_SECS: u64 = 30 * 60;

/// Required entries (exact canonical spelling, checked case-insensitively) that must exist
/// and be non-empty in every Zeroframe release archive.
pub const REQUIRED_ARCHIVE_ENTRIES: &[&str] = &[
    "Zeroframe.App.exe",
    "zeroframe.exe",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "licenses/INVENTORY.txt",
];

/// Metadata for a newer stable GitHub release of Zeroframe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateInfo {
    pub version: String,
    pub release_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_size: Option<u64>,
}

impl AppUpdateInfo {
    /// Returns `true` when verified in-app self-update metadata is complete.
    pub fn can_self_update(&self) -> bool {
        self.download_url.is_some() && self.sha256.is_some() && self.asset_size.is_some()
    }
}

/// Typed error returned while downloading, verifying, extracting, or applying an in-app update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateApplyError {
    Cancelled,
    NotWritable(String),
    MissingMetadata(String),
    Network(String),
    Integrity(String),
    Apply(String),
}

impl fmt::Display for UpdateApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Update cancelled."),
            Self::NotWritable(msg)
            | Self::MissingMetadata(msg)
            | Self::Network(msg)
            | Self::Integrity(msg)
            | Self::Apply(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for UpdateApplyError {}

/// Returns `true` when `DO_NOT_TRACK` is `"1"` or `"true"` (case-insensitive, trimmed).
pub fn auto_check_suppressed() -> bool {
    let val = std::env::var("DO_NOT_TRACK").ok();
    is_dnt_suppressed(val.as_deref())
}

pub(crate) fn is_dnt_suppressed(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return false;
    };
    let trimmed = raw.trim();
    trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
}

/// Checks GitHub Releases using a 30-minute persistent cache and `If-None-Match` ETag revalidation.
pub fn check_for_update_cached(
    cache_dir: &Path,
    current_version: &str,
) -> Result<Option<AppUpdateInfo>, String> {
    cache::check_for_update_cached_impl(cache_dir, current_version)
}

/// Forces an immediate GitHub Releases check bypassing the 30-minute cache TTL (keeps ETag/304).
pub fn check_for_update_force(
    cache_dir: &Path,
    current_version: &str,
) -> Result<Option<AppUpdateInfo>, String> {
    cache::check_for_update_force_impl(cache_dir, current_version)
}

pub(crate) fn decode_sha256_hex(raw: &str) -> Option<[u8; 32]> {
    let trimmed = raw.trim();
    let hex = if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("sha256:") {
        &trimmed[7..]
    } else {
        trimmed
    };
    if hex.len() != 64 {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn is_reparse_point_metadata(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_reparse_point_metadata(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

pub(crate) fn ensure_not_reparse_point(path: &Path) -> Result<(), UpdateApplyError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_reparse_point_metadata(&meta) {
                Err(UpdateApplyError::Integrity(format!(
                    "Refusing reparse point at `{}`.",
                    path.display()
                )))
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(UpdateApplyError::Apply(format!(
            "Failed to inspect `{}` ({err}).",
            path.display()
        ))),
    }
}

pub(crate) fn reject_reparse_points_along(path: &Path) -> Result<(), UpdateApplyError> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        if ancestor
            .components()
            .all(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if is_reparse_point_metadata(&meta) => {
                return Err(UpdateApplyError::Integrity(format!(
                    "Refusing reparse point along path `{}` (at `{}`).",
                    path.display(),
                    ancestor.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(UpdateApplyError::Apply(format!(
                    "Failed to inspect `{}` while checking for reparse points ({err}).",
                    ancestor.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn atomic_replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::PCWSTR;

    let src_w: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|err| {
        let code = err.code().0 as u32;
        if (code & 0xFFFF_0000) == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            io::Error::other(err.to_string())
        }
    })
}

#[cfg(not(windows))]
pub(crate) fn atomic_replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn do_not_track_suppression_logic() {
        assert!(is_dnt_suppressed(Some("1")));
        assert!(is_dnt_suppressed(Some(" 1 ")));
        assert!(is_dnt_suppressed(Some("true")));
        assert!(is_dnt_suppressed(Some("TRUE")));
        assert!(is_dnt_suppressed(Some(" True ")));

        assert!(!is_dnt_suppressed(None));
        assert!(!is_dnt_suppressed(Some("")));
        assert!(!is_dnt_suppressed(Some("0")));
        assert!(!is_dnt_suppressed(Some("false")));
        assert!(!is_dnt_suppressed(Some("yes")));
    }

    #[test]
    fn decode_sha256_accepts_raw_and_prefixed_hex() {
        let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67,
            0x89, 0xab, 0xcd, 0xef,
        ];
        assert_eq!(decode_sha256_hex(hex), Some(expected));
        assert_eq!(
            decode_sha256_hex(&format!("SHA256:{}", hex.to_uppercase())),
            Some(expected)
        );
        assert_eq!(decode_sha256_hex("short"), None);
        assert_eq!(decode_sha256_hex(&"z".repeat(64)), None);
    }
}
