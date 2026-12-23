//! Mutating and planning commands: `plan`, `setup`, `apply`, `scan`.
//! Faithful Rust port of `Zeroframe.Cli/Commands.Apply.cs`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use zeroframe_core::catalog::TweakCatalog;
use zeroframe_core::catalog::selection::{ResolvedSelection, Selection, SelectionResolver};
use zeroframe_core::engine::{
    ApplyOptions, ApplyResult, ApplyStep, ChangeRunKind, PackagePreview, TweakEngine, TweakReport,
    explorer_restart, installs, other_account,
};
use zeroframe_core::model::{Operation, Tier, Tweak, TweakState, TweakStepStatus};
use zeroframe_core::scan::{BlockerKind, DriverAudit, NvidiaAudit, ScanResult, Scanner, Severity};
use zeroframe_core::sessions::LeaseHold;

use crate::command_line::{CommandLine, UsageError};
use crate::commands::selection::{
    modify_for_session, print_dropped_notes, print_leftovers, read_profile, resolve,
};
use crate::commands::{confirm, print_engine_line, print_selection, restart_explorer};
use crate::printable::{CliStreams, InputReader, PrintableWriter};
use crate::session::{CliError, CliResult, Session};

pub fn plan(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["profile", "new-users"])?;
    let profile_file = line.value("profile")?.map(str::to_owned);
    let (selection, source) = match &profile_file {
        Some(path) => (read_profile(path)?, path.clone()),
        None => session.load_selection(&mut streams.err)?,
    };

    let catalog = session.catalog()?;
    let resolved = resolve(&catalog, &selection, &mut streams.out)?;
    print_selection(&selection, &source, &mut streams.out);

    let mut tweaks = resolved.tweaks.clone();
    if profile_file.is_none() {
        streams.out.writeln("Scanning...");
        let platform = session.platform_cloned()?;
        let sources = session.scan_sources();
        let scan_fixes = Scanner::new(&platform, sources.as_ref()).run_fixes(false);
        let extra = SelectionResolver::setup_fixes(&catalog, &selection, &resolved, &scan_fixes);
        tweaks.extend(extra);
    }

    let read_engine = session.read_engine(true, &mut streams.err)?;
    let reports = evaluate(
        &read_engine,
        &tweaks,
        line.has("new-users"),
        &mut streams.out,
    );
    print_plan(&reports, false, &mut streams.out);
    print_memory_integrity_blockers(&reports, session, &mut streams.out);
    let pending_installs = pending_installs(session, &reports)?;
    print_installs(&pending_installs, false, &mut streams.out);
    print_not_selected(&catalog, &resolved, &mut streams.out);
    print_leftovers(session, &resolved, profile_file.is_some(), streams)?;
    Ok(0)
}

