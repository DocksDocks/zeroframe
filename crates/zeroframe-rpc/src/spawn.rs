//! Trusted sibling `zeroframe.exe` resolution and Win32 child process spawning.
//!
//! Security guarantees on Windows:
//! - Never searches `PATH` or the current working directory.
//! - Primary path is strictly `<current_exe_dir>\zeroframe.exe`.
//! - Debug-only fallback to the repository's `Zeroframe.Cli` build output is permitted ONLY when
//!   `cfg!(debug_assertions)` is true AND the current process is NOT elevated.
//! - Rejects `FILE_ATTRIBUTE_REPARSE_POINT` on every directory component and on the target binary.
//! - Verifies via `GetFinalPathNameByHandleW` that the target binary's kernel-resolved parent
//!   directory matches the expected canonical parent directory.
//! - Spawns with `CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT`, restricting inherited handles
//!   strictly to the 3 child stdio pipe ends (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`) and attaching
//!   the child atomically to a `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object
//!   (`PROC_THREAD_ATTRIBUTE_JOB_LIST`).

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// Errors raised while resolving, validating, or spawning the `zeroframe.exe` host process.
#[derive(Debug)]
pub enum SpawnError {
    Io(io::Error),
    Win32(String),
    NotFound(String),
    UntrustedPath(String),
    InvalidPath(String),
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Win32(msg)
            | Self::NotFound(msg)
            | Self::UntrustedPath(msg)
            | Self::InvalidPath(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SpawnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for SpawnError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Quotes a single argument according to Windows `CommandLineToArgvW` / CRT parsing rules.
pub fn quote_win32_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .bytes()
            .any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'"'));
    if !needs_quotes {
        return arg.to_owned();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Formats an exact Windows command line `"<exe>" <args...>`.
pub fn build_command_line(exe: &Path, args: &[&str]) -> String {
    let exe_str = exe.to_string_lossy();
    let mut cmd = String::with_capacity(exe_str.len() + 32);
    // Always quote the executable path so spaces and metacharacters are unambiguous.
    cmd.push('"');
    cmd.push_str(&exe_str);
    cmd.push('"');
    for arg in args {
        cmd.push(' ');
        cmd.push_str(&quote_win32_arg(arg));
    }
    cmd
}

/// Normalizes a `GetFinalPathNameByHandleW` path by stripping `\\?\` / `\\?\UNC\` prefixes
/// and trailing directory separators (while preserving drive roots like `C:\`).
pub fn normalize_win32_path(raw: &str) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    };

    // Preserve root paths like `C:\`.
    if stripped.len() == 3 && stripped.as_bytes()[1] == b':' && stripped.ends_with('\\') {
        return stripped;
    }
    stripped.trim_end_matches('\\').to_owned()
}

/// Returns `true` when an environment variable name must be stripped before spawning an
/// elevated `.NET` host process.
pub(crate) fn is_stripped_elevated_env_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "DOTNET_STARTUP_HOOKS"
            | "DOTNET_ADDITIONAL_DEPS"
            | "DOTNET_SHARED_STORE"
            | "DOTNET_DIAGNOSTICPORTS"
            | "DOTNET_ENABLEDIAGNOSTICS"
    ) || upper.starts_with("DOTNET_ROLL_FORWARD")
        || upper.starts_with("CORECLR_")
        || upper.starts_with("COR_")
        || upper.starts_with("COMPLUS_")
}

/// Builds a sanitized list of `(key, value)` environment pairs for an elevated child host process.
///
/// Strips CLR/DOTNET injection and diagnostics variables, enforces `DOTNET_EnableDiagnostics=0`,
/// preserves `DOTNET_ROOT`, `DOTNET_ROOT_X64`, `DOTNET_HOST_TRACE*` (validating
/// `DOTNET_HOST_TRACEFILE` with `validate_tracefile`), and sorts keys case-insensitively as
/// required for Windows `CREATE_UNICODE_ENVIRONMENT` blocks.
pub(crate) fn sanitize_elevated_env_vars<I, F>(
    vars: I,
    mut validate_tracefile: F,
) -> Result<Vec<(OsString, OsString)>, SpawnError>
where
    I: IntoIterator<Item = (OsString, OsString)>,
    F: FnMut(&Path) -> Result<(), SpawnError>,
{
    let mut kept = Vec::new();
    for (k, v) in vars {
        let k_lossy = k.to_string_lossy();
        if k_lossy.is_empty() || k_lossy.contains('=') || k_lossy.contains('\0') {
            continue;
        }
        if v.to_string_lossy().contains('\0') {
            continue;
        }
        if is_stripped_elevated_env_var(&k_lossy) {
            continue;
        }
        if k_lossy.eq_ignore_ascii_case("DOTNET_HOST_TRACEFILE") && !v.is_empty() {
            validate_tracefile(Path::new(&v))?;
        }
        kept.push((k, v));
    }
    kept.push((
        OsString::from("DOTNET_EnableDiagnostics"),
        OsString::from("0"),
    ));
    kept.sort_by(|(a, _), (b, _)| {
        a.to_string_lossy()
            .to_ascii_uppercase()
            .cmp(&b.to_string_lossy().to_ascii_uppercase())
    });
    Ok(kept)
}

