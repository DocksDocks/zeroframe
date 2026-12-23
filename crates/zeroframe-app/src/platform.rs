//! Windows desktop platform utilities for Zeroframe:
//! - Elevation detection, system dark mode & DWM titlebar dark mode
//! - Primary monitor work-area clamping (`SPI_GETWORKAREA`)
//! - Single-instance named mutex + wakeup event (`Local\Zeroframe.App`, `Local\Zeroframe.App.Show`)
//! - Unelevated external URL and folder opening via Explorer COM (`IShellWindows` / `IShellDispatch2`)
//!   with clipboard fallback (never falling back to elevated `ShellExecuteW`)
//! - Win32 clipboard (`CF_UNICODETEXT`), shutdown block reasons, and `WM_QUERYENDSESSION` guard
//! - Safe reparse-point-refusing app data/logs directories, atomic `ui-settings.json`, and 1 MiB
//!   rolling `app.log` with exact CI readiness marker formatting.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const LOG_MAX_BYTES: u64 = 1024 * 1024;
const MIN_WINDOW_W: f32 = 900.0;
const MIN_WINDOW_H: f32 = 600.0;
const WORK_AREA_MARGIN: f32 = 24.0;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_auto_check_updates() -> bool {
    true
}

fn default_theme_mode() -> String {
    "system".to_owned()
}

/// Persisted UI preferences stored in `<app_data_dir>\ui-settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AppPrefs {
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            auto_check_updates: true,
            theme_mode: "system".to_owned(),
        }
    }
}

impl AppPrefs {
    fn normalized(mut self) -> Self {
        match self.theme_mode.as_str() {
            "system" | "dark" | "light" => {}
            _ => self.theme_mode = "system".to_owned(),
        }
        self
    }
}

/// Outcome of opening an external URL (whether launched in the browser or copied to clipboard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenUrlOutcome {
    Opened,
    CopiedToClipboard,
}

/// Hardens the process DLL search order to `LOAD_LIBRARY_SEARCH_SYSTEM32` so delay-loaded
/// and dynamically loaded system DLLs are never resolved from the application directory or CWD.
pub fn harden_dll_search_order() {
    #[cfg(windows)]
    {
        use windows::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
        };
        let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
}

/// Returns whether the current process token is elevated.
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        zeroframe_win::security::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Alias for [`system_prefers_dark`] returning whether Windows prefers dark app mode.
pub fn detect_system_dark_mode() -> bool {
    system_prefers_dark()
}

/// Pure work-area clamping helper (logical points).
pub fn clamp_size_to_work_area(desired: (f32, f32), work_area_logical: (f32, f32)) -> (f32, f32) {
    let max_w = (work_area_logical.0 - WORK_AREA_MARGIN).max(MIN_WINDOW_W);
    let max_h = (work_area_logical.1 - WORK_AREA_MARGIN).max(MIN_WINDOW_H);
    let w = if desired.0.is_finite() {
        desired.0.clamp(MIN_WINDOW_W, max_w)
    } else {
        MIN_WINDOW_W
    };
    let h = if desired.1.is_finite() {
        desired.1.clamp(MIN_WINDOW_H, max_h)
    } else {
        MIN_WINDOW_H
    };
    (w, h)
}

/// Validates that `url` is a safe, well-formed `http://` or `https://` URL without control
/// characters, whitespace, or disallowed delimiter characters (`"`, `\`, `<`, `>`).
pub fn validate_external_url(url: &str) -> Result<String, String> {
    if url.is_empty() {
        return Err("URL must not be empty.".to_owned());
    }
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\\' | '<' | '>'))
    {
        return Err("URL contains disallowed characters.".to_owned());
    }
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        r
    } else if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        &url[8..]
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        &url[7..]
    } else {
        return Err("Only http:// and https:// URLs may be opened.".to_owned());
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('@') || authority.contains('\\') {
        return Err("URL is missing a valid host.".to_owned());
    }
    Ok(url.to_owned())
}

/// Formats a single `app.log` line matching the exact CI timestamp & readiness marker contract:
/// `yyyy-MM-dd HH:mm:ss.fff zzz <message>` (without trailing newline).
#[allow(clippy::too_many_arguments)]
pub fn format_log_line(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    min: u16,
    sec: u16,
    ms: u16,
    offset_minutes: i32,
    msg: &str,
) -> String {
    let sign = if offset_minutes >= 0 { '+' } else { '-' };
    let abs = offset_minutes.unsigned_abs();
    let offset_h = abs / 60;
    let offset_m = abs % 60;
    let sanitized = sanitize_log_message(msg);
    format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}.{ms:03} {sign}{offset_h:02}:{offset_m:02} {sanitized}"
    )
}

fn sanitize_log_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut chars = msg.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push_str(" | ");
            }
            '\n' => out.push_str(" | "),
            _ => out.push(ch),
        }
    }
    out
}

/// Resolves Zeroframe's data root:
/// - `<FOLDERID_ProgramData>\Zeroframe` when elevated (never reading mutable `%ProgramData%`
///   and never falling back to `%LOCALAPPDATA%` if the Known Folder lookup fails)
/// - `%LOCALAPPDATA%\Zeroframe` (or `<temp>\Zeroframe`) when unelevated
pub fn try_app_data_dir(elevated: bool) -> Result<PathBuf, String> {
    if elevated {
        let base = zeroframe_update::secure_dir::program_data_dir().ok_or_else(|| {
            "Could not resolve ProgramData directory via SHGetKnownFolderPath.".to_owned()
        })?;
        Ok(base.join("Zeroframe"))
    } else {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Ok(base.join("Zeroframe"))
    }
}

/// Returns Zeroframe's data root:
/// - `<FOLDERID_ProgramData>\Zeroframe` when elevated (`PathBuf::new()` if unavailable)
/// - `%LOCALAPPDATA%\Zeroframe` when unelevated
pub fn app_data_dir(elevated: bool) -> PathBuf {
    try_app_data_dir(elevated).unwrap_or_default()
}

