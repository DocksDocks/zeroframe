//! Self-contained HTML checklist renderer (no scripts, no external files, light/dark CSS).
//! Faithful Rust port of `Zeroframe.Core/Checklist/ChecklistHtml.cs`.

use crate::checklist::{
    ChecklistCounts, ChecklistGame, ChecklistItem, ChecklistReport, ChecklistStatus, PortHistory,
};
use crate::model::{Duration, UtcTime};
use std::fmt::Write as _;

/// Renders a [`ChecklistReport`] into a single self-contained HTML page.
pub struct ChecklistHtml;

impl ChecklistHtml {
    pub fn render(report: &ChecklistReport, machine: &str) -> String {
        let mut html = String::with_capacity(8192);
        let taken = format_local_hm(report.taken, report.taken_offset_minutes);
        let mut accounts = String::new();
        for g in &report.games {
            let _ = write!(
                accounts,
                " \u{00B7} {} account {}",
                encode(&g.name),
                encode(&g.account)
            );
        }

        let _ = write!(
            html,
            "<!doctype html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>Zeroframe checklist</title>\n\
<style>\n\
{STYLE}\n\
</style>\n\
</head>\n\
<body>\n\
<main>\n\
<header>\n\
<h1>Checklist for {}</h1>\n\
<p class=\"meta\">Checked {taken}{accounts}</p>\n\
</header>\n",
            encode(machine)
        );

        if report.items.is_empty() {
            html.push_str("<p>No supported checks returned a result.</p>\n");
        } else {
            append_task_summary(&mut html, &report.counts());
            // Group by section in first-seen order (matching LINQ GroupBy).
            let mut section_order: Vec<&str> = Vec::new();
            for item in &report.items {
                if !section_order.contains(&item.section.as_str()) {
                    section_order.push(&item.section);
                }
            }
            for section in section_order {
                let id = encode(section);
                let heading = encode(&Self::section_title(section, &report.games));
                let _ = write!(
                    html,
                    "<section aria-labelledby=\"s-{id}\">\n\
<h2 id=\"s-{id}\">{heading}</h2>\n"
                );
                for item in report.items.iter().filter(|i| i.section == section) {
                    append_item(&mut html, item);
                }
                html.push_str("</section>\n");
            }
        }

        append_port_history(&mut html, report.port_history.as_ref());
        html.push_str("</main>\n</body>\n</html>\n");
        html
    }

    /// A section's heading: a core section's name, the game's name from `games`, or else the id capitalized.
    pub fn section_title(section: &str, games: &[ChecklistGame]) -> String {
        match section {
            "bios" => return "BIOS".to_string(),
            "monitor" => return "Monitor".to_string(),
            "nvidia" => return "NVIDIA".to_string(),
            "network" => return "Network".to_string(),
            _ => {}
        }
        if let Some(game) = games.iter().find(|g| g.id == section) {
            return game.name.clone();
        }
        let mut chars = section.chars();
        match chars.next() {
            None => String::new(),
            Some(first) => {
                let mut out = String::with_capacity(section.len());
                for c in first.to_uppercase() {
                    out.push(c);
                }
                out.push_str(chars.as_str());
                out
            }
        }
    }
}

fn append_task_summary(html: &mut String, counts: &ChecklistCounts) {
    let _ = write!(
        html,
        "<ul class=\"summary\">\n<li><strong>{}</strong> to change</li>\n",
        counts.to_change
    );
    if counts.optional > 0 {
        let _ = writeln!(
            html,
            "<li><strong>{}</strong> optional to change</li>",
            counts.optional
        );
    }
    if counts.disputed > 0 {
        let _ = writeln!(
            html,
            "<li><strong>{}</strong> marked done, but the check still found a value to change</li>",
            counts.disputed
        );
    }
    let _ = write!(
        html,
        "<li><strong>{}</strong> fine or done</li>\n\
</ul>\n\
<p class=\"meta\">Zeroframe read these without changing anything. Record a completed change with <code>zeroframe checklist --done &lt;id&gt;</code>.</p>\n",
        counts.fine
    );
}

fn append_port_history(html: &mut String, history: Option<&PortHistory>) {
    html.push_str(
        "<section aria-labelledby=\"s-port-history\">\n\
<h2 id=\"s-port-history\">Local network history</h2>\n",
    );
    match history {
        None => {
            html.push_str(
                "<p>Port exhaustion history is unavailable: Zeroframe couldn't read the Windows System log.</p>\n",
            );
        }
        Some(h) => {
            let _ = write!(
                html,
                "<p>Port exhaustion events in the Windows System log. Past events alone do not establish a current fault.</p>\n\
<ul>\n\
<li>Last 7 days: {}</li>\n\
<li>Last 30 days: {}</li>\n\
</ul>\n",
                h.recent_count, h.month_count
            );
            if let Some(latest) = h.latest {
                let iso_time = latest.to_iso8601_o();
                let timestamp = format_utc_ymdhms(latest);
                let _ = writeln!(
                    html,
                    "<p>Latest event: <time datetime=\"{iso_time}\">{timestamp}</time></p>"
                );
            } else {
                html.push_str(
                    "<p>No port exhaustion events were recorded in the last 30 days.</p>\n",
                );
            }
        }
    }
    html.push_str("</section>\n");
}

