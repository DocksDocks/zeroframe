use crate::icons::{
    icon_alert, icon_check, icon_close, icon_external, icon_info, icon_shield, icon_undo,
};
use crate::state::{AppState, UndoConfirmState};
use crate::theme::{
    Palette, T_BODY, T_BODY_MEDIUM, T_BTN, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO, T_ROW,
};
use rune::tok::{motion, radius, space};
use rune::{Color, El, ScrollSpec, Tx, col, el, hex, row, text, text_static};
use zeroframe_core::api::dto::{
    BlockerKind, ChecklistItem, ChecklistStatus, Evidence, ExplorerRestartResult, LeftOutTweak,
    MemoryIntegrityBlocker, OpStatus, Source, Tier, TweakDetails, TweakScope, UndoStatus,
    VanguardStatus,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnTone {
    Accent,
    Neutral,
    Subtle,
    Danger,
    Emerald,
    Amber,
}

/// 1-pixel physical hairline divider spanning full width.
pub fn hairline(key: &'static str, p: Palette) -> El {
    el().key(key)
        .w_full()
        .h(p.hair)
        .fill(p.border)
        .a11y_hidden()
}

/// Small decorative status indicator dot.
pub fn status_dot(color: Color) -> El {
    el().size(7.0, 7.0).radius(3.5).fill(color).a11y_hidden()
}

#[inline]
fn is_dark_palette(p: Palette) -> bool {
    p.bg.r < 0.5
}

#[inline]
fn filled_danger_bg(p: Palette) -> Color {
    if is_dark_palette(p) {
        hex("#B91C1C").unwrap_or(p.crimson)
    } else {
        p.crimson
    }
}

#[inline]
fn filled_emerald_bg(p: Palette) -> Color {
    hex("#047857").unwrap_or(p.emerald)
}

/// ShareCordBR-style hero CTA button with vertical gradient, subtle top rim, and tinted shadow.
pub fn hero_cta_button(
    key: &'static str,
    label: &'static str,
    bg: Color,
    bg_top: Color,
    enabled: bool,
    p: Palette,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let is_neutral = bg == p.control_bg || bg == p.well;
    let use_gradient = enabled && bg_top != bg;
    let (fill_bg, fg) = if is_neutral {
        (bg, p.text)
    } else if bg == p.crimson {
        (filled_danger_bg(p), Color::WHITE)
    } else if bg == p.emerald {
        (filled_emerald_bg(p), Color::WHITE)
    } else if bg == p.accent || bg == p.amber {
        (bg, p.text_on_accent)
    } else {
        (bg, Color::WHITE)
    };

    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .w_full()
        .h(42.0)
        .px(16.0)
        .center()
        .radius(10.0)
        .border(p.hair, Color::WHITE.alpha(0.16));

    if use_gradient && fill_bg == bg {
        btn = btn
            .gradient(bg_top, fill_bg)
            .shadow(3.0, 12.0, fill_bg.alpha(0.30));
    } else {
        btn = btn.fill(if enabled {
            fill_bg
        } else {
            fill_bg.alpha(0.45)
        });
    }

    if enabled {
        let (hover_overlay, press_overlay) = if is_neutral {
            (p.hover, p.press)
        } else {
            (Color::WHITE.alpha(0.10), Color::BLACK.alpha(0.14))
        };
        btn = btn
            .focusable(true)
            .hover(hover_overlay)
            .press(press_overlay)
            .on_press(on_press);
    }

    btn.child(
        text_static(label)
            .font(T_BTN)
            .color(if enabled { fg } else { fg.alpha(0.55) })
            .a11y_hidden(),
    )
}

/// Compact inline action button supporting all six semantic tones.
pub fn compact_button(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: BtnTone,
    p: Palette,
    enabled: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let key = key.into();
    let label = label.into();
    let filled_hover = Color::WHITE.alpha(0.10);
    let filled_press = Color::BLACK.alpha(0.14);
    let (bg, fg, border_col, hover_col, press_col) = match tone {
        BtnTone::Accent => (
            p.accent,
            p.text_on_accent,
            p.accent,
            filled_hover,
            filled_press,
        ),
        BtnTone::Neutral => (p.control_bg, p.text, p.border_strong, p.hover, p.press),
        BtnTone::Subtle => (p.well, p.text_secondary, p.border, p.hover, p.press),
        BtnTone::Danger => {
            let danger_bg = filled_danger_bg(p);
            (
                danger_bg,
                Color::WHITE,
                danger_bg,
                filled_hover,
                filled_press,
            )
        }
        BtnTone::Emerald => {
            let emerald_bg = filled_emerald_bg(p);
            (
                emerald_bg,
                Color::WHITE,
                emerald_bg,
                filled_hover,
                filled_press,
            )
        }
        BtnTone::Amber => (
            p.amber,
            p.text_on_accent,
            p.amber,
            filled_hover,
            filled_press,
        ),
    };

    let mut b = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(radius::MD)
        .fill(if enabled { bg } else { bg.alpha(0.45) })
        .border(
            p.hair,
            if enabled {
                border_col
            } else {
                border_col.alpha(0.45)
            },
        );

    if enabled {
        b = b
            .focusable(true)
            .hover(hover_col)
            .press(press_col)
            .on_press(on_press);
    }

    b.child(
        text(label)
            .font(T_LABEL)
            .color(if enabled { fg } else { fg.alpha(0.55) })
            .a11y_hidden(),
    )
}

/// Square icon-only toolbar/dialog button with optional active highlight and semantic tint.
#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    key: &'static str,
    label: impl Into<String>,
    icon: El,
    active: bool,
    tint: Option<Color>,
    p: Palette,
    enabled: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let (fill, border, hover_bg, press_bg) = match tint {
        Some(t) => (
            t.alpha(if active { 0.28 } else { 0.16 }),
            t.alpha(0.45),
            t.alpha(0.28),
            t.alpha(0.36),
        ),
        None => (
            if active { p.hover } else { Color::TRANSPARENT },
            if active { p.border } else { Color::TRANSPARENT },
            p.hover,
            p.press,
        ),
    };

    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .fill(if enabled { fill } else { fill.alpha(0.5) })
        .border(p.hair, border);

    if enabled {
        btn = btn
            .focusable(true)
            .hover(hover_bg)
            .press(press_bg)
            .on_press(on_press);
    }

    btn.child(icon)
}

