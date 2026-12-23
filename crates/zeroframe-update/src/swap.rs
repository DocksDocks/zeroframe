use crate::{
    MAX_UPDATE_EXE_BYTES, UpdateApplyError, atomic_replace_file, decode_sha256_hex,
    ensure_not_reparse_point, is_reparse_point_metadata, reject_reparse_points_along,
};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const WRITE_PROBE_PREFIX: &str = ".zeroframe-write-probe.";

static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Verifies that `install_dir` is a real (non-reparse) directory and, when `elevated` is `true`,
/// that it is admin-locked (owned by `SYSTEM`/`Administrators`, protected DACL, no non-admin
/// write access) so an unprivileged user cannot tamper with executables in the directory.
pub fn ensure_safe_install_dir(install_dir: &Path, elevated: bool) -> Result<(), UpdateApplyError> {
    reject_reparse_points_along(install_dir)?;
    let meta = fs::symlink_metadata(install_dir).map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5) {
            UpdateApplyError::NotWritable(format!(
                "Install directory `{}` is not accessible ({err}).",
                install_dir.display()
            ))
        } else {
            UpdateApplyError::Apply(format!(
                "Install directory `{}` is unavailable ({err}).",
                install_dir.display()
            ))
        }
    })?;
    if !meta.is_dir() || is_reparse_point_metadata(&meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Install directory `{}` must be a real directory (not a reparse point).",
            install_dir.display()
        )));
    }
    if elevated && !crate::secure_dir::is_locked_data_dir(install_dir) {
        return Err(UpdateApplyError::Integrity(format!(
            "Install directory `{}` is not admin-locked for an elevated update.",
            install_dir.display()
        )));
    }
    Ok(())
}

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

fn is_transient_move_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

fn is_cross_device_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(17)
}

struct TempCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl TempCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempCleanupGuard {
    fn drop(&mut self) {
        if self.armed && !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn open_regular_source_file(src: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let file = opts.open(src)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_reparse_point_metadata(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing non-regular source `{}`", src.display()),
        ));
    }
    Ok(file)
}

