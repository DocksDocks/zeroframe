//! Hardware, firmware, display, NVIDIA, game, and network checklist catalog, probes, and HTML report.
//! Faithful Rust port of `Zeroframe.Core/Checklist/`.

pub mod builder;
pub mod catalog;
pub mod firmware_fixes;
pub mod html;

pub use crate::api::dto::ChecklistStatus;
pub use builder::{ChecklistBuilder, SpeedDuplexReader};
pub use catalog::{ChecklistCatalog, OVERCLOCK_TERMS, mentions_term};
pub use firmware_fixes::{FirmwareBoard, FirmwareFix, FirmwareFixes, FirmwareLine};
pub use html::ChecklistHtml;

use crate::model::{Source, UtcTime};
use serde::{Deserialize, Serialize};

/// An item's authored text from `data/checklist/*.json` or `<game>.checklist.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistEntry {
    pub id: String,
    pub section: String,
    pub title: String,
    pub why: String,
    pub steps: Vec<String>,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub tweak: Option<String>,
    #[serde(default)]
    pub applies_when: Option<Vec<String>>,
}

/// What a probe found for one checklist item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistFinding {
    pub status: ChecklistStatus,
    pub detected: Option<String>,
    pub note: Option<String>,
    pub sources: Vec<Source>,
}

/// One resolved row of a [`ChecklistReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistItem {
    pub id: String,
    pub section: String,
    pub title: String,
    pub status: ChecklistStatus,
    #[serde(default)]
    pub detected: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub done: bool,
    pub optional: bool,
    pub why: String,
    pub steps: Vec<String>,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub tweak: Option<String>,
}

/// Port exhaustion events recorded in the local Windows System log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortHistory {
    pub recent_count: i32,
    pub month_count: i32,
    #[serde(default)]
    pub latest: Option<UtcTime>,
}

/// A game whose settings rows the report holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistGame {
    pub id: String,
    pub name: String,
    pub account: String,
}

/// Summary counts of a [`ChecklistReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistCounts {
    pub to_change: i32,
    pub optional: i32,
    pub disputed: i32,
    pub fine: i32,
}

impl ChecklistCounts {
    pub fn of(items: &[ChecklistItem]) -> Self {
        let mut to_change = 0i32;
        let mut optional = 0i32;
        let mut disputed = 0i32;
        for item in items {
            if item.status != ChecklistStatus::Action {
                continue;
            }
            if item.done {
                disputed += 1;
            } else if item.optional {
                optional += 1;
            } else {
                to_change += 1;
            }
        }
        Self {
            to_change,
            optional,
            disputed,
            fine: items.len() as i32 - to_change - optional - disputed,
        }
    }
}

/// Complete checklist report produced by [`ChecklistBuilder::build`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistReport {
    pub items: Vec<ChecklistItem>,
    pub games: Vec<ChecklistGame>,
    pub taken: UtcTime,
    /// Signed local UTC offset in minutes when the report was taken (for local HTML rendering).
    #[serde(default)]
    pub taken_offset_minutes: i32,
    #[serde(default)]
    pub port_history: Option<PortHistory>,
}

impl ChecklistReport {
    pub fn counts(&self) -> ChecklistCounts {
        ChecklistCounts::of(&self.items)
    }
}