fn append_item(html: &mut String, item: &ChecklistItem) {
    let needs_change = item.status == ChecklistStatus::Action;
    let (badge, kind) = if needs_change {
        (if item.done { "Done?" } else { "Change" }, "action")
    } else {
        (if item.done { "Done" } else { "OK" }, "ok")
    };
    let open = if needs_change { " open" } else { "" };
    let optional = if item.optional {
        " <span class=\"tag\">optional</span>"
    } else {
        ""
    };
    let set_by = if item.tweak.is_some() {
        " <span class=\"tag\">Zeroframe can set this</span>"
    } else {
        ""
    };
    let detected = match &item.detected {
        Some(value) => format!("<span class=\"detected\">{}</span>", encode(value)),
        None => String::new(),
    };

    let _ = write!(
        html,
        "<details class=\"item {kind}\"{open}>\n\
<summary><span class=\"badge {kind}\">{badge}</span><span class=\"title\">{}{optional}{set_by}</span>{detected}</summary>\n\
<div class=\"body\">\n",
        encode(&item.title)
    );
    if item.done && needs_change {
        html.push_str(
            "<p class=\"note\">Marked done, but the check still found the value above.</p>\n",
        );
    }
    if let Some(note) = &item.note {
        let _ = writeln!(html, "<p class=\"note\">{}</p>", encode(note));
    }
    if !item.why.is_empty() {
        let _ = writeln!(html, "<p>{}</p>", encode(&item.why));
    }
    if !item.steps.is_empty() {
        html.push_str("<ol>\n");
        for step in &item.steps {
            let _ = writeln!(html, "<li>{}</li>", encode(step));
        }
        html.push_str("</ol>\n");
    }
    if !item.sources.is_empty() {
        html.push_str("<ul class=\"sources\">\n");
        for source in &item.sources {
            let _ = writeln!(
                html,
                "<li><a href=\"{}\" rel=\"noreferrer\">{}</a></li>",
                encode(&source.url),
                encode(&source.label)
            );
        }
        html.push_str("</ul>\n");
    }
    let _ = write!(
        html,
        "<p class=\"meta\"><code>{}</code></p>\n</div>\n</details>\n",
        encode(&item.id)
    );
}

fn format_local_hm(utc: UtcTime, offset_minutes: i32) -> String {
    let shifted = if offset_minutes >= 0 {
        utc + Duration::from_secs((offset_minutes as u64) * 60)
    } else {
        utc - Duration::from_secs(offset_minutes.unsigned_abs() as u64 * 60)
    };
    let (y, mo, d, h, mi, _, _) = shifted.to_ymdhms_nanos();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

fn format_utc_ymdhms(utc: UtcTime) -> String {
    let (y, mo, d, h, mi, s, _) = utc.to_ymdhms_nanos();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

/// HTML entity encoding matching `WebUtility.HtmlEncode` for HTML5 UTF-8 text and attributes.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

const STYLE: &str = r#":root {
  color-scheme: light dark;
  --bg: #faf9f5; --surface: #ffffff; --border: #e6e3d8; --text: #1f1e1c; --muted: #6b6963;
  --ok-bg: #e5f1e3; --ok-fg: #24642d; --action-bg: #fbeadb; --action-fg: #94450d;
  --link: #a5482a;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #1f1e1d; --surface: #272624; --border: #3b3a37; --text: #f3f1ea; --muted: #a9a79f;
    --ok-bg: #203524; --ok-fg: #8ecf98; --action-bg: #3f2b1b; --action-fg: #f2b47c;
    --link: #e7997a;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--text); font: 15px/1.5 system-ui, "Segoe UI", sans-serif; }
main { max-width: 880px; margin: 0 auto; padding: 32px 16px 64px; }
h1 { font-size: 24px; font-weight: 600; margin: 0 0 4px; }
h2 { font-size: 13px; font-weight: 600; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); margin: 32px 0 8px; }
.meta { color: var(--muted); font-size: 13px; margin: 4px 0; }
.summary { display: flex; flex-wrap: wrap; gap: 8px 24px; list-style: none; padding: 0; margin: 16px 0 8px; }
.summary strong { font-size: 20px; font-weight: 600; margin-right: 4px; }
details { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; margin: 6px 0; }
summary { display: grid; grid-template-columns: auto 1fr auto; gap: 2px 12px; align-items: baseline; padding: 10px 14px; cursor: pointer; list-style: none; }
summary::-webkit-details-marker { display: none; }
summary::after { content: "›"; grid-column: 3; grid-row: 1 / span 2; align-self: center; color: var(--muted); font-size: 18px; transition: transform .15s; }
details[open] > summary::after { transform: rotate(90deg); }
@media (prefers-reduced-motion: reduce) { summary::after { transition: none; } }
summary:focus-visible { outline: 2px solid var(--link); outline-offset: 2px; border-radius: 8px; }
.title { font-weight: 500; }
.detected { grid-column: 2; color: var(--muted); font-size: 13px; overflow-wrap: anywhere; }
.badge { grid-row: span 2; font-size: 12px; font-weight: 600; padding: 2px 8px; border-radius: 999px; min-width: 64px; text-align: center; }
.badge.ok { background: var(--ok-bg); color: var(--ok-fg); }
.badge.action { background: var(--action-bg); color: var(--action-fg); }
.tag { font-size: 12px; font-weight: 400; color: var(--muted); border: 1px solid var(--border); border-radius: 4px; padding: 0 4px; margin-left: 4px; }
.body { padding: 0 14px 12px 14px; border-top: 1px solid var(--border); overflow-wrap: anywhere; }
.body p, .body ol, .body ul { margin: 10px 0; }
.body ol { padding-left: 20px; }
.note { font-weight: 500; }
.sources { list-style: none; padding: 0; font-size: 13px; }
a { color: var(--link); overflow-wrap: anywhere; }
code { font: 12px ui-monospace, Consolas, monospace; }
/* Printed, every item shows its steps: closed ones too, where the browser supports ::details-content. */
@media print {
  details::details-content { content-visibility: visible; }
  summary::after { content: none; }
  details { break-inside: avoid; }
}"#;