pub fn apply(
    line: &CommandLine,
    setup: bool,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
    input: &mut dyn InputReader,
) -> CliResult<i32> {
    if setup {
        line.allow(&[
            "include",
            "exclude",
            "yes",
            "no-restore-point",
            "restart",
            "new-users",
        ])?;
    } else {
        line.allow(&["profile", "yes", "dry-run", "no-restore-point", "new-users"])?;
    }

    let dry_run = line.has("dry-run");
    let new_users = line.has("new-users");
    let profile_file = line.value("profile")?.map(str::to_owned);
    if !dry_run {
        session.require_admin()?;
    }

    let (saved, mut source) = session.load_selection(&mut streams.err)?;
    let mut selection = saved.clone();
    let mut save = false;
    if setup && (!line.values("include").is_empty() || !line.values("exclude").is_empty()) {
        selection = modify_for_session(&selection, line, session)?;
        source = "your selection with today's changes".to_string();
        save = true;
    } else if let Some(path) = &profile_file {
        selection = read_profile(path)?;
        source = path.clone();
        save = !dry_run;
    }

    let catalog = session.catalog()?;
    if save {
        print_dropped_notes(&catalog, &saved, &selection, &mut streams.out);
    }

    let resolved = resolve(&catalog, &selection, &mut streams.out)?;
    print_selection(&selection, &source, &mut streams.out);

    let read_engine = session.read_engine(true, &mut streams.err)?;
    let mut tweaks = resolved.tweaks.clone();
    if setup {
        streams.out.writeln("Scanning...");
        let platform = session.platform_cloned()?;
        let sources = session.scan_sources();
        let scan_fixes = Scanner::new(&platform, sources.as_ref()).run_fixes(false);
        let extra = SelectionResolver::setup_fixes(&catalog, &selection, &resolved, &scan_fixes);
        tweaks.extend(extra);
    }

    let all = evaluate(&read_engine, &tweaks, new_users, &mut streams.out);
    let has_other = session.other_account().is_some();
    let mut left_out: Vec<TweakReport> = Vec::new();
    let mut reports: Vec<TweakReport> = Vec::new();
    for r in all {
        if has_other && r.has_work() && other_account::leaves_out_report(&r) {
            left_out.push(r);
        } else {
            reports.push(r);
        }
    }

    let changes = print_plan(&reports, setup, &mut streams.out);
    if !left_out.is_empty() {
        let titles: Vec<&str> = left_out.iter().map(|r| r.tweak.title.as_str()).collect();
        streams.out.writeln(&format!(
            "Left out, as your own settings: {}.",
            titles.join(", ")
        ));
    }

    print_memory_integrity_blockers(&reports, session, &mut streams.out);
    let pending_installs = pending_installs(session, &reports)?;
    print_installs(
        &pending_installs,
        !dry_run && !line.has("yes"),
        &mut streams.out,
    );
    print_leftovers(session, &resolved, profile_file.is_some(), streams)?;
    if setup {
        print_unanswered(&catalog, &read_engine, &selection, &mut streams.out);
    }
    if dry_run {
        return Ok(0);
    }

    let restore_point = !line.has("no-restore-point");
    let restart = line.has("restart");
    let pending_ops: Vec<&Operation> = reports
        .iter()
        .flat_map(|r| r.pending().map(|o| &o.operation))
        .collect();
    let any_needs_restart = reports.iter().any(|r| r.needs_restart());
    let explorer = explorer_restart::needed(pending_ops, any_needs_restart);

    if changes > 0 {
        let mut question = format!("Apply {changes} changes?");
        if !pending_installs.is_empty() {
            let plural = if pending_installs.len() == 1 { "" } else { "s" };
            question.push_str(&format!(
                " Installs {} driver{plural} from Windows Update or Microsoft's Update Catalog.",
                pending_installs.len()
            ));
        }
        if restore_point {
            question.push_str(" A restore point is made first.");
        }
        if restart {
            question.push_str(" Windows restarts after, if a change needs it.");
        }
        if explorer {
            question.push_str(" Explorer restarts after.");
        }
        if !confirm(&question, line, streams, input)? {
            streams.out.writeln("Nothing changed.");
            return Ok(0);
        }
    }

    // Acquire lease BEFORE saving selection so a refused run changes nothing.
    let hold = if changes > 0 {
        let db = session.database(&mut streams.err)?;
        Some(LeaseHold::apply(
            db,
            Session::LEASE_HOLDER,
            &tweaks,
            Some(session.clock()),
        )?)
    } else {
        None
    };

    if save {
        session.save_selection(&selection, &mut streams.err)?;
        streams.out.writeln("Saved as your selection.");
    }

    let Some(hold) = hold else {
        streams.out.writeln(if !left_out.is_empty() {
            "Nothing to change but your own settings, which are left out."
        } else {
            "Nothing to change: everything selected is already in place."
        });
        return Ok(0);
    };

    streams.out.writeln_empty();
    let engine = session.engine(&hold, &mut streams.err)?;
    let options = ApplyOptions {
        create_restore_point: restore_point,
        new_users,
        allow_installs: true,
        run_kind: if setup {
            ChangeRunKind::Setup
        } else {
            ChangeRunKind::Apply
        },
        ..ApplyOptions::default()
    };

    let result = {
        let out = &mut streams.out;
        let mut log_fn = |message: &str| {
            if !setup || !message.starts_with("  ") || message.starts_with("  Failed") {
                print_engine_line(message, out);
            }
        };
        engine
            .apply(&tweaks, &options, Some(&mut log_fn))
            .map_err(CliError::Other)?
    };
    session.flush_change_log_warnings(&mut streams.err);

    let code = report_apply(&result, &catalog, &hold, restart, &[], streams);
    restart_explorer(session, result.restart_explorer, &mut streams.out);
    if setup && !result.aborted() {
        streams.out.writeln(if result.reboot_needed {
            "After the restart, run zeroframe checklist to see the settings detected on this PC."
        } else {
            "Run zeroframe checklist to see the settings detected on this PC."
        });
    }
    if code == 0 && restart && result.reboot_needed {
        return restart_windows(session, streams);
    }
    Ok(code)
}