/// Returns Zeroframe's logs directory (`<app_data_dir>\logs`, or `PathBuf::new()` if unavailable).
pub fn logs_dir(elevated: bool) -> PathBuf {
    match try_app_data_dir(elevated) {
        Ok(dir) => dir.join("logs"),
        Err(_) => PathBuf::new(),
    }
}

fn path_eq_or_under(dir: &Path, ancestor: &Path) -> bool {
    if dir
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        let base_s = ancestor
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let dir_s = dir
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        dir_s == base_s
            || dir_s
                .strip_prefix(&base_s)
                .is_some_and(|rest| rest.starts_with('\\'))
    }
    #[cfg(not(windows))]
    {
        dir == ancestor || dir.starts_with(ancestor)
    }
}

fn paths_same(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a_s = a
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let b_s = b
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        a_s == b_s
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn is_elevated_data_dir(dir: &Path) -> bool {
    let Some(base) = zeroframe_update::secure_dir::program_data_dir() else {
        return false;
    };
    let root = base.join("Zeroframe");
    path_eq_or_under(dir, &root)
}

/// Ensures `dir` exists, has no reparse points along its path, and (when `secure_elevated` is
/// `true`) applies the protected Administrator+SYSTEM DACL to both `%ProgramData%\Zeroframe`
/// (`SDDL_USERS_READ`) and `%ProgramData%\Zeroframe\logs` (`SDDL_ADMIN_ONLY`, matching
/// `JsonChangeLog`).
///
/// When `secure_elevated` is `true`, the pre-check only inspects ancestors strictly above
/// `%ProgramData%\Zeroframe` so `ensure_secure_dir` can quarantine a planted junction at
/// `%ProgramData%\Zeroframe` or `%ProgramData%\Zeroframe\logs` via `move_aside`.
pub(crate) fn ensure_data_dir_ready(dir: &Path, secure_elevated: bool) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("Application data directory is unavailable.".to_owned());
    }
    if dir
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(format!(
            "Refusing non-canonical path `{}` containing `.` or `..`.",
            dir.display()
        ));
    }
    if secure_elevated {
        if let Some(base) = zeroframe_update::secure_dir::program_data_dir()
            && path_eq_or_under(dir, &base.join("Zeroframe"))
        {
            let root = base.join("Zeroframe");
            reject_reparse_points_along(&base)?;
            zeroframe_update::secure_dir::ensure_secure_dir(&root, false)?;
            if !paths_same(dir, &root) {
                let logs = root.join("logs");
                if path_eq_or_under(dir, &logs) {
                    if !paths_same(dir, &logs) {
                        zeroframe_update::secure_dir::ensure_secure_dir(&logs, true)?;
                    }
                    zeroframe_update::secure_dir::ensure_secure_dir(dir, true)?;
                } else {
                    zeroframe_update::secure_dir::ensure_secure_dir(dir, false)?;
                }
            }
        } else {
            if let Some(parent) = dir.parent()
                && !parent.as_os_str().is_empty()
            {
                reject_reparse_points_along(parent)?;
            }
            zeroframe_update::secure_dir::ensure_secure_dir(dir, false)?;
        }
    } else {
        reject_reparse_points_along(dir)?;
        zeroframe_update::secure_dir::ensure_secure_data_dir(dir, false)?;
    }
    reject_reparse_points_along(dir)
}

/// Prepares `dir` for writing, applying protected elevated DACLs only when the current process is
/// elevated and `dir` lives under `<FOLDERID_ProgramData>\Zeroframe` (so unit tests targeting a
/// temp directory never require admin ACLs).
pub(crate) fn ensure_data_dir_ready_for_path(dir: &Path) -> Result<(), String> {
    let secure_elevated = is_elevated() && is_elevated_data_dir(dir);
    ensure_data_dir_ready(dir, secure_elevated)
}

#[cfg(windows)]
fn is_reparse_point_meta(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point_meta(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn is_root_or_prefix_only(path: &Path) -> bool {
    let mut has_any = false;
    for comp in path.components() {
        has_any = true;
        match comp {
            Component::Prefix(_) | Component::RootDir => {}
            _ => return false,
        }
    }
    has_any
}

pub(crate) fn reject_reparse_point(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_reparse_point_meta(&meta) {
                Err(format!("Refusing reparse point at `{}`.", path.display()))
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Cannot inspect `{}`: {err}", path.display())),
    }
}

pub(crate) fn reject_reparse_points_along(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() || is_root_or_prefix_only(ancestor) {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if is_reparse_point_meta(&meta) {
                    return Err(format!(
                        "Refusing reparse point along `{}` (at `{}`).",
                        path.display(),
                        ancestor.display()
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "Cannot inspect `{}` along `{}`: {err}",
                    ancestor.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

/// Writes `bytes` atomically to `path` using a `create_new(true)` temporary sibling file and
/// `MoveFileExW` (`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`), refusing reparse points.
pub(crate) fn write_file_atomically(
    path: &Path,
    temp_prefix: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err(format!(
            "Path `{}` has no parent directory.",
            path.display()
        ));
    };
    reject_reparse_point(path)?;

    let pid = std::process::id();
    let mut created: Option<(PathBuf, fs::File)> = None;
    for _ in 0..16 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{temp_prefix}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Failed creating temp file in `{}`: {err}",
                    parent.display()
                ));
            }
        }
    }
    let (tmp, mut file) = created.ok_or_else(|| {
        format!(
            "Failed allocating unique temp file in `{}`.",
            parent.display()
        )
    })?;

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "Failed writing temp file `{}`: {err}",
            tmp.display()
        ));
    }
    drop(file);

    if let Err(err) = atomic_replace_file(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed saving `{}`: {err}", path.display()));
    }
    Ok(())
}

