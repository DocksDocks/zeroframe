//! Windows Registry adapter built directly on `advapi32.dll` (`KEY_WOW64_64KEY` and raw
//! `RegQueryValueExW` without environment variable expansion).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsRegistry.cs`.

use std::borrow::Cow;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
    ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, FILETIME, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_ENUMERATE_SUB_KEYS,
    KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_BINARY,
    REG_DWORD, REG_DWORD_BIG_ENDIAN, REG_EXPAND_SZ, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE,
    REG_QWORD, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyExW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, PWSTR};
use zeroframe_core::model::{RegHive, RegNative, RegValue, UtcTime};
use zeroframe_core::platform::{PlatformError, PlatformResult, Registry, RegistryHold};

use crate::default_user_hive::DefaultUserHive;

struct RawKey(HKEY);

impl Drop for RawKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was opened by RegOpenKeyExW/RegCreateKeyExW and is owned solely by this guard.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

/// Owned Windows registry key handle with its WOW64 view flag.
///
/// Fields drop in declaration order, so `raw` (`RegCloseKey`) always closes before `_hold`
/// potentially unloads `DefaultUser`.
pub struct RegKey {
    raw: RawKey,
    view: REG_SAM_FLAGS,
    _hold: Option<RegistryHold>,
}

impl RegKey {
    /// Returns the raw Win32 `HKEY` handle.
    pub fn raw(&self) -> HKEY {
        self.raw.0
    }

    /// Opens a direct or nested subkey using this key's WOW64 view (`KEY_READ | view`).
    /// Returns `Ok(None)` if the subkey does not exist.
    pub fn open_subkey(&self, path: &str) -> PlatformResult<Option<RegKey>> {
        let hold = self._hold.as_ref().map(|_| DefaultUserHive::hold());
        let Some(raw) = open_raw(self.raw.0, path, KEY_READ | self.view)? else {
            return Ok(None);
        };
        Ok(Some(RegKey {
            raw,
            view: self.view,
            _hold: hold,
        }))
    }

    /// Lists direct subkey names of this key.
    pub fn subkey_names(&self) -> PlatformResult<Vec<String>> {
        read_subkeys(self.raw.0)
    }

    /// Reads a registry value without expanding `%VAR%` environment strings.
    pub fn get_value(&self, name: &str) -> PlatformResult<Option<RegValue>> {
        read_value(self.raw.0, name)
    }

    /// Reads a string (`REG_SZ` or `REG_EXPAND_SZ`, unexpanded) value.
    pub fn get_string(&self, name: &str) -> PlatformResult<Option<String>> {
        match read_value(self.raw.0, name)? {
            Some(v) => match v.to_native() {
                Ok(RegNative::String(s) | RegNative::ExpandString(s)) => Ok(Some(s)),
                _ => Ok(None),
            },
            None => Ok(None),
        }
    }

    /// Reads a `REG_MULTI_SZ` value.
    pub fn get_multi_string(&self, name: &str) -> PlatformResult<Option<Vec<String>>> {
        match read_value(self.raw.0, name)? {
            Some(v) => match v.to_native() {
                Ok(RegNative::MultiString(items)) => Ok(Some(items)),
                _ => Ok(None),
            },
            None => Ok(None),
        }
    }

    /// Returns this key's last-write timestamp as a raw 64-bit Win32 `FILETIME`.
    pub fn last_write_filetime(&self) -> PlatformResult<u64> {
        query_last_write_filetime(self.raw.0)
    }
}

/// Live Windows implementation of [`Registry`], always targeting the 64-bit registry view (`KEY_WOW64_64KEY`).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsRegistry;

impl WindowsRegistry {
    pub fn new() -> Self {
        Self
    }
}

impl Registry for WindowsRegistry {
    fn key_exists(&self, hive: RegHive, path: &str) -> PlatformResult<bool> {
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let key = open_raw(base_hkey(hive), &sub, KEY_READ | KEY_WOW64_64KEY)?;
        Ok(key.is_some())
    }

    fn sub_key_names(&self, hive: RegHive, path: &str) -> PlatformResult<Vec<String>> {
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let Some(key) = open_raw(
            base_hkey(hive),
            &sub,
            KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
        )?
        else {
            return Ok(Vec::new());
        };
        read_subkeys(key.0)
    }