fn print_unanswered(
    catalog: &TweakCatalog,
    engine: &TweakEngine,
    selection: &Selection,
    out: &mut PrintableWriter<'_>,
) {
    let choices: Vec<(Tweak, TweakState)> = SelectionResolver::unanswered(catalog, selection)
        .into_iter()
        .map(|t| {
            let state = engine.evaluate(&t, false).state;
            (t, state)
        })
        .filter(|(_, state)| *state != TweakState::NotApplicable)
        .collect();
    if choices.is_empty() {
        return;
    }
    out.writeln_empty();
    out.writeln("Skipped until you answer, since each takes a feature away:");
    for (tweak, state) in &choices {
        let mark = if tweak.suggest_remove { "*" } else { " " };
        let gone = if *state == TweakState::Applied {
            " (gone already: keeping it won't bring it back)"
        } else {
            ""
        };
        out.writeln(&format!(
            "  {mark} {:<42} {}. You lose: {}{gone}",
            tweak.id,
            tweak.title,
            tweak.loses.as_deref().unwrap_or("")
        ));
    }
    let suggested: Vec<&str> = choices
        .iter()
        .filter(|(t, _)| t.suggest_remove)
        .map(|(t, _)| t.id.as_str())
        .collect();
    if !suggested.is_empty() {
        out.writeln(&format!(
            "  * = Zeroframe suggests removing it. To take every suggestion: zeroframe setup --include {}",
            suggested.join(",")
        ));
    }
    out.writeln(
        "  Remove: zeroframe select --include <ids>. Keep: zeroframe select --exclude <ids>.",
    );
    out.writeln(
        "  Setup takes the same --include and --exclude, and skips only what's still unanswered.",
    );
}

fn restart_windows(session: &mut Session, streams: &mut CliStreams<'_>) -> CliResult<i32> {
    match session.restart_windows() {
        Ok(()) => {
            streams
                .out
                .writeln("Restarting Windows. Open apps are asked to close first.");
            Ok(0)
        }
        Err(err) => {
            let advice = match &err {
                zeroframe_core::platform::PlatformError::PermissionDenied(_) => {
                    "Ask whoever manages this PC to restart it."
                }
                _ => "Restart it from the Start menu.",
            };
            streams
                .err
                .writeln(&format!("Windows didn't restart: {err} {advice}"));
            Ok(1)
        }
    }
}

struct SkippedStep {
    tweak_id: String,
    message: Option<String>,
    state: Option<TweakState>,
}

