//! Selection updates shared by the app backend and CLI when undoing tweaks or batches.
//! Faithful Rust port of `Zeroframe.Core/Engine/RevertSelection.cs`.

use crate::catalog::TweakCatalog;
use crate::catalog::app_packages::AppPackages;
use crate::catalog::selection::{
    AppliedEntry, Selection, SelectionEdit, SelectionEditor, SelectionResolver,
};
use crate::engine::journal::{JournalBatch, JournalEntry, JournalStore, in_effect_tweaks};
use crate::engine::tweak_engine::RevertResult;
use crate::model::{EntryStatus, Tweak};
use crate::storage::settings_store::{SELECTION_KEY, SettingsStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A tweak setup leaves out after undo, with where to pick it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOutTweakInfo {
    pub id: String,
    pub title: String,
    pub category: String,
    #[serde(default)]
    pub back_with: Option<String>,
}

/// The batch's distinct tweak IDs, excluding entries rolled back during apply.
pub fn batch_tweaks(batch: &JournalBatch) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut out = BTreeSet::new();
    for entry in batch
        .entries
        .iter()
        .filter(|e| e.status != EntryStatus::RolledBack)
    {
        if seen.insert(AppPackages::id_key(&entry.tweak_id)) {
            out.insert(entry.tweak_id.clone());
        }
    }
    out
}

/// The batch's tweaks whose every non-rolled-back change was already undone.
pub fn undone(batch: &JournalBatch) -> BTreeSet<String> {
    let mut groups: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for entry in batch
        .entries
        .iter()
        .filter(|e| e.status != EntryStatus::RolledBack)
    {
        let key = AppPackages::id_key(&entry.tweak_id);
        let is_reverted = entry.status == EntryStatus::Reverted;
        groups
            .entry(key)
            .and_modify(|(_, all_reverted)| *all_reverted &= is_reverted)
            .or_insert_with(|| (entry.tweak_id.clone(), is_reverted));
    }
    groups
        .into_values()
        .filter_map(|(id, all_reverted)| all_reverted.then_some(id))
        .collect()
}

/// Tweaks still in effect due to a different account or possible overlap with newer journal entries.
pub fn elsewhere(result: &RevertResult) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut out = BTreeSet::new();
    for id in result
        .other_accounts
        .iter()
        .map(|c| c.tweak_id.as_str())
        .chain(result.blocked_by_newer_batches.iter().map(String::as_str))
    {
        if seen.insert(AppPackages::id_key(id)) {
            out.insert(id.to_owned());
        }
    }
    out
}

/// Tweaks with changes still in effect from runs after `batch_id`.
fn applied_since(store: &dyn JournalStore, batch_id: &str) -> BTreeSet<String> {
    let later: BTreeSet<String> = store
        .list()
        .unwrap_or_default()
        .into_iter()
        .take_while(|b| b.id != batch_id)
        .map(|b| b.id)
        .collect();
    let (in_effect, _) = in_effect_tweaks(store);
    in_effect
        .into_iter()
        .filter(|t| t.batches.iter().any(|b| later.contains(b)))
        .map(|t| t.tweak_id)
        .collect()
}

fn removed_name(entry: &JournalEntry) -> Option<String> {
    let raw = entry.snapshot.as_deref()?;
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    AppPackages::removed_name_from_snapshot(&entry.operation, Some(&val))
}

/// A tweak's title in History: one that removed another app package names it as Windows did,
/// which the undo snapshots keep.
pub fn title(tweak: &Tweak, entries: &[JournalEntry]) -> String {
    let removed = entries
        .iter()
        .filter(|e| AppPackages::id_eq(&e.tweak_id, &tweak.id))
        .find_map(removed_name);
    AppPackages::named(tweak.clone(), removed.as_deref()).title
}

fn applied_entries(batch: &JournalBatch) -> Vec<AppliedEntry> {
    batch
        .entries
        .iter()
        .map(|e| AppliedEntry {
            batch_id: batch.id.clone(),
            seq: e.seq,
            tweak_id: e.tweak_id.clone(),
            operation: e.operation.clone(),
            status: e.status,
        })
        .collect()
}

