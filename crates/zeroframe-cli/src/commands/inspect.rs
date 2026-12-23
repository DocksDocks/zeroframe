//! Read-only inspection commands: `status`, `list`, `show`, `operations`, `drivers`, `nvidia`, `checklist`.
//! Faithful Rust port of `Zeroframe.Cli/Commands.Inspect.cs`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde::Serialize;
use zeroframe_core::catalog::TweakCatalog;
use zeroframe_core::catalog::selection::SelectionResolver;
use zeroframe_core::checklist::{
    ChecklistBuilder, ChecklistCatalog, ChecklistHtml, ChecklistItem, ChecklistReport,
    ChecklistStatus,
};
use zeroframe_core::engine::journal::{AppliedTweak, JournalStore};
use zeroframe_core::engine::{OpEval, TweakReport};
use zeroframe_core::model::{MsiStatus, OpStatus, Operation, Source, Tier, Tweak};
use zeroframe_core::platform::{NvidiaLookup, NvidiaSettingSource, PlatformError, ServiceInfo};
use zeroframe_core::scan::{
    AuditedDriver, DriverAudit, DriverOrigin, InterruptAudit, NvidiaAudit, NvidiaEffectiveValue,
    NvidiaGame, NvidiaNip, NvidiaProfileRole, NvidiaProfileValues, NvidiaReport,
};
use zeroframe_core::storage::{CHECKLIST_KEY, SqliteJournalStore, ZeroframeDatabase};

use crate::command_line::{CommandLine, UsageError};
use crate::commands::selection::{find_tweak, leftovers_for_selection};
use crate::commands::{
    entry_description, format_local_hm, format_local_hm_offset, lower_evidence, lower_op_status,
    lower_scope, lower_tier, lower_vanguard, print_failed_undo, print_selection, print_unreadable,
    read_in_effect, state_text,
};
use crate::printable::{CliStreams, PrintableWriter};
use crate::save_file::{full_path, new_file_path, save_file};
use crate::session::{CliError, CliResult, Session};

pub fn status(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    streams.out.writeln("Zeroframe");
    streams.out.writeln(&format!(
        "  Admin:      {}",
        if session.is_elevated() { "yes" } else { "no" }
    ));

    match session.platform() {
        Ok(platform) => {
            let facts: Vec<&str> = platform.facts.iter().map(String::as_str).collect();
            streams
                .out
                .writeln(&format!("  This PC:    {}", facts.join(", ")));
        }
        Err(CliError::Platform(PlatformError::PermissionDenied(_))) => {
            streams
                .out
                .writeln("  This PC:    hardware information unavailable (access denied)");
        }
        Err(err) => return Err(err),
    }

    match session.scan_sources().displays() {
        Ok(displays) => {
            for d in displays {
                streams.out.writeln(&format!(
                    "  Display:    {}, {}x{} at {:.2} Hz over {} (top rate {} Hz)",
                    d.name, d.width, d.height, d.refresh_hz, d.connection, d.max_refresh_hz
                ));
            }
        }
        Err(err) => {
            streams
                .out
                .writeln(&format!("  Display:    can't read ({err})"));
        }
    }

    let catalog = session.catalog()?;
    streams
        .out
        .writeln(&format!("  Catalog:    {} tweaks", catalog.tweaks().len()));

    if !session.is_elevated() {
        streams
            .out
            .writeln("  Run as admin to see your saved selection and undo history.");
        return Ok(0);
    }

    let db = session.database(&mut streams.err)?;
    streams.out.writeln(&format!(
        "  Data:       {} (schema {})",
        db.path().display(),
        ZeroframeDatabase::schema_version()
    ));
    let (selection, source) = session.load_selection(&mut streams.err)?;
    print_selection(&selection, &source, &mut streams.out);

    let batches = SqliteJournalStore::new(db)
        .list()
        .map_err(CliError::Other)?;
    let active: i32 = batches.iter().map(|b| b.active).sum();
    if batches.is_empty() {
        streams.out.writeln("  History:    no changes yet");
    } else {
        streams.out.writeln(&format!(
            "  History:    {} batches, {active} changes in effect, latest {}",
            batches.len(),
            batches[0].id
        ));
    }
    Ok(0)
}

