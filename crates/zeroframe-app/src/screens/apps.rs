use crate::components::{
    BtnTone, badge_pill, callout_banner, card_container, checkbox_control, compact_button,
    empty_state,
};
use crate::icons::{icon_apps, icon_close, icon_refresh, icon_search, icon_shield};
use crate::state::AppState;
use crate::theme::{
    Palette, T_BODY, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO, T_PAGE_TITLE, T_ROW,
    T_SECTION,
};
use rune::tok::radius;
use rune::{Color, El, InputMode, col, row, text, text_input, text_static};
use zeroframe_core::api::dto::{AppEntry, AppRating, Tier, TweakState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppGroup {
    Safe,
    Optional,
    MoreInstalled,
    AlreadyInPlace,
    Protected,
}

impl AppGroup {
    const ALL: [AppGroup; 5] = [
        AppGroup::Safe,
        AppGroup::Optional,
        AppGroup::MoreInstalled,
        AppGroup::AlreadyInPlace,
        AppGroup::Protected,
    ];

    fn id(self) -> &'static str {
        match self {
            AppGroup::Safe => "safe",
            AppGroup::Optional => "optional",
            AppGroup::MoreInstalled => "more",
            AppGroup::AlreadyInPlace => "applied",
            AppGroup::Protected => "protected",
        }
    }

    fn label(self) -> &'static str {
        match self {
            AppGroup::Safe => "Safe to remove",
            AppGroup::Optional => "Optional",
            AppGroup::MoreInstalled => "More installed apps",
            AppGroup::AlreadyInPlace => "Already in place",
            AppGroup::Protected => "Protected",
        }
    }

    fn chip_label(self) -> &'static str {
        match self {
            AppGroup::Safe => "Safe to remove",
            AppGroup::Optional => "Optional",
            AppGroup::MoreInstalled => "More installed",
            AppGroup::AlreadyInPlace => "Already in place",
            AppGroup::Protected => "Protected",
        }
    }
}

fn classify_group(app: &AppEntry) -> AppGroup {
    if app.guarded {
        AppGroup::Protected
    } else if app.state == Some(TweakState::Applied) {
        AppGroup::AlreadyInPlace
    } else if app.package {
        AppGroup::MoreInstalled
    } else if app.tier == Some(Tier::Safe) {
        AppGroup::Safe
    } else {
        AppGroup::Optional
    }
}

fn has_work(app: &AppEntry) -> bool {
    matches!(
        app.state,
        Some(TweakState::NotApplied | TweakState::Partial)
    )
}

fn matches_query(app: &AppEntry, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    app.title.to_ascii_lowercase().contains(query_lower)
        || app.description.to_ascii_lowercase().contains(query_lower)
        || app
            .reason
            .as_deref()
            .is_some_and(|r| r.to_ascii_lowercase().contains(query_lower))
        || app
            .packages
            .iter()
            .any(|pkg| pkg.to_ascii_lowercase().contains(query_lower))
}

fn active_query(s: &AppState) -> &str {
    if !s.apps_search.text.is_empty() {
        s.apps_search.text.as_str()
    } else {
        s.apps_search_text.as_str()
    }
}

fn rating_or_tier_badge(app: &AppEntry, p: Palette) -> (&'static str, Color, Color) {
    if app.guarded {
        return ("Protected", p.text_secondary, p.control_bg);
    }
    if app.package {
        return match app.rating {
            Some(AppRating::Safe) => ("Rated safe", p.emerald, p.emerald.alpha(0.14)),
            Some(AppRating::Optional) => ("Rated optional", p.amber, p.amber.alpha(0.14)),
            Some(AppRating::Unsafe) => ("Rated unsafe", p.crimson, p.crimson.alpha(0.14)),
            None => ("Not rated", p.text_muted, p.control_bg),
        };
    }
    match app.tier {
        Some(Tier::Safe) => ("Safe", p.emerald, p.emerald.alpha(0.14)),
        Some(Tier::Moderate) => ("Moderate", p.amber, p.amber.alpha(0.14)),
        Some(Tier::Expert) => ("Expert", p.crimson, p.crimson.alpha(0.14)),
        None => ("Protected", p.text_secondary, p.control_bg),
    }
}