pub fn scan(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
    input: &mut dyn InputReader,
) -> CliResult<i32> {
    line.allow(&["fix", "yes", "no-restore-point"])?;
    let fix_ids = line.values("fix").to_vec();
    if !fix_ids.is_empty() {
        // Admin command: open the database first so OtherAccount / leftover notices print before fixes.
        let _ = session.database(&mut streams.err)?;
    }

    streams.out.writeln("Scanning...");
    let platform = session.platform_cloned()?;
    let sources = session.scan_sources();
    let result = Scanner::with_applied_as_printed(&platform, sources.as_ref(), true).run();
    print_findings(&result, &mut streams.out);

    if fix_ids.is_empty() {
        if result.findings.iter().any(|f| f.fix.is_some()) {
            streams.out.writeln(
                "Fix with: zeroframe scan --fix <id> (or --fix all). Each fix can be undone.",
            );
        }
        return Ok(0);
    }

    let chosen = if fix_ids.iter().any(|id| id.eq_ignore_ascii_case("all")) {
        result
            .findings
            .iter()
            .filter(|f| f.fix.is_some())
            .cloned()
            .collect::<Vec<_>>()
    } else {
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        for id in &fix_ids {
            let Some(finding) = result
                .findings
                .iter()
                .find(|f| f.id.eq_ignore_ascii_case(id))
            else {
                return Err(CliError::Usage(UsageError::new(format!(
                    "No finding \"{id}\" on this PC."
                ))));
            };
            if finding.fix.is_none() {
                return Err(CliError::Usage(UsageError::new(format!(
                    "\"{}\" has no automatic fix. Follow its steps above.",
                    finding.id
                ))));
            }
            if seen.insert(finding.id.clone()) {
                selected.push(finding.clone());
            }
        }
        selected
    };

    if chosen.is_empty() {
        streams.out.writeln("Nothing Zeroframe can fix by itself.");
        return Ok(0);
    }

    let reader = session.read_engine(true, &mut streams.err)?;
    let has_other = session.other_account().is_some();
    let left_out: Vec<&zeroframe_core::scan::ScanFinding> = if has_other {
        chosen
            .iter()
            .filter(|f| {
                let r = reader.evaluate(f.fix.as_ref().expect("fix present"), false);
                r.has_work() && other_account::leaves_out_report(&r)
            })
            .collect()
    } else {
        Vec::new()
    };

    if !left_out.is_empty() {
        let titles: Vec<&str> = left_out
            .iter()
            .map(|f| f.fix.as_ref().expect("fix present").title.as_str())
            .collect();
        streams.out.writeln(&format!(
            "Left out, as your own settings: {}.",
            titles.join(", ")
        ));
    }
    if left_out.len() == chosen.len() {
        streams
            .out
            .writeln("Nothing to fix but your own settings, which are left out.");
        return Ok(0);
    }

    let restore_point = !line.has("no-restore-point");
    let question = format!(
        "Fix {} findings?{}",
        chosen.len() - left_out.len(),
        if restore_point {
            " A restore point is made first."
        } else {
            ""
        }
    );
    if !confirm(&question, line, streams, input)? {
        streams.out.writeln("Nothing changed.");
        return Ok(0);
    }

    let tweaks: Vec<Tweak> = chosen
        .iter()
        .map(|f| f.fix.clone().expect("fix present"))
        .collect();
    let db = session.database(&mut streams.err)?;
    let hold = LeaseHold::apply(db, Session::LEASE_HOLDER, &tweaks, Some(session.clock()))?;

    streams.out.writeln_empty();
    let skipped_steps: Arc<Mutex<Vec<SkippedStep>>> = Arc::new(Mutex::new(Vec::new()));
    let skipped_clone = Arc::clone(&skipped_steps);
    let progress = Arc::new(move |step: ApplyStep| {
        if let ApplyStep::Tweak {
            tweak_id,
            status: TweakStepStatus::Skipped,
            message,
            state,
            ..
        } = step
            && let Ok(mut guard) = skipped_clone.lock()
        {
            guard.push(SkippedStep {
                tweak_id,
                message,
                state,
            });
        }
    });

    let engine = session.engine(&hold, &mut streams.err)?;
    let options = ApplyOptions {
        create_restore_point: restore_point,
        run_kind: ChangeRunKind::ScanFix,
        progress: Some(progress),
        ..ApplyOptions::default()
    };
    let applied = {
        let out = &mut streams.out;
        let mut log_fn = |msg: &str| print_engine_line(msg, out);
        engine
            .apply(&tweaks, &options, Some(&mut log_fn))
            .map_err(CliError::Other)?
    };
    session.flush_change_log_warnings(&mut streams.err);

    let unmade: Vec<SkippedStep> = skipped_steps
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter(|s| {
                    s.state != Some(TweakState::Applied)
                        && applied.tweaks.iter().all(|t| t.tweak_id != s.tweak_id)
                })
                .map(|s| SkippedStep {
                    tweak_id: s.tweak_id.clone(),
                    message: s.message.clone(),
                    state: s.state,
                })
                .collect()
        })
        .unwrap_or_default();

    let catalog = session.catalog()?;
    let code = report_apply(&applied, &catalog, &hold, false, &unmade, streams);
    restart_explorer(session, applied.restart_explorer, &mut streams.out);
    Ok(code)
}

