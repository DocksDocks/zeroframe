use crate::{
    MAX_UPDATE_ZIP_BYTES, REQUIRED_ARCHIVE_ENTRIES, UpdateApplyError, ensure_not_reparse_point,
    reject_reparse_points_along,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

pub const MAX_ARCHIVE_ENTRIES: usize = 500;
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = MAX_UPDATE_ZIP_BYTES;

fn is_reserved_windows_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    if let Some(rest) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    {
        let mut chars = rest.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            return matches!(ch, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

/// Validates a ZIP entry's relative path against zip-slip and Windows path hazards.
///
/// Returns `(components, is_dir_syntax)`.
pub(crate) fn validate_archive_entry_path(
    raw_name: &str,
) -> Result<(Vec<&str>, bool), UpdateApplyError> {
    if raw_name.is_empty() {
        return Err(UpdateApplyError::Integrity(
            "Archive contains an empty entry path.".into(),
        ));
    }
    if raw_name.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry path contains control characters: `{raw_name}`"
        )));
    }
    if raw_name.contains('\\') {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry path contains backslash: `{raw_name}`"
        )));
    }
    if raw_name.starts_with('/') {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry path must be relative: `{raw_name}`"
        )));
    }

    let is_dir_syntax = raw_name.ends_with('/');
    let trimmed = raw_name.strip_suffix('/').unwrap_or(raw_name);
    if trimmed.is_empty() {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry path resolves to root: `{raw_name}`"
        )));
    }

    let mut components = Vec::new();
    for comp in trimmed.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive entry contains disallowed path component: `{raw_name}`"
            )));
        }
        if comp.ends_with('.') || comp.ends_with(' ') {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive entry component has trailing dot or space: `{raw_name}`"
            )));
        }
        if comp
            .chars()
            .any(|c| matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\\'))
        {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive entry contains forbidden Windows filename character: `{raw_name}`"
            )));
        }
        if is_reserved_windows_name(comp) {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive entry uses a reserved Windows device name: `{raw_name}`"
            )));
        }
        components.push(comp);
    }

    Ok((components, is_dir_syntax))
}

fn check_unix_mode(
    raw_name: &str,
    unix_mode: Option<u32>,
    is_dir: bool,
) -> Result<(), UpdateApplyError> {
    let Some(mode) = unix_mode else {
        return Ok(());
    };
    let file_type = mode & 0o170000;
    if file_type == 0 {
        return Ok(());
    }
    if file_type == 0o120000 {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry is a symbolic link and is not allowed: `{raw_name}`"
        )));
    }
    let expected = if is_dir { 0o040000 } else { 0o100000 };
    if file_type != expected {
        return Err(UpdateApplyError::Integrity(format!(
            "Archive entry has unsupported UNIX file mode ({file_type:#o}): `{raw_name}`"
        )));
    }
    Ok(())
}

/// Extracts a verified Zeroframe release ZIP into `staging_dir` using pure-Rust deflate.
///
/// Enforces strict zip-slip protections, refuses reparse points along `staging_dir`, rejects
/// symlinks, reserved Windows names, duplicate case-insensitive paths, >500 entries, and >512 MiB
/// actual uncompressed size, and verifies all 5 required release files are present and non-empty.
pub fn extract_verified_zip(
    zip_path: &Path,
    staging_dir: &Path,
) -> Result<Vec<PathBuf>, UpdateApplyError> {
    ensure_not_reparse_point(zip_path)?;
    reject_reparse_points_along(staging_dir)?;
    fs::create_dir_all(staging_dir).map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5) {
            UpdateApplyError::NotWritable(format!(
                "Staging directory `{}` is not writable ({err}).",
                staging_dir.display()
            ))
        } else {
            UpdateApplyError::Apply(format!(
                "Failed to create staging directory `{}` ({err}).",
                staging_dir.display()
            ))
        }
    })?;
    reject_reparse_points_along(staging_dir)?;

    let zip_file = File::open(zip_path).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to open update archive `{}` ({err}).",
            zip_path.display()
        ))
    })?;
    let mut archive = ZipArchive::new(zip_file).map_err(|err| {
        UpdateApplyError::Integrity(format!("Update archive is not a valid ZIP ({err})."))
    })?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(UpdateApplyError::Integrity(format!(
            "Update archive has {} entries, exceeding limit of {MAX_ARCHIVE_ENTRIES}.",
            archive.len()
        )));
    }

    let mut extracted_files: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();

    let result = extract_entries_inner(
        &mut archive,
        staging_dir,
        &mut extracted_files,
        &mut created_dirs,
    );

    if let Err(err) = result {
        for file_path in extracted_files.into_iter().rev() {
            let _ = fs::remove_file(file_path);
        }
        for dir_path in created_dirs.into_iter().rev() {
            let _ = fs::remove_dir(dir_path);
        }
        return Err(err);
    }

    Ok(extracted_files)
}

