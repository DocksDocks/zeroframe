use std::collections::BTreeMap;

use rune::tok::radius;
use rune::{Color, El, InputMode, TextEdit, col, el, row, spacer, text, text_input, text_static};
use zeroframe_core::api::dto::{
    ChecklistCounts, ChecklistGame, ChecklistItem, ChecklistStatus, PortHistory,
};

use crate::components::{
    BtnTone, badge_pill, callout_banner, card_container, checkbox_control, compact_button,
    empty_state, hairline, icon_button, progress_bar_full, segmented_control,
};
use crate::icons::{
    icon_check, icon_checklist, icon_close, icon_refresh, icon_search, icon_shield,
};
use crate::state::{AppState, ChecklistFilter};
use crate::theme::{
    Palette, T_BODY, T_BODY_MEDIUM, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO,
    T_PAGE_TITLE, T_SECTION,
};

const CORE_SECTION_ORDER: &[&str] = &["bios", "monitor", "display", "nvidia", "network"];

fn section_label(section: &str, games: &[ChecklistGame]) -> String {
    match section {
        "bios" => return "BIOS".to_owned(),
        "monitor" => return "Monitor".to_owned(),
        "display" => return "Display".to_owned(),
        "nvidia" => return "NVIDIA".to_owned(),
        "network" => return "Network".to_owned(),
        _ => {}
    }
    if let Some(game) = games.iter().find(|g| g.id == section) {
        return game.name.clone();
    }
    let mut chars = section.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Other".to_owned(),
    }
}

fn section_rank(section: &str, games: &[ChecklistGame]) -> (usize, usize) {
    if let Some(idx) = CORE_SECTION_ORDER.iter().position(|s| *s == section) {
        return (0, idx);
    }
    if let Some(idx) = games.iter().position(|g| g.id == section) {
        return (1, idx);
    }
    (2, 0)
}

fn is_settled(item: &ChecklistItem) -> bool {
    item.done || item.status == ChecklistStatus::Ok
}

fn format_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 16 && trimmed.as_bytes().get(10) == Some(&b'T') {
        let date = &trimmed[..10];
        let time = &trimmed[11..16];
        if trimmed.ends_with('Z') {
            return format!("{date} {time} UTC");
        }
        return format!("{date} {time}");
    }
    trimmed.to_owned()
}

fn plural(count: i32, singular: &str, plural_noun: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural_noun}")
    }
}

fn fallback_counts(items: &[ChecklistItem]) -> ChecklistCounts {
    let mut to_change = 0i32;
    let mut optional = 0i32;
    let mut disputed = 0i32;
    for item in items {
        if item.status != ChecklistStatus::Action {
            continue;
        }
        if item.done {
            disputed += 1;
        } else if item.optional {
            optional += 1;
        } else {
            to_change += 1;
        }
    }
    let total = items.len() as i32;
    ChecklistCounts {
        to_change,
        optional,
        disputed,
        fine: (total - to_change - optional - disputed).max(0),
    }
}

fn matches_filter(item: &ChecklistItem, filter: ChecklistFilter) -> bool {
    match filter {
        ChecklistFilter::All => true,
        ChecklistFilter::Attention => {
            item.status == ChecklistStatus::Action && !item.done && !item.optional
        }
        ChecklistFilter::Done => item.done || item.status == ChecklistStatus::Ok,
        ChecklistFilter::Later => {
            item.optional && item.status == ChecklistStatus::Action && !item.done
        }
    }
}

fn matches_search(item: &ChecklistItem, query_lower: &str, games: &[ChecklistGame]) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let heading = section_label(&item.section, games);
    item.title.to_lowercase().contains(query_lower)
        || item.section.to_lowercase().contains(query_lower)
        || heading.to_lowercase().contains(query_lower)
        || item.id.to_lowercase().contains(query_lower)
        || item
            .detected
            .as_deref()
            .is_some_and(|d| d.to_lowercase().contains(query_lower))
        || item
            .note
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(query_lower))
        || item.why.to_lowercase().contains(query_lower)
}

