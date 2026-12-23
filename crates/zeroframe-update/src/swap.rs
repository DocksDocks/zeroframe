use crate::{
    UpdateApplyError, atomic_replace_file, ensure_not_reparse_point, is_reparse_point_metadata,
    reject_reparse_points_along,
};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const WRITE_PROBE_PREFIX: &str = ".zeroframe-write-probe.";
const MAX_CLEANUP_DEPTH: usize = 4;

static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Checks that `dir` exists, is not a reparse point, and allows creating/deleting a probe file.
pub(crate) fn ensure_dir_writable(dir: &Path) -> Result<(), UpdateApplyError> {
    reject_reparse_points_along(dir)?;
    let meta = fs::symlink_metadata(dir).map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5) {
            UpdateApplyError::NotWritable(format!(
                "Install directory `{}` is not accessible ({err}).",
                dir.display()
            ))
        } else {
            UpdateApplyError::Apply(format!(
                "Install directory `{}` is unavailable ({err}).",
                dir.display()
            ))
        }
    })?;
    if !meta.is_dir() || is_reparse_point_metadata(&meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Install directory `{}` must be a real directory (not a reparse point).",
            dir.display()
        )));
    }

    let pid = std::process::id();
    for _ in 0..16 {
        let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        let probe = dir.join(format!("{WRITE_PROBE_PREFIX}{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe);
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(err.raw_os_error(), Some(5 | 19)) =>
            {
                return Err(UpdateApplyError::NotWritable(format!(
                    "Install directory `{}` requires elevated permissions to update ({err}).",
                    dir.display()
                )));
            }
            Err(err) => {
                return Err(UpdateApplyError::Apply(format!(
                    "Failed to verify writability of `{}` ({err}).",
                    dir.display()
                )));
            }
        }
    }

    Err(UpdateApplyError::Apply(format!(
        "Could not allocate write-probe file in `{}`.",
        dir.display()
    )))
}

/// Computes the `<name>.old.<pid>` backup path in the same directory as `target`.
pub(crate) fn backup_path_for(target: &Path, pid: u32) -> Result<PathBuf, UpdateApplyError> {
    let base = target.file_name().ok_or_else(|| {
        UpdateApplyError::Apply(format!(
            "Target path `{}` has no file name.",
            target.display()
        ))
    })?;
    let suffix = format!(".old.{pid}");
    let mut name = OsString::with_capacity(base.len() + suffix.len());
    name.push(base);
    name.push(suffix);
    Ok(target.with_file_name(name))
}

/// Strictly parses a stale backup filename matching `<non-empty-name>.old.<positive-pid>`.
pub(crate) fn parse_old_binary_pid(file_name: &str) -> Option<u32> {
    let idx = file_name.rfind(".old.")?;
    let prefix = &file_name[..idx];
    let pid_str = &file_name[idx + 5..];
    if prefix.is_empty() || pid_str.is_empty() {
        return None;
    }
    if pid_str.starts_with('0') || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = pid_str.parse::<u32>().ok()?;
    (pid > 0).then_some(pid)
}

fn collect_staged_files(
    staging_root: &Path,
    current_dir: &Path,
    rel_prefix: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), UpdateApplyError> {
    let entries = fs::read_dir(current_dir).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to read staging directory `{}` ({err}).",
            current_dir.display()
        ))
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to enumerate staging directory `{}` ({err}).",
                current_dir.display()
            ))
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to inspect staged path `{}` ({err}).",
                path.display()
            ))
        })?;
        if is_reparse_point_metadata(&meta) {
            return Err(UpdateApplyError::Integrity(format!(
                "Refusing reparse point inside staging directory: `{}`",
                path.display()
            )));
        }
        let rel = rel_prefix.join(entry.file_name());
        if meta.is_dir() {
            collect_staged_files(staging_root, &path, &rel, out)?;
        } else if meta.is_file() {
            out.push((rel, path));
        } else {
            return Err(UpdateApplyError::Integrity(format!(
                "Unsupported file type inside staging directory: `{}`",
                path.display()
            )));
        }
    }

    let _ = staging_root;
    Ok(())
}

fn is_transient_move_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

fn is_cross_device_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(17)
}