fn status_badge(app: &AppEntry, p: Palette) -> (&'static str, Color, Color) {
    if app.guarded {
        return ("Keep", p.text_secondary, p.control_bg);
    }
    match app.state {
        Some(TweakState::Applied) => ("Removed", p.emerald, p.emerald.alpha(0.14)),
        Some(TweakState::Partial) if app.selected => ("Selected", p.accent, p.accent_soft),
        Some(TweakState::Partial) => ("Partial", p.amber, p.amber.alpha(0.14)),
        Some(TweakState::NotApplied) if app.selected => ("Selected", p.accent, p.accent_soft),
        Some(TweakState::NotApplied) => ("Installed", p.text_secondary, p.control_bg),
        Some(TweakState::NotApplicable) => ("Not installed", p.text_muted, p.control_bg),
        Some(TweakState::Unknown) | None => ("Unknown", p.text_muted, p.control_bg),
    }
}

fn app_note(app: &AppEntry) -> String {
    match app.state {
        Some(TweakState::Unknown) => {
            if let Some(ref reason) = app.reason {
                format!("Can't check · {reason}")
            } else {
                "Can't check".to_owned()
            }
        }
        Some(TweakState::NotApplicable) => {
            if let Some(ref reason) = app.reason {
                format!("Doesn't apply here · {reason}")
            } else {
                "Doesn't apply here".to_owned()
            }
        }
        _ => {
            if let Some(ref reason) = app.reason {
                reason.clone()
            } else if app.state == Some(TweakState::Partial) {
                format!("Partly removed · {}", app.description)
            } else {
                app.description.clone()
            }
        }
    }
}

fn render_group_chip(
    id: &'static str,
    label: &'static str,
    count: usize,
    active: bool,
    p: Palette,
) -> El {
    let text_label = format!("{label} ({count})");
    let (bg, fg, border_col) = if active {
        (p.accent_soft, p.accent, p.accent.alpha(0.40))
    } else {
        (p.well, p.text_secondary, p.border)
    };

    row()
        .key(format!("chip-apps-group-{id}"))
        .role("button")
        .label(text_label.clone())
        .checked(active)
        .h(28.0)
        .px(10.0)
        .center()
        .radius(999.0)
        .fill(bg)
        .border(p.hair, border_col)
        .focusable(true)
        .hover(if active { p.accent_soft } else { p.hover })
        .press(p.press)
        .on_press(move |s: &mut AppState| {
            s.apps_group = id.to_owned();
        })
        .child(text(text_label).font(T_MICRO).color(fg).a11y_hidden())
}

