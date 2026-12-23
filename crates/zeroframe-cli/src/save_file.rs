//! Atomic, reparse-safe file saving matching `Zeroframe.Cli/Commands.cs` (`SaveFile` and `NewFile`).
//!
//! Writes content to a freshly created `.zeroframe-<8hex>.tmp` sibling file first so a partial or
//! failed write leaves any existing target intact, then moves it into place. Reparse points at the
//! destination are replaced as names rather than writing through to their targets.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use zeroframe_core::model::random_hex;

use crate::command_line::UsageError;

/// Error returned by [`save_file`].
#[derive(Debug)]
pub enum SaveFileError {
    AlreadyExists(PathBuf),
    Io(io::Error),
}

impl SaveFileError {
    pub fn exists_message(path: &Path) -> String {
        format!(
            "{} already exists. Pass --yes to overwrite it.",
            path.display()
        )
    }
}

impl std::fmt::Display for SaveFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyExists(p) => f.write_str(&Self::exists_message(p)),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SaveFileError {}

impl From<io::Error> for SaveFileError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Resolves `file` to an absolute lexical path (matching .NET `Path.GetFullPath`).
pub fn full_path(file: &str) -> io::Result<PathBuf> {
    let raw = Path::new(file);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()?.join(raw)
    };
    Ok(normalize_lexical(&joined))
}

/// Resolves `file` to an absolute path and refuses an existing file unless `overwrite` is true.
pub fn new_file_path(file: &str, overwrite: bool) -> Result<PathBuf, NewFileError> {
    let path = full_path(file).map_err(NewFileError::Io)?;
    if !overwrite && path_exists_no_follow(&path) {
        return Err(NewFileError::Usage(UsageError::new(
            SaveFileError::exists_message(&path),
        )));
    }
    Ok(path)
}

#[derive(Debug)]
pub enum NewFileError {
    Usage(UsageError),
    Io(io::Error),
}

/// Atomically writes `content` to `path` via a `.zeroframe-<8hex>.tmp` sibling file.
pub fn save_file(path: &Path, content: &[u8], overwrite: bool) -> Result<(), SaveFileError> {
    save_file_with_replace(path, content, overwrite, None)
}

/// Custom atomic file replacement callback `(src, dst, backup) -> io::Result<()>`.
pub type ReplaceFileFn<'a> = &'a dyn Fn(&Path, &Path, &Path) -> io::Result<()>;

/// Testable entry point accepting a custom `replace(src, dst, backup)` callback for existing
/// regular files (matching `Commands.SaveFile`'s `replace` seam).
pub fn save_file_with_replace(
    path: &Path,
    content: &[u8],
    overwrite: bool,
    replace: Option<ReplaceFileFn<'_>>,
) -> Result<(), SaveFileError> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            SaveFileError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Path has no parent directory: {}", path.display()),
            ))
        })?;

    let temporary = temp_path(directory);
    let mut file = create_exclusive_temp(&temporary)?;

    let result = (|| -> Result<(), SaveFileError> {
        file.write_all(content)?;
        file.flush()?;
        drop(file);

        if !overwrite {
            return place_without_overwrite(&temporary, path);
        }

        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return place_or_replace_on_race(&temporary, path, directory, replace);
            }
            Err(e) => return Err(SaveFileError::Io(e)),
        };

        if is_reparse_point(&meta) {
            // Replace the link/reparse point name itself; never write through to its target.
            fs::rename(&temporary, path)?;
            return Ok(());
        }

        replace_regular_file(&temporary, path, directory, replace)
    })();

    if result.is_err() {
        try_delete(&temporary);
    }
    result
}

fn place_without_overwrite(temporary: &Path, path: &Path) -> Result<(), SaveFileError> {
    // Hard-link + unlink fails atomically with AlreadyExists when `path` already exists on NTFS.
    match fs::hard_link(temporary, path) {
        Ok(()) => {
            try_delete(temporary);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(SaveFileError::AlreadyExists(path.to_path_buf()))
        }
        Err(e) if is_hard_link_unsupported(&e) => {
            if path_exists_no_follow(path) {
                return Err(SaveFileError::AlreadyExists(path.to_path_buf()));
            }
            fs::rename(temporary, path)?;
            Ok(())
        }
        Err(e) => {
            if path_exists_no_follow(path) {
                Err(SaveFileError::AlreadyExists(path.to_path_buf()))
            } else {
                Err(SaveFileError::Io(e))
            }
        }
    }
}