fn copy_replace_fallback(src: &Path, dst: &Path) -> io::Result<()> {
    ensure_not_reparse_point(src)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    ensure_not_reparse_point(dst)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let src_meta = fs::symlink_metadata(src)?;
    if !src_meta.is_file() || is_reparse_point_metadata(&src_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing non-regular source `{}`", src.display()),
        ));
    }

    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    let pid = std::process::id();
    let mut created: Option<(PathBuf, File)> = None;
    for _ in 0..16 {
        let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".zeroframe-stage-copy.{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => {
                created = Some((tmp, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let (tmp, mut dst_file) = created.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate unique staging copy temp file",
        )
    })?;

    let copy_res = (|| -> io::Result<()> {
        let mut src_file = File::open(src)?;
        io::copy(&mut src_file, &mut dst_file)?;
        dst_file.sync_data()?;
        Ok(())
    })();
    drop(dst_file);

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = ensure_not_reparse_point(dst) {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::new(io::ErrorKind::InvalidInput, err.to_string()));
    }

    if let Err(replace_err) = atomic_replace_file(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(replace_err);
    }
    let _ = fs::remove_file(src);
    Ok(())
}

fn move_file_with_budget(src: &Path, dst: &Path, budget: Duration) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match atomic_replace_file(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if is_cross_device_error(&err) => {
                return copy_replace_fallback(src, dst);
            }
            Err(err) if is_transient_move_error(&err) && start.elapsed() < budget => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(err),
        }
    }
}

fn ensure_install_parent_dirs(
    install_dir: &Path,
    rel_file: &Path,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<(), UpdateApplyError> {
    let Some(rel_parent) = rel_file.parent() else {
        return Ok(());
    };
    let mut current = install_dir.to_path_buf();
    for comp in rel_parent.components() {
        current.push(comp.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_reparse_point_metadata(&meta) {
                    return Err(UpdateApplyError::Integrity(format!(
                        "Refusing reparse point inside install directory: `{}`",
                        current.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(UpdateApplyError::Apply(format!(
                        "Install path `{}` is a file where a directory is required.",
                        current.display()
                    )));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| map_fs_error(&current, e))?;
                created_dirs.push(current.clone());
            }
            Err(err) => return Err(map_fs_error(&current, err)),
        }
    }
    Ok(())
}

fn map_fs_error(path: &Path, err: io::Error) -> UpdateApplyError {
    if err.kind() == io::ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 19)) {
        UpdateApplyError::NotWritable(format!(
            "Permission denied updating `{}` ({err}).",
            path.display()
        ))
    } else {
        UpdateApplyError::Apply(format!("Failed updating `{}` ({err}).", path.display()))
    }
}

struct SwapTransaction {
    created_dirs: Vec<PathBuf>,
    /// `(original_target_path, backup_path)`
    backups: Vec<(PathBuf, PathBuf)>,
    /// `(staged_src_path, installed_target_path)`
    moved_new: Vec<(PathBuf, PathBuf)>,
}

impl SwapTransaction {
    fn new() -> Self {
        Self {
            created_dirs: Vec::new(),
            backups: Vec::new(),
            moved_new: Vec::new(),
        }
    }

    fn rollback(self) {
        for (staged_src, target_path) in self.moved_new.into_iter().rev() {
            if move_file_with_budget(&target_path, &staged_src, Duration::from_millis(500)).is_err()
            {
                let _ = fs::remove_file(&target_path);
            }
        }
        for (target_path, backup_path) in self.backups.into_iter().rev() {
            let _ = move_file_with_budget(&backup_path, &target_path, Duration::from_millis(1000));
        }
        for dir in self.created_dirs.into_iter().rev() {
            let _ = fs::remove_dir(&dir);
        }
    }
}

/// Applies staged update files from `staging_dir` into `install_dir`.
///
/// Existing files being replaced are moved to `<name>.old.<current_pid>` before placing the
/// staged files. On any error, every moved file and backup is rolled back cleanly.
/// Returns the list of `.old.<current_pid>` backup paths created.
pub fn apply_staged_update(
    install_dir: &Path,
    staging_dir: &Path,
    current_pid: u32,
) -> Result<Vec<PathBuf>, UpdateApplyError> {
    if current_pid == 0 {
        return Err(UpdateApplyError::Apply(
            "Invalid process ID (0) for update swap.".into(),
        ));
    }

    reject_reparse_points_along(install_dir)?;
    reject_reparse_points_along(staging_dir)?;
    ensure_dir_writable(install_dir)?;

    let staging_meta = fs::symlink_metadata(staging_dir).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Staging directory `{}` is unavailable ({err}).",
            staging_dir.display()
        ))
    })?;
    if !staging_meta.is_dir() || is_reparse_point_metadata(&staging_meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Staging directory `{}` must be a real directory (not a reparse point).",
            staging_dir.display()
        )));
    }

    let mut staged_files = Vec::new();
    collect_staged_files(staging_dir, staging_dir, Path::new(""), &mut staged_files)?;
    staged_files.sort_by(|a, b| a.0.cmp(&b.0));
    if staged_files.is_empty() {
        return Err(UpdateApplyError::Apply(
            "Staging directory contains no update files.".into(),
        ));
    }

    let mut tx = SwapTransaction::new();
    let result = apply_staged_files_tx(install_dir, &staged_files, current_pid, &mut tx);
    match result {
        Ok(()) => Ok(tx.backups.into_iter().map(|(_, backup)| backup).collect()),
        Err(err) => {
            tx.rollback();
            Err(err)
        }
    }
}

