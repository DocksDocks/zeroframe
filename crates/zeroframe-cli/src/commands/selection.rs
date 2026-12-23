//! `select`, `export-profile`, profile loading, selection modification, and leftover reporting.
//! Faithful Rust port of `Zeroframe.Cli/Commands.Selection.cs`.

use std::collections::{HashMap, HashSet};
use std::fs;

use zeroframe_core::catalog::selection::{
    LeftInEffect, ResolvedSelection, Selection, SelectionEditor, SelectionResolver,
};
use zeroframe_core::catalog::{AppPackages, TweakCatalog};
use zeroframe_core::engine::journal::JournalEntry;
use zeroframe_core::model::Tweak;
use zeroframe_core::platform::Appx;
use zeroframe_core::scan::NvidiaAudit;
use zeroframe_core::storage::SqliteJournalStore;

use crate::command_line::{CommandLine, UsageError};
use crate::commands::{
    entry_description, print_failed_undo, print_selection, print_unreadable, read_in_effect,
};
use crate::printable::{CliStreams, PrintableWriter};
use crate::save_file::{new_file_path, save_file};
use crate::session::{CliError, CliResult, Session};

pub fn select(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["include", "exclude", "profiles", "reset"])?;
    let saved = session
        .saved_selection(&mut streams.err)?
        .unwrap_or_default();
    let changing = line.has("reset")
        || !line.values("include").is_empty()
        || !line.values("exclude").is_empty()
        || !line.values("profiles").is_empty();

    let base = if line.has("reset") {
        Selection::default()
    } else {
        saved.clone()
    };
    let selection = modify_for_session(&base, line, session)?;
    let catalog = session.catalog()?;
    print_dropped_notes(&catalog, &saved, &selection, &mut streams.out);
    let resolved = resolve(&catalog, &selection, &mut streams.out)?;
    if changing {
        session.save_selection(&selection, &mut streams.err)?;
        streams.out.writeln("Saved.");
    }
    print_selection(&selection, "saved", &mut streams.out);
    let dep_note = if resolved.added_dependencies.is_empty() {
        String::new()
    } else {
        format!(
            ", including {} as dependencies",
            resolved.added_dependencies.join(", ")
        )
    };
    streams.out.writeln(&format!(
        "  Selected:   {} tweaks{dep_note}",
        resolved.tweaks.len()
    ));
    Ok(0)
}

pub fn export_profile(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["yes"])?;
    line.expect_positional(1, "export-profile <file>")?;
    let path = new_file_path(&line.positional[0], line.has("yes"))?;
    session.require_admin()?;

    let (selection, _) = session.load_selection(&mut streams.err)?;
    let catalog = session.catalog()?;
    // Notes say what the file leaves out (e.g. an earlier version's pick of Edge).
    let _ = resolve(&catalog, &selection, &mut streams.out)?;

    let cleaned = SelectionEditor::clean(&selection, &catalog);
    let json = serde_json::to_vec_pretty(&cleaned)
        .map_err(|e| CliError::Other(format!("Failed to serialize profile: {e}")))?;
    save_file(&path, &json, line.has("yes"))?;

    let path_str = path.to_string_lossy();
    if NvidiaAudit::is_printable(&path_str) {
        streams.out.writeln(&format!(
            "Saved {path_str}. On another PC: zeroframe apply --profile {}",
            CommandLine::quote(&path_str)
        ));
    } else {
        streams.out.writeln(&format!(
            "Saved {path_str}. On another PC, pass this file to: zeroframe apply --profile <file>"
        ));
    }
    Ok(0)
}

