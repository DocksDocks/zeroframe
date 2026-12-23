use crate::semver::parse_semver;
use crate::winhttp::{MetadataResponse, is_allowed_download_url, is_allowed_release_url};
use crate::{
    APP_RELEASE_ASSET_NAME, AppUpdateInfo, MAX_UPDATE_ZIP_BYTES, MIN_UPDATE_ZIP_BYTES,
    UPDATE_CACHE_TTL_SECS, atomic_replace_file, ensure_not_reparse_point,
    reject_reparse_points_along,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const UPDATE_CACHE_FILE: &str = "update-cache.json";
const MAX_RELEASE_NOTES_BYTES: usize = 4 * 1024;
const MAX_CACHE_FILE_BYTES: u64 = 64 * 1024;

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct UpdateCache {
    #[serde(default)]
    last_checked_unix_secs: u64,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    cached_update: Option<AppUpdateInfo>,
}

#[derive(Deserialize)]
struct GithubReleaseAsset<'a> {
    #[serde(borrow, default)]
    name: Cow<'a, str>,
    #[serde(borrow, default)]
    browser_download_url: Cow<'a, str>,
    #[serde(default)]
    size: u64,
    #[serde(borrow, default)]
    digest: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct GithubLatestRelease<'a> {
    #[serde(borrow, default)]
    tag_name: Cow<'a, str>,
    #[serde(borrow, default)]
    html_url: Cow<'a, str>,
    #[serde(borrow, default)]
    body: Option<Cow<'a, str>>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(borrow, default)]
    assets: Vec<GithubReleaseAsset<'a>>,
}

/// Resolves the update cache directory for the given elevation state.
///
/// Elevated processes MUST use the system `%ProgramData%\Zeroframe` resolved via
/// `SHGetKnownFolderPath` (never reading the mutable `ProgramData` environment variable or a
/// user-writable `%LOCALAPPDATA%` cache).
pub fn update_cache_dir(elevated: bool) -> Option<PathBuf> {
    if elevated {
        return crate::secure_dir::program_data_dir().map(|base| base.join("Zeroframe"));
    }
    let local_app_data = std::env::var("LOCALAPPDATA").ok();
    resolve_update_cache_dir(false, None, local_app_data.as_deref())
}

pub(crate) fn resolve_update_cache_dir(
    elevated: bool,
    program_data: Option<&str>,
    local_app_data: Option<&str>,
) -> Option<PathBuf> {
    let base = if elevated {
        program_data
    } else {
        local_app_data
    }?;
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed).join("Zeroframe"))
}

/// Parses a GitHub release digest (`"sha256:<64 hex>"`) into lowercase 64-character hex.
pub fn parse_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("sha256:") {
        &trimmed[7..]
    } else {
        return None;
    };
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(hex.to_ascii_lowercase())
}

