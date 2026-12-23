//! Snapshot and diff of a game's `.ini` settings files (`zeroframe <id> capture` / `diff`).
//! Faithful Rust port of `Zeroframe.Core/Games/GameCapture.cs`.

use crate::games::IniChange;
use crate::model::UtcTime;
use crate::platform::{IniDocument, PlatformResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// Every key of every settings file of a game: relative path -> `"[section] key"` -> value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameCapture {
    pub taken: UtcTime,
    pub files: BTreeMap<String, BTreeMap<String, String>>,
}

impl GameCapture {
    pub fn new(taken: UtcTime, files: BTreeMap<String, BTreeMap<String, String>>) -> Self {
        Self { taken, files }
    }

    /// Captures every key of every `.ini` file under `root`, excluding top-level folders in `skipped_folders`.
    pub fn of_ini_files(root: &str, skipped_folders: &[&str]) -> PlatformResult<Self> {
        let mut files: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let root_path = Path::new(root);
        if !root_path.is_dir() {
            return Ok(Self {
                taken: UtcTime::now(),
                files,
            });
        }

        let mut ini_paths = Vec::new();
        collect_ini_files(root_path, root_path, skipped_folders, &mut ini_paths)?;

        for full_path in ini_paths {
            let rel = full_path
                .strip_prefix(root_path)
                .unwrap_or(&full_path)
                .to_string_lossy()
                .replace('/', "\\");
            let doc = IniDocument::load(&full_path)?;
            // Preserve case-insensitive last-wins semantics for duplicate keys in one file.
            let mut canonical_keys: HashMap<String, String> = HashMap::new();
            let mut entries: BTreeMap<String, String> = BTreeMap::new();
            for (section, key, value) in doc.entries() {
                let entry_key = format!("[{section}] {key}");
                let lower = entry_key.to_ascii_lowercase();
                if let Some(prev_key) = canonical_keys.get(&lower) {
                    entries.remove(prev_key);
                }
                canonical_keys.insert(lower, entry_key.clone());
                entries.insert(entry_key, value);
            }
            files.insert(rel, entries);
        }

        Ok(Self {
            taken: UtcTime::now(),
            files,
        })
    }

    /// Keys added, changed, or removed between two captures, ordered case-insensitively by file and entry.
    pub fn diff(before: &GameCapture, after: &GameCapture) -> Vec<IniChange> {
        let mut file_names: Vec<String> = Vec::new();
        let mut seen_files: HashMap<String, ()> = HashMap::new();
        for name in before.files.keys().chain(after.files.keys()) {
            let lower = name.to_ascii_lowercase();
            if seen_files.insert(lower, ()).is_none() {
                file_names.push(name.clone());
            }
        }
        file_names.sort_by_key(|a| a.to_ascii_lowercase());

        let mut changes = Vec::new();
        for file in file_names {
            let old_entries = entries_ci(before, &file);
            let new_entries = entries_ci(after, &file);

            let mut entry_keys: Vec<String> = Vec::new();
            let mut seen_keys: HashMap<String, ()> = HashMap::new();
            for (lower, (orig, _)) in old_entries.iter().chain(new_entries.iter()) {
                if seen_keys.insert(lower.clone(), ()).is_none() {
                    entry_keys.push(orig.clone());
                }
            }
            entry_keys.sort_by_key(|a| a.to_ascii_lowercase());

            for entry in entry_keys {
                let lower = entry.to_ascii_lowercase();
                let old_val = old_entries.get(&lower).map(|(_, v)| v.clone());
                let new_val = new_entries.get(&lower).map(|(_, v)| v.clone());
                if old_val != new_val {
                    changes.push(IniChange {
                        file: file.clone(),
                        entry,
                        before: old_val,
                        after: new_val,
                    });
                }
            }
        }
        changes
    }
}

fn collect_ini_files(
    root: &Path,
    dir: &Path,
    skipped_folders: &[&str],
    out: &mut Vec<PathBuf>,
) -> PlatformResult<()> {
    let entries = fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if dir == root
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && skipped_folders.iter().any(|s| s.eq_ignore_ascii_case(name))
            {
                continue;
            }
            collect_ini_files(root, &path, skipped_folders, out)?;
        } else if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn entries_ci(capture: &GameCapture, file: &str) -> HashMap<String, (String, String)> {
    let mut out = HashMap::new();
    if let Some((_, entries)) = capture
        .files
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(file))
    {
        for (k, v) in entries {
            out.insert(k.to_ascii_lowercase(), (k.clone(), v.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_detects_added_changed_and_removed_case_insensitively() {
        let mut before_files = BTreeMap::new();
        let mut f1 = BTreeMap::new();
        f1.insert("[Sec] KeyA".into(), "1".into());
        f1.insert("[Sec] KeyB".into(), "old".into());
        before_files.insert(r"WindowsClient\GameUserSettings.ini".into(), f1);

        let mut after_files = BTreeMap::new();
        let mut f2 = BTreeMap::new();
        f2.insert("[sec] keya".into(), "1".into());
        f2.insert("[Sec] KeyB".into(), "new".into());
        f2.insert("[Sec] KeyC".into(), "added".into());
        after_files.insert(r"windowsclient\gameusersettings.ini".into(), f2);

        let before = GameCapture::new(UtcTime::UNIX_EPOCH, before_files);
        let after = GameCapture::new(UtcTime::UNIX_EPOCH, after_files);
        let diff = GameCapture::diff(&before, &after);
        assert_eq!(diff.len(), 2);
        assert_eq!(diff[0].entry, "[Sec] KeyB");
        assert_eq!(diff[0].before.as_deref(), Some("old"));
        assert_eq!(diff[0].after.as_deref(), Some("new"));
        assert_eq!(diff[1].entry, "[Sec] KeyC");
        assert_eq!(diff[1].before, None);
        assert_eq!(diff[1].after.as_deref(), Some("added"));
    }
}
