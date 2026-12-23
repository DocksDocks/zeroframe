//! NVIDIA Profile Inspector `.nip` XML serializer.
//! Faithful Rust port of `Zeroframe.Core/Scan/NvidiaNip.cs`.

use crate::platform::{NvidiaSnapshotProfile, NvidiaTypedValue};
use std::collections::HashSet;

/// A customized profile that the `.nip` file leaves out whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaNipLeftOut {
    pub profile: String,
    /// The first data of the profile that the file cannot hold, e.g. `"a FLOAT value (setting 0x10000001)"`.
    pub reason: String,
}

/// The customized driver profiles as an NVIDIA Profile Inspector file (`.nip`),
/// in the XML format of Inspector's own export.
#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaNip {
    /// The profiles that the file holds, in the order of the driver.
    pub saved: Vec<NvidiaSnapshotProfile>,
    /// The profiles that the file leaves out, in the order of the driver.
    pub left_out: Vec<NvidiaNipLeftOut>,
}

const FORBIDDEN_CHARACTER: &str = "a character that XML 1.0 does not allow";

impl NvidiaNip {
    pub fn from(customized: &[NvidiaSnapshotProfile]) -> Self {
        let mut saved = Vec::new();
        let mut left_out = Vec::new();
        for profile in customized {
            if let Some(reason) = unsupported(profile) {
                left_out.push(NvidiaNipLeftOut {
                    profile: profile.name.clone(),
                    reason,
                });
            } else {
                saved.push(profile.clone());
            }
        }
        Self { saved, left_out }
    }

    /// A saved profile lists a program with a friendly name (which `.nip` has no field for).
    pub fn drops_friendly_names(&self) -> bool {
        self.saved
            .iter()
            .any(|p| p.programs.iter().any(|prog| !prog.friendly_name.is_empty()))
    }

    /// Serializes the `.nip` XML document as UTF-8 with BOM, 2-space indentation,
    /// `NewLineHandling::Entitize`, and `xml:space="preserve"` on whitespace-only text elements.
    pub fn content(&self) -> Vec<u8> {
        let mut xml = String::new();
        xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n");
        if self.saved.is_empty() {
            xml.push_str("<ArrayOfProfile />");
        } else {
            xml.push_str("<ArrayOfProfile>\r\n");
            for profile in &self.saved {
                write_profile(&mut xml, profile);
            }
            xml.push_str("</ArrayOfProfile>");
        }
        let mut out = Vec::with_capacity(3 + xml.len());
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        out.extend_from_slice(xml.as_bytes());
        out
    }
}

fn write_profile(xml: &mut String, profile: &NvidiaSnapshotProfile) {
    xml.push_str("  <Profile>\r\n");
    write_text_element(xml, 4, "ProfileName", &profile.name);

    // Inspector's spelling: Executeables.
    if profile.programs.is_empty() {
        xml.push_str("    <Executeables />\r\n");
    } else {
        xml.push_str("    <Executeables>\r\n");
        for program in &profile.programs {
            write_text_element(xml, 6, "string", &program.name);
        }
        xml.push_str("    </Executeables>\r\n");
    }

    let user_settings: Vec<_> = profile.settings.iter().filter(|s| s.user_value).collect();
    if user_settings.is_empty() {
        xml.push_str("    <Settings />\r\n");
    } else {
        xml.push_str("    <Settings>\r\n");
        for setting in user_settings {
            let (value, kind) = value_text(&setting.value);
            xml.push_str("      <ProfileSetting>\r\n");
            write_text_element(xml, 8, "SettingNameInfo", &setting.name);
            write_simple_element(xml, 8, "SettingID", &setting.id.to_string());
            write_text_element(xml, 8, "SettingValue", &value);
            write_simple_element(xml, 8, "ValueType", kind);
            xml.push_str("      </ProfileSetting>\r\n");
        }
        xml.push_str("    </Settings>\r\n");
    }

    let find_files: Vec<_> = profile
        .programs
        .iter()
        .filter(|p| !p.find_file.is_empty())
        .collect();
    if find_files.is_empty() {
        xml.push_str("    <ExecutableFindFiles />\r\n");
    } else {
        xml.push_str("    <ExecutableFindFiles>\r\n");
        for program in find_files {
            xml.push_str("      <ExecutableFindFile Executable=\"");
            write_escaped_attr(xml, &program.name);
            xml.push_str("\" FindFile=\"");
            write_escaped_attr(xml, &program.find_file);
            xml.push_str("\" />\r\n");
        }
        xml.push_str("    </ExecutableFindFiles>\r\n");
    }

    xml.push_str("  </Profile>\r\n");
}