/// Encodes `(key, value)` environment pairs into a double-NUL-terminated UTF-16 block for
/// Windows `CreateProcessW` with `CREATE_UNICODE_ENVIRONMENT`.
#[cfg(any(windows, test))]
pub(crate) fn encode_unicode_env_block(vars: &[(OsString, OsString)]) -> Vec<u16> {
    #[cfg(windows)]
    fn push_os(out: &mut Vec<u16>, s: &OsStr) {
        use std::os::windows::ffi::OsStrExt;
        out.extend(s.encode_wide());
    }
    #[cfg(not(windows))]
    fn push_os(out: &mut Vec<u16>, s: &OsStr) {
        out.extend(s.to_string_lossy().encode_utf16());
    }

    let mut block = Vec::new();
    for (k, v) in vars {
        push_os(&mut block, k);
        block.push(b'=' as u16);
        push_os(&mut block, v);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr::null_mut;

    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Security::{
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileAttributesW, GetFileInformationByHandle,
        GetFinalPathNameByHandleW, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
    };
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
        GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };
    use windows::core::{BOOL, PCWSTR, PWSTR};

    const DEBUG_CLI_RELATIVE_PATHS: &[&str] = &[
        r"src\Zeroframe.Cli\bin\Debug\net10.0-windows\win-x64\zeroframe.exe",
        r"src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe",
    ];

    /// RAII wrapper around a Win32 kernel `HANDLE`.
    pub(crate) struct OwnedWinHandle(HANDLE);

    // SAFETY: Win32 kernel object handles (process, job, token, file, pipe) are process-wide
    // values safe to transfer across threads.
    unsafe impl Send for OwnedWinHandle {}

    impl OwnedWinHandle {
        fn new(handle: HANDLE) -> Result<Self, SpawnError> {
            if handle.is_invalid() {
                return Err(SpawnError::Win32("received invalid Win32 handle".into()));
            }
            Ok(Self(handle))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }

        fn into_raw(self) -> HANDLE {
            let h = self.0;
            std::mem::forget(self);
            h
        }
    }

    impl Drop for OwnedWinHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// RAII wrapper for a `PROC_THREAD_ATTRIBUTE_LIST` allocation.
    struct ProcThreadAttrList {
        _backing: Vec<u64>,
        ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
        initialized: bool,
    }

    impl ProcThreadAttrList {
        fn new(attr_count: u32) -> Result<Self, SpawnError> {
            let mut size: usize = 0;
            unsafe {
                let _ = InitializeProcThreadAttributeList(None, attr_count, None, &mut size);
            }
            if size == 0 {
                return Err(SpawnError::Io(io::Error::last_os_error()));
            }
            let words = size.div_ceil(size_of::<u64>());
            let mut backing = vec![0u64; words];
            let ptr = LPPROC_THREAD_ATTRIBUTE_LIST(backing.as_mut_ptr().cast::<c_void>());
            unsafe {
                InitializeProcThreadAttributeList(Some(ptr), attr_count, None, &mut size).map_err(
                    |e| SpawnError::Win32(format!("InitializeProcThreadAttributeList: {e}")),
                )?;
            }
            Ok(Self {
                _backing: backing,
                ptr,
                initialized: true,
            })
        }

        fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.ptr
        }
    }

    impl Drop for ProcThreadAttrList {
        fn drop(&mut self) {
            if self.initialized {
                unsafe {
                    DeleteProcThreadAttributeList(self.ptr);
                }
            }
        }
    }

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn path_wide(path: &Path) -> Vec<u16> {
        to_wide_null(path.as_os_str())
    }

    /// Returns whether the current process token is elevated.
    ///
    /// Fails closed (`true`) if the token cannot be queried so privileged fallbacks are never
    /// mistakenly enabled.
    pub fn is_elevated() -> bool {
        is_elevated_checked().unwrap_or(true)
    }

    /// Queries the current process token for `TokenElevation`.
    pub fn is_elevated_checked() -> Result<bool, SpawnError> {
        let mut raw_token = HANDLE::default();
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token)
                .map_err(|e| SpawnError::Win32(format!("OpenProcessToken: {e}")))?;
        }
        let token = OwnedWinHandle::new(raw_token)?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len: u32 = 0;
        unsafe {
            GetTokenInformation(
                token.raw(),
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .map_err(|e| SpawnError::Win32(format!("GetTokenInformation(TokenElevation): {e}")))?;
        }
        Ok(elevation.TokenIsElevated != 0)
    }

    /// Resolves and validates the trusted `zeroframe.exe` host binary path for the running exe.
    pub fn resolve_host_exe() -> Result<PathBuf, SpawnError> {
        let (path, _pinned) = resolve_host_exe_locked()?;
        Ok(path)
    }

    fn resolve_host_exe_locked() -> Result<(PathBuf, OwnedWinHandle), SpawnError> {
        let current_exe = std::env::current_exe()?;
        let debug_fallback_allowed = cfg!(debug_assertions) && !is_elevated();
        resolve_host_exe_from_locked(&current_exe, debug_fallback_allowed)
    }

    /// Resolves and validates `zeroframe.exe` relative to `current_exe`.
    ///
    /// Never searches `PATH` or CWD. When `debug_fallback_allowed` is false (Release or elevated),
    /// only `<current_exe_dir>\zeroframe.exe` is permitted.
    pub fn resolve_host_exe_from(
        current_exe: &Path,
        debug_fallback_allowed: bool,
    ) -> Result<PathBuf, SpawnError> {
        let (path, _pinned) = resolve_host_exe_from_locked(current_exe, debug_fallback_allowed)?;
        Ok(path)
    }

    fn resolve_host_exe_from_locked(
        current_exe: &Path,
        debug_fallback_allowed: bool,
    ) -> Result<(PathBuf, OwnedWinHandle), SpawnError> {
        let parent = current_exe.parent().ok_or_else(|| {
            SpawnError::InvalidPath(format!(
                "executable path has no parent directory: {}",
                current_exe.display()
            ))
        })?;
        let sibling = parent.join("zeroframe.exe");

        // If a sibling entry exists at all (even a reparse point), validate it strictly and never
        // fall through to a fallback path.
        let sibling_attrs = unsafe { GetFileAttributesW(PCWSTR(path_wide(&sibling).as_ptr())) };
        if sibling_attrs != INVALID_FILE_ATTRIBUTES {
            return validate_trusted_exe_locked(&sibling, parent);
        }

        if debug_fallback_allowed {
            for ancestor in parent.ancestors() {
                for rel in DEBUG_CLI_RELATIVE_PATHS {
                    let candidate = ancestor.join(rel);
                    let attrs =
                        unsafe { GetFileAttributesW(PCWSTR(path_wide(&candidate).as_ptr())) };
                    if attrs != INVALID_FILE_ATTRIBUTES {
                        let candidate_parent = candidate.parent().ok_or_else(|| {
                            SpawnError::InvalidPath(format!(
                                "candidate path has no parent: {}",
                                candidate.display()
                            ))
                        })?;
                        return validate_trusted_exe_locked(&candidate, candidate_parent);
                    }
                }
            }
        }

        Err(SpawnError::NotFound(format!(
            "trusted host binary not found at {}",
            sibling.display()
        )))
    }

    /// Walks every component of `path`, rejecting `.`/`..`, missing entries (unless
    /// `allow_missing_tail` is true for trace files that do not yet exist), and any
    /// `FILE_ATTRIBUTE_REPARSE_POINT`.
    fn walk_reject_reparse_points(
        path: &Path,
        allow_missing: bool,
    ) -> Result<Option<u32>, SpawnError> {
        let mut cumulative = PathBuf::new();
        let mut saw_normal = false;
        let mut last_attrs: Option<u32> = None;

        for comp in path.components() {
            match comp {
                Component::Prefix(_) | Component::RootDir => {
                    cumulative.push(comp.as_os_str());
                }
                Component::Normal(part) => {
                    cumulative.push(part);
                    saw_normal = true;
                    let wide = path_wide(&cumulative);
                    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
                    if attrs == INVALID_FILE_ATTRIBUTES {
                        let err = io::Error::last_os_error();
                        if allow_missing && err.kind() == io::ErrorKind::NotFound {
                            last_attrs = None;
                            continue;
                        }
                        return Err(SpawnError::NotFound(format!(
                            "cannot inspect {}: {err}",
                            cumulative.display()
                        )));
                    }
                    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                        return Err(SpawnError::UntrustedPath(format!(
                            "reparse point rejected at {}",
                            cumulative.display()
                        )));
                    }
                    last_attrs = Some(attrs);
                }
                Component::CurDir | Component::ParentDir => {
                    return Err(SpawnError::UntrustedPath(format!(
                        "non-canonical path component rejected in {}",
                        path.display()
                    )));
                }
            }
        }

        if !saw_normal && !allow_missing {
            return Err(SpawnError::InvalidPath(format!(
                "invalid path: {}",
                path.display()
            )));
        }
        Ok(last_attrs)
    }

    /// Validates a `DOTNET_HOST_TRACEFILE` path, rejecting `.`/`..` and any reparse point along
    /// existing path components (the target trace file itself may not exist yet).
    pub(crate) fn validate_tracefile_path(path: &Path) -> Result<(), SpawnError> {
        walk_reject_reparse_points(path, true)?;
        Ok(())
    }

    /// Validates that `exe_path` is an absolute path inside `expected_parent` with no reparse
    /// points on any directory component (of either `exe_path` or `expected_parent`) or on the
    /// file itself, and that `GetFinalPathNameByHandleW` resolves its parent directory to the
    /// canonical `expected_parent`.
    pub fn validate_trusted_exe(
        exe_path: &Path,
        expected_parent: &Path,
    ) -> Result<PathBuf, SpawnError> {
        let (path, _pinned) = validate_trusted_exe_locked(exe_path, expected_parent)?;
        Ok(path)
    }

    /// Validates `exe_path` inside `expected_parent` and returns the canonical path along with a
    /// read-only pinned handle (`FILE_READ_DATA | FILE_READ_ATTRIBUTES`, `FILE_SHARE_READ`) so the
    /// verified binary cannot be swapped or overwritten before `CreateProcessW` loads it.
    fn validate_trusted_exe_locked(
        exe_path: &Path,
        expected_parent: &Path,
    ) -> Result<(PathBuf, OwnedWinHandle), SpawnError> {
        if !exe_path.is_absolute() || !expected_parent.is_absolute() {
            return Err(SpawnError::InvalidPath(format!(
                "host and parent paths must be absolute: {} / {}",
                exe_path.display(),
                expected_parent.display()
            )));
        }

        // Pre-reject `.` / `..` in both paths before touching the filesystem so non-existent
        // traversal paths always return UntrustedPath rather than NotFound.
        for (label, path) in [("host", exe_path), ("parent", expected_parent)] {
            if path
                .components()
                .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
            {
                return Err(SpawnError::UntrustedPath(format!(
                    "non-canonical path component rejected in {label} path {}",
                    path.display()
                )));
            }
        }

        // Walk every component of expected_parent AND exe_path, rejecting any reparse point.
        if expected_parent
            .components()
            .any(|c| matches!(c, Component::Normal(_)))
        {
            let parent_attrs =
                walk_reject_reparse_points(expected_parent, false)?.ok_or_else(|| {
                    SpawnError::InvalidPath(format!(
                        "invalid parent path: {}",
                        expected_parent.display()
                    ))
                })?;
            if (parent_attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
                return Err(SpawnError::UntrustedPath(format!(
                    "expected parent directory, found non-directory: {}",
                    expected_parent.display()
                )));
            }
        }

        let last_attrs = walk_reject_reparse_points(exe_path, false)?.ok_or_else(|| {
            SpawnError::InvalidPath(format!(
                "invalid host executable path: {}",
                exe_path.display()
            ))
        })?;
        if (last_attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0 {
            return Err(SpawnError::UntrustedPath(format!(
                "expected executable file, found directory: {}",
                exe_path.display()
            )));
        }

        // Open the target executable with FILE_READ_DATA | FILE_READ_ATTRIBUTES and
        // FILE_SHARE_READ only (no write/delete sharing) and FILE_FLAG_OPEN_REPARSE_POINT,
        // verify it via GetFileInformationByHandle + GetFinalPathNameByHandleW on THIS handle,
        // and keep this handle open across CreateProcessW to close the TOCTOU window.
        let exe_wide = path_wide(exe_path);
        let file_handle = OwnedWinHandle::new(unsafe {
            CreateFileW(
                PCWSTR(exe_wide.as_ptr()),
                (FILE_READ_DATA | FILE_READ_ATTRIBUTES).0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .map_err(|e| SpawnError::Win32(format!("CreateFileW({}): {e}", exe_path.display())))?
        })?;

        let mut file_info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(file_handle.raw(), &mut file_info) }.map_err(|e| {
            SpawnError::Win32(format!(
                "GetFileInformationByHandle({}): {e}",
                exe_path.display()
            ))
        })?;
        if (file_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
            || (file_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return Err(SpawnError::UntrustedPath(format!(
                "host binary handle is a directory or reparse point: {}",
                exe_path.display()
            )));
        }
        let final_exe_raw = final_path_by_handle(file_handle.raw())?;
        let final_exe = normalize_win32_path(&final_exe_raw);

        // Open the expected parent directory and verify it is a real directory (not reparse point).
        let parent_wide = path_wide(expected_parent);
        let dir_handle = OwnedWinHandle::new(unsafe {
            CreateFileW(
                PCWSTR(parent_wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .map_err(|e| {
                SpawnError::Win32(format!("CreateFileW({}): {e}", expected_parent.display()))
            })?
        })?;
        let mut dir_info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(dir_handle.raw(), &mut dir_info) }.map_err(|e| {
            SpawnError::Win32(format!(
                "GetFileInformationByHandle({}): {e}",
                expected_parent.display()
            ))
        })?;
        if (dir_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0
            || (dir_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return Err(SpawnError::UntrustedPath(format!(
                "expected parent is not a real directory: {}",
                expected_parent.display()
            )));
        }
        let final_expected_parent_raw = final_path_by_handle(dir_handle.raw())?;
        let final_expected_parent = normalize_win32_path(&final_expected_parent_raw);

        let final_exe_path = PathBuf::from(&final_exe);
        let final_exe_parent = final_exe_path
            .parent()
            .map(|p| normalize_win32_path(&p.to_string_lossy()))
            .ok_or_else(|| {
                SpawnError::UntrustedPath(format!("resolved host path has no parent: {final_exe}"))
            })?;

        if final_exe_parent.to_lowercase() != final_expected_parent.to_lowercase() {
            return Err(SpawnError::UntrustedPath(format!(
                "host binary resolved outside expected directory: got `{final_exe_parent}`, expected `{final_expected_parent}`"
            )));
        }

        let expected_name = exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_lowercase);
        let actual_name = final_exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_lowercase);
        if expected_name.is_none() || expected_name != actual_name {
            return Err(SpawnError::UntrustedPath(format!(
                "host binary name mismatch after resolution: {final_exe}"
            )));
        }

        Ok((final_exe_path, file_handle))
    }

    fn final_path_by_handle(handle: HANDLE) -> Result<String, SpawnError> {
        let mut buf = vec![0u16; 260];
        loop {
            let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, FILE_NAME_NORMALIZED) };
            if len == 0 {
                return Err(SpawnError::Io(io::Error::last_os_error()));
            }
            let len = len as usize;
            if len < buf.len() {
                return Ok(String::from_utf16_lossy(&buf[..len]));
            }
            buf.resize(len + 1, 0);
        }
    }

    fn create_pipe_pair(
        child_is_read_end: bool,
    ) -> Result<(OwnedWinHandle, OwnedWinHandle), SpawnError> {
        // Create both ends non-inheritable by default to eliminate any inheritance race window.
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: BOOL(0),
        };
        let mut read_h = HANDLE::default();
        let mut write_h = HANDLE::default();
        unsafe {
            CreatePipe(&mut read_h, &mut write_h, Some(&sa), 0)
                .map_err(|e| SpawnError::Win32(format!("CreatePipe: {e}")))?;
        }
        let read_owned = OwnedWinHandle::new(read_h)?;
        let write_owned = OwnedWinHandle::new(write_h)?;

        // Mark strictly the child's end inheritable.
        let child_handle = if child_is_read_end {
            read_owned.raw()
        } else {
            write_owned.raw()
        };
        unsafe {
            SetHandleInformation(child_handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)
                .map_err(|e| SpawnError::Win32(format!("SetHandleInformation: {e}")))?;
        }

        Ok((read_owned, write_owned))
    }

    /// A spawned child host process with its stdio pipes and owning Job Object.
    pub struct SpawnedHost {
        stdin: Option<File>,
        stdout: Option<File>,
        stderr: Option<File>,
        process: OwnedWinHandle,
        _job: OwnedWinHandle,
        pid: u32,
        exe_path: PathBuf,
    }

    impl SpawnedHost {
        pub fn pid(&self) -> u32 {
            self.pid
        }

        pub fn exe_path(&self) -> &Path {
            &self.exe_path
        }

        pub fn take_stdin(&mut self) -> Option<File> {
            self.stdin.take()
        }

        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }

        /// Closes the parent write end of the child's stdin pipe to trigger graceful shutdown.
        pub fn close_stdin(&mut self) {
            self.stdin = None;
        }

        /// Waits for the child process to exit up to `timeout`.
        /// Returns `Ok(Some(exit_code))` if exited, `Ok(None)` on timeout.
        pub fn wait_timeout(&self, timeout: Duration) -> Result<Option<u32>, SpawnError> {
            let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
            let wait = unsafe { WaitForSingleObject(self.process.raw(), ms) };
            if wait == WAIT_OBJECT_0 {
                let mut code: u32 = 0;
                unsafe {
                    GetExitCodeProcess(self.process.raw(), &mut code)
                        .map_err(|e| SpawnError::Win32(format!("GetExitCodeProcess: {e}")))?;
                }
                Ok(Some(code))
            } else if wait == WAIT_TIMEOUT {
                Ok(None)
            } else {
                Err(SpawnError::Io(io::Error::last_os_error()))
            }
        }

        /// Forcefully terminates the child process.
        pub fn kill(&self) -> Result<(), SpawnError> {
            unsafe {
                TerminateProcess(self.process.raw(), 1)
                    .map_err(|e| SpawnError::Win32(format!("TerminateProcess: {e}")))
            }
        }
    }

    /// Resolves and spawns the trusted sibling `zeroframe.exe host --stdio`, holding the
    /// verified binary handle open across `CreateProcessW` to prevent TOCTOU swaps.
    pub fn spawn_trusted_host() -> Result<SpawnedHost, SpawnError> {
        let (exe, pinned_exe) = resolve_host_exe_locked()?;
        spawn_host_exe_with_pin(&exe, &["host", "--stdio"], Some(pinned_exe))
    }

    /// Spawns `exe_path` with `args` using `CreateProcessW`, explicit handle inheritance list,
    /// and atomic `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object assignment.
    ///
    /// When the current process is elevated, passes a sanitized Unicode environment block
    /// (`CREATE_UNICODE_ENVIRONMENT`) stripping CLR/DOTNET injection variables and forcing
    /// `DOTNET_EnableDiagnostics=0`, while preserving `DOTNET_ROOT`, `DOTNET_ROOT_X64`, and
    /// `DOTNET_HOST_TRACE*` (rejecting reparse points along `DOTNET_HOST_TRACEFILE`).
    pub fn spawn_host_exe(exe_path: &Path, args: &[&str]) -> Result<SpawnedHost, SpawnError> {
        let parent = exe_path.parent().ok_or_else(|| {
            SpawnError::InvalidPath(format!(
                "executable path has no parent directory: {}",
                exe_path.display()
            ))
        })?;
        let (verified_exe, pinned_exe) = validate_trusted_exe_locked(exe_path, parent)?;
        spawn_host_exe_with_pin(&verified_exe, args, Some(pinned_exe))
    }

    fn spawn_host_exe_with_pin(
        exe_path: &Path,
        args: &[&str],
        _pinned_exe: Option<OwnedWinHandle>,
    ) -> Result<SpawnedHost, SpawnError> {
        let sanitized_env_block = if is_elevated() {
            let vars = sanitize_elevated_env_vars(std::env::vars_os(), validate_tracefile_path)?;
            Some(encode_unicode_env_block(&vars))
        } else {
            None
        };

        let (child_stdin_read, parent_stdin_write) = create_pipe_pair(true)?;
        let (parent_stdout_read, child_stdout_write) = create_pipe_pair(false)?;
        let (parent_stderr_read, child_stderr_write) = create_pipe_pair(false)?;

        let job = OwnedWinHandle::new(unsafe {
            CreateJobObjectW(None, PCWSTR::null())
                .map_err(|e| SpawnError::Win32(format!("CreateJobObjectW: {e}")))?
        })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|e| SpawnError::Win32(format!("SetInformationJobObject: {e}")))?;
        }

        let attr_list = ProcThreadAttrList::new(2)?;
        // Keep attribute arrays pinned on stack until after CreateProcessW returns and attr_list drops.
        let inherit_handles = [
            child_stdin_read.raw(),
            child_stdout_write.raw(),
            child_stderr_write.raw(),
        ];
        let job_handles = [job.raw()];

        unsafe {
            UpdateProcThreadAttribute(
                attr_list.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(inherit_handles.as_ptr().cast::<c_void>()),
                size_of_val(&inherit_handles),
                None,
                None,
            )
            .map_err(|e| {
                SpawnError::Win32(format!(
                    "UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_HANDLE_LIST): {e}"
                ))
            })?;

            UpdateProcThreadAttribute(
                attr_list.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                Some(job_handles.as_ptr().cast::<c_void>()),
                size_of_val(&job_handles),
                None,
                None,
            )
            .map_err(|e| {
                SpawnError::Win32(format!(
                    "UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_JOB_LIST): {e}"
                ))
            })?;
        }

        let startup_info = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: child_stdin_read.raw(),
                hStdOutput: child_stdout_write.raw(),
                hStdError: child_stderr_write.raw(),
                ..STARTUPINFOW::default()
            },
            lpAttributeList: attr_list.as_ptr(),
        };

        let exe_wide = path_wide(exe_path);
        let cmd_str = build_command_line(exe_path, args);
        let mut cmd_wide: Vec<u16> = cmd_str.encode_utf16().chain(std::iter::once(0)).collect();
        let mut proc_info = PROCESS_INFORMATION::default();
        let mut creation_flags = CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
        let env_ptr = if let Some(ref block) = sanitized_env_block {
            creation_flags |= CREATE_UNICODE_ENVIRONMENT;
            Some(block.as_ptr().cast::<c_void>())
        } else {
            None
        };

        unsafe {
            CreateProcessW(
                PCWSTR(exe_wide.as_ptr()),
                Some(PWSTR(cmd_wide.as_mut_ptr())),
                None,
                None,
                true,
                creation_flags,
                env_ptr,
                PCWSTR::null(),
                &startup_info.StartupInfo as *const STARTUPINFOW,
                &mut proc_info,
            )
            .map_err(|e| {
                SpawnError::Win32(format!("CreateProcessW({}): {e}", exe_path.display()))
            })?;
        }

        // Release pinned executable handle and attribute list only after CreateProcessW returns.
        drop(_pinned_exe);
        drop(attr_list);

        // Immediately close the primary thread handle and parent's copies of child stdio handles.
        if !proc_info.hThread.is_invalid() {
            unsafe {
                let _ = CloseHandle(proc_info.hThread);
            }
        }
        drop(child_stdin_read);
        drop(child_stdout_write);
        drop(child_stderr_write);

        let process = OwnedWinHandle::new(proc_info.hProcess)?;
        let stdin = unsafe { File::from_raw_handle(parent_stdin_write.into_raw().0) };
        let stdout = unsafe { File::from_raw_handle(parent_stdout_read.into_raw().0) };
        let stderr = unsafe { File::from_raw_handle(parent_stderr_read.into_raw().0) };

        Ok(SpawnedHost {
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            process,
            _job: job,
            pid: proc_info.dwProcessId,
            exe_path: exe_path.to_path_buf(),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn is_elevated() -> bool {
        false
    }

    pub fn is_elevated_checked() -> Result<bool, SpawnError> {
        Ok(false)
    }

    pub fn resolve_host_exe() -> Result<PathBuf, SpawnError> {
        Err(SpawnError::NotFound(
            "Windows host spawning is only supported on Windows".into(),
        ))
    }

    pub fn resolve_host_exe_from(
        _current_exe: &Path,
        _debug_fallback_allowed: bool,
    ) -> Result<PathBuf, SpawnError> {
        Err(SpawnError::NotFound(
            "Windows host spawning is only supported on Windows".into(),
        ))
    }

    pub fn validate_trusted_exe(
        _exe_path: &Path,
        _expected_parent: &Path,
    ) -> Result<PathBuf, SpawnError> {
        Err(SpawnError::NotFound(
            "Windows host validation is only supported on Windows".into(),
        ))
    }

    pub struct SpawnedHost;

    impl SpawnedHost {
        pub fn pid(&self) -> u32 {
            0
        }
        pub fn exe_path(&self) -> &Path {
            Path::new("")
        }
        pub fn take_stdin(&mut self) -> Option<File> {
            None
        }
        pub fn take_stdout(&mut self) -> Option<File> {
            None
        }
        pub fn take_stderr(&mut self) -> Option<File> {
            None
        }
        pub fn close_stdin(&mut self) {}
        pub fn wait_timeout(&self, _timeout: Duration) -> Result<Option<u32>, SpawnError> {
            Ok(Some(0))
        }
        pub fn kill(&self) -> Result<(), SpawnError> {
            Ok(())
        }
    }

    pub fn spawn_trusted_host() -> Result<SpawnedHost, SpawnError> {
        Err(SpawnError::NotFound(
            "Windows host spawning is only supported on Windows".into(),
        ))
    }

    pub fn spawn_host_exe(_exe_path: &Path, _args: &[&str]) -> Result<SpawnedHost, SpawnError> {
        Err(SpawnError::NotFound(
            "Windows host spawning is only supported on Windows".into(),
        ))
    }
}

pub use imp::{
    SpawnedHost, is_elevated, is_elevated_checked, resolve_host_exe, resolve_host_exe_from,
    spawn_host_exe, spawn_trusted_host, validate_trusted_exe,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_quoting_handles_spaces_quotes_and_backslashes() {
        assert_eq!(quote_win32_arg("host"), "host");
        assert_eq!(quote_win32_arg("--stdio"), "--stdio");
        assert_eq!(quote_win32_arg(""), "\"\"");
        assert_eq!(quote_win32_arg("a b"), "\"a b\"");
        assert_eq!(quote_win32_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(
            quote_win32_arg(r"C:\Program Files\"),
            r#""C:\Program Files\\""#
        );
        assert_eq!(
            build_command_line(
                Path::new(r"C:\Program Files\Zeroframe\zeroframe.exe"),
                &["host", "--stdio"]
            ),
            r#""C:\Program Files\Zeroframe\zeroframe.exe" host --stdio"#
        );
    }

    #[test]
    fn normalize_win32_path_strips_extended_prefixes() {
        assert_eq!(normalize_win32_path(r"\\?\C:\Foo\Bar\"), r"C:\Foo\Bar");
        assert_eq!(normalize_win32_path(r"\\?\C:\"), r"C:\");
        assert_eq!(
            normalize_win32_path(r"\\?\UNC\server\share\dir\"),
            r"\\server\share\dir"
        );
    }

    #[test]
    fn elevated_env_sanitization_strips_clr_injection_and_preserves_allowed_dotnet_vars() {
        let input: Vec<(OsString, OsString)> = [
            ("SystemRoot", r"C:\Windows"),
            ("DOTNET_ROOT", r"C:\Program Files\dotnet"),
            ("DOTNET_ROOT_X64", r"C:\Program Files\dotnet"),
            ("DOTNET_HOST_TRACE", "1"),
            ("DOTNET_HOST_TRACEFILE", r"C:\Temp\trace.log"),
            ("DOTNET_STARTUP_HOOKS", r"C:\evil\hook.dll"),
            ("dotnet_additional_deps", r"C:\evil\deps"),
            ("DOTNET_SHARED_STORE", r"C:\evil\store"),
            ("DOTNET_ROLL_FORWARD", "LatestMajor"),
            ("DOTNET_ROLL_FORWARD_TO_PRERELEASE", "1"),
            ("DOTNET_DiagnosticPorts", r"\\.\pipe\evil"),
            ("DOTNET_EnableDiagnostics", "1"),
            ("CORECLR_ENABLE_PROFILING", "1"),
            ("CORECLR_PROFILER_PATH", r"C:\evil\prof.dll"),
            ("COR_ENABLE_PROFILING", "1"),
            ("COMPlus_EnableDiagnostics", "1"),
            ("complus_StartupHooks", r"C:\evil\hook2.dll"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();

        let mut saw_tracefile = None;
        let cleaned = sanitize_elevated_env_vars(input, |p| {
            saw_tracefile = Some(p.to_path_buf());
            Ok(())
        })
        .expect("sanitize env");

        assert_eq!(saw_tracefile, Some(PathBuf::from(r"C:\Temp\trace.log")));

        let pairs: Vec<(String, String)> = cleaned
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();

        assert!(pairs.contains(&("SystemRoot".into(), r"C:\Windows".into())));
        assert!(pairs.contains(&("DOTNET_ROOT".into(), r"C:\Program Files\dotnet".into())));
        assert!(pairs.contains(&("DOTNET_ROOT_X64".into(), r"C:\Program Files\dotnet".into())));
        assert!(pairs.contains(&("DOTNET_HOST_TRACE".into(), "1".into())));
        assert!(pairs.contains(&("DOTNET_HOST_TRACEFILE".into(), r"C:\Temp\trace.log".into())));
        assert!(pairs.contains(&("DOTNET_EnableDiagnostics".into(), "0".into())));
        assert_eq!(
            pairs
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("DOTNET_EnableDiagnostics"))
                .count(),
            1
        );

        for forbidden in [
            "DOTNET_STARTUP_HOOKS",
            "DOTNET_ADDITIONAL_DEPS",
            "DOTNET_SHARED_STORE",
            "DOTNET_ROLL_FORWARD",
            "DOTNET_ROLL_FORWARD_TO_PRERELEASE",
            "DOTNET_DiagnosticPorts",
            "CORECLR_ENABLE_PROFILING",
            "CORECLR_PROFILER_PATH",
            "COR_ENABLE_PROFILING",
            "COMPlus_EnableDiagnostics",
            "complus_StartupHooks",
        ] {
            assert!(
                !pairs.iter().any(|(k, _)| k.eq_ignore_ascii_case(forbidden)),
                "{forbidden} must be stripped"
            );
        }

        // Verify UTF-16 block is double-NUL terminated and properly sorted.
        let block = encode_unicode_env_block(&cleaned);
        assert!(block.len() >= 2);
        assert_eq!(block[block.len() - 1], 0);
        assert_eq!(block[block.len() - 2], 0);
    }

    #[cfg(windows)]
    mod win_tests {
        use super::*;
        use std::fs;
        use std::io::Read;
        use std::sync::atomic::{AtomicU64, Ordering};

        static SEQ: AtomicU64 = AtomicU64::new(0);

        struct TempDir(PathBuf);
        impl TempDir {
            fn new(tag: &str) -> Self {
                let n = SEQ.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!(
                    "zeroframe_rpc_spawn_{tag}_{}_{n}",
                    std::process::id()
                ));
                let _ = fs::remove_dir_all(&dir);
                fs::create_dir_all(&dir).expect("create temp dir");
                Self(dir)
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        #[test]
        fn validate_accepts_regular_sibling_and_rejects_mismatched_parent() {
            let tmp = TempDir::new("valid");
            let sub = tmp.0.join("other");
            fs::create_dir_all(&sub).unwrap();
            let exe = tmp.0.join("zeroframe.exe");
            fs::write(&exe, b"MZ").unwrap();

            let resolved = validate_trusted_exe(&exe, &tmp.0).expect("valid sibling");
            assert!(
                resolved
                    .file_name()
                    .unwrap()
                    .eq_ignore_ascii_case("zeroframe.exe")
            );

            let err = validate_trusted_exe(&exe, &sub).unwrap_err();
            assert!(matches!(err, SpawnError::UntrustedPath(_)), "got {err:?}");
        }

        #[test]
        fn validate_rejects_relative_and_dotdot_paths() {
            let tmp = TempDir::new("rel");
            let err = validate_trusted_exe(Path::new("zeroframe.exe"), &tmp.0).unwrap_err();
            assert!(matches!(err, SpawnError::InvalidPath(_)));

            let traversal = tmp.0.join("sub").join("..").join("zeroframe.exe");
            let err = validate_trusted_exe(&traversal, &tmp.0).unwrap_err();
            assert!(matches!(err, SpawnError::UntrustedPath(_)));
        }

        #[test]
        fn validate_rejects_directory_junction_reparse_point() {
            let tmp = TempDir::new("junction");
            let real_dir = tmp.0.join("real");
            let link_dir = tmp.0.join("link");
            fs::create_dir_all(&real_dir).unwrap();
            fs::write(real_dir.join("zeroframe.exe"), b"MZ").unwrap();

            let status = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&link_dir)
                .arg(&real_dir)
                .status()
                .expect("invoke mklink /J");
            if !status.success() {
                return;
            }

            let linked_exe = link_dir.join("zeroframe.exe");
            let err = validate_trusted_exe(&linked_exe, &link_dir).unwrap_err();
            assert!(
                matches!(err, SpawnError::UntrustedPath(_)),
                "expected reparse point rejection, got {err:?}"
            );

            // expected_parent containing a reparse point MUST also be rejected even when
            // exe_path itself is on the real directory path.
            let real_exe = real_dir.join("zeroframe.exe");
            let parent_err = validate_trusted_exe(&real_exe, &link_dir).unwrap_err();
            assert!(
                matches!(parent_err, SpawnError::UntrustedPath(_)),
                "expected parent reparse point rejection, got {parent_err:?}"
            );

            // DOTNET_HOST_TRACEFILE pointing through a junction MUST be rejected.
            let linked_trace = link_dir.join("host-trace.log");
            let trace_err = imp::validate_tracefile_path(&linked_trace).unwrap_err();
            assert!(
                matches!(trace_err, SpawnError::UntrustedPath(_)),
                "expected tracefile reparse point rejection, got {trace_err:?}"
            );

            // Non-existent tracefile in a real directory is accepted.
            let real_trace = real_dir.join("host-trace.log");
            imp::validate_tracefile_path(&real_trace).expect("real tracefile parent should pass");

            // Clean up junction cleanly before TempDir drop.
            let _ = fs::remove_dir(&link_dir);
        }

        #[test]
        fn resolve_host_exe_respects_debug_fallback_gate() {
            let tmp = TempDir::new("fallback");
            let fake_app_dir = tmp.0.join("target").join("debug");
            let cli_dir = tmp
                .0
                .join("src")
                .join("Zeroframe.Cli")
                .join("bin")
                .join("Debug")
                .join("net10.0-windows");
            fs::create_dir_all(&fake_app_dir).unwrap();
            fs::create_dir_all(&cli_dir).unwrap();
            fs::write(cli_dir.join("zeroframe.exe"), b"MZ").unwrap();

            let fake_app = fake_app_dir.join("Zeroframe.App.exe");
            // Disallowed (Release or elevated): MUST fail.
            let err = resolve_host_exe_from(&fake_app, false).unwrap_err();
            assert!(matches!(err, SpawnError::NotFound(_)));

            // Allowed (Debug + unelevated): locates CLI output.
            let found = resolve_host_exe_from(&fake_app, true).expect("debug fallback");
            assert!(found.ends_with("zeroframe.exe"));
        }

        #[test]
        fn spawn_host_exe_pipes_stdout_and_exits_cleanly() {
            let system_root =
                std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            let cmd_exe = PathBuf::from(system_root).join("System32").join("cmd.exe");
            let mut host =
                spawn_host_exe(&cmd_exe, &["/C", "echo zeroframe-spawn-ok"]).expect("spawn cmd");
            let mut stdout = host.take_stdout().expect("stdout");
            host.close_stdin();
            let mut out = String::new();
            stdout.read_to_string(&mut out).expect("read stdout");
            assert!(out.contains("zeroframe-spawn-ok"), "got: {out:?}");
            let code = host
                .wait_timeout(Duration::from_secs(5))
                .expect("wait")
                .expect("exited");
            assert_eq!(code, 0);
        }
    }
}