    fn get(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<Option<RegValue>> {
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let Some(key) = open_raw(base_hkey(hive), &sub, KEY_QUERY_VALUE | KEY_WOW64_64KEY)? else {
            return Ok(None);
        };
        read_value(key.0, name)
    }

    fn set(&self, hive: RegHive, path: &str, name: &str, value: &RegValue) -> PlatformResult<()> {
        let native = value
            .to_native()
            .map_err(|e| PlatformError::InvalidData(e.to_string()))?;
        let (reg_type, bytes) = encode_native(&native);

        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let key = create_raw(base_hkey(hive), &sub, KEY_SET_VALUE | KEY_WOW64_64KEY)?;
        let wide_name = to_wide(name);
        // SAFETY: `key.0` is an open writable HKEY, `wide_name` is NUL-terminated UTF-16 (empty ""
        // addresses the default value), and `bytes` is a valid slice formatted for `reg_type`.
        let err = unsafe {
            RegSetValueExW(
                key.0,
                PCWSTR(wide_name.as_ptr()),
                Some(0),
                reg_type,
                Some(&bytes),
            )
        };
        check_reg_error(err, &format!("set registry value {hive}\\{path}\\{name}"))
    }

    fn delete(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<()> {
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let Some(key) = open_raw(base_hkey(hive), &sub, KEY_SET_VALUE | KEY_WOW64_64KEY)? else {
            return Ok(());
        };
        let wide_name = to_wide(name);
        // SAFETY: `key.0` is open with KEY_SET_VALUE; `wide_name` is NUL-terminated UTF-16.
        let err = unsafe { RegDeleteValueW(key.0, PCWSTR(wide_name.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            check_reg_error(
                err,
                &format!("delete registry value {hive}\\{path}\\{name}"),
            )
        }
    }

    fn create_key(&self, hive: RegHive, path: &str) -> PlatformResult<()> {
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        let _key = create_raw(base_hkey(hive), &sub, KEY_READ | KEY_WOW64_64KEY)?;
        Ok(())
    }

    fn delete_key_if_empty(&self, hive: RegHive, path: &str) -> PlatformResult<bool> {
        // The DefaultUser hive root is where NTUSER.DAT is mounted; never delete a hive root.
        if path.is_empty() {
            return Ok(false);
        }
        let _hold = use_hive(hive)?;
        let sub = sub_path(hive, path);
        {
            let Some(key) = open_raw(base_hkey(hive), &sub, KEY_QUERY_VALUE | KEY_WOW64_64KEY)?
            else {
                return Ok(true);
            };
            let (subkeys, values) = query_key_counts(key.0)?;
            if subkeys > 0 || values > 0 {
                return Ok(false);
            }
        }
        let wide_sub = to_wide(&sub);
        // SAFETY: `wide_sub` is a NUL-terminated UTF-16 subkey path under a predefined base HKEY.
        let err = unsafe {
            RegDeleteKeyExW(
                base_hkey(hive),
                PCWSTR(wide_sub.as_ptr()),
                KEY_WOW64_64KEY.0,
                Some(0),
            )
        };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            Ok(true)
        } else {
            check_reg_error(err, &format!("delete registry key {hive}\\{path}"))?;
            Ok(true)
        }
    }

    fn hold(&self, hive: RegHive) -> PlatformResult<RegistryHold> {
        match hive {
            RegHive::DefaultUser => Ok(DefaultUserHive::hold()),
            _ => Ok(RegistryHold::noop()),
        }
    }
}

/// Opens a read-only registry key in the 64-bit view (`KEY_READ | KEY_WOW64_64KEY`).
/// Returns `Ok(None)` if the key does not exist.
pub fn open_key_64(hive: RegHive, path: &str) -> PlatformResult<Option<RegKey>> {
    open_key_view(hive, path, KEY_WOW64_64KEY)
}

/// Opens a read-only registry key in the 32-bit view (`KEY_READ | KEY_WOW64_32KEY`),
/// e.g. for `WOW6432Node` `Uninstall` enumeration in `checklist_sources.rs`.
/// Returns `Ok(None)` if the key does not exist.
pub fn open_key_32(hive: RegHive, path: &str) -> PlatformResult<Option<RegKey>> {
    open_key_view(hive, path, KEY_WOW64_32KEY)
}

/// Lists direct subkey names of an already-open `HKEY`.
pub fn read_subkeys(key: HKEY) -> PlatformResult<Vec<String>> {
    let mut count: u32 = 0;
    let mut max_name_len: u32 = 0;
    // SAFETY: `key` is a valid HKEY; out pointers are valid stack locations for counts/max length.
    let err = unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut count),
            Some(&mut max_name_len),
            None,
            None,
            None,
            None,
            None,
            None,
        )
    };
    check_reg_error(err, "query registry subkey count")?;

