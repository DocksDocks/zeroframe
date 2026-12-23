//! Pure-Rust CLI library for Zeroframe (`Zeroframe.exe <verb> [options]`).
//!
//! Faithful port of `src/Zeroframe.Cli/` (without the retired `host --stdio` command).

#![forbid(unsafe_code)]

pub mod command_line;
pub mod commands;
pub mod printable;
pub mod save_file;
pub mod session;

use std::io::{self, Write};

use zeroframe_core::platform::PlatformError;
use zeroframe_core::scan::NvidiaAudit;
use zeroframe_core::storage::DatabaseError;

pub use command_line::{CommandLine, NeedsAdminError, UsageError};
pub use commands::{CLI_VERBS, CORE_VERBS, is_cli_verb};
pub use printable::{CliStreams, InputReader, MockInput, PrintableWriter, StdInput};
pub use session::{CliError, CliResult, Session, sqlite_error_message};

/// Runs the CLI against the live Windows machine using process stdio.
///
/// `args` should exclude the executable name (i.e. `std::env::args().skip(1).collect()`).
#[cfg(windows)]
pub fn run_live(args: &[String], embedded_licenses: &str) -> i32 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut stdin = StdInput;
    let mut session = Session::live(embedded_licenses);
    run_with(args, &mut stdout, &mut stderr, &mut stdin, &mut session)
}

/// Runs the CLI with custom stdout/stderr writers, stdin reader, and [`Session`] (fully testable
/// in parallel without touching process-global streams or real Windows state).
pub fn run_with(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    stdin: &mut dyn InputReader,
    session: &mut Session,
) -> i32 {
    let mut streams = CliStreams::new(stdout, stderr);
    let outcome = CommandLine::parse(args)
        .map_err(CliError::Usage)
        .and_then(|line| commands::dispatch(&line, session, &mut streams, stdin));

    let code = match outcome {
        Ok(code) => code,
        Err(err) => report_error(err, args, session.exe_path(), &mut streams.err),
    };
    streams.flush();
    code
}

fn report_error(
    err: CliError,
    args: &[String],
    exe_path: &str,
    error: &mut PrintableWriter<'_>,
) -> i32 {
    match err {
        CliError::Usage(e) => {
            if let Some(lines) = e.lines.filter(|l| !l.is_empty()) {
                for line in lines {
                    error.writeln(&line);
                }
            } else {
                error.writeln(&e.message);
            }
            error.writeln("See \"Zeroframe.exe help\".");
            2
        }
        CliError::NeedsAdmin => {
            let mut command_args: Vec<&str> = Vec::with_capacity(args.len() + 1);
            command_args.push(exe_path);
            command_args.extend(args.iter().map(String::as_str));
            if command_args.iter().all(|a| NvidiaAudit::is_printable(a)) {
                error.writeln("This needs admin rights. Open Terminal as administrator and run:");
                let quoted: Vec<String> =
                    command_args.iter().map(|a| CommandLine::quote(a)).collect();
                error.writeln(&format!("  {}", quoted.join(" ")));
            } else {
                error.writeln(
                    "This needs admin rights. Open Terminal as administrator and run the same command again.",
                );
            }
            1
        }
        CliError::Sqlite(e) => {
            error.writeln(&sqlite_error_message(e.primary_code()));
            1
        }
        CliError::Database(DatabaseError::Sqlite(e)) => {
            error.writeln(&sqlite_error_message(e.primary_code()));
            1
        }
        CliError::Database(e) => {
            error.writeln(&e.to_string());
            1
        }
        CliError::Io(e) => {
            error.writeln(&e.to_string());
            1
        }
        CliError::InvalidData(msg) => {
            error.writeln(&msg);
            1
        }
        CliError::ChangeRefused(e) => {
            error.writeln(&e.message);
            1
        }
        CliError::Platform(PlatformError::PermissionDenied(msg))
        | CliError::Platform(PlatformError::Io(msg))
        | CliError::Platform(PlatformError::InvalidData(msg))
        | CliError::Platform(PlatformError::NvidiaProfileRefused(msg)) => {
            error.writeln(&msg);
            1
        }
        CliError::Platform(e) => {
            error.writeln(&format!("Zeroframe stopped: {e}"));
            1
        }
        CliError::Other(msg) => {
            error.writeln(&msg);
            1
        }
    }
}
