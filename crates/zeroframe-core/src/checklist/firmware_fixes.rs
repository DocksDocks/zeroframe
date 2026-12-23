//! BIOS releases that fixed published security flaws, per board and revision line.
//! Faithful Rust port of `Zeroframe.Core/Checklist/FirmwareFixes.cs` without the `regex` crate.

use crate::model::{Source, parse_jsonc};
use crate::platform::FirmwareInfo;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::sync::OnceLock;

const EMBEDDED_JSON: &str = include_str!("../../data/checklist/firmware/firmware-fixes.json");

/// A release that fixed a published security flaw: every older release of its line still has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareFix {
    pub version: String,
    pub flaw: String,
    pub cve: String,
    pub source: Source,
}

/// One revision line of a board: its own BIOS files and version scheme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareLine {
    pub revisions: String,
    pub versions: String,
    pub support_page: String,
    pub fixes: Vec<FirmwareFix>,
}

/// A motherboard entry with its SMBIOS manufacturer names, product name, and revision lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareBoard {
    pub makers: Vec<String>,
    pub product: String,
    pub lines: Vec<FirmwareLine>,
}

/// BIOS releases that fixed published security flaws, loaded from `firmware-fixes.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareFixes {
    pub boards: Vec<FirmwareBoard>,
}

impl FirmwareFixes {
    pub const RESOURCE: &'static str = "Zeroframe.Firmware.firmware-fixes.json";

    pub fn new(boards: Vec<FirmwareBoard>) -> Self {
        Self { boards }
    }

    /// Loads and validates the embedded `firmware-fixes.json` data.
    pub fn load_embedded() -> Result<&'static Self, String> {
        static EMBEDDED: OnceLock<Result<FirmwareFixes, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let boards: Vec<FirmwareBoard> =
                    parse_jsonc(EMBEDDED_JSON).map_err(|e| format!("{}: {e}", Self::RESOURCE))?;
                let data = FirmwareFixes::new(boards);
                let errors = data.validate();
                if errors.is_empty() {
                    Ok(data)
                } else {
                    Err(format!(
                        "Firmware fixes are invalid:\n{}",
                        errors.join("\n")
                    ))
                }
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The listed board the PC's SMBIOS strings name, and the line its BIOS version belongs to;
    /// `None` for any other board, or a version of no listed line.
    pub fn find(&self, firmware: &FirmwareInfo) -> Option<(&FirmwareBoard, &FirmwareLine)> {
        let version = firmware.bios_version.as_deref()?.trim();
        if version.is_empty() {
            return None;
        }
        let maker = firmware.board_maker.as_deref()?.trim();
        let product = firmware.board_product.as_deref()?.trim();
        for board in &self.boards {
            if !board.product.eq_ignore_ascii_case(product) {
                continue;
            }
            if !board.makers.iter().any(|m| m.eq_ignore_ascii_case(maker)) {
                continue;
            }
            if let Some(line) = board
                .lines
                .iter()
                .find(|l| parse_version(l, version).is_some())
            {
                return Some((board, line));
            }
        }
        None
    }