fn metric_tile(
    key: &'static str,
    label: &'static str,
    count: i32,
    accent: Color,
    p: Palette,
) -> El {
    row()
        .key(key)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.border)
        .child(el().size(8.0, 8.0).radius(4.0).fill(accent).a11y_hidden())
        .child(
            text(count.max(0).to_string())
                .font(T_CARD_TITLE)
                .color(p.text),
        )
        .child(text_static(label).font(T_CAPTION).color(p.text_secondary))
}

fn render_counts_strip(s: &AppState, counts: &ChecklistCounts, p: Palette) -> El {
    let total = s.checklist.len();
    let settled = s.checklist.iter().filter(|i| is_settled(i)).count();
    let marked_done = s.checklist.iter().filter(|i| i.done).count() as i32;
    let frac = if total > 0 {
        settled as f32 / total as f32
    } else {
        0.0
    };
    let pct = (frac * 100.0).round() as u32;

    let mut tiles = row()
        .key("checklist-count-tiles")
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .child(metric_tile(
            "count-ready",
            "Ready",
            counts.fine,
            p.emerald,
            p,
        ))
        .child(metric_tile(
            "count-attention",
            "Attention",
            counts.to_change,
            if counts.to_change > 0 {
                p.amber
            } else {
                p.text_muted
            },
            p,
        ))
        .child(metric_tile("count-done", "Done", marked_done, p.info, p))
        .child(metric_tile(
            "count-later",
            "Later",
            counts.optional,
            p.text_secondary,
            p,
        ));

    if counts.disputed > 0 {
        tiles = tiles.child(metric_tile(
            "count-disputed",
            "Still detected",
            counts.disputed,
            p.amber,
            p,
        ));
    }

    let mut card = card_container("checklist-counts-strip", p);
    if total > 0 {
        card = card.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(12.0)
                        .child(
                            text(format!("{settled} of {total} checks ready"))
                                .font(T_BODY_MEDIUM)
                                .color(p.text),
                        )
                        .child(text(format!("{pct}%")).font(T_MONO).color(p.text_secondary)),
                )
                .child(progress_bar_full(
                    "checklist-progress-bar",
                    frac,
                    if settled == total {
                        p.emerald
                    } else {
                        p.accent
                    },
                    p,
                )),
        );
    }
    card.child(tiles)
}

fn render_port_history_card(history: &PortHistory, p: Palette) -> El {
    let clean = history.month_count == 0;
    let badge = if clean {
        badge_pill("No recent events", p.emerald, p.emerald.alpha(0.14), p)
    } else {
        badge_pill(
            format!(
                "{} in 30 days",
                plural(history.month_count, "event", "events")
            ),
            p.amber,
            p.amber.alpha(0.14),
            p,
        )
    };

    let mut card = card_container("checklist-port-history-card", p).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(10.0)
            .flex_wrap()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(icon_shield(if clean { p.emerald } else { p.amber }, 15.0))
                    .child(
                        text_static("Port exhaustion history")
                            .font(T_CARD_TITLE)
                            .color(p.text),
                    ),
            )
            .child(badge),
    );

    if clean {
        card = card.child(
            text_static("No TCP/UDP port exhaustion events found in the Windows event log over the last 30 days.")
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    } else {
        let mut metrics = row()
            .w_full()
            .gap(14.0)
            .flex_wrap()
            .child(
                text(format!(
                    "{} in the last 7 days",
                    plural(history.recent_count, "event", "events")
                ))
                .font(T_CAPTION)
                .color(p.text),
            )
            .child(
                text(format!(
                    "{} in the last 30 days",
                    plural(history.month_count, "event", "events")
                ))
                .font(T_CAPTION)
                .color(p.text_secondary),
            );
        if let Some(ref latest) = history.latest {
            metrics = metrics.child(
                text(format!("Latest: {}", format_timestamp(latest)))
                    .font(T_MONO)
                    .color(p.text_muted),
            );
        }
        card = card.child(metrics);
    }

    card
}

