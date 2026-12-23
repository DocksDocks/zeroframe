//! Loader and lifetime manager for the Default user's registry hive (`NTUSER.DAT`).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/DefaultUserHive.cs`.
//!
//! Loads `C:\Users\Default\NTUSER.DAT` (resolved via `GetDefaultUserProfileDirectoryW`) under
//! `HKEY_USERS\Zeroframe.DefaultUser.<guid32>` while Zeroframe uses it and unloads it afterwards.
//! Never loads any other user's profile.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_NOT_ALL_ASSIGNED, ERROR_PRIVILEGE_NOT_HELD,
    ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GetLastError, HANDLE,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_USERS, KEY_READ, KEY_WOW64_64KEY, RegCloseKey, RegLoadKeyW, RegOpenKeyExW,
    RegUnLoadKeyW,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenEventW, OpenProcessToken, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::GetDefaultUserProfileDirectoryW;
use windows::core::{PCWSTR, PWSTR};
use zeroframe_core::model::random_hex;
use zeroframe_core::platform::{PlatformError, PlatformResult, RegistryHold};

use crate::registry::read_subkeys;

/// Prefix shared by every Zeroframe mount under `HKEY_USERS`; older versions used this name alone.
const PREFIX: &str = "Zeroframe.DefaultUser";

const BACKUP_PRIVILEGE: &str = "SeBackupPrivilege";
const RESTORE_PRIVILEGE: &str = "SeRestorePrivilege";

static MOUNT: OnceLock<String> = OnceLock::new();
static GATE: Mutex<HiveState> = Mutex::new(HiveState::new());

#[allow(dead_code)] // Intentionally kept open for process lifetime so Windows retains the named event.
struct EventHandle(HANDLE);

// SAFETY: A Win32 event HANDLE is a kernel object handle safe to store under the global Mutex;
// it remains open for the lifetime of the process so other processes can detect this mount is active.
unsafe impl Send for EventHandle {}

struct HiveState {
    uses: usize,
    loaded: bool,
    in_use: Option<EventHandle>,
}

impl HiveState {
    const fn new() -> Self {
        Self {
            uses: 0,
            loaded: false,
            in_use: None,
        }
    }
}

struct CloseHandleGuard(HANDLE);

impl Drop for CloseHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was returned by OpenProcessToken/OpenEventW and is owned solely by this guard.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Manages mounting and unmounting the Default user's `NTUSER.DAT` under `HKEY_USERS`.
pub struct DefaultUserHive;

impl DefaultUserHive {
    /// Per-process mount key name under `HKEY_USERS`, e.g. `Zeroframe.DefaultUser.<32-hex>`.
    pub fn mount() -> &'static str {
        MOUNT.get_or_init(|| format!("{PREFIX}.{}", random_hex(16)))
    }

    /// The named kernel event marking `mount` as in use while its owning process runs.
    pub fn in_use_name(mount: &str) -> String {
        format!(r"Global\{mount}")
    }

    /// Mount names under `HKEY_USERS` left behind by crashed runs: the legacy un-suffixed name
    /// and per-process mounts whose owning process has exited. Never includes this process's own mount.
    pub fn stale_mounts(keys: &[String], is_running: impl Fn(&str) -> bool) -> Vec<&str> {
        let own = Self::mount();
        let dot_prefix = format!("{PREFIX}.");
        keys.iter()
            .filter(|key| {
                key.eq_ignore_ascii_case(PREFIX)
                    || (starts_with_ignore_ascii_case(key, &dot_prefix)
                        && !key.eq_ignore_ascii_case(own)
                        && !is_running(key))
            })
            .map(String::as_str)
            .collect()
    }

    /// Returns true if the process that loaded `mount` is still running (its named event exists).
    /// Never opens the other process itself.
    pub fn is_running(mount: &str) -> bool {
        let name = to_wide(&Self::in_use_name(mount));
        // SAFETY: `name` is a valid NUL-terminated UTF-16 string; we only probe existence of the named event.
        match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) } {
            Ok(handle) => {
                let _guard = CloseHandleGuard(handle);
                true
            }
            Err(err) => {
                // ERROR_ACCESS_DENIED means the event exists in another security context, so its process is running.
                err.code() == ERROR_ACCESS_DENIED.to_hresult()
            }
        }
    }

    /// Keeps the hive loaded, once something loads it, until the returned [`RegistryHold`] is dropped.
    pub fn hold() -> RegistryHold {
        let mut state = GATE.lock().unwrap_or_else(|e| e.into_inner());
        state.uses += 1;
        drop(state);
        RegistryHold::new(release_use)
    }

    /// Loads the hive if not already loaded and keeps it loaded until the returned [`RegistryHold`] is dropped.
    pub fn use_hive() -> PlatformResult<RegistryHold> {
        let mut state = GATE.lock().unwrap_or_else(|e| e.into_inner());
        if state.loaded && !is_mount_loaded(Self::mount()) {
            // Unloaded externally (reg unload, Registry Editor): reads would silently treat every key as absent.
            state.loaded = false;
            return Err(PlatformError::Io(
                "Another program unloaded the Default user's profile while Zeroframe used it. Try again."
                    .to_string(),
            ));
        }
        if !state.loaded {
            load_locked(&mut state)?;
        }
        state.uses += 1;
        drop(state);
        Ok(RegistryHold::new(release_use))
    }
}