fn print_findings(result: &ScanResult, out: &mut PrintableWriter<'_>) {
    out.writeln_empty();
    if result.findings.is_empty() {
        out.writeln("No known-bad settings found.");
    }

    let mut severities: Vec<Severity> = Vec::new();
    for f in &result.findings {
        if !severities.contains(&f.severity) {
            severities.push(f.severity);
        }
    }

    for sev in severities {
        out.writeln(match sev {
            Severity::Harmful => "Harmful",
            Severity::VanguardRisk => "Can stop VALORANT (Vanguard)",
            Severity::Placebo => "Does nothing",
        });
        for f in result.findings.iter().filter(|f| f.severity == sev) {
            let restart = if f.fix.as_ref().is_some_and(|t| t.requires_reboot) {
                " (restart)"
            } else {
                ""
            };
            out.writeln(&format!("  ! {:<28} {}{restart}", f.id, f.title));
            out.writeln(&format!("      now {}; expected {}", f.current, f.expected));
            if let Some(fix) = &f.fix {
                out.writeln(&format!("      Fix: {}.", fix.description));
            }
            out.writeln(&format!("      {}", f.explanation));
            if let Some(instructions) = &f.instructions {
                for (i, line) in instructions.split('\n').enumerate() {
                    let prefix = if i == 0 { "      To fix: " } else { "      " };
                    out.writeln(&format!("{prefix}{}", line.trim_end_matches('\r')));
                }
            }
            for src in &f.sources {
                out.writeln(&format!("      Source: {}", src.url));
            }
        }
        out.writeln_empty();
    }

    if !result.skipped.is_empty() {
        out.writeln(&format!("Not checked: {}.", result.skipped.join("; ")));
        if result.skipped.iter().any(|s| s.ends_with("needs admin")) {
            out.writeln("Run in an admin terminal to check those too.");
        }
    }
}