/// Reads and upgrades a profile file (matching `Commands.ReadProfile`).
pub fn read_profile(path: &str) -> CliResult<Selection> {
    let text = fs::read_to_string(path)
        .map_err(|e| CliError::Usage(UsageError::new(format!("Can't read {path}: {e}"))))?;
    if text.trim().is_empty() {
        return Err(CliError::Usage(UsageError::new(format!(
            "{path} is empty."
        ))));
    }
    let value = zeroframe_core::model::parse_jsonc_value(&text)
        .map_err(|e| CliError::Usage(UsageError::new(format!("Can't read {path}: {e}"))))?;
    let Some(obj) = value.as_object() else {
        return Err(CliError::Usage(UsageError::new(format!(
            "Can't read {path}: expected a JSON object."
        ))));
    };
    let has_version = obj.keys().any(|k| k.eq_ignore_ascii_case("version"));

    let mut normalized = serde_json::Map::new();
    for (k, v) in obj {
        let canonical = if k.eq_ignore_ascii_case("version") {
            "version"
        } else if k.eq_ignore_ascii_case("profiles") {
            "profiles"
        } else if k.eq_ignore_ascii_case("include") {
            "include"
        } else if k.eq_ignore_ascii_case("exclude") {
            "exclude"
        } else if k.eq_ignore_ascii_case("backWith") {
            "backWith"
        } else {
            k.as_str()
        };
        normalized.insert(canonical.to_owned(), v.clone());
    }

    let mut selection: Selection = serde_json::from_value(serde_json::Value::Object(normalized))
        .map_err(|e| CliError::Usage(UsageError::new(format!("Can't read {path}: {e}"))))?;
    if !has_version {
        selection.version = 1;
    }
    if (1..=Selection::CURRENT_VERSION).contains(&selection.version) {
        Ok(SelectionEditor::upgrade(selection))
    } else {
        Err(CliError::Usage(UsageError::new(format!(
            "{path} has profile version {}; this Zeroframe reads versions 1 to {}.",
            selection.version,
            Selection::CURRENT_VERSION
        ))))
    }
}

pub(crate) fn modify_for_session(
    selection: &Selection,
    line: &CommandLine,
    session: &mut Session,
) -> CliResult<Selection> {
    let catalog = session.catalog()?;
    let needs_appx = line
        .values("include")
        .iter()
        .any(|id| AppPackages::package(id).is_some());
    let appx = if needs_appx {
        Some(std::sync::Arc::clone(&session.platform()?.appx))
    } else {
        None
    };
    modify(selection, line, &catalog, appx.as_deref())
}

pub(crate) fn modify(
    selection: &Selection,
    line: &CommandLine,
    catalog: &TweakCatalog,
    appx: Option<&dyn Appx>,
) -> CliResult<Selection> {
    let include_raw = line.values("include");
    let exclude = line.values("exclude");
    let profiles = line.values("profiles");

    for id in include_raw.iter().chain(exclude.iter()) {
        find_tweak(catalog, id)?;
    }

    let mut include = Vec::with_capacity(include_raw.len());
    for id in include_raw {
        if let Some(package) = AppPackages::package(id) {
            let appx_ref = appx.ok_or_else(|| {
                CliError::Other("Appx inventory unavailable for package selection.".to_string())
            })?;
            if let Some(reason) = AppPackages::unpickable(appx_ref, package)? {
                return Err(CliError::Usage(UsageError::new(reason)));
            }
            let listed =
                AppPackages::listed_name(appx_ref, package)?.unwrap_or_else(|| package.to_string());
            include.push(AppPackages::id(&listed));
        } else {
            include.push(id.clone());
        }
    }

    for p in profiles {
        if !TweakCatalog::is_known_profile(p) {
            return Err(CliError::Usage(UsageError::new(format!(
                "Unknown profile \"{p}\". Profiles: {}.",
                TweakCatalog::KNOWN_PROFILES.join(", ")
            ))));
        }
    }

    let profiles_opt = if profiles.is_empty() {
        None
    } else {
        Some(profiles)
    };
    Ok(SelectionEditor::modify(
        selection,
        catalog,
        &include,
        exclude,
        profiles_opt,
        None,
    ))
}

pub(crate) fn find_tweak(catalog: &TweakCatalog, id: &str) -> CliResult<Tweak> {
    catalog.find(id).ok_or_else(|| {
        let msg = AppPackages::kept(id).unwrap_or_else(|| {
            format!("Unknown tweak \"{id}\". List them with \"zeroframe list\".")
        });
        CliError::Usage(UsageError::new(msg))
    })
}

pub(crate) fn print_dropped_notes(
    catalog: &TweakCatalog,
    saved: &Selection,
    saving: &Selection,
    out: &mut PrintableWriter<'_>,
) {
    let keeping: HashSet<String> = SelectionResolver::skipped(catalog, saving)
        .into_iter()
        .collect();
    for note in SelectionResolver::skipped(catalog, saved) {
        if !keeping.contains(&note) {
            out.writeln(&format!("  Note:       {note}"));
        }
    }
}

