//! Line-preserving `.ini` editor and filesystem adapter matching `Zeroframe.Core/Platform/IniDocument.cs`.

use crate::platform::{IniFiles, PlatformError, PlatformResult};
use std::fs;
use std::path::{Path, PathBuf};

/// Supported strict text encodings for `.ini` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IniEncoding {
    Utf8,
    Utf8Bom,
    Utf16LeBom,
    Utf16BeBom,
}

/// Line-level `.ini` editor that preserves untouched lines, comments, order, blank lines,
/// line endings, and encoding (UTF-8 with/without BOM, UTF-16 LE/BE with BOM).
/// Section and key names compare case-insensitively, like Unreal's config reader.
#[derive(Debug, Clone)]
pub struct IniDocument {
    lines: Vec<String>,
    newline: &'static str,
    ends_with_newline: bool,
    encoding: IniEncoding,
}

impl IniDocument {
    /// Loads and strictly decodes an `.ini` file from disk.
    pub fn load(path: impl AsRef<Path>) -> PlatformResult<Self> {
        let path = path.as_ref();
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes, &path.display().to_string())
    }

    /// Strictly decodes an `.ini` document from raw bytes (UTF-8 or BOM-marked UTF-16).
    pub fn from_bytes(bytes: &[u8], path_label: &str) -> PlatformResult<Self> {
        let (encoding, text) = decode_strict(bytes).ok_or_else(|| {
            PlatformError::InvalidData(format!(
                "{path_label} isn't UTF-8 or UTF-16 text, so Zeroframe won't edit it."
            ))
        })?;

        if text.is_empty() {
            return Ok(Self {
                lines: Vec::new(),
                newline: "\r\n",
                ends_with_newline: true,
                encoding,
            });
        }

        let mut lines: Vec<String> = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_owned())
            .collect();
        let ends_with_newline = text.ends_with('\n');
        if ends_with_newline {
            lines.pop();
        }
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        Ok(Self {
            lines,
            newline,
            ends_with_newline,
            encoding,
        })
    }

    pub fn encoding(&self) -> IniEncoding {
        self.encoding
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        self.find(section, key)
            .map(|idx| value_of(&self.lines[idx]).to_owned())
    }

    /// Every `(section, key, value)` entry in file order (later duplicates win in lookups).
    pub fn entries(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let mut current_section: Option<String> = None;
        for line in &self.lines {
            if let Some(name) = section_name(line) {
                current_section = Some(name.to_owned());
            } else if let Some(ref sec) = current_section
                && let Some(k) = key_name(line)
            {
                out.push((sec.clone(), k.to_owned(), value_of(line).to_owned()));
            }
        }
        out
    }

    /// Sets `key` in `section`, or removes it when `value` is `None`.
    pub fn set(&mut self, section: &str, key: &str, value: Option<&str>) {
        if let Some(index) = self.find(section, key) {
            match value {
                None => {
                    self.lines.remove(index);
                }
                Some(v) => {
                    let existing_key = key_name(&self.lines[index]).unwrap_or(key).to_owned();
                    self.lines[index] = format!("{existing_key}={v}");
                }
            }
            return;
        }
        let Some(v) = value else {
            return;
        };

        if let Some((start, end)) = self.section_range(section) {
            // Insert after the section's last non-blank line so blank lines before the next section stay.
            let mut at = end;
            while at > start + 1 && self.lines[at - 1].trim().is_empty() {
                at -= 1;
            }
            self.lines.insert(at, format!("{key}={v}"));
            return;
        }

        if let Some(last) = self.lines.last()
            && !last.trim().is_empty()
        {
            self.lines.push(String::new());
        }
        self.lines.push(format!("[{section}]"));
        self.lines.push(format!("{key}={v}"));
    }

    /// Serializes the document back into bytes with its original encoding and line endings.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut text = self.lines.join(self.newline);
        if self.ends_with_newline {
            text.push_str(self.newline);
        }
        encode_strict(&text, self.encoding)
    }

    /// Writes to a temporary file beside `path` and renames it over `path`, so a crash can't leave half a file.
    pub fn save(&self, path: impl AsRef<Path>) -> PlatformResult<()> {
        let path = path.as_ref();
        let bytes = self.to_bytes();
        let mut temp_os = path.as_os_str().to_os_string();
        temp_os.push(".zeroframe-tmp");
        let temp = PathBuf::from(temp_os);
        fs::write(&temp, &bytes)?;
        if let Err(err) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
        Ok(())
    }

    fn find(&self, section: &str, key: &str) -> Option<usize> {
        let (start, end) = self.section_range(section)?;
        for i in (start + 1)..end {
            if let Some(k) = key_name(&self.lines[i])
                && eq_ignore_case(k, key)
            {
                return Some(i);
            }
        }
        None
    }

    fn section_range(&self, section: &str) -> Option<(usize, usize)> {
        let start = self
            .lines
            .iter()
            .position(|l| section_name(l).is_some_and(|n| eq_ignore_case(n, section)))?;
        let end = self.lines[(start + 1)..]
            .iter()
            .position(|l| section_name(l).is_some())
            .map(|rel| start + 1 + rel)
            .unwrap_or(self.lines.len());
        Some((start, end))
    }
}

fn section_name(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('[') && trimmed.ends_with(']') {
        Some(&trimmed[1..trimmed.len() - 1])
    } else {
        None
    }
}

fn key_name(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
        return None;
    }
    let eq = trimmed.find('=')?;
    if eq > 0 {
        Some(trimmed[..eq].trim_end())
    } else {
        None
    }
}