    let mut names = Vec::with_capacity(count as usize);
    let mut buf_len = (max_name_len as usize).max(255) + 1;
    let mut buf = vec![0u16; buf_len];

    let mut index: u32 = 0;
    loop {
        let mut cch = buf.len() as u32;
        // SAFETY: `key` is valid and `buf` has space for `cch` UTF-16 code units.
        let err = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut cch,
                None,
                None,
                None,
                None,
            )
        };
        if err == ERROR_NO_MORE_ITEMS {
            break;
        }
        if err == ERROR_MORE_DATA {
            buf_len = buf_len.saturating_mul(2).max(512);
            buf.resize(buf_len, 0);
            continue;
        }
        check_reg_error(err, "enumerate registry subkeys")?;
        names.push(String::from_utf16_lossy(&buf[..cch as usize]));
        index += 1;
    }
    Ok(names)
}

/// Reads a single registry value from an already-open `HKEY` using raw `RegQueryValueExW`
/// (without expanding `%VAR%` in `REG_EXPAND_SZ`).
/// Returns `Ok(None)` when the value does not exist.
pub fn read_value(key: HKEY, name: &str) -> PlatformResult<Option<RegValue>> {
    let wide_name = to_wide(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;

    // SAFETY: `key` is valid; `wide_name` is NUL-terminated UTF-16 ("" queries the default value).
    let err = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check_reg_error(err, &format!("query registry value '{name}'"))?;

    let mut buf = vec![0u8; byte_len as usize];
    for attempt in 0..4 {
        let mut size = buf.len() as u32;
        let ptr = if buf.is_empty() {
            None
        } else {
            Some(buf.as_mut_ptr())
        };
        // SAFETY: `key` is valid; `ptr` (when Some) points to `size` writable bytes in `buf`.
        let err = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut value_type),
                ptr,
                Some(&mut size),
            )
        };
        if err == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if err == ERROR_MORE_DATA && attempt < 3 {
            buf.resize(size as usize, 0);
            continue;
        }
        check_reg_error(err, &format!("read registry value '{name}'"))?;
        if ptr.is_none() && size > 0 {
            if attempt < 3 {
                buf.resize(size as usize, 0);
                continue;
            }
            return Err(PlatformError::Io(format!(
                "Registry value '{name}' kept growing while reading."
            )));
        }
        buf.truncate(size as usize);
        break;
    }

    Ok(Some(decode_raw_value(value_type, &buf)?))
}

/// Reads the last-write timestamp of `hive\path` as a raw 64-bit Win32 `FILETIME`
/// (100-ns ticks since 1601-01-01T00:00:00Z). Returns `Ok(None)` when the key does not exist.
pub fn key_last_write_filetime(hive: RegHive, path: &str) -> PlatformResult<Option<u64>> {
    let Some(key) = open_key_64(hive, path)? else {
        return Ok(None);
    };
    key.last_write_filetime().map(Some)
}

/// Convenience wrapper converting [`key_last_write_filetime`] to [`UtcTime`].
pub fn key_last_write_utc(hive: RegHive, path: &str) -> PlatformResult<Option<UtcTime>> {
    Ok(key_last_write_filetime(hive, path)?.map(UtcTime::from_filetime))
}

fn open_key_view(hive: RegHive, path: &str, view: REG_SAM_FLAGS) -> PlatformResult<Option<RegKey>> {
    let hold = use_hive(hive)?;
    let sub = sub_path(hive, path);
    let Some(raw) = open_raw(base_hkey(hive), &sub, KEY_READ | view)? else {
        return Ok(None);
    };
    Ok(Some(RegKey {
        raw,
        view,
        _hold: hold,
    }))
}

fn use_hive(hive: RegHive) -> PlatformResult<Option<RegistryHold>> {
    match hive {
        RegHive::DefaultUser => DefaultUserHive::use_hive().map(Some),
        _ => Ok(None),
    }
}