fn copy_replace_fallback(src: &Path, dst: &Path) -> io::Result<()> {
    ensure_not_reparse_point(src)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    ensure_not_reparse_point(dst)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let mut src_file = open_regular_source_file(src)?;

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
    let mut tmp_guard = TempCleanupGuard::new(tmp);

    let copy_res = (|| -> io::Result<()> {
        io::copy(&mut src_file, &mut dst_file)?;
        dst_file.sync_data()?;
        Ok(())
    })();
    drop(dst_file);
    drop(src_file);
    copy_res?;

    ensure_not_reparse_point(dst)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

    atomic_replace_file(&tmp_guard.path, dst)?;
    tmp_guard.disarm();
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

/// Atomically swaps a single staged portable executable (`staged_exe`) into `target_exe`.
///
/// 1. Rejects reparse points along `target_exe` and `staged_exe`, and checks `target_dir` writability.
/// 2. Computes `backup = <target_exe>.old.<current_pid>` in `target_dir`.
/// 3. Moves running `target_exe` -> `backup` via `MoveFileExW`.
/// 4. Moves `staged_exe` -> `target_exe` (falling back to unique temp copy + `sync_data()` +
///    atomic replace on cross-volume moves).
/// 5. On step 4 failure, rolls back `backup` -> `target_exe`.
///
/// Returns the backup path created in step 3.
pub fn apply_staged_exe(
    target_exe: &Path,
    staged_exe: &Path,
    current_pid: u32,
) -> Result<PathBuf, UpdateApplyError> {
    apply_staged_exe_with_budget(
        target_exe,
        staged_exe,
        current_pid,
        Duration::from_millis(1500),
    )
}

fn apply_staged_exe_with_budget(
    target_exe: &Path,
    staged_exe: &Path,
    current_pid: u32,
    replace_budget: Duration,
) -> Result<PathBuf, UpdateApplyError> {
    if current_pid == 0 {
        return Err(UpdateApplyError::Apply(
            "Invalid process ID (0) for update swap.".into(),
        ));
    }

    reject_reparse_points_along(target_exe)?;
    reject_reparse_points_along(staged_exe)?;

    let target_dir = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            UpdateApplyError::Apply(format!(
                "Target executable `{}` has no parent directory.",
                target_exe.display()
            ))
        })?;
    ensure_dir_writable(target_dir)?;

    let staged_meta = fs::symlink_metadata(staged_exe).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Staged executable `{}` is unavailable ({err}).",
            staged_exe.display()
        ))
    })?;
    if !staged_meta.is_file() || is_reparse_point_metadata(&staged_meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Staged executable `{}` must be a regular file (not a reparse point).",
            staged_exe.display()
        )));
    }

    let target_meta =
        fs::symlink_metadata(target_exe).map_err(|err| map_fs_error(target_exe, err))?;
    if is_reparse_point_metadata(&target_meta) {
        return Err(UpdateApplyError::Integrity(format!(
            "Refusing to replace reparse point `{}`.",
            target_exe.display()
        )));
    }
    if !target_meta.is_file() {
        return Err(UpdateApplyError::Apply(format!(
            "Cannot replace non-file entry `{}`.",
            target_exe.display()
        )));
    }

    let backup = backup_path_for(target_exe, current_pid)?;
    if let Ok(backup_meta) = fs::symlink_metadata(&backup) {
        if is_reparse_point_metadata(&backup_meta) || !backup_meta.is_file() {
            return Err(UpdateApplyError::Integrity(format!(
                "Refusing unsafe backup target `{}`.",
                backup.display()
            )));
        }
        let _ = fs::remove_file(&backup);
    }

    move_file_with_budget(target_exe, &backup, Duration::from_millis(500))
        .map_err(|err| map_fs_error(target_exe, err))?;

    if let Err(err) = move_file_with_budget(staged_exe, target_exe, replace_budget) {
        let _ = move_file_with_budget(&backup, target_exe, Duration::from_millis(1000));
        return Err(map_fs_error(target_exe, err));
    }

    if crate::secure_dir::is_process_elevated()
        && let Err(msg) = crate::secure_dir::set_exe_users_read_dacl(target_exe)
    {
        let _ = move_file_with_budget(&backup, target_exe, Duration::from_millis(1000));
        return Err(UpdateApplyError::Apply(msg));
    }

    Ok(backup)
}

/// Returns `true` when `image_name` is `Zeroframe.exe` (case-insensitive), the only
/// executable image that `wait_for_pid_exit` is allowed to synchronize against.
pub(crate) fn is_allowed_wait_pid_image(image_name: &str) -> bool {
    image_name.eq_ignore_ascii_case("Zeroframe.exe")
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
/// that `pid` is `Zeroframe.exe` before calling `OpenProcess`, ensuring no handle is ever
/// opened to an unrelated or game process (Vanguard safety).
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

/// Best-effort removal of stale `*.old.<pid>` files left in `install_dir` (depth 0 only).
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

    let Ok(dir_meta) = fs::symlink_metadata(install_dir) else {
        return;
    };
    if !dir_meta.is_dir() || is_reparse_point_metadata(&dir_meta) {
        return;
    }

    let Ok(entries) = fs::read_dir(install_dir) else {
        return;
    };
    let my_pid = std::process::id();
    let retries = if old_pid.is_some() { 10 } else { 1 };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point_metadata(&meta) || !meta.is_file() {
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

fn verify_file_sha256_and_pe64(
    file: &mut File,
    expected_hash: [u8; 32],
) -> Result<(), UpdateApplyError> {
    file.seek(SeekFrom::Start(0)).map_err(|err| {
        UpdateApplyError::Apply(format!(
            "Failed to seek updated executable for SHA-256 verification ({err})."
        ))
    })?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total_read: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to read updated executable for SHA-256 verification ({err})."
            ))
        })?;
        if n == 0 {
            break;
        }
        total_read = total_read.saturating_add(n as u64);
        if total_read > MAX_UPDATE_EXE_BYTES {
            return Err(UpdateApplyError::Integrity(
                "Updated executable exceeds maximum allowed size.".into(),
            ));
        }
        hasher.update(&buf[..n]);
    }

    let actual_hash: [u8; 32] = hasher.finalize().into();
    if actual_hash != expected_hash {
        return Err(UpdateApplyError::Integrity(
            "SHA-256 verification failed for updated executable before relaunch.".into(),
        ));
    }

    crate::winhttp::verify_pe64_amd64_file(file)
}