fn apply_staged_files_tx(
    install_dir: &Path,
    staged_files: &[(PathBuf, PathBuf)],
    current_pid: u32,
    tx: &mut SwapTransaction,
) -> Result<(), UpdateApplyError> {
    for (rel_path, staged_src) in staged_files {
        ensure_not_reparse_point(staged_src)?;
        ensure_install_parent_dirs(install_dir, rel_path, &mut tx.created_dirs)?;

        let target_path = install_dir.join(rel_path);
        match fs::symlink_metadata(&target_path) {
            Ok(meta) => {
                if is_reparse_point_metadata(&meta) {
                    return Err(UpdateApplyError::Integrity(format!(
                        "Refusing to replace reparse point `{}`.",
                        target_path.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(UpdateApplyError::Apply(format!(
                        "Cannot replace non-file entry `{}`.",
                        target_path.display()
                    )));
                }

                let backup_path = backup_path_for(&target_path, current_pid)?;
                if let Ok(backup_meta) = fs::symlink_metadata(&backup_path) {
                    if is_reparse_point_metadata(&backup_meta) || !backup_meta.is_file() {
                        return Err(UpdateApplyError::Integrity(format!(
                            "Refusing unsafe backup target `{}`.",
                            backup_path.display()
                        )));
                    }
                    let _ = fs::remove_file(&backup_path);
                }

                move_file_with_budget(&target_path, &backup_path, Duration::from_millis(500))
                    .map_err(|err| map_fs_error(&target_path, err))?;
                tx.backups.push((target_path.clone(), backup_path));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(map_fs_error(&target_path, err)),
        }

        move_file_with_budget(staged_src, &target_path, Duration::from_millis(1500))
            .map_err(|err| map_fs_error(&target_path, err))?;
        tx.moved_new.push((staged_src.clone(), target_path));
    }

    Ok(())
}

/// Returns `true` when `image_name` is a Zeroframe desktop executable name that
/// `wait_for_pid_exit` is allowed to synchronize against.
pub(crate) fn is_allowed_wait_pid_image(image_name: &str) -> bool {
    image_name.eq_ignore_ascii_case("Zeroframe.App.exe")
        || image_name.eq_ignore_ascii_case("zeroframe-app.exe")
}

/// Passively looks up the executable image name for `pid` using `CreateToolhelp32Snapshot`
/// without opening a handle to the target process.
#[cfg(windows)]
pub(crate) fn find_process_image_name(pid: u32) -> Option<String> {
    use std::mem::size_of;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    struct SnapshotGuard(HANDLE);
    impl Drop for SnapshotGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    if snap.is_invalid() {
        return None;
    }
    let guard = SnapshotGuard(snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(guard.0, &mut entry) }.is_err() {
        return None;
    }

    loop {
        if entry.th32ProcessID == pid {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            return Some(String::from_utf16_lossy(&entry.szExeFile[..nul_pos]));
        }
        if unsafe { Process32NextW(guard.0, &mut entry) }.is_err() {
            return None;
        }
    }
}

/// Waits for `pid` to exit (up to `timeout_ms`) on Windows.
///
/// Used exclusively during Zeroframe's own post-update relaunch so the old process exits
/// before cleaning up `*.old.<pid>` files. Passively verifies via `CreateToolhelp32Snapshot`
/// that `pid` is `Zeroframe.App.exe` or `zeroframe-app.exe` before calling `OpenProcess`,
/// ensuring no handle is ever opened to an unrelated or game process (Vanguard safety).
#[cfg(windows)]
pub fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    if pid == 0 || pid == std::process::id() {
        return;
    }
    let Some(image_name) = find_process_image_name(pid) else {
        return;
    };
    if !is_allowed_wait_pid_image(&image_name) {
        return;
    }
    if let Ok(handle) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        unsafe {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
}

/// No-op stub on non-Windows platforms.
#[cfg(not(windows))]
pub fn wait_for_pid_exit(_pid: u32, _timeout_ms: u32) {}

/// Best-effort removal of stale `*.old.<pid>` files left from an earlier swap.
///
/// Refuses reparse points and validates the `<name>.old.<digits>` pattern strictly so no
/// unrelated file is ever touched. When `old_pid` is `Some(pid)`, waits briefly for `pid`
/// to exit and targets `*.old.<pid>`; when `None`, cleans up any stale `*.old.<pid>`
/// (excluding the current process's own PID).
pub fn cleanup_old_binaries(install_dir: &Path, old_pid: Option<u32>) {
    if reject_reparse_points_along(install_dir).is_err() {
        return;
    }
    if let Some(pid) = old_pid {
        wait_for_pid_exit(pid, 10_000);
    }
    cleanup_old_binaries_recursive(install_dir, old_pid, 0);
}

fn cleanup_old_binaries_recursive(dir: &Path, old_pid: Option<u32>, depth: usize) {
    if depth > MAX_CLEANUP_DEPTH {
        return;
    }
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !dir_meta.is_dir() || is_reparse_point_metadata(&dir_meta) {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let my_pid = std::process::id();
    let retries = if old_pid.is_some() { 10 } else { 1 };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point_metadata(&meta) {
            continue;
        }
        if meta.is_dir() {
            cleanup_old_binaries_recursive(&path, old_pid, depth + 1);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(file_pid) = parse_old_binary_pid(name_str) else {
            continue;
        };
        let matches = match old_pid {
            Some(target) => file_pid == target,
            None => file_pid != my_pid,
        };
        if !matches {
            continue;
        }

        for attempt in 0..retries {
            match fs::remove_file(&path) {
                Ok(()) => break,
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(_) if attempt + 1 < retries => thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
    }
}

#[cfg(windows)]
fn normalize_final_win32_path(raw: &str) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    };
    if stripped.len() == 3 && stripped.as_bytes()[1] == b':' && stripped.ends_with('\\') {
        return stripped;
    }
    stripped.trim_end_matches('\\').to_owned()
}

#[cfg(windows)]
fn verify_relaunch_exe_handle(exe_path: &Path) -> Result<PathBuf, UpdateApplyError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle, GetFinalPathNameByHandleW, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn final_path(handle: HANDLE) -> Result<String, UpdateApplyError> {
        let mut buf = vec![0u16; 260];
        loop {
            let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, FILE_NAME_NORMALIZED) };
            if len == 0 {
                let err = io::Error::last_os_error();
                return Err(UpdateApplyError::Apply(format!(
                    "GetFinalPathNameByHandleW failed ({err})."
                )));
            }
            let len = len as usize;
            if len < buf.len() {
                return Ok(String::from_utf16_lossy(&buf[..len]));
            }
            buf.resize(len + 1, 0);
        }
    }

    let expected_parent = exe_path.parent().ok_or_else(|| {
        UpdateApplyError::Integrity(format!(
            "Updated executable `{}` has no parent directory.",
            exe_path.display()
        ))
    })?;
    let expected_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_lowercase)
        .ok_or_else(|| {
            UpdateApplyError::Integrity(format!(
                "Updated executable `{}` has no valid file name.",
                exe_path.display()
            ))
        })?;

    let exe_w: Vec<u16> = exe_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file_h = HandleGuard(
        unsafe {
            CreateFileW(
                PCWSTR(exe_w.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to open updated executable `{}` ({err}).",
                exe_path.display()
            ))
        })?,
    );

    let mut file_info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(file_h.0, &mut file_info) }.map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to inspect updated executable `{}` ({err}).",
            exe_path.display()
        ))
    })?;
    if (file_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (file_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
    {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable `{}` is not a regular file.",
            exe_path.display()
        )));
    }
    let resolved_exe = normalize_final_win32_path(&final_path(file_h.0)?);

    let parent_w: Vec<u16> = expected_parent
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dir_h = HandleGuard(
        unsafe {
            CreateFileW(
                PCWSTR(parent_w.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to open updated executable directory `{}` ({err}).",
                expected_parent.display()
            ))
        })?,
    );
    let mut dir_info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(dir_h.0, &mut dir_info) }.map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to inspect updated executable directory `{}` ({err}).",
            expected_parent.display()
        ))
    })?;
    if (dir_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0
        || (dir_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
    {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable directory `{}` is not a real directory.",
            expected_parent.display()
        )));
    }
    let resolved_expected_parent = normalize_final_win32_path(&final_path(dir_h.0)?);

    let resolved_exe_path = PathBuf::from(&resolved_exe);
    let resolved_exe_parent = resolved_exe_path
        .parent()
        .map(|p| normalize_final_win32_path(&p.to_string_lossy()))
        .ok_or_else(|| {
            UpdateApplyError::Integrity(format!(
                "Resolved executable path `{resolved_exe}` has no parent."
            ))
        })?;
    if resolved_exe_parent.to_lowercase() != resolved_expected_parent.to_lowercase() {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable resolved outside expected directory: `{resolved_exe_parent}` != `{resolved_expected_parent}`."
        )));
    }
    let resolved_name = resolved_exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_lowercase);
    if resolved_name.as_deref() != Some(expected_name.as_str()) {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable name mismatch after resolution: `{resolved_exe}`."
        )));
    }

    Ok(resolved_exe_path)
}