fn report_apply(
    result: &ApplyResult,
    catalog: &TweakCatalog,
    hold: &LeaseHold,
    restart: bool,
    unmade: &[SkippedStep],
    streams: &mut CliStreams<'_>,
) -> i32 {
    if result.aborted() {
        streams.err.writeln(&format!(
            "Couldn't make a restore point: {}",
            result.restore_point_error.as_deref().unwrap_or("")
        ));
        streams.err.writeln(
            "Nothing changed. Turn on System Protection for drive C: (search \"Create a restore point\"), or run again with --no-restore-point.",
        );
        return 1;
    }

    let Some(batch_id) = &result.batch_id else {
        streams
            .out
            .writeln(if result.tweaks.is_empty() && unmade.is_empty() {
                "Nothing to change."
            } else {
                "Nothing changed."
            });
        print_skipped(result, hold, unmade, &mut streams.out);
        return if unmade.is_empty() { 0 } else { 1 };
    };

    let failed: Vec<_> = result.tweaks.iter().filter(|t| t.error.is_some()).collect();
    let total_changed: usize = result.tweaks.iter().map(|t| t.changed).sum();
    streams.out.writeln_empty();
    streams.out.writeln(&format!(
        "Done: {total_changed} changes in batch {batch_id}."
    ));

    for f in &failed {
        let left = f.changed.saturating_sub(f.kept.len());
        let err_text = NvidiaAudit::printable(f.error.as_deref().unwrap_or(""));
        if left == 0 {
            let undone = if f.kept.is_empty() {
                " Its other changes were undone."
            } else {
                ""
            };
            streams
                .out
                .writeln(&format!("  Failed {}: {err_text}{undone}", f.tweak_id));
        } else {
            streams.out.writeln(&format!(
                "  Failed {}: {err_text} {left} of its changes couldn't be undone yet: zeroframe revert {batch_id} --tweak {}",
                f.tweak_id, f.tweak_id
            ));
        }
        for k in &f.kept {
            streams.out.writeln(&format!("    Kept: {k}"));
        }
    }

    print_skipped(result, hold, unmade, &mut streams.out);

    for id in &result.recheck {
        let title = catalog
            .find(id)
            .map(|t| t.title)
            .unwrap_or_else(|| id.clone());
        streams.out.writeln(&format!(
            "  Check again: {title} (the new driver may have reset it). Run zeroframe setup to set it again."
        ));
    }

    // Group warnings by text in first-seen order.
    let mut warn_order: Vec<&str> = Vec::new();
    for t in &result.tweaks {
        if let Some(w) = t.warning.as_deref()
            && !warn_order.contains(&w)
        {
            warn_order.push(w);
        }
    }
    for w in warn_order {
        let ids: Vec<&str> = result
            .tweaks
            .iter()
            .filter(|t| t.warning.as_deref() == Some(w))
            .map(|t| t.tweak_id.as_str())
            .collect();
        let shown = ids.iter().take(3).copied().collect::<Vec<_>>().join(", ");
        let more = if ids.len() > 3 {
            format!(", +{} more", ids.len() - 3)
        } else {
            String::new()
        };
        streams.out.writeln(&format!("  {w} ({shown}{more})"));
    }

    if result.tweaks.iter().any(|t| t.changed > t.kept.len()) {
        streams
            .out
            .writeln(&format!("Undo with: zeroframe revert {batch_id}"));
    }

    if result.reboot_needed && !(restart && failed.is_empty()) {
        streams.out.writeln(if restart {
            "Restart Windows to finish. Not restarting now, so you can read what failed first."
        } else {
            "Restart Windows to finish."
        });
    } else if restart && !result.reboot_needed {
        streams.out.writeln("No restart needed.");
    }

    if !failed.is_empty() {
        3
    } else if !unmade.is_empty() && result.tweaks.iter().all(|t| t.changed == 0) {
        1
    } else {
        0
    }
}

fn print_skipped(
    result: &ApplyResult,
    hold: &LeaseHold,
    unmade: &[SkippedStep],
    out: &mut PrintableWriter<'_>,
) {
    for s in result.tweaks.iter().filter(|t| t.skipped.is_some()) {
        let explained = hold
            .explain(&s.tweak_id, s.skipped.as_deref())
            .unwrap_or_default();
        out.writeln(&format!(
            "  Skipped {}: {}",
            s.tweak_id,
            NvidiaAudit::printable(&explained)
        ));
    }
    for s in unmade {
        out.writeln(&format!(
            "  Skipped {}: {}",
            s.tweak_id,
            NvidiaAudit::printable(s.message.as_deref().unwrap_or(""))
        ));
        out.writeln(
            "    The PC is not as the scan found it, so this fix does not apply any more. Run zeroframe scan again.",
        );
    }
}