#[cfg(windows)]
fn verify_relaunch_exe_handle(
    exe_path: &Path,
    expected_hash: [u8; 32],
) -> Result<(PathBuf, File), UpdateApplyError> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, GetFinalPathNameByHandleW,
        OPEN_EXISTING,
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

    // Open with FILE_SHARE_READ ONLY (no write/delete sharing) and keep the handle open
    // through SHA-256 + PE64 verification AND Command::spawn() to close the TOCTOU window.
    let exe_w: Vec<u16> = exe_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let raw_file_h = unsafe {
        CreateFileW(
            PCWSTR(exe_w.as_ptr()),
            (FILE_READ_DATA | FILE_READ_ATTRIBUTES).0,
            FILE_SHARE_READ,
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
    })?;
    let mut file = unsafe { File::from_raw_handle(raw_file_h.0) };
    let file_handle = HANDLE(file.as_raw_handle());

    let mut file_info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(file_handle, &mut file_info) }.map_err(|err| {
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
    if file_info.nNumberOfLinks != 1 {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable `{}` has unexpected hard link count ({}; expected 1).",
            exe_path.display(),
            file_info.nNumberOfLinks
        )));
    }
    let file_size = ((file_info.nFileSizeHigh as u64) << 32) | (file_info.nFileSizeLow as u64);
    if file_size > MAX_UPDATE_EXE_BYTES {
        return Err(UpdateApplyError::Integrity(format!(
            "Updated executable `{}` exceeds maximum allowed size ({file_size} bytes).",
            exe_path.display()
        )));
    }
    let resolved_exe = normalize_final_win32_path(&final_path(file_handle)?);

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

    verify_file_sha256_and_pe64(&mut file, expected_hash)?;

    Ok((resolved_exe_path, file))
}

