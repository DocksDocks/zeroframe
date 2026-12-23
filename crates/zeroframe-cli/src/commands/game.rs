//! `<game-id>` (`valorant`, `capture`, `diff`, `--account`).
//! Faithful Rust port of `Zeroframe.Cli/Commands.Inspect.cs` (`Game`).

use std::fs;

use zeroframe_core::games::{GameCapture, GameModule};

use crate::command_line::{CommandLine, UsageError};
use crate::commands::format_local_hm;
use crate::printable::CliStreams;
use crate::save_file::save_file;
use crate::session::{CliError, CliResult, Session};

pub fn run(
    line: &CommandLine,
    game: &dyn GameModule,
    root: &str,
    session: &mut Session,
    streams: &mut CliStreams<'_>,
) -> CliResult<i32> {
    line.allow(&["account"])?;
    let Some(settings) = game.settings() else {
        return Err(CliError::Usage(UsageError::new(format!(
            "Unknown command \"{}\".",
            game.id()
        ))));
    };
    let report = settings.report();
    let command = format!("zeroframe {}", game.id());

    match line.positional.as_slice() {
        [] => {
            let account = line.value("account")?;
            let facts = session.platform()?.facts.clone();
            let catalog = session.catalog()?;
            let other = session.other_account().cloned();
            let threads = session.cpu_threads();
            let lines = report
                .lines(root, account, &facts, &catalog, other.as_ref(), threads)
                .map_err(|e| CliError::Usage(UsageError::new(e.0)))?;
            for text in lines {
                streams.out.writeln(&text);
            }
            Ok(0)
        }
        [sub] if sub == "capture" => {
            let capture_path = session.capture_file(game);
            let capture = report.capture(root)?;
            if capture.files.is_empty() {
                let other = session.other_account().cloned();
                return Err(CliError::Usage(UsageError::new(
                    report.no_settings(other.as_ref(), &format!("{command} capture")),
                )));
            }
            if let Some(other) = session.other_account() {
                streams
                    .out
                    .writeln(&other.game_settings_heading(game.name()));
            }
            if let Some(parent) = capture_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let json = serde_json::to_vec_pretty(&capture)
                .map_err(|e| CliError::Other(format!("Failed to serialize capture: {e}")))?;
            save_file(&capture_path, &json, true)?;
            streams
                .out
                .writeln(&format!("Saved {} settings files.", capture.files.len()));
            streams
                .out
                .writeln(&report.after_capture(&format!("{command} diff")));
            Ok(0)
        }
        [sub] if sub == "diff" => {
            let capture_path = session.capture_file(game);
            if let Some(other) = session.other_account() {
                streams
                    .out
                    .writeln(&other.game_settings_heading(game.name()));
            }
            if !capture_path.exists() {
                return Err(CliError::Usage(UsageError::new(format!(
                    "Run \"{command} capture\" first."
                ))));
            }
            let raw = fs::read_to_string(&capture_path)?;
            if raw.trim().is_empty() {
                return Err(CliError::Usage(UsageError::new(format!(
                    "{} is empty. Run \"{command} capture\" again.",
                    capture_path.display()
                ))));
            }
            let before: GameCapture = serde_json::from_str(&raw).map_err(|e| {
                CliError::InvalidData(format!("Can't read {}: {e}", capture_path.display()))
            })?;
            let after = report.capture(root)?;
            let changes = GameCapture::diff(&before, &after);
            let since = format_local_hm(before.taken, session.clock().offset_minutes_local());
            if changes.is_empty() {
                streams.out.writeln(&format!("No changes since {since}."));
            } else {
                streams
                    .out
                    .writeln(&format!("{} changes since {since}:", changes.len()));
            }

            // Group changes by file in first-seen order (matching LINQ GroupBy).
            let mut file_order: Vec<&str> = Vec::new();
            for c in &changes {
                if !file_order.contains(&c.file.as_str()) {
                    file_order.push(&c.file);
                }
            }
            for file in file_order {
                streams.out.writeln(file);
                for c in changes.iter().filter(|c| c.file == file) {
                    streams.out.writeln(&format!(
                        "  {}: {} -> {}",
                        c.entry,
                        c.before.as_deref().unwrap_or("(none)"),
                        c.after.as_deref().unwrap_or("(removed)")
                    ));
                }
            }
            Ok(0)
        }
        _ => Err(CliError::Usage(UsageError::new(format!(
            "Usage: {command} [capture|diff] [--account <id>]"
        )))),
    }
}