fn evaluate(
    engine: &TweakEngine,
    tweaks: &[Tweak],
    new_users: bool,
    out: &mut PrintableWriter<'_>,
) -> Vec<TweakReport> {
    out.writeln(&format!("Checking {} tweaks...", tweaks.len()));
    engine.evaluate_all(tweaks, new_users)
}

fn print_plan(reports: &[TweakReport], compact: bool, out: &mut PrintableWriter<'_>) -> usize {
    let pending: Vec<&TweakReport> = reports.iter().filter(|r| r.has_work()).collect();
    let changes: usize = pending.iter().map(|r| r.pending().count()).sum();
    out.writeln_empty();
    if !pending.is_empty() {
        out.writeln(&format!("{changes} changes in {} tweaks:", pending.len()));
    }

    let mut categories: Vec<&str> = Vec::new();
    for r in &pending {
        if !categories.contains(&r.tweak.category.as_str()) {
            categories.push(&r.tweak.category);
        }
    }

    for cat in categories {
        let group: Vec<&TweakReport> = pending
            .iter()
            .copied()
            .filter(|r| r.tweak.category == cat)
            .collect();
        if compact {
            let titles: Vec<&str> = group.iter().map(|r| r.tweak.title.as_str()).collect();
            let shown = titles
                .iter()
                .take(3)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            let more = if titles.len() > 3 {
                format!(", +{} more", titles.len() - 3)
            } else {
                String::new()
            };
            out.writeln(&format!("  {cat:<10} {shown}{more}"));
            continue;
        }
        out.writeln_empty();
        out.writeln(cat);
        for r in group {
            let restart = if r.needs_restart() { " (restart)" } else { "" };
            out.writeln(&format!(
                "  + {:<42} {}{restart}",
                r.tweak.id, r.tweak.title
            ));
            for op in r.pending() {
                out.writeln(&format!(
                    "      {}  (now {})",
                    op.description, op.evaluation.current
                ));
            }
        }
    }

    let unknown: Vec<&TweakReport> = reports
        .iter()
        .filter(|r| r.state == TweakState::Unknown)
        .collect();
    let applied_count = reports
        .iter()
        .filter(|r| r.state == TweakState::Applied)
        .count();
    let na_count = reports
        .iter()
        .filter(|r| r.state == TweakState::NotApplicable)
        .count();
    out.writeln_empty();
    out.writeln(&format!(
        "Already in place: {applied_count}. Doesn't apply here: {na_count}. Can't check: {}.",
        unknown.len()
    ));
    for r in &unknown {
        out.writeln(&format!(
            "  ? {:<42} {}",
            r.tweak.id,
            r.state_reason().unwrap_or("")
        ));
    }

    let mut prob_order: Vec<&str> = Vec::new();
    for r in reports {
        if let Some(p) = r.new_accounts_problem.as_deref()
            && !prob_order.contains(&p)
        {
            prob_order.push(p);
        }
    }
    for prob in prob_order {
        let count = reports
            .iter()
            .filter(|r| r.new_accounts_problem.as_deref() == Some(prob))
            .count();
        out.writeln(&format!(
            "Not made for new accounts ({count} tweaks): {}.",
            prob.trim_end_matches('.')
        ));
    }

    let restart: Vec<&str> = pending
        .iter()
        .filter(|r| r.needs_restart())
        .map(|r| r.tweak.title.as_str())
        .collect();
    if !restart.is_empty() {
        out.writeln(&format!("Needs a restart: {}.", restart.join(", ")));
    }
    changes
}