pub fn list(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["tier", "category"])?;
    let tier = match line.value("tier")? {
        Some(t) => Some(parse_tier(t)?),
        None => None,
    };
    let category = line.value("category")?.map(str::to_owned);

    let catalog = session.catalog()?;
    let (selection, source) = session.load_selection(&mut streams.err)?;
    let chosen: HashSet<String> = SelectionResolver::resolve(&catalog, &selection)
        .tweaks
        .into_iter()
        .map(|x| x.id)
        .collect();

    let tweaks: Vec<&Tweak> = catalog
        .tweaks()
        .iter()
        .filter(|x| tier.is_none_or(|t| x.tier == t))
        .filter(|x| {
            category
                .as_deref()
                .is_none_or(|c| x.category.eq_ignore_ascii_case(c))
        })
        .collect();

    if tweaks.is_empty() {
        return Err(CliError::Usage(UsageError::new("No tweaks match.")));
    }

    let mut categories: Vec<&str> = Vec::new();
    for x in &tweaks {
        if !categories.contains(&x.category.as_str()) {
            categories.push(&x.category);
        }
    }

    for cat in categories {
        streams.out.writeln(cat);
        for x in tweaks.iter().filter(|x| x.category == cat) {
            let mark = if chosen.contains(&x.id) { "*" } else { " " };
            streams.out.writeln(&format!(
                "  {mark} {:<42} {:<9}{:<13}{}",
                x.id,
                lower_tier(x.tier),
                lower_evidence(x.evidence),
                x.title
            ));
        }
    }
    streams.out.writeln_empty();
    streams.out.writeln(&format!(
        "* = in your selection ({source}). Details: zeroframe show <id>"
    ));
    Ok(0)
}

fn parse_tier(raw: &str) -> CliResult<Tier> {
    if raw.eq_ignore_ascii_case("safe") {
        Ok(Tier::Safe)
    } else if raw.eq_ignore_ascii_case("moderate") {
        Ok(Tier::Moderate)
    } else if raw.eq_ignore_ascii_case("expert") {
        Ok(Tier::Expert)
    } else {
        Err(CliError::Usage(UsageError::new(format!(
            "Unknown tier \"{raw}\"."
        ))))
    }
}

pub fn show(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    line.expect_positional(1, "show <id>")?;
    let catalog = session.catalog()?;
    let tweak = find_tweak(&catalog, &line.positional[0])?;
    let report = session
        .read_engine(true, &mut streams.err)?
        .evaluate(&tweak, false);

    streams
        .out
        .writeln(&format!("{}: {}", tweak.id, tweak.title));
    streams.out.writeln(&format!("  {}", tweak.description));
    streams.out.writeln(&format!(
        "  Tier {}, evidence {}, Vanguard {}, scope {}{}",
        lower_tier(tweak.tier),
        lower_evidence(tweak.evidence),
        lower_vanguard(tweak.vanguard),
        lower_scope(tweak.scope),
        if tweak.requires_reboot {
            ", needs a restart"
        } else {
            ""
        }
    ));
    if !tweak.profiles.is_empty() {
        streams
            .out
            .writeln(&format!("  Profiles: {}", tweak.profiles.join(", ")));
    }
    if !tweak.applies_when.is_empty() {
        streams.out.writeln(&format!(
            "  Applies when: {}",
            tweak.applies_when.join(", ")
        ));
    }
    if !tweak.depends_on.is_empty() {
        streams
            .out
            .writeln(&format!("  Depends on: {}", tweak.depends_on.join(", ")));
    }
    if tweak.ask_in_setup {
        streams.out.writeln(&format!(
            "  Setup asks first. You lose: {}",
            tweak.loses.as_deref().unwrap_or("")
        ));
    }
    streams
        .out
        .writeln(&format!("  Evidence: {}", tweak.evidence_note));
    streams.out.writeln(&format!("  Undo: {}", tweak.undo_note));
    streams.out.writeln_empty();

    let reason_suffix = match &report.reason {
        Some(r) => format!(" ({r})"),
        None => String::new(),
    };
    streams.out.writeln(&format!(
        "State: {}{reason_suffix}",
        state_text(report.state)
    ));
    for op in &report.ops {
        let e = &op.evaluation;
        streams.out.writeln(&format!(
            "  [{}] {}",
            lower_op_status(e.status),
            op.description
        ));
        if matches!(e.status, OpStatus::Pending | OpStatus::Satisfied) {
            streams
                .out
                .writeln(&format!("      now {}, target {}", e.current, e.target));
        }
        if let Some(note) = &e.note {
            streams.out.writeln(&format!("      {note}"));
        }
    }

    if session.is_elevated() {
        let (sel, _) = session.load_selection(&mut streams.err)?;
        let view = leftovers_for_selection(session, &sel, &mut streams.err)?;
        print_unreadable(&view.unreadable, &mut streams.out);
        if let Some(left) = view.items.iter().find(|l| l.tweak_id == tweak.id) {
            if !left.selected {
                let why = if left.no_longer_applies {
                    "this tweak no longer applies to this PC"
                } else {
                    "your selection no longer includes this tweak"
                };
                streams.out.writeln(&format!(
                    "Zeroframe's changes are still in effect, but {why}. To undo them: zeroframe revert --all --tweak {}",
                    tweak.id
                ));
            } else {
                let changes = left.changes();
                let one = changes.len() == 1;
                streams.out.writeln(&format!(
                    "Still in effect from an earlier version of this tweak, which no longer makes {}:",
                    if one { "this change" } else { "these changes" }
                ));
                for e in &changes {
                    streams
                        .out
                        .writeln(&format!("  {}", entry_description(e, &view.entry_meta)));
                }
                streams.out.writeln(&format!(
                    "  To undo {}: zeroframe revert --all --tweak {}, then zeroframe setup to make the current changes again.",
                    if one { "it" } else { "them" },
                    tweak.id
                ));
            }
            print_failed_undo(left, &view.entry_meta, "  ", &mut streams.out);
        }
    }

    if !tweak.sources.is_empty() {
        streams.out.writeln_empty();
        streams.out.writeln("Sources:");
        for src in &tweak.sources {
            streams
                .out
                .writeln(&format!("  {}: {}", src.label, src.url));
        }
    }
    Ok(0)
}