fn place_or_replace_on_race(
    temporary: &Path,
    path: &Path,
    directory: &Path,
    replace: Option<ReplaceFileFn<'_>>,
) -> Result<(), SaveFileError> {
    match place_without_overwrite(temporary, path) {
        Ok(()) => Ok(()),
        Err(SaveFileError::AlreadyExists(_)) => match fs::symlink_metadata(path) {
            Ok(meta) if is_reparse_point(&meta) => {
                fs::rename(temporary, path)?;
                Ok(())
            }
            Ok(_) => replace_regular_file(temporary, path, directory, replace),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::rename(temporary, path)?;
                Ok(())
            }
            Err(e) => Err(SaveFileError::Io(e)),
        },
        Err(other) => Err(other),
    }
}

fn replace_regular_file(
    temporary: &Path,
    path: &Path,
    directory: &Path,
    replace: Option<ReplaceFileFn<'_>>,
) -> Result<(), SaveFileError> {
    let Some(replace_fn) = replace else {
        fs::rename(temporary, path)?;
        return Ok(());
    };

    let mut backup = temp_path(directory);
    while backup
        .to_string_lossy()
        .eq_ignore_ascii_case(&temporary.to_string_lossy())
    {
        backup = temp_path(directory);
    }

    match replace_fn(temporary, path, &backup) {
        Ok(()) => {
            try_delete(&backup);
            Ok(())
        }
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && !path_exists_no_follow(path)
                && temporary.exists() =>
        {
            try_delete(&backup);
            fs::rename(temporary, path)?;
            Ok(())
        }
        Err(e) if matches!(e.raw_os_error(), Some(1176) | Some(1177)) => {
            // ERROR_UNABLE_TO_MOVE_REPLACEMENT (1176) / ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 (1177):
            // original may have moved to backup before replacement failed; restore it before rethrowing.
            if !path_exists_no_follow(path) && backup.exists() {
                if let Err(restore_err) = fs::rename(&backup, path) {
                    return Err(SaveFileError::Io(io::Error::new(
                        restore_err.kind(),
                        format!(
                            "Couldn't replace {} or restore the original file from {}: {}",
                            path.display(),
                            backup.display(),
                            restore_err
                        ),
                    )));
                }
            } else if path_exists_no_follow(path) && backup.exists() {
                try_delete(&backup);
            }
            Err(SaveFileError::Io(e))
        }
        Err(e) => {
            if path_exists_no_follow(path) && backup.exists() {
                try_delete(&backup);
            }
            Err(SaveFileError::Io(e))
        }
    }
}

fn create_exclusive_temp(path: &Path) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(path)
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn is_hard_link_unsupported(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    // ERROR_INVALID_FUNCTION (1), ERROR_NOT_SUPPORTED (50), ERROR_NOT_SAME_DEVICE (17)
    matches!(err.raw_os_error(), Some(1) | Some(17) | Some(50))
}

fn path_exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn temp_path(directory: &Path) -> PathBuf {
    directory.join(format!(".zeroframe-{}.tmp", random_hex(4)))
}

fn try_delete(path: &Path) {
    let _ = fs::remove_file(path);
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zf-cli-savefile-{name}-{}-{}",
            std::process::id(),
            random_hex(4)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_new_file_and_refuses_overwrite_when_disallowed() {
        let dir = temp_dir("new");
        let target = dir.join("out.txt");
        save_file(&target, b"first", false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");

        let err = save_file(&target, b"second", false).unwrap_err();
        assert!(matches!(err, SaveFileError::AlreadyExists(_)));
        assert_eq!(fs::read(&target).unwrap(), b"first");

        save_file(&target, b"second", true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second");

        // No leftover .zeroframe-*.tmp files
        let entries: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(entries.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovers_backup_on_win32_1176() {
        let dir = temp_dir("1176");
        let target = dir.join("keep.txt");
        fs::write(&target, b"original").unwrap();

        let err = save_file_with_replace(
            &target,
            b"replacement",
            true,
            Some(&|_src, dst, bak| {
                fs::rename(dst, bak)?;
                Err(io::Error::from_raw_os_error(1176))
            }),
        )
        .unwrap_err();
        assert!(matches!(err, SaveFileError::Io(_)));
        assert_eq!(fs::read(&target).unwrap(), b"original");

        let entries: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(entries.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_name_matches_verify_pattern() {
        let p = temp_path(Path::new(r"C:\Temp"));
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(".zeroframe-"));
        assert!(name.ends_with(".tmp"));
        let hex = &name[".zeroframe-".len()..name.len() - ".tmp".len()];
        assert_eq!(hex.len(), 8);
        assert!(hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }
}
