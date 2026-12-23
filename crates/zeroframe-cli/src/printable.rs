//! Output sanitization matching `Zeroframe.Cli/PrintableWriter.cs`.
//!
//! Every control character (including CR, LF, and tab), Unicode format character (`Cf`, including
//! supplementary planes), and line/paragraph separator (`Zl`, `Zp`) is escaped as `\uXXXX` or
//! `\UXXXXXXXX` via `NvidiaAudit::printable`. Real line breaks are written only through
//! [`PrintableWriter::writeln`] and [`PrintableWriter::writeln_empty`].

use std::io::{self, Write};
use zeroframe_core::scan::NvidiaAudit;

/// Wraps an [`io::Write`] stream so text from the machine cannot break lines, inject lines,
/// emit terminal escape sequences, or flip bidirectional text direction.
pub struct PrintableWriter<'a> {
    inner: &'a mut dyn Write,
}

impl<'a> PrintableWriter<'a> {
    pub fn new(inner: &'a mut dyn Write) -> Self {
        Self { inner }
    }

    /// Writes `text` with all non-printable / control / format characters escaped (no newline).
    pub fn write_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let escaped = NvidiaAudit::printable(text);
        let _ = self.inner.write_all(escaped.as_bytes());
    }

    /// Writes a single real line break (`\n`).
    pub fn writeln_empty(&mut self) {
        let _ = self.inner.write_all(b"\n");
    }

    /// Writes `text` sanitized to a single line followed by a real line break (`\n`).
    pub fn writeln(&mut self, text: &str) {
        self.write_str(text);
        self.writeln_empty();
    }

    /// Writes every line of a pre-authored multi-line string literal (`\n`-separated, `\r` trimmed)
    /// as separate sanitized lines.
    pub fn write_lines(&mut self, block: &str) {
        for line in block.split('\n') {
            self.writeln(line.trim_end_matches('\r'));
        }
    }

    pub fn flush(&mut self) {
        let _ = self.inner.flush();
    }
}

/// Sanitizes `text` using the CLI's single-line printable rule.
pub fn printable(text: &str) -> String {
    NvidiaAudit::printable(text)
}

/// True when `text` contains no characters that [`printable`] escapes.
pub fn is_printable(text: &str) -> bool {
    NvidiaAudit::is_printable(text)
}

/// True when `ch` is escaped by [`PrintableWriter`].
pub fn escaped(ch: char) -> bool {
    ch == '\r' || ch == '\n' || NvidiaAudit::escaped(ch)
}

/// Convenience writer pair for stdout and stderr during a CLI invocation.
pub struct CliStreams<'a> {
    pub out: PrintableWriter<'a>,
    pub err: PrintableWriter<'a>,
}

impl<'a> CliStreams<'a> {
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        Self {
            out: PrintableWriter::new(out),
            err: PrintableWriter::new(err),
        }
    }

    pub fn flush(&mut self) {
        self.out.flush();
        self.err.flush();
    }
}

/// Reads one line from interactive input, or reports that input is redirected (non-interactive).
pub trait InputReader {
    fn is_redirected(&self) -> bool;
    fn read_line(&mut self) -> io::Result<Option<String>>;
}

/// Standard stdin implementation using `std::io::IsTerminal`.
pub struct StdInput;

impl InputReader for StdInput {
    fn is_redirected(&self) -> bool {
        use std::io::IsTerminal;
        !io::stdin().is_terminal() || !io::stdout().is_terminal()
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut buf = String::new();
        let n = io::stdin().read_line(&mut buf)?;
        if n == 0 { Ok(None) } else { Ok(Some(buf)) }
    }
}

/// Test input reader backed by an in-memory sequence of lines or redirected mode.
pub struct MockInput {
    redirected: bool,
    lines: std::collections::VecDeque<String>,
}

impl MockInput {
    pub fn redirected() -> Self {
        Self {
            redirected: true,
            lines: std::collections::VecDeque::new(),
        }
    }

    pub fn interactive(lines: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            redirected: false,
            lines: lines.into_iter().map(Into::into).collect(),
        }
    }
}

impl InputReader for MockInput {
    fn is_redirected(&self) -> bool {
        self.redirected
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        Ok(self.lines.pop_front())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_controls_newlines_tabs_format_and_separators() {
        let mut buf = Vec::new();
        {
            let mut w = PrintableWriter::new(&mut buf);
            w.writeln("hello\r\n\tworld\x1b[31m\u{202E}\u{2028}\u{2029}\u{E0020}");
            w.writeln_empty();
            w.write_str("tail\n");
            w.flush();
        }
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(
            s,
            "hello\\u000D\\u000A\\u0009world\\u001B[31m\\u202E\\u2028\\u2029\\U000E0020\n\ntail\\u000A"
        );
    }

    #[test]
    fn passes_plain_text_unchanged() {
        assert!(is_printable("NVIDIA GeForce RTX 4090 (566.36)"));
        assert!(!is_printable("line1\nline2"));
        assert!(!is_printable("tab\there"));
        assert!(escaped('\r'));
        assert!(escaped('\n'));
        assert!(escaped('\t'));
        assert!(escaped('\u{202E}'));
        assert!(escaped('\u{E0020}'));
        assert!(!escaped('A'));
    }
}
