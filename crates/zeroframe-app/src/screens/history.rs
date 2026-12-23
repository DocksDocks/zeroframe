use rune::tok::radius;
use rune::{Color, El, col, el, hex, row, text, text_static};
use zeroframe_core::api::dto::{HistoryBatch, HistoryStatus, HistoryTweak};

use crate::components::{
    BtnTone, badge_pill, callout_banner, card_container, compact_button, empty_state, hairline,
    undo_outcome_notices,
};
use crate::icons::{
    icon_alert, icon_chevron_down, icon_chevron_right, icon_history, icon_refresh, icon_shield,
    icon_undo,
};
use crate::state::AppState;
use crate::theme::{
    Palette, T_BODY, T_BODY_MEDIUM, T_CAPTION, T_LABEL, T_MONO, T_PAGE_TITLE, T_ROW,
};

const PREVIEW_TWEAK_LIMIT: usize = 3;

fn plural(count: i32, singular: &str, plural_noun: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural_noun}")
    }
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

fn history_status_badge(status: HistoryStatus, p: Palette) -> El {
    match status {
        HistoryStatus::Applied => badge_pill("Applied", p.emerald, p.emerald.alpha(0.14), p),
        HistoryStatus::Partial => badge_pill("Partly in effect", p.amber, p.amber.alpha(0.14), p),
        HistoryStatus::Reverted => badge_pill("Undone", p.text_muted, p.control_bg, p),
    }
}

fn tweak_status_badge(tweak: &HistoryTweak, p: Palette) -> El {
    if tweak.undo_failed > 0 {
        badge_pill("Undo failed", p.crimson, p.crimson.alpha(0.14), p)
    } else if tweak.in_effect == 0 && tweak.kept > 0 {
        badge_pill("Kept installed", p.info, p.info.alpha(0.14), p)
    } else if tweak.in_effect == 0 {
        badge_pill("Undone", p.text_muted, p.control_bg, p)
    } else if tweak.in_effect < tweak.changes {
        badge_pill("Partial", p.amber, p.amber.alpha(0.14), p)
    } else {
        badge_pill("In effect", p.emerald, p.emerald.alpha(0.14), p)
    }
}

fn tweak_detail_caption(tweak: &HistoryTweak) -> String {
    let base = plural(tweak.changes, "change", "changes");
    let mut parts = vec![base];
    if tweak.undo_failed > 0 {
        parts.push(format!(
            "{} couldn't be restored",
            plural(tweak.undo_failed, "change", "changes")
        ));
    } else if tweak.stays_on_undo {
        parts.push("stays installed on undo".to_owned());
    } else if tweak.in_effect == 0 && tweak.kept > 0 {
        parts.push("kept installed".to_owned());
    } else if tweak.in_effect == 0 {
        parts.push("undone".to_owned());
    } else if tweak.in_effect < tweak.changes {
        parts.push(format!("{} still in effect", tweak.in_effect));
    }
    if !tweak.undo_with.is_empty() {
        parts.push(format!(
            "also undoes {} dependent {}",
            tweak.undo_with.len(),
            if tweak.undo_with.len() == 1 {
                "tweak"
            } else {
                "tweaks"
            }
        ));
    }
    parts.join(" · ")
}