/// Loads `ui-settings.json` from `app_data_dir(elevated)`. Returns defaults if missing, invalid,
/// unavailable, or on a reparse point.
pub fn load_app_prefs(elevated: bool) -> AppPrefs {
    let Ok(dir) = try_app_data_dir(elevated) else {
        return AppPrefs::default();
    };
    load_app_prefs_from(&dir.join("ui-settings.json"))
}

/// Persists `ui-settings.json` atomically inside `app_data_dir(elevated)`, refusing reparse points
/// and enforcing protected elevated ACLs when elevated.
pub fn save_app_prefs(elevated: bool, prefs: &AppPrefs) -> Result<(), String> {
    let dir = try_app_data_dir(elevated)?;
    save_app_prefs_to_inner(
        &dir.join("ui-settings.json"),
        prefs,
        elevated && is_elevated(),
    )
}

pub(crate) fn load_app_prefs_from(path: &Path) -> AppPrefs {
    if reject_reparse_points_along(path).is_err() || reject_reparse_point(path).is_err() {
        return AppPrefs::default();
    }
    let Ok(bytes) = fs::read(path) else {
        return AppPrefs::default();
    };
    serde_json::from_slice::<AppPrefs>(&bytes)
        .map(AppPrefs::normalized)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn save_app_prefs_to(path: &Path, prefs: &AppPrefs) -> Result<(), String> {
    let secure_elevated = is_elevated() && path.parent().is_some_and(is_elevated_data_dir);
    save_app_prefs_to_inner(path, prefs, secure_elevated)
}

fn save_app_prefs_to_inner(
    path: &Path,
    prefs: &AppPrefs,
    secure_elevated: bool,
) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("Preferences path has no parent directory.".to_owned());
    };
    ensure_data_dir_ready(parent, secure_elevated)?;

    let normalized = prefs.clone().normalized();
    let mut json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("Failed serializing UI preferences: {e}"))?;
    json.push('\n');

    write_file_atomically(path, "ui-settings", json.as_bytes())
}

struct AppLogInner {
    dir: PathBuf,
    path: PathBuf,
    secure_elevated: bool,
    gate: Mutex<()>,
}

/// Thread-safe, 1 MiB rolling application log (`app.log` -> `app.log.1`) refusing reparse points.
#[derive(Clone)]
pub struct AppLog {
    inner: Arc<AppLogInner>,
}

impl AppLog {
    /// Initializes `AppLog` under `logs_dir(elevated)`.
    pub fn init(elevated: bool) -> Self {
        match try_app_data_dir(elevated) {
            Ok(root) => {
                let dir = root.join("logs");
                let path = dir.join("app.log");
                Self {
                    inner: Arc::new(AppLogInner {
                        dir,
                        path,
                        secure_elevated: elevated && is_elevated(),
                        gate: Mutex::new(()),
                    }),
                }
            }
            Err(_) => Self {
                inner: Arc::new(AppLogInner {
                    dir: PathBuf::new(),
                    path: PathBuf::new(),
                    secure_elevated: false,
                    gate: Mutex::new(()),
                }),
            },
        }
    }

    /// Initializes `AppLog` inside a specific directory (used by unit tests).
    pub fn init_at(dir: PathBuf) -> Self {
        let path = dir.join("app.log");
        let secure_elevated = is_elevated() && is_elevated_data_dir(&dir);
        Self {
            inner: Arc::new(AppLogInner {
                dir,
                path,
                secure_elevated,
                gate: Mutex::new(()),
            }),
        }
    }

    /// Returns the path to `app.log`.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Returns the log directory containing `app.log` and `smoke.log`.
    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Alias for [`Self::dir`] returning the log directory.
    pub fn folder(&self) -> &Path {
        &self.inner.dir
    }

    /// Writes an informational line to `app.log`.
    pub fn info(&self, msg: &str) {
        self.write_raw(msg);
    }

    /// Writes an error line to `app.log`.
    pub fn error(&self, msg: &str) {
        self.write_raw(&format!("ERROR: {msg}"));
    }

    /// Writes the exact CI packaged-UI readiness marker:
    /// `yyyy-MM-dd HH:mm:ss.fff zzz Packaged UI ready (process <pid>).`
    pub fn log_ui_ready(&self) {
        let msg = format!("Packaged UI ready (process {}).", std::process::id());
        self.write_raw(&msg);
    }

    fn write_raw(&self, msg: &str) {
        let (y, mo, d, h, mi, s, ms, offset_min) = current_local_timestamp();
        let line = format_log_line(y, mo, d, h, mi, s, ms, offset_min, msg);

        let _guard = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.append_line_locked(&line);
    }

