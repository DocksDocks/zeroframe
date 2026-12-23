use std::collections::{BTreeMap, BTreeSet};

use crate::components::{
    BtnTone, badge_pill, blockers_notice, callout_banner, card_container, compact_button,
    empty_state, explorer_notice, hairline, hero_cta_button, left_out_notice, progress_bar_full,
    status_dot, toggle_switch,
};
use crate::icons::{
    icon_alert, icon_check, icon_chevron_down, icon_chevron_right, icon_close, icon_info,
    icon_power, icon_refresh, icon_review, icon_shield, icon_undo, icon_update,
};
use crate::state::{AppState, ApplyStage, Route};
use crate::theme::{
    Palette, T_BODY, T_BODY_MEDIUM, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO,
    T_PAGE_TITLE, T_ROW, T_SECTION,
};
use rune::tok::radius;
use rune::{Color, El, ScrollSpec, col, el, row, text, text_static};
use zeroframe_core::api::dto::{
    AppEntry, PackagePreview, PlanItem, Tier, TweakScope, TweakState, TweakStepStatus, TweakSummary,
};

const CATEGORY_ORDER: &[(&str, &str)] = &[
    ("power", "Power"),
    ("security", "Security"),
    ("graphics", "Graphics"),
    ("nvidia", "NVIDIA"),
    ("valorant", "VALORANT"),
    ("input", "Input"),
    ("devices", "Devices"),
    ("drivers", "Drivers"),
    ("network", "Network"),
    ("memory", "Memory"),
    ("services", "Services"),
    ("telemetry", "Telemetry"),
    ("ai", "AI features"),
    ("ads", "Ads and suggestions"),
    ("gamebar", "Game Bar"),
    ("apps", "Apps"),
    ("shell", "Explorer and taskbar"),
    ("update", "Windows Update"),
    ("scan", "Scan fixes"),
];

fn category_label(id: &str) -> String {
    if let Some((_, label)) = CATEGORY_ORDER.iter().find(|(k, _)| *k == id) {
        return (*label).to_owned();
    }
    let mut chars = id.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Other".to_owned(),
    }
}

fn category_rank(id: &str) -> usize {
    CATEGORY_ORDER
        .iter()
        .position(|(k, _)| *k == id)
        .unwrap_or(CATEGORY_ORDER.len())
}

fn tier_badge(tier: Tier, p: Palette) -> (&'static str, Color, Color) {
    match tier {
        Tier::Safe => ("Safe", p.emerald, p.emerald.alpha(0.14)),
        Tier::Moderate => ("Moderate", p.amber, p.amber.alpha(0.14)),
        Tier::Expert => ("Expert", p.crimson, p.crimson.alpha(0.14)),
    }
}

fn scope_label(scope: TweakScope) -> &'static str {
    match scope {
        TweakScope::Machine => "Machine",
        TweakScope::User => "User",
        TweakScope::Session => "Session",
    }
}

fn plural(count: usize, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}

fn join_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn join_quoted(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| format!("\"{s}\"")).collect();
    join_list(&quoted)
}