fn base_hkey(hive: RegHive) -> HKEY {
    match hive {
        RegHive::Hklm => HKEY_LOCAL_MACHINE,
        RegHive::Hkcu => HKEY_CURRENT_USER,
        RegHive::Hku | RegHive::DefaultUser => HKEY_USERS,
    }
}

fn sub_path(hive: RegHive, path: &str) -> Cow<'_, str> {
    if hive != RegHive::DefaultUser {
        return Cow::Borrowed(path);
    }
    let mount = DefaultUserHive::mount();
    if path.is_empty() {
        Cow::Borrowed(mount)
    } else {
        Cow::Owned(format!(r"{mount}\{path}"))
    }
}

fn open_raw(parent: HKEY, subkey: &str, sam: REG_SAM_FLAGS) -> PlatformResult<Option<RawKey>> {
    let wide = to_wide(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `parent` is a valid/predefined HKEY; `wide` is NUL-terminated UTF-16; `handle` receives the opened key.
    let err = unsafe { RegOpenKeyExW(parent, PCWSTR(wide.as_ptr()), Some(0), sam, &mut handle) };
    if err == ERROR_SUCCESS {
        Ok(Some(RawKey(handle)))
    } else if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
        Ok(None)
    } else {
        check_reg_error(err, &format!("open registry key '{subkey}'"))?;
        Ok(None)
    }
}

fn create_raw(parent: HKEY, subkey: &str, sam: REG_SAM_FLAGS) -> PlatformResult<RawKey> {
    let wide = to_wide(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `parent` is a valid/predefined HKEY; `wide` is NUL-terminated UTF-16; `handle` receives the created/opened key.
    let err = unsafe {
        RegCreateKeyExW(
            parent,
            PCWSTR(wide.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            sam,
            None,
            &mut handle,
            None,
        )
    };
    check_reg_error(err, &format!("create registry key '{subkey}'"))?;
    Ok(RawKey(handle))
}

fn query_key_counts(key: HKEY) -> PlatformResult<(u32, u32)> {
    let mut subkeys: u32 = 0;
    let mut values: u32 = 0;
    // SAFETY: `key` is an open HKEY with KEY_QUERY_VALUE; out pointers are valid stack locals.
    let err = unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    check_reg_error(err, "query registry key info")?;
    Ok((subkeys, values))
}

fn query_last_write_filetime(key: HKEY) -> PlatformResult<u64> {
    let mut ft = FILETIME::default();
    // SAFETY: `key` is an open HKEY with KEY_QUERY_VALUE; `ft` receives the FILETIME struct.
    let err = unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&mut ft),
        )
    };
    check_reg_error(err, "query registry key last-write time")?;
    Ok(((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64))
}

fn check_reg_error(err: WIN32_ERROR, action: &str) -> PlatformResult<()> {
    if err == ERROR_SUCCESS {
        Ok(())
    } else if err == ERROR_ACCESS_DENIED {
        Err(PlatformError::PermissionDenied(format!(
            "Access denied trying to {action}."
        )))
    } else if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
        Err(PlatformError::NotFound(format!(
            "Not found trying to {action}."
        )))
    } else {
        Err(PlatformError::Io(format!(
            "Couldn't {action} (Win32 error {}).",
            err.0
        )))
    }
}

fn encode_native(native: &RegNative) -> (REG_VALUE_TYPE, Vec<u8>) {
    match native {
        RegNative::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
        RegNative::Qword(v) => (REG_QWORD, v.to_le_bytes().to_vec()),
        RegNative::String(s) => (REG_SZ, encode_utf16_nul(s)),
        RegNative::ExpandString(s) => (REG_EXPAND_SZ, encode_utf16_nul(s)),
        RegNative::MultiString(items) => (REG_MULTI_SZ, encode_multi_sz(items)),
        RegNative::Binary(bytes) => (REG_BINARY, bytes.clone()),
    }
}