fn render_item_status_badge(item: &ChecklistItem, p: Palette) -> El {
    if item.done && item.status == ChecklistStatus::Action {
        badge_pill("Still detected", p.amber, p.amber.alpha(0.14), p)
    } else if item.done {
        badge_pill("Done", p.emerald, p.emerald.alpha(0.14), p)
    } else if item.status == ChecklistStatus::Ok {
        badge_pill("Ready", p.emerald, p.emerald.alpha(0.14), p)
    } else if item.optional {
        badge_pill("Later", p.text_secondary, p.control_bg, p)
    } else {
        badge_pill("Attention", p.amber, p.amber.alpha(0.14), p)
    }
}

fn render_checklist_row(item: &ChecklistItem, can_mark: bool, p: Palette, narrow: bool) -> El {
    let item_for_details = item.clone();
    let item_id_for_done = item.id.clone();
    let next_done = !item.done;

    let leading_control = if item.status != ChecklistStatus::Ok || item.done {
        checkbox_control(
            format!("chk-checklist-{}", item.id),
            "Done",
            item.done,
            can_mark,
            p,
            move |s, _| s.set_checklist_done(&item_id_for_done, next_done),
        )
    } else {
        row()
            .h(28.0)
            .px(4.0)
            .gap(6.0)
            .center_y()
            .a11y_hidden()
            .child(
                row()
                    .size(18.0, 18.0)
                    .center()
                    .radius(5.0)
                    .fill(p.emerald.alpha(0.16))
                    .border(p.hair, p.emerald.alpha(0.35))
                    .child(icon_check(p.emerald, 12.0)),
            )
            .child(text_static("OK").font(T_MICRO).color(p.emerald))
    };

    let mut detail_parts = Vec::new();
    if let Some(ref det) = item.detected
        && !det.trim().is_empty()
    {
        detail_parts.push(det.trim());
    }
    if let Some(ref note) = item.note
        && !note.trim().is_empty()
    {
        detail_parts.push(note.trim());
    }
    let detail_text = if !detail_parts.is_empty() {
        detail_parts.join(" · ")
    } else {
        item.why.clone()
    };

    let mut badges = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(render_item_status_badge(item, p));

    if item.tweak.is_some() {
        badges = badges.child(badge_pill(
            "Zeroframe can set",
            p.info,
            p.info.alpha(0.14),
            p,
        ));
    }

    let copy = col()
        .grow(1.0)
        .shrink()
        .gap(3.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(item.title.as_str())
                        .font(T_BODY_MEDIUM)
                        .color(p.text)
                        .shrink()
                        .wrap(),
                )
                .child(badges),
        )
        .child(
            text(detail_text)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    let details_btn = compact_button(
        format!("btn-checklist-details-{}", item.id),
        "Details",
        BtnTone::Subtle,
        p,
        true,
        move |s, _| s.open_checklist_details(item_for_details.clone()),
    );

    if narrow {
        col()
            .key(format!("checklist-row-{}", item.id))
            .w_full()
            .py(10.0)
            .gap(8.0)
            .child(copy)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(leading_control)
                    .child(details_btn),
            )
    } else {
        row()
            .key(format!("checklist-row-{}", item.id))
            .w_full()
            .py(10.0)
            .gap(12.0)
            .center_y()
            .child(copy)
            .child(leading_control)
            .child(details_btn)
    }
}