fn distinct_strings(iter: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in iter {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn resolve_tweak_title(s: &AppState, id: &str) -> String {
    if let Some(item) = s
        .plan_preview
        .as_ref()
        .and_then(|p| p.items.iter().find(|i| i.id == id))
    {
        return item.title.clone();
    }
    if let Some(tweak) = s.tweaks.iter().find(|t| t.id == id) {
        return tweak.title.clone();
    }
    if let Some(app) = s.apps.iter().find(|a| a.tweak_id.as_deref() == Some(id)) {
        return app.title.clone();
    }
    id.to_owned()
}

fn render_install_packages_card(packages: &[&PackagePreview], p: Palette) -> El {
    let one = packages.len() == 1;
    let sources = distinct_strings(packages.iter().map(|pkg| pkg.source.clone()));
    let shared_source = (sources.len() == 1).then(|| sources[0].clone());
    let close_first = distinct_strings(
        packages
            .iter()
            .flat_map(|pkg| pkg.close_first.iter().cloned()),
    );
    let recheck = distinct_strings(packages.iter().flat_map(|pkg| pkg.recheck.iter().cloned()));

    let mut lead = format!(
        "Applying installs {}",
        if one { "this driver" } else { "these drivers" }
    );
    if let Some(ref src) = shared_source {
        lead.push_str(&format!(" from {src}"));
    }
    lead.push('.');
    if let Some(first) = packages.first()
        && !first.licence.trim().is_empty()
    {
        lead.push(' ');
        lead.push_str(first.licence.trim());
    }

    let mut card = card_container("review-install-list", p)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon_update(p.info, 16.0))
                        .child(
                            text_static("Driver & package installs")
                                .font(T_CARD_TITLE)
                                .color(p.text),
                        ),
                )
                .child(badge_pill(
                    plural(packages.len(), "package", "packages"),
                    p.info,
                    p.info.alpha(0.14),
                    p,
                )),
        )
        .child(
            text(lead)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    let mut list = col().w_full().gap(8.0);
    for (idx, pkg) in packages.iter().enumerate() {
        let publisher = pkg.publisher.trim();
        let mut version_line = if publisher.is_empty() {
            format!(
                "{} → {}, expected {}, {}",
                pkg.current, pkg.target, pkg.expected, pkg.download
            )
        } else {
            format!(
                "({publisher}) · {} → {}, expected {}, {}",
                pkg.current, pkg.target, pkg.expected, pkg.download
            )
        };
        if shared_source.is_none() && !pkg.source.trim().is_empty() {
            version_line.push_str(&format!(" from {}", pkg.source.trim()));
        }

        let mut notes = Vec::new();
        if pkg.restart {
            notes.push("Needs a restart.".to_owned());
        } else if pkg.may_restart {
            notes.push("May need a restart.".to_owned());
        }
        if let Some(ref dis) = pkg.disruption
            && !dis.trim().is_empty()
        {
            notes.push(format!("{}.", dis.trim().trim_end_matches('.')));
        }
        if !pkg.undo_note.trim().is_empty() {
            notes.push(pkg.undo_note.trim().to_owned());
        }

        let mut pkg_box = col()
            .key(format!("review-pkg-{idx}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(4.0)
            .radius(10.0)
            .fill(p.well)
            .border(p.hair, p.border)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        text(pkg.name.as_str())
                            .font(T_ROW)
                            .color(p.text)
                            .shrink()
                            .truncate(),
                    )
                    .child(if pkg.stays_on_undo {
                        badge_pill("Stays on undo", p.amber, p.amber.alpha(0.14), p)
                    } else {
                        badge_pill("Reversible", p.emerald, p.emerald.alpha(0.14), p)
                    }),
            )
            .child(
                text(version_line)
                    .font(T_MONO)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
            );

        if !notes.is_empty() {
            pkg_box = pkg_box.child(
                text(notes.join(" "))
                    .font(T_CAPTION)
                    .color(p.text_muted)
                    .w_full()
                    .wrap(),
            );
        }
        list = list.child(pkg_box);
    }

    card = card.child(list);

    if !close_first.is_empty() {
        card = card.child(
            text(format!(
                "Close {} before applying: installing a driver restarts the device.",
                join_list(&close_first)
            ))
            .font(T_CAPTION)
            .color(p.amber)
            .w_full()
            .wrap(),
        );
    }

    if !recheck.is_empty() {
        card = card.child(
            text(format!(
                "Then check {} again: a new driver can reset {}.",
                join_quoted(&recheck),
                if recheck.len() == 1 { "it" } else { "them" }
            ))
            .font(T_CAPTION)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        );
    }

    card
}

