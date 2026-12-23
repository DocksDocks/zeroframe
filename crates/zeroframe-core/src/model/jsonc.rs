//! Pure-Rust JSONC normalizer matching `ZeroframeJson` (`JsonCommentHandling.Skip` +
//! `AllowTrailingCommas = true`).

use serde::de::DeserializeOwned;

/// Strips UTF-8 BOM, `//` line comments, `/* ... */` block comments, and trailing commas
/// before `]` or `}` while preserving string literals, escape sequences, and line breaks.
pub fn strip_jsonc(input: &str) -> String {
    let trimmed = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let no_comments = strip_comments(trimmed);
    strip_trailing_commas(&no_comments)
}

/// Parses a JSONC string into a strongly typed serde value.
pub fn parse_jsonc<T: DeserializeOwned>(input: &str) -> Result<T, serde_json::Error> {
    let normalized = strip_jsonc(input);
    serde_json::from_str(&normalized)
}

/// Parses a JSONC string into an untyped `serde_json::Value`.
pub fn parse_jsonc_value(input: &str) -> Result<serde_json::Value, serde_json::Error> {
    parse_jsonc(input)
}

fn strip_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            out.push(b);
            if b == b'\\' && i + 1 < len {
                i += 1;
                out.push(bytes[i]);
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if b == b'"' {
            in_string = true;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len {
            let next = bytes[i + 1];
            if next == b'/' {
                i += 2;
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            if next == b'*' {
                i += 2;
                let mut had_newline = false;
                while i < len {
                    if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                        i += 2;
                        break;
                    }
                    if bytes[i] == b'\n' {
                        out.push(b'\n');
                        had_newline = true;
                    }
                    i += 1;
                }
                if !had_newline {
                    out.push(b' ');
                }
                continue;
            }
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8(out).expect("JSONC comment stripping preserves valid UTF-8")
}

fn strip_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            out.push(b);
            if b == b'\\' && i + 1 < len {
                i += 1;
                out.push(bytes[i]);
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if b == b'"' {
            in_string = true;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b',' {
            let mut look = i + 1;
            while look < len && matches!(bytes[look], b' ' | b'\t' | b'\r' | b'\n') {
                look += 1;
            }
            if look < len && matches!(bytes[look], b']' | b'}') {
                i += 1;
                continue;
            }
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8(out).expect("JSONC trailing comma stripping preserves valid UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Deserialize)]
    struct Sample {
        url: String,
        items: Vec<i32>,
        note: String,
    }

    #[test]
    fn strips_comments_and_trailing_commas_while_keeping_strings() {
        let raw = "\u{FEFF}// leading comment\n{\n  \"url\": \"https://example.com//not-a-comment/*still-string*/\",\n  \"items\": [\n    1,\n    2, // inline\n    /* block\n       comment */\n  ],\n  \"note\": \"escaped \\\"quote\\\" and trailing, }\",\n}\n// trailing eof comment";
        let parsed: Sample = parse_jsonc(raw).expect("valid jsonc");
        assert_eq!(
            parsed,
            Sample {
                url: "https://example.com//not-a-comment/*still-string*/".to_string(),
                items: vec![1, 2],
                note: "escaped \"quote\" and trailing, }".to_string(),
            }
        );
    }

    #[test]
    fn handles_escaped_backslash_before_closing_quote() {
        let raw = r#"{ "path": "C:\\Users\\Default\\", "x": 1, }"#;
        let val = parse_jsonc_value(raw).expect("valid jsonc");
        assert_eq!(val["path"], "C:\\Users\\Default\\");
        assert_eq!(val["x"], 1);
    }
}