fn render_app_row(
    app: &AppEntry,
    row_index: usize,
    elevated: bool,
    change_busy: bool,
    compact_layout: bool,
    p: Palette,
) -> El {
    let tweak_id = app.tweak_id.clone();
    let can_toggle = !app.guarded && tweak_id.is_some() && elevated && !change_busy;
    let row_key = tweak_id
        .as_deref()
        .map(|id| id.to_owned())
        .unwrap_or_else(|| format!("guarded-{row_index}"));

    let leading_control = if app.guarded {
        row()
            .key(format!("app-guarded-indicator-{row_key}"))
            .size(28.0, 28.0)
            .center()
            .radius(radius::SM)
            .fill(p.well)
            .border(p.hair, p.border)
            .a11y_hidden()
            .child(icon_shield(p.text_muted, 14.0))
    } else {
        let checkbox_toggle_id = tweak_id.clone();
        checkbox_control(
            format!("chk-app-{row_key}"),
            "",
            app.selected,
            can_toggle,
            p,
            move |s, _| {
                if let Some(ref id) = checkbox_toggle_id {
                    s.toggle_app(id);
                }
            },
        )
        .label(format!("Select {} for removal", app.title))
    };

    let pkg_line = if app.packages.is_empty() {
        None
    } else {
        Some(app.packages.join(", "))
    };
    let note = app_note(app);

    let (badge_label, badge_fg, badge_bg) = rating_or_tier_badge(app, p);
    let (st_label, st_fg, st_bg) = status_badge(app, p);

    let title_row = row().w_full().gap(6.0).center_y().child(
        text(app.title.as_str())
            .font(T_ROW)
            .color(p.text)
            .shrink()
            .truncate(),
    );

    let mut copy_col = col().grow(1.0).shrink().gap(3.0).child(title_row);

    if let Some(pkgs) = pkg_line {
        copy_col = copy_col.child(
            text(pkgs)
                .font(T_MONO)
                .color(p.text_muted)
                .w_full()
                .truncate(),
        );
    }

    if !note.is_empty() {
        copy_col = copy_col.child(
            text(note)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    }

    let mut meta_row = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(badge_pill(badge_label, badge_fg, badge_bg, p))
        .child(badge_pill(st_label, st_fg, st_bg, p));

    if let Some(details_id) = tweak_id {
        let title_for_a11y = app.title.clone();
        meta_row = meta_row.child(
            compact_button(
                format!("btn-app-details-{details_id}"),
                "Details",
                BtnTone::Subtle,
                p,
                true,
                move |s, _| s.open_tweak_details(&details_id),
            )
            .label(format!("Inspect details for {title_for_a11y}")),
        );
    }

    let highlighted = !app.guarded && app.selected && has_work(app);
    let row_fill = if highlighted {
        p.surface_raised
    } else {
        p.surface
    };
    let row_border = if highlighted {
        p.accent.alpha(0.32)
    } else {
        p.border
    };

    if compact_layout {
        col()
            .key(format!("app-row-{row_key}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .radius(10.0)
            .fill(row_fill)
            .border(p.hair, row_border)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(leading_control)
                    .child(copy_col),
            )
            .child(row().w_full().pl(28.0).child(meta_row))
    } else {
        row()
            .key(format!("app-row-{row_key}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(10.0)
            .center_y()
            .radius(10.0)
            .fill(row_fill)
            .border(p.hair, row_border)
            .child(leading_control)
            .child(copy_col)
            .child(meta_row)
    }
}

fn render_install_list_summary(selected_ready: &[&AppEntry], p: Palette) -> El {
    let mut grouped_lines: Vec<(&'static str, Vec<&AppEntry>)> = Vec::new();
    for group in [AppGroup::Safe, AppGroup::Optional, AppGroup::MoreInstalled] {
        let items: Vec<&AppEntry> = selected_ready
            .iter()
            .copied()
            .filter(|a| classify_group(a) == group)
            .collect();
        if !items.is_empty() {
            grouped_lines.push((group.label(), items));
        }
    }

    let review_ids: Vec<String> = selected_ready
        .iter()
        .filter_map(|a| a.tweak_id.clone())
        .collect();
    let count = selected_ready.len();
    let count_badge = format!("{count} {}", if count == 1 { "app" } else { "apps" });

    let mut card = card_container("apps-install-list-card", p).child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .justify_between()
            .flex_wrap()
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text_static("Selected removals")
                            .font(T_CARD_TITLE)
                            .color(p.text),
                    )
                    .child(badge_pill(count_badge, p.accent, p.accent_soft, p)),
            )
            .child(compact_button(
                "btn-apps-review",
                "Review changes",
                BtnTone::Accent,
                p,
                !review_ids.is_empty(),
                |s, _| s.stage_selected_apps_and_review(),
            )),
    );

    card = card.child(
        text_static(
            "These installed apps are queued for removal. Review the dry-run plan before Zeroframe makes any change.",
        )
        .font(T_CAPTION)
        .color(p.text_secondary)
        .w_full()
        .wrap(),
    );

    let mut groups_col = col().w_full().gap(8.0);
    for (group_idx, &(group_title, ref items)) in grouped_lines.iter().enumerate() {
        let mut group_box = col()
            .key(format!("install-list-group-{group_idx}"))
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(6.0)
            .radius(10.0)
            .fill(p.well)
            .border(p.hair, p.border)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(text_static(group_title).font(T_MICRO).color(p.text_muted))
                    .child(
                        text(format!("{}", items.len()))
                            .font(T_MONO)
                            .color(p.text_muted),
                    ),
            );

        for (item_idx, app) in items.iter().enumerate() {
            let pkg = app
                .packages
                .first()
                .map(String::as_str)
                .unwrap_or("Built-in package");
            group_box = group_box.child(
                row()
                    .key(format!("install-list-item-{group_idx}-{item_idx}"))
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .justify_between()
                    .child(
                        text(app.title.as_str())
                            .font(T_LABEL)
                            .color(p.text)
                            .shrink()
                            .truncate(),
                    )
                    .child(
                        text(pkg)
                            .font(T_MONO)
                            .color(p.text_muted)
                            .shrink()
                            .truncate(),
                    ),
            );
        }

        groups_col = groups_col.child(group_box);
    }

    card.child(groups_col)
}

pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    let compact_layout = window_w < 780.0;
    let raw_query = active_query(s);
    let query_trimmed = raw_query.trim();
    let query_lower = query_trimmed.to_ascii_lowercase();

    let total_picked = s.apps.iter().filter(|a| !a.guarded && a.selected).count();
    let total_protected = s.apps.iter().filter(|a| a.guarded).count();
    let selected_ready: Vec<&AppEntry> = s
        .apps
        .iter()
        .filter(|a| !a.guarded && a.selected && has_work(a) && a.tweak_id.is_some())
        .collect();

    let subtitle = if s.loading_initial && s.apps.is_empty() {
        "Reading installed Windows packages…".to_owned()
    } else if s.apps.is_empty() {
        "Select built-in Windows apps to remove or keep.".to_owned()
    } else {
        format!(
            "{total_picked} in your selection · {} ready to remove · {total_protected} protected",
            selected_ready.len()
        )
    };

    let refresh_btn = row()
        .key("btn-refresh-apps")
        .role("button")
        .label("Refresh apps")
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
        .on_press(|s: &mut AppState| s.refresh_apps())
        .child(icon_refresh(p.text_secondary, 14.0))
        .child(
            text_static("Refresh apps")
                .font(T_LABEL)
                .color(p.text)
                .a11y_hidden(),
        );

    let header = row()
        .key("apps-header")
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
                .child(text_static("Apps").font(T_PAGE_TITLE).color(p.text))
                .child(
                    text(subtitle)
                        .font(T_BODY)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(refresh_btn);

    // Search & group filter bar
    let mut search_box = row()
        .key("apps-search-box")
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.border_strong)
        .child(icon_search(p.text_muted, 14.0))
        .child(
            text_input(&s.apps_search, T_BODY)
                .key("input-apps-search")
                .label("Search apps")
                .single_line()
                .input_mode(InputMode::Search)
                .placeholder("Search apps or package names…", p.text_muted)
                .color(p.text)
                .caret(p.accent, p.accent.alpha(0.28))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut AppState| &mut s.apps_search)
                .on_input_change(|s: &mut AppState, _| {
                    s.apps_search_text = s.apps_search.text.clone();
                }),
        );

    if !raw_query.is_empty() {
        search_box = search_box.child(
            row()
                .key("btn-clear-apps-search")
                .role("button")
                .label("Clear search")
                .size(22.0, 22.0)
                .center()
                .radius(6.0)
                .fill(p.control_bg)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(|s: &mut AppState| {
                    s.apps_search.text.clear();
                    s.apps_search.anchor = 0;
                    s.apps_search.focus = 0;
                    s.apps_search_text.clear();
                })
                .child(icon_close(p.text_secondary, 12.0)),
        );
    }

    let search_matched: Vec<(usize, &AppEntry)> = s
        .apps
        .iter()
        .enumerate()
        .filter(|(_, app)| matches_query(app, &query_lower))
        .collect();

    let mut chips_row = row()
        .key("apps-group-filters")
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .child(render_group_chip(
            "all",
            "All",
            search_matched.len(),
            s.apps_group == "all",
            p,
        ));

    for group in AppGroup::ALL {
        let count = search_matched
            .iter()
            .filter(|(_, app)| classify_group(app) == group)
            .count();
        chips_row = chips_row.child(render_group_chip(
            group.id(),
            group.chip_label(),
            count,
            s.apps_group == group.id(),
            p,
        ));
    }

    let filter_card = card_container("apps-filter-card", p)
        .child(search_box)
        .child(chips_row);

    let mut page = col()
        .key("screen-apps")
        .w_full()
        .gap(16.0)
        .child(header)
        .child(filter_card);

    if !s.elevated {
        page = page.child(callout_banner(
            "apps-admin-notice",
            BtnTone::Neutral,
            "Read-only selection",
            "Showing the default selection. Run Zeroframe as administrator to choose which apps to remove.",
            p,
            None,
        ));
    } else if s.is_change_busy() {
        page = page.child(callout_banner(
            "apps-busy-notice",
            BtnTone::Amber,
            "Changes are running",
            "Wait for the active operation to finish before changing app selections.",
            p,
            None,
        ));
    }

    if !selected_ready.is_empty() {
        page = page.child(render_install_list_summary(&selected_ready, p));
    }

    let change_busy = s.is_change_busy();
    let mut visible_total = 0usize;

    for group in AppGroup::ALL {
        if s.apps_group != "all" && s.apps_group != group.id() {
            continue;
        }
        let items: Vec<(usize, &AppEntry)> = search_matched
            .iter()
            .copied()
            .filter(|(_, app)| classify_group(app) == group)
            .collect();
        if items.is_empty() {
            continue;
        }
        visible_total += items.len();

        let mut section = card_container(format!("apps-group-section-{}", group.id()), p).child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(text_static(group.label()).font(T_SECTION).color(p.text))
                .child(badge_pill(
                    items.len().to_string(),
                    p.text_secondary,
                    p.well,
                    p,
                )),
        );

        let mut list = col().w_full().gap(6.0);
        for (orig_idx, app) in items {
            list = list.child(render_app_row(
                app,
                orig_idx,
                s.elevated,
                change_busy,
                compact_layout,
                p,
            ));
        }
        section = section.child(list);
        page = page.child(section);
    }

    if visible_total == 0 {
        let has_filters = !query_trimmed.is_empty() || s.apps_group != "all";
        let clear_btn = has_filters.then(|| {
            compact_button(
                "btn-apps-clear-filters",
                "Clear filters",
                BtnTone::Neutral,
                p,
                true,
                |s, _| {
                    s.apps_search.text.clear();
                    s.apps_search.anchor = 0;
                    s.apps_search.focus = 0;
                    s.apps_search_text.clear();
                    s.apps_group = "all".to_owned();
                },
            )
        });

        page = page.child(empty_state(
            "apps-empty-state",
            icon_apps(p.text_muted, 20.0),
            if has_filters {
                "No matching apps"
            } else {
                "No apps found"
            },
            if has_filters {
                "Try a different search term or switch back to the All group."
            } else {
                "Zeroframe did not find any manageable Windows app packages to display."
            },
            p,
            clear_btn,
        ));
    }

    page
}