/// One row emitted by `Zeroframe.exe operations` for `scripts/undo-check.ps1`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRow {
    pub tweak: String,
    pub operation: Operation,
}

/// Collects catalog operations then active journal operations, deduplicating identical pairs.
pub fn operation_rows(catalog: &TweakCatalog, in_effect: &[AppliedTweak]) -> Vec<OperationRow> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut rows = Vec::new();
    let all = catalog
        .tweaks()
        .iter()
        .flat_map(|t| {
            t.operations.iter().map(move |op| OperationRow {
                tweak: t.id.clone(),
                operation: op.clone(),
            })
        })
        .chain(in_effect.iter().flat_map(|t| {
            t.entries.iter().map(move |e| OperationRow {
                tweak: t.tweak_id.clone(),
                operation: e.operation.clone(),
            })
        }));

    for row in all {
        let key = format!(
            "{} {}",
            row.tweak,
            SelectionResolver::op_key(&row.operation)
        );
        if seen.insert(key) {
            rows.push(row);
        }
    }
    rows
}

/// Emits every catalog operation and (when elevated) active journal operation as pretty-printed JSON.
/// Notes and unreadable batch warnings go to stderr so stdout stays valid JSON.
pub fn operations(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    let catalog = session.catalog()?;
    let in_effect = if session.is_elevated() {
        let db = session.database(&mut streams.err)?;
        let store = SqliteJournalStore::new(db);
        let data = read_in_effect(&store);
        for id in &data.unreadable {
            streams.err.writeln(&format!(
                "Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Its changes aren't listed."
            ));
        }
        data.journal_tweaks
    } else {
        streams.err.writeln(
            "Only the catalog's changes: run as admin to add the ones your undo history holds.",
        );
        Vec::new()
    };

    let rows = operation_rows(&catalog, &in_effect);
    let json = serde_json::to_string_pretty(&rows)
        .map_err(|e| CliError::Other(format!("Failed to serialize operations: {e}")))?;
    streams.out.write_lines(&json);
    Ok(0)
}

pub fn drivers(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&[])?;
    streams.out.writeln("Reading drivers...");
    let report = DriverAudit::run(session.scan_sources().as_ref())?;
    let loaded = report.loaded();
    let idle = report.installed_not_loaded();
    let leftovers = report.left_behind();

    streams.out.writeln_empty();
    streams.out.writeln(&format!(
        "Drivers that didn't come with Windows: {} loaded, {} installed but not loaded, {} left behind.",
        loaded.len(),
        idle.len(),
        leftovers.len()
    ));
    print_drivers("Loaded", &loaded, &mut streams.out);
    print_drivers(
        "Installed, not loaded (no matching device, or started on demand)",
        &idle,
        &mut streams.out,
    );
    print_drivers("Left behind", &leftovers, &mut streams.out);

    streams.out.writeln_empty();
    streams
        .out
        .writeln("Filters on mouse, keyboard and USB devices");
    if report.input_filters.is_empty() {
        streams.out.writeln("  none from outside Windows");
    }
    for f in &report.input_filters {
        let state = match &f.driver {
            None => "its driver is missing, so the device can't start",
            Some(drv) if drv.driver.running => "loaded",
            Some(_) => "not loaded",
        };
        let company = f
            .driver
            .as_ref()
            .and_then(|d| d.driver.company.as_deref())
            .map(|c| format!(" ({c})"))
            .unwrap_or_default();
        streams.out.writeln(&format!(
            "  {}{company}: {} filter on {}, {state}",
            f.filter.service,
            if f.filter.upper { "upper" } else { "lower" },
            f.filter.device
        ));
    }

    print_network(session, &mut streams.out);
    print_interrupts(session, streams)?;
    Ok(0)
}

