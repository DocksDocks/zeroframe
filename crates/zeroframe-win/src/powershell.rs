//! Windows PowerShell 5.1 runner for cmdlet-only Windows interfaces (Appx, NetAdapter,
//! DISM features, NetSecurity, NetQos, Defender, MMAgent).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/PowerShellRunner.cs`.

use serde::de::DeserializeOwned;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::WaitForSingleObject;
use zeroframe_core::platform::{PlatformError, PlatformResult};

/// Win32 process creation flag that suppresses console windows for spawned OS tools.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Default PowerShell script timeout (5 minutes), matching `PowerShellRunner.cs`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// Prefix written to stderr by our catch block when PowerShell reports PermissionDenied / 0x80070005.
pub const ACCESS_DENIED_MARKER: &str = "ZF-ACCESS-DENIED ";

// PowerShell ends a single-quoted string at any of these, not only the ASCII apostrophe.
const SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

/// Returns `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`.
pub fn executable_path() -> PathBuf {
    system_directory().join(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// Returns the Windows `System32` directory via `GetSystemDirectoryW`.
pub(crate) fn system_directory() -> PathBuf {
    let mut buf = vec![0u16; 260];
    // SAFETY: `GetSystemDirectoryW` writes at most `buf.len()` UTF-16 units and returns the
    // required length (excluding NUL when it fits, or including NUL when a larger buffer is needed).
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        // SAFETY: `buf` has been resized to at least `len + 1` UTF-16 units.
        let len2 = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len2 > 0 && len2 < buf.len() {
            return PathBuf::from(String::from_utf16_lossy(&buf[..len2]));
        }
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    PathBuf::from(root).join("System32")
}

/// Quotes a value as a PowerShell single-quoted string literal (doubling every quote character
/// PowerShell recognizes as a single-quote delimiter).
pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        out.push(ch);
        if SINGLE_QUOTES.contains(&ch) {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Wraps a PowerShell snippet so errors are written as plain text on stderr, progress/warning/info
/// streams cannot corrupt stdout JSON, and access-denied errors are tagged with `ZF-ACCESS-DENIED `.
pub fn wrap_script(script: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $WarningPreference = 'SilentlyContinue'\n\
         $InformationPreference = 'SilentlyContinue'\n\
         [Console]::OutputEncoding = [Text.Encoding]::UTF8\n\
         try {{\n\
         {script}\n\
         }} catch {{\n\
           $message = $_.Exception.Message\n\
           if ($_.CategoryInfo.Category -eq 'PermissionDenied' -or $_.Exception.HResult -eq -2147024891) {{ $message = '{ACCESS_DENIED_MARKER}' + $message }}\n\
           [Console]::Error.WriteLine($message)\n\
           exit 1\n\
         }}"
    )
}

/// Encodes a wrapped script as UTF-16LE Base64 for PowerShell's `-EncodedCommand` parameter.
pub fn encode_command(script: &str) -> String {
    let wrapped = wrap_script(script);
    let mut utf16_le = Vec::with_capacity(wrapped.len() * 2);
    for unit in wrapped.encode_utf16() {
        utf16_le.extend_from_slice(&unit.to_le_bytes());
    }
    base64_encode(&utf16_le)
}

/// Runs a PowerShell script and returns its UTF-8 stdout.
pub fn run(script: &str, timeout: Option<Duration>) -> PlatformResult<String> {
    run_with_env(script, timeout, &[])
}

/// Runs a PowerShell script with optional extra environment variable overrides and returns stdout.
///
/// `PSModulePath` is always removed from the child environment so Windows PowerShell 5.1 builds
/// its own default module path even when Zeroframe was launched from a PowerShell 7 shell.
pub fn run_with_env(
    script: &str,
    timeout: Option<Duration>,
    extra_env: &[(&str, Option<&str>)],
) -> PlatformResult<String> {
    let exe = executable_path();
    let encoded = encode_command(script);

    let mut cmd = Command::new(&exe);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
    ])
    .arg(&encoded)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .creation_flags(CREATE_NO_WINDOW);

    for (key, value) in extra_env {
        match value {
            Some(v) => {
                cmd.env(key, v);
            }
            None => {
                cmd.env_remove(key);
            }
        }
    }
    // Always remove PSModulePath after any extra_env seeding, matching PowerShellRunner.cs.
    cmd.env_remove("PSModulePath");

    let mut child = cmd
        .spawn()
        .map_err(|e| PlatformError::other(format!("Couldn't start PowerShell: {e}")))?;

    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| PlatformError::other("Couldn't capture PowerShell stdout."))?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| PlatformError::other("Couldn't capture PowerShell stderr."))?;

    // Drain stdout and stderr concurrently on helper threads so large output never deadlocks on
    // full OS pipe buffers.
    let stdout_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    let wait_ms = duration_to_wait_ms(timeout.unwrap_or(DEFAULT_TIMEOUT));
    let raw_handle = HANDLE(child.as_raw_handle());
    // SAFETY: `raw_handle` is the valid Win32 process handle owned by `child`, which stays alive
    // for the duration of `WaitForSingleObject`.
    let wait_result = unsafe { WaitForSingleObject(raw_handle, wait_ms) };

    if wait_result == WAIT_TIMEOUT {
        let _ = child.kill();
        let _ = child.wait();
        return Err(PlatformError::other("PowerShell timed out."));
    }
    if wait_result != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(PlatformError::other(format!(
            "Failed waiting for PowerShell (wait status 0x{:08X}).",
            wait_result.0
        )));
    }

    let status = child.wait().map_err(|e| {
        PlatformError::other(format!("Couldn't collect PowerShell exit status: {e}"))
    })?;
    let stdout_bytes = stdout_thread.join().unwrap_or_default();
    let stderr_bytes = stderr_thread.join().unwrap_or_default();

    if !status.success() {
        let stderr_text = decode_utf8_trimmed(&stderr_bytes);
        return Err(classify_error(stderr_text, status.code()));
    }

    let stdout_text = String::from_utf8_lossy(&stdout_bytes);
    Ok(stdout_text
        .strip_prefix('\u{FEFF}')
        .unwrap_or(&stdout_text)
        .to_owned())
}