fn value_of(line: &str) -> &str {
    match line.find('=') {
        Some(eq) => line[eq + 1..].trim(),
        None => "",
    }
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

fn decode_strict(bytes: &[u8]) -> Option<(IniEncoding, String)> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let text = std::str::from_utf8(rest).ok()?.to_owned();
        Some((IniEncoding::Utf8Bom, text))
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let text = decode_utf16(rest, false)?;
        Some((IniEncoding::Utf16LeBom, text))
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let text = decode_utf16(rest, true)?;
        Some((IniEncoding::Utf16BeBom, text))
    } else {
        let text = std::str::from_utf8(bytes).ok()?.to_owned();
        Some((IniEncoding::Utf8, text))
    }
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| {
        if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        }
    });
    let mut out = String::with_capacity(bytes.len() / 2);
    for ch in char::decode_utf16(units) {
        out.push(ch.ok()?);
    }
    Some(out)
}

fn encode_strict(text: &str, encoding: IniEncoding) -> Vec<u8> {
    match encoding {
        IniEncoding::Utf8 => text.as_bytes().to_vec(),
        IniEncoding::Utf8Bom => {
            let mut out = Vec::with_capacity(3 + text.len());
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(text.as_bytes());
            out
        }
        IniEncoding::Utf16LeBom => {
            let mut out = Vec::with_capacity(2 + text.len() * 2);
            out.extend_from_slice(&[0xFF, 0xFE]);
            for unit in text.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out
        }
        IniEncoding::Utf16BeBom => {
            let mut out = Vec::with_capacity(2 + text.len() * 2);
            out.extend_from_slice(&[0xFE, 0xFF]);
            for unit in text.encode_utf16() {
                out.extend_from_slice(&unit.to_be_bytes());
            }
            out
        }
    }
}

/// Expands `%VAR%` environment variables in `pattern`, leaving unresolved variables intact.
pub fn expand_env_vars(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let name = &after_start[..end];
            if !name.is_empty()
                && let Ok(val) = std::env::var(name)
            {
                out.push_str(&val);
                rest = &after_start[end + 1..];
                continue;
            }
            out.push('%');
            out.push_str(name);
            out.push('%');
            rest = &after_start[end + 1..];
        } else {
            out.push('%');
            rest = after_start;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// `.ini` files on disk. Patterns expand environment variables; `"*"` stands for one folder level.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileIniFiles;

impl IniFiles for FileIniFiles {
    fn find(&self, pattern: &str) -> PlatformResult<Vec<String>> {
        let expanded = expand_env_vars(pattern);
        let parts: Vec<&str> = expanded.split('\\').collect();
        if parts.len() < 2 || parts.iter().any(|p| p.contains('%')) {
            return Ok(Vec::new());
        }

        let mut folders: Vec<PathBuf> = vec![PathBuf::from(format!("{}\\", parts[0]))];
        for &part in &parts[1..parts.len() - 1] {
            let mut next = Vec::new();
            if part == "*" {
                for folder in folders {
                    if !folder.is_dir() {
                        continue;
                    }
                    if let Ok(entries) = fs::read_dir(&folder) {
                        for entry in entries.flatten() {
                            let path = entry.path();
                            if path.is_dir() {
                                next.push(path);
                            }
                        }
                    }
                }
            } else {
                for folder in folders {
                    let candidate = folder.join(part);
                    if candidate.is_dir() {
                        next.push(candidate);
                    }
                }
            }
            folders = next;
        }

        let file_name = parts[parts.len() - 1];
        let mut results: Vec<String> = folders
            .into_iter()
            .map(|f| f.join(file_name))
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        results.sort_by_key(|a| a.to_lowercase());
        Ok(results)
    }

    fn get(&self, path: &str, section: &str, key: &str) -> PlatformResult<Option<String>> {
        Ok(IniDocument::load(path)?.get(section, key))
    }

    fn set(&self, path: &str, section: &str, key: &str, value: Option<&str>) -> PlatformResult<()> {
        let mut doc = IniDocument::load(path)?;
        doc.set(section, key, value);
        doc.save(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_comments_order_blank_lines_and_casing() {
        let raw = "; top comment\r\n[SecOne]\r\nKeyOne=Old\r\n\r\n[SecTwo]\r\nOther=1\r\n";
        let mut doc = IniDocument::from_bytes(raw.as_bytes(), "test.ini").unwrap();
        assert_eq!(doc.get("secone", "keyone").as_deref(), Some("Old"));

        doc.set("secone", "keyone", Some("New"));
        doc.set("SecOne", "Added", Some("42"));
        doc.set("NewSec", "Flag", Some("True"));

        let out = String::from_utf8(doc.to_bytes()).unwrap();
        assert_eq!(
            out,
            "; top comment\r\n[SecOne]\r\nKeyOne=New\r\nAdded=42\r\n\r\n[SecTwo]\r\nOther=1\r\n\r\n[NewSec]\r\nFlag=True\r\n"
        );

        doc.set("SecOne", "Added", None);
        assert_eq!(doc.get("SecOne", "Added"), None);
    }

    #[test]
    fn utf16_bom_roundtrips_and_invalid_utf8_fails() {
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "[A]\nK=1\n".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let mut doc = IniDocument::from_bytes(&utf16, "u16.ini").unwrap();
        assert_eq!(doc.encoding(), IniEncoding::Utf16LeBom);
        assert_eq!(doc.get("A", "K").as_deref(), Some("1"));
        doc.set("A", "K", Some("2"));
        let again = IniDocument::from_bytes(&doc.to_bytes(), "u16.ini").unwrap();
        assert_eq!(again.get("A", "K").as_deref(), Some("2"));

        let invalid = [0x80u8, 0xFF, 0xFE];
        assert!(matches!(
            IniDocument::from_bytes(&invalid, "bad.ini"),
            Err(PlatformError::InvalidData(_))
        ));
    }
}