/// Compact pill badge for statuses, counts, evidence levels, and modes.
pub fn badge_pill(label: impl Into<String>, fg: Color, bg: Color, p: Palette) -> El {
    row()
        .h(22.0)
        .px(8.0)
        .center()
        .radius(999.0)
        .fill(bg)
        .border(p.hair, fg.alpha(0.22))
        .child(text(label.into()).font(T_MICRO).color(fg))
}

/// Semantic callout banner with icon, optional title, wrapping body, and optional trailing action.
pub fn callout_banner(
    key: &'static str,
    tone: BtnTone,
    title: impl Into<String>,
    body: impl Into<String>,
    p: Palette,
    action: Option<El>,
) -> El {
    let title = title.into();
    let body = body.into();

    let (fg, bg, border_col, icon) = match tone {
        BtnTone::Accent => (
            p.accent,
            p.accent.alpha(0.12),
            p.accent.alpha(0.32),
            icon_info(p.accent, 15.0),
        ),
        BtnTone::Emerald => (
            p.emerald,
            p.emerald.alpha(0.12),
            p.emerald.alpha(0.32),
            icon_check(p.emerald, 15.0),
        ),
        BtnTone::Amber => (
            p.amber,
            p.amber.alpha(0.13),
            p.amber.alpha(0.34),
            icon_alert(p.amber, 15.0),
        ),
        BtnTone::Danger => (
            p.crimson,
            p.crimson.alpha(0.12),
            p.crimson.alpha(0.35),
            icon_alert(p.crimson, 15.0),
        ),
        BtnTone::Neutral | BtnTone::Subtle => (p.info, p.well, p.border, icon_info(p.info, 15.0)),
    };

    let mut copy = col().grow(1.0).shrink().gap(2.0);
    if !title.is_empty() {
        copy = copy.child(
            text(title)
                .font(T_LABEL)
                .color(if matches!(tone, BtnTone::Neutral | BtnTone::Subtle) {
                    p.text
                } else {
                    fg
                })
                .w_full()
                .wrap(),
        );
    }
    if !body.is_empty() {
        copy = copy.child(
            text(body)
                .font(T_CAPTION)
                .color(if matches!(tone, BtnTone::Danger) {
                    p.crimson
                } else {
                    p.text_secondary
                })
                .w_full()
                .wrap(),
        );
    }

    let mut banner = row()
        .key(key)
        .role(if matches!(tone, BtnTone::Danger) {
            "alert"
        } else {
            "status"
        })
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .items_start()
        .radius(10.0)
        .fill(bg)
        .border(p.hair, border_col)
        .child(el().pt(2.0).child(icon))
        .child(copy);

    if let Some(act) = action {
        banner = banner.child(act);
    }

    banner
}

/// Base surface card container using Claude warm-neutral styling and continuous corners.
pub fn card_container(key: impl Into<String>, p: Palette) -> El {
    col()
        .key(key.into())
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .radius(14.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border)
}

/// Animated toggle switch row matching ShareCordBR's crisp thumb spring.
pub fn toggle_switch(
    key: impl Into<String>,
    label: impl Into<String>,
    checked: bool,
    enabled: bool,
    p: Palette,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let key = key.into();
    let label = label.into();
    let (w, h, k) = (36.0, 20.0, 16.0);
    let inset = (h - k) / 2.0;

    let track_fill = if checked {
        if enabled {
            p.accent
        } else {
            p.accent.alpha(0.45)
        }
    } else if enabled {
        p.control_bg
    } else {
        p.control_bg.alpha(0.55)
    };

    let track_border = if checked { track_fill } else { p.border_strong };

    let switch_track = el()
        .size(w, h)
        .radius(h / 2.0)
        .fill(track_fill)
        .border(p.hair, track_border)
        .motion(motion::SNAPPY)
        .a11y_hidden()
        .child(
            el().size(k, k)
                .absolute(if checked { w - k - inset } else { inset }, inset)
                .radius(k / 2.0)
                .fill(Color::WHITE)
                .shadow(1.0, 3.0, p.shadow),
        );

    let mut r = row()
        .key(key)
        .role("switch")
        .label(label.clone())
        .checked(checked)
        .w_full()
        .min_h(32.0)
        .px(space::S1)
        .gap(10.0)
        .center_y()
        .justify_between()
        .radius(radius::SM);

    if !label.is_empty() {
        r = r.child(
            text(label)
                .font(T_LABEL)
                .color(if enabled { p.text } else { p.text_muted })
                .grow(1.0)
                .shrink()
                .truncate()
                .a11y_hidden(),
        );
    }

    r = r.child(switch_track);

    if enabled {
        r = r
            .focusable(true)
            .hover(p.hover)
            .press(p.press)
            .on_press(on_toggle);
    }

    r
}