fn print_network(session: &mut Session, out: &mut PrintableWriter<'_>) {
    out.writeln_empty();
    let network = match DriverAudit::network(session.scan_sources().as_ref()) {
        Ok(n) => n,
        Err(err) => {
            out.writeln("Network filters and protocols");
            out.writeln(&format!("  can't read them: {err}"));
            return;
        }
    };
    let Some(adapter) = &network.adapter else {
        out.writeln("Network filters and protocols");
        out.writeln("  no adapter carries internet traffic");
        return;
    };
    out.writeln(&format!(
        "Network filters and protocols on {} ({}), which carries internet traffic",
        adapter.name, adapter.description
    ));
    if network.bindings.is_empty() {
        out.writeln("  none from outside Windows");
    }
    for b in &network.bindings {
        let kind = if b.binding.kind == "Transport" {
            "protocol".to_string()
        } else {
            b.binding.kind.to_lowercase()
        };
        let origin = match b.component.as_ref().and_then(|c| c.inf.as_deref()) {
            Some(inf) => format!(", {inf}"),
            None => ", not among the installed components".to_string(),
        };
        let off = if b.binding.enabled {
            ""
        } else {
            ", turned off"
        };
        out.writeln(&format!(
            "  {} ({}, {kind}{origin}){off}",
            b.binding.display_name, b.binding.component_id
        ));
    }
}

fn print_interrupts(session: &mut Session, streams: &mut CliStreams<'_>) -> CliResult<()> {
    streams.out.writeln_empty();
    streams.out.writeln("Interrupts of PCI devices");
    let raw_devices = match session.pci_devices().list() {
        Ok(list) => list,
        Err(err) => {
            streams.out.writeln(&format!("  can't read them: {err}"));
            return Ok(());
        }
    };
    let devices = InterruptAudit::run(&raw_devices);
    let msi_count = devices.iter().filter(|a| a.device.messages > 0).count();
    let line_based = devices
        .iter()
        .filter(|a| !a.device.lines.is_empty())
        .count();
    streams.out.writeln(&format!(
        "  {msi_count} use message-signaled interrupts (MSI), {line_based} a line-based one."
    ));

    for a in devices.iter().filter(|a| {
        !a.device.lines.is_empty()
            || a.device.problem.is_some()
            || a.status == MsiStatus::Switchable
    }) {
        let now = if !a.device.lines.is_empty() {
            let joined: Vec<String> = a.device.lines.iter().map(u32::to_string).collect();
            format!("line {}", joined.join(","))
        } else if a.device.messages > 0 {
            "MSI".to_string()
        } else {
            "no interrupt".to_string()
        };
        let shared = if a.shares_line_with.is_empty() {
            String::new()
        } else {
            format!(", shared with {}", a.shares_line_with.join(", "))
        };
        streams
            .out
            .writeln(&format!("  {} ({now}{shared})", a.device.name));
        streams
            .out
            .writeln(&format!("      {}", InterruptAudit::verdict(a)));
    }

    if !devices.iter().any(|a| a.status == MsiStatus::Switchable) {
        streams.out.writeln("  Nothing for Zeroframe to switch.");
    } else if !session.is_elevated() {
        streams.out.writeln(
            "  devices.msi-mode switches them. Run zeroframe drivers as admin to see whether your selection leaves it out.",
        );
    } else if session
        .load_selection(&mut streams.err)?
        .0
        .exclude
        .iter()
        .any(|id| id == "devices.msi-mode")
    {
        streams.out.writeln(
            "  devices.msi-mode is left out of your selection, so setup leaves them as they are.",
        );
    } else {
        streams.out.writeln(
            "  To switch them: zeroframe setup --include devices.msi-mode, then restart. Not if one stopped working with MSI before.",
        );
        streams.out.writeln(
            "  Then run zeroframe drivers again: a device whose driver can't handle MSI shows up here as not working.",
        );
    }
    Ok(())
}

fn print_drivers(title: &str, drivers: &[&AuditedDriver], out: &mut PrintableWriter<'_>) {
    if drivers.is_empty() {
        return;
    }
    out.writeln_empty();
    out.writeln(title);
    for a in drivers {
        let d = &a.driver;
        let origin = match a.origin {
            DriverOrigin::Package => a.why.clone().unwrap_or_else(|| {
                let infs: Vec<&str> = d
                    .owners
                    .iter()
                    .filter(|o| o.installed)
                    .map(|o| o.inf.as_str())
                    .collect();
                format!("package {}", infs.join(", "))
            }),
            DriverOrigin::App => "installed by a program".to_string(),
            DriverOrigin::Leftover => a.why.clone().unwrap_or_default(),
        };
        out.writeln(&format!(
            "  {:<22} {:<31} {:<16} {origin}",
            d.name,
            d.company.as_deref().unwrap_or("no company name"),
            d.version.as_deref().unwrap_or("")
        ));
        if let Some(known) = a.known {
            out.writeln(&format!("      ! {}", known.issue));
            out.writeln(&format!("      To fix: {}", known.fix_for(d)));
            for s in &known.sources {
                out.writeln(&format!("      Source: {}", s.url));
            }
        } else if a.origin == DriverOrigin::Leftover {
            if d.owners.iter().any(|o| o.installed) {
                let infs: Vec<&str> = d.owners.iter().map(|o| o.inf.as_str()).collect();
                out.writeln(&format!(
                    "      Reinstall or uninstall the software it belongs to ({}).",
                    infs.join(", ")
                ));
            } else {
                let tail = if d.file_exists {
                    format!(" and delete {}.", d.file)
                } else {
                    ".".to_string()
                };
                out.writeln(&format!(
                    "      To remove: in an admin terminal run sc.exe delete {}, then restart{tail}",
                    d.name
                ));
            }
        }
    }
}