    /// The line's fixes released after `version`, oldest first; empty for a version of another line.
    pub fn missing<'a>(line: &'a FirmwareLine, version: &str) -> Vec<&'a FirmwareFix> {
        let Some(current) = parse_version(line, version) else {
            return Vec::new();
        };
        line.fixes
            .iter()
            .filter(|f| parse_version(line, &f.version).is_some_and(|fixed_in| current < fixed_in))
            .collect()
    }

    /// Orders two versions of one line: the major part (number or letter), then the minor letter.
    /// `None` when either isn't of the line.
    pub fn compare(line: &FirmwareLine, a: &str, b: &str) -> Option<Ordering> {
        let x = parse_version(line, a)?;
        let y = parse_version(line, b)?;
        Some(x.cmp(&y))
    }

    /// Checks every rule the data must satisfy. Returns one message per problem.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for board in &self.boards {
            let mut board_error = |msg: String| errors.push(format!("{}: {msg}", board.product));

            if board.makers.is_empty()
                || board.makers.iter().any(|m| m.trim().is_empty())
                || board.product.trim().is_empty()
            {
                board_error(
                    "a board needs its makers and product as SMBIOS reports them".to_string(),
                );
            }
            if board.lines.is_empty() {
                board_error("a board needs at least one revision line".to_string());
            }

            for line in &board.lines {
                let mut line_error = |msg: String| {
                    board_error(format!("rev {}: {msg}", line.revisions));
                };

                if line.revisions.trim().is_empty() {
                    line_error("a line needs its revisions".to_string());
                }
                if !is_https(&line.support_page) {
                    line_error("the support page needs an https address".to_string());
                }
                let parsed_pattern = match parse_version_pattern(&line.versions) {
                    Ok(p) => Some(p),
                    Err(PatternError::MissingGroups) => {
                        line_error(
                            "the version pattern needs the groups major and minor".to_string(),
                        );
                        None
                    }
                    Err(PatternError::Invalid) => {
                        line_error(format!(
                            "the version pattern \"{}\" isn't a regular expression",
                            line.versions
                        ));
                        continue;
                    }
                };
                if line.fixes.is_empty() {
                    line_error("a line needs at least one fix".to_string());
                }

                let mut previous: Option<(i32, i32)> = None;
                for fix in &line.fixes {
                    let mut fix_error = |msg: String| {
                        line_error(format!("{}: {msg}", fix.version));
                    };

                    let parsed = parsed_pattern
                        .as_ref()
                        .and_then(|p| p.match_version(fix.version.trim()));
                    let Some(version) = parsed else {
                        fix_error("isn't a version of its line".to_string());
                        continue;
                    };
                    if let Some(before) = previous
                        && version <= before
                    {
                        fix_error("the fixes must ascend, oldest first".to_string());
                    }
                    previous = Some(version);

                    let matching_lines = board
                        .lines
                        .iter()
                        .filter(|l| parse_version(l, &fix.version).is_some())
                        .count();
                    if matching_lines > 1 {
                        fix_error("matches more than one line of the board".to_string());
                    }
                    if fix.flaw.trim().is_empty() {
                        fix_error("needs the flaw it fixes".to_string());
                    }
                    if !is_cve_id(&fix.cve) {
                        fix_error(format!(
                            "\"{}\" isn't a CVE id such as CVE-2025-2884",
                            fix.cve
                        ));
                    }
                    if fix.source.label.trim().is_empty() || !is_https(&fix.source.url) {
                        fix_error("needs a source with a label and an https address".to_string());
                    }
                }
            }
        }
        errors
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatternError {
    Invalid,
    MissingGroups,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MajorMatcher {
    Digits,
    UpperRange(u8, u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MinorMatcher {
    OptionalLowerRange(u8, u8),
    RequiredLowerRange(u8, u8),
}

/// Linear-time pure-Rust matcher for `^<prefix>(?<major>([0-9]+|[A-Z]-[A-Z]))(?<minor>[a-z]?)\z`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionPattern {
    prefix: String,
    major: MajorMatcher,
    minor: MinorMatcher,
}

impl VersionPattern {
    fn match_version(&self, input: &str) -> Option<(i32, i32)> {
        let rest = input.strip_prefix(&self.prefix)?;
        let bytes = rest.as_bytes();

        let (major_val, after_major) = match self.major {
            MajorMatcher::Digits => {
                let mut end = 0;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end == 0 {
                    return None;
                }
                let num = rest[..end].parse::<i32>().ok()?;
                if num < 0 {
                    return None;
                }
                (num, &bytes[end..])
            }
            MajorMatcher::UpperRange(lo, hi) => {
                let first = *bytes.first()?;
                if !(lo..=hi).contains(&first) || !first.is_ascii_uppercase() {
                    return None;
                }
                (first as i32, &bytes[1..])
            }
        };

        let minor_val = match self.minor {
            MinorMatcher::OptionalLowerRange(lo, hi) => match after_major {
                [] => 0,
                [ch] if (lo..=hi).contains(ch) && ch.is_ascii_lowercase() => {
                    (*ch - b'a') as i32 + 1
                }
                _ => return None,
            },
            MinorMatcher::RequiredLowerRange(lo, hi) => match after_major {
                [ch] if (lo..=hi).contains(ch) && ch.is_ascii_lowercase() => {
                    (*ch - b'a') as i32 + 1
                }
                _ => return None,
            },
        };

        Some((major_val, minor_val))
    }
}

fn parse_version(line: &FirmwareLine, version: &str) -> Option<(i32, i32)> {
    let pattern = parse_version_pattern(&line.versions).ok()?;
    pattern.match_version(version.trim())
}

fn parse_version_pattern(pattern: &str) -> Result<VersionPattern, PatternError> {
    let has_major = pattern.contains("(?<major>");
    let has_minor = pattern.contains("(?<minor>");

    let missing_anchor_err = if !has_major || !has_minor {
        PatternError::MissingGroups
    } else {
        PatternError::Invalid
    };
    let inner = pattern.strip_prefix('^').ok_or(missing_anchor_err)?;
    let inner = inner
        .strip_suffix(r"\z")
        .or_else(|| inner.strip_suffix('$'))
        .ok_or(missing_anchor_err)?;

    if !has_major || !has_minor {
        return Err(PatternError::MissingGroups);
    }

    let major_idx = inner.find("(?<major>").ok_or(PatternError::MissingGroups)?;
    let raw_prefix = &inner[..major_idx];
    let prefix = unescape_literal_prefix(raw_prefix).ok_or(PatternError::Invalid)?;

    let after_major_open = &inner[major_idx + "(?<major>".len()..];
    let major_close = after_major_open.find(')').ok_or(PatternError::Invalid)?;
    let major_body = &after_major_open[..major_close];
    let major = parse_major_body(major_body).ok_or(PatternError::Invalid)?;

    let after_major = &after_major_open[major_close + 1..];
    let after_minor_open = after_major
        .strip_prefix("(?<minor>")
        .ok_or(PatternError::Invalid)?;
    let minor_close = after_minor_open.find(')').ok_or(PatternError::Invalid)?;
    if minor_close + 1 != after_minor_open.len() {
        return Err(PatternError::Invalid);
    }
    let minor_body = &after_minor_open[..minor_close];
    let minor = parse_minor_body(minor_body).ok_or(PatternError::Invalid)?;

    Ok(VersionPattern {
        prefix,
        major,
        minor,
    })
}

fn unescape_literal_prefix(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let next = chars.next()?;
                out.push(next);
            }
            '(' | ')' | '[' | ']' | '{' | '}' | '*' | '+' | '?' | '|' | '^' | '$' => return None,
            other => out.push(other),
        }
    }
    Some(out)
}

