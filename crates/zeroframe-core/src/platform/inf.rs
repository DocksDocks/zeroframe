//! Driver INF parser matching `Zeroframe.Core/Platform/InfFile.cs`.
//!
//! Reads INF files by Microsoft's general syntax rules: names are case-insensitive, sections of one
//! name merge, a semicolon starts a comment outside a `"quoted string"` or `%strkey%` token, a
//! backslash ending a line continues it, and commas separate values.

use std::collections::{HashMap, HashSet};

/// A `DriverVer` directive's version and the section it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfDriverVer {
    pub section: String,
    pub version: Option<String>,
}

/// Pure INF inspection helpers matching `Zeroframe.Core.Platform.InfFile`.
pub struct InfFile;

impl InfFile {
    /// Every `DriverVer` directive's version (`mm/dd/yyyy,w.x.y.z`), wherever it is; `None` when one has none.
    pub fn driver_versions(text: &str) -> Vec<InfDriverVer> {
        let sections = sections(text);
        let mut out = Vec::new();
        for (section_name, lines) in sections {
            for line in lines {
                let (key, values) = entry(&line);
                if key
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case("DriverVer"))
                {
                    let version = values.get(1).filter(|v| !v.is_empty()).cloned();
                    out.push(InfDriverVer {
                        section: section_name.clone(),
                        version,
                    });
                }
            }
        }
        out
    }

    /// The hardware and compatible IDs the INF's Models sections list: those `[Manufacturer]` names,
    /// undecorated and with each `TargetOSVersion` it gives (`Models.NTamd64.10.0`).
    pub fn device_ids(text: &str) -> Vec<String> {
        let secs = sections(text);
        let by_lower: HashMap<String, &Vec<String>> = secs
            .iter()
            .map(|(name, lines)| (name.to_lowercase(), lines))
            .collect();

        let Some(manufacturers) = by_lower.get("manufacturer") else {
            return Vec::new();
        };

        let mut model_sections = Vec::new();
        let mut seen_models = HashSet::new();
        for line in *manufacturers {
            let (_, values) = entry(line);
            if values.is_empty() || values[0].is_empty() {
                continue;
            }
            let base = &values[0];
            if seen_models.insert(base.to_lowercase()) {
                model_sections.push(base.clone());
            }
            for target in values.iter().skip(1).filter(|v| !v.is_empty()) {
                let decorated = format!("{base}.{target}");
                if seen_models.insert(decorated.to_lowercase()) {
                    model_sections.push(decorated);
                }
            }
        }

        // device-description = install-section-name[, hw-id][, compatible-id...]
        let mut ids = Vec::new();
        let mut seen_ids = HashSet::new();
        for model in model_sections {
            let Some(lines) = by_lower.get(&model.to_lowercase()) else {
                continue;
            };
            for line in *lines {
                let (key, values) = entry(line);
                if key.is_none() {
                    continue;
                }
                for id in values.iter().skip(1).filter(|id| !id.is_empty()) {
                    if seen_ids.insert(id.to_lowercase()) {
                        ids.push(id.clone());
                    }
                }
            }
        }
        ids
    }
}

/// Each section's entries, comments taken out and continued lines joined, in first-seen section order
/// with duplicate section names merged case-insensitively.
pub fn sections(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut index_by_lower: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;
    let mut pending: Option<String> = None;

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for raw in normalized.split('\n') {
        let mut line = without_comment(raw).trim().to_owned();
        if let Some(p) = pending.take() {
            line = format!("{p}{line}");
        }
        if line.ends_with('\\') {
            line.pop();
            pending = Some(line);
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[')
            && let Some(end) = line.find(']')
            && end > 0
        {
            let name = line[1..end].trim().trim_matches('"').to_owned();
            let lower = name.to_lowercase();
            let idx = if let Some(&existing) = index_by_lower.get(&lower) {
                existing
            } else {
                let idx = out.len();
                out.push((name, Vec::new()));
                index_by_lower.insert(lower, idx);
                idx
            };
            current = Some(idx);
            continue;
        }
        if let Some(idx) = current {
            out[idx].1.push(line);
        }
    }

    if let Some(p) = pending
        && !p.is_empty()
        && let Some(idx) = current
    {
        out[idx].1.push(p);
    }

    out
}

/// An entry's key (when it has one) and its comma-separated values, trimmed and unquoted.
pub fn entry(line: &str) -> (Option<String>, Vec<String>) {
    let equals = outside(line, '=', 0);
    let key = equals.map(|eq| unquote(line[..eq].trim()));
    let values = match equals {
        Some(eq) => &line[eq + 1..],
        None => line,
    };
    let mut fields = Vec::new();
    let mut start = 0;
    while let Some(comma) = outside(values, ',', start) {
        fields.push(unquote(values[start..comma].trim()));
        start = comma + 1;
    }
    fields.push(unquote(values[start..].trim()));
    (key, fields)
}

fn without_comment(line: &str) -> &str {
    match outside(line, ';', 0) {
        Some(at) => &line[..at],
        None => line,
    }
}

/// The byte offset of the first `c` at or after `start` outside a `"quoted string"` and a `%strkey%` token.
fn outside(line: &str, c: char, start: usize) -> Option<usize> {
    let mut quoted = false;
    let mut token = false;
    for (i, ch) in line.char_indices() {
        if ch == '"' {
            quoted = !quoted;
        } else if ch == '%' && !quoted {
            token = !token;
        } else if ch == c && !quoted && !token && i >= start {
            return Some(i);
        }
    }
    None
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].replace("\"\"", "\"")
    } else {
        value.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_driver_versions_and_device_ids_with_continuations_and_comments() {
        let inf = r#"
[Version]
Signature="$WINDOWS NT$"
DriverVer = 03/22/2024, 5.46.0.0 ; inline comment

[Manufacturer]
%AMD% = AMD, \
    NTamd64.10.0

[AMD.NTamd64.10.0]
%DevDesc% = InstallSec, PCI\VEN_1022&DEV_15DF, "PCI\VEN_1022&DEV_15DF&SUBSYS_00000000" ; note

[AMD]
"Quoted;Name" = InstallSec, PCI\VEN_1022&DEV_1456
"#;

        let vers = InfFile::driver_versions(inf);
        assert_eq!(
            vers,
            vec![InfDriverVer {
                section: "Version".to_string(),
                version: Some("5.46.0.0".to_string()),
            }]
        );

        let ids = InfFile::device_ids(inf);
        assert_eq!(
            ids,
            vec![
                "PCI\\VEN_1022&DEV_1456",
                "PCI\\VEN_1022&DEV_15DF",
                "PCI\\VEN_1022&DEV_15DF&SUBSYS_00000000",
            ]
        );
    }

    #[test]
    fn merges_duplicate_sections_and_handles_missing_version() {
        let inf = "[version]\nDriverVer=01/01/2025\n[VERSION]\nDriverVer=01/01/2025,1.2.3.4\n";
        let vers = InfFile::driver_versions(inf);
        assert_eq!(vers.len(), 2);
        assert_eq!(vers[0].version, None);
        assert_eq!(vers[1].version.as_deref(), Some("1.2.3.4"));
    }
}