fn push_indent(xml: &mut String, indent: usize) {
    for _ in 0..indent {
        xml.push(' ');
    }
}

fn write_simple_element(xml: &mut String, indent: usize, name: &str, text: &str) {
    push_indent(xml, indent);
    if text.is_empty() {
        xml.push('<');
        xml.push_str(name);
        xml.push_str(" />\r\n");
    } else {
        xml.push('<');
        xml.push_str(name);
        xml.push('>');
        write_escaped_text(xml, text);
        xml.push_str("</");
        xml.push_str(name);
        xml.push_str(">\r\n");
    }
}

fn write_text_element(xml: &mut String, indent: usize, name: &str, text: &str) {
    if text.is_empty() || !is_all_xml_whitespace(text) {
        write_simple_element(xml, indent, name, text);
        return;
    }
    push_indent(xml, indent);
    xml.push('<');
    xml.push_str(name);
    xml.push_str(" xml:space=\"preserve\">");
    write_escaped_text(xml, text);
    xml.push_str("</");
    xml.push_str(name);
    xml.push_str(">\r\n");
}

fn is_all_xml_whitespace(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

fn write_escaped_text(xml: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '\r' => xml.push_str("&#xD;"),
            other => xml.push(other),
        }
    }
}

fn write_escaped_attr(xml: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            '\r' => xml.push_str("&#xD;"),
            '\n' => xml.push_str("&#xA;"),
            '\t' => xml.push_str("&#x9;"),
            other => xml.push(other),
        }
    }
}

fn value_text(value: &NvidiaTypedValue) -> (String, &'static str) {
    match value {
        NvidiaTypedValue::Dword(v) => (v.to_string(), "Dword"),
        NvidiaTypedValue::Qword(v) => (v.to_string(), "Qword"),
        NvidiaTypedValue::Binary(bytes) => (base64_encode(bytes), "Binary"),
        NvidiaTypedValue::AnsiText(text) => (text.clone(), "AnsiString"),
        NvidiaTypedValue::WideText(text) => (text.clone(), "String"),
        NvidiaTypedValue::Float(_) | NvidiaTypedValue::AnsiBytes(_) => {
            unreachable!("NvidiaNip::from leaves out profiles with unsupported value types")
        }
    }
}

fn unsupported(profile: &NvidiaSnapshotProfile) -> Option<String> {
    if !is_xml_text(&profile.name) {
        return Some(format!("{FORBIDDEN_CHARACTER} (the profile name)"));
    }
    let mut names: HashSet<String> = HashSet::new();
    for program in &profile.programs {
        if !program.launcher.is_empty() {
            return Some(format!("the program {} with a launcher", program.name));
        }
        if !program.command_line.is_empty() || program.matches_command_line {
            return Some(format!("the program {} with a command line", program.name));
        }
        if program.metro {
            return Some(format!("the program {} with the Metro flag", program.name));
        }
        if !is_xml_text(&program.name) {
            return Some(format!("{FORBIDDEN_CHARACTER} (a program name)"));
        }
        if !is_xml_text(&program.find_file) {
            return Some(format!(
                "{FORBIDDEN_CHARACTER} (the find file of {})",
                program.name
            ));
        }
        if !names.insert(program.name.to_lowercase()) {
            return Some(format!(
                "the program name {} more than one time",
                program.name
            ));
        }
    }
    for setting in profile.settings.iter().filter(|s| s.user_value) {
        let id = format!("setting 0x{:08X}", setting.id);
        let fault = match &setting.value {
            NvidiaTypedValue::Float(_) => Some("a FLOAT value"),
            NvidiaTypedValue::AnsiBytes(_) => {
                Some("ANSI text that does not convert back to the same bytes")
            }
            NvidiaTypedValue::AnsiText(text) if !is_xml_text(text) => Some(FORBIDDEN_CHARACTER),
            NvidiaTypedValue::WideText(text) if !is_xml_text(text) => Some(FORBIDDEN_CHARACTER),
            _ => None,
        };
        if let Some(reason) = fault {
            return Some(format!("{reason} ({id})"));
        }
        if !is_xml_text(&setting.name) {
            return Some(format!("{FORBIDDEN_CHARACTER} (the name of {id})"));
        }
    }
    None
}