pub(crate) fn resolve(
    catalog: &TweakCatalog,
    selection: &Selection,
    out: &mut PrintableWriter<'_>,
) -> CliResult<ResolvedSelection> {
    let resolved = SelectionResolver::resolve(catalog, selection);
    for warning in &resolved.warnings {
        out.writeln(&format!("  Note:       {warning}"));
    }
    for left in &resolved.left_out {
        out.writeln(&format!(
            "  Note:       {} To bring {} back: zeroframe select --include {}",
            left.reason(),
            left.all(),
            left.need.id
        ));
    }
    if resolved.errors.is_empty() {
        Ok(resolved)
    } else {
        let joined = resolved.errors.join("\n");
        Err(CliError::Usage(UsageError::with_lines(
            joined,
            resolved.errors,
        )))
    }
}

pub(crate) struct LeftoversView {
    pub items: Vec<LeftInEffect>,
    pub entry_meta: HashMap<(String, i32), JournalEntry>,
    pub unreadable: Vec<String>,
}

pub(crate) fn leftovers_for_selection(
    session: &mut Session,
    selection: &Selection,
    err: &mut PrintableWriter<'_>,
) -> CliResult<LeftoversView> {
    let catalog = session.catalog()?;
    let resolved = SelectionResolver::resolve(&catalog, selection);
    leftovers_for_resolved(session, &resolved, err)
}

pub(crate) fn leftovers_for_resolved(
    session: &mut Session,
    resolved: &ResolvedSelection,
    err: &mut PrintableWriter<'_>,
) -> CliResult<LeftoversView> {
    let db = session.database(err)?;
    let store = SqliteJournalStore::new(db);
    let data = read_in_effect(&store);
    let facts = session.platform()?.facts.clone();
    let items = SelectionResolver::left_in_effect(&data.selection_tweaks, resolved, &facts);
    Ok(LeftoversView {
        items,
        entry_meta: data.entry_meta,
        unreadable: data.unreadable,
    })
}

pub(crate) fn print_leftovers(
    session: &mut Session,
    resolved: &ResolvedSelection,
    profile: bool,
    streams: &mut CliStreams<'_>,
) -> CliResult<()> {
    if !session.is_elevated() {
        return Ok(());
    }
    let left = leftovers_for_resolved(session, resolved, &mut streams.err)?;
    print_unreadable(&left.unreadable, &mut streams.out);
    if left.items.is_empty() {
        return Ok(());
    }
    let catalog = session.catalog()?;
    streams.out.writeln_empty();
    streams.out.writeln(if profile {
        "Still in effect, but this profile doesn't make these changes (applying it leaves them as they are):"
    } else {
        "Still in effect, but setup no longer makes these changes (it leaves them as they are):"
    });

    for l in &left.items {
        let title = catalog
            .find(&l.tweak_id)
            .map(|t| t.title)
            .unwrap_or_else(|| "not in this version's catalog".to_string());
        let suffix = if l.selected {
            format!(": {} it no longer makes", changes_count(l.changes().len()))
        } else if l.no_longer_applies {
            ", no longer applies to this PC".to_string()
        } else if profile {
            ", not in this profile".to_string()
        } else {
            ", not in your selection".to_string()
        };
        streams
            .out
            .writeln(&format!("  {:<42} {title}{suffix}", l.tweak_id));
        if l.selected {
            for e in l.changes() {
                streams
                    .out
                    .writeln(&format!("      {}", entry_description(e, &left.entry_meta)));
            }
        }
        print_failed_undo(l, &left.entry_meta, "      ", &mut streams.out);
    }

    let ids: Vec<&str> = left.items.iter().map(|l| l.tweak_id.as_str()).collect();
    streams.out.writeln(&format!(
        "  To undo them: zeroframe revert --all --tweak {}",
        ids.join(",")
    ));
    if left.items.iter().any(|l| l.selected) {
        streams.out.writeln(
            "  Then run zeroframe setup: it makes the changes the selected tweaks still make again.",
        );
    }
    Ok(())
}

fn changes_count(count: usize) -> String {
    if count == 1 {
        "1 change".to_string()
    } else {
        format!("{count} changes")
    }
}