fn parse_major_body(body: &str) -> Option<MajorMatcher> {
    if body == "[0-9]+" || body == r"\d+" {
        return Some(MajorMatcher::Digits);
    }
    let b = body.as_bytes();
    if b.len() == 5
        && b[0] == b'['
        && b[2] == b'-'
        && b[4] == b']'
        && b[1].is_ascii_uppercase()
        && b[3].is_ascii_uppercase()
        && b[1] <= b[3]
    {
        return Some(MajorMatcher::UpperRange(b[1], b[3]));
    }
    if b.len() == 1 && b[0].is_ascii_uppercase() {
        return Some(MajorMatcher::UpperRange(b[0], b[0]));
    }
    None
}

fn parse_minor_body(body: &str) -> Option<MinorMatcher> {
    let (range_part, optional) = match body.strip_suffix('?') {
        Some(r) => (r, true),
        None => (body, false),
    };
    let b = range_part.as_bytes();
    if b.len() == 5
        && b[0] == b'['
        && b[2] == b'-'
        && b[4] == b']'
        && b[1].is_ascii_lowercase()
        && b[3].is_ascii_lowercase()
        && b[1] <= b[3]
    {
        return Some(if optional {
            MinorMatcher::OptionalLowerRange(b[1], b[3])
        } else {
            MinorMatcher::RequiredLowerRange(b[1], b[3])
        });
    }
    None
}

fn is_https(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty()
}

/// Pure-Rust linear-time matcher for `^CVE-\d{4}-\d{4,}\z`.
fn is_cve_id(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("CVE-") else {
        return false;
    };
    let b = rest.as_bytes();
    if b.len() < 9 || b[4] != b'-' {
        return false;
    }
    b[0..4].iter().all(|c| c.is_ascii_digit()) && b[5..].iter().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_validates_embedded_firmware_fixes() {
        let fixes = FirmwareFixes::load_embedded().expect("embedded firmware-fixes.json is valid");
        assert!(!fixes.boards.is_empty());
        assert!(fixes.validate().is_empty());
    }

    #[test]
    fn matches_gigabyte_b550m_lines_and_missing_fixes() {
        let fixes = FirmwareFixes::load_embedded().unwrap();

        let rev10 = FirmwareInfo {
            bios_version: Some("F19".into()),
            bios_date: None,
            board_maker: Some("Gigabyte Technology Co., Ltd.".into()),
            board_product: Some("B550M AORUS ELITE".into()),
        };
        let (_, line10) = fixes.find(&rev10).expect("should match rev 1.0/1.1/1.2");
        assert_eq!(line10.revisions, "1.0/1.1/1.2");
        assert_eq!(FirmwareFixes::missing(line10, "F19").len(), 4);
        assert_eq!(FirmwareFixes::missing(line10, "F21").len(), 1);
        assert_eq!(FirmwareFixes::missing(line10, "F22d").len(), 0);
        assert_eq!(
            FirmwareFixes::compare(line10, "F20d", "F20g"),
            Some(Ordering::Less)
        );
        assert_eq!(
            FirmwareFixes::compare(line10, "F20g", "F21"),
            Some(Ordering::Less)
        );

        let rev13 = FirmwareInfo {
            bios_version: Some("FFb".into()),
            bios_date: None,
            board_maker: Some("Gigabyte".into()),
            board_product: Some("B550M AORUS ELITE".into()),
        };
        let (_, line13) = fixes.find(&rev13).expect("should match rev 1.3");
        assert_eq!(line13.revisions, "1.3");
        assert_eq!(FirmwareFixes::missing(line13, "FFb").len(), 4);
        assert_eq!(FirmwareFixes::missing(line13, "FHd").len(), 0);

        let rev15 = FirmwareInfo {
            bios_version: Some("FA1".into()),
            bios_date: None,
            board_maker: Some("Gigabyte".into()),
            board_product: Some("B550M AORUS ELITE".into()),
        };
        let (_, line15) = fixes.find(&rev15).expect("should match rev 1.5");
        assert_eq!(line15.revisions, "1.5");
        assert_eq!(FirmwareFixes::missing(line15, "FA1").len(), 0);
    }
}