fn extract_entries_inner(
    archive: &mut ZipArchive<File>,
    staging_dir: &Path,
    extracted_files: &mut Vec<PathBuf>,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<(), UpdateApplyError> {
    let mut seen_files: HashMap<String, u64> = HashMap::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut total_uncompressed: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|err| {
            UpdateApplyError::Integrity(format!("Failed to read ZIP entry #{idx} ({err})."))
        })?;
        let raw_name = entry.name().to_owned();
        let (components, is_dir_syntax) = validate_archive_entry_path(&raw_name)?;
        let is_dir = entry.is_dir() || is_dir_syntax;

        if entry.is_symlink() {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive entry is a symbolic link and is not allowed: `{raw_name}`"
            )));
        }
        check_unix_mode(&raw_name, entry.unix_mode(), is_dir)?;

        let canonical_lower = components.join("/").to_ascii_lowercase();
        if is_dir {
            if seen_files.contains_key(&canonical_lower) {
                return Err(UpdateApplyError::Integrity(format!(
                    "Archive contains file/directory path collision: `{raw_name}`"
                )));
            }
            if !seen_dirs.insert(canonical_lower) {
                return Err(UpdateApplyError::Integrity(format!(
                    "Archive contains duplicate case-insensitive directory entry: `{raw_name}`"
                )));
            }
            ensure_staging_subdirs(staging_dir, &components, created_dirs)?;
            continue;
        }

        // Fast-fail on declared size before reading, while still measuring actual bytes read below.
        if entry.size() > MAX_ARCHIVE_UNCOMPRESSED_BYTES
            || total_uncompressed.saturating_add(entry.size()) > MAX_ARCHIVE_UNCOMPRESSED_BYTES
        {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive uncompressed size exceeds limit of {MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes."
            )));
        }

        if seen_files.contains_key(&canonical_lower) || seen_dirs.contains(&canonical_lower) {
            return Err(UpdateApplyError::Integrity(format!(
                "Archive contains duplicate case-insensitive path: `{raw_name}`"
            )));
        }

        // Ensure no ancestor of this file collides with an already-extracted file.
        let mut prefix = String::new();
        for dir_comp in &components[..components.len().saturating_sub(1)] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&dir_comp.to_ascii_lowercase());
            if seen_files.contains_key(&prefix) {
                return Err(UpdateApplyError::Integrity(format!(
                    "Archive contains file/directory path collision: `{raw_name}`"
                )));
            }
        }

        let parent_dir = ensure_staging_subdirs(
            staging_dir,
            &components[..components.len().saturating_sub(1)],
            created_dirs,
        )?;
        let file_name = components[components.len() - 1];
        let dest_path = parent_dir.join(file_name);
        ensure_not_reparse_point(&dest_path)?;

        let mut out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest_path)
            .map_err(|err| {
                UpdateApplyError::Apply(format!(
                    "Failed to create staged file `{}` ({err}).",
                    dest_path.display()
                ))
            })?;
        extracted_files.push(dest_path);

        let mut entry_bytes: u64 = 0;
        loop {
            let n = entry.read(&mut buf).map_err(|err| {
                UpdateApplyError::Integrity(format!(
                    "Failed to decompress archive entry `{raw_name}` ({err})."
                ))
            })?;
            if n == 0 {
                break;
            }
            total_uncompressed = total_uncompressed.saturating_add(n as u64);
            entry_bytes = entry_bytes.saturating_add(n as u64);
            if total_uncompressed > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
                return Err(UpdateApplyError::Integrity(format!(
                    "Archive actual uncompressed size exceeded {MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes."
                )));
            }
            out_file.write_all(&buf[..n]).map_err(|err| {
                UpdateApplyError::Apply(format!(
                    "Failed to write extracted file `{raw_name}` ({err})."
                ))
            })?;
        }
        out_file.flush().map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to flush extracted file `{raw_name}` ({err})."
            ))
        })?;

        seen_files.insert(canonical_lower, entry_bytes);
    }

    for required in REQUIRED_ARCHIVE_ENTRIES {
        let key = required.to_ascii_lowercase();
        match seen_files.get(&key) {
            Some(&size) if size > 0 => {}
            Some(_) => {
                return Err(UpdateApplyError::Integrity(format!(
                    "Required archive entry `{required}` is empty."
                )));
            }
            None => {
                return Err(UpdateApplyError::Integrity(format!(
                    "Update archive is missing required file `{required}`."
                )));
            }
        }
    }

    Ok(())
}

