//! CLI verb dispatch and shared formatting / confirmation helpers.
//! Faithful Rust port of `Zeroframe.Cli/Commands.cs` (without retired `host --stdio`).

pub mod apply;
pub mod game;
pub mod history;
pub mod inspect;
pub mod selection;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use zeroframe_core::catalog::Selection;
use zeroframe_core::catalog::selection::{
    AppliedEntry as SelAppliedEntry, AppliedTweak as SelAppliedTweak, LeftInEffect,
};
use zeroframe_core::engine::explorer_restart;
use zeroframe_core::engine::journal::{
    AppliedTweak as JournalAppliedTweak, JournalEntry, JournalStore,
};
use zeroframe_core::games::{GameModule, GameModules};
use zeroframe_core::model::{
    Duration, EntryStatus, Evidence, OpStatus, Tier, TweakScope, TweakState, UtcTime,
    VanguardStatus,
};
use zeroframe_core::scan::NvidiaAudit;

use crate::command_line::{CommandLine, UsageError};
use crate::printable::{CliStreams, InputReader, PrintableWriter};
use crate::session::{CliError, CliResult, Session};

/// Core non-game CLI verbs (used to detect clashes with game module IDs via `GameModules::refusals`).
pub const CORE_VERBS: &[&str] = &[
    "help",
    "--help",
    "-h",
    "/?",
    "version",
    "--version",
    "-v",
    "status",
    "list",
    "show",
    "operations",
    "plan",
    "setup",
    "apply",
    "scan",
    "drivers",
    "nvidia",
    "checklist",
    "select",
    "history",
    "revert",
    "export-profile",
    "licenses",
];

/// All recognized CLI verbs for `Zeroframe.exe` `main.rs` dispatch (core verbs + game verbs).
pub const CLI_VERBS: &[&str] = &[
    "help",
    "--help",
    "-h",
    "/?",
    "version",
    "--version",
    "-V",
    "-v",
    "status",
    "list",
    "show",
    "operations",
    "plan",
    "setup",
    "apply",
    "scan",
    "drivers",
    "nvidia",
    "checklist",
    "select",
    "history",
    "revert",
    "export-profile",
    "licenses",
    "valorant",
];

/// Returns true when `arg` is a CLI verb (core verb or registered game module with settings).
pub fn is_cli_verb(arg: &str) -> bool {
    if CLI_VERBS.iter().any(|v| v.eq_ignore_ascii_case(arg)) {
        return true;
    }
    GameModules::all()
        .iter()
        .any(|m| m.settings().is_some() && m.id().eq_ignore_ascii_case(arg))
}

const HELP_BEFORE_GAMES: &str = "\
Zeroframe: Windows 11 debloat and latency tuning. Every change can be undone.

Usage: Zeroframe.exe <command> [options]

  setup                   Apply your selection and the scan's fixes, after a restore point
    --include a,b         Add tweaks to your selection and save it
    --exclude a,b         Drop tweaks from your selection and save it
    --restart             Restart Windows after, when a change needs it
  plan                    Show what setup would change (works without admin)
    --profile <file>      What applying a profile file would change instead
  apply                   Like setup, but lists every single change
    --profile <file>      Apply a profile file and save it as your selection
    --dry-run             Only show the changes
  list                    All tweaks; * marks your selection
    --tier <tier>         safe, moderate or expert
    --category <name>     apps, telemetry, network, ...
  show <id>               One tweak: evidence, exact changes and live state
  operations              Every change tweaks and the undo history make, as JSON for scripts
  scan                    Find harmful or pointless tweaks left by other tools
    --fix <ids|all>       Fix what it found (can be undone)
  nvidia                  NVIDIA driver settings that affect games (works without admin)
    --nip <file>          Also save the changed profiles as an NVIDIA Profile Inspector file
    --yes                 Replace that file when it exists
  drivers                 Drivers and filters that didn't come with Windows, and interrupts";

const HELP_AFTER_GAMES: &str = "\
  checklist               Show settings that Zeroframe detected on this PC
    --html <file>         Also save it as a web page with the steps and sources
    --done a,b            Mark items you did by hand (--undone a,b unmarks them)
  select                  Show or change your saved selection
    --include a,b  --exclude a,b  --profiles debloat,competitive  --reset
  history                 Batches of changes Zeroframe made
  revert <batch>          Undo a batch (--tweak a,b also undoes dependent tweaks in the same batch)
  revert --all            Undo everything Zeroframe changed
  export-profile <file>   Save your selection to use on another PC
  status                  Admin rights, detected hardware and history
  version                 Print Zeroframe's version (--version, -V)
  licenses                Print third-party open-source license notices