/// Spawns the newly swapped executable with `--wait-pid <current_pid>` so it can wait for
/// the old process to exit and clean up `*.old.<current_pid>` backups.
pub fn spawn_relaunch_after_update(
    exe_path: &Path,
    current_pid: u32,
) -> Result<(), UpdateApplyError> {
    if !exe_path.is_absolute() {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable path `{}` must be absolute.",
            exe_path.display()
        )));
    }
    if exe_path
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable path `{}` contains non-canonical components.",
            exe_path.display()
        )));
    }
    reject_reparse_points_along(exe_path)?;
    let meta = fs::symlink_metadata(exe_path).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Updated executable `{}` is missing ({err}).",
            exe_path.display()
        ))
    })?;
    if !meta.is_file() || is_reparse_point_metadata(&meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable `{}` is not a regular file.",
            exe_path.display()
        )));
    }

    #[cfg(windows)]
    let verified_exe = verify_relaunch_exe_handle(exe_path)?;
    #[cfg(not(windows))]
    let verified_exe = exe_path.to_path_buf();

    Command::new(&verified_exe)
        .arg("--wait-pid")
        .arg(current_pid.to_string())
        .spawn()
        .map(|_| ())
        .map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Update was applied, but relaunching `{}` failed ({err}).",
                verified_exe.display()
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-swap-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn swap_happy_path_replaces_existing_and_returns_backups() {
        let root = make_temp_dir("happy");
        let install = root.join("install");
        let staging = root.join("staging");
        fs::create_dir_all(install.join("licenses")).unwrap();
        fs::create_dir_all(staging.join("licenses")).unwrap();

        fs::write(install.join("Zeroframe.App.exe"), b"old-app").unwrap();
        fs::write(install.join("zeroframe.exe"), b"old-cli").unwrap();
        fs::write(install.join("LICENSE"), b"old-license").unwrap();
        fs::write(install.join("licenses").join("INVENTORY.txt"), b"old-inv").unwrap();

        fs::write(staging.join("Zeroframe.App.exe"), b"new-app").unwrap();
        fs::write(staging.join("zeroframe.exe"), b"new-cli").unwrap();
        fs::write(staging.join("LICENSE"), b"new-license").unwrap();
        fs::write(staging.join("THIRD_PARTY_NOTICES.md"), b"new-notices").unwrap();
        fs::write(staging.join("licenses").join("INVENTORY.txt"), b"new-inv").unwrap();

        let backups = apply_staged_update(&install, &staging, 4242).expect("swap should succeed");
        assert_eq!(backups.len(), 4);
        assert_eq!(
            fs::read(install.join("Zeroframe.App.exe")).unwrap(),
            b"new-app"
        );
        assert_eq!(fs::read(install.join("zeroframe.exe")).unwrap(), b"new-cli");
        assert_eq!(fs::read(install.join("LICENSE")).unwrap(), b"new-license");
        assert_eq!(
            fs::read(install.join("THIRD_PARTY_NOTICES.md")).unwrap(),
            b"new-notices"
        );
        assert_eq!(
            fs::read(install.join("licenses").join("INVENTORY.txt")).unwrap(),
            b"new-inv"
        );
        assert_eq!(
            fs::read(install.join("Zeroframe.App.exe.old.4242")).unwrap(),
            b"old-app"
        );
        assert_eq!(
            fs::read(install.join("zeroframe.exe.old.4242")).unwrap(),
            b"old-cli"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_rolls_back_all_changes_when_conflict_fails_mid_swap() {
        let root = make_temp_dir("rollback");
        let install = root.join("install");
        let staging = root.join("staging");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&staging).unwrap();

        // Files are applied in sorted order: a_app.exe, b_cli.exe, z_conflict.txt.
        // Putting a directory at install/z_conflict.txt simulates a mid-swap failure after
        // a_app.exe and b_cli.exe have already been backed up and replaced.
        fs::write(install.join("a_app.exe"), b"v1-app").unwrap();
        fs::write(install.join("b_cli.exe"), b"v1-cli").unwrap();
        fs::create_dir_all(install.join("z_conflict.txt")).unwrap();

        fs::write(staging.join("a_app.exe"), b"v2-app").unwrap();
        fs::write(staging.join("b_cli.exe"), b"v2-cli").unwrap();
        fs::write(staging.join("z_conflict.txt"), b"v2-conflict").unwrap();

        let res = apply_staged_update(&install, &staging, 9999);
        assert!(matches!(res, Err(UpdateApplyError::Apply(_))));

        // Original files must be fully restored and backups cleaned up.
        assert_eq!(fs::read(install.join("a_app.exe")).unwrap(), b"v1-app");
        assert_eq!(fs::read(install.join("b_cli.exe")).unwrap(), b"v1-cli");
        assert!(!install.join("a_app.exe.old.9999").exists());
        assert!(!install.join("b_cli.exe.old.9999").exists());
        assert_eq!(fs::read(staging.join("a_app.exe")).unwrap(), b"v2-app");
        assert_eq!(fs::read(staging.join("b_cli.exe")).unwrap(), b"v2-cli");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_old_binaries_validates_pattern_and_ignores_unrelated_files() {
        let root = make_temp_dir("cleanup");
        fs::create_dir_all(root.join("licenses")).unwrap();

        // Valid stale backups
        fs::write(root.join("Zeroframe.App.exe.old.1111"), b"stale1").unwrap();
        fs::write(root.join("zeroframe.exe.old.2222"), b"stale2").unwrap();
        fs::write(
            root.join("licenses").join("INVENTORY.txt.old.1111"),
            b"stale3",
        )
        .unwrap();

        // Unrelated files that MUST NOT be deleted
        fs::write(root.join("Zeroframe.App.exe"), b"live-app").unwrap();
        fs::write(root.join("notes.old"), b"keep1").unwrap();
        fs::write(root.join("backup.old.abc"), b"keep2").unwrap();
        fs::write(root.join(".old.1111"), b"keep3").unwrap();
        fs::write(root.join("file.old.0123"), b"keep4").unwrap();
        fs::write(root.join("file.old.1111.bak"), b"keep5").unwrap();

        // Targeted cleanup for PID 1111 removes only *.old.1111.
        cleanup_old_binaries(&root, Some(1111));
        assert!(!root.join("Zeroframe.App.exe.old.1111").exists());
        assert!(
            !root
                .join("licenses")
                .join("INVENTORY.txt.old.1111")
                .exists()
        );
        assert!(root.join("zeroframe.exe.old.2222").exists());

        // Sweeping cleanup (None) removes remaining stale *.old.<pid> (2222) while keeping unrelated files.
        cleanup_old_binaries(&root, None);
        assert!(!root.join("zeroframe.exe.old.2222").exists());

        assert!(root.join("Zeroframe.App.exe").exists());
        assert!(root.join("notes.old").exists());
        assert!(root.join("backup.old.abc").exists());
        assert!(root.join(".old.1111").exists());
        assert!(root.join("file.old.0123").exists());
        assert!(root.join("file.old.1111.bak").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_binary_pid_parser_rejects_malformed_names() {
        assert_eq!(parse_old_binary_pid("Zeroframe.App.exe.old.42"), Some(42));
        assert_eq!(parse_old_binary_pid("LICENSE.old.1"), Some(1));

        assert_eq!(parse_old_binary_pid(".old.42"), None);
        assert_eq!(parse_old_binary_pid("app.old"), None);
        assert_eq!(parse_old_binary_pid("app.old."), None);
        assert_eq!(parse_old_binary_pid("app.old.0"), None);
        assert_eq!(parse_old_binary_pid("app.old.042"), None);
        assert_eq!(parse_old_binary_pid("app.old.42a"), None);
        assert_eq!(parse_old_binary_pid("app.old.42.tmp"), None);
    }

    #[test]
    fn wait_for_pid_exit_image_allowlist_only_permits_zeroframe_app() {
        assert!(is_allowed_wait_pid_image("Zeroframe.App.exe"));
        assert!(is_allowed_wait_pid_image("zeroframe.app.exe"));
        assert!(is_allowed_wait_pid_image("zeroframe-app.exe"));
        assert!(is_allowed_wait_pid_image("ZEROFRAME-APP.EXE"));

        assert!(!is_allowed_wait_pid_image("VALORANT-Win64-Shipping.exe"));
        assert!(!is_allowed_wait_pid_image("vgc.exe"));
        assert!(!is_allowed_wait_pid_image("RiotClientServices.exe"));
        assert!(!is_allowed_wait_pid_image("cmd.exe"));
        assert!(!is_allowed_wait_pid_image("Zeroframe.App.exe.evil.exe"));
        assert!(!is_allowed_wait_pid_image(""));
    }

    #[cfg(windows)]
    #[test]
    fn toolhelp_snapshot_finds_current_process_image_passively() {
        let name = find_process_image_name(std::process::id())
            .expect("current process should be visible in Toolhelp32 snapshot");
        assert!(
            name.to_ascii_lowercase().ends_with(".exe"),
            "unexpected process image name: {name}"
        );
        // The test runner executable is not Zeroframe.App.exe.
        assert!(!is_allowed_wait_pid_image(&name));
    }

    #[test]
    fn spawn_relaunch_rejects_relative_and_traversal_paths() {
        let rel = spawn_relaunch_after_update(Path::new("Zeroframe.App.exe"), 1234);
        assert!(matches!(rel, Err(UpdateApplyError::Integrity(_))));

        let root = make_temp_dir("relaunch");
        let traversal = root.join("sub").join("..").join("Zeroframe.App.exe");
        let res = spawn_relaunch_after_update(&traversal, 1234);
        assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_replace_fallback_creates_unique_temp_syncs_and_replaces() {
        let root = make_temp_dir("fallback-copy");
        let src = root.join("src.bin");
        let dst = root.join("dst.bin");
        fs::write(&src, b"new-payload").unwrap();
        fs::write(&dst, b"old-payload").unwrap();

        copy_replace_fallback(&src, &dst).expect("copy fallback should succeed");
        assert_eq!(fs::read(&dst).unwrap(), b"new-payload");
        assert!(!src.exists(), "source should be removed after replace");
        let _ = fs::remove_dir_all(&root);
    }
}