fn release_use() {
    let mut state = GATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.uses > 0 {
        state.uses -= 1;
    }
    if state.uses == 0 && state.loaded {
        unload_locked(&mut state);
    }
}

fn load_locked(state: &mut HiveState) -> PlatformResult<()> {
    enable_privilege(BACKUP_PRIVILEGE)?;
    enable_privilege(RESTORE_PRIVILEGE)?;

    let mount = DefaultUserHive::mount();

    // Create the marker event before RegLoadKeyW so another process never sees an unmarked mount.
    if state.in_use.is_none() {
        let event_name = to_wide(&DefaultUserHive::in_use_name(mount));
        // SAFETY: `event_name` is a valid NUL-terminated UTF-16 string; manual-reset event starts nonsignaled.
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR(event_name.as_ptr())) }
            .map_err(|e| {
                PlatformError::Io(format!("Can't create Default user hive marker event: {e}"))
            })?;
        state.in_use = Some(EventHandle(handle));
    }

    // Unload any stale mounts left by crashed runs before loading our own mount.
    if let Ok(subkeys) = read_subkeys(HKEY_USERS) {
        for stale in DefaultUserHive::stale_mounts(&subkeys, DefaultUserHive::is_running) {
            let wide_stale = to_wide(stale);
            // SAFETY: `wide_stale` is a valid NUL-terminated UTF-16 subkey name under HKEY_USERS.
            let _ = unsafe { RegUnLoadKeyW(HKEY_USERS, PCWSTR(wide_stale.as_ptr())) };
        }
    }

    let profile_dir = default_user_profile_folder()?;
    let hive_file = PathBuf::from(&profile_dir).join("NTUSER.DAT");
    // RegLoadKeyW creates the file if it doesn't exist, so verify it exists first.
    if !hive_file.is_file() {
        return Err(PlatformError::NotFound(format!(
            "The Default user's profile has no NTUSER.DAT: {}",
            hive_file.display()
        )));
    }

    let wide_mount = to_wide(mount);
    let wide_file = to_wide(&hive_file.to_string_lossy());
    // SAFETY: Both `wide_mount` and `wide_file` are valid NUL-terminated UTF-16 strings.
    let err = unsafe {
        RegLoadKeyW(
            HKEY_USERS,
            PCWSTR(wide_mount.as_ptr()),
            PCWSTR(wide_file.as_ptr()),
        )
    };
    if err == ERROR_SUCCESS {
        state.loaded = true;
        return Ok(());
    }
    if err == ERROR_ACCESS_DENIED || err == ERROR_PRIVILEGE_NOT_HELD {
        return Err(PlatformError::PermissionDenied(
            "Loading the Default user's profile needs admin.".to_string(),
        ));
    }
    if err == ERROR_SHARING_VIOLATION {
        let another_zeroframe = read_subkeys(HKEY_USERS).is_ok_and(|keys| {
            keys.iter()
                .any(|k| starts_with_ignore_ascii_case(k, PREFIX))
        });
        return Err(PlatformError::Io(if another_zeroframe {
            "Another Zeroframe window or command is using the Default user's profile. Try again when it's done."
                .to_string()
        } else {
            "Another program has the Default user's profile open.".to_string()
        }));
    }
    Err(PlatformError::Io(format!(
        "Can't load the Default user's profile (Win32 error {}).",
        err.0
    )))
}