fn print_memory_integrity_blockers(
    reports: &[TweakReport],
    session: &mut Session,
    out: &mut PrintableWriter<'_>,
) {
    if !reports
        .iter()
        .any(|r| r.has_work() && r.tweak.id == DriverAudit::MEMORY_INTEGRITY_TWEAK)
    {
        return;
    }
    let blockers = match DriverAudit::memory_integrity_blockers(session.scan_sources().as_ref()) {
        Ok(list) => list,
        Err(err) => {
            out.writeln_empty();
            out.writeln(&format!(
                "Can't check which drivers Memory integrity may block: {err}"
            ));
            return;
        }
    };
    if blockers.is_empty() {
        return;
    }
    let one = blockers.len() == 1;
    out.writeln_empty();
    out.writeln(&format!(
        "After the restart, Memory integrity may block {}, and what uses {} can stop working. Core isolation in Windows Security names any it finds incompatible.",
        if one { "this driver" } else { "these drivers" },
        if one { "it" } else { "them" }
    ));
    for b in blockers {
        let detail = match b.kind {
            BlockerKind::KnownHole => format!("known security hole, {}", b.what),
            BlockerKind::InputFilter => format!("filter on {}", b.what),
        };
        out.writeln(&format!("  {}: {detail}", b.file));
    }
}

fn pending_installs(
    session: &mut Session,
    reports: &[TweakReport],
) -> CliResult<Vec<PackagePreview>> {
    if !reports.iter().any(|r| installs::any(&r.tweak)) {
        return Ok(Vec::new());
    }
    let catalog = session.catalog()?;
    let processes = Arc::clone(&session.platform()?.processes);
    Ok(reports
        .iter()
        .filter_map(|r| installs::preview(r, &catalog, processes.as_ref()))
        .collect())
}

fn print_installs(installs: &[PackagePreview], asking: bool, out: &mut PrintableWriter<'_>) {
    let lines = install_lines(installs, asking);
    if lines.is_empty() {
        return;
    }
    out.writeln_empty();
    for text in lines {
        out.writeln(&text);
    }
}

/// Formats pending driver installs before confirmation (matching `Commands.InstallLines`).
pub fn install_lines(installs: &[PackagePreview], asking: bool) -> Vec<String> {
    if installs.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![if asking {
        "Driver installs (the question below accepts them):".to_string()
    } else {
        "Driver installs:".to_string()
    }];
    for p in installs {
        lines.push(format!("  {}", installs::line(p)));
    }
    lines.push(format!("  {}", installs::LICENCE));

    let mut running = Vec::new();
    let mut seen_running = HashSet::new();
    for p in installs {
        for proc_name in &p.close_first {
            if seen_running.insert(proc_name.to_ascii_lowercase()) {
                running.push(proc_name.as_str());
            }
        }
    }
    if !running.is_empty() {
        lines.push(format!(
            "  Close {} before applying: installing a driver restarts the device.",
            running.join(", ")
        ));
    }

    let mut reset = Vec::new();
    let mut seen_reset = HashSet::new();
    for p in installs {
        for title in &p.recheck {
            if seen_reset.insert(title.as_str()) {
                reset.push(title.as_str());
            }
        }
    }
    if !reset.is_empty() {
        lines.push(format!(
            "  Checked again after the new driver, which can reset {}: {}.",
            if reset.len() == 1 { "it" } else { "them" },
            reset.join(", ")
        ));
    }
    lines
}

fn print_not_selected(
    catalog: &TweakCatalog,
    resolved: &ResolvedSelection,
    out: &mut PrintableWriter<'_>,
) {
    let chosen: HashSet<&str> = resolved.tweaks.iter().map(|t| t.id.as_str()).collect();
    let mut counts: HashMap<Tier, usize> = HashMap::new();
    for t in catalog.tweaks() {
        if !chosen.contains(t.id.as_str()) {
            *counts.entry(t.tier).or_default() += 1;
        }
    }
    out.writeln(&format!(
        "Not selected: {} moderate, {} expert. See them with \"zeroframe list --tier moderate\".",
        counts.get(&Tier::Moderate).copied().unwrap_or(0),
        counts.get(&Tier::Expert).copied().unwrap_or(0)
    ));
}