Another installed app is apps.package.<name>, with its name as Get-AppxPackage shows it.
--yes skips the question before changing anything. --no-restore-point skips the restore point.
--new-users (setup, plan, apply) also makes per-user registry changes for accounts created later.
Driver updates come from Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer them.
A security driver stays installed on undo.
setup, apply, scan --fix, checklist --done, select, history, revert and export-profile need an admin terminal.";

/// Dispatches `line` against core verbs and registered game modules.
pub fn dispatch(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
    input: &mut dyn InputReader,
) -> CliResult<i32> {
    let core_keys: BTreeSet<String> = CORE_VERBS.iter().map(|s| (*s).to_string()).collect();
    let modules: Vec<Arc<dyn GameModule>> = session
        .game_settings_folders()
        .iter()
        .map(|g| Arc::clone(&g.game))
        .collect();
    let refusals = GameModules::refusals(&modules, &core_keys);
    if !refusals.is_empty() {
        return Err(CliError::invalid_data(format!(
            "A game's commands clash with Zeroframe's: {}",
            refusals.join("; ")
        )));
    }

    match line.verb.as_str() {
        "help" | "--help" | "-h" | "/?" => Ok(help(session, streams)),
        "version" | "--version" | "-v" => version(line, streams),
        "licenses" => licenses(line, session, streams),
        "status" => inspect::status(line, session, streams),
        "list" => inspect::list(line, session, streams),
        "show" => inspect::show(line, session, streams),
        "operations" => inspect::operations(line, session, streams),
        "drivers" => inspect::drivers(line, session, streams),
        "nvidia" => inspect::nvidia(line, session, streams),
        "checklist" => inspect::checklist(line, session, streams),
        "plan" => apply::plan(line, session, streams),
        "apply" => apply::apply(line, false, session, streams, input),
        "setup" => apply::apply(line, true, session, streams, input),
        "scan" => apply::scan(line, session, streams, input),
        "select" => selection::select(line, session, streams),
        "export-profile" => selection::export_profile(line, session, streams),
        "history" => history::history(line, session, streams),
        "revert" => history::revert(line, session, streams, input),
        verb => {
            let found = session
                .game_settings_folders()
                .iter()
                .find(|g| g.game.id() == verb && g.game.settings().is_some())
                .cloned();
            if let Some(folder) = found {
                game::run(line, folder.game.as_ref(), &folder.root, session, streams)
            } else {
                Err(CliError::Usage(UsageError::new(format!(
                    "Unknown command \"{verb}\"."
                ))))
            }
        }
    }
}

fn help(session: &mut Session, streams: &mut CliStreams<'_>) -> i32 {
    streams.out.write_lines(HELP_BEFORE_GAMES);
    let games: Vec<(String, String)> = session
        .game_settings_folders()
        .iter()
        .map(|g| (g.game.id().to_string(), g.game.name().to_string()))
        .collect();
    for (id, name) in games {
        streams.out.writeln(&format!(
            "  {id:<23} Your {name} settings next to the competitive ones"
        ));
        streams
            .out
            .writeln("    --account <id>        Another account than the last one signed in");
        let capture_cmd = format!("{id} capture");
        let diff_cmd = format!("{id} diff");
        streams.out.writeln(&format!(
            "  {capture_cmd:<23} Save the settings files, then change settings in game..."
        ));
        streams
            .out
            .writeln(&format!("  {diff_cmd:<23} ...and see which keys changed"));
    }
    streams.out.write_lines(HELP_AFTER_GAMES);
    0
}

fn version(line: &CommandLine, streams: &mut CliStreams<'_>) -> CliResult<i32> {
    line.allow(&[])?;
    line.expect_positional(0, "version")?;
    streams.out.writeln(env!("CARGO_PKG_VERSION"));
    Ok(0)
}

fn licenses(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    line.expect_positional(0, "licenses")?;
    let text = session.embedded_licenses();
    if !text.is_empty() {
        streams.out.write_lines(text);
    }
    Ok(0)
}