fn ensure_staging_subdirs(
    staging_dir: &Path,
    components: &[&str],
    created_dirs: &mut Vec<PathBuf>,
) -> Result<PathBuf, UpdateApplyError> {
    let mut current = staging_dir.to_path_buf();
    for comp in components {
        current.push(comp);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if crate::is_reparse_point_metadata(&meta) {
                    return Err(UpdateApplyError::Integrity(format!(
                        "Refusing reparse point inside staging directory: `{}`",
                        current.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(UpdateApplyError::Integrity(format!(
                        "Expected directory in staging path, found file: `{}`",
                        current.display()
                    )));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| {
                    UpdateApplyError::Apply(format!(
                        "Failed to create staging subdirectory `{}` ({e}).",
                        current.display()
                    ))
                })?;
                created_dirs.push(current.clone());
            }
            Err(err) => {
                return Err(UpdateApplyError::Apply(format!(
                    "Failed to inspect staging subdirectory `{}` ({err}).",
                    current.display()
                )));
            }
        }
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::CompressionMethod;
    use zip::write::{SimpleFileOptions, ZipWriter};

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-archive-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        for &(name, data, unix_mode) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(mode) = unix_mode {
                if mode & 0o170000 == 0o120000 {
                    writer.add_symlink(name, "target.exe", opts).unwrap();
                    continue;
                }
                opts = opts.unix_permissions(mode);
            }
            writer.start_file(name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn minimal_valid_entries() -> Vec<(&'static str, &'static [u8], Option<u32>)> {
        vec![
            ("Zeroframe.App.exe", b"MZ-app-binary", None),
            ("zeroframe.exe", b"MZ-cli-binary", None),
            ("LICENSE", b"MIT License", None),
            ("THIRD_PARTY_NOTICES.md", b"# Third Party", None),
            ("licenses/INVENTORY.txt", b"inventory list", None),
        ]
    }

    #[test]
    fn valid_minimal_zip_extracts_successfully() {
        let root = make_temp_dir("valid");
        let zip_path = root.join("release.zip");
        let staging = root.join("staging");

        write_zip(&zip_path, &minimal_valid_entries());
        let extracted =
            extract_verified_zip(&zip_path, &staging).expect("valid zip should extract");

        assert_eq!(extracted.len(), 5);
        assert_eq!(
            fs::read(staging.join("Zeroframe.App.exe")).unwrap(),
            b"MZ-app-binary"
        );
        assert_eq!(
            fs::read(staging.join("licenses").join("INVENTORY.txt")).unwrap(),
            b"inventory list"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_zip_slip_absolute_drive_reserved_and_symlink_entries() {
        let bad_cases: &[(&str, Option<u32>)] = &[
            ("../evil.exe", None),
            ("sub/../../evil.exe", None),
            (r"C:\evil.exe", None),
            ("C:/evil.exe", None),
            ("/abs/evil.exe", None),
            (r"\\server\share\evil.exe", None),
            ("CON.txt", None),
            ("sub/PRN.exe", None),
            ("COM\u{00B9}.txt", None),
            ("LPT9", None),
            ("trailingdot.", None),
            ("trailingspace ", None),
            ("symlink.exe", Some(0o120777)),
        ];

        for &(bad_name, mode) in bad_cases {
            let root = make_temp_dir("bad");
            let zip_path = root.join("bad.zip");
            let staging = root.join("staging");

            let mut entries = minimal_valid_entries();
            entries.push((bad_name, b"payload", mode));
            write_zip(&zip_path, &entries);

            let res = extract_verified_zip(&zip_path, &staging);
            assert!(
                matches!(res, Err(UpdateApplyError::Integrity(_))),
                "expected `{bad_name}` (mode={mode:?}) to be rejected, got {res:?}"
            );

            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn rejects_duplicate_case_insensitive_entry() {
        let root = make_temp_dir("dup");
        let zip_path = root.join("dup.zip");
        let staging = root.join("staging");

        let mut entries = minimal_valid_entries();
        entries.push(("license", b"shadowed license", None));
        write_zip(&zip_path, &entries);

        let res = extract_verified_zip(&zip_path, &staging);
        assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_missing_or_empty_required_file() {
        // Missing licenses/INVENTORY.txt
        let root = make_temp_dir("missing");
        let zip_path = root.join("missing.zip");
        let staging = root.join("staging");
        let mut entries = minimal_valid_entries();
        entries.pop();
        write_zip(&zip_path, &entries);

        let res = extract_verified_zip(&zip_path, &staging);
        assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));
        let _ = fs::remove_dir_all(&root);

        // Empty zeroframe.exe
        let root2 = make_temp_dir("empty");
        let zip_path2 = root2.join("empty.zip");
        let staging2 = root2.join("staging");
        let mut entries2 = minimal_valid_entries();
        entries2[1].1 = b"";
        write_zip(&zip_path2, &entries2);

        let res2 = extract_verified_zip(&zip_path2, &staging2);
        assert!(matches!(res2, Err(UpdateApplyError::Integrity(_))));
        let _ = fs::remove_dir_all(&root2);
    }
}
