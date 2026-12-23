//! Embedded checklist catalog loader and validator.
//! Faithful Rust port of `Zeroframe.Core/Checklist/ChecklistCatalog.cs`.

use crate::catalog::Facts;
use crate::checklist::ChecklistEntry;
use crate::games::{GameModule, GameModules};
use crate::model::parse_jsonc;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// All 5 embedded checklist JSON files in exact `StringComparer.Ordinal` resource-name order.
const EMBEDDED_FILES: &[(&str, &str)] = &[
    (
        "Zeroframe.Checklist.bios.json",
        include_str!("../../data/checklist/bios.json"),
    ),
    (
        "Zeroframe.Checklist.devices.json",
        include_str!("../../data/checklist/devices.json"),
    ),
    (
        "Zeroframe.Checklist.network.json",
        include_str!("../../data/checklist/network.json"),
    ),
    (
        "Zeroframe.Checklist.nvidia.json",
        include_str!("../../data/checklist/nvidia.json"),
    ),
    (
        "Zeroframe.Checklist.valorant.checklist.json",
        include_str!("../../data/games/valorant/valorant.checklist.json"),
    ),
];

/// Overclocking terms Zeroframe never recommends in tweaks or checklist entries.
pub const OVERCLOCK_TERMS: &[&str] = &[
    "AMD Overclocking",
    "Curve Optimizer",
    "Precision Boost Overdrive",
    "PBO",
    "tRFC",
    "voltage",
    "XMP",
    "EXPO",
    "DOCP",
    "FCLK",
    "memory profile",
    "overclock",
    "overclocking",
];

/// The checklist's authored text entries, embedded from `data/checklist/*.json` and game modules.
#[derive(Debug, Clone)]
pub struct ChecklistCatalog {
    entries: Vec<ChecklistEntry>,
    by_id: HashMap<String, usize>,
}

impl ChecklistCatalog {
    pub const RESOURCE_PREFIX: &'static str = "Zeroframe.Checklist.";
    pub const BIOS: &'static str = "bios";
    pub const MONITOR: &'static str = "monitor";
    pub const NVIDIA: &'static str = "nvidia";
    pub const NETWORK: &'static str = "network";

