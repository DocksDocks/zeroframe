//! `history` and `revert` commands with exact `last_entry` preflight, dependent undo preview,
//! security-driver retention notice, and Explorer restart.
//! Faithful Rust port of `Zeroframe.Cli/Commands.History.cs`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use zeroframe_core::catalog::{AppPackages, DriverUpdates, TweakCatalog};
use zeroframe_core::engine::handlers::files_and_gpu::DriverUpdateHandler;
use zeroframe_core::engine::{
    JournalBatch, JournalEntry, JournalStore, LeftOutTweakInfo, RevertOptions, TweakEngine,
    explorer_restart, registry_backup, revert_selection,
};
use zeroframe_core::model::{Operation, random_hex};
use zeroframe_core::scan::NvidiaAudit;
use zeroframe_core::sessions::LeaseHold;
use zeroframe_core::storage::{SettingsStore, SqliteJournalStore};

use crate::command_line::{CommandLine, UsageError};
use crate::commands::{
    confirm, format_local_hm, print_engine_line, print_unreadable, restart_explorer,
};
use crate::printable::{CliStreams, InputReader};
use crate::session::{CliError, CliResult, Session};

pub fn history(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    let db = session.database(&mut streams.err)?;
    let batches = SqliteJournalStore::new(db)
        .list()
        .map_err(CliError::Other)?;
    if batches.is_empty() {
        streams.out.writeln("No changes yet.");
        return Ok(0);
    }

    let backups = session.backups()?;
    let offset = session.clock().offset_minutes_local();
    for b in batches {
        let local_time = format_local_hm(b.created_at, offset);
        let failed = if b.failed > 0 {
            format!(", {} failed", b.failed)
        } else {
            String::new()
        };
        let rp = if b.restore_point.is_some() {
            "  [restore point]"
        } else {
            ""
        };
        streams.out.writeln(&format!(
            "  {}  {local_time}  {:>4} changes, {:>4} in effect{failed}{rp}",
            b.id, b.total, b.active
        ));
        if let Ok(Some(backup)) = backups.find(&b.id, registry_backup::FILE_NAME) {
            streams
                .out
                .writeln(&format!("      Registry backup: {backup}"));
        }
    }
    Ok(0)
}