/// Accessible checkbox control with label.
pub fn checkbox_control(
    key: impl Into<String>,
    label: impl Into<String>,
    checked: bool,
    enabled: bool,
    p: Palette,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let key = key.into();
    let label = label.into();

    let box_fill = if checked {
        if enabled {
            p.accent
        } else {
            p.accent.alpha(0.45)
        }
    } else {
        p.well
    };

    let mut check_box = row()
        .size(18.0, 18.0)
        .center()
        .radius(5.0)
        .fill(box_fill)
        .border(p.hair, if checked { box_fill } else { p.border_strong })
        .a11y_hidden();

    if checked {
        check_box = check_box.child(icon_check(p.text_on_accent, 12.0));
    }

    let mut r = row()
        .key(key)
        .role("checkbox")
        .label(label.clone())
        .checked(checked)
        .min_h(28.0)
        .px(4.0)
        .gap(8.0)
        .center_y()
        .radius(radius::SM)
        .child(check_box);

    if !label.is_empty() {
        r = r.child(
            text(label)
                .font(T_LABEL)
                .color(if enabled { p.text } else { p.text_muted })
                .shrink()
                .truncate()
                .a11y_hidden(),
        );
    }

    if enabled {
        r = r
            .focusable(true)
            .hover(p.hover)
            .press(p.press)
            .on_press(on_toggle);
    }

    r
}

/// Horizontal progress bar clamped to `[0.0, 1.0]`.
pub fn progress_bar(key: &'static str, fraction: f32, width: f32, fill: Color, p: Palette) -> El {
    let frac = fraction.clamp(0.0, 1.0);
    let fill_w = (width * frac).clamp(0.0, width);
    el().key(key)
        .w(width)
        .h(8.0)
        .radius(4.0)
        .fill(p.well)
        .border(p.hair, p.border)
        .child(el().w(fill_w).h(8.0).radius(4.0).fill(fill))
}

/// Full-width flexible horizontal progress bar clamped to `[0.0, 1.0]`.
pub fn progress_bar_full(key: &'static str, fraction: f32, fill: Color, p: Palette) -> El {
    let frac = fraction.clamp(0.0, 1.0);
    let mut track = row()
        .key(key)
        .w_full()
        .h(8.0)
        .radius(4.0)
        .fill(p.well)
        .border(p.hair, p.border);
    if frac > 0.0 {
        track = track.child(el().grow(frac).h(8.0).radius(4.0).fill(fill));
    }
    if frac < 1.0 {
        track = track.child(el().grow(1.0 - frac).h(8.0));
    }
    track
}

/// Centered empty-state panel with icon emblem, title, explanation, and optional CTA.
pub fn empty_state(
    key: &'static str,
    icon: El,
    title: &'static str,
    body: &'static str,
    p: Palette,
    action: Option<El>,
) -> El {
    let mut box_el = col()
        .key(key)
        .w_full()
        .padding(28.0)
        .gap(10.0)
        .items_center()
        .radius(14.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border)
        .child(
            el().size(44.0, 44.0)
                .radius(22.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .center()
                .a11y_hidden()
                .child(icon),
        )
        .child(text_static(title).font(T_CARD_TITLE).color(p.text))
        .child(
            text_static(body)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .max_w(440.0)
                .wrap(),
        );

    if let Some(act) = action {
        box_el = box_el.child(el().pt(4.0).child(act));
    }

    box_el
}

/// Root-level centered modal overlay attaching `.modal_tx` (or `.modal_trap` when non-dismissible)
/// onto the dialog element so clicks outside dismiss it and focus stays trapped inside.
pub fn modal_backdrop(
    key: &'static str,
    can_close: bool,
    _p: Palette,
    dialog: El,
    on_close: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let trapped_dialog = if can_close {
        dialog.modal_tx(true, on_close)
    } else {
        dialog.modal_trap()
    };

    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.60))
        .center()
        .child(trapped_dialog)
}

/// Segmented pill selector (`items` are `(key, label, selected)`).
pub fn segmented_control(
    key: &'static str,
    items: &[(&'static str, &'static str, bool)],
    p: Palette,
    on_select: impl Fn(&mut AppState, usize) + Clone + 'static,
) -> El {
    let mut bar = row()
        .key(key)
        .role("tablist")
        .padding(3.0)
        .gap(2.0)
        .radius(radius::MD)
        .fill(p.well)
        .border(p.hair, p.border);

    for (idx, &(item_key, item_label, selected)) in items.iter().enumerate() {
        let cb = on_select.clone();
        let mut seg = row()
            .key(item_key)
            .role("tab")
            .label(item_label)
            .checked(selected)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(radius::SM)
            .fill(if selected {
                p.surface
            } else {
                Color::TRANSPARENT
            })
            .border(
                p.hair,
                if selected {
                    p.border
                } else {
                    Color::TRANSPARENT
                },
            )
            .focusable(true)
            .hover(if selected { p.surface } else { p.hover })
            .press(p.press)
            .on_press(move |s: &mut AppState| cb(s, idx))
            .child(
                text_static(item_label)
                    .font(T_LABEL)
                    .color(if selected { p.text } else { p.text_secondary })
                    .a11y_hidden(),
            );
        if selected {
            seg = seg.shadow(1.0, 3.0, p.shadow);
        }
        bar = bar.child(seg);
    }

    bar
}

// ---------------------------------------------------------------------------
// Zeroframe shared domain notices & modals
// ---------------------------------------------------------------------------

/// Banner displayed whenever Zeroframe is running without administrator rights.
pub fn preview_mode_banner(p: Palette) -> El {
    callout_banner(
        "preview-mode-banner",
        BtnTone::Amber,
        "Preview mode — running without administrator rights",
        "You can inspect this PC, browse tweaks, and review the checklist. Restart Zeroframe as administrator to apply or undo changes.",
        p,
        None,
    )
}