fn render_plan_item_row(
    item: &PlanItem,
    tweak: Option<&TweakSummary>,
    app: Option<&AppEntry>,
    is_added_dep: bool,
    removable: bool,
    p: Palette,
) -> El {
    let mut badges = row().gap(6.0).center_y().flex_wrap();

    if let Some(t) = tweak {
        let (tier_lbl, tier_fg, tier_bg) = tier_badge(t.tier, p);
        badges = badges
            .child(badge_pill(tier_lbl, tier_fg, tier_bg, p))
            .child(badge_pill(
                scope_label(t.scope),
                p.text_secondary,
                p.control_bg,
                p,
            ));
    } else if item.category == "apps" {
        badges = badges.child(badge_pill("App removal", p.info, p.info.alpha(0.14), p));
    }

    if item.package.is_some() {
        badges = badges.child(badge_pill("Driver install", p.info, p.info.alpha(0.14), p));
    }
    if item.requires_reboot {
        badges = badges.child(badge_pill("Restart", p.amber, p.amber.alpha(0.14), p));
    }
    if is_added_dep {
        badges = badges.child(badge_pill("Dependency", p.accent, p.accent_soft, p));
    }

    let summary_text = if let Some(ref pkg) = item.package {
        format!(
            "{}: {} → {} ({})",
            pkg.name, pkg.current, pkg.target, pkg.download
        )
    } else if let Some(t) = tweak {
        if let Some(ref reason) = t.state_reason {
            format!("{} · {reason}", t.description)
        } else {
            t.description.clone()
        }
    } else if let Some(a) = app {
        if !a.packages.is_empty() {
            format!("{} ({})", a.description, a.packages.join(", "))
        } else {
            a.description.clone()
        }
    } else {
        format!("Category: {}", category_label(&item.category))
    };

    let details_id = item.id.clone();
    let title_for_details = item.title.clone();
    let mut actions = row().gap(6.0).center_y().child(
        compact_button(
            format!("btn-review-details-{}", item.id),
            "Details",
            BtnTone::Subtle,
            p,
            true,
            move |s, _| s.open_tweak_details(&details_id),
        )
        .label(format!("Inspect details for {title_for_details}")),
    );

    if removable {
        let remove_id = item.id.clone();
        let remove_label = format!("Remove {} from plan", item.title);
        actions = actions.child(
            row()
                .key(format!("btn-review-remove-{}", item.id))
                .role("button")
                .label(remove_label)
                .size(28.0, 28.0)
                .center()
                .radius(7.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(move |s: &mut AppState| {
                    s.pending_tweak_ids.remove(&remove_id);
                    s.load_plan_preview();
                })
                .child(icon_close(p.text_secondary, 13.0)),
        );
    }

    let mut card = col()
        .key(format!("review-plan-item-{}", item.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(item.title.as_str())
                        .font(T_ROW)
                        .color(p.text)
                        .grow(1.0)
                        .shrink()
                        .truncate(),
                )
                .child(actions),
        )
        .child(badges)
        .child(
            text(summary_text)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    if let Some(ref pkg) = item.package
        && !pkg.undo_note.trim().is_empty()
    {
        card = card.child(
            text(pkg.undo_note.as_str())
                .font(T_MICRO)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    card
}

fn render_preview_mode(s: &AppState, p: Palette, _window_w: f32) -> El {
    let pending_count = s.pending_tweak_ids.len();
    let preview = s.plan_preview.as_ref();

    let subtitle = if s.preview_busy {
        "Building dry-run plan preview…".to_owned()
    } else if let Some(prev) = preview {
        let restarts = prev.items.iter().filter(|i| i.requires_reboot).count();
        if restarts > 0 {
            format!(
                "{} ready · {} {} a restart",
                plural(prev.items.len(), "change", "changes"),
                restarts,
                if restarts == 1 { "needs" } else { "need" }
            )
        } else {
            format!(
                "{} ready to apply",
                plural(prev.items.len(), "change", "changes")
            )
        }
    } else if pending_count == 0 {
        "Inspect staged changes, restore points, and driver updates before applying.".to_owned()
    } else {
        format!(
            "{} staged — refresh preview to inspect the exact dry-run plan.",
            plural(pending_count, "tweak", "tweaks")
        )
    };

    let refresh_enabled = !s.preview_busy && pending_count > 0;
    let refresh_btn = row()
        .key("btn-refresh-preview")
        .role("button")
        .label("Refresh preview")
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(radius::MD)
        .fill(if refresh_enabled {
            p.control_bg
        } else {
            p.control_bg.alpha(0.45)
        })
        .border(
            p.hair,
            if refresh_enabled {
                p.border_strong
            } else {
                p.border.alpha(0.5)
            },
        )
        .child(icon_refresh(
            if refresh_enabled {
                p.text_secondary
            } else {
                p.text_muted
            },
            14.0,
        ))
        .child(
            text_static(if s.preview_busy {
                "Refreshing…"
            } else {
                "Refresh preview"
            })
            .font(T_LABEL)
            .color(if refresh_enabled {
                p.text
            } else {
                p.text_muted
            })
            .a11y_hidden(),
        );
    let refresh_btn = if refresh_enabled {
        refresh_btn
            .focusable(true)
            .hover(p.hover)
            .press(p.press)
            .on_press(|s: &mut AppState| s.load_plan_preview())
    } else {
        refresh_btn
    };

    let header = row()
        .key("review-header")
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
                .child(
                    text_static("Review & apply")
                        .font(T_PAGE_TITLE)
                        .color(p.text),
                )
                .child(
                    text(subtitle)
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
                .flex_wrap()
                .child(compact_button(
                    "btn-review-edit-changes",
                    "Edit changes",
                    BtnTone::Subtle,
                    p,
                    true,
                    |s, _| s.navigate(Route::Optimize),
                ))
                .child(refresh_btn),
        );

    let mut page = col()
        .key("screen-review-preview")
        .w_full()
        .gap(16.0)
        .child(header);

    if let Some(ref acct_msg) = s.other_account {
        page = page.child(callout_banner(
            "review-other-account-notice",
            BtnTone::Amber,
            "Running under another account",
            acct_msg.as_str(),
            p,
            None,
        ));
    }

    if s.is_change_busy() {
        page = page.child(callout_banner(
            "review-change-busy-notice",
            BtnTone::Amber,
            "Changes are running",
            "Wait for the active operation to finish before starting another apply run.",
            p,
            None,
        ));
    }

    if let Some(ref err) = s.apply_run.error {
        page = page.child(callout_banner(
            "review-start-error",
            BtnTone::Danger,
            "Could not start apply run",
            err.as_str(),
            p,
            None,
        ));
    }

    // Empty state when nothing is staged
    if pending_count == 0 && preview.is_none() {
        let pending_apps = s.pending_app_count();
        let mut actions = row().gap(8.0).center_y().flex_wrap().child(compact_button(
            "btn-review-go-optimize",
            "Go to Optimize",
            BtnTone::Accent,
            p,
            true,
            |s, _| s.navigate(Route::Optimize),
        ));

        if pending_apps > 0 {
            let stage_app_ids: Vec<String> = s
                .apps
                .iter()
                .filter(|a| {
                    a.selected
                        && !a.guarded
                        && matches!(a.state, Some(TweakState::NotApplied | TweakState::Partial))
                })
                .filter_map(|a| a.tweak_id.clone())
                .collect();
            let stage_label = format!(
                "Stage {} selected {}",
                pending_apps,
                if pending_apps == 1 { "app" } else { "apps" }
            );
            actions = actions.child(compact_button(
                "btn-review-stage-apps",
                stage_label,
                BtnTone::Neutral,
                p,
                !stage_app_ids.is_empty(),
                move |s, _| {
                    for id in &stage_app_ids {
                        s.pending_tweak_ids.insert(id.clone());
                    }
                    s.load_plan_preview();
                },
            ));
        } else {
            actions = actions.child(compact_button(
                "btn-review-go-apps",
                "Browse Apps",
                BtnTone::Neutral,
                p,
                true,
                |s, _| s.navigate(Route::Apps),
            ));
        }

        return page.child(empty_state(
            "review-empty-state",
            icon_review(p.text_muted, 20.0),
            "Nothing to review yet",
            "Switch on tweaks in Optimize or select apps to remove, then return here to inspect the dry-run plan before applying.",
            p,
            Some(actions),
        ));
    }

    // Preview-derived notices: blockers, dependencies, warnings, driver packages
    if let Some(prev) = preview {
        if !prev.memory_integrity_blockers.is_empty() {
            page = page.child(blockers_notice(&prev.memory_integrity_blockers, p));
        }

        if !prev.added_dependencies.is_empty() {
            let dep_titles: Vec<String> = prev
                .added_dependencies
                .iter()
                .map(|id| resolve_tweak_title(s, id))
                .collect();
            page = page.child(callout_banner(
                "review-added-dependencies",
                BtnTone::Neutral,
                "Added required dependencies",
                format!(
                    "Zeroframe will also apply {}, which your staged picks depend on.",
                    join_quoted(&dep_titles)
                ),
                p,
                None,
            ));
        }

        if !prev.warnings.is_empty() {
            let mut warn_stack = col().key("review-warnings-stack").w_full().gap(8.0);
            for (idx, warning) in prev.warnings.iter().enumerate() {
                warn_stack = warn_stack.child(
                    row()
                        .key(format!("review-warning-{idx}"))
                        .role("status")
                        .w_full()
                        .px(12.0)
                        .py(10.0)
                        .gap(10.0)
                        .items_start()
                        .radius(10.0)
                        .fill(p.amber.alpha(0.13))
                        .border(p.hair, p.amber.alpha(0.34))
                        .child(el().pt(2.0).child(icon_alert(p.amber, 15.0)))
                        .child(
                            text(warning.as_str())
                                .font(T_CAPTION)
                                .color(p.text_secondary)
                                .grow(1.0)
                                .shrink()
                                .w_full()
                                .wrap(),
                        ),
                );
            }
            page = page.child(warn_stack);
        }

        let packages: Vec<&PackagePreview> = prev
            .items
            .iter()
            .filter_map(|item| item.package.as_ref())
            .collect();
        if !packages.is_empty() {
            page = page.child(render_install_packages_card(&packages, p));
        }
    }

    // Dry-run diff cards grouped by category
    let items_to_show: Vec<PlanItem> = match preview {
        Some(prev) => prev.items.clone(),
        None => s
            .pending_tweak_ids
            .iter()
            .map(|id| {
                if let Some(t) = s.tweaks.iter().find(|t| &t.id == id) {
                    PlanItem {
                        id: t.id.clone(),
                        title: t.title.clone(),
                        category: t.category.clone(),
                        requires_reboot: t.requires_reboot,
                        package: None,
                    }
                } else if let Some(a) = s.apps.iter().find(|a| a.tweak_id.as_deref() == Some(id)) {
                    PlanItem {
                        id: id.clone(),
                        title: a.title.clone(),
                        category: "apps".to_owned(),
                        requires_reboot: false,
                        package: None,
                    }
                } else {
                    PlanItem {
                        id: id.clone(),
                        title: id.clone(),
                        category: "other".to_owned(),
                        requires_reboot: false,
                        package: None,
                    }
                }
            })
            .collect(),
    };

    let added_dep_set: BTreeSet<&str> = preview
        .map(|prev| prev.added_dependencies.iter().map(String::as_str).collect())
        .unwrap_or_default();

    if s.preview_busy && preview.is_none() {
        page = page.child(callout_banner(
            "review-loading-preview",
            BtnTone::Neutral,
            "Checking current system values",
            "Reading the current PC state to build your dry-run change plan…",
            p,
            None,
        ));
    }

    let mut grouped: BTreeMap<(usize, String), Vec<&PlanItem>> = BTreeMap::new();
    for item in &items_to_show {
        let key = (category_rank(&item.category), item.category.clone());
        grouped.entry(key).or_default().push(item);
    }

    for ((_, cat_id), cat_items) in grouped {
        let cat_title = category_label(&cat_id);
        let mut section = card_container(format!("review-category-{cat_id}"), p).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(text(cat_title).font(T_SECTION).color(p.text))
                .child(badge_pill(
                    cat_items.len().to_string(),
                    p.text_secondary,
                    p.well,
                    p,
                )),
        );

        let mut list = col().w_full().gap(8.0);
        for item in cat_items {
            let tweak = s.tweaks.iter().find(|t| t.id == item.id);
            let app = s
                .apps
                .iter()
                .find(|a| a.tweak_id.as_deref() == Some(item.id.as_str()));
            let is_dep = added_dep_set.contains(item.id.as_str());
            let removable = s.pending_tweak_ids.contains(&item.id);
            list = list.child(render_plan_item_row(item, tweak, app, is_dep, removable, p));
        }

        section = section.child(list);
        page = page.child(section);
    }

    // Options & prominent Apply action card
    let has_pending_items = !items_to_show.is_empty() && pending_count > 0;
    let can_apply = s.elevated && !s.preview_busy && !s.is_change_busy() && has_pending_items;

    let mut apply_card = card_container("review-apply-action-card", p)
        .border(p.hair, p.border_strong)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon_shield(p.emerald, 16.0))
                        .child(
                            text_static("Ready to apply")
                                .font(T_CARD_TITLE)
                                .color(p.text),
                        ),
                )
                .child(badge_pill(
                    plural(items_to_show.len(), "change", "changes"),
                    p.accent,
                    p.accent_soft,
                    p,
                )),
        )
        .child(
            text_static(
                "Zeroframe captures each original value before changing it so every batch can be undone from History.",
            )
            .font(T_CAPTION)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        )
        .child(hairline("review-apply-options-div", p))
        .child(toggle_switch(
            "tgl-review-skip-restore-point",
            "Skip restore point",
            s.apply_run.skip_restore_point,
            !s.is_change_busy(),
            p,
            |s, _| {
                s.apply_run.skip_restore_point = !s.apply_run.skip_restore_point;
            },
        ));

    if s.apply_run.skip_restore_point {
        apply_card = apply_card.child(
            text_static(
                "No Windows restore point will be created before applying. History will still record snapshots for each change.",
            )
            .font(T_CAPTION)
            .color(p.amber)
            .w_full()
            .wrap(),
        );
    }

    if !s.elevated {
        apply_card = apply_card.child(
            row()
                .key("review-admin-hint")
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .fill(p.amber.alpha(0.12))
                .border(p.hair, p.amber.alpha(0.32))
                .child(icon_alert(p.amber, 14.0))
                .child(
                    text_static(
                        "Requires administrator rights — restart Zeroframe as administrator to apply changes.",
                    )
                    .font(T_CAPTION)
                    .color(p.amber)
                    .grow(1.0)
                    .shrink()
                    .w_full()
                    .wrap(),
                ),
        );
    }

    let apply_btn = hero_cta_button(
        "btn-apply-changes",
        "Apply changes",
        p.accent,
        p.accent_hi,
        can_apply,
        p,
        |s, _| {
            let skip = s.apply_run.skip_restore_point;
            s.start_apply(skip);
        },
    );

    apply_card = apply_card.child(apply_btn);
    page.child(apply_card)
}