fn unload_locked(state: &mut HiveState) {
    let mount = DefaultUserHive::mount();
    let wide_mount = to_wide(mount);
    // Unload fails while any handle inside the hive is still open; retry 5x with 200ms sleep.
    for _ in 0..5 {
        // SAFETY: `wide_mount` is a valid NUL-terminated UTF-16 subkey name under HKEY_USERS.
        let err = unsafe { RegUnLoadKeyW(HKEY_USERS, PCWSTR(wide_mount.as_ptr())) };
        if err == ERROR_SUCCESS || !is_mount_loaded(mount) {
            state.loaded = false;
            return;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn is_mount_loaded(mount: &str) -> bool {
    let wide_mount = to_wide(mount);
    let mut handle = HKEY::default();
    // SAFETY: `wide_mount` is NUL-terminated UTF-16; `handle` receives the opened key on success.
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_USERS,
            PCWSTR(wide_mount.as_ptr()),
            Some(0),
            KEY_READ | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    if err == ERROR_SUCCESS {
        // SAFETY: `handle` was just opened by RegOpenKeyExW and is closed once here.
        let _ = unsafe { RegCloseKey(handle) };
        true
    } else {
        false
    }
}

fn enable_privilege(name: &str) -> PlatformResult<()> {
    let mut token = HANDLE::default();
    // SAFETY: GetCurrentProcess returns a pseudo-handle; `token` receives our process token handle.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .map_err(|e| {
        PlatformError::PermissionDenied(format!("Can't open process token for {name}: {e}"))
    })?;
    let _token_guard = CloseHandleGuard(token);

    let wide_name = to_wide(name);
    let mut luid = Default::default();
    // SAFETY: `wide_name` is a valid NUL-terminated UTF-16 privilege name; `luid` is valid out memory.
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(wide_name.as_ptr()), &mut luid) }
        .map_err(|e| PlatformError::Io(format!("Can't look up {name}: {e}")))?;

    let state = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: `token` is a valid token handle with TOKEN_ADJUST_PRIVILEGES and `state` has PrivilegeCount == 1.
    unsafe { AdjustTokenPrivileges(token, false, Some(&state), 0, None, None) }
        .map_err(|e| PlatformError::PermissionDenied(format!("Can't turn on {name}: {e}")))?;

    // AdjustTokenPrivileges returns TRUE even when the token does not hold the privilege, setting ERROR_NOT_ALL_ASSIGNED (1300).
    // SAFETY: GetLastError reads the calling thread's last-error code set by AdjustTokenPrivileges.
    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_NOT_ALL_ASSIGNED {
        return Err(PlatformError::PermissionDenied(format!(
            "Privilege {name} is not held."
        )));
    }
    Ok(())
}

fn default_user_profile_folder() -> PlatformResult<String> {
    let mut size: u32 = 0;
    // SAFETY: Passing None for lpprofiledir queries the required UTF-16 buffer length (including NUL).
    let _ = unsafe { GetDefaultUserProfileDirectoryW(None, &mut size) };
    if size == 0 {
        // SAFETY: Reads thread's last-error code from GetDefaultUserProfileDirectoryW.
        let err = unsafe { GetLastError() };
        return Err(PlatformError::Io(format!(
            "Can't find the Default user's profile (Win32 error {}).",
            err.0
        )));
    }
    let mut buf = vec![0u16; size as usize];
    // SAFETY: `buf` has capacity for `size` UTF-16 code units as reported by the sizing call.
    unsafe { GetDefaultUserProfileDirectoryW(Some(PWSTR(buf.as_mut_ptr())), &mut size) }
        .map_err(|e| PlatformError::Io(format!("Can't find the Default user's profile: {e}")))?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]))
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_has_prefix_and_32_hex_chars() {
        let mount = DefaultUserHive::mount();
        let suffix = mount
            .strip_prefix("Zeroframe.DefaultUser.")
            .expect("mount must start with prefix");
        assert_eq!(suffix.len(), 32);
        assert!(suffix.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            DefaultUserHive::in_use_name(mount),
            format!(r"Global\{mount}")
        );
    }

    #[test]
    fn stale_mounts_filters_legacy_dead_live_and_own() {
        let own = DefaultUserHive::mount().to_string();
        let keys = vec![
            "Zeroframe.DefaultUser".to_string(),
            "Zeroframe.DefaultUser.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            "Zeroframe.DefaultUser.bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            own.clone(),
            ".DEFAULT".to_string(),
            "S-1-5-18".to_string(),
        ];
        let stale = DefaultUserHive::stale_mounts(&keys, |k| {
            k.ends_with("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        });
        assert_eq!(
            stale,
            vec![
                "Zeroframe.DefaultUser",
                "Zeroframe.DefaultUser.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ]
        );
    }
}