/// Warning notice listing drivers that Memory Integrity (HVCI) may block after reboot.
pub fn blockers_notice(blockers: &[MemoryIntegrityBlocker], p: Palette) -> El {
    if blockers.is_empty() {
        return el().key("blockers-notice-empty");
    }

    let one = blockers.len() == 1;
    let lead = format!(
        "After the restart, Memory integrity may block {}, and what uses {} can stop working. Core isolation in Windows Security names any it finds incompatible.",
        if one { "this driver" } else { "these drivers" },
        if one { "it" } else { "them" },
    );

    let mut list = col().w_full().gap(4.0).pt(4.0);
    for (idx, blocker) in blockers.iter().enumerate() {
        let kind_desc = match blocker.kind {
            BlockerKind::KnownHole => format!("known security hole: {}", blocker.what),
            BlockerKind::InputFilter => format!("filter on {}", blocker.what),
        };
        list = list.child(
            row()
                .key(format!("blocker-row-{idx}"))
                .w_full()
                .gap(6.0)
                .items_start()
                .child(text(blocker.file.as_str()).font(T_MONO).color(p.text))
                .child(
                    text(format!("· {kind_desc}"))
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .grow(1.0)
                        .shrink()
                        .w_full()
                        .wrap(),
                ),
        );
    }

    row()
        .key("blockers-notice")
        .role("status")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .items_start()
        .radius(10.0)
        .fill(p.amber.alpha(0.13))
        .border(p.hair, p.amber.alpha(0.34))
        .child(el().pt(2.0).child(icon_shield(p.amber, 15.0)))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(3.0)
                .child(
                    text_static("Memory integrity driver warning")
                        .font(T_LABEL)
                        .color(p.amber),
                )
                .child(
                    text(lead)
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                )
                .child(list),
        )
}

fn join_quoted(titles: &[&str]) -> String {
    match titles {
        [] => String::new(),
        [only] => format!("\"{only}\""),
        [a, b] => format!("\"{a}\" and \"{b}\""),
        [head @ .., last] => {
            let prefix = head
                .iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{prefix}, and \"{last}\"")
        }
    }
}

/// Notice explaining which undone tweaks are now left out of Quick Setup and how to re-include them.
pub fn left_out_notice(items: &[LeftOutTweak], p: Palette) -> El {
    if items.is_empty() {
        return el().key("left-out-notice-empty");
    }

    let all_titles: Vec<&str> = items.iter().map(|t| t.title.as_str()).collect();
    let them = if items.len() == 1 { "it" } else { "them" };

    let own: Vec<&LeftOutTweak> = items.iter().filter(|t| t.back_with.is_none()).collect();
    let apps: Vec<&str> = own
        .iter()
        .filter(|t| t.category == "apps")
        .map(|t| t.title.as_str())
        .collect();
    let rest: Vec<&str> = own
        .iter()
        .filter(|t| t.category != "apps")
        .map(|t| t.title.as_str())
        .collect();
    let along: Vec<&str> = items
        .iter()
        .filter(|t| t.back_with.is_some())
        .map(|t| t.title.as_str())
        .collect();

    let mut steps = Vec::new();
    if !apps.is_empty() {
        let target = if apps.len() == items.len() {
            them.to_owned()
        } else {
            join_quoted(&apps)
        };
        steps.push(format!("select {target} on the Apps screen"));
    }
    if !rest.is_empty() {
        let target = if rest.len() == items.len() {
            them.to_owned()
        } else {
            join_quoted(&rest)
        };
        steps.push(format!("apply {target} from Optimize"));
    }

    let back_clause = if along.is_empty() {
        String::new()
    } else {
        format!(
            ", and {} {} back in with {}",
            join_quoted(&along),
            if along.len() == 1 { "is" } else { "are" },
            if own.len() == 1 { "it" } else { "them" }
        )
    };

    let body = format!(
        "Setup won't apply {} again. To have setup apply {}, {}{}.",
        join_quoted(&all_titles),
        them,
        steps.join(" and "),
        back_clause
    );

    callout_banner(
        "left-out-notice",
        BtnTone::Neutral,
        "Left out of setup",
        body,
        p,
        None,
    )
}

/// Notice reporting whether Windows Explorer was restarted after an apply or undo operation.
pub fn explorer_notice(result: &ExplorerRestartResult, p: Palette) -> El {
    let (tone, title) = if result.restarted {
        (BtnTone::Neutral, "Explorer restarted")
    } else {
        (BtnTone::Amber, "Explorer restart needed")
    };
    callout_banner(
        "explorer-notice",
        tone,
        title,
        result.message.as_str(),
        p,
        None,
    )
}

fn is_unreadable_batch_error(msg: &str) -> bool {
    msg.starts_with("Batch ") && msg.contains(" can't be read here")
}