fn step_status_visual(status: TweakStepStatus, p: Palette) -> (El, &'static str, Color, Color) {
    match status {
        TweakStepStatus::Running => (status_dot(p.accent), "Running", p.accent, p.accent_soft),
        TweakStepStatus::Done => (
            icon_check(p.emerald, 14.0),
            "Done",
            p.emerald,
            p.emerald.alpha(0.14),
        ),
        TweakStepStatus::Skipped => (
            icon_info(p.text_muted, 14.0),
            "Skipped",
            p.text_muted,
            p.control_bg,
        ),
        TweakStepStatus::Failed => (
            icon_alert(p.crimson, 14.0),
            "Failed",
            p.crimson,
            p.crimson.alpha(0.14),
        ),
    }
}

fn render_apply_run_mode(s: &AppState, p: Palette, _window_w: f32) -> El {
    let run = &s.apply_run;
    let finished = run.finished.as_ref();
    let rp_error = finished.and_then(|f| f.restore_point_error.as_deref());
    let run_error = finished.and_then(|f| f.error.as_deref());
    let restore_point_failed = rp_error.is_some() && run.steps.is_empty();

    let done_count = run
        .steps
        .iter()
        .filter(|st| st.status == TweakStepStatus::Done)
        .count();
    let failed_count = run
        .steps
        .iter()
        .filter(|st| st.status == TweakStepStatus::Failed)
        .count();
    let skipped_count = run
        .steps
        .iter()
        .filter(|st| st.status == TweakStepStatus::Skipped)
        .count();

    let total = run.total.max(run.steps.len());
    let completed = run.completed.min(total);

    let (stage_badge_label, stage_fg, stage_bg, title_text, subtitle_text) = if run.starting {
        (
            "Creating restore point",
            p.accent,
            p.accent_soft,
            "Starting apply run",
            "Handing staged changes to the Zeroframe host…".to_owned(),
        )
    } else {
        match run.stage {
            ApplyStage::RestorePoint => (
                "Creating restore point",
                p.accent,
                p.accent_soft,
                "Creating restore point",
                "Nothing changes on this PC until Windows has saved the restore point.".to_owned(),
            ),
            ApplyStage::Running => (
                "Applying changes",
                p.accent,
                p.accent_soft,
                "Applying changes",
                format!("{completed} of {total} steps completed"),
            ),
            ApplyStage::Finished => {
                if restore_point_failed {
                    (
                        "Complete",
                        p.crimson,
                        p.crimson.alpha(0.14),
                        "Restore point failed",
                        "Nothing changed on this PC.".to_owned(),
                    )
                } else if run_error.is_some() {
                    (
                        "Complete",
                        p.crimson,
                        p.crimson.alpha(0.14),
                        "Apply run stopped with an error",
                        format!(
                            "{done_count} applied · {failed_count} failed · {skipped_count} skipped"
                        ),
                    )
                } else if failed_count > 0 {
                    (
                        "Complete",
                        p.amber,
                        p.amber.alpha(0.14),
                        "Completed with errors",
                        format!(
                            "{done_count} applied · {failed_count} failed · {skipped_count} skipped"
                        ),
                    )
                } else if finished.is_some_and(|f| !f.journaled) && done_count == 0 {
                    (
                        "Complete",
                        p.emerald,
                        p.emerald.alpha(0.14),
                        "No changes needed",
                        "Every selected change was already in place.".to_owned(),
                    )
                } else {
                    (
                        "Complete",
                        p.emerald,
                        p.emerald.alpha(0.14),
                        "Changes applied",
                        format!("{done_count} applied · {skipped_count} skipped"),
                    )
                }
            }
            ApplyStage::Cancelled => (
                "Cancelled",
                p.amber,
                p.amber.alpha(0.14),
                "Apply run cancelled",
                format!("{done_count} applied before cancellation"),
            ),
            ApplyStage::Idle => (
                "Complete",
                p.text_secondary,
                p.control_bg,
                "Review & apply",
                String::new(),
            ),
        }
    };

    let header = row()
        .key("apply-run-header")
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
                .child(text_static(title_text).font(T_PAGE_TITLE).color(p.text))
                .child(
                    text(subtitle_text)
                        .font(T_BODY)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(badge_pill(stage_badge_label, stage_fg, stage_bg, p));

    let mut page = col()
        .key("screen-review-apply-run")
        .w_full()
        .gap(16.0)
        .child(header);

    // Restore point card
    let mut rp_card = card_container("apply-restore-point-card", p);
    if let Some(err_msg) = rp_error {
        let can_retry = !s.is_change_busy();
        rp_card = rp_card
            .border(p.hair, p.crimson.alpha(0.38))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(icon_alert(p.crimson, 16.0))
                            .child(
                                text_static("Windows restore point failed")
                                    .font(T_CARD_TITLE)
                                    .color(p.crimson),
                            ),
                    )
                    .child(badge_pill(
                        "Failed",
                        p.crimson,
                        p.crimson.alpha(0.14),
                        p,
                    )),
            )
            .child(
                text(err_msg)
                    .font(T_CAPTION)
                    .color(p.crimson)
                    .w_full()
                    .wrap(),
            )
            .child(
                text_static(
                    "No tweaks were applied. You can retry with a restore point, or skip it and continue — History will still record snapshots for every change.",
                )
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
            )
            .child(
                row()
                    .key("apply-rp-failed-actions")
                    .w_full()
                    .pt(4.0)
                    .gap(8.0)
                    .flex_wrap()
                    .child(compact_button(
                        "btn-retry-apply",
                        "Retry",
                        BtnTone::Neutral,
                        p,
                        can_retry,
                        |s, _| s.retry_apply(false),
                    ))
                    .child(compact_button(
                        "btn-skip-restore-point",
                        "Skip restore point & continue",
                        BtnTone::Amber,
                        p,
                        can_retry,
                        |s, _| s.retry_apply(true),
                    )),
            );
    } else if run.skip_restore_point {
        rp_card = rp_card.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(icon_shield(p.text_muted, 16.0))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(
                            text_static("Restore point skipped")
                                .font(T_ROW)
                                .color(p.text),
                        )
                        .child(
                            text_static(
                                "Proceeding without a Windows restore point. History still captures snapshots for every applied change.",
                            )
                            .font(T_CAPTION)
                            .color(p.text_secondary)
                            .w_full()
                            .wrap(),
                        ),
                ),
        );
    } else if run.stage == ApplyStage::RestorePoint || run.starting {
        rp_card = rp_card.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(icon_shield(p.accent, 16.0))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(
                            text_static("Creating Windows restore point…")
                                .font(T_ROW)
                                .color(p.text),
                        )
                        .child(
                            text_static(
                                "Waiting for Windows System Restore before modifying settings.",
                            )
                            .font(T_CAPTION)
                            .color(p.text_secondary)
                            .w_full()
                            .wrap(),
                        ),
                )
                .child(badge_pill("In progress", p.accent, p.accent_soft, p)),
        );
    } else if let Some(ref rp) = run.restore_point {
        rp_card = rp_card.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .grow(1.0)
                        .shrink()
                        .child(icon_shield(p.emerald, 16.0))
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .gap(2.0)
                                .child(text_static("Restore point saved").font(T_ROW).color(p.text))
                                .child(
                                    text(format!("Batch {}", rp.batch_id))
                                        .font(T_MONO)
                                        .color(p.text_muted)
                                        .truncate(),
                                ),
                        ),
                )
                .child(badge_pill("Saved", p.emerald, p.emerald.alpha(0.14), p)),
        );
    } else {
        rp_card = rp_card.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(icon_shield(p.text_muted, 16.0))
                .child(
                    text_static("No restore point required for this run.")
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .grow(1.0)
                        .shrink()
                        .w_full()
                        .wrap(),
                ),
        );
    }
    page = page.child(rp_card);

    // Run error, recheck, explorer, left-out, and reboot notices
    if let Some(err_msg) = run_error {
        let full_msg = if finished.is_some_and(|f| f.journaled) {
            format!("{err_msg} Changes made before the error can be undone here or in History.")
        } else {
            err_msg.to_owned()
        };
        page = page.child(callout_banner(
            "apply-run-error-notice",
            BtnTone::Danger,
            "Apply run encountered an error",
            full_msg,
            p,
            None,
        ));
    }

    if let Some(fin) = finished {
        if !fin.recheck.is_empty() {
            page = page.child(callout_banner(
                "apply-run-recheck-notice",
                BtnTone::Amber,
                "Recheck recommended",
                format!(
                    "The new driver may have reset {}. Run Setup or Optimize again to re-apply {}.",
                    join_quoted(&fin.recheck),
                    if fin.recheck.len() == 1 { "it" } else { "them" }
                ),
                p,
                None,
            ));
        }

        if let Some(ref exp) = fin.explorer {
            page = page.child(explorer_notice(exp, p));
        }
    }

    // If an undo was performed on this finished run, surface its left_out / explorer notices too.
    if let Some(ref undo) = s.last_undo_outcome
        && run.batch_id.is_some()
        && undo.batch_id == run.batch_id
        && let Some(ref summary) = undo.summary
    {
        if !summary.left_out.is_empty() {
            page = page.child(left_out_notice(&summary.left_out, p));
        }
        if let Some(ref exp) = summary.explorer
            && finished.and_then(|f| f.explorer.as_ref()).is_none()
        {
            page = page.child(explorer_notice(exp, p));
        }
    }

    if run.show_reboot_prompt {
        page = page.child(callout_banner(
            "apply-run-reboot-notice",
            BtnTone::Amber,
            "Restart required",
            "Some applied changes take effect after Windows restarts. Save your open work before restarting.",
            p,
            None,
        ));
    }

    // Live progress card
    if !restore_point_failed {
        let fraction = if total > 0 {
            completed as f32 / total as f32
        } else if run.stage == ApplyStage::Finished {
            1.0
        } else if run.stage == ApplyStage::RestorePoint {
            0.12
        } else {
            0.05
        };
        let bar_color = if run_error.is_some() || failed_count > 0 {
            p.amber
        } else if run.stage == ApplyStage::Finished {
            p.emerald
        } else {
            p.accent
        };

        let current_label = if !run.current_title.is_empty()
            && matches!(run.stage, ApplyStage::Running | ApplyStage::RestorePoint)
        {
            run.current_title.clone()
        } else if run.stage == ApplyStage::RestorePoint || run.starting {
            "Waiting for restore point…".to_owned()
        } else if run.stage == ApplyStage::Finished {
            "All steps settled".to_owned()
        } else if run.stage == ApplyStage::Cancelled {
            "Stopped".to_owned()
        } else {
            "Preparing steps…".to_owned()
        };

        let progress_card = card_container("apply-progress-card", p)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .child(
                        text(current_label)
                            .font(T_BODY_MEDIUM)
                            .color(p.text)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                    )
                    .child(
                        text(format!("{completed} / {total}"))
                            .font(T_MONO)
                            .color(p.text_secondary),
                    ),
            )
            .child(progress_bar_full(
                "apply-run-progress",
                fraction,
                bar_color,
                p,
            ));

        page = page.child(progress_card);
    }

    // Step list card
    if !run.steps.is_empty() || !restore_point_failed {
        let mut steps_card = card_container("apply-steps-card", p).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text_static(
                        if matches!(run.stage, ApplyStage::Finished | ApplyStage::Cancelled) {
                            "Step results"
                        } else {
                            "Steps"
                        },
                    )
                    .font(T_SECTION)
                    .color(p.text),
                )
                .child(badge_pill(
                    plural(run.steps.len(), "step", "steps"),
                    p.text_secondary,
                    p.well,
                    p,
                )),
        );

        if run.steps.is_empty() {
            steps_card = steps_card.child(
                text_static("Waiting for the first change step…")
                    .font(T_CAPTION)
                    .color(p.text_muted)
                    .w_full()
                    .wrap(),
            );
        } else {
            let mut ordered: Vec<_> = run.steps.iter().collect();
            ordered.sort_by_key(|step| step.index);

            let mut list = col().w_full().gap(6.0);
            for step in ordered {
                let (icon, st_label, st_fg, st_bg) = step_status_visual(step.status, p);
                let step_title = resolve_tweak_title(s, &step.tweak_id);

                let mut text_col = col().grow(1.0).shrink().gap(2.0).child(
                    text(step_title)
                        .font(T_ROW)
                        .color(p.text)
                        .w_full()
                        .truncate(),
                );
                if let Some(ref msg) = step.message
                    && !msg.trim().is_empty()
                {
                    text_col = text_col.child(
                        text(msg.as_str())
                            .font(T_CAPTION)
                            .color(if step.status == TweakStepStatus::Failed {
                                p.crimson
                            } else {
                                p.text_secondary
                            })
                            .w_full()
                            .wrap(),
                    );
                }

                list = list.child(
                    row()
                        .key(format!("apply-step-{}", step.tweak_id))
                        .w_full()
                        .px(12.0)
                        .py(9.0)
                        .gap(10.0)
                        .center_y()
                        .radius(10.0)
                        .fill(p.well)
                        .border(
                            p.hair,
                            if step.status == TweakStepStatus::Failed {
                                p.crimson.alpha(0.32)
                            } else {
                                p.border
                            },
                        )
                        .child(row().size(18.0, 18.0).center().child(icon))
                        .child(text_col)
                        .child(badge_pill(st_label, st_fg, st_bg, p)),
                );
            }
            steps_card = steps_card.child(list);
        }

        page = page.child(steps_card);
    }

    // Collapsible output log card
    let log_toggle_label = format!(
        "Output log · {}",
        plural(run.log_lines.len(), "line", "lines")
    );
    let log_header = row()
        .key("btn-toggle-apply-log")
        .role("button")
        .label("Toggle apply output log")
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(radius::MD)
        .fill(p.well)
        .border(p.hair, p.border)
        .focusable(true)
        .hover(p.hover)
        .press(p.press)
        .on_press(|s: &mut AppState| s.toggle_apply_log())
        .child(
            text(log_toggle_label)
                .font(T_LABEL)
                .color(p.text_secondary)
                .a11y_hidden(),
        )
        .child(if run.log_expanded {
            icon_chevron_down(p.text_muted, 14.0)
        } else {
            icon_chevron_right(p.text_muted, 14.0)
        });

    let mut log_card = card_container("apply-log-card", p).child(log_header);
    if run.log_expanded {
        let mut lines_col = col()
            .key("apply-log-scroll")
            .w_full()
            .max_h(220.0)
            .min_h(0.0)
            .padding(10.0)
            .gap(4.0)
            .radius(8.0)
            .fill(p.well)
            .border(p.hair, p.border)
            .scroll(ScrollSpec::default());

        if run.log_lines.is_empty() {
            lines_col = lines_col.child(
                text_static("No log entries yet.")
                    .font(T_MONO)
                    .color(p.text_muted),
            );
        } else {
            for (idx, line) in run.log_lines.iter().enumerate() {
                lines_col = lines_col.child(
                    text(line.as_str())
                        .key(format!("apply-log-line-{idx}"))
                        .font(T_MONO)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                );
            }
        }
        log_card = log_card.child(lines_col);
    }
    page = page.child(log_card);

    // Post-run actions when Finished or Cancelled
    if matches!(run.stage, ApplyStage::Finished | ApplyStage::Cancelled) {
        let busy = s.is_change_busy();
        let undo_batch_id = finished
            .filter(|f| f.journaled && !f.batch_id.is_empty())
            .map(|f| f.batch_id.clone());

        let mut actions = row()
            .key("apply-post-run-actions")
            .w_full()
            .gap(8.0)
            .flex_wrap();

        if let Some(batch_id) = undo_batch_id {
            match s.history.iter().find(|b| b.id == batch_id) {
                Some(b) if b.in_effect == 0 => {
                    actions = actions.child(badge_pill("Undone", p.text_muted, p.control_bg, p));
                }
                Some(b) if b.readable && b.last_entry.is_some() && b.in_effect > 0 => {
                    let undo_enabled = s.elevated && !busy;
                    let mut undo_btn = row()
                        .key("btn-undo-this-run")
                        .role("button")
                        .label("Undo this run")
                        .h(32.0)
                        .px(12.0)
                        .gap(6.0)
                        .center_y()
                        .radius(radius::MD)
                        .fill(if undo_enabled {
                            p.crimson.alpha(0.14)
                        } else {
                            p.control_bg.alpha(0.45)
                        })
                        .border(
                            p.hair,
                            if undo_enabled {
                                p.crimson.alpha(0.38)
                            } else {
                                p.border
                            },
                        )
                        .child(icon_undo(
                            if undo_enabled {
                                p.crimson
                            } else {
                                p.text_muted
                            },
                            14.0,
                        ))
                        .child(
                            text_static("Undo this run")
                                .font(T_LABEL)
                                .color(if undo_enabled {
                                    p.crimson
                                } else {
                                    p.text_muted
                                })
                                .a11y_hidden(),
                        );
                    if undo_enabled {
                        undo_btn = undo_btn
                            .focusable(true)
                            .hover(p.crimson.alpha(0.22))
                            .press(p.crimson.alpha(0.30))
                            .on_press(move |s: &mut AppState| s.open_undo_batch(&batch_id));
                    }
                    actions = actions.child(undo_btn);
                }
                Some(_) => {}
                None => {
                    actions =
                        actions.child(badge_pill("Loading history…", p.text_muted, p.well, p));
                }
            }
        }

        if run.show_reboot_prompt {
            let restart_enabled = s.elevated && !busy && !s.is_applying_update();
            let mut restart_btn = row()
                .key("btn-request-restart")
                .role("button")
                .label("Restart PC")
                .h(32.0)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .fill(if restart_enabled {
                    p.amber
                } else {
                    p.amber.alpha(0.45)
                })
                .border(
                    p.hair,
                    if restart_enabled {
                        p.amber
                    } else {
                        p.amber.alpha(0.45)
                    },
                )
                .child(icon_power(p.text_on_accent, 14.0))
                .child(
                    text_static("Restart PC")
                        .font(T_LABEL)
                        .color(p.text_on_accent)
                        .a11y_hidden(),
                );
            if restart_enabled {
                restart_btn = restart_btn
                    .focusable(true)
                    .hover(Color::WHITE.alpha(0.10))
                    .press(Color::BLACK.alpha(0.14))
                    .on_press(|s: &mut AppState| s.request_restart());
            }
            actions = actions.child(restart_btn);
        }

        actions = actions
            .child(compact_button(
                "btn-view-history",
                "View history",
                BtnTone::Neutral,
                p,
                true,
                |s, _| s.navigate(Route::History),
            ))
            .child(compact_button(
                "btn-reset-apply-run",
                "Done",
                BtnTone::Accent,
                p,
                !busy,
                |s, _| s.reset_apply_run(),
            ));

        let footer_card = card_container("apply-post-run-card", p)
            .child(text_static("Next steps").font(T_SECTION).color(p.text))
            .child(actions);

        page = page.child(footer_card);
    }

    page
}

pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    if s.apply_run.stage == ApplyStage::Idle && !s.apply_run.starting {
        render_preview_mode(s, p, window_w)
    } else {
        render_apply_run_mode(s, p, window_w)
    }
}