fn decode_raw_value(kind: REG_VALUE_TYPE, bytes: &[u8]) -> PlatformResult<RegValue> {
    match kind {
        REG_DWORD => {
            if bytes.len() < 4 {
                return Err(PlatformError::InvalidData(format!(
                    "REG_DWORD value had {} bytes, expected 4.",
                    bytes.len()
                )));
            }
            let v = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(RegValue::dword(v))
        }
        REG_DWORD_BIG_ENDIAN => {
            if bytes.len() < 4 {
                return Err(PlatformError::InvalidData(format!(
                    "REG_DWORD_BIG_ENDIAN value had {} bytes, expected 4.",
                    bytes.len()
                )));
            }
            let v = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(RegValue::dword(v))
        }
        REG_QWORD => {
            if bytes.len() < 8 {
                return Err(PlatformError::InvalidData(format!(
                    "REG_QWORD value had {} bytes, expected 8.",
                    bytes.len()
                )));
            }
            let v = u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            Ok(RegValue::qword(v))
        }
        REG_SZ => Ok(RegValue::string(decode_utf16_sz(bytes))),
        REG_EXPAND_SZ => Ok(RegValue::expand_string(decode_utf16_sz(bytes))),
        REG_MULTI_SZ => Ok(RegValue::multi_string(decode_multi_sz(bytes))),
        _ => Ok(RegValue::binary(bytes)),
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s
        .encode_utf16()
        .take_while(|&u| u != 0)
        .chain(std::iter::once(0))
        .collect();
    u16s_to_le_bytes(&units)
}

fn encode_multi_sz(items: &[String]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for item in items {
        units.extend(item.encode_utf16().filter(|&u| u != 0));
        units.push(0);
    }
    // Always double-NUL terminated per Win32 REG_MULTI_SZ specification (empty list -> [0, 0]).
    units.push(0);
    if units.len() == 1 {
        units.push(0);
    }
    u16s_to_le_bytes(&units)
}

fn decode_utf16_sz(bytes: &[u8]) -> String {
    let units = le_bytes_to_u16s(bytes);
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

fn decode_multi_sz(bytes: &[u8]) -> Vec<String> {
    let units = le_bytes_to_u16s(bytes);
    let mut out = Vec::new();
    let mut start = 0;
    while start < units.len() {
        if units[start] == 0 {
            break;
        }
        let mut end = start;
        while end < units.len() && units[end] != 0 {
            end += 1;
        }
        out.push(String::from_utf16_lossy(&units[start..end]));
        start = end + 1;
    }
    out
}

fn u16s_to_le_bytes(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len() * 2);
    for &u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn le_bytes_to_u16s(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect()
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_registry_encodings() {
        let cases = [
            RegValue::dword(0xDEADBEEF),
            RegValue::qword(0x0123_4567_89AB_CDEF),
            RegValue::string(""),
            RegValue::string("hello"),
            RegValue::expand_string(r"%SystemRoot%\System32\cmd.exe"),
            RegValue::multi_string(Vec::<String>::new()),
            RegValue::multi_string(["alpha", "beta", "gamma"]),
            RegValue::binary(&[]),
            RegValue::binary(&[0x90, 0x12, 0x07, 0x80]),
        ];
        for val in cases {
            let native = val.to_native().unwrap();
            let (kind, bytes) = encode_native(&native);
            let decoded = decode_raw_value(kind, &bytes).unwrap();
            assert!(val.same_as(&decoded), "failed roundtrip for {val:?}");
        }
    }

    #[test]
    fn string_and_multi_string_nul_termination() {
        let (kind, bytes) = encode_native(&RegNative::String(String::new()));
        assert_eq!(kind, REG_SZ);
        assert_eq!(bytes, vec![0, 0]);

        let (kind, bytes) = encode_native(&RegNative::MultiString(Vec::new()));
        assert_eq!(kind, REG_MULTI_SZ);
        assert_eq!(bytes, vec![0, 0, 0, 0]);

        let (kind, bytes) = encode_native(&RegNative::MultiString(vec!["a".into(), "b".into()]));
        assert_eq!(kind, REG_MULTI_SZ);
        assert_eq!(bytes, vec![b'a', 0, 0, 0, b'b', 0, 0, 0, 0, 0]);
    }

    #[test]
    fn refuses_deleting_default_user_root() {
        let reg = WindowsRegistry::new();
        assert!(!reg.delete_key_if_empty(RegHive::DefaultUser, "").unwrap());
    }

    #[test]
    fn read_only_hklm_probe() {
        let reg = WindowsRegistry::new();
        assert!(
            reg.key_exists(
                RegHive::Hklm,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
            )
            .unwrap()
        );
        let prod = reg
            .get(
                RegHive::Hklm,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                "ProductName",
            )
            .unwrap();
        assert!(prod.is_some());
        let ft = key_last_write_filetime(
            RegHive::Hklm,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        )
        .unwrap();
        assert!(ft.is_some_and(|t| t > 0));
    }
}