/// Stacked summary notices for an in-progress, failed, or completed undo run.
pub fn undo_outcome_notices(outcome: &UndoStatus, p: Palette) -> El {
    let mut stack = col().key("undo-outcome-notices").w_full().gap(8.0);

    if outcome.running {
        stack = stack.child(callout_banner(
            "undo-running-notice",
            BtnTone::Amber,
            "Undoing changes…",
            "Restoring captured snapshot values.",
            p,
            None,
        ));
        return stack;
    }

    if let Some(ref err) = outcome.error {
        stack = stack.child(callout_banner(
            "undo-error-notice",
            BtnTone::Danger,
            "Undo failed",
            err.message.as_str(),
            p,
            None,
        ));
    }

    if let Some(ref summary) = outcome.summary {
        let unreadable: Vec<&str> = summary
            .errors
            .iter()
            .map(String::as_str)
            .filter(|e| is_unreadable_batch_error(e))
            .collect();
        let failed: Vec<&str> = summary
            .errors
            .iter()
            .map(String::as_str)
            .filter(|e| !is_unreadable_batch_error(e))
            .collect();

        if summary.restored > 0
            || (summary.errors.is_empty()
                && summary.kept.is_empty()
                && summary.other_accounts.is_empty())
        {
            let msg = if summary.restored == 0 {
                "Nothing needed undoing.".to_owned()
            } else if summary.restored == 1 {
                "1 change undone.".to_owned()
            } else {
                format!("{} changes undone.", summary.restored)
            };
            stack = stack.child(callout_banner(
                "undo-restored-notice",
                BtnTone::Emerald,
                "Undo complete",
                msg,
                p,
                None,
            ));
        }

        for (idx, line) in summary.kept.iter().enumerate() {
            stack = stack.child(
                row()
                    .key(format!("undo-kept-{idx}"))
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .radius(8.0)
                    .fill(p.well)
                    .border(p.hair, p.border)
                    .child(
                        text(line.as_str())
                            .font(T_CAPTION)
                            .color(p.text_secondary)
                            .w_full()
                            .wrap(),
                    ),
            );
        }

        if summary.reboot_required {
            stack = stack.child(callout_banner(
                "undo-reboot-notice",
                BtnTone::Amber,
                "Restart required",
                "Restart Windows to finish undoing all changes.",
                p,
                None,
            ));
        }

        if !summary.succeeded_dependents.is_empty() {
            let titles: Vec<&str> = summary
                .succeeded_dependents
                .iter()
                .map(|d| d.title.as_str())
                .collect();
            stack = stack.child(callout_banner(
                "undo-succeeded-deps",
                BtnTone::Neutral,
                "Dependent undo completed",
                join_quoted(&titles),
                p,
                None,
            ));
        }

        if !summary.failed_dependents.is_empty() {
            let titles: Vec<&str> = summary
                .failed_dependents
                .iter()
                .map(|d| d.title.as_str())
                .collect();
            stack = stack.child(callout_banner(
                "undo-failed-deps",
                BtnTone::Amber,
                "Dependent tweaks still need undo",
                join_quoted(&titles),
                p,
                None,
            ));
        }

        if !summary.left_out.is_empty() {
            stack = stack.child(left_out_notice(&summary.left_out, p));
        }

        if let Some(ref exp) = summary.explorer {
            stack = stack.child(explorer_notice(exp, p));
        }

        if !summary.other_accounts.is_empty() {
            let msg = format!(
                "{} {} in effect for another account to undo:\n{}",
                summary.other_accounts.len(),
                if summary.other_accounts.len() == 1 {
                    "change stays"
                } else {
                    "changes stay"
                },
                summary.other_accounts.join("\n")
            );
            stack = stack.child(callout_banner(
                "undo-other-accounts",
                BtnTone::Amber,
                "Other account changes",
                msg,
                p,
                None,
            ));
        }

        if !failed.is_empty() {
            let msg = format!(
                "{} couldn't be undone. Undo again to retry, or restore manually:\n{}",
                if failed.len() == 1 {
                    "1 change".to_owned()
                } else {
                    format!("{} changes", failed.len())
                },
                failed.join("\n")
            );
            stack = stack.child(callout_banner(
                "undo-failed-errors",
                BtnTone::Danger,
                "Some changes could not be undone",
                msg,
                p,
                None,
            ));
        }

        if !unreadable.is_empty() {
            let msg = format!(
                "{}\n{}",
                if unreadable.len() == 1 {
                    "This batch stays as it is. Use the Zeroframe version that wrote it, or the restore point:"
                } else {
                    "These batches stay as they are. Use the Zeroframe version that wrote them, or the restore point:"
                },
                unreadable.join("\n")
            );
            stack = stack.child(callout_banner(
                "undo-unreadable-batches",
                BtnTone::Neutral,
                "Unreadable history batch",
                msg,
                p,
                None,
            ));
        }
    }

    stack
}

/// Summary action bar for staged tweaks and apps with "Review & apply" and optional "Clear" actions.
pub fn pending_bar(s: &AppState, tweak_count: usize, app_count: usize, p: Palette) -> El {
    let total = tweak_count + app_count;
    if total == 0 {
        return el().key("pending-bar-empty");
    }

    let summary = match (tweak_count, app_count) {
        (t, 0) => format!("{t} {} ready", if t == 1 { "tweak" } else { "tweaks" }),
        (0, a) => format!("{a} {} ready", if a == 1 { "app" } else { "apps" }),
        (t, a) => format!(
            "{total} changes ready ({t} {}, {a} {})",
            if t == 1 { "tweak" } else { "tweaks" },
            if a == 1 { "app" } else { "apps" }
        ),
    };

    let mut bar = row()
        .key("pending-bar")
        .role("status")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .continuous_corners()
        .fill(p.surface_raised)
        .border(p.hair, p.border_strong)
        .shadow(4.0, 16.0, p.shadow)
        .child(status_dot(p.accent))
        .child(
            text(summary)
                .font(T_BODY_MEDIUM)
                .color(p.text)
                .grow(1.0)
                .shrink()
                .truncate(),
        );

    if s.has_clearable_pending() {
        bar = bar.child(compact_button(
            "btn-pending-clear",
            "Clear",
            BtnTone::Subtle,
            p,
            true,
            |s, _| s.clear_pending(),
        ));
    }

    bar.child(compact_button(
        "btn-pending-review",
        "Review & apply",
        BtnTone::Accent,
        p,
        true,
        |s, _| s.stage_selected_apps_and_review(),
    ))
}

fn evidence_label(e: Evidence) -> &'static str {
    match e {
        Evidence::Measured => "Measured",
        Evidence::Recommended => "Recommended",
        Evidence::Situational => "Situational",
        Evidence::Harmful => "Harmful",
    }
}

fn evidence_colors(e: Evidence, p: Palette) -> (Color, Color) {
    match e {
        Evidence::Measured => (p.emerald, p.emerald.alpha(0.14)),
        Evidence::Recommended => (p.info, p.info.alpha(0.14)),
        Evidence::Situational => (p.amber, p.amber.alpha(0.14)),
        Evidence::Harmful => (p.crimson, p.crimson.alpha(0.14)),
    }
}