/// Restarts Explorer after a run or undo that changed shell-start settings.
pub(crate) fn restart_explorer(session: &mut Session, needed: bool, out: &mut PrintableWriter<'_>) {
    if !needed {
        return;
    }
    out.writeln("Restarting Explorer...");
    match session.platform() {
        Ok(platform) => {
            let res = explorer_restart::run(platform);
            out.writeln(&res.message);
        }
        Err(err) => {
            out.writeln(&format!(
                "Explorer wasn't restarted: {err}. Sign out and back in to see the Explorer changes."
            ));
        }
    }
}

pub(crate) fn print_engine_line(line: &str, out: &mut PrintableWriter<'_>) {
    out.writeln(&NvidiaAudit::printable(line));
}

pub(crate) fn print_unreadable(batches: &[String], out: &mut PrintableWriter<'_>) {
    for id in batches {
        out.writeln(&format!(
            "Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Skipped it here."
        ));
    }
}

/// Journal entry metadata paired with `LeftInEffect` entries so description and error are preserved.
pub(crate) struct InEffectData {
    pub journal_tweaks: Vec<JournalAppliedTweak>,
    pub selection_tweaks: Vec<SelAppliedTweak>,
    pub entry_meta: HashMap<(String, i32), JournalEntry>,
    pub unreadable: Vec<String>,
}

/// Reads active journal entries once, returning both journal-level and selection-level views plus
/// per-`(batch_id, seq)` entry metadata (`description`, `error`) and skipped unreadable batch IDs.
pub(crate) fn read_in_effect(store: &dyn JournalStore) -> InEffectData {
    let summaries = match store.list() {
        Ok(list) => list,
        Err(_) => {
            return InEffectData {
                journal_tweaks: Vec::new(),
                selection_tweaks: Vec::new(),
                entry_meta: HashMap::new(),
                unreadable: Vec::new(),
            };
        }
    };

    let mut journal_tweaks: Vec<JournalAppliedTweak> = Vec::new();
    let mut selection_tweaks: Vec<SelAppliedTweak> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut entry_meta: HashMap<(String, i32), JournalEntry> = HashMap::new();
    let mut unreadable = Vec::new();

    for summary in summaries.into_iter().filter(|b| b.active > 0) {
        let batch = match store.load(&summary.id) {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(_) => {
                unreadable.push(summary.id);
                continue;
            }
        };
        for entry in batch.entries.into_iter().filter(|e| e.needs_undo()) {
            let idx = if let Some(&idx) = by_id.get(&entry.tweak_id) {
                idx
            } else {
                let idx = journal_tweaks.len();
                by_id.insert(entry.tweak_id.clone(), idx);
                journal_tweaks.push(JournalAppliedTweak {
                    tweak_id: entry.tweak_id.clone(),
                    batches: Vec::new(),
                    entries: Vec::new(),
                });
                selection_tweaks.push(SelAppliedTweak {
                    tweak_id: entry.tweak_id.clone(),
                    batches: Vec::new(),
                    entries: Vec::new(),
                });
                idx
            };

            let jt = &mut journal_tweaks[idx];
            if !jt.batches.iter().any(|b| b == &summary.id) {
                jt.batches.push(summary.id.clone());
            }
            let st = &mut selection_tweaks[idx];
            if !st.batches.iter().any(|b| b == &summary.id) {
                st.batches.push(summary.id.clone());
            }

            st.entries.push(SelAppliedEntry {
                batch_id: summary.id.clone(),
                seq: entry.seq,
                tweak_id: entry.tweak_id.clone(),
                operation: entry.operation.clone(),
                status: entry.status,
            });
            entry_meta.insert((summary.id.clone(), entry.seq), entry.clone());
            jt.entries.push(entry);
        }
    }

    InEffectData {
        journal_tweaks,
        selection_tweaks,
        entry_meta,
        unreadable,
    }
}

pub(crate) fn entry_description<'a>(
    entry: &SelAppliedEntry,
    meta: &'a HashMap<(String, i32), JournalEntry>,
) -> &'a str {
    meta.get(&(entry.batch_id.clone(), entry.seq))
        .map(|e| e.description.as_str())
        .unwrap_or("")
}

/// Prints changes whose last undo failed, with the reason.
pub(crate) fn print_failed_undo(
    left: &LeftInEffect,
    meta: &HashMap<(String, i32), JournalEntry>,
    indent: &str,
    out: &mut PrintableWriter<'_>,
) {
    for e in left.changes() {
        if e.status == EntryStatus::RevertFailed
            && let Some(full) = meta.get(&(e.batch_id.clone(), e.seq))
        {
            out.writeln(&format!(
                "{indent}Last undo of \"{}\" failed: {}",
                NvidiaAudit::printable(&full.description),
                NvidiaAudit::printable(full.error.as_deref().unwrap_or(""))
            ));
        }
    }
}