    /// The core sections every PC can have; a game module's id is never one.
    pub const CORE_SECTIONS: &'static [&'static str] =
        &[Self::BIOS, Self::MONITOR, Self::NVIDIA, Self::NETWORK];

    pub fn new(entries: Vec<ChecklistEntry>) -> Self {
        let mut by_id = HashMap::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            by_id.entry(entry.id.clone()).or_insert(idx);
        }
        Self { entries, by_id }
    }

    /// Entries in embedded file order (sorted by resource name).
    pub fn entries(&self) -> &[ChecklistEntry] {
        &self.entries
    }

    pub fn find(&self, id: &str) -> Option<&ChecklistEntry> {
        self.by_id.get(id).map(|&idx| &self.entries[idx])
    }

    /// Loads and validates all 5 embedded checklist JSON files, returning an owned clone of the
    /// cached catalog (matching `TweakCatalog::load_embedded`).
    pub fn load_embedded() -> Result<Self, String> {
        Self::load_embedded_ref().cloned()
    }

    /// Loads and validates all 5 embedded checklist JSON files, returning a static reference.
    pub fn load_embedded_ref() -> Result<&'static Self, String> {
        static EMBEDDED: OnceLock<Result<ChecklistCatalog, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let mut entries = Vec::new();
                for &(resource, json) in EMBEDDED_FILES {
                    let parsed: Vec<ChecklistEntry> =
                        parse_jsonc(json).map_err(|e| format!("{resource}: {e}"))?;
                    entries.extend(parsed);
                }
                let catalog = ChecklistCatalog::new(entries);
                let mut errors = Self::module_refusals(GameModules::all());
                errors.extend(catalog.validate());
                if errors.is_empty() {
                    Ok(catalog)
                } else {
                    Err(format!("Checklist is invalid:\n{}", errors.join("\n")))
                }
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Every section in checklist order: BIOS, monitor, NVIDIA, each game module in registry order, then network.
    pub fn sections(modules: &[Arc<dyn GameModule>]) -> Vec<String> {
        let mut out = Vec::with_capacity(4 + modules.len());
        out.push(Self::BIOS.to_string());
        out.push(Self::MONITOR.to_string());
        out.push(Self::NVIDIA.to_string());
        for m in modules {
            out.push(m.id().to_string());
        }
        out.push(Self::NETWORK.to_string());
        out
    }

    /// Why `modules` can't add their sections to the checklist.
    pub fn module_refusals(modules: &[Arc<dyn GameModule>]) -> Vec<String> {
        let reserved: BTreeSet<String> =
            Self::CORE_SECTIONS.iter().map(|&s| s.to_string()).collect();
        GameModules::refusals(modules, &reserved)
    }

    /// Validates every entry beside `GameModules::all()`. Returns one message per problem.
    pub fn validate(&self) -> Vec<String> {
        self.validate_with_modules(GameModules::all())
    }

    /// Validates every entry beside `modules`: section/game isolation, `appliesWhen`, tweak refs,
    /// sources, and no overclocking recommendations.
    pub fn validate_with_modules(&self, modules: &[Arc<dyn GameModule>]) -> Vec<String> {
        let sections = Self::sections(modules);
        let mut known_facts = Facts::known_with_modules(modules);
        for m in modules {
            if let Some(settings) = m.settings() {
                known_facts.insert(settings.fact().to_string());
            }
        }

        let mut errors = Vec::new();
        let mut id_counts: HashMap<&str, usize> = HashMap::new();
        for e in &self.entries {
            *id_counts.entry(e.id.as_str()).or_insert(0) += 1;
        }
        let mut dup_reported = HashSet::new();
        for e in &self.entries {
            if id_counts[e.id.as_str()] > 1 && dup_reported.insert(e.id.as_str()) {
                errors.push(format!("{}: duplicate id", e.id));
            }
        }

        for e in &self.entries {
            let mut err = |msg: String| errors.push(format!("{}: {msg}", e.id));

            if !is_dotted_id(&e.id) {
                err("id must look like section.name-with-dashes".to_string());
            }
            if !sections.iter().any(|s| s == &e.section) {
                err(format!("unknown section \"{}\"", e.section));
            }
            if !e.id.starts_with(&format!("{}.", e.section)) {
                err(format!("id must start with its section \"{}.\"", e.section));
            }
            if e.title.trim().is_empty() || e.why.trim().is_empty() {
                err("title and why are required".to_string());
            }
            if e.steps.is_empty() || e.steps.iter().any(|s| s.trim().is_empty()) {
                err("needs at least one step, and no empty ones".to_string());
            }
            if e.sources.is_empty() {
                err("needs at least one source".to_string());
            }
            if let Some(tweak) = &e.tweak
                && !is_dotted_id(tweak)
            {
                err(format!(
                    "tweak \"{tweak}\" must be a tweak id such as ads.firmware-app-installs"
                ));
            }
            for s in &e.sources {
                if s.label.trim().is_empty() || !is_http_or_https(&s.url) {
                    err(format!(
                        "source \"{}\" needs a label and a web address",
                        s.label
                    ));
                }
            }
            match &e.applies_when {
                None => err(
                    "appliesWhen is required: the facts the row needs, or [] for every PC"
                        .to_string(),
                ),
                Some(conditions) => {
                    for cond in conditions {
                        let bare = cond.trim_start_matches('!');
                        if !known_facts.contains(bare) {
                            err(format!("unknown fact \"{cond}\" in appliesWhen"));
                        }
                    }
                }
            }
            for &term in OVERCLOCK_TERMS {
                let has_oc = mentions_term(&e.title, term)
                    || mentions_term(&e.why, term)
                    || e.steps.iter().any(|s| mentions_term(s, term));
                if has_oc {
                    err(format!("recommends overclocking term \"{term}\""));
                }
            }
        }
        errors
    }
}

/// Linear-time matcher for `^[a-z0-9]+(-[a-z0-9]+)*(\.[a-z0-9]+(-[a-z0-9]+)*)+$`.
pub(crate) fn is_dotted_id(s: &str) -> bool {
    let mut count = 0usize;
    for segment in s.split('.') {
        count += 1;
        if !GameModules::is_id(segment) {
            return false;
        }
    }
    count >= 2
}

fn is_http_or_https(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty()
}

/// Whole-word / phrase case-insensitive check matching `(?<![\p{L}\p{N}])term(?![\p{L}\p{N}])`.
pub fn mentions_term(text: &str, term: &str) -> bool {
    if term.is_empty() {
        return false;
    }
    let haystack: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let needle: Vec<char> = term.chars().flat_map(char::to_lowercase).collect();
    if needle.len() > haystack.len() {
        return false;
    }
    for i in 0..=haystack.len() - needle.len() {
        if haystack[i..i + needle.len()] == needle[..] {
            let before_ok = i == 0 || !haystack[i - 1].is_alphanumeric();
            let after_ok =
                i + needle.len() == haystack.len() || !haystack[i + needle.len()].is_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_checklist_catalog_loads_and_validates() {
        let catalog = ChecklistCatalog::load_embedded().expect("embedded checklist is valid");
        assert!(catalog.validate().is_empty());
        assert!(catalog.find("bios.version").is_some());
        assert!(catalog.find("monitor.refresh").is_some());
        assert!(catalog.find("nvidia.shader-cache").is_some());
        assert!(catalog.find("network.wired").is_some());
        assert!(catalog.find("valorant.multithreaded-rendering").is_some());
        assert!(catalog.find("nvidia.vsync").is_some());
        assert!(catalog.find("nvidia.low-latency").is_some());
    }

    #[test]
    fn mentions_term_respects_word_boundaries() {
        assert!(mentions_term("Enable EXPO in BIOS", "EXPO"));
        assert!(!mentions_term("Export your profile", "EXPO"));
        assert!(mentions_term("Avoid overclocking your CPU", "overclocking"));
    }
}