pub fn nvidia(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["nip", "yes"])?;
    line.expect_positional(0, "nvidia [--nip <file> [--yes]]")?;
    let nip_path = match line.value("nip")? {
        Some(file) => Some(new_file_path(file, line.has("yes"))?),
        None => None,
    };

    streams
        .out
        .writeln("Reading the NVIDIA driver settings (nothing changes)...");
    let nvidia = session.nvidia()?;
    if !nvidia.is_available() {
        streams.out.writeln("No NVIDIA driver answered on this PC.");
        if let Some(path) = &nip_path {
            streams.out.writeln(&nothing_to_save(path));
        }
        return Ok(0);
    }

    let snapshot = NvidiaAudit::read(nvidia.as_ref(), true)?;
    let (services, services_unread): (Vec<ServiceInfo>, Option<String>) =
        match session.scan_sources().services() {
            Ok(list) => (list, None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        };

    let facts = session.platform()?.facts.clone();
    let catalog = session.catalog()?;
    let read_engine = session.read_engine(false, &mut streams.err)?;
    let mut cached_reports: HashMap<String, TweakReport> = HashMap::new();
    let op_to_tweak: Vec<(String, usize)> = catalog
        .tweaks()
        .iter()
        .enumerate()
        .flat_map(|(idx, t)| {
            t.operations
                .iter()
                .filter(|op| matches!(op, Operation::NvidiaSetting { .. }))
                .map(move |op| (SelectionResolver::op_key(op), idx))
        })
        .collect();

    let mut eval_op = |op: &Operation| -> OpEval {
        let key = SelectionResolver::op_key(op);
        let Some(&(_, tweak_idx)) = op_to_tweak.iter().find(|(k, _)| *k == key) else {
            return OpEval::unknown("Operation not in catalog");
        };
        let tweak = &catalog.tweaks()[tweak_idx];
        let report = cached_reports
            .entry(tweak.id.clone())
            .or_insert_with(|| read_engine.evaluate(tweak, false));
        report
            .ops
            .iter()
            .find(|o| SelectionResolver::op_key(&o.operation) == key)
            .map(|o| o.evaluation.clone())
            .unwrap_or_else(|| OpEval::unknown("Operation evaluation missing"))
    };

    let report = NvidiaAudit::report(&snapshot, &facts, &services, catalog.tweaks(), &mut eval_op);
    for text in nvidia_lines(&report, services_unread.as_deref()) {
        streams.out.writeln(&NvidiaAudit::printable(&text));
    }
    if let Some(path) = &nip_path {
        save_nip(
            &NvidiaNip::from(&snapshot.customized),
            path,
            line.has("yes"),
            &mut streams.out,
        )?;
    }
    Ok(0)
}