/// Renders the Checklist screen with deterministic category grouping, live counts,
/// search + filter controls, optional port-exhaustion history, and manual done toggles.
pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    let narrow = window_w < 780.0;
    let can_mark = s.elevated && s.checklist_can_mark && !s.is_change_busy();
    let counts = s
        .checklist_counts
        .clone()
        .unwrap_or_else(|| fallback_counts(&s.checklist));

    let subtitle = {
        let mut parts = Vec::new();
        if let Some(ref taken) = s.checklist_taken {
            parts.push(format!("Checked {}", format_timestamp(taken)));
        } else {
            parts.push(
                "Manual BIOS, display, driver, and game checks that Zeroframe verifies.".to_owned(),
            );
        }
        for game in &s.checklist_games {
            parts.push(format!("{} ({})", game.name, game.account));
        }
        parts.join(" · ")
    };

    let refresh_btn = row()
        .key("btn-refresh-checklist")
        .role("button")
        .label("Refresh checklist")
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(radius::MD)
        .fill(p.control_bg)
        .border(p.hair, p.border_strong)
        .focusable(true)
        .hover(p.hover)
        .press(p.press)
        .on_press(|s: &mut AppState| s.refresh_checklist())
        .child(icon_refresh(p.text_secondary, 13.0))
        .child(
            text_static("Refresh checklist")
                .font(T_LABEL)
                .color(p.text)
                .a11y_hidden(),
        );

    let header = row()
        .key("checklist-header")
        .w_full()
        .gap(12.0)
        .items_start()
        .justify_between()
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(4.0)
                .child(text_static("Checklist").font(T_PAGE_TITLE).color(p.text))
                .child(
                    text(subtitle)
                        .font(T_BODY)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(refresh_btn);

    let raw_query = if !s.checklist_search.text.is_empty() {
        s.checklist_search.text.as_str()
    } else {
        s.checklist_search_text.as_str()
    };
    let query_lower = raw_query.trim().to_lowercase();

    let mut search_box = row()
        .key("checklist-search-wrap")
        .grow(1.0)
        .shrink()
        .min_w(200.0)
        .h(34.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(radius::MD)
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .child(icon_search(p.text_muted, 14.0))
        .child(
            text_input(&s.checklist_search, T_BODY)
                .key("input-checklist-search")
                .label("Search checklist")
                .single_line()
                .input_mode(InputMode::Search)
                .placeholder("Search checks by title, section, or value…", p.text_muted)
                .color(p.text)
                .caret(p.accent, p.accent.alpha(0.25))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.checklist_search)
                .on_input_change(|s: &mut AppState, _| {
                    s.checklist_search_text = s.checklist_search.text.clone();
                }),
        );

    if !raw_query.is_empty() {
        search_box = search_box.child(icon_button(
            "btn-clear-checklist-search",
            "Clear checklist search",
            icon_close(p.text_muted, 12.0),
            false,
            None,
            p,
            true,
            |s, _| {
                s.checklist_search = TextEdit::default();
                s.checklist_search_text.clear();
            },
        ));
    }

    let filter_seg = segmented_control(
        "seg-checklist-filter",
        &[
            (
                "filter-checklist-all",
                "All",
                s.checklist_filter == ChecklistFilter::All,
            ),
            (
                "filter-checklist-attention",
                "Attention",
                s.checklist_filter == ChecklistFilter::Attention,
            ),
            (
                "filter-checklist-done",
                "Done",
                s.checklist_filter == ChecklistFilter::Done,
            ),
            (
                "filter-checklist-later",
                "Later",
                s.checklist_filter == ChecklistFilter::Later,
            ),
        ],
        p,
        |s, idx| {
            s.checklist_filter = match idx {
                0 => ChecklistFilter::All,
                1 => ChecklistFilter::Attention,
                2 => ChecklistFilter::Done,
                _ => ChecklistFilter::Later,
            };
        },
    );

    let toolbar = if window_w < 860.0 {
        col()
            .key("checklist-toolbar")
            .w_full()
            .gap(10.0)
            .child(search_box.w_full())
            .child(row().w_full().child(filter_seg).child(spacer()))
    } else {
        row()
            .key("checklist-toolbar")
            .w_full()
            .gap(12.0)
            .center_y()
            .child(search_box)
            .child(filter_seg)
    };

    let mut page = col()
        .key("screen-checklist")
        .w_full()
        .gap(14.0)
        .child(header)
        .child(render_counts_strip(s, &counts, p))
        .child(toolbar);

    if !s.checklist.is_empty() && s.is_change_busy() {
        page = page.child(callout_banner(
            "checklist-busy-notice",
            BtnTone::Amber,
            "Changes are running",
            "Manual checklist marks unlock as soon as the active apply or undo finishes.",
            p,
            None,
        ));
    } else if !s.checklist.is_empty() && s.elevated && !s.checklist_can_mark {
        page = page.child(callout_banner(
            "checklist-readonly-notice",
            BtnTone::Neutral,
            "Checklist marks unavailable",
            "Zeroframe cannot save checklist marks in the current session.",
            p,
            None,
        ));
    }

    // Group items deterministically by section without re-sorting when `done` flips,
    // so toggling a row's checkbox never jumps it away from under the pointer.
    let mut section_totals: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for item in &s.checklist {
        let entry = section_totals
            .entry(item.section.as_str())
            .or_insert((0, 0));
        entry.1 += 1;
        if is_settled(item) {
            entry.0 += 1;
        }
    }

    let mut grouped: BTreeMap<(usize, usize, &str), Vec<&ChecklistItem>> = BTreeMap::new();
    for item in &s.checklist {
        if matches_filter(item, s.checklist_filter)
            && matches_search(item, &query_lower, &s.checklist_games)
        {
            let (tier_rank, sub_rank) = section_rank(&item.section, &s.checklist_games);
            grouped
                .entry((tier_rank, sub_rank, item.section.as_str()))
                .or_default()
                .push(item);
        }
    }

    if s.checklist.is_empty() {
        page = page.child(empty_state(
            "checklist-empty",
            icon_checklist(p.text_muted, 20.0),
            "No checklist items yet",
            "Refresh the checklist to inspect BIOS, display, driver, and game settings on this PC.",
            p,
            Some(compact_button(
                "btn-checklist-empty-refresh",
                "Refresh checklist",
                BtnTone::Accent,
                p,
                true,
                |s, _| s.refresh_checklist(),
            )),
        ));
    } else if grouped.is_empty() {
        page = page.child(empty_state(
            "checklist-no-matches",
            icon_search(p.text_muted, 20.0),
            "No matching checks",
            "No checklist items match the current filter and search text.",
            p,
            Some(compact_button(
                "btn-checklist-reset-filters",
                "Reset filters",
                BtnTone::Neutral,
                p,
                true,
                |s, _| {
                    s.checklist_filter = ChecklistFilter::All;
                    s.checklist_search = TextEdit::default();
                    s.checklist_search_text.clear();
                },
            )),
        ));
    } else {
        let mut sections_col = col().key("checklist-sections").w_full().gap(12.0);
        for ((_, _, section_id), items) in grouped {
            let heading = section_label(section_id, &s.checklist_games);
            let (sec_ready, sec_total) = section_totals.get(section_id).copied().unwrap_or((0, 0));

            let mut card = card_container(format!("checklist-section-{section_id}"), p).child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(text(heading).font(T_SECTION).color(p.text))
                    .child(badge_pill(
                        format!("{sec_ready} of {sec_total} ready"),
                        if sec_ready == sec_total && sec_total > 0 {
                            p.emerald
                        } else {
                            p.text_secondary
                        },
                        if sec_ready == sec_total && sec_total > 0 {
                            p.emerald.alpha(0.14)
                        } else {
                            p.well
                        },
                        p,
                    )),
            );

            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    card = card.child(el().w_full().h(p.hair).fill(p.border).a11y_hidden());
                } else {
                    card = card.child(hairline("section-head-div", p));
                }
                card = card.child(render_checklist_row(item, can_mark, p, narrow));
            }

            sections_col = sections_col.child(card);
        }
        page = page.child(sections_col);
    }

    if let Some(ref port_history) = s.port_history {
        page = page.child(render_port_history_card(port_history, p));
    }

    page
}
