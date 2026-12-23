//! Registry Editor (`.reg`) import format serializer (KB 310516).
//! Faithful Rust port of `Zeroframe.Core/Engine/RegFile.cs`.
//!
//! Writes UTF-16 little-endian with BOM (`0xFF 0xFE`) and CRLF (`\r\n`) line endings.
//! Never writes key-deletion syntax (`[-key]`); value deletion uses `"name"=-`.

use crate::engine::registry_backup::DEFAULT_USER_MOUNT;
use crate::model::{RegHive, RegNative, RegValue};

pub const VERSION: &str = "Windows Registry Editor Version 5.00";
pub const NEW_LINE: &str = "\r\n";

/// The key's full path as Registry Editor names it. `DefaultUser` is mounted under
/// `HKEY_USERS\ZeroframeDefaultUser`.
pub fn key_path(hive: RegHive, path: &str) -> String {
    let root = match hive {
        RegHive::Hklm => "HKEY_LOCAL_MACHINE".to_string(),
        RegHive::Hkcu => "HKEY_CURRENT_USER".to_string(),
        RegHive::Hku => "HKEY_USERS".to_string(),
        RegHive::DefaultUser => format!(r"HKEY_USERS\{DEFAULT_USER_MOUNT}"),
    };
    if path.is_empty() {
        root
    } else {
        format!(r"{root}\{path}")
    }
}

/// The `[keyPath]` header line; an import creates the key when missing.
pub fn key(key_path: &str) -> String {
    format!("[{key_path}]")
}

/// A value line; `None` writes `-` (delete value). Empty `name` writes `@` (default value).
pub fn value(name: &str, value: Option<&RegValue>) -> Result<String, String> {
    let lhs = if name.is_empty() {
        "@".to_string()
    } else {
        quoted(name)
    };
    let rhs = match value {
        None => "-".to_string(),
        Some(v) => data(v)?,
    };
    Ok(format!("{lhs}={rhs}"))
}

/// Encodes `.reg` text as UTF-16 little-endian bytes preceded by its BOM (`0xFF, 0xFE`).
pub fn encode(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Decodes a UTF-16 LE `.reg` byte buffer (stripping a leading BOM if present).
pub fn decode(bytes: &[u8]) -> Result<String, String> {
    let body = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        &bytes[2..]
    } else {
        bytes
    };
    if !body.len().is_multiple_of(2) {
        return Err("Odd byte length in UTF-16 LE .reg file".to_string());
    }
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

fn data(value: &RegValue) -> Result<String, String> {
    match value.to_native().map_err(|e| e.to_string())? {
        RegNative::Dword(dword) => Ok(format!("dword:{dword:08x}")),
        RegNative::Qword(qword) => Ok(format!("hex(b):{}", hex(&qword.to_le_bytes()))),
        RegNative::ExpandString(text) => Ok(format!("hex(2):{}", hex(&terminated_utf16(&text)))),
        // Quotes hold no line break or other control character: those strings go as REG_SZ hex(1).
        RegNative::String(text) => {
            if text.chars().any(char::is_control) {
                Ok(format!("hex(1):{}", hex(&terminated_utf16(&text))))
            } else {
                Ok(quoted(&text))
            }
        }
        RegNative::MultiString(lines) => {
            let mut raw = Vec::new();
            for line in lines {
                raw.extend_from_slice(&terminated_utf16(&line));
            }
            raw.extend_from_slice(&[0, 0]);
            Ok(format!("hex(7):{}", hex(&raw)))
        }
        RegNative::Binary(bytes) => Ok(format!("hex:{}", hex(&bytes))),
    }
}

fn quoted(text: &str) -> String {
    let escaped = text.replace('\\', r"\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn terminated_utf16(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 3 - 1);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_utf16_le_with_bom_and_formats_values() {
        assert_eq!(
            key_path(RegHive::Hklm, r"SOFTWARE\Test"),
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Test"
        );
        assert_eq!(
            key_path(RegHive::DefaultUser, r"Control Panel\Desktop"),
            r"HKEY_USERS\ZeroframeDefaultUser\Control Panel\Desktop"
        );
        assert_eq!(
            value("Count", Some(&RegValue::dword(16))).unwrap(),
            "\"Count\"=dword:00000010"
        );
        assert_eq!(value("", None).unwrap(), "@=-");
        assert_eq!(
            value("Path", Some(&RegValue::string(r#"C:\a "b""#))).unwrap(),
            r#""Path"="C:\\a \"b\"""#
        );
        assert_eq!(
            value("Q", Some(&RegValue::qword(0x0102_0304_0506_0708))).unwrap(),
            "\"Q\"=hex(b):08,07,06,05,04,03,02,01"
        );
        assert_eq!(
            value("Bin", Some(&RegValue::binary(&[0x90, 0x0A]))).unwrap(),
            "\"Bin\"=hex:90,0a"
        );

        let encoded = encode("A\r\n");
        assert_eq!(encoded, vec![0xFF, 0xFE, b'A', 0, b'\r', 0, b'\n', 0]);
        assert_eq!(decode(&encoded).unwrap(), "A\r\n");
    }
}