fn nvidia_lines(report: &NvidiaReport, services_unread: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        match &report.driver_version {
            Some(version) => format!("NVIDIA driver {version}"),
            None => "NVIDIA driver (the driver does not give its version)".to_string(),
        },
        format!("  G-SYNC on the fastest display: {}", report.gsync),
    ];

    if let Some(err) = services_unread {
        lines.push(format!(
            "  NVIDIA services that this account can see: unknown ({err})"
        ));
    } else if report.services.is_empty() {
        lines.push("  NVIDIA services that this account can see: none".to_string());
    } else {
        lines.push("  NVIDIA services that this account can see:".to_string());
        for s in &report.services {
            lines.push(format!("    {} ({}): {}", s.display_name, s.name, s.start));
        }
    }

    lines.push(String::new());
    lines.push(format!(
        "Global profile: {}{}",
        report.global.name,
        if report.base.is_none() {
            ""
        } else {
            " (a global preset)"
        }
    ));
    add_values(&mut lines, &report.global, "  ");
    if let Some(base) = &report.base {
        lines.push(String::new());
        lines.push(format!(
            "Base profile under the global preset: {}",
            base.name
        ));
        add_values(&mut lines, base, "  ");
    }

    for game in &report.games {
        lines.push(String::new());
        lines.push(format!("Game: {} ({})", game.game.name, game.game.program));
        add_game_profile(&mut lines, game);
        let is_candidate = game.profile.as_ref().is_some_and(|p| p.candidate);
        lines.push(if is_candidate {
            "  Settings that matter in a competitive game, if the driver applies the candidate profile:"
                .to_string()
        } else {
            "  Settings that matter in a competitive game:".to_string()
        });
        for key in &game.key_settings {
            lines.push(format!(
                "    {}: {}",
                key.setting,
                effective_text(key.effective.as_ref(), game)
            ));
            for tweak in &key.tweaks {
                lines.push(format!(
                    "      Zeroframe tweak {} sets {}: {}",
                    tweak.tweak.id,
                    tweak.sets,
                    tweak.state_text()
                ));
                if let Some(step) = &tweak.step {
                    lines.push(format!("        First: {step}"));
                }
                if let Some(reason) = &tweak.reason {
                    lines.push(format!("        {reason}"));
                }
            }
        }
    }

    if let Some(first) = report.games.first() {
        let keys = &first.key_settings;
        lines.push(String::new());
        lines.push("NVIDIA pages on these settings".to_string());
        // Group links in first-seen order matching LINQ GroupBy on Source.
        let mut link_order: Vec<Source> = Vec::new();
        let mut link_settings: Vec<Vec<&str>> = Vec::new();
        for key in keys {
            for link in &key.links {
                if let Some(pos) = link_order.iter().position(|s| s == link) {
                    link_settings[pos].push(&key.setting);
                } else {
                    link_order.push(link.clone());
                    link_settings.push(vec![&key.setting]);
                }
            }
        }
        for (link, settings) in link_order.iter().zip(link_settings.iter()) {
            let scope = if settings.len() == keys.len() {
                "each setting".to_string()
            } else {
                settings.join(", ")
            };
            lines.push(format!("  {}, for {scope}", link.label));
            lines.push(format!("    {}", link.url));
        }
    }

    lines.push(String::new());
    lines.push("Other profiles with user values".to_string());
    if report.others.is_empty() {
        lines.push("  none".to_string());
    }
    for other in &report.others {
        lines.push(format!("  {}", other.name));
        add_values(&mut lines, other, "    ");
    }

    lines.push(String::new());
    lines.push("Shader cache problems".to_string());
    if report.problems.is_empty() {
        lines.push("  none".to_string());
    }
    for profile in &report.problems {
        let heading = match profile.role {
            NvidiaProfileRole::Global => format!("  The global profile \"{}\"", profile.profile),
            NvidiaProfileRole::Base => format!(
                "  The base profile \"{}\", under the global preset",
                profile.profile
            ),
            NvidiaProfileRole::Game => {
                let names: Vec<&str> = profile.games.iter().map(|g| g.name.as_str()).collect();
                format!(
                    "  The profile \"{}\" of {}",
                    profile.profile,
                    names.join(", ")
                )
            }
        };
        lines.push(heading);
        for value in profile.problems() {
            let fallback = match value.default_text() {
                Some(d) => format!(" (driver default: {d})"),
                None => String::new(),
            };
            lines.push(format!(
                "    {} = {}{fallback}",
                value.setting(),
                value.value_text()
            ));
            if let Some(why) = value.why() {
                lines.push(format!("      {why}"));
            }
        }
        if let Some(statement) = profile.statement() {
            lines.push(format!("    {statement}"));
        }
    }

    lines
}

fn add_values(lines: &mut Vec<String>, profile: &NvidiaProfileValues, indent: &str) {
    if profile.values.is_empty() {
        lines.push(format!("{indent}no user values"));
    }
    for v in &profile.values {
        lines.push(format!("{indent}{} = {}", v.setting, v.value));
    }
}

fn add_game_profile(lines: &mut Vec<String>, game: &NvidiaGame) {
    let program = &game.game.program;
    if matches!(game.lookup, NvidiaLookup::Unlisted { .. }) {
        lines.push(format!(
            "  No profile lists {program}, so the global profile applies."
        ));
        return;
    }
    if let Some(established) = game.profile.as_ref().filter(|p| !p.candidate) {
        lines.push(format!("  Profile: {}", established.name));
        add_values(lines, established, "    ");
        return;
    }
    match &game.profile {
        Some(candidate) => lines.push(format!(
            "  Candidate profile: {}. The database does not establish that the driver applies it to {program}.",
            candidate.name
        )),
        None => lines.push(format!("  The database gives no profile for {program}.")),
    }
    for binding in game.lookup.bindings() {
        let cond = if binding.program.simple() {
            ""
        } else {
            ", with a condition"
        };
        lines.push(format!(
            "    Entry in \"{}\": {}{cond}",
            binding.profile_name, binding.program.name
        ));
    }
    if let Some(values) = &game.profile {
        add_values(lines, values, "    ");
    }
}