fn render_batch_tweaks(batch: &HistoryBatch, can_mutate: bool, p: Palette, narrow: bool) -> El {
    let mut list = col()
        .key(format!("history-batch-tweaks-{}", batch.id))
        .w_full()
        .gap(0.0)
        .child(hairline("batch-tweaks-div", p));

    for (idx, tweak) in batch.tweaks.iter().enumerate() {
        if idx > 0 {
            list = list.child(el().w_full().h(p.hair).fill(p.border).a11y_hidden());
        }

        let revertable = batch.readable && batch.last_entry.is_some() && tweak.in_effect > 0;
        let batch_id = batch.id.clone();
        let tweak_id = tweak.id.clone();

        let copy = col()
            .grow(1.0)
            .shrink()
            .gap(2.0)
            .child(
                text(tweak.title.as_str())
                    .font(T_ROW)
                    .color(p.text)
                    .w_full()
                    .wrap(),
            )
            .child(
                text(tweak_detail_caption(tweak))
                    .font(T_CAPTION)
                    .color(p.text_muted)
                    .w_full()
                    .wrap(),
            );

        let mut trailing = row()
            .gap(8.0)
            .center_y()
            .child(tweak_status_badge(tweak, p));

        if revertable {
            trailing = trailing.child(compact_button(
                format!("btn-undo-tweak-{}-{}", batch.id, tweak.id),
                "Undo",
                BtnTone::Subtle,
                p,
                can_mutate,
                move |s, _| s.open_undo_single_tweak(&batch_id, &tweak_id),
            ));
        }

        let item_row = if narrow {
            col()
                .key(format!("history-tweak-{}-{}", batch.id, tweak.id))
                .w_full()
                .py(9.0)
                .gap(6.0)
                .child(copy)
                .child(trailing)
        } else {
            row()
                .key(format!("history-tweak-{}-{}", batch.id, tweak.id))
                .w_full()
                .py(9.0)
                .gap(10.0)
                .center_y()
                .child(copy)
                .child(trailing)
        };

        list = list.child(item_row);
    }

    list
}