    fn append_line_locked(&self, line: &str) -> Result<(), String> {
        ensure_data_dir_ready(&self.inner.dir, self.inner.secure_elevated)?;
        reject_reparse_point(&self.inner.path)?;

        let backup = self.inner.dir.join("app.log.1");
        reject_reparse_point(&backup)?;

        if let Ok(meta) = fs::symlink_metadata(&self.inner.path)
            && meta.is_file()
            && meta.len() >= LOG_MAX_BYTES
        {
            let _ = atomic_replace_file(&self.inner.path, &backup);
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.inner.path)
            .map_err(|e| format!("open app.log failed: {e}"))?;
        file.write_all(line.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.flush())
            .map_err(|e| format!("write app.log failed: {e}"))
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::{OsStr, c_void};
    use std::mem::{ManuallyDrop, size_of};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, GlobalFree, HANDLE,
        HGLOBAL, HLOCAL, HWND, LPARAM, LRESULT, LocalFree, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
        SYSTEMTIME, WAIT_EVENT, WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        IDispatch, IServiceProvider,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForMultipleObjects,
    };
    use windows::Win32::System::Variant::{
        VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VT_I4, VariantClear,
    };
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows,
        SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellExecuteW,
        ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, CallWindowProcW, DefWindowProcW, GWLP_WNDPROC,
        GetWindowLongPtrW, SPI_GETWORKAREA, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SetWindowLongPtrW, SystemParametersInfoW, WM_NCDESTROY, WM_QUERYENDSESSION, WNDPROC,
    };
    use windows::core::{BSTR, Interface, PCWSTR};

    const INSTANCE_MUTEX_NAME: &str = r"Local\Zeroframe.App";
    const INSTANCE_SHOW_EVENT_NAME: &str = r"Local\Zeroframe.App.Show";
    const SDDL_REVISION_1: u32 = 1;
    // Protected DACL for `Local\Zeroframe.App.Show` when created by an elevated instance:
    // SYSTEM Full, Built-in Administrators Full, and Authenticated Users (within this session's
    // `Local\` namespace) granted only `SYNCHRONIZE | EVENT_MODIFY_STATE` (0x00100002), paired
    // with a Medium mandatory label (NO_WRITE_UP) so an unelevated second launch in the same
    // interactive session can ask the elevated window to come forward without opening a handle
    // to the elevated process.
    const SHOW_EVENT_ELEVATED_SDDL: &str =
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;AU)S:(ML;;NW;;;ME)";
    const PERSONALIZE_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";
    const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: i32 = 19;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;

    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SYSTEMTIME,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SYSTEMTIME,
        daylight_bias: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SYSTEMTIME);
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub(super) fn atomic_replace_file(src: &Path, dst: &Path) -> io::Result<()> {
        let src_w = wide_os(src.as_os_str());
        let dst_w = wide_os(dst.as_os_str());
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn current_local_timestamp() -> (u16, u16, u16, u16, u16, u16, u16, i32) {
        let mut st = SYSTEMTIME::default();
        let mut tzi = unsafe { std::mem::zeroed::<TimeZoneInformation>() };
        unsafe {
            GetLocalTime(&mut st);
        }
        let tz_id = unsafe { GetTimeZoneInformation(&mut tzi) };
        let offset_minutes = if tz_id == TIME_ZONE_ID_INVALID {
            0
        } else {
            let total_bias = match tz_id {
                TIME_ZONE_ID_DAYLIGHT => tzi.bias.saturating_add(tzi.daylight_bias),
                TIME_ZONE_ID_STANDARD => tzi.bias.saturating_add(tzi.standard_bias),
                _ => tzi.bias,
            };
            // Win32 defines UTC = local + bias, so ISO-8601 (local - UTC) is -total_bias.
            total_bias.saturating_neg()
        };
        (
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
            offset_minutes,
        )
    }

    /// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
    /// `0` => dark (`true`), `1` => light (`false`), missing/error => dark (`true`).
    pub fn system_prefers_dark() -> bool {
        let subkey = wide_str(PERSONALIZE_SUBKEY);
        let value_name = wide_str(APPS_USE_LIGHT_THEME);
        let mut value: u32 = 0;
        let mut size: u32 = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value_name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast::<c_void>()),
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            return true;
        }
        value == 0
    }

    /// Sets `DWMWA_USE_IMMERSIVE_DARK_MODE` (20, with fallback to 19) on the window HWND.
    pub fn set_window_dark_mode(hwnd_raw: isize, dark: bool) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        let flag: i32 = i32::from(dark);
        let ptr = (&flag as *const i32).cast::<c_void>();
        let cb = size_of::<i32>() as u32;
        let res = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ptr, cb) };
        if res.is_err() {
            let _ = unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1),
                    ptr,
                    cb,
                )
            };
        }
    }

    /// Clamps `desired` logical window size against the primary monitor's `SPI_GETWORKAREA`
    /// minus a small safety margin, with a minimum of `900x600`.
    pub fn clamp_window_size(desired: (f32, f32)) -> (f32, f32) {
        let mut rect = RECT::default();
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut rect as *mut RECT).cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        if ok.is_err() {
            return (desired.0.max(MIN_WINDOW_W), desired.1.max(MIN_WINDOW_H));
        }
        let dpi = unsafe { GetDpiForSystem() };
        let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
        let work_w = ((rect.right - rect.left).max(0) as f32) / scale;
        let work_h = ((rect.bottom - rect.top).max(0) as f32) / scale;
        clamp_size_to_work_area(desired, (work_w, work_h))
    }

    fn create_show_event() -> Option<HANDLE> {
        let show_w = wide_str(INSTANCE_SHOW_EVENT_NAME);
        if is_elevated() {
            let sddl_w = wide_str(SHOW_EVENT_ELEVATED_SDDL);
            let mut sd: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 && !sd.is_null() {
                let sa = SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd,
                    ..SECURITY_ATTRIBUTES::default()
                };
                let res = unsafe { CreateEventW(Some(&sa), false, false, PCWSTR(show_w.as_ptr())) };
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(sd)));
                }
                if let Ok(handle) = res {
                    return Some(handle);
                }
            }
        }
        unsafe { CreateEventW(None, false, false, PCWSTR(show_w.as_ptr())) }.ok()
    }

    /// Owns the per-session named mutex `Local\Zeroframe.App`, wakeup event
    /// `Local\Zeroframe.App.Show`, and optional show-listener thread.
    ///
    /// The named mutex is acquired as an existence-only kernel object (`bInitialOwner = false`) so
    /// it can be closed safely from any thread (including the self-update relaunch worker) without
    /// ever calling `ReleaseMutex` off the creating thread.
    pub struct SingleInstanceGuard {
        mutex_raw: isize,
        show_event_raw: isize,
        stop_event_raw: isize,
        listener_thread: Option<thread::JoinHandle<()>>,
    }

    // SAFETY: Win32 kernel object handles (existence-only mutex, event) are process-wide handles
    // safe to send across threads and close from any thread (including during updater relaunch).
    unsafe impl Send for SingleInstanceGuard {}

    impl SingleInstanceGuard {
        /// Attempts to claim the per-session Zeroframe instance mutex. Returns `None` when another
        /// instance already owns it (or cannot be opened due to privilege boundary).
        pub fn acquire() -> Option<Self> {
            let mutex_w = wide_str(INSTANCE_MUTEX_NAME);
            let handle = unsafe { CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr())) }.ok()?;
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already_exists {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return None;
            }

            let show_raw = create_show_event().map(|h| h.0 as isize).unwrap_or(0);
            let stop_raw = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                .map(|h| h.0 as isize)
                .unwrap_or(0);

            Some(Self {
                mutex_raw: handle.0 as isize,
                show_event_raw: show_raw,
                stop_event_raw: stop_raw,
                listener_thread: None,
            })
        }

        /// Spawns a listener thread owned by this guard that waits on `Local\Zeroframe.App.Show`
        /// and invokes `on_show` whenever a second launch asks this window to come forward.
        /// Exits cleanly when [`Self::release`] or [`Drop`] runs.
        pub fn start_show_listener(&mut self, on_show: impl Fn() + Send + 'static) {
            if self.listener_thread.is_some()
                || self.show_event_raw == 0
                || self.stop_event_raw == 0
            {
                return;
            }
            let stop_raw = self.stop_event_raw;
            let show_raw = self.show_event_raw;
            if let Ok(jh) = thread::Builder::new()
                .name("zeroframe-show-listener".into())
                .spawn(move || {
                    let handles = [
                        HANDLE(stop_raw as *mut c_void),
                        HANDLE(show_raw as *mut c_void),
                    ];
                    let wait_show = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
                    loop {
                        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait == wait_show {
                            on_show();
                        } else {
                            // `WAIT_OBJECT_0` (stop event signaled) or wait error: exit cleanly.
                            break;
                        }
                    }
                })
            {
                self.listener_thread = Some(jh);
            }
        }

        /// Signals an already-running instance via `Local\Zeroframe.App.Show` and grants it
        /// foreground permission immediately before signaling.
        ///
        /// Because the exiting second instance does not know the primary instance's PID
        /// (especially across an elevation boundary), `ASFW_ANY` is invoked only after opening
        /// `Local\Zeroframe.App.Show` succeeds and immediately before this process exits.
        pub fn signal_existing() {
            let show_w = wide_str(INSTANCE_SHOW_EVENT_NAME);
            if let Ok(handle) =
                unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(show_w.as_ptr())) }
            {
                unsafe {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let _ = SetEvent(handle);
                    let _ = CloseHandle(handle);
                }
            }
        }

        /// Stops any active show-listener thread and closes the named mutex and event handles
        /// cleanly (for example immediately before spawning the updated binary on self-update
        /// relaunch).
        pub fn release(&mut self) {
            if self.stop_event_raw != 0 {
                let stop_h = HANDLE(self.stop_event_raw as *mut c_void);
                unsafe {
                    let _ = SetEvent(stop_h);
                }
            }
            if let Some(jh) = self.listener_thread.take() {
                let _ = jh.join();
            }
            if self.stop_event_raw != 0 {
                let h = HANDLE(self.stop_event_raw as *mut c_void);
                self.stop_event_raw = 0;
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
            if self.show_event_raw != 0 {
                let h = HANDLE(self.show_event_raw as *mut c_void);
                self.show_event_raw = 0;
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
            if self.mutex_raw != 0 {
                let h = HANDLE(self.mutex_raw as *mut c_void);
                self.mutex_raw = 0;
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            self.release();
        }
    }

    struct OwnedVariant(VARIANT);

    impl OwnedVariant {
        fn empty() -> Self {
            Self(VARIANT::default())
        }

        fn from_i32(value: i32) -> Self {
            Self(VARIANT {
                Anonymous: VARIANT_0 {
                    Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                        vt: VT_I4,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: VARIANT_0_0_0 { lVal: value },
                    }),
                },
            })
        }

        fn from_bstr(s: &str) -> Self {
            Self(VARIANT {
                Anonymous: VARIANT_0 {
                    Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                        vt: VT_BSTR,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: VARIANT_0_0_0 {
                            bstrVal: ManuallyDrop::new(BSTR::from(s)),
                        },
                    }),
                },
            })
        }

        fn as_variant(&self) -> &VARIANT {
            &self.0
        }
    }

    impl Drop for OwnedVariant {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    struct ComApartmentGuard {
        should_uninit: bool,
    }

    impl Drop for ComApartmentGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    /// Executes `IShellDispatch2::ShellExecute` inside the desktop Explorer process (Raymond
    /// Chen's unelevated shell-launch pattern) so browsers and Explorer windows never inherit
    /// Zeroframe's administrator token.
    fn shell_execute_unelevated_on_sta(target: &str, verb_str: &str) -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            // Calling thread is already MTA; run the STA COM sequence on a short-lived worker.
            let owned_target = target.to_owned();
            let owned_verb = verb_str.to_owned();
            return thread::Builder::new()
                .name("zeroframe-shell-com".into())
                .spawn(move || shell_execute_unelevated_on_sta(&owned_target, &owned_verb))
                .map_err(|e| format!("Failed spawning COM thread: {e}"))?
                .join()
                .map_err(|_| "COM shell launch thread panicked.".to_owned())?;
        }
        if hr != S_OK && hr != S_FALSE {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
        let _com_guard = ComApartmentGuard {
            should_uninit: true,
        };

        unsafe {
            let shell_windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(ShellWindows) failed: {e}"))?;

            let loc = OwnedVariant::from_i32(0); // CSIDL_DESKTOP
            let root = OwnedVariant::empty();
            let mut hwnd_out: i32 = 0;
            let desktop: IDispatch = shell_windows
                .FindWindowSW(
                    loc.as_variant(),
                    root.as_variant(),
                    SWC_DESKTOP,
                    &mut hwnd_out,
                    SWFO_NEEDDISPATCH,
                )
                .map_err(|e| format!("FindWindowSW(SWC_DESKTOP) failed: {e}"))?;

            let service_provider: IServiceProvider = desktop
                .cast()
                .map_err(|e| format!("QueryInterface(IServiceProvider) failed: {e}"))?;
            let shell_browser: IShellBrowser = service_provider
                .QueryService(&SID_STopLevelBrowser)
                .map_err(|e| format!("QueryService(SID_STopLevelBrowser) failed: {e}"))?;
            let shell_view: IShellView = shell_browser
                .QueryActiveShellView()
                .map_err(|e| format!("QueryActiveShellView failed: {e}"))?;
            let folder_view: IShellFolderViewDual = shell_view
                .GetItemObject(SVGIO_BACKGROUND)
                .map_err(|e| format!("GetItemObject(SVGIO_BACKGROUND) failed: {e}"))?;
            let app_disp: IDispatch = folder_view
                .Application()
                .map_err(|e| format!("IShellFolderViewDual::Application failed: {e}"))?;
            let shell_dispatch: IShellDispatch2 = app_disp
                .cast()
                .map_err(|e| format!("QueryInterface(IShellDispatch2) failed: {e}"))?;

            let file_bstr = BSTR::from(target);
            let args = OwnedVariant::from_bstr("");
            let dir = OwnedVariant::from_bstr("");
            let verb = OwnedVariant::from_bstr(verb_str);
            let show = OwnedVariant::from_i32(SW_SHOWNORMAL.0);

            shell_dispatch
                .ShellExecute(
                    &file_bstr,
                    args.as_variant(),
                    dir.as_variant(),
                    verb.as_variant(),
                    show.as_variant(),
                )
                .map_err(|e| format!("IShellDispatch2::ShellExecute failed: {e}"))
        }
    }

    fn shell_execute_direct(target: &str, verb_str: &str) -> Result<(), String> {
        let op_w = wide_str(verb_str);
        let target_w = wide_str(target);
        let hinst = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(op_w.as_ptr()),
                PCWSTR(target_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (hinst.0 as isize) > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW failed (code {}).", hinst.0 as isize))
        }
    }

    /// Opens an `http://` or `https://` URL in the user's browser.
    ///
    /// When elevated (or if elevation status cannot be determined — fail closed), launches strictly
    /// unelevated via Explorer COM; on failure, copies the URL to the clipboard and returns an
    /// error — never falling back to elevated `ShellExecuteW`.
    pub fn open_external_url(url: &str) -> Result<(), String> {
        let validated = validate_external_url(url)?;
        if zeroframe_win::security::is_elevated_checked().unwrap_or(true) {
            if shell_execute_unelevated_on_sta(&validated, "open").is_ok() {
                return Ok(());
            }
            if copy_to_clipboard(&validated).is_ok() {
                return Err(
                    "Could not open browser unelevated; link copied to clipboard.".to_owned(),
                );
            }
            return Err(format!("Could not open browser unelevated ({validated})."));
        }
        if shell_execute_direct(&validated, "open").is_ok() {
            return Ok(());
        }
        if copy_to_clipboard(&validated).is_ok() {
            Err("Could not open browser; link copied to clipboard.".to_owned())
        } else {
            Err(format!("Could not open browser ({validated})."))
        }
    }

    /// Opens an existing local directory in File Explorer using the `"explore"` verb (strictly
    /// unelevated when Zeroframe is elevated or elevation cannot be verified, with clipboard
    /// fallback on failure).
    pub fn open_folder(path: &Path) -> Result<(), String> {
        if !path.is_absolute() {
            return Err(format!(
                "Folder `{}` must be an absolute path.",
                path.display()
            ));
        }
        reject_reparse_points_along(path)?;
        let meta = fs::symlink_metadata(path)
            .map_err(|e| format!("Folder `{}` is unavailable: {e}", path.display()))?;
        if is_reparse_point_meta(&meta) {
            return Err(format!("Refusing reparse point at `{}`.", path.display()));
        }
        if !meta.is_dir() {
            return Err(format!("`{}` is not a folder.", path.display()));
        }
        let path_str = path.to_string_lossy().into_owned();
        if path_str.chars().any(char::is_control) {
            return Err("Folder path contains disallowed control characters.".to_owned());
        }

        if zeroframe_win::security::is_elevated_checked().unwrap_or(true) {
            if shell_execute_unelevated_on_sta(&path_str, "explore").is_ok() {
                return Ok(());
            }
            if copy_to_clipboard(&path_str).is_ok() {
                return Err(
                    "Could not open folder unelevated; path copied to clipboard.".to_owned(),
                );
            }
            return Err(format!("Could not open folder unelevated ({path_str})."));
        }

        if shell_execute_direct(&path_str, "explore").is_ok() {
            return Ok(());
        }
        if copy_to_clipboard(&path_str).is_ok() {
            Err("Could not open folder; path copied to clipboard.".to_owned())
        } else {
            Err(format!("Could not open folder ({path_str})."))
        }
    }

    struct ClipboardGuard;

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    /// Copies UTF-16 text (`CF_UNICODETEXT`) to the Windows clipboard.
    pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
        let wide = wide_str(text);
        let bytes = wide.len() * size_of::<u16>();

        let mut opened = false;
        for attempt in 0..3 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                opened = true;
                break;
            }
            if attempt < 2 {
                thread::sleep(Duration::from_millis(10));
            }
        }
        if !opened {
            return Err("Could not open Windows clipboard.".to_owned());
        }
        let _clip = ClipboardGuard;

        unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;

        let hmem: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
            .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
        let locked = unsafe { GlobalLock(hmem) };
        if locked.is_null() {
            unsafe {
                let _ = GlobalFree(Some(hmem));
            }
            return Err("GlobalLock failed.".to_owned());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), locked.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(hmem);
        }

        if let Err(err) =
            unsafe { SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(hmem.0))) }
        {
            unsafe {
                let _ = GlobalFree(Some(hmem));
            }
            return Err(format!("SetClipboardData failed: {err}"));
        }
        // Ownership of `hmem` now belongs to the OS clipboard; do not free it.
        Ok(())
    }

    /// Registers or clears Windows' "apps are preventing shutdown" reason on the window HWND.
    pub fn set_shutdown_block(hwnd_raw: isize, reason: Option<&str>) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        match reason {
            Some(msg) => {
                let msg_w = wide_str(msg);
                unsafe {
                    let _ = ShutdownBlockReasonCreate(hwnd, PCWSTR(msg_w.as_ptr()));
                }
            }
            None => unsafe {
                let _ = ShutdownBlockReasonDestroy(hwnd);
            },
        }
    }

    struct SubclassEntry {
        orig_wndproc: isize,
        is_busy: Arc<AtomicBool>,
    }

    fn subclass_table() -> &'static Mutex<HashMap<isize, SubclassEntry>> {
        static TABLE: OnceLock<Mutex<HashMap<isize, SubclassEntry>>> = OnceLock::new();
        TABLE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    unsafe extern "system" fn query_end_session_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let key = hwnd.0 as isize;
        let lookup = {
            let mut map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
            if msg == WM_NCDESTROY {
                map.remove(&key).map(|e| (e.orig_wndproc, false))
            } else {
                map.get(&key)
                    .map(|e| (e.orig_wndproc, e.is_busy.load(Ordering::Acquire)))
            }
        };

        let Some((orig_wndproc, busy)) = lookup else {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };

        if msg == WM_QUERYENDSESSION && busy {
            let reason_w = wide_str("Zeroframe is making changes");
            unsafe {
                let _ = ShutdownBlockReasonCreate(hwnd, PCWSTR(reason_w.as_ptr()));
            }
            // Return FALSE (0) so Windows holds off logoff/restart/shutdown while a change runs.
            return LRESULT(0);
        }

        if orig_wndproc != 0 {
            let prev: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(orig_wndproc) };
            unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
        } else {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }

    /// Subclasses `hwnd_raw` so `WM_QUERYENDSESSION` returns `FALSE` (with
    /// `ShutdownBlockReasonCreate`) whenever `is_busy` is `true`, preventing Windows from
    /// interrupting an in-flight apply/undo or self-update mid-journal.
    pub fn install_query_end_session_guard(hwnd_raw: isize, is_busy: Arc<AtomicBool>) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        let new_proc = query_end_session_wndproc as *const () as isize;

        {
            let mut map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get_mut(&hwnd_raw) {
                existing.is_busy = is_busy;
                return;
            }
            let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
            if current_proc == 0 || current_proc == new_proc {
                return;
            }
            map.insert(
                hwnd_raw,
                SubclassEntry {
                    orig_wndproc: current_proc,
                    is_busy,
                },
            );
        }

        let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, new_proc) };
        if prev == 0 {
            let mut map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&hwnd_raw);
        } else if prev != new_proc {
            let mut map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&hwnd_raw) {
                entry.orig_wndproc = prev;
            }
        }
    }

    /// Detaches the `WM_QUERYENDSESSION` subclass installed by [`install_query_end_session_guard`]
    /// before native window destruction.
    ///
    /// Checks `GWLP_WNDPROC` BEFORE removing `hwnd_raw` from `subclass_table()`: if another
    /// subclass sits above ours in the WndProc chain, we clear `is_busy` and leave the table
    /// entry intact so forwarded messages continue to reach `orig_wndproc` until `WM_NCDESTROY`
    /// removes it safely.
    pub fn uninstall_query_end_session_guard(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        let our_proc = query_end_session_wndproc as *const () as isize;
        let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };

        if current == our_proc {
            let orig_wndproc = {
                let map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = map.get(&hwnd_raw) {
                    entry.is_busy.store(false, Ordering::Release);
                    entry.orig_wndproc
                } else {
                    0
                }
            };
            if orig_wndproc != 0 {
                let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig_wndproc) };
                if prev == our_proc {
                    let mut map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
                    map.remove(&hwnd_raw);
                }
            }
        } else {
            let map = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get(&hwnd_raw) {
                entry.is_busy.store(false, Ordering::Release);
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;

    pub(super) fn atomic_replace_file(src: &Path, dst: &Path) -> io::Result<()> {
        fs::rename(src, dst)
    }

    pub(super) fn current_local_timestamp() -> (u16, u16, u16, u16, u16, u16, u16, i32) {
        (1970, 1, 1, 0, 0, 0, 0, 0)
    }

    pub fn system_prefers_dark() -> bool {
        true
    }

    pub fn set_window_dark_mode(_hwnd_raw: isize, _dark: bool) {}

    pub fn clamp_window_size(desired: (f32, f32)) -> (f32, f32) {
        (desired.0.max(MIN_WINDOW_W), desired.1.max(MIN_WINDOW_H))
    }

    pub struct SingleInstanceGuard;

    impl SingleInstanceGuard {
        pub fn acquire() -> Option<Self> {
            Some(Self)
        }
        pub fn start_show_listener(&mut self, _on_show: impl Fn() + Send + 'static) {}
        pub fn signal_existing() {}
        pub fn release(&mut self) {}
    }

    pub fn open_external_url(url: &str) -> Result<(), String> {
        let _ = validate_external_url(url)?;
        Err("Opening external URLs is only supported on Windows.".to_owned())
    }

    pub fn open_folder(path: &Path) -> Result<(), String> {
        if !path.is_absolute() {
            return Err(format!(
                "Folder `{}` must be an absolute path.",
                path.display()
            ));
        }
        reject_reparse_points_along(path)?;
        Err("Opening folders is only supported on Windows.".to_owned())
    }

    pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
        Err("Clipboard is only supported on Windows.".to_owned())
    }

    pub fn set_shutdown_block(_hwnd_raw: isize, _reason: Option<&str>) {}

    pub fn install_query_end_session_guard(_hwnd_raw: isize, _is_busy: Arc<AtomicBool>) {}

    pub fn uninstall_query_end_session_guard(_hwnd_raw: isize) {}
}

use win::{atomic_replace_file, current_local_timestamp};

pub use win::{
    SingleInstanceGuard, clamp_window_size, copy_to_clipboard, install_query_end_session_guard,
    open_external_url, open_folder, set_shutdown_block, set_window_dark_mode, system_prefers_dark,
    uninstall_query_end_session_guard,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zeroframe-platform-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn format_log_line_matches_ci_ready_marker_format() {
        let line = format_log_line(
            2026,
            12,
            23,
            13,
            45,
            1,
            123,
            -180,
            "Packaged UI ready (process 12345).",
        );
        assert_eq!(
            line,
            "2026-12-23 13:45:01.123 -03:00 Packaged UI ready (process 12345)."
        );

        let pos = format_log_line(2026, 1, 2, 3, 4, 5, 6, 330, "line1\r\nline2\nline3");
        assert_eq!(pos, "2026-01-02 03:04:05.006 +05:30 line1 | line2 | line3");

        let utc = format_log_line(2026, 6, 15, 0, 0, 0, 0, 0, "utc");
        assert_eq!(utc, "2026-06-15 00:00:00.000 +00:00 utc");
    }

    #[test]
    fn validate_external_url_enforces_http_https_only() {
        assert!(validate_external_url("https://github.com/DocksDocks/zeroframe").is_ok());
        assert!(validate_external_url("http://example.com/path?a=1#frag").is_ok());
        assert!(validate_external_url("HTTPS://Example.COM/").is_ok());

        assert!(validate_external_url("").is_err());
        assert!(validate_external_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("cmd:/c calc").is_err());
        assert!(validate_external_url("https://example.com/bad\nline").is_err());
        assert!(validate_external_url("https://example.com/has space").is_err());
        assert!(validate_external_url("https://example.com/\"quoted\"").is_err());
        assert!(validate_external_url(r"https://example.com/back\slash").is_err());
        assert!(validate_external_url("https://example.com/<tag>").is_err());
        assert!(validate_external_url("https://example.com/a>b").is_err());
        assert!(validate_external_url("https://").is_err());
        assert!(validate_external_url("https:///only-path").is_err());
    }

    #[test]
    fn reject_reparse_points_along_allows_not_found_and_fails_closed_on_other_errors() {
        let dir = temp_dir("reparse-along");
        assert!(reject_reparse_points_along(&dir).is_ok());

        // Non-existent descendants below a real directory are permitted before creation, and
        // drive/root prefix components are skipped without error.
        let nested_missing = dir.join("missing-a").join("missing-b").join("file.json");
        assert!(reject_reparse_points_along(&nested_missing).is_ok());

        // Non-NotFound metadata errors (e.g. embedded NUL -> InvalidInput) must fail closed.
        let invalid = dir.join("bad\0dir").join("leaf");
        assert!(reject_reparse_points_along(&invalid).is_err());

        // Root/prefix detection skips only root/prefix-only paths.
        assert!(is_root_or_prefix_only(Path::new("/")));
        assert!(!is_root_or_prefix_only(&dir));
        #[cfg(windows)]
        {
            assert!(is_root_or_prefix_only(Path::new(r"C:\")));
            assert!(is_root_or_prefix_only(Path::new(r"\\?\C:\")));
            assert!(!is_root_or_prefix_only(Path::new(r"C:\ProgramData")));
        }

        // `open_folder` rejects relative paths before touching the shell.
        assert!(open_folder(Path::new("relative-dir")).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamp_size_to_work_area_respects_bounds() {
        assert_eq!(
            clamp_size_to_work_area((1280.0, 820.0), (1920.0, 1040.0)),
            (1280.0, 820.0)
        );
        assert_eq!(
            clamp_size_to_work_area((1280.0, 820.0), (1366.0, 728.0)),
            (1280.0, 704.0)
        );
        assert_eq!(
            clamp_size_to_work_area((1280.0, 820.0), (800.0, 600.0)),
            (900.0, 600.0)
        );
    }

    #[test]
    fn app_prefs_round_trip_and_normalization() {
        let dir = temp_dir("prefs");
        let path = dir.join("ui-settings.json");

        assert_eq!(load_app_prefs_from(&path), AppPrefs::default());

        let custom = AppPrefs {
            auto_check_updates: false,
            theme_mode: "dark".to_owned(),
        };
        save_app_prefs_to(&path, &custom).expect("save prefs");
        assert_eq!(load_app_prefs_from(&path), custom);

        fs::write(&path, r#"{"auto_check_updates":true,"theme_mode":"bogus"}"#).unwrap();
        let loaded = load_app_prefs_from(&path);
        assert!(loaded.auto_check_updates);
        assert_eq!(loaded.theme_mode, "system");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_log_writes_ready_marker_and_rolls_over_at_1_mib() {
        let dir = temp_dir("log");
        let log = AppLog::init_at(dir.clone());
        log.log_ui_ready();

        let text = fs::read_to_string(log.path()).expect("read app.log");
        let expected_suffix = format!(" Packaged UI ready (process {}).", std::process::id());
        assert!(
            text.trim_end().ends_with(&expected_suffix),
            "unexpected log line: {text}"
        );

        // Seed app.log past 1 MiB to verify rotation to app.log.1.
        fs::write(log.path(), vec![b'x'; (LOG_MAX_BYTES + 16) as usize]).unwrap();
        log.info("after rollover");

        let rotated = dir.join("app.log.1");
        assert!(rotated.exists());
        assert!(fs::metadata(&rotated).unwrap().len() >= LOG_MAX_BYTES);
        let fresh = fs::read_to_string(log.path()).unwrap();
        assert!(fresh.contains("after rollover"));
        assert!(fresh.len() < 512);

        let _ = fs::remove_dir_all(&dir);
    }
}