pub(crate) fn print_selection(selection: &Selection, source: &str, out: &mut PrintableWriter<'_>) {
    out.writeln(&format!(
        "  Selection:  {source}; profiles {}",
        selection.profiles.join(", ")
    ));
    if !selection.include.is_empty() {
        out.writeln(&format!("  Added:      {}", selection.include.join(", ")));
    }
    if !selection.exclude.is_empty() {
        out.writeln(&format!("  Left out:   {}", selection.exclude.join(", ")));
    }
}

pub(crate) fn confirm(
    question: &str,
    line: &CommandLine,
    streams: &mut CliStreams<'_>,
    input: &mut dyn InputReader,
) -> CliResult<bool> {
    if line.has("yes") {
        return Ok(true);
    }
    if input.is_redirected() {
        return Err(CliError::Usage(UsageError::new(
            "Can't ask for confirmation because input is redirected. Pass --yes.",
        )));
    }
    streams.out.write_str(&format!("{question} [y/N] "));
    streams.out.flush();
    let answer = input.read_line()?.unwrap_or_default();
    let trimmed = answer.trim().to_ascii_lowercase();
    Ok(trimmed == "y" || trimmed == "yes")
}

pub(crate) const fn state_text(state: TweakState) -> &'static str {
    match state {
        TweakState::Applied => "in place",
        TweakState::NotApplied => "not applied",
        TweakState::Partial => "partly applied",
        TweakState::NotApplicable => "doesn't apply here",
        TweakState::Unknown => "can't check",
    }
}

pub(crate) const fn lower_tier(tier: Tier) -> &'static str {
    match tier {
        Tier::Safe => "safe",
        Tier::Moderate => "moderate",
        Tier::Expert => "expert",
    }
}

pub(crate) const fn lower_evidence(evidence: Evidence) -> &'static str {
    match evidence {
        Evidence::Measured => "measured",
        Evidence::Recommended => "recommended",
        Evidence::Situational => "situational",
        Evidence::Harmful => "harmful",
    }
}

pub(crate) const fn lower_vanguard(v: VanguardStatus) -> &'static str {
    match v {
        VanguardStatus::Safe => "safe",
        VanguardStatus::Required => "required",
        VanguardStatus::Risk => "risk",
        VanguardStatus::Unknown => "unknown",
    }
}

pub(crate) const fn lower_scope(s: TweakScope) -> &'static str {
    match s {
        TweakScope::Machine => "machine",
        TweakScope::User => "user",
        TweakScope::Session => "session",
    }
}

pub(crate) const fn lower_op_status(s: OpStatus) -> &'static str {
    match s {
        OpStatus::Satisfied => "satisfied",
        OpStatus::Pending => "pending",
        OpStatus::NotApplicable => "notapplicable",
        OpStatus::Unknown => "unknown",
    }
}

/// Formats `utc` shifted by `offset_minutes` as `"yyyy-MM-dd HH:mm"`.
pub(crate) fn format_local_hm(utc: UtcTime, offset_minutes: i32) -> String {
    let shifted = shift_minutes(utc, offset_minutes);
    let (y, mo, d, h, mi, _, _) = shifted.to_ymdhms_nanos();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// Formats `utc` shifted by `offset_minutes` as `"yyyy-MM-dd HH:mm +HH:MM"` (matching C# `zzz`).
pub(crate) fn format_local_hm_offset(utc: UtcTime, offset_minutes: i32) -> String {
    let shifted = shift_minutes(utc, offset_minutes);
    let (y, mo, d, h, mi, _, _) = shifted.to_ymdhms_nanos();
    let sign = if offset_minutes >= 0 { '+' } else { '-' };
    let abs = offset_minutes.unsigned_abs();
    let oh = abs / 60;
    let om = abs % 60;
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02} {sign}{oh:02}:{om:02}")
}

fn shift_minutes(utc: UtcTime, offset_minutes: i32) -> UtcTime {
    if offset_minutes >= 0 {
        utc + Duration::from_secs((offset_minutes as u64) * 60)
    } else {
        utc - Duration::from_secs(offset_minutes.unsigned_abs() as u64 * 60)
    }
}