fn effective_text(value: Option<&NvidiaEffectiveValue>, game: &NvidiaGame) -> String {
    let Some(value) = value else {
        return if matches!(game.lookup, NvidiaLookup::Ambiguous { .. }) {
            "unknown (the database gives no profile for the game)".to_string()
        } else {
            "unknown (no profile stores it, and the driver does not know the setting)".to_string()
        };
    };
    let kind = if value.user_value {
        "a user value"
    } else {
        "the NVIDIA value"
    };
    let profile_name = value.profile.as_deref().unwrap_or("");
    match value.source {
        NvidiaSettingSource::Default => format!("{} (the driver default)", value.value),
        NvidiaSettingSource::Profile => {
            let role = if game.profile.as_ref().is_some_and(|p| p.candidate) {
                "candidate profile"
            } else {
                "profile"
            };
            format!("{} ({kind} in the {role} \"{profile_name}\")", value.value)
        }
        NvidiaSettingSource::Global => format!(
            "{} ({kind} in the global profile \"{profile_name}\")",
            value.value
        ),
        NvidiaSettingSource::Base => format!(
            "{} ({kind} in the base profile \"{profile_name}\")",
            value.value
        ),
    }
}

fn save_nip(
    nip: &NvidiaNip,
    path: &Path,
    overwrite: bool,
    out: &mut PrintableWriter<'_>,
) -> CliResult<()> {
    out.writeln_empty();
    out.writeln("NVIDIA Profile Inspector file");
    if !nip.left_out.is_empty() {
        out.writeln(
            "  The file does not hold these profiles, because it cannot hold all of their data:",
        );
        for left in &nip.left_out {
            out.writeln(&format!(
                "    {}: {}",
                NvidiaAudit::printable(&left.profile),
                NvidiaAudit::printable(&left.reason)
            ));
        }
    }
    if nip.saved.is_empty() {
        if nip.left_out.is_empty() {
            out.writeln("  No profile has a user value, and a user added no profile or program.");
        }
        out.writeln(&format!("  {}", nothing_to_save(path)));
        return Ok(());
    }

    save_file(path, &nip.content(), overwrite)?;
    let count_text = if nip.saved.len() == 1 {
        "1 profile".to_string()
    } else {
        format!("{} profiles", nip.saved.len())
    };
    out.writeln(&format!("  Saved {} with {count_text}:", path.display()));
    for profile in &nip.saved {
        out.writeln(&format!("    {}", NvidiaAudit::printable(&profile.name)));
    }
    if nip.drops_friendly_names() {
        out.writeln(
            "  The file does not keep the friendly names of programs. A friendly name is only a label: it does not change the program that the driver finds.",
        );
    }
    out.writeln(
        "  The result of an import depends on NVIDIA Profile Inspector and on the driver that gets the file. Examples:",
    );
    out.writeln("    A program that the profile lists already keeps its own find file.");
    out.writeln("    A value that is the same as the NVIDIA value comes back as the NVIDIA value.");
    out.writeln("    The driver skips a setting that it does not know.");
    Ok(())
}

fn nothing_to_save(path: &Path) -> String {
    format!(
        "There is nothing to save, so Zeroframe did not write {}.",
        path.display()
    )
}

pub fn checklist(
    line: &CommandLine,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["html", "done", "undone"])?;
    let html = line.value("html")?.map(str::to_owned);
    let done_args = line.values("done").to_vec();
    let undone_args = line.values("undone").to_vec();
    let marking = !done_args.is_empty() || !undone_args.is_empty();
    if marking {
        session.require_admin()?;
    }

    let mut done: BTreeSet<String> = if session.is_elevated() {
        let settings = session.settings(&mut streams.err)?;
        settings
            .get_json::<Vec<String>>(CHECKLIST_KEY)
            .map_err(CliError::InvalidData)?
            .unwrap_or_default()
            .into_iter()
            .collect()
    } else {
        BTreeSet::new()
    };

    streams.out.writeln("Reading the PC (nothing changes)...");
    let checklist_catalog = ChecklistCatalog::load_embedded().map_err(CliError::InvalidData)?;
    let platform = session.platform_cloned()?;
    let sources = session.checklist_sources();
    let games = session.game_settings_folders().to_vec();
    let other = session.other_account().cloned();
    let clock = session.clock();

    let mut report = ChecklistBuilder::new(&platform, sources.as_ref(), &checklist_catalog, games)
        .with_clock(Arc::clone(&clock))
        .with_other_account(other)
        .build(&done);

    if marking {
        let ids: HashSet<&str> = report.items.iter().map(|i| i.id.as_str()).collect();
        if let Some(unknown) = done_args.iter().find(|id| !ids.contains(id.as_str())) {
            return Err(CliError::Usage(UsageError::new(format!(
                "No checklist item \"{unknown}\". The ids are in brackets in zeroframe checklist, and on every item of its --html page."
            ))));
        }
        if let Some(unmarked) = undone_args.iter().find(|id| !done.contains(id.as_str())) {
            return Err(CliError::Usage(UsageError::new(format!(
                "\"{unmarked}\" isn't marked done."
            ))));
        }
        for id in done_args {
            done.insert(id);
        }
        for id in undone_args {
            done.remove(&id);
        }
        let sorted: Vec<String> = done.iter().cloned().collect();
        let settings = session.settings(&mut streams.err)?;
        settings
            .set_json(CHECKLIST_KEY, &sorted)
            .map_err(CliError::Other)?;
        for item in &mut report.items {
            item.done = done.contains(&item.id);
        }
    }

    let machine = session.machine_name().to_string();
    let offset = clock.offset_minutes_local();
    for text in checklist_lines(&report, &machine, session.is_elevated(), offset) {
        streams.out.writeln(&text);
    }

    if let Some(file) = html {
        let path = full_path(&file)?;
        let rendered = ChecklistHtml::render(&report, &machine);
        // checklist --html always overwrites (matching Commands.Inspect.cs).
        save_file(&path, rendered.as_bytes(), true)?;
        streams.out.writeln(&format!("Saved {}.", path.display()));
    } else {
        streams.out.writeln(
            "Steps, menu paths and sources for every item: zeroframe checklist --html checklist.html",
        );
    }
    Ok(0)
}