/// Sanitizes release notes by stripping control characters (preserving `\n`) and capping
/// UTF-8 byte length at 4 KiB on a valid character boundary.
pub fn sanitize_release_notes(raw: &str) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n");
    let mut out = String::new();
    for ch in normalized.chars() {
        if ch == '\n' || !ch.is_control() {
            if out.len() + ch.len_utf8() > MAX_RELEASE_NOTES_BYTES {
                break;
            }
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn validate_asset_metadata(
    download_url: Option<&str>,
    sha256: Option<&str>,
    asset_size: Option<u64>,
) -> (Option<String>, Option<String>, Option<u64>) {
    let Some(url) = download_url.map(str::trim) else {
        return (None, None, None);
    };
    let Some(raw_sha) = sha256.map(str::trim) else {
        return (None, None, None);
    };
    let Some(size) = asset_size else {
        return (None, None, None);
    };

    let valid_sha = if raw_sha.len() == 64 && raw_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(raw_sha.to_ascii_lowercase())
    } else {
        parse_sha256_digest(raw_sha)
    };

    if is_allowed_download_url(url)
        && let Some(hex) = valid_sha
        && (MIN_UPDATE_ZIP_BYTES..=MAX_UPDATE_ZIP_BYTES).contains(&size)
    {
        (Some(url.to_owned()), Some(hex), Some(size))
    } else {
        (None, None, None)
    }
}

/// Validates cached `AppUpdateInfo` against `current_version`, URL rules, and asset bounds.
pub(crate) fn validate_cached_update(
    info: Option<&AppUpdateInfo>,
    current_version: &str,
) -> Option<AppUpdateInfo> {
    let info = info?;
    let remote = parse_semver(info.version.trim())?;
    let current = parse_semver(current_version.trim())?;
    if remote <= current {
        return None;
    }
    let release_url = info.release_url.trim();
    if !is_allowed_release_url(release_url) {
        return None;
    }
    let release_notes = info
        .release_notes
        .as_deref()
        .and_then(sanitize_release_notes);
    let (download_url, sha256, asset_size) = validate_asset_metadata(
        info.download_url.as_deref(),
        info.sha256.as_deref(),
        info.asset_size,
    );
    Some(AppUpdateInfo {
        version: remote.to_string(),
        release_url: release_url.to_owned(),
        release_notes,
        download_url,
        sha256,
        asset_size,
    })
}

/// Parses GitHub `/releases/latest` JSON and returns update metadata when `body` describes
/// a newer stable release from `DocksDocks/zeroframe`.
pub fn parse_newer_release(body: &[u8], current_version: &str) -> Option<AppUpdateInfo> {
    let release: GithubLatestRelease<'_> = serde_json::from_slice(body).ok()?;
    if release.draft || release.prerelease {
        return None;
    }

    let remote = parse_semver(release.tag_name.trim())?;
    let current = parse_semver(current_version.trim())?;
    if remote <= current {
        return None;
    }

    let url = release.html_url.trim();
    if !is_allowed_release_url(url) {
        return None;
    }

    let release_notes = release.body.as_deref().and_then(sanitize_release_notes);

    let (download_url, sha256, asset_size) = release
        .assets
        .iter()
        .find(|a| a.name.trim().eq_ignore_ascii_case(APP_RELEASE_ASSET_NAME))
        .map(|a| {
            validate_asset_metadata(
                Some(a.browser_download_url.as_ref()),
                a.digest.as_deref(),
                Some(a.size),
            )
        })
        .unwrap_or((None, None, None));

    Some(AppUpdateInfo {
        version: remote.to_string(),
        release_url: url.to_owned(),
        release_notes,
        download_url,
        sha256,
        asset_size,
    })
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sanitize_etag(etag: Option<&str>) -> Option<String> {
    let raw = etag?.trim();
    if raw.is_empty() || raw.len() > 256 || raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    Some(raw.to_owned())
}

fn load_update_cache(cache_dir: &Path) -> UpdateCache {
    if reject_reparse_points_along(cache_dir).is_err() {
        return UpdateCache::default();
    }
    if crate::secure_dir::is_process_elevated() && !crate::secure_dir::is_locked_data_dir(cache_dir)
    {
        return UpdateCache::default();
    }
    let path = cache_dir.join(UPDATE_CACHE_FILE);
    if ensure_not_reparse_point(&path).is_err() {
        return UpdateCache::default();
    }
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return UpdateCache::default();
    };
    if !meta.is_file() || meta.len() > MAX_CACHE_FILE_BYTES {
        return UpdateCache::default();
    }
    let Ok(bytes) = fs::read(&path) else {
        return UpdateCache::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_update_cache(cache_dir: &Path, cache: &UpdateCache) {
    let elevated = crate::secure_dir::is_process_elevated();
    if crate::secure_dir::ensure_secure_data_dir(cache_dir, elevated).is_err() {
        return;
    }
    if reject_reparse_points_along(cache_dir).is_err() {
        return;
    }

    let target = cache_dir.join(UPDATE_CACHE_FILE);
    if ensure_not_reparse_point(&target).is_err() {
        return;
    }

    let Ok(bytes) = serde_json::to_vec(cache) else {
        return;
    };

    let pid = std::process::id();
    let mut created: Option<(PathBuf, fs::File)> = None;
    for _ in 0..16 {
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = cache_dir.join(format!("{UPDATE_CACHE_FILE}.{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => {
                created = Some((tmp, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return,
        }
    }
    let Some((tmp_path, mut file)) = created else {
        return;
    };

    let write_ok = file.write_all(&bytes).is_ok() && file.sync_data().is_ok();
    drop(file);
    if !write_ok {
        let _ = fs::remove_file(&tmp_path);
        return;
    }

    if atomic_replace_file(&tmp_path, &target).is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

pub(crate) fn check_for_update_with_fetcher<F>(
    cache_dir: &Path,
    current_version: &str,
    force: bool,
    now_unix_secs: u64,
    fetcher: F,
) -> Result<Option<AppUpdateInfo>, String>
where
    F: FnOnce(Option<&str>) -> Result<MetadataResponse, String>,
{
    let cached = load_update_cache(cache_dir);
    let cached_valid = validate_cached_update(cached.cached_update.as_ref(), current_version);
    let cached_etag = sanitize_etag(cached.etag.as_deref());

    if !force
        && cached.last_checked_unix_secs > 0
        && cached.last_checked_unix_secs <= now_unix_secs
        && now_unix_secs - cached.last_checked_unix_secs < UPDATE_CACHE_TTL_SECS
    {
        return Ok(cached_valid);
    }

    let resp = fetcher(cached_etag.as_deref())?;

    if resp.status == 304 {
        let updated = UpdateCache {
            last_checked_unix_secs: now_unix_secs,
            etag: resp.etag.or(cached_etag),
            cached_update: cached_valid.clone(),
        };
        save_update_cache(cache_dir, &updated);
        return Ok(cached_valid);
    }

    if !(200..300).contains(&resp.status) {
        return Err(format!("GitHub returned HTTP {}.", resp.status));
    }

    let newer = parse_newer_release(&resp.body, current_version);
    let updated = UpdateCache {
        last_checked_unix_secs: now_unix_secs,
        etag: sanitize_etag(resp.etag.as_deref()),
        cached_update: newer.clone(),
    };
    save_update_cache(cache_dir, &updated);
    Ok(newer)
}

pub(crate) fn check_for_update_cached_impl(
    cache_dir: &Path,
    current_version: &str,
) -> Result<Option<AppUpdateInfo>, String> {
    check_for_update_with_fetcher(cache_dir, current_version, false, unix_secs_now(), |etag| {
        crate::winhttp::fetch_latest_release_json(etag, current_version)
    })
}

pub(crate) fn check_for_update_force_impl(
    cache_dir: &Path,
    current_version: &str,
) -> Result<Option<AppUpdateInfo>, String> {
    check_for_update_with_fetcher(cache_dir, current_version, true, unix_secs_now(), |etag| {
        crate::winhttp::fetch_latest_release_json(etag, current_version)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sample_release_json(
        tag: &str,
        html_url: &str,
        draft: bool,
        prerelease: bool,
        asset_url: &str,
        asset_size: u64,
        digest: Option<&str>,
    ) -> Vec<u8> {
        let digest_field = match digest {
            Some(d) => format!(r#","digest":"{d}""#),
            None => String::new(),
        };
        format!(
            r#"{{
                "tag_name": "{tag}",
                "html_url": "{html_url}",
                "body": "Bug fixes\r\n\u0007and improvements",
                "draft": {draft},
                "prerelease": {prerelease},
                "assets": [{{
                    "name": "Zeroframe-win-x64.zip",
                    "browser_download_url": "{asset_url}",
                    "size": {asset_size}{digest_field}
                }}]
            }}"#
        )
        .into_bytes()
    }

    #[test]
    fn release_json_filtering_and_self_update_capability() {
        let valid_html = "https://github.com/DocksDocks/zeroframe/releases/tag/v0.2.0";
        let valid_dl = "https://github.com/DocksDocks/zeroframe/releases/download/v0.2.0/Zeroframe-win-x64.zip";
        let valid_digest = format!("sha256:{VALID_SHA}");

        // Valid release with digest -> can_self_update() == true.
        let body = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            false,
            valid_dl,
            2 * 1024 * 1024,
            Some(&valid_digest),
        );
        let info = parse_newer_release(&body, "0.1.0").expect("should parse valid release");
        assert_eq!(info.version, "0.2.0");
        assert!(info.can_self_update());
        assert_eq!(
            info.release_notes.as_deref(),
            Some("Bug fixes\nand improvements")
        );

        // Missing digest -> release still returned, but can_self_update() == false.
        let no_digest = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            false,
            valid_dl,
            2 * 1024 * 1024,
            None,
        );
        let info_no_digest =
            parse_newer_release(&no_digest, "0.1.0").expect("should allow manual release link");
        assert!(!info_no_digest.can_self_update());

        // Bad digest -> can_self_update() == false.
        let bad_digest = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            false,
            valid_dl,
            2 * 1024 * 1024,
            Some("sha256:nothex"),
        );
        assert!(
            !parse_newer_release(&bad_digest, "0.1.0")
                .unwrap()
                .can_self_update()
        );

        // Undersize asset (< 1 MiB) -> can_self_update() == false.
        let undersize = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            false,
            valid_dl,
            512 * 1024,
            Some(&valid_digest),
        );
        assert!(
            !parse_newer_release(&undersize, "0.1.0")
                .unwrap()
                .can_self_update()
        );

        // Oversize asset (> 512 MiB) -> can_self_update() == false.
        let oversize = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            false,
            valid_dl,
            MAX_UPDATE_ZIP_BYTES + 1,
            Some(&valid_digest),
        );
        assert!(
            !parse_newer_release(&oversize, "0.1.0")
                .unwrap()
                .can_self_update()
        );

        // Draft release rejected.
        let draft = sample_release_json(
            "v0.2.0",
            valid_html,
            true,
            false,
            valid_dl,
            2 * 1024 * 1024,
            Some(&valid_digest),
        );
        assert_eq!(parse_newer_release(&draft, "0.1.0"), None);

        // Prerelease flag rejected.
        let pre = sample_release_json(
            "v0.2.0",
            valid_html,
            false,
            true,
            valid_dl,
            2 * 1024 * 1024,
            Some(&valid_digest),
        );
        assert_eq!(parse_newer_release(&pre, "0.1.0"), None);

        // Prerelease tag suffix rejected.
        let pre_tag = sample_release_json(
            "v0.2.0-rc.1",
            valid_html,
            false,
            false,
            valid_dl,
            2 * 1024 * 1024,
            Some(&valid_digest),
        );
        assert_eq!(parse_newer_release(&pre_tag, "0.1.0"), None);

        // Invalid html_url rejected.
        let bad_html = sample_release_json(
            "v0.2.0",
            "https://evil.example/releases/tag/v0.2.0",
            false,
            false,
            valid_dl,
            2 * 1024 * 1024,
            Some(&valid_digest),
        );
        assert_eq!(parse_newer_release(&bad_html, "0.1.0"), None);

        // Same or older version rejected.
        assert_eq!(parse_newer_release(&body, "0.2.0"), None);
        assert_eq!(parse_newer_release(&body, "0.3.0"), None);
    }

    #[test]
    fn cache_ttl_etag_preservation_and_version_bump_invalidation() {
        let dir = std::env::temp_dir().join(format!("zeroframe-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let valid_body = sample_release_json(
            "v0.2.0",
            "https://github.com/DocksDocks/zeroframe/releases/tag/v0.2.0",
            false,
            false,
            "https://github.com/DocksDocks/zeroframe/releases/download/v0.2.0/Zeroframe-win-x64.zip",
            2 * 1024 * 1024,
            Some(&format!("sha256:{VALID_SHA}")),
        );

        // 1) Initial fetch populates cache and stores ETag.
        let fetched = check_for_update_with_fetcher(&dir, "0.1.0", false, 10_000, |etag| {
            assert_eq!(etag, None);
            Ok(MetadataResponse {
                status: 200,
                etag: Some("W/\"abc123\"".into()),
                body: valid_body.clone(),
            })
        })
        .unwrap()
        .expect("should return 0.2.0");
        assert_eq!(fetched.version, "0.2.0");

        // 2) Within TTL -> fetcher must NOT be called.
        let calls = Cell::new(0usize);
        let cached = check_for_update_with_fetcher(
            &dir,
            "0.1.0",
            false,
            10_000 + UPDATE_CACHE_TTL_SECS - 1,
            |_| {
                calls.set(calls.get() + 1);
                Err("network should not be hit during TTL".into())
            },
        )
        .unwrap()
        .expect("should return cached 0.2.0");
        assert_eq!(calls.get(), 0);
        assert_eq!(cached.version, "0.2.0");

        // 3) After TTL -> sends If-None-Match ETag; HTTP 304 preserves cached update and ETag.
        let after_304 = check_for_update_with_fetcher(
            &dir,
            "0.1.0",
            false,
            10_000 + UPDATE_CACHE_TTL_SECS + 5,
            |etag| {
                assert_eq!(etag, Some("W/\"abc123\""));
                Ok(MetadataResponse {
                    status: 304,
                    etag: None,
                    body: Vec::new(),
                })
            },
        )
        .unwrap()
        .expect("304 should preserve cached update");
        assert_eq!(after_304.version, "0.2.0");

        // Confirm ETag is still preserved on a subsequent forced check.
        let forced = check_for_update_with_fetcher(
            &dir,
            "0.1.0",
            true,
            10_000 + UPDATE_CACHE_TTL_SECS + 10,
            |etag| {
                assert_eq!(etag, Some("W/\"abc123\""));
                Ok(MetadataResponse {
                    status: 304,
                    etag: None,
                    body: Vec::new(),
                })
            },
        )
        .unwrap()
        .expect("forced 304 should keep cached update");
        assert_eq!(forced.version, "0.2.0");

        // 4) Bumping current_version to 0.2.0 invalidates the cached 0.2.0 update.
        let after_bump = check_for_update_with_fetcher(
            &dir,
            "0.2.0",
            false,
            10_000 + UPDATE_CACHE_TTL_SECS + 20,
            |_| Err("within TTL".into()),
        )
        .unwrap();
        assert_eq!(after_bump, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_rejects_future_timestamp_on_backward_clock_jump() {
        let dir =
            std::env::temp_dir().join(format!("zeroframe-cache-skew-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let valid_body = sample_release_json(
            "v0.2.0",
            "https://github.com/DocksDocks/zeroframe/releases/tag/v0.2.0",
            false,
            false,
            "https://github.com/DocksDocks/zeroframe/releases/download/v0.2.0/Zeroframe-win-x64.zip",
            2 * 1024 * 1024,
            Some(&format!("sha256:{VALID_SHA}")),
        );

        // Populate cache at timestamp 50_000.
        let _ = check_for_update_with_fetcher(&dir, "0.1.0", false, 50_000, |_| {
            Ok(MetadataResponse {
                status: 200,
                etag: Some("W/\"future\"".into()),
                body: valid_body.clone(),
            })
        })
        .unwrap();

        // Simulate backward clock jump (now = 49_000 < cached 50_000): cache MUST NOT be served
        // without re-fetching from the network.
        let calls = Cell::new(0usize);
        let refreshed = check_for_update_with_fetcher(&dir, "0.1.0", false, 49_000, |etag| {
            calls.set(calls.get() + 1);
            assert_eq!(etag, Some("W/\"future\""));
            Ok(MetadataResponse {
                status: 304,
                etag: None,
                body: Vec::new(),
            })
        })
        .unwrap()
        .expect("should revalidate on backward clock jump");
        assert_eq!(calls.get(), 1);
        assert_eq!(refreshed.version, "0.2.0");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn elevated_vs_unelevated_cache_dir_resolution() {
        let elevated = resolve_update_cache_dir(
            true,
            Some(r"C:\ProgramData"),
            Some(r"C:\Users\me\AppData\Local"),
        );
        assert_eq!(elevated, Some(PathBuf::from(r"C:\ProgramData\Zeroframe")));

        let unelevated = resolve_update_cache_dir(
            false,
            Some(r"C:\ProgramData"),
            Some(r"C:\Users\me\AppData\Local"),
        );
        assert_eq!(
            unelevated,
            Some(PathBuf::from(r"C:\Users\me\AppData\Local\Zeroframe"))
        );

        // Elevated MUST return None when ProgramData is missing — never fall back to LOCALAPPDATA!
        assert_eq!(
            resolve_update_cache_dir(true, None, Some(r"C:\Users\me\AppData\Local")),
            None
        );
    }

    #[test]
    fn release_notes_sanitization_strips_controls_and_caps_length() {
        let long = "a".repeat(MAX_RELEASE_NOTES_BYTES + 200);
        let sanitized = sanitize_release_notes(&long).unwrap();
        assert_eq!(sanitized.len(), MAX_RELEASE_NOTES_BYTES);

        let ctrl = "\x00Hello\x07\r\nWorld\x1b[31m";
        assert_eq!(
            sanitize_release_notes(ctrl).as_deref(),
            Some("Hello\nWorld[31m")
        );
    }
}