pub fn revert(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
    input: &mut dyn InputReader,
) -> CliResult<i32> {
    line.allow(&["all", "tweak", "yes"])?;
    let all = line.has("all");
    if all {
        line.expect_positional(0, "revert --all [--tweak a,b]")?;
    } else {
        line.expect_positional(1, "revert <batch> [--tweak a,b]")?;
    }

    let db = session.database(&mut streams.err)?;
    let store = SqliteJournalStore::new(Arc::clone(&db));
    let catalog = session.catalog()?;
    let only: Option<BTreeSet<String>> = {
        let tweaks = line.values("tweak");
        if tweaks.is_empty() {
            None
        } else {
            Some(tweaks.iter().cloned().collect())
        }
    };

    // Retain the complete active set, including unreadable batches, before asking the user.
    let ids: Vec<String> = if all {
        store
            .list()
            .map_err(CliError::Other)?
            .into_iter()
            .filter(|b| b.active > 0)
            .map(|b| b.id)
            .collect()
    } else {
        vec![line.positional[0].clone()]
    };

    let mut confirmed: HashMap<String, Option<i32>> = HashMap::new();
    let mut batches: Vec<JournalBatch> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();

    for id in &ids {
        let batch = match store.load(id) {
            Ok(opt) => opt,
            Err(err) if all && is_unreadable_batch_error(&err) => {
                confirmed.insert(id.clone(), None);
                unreadable.push(id.clone());
                continue;
            }
            Err(err) => return Err(CliError::InvalidData(err)),
        };
        let Some(batch) = batch else {
            if !all {
                return Err(CliError::Usage(UsageError::new(format!(
                    "No batch \"{id}\". See \"zeroframe history\"."
                ))));
            }
            continue;
        };
        if let Some(refusal) = TweakEngine::revert_refusal(&batch) {
            streams.err.writeln(refusal);
            return Ok(1);
        }
        let last = last_entry(&batch);
        if last < -1 {
            return Err(CliError::Usage(UsageError::new(format!(
                "Batch \"{id}\" has an invalid journal extent. Nothing changed."
            ))));
        }
        confirmed.insert(id.clone(), Some(last));
        batches.push(batch);
    }

    let mut targeted: Vec<JournalEntry> = Vec::new();
    for batch in &batches {
        let dependents: Vec<String> = match &only {
            Some(req) => TweakEngine::dependent_undo_ids_with_catalog(&catalog, batch, req),
            None => Vec::new(),
        };
        for entry in undo_targets(batch, only.as_ref(), &dependents) {
            targeted.push(entry.clone());
        }
        for id in &dependents {
            streams
                .out
                .writeln(&format!("  Also undo: {}", undo_title(batch, id, &catalog)));
        }
    }

    print_unreadable(&unreadable, &mut streams.out);
    if targeted.is_empty() {
        streams.out.writeln("Nothing to undo.");
        return Ok(if unreadable.is_empty() { 0 } else { 3 });
    }

    let explorer = targeted
        .iter()
        .any(|e| explorer_restart::read_at_start(&e.operation));
    let mut stays: Vec<String> = Vec::new();
    let mut seen_stays: HashSet<String> = HashSet::new();
    for entry in &targeted {
        if DriverUpdateHandler::stays_on_undo(
            &entry.operation,
            entry.snapshot.as_deref(),
            entry.needs_undo(),
        ) && let Operation::DriverUpdate { driver, .. } = &entry.operation
            && let Some(allowed) = DriverUpdates::find(driver)
            && seen_stays.insert(allowed.name.clone())
        {
            stays.push(allowed.name.clone());
        }
    }

    let mut prompt_line = format!("Undo {} changes?", targeted.len());
    for name in &stays {
        prompt_line.push_str(&format!(" The {name} stays installed."));
    }
    if explorer {
        prompt_line.push_str(" Explorer restarts after.");
    }
    streams.out.writeln(&prompt_line);

    if !confirm("Continue?", line, streams, input)? {
        streams.out.writeln("Nothing changed.");
        return Ok(0);
    }

    let hold = if all {
        LeaseHold::revert_all(
            Arc::clone(&db),
            Session::LEASE_HOLDER,
            Some(session.clock()),
        )?
    } else {
        LeaseHold::revert(
            Arc::clone(&db),
            Session::LEASE_HOLDER,
            &targeted,
            Some(session.clock()),
        )?
    };
    let engine = session.engine(&hold, &mut streams.err)?;

    // Re-validate every current batch after acquiring the lease before restoring anything.
    let current_ids: Vec<String> = if all {
        store
            .list()
            .map_err(CliError::Other)?
            .into_iter()
            .filter(|b| b.active > 0)
            .map(|b| b.id)
            .collect()
    } else {
        ids
    };

    batches.clear();
    unreadable.clear();
    for id in &current_ids {
        let Some(&expected_last) = confirmed.get(id) else {
            return Ok(changed_undo_scope(streams));
        };
        let batch = match store.load(id) {
            Ok(opt) => opt,
            Err(err) if all && is_unreadable_batch_error(&err) => {
                if expected_last.is_some() {
                    return Ok(changed_undo_scope(streams));
                }
                unreadable.push(id.clone());
                continue;
            }
            Err(err) => return Err(CliError::InvalidData(err)),
        };
        let Some(batch) = batch else {
            continue;
        };
        if expected_last.is_none_or(|exp| last_entry(&batch) != exp) {
            return Ok(changed_undo_scope(streams));
        }
        if let Some(refusal) = TweakEngine::revert_refusal(&batch) {
            streams.err.writeln(refusal);
            return Ok(1);
        }
        batches.push(batch);
    }

    let has_any_targets = batches.iter().any(|b| {
        let deps = engine.dependent_undo_ids(b, only.as_ref());
        undo_targets(b, only.as_ref(), &deps).next().is_some()
    });
    if !has_any_targets {
        print_unreadable(&unreadable, &mut streams.out);
        streams
            .out
            .writeln("Nothing left to undo: it was undone meanwhile.");
        return Ok(if unreadable.is_empty() { 0 } else { 3 });
    }

    let revert_options = RevertOptions {
        tweak_ids: only.clone(),
        run_id: all.then(|| random_hex(16)),
        ..RevertOptions::default()
    };

    let settings = SettingsStore::new(Arc::clone(&db));
    let mut restored = 0usize;
    let mut errors: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut other_accounts: Vec<String> = Vec::new();
    let mut succeeded_dependents: Vec<String> = Vec::new();
    let mut failed_dependents: Vec<String> = Vec::new();
    let mut left_out: Vec<LeftOutTweakInfo> = Vec::new();
    let mut left_out_keys: HashSet<String> = HashSet::new();
    let mut restart_explorer_flag = false;
    let mut restart_windows_flag = false;
    let mut all_elsewhere_keys: HashSet<String> = HashSet::new();
    let mut targeted_in_batches: Vec<String> = Vec::new();
    let mut targeted_in_batches_keys: HashSet<String> = HashSet::new();
    let mut combined_entries: Vec<JournalEntry> = Vec::new();

    for batch in &mut batches {
        streams.out.writeln(&format!("Batch {}", batch.id));
        let undone_before = revert_selection::undone(batch);
        let result = {
            let out = &mut streams.out;
            let mut log_fn = |msg: &str| print_engine_line(msg, out);
            engine
                .revert(batch, &revert_options, Some(&mut log_fn))
                .map_err(CliError::Other)?
        };
        let elsewhere = revert_selection::elsewhere(&result);
        let elsewhere_keys: HashSet<String> =
            elsewhere.iter().map(|id| AppPackages::id_key(id)).collect();
        let batch_tweaks = revert_selection::batch_tweaks(batch);
        let batch_tweak_keys: HashSet<String> = batch_tweaks
            .iter()
            .map(|id| AppPackages::id_key(id))
            .collect();

        if let Some(only_set) = &only {
            all_elsewhere_keys.extend(elsewhere_keys);
            let mut matched_any = false;
            for id in only_set {
                let key = AppPackages::id_key(id);
                if !batch_tweak_keys.contains(&key) {
                    continue;
                }
                matched_any = true;
                if targeted_in_batches_keys.insert(key) {
                    targeted_in_batches.push(id.clone());
                }
            }
            if matched_any {
                combined_entries.extend(batch.entries.iter().cloned());
            }
        } else {
            if !all && batch_tweaks.len() == 1 {
                let to_leave_out: Vec<String> = batch_tweaks
                    .iter()
                    .filter(|id| !elsewhere_keys.contains(&AppPackages::id_key(id)))
                    .cloned()
                    .collect();
                if !to_leave_out.is_empty() {
                    for item in
                        revert_selection::leave_out(&catalog, &settings, &to_leave_out, batch)
                    {
                        if left_out_keys.insert(AppPackages::id_key(&item.id)) {
                            left_out.push(item);
                        }
                    }
                }
            }
            revert_selection::take_back(
                &catalog,
                &store,
                &settings,
                batch,
                &undone_before,
                &elsewhere,
            );
        }

        restored += result.restored;
        errors.extend(result.errors.iter().map(|e| hold.explain_undo(e)));
        kept.extend(result.kept);
        other_accounts.extend(result.other_accounts.iter().map(|c| c.text()));
        succeeded_dependents.extend(
            result
                .succeeded_dependents
                .iter()
                .map(|id| undo_title(batch, id, &catalog)),
        );
        failed_dependents.extend(
            result
                .failed_dependents
                .iter()
                .map(|id| undo_title(batch, id, &catalog)),
        );
        restart_explorer_flag |= result.restart_explorer;
        restart_windows_flag |= result.reboot_needed;
    }
    session.flush_change_log_warnings(&mut streams.err);

    if only.is_some() && !batches.is_empty() {
        let to_leave_out: Vec<String> = targeted_in_batches
            .iter()
            .filter(|id| !all_elsewhere_keys.contains(&AppPackages::id_key(id)))
            .cloned()
            .collect();
        if !to_leave_out.is_empty() {
            let mut combined_batch = batches[0].clone();
            combined_batch.entries = combined_entries;
            for item in
                revert_selection::leave_out(&catalog, &settings, &to_leave_out, &combined_batch)
            {
                if left_out_keys.insert(AppPackages::id_key(&item.id)) {
                    left_out.push(item);
                }
            }
        }
    }

    streams.out.writeln_empty();
    streams
        .out
        .writeln(&format!("Restored {restored} changes."));
    for title in &succeeded_dependents {
        streams
            .out
            .writeln(&format!("  Dependent undo completed: {title}"));
    }
    for title in &failed_dependents {
        streams
            .out
            .writeln(&format!("  Dependent still needs undo: {title}"));
    }
    for item in &left_out {
        match &item.back_with {
            Some(back_with) => streams.out.writeln(&format!(
                "  Left out of setup: {} (comes back with zeroframe select --include {back_with})",
                item.title
            )),
            None => streams.out.writeln(&format!(
                "  Left out of setup: {} (re-add with zeroframe select --include {})",
                item.title, item.id
            )),
        }
    }
    for k in &kept {
        streams.out.writeln(&format!("  Kept: {k}"));
    }
    for change in &other_accounts {
        streams.out.writeln(&format!("  Left: {change}"));
    }
    for error in &errors {
        streams
            .out
            .writeln(&format!("  Failed: {}", NvidiaAudit::printable(error)));
    }
    print_unreadable(&unreadable, &mut streams.out);
    if !errors.is_empty() {
        streams
            .out
            .writeln("Run the same command again to retry the failed ones.");
    }
    if restart_windows_flag {
        streams.out.writeln("Restart Windows to finish.");
    }
    restart_explorer(session, restart_explorer_flag, &mut streams.out);

    Ok(
        if errors.is_empty() && other_accounts.is_empty() && unreadable.is_empty() {
            0
        } else {
            3
        },
    )
}