/// Formats a [`ChecklistReport`] for console output (matching `Commands.ChecklistLines`).
pub fn checklist_lines(
    report: &ChecklistReport,
    machine: &str,
    elevated: bool,
    offset_minutes: i32,
) -> Vec<String> {
    let mut lines = Vec::new();
    let counts = report.counts();
    let accounts: String = report
        .games
        .iter()
        .map(|g| format!(", {} account {}", g.name, g.account))
        .collect();
    let taken_str = format_local_hm(report.taken, report.taken_offset_minutes);

    lines.push(String::new());
    lines.push(format!("Checklist for {machine}, {taken_str}{accounts}"));
    if report.items.is_empty() {
        lines.push("No supported checks returned a result.".to_string());
    } else {
        let opt = if counts.optional > 0 {
            format!(" (and {} optional)", counts.optional)
        } else {
            String::new()
        };
        lines.push(format!(
            "  {} to change{opt}, {} fine or done",
            counts.to_change, counts.fine
        ));
    }
    if counts.disputed > 0 {
        lines.push(format!(
            "  {} marked done, but the check still found a value to change",
            counts.disputed
        ));
    }

    let label_of = |item: &ChecklistItem| -> String {
        if item.optional {
            format!("{} (optional)", item.title)
        } else {
            item.title.clone()
        }
    };
    let width = report
        .items
        .iter()
        .map(|i| label_of(i).chars().count() + 2)
        .max()
        .unwrap_or(0);

    let mut sections: Vec<&str> = Vec::new();
    for item in &report.items {
        if !sections.contains(&item.section.as_str()) {
            sections.push(&item.section);
        }
    }

    for section in sections {
        lines.push(String::new());
        lines.push(ChecklistHtml::section_title(section, &report.games));
        for item in report.items.iter().filter(|i| i.section == section) {
            let mark = match (item.done, item.status) {
                (true, ChecklistStatus::Action) => "done!",
                (true, _) => "done",
                (false, ChecklistStatus::Ok) => "ok",
                (false, ChecklistStatus::Action) => "!",
            };
            let label = label_of(item);
            let detected = item.detected.as_deref().unwrap_or("");
            let row = format!("  {mark:<6}{label:<width$}{detected}");
            lines.push(row.trim_end().to_string());

            if !item.done && item.status == ChecklistStatus::Ok {
                continue;
            }
            if item.done {
                if item.status == ChecklistStatus::Action {
                    lines.push(
                        "          Marked done, but the check still found the value above."
                            .to_string(),
                    );
                }
                lines.push(format!("          [{}]", item.id));
                continue;
            }
            if let Some(note) = &item.note {
                lines.push(format!("          {note}"));
            }
            if item.status == ChecklistStatus::Action {
                for (i, step) in item.steps.iter().enumerate() {
                    lines.push(format!("          {}. {step}", i + 1));
                }
            }
            lines.push(format!("          [{}]", item.id));
        }
    }

    lines.push(String::new());
    if !report.items.is_empty() {
        lines.push(
            "! The check found something to change or review: the note under it says what and when."
                .to_string(),
        );
        if counts.disputed > 0 {
            lines.push(
                "done! You marked it done, but the check still found a value to change."
                    .to_string(),
            );
        }
        lines.push(if elevated {
            "Mark a checklist item: zeroframe checklist --done <id>,<id>".to_string()
        } else {
            "Run as admin to see and change what you marked done (zeroframe checklist --done <id>)."
                .to_string()
        });
    }

    lines.push(String::new());
    lines.push("Port exhaustion history".to_string());
    if let Some(history) = &report.port_history {
        lines.push(format!(
            "  {} in the last 7 days; {} in the last 30 days.",
            history.recent_count, history.month_count
        ));
        if let Some(latest) = history.latest {
            lines.push(format!(
                "  Latest event: {}.",
                format_local_hm_offset(latest, offset_minutes)
            ));
        }
    } else {
        lines.push("  The Windows event log is unavailable.".to_string());
    }

    lines
}