fn tier_label(t: Tier) -> &'static str {
    match t {
        Tier::Safe => "Safe",
        Tier::Moderate => "Moderate",
        Tier::Expert => "Expert",
    }
}

fn vanguard_label(v: VanguardStatus) -> &'static str {
    match v {
        VanguardStatus::Safe => "Vanguard safe",
        VanguardStatus::Required => "Required by Vanguard",
        VanguardStatus::Risk => "Vanguard risk",
        VanguardStatus::Unknown => "Vanguard status unknown",
    }
}

fn scope_label(s: TweakScope) -> &'static str {
    match s {
        TweakScope::Machine => "Machine-wide",
        TweakScope::User => "Current user",
        TweakScope::Session => "Game session",
    }
}

fn op_status_badge(status: OpStatus, p: Palette) -> El {
    let (label, fg, bg) = match status {
        OpStatus::Satisfied => ("Applied", p.emerald, p.emerald.alpha(0.14)),
        OpStatus::Pending => ("Pending", p.accent, p.accent_soft),
        OpStatus::NotApplicable => ("N/A", p.text_muted, p.control_bg),
        OpStatus::Unknown => ("Unknown", p.amber, p.amber.alpha(0.14)),
    };
    badge_pill(label, fg, bg, p)
}

fn detail_section(label: &'static str, content: El, p: Palette) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(text_static(label).font(T_MICRO).color(p.text_muted))
        .child(content)
}

fn source_links_list(sources: &[Source], key_prefix: &str, p: Palette) -> El {
    let mut list = col().w_full().gap(4.0);
    for (idx, src) in sources.iter().enumerate() {
        let url = src.url.clone();
        list = list.child(
            row()
                .key(format!("{key_prefix}-src-{idx}"))
                .role("link")
                .label(src.label.clone())
                .w_full()
                .px(8.0)
                .py(5.0)
                .gap(6.0)
                .center_y()
                .radius(radius::SM)
                .fill(p.well)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(move |s: &mut AppState| s.open_url(&url))
                .child(
                    text(src.label.as_str())
                        .font(T_CAPTION)
                        .color(p.accent)
                        .grow(1.0)
                        .shrink()
                        .truncate()
                        .a11y_hidden(),
                )
                .child(icon_external(p.text_muted, 12.0)),
        );
    }
    list
}

