//! Newer-batch overlap guard read before undoing a `BatchKind::Tweaks` batch.
//! Faithful Rust port of `Zeroframe.Core/Engine/ActiveUndoHistory.cs`.

use crate::engine::journal::{BatchLoadError, JournalStore};
use crate::model::{Operation, RegHive};
use std::collections::BTreeMap;

const UNAVAILABLE: &str =
    "Undo history could not be verified; refresh History before undoing this batch.";

/// Still-active changes newer than the target batch, read while the caller holds the change lease.
#[derive(Debug, Default)]
pub struct ActiveUndoHistory {
    by_resource: BTreeMap<String, String>,
    unavailable: Option<String>,
}

impl ActiveUndoHistory {
    pub fn read(journal: &dyn JournalStore, batch_id: &str) -> Self {
        let mut history = Self::default();
        let summaries = match journal.list() {
            Ok(list) => list,
            Err(_) => {
                history.unavailable = Some(UNAVAILABLE.to_string());
                return history;
            }
        };

        for summary in summaries {
            if summary.id == batch_id {
                return history;
            }
            if summary.active == 0 {
                continue;
            }
            let batch = match journal.load_checked(&summary.id) {
                Ok(Some(b)) => b,
                Ok(None) | Err(BatchLoadError::Storage(_)) => {
                    history.unavailable = Some(UNAVAILABLE.to_string());
                    return history;
                }
                Err(BatchLoadError::Unreadable(_)) => {
                    history.unavailable = Some(format!(
                        "Newer batch {} could not be read; undo it first with a version that can read it.",
                        summary.id
                    ));
                    return history;
                }
            };
            for entry in batch.entries.into_iter().filter(|e| e.needs_undo()) {
                if let Some(key) = resource(&entry.operation) {
                    history
                        .by_resource
                        .entry(key)
                        .or_insert_with(|| batch.id.clone());
                }
            }
        }

        history.unavailable = Some(UNAVAILABLE.to_string());
        history
    }

    pub fn blocker(&self, operation: &Operation) -> Option<String> {
        if let Some(reason) = &self.unavailable {
            return Some(reason.clone());
        }
        let key = resource(operation)?;
        let batch = self.by_resource.get(&key)?;
        Some(format!(
            "Newer batch {batch} may affect the same setting. Undo its change first."
        ))
    }
}

// Covers fixed registry writes. A flag edit claims the whole value, since a plain registry restore
// could overwrite any bit. Dynamic providers need their own resource model.
fn resource(op: &Operation) -> Option<String> {
    match op {
        Operation::Registry {
            hive, path, name, ..
        }
        | Operation::RegistryFlags {
            hive, path, name, ..
        } => registry_resource(*hive, path, name),
        _ => None,
    }
}

fn registry_resource(hive: RegHive, path: &str, name: &str) -> Option<String> {
    if !matches!(hive, RegHive::Hklm | RegHive::Hkcu) || path.contains('|') || name.contains('|') {
        return None;
    }
    let mut parts: Vec<&str> = path.split('\\').collect();
    if parts.len() < 2
        || parts
            .iter()
            .any(|part| part.is_empty() || part.eq_ignore_ascii_case("Wow6432Node"))
    {
        return None;
    }
    if parts[0].eq_ignore_ascii_case("SOFTWARE") {
        return Some(registry_value_key(hive, path, name));
    }
    if hive == RegHive::Hklm
        && parts.len() >= 3
        && parts[0].eq_ignore_ascii_case("SYSTEM")
        && (parts[1].eq_ignore_ascii_case("CurrentControlSet") || is_numbered_control_set(parts[1]))
    {
        // CurrentControlSet can refer to a numbered control set. Group the same setting across sets.
        parts[1] = "CurrentControlSet";
        return Some(registry_value_key(hive, &parts.join("\\"), name));
    }
    None
}

fn is_numbered_control_set(part: &str) -> bool {
    part.len() == 13
        && part.is_char_boundary(10)
        && part[..10].eq_ignore_ascii_case("ControlSet")
        && part[10..].bytes().all(|b| b.is_ascii_digit())
}

fn registry_value_key(hive: RegHive, path: &str, name: &str) -> String {
    format!(
        "registry|{}|{}|{}",
        hive.as_str(),
        path.to_uppercase(),
        name.to_uppercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_numbered_control_sets_and_ignores_wow6432node() {
        assert_eq!(
            registry_resource(RegHive::Hklm, r"SYSTEM\ControlSet001\Services\Foo", "Start"),
            registry_resource(
                RegHive::Hklm,
                r"SYSTEM\CurrentControlSet\Services\Foo",
                "Start"
            )
        );
        assert!(registry_resource(RegHive::Hklm, r"SOFTWARE\Wow6432Node\Test", "Val").is_none());
        assert!(registry_resource(RegHive::DefaultUser, r"SOFTWARE\Test", "Val").is_none());
    }
}