/// Spawns the newly swapped executable with `--wait-pid <current_pid>` so it can wait for
/// the old process to exit and clean up `*.old.<current_pid>` backups.
///
/// Before spawning, opens `exe_path` with `FILE_SHARE_READ` only (blocking write/delete),
/// verifies non-reparse, `nNumberOfLinks == 1`, normalized final path, streaming SHA-256
/// against `expected_sha256`, and PE64 AMD64 headers over the held handle, and keeps that
/// handle open until after `Command::spawn()` completes.
pub fn spawn_relaunch_after_update(
    exe_path: &Path,
    current_pid: u32,
    expected_sha256: &str,
) -> Result<(), UpdateApplyError> {
    let expected_hash = decode_sha256_hex(expected_sha256).ok_or_else(|| {
        UpdateApplyError::Integrity(
            "Expected SHA-256 digest for relaunch verification is malformed.".into(),
        )
    })?;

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
    let (verified_exe, held_file) = verify_relaunch_exe_handle(exe_path, expected_hash)?;
    #[cfg(not(windows))]
    let (verified_exe, held_file) = {
        let mut file = File::open(exe_path).map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Failed to open updated executable `{}` ({err}).",
                exe_path.display()
            ))
        })?;
        verify_file_sha256_and_pe64(&mut file, expected_hash)?;
        (exe_path.to_path_buf(), file)
    };

    let spawn_res = Command::new(&verified_exe)
        .arg("--wait-pid")
        .arg(current_pid.to_string())
        .spawn()
        .map(|_| ())
        .map_err(|err| {
            UpdateApplyError::Apply(format!(
                "Update was applied, but relaunching `{}` failed ({err}).",
                verified_exe.display()
            ))
        });

    drop(held_file);
    spawn_res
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
    fn swap_happy_path_replaces_exe_and_returns_backup() {
        let root = make_temp_dir("happy");
        let install = root.join("install");
        let staging = root.join("staging");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&staging).unwrap();

        let target_exe = install.join("Zeroframe.exe");
        let staged_exe = staging.join("Zeroframe-update.1.0.exe.tmp");
        fs::write(&target_exe, b"old-portable-exe").unwrap();
        fs::write(&staged_exe, b"new-portable-exe").unwrap();

        let backup = apply_staged_exe(&target_exe, &staged_exe, 4242).expect("swap should succeed");
        assert_eq!(backup, install.join("Zeroframe.exe.old.4242"));
        assert_eq!(fs::read(&target_exe).unwrap(), b"new-portable-exe");
        assert_eq!(fs::read(&backup).unwrap(), b"old-portable-exe");
        assert!(!staged_exe.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn swap_rolls_back_backup_when_staged_move_fails() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = make_temp_dir("rollback");
        let install = root.join("install");
        let staging = root.join("staging");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&staging).unwrap();

        let target_exe = install.join("Zeroframe.exe");
        let staged_exe = staging.join("Zeroframe-update.1.0.exe.tmp");
        fs::write(&target_exe, b"v1-exe").unwrap();
        fs::write(&staged_exe, b"v2-exe").unwrap();

        // Hold an exclusive handle (share_mode = 0) on staged_exe so MoveFileExW fails with
        // ERROR_SHARING_VIOLATION after target_exe has already been moved to its backup path.
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&staged_exe)
            .unwrap();

        let res =
            apply_staged_exe_with_budget(&target_exe, &staged_exe, 9999, Duration::from_millis(50));
        drop(lock);

        assert!(matches!(res, Err(UpdateApplyError::Apply(_))));
        assert_eq!(fs::read(&target_exe).unwrap(), b"v1-exe");
        assert!(!install.join("Zeroframe.exe.old.9999").exists());
        assert_eq!(fs::read(&staged_exe).unwrap(), b"v2-exe");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_old_binaries_validates_pattern_at_depth_zero_and_ignores_unrelated() {
        let root = make_temp_dir("cleanup");
        fs::create_dir_all(root.join("subdir")).unwrap();

        // Valid stale backups at depth 0
        fs::write(root.join("Zeroframe.exe.old.1111"), b"stale1").unwrap();
        fs::write(root.join("Zeroframe.exe.old.2222"), b"stale2").unwrap();

        // Subdirectory entry MUST NOT be touched (depth 0 only)
        fs::write(root.join("subdir").join("nested.old.1111"), b"keep-nested").unwrap();

        // Unrelated files that MUST NOT be deleted
        fs::write(root.join("Zeroframe.exe"), b"live-exe").unwrap();
        fs::write(root.join("notes.old"), b"keep1").unwrap();
        fs::write(root.join("backup.old.abc"), b"keep2").unwrap();
        fs::write(root.join(".old.1111"), b"keep3").unwrap();
        fs::write(root.join("file.old.0123"), b"keep4").unwrap();
        fs::write(root.join("file.old.1111.bak"), b"keep5").unwrap();

        // Targeted cleanup for PID 1111 removes only depth-0 *.old.1111.
        cleanup_old_binaries(&root, Some(1111));
        assert!(!root.join("Zeroframe.exe.old.1111").exists());
        assert!(root.join("Zeroframe.exe.old.2222").exists());
        assert!(root.join("subdir").join("nested.old.1111").exists());

        // Sweeping cleanup (None) removes remaining depth-0 stale *.old.<pid> (2222) while keeping unrelated files and subdirs.
        cleanup_old_binaries(&root, None);
        assert!(!root.join("Zeroframe.exe.old.2222").exists());
        assert!(root.join("subdir").join("nested.old.1111").exists());

        assert!(root.join("Zeroframe.exe").exists());
        assert!(root.join("notes.old").exists());
        assert!(root.join("backup.old.abc").exists());
        assert!(root.join(".old.1111").exists());
        assert!(root.join("file.old.0123").exists());
        assert!(root.join("file.old.1111.bak").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_binary_pid_parser_rejects_malformed_names() {
        assert_eq!(parse_old_binary_pid("Zeroframe.exe.old.42"), Some(42));
        assert_eq!(parse_old_binary_pid("Zeroframe.exe.old.1"), Some(1));

        assert_eq!(parse_old_binary_pid(".old.42"), None);
        assert_eq!(parse_old_binary_pid("app.old"), None);
        assert_eq!(parse_old_binary_pid("app.old."), None);
        assert_eq!(parse_old_binary_pid("app.old.0"), None);
        assert_eq!(parse_old_binary_pid("app.old.042"), None);
        assert_eq!(parse_old_binary_pid("app.old.42a"), None);
        assert_eq!(parse_old_binary_pid("app.old.42.tmp"), None);
    }

    #[test]
    fn wait_for_pid_exit_image_allowlist_only_permits_zeroframe_exe() {
        assert!(is_allowed_wait_pid_image("Zeroframe.exe"));
        assert!(is_allowed_wait_pid_image("zeroframe.exe"));
        assert!(is_allowed_wait_pid_image("ZEROFRAME.EXE"));

        assert!(!is_allowed_wait_pid_image("Zeroframe.App.exe"));
        assert!(!is_allowed_wait_pid_image("zeroframe-app.exe"));
        assert!(!is_allowed_wait_pid_image("VALORANT-Win64-Shipping.exe"));
        assert!(!is_allowed_wait_pid_image("vgc.exe"));
        assert!(!is_allowed_wait_pid_image("RiotClientServices.exe"));
        assert!(!is_allowed_wait_pid_image("cmd.exe"));
        assert!(!is_allowed_wait_pid_image("Zeroframe.exe.evil.exe"));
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
        // The test runner executable is not Zeroframe.exe.
        assert!(!is_allowed_wait_pid_image(&name));
    }

    fn make_minimal_pe64_amd64() -> Vec<u8> {
        let mut bytes = vec![0u8; 256];
        // DOS header magic "MZ"
        bytes[0] = 0x4D;
        bytes[1] = 0x5A;
        // e_lfanew = 0x80
        bytes[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        // PE\0\0 signature
        bytes[0x80..0x84].copy_from_slice(&[0x50, 0x45, 0x00, 0x00]);
        // COFF Machine = AMD64 (0x8664)
        bytes[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        // Optional header magic = PE32+ (0x020B)
        bytes[0x98..0x9A].copy_from_slice(&0x020Bu16.to_le_bytes());
        bytes
    }

    fn sha256_hex(data: &[u8]) -> String {
        let digest = Sha256::digest(data);
        let mut out = String::with_capacity(64);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    #[test]
    fn spawn_relaunch_rejects_relative_and_traversal_paths() {
        let dummy_sha = "0".repeat(64);
        let rel = spawn_relaunch_after_update(Path::new("Zeroframe.exe"), 1234, &dummy_sha);
        assert!(matches!(rel, Err(UpdateApplyError::Integrity(_))));

        let root = make_temp_dir("relaunch");
        let traversal = root.join("sub").join("..").join("Zeroframe.exe");
        let res = spawn_relaunch_after_update(&traversal, 1234, &dummy_sha);
        assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn spawn_relaunch_rejects_wrong_or_malformed_sha256_and_invalid_pe() {
        let root = make_temp_dir("relaunch-sha");
        let exe = root.join("Zeroframe.exe");
        let pe = make_minimal_pe64_amd64();
        fs::write(&exe, &pe).unwrap();

        // Malformed SHA-256 rejected.
        let malformed = spawn_relaunch_after_update(&exe, 1234, "not-a-sha256");
        assert!(matches!(malformed, Err(UpdateApplyError::Integrity(_))));

        // Wrong 64-hex SHA-256 rejected (does not spawn!).
        let wrong_sha = "f".repeat(64);
        let wrong = spawn_relaunch_after_update(&exe, 1234, &wrong_sha);
        assert!(matches!(wrong, Err(UpdateApplyError::Integrity(_))));

        // Matching SHA-256 on non-PE64 file rejected.
        let bad_exe = root.join("Bad.exe");
        let bad_bytes = b"not-a-pe-executable-payload";
        fs::write(&bad_exe, bad_bytes).unwrap();
        let bad_sha = sha256_hex(bad_bytes);
        let bad_res = spawn_relaunch_after_update(&bad_exe, 1234, &bad_sha);
        assert!(matches!(bad_res, Err(UpdateApplyError::Integrity(_))));

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn verify_relaunch_exe_handle_blocks_writes_and_rejects_hardlinks() {
        let root = make_temp_dir("relaunch-handle");
        let exe = root.join("Zeroframe.exe");
        let pe = make_minimal_pe64_amd64();
        fs::write(&exe, &pe).unwrap();
        let expected = decode_sha256_hex(&sha256_hex(&pe)).unwrap();

        let (resolved, held_file) =
            verify_relaunch_exe_handle(&exe, expected).expect("valid PE64 + SHA-256 should pass");
        assert!(
            resolved
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Zeroframe.exe"))
        );

        // While held_file is open with FILE_SHARE_READ only, concurrent write/rename MUST fail.
        let write_err = OpenOptions::new()
            .write(true)
            .open(&exe)
            .expect_err("write must fail while relaunch handle is held");
        assert_eq!(write_err.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION

        let rename_err = fs::rename(&exe, root.join("hijacked.exe"))
            .expect_err("rename must fail while relaunch handle is held");
        assert_eq!(rename_err.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION

        // Read-only sharing MUST still succeed (allowing CreateProcessW to map the image).
        let reader = File::open(&exe).expect("read share must remain open");
        drop(reader);
        drop(held_file);

        // Creating a hardlink raises nNumberOfLinks to 2 and MUST be rejected.
        let alias = root.join("alias.exe");
        fs::hard_link(&exe, &alias).expect("hard_link should succeed in temp dir");
        let hardlink_res = verify_relaunch_exe_handle(&exe, expected);
        assert!(matches!(hardlink_res, Err(UpdateApplyError::Integrity(_))));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_safe_install_dir_checks_lock_when_elevated() {
        let root = make_temp_dir("safe-install-dir");
        ensure_safe_install_dir(&root, false).expect("unelevated accepts real directory");

        #[cfg(windows)]
        {
            // Standard temp dir is not admin-locked, so elevated=true must reject it.
            let res = ensure_safe_install_dir(&root, true);
            assert!(matches!(res, Err(UpdateApplyError::Integrity(_))));
        }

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

    #[cfg(windows)]
    #[test]
    fn copy_replace_fallback_cleans_temp_file_on_failure() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = make_temp_dir("fallback-cleanup");
        let src = root.join("src.bin");
        let dst = root.join("dst.bin");
        fs::write(&src, b"new-payload").unwrap();
        fs::write(&dst, b"old-payload").unwrap();

        // Hold an exclusive handle on dst so atomic_replace_file fails.
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&dst)
            .unwrap();
        let res = copy_replace_fallback(&src, &dst);
        drop(lock);

        assert!(res.is_err());
        // No leftover .zeroframe-stage-copy.*.tmp files should remain.
        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
        assert_eq!(fs::read(&dst).unwrap(), b"old-payload");

        let _ = fs::remove_dir_all(&root);
    }
}