/// Root modal inspecting a tweak's exact operations, evidence, undo notes, dependencies, and sources.
pub fn render_tweak_details_modal(_s: &AppState, detail: &TweakDetails, p: Palette) -> El {
    let close_btn = icon_button(
        "btn-close-tweak-details",
        "Close tweak details",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        true,
        |s, tx| {
            s.close_tweak_details();
            tx.request_cold_trim();
        },
    );

    let mut subtitle_parts = vec![
        detail.category.as_str(),
        tier_label(detail.tier),
        vanguard_label(detail.vanguard),
        scope_label(detail.scope),
    ];
    if detail.requires_reboot {
        subtitle_parts.push("Requires restart");
    }
    let subtitle = subtitle_parts.join(" · ");

    let mut body = col()
        .key("tweak-details-scroll")
        .w_full()
        .max_h(420.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(14.0)
        .child(
            text(detail.description.as_str())
                .font(T_BODY)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    let changes_content = if detail.changes.is_empty() {
        let msg = detail
            .state_reason
            .as_deref()
            .unwrap_or("Nothing to change on this PC.");
        text(msg)
            .font(T_CAPTION)
            .color(p.text_muted)
            .w_full()
            .wrap()
    } else {
        let mut list = col().w_full().gap(6.0);
        for (idx, ch) in detail.changes.iter().enumerate() {
            let mut item = col()
                .key(format!("tweak-change-{idx}"))
                .w_full()
                .padding(10.0)
                .gap(5.0)
                .radius(8.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .justify_between()
                        .child(
                            text(ch.display.as_str())
                                .font(T_MONO)
                                .color(p.text)
                                .grow(1.0)
                                .shrink()
                                .w_full()
                                .wrap(),
                        )
                        .child(op_status_badge(ch.status, p)),
                );

            if ch.current.is_some() || ch.target.is_some() {
                let now = ch.current.as_deref().unwrap_or("(unset)");
                let after = ch.target.as_deref().unwrap_or("(unset)");
                item = item.child(
                    text(format!("Now: {now}  →  After: {after}"))
                        .font(T_MONO)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                );
            }
            if let Some(ref note) = ch.note {
                item = item.child(
                    text(note.as_str())
                        .font(T_CAPTION)
                        .color(p.text_muted)
                        .w_full()
                        .wrap(),
                );
            }
            list = list.child(item);
        }
        list
    };
    body = body.child(detail_section("CHANGES", changes_content, p));

    let (ev_fg, ev_bg) = evidence_colors(detail.evidence, p);
    body = body.child(detail_section(
        "EVIDENCE",
        col()
            .w_full()
            .gap(6.0)
            .child(row().child(badge_pill(evidence_label(detail.evidence), ev_fg, ev_bg, p)))
            .child(
                text(detail.evidence_note.as_str())
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
            ),
        p,
    ));

    body = body.child(detail_section(
        "UNDO",
        text(detail.undo_note.as_str())
            .font(T_CAPTION)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        p,
    ));

    if !detail.depends_on.is_empty() {
        body = body.child(detail_section(
            "DEPENDENCIES",
            text(format!(
                "Applied together with: {}",
                detail.depends_on.join(", ")
            ))
            .font(T_CAPTION)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
            p,
        ));
    }

    if !detail.sources.is_empty() {
        body = body.child(detail_section(
            "SOURCES",
            source_links_list(&detail.sources, "tweak", p),
            p,
        ));
    }

    let dialog = col()
        .key("tweak-details-dialog")
        .role("dialog")
        .label(detail.title.clone())
        .w(600.0)
        .max_h(620.0)
        .padding(20.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .key("tweak-details-header")
                .w_full()
                .gap(10.0)
                .items_start()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(3.0)
                        .child(
                            text(detail.title.as_str())
                                .font(T_CARD_TITLE)
                                .color(p.text)
                                .w_full()
                                .wrap(),
                        )
                        .child(
                            text(subtitle)
                                .font(T_CAPTION)
                                .color(p.text_muted)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(close_btn),
        )
        .child(hairline("tweak-details-div", p))
        .child(body)
        .child(hairline("tweak-details-footer-div", p))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(detail.id.as_str())
                        .font(T_MONO)
                        .color(p.text_muted)
                        .truncate(),
                )
                .child(compact_button(
                    "btn-tweak-details-done",
                    "Close",
                    BtnTone::Neutral,
                    p,
                    true,
                    |s, tx| {
                        s.close_tweak_details();
                        tx.request_cold_trim();
                    },
                )),
        );

    modal_backdrop("tweak-details-modal", true, p, dialog, |s, tx| {
        s.close_tweak_details();
        tx.request_cold_trim();
    })
}

/// Lightweight loading modal shown while `tweaks.get` is in flight.
pub fn render_tweak_details_loading_modal(p: Palette) -> El {
    let close_btn = icon_button(
        "btn-close-tweak-details-loading",
        "Close loading dialog",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        true,
        |s, tx| {
            s.close_tweak_details();
            tx.request_cold_trim();
        },
    );

    let dialog = col()
        .key("tweak-details-loading-dialog")
        .role("dialog")
        .label("Loading tweak details")
        .w(420.0)
        .padding(20.0)
        .gap(10.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(10.0)
                .child(
                    text_static("Loading tweak details…")
                        .font(T_CARD_TITLE)
                        .color(p.text),
                )
                .child(close_btn),
        )
        .child(
            text_static("Inspecting current values and change operations on this PC.")
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    modal_backdrop("tweak-details-loading-modal", true, p, dialog, |s, tx| {
        s.close_tweak_details();
        tx.request_cold_trim();
    })
}

/// Root modal inspecting a manual checklist item with step-by-step instructions and done checkbox.
pub fn render_checklist_details_modal(s: &AppState, item: &ChecklistItem, p: Palette) -> El {
    let close_btn = icon_button(
        "btn-close-checklist-details",
        "Close checklist details",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        true,
        |s, tx| {
            s.close_checklist_details();
            tx.request_cold_trim();
        },
    );

    let status_text = match item.status {
        ChecklistStatus::Ok => "Fine",
        ChecklistStatus::Action => "Needs attention",
    };
    let mut parts = vec![item.section.as_str(), status_text];
    if item.optional {
        parts.push("Optional");
    }
    if item.tweak.is_some() {
        parts.push("Zeroframe can set this");
    }
    let subtitle = parts.join(" · ");
    let disputed = item.done && item.status == ChecklistStatus::Action;

    let mut body = col()
        .key("checklist-details-scroll")
        .w_full()
        .max_h(420.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(14.0);

    if disputed {
        body = body.child(callout_banner(
            "checklist-disputed-notice",
            BtnTone::Amber,
            "Still detected",
            "Marked done, but the latest check still found the value below.",
            p,
            None,
        ));
    }

    if item.detected.is_some() || item.note.is_some() {
        let mut det = col().w_full().gap(4.0);
        if let Some(ref d) = item.detected {
            det = det.child(text(d.as_str()).font(T_BODY).color(p.text).w_full().wrap());
        }
        if let Some(ref note) = item.note {
            det = det.child(
                text(note.as_str())
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
            );
        }
        body = body.child(detail_section("DETECTED", det, p));
    }

    if !item.why.is_empty() {
        body = body.child(detail_section(
            "WHY",
            text(item.why.as_str())
                .font(T_BODY)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
            p,
        ));
    }

    if !item.steps.is_empty() {
        let mut steps_col = col().w_full().gap(8.0);
        for (idx, step) in item.steps.iter().enumerate() {
            steps_col = steps_col.child(
                row()
                    .key(format!("checklist-step-{idx}"))
                    .w_full()
                    .gap(10.0)
                    .items_start()
                    .child(
                        row()
                            .size(20.0, 20.0)
                            .center()
                            .radius(10.0)
                            .fill(p.well)
                            .border(p.hair, p.border)
                            .a11y_hidden()
                            .child(
                                text(format!("{}", idx + 1))
                                    .font(T_MICRO)
                                    .color(p.text_muted),
                            ),
                    )
                    .child(
                        text(step.as_str())
                            .font(T_CAPTION)
                            .color(p.text)
                            .grow(1.0)
                            .shrink()
                            .w_full()
                            .wrap(),
                    ),
            );
        }
        body = body.child(detail_section("STEPS", steps_col, p));
    }

    if !item.sources.is_empty() {
        body = body.child(detail_section(
            "SOURCES",
            source_links_list(&item.sources, "checklist", p),
            p,
        ));
    }

    let can_mark = s.elevated && s.checklist_can_mark && !s.is_change_busy();
    let item_id_for_toggle = item.id.clone();
    let next_done = !item.done;

    let footer_left = if item.status != ChecklistStatus::Ok || item.done {
        checkbox_control(
            "chk-checklist-done",
            "I've done this",
            item.done,
            can_mark,
            p,
            move |s, _| s.set_checklist_done(&item_id_for_toggle, next_done),
        )
    } else {
        text_static("Nothing to do")
            .font(T_CAPTION)
            .color(p.text_muted)
    };

    let dialog = col()
        .key("checklist-details-dialog")
        .role("dialog")
        .label(item.title.clone())
        .w(540.0)
        .max_h(620.0)
        .padding(20.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .key("checklist-details-header")
                .w_full()
                .gap(10.0)
                .items_start()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(3.0)
                        .child(
                            text(item.title.as_str())
                                .font(T_CARD_TITLE)
                                .color(p.text)
                                .w_full()
                                .wrap(),
                        )
                        .child(
                            text(subtitle)
                                .font(T_CAPTION)
                                .color(p.text_muted)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(close_btn),
        )
        .child(hairline("checklist-details-div-1", p))
        .child(body)
        .child(hairline("checklist-details-div-2", p))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(12.0)
                .child(footer_left)
                .child(
                    text(item.id.as_str())
                        .font(T_MONO)
                        .color(p.text_muted)
                        .truncate(),
                ),
        );

    modal_backdrop("checklist-details-modal", true, p, dialog, |s, tx| {
        s.close_checklist_details();
        tx.request_cold_trim();
    })
}

/// Confirmation dialog shown before staging an Expert-tier tweak.
pub fn render_expert_risk_modal(s: &AppState, tweak_id: &str, p: Palette) -> El {
    let matched = s.tweaks.iter().find(|t| t.id == tweak_id);
    let title = matched.map(|t| t.title.as_str()).unwrap_or(tweak_id);
    let description = matched.map(|t| t.description.as_str()).unwrap_or(
        "This is an Expert-tier change with hardware- or workflow-dependent trade-offs.",
    );
    let id_owned = tweak_id.to_owned();

    let dialog = col()
        .key("expert-risk-dialog")
        .role("alertdialog")
        .label("Confirm expert change")
        .w(460.0)
        .padding(20.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon_alert(p.amber, 17.0))
                .child(
                    text_static("Enable expert tweak?")
                        .font(T_CARD_TITLE)
                        .color(p.text),
                ),
        )
        .child(
            col()
                .w_full()
                .padding(12.0)
                .gap(4.0)
                .radius(10.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .child(text(title).font(T_ROW).color(p.text).w_full().wrap())
                .child(
                    text(description)
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(
            text_static(
                "Expert changes can affect compatibility or require troubleshooting on some systems. Zeroframe still saves a snapshot so you can undo this later from History.",
            )
            .font(T_CAPTION)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .pt(4.0)
                .gap(8.0)
                .justify_end()
                .child(compact_button(
                    "btn-expert-cancel",
                    "Cancel",
                    BtnTone::Neutral,
                    p,
                    true,
                    |s, tx| {
                        s.cancel_expert_risk();
                        tx.request_cold_trim();
                    },
                ))
                .child(compact_button(
                    "btn-expert-approve",
                    "Stage expert tweak",
                    BtnTone::Amber,
                    p,
                    true,
                    move |s, tx| {
                        s.approve_expert_risk(&id_owned);
                        tx.request_cold_trim();
                    },
                )),
        );

    modal_backdrop("expert-risk-modal", true, p, dialog, |s, tx| {
        s.cancel_expert_risk();
        tx.request_cold_trim();
    })
}

/// Confirmation dialog shown before reverting one tweak, a batch, or all history batches.
pub fn render_undo_confirm_modal(s: &AppState, confirm: &UndoConfirmState, p: Palette) -> El {
    let undoing = confirm.busy;
    let confirm_disabled = confirm.busy || s.is_change_busy() || s.is_applying_update();
    let title = if confirm.title.is_empty() {
        "Undo changes?"
    } else {
        confirm.title.as_str()
    };
    let description = if confirm.description.is_empty() {
        "Zeroframe will restore the exact snapshot values captured from this PC before these changes were applied. Some settings require a Windows restart to finish reverting."
    } else {
        confirm.description.as_str()
    };

    let mut dialog = col()
        .key("undo-confirm-dialog")
        .role("alertdialog")
        .label(title)
        .w(460.0)
        .padding(20.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon_undo(p.accent, 17.0))
                .child(
                    text(title)
                        .font(T_CARD_TITLE)
                        .color(p.text)
                        .grow(1.0)
                        .shrink()
                        .w_full()
                        .wrap(),
                ),
        )
        .child(
            text(description)
                .font(T_BODY)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    if confirm.item_count > 0 {
        dialog = dialog.child(
            row()
                .key("undo-confirm-count")
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .child(
                    text(format!(
                        "{} {} will be restored from saved snapshots.",
                        confirm.item_count,
                        if confirm.item_count == 1 {
                            "change"
                        } else {
                            "changes"
                        }
                    ))
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
                ),
        );
    }

    if let Some(ref err) = confirm.error {
        dialog = dialog.child(callout_banner(
            "undo-confirm-error",
            BtnTone::Danger,
            "Could not start undo",
            err.as_str(),
            p,
            None,
        ));
    }

    dialog = dialog.child(
        row()
            .w_full()
            .pt(4.0)
            .gap(8.0)
            .justify_end()
            .child(compact_button(
                "btn-undo-cancel",
                "Cancel",
                BtnTone::Neutral,
                p,
                !undoing,
                |s, tx| {
                    s.cancel_undo_confirm();
                    tx.request_cold_trim();
                },
            ))
            .child(compact_button(
                "btn-undo-confirm",
                if undoing { "Undoing…" } else { "Undo now" },
                BtnTone::Danger,
                p,
                !confirm_disabled,
                |s, tx| {
                    s.confirm_undo();
                    tx.request_cold_trim();
                },
            )),
    );

    modal_backdrop("undo-confirm-modal", !undoing, p, dialog, |s, tx| {
        s.cancel_undo_confirm();
        tx.request_cold_trim();
    })
}
