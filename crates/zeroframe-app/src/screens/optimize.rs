use std::collections::BTreeSet;

use crate::components::{
    BtnTone, badge_pill, card_container, checkbox_control, compact_button, empty_state,
    icon_button, segmented_control,
};
use crate::icons::{icon_apps, icon_close, icon_search};
use crate::state::{AppState, Route};
use crate::theme::{Palette, T_BODY, T_CAPTION, T_LABEL, T_MICRO, T_PAGE_TITLE, T_ROW};
use rune::tok::radius;
use rune::{Color, El, InputMode, col, row, text, text_input, text_static};
use zeroframe_core::api::dto::{Evidence, Tier, TweakState, TweakSummary, VanguardStatus};

fn format_category_label(cat: &str) -> String {
    match cat.to_ascii_lowercase().as_str() {
        "all" => "All".to_owned(),
        "gpu" => "GPU".to_owned(),
        "cpu" => "CPU".to_owned(),
        "usb" => "USB".to_owned(),
        "os" => "OS".to_owned(),
        "ai" => "AI".to_owned(),
        "io" => "I/O".to_owned(),
        other => other
            .split(['-', '_', ' '])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => {
                        let mut word = first.to_uppercase().to_string();
                        word.push_str(chars.as_str());
                        word
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn tier_pill(tier: Tier, p: Palette) -> El {
    let (label, fg, bg) = match tier {
        Tier::Safe => ("Safe", p.emerald, p.emerald.alpha(0.14)),
        Tier::Moderate => ("Moderate", p.info, p.info.alpha(0.14)),
        Tier::Expert => ("Expert", p.amber, p.amber.alpha(0.16)),
    };
    badge_pill(label, fg, bg, p)
}

fn evidence_pill(evidence: Evidence, p: Palette) -> El {
    let (label, fg, bg) = match evidence {
        Evidence::Measured => ("Measured", p.emerald, p.emerald.alpha(0.14)),
        Evidence::Recommended => ("Recommended", p.info, p.info.alpha(0.14)),
        Evidence::Situational => ("Situational", p.amber, p.amber.alpha(0.14)),
        Evidence::Harmful => ("Harmful", p.crimson, p.crimson.alpha(0.14)),
    };
    badge_pill(label, fg, bg, p)
}

fn state_pill(state: TweakState, p: Palette) -> El {
    let (label, fg, bg) = match state {
        TweakState::Applied => ("Applied", p.emerald, p.emerald.alpha(0.14)),
        TweakState::NotApplied => ("Not applied", p.text_secondary, p.control_bg),
        TweakState::Partial => ("Partial", p.amber, p.amber.alpha(0.14)),
        TweakState::NotApplicable => ("Not applicable", p.text_muted, p.well),
        TweakState::Unknown => ("Unknown", p.amber, p.amber.alpha(0.14)),
    };
    badge_pill(label, fg, bg, p)
}

fn vanguard_pill(vanguard: VanguardStatus, p: Palette) -> El {
    let (label, fg, bg) = match vanguard {
        VanguardStatus::Safe => ("Vanguard safe", p.text_secondary, p.well),
        VanguardStatus::Required => ("Required by Vanguard", p.info, p.info.alpha(0.14)),
        VanguardStatus::Risk => ("Vanguard risk", p.crimson, p.crimson.alpha(0.14)),
        VanguardStatus::Unknown => ("Vanguard unknown", p.amber, p.amber.alpha(0.14)),
    };
    badge_pill(label, fg, bg, p)
}

fn active_query(s: &AppState) -> &str {
    let edit_text = s.optimize_search.text.as_str();
    if !edit_text.is_empty() {
        edit_text
    } else {
        s.optimize_search_text.as_str()
    }
}

fn parse_tier_and_evidence(raw: &str) -> (&str, &str) {
    match raw.split_once('|') {
        Some((tier, ev)) => (tier, ev),
        None => (raw, "all"),
    }
}

fn encode_tier_and_evidence(tier: &str, evidence: &str) -> String {
    if evidence == "all" {
        tier.to_owned()
    } else {
        format!("{tier}|{evidence}")
    }
}

fn matches_filters(
    t: &TweakSummary,
    query_lower: &str,
    category: &str,
    tier: &str,
    evidence: &str,
) -> bool {
    if t.category.eq_ignore_ascii_case("apps") {
        return false;
    }

    if category != "all" && !t.category.eq_ignore_ascii_case(category) {
        return false;
    }

    let tier_ok = match tier {
        "safe" => t.tier == Tier::Safe,
        "moderate" => t.tier == Tier::Moderate,
        "expert" => t.tier == Tier::Expert,
        _ => true,
    };
    if !tier_ok {
        return false;
    }

    let evidence_ok = match evidence {
        "measured" => t.evidence == Evidence::Measured,
        "recommended" => t.evidence == Evidence::Recommended,
        "situational" => t.evidence == Evidence::Situational,
        "harmful" => t.evidence == Evidence::Harmful,
        _ => true,
    };
    if !evidence_ok {
        return false;
    }

    if !query_lower.is_empty() {
        let hit = t.title.to_ascii_lowercase().contains(query_lower)
            || t.description.to_ascii_lowercase().contains(query_lower)
            || t.category.to_ascii_lowercase().contains(query_lower)
            || t.id.to_ascii_lowercase().contains(query_lower);
        if !hit {
            return false;
        }
    }

    true
}

fn render_category_chips(s: &AppState, p: Palette) -> El {
    let categories: BTreeSet<String> = s
        .tweaks
        .iter()
        .map(|t| t.category.to_ascii_lowercase())
        .filter(|c| !c.is_empty() && c != "apps")
        .collect();

    let mut chips = row()
        .key("optimize-category-chips")
        .role("tablist")
        .label("Filter by category")
        .w_full()
        .gap(6.0)
        .flex_wrap();

    let all_active = s.optimize_category == "all";
    chips = chips.child(category_chip("all", "All", all_active, p));

    for cat in categories {
        let active = s.optimize_category.eq_ignore_ascii_case(&cat);
        let label = format_category_label(&cat);
        chips = chips.child(category_chip(&cat, &label, active, p));
    }

    chips
}

fn evidence_chip(ev_slug: &'static str, label: &'static str, active: bool, p: Palette) -> El {
    let fg: Color = if active { p.accent } else { p.text_secondary };
    let bg: Color = if active { p.accent_soft } else { p.well };
    let border: Color = if active {
        p.accent.alpha(0.45)
    } else {
        p.border
    };

    row()
        .key(format!("ev-chip-{ev_slug}"))
        .role("tab")
        .label(format!("Evidence: {label}"))
        .checked(active)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(999.0)
        .fill(bg)
        .border(p.hair, border)
        .focusable(true)
        .hover(if active { p.accent_soft } else { p.hover })
        .press(p.press)
        .on_press(move |s: &mut AppState| {
            let (tier, _) = parse_tier_and_evidence(&s.optimize_tier);
            s.optimize_tier = encode_tier_and_evidence(tier, ev_slug);
        })
        .child(text_static(label).font(T_MICRO).color(fg).a11y_hidden())
}

fn render_evidence_chips(s: &AppState, active_evidence: &str, p: Palette) -> El {
    let has_harmful = s
        .tweaks
        .iter()
        .any(|t| !t.category.eq_ignore_ascii_case("apps") && t.evidence == Evidence::Harmful);

    let mut chips = row()
        .key("optimize-evidence-chips")
        .role("tablist")
        .label("Filter by evidence")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(text_static("Evidence").font(T_MICRO).color(p.text_muted))
        .child(evidence_chip("all", "All", active_evidence == "all", p))
        .child(evidence_chip(
            "measured",
            "Measured",
            active_evidence == "measured",
            p,
        ))
        .child(evidence_chip(
            "recommended",
            "Recommended",
            active_evidence == "recommended",
            p,
        ))
        .child(evidence_chip(
            "situational",
            "Situational",
            active_evidence == "situational",
            p,
        ));

    if has_harmful || active_evidence == "harmful" {
        chips = chips.child(evidence_chip(
            "harmful",
            "Harmful",
            active_evidence == "harmful",
            p,
        ));
    }

    chips
}

fn category_chip(cat_slug: &str, label: &str, active: bool, p: Palette) -> El {
    let target = cat_slug.to_owned();
    let fg: Color = if active { p.accent } else { p.text_secondary };
    let bg: Color = if active { p.accent_soft } else { p.well };
    let border: Color = if active {
        p.accent.alpha(0.45)
    } else {
        p.border
    };

    row()
        .key(format!("cat-chip-{cat_slug}"))
        .role("tab")
        .label(label.to_owned())
        .checked(active)
        .h(28.0)
        .px(10.0)
        .center()
        .radius(999.0)
        .fill(bg)
        .border(p.hair, border)
        .focusable(true)
        .hover(if active { p.accent_soft } else { p.hover })
        .press(p.press)
        .on_press(move |s: &mut AppState| {
            s.optimize_category = target.clone();
        })
        .child(text(label).font(T_MICRO).color(fg).a11y_hidden())
}

fn render_filter_bar(s: &AppState, query: &str, p: Palette, window_w: f32) -> El {
    let mut search_box = row()
        .key("optimize-search-box")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(34.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(radius::MD)
        .fill(p.well)
        .border(p.hair, p.border_strong)
        .child(icon_search(p.text_muted, 14.0))
        .child(
            text_input(&s.optimize_search, T_BODY)
                .key("input-optimize-search")
                .label("Search tweaks")
                .single_line()
                .input_mode(InputMode::Search)
                .placeholder(
                    "Search tweaks by name, category, or description…",
                    p.text_muted,
                )
                .color(p.text)
                .caret(p.accent, p.accent.alpha(0.25))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.optimize_search)
                .on_input_change(|s: &mut AppState, _tx| {
                    s.optimize_search_text = s.optimize_search.text.clone();
                }),
        );

    if !query.is_empty() {
        search_box = search_box.child(icon_button(
            "btn-optimize-clear-search",
            "Clear search",
            icon_close(p.text_secondary, 12.0),
            false,
            None,
            p,
            true,
            |s, _| {
                s.optimize_search.clear();
                s.optimize_search_text.clear();
            },
        ));
    }

    let (active_tier, active_evidence) = parse_tier_and_evidence(&s.optimize_tier);
    let tier_items = [
        ("tier-all", "All", active_tier == "all"),
        ("tier-safe", "Safe", active_tier == "safe"),
        ("tier-moderate", "Moderate", active_tier == "moderate"),
        ("tier-expert", "Expert", active_tier == "expert"),
    ];
    let tier_control = segmented_control("optimize-tier-filter", &tier_items, p, |s, idx| {
        let next_tier = match idx {
            1 => "safe",
            2 => "moderate",
            3 => "expert",
            _ => "all",
        };
        let (_, ev) = parse_tier_and_evidence(&s.optimize_tier);
        s.optimize_tier = encode_tier_and_evidence(next_tier, ev);
    });

    let top_controls = if window_w >= 860.0 {
        row()
            .key("optimize-search-tier-row")
            .w_full()
            .gap(10.0)
            .center_y()
            .child(search_box)
            .child(tier_control)
    } else {
        col()
            .key("optimize-search-tier-row")
            .w_full()
            .gap(10.0)
            .child(search_box)
            .child(row().w_full().child(tier_control))
    };

    card_container("optimize-filters-card", p)
        .child(top_controls)
        .child(render_category_chips(s, p))
        .child(render_evidence_chips(s, active_evidence, p))
}

fn render_tweak_card(s: &AppState, tweak: &TweakSummary, p: Palette) -> El {
    let is_pending = s.is_tweak_pending(&tweak.id);
    let can_stage = matches!(tweak.state, TweakState::NotApplied | TweakState::Partial);
    let can_toggle = !s.is_change_busy() && (can_stage || is_pending);
    let id_for_toggle = tweak.id.clone();
    let id_for_details = tweak.id.clone();

    let checkbox = checkbox_control(
        format!("chk-tweak-{}", tweak.id),
        tweak.title.clone(),
        is_pending,
        can_toggle,
        p,
        move |s, _| s.toggle_tweak(&id_for_toggle),
    )
    .grow(1.0)
    .shrink()
    .min_w(0.0);

    let mut right_actions = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(state_pill(tweak.state, p));
    if tweak.left_out {
        right_actions = right_actions.child(badge_pill("Left out", p.text_secondary, p.well, p));
    }
    if tweak.state == TweakState::Applied && tweak.left_out {
        let id_for_add_back = tweak.id.clone();
        right_actions = right_actions.child(compact_button(
            format!("btn-add-back-setup-{}", tweak.id),
            "Add back to setup",
            BtnTone::Neutral,
            p,
            s.elevated && !s.is_change_busy(),
            move |s, _| s.add_left_out_tweak_to_setup(&id_for_add_back),
        ));
    }
    right_actions = right_actions.child(compact_button(
        format!("btn-tweak-details-{}", tweak.id),
        "Details",
        BtnTone::Subtle,
        p,
        true,
        move |s, _| s.open_tweak_details(&id_for_details),
    ));

    let mut meta_pills = row()
        .key(format!("tweak-meta-{}", tweak.id))
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(badge_pill(
            format_category_label(&tweak.category),
            p.text_secondary,
            p.well,
            p,
        ))
        .child(tier_pill(tweak.tier, p))
        .child(evidence_pill(tweak.evidence, p))
        .child(vanguard_pill(tweak.vanguard, p));

    if tweak.requires_reboot {
        meta_pills = meta_pills.child(badge_pill("Restart", p.amber, p.amber.alpha(0.14), p));
    }
    if is_pending {
        meta_pills = meta_pills.child(badge_pill("Staged", p.accent, p.accent_soft, p));
    }

    let mut card = col()
        .key(format!("tweak-card-{}", tweak.id))
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(14.0)
        .continuous_corners()
        .fill(p.surface)
        .border(
            p.hair,
            if is_pending {
                p.accent.alpha(0.45)
            } else {
                p.border
            },
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .justify_between()
                .child(checkbox)
                .child(right_actions),
        )
        .child(
            text(tweak.description.as_str())
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    if let Some(ref reason) = tweak.state_reason
        && !reason.is_empty()
    {
        card = card.child(
            text(reason.as_str())
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    card.child(meta_pills)
}

/// Renders the Optimize screen with search, category/evidence chips, tier filter, and tweak cards.
pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    let query_raw = active_query(s).trim();
    let query_lower = query_raw.to_ascii_lowercase();
    let (active_tier, active_evidence) = parse_tier_and_evidence(&s.optimize_tier);

    let app_tweak_count = s
        .tweaks
        .iter()
        .filter(|t| t.category.eq_ignore_ascii_case("apps"))
        .count();
    let total = s
        .tweaks
        .iter()
        .filter(|t| !t.category.eq_ignore_ascii_case("apps"))
        .count();

    let matching: Vec<&TweakSummary> = s
        .tweaks
        .iter()
        .filter(|t| {
            matches_filters(
                t,
                &query_lower,
                &s.optimize_category,
                active_tier,
                active_evidence,
            )
        })
        .collect();

    let matched = matching.len();
    let is_filtered = !query_lower.is_empty()
        || s.optimize_category != "all"
        || active_tier != "all"
        || active_evidence != "all";

    let count_label = if is_filtered {
        format!("{matched} of {total} tweaks")
    } else if total == 1 {
        "1 tweak".to_owned()
    } else {
        format!("{total} tweaks")
    };

    let mut header_pills =
        row()
            .gap(6.0)
            .center_y()
            .child(badge_pill(count_label, p.text_secondary, p.well, p));

    let pending = s.pending_tweak_count();
    if pending > 0 {
        header_pills = header_pills.child(badge_pill(
            format!("{pending} staged"),
            p.accent,
            p.accent_soft,
            p,
        ));
    }

    let header = row()
        .key("optimize-header")
        .w_full()
        .gap(12.0)
        .items_start()
        .justify_between()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(text_static("Optimize").font(T_PAGE_TITLE).color(p.text))
                .child(
                    text_static(
                        "Browse measured Windows 11 optimizations by category, risk tier, and evidence.",
                    )
                    .font(T_BODY)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
                ),
        )
        .child(header_pills);

    let body = if matching.is_empty() {
        if s.tweaks.is_empty() && s.loading_initial {
            card_container("optimize-loading", p).child(
                text_static("Loading optimization catalog…")
                    .font(T_LABEL)
                    .color(p.text_secondary),
            )
        } else {
            empty_state(
                "optimize-empty-state",
                icon_search(p.text_muted, 20.0),
                "No matching tweaks",
                "Try adjusting your search query or resetting the category, tier, and evidence filters.",
                p,
                is_filtered.then(|| {
                    compact_button(
                        "btn-optimize-reset-filters",
                        "Reset filters",
                        BtnTone::Neutral,
                        p,
                        true,
                        |s, _| {
                            s.optimize_search.clear();
                            s.optimize_search_text.clear();
                            s.optimize_category = "all".to_owned();
                            s.optimize_tier = "all".to_owned();
                        },
                    )
                }),
            )
        }
    } else {
        let mut list = col().key("optimize-tweak-list").w_full().gap(10.0);
        for tweak in matching {
            list = list.child(render_tweak_card(s, tweak, p));
        }
        list
    };

    let mut page = col()
        .key("screen-optimize")
        .w_full()
        .gap(16.0)
        .child(header)
        .child(render_filter_bar(s, query_raw, p, window_w));

    if app_tweak_count > 0 || !s.apps.is_empty() {
        let apps_caption = if app_tweak_count > 0 {
            format!(
                "{} app removal {} managed on the Apps screen.",
                app_tweak_count,
                if app_tweak_count == 1 {
                    "tweak is"
                } else {
                    "tweaks are"
                }
            )
        } else {
            "Built-in Windows app removals are managed on the Apps screen.".to_owned()
        };
        page = page.child(
            row()
                .key("optimize-apps-link-card")
                .w_full()
                .px(14.0)
                .py(11.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .radius(12.0)
                .continuous_corners()
                .fill(p.surface)
                .border(p.hair, p.border)
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(icon_apps(p.accent, 15.0))
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text_static("Looking for Windows apps?")
                                        .font(T_ROW)
                                        .color(p.text),
                                )
                                .child(
                                    text(apps_caption)
                                        .font(T_CAPTION)
                                        .color(p.text_secondary)
                                        .w_full()
                                        .wrap(),
                                ),
                        ),
                )
                .child(compact_button(
                    "btn-optimize-open-apps",
                    "Open Apps",
                    BtnTone::Subtle,
                    p,
                    true,
                    |s, _| s.navigate(Route::Apps),
                )),
        );
    }

    page.child(body)
}
