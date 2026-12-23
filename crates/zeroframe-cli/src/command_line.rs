//! Command-line parser matching `Zeroframe.Cli/CommandLine.cs` (without retired `--stdio`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Bad command-line input; reported with exit code 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError {
    pub message: String,
    pub lines: Option<Vec<String>>,
}

impl UsageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            lines: None,
        }
    }

    pub fn with_lines(message: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            message: message.into(),
            lines: Some(lines),
        }
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UsageError {}

/// The command needs an elevated terminal; reported with exit code 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeedsAdminError;

impl fmt::Display for NeedsAdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("This command needs admin rights.")
    }
}

impl std::error::Error for NeedsAdminError {}

/// Options taking a value (repeatable and comma-separated unless also in [`FILE_OPTIONS`]).
const VALUE_OPTIONS: &[&str] = &[
    "profile", "include", "exclude", "tweak", "tier", "category", "profiles", "fix", "account",
    "html", "done", "undone", "nip",
];

/// Value options that name a file path. Paths can hold commas and leading spaces, so their value
/// stays whole. A token starting with `--` is the next option (`--nip --yes` has no file;
/// `--nip=--yes` names one).
const FILE_OPTIONS: &[&str] = &["profile", "html", "nip"];

/// Bare boolean flags (`--flag` only; `--flag=val` is rejected).
const FLAG_OPTIONS: &[&str] = &[
    "yes",
    "dry-run",
    "no-restore-point",
    "all",
    "reset",
    "restart",
    "new-users",
];

/// A parsed verb, its positional arguments, and its `--options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub verb: String,
    pub positional: Vec<String>,
    values: BTreeMap<String, Vec<String>>,
    flags: BTreeSet<String>,
    /// Option names in the order first seen, so `allow()` reports the first unexpected option deterministically.
    seen_order: Vec<String>,
}

impl CommandLine {
    /// Parses CLI arguments (excluding the program name, matching C# `Main(string[] args)`).
    pub fn parse(args: &[String]) -> Result<Self, UsageError> {
        let verb = args
            .first()
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "help".to_string());
        let mut line = Self {
            verb,
            positional: Vec::new(),
            values: BTreeMap::new(),
            flags: BTreeSet::new(),
            seen_order: Vec::new(),
        };

        let mut i = 1;
        while i < args.len() {
            let arg = &args[i];
            if !arg.starts_with("--") {
                line.positional.push(arg.clone());
                i += 1;
                continue;
            }

            let rest = &arg[2..];
            let (name, mut value) = match rest.find('=') {
                Some(eq) => (&rest[..eq], Some(rest[eq + 1..].to_string())),
                None => (rest, None),
            };

            if FLAG_OPTIONS.contains(&name) && value.is_none() {
                if line.flags.insert(name.to_string()) && !line.values.contains_key(name) {
                    line.seen_order.push(name.to_string());
                }
                i += 1;
                continue;
            }

            if !VALUE_OPTIONS.contains(&name) {
                return Err(UsageError::new(format!("Unknown option --{name}.")));
            }

            let is_file = FILE_OPTIONS.contains(&name);
            if value.is_none() {
                if i + 1 >= args.len() || (is_file && args[i + 1].starts_with("--")) {
                    return Err(UsageError::new(format!("--{name} needs a value.")));
                }
                i += 1;
                value = Some(args[i].clone());
            }

            let val = value.expect("value populated above");
            if !line.values.contains_key(name) && !line.flags.contains(name) {
                line.seen_order.push(name.to_string());
            }
            let list = line.values.entry(name.to_string()).or_default();
            if !is_file {
                for item in val.split(',') {
                    let trimmed = item.trim();
                    if !trimmed.is_empty() {
                        list.push(trimmed.to_string());
                    }
                }
            } else if !val.trim().is_empty() {
                list.push(val);
            } else {
                return Err(UsageError::new(format!("--{name} needs a value.")));
            }

            i += 1;
        }