fn last_entry(batch: &JournalBatch) -> i32 {
    batch.entries.iter().map(|e| e.seq).max().unwrap_or(-1)
}

fn undo_targets<'a>(
    batch: &'a JournalBatch,
    only: Option<&'a BTreeSet<String>>,
    dependents: &'a [String],
) -> impl Iterator<Item = &'a JournalEntry> {
    batch.entries.iter().filter(move |e| {
        e.needs_undo()
            && only.is_none_or(|set| {
                set.contains(&e.tweak_id) || dependents.iter().any(|d| d == &e.tweak_id)
            })
    })
}

fn undo_title(batch: &JournalBatch, id: &str, catalog: &TweakCatalog) -> String {
    if let Some(tweak) = catalog.find(id) {
        revert_selection::title(&tweak, &batch.entries)
    } else {
        batch
            .entries
            .iter()
            .find(|e| e.tweak_id == id)
            .map(|e| e.description.clone())
            .unwrap_or_else(|| id.to_string())
    }
}

fn is_unreadable_batch_error(msg: &str) -> bool {
    msg.contains("invalid operation JSON")
        || msg.contains("invalid snapshot JSON")
        || msg.contains("invalid selection JSON")
        || msg.contains("Unknown batch kind")
        || msg.contains("Unknown journal entry status")
        || msg.contains("Invalid ISO-8601")
}

fn changed_undo_scope(streams: &mut CliStreams<'_>) -> i32 {
    streams.err.writeln(
        "The undo history changed while confirmation waited. Refresh with \"zeroframe history\" and run the command again.",
    );
    1
}