/// Runs a PowerShell script and discards stdout, failing on non-zero exit or timeout.
pub fn run_ok(script: &str, timeout: Option<Duration>) -> PlatformResult<()> {
    run(script, timeout).map(|_| ())
}

/// Runs a PowerShell script whose stdout is JSON and deserializes it into `T`.
///
/// Empty stdout is treated as JSON `null`, so `run_json::<Option<Row>>` returns `Ok(None)` while
/// non-optional types fail with `PlatformError::InvalidData`.
pub fn run_json<T: DeserializeOwned>(script: &str, timeout: Option<Duration>) -> PlatformResult<T> {
    let raw = run(script, timeout)?;
    let trimmed = raw.trim();
    let json = if trimmed.is_empty() { "null" } else { trimmed };
    serde_json::from_str::<T>(json).map_err(|e| {
        if trimmed.is_empty() || trimmed == "null" {
            PlatformError::invalid_data("PowerShell returned no data.")
        } else {
            PlatformError::invalid_data(format!("PowerShell returned invalid JSON: {e}"))
        }
    })
}

fn decode_utf8_trimmed(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{FEFF}')
        .unwrap_or(&text)
        .trim()
        .to_owned()
}

fn classify_error(message: String, exit_code: Option<i32>) -> PlatformError {
    if let Some(rest) = message.strip_prefix(ACCESS_DENIED_MARKER) {
        return PlatformError::permission_denied(rest);
    }
    let lower = message.to_ascii_lowercase();
    if lower.contains("access is denied")
        || lower.contains("access denied")
        || message.contains("0x80070005")
    {
        return PlatformError::permission_denied(message);
    }
    if !message.is_empty() {
        PlatformError::other(message)
    } else {
        PlatformError::other(format!(
            "PowerShell exited with {}.",
            exit_code.unwrap_or(-1)
        ))
    }
}

pub(crate) fn duration_to_wait_ms(duration: Duration) -> u32 {
    let millis = duration.as_millis();
    if millis >= u32::MAX as u128 {
        // Reserve 0xFFFFFFFF (INFINITE) so callers always get a bounded wait.
        u32::MAX - 1
    } else {
        millis as u32
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, remainder) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }
    match remainder {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_doubles_ascii_and_unicode_single_quotes() {
        assert_eq!(quote("plain"), "'plain'");
        assert_eq!(quote("it's"), "'it''s'");
        assert_eq!(
            quote("a\u{2018}b\u{2019}c\u{201A}d\u{201B}e"),
            "'a\u{2018}\u{2018}b\u{2019}\u{2019}c\u{201A}\u{201A}d\u{201B}\u{201B}e'"
        );
    }

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn classify_error_detects_marker_and_fallbacks() {
        assert_eq!(
            classify_error(format!("{ACCESS_DENIED_MARKER}denied"), Some(1)),
            PlatformError::PermissionDenied("denied".to_string())
        );
        assert_eq!(
            classify_error("Access is denied.".to_string(), Some(1)),
            PlatformError::PermissionDenied("Access is denied.".to_string())
        );
        assert_eq!(
            classify_error("CIM error: access denied".to_string(), Some(1)),
            PlatformError::PermissionDenied("CIM error: access denied".to_string())
        );
        assert_eq!(
            classify_error("HRESULT 0x80070005".to_string(), Some(1)),
            PlatformError::PermissionDenied("HRESULT 0x80070005".to_string())
        );
        assert_eq!(
            classify_error("boom".to_string(), Some(1)),
            PlatformError::Other("boom".to_string())
        );
        assert_eq!(
            classify_error(String::new(), Some(2)),
            PlatformError::Other("PowerShell exited with 2.".to_string())
        );
    }

    #[test]
    fn executable_path_points_to_windows_powershell() {
        let path = executable_path();
        let text = path.to_string_lossy().to_ascii_lowercase();
        assert!(text.ends_with(r"\windowspowershell\v1.0\powershell.exe"));
    }
}