        Ok(line)
    }

    /// Rejects options the current verb doesn't take, so typos don't pass silently.
    pub fn allow(&self, names: &[&str]) -> Result<(), UsageError> {
        for name in &self.seen_order {
            if !names.contains(&name.as_str()) {
                return Err(UsageError::new(format!(
                    "\"{}\" doesn't take --{name}.",
                    self.verb
                )));
            }
        }
        Ok(())
    }

    /// Verifies the exact positional argument count, returning a usage error otherwise.
    pub fn expect_positional(&self, count: usize, usage: &str) -> Result<(), UsageError> {
        if self.positional.len() != count {
            return Err(UsageError::new(format!("Usage: Zeroframe.exe {usage}")));
        }
        Ok(())
    }

    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }

    pub fn values(&self, option: &str) -> &[String] {
        self.values.get(option).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn value(&self, option: &str) -> Result<Option<&str>, UsageError> {
        match self.values(option) {
            [] => Ok(None),
            [single] => Ok(Some(single.as_str())),
            _ => Err(UsageError::new(format!("--{option} takes one value."))),
        }
    }

    /// Wraps `arg` in double quotes when it contains spaces.
    pub fn quote(arg: &str) -> String {
        if arg.contains(' ') {
            format!("\"{arg}\"")
        } else {
            arg.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(args: &[&str]) -> Vec<String> {
        args.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn empty_args_defaults_to_help() {
        let line = CommandLine::parse(&[]).unwrap();
        assert_eq!(line.verb, "help");
        assert!(line.positional.is_empty());
    }

    #[test]
    fn lowercases_verb_and_splits_repeatable_comma_values() {
        let line = CommandLine::parse(&s(&[
            "Setup",
            "--include",
            "a, b",
            "--include=c",
            "--yes",
            "--new-users",
        ]))
        .unwrap();
        assert_eq!(line.verb, "setup");
        assert_eq!(line.values("include"), &["a", "b", "c"]);
        assert!(line.has("yes"));
        assert!(line.has("new-users"));
        assert!(!line.has("restart"));
    }

    #[test]
    fn rejects_flag_with_value_and_retired_stdio() {
        let err = CommandLine::parse(&s(&["apply", "--yes=true"])).unwrap_err();
        assert_eq!(err.message, "Unknown option --yes.");

        let err = CommandLine::parse(&s(&["host", "--stdio"])).unwrap_err();
        assert_eq!(err.message, "Unknown option --stdio.");
    }

    #[test]
    fn file_options_preserve_commas_and_leading_spaces() {
        let line = CommandLine::parse(&s(&["apply", "--profile", "  my, profile.json"])).unwrap();
        assert_eq!(line.value("profile").unwrap(), Some("  my, profile.json"));

        let err = CommandLine::parse(&s(&["nvidia", "--nip", "--yes"])).unwrap_err();
        assert_eq!(err.message, "--nip needs a value.");

        let line = CommandLine::parse(&s(&["nvidia", "--nip=--yes"])).unwrap();
        assert_eq!(line.value("nip").unwrap(), Some("--yes"));

        let err = CommandLine::parse(&s(&["checklist", "--html", "   "])).unwrap_err();
        assert_eq!(err.message, "--html needs a value.");
    }

    #[test]
    fn allow_expect_positional_and_single_value() {
        let line = CommandLine::parse(&s(&["list", "--tier", "safe", "--yes"])).unwrap();
        let err = line.allow(&["tier", "category"]).unwrap_err();
        assert_eq!(err.message, "\"list\" doesn't take --yes.");

        let line = CommandLine::parse(&s(&["show"])).unwrap();
        let err = line.expect_positional(1, "show <id>").unwrap_err();
        assert_eq!(err.message, "Usage: Zeroframe.exe show <id>");

        let line = CommandLine::parse(&s(&["list", "--tier", "safe,moderate"])).unwrap();
        let err = line.value("tier").unwrap_err();
        assert_eq!(err.message, "--tier takes one value.");
    }

    #[test]
    fn quote_wraps_spaces() {
        assert_eq!(CommandLine::quote("simple"), "simple");
        assert_eq!(CommandLine::quote("with space"), "\"with space\"");
    }
}