fn render_batch_card(
    s: &AppState,
    batch: &HistoryBatch,
    is_last: bool,
    p: Palette,
    narrow: bool,
) -> El {
    let expanded = s.expanded_batches.contains(&batch.id);
    let busy = s.is_change_busy();
    let can_mutate = s.elevated && !busy;
    let can_undo_batch = batch.readable && batch.last_entry.is_some() && batch.in_effect > 0;
    let reverted = batch.status == HistoryStatus::Reverted;

    let dot_fill = if reverted { p.bg } else { p.accent };
    let dot_border = if reverted { p.border_strong } else { p.accent };

    let mut rail = col().w(18.0).items_center().pt(18.0).a11y_hidden().child(
        el().size(10.0, 10.0)
            .radius(5.0)
            .fill(dot_fill)
            .border(2.0, dot_border),
    );
    if !is_last {
        rail = rail.child(el().w(p.hair.max(1.0)).grow(1.0).mt(4.0).fill(p.border));
    }

    let mut badges = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(history_status_badge(batch.status, p))
        .child(badge_pill(
            if batch.readable && !batch.tweaks.is_empty() {
                format!(
                    "{} · {}",
                    plural(batch.tweaks.len() as i32, "tweak", "tweaks"),
                    plural(batch.changes, "change", "changes")
                )
            } else {
                plural(batch.changes, "change", "changes")
            },
            p.text_secondary,
            p.well,
            p,
        ));

    if batch.restore_point {
        badges = badges.child(badge_pill(
            "Restore point",
            p.emerald,
            p.emerald.alpha(0.12),
            p,
        ));
    }
    if !batch.readable {
        badges = badges.child(badge_pill("Other version", p.amber, p.amber.alpha(0.14), p));
    }

    let title_meta = col()
        .grow(1.0)
        .shrink()
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(format_timestamp(&batch.applied_at))
                        .font(T_BODY_MEDIUM)
                        .color(p.text),
                )
                .child(text(batch.id.as_str()).font(T_MONO).color(p.text_muted)),
        )
        .child(badges);

    let mut actions = row().gap(8.0).center_y().flex_wrap();
    if batch.readable && !batch.tweaks.is_empty() {
        let batch_id_toggle = batch.id.clone();
        let toggle_label = if expanded {
            format!(
                "Hide {}",
                plural(batch.tweaks.len() as i32, "tweak", "tweaks")
            )
        } else {
            format!(
                "Show {}",
                plural(batch.tweaks.len() as i32, "tweak", "tweaks")
            )
        };
        actions = actions.child(
            row()
                .key(format!("btn-toggle-batch-{}", batch.id))
                .role("button")
                .label(toggle_label.clone())
                .h(30.0)
                .px(10.0)
                .gap(5.0)
                .center_y()
                .radius(radius::MD)
                .fill(p.well)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(move |s: &mut AppState| s.toggle_batch_expanded(&batch_id_toggle))
                .child(if expanded {
                    icon_chevron_down(p.text_secondary, 13.0)
                } else {
                    icon_chevron_right(p.text_secondary, 13.0)
                })
                .child(
                    text(toggle_label)
                        .font(T_LABEL)
                        .color(p.text_secondary)
                        .a11y_hidden(),
                ),
        );
    }

    if can_undo_batch {
        let batch_id_undo = batch.id.clone();
        actions = actions.child(compact_button(
            format!("btn-undo-batch-{}", batch.id),
            "Undo batch",
            BtnTone::Neutral,
            p,
            can_mutate,
            move |s, _| s.open_undo_batch(&batch_id_undo),
        ));
    }

    let card_header = if narrow {
        col().w_full().gap(10.0).child(title_meta).child(actions)
    } else {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .justify_between()
            .child(title_meta)
            .child(actions)
    };

    let mut card = card_container(format!("history-batch-{}", batch.id), p).child(card_header);

    if batch.readable {
        if !batch.tweaks.is_empty() {
            let preview_titles: Vec<&str> = batch
                .tweaks
                .iter()
                .take(PREVIEW_TWEAK_LIMIT)
                .map(|t| t.title.as_str())
                .collect();
            let extra = batch.tweaks.len().saturating_sub(PREVIEW_TWEAK_LIMIT);
            let summary = if extra > 0 {
                format!("{}, +{extra} more", preview_titles.join(", "))
            } else {
                preview_titles.join(", ")
            };
            card = card.child(
                text(summary)
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
            );
        }
    } else {
        let note = if batch.in_effect > 0 {
            "Another Zeroframe version wrote this batch, so it can't be undone automatically here. Use that version or the Windows restore point."
        } else {
            "Written by another Zeroframe version."
        };
        card = card.child(
            text_static(note)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    }

    if can_undo_batch && batch.undo_failed > 0 {
        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .items_start()
                .child(el().pt(2.0).child(icon_alert(p.amber, 13.0)))
                .child(
                    text(format!(
                        "{} couldn't be restored. Undo again to retry.",
                        plural(batch.undo_failed, "change", "changes")
                    ))
                    .font(T_CAPTION)
                    .color(p.amber)
                    .grow(1.0)
                    .shrink()
                    .w_full()
                    .wrap(),
                ),
        );
    }

    let stays: Vec<&str> = batch
        .tweaks
        .iter()
        .filter(|t| t.stays_on_undo && t.in_effect > 0)
        .map(|t| t.title.as_str())
        .collect();
    if can_undo_batch && !stays.is_empty() {
        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .items_start()
                .child(el().pt(2.0).child(icon_shield(p.emerald, 13.0)))
                .child(
                    text(format!("Undo leaves {} installed.", stays.join(", ")))
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .grow(1.0)
                        .shrink()
                        .w_full()
                        .wrap(),
                ),
        );
    }

    if let Some(ref folder) = batch.backup_folder {
        card = card.child(
            text(format!("Registry backup: {folder}"))
                .font(T_MONO)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    if expanded && batch.readable && !batch.tweaks.is_empty() {
        card = card.child(render_batch_tweaks(batch, can_mutate, p, narrow));
    }

    row()
        .key(format!("history-entry-{}", batch.id))
        .w_full()
        .gap(12.0)
        .items_stretch()
        .child(rail)
        .child(col().grow(1.0).shrink().child(card))
}

/// Renders the History screen with chronological applied batches, snapshot-backed undo,
/// per-tweak expand/collapse rows, and undo outcome notices.
pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    let narrow = window_w < 780.0;
    let busy = s.is_change_busy();
    let has_revertable_batches = s
        .history
        .iter()
        .any(|b| b.in_effect > 0 && b.readable && b.last_entry.is_some());
    let can_undo_all = s.elevated && has_revertable_batches && !busy;

    let refresh_btn = row()
        .key("btn-refresh-history")
        .role("button")
        .label("Refresh")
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
        .on_press(|s: &mut AppState| s.refresh_history())
        .child(icon_refresh(p.text_secondary, 13.0))
        .child(
            text_static("Refresh")
                .font(T_LABEL)
                .color(p.text)
                .a11y_hidden(),
        );

    let undo_all_btn = {
        let danger_bg = if p.bg.r < 0.5 {
            hex("#B91C1C").unwrap_or(p.crimson)
        } else {
            p.crimson
        };
        let mut btn = row()
            .key("btn-undo-all")
            .role("button")
            .label("Undo all")
            .h(32.0)
            .px(12.0)
            .gap(6.0)
            .center_y()
            .radius(radius::MD)
            .fill(if can_undo_all {
                danger_bg
            } else {
                danger_bg.alpha(0.35)
            })
            .border(
                p.hair,
                if can_undo_all {
                    danger_bg
                } else {
                    danger_bg.alpha(0.35)
                },
            );
        if can_undo_all {
            btn = btn
                .focusable(true)
                .hover(Color::WHITE.alpha(0.10))
                .press(Color::BLACK.alpha(0.14))
                .on_press(|s: &mut AppState| s.open_undo_all());
        }
        btn.child(icon_undo(
            if can_undo_all {
                Color::WHITE
            } else {
                Color::WHITE.alpha(0.55)
            },
            13.0,
        ))
        .child(
            text_static("Undo all")
                .font(T_LABEL)
                .color(if can_undo_all {
                    Color::WHITE
                } else {
                    Color::WHITE.alpha(0.55)
                })
                .a11y_hidden(),
        )
    };

    let header = row()
        .key("history-header")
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
                .child(text_static("History").font(T_PAGE_TITLE).color(p.text))
                .child(
                    text_static(
                        "Each batch saved what it changed, so undo restores this PC's own captured values.",
                    )
                    .font(T_BODY)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(refresh_btn)
                .child(undo_all_btn),
        );

    let mut page = col().key("screen-history").w_full().gap(14.0).child(header);

    if busy {
        page = page.child(callout_banner(
            "history-busy-notice",
            BtnTone::Amber,
            "Changes are running",
            "Undo actions stay disabled until the active apply or undo operation finishes.",
            p,
            None,
        ));
    }

    if let Some(ref outcome) = s.last_undo_outcome {
        page = page.child(undo_outcome_notices(outcome, p));
    }

    if s.history.is_empty() {
        let (title, body) = if s.elevated {
            (
                "No changes yet",
                "Applied tweak batches show up here with saved snapshots so you can undo any tweak or batch cleanly.",
            )
        } else {
            (
                "No history available in preview mode",
                "Zeroframe stores change journals where only administrators can read them. Run as administrator to view and undo batches.",
            )
        };
        page = page.child(empty_state(
            "history-empty",
            icon_history(p.text_muted, 20.0),
            title,
            body,
            p,
            Some(compact_button(
                "btn-history-empty-refresh",
                "Refresh history",
                BtnTone::Neutral,
                p,
                true,
                |s, _| s.refresh_history(),
            )),
        ));
    } else {
        let mut timeline = col().key("history-timeline").w_full().gap(12.0);
        let len = s.history.len();
        for (idx, batch) in s.history.iter().enumerate() {
            timeline = timeline.child(render_batch_card(s, batch, idx + 1 == len, p, narrow));
        }
        page = page.child(timeline);
    }

    page
}