/// True when every scalar value in `text` is permitted by XML 1.0 (5th edition §2.2).
fn is_xml_text(text: &str) -> bool {
    text.chars().all(|c| {
        let code = c as u32;
        matches!(
            code,
            0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
        )
    })
}

/// Standard RFC 4648 Base64 encoder (matching .NET `Convert.ToBase64String`).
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
    use crate::platform::{NvidiaProgram, NvidiaStoredSetting};

    #[test]
    fn encodes_nip_xml_with_bom_base64_and_whitespace_preserve() {
        let profile = NvidiaSnapshotProfile {
            name: "Valorant & <Test>".into(),
            predefined: true,
            programs: vec![NvidiaProgram {
                name: "VALORANT.exe".into(),
                predefined: true,
                friendly_name: "VALORANT".into(),
                find_file: "a\"b\tc".into(),
                ..Default::default()
            }],
            settings: vec![
                NvidiaStoredSetting {
                    id: 0x00198FFF,
                    name: "Shader Cache".into(),
                    value: NvidiaTypedValue::Dword(1),
                    user_value: true,
                    shipped: None,
                },
                NvidiaStoredSetting {
                    id: 0x10000002,
                    name: "Bin".into(),
                    value: NvidiaTypedValue::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF]),
                    user_value: true,
                    shipped: None,
                },
                NvidiaStoredSetting {
                    id: 0x10000003,
                    name: "Spaces".into(),
                    value: NvidiaTypedValue::WideText("  \r\n".into()),
                    user_value: true,
                    shipped: None,
                },
                NvidiaStoredSetting {
                    id: 0x10000004,
                    name: "ShippedOnly".into(),
                    value: NvidiaTypedValue::Dword(7),
                    user_value: false,
                    shipped: None,
                },
            ],
        };

        let nip = NvidiaNip::from(&[profile]);
        assert_eq!(nip.saved.len(), 1);
        assert!(nip.left_out.is_empty());
        assert!(nip.drops_friendly_names());

        let bytes = nip.content();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let xml = std::str::from_utf8(&bytes[3..]).unwrap();
        assert!(xml.contains("<ProfileName>Valorant &amp; &lt;Test&gt;</ProfileName>"));
        assert!(xml.contains("<SettingValue>3q2+7w==</SettingValue>"));
        assert!(xml.contains("<ValueType>Binary</ValueType>"));
        assert!(xml.contains("<SettingValue xml:space=\"preserve\">  &#xD;\n</SettingValue>"));
        assert!(xml.contains("FindFile=\"a&quot;b&#x9;c\""));
        assert!(!xml.contains("ShippedOnly"));
    }

    #[test]
    fn leaves_out_profiles_with_float_or_forbidden_xml_chars() {
        let with_float = NvidiaSnapshotProfile {
            name: "BadFloat".into(),
            predefined: false,
            programs: vec![],
            settings: vec![NvidiaStoredSetting {
                id: 0x10000001,
                name: "F".into(),
                value: NvidiaTypedValue::Float(1.5),
                user_value: true,
                shipped: None,
            }],
        };
        let with_ctrl = NvidiaSnapshotProfile {
            name: "Bad\u{0001}Name".into(),
            predefined: false,
            programs: vec![],
            settings: vec![],
        };
        let nip = NvidiaNip::from(&[with_float, with_ctrl]);
        assert!(nip.saved.is_empty());
        assert_eq!(nip.left_out.len(), 2);
        assert_eq!(nip.left_out[0].reason, "a FLOAT value (setting 0x10000001)");
        assert_eq!(
            nip.left_out[1].reason,
            "a character that XML 1.0 does not allow (the profile name)"
        );
    }
}