/// Takes what an undone run added to the saved selection back out, so setup doesn't make its
/// changes again. Unreadable selections are left alone so undo still finishes.
pub fn take_back(
    catalog: &TweakCatalog,
    store: &dyn JournalStore,
    settings: &SettingsStore,
    batch: &JournalBatch,
    undone_before: &BTreeSet<String>,
    elsewhere_ids: &BTreeSet<String>,
) {
    let Some(recorded) = &batch.selection else {
        return;
    };

    let mut kept_keys: BTreeSet<String> = applied_since(store, &batch.id)
        .iter()
        .map(|id| AppPackages::id_key(id))
        .collect();
    kept_keys.extend(undone_before.iter().map(|id| AppPackages::id_key(id)));
    kept_keys.extend(elsewhere_ids.iter().map(|id| AppPackages::id_key(id)));

    let included: Vec<String> = recorded
        .included
        .iter()
        .filter(|id| !kept_keys.contains(&AppPackages::id_key(id)))
        .cloned()
        .collect();
    let mut unexcluded: Vec<String> = recorded
        .unexcluded
        .iter()
        .filter(|id| !kept_keys.contains(&AppPackages::id_key(id)))
        .cloned()
        .collect();

    let saved = match settings.get_json::<Selection>(SELECTION_KEY) {
        Ok(Some(loaded)) => SelectionEditor::upgrade(loaded),
        _ => return,
    };

    let unexcluded_set: HashSet<String> = unexcluded.iter().cloned().collect();
    let entries = applied_entries(batch);
    let split = SelectionEditor::split_off(catalog, &unexcluded_set, &entries);
    for id in split {
        let key = AppPackages::id_key(&id);
        let in_include = saved
            .include
            .iter()
            .any(|inc| AppPackages::id_key(inc) == key);
        if !in_include && !kept_keys.contains(&key) {
            unexcluded.push(id);
        }
    }

    let edit = SelectionEdit {
        included,
        unexcluded,
    };
    let mut updated = SelectionEditor::take_back(&saved, &edit);
    if !SelectionResolver::resolve(catalog, &updated)
        .errors
        .is_empty()
    {
        let without_unexcluded = SelectionEdit {
            included: edit.included,
            unexcluded: Vec::new(),
        };
        updated = SelectionEditor::take_back(&saved, &without_unexcluded);
    }
    let cleaned = SelectionEditor::clean(&updated, catalog);
    let _ = settings.set_json(SELECTION_KEY, &cleaned);
}

/// Leaves undone tweaks out of setup, along with selected tweaks that depend on them.
pub fn leave_out(
    catalog: &TweakCatalog,
    settings: &SettingsStore,
    ids: &[String],
    batch: &JournalBatch,
) -> Vec<LeftOutTweakInfo> {
    let mut dedup_keys = BTreeSet::new();
    let mut all_ids: Vec<String> = Vec::new();
    for id in ids {
        if dedup_keys.insert(AppPackages::id_key(id)) {
            all_ids.push(id.clone());
        }
    }
    let all_ids_set: HashSet<String> = all_ids.iter().cloned().collect();
    let entries = applied_entries(batch);
    for split_id in SelectionEditor::split_off(catalog, &all_ids_set, &entries) {
        if dedup_keys.insert(AppPackages::id_key(&split_id)) {
            all_ids.push(split_id);
        }
    }

    let loaded = match settings.get_json::<Selection>(SELECTION_KEY) {
        Ok(val) => val,
        Err(_) => return Vec::new(),
    };
    let saved = match loaded {
        Some(sel) => SelectionEditor::upgrade(sel),
        None => Selection::default(),
    };
    let resolved = SelectionResolver::resolve(catalog, &saved);
    let chosen_keys: BTreeSet<String> = resolved
        .tweaks
        .iter()
        .map(|t| AppPackages::id_key(&t.id))
        .collect();

    let drop: Vec<String> = all_ids
        .iter()
        .filter(|id| chosen_keys.contains(&AppPackages::id_key(id)))
        .cloned()
        .collect();
    let recorded: Vec<String> = all_ids
        .iter()
        .filter(|id| {
            !chosen_keys.contains(&AppPackages::id_key(id))
                && saved.back_with.contains_key(id.as_str())
        })
        .cloned()
        .collect();

    if drop.is_empty() && recorded.is_empty() {
        return Vec::new();
    }
    if !resolved.errors.is_empty() {
        return Vec::new();
    }

    let mut to_exclude = drop.clone();
    to_exclude.extend(recorded);
    let chosen = SelectionEditor::choose(&saved, catalog, &[], &to_exclude);
    let updated = chosen.updated;
    let left_out = chosen.left_out;
    let updated_resolved = SelectionResolver::resolve(catalog, &updated);
    if !updated_resolved.errors.is_empty() {
        return Vec::new();
    }

    let cleaned = SelectionEditor::clean(&updated, catalog);
    let _ = settings.set_json(SELECTION_KEY, &cleaned);

    let left_out_map: BTreeMap<&str, &Vec<String>> = left_out
        .iter()
        .map(|(id, needs)| (id.as_str(), needs))
        .collect();
    let mut result = Vec::new();
    for id in drop.iter().chain(left_out.iter().map(|(id, _)| id)) {
        if let Some(tweak) = catalog.find(id) {
            let back_with = left_out_map
                .get(tweak.id.as_str())
                .and_then(|needs| needs.first())
                .cloned();
            result.push(LeftOutTweakInfo {
                id: tweak.id.clone(),
                title: title(&tweak, &batch.entries),
                category: tweak.category.clone(),
                back_with,
            });
        }
    }
    result
}
