use crate::components::{
    BtnTone, badge_pill, callout_banner, compact_button, hairline, hero_cta_button, icon_button,
    modal_backdrop, progress_bar, segmented_control, status_dot, toggle_switch,
};
use crate::icons::{
    brand_mark, icon_alert, icon_apps, icon_checklist, icon_close, icon_external, icon_file_text,
    icon_folder, icon_game, icon_history, icon_info, icon_moon, icon_optimize, icon_overview,
    icon_review, icon_settings, icon_shield, icon_sun, icon_update,
};
use crate::state::{AppState, Route, UpdatePhase};
use crate::theme::{
    Palette, SIDEBAR_WIDTH, T_BODY, T_BRAND, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO,
    T_ROW, TITLEBAR_HEIGHT, ThemeMode,
};
use rune::tok::radius;
use rune::{
    ChromeInsets, Color, Current, El, ScrollSpec, col, el, memo, row, spacer, text, text_static,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_REPO_URL: &str = "https://github.com/DocksDocks/zeroframe";
const LICENSE_TEXT: &str = include_str!("../../../LICENSE");
const THIRD_PARTY_NOTICES_TEXT: &str = include_str!("../../../THIRD_PARTY_NOTICES.md");
const RUST_NOTICES_TEXT: &str = include_str!("../../../assets/licenses/RUST_NOTICES.txt");

/// Returns the combined license and third-party notices text embedded in `Zeroframe.exe`
/// (Zeroframe MIT license, `THIRD_PARTY_NOTICES.md`, and `assets/licenses/RUST_NOTICES.txt`).
pub fn embedded_licenses_text() -> String {
    format!(
        "Zeroframe License\n=================\n\n{}\n\nThird-Party Notices\n===================\n\n{}\n\nRust Crate Notices\n==================\n\n{}\n",
        LICENSE_TEXT.trim_end(),
        THIRD_PARTY_NOTICES_TEXT.trim_end(),
        RUST_NOTICES_TEXT.trim_end(),
    )
}

fn format_mb(bytes: u64) -> String {
    let tenths = ((bytes as f64 / (1024.0 * 1024.0)) * 10.0).round() as u64;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// Custom frameless titlebar with brand mark, optional emerald update button, status pill,
/// theme toggle, and settings gear button.
pub fn render_titlebar(
    s: &AppState,
    p: Palette,
    dark: bool,
    scale: f32,
    insets: ChromeInsets,
) -> El {
    let update_ver = s.available_update.as_ref().map(|u| u.version.as_str());
    let busy = s.is_change_busy();
    let elevated = s.elevated;

    memo(
        "titlebar",
        (
            dark,
            scale.to_bits(),
            elevated,
            busy,
            s.show_settings_modal,
            s.show_update_modal,
            update_ver,
            insets.leading.to_bits(),
            insets.trailing.to_bits(),
        ),
        || {
            let mut left = row()
                .key("titlebar-left")
                .gap(8.0)
                .center_y()
                .child(brand_mark(p))
                .child(text_static("Zeroframe").font(T_BRAND).color(p.text))
                .child(
                    text_static(concat!("v", env!("CARGO_PKG_VERSION")))
                        .font(T_CAPTION)
                        .color(p.text_muted),
                );

            if let Some(ver) = update_ver {
                let update_label = format!("Update available: v{ver}");
                left = left.child(
                    row().key("titlebar-update-wrap").no_window_drag().child(
                        row()
                            .key("btn-update")
                            .role("button")
                            .label(update_label)
                            .no_window_drag()
                            .size(26.0, 26.0)
                            .center()
                            .radius(7.0)
                            .fill(if s.show_update_modal {
                                p.emerald.alpha(0.28)
                            } else {
                                p.emerald.alpha(0.16)
                            })
                            .border(p.hair, p.emerald.alpha(0.45))
                            .focusable(true)
                            .hover(p.emerald.alpha(0.28))
                            .press(p.emerald.alpha(0.36))
                            .on_press(|s: &mut AppState| {
                                if s.available_update.is_some() {
                                    if matches!(s.update_phase, UpdatePhase::Failed { .. }) {
                                        s.update_phase = UpdatePhase::Idle;
                                    }
                                    s.open_update_modal();
                                }
                            })
                            .child(icon_update(p.emerald, 14.0)),
                    ),
                );
            }

            let mut right = row()
                .key("titlebar-right")
                .no_window_drag()
                .gap(6.0)
                .center_y();

            if busy {
                right = right.child(
                    row()
                        .key("titlebar-applying-pill")
                        .h(24.0)
                        .px(9.0)
                        .gap(6.0)
                        .center_y()
                        .radius(999.0)
                        .fill(p.amber.alpha(0.16))
                        .border(p.hair, p.amber.alpha(0.35))
                        .child(status_dot(p.amber))
                        .child(text_static("Applying…").font(T_MICRO).color(p.amber)),
                );
            } else if !elevated {
                right = right.child(badge_pill("Preview mode", p.amber, p.amber.alpha(0.14), p));
            }

            let theme_label = if dark {
                "Switch theme (dark active)"
            } else {
                "Switch theme (light active)"
            };
            let theme_btn = icon_button(
                "btn-theme",
                theme_label,
                if dark {
                    icon_sun(p.text_secondary, 15.0)
                } else {
                    icon_moon(p.text_secondary, 15.0)
                },
                false,
                None,
                p,
                true,
                |s, _| s.cycle_theme(),
            );

            let settings_btn = icon_button(
                "btn-settings",
                "Settings",
                icon_settings(
                    if s.show_settings_modal {
                        p.text
                    } else {
                        p.text_secondary
                    },
                    15.0,
                ),
                s.show_settings_modal,
                None,
                p,
                true,
                |s, _| {
                    if !s.is_applying_update() {
                        s.show_update_modal = false;
                    }
                    s.show_settings_modal = !s.show_settings_modal;
                },
            );

            right = right.child(theme_btn).child(settings_btn);

            row()
                .key("titlebar")
                .w_full()
                .h(TITLEBAR_HEIGHT)
                .center_y()
                .window_drag()
                .fill(p.bg)
                .border_sides([0.0, 0.0, p.hair, 0.0], p.border)
                .pl(insets.leading + 16.0)
                .pr(insets.trailing + 8.0)
                .gap(8.0)
                .child(left)
                .child(el().key("titlebar-spacer").grow(1.0))
                .child(right)
        },
    )
}

fn nav_item(
    key: &'static str,
    label: &'static str,
    route: Route,
    active: bool,
    icon: El,
    badge: Option<(String, bool)>,
    p: Palette,
) -> El {
    let a11y_label = match &badge {
        Some((count, _)) => format!("{label}, {count}"),
        None => label.to_owned(),
    };

    let mut item = row()
        .key(key)
        .role("button")
        .label(a11y_label)
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(radius::MD)
        .fill(if active {
            p.surface_raised
        } else {
            Color::TRANSPARENT
        })
        .border(p.hair, if active { p.border } else { Color::TRANSPARENT })
        .focusable(true)
        .hover(if active { p.surface_raised } else { p.hover })
        .press(p.press)
        .on_press(move |s: &mut AppState| s.navigate(route))
        .child(icon)
        .child(
            text_static(label)
                .font(if active { T_ROW } else { T_LABEL })
                .color(if active { p.text } else { p.text_secondary })
                .grow(1.0)
                .truncate()
                .a11y_hidden(),
        );

    if active {
        item = item.current(Current::Page);
    }

    if let Some((badge_text, highlighted)) = badge {
        let (fg, bg) = if highlighted {
            (p.text_on_accent, p.accent)
        } else {
            (p.text_secondary, p.control_bg)
        };
        item = item.child(
            row()
                .h(19.0)
                .px(6.5)
                .center()
                .radius(999.0)
                .fill(bg)
                .a11y_hidden()
                .child(text(badge_text).font(T_MICRO).color(fg)),
        );
    }

    item
}

/// Persistent left navigation sidebar with pending/attention badges, optional Games section,
/// and elevation + update status footer.
pub fn render_sidebar(s: &AppState, p: Palette) -> El {
    let pending_tweaks = s.pending_tweak_count();
    let pending_apps = s.pending_app_count();
    let total_pending = pending_tweaks + pending_apps;
    let attention = s.checklist_attention_count();
    let busy = s.is_change_busy();

    let icon_col = |r: Route| {
        if s.route == r { p.accent } else { p.text_muted }
    };

    let review_badge = if busy {
        Some(("…".to_owned(), true))
    } else if total_pending > 0 {
        Some((total_pending.to_string(), true))
    } else {
        None
    };

    let mut nav_list = col()
        .key("sidebar-nav-list")
        .w_full()
        .gap(2.0)
        .child(nav_item(
            "nav-overview",
            "Overview",
            Route::Overview,
            s.route == Route::Overview,
            icon_overview(icon_col(Route::Overview), 16.0),
            None,
            p,
        ))
        .child(nav_item(
            "nav-optimize",
            "Optimize",
            Route::Optimize,
            s.route == Route::Optimize,
            icon_optimize(icon_col(Route::Optimize), 16.0),
            (pending_tweaks > 0).then(|| (pending_tweaks.to_string(), false)),
            p,
        ))
        .child(nav_item(
            "nav-apps",
            "Apps",
            Route::Apps,
            s.route == Route::Apps,
            icon_apps(icon_col(Route::Apps), 16.0),
            (pending_apps > 0).then(|| (pending_apps.to_string(), false)),
            p,
        ))
        .child(nav_item(
            "nav-review",
            "Review",
            Route::Review,
            s.route == Route::Review,
            icon_review(icon_col(Route::Review), 16.0),
            review_badge,
            p,
        ))
        .child(nav_item(
            "nav-checklist",
            "Checklist",
            Route::Checklist,
            s.route == Route::Checklist,
            icon_checklist(icon_col(Route::Checklist), 16.0),
            (attention > 0).then(|| (attention.to_string(), false)),
            p,
        ))
        .child(nav_item(
            "nav-history",
            "History",
            Route::History,
            s.route == Route::History,
            icon_history(icon_col(Route::History), 16.0),
            None,
            p,
        ));

    if !s.games.is_empty() || s.route == Route::GameSession {
        let any_running = s.games.iter().any(|g| g.running);
        let game_badge = if any_running {
            Some(("Live".to_owned(), true))
        } else {
            None
        };
        nav_list = nav_list
            .child(el().key("sidebar-games-gap").h(10.0))
            .child(
                row()
                    .key("sidebar-games-heading")
                    .w_full()
                    .px(10.0)
                    .pb(4.0)
                    .child(text_static("GAMES").font(T_MICRO).color(p.text_muted)),
            )
            .child(nav_item(
                "nav-game-session",
                "Game session",
                Route::GameSession,
                s.route == Route::GameSession,
                icon_game(icon_col(Route::GameSession), 16.0),
                game_badge,
                p,
            ));
    }

    let elevation_row = if s.elevated {
        row()
            .key("sidebar-elevation")
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(radius::MD)
            .fill(p.emerald.alpha(0.10))
            .border(p.hair, p.emerald.alpha(0.24))
            .child(icon_shield(p.emerald, 14.0))
            .child(
                text_static("Admin active")
                    .font(T_CAPTION)
                    .color(p.emerald)
                    .truncate(),
            )
    } else {
        row()
            .key("sidebar-elevation")
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(radius::MD)
            .fill(p.amber.alpha(0.12))
            .border(p.hair, p.amber.alpha(0.28))
            .child(icon_alert(p.amber, 14.0))
            .child(
                text_static("Read-only preview")
                    .font(T_CAPTION)
                    .color(p.amber)
                    .truncate(),
            )
    };

    let mut footer = col()
        .key("sidebar-footer")
        .w_full()
        .gap(8.0)
        .pt(10.0)
        .child(hairline("sidebar-footer-div", p))
        .child(elevation_row);

    if let Some(ref acct) = s.other_account {
        footer = footer.child(
            row()
                .key("sidebar-other-account")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(6.0)
                .items_start()
                .radius(radius::MD)
                .fill(p.amber.alpha(0.12))
                .border(p.hair, p.amber.alpha(0.28))
                .child(icon_alert(p.amber, 13.0))
                .child(
                    text(format!("Other account: {acct}"))
                        .font(T_MICRO)
                        .color(p.amber)
                        .grow(1.0)
                        .shrink()
                        .w_full()
                        .wrap(),
                ),
        );
    }

    let update_action_label = if s.available_update.is_some() {
        "Update ready"
    } else if s.update_check_busy {
        "Checking…"
    } else {
        "Check updates"
    };
    let update_action_color = if s.available_update.is_some() {
        p.emerald
    } else {
        p.text_secondary
    };
    let update_shortcut_enabled = !s.update_check_busy && !s.is_applying_update();

    let mut update_btn = row()
        .key("sidebar-check-updates")
        .role("button")
        .label(update_action_label)
        .px(6.0)
        .py(3.0)
        .radius(radius::SM)
        .center_y()
        .gap(4.0);
    if update_shortcut_enabled {
        update_btn = update_btn
            .focusable(true)
            .hover(p.hover)
            .press(p.press)
            .on_press(|s: &mut AppState| {
                if s.available_update.is_some() {
                    if matches!(s.update_phase, UpdatePhase::Failed { .. }) {
                        s.update_phase = UpdatePhase::Idle;
                    }
                    s.open_update_modal();
                } else {
                    s.check_updates_manual();
                }
            });
    }
    update_btn = update_btn.child(
        text_static(update_action_label)
            .font(T_MICRO)
            .color(update_action_color)
            .a11y_hidden(),
    );

    footer = footer.child(
        row()
            .key("sidebar-version-row")
            .w_full()
            .px(4.0)
            .center_y()
            .justify_between()
            .child(
                text_static(concat!("v", env!("CARGO_PKG_VERSION")))
                    .font(T_MICRO)
                    .color(p.text_muted),
            )
            .child(update_btn),
    );

    col()
        .key("sidebar")
        .role("navigation")
        .label("Main navigation")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar_bg)
        .border_sides([0.0, p.hair, 0.0, 0.0], p.border)
        .px(10.0)
        .py(12.0)
        .gap(6.0)
        .child(nav_list)
        .child(spacer())
        .child(footer)
}

fn compact_nav_item(
    key: &'static str,
    label: &'static str,
    route: Route,
    active: bool,
    icon: El,
    badge: Option<(String, bool)>,
    p: Palette,
) -> El {
    let a11y_label = match &badge {
        Some((count, _)) => format!("{label}, {count}"),
        None => label.to_owned(),
    };

    let mut item = row()
        .key(key)
        .role("button")
        .label(a11y_label)
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(radius::MD)
        .fill(if active {
            p.surface_raised
        } else {
            Color::TRANSPARENT
        })
        .border(p.hair, if active { p.border } else { Color::TRANSPARENT })
        .focusable(true)
        .hover(if active { p.surface_raised } else { p.hover })
        .press(p.press)
        .on_press(move |s: &mut AppState| s.navigate(route))
        .child(icon)
        .child(
            text_static(label)
                .font(if active { T_ROW } else { T_LABEL })
                .color(if active { p.text } else { p.text_secondary })
                .a11y_hidden(),
        );

    if active {
        item = item.current(Current::Page);
    }

    if let Some((badge_text, highlighted)) = badge {
        let (fg, bg) = if highlighted {
            (p.text_on_accent, p.accent)
        } else {
            (p.text_secondary, p.control_bg)
        };
        item = item.child(
            row()
                .h(18.0)
                .px(6.0)
                .center()
                .radius(999.0)
                .fill(bg)
                .a11y_hidden()
                .child(text(badge_text).font(T_MICRO).color(fg)),
        );
    }

    item
}

/// Compact wrapping top navigation bar rendered when the window is narrower than 640pt
/// so navigation remains accessible when the sidebar is hidden.
pub fn render_compact_nav(s: &AppState, p: Palette) -> El {
    let pending_tweaks = s.pending_tweak_count();
    let pending_apps = s.pending_app_count();
    let total_pending = pending_tweaks + pending_apps;
    let attention = s.checklist_attention_count();
    let busy = s.is_change_busy();

    let icon_col = |r: Route| {
        if s.route == r { p.accent } else { p.text_muted }
    };

    let review_badge = if busy {
        Some(("…".to_owned(), true))
    } else if total_pending > 0 {
        Some((total_pending.to_string(), true))
    } else {
        None
    };

    let mut bar = row()
        .key("compact-nav")
        .role("navigation")
        .label("Main navigation")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .flex_wrap()
        .fill(p.sidebar_bg)
        .border_sides([0.0, 0.0, p.hair, 0.0], p.border)
        .child(compact_nav_item(
            "nav-overview",
            "Overview",
            Route::Overview,
            s.route == Route::Overview,
            icon_overview(icon_col(Route::Overview), 14.0),
            None,
            p,
        ))
        .child(compact_nav_item(
            "nav-optimize",
            "Optimize",
            Route::Optimize,
            s.route == Route::Optimize,
            icon_optimize(icon_col(Route::Optimize), 14.0),
            (pending_tweaks > 0).then(|| (pending_tweaks.to_string(), false)),
            p,
        ))
        .child(compact_nav_item(
            "nav-apps",
            "Apps",
            Route::Apps,
            s.route == Route::Apps,
            icon_apps(icon_col(Route::Apps), 14.0),
            (pending_apps > 0).then(|| (pending_apps.to_string(), false)),
            p,
        ))
        .child(compact_nav_item(
            "nav-review",
            "Review",
            Route::Review,
            s.route == Route::Review,
            icon_review(icon_col(Route::Review), 14.0),
            review_badge,
            p,
        ))
        .child(compact_nav_item(
            "nav-checklist",
            "Checklist",
            Route::Checklist,
            s.route == Route::Checklist,
            icon_checklist(icon_col(Route::Checklist), 14.0),
            (attention > 0).then(|| (attention.to_string(), false)),
            p,
        ))
        .child(compact_nav_item(
            "nav-history",
            "History",
            Route::History,
            s.route == Route::History,
            icon_history(icon_col(Route::History), 14.0),
            None,
            p,
        ));

    if !s.games.is_empty() || s.route == Route::GameSession {
        let any_running = s.games.iter().any(|g| g.running);
        let game_badge = if any_running {
            Some(("Live".to_owned(), true))
        } else {
            None
        };
        bar = bar.child(compact_nav_item(
            "nav-game-session",
            "Game session",
            Route::GameSession,
            s.route == Route::GameSession,
            icon_game(icon_col(Route::GameSession), 14.0),
            game_badge,
            p,
        ));
    }

    bar
}

/// Dismissible notification toast rendered above main screen content when `s.notice` is set.
pub fn render_notice_toast(s: &AppState, p: Palette) -> El {
    let Some(ref notice) = s.notice else {
        return el().key("notice-toast-empty");
    };

    let (accent, bg, border) = if notice.is_error {
        (p.crimson, p.crimson.alpha(0.13), p.crimson.alpha(0.36))
    } else {
        (p.info, p.info.alpha(0.12), p.info.alpha(0.30))
    };

    let icon = if notice.is_error {
        icon_alert(accent, 15.0)
    } else {
        icon_info(accent, 15.0)
    };

    row()
        .key("notice-toast")
        .role(if notice.is_error { "alert" } else { "status" })
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(radius::LG)
        .fill(bg)
        .border(p.hair, border)
        .child(icon)
        .child(
            text(notice.message.as_str())
                .font(T_CAPTION)
                .color(if notice.is_error { p.crimson } else { p.text })
                .grow(1.0)
                .shrink()
                .w_full()
                .wrap(),
        )
        .child(icon_button(
            "btn-dismiss-notice",
            "Dismiss notice",
            icon_close(p.text_secondary, 13.0),
            false,
            None,
            p,
            true,
            |s, _| s.dismiss_notice(),
        ))
}

/// Self-update dialog matching ShareCordBR's full phase flow:
/// `Idle` → `Checking` → `Downloading` → `Verifying` → `Applying` / `Failed`.
pub fn render_update_modal(s: &AppState, p: Palette) -> El {
    let Some(info) = s.available_update.as_ref() else {
        return el().key("update-modal-empty");
    };

    let is_applying = matches!(s.update_phase, UpdatePhase::Applying);
    let can_close = !is_applying;
    let change_busy = s.is_change_busy();

    let close_btn = icon_button(
        "btn-close-update",
        "Close update dialog",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        can_close,
        |s, tx| {
            s.close_update_modal();
            tx.request_cold_trim();
        },
    );

    let version_line = format!("Zeroframe v{APP_VERSION} → v{}", info.version);
    let mut meta_parts = Vec::new();
    if let Some(sz) = info.asset_size {
        meta_parts.push(format_mb(sz));
    }
    if let Some(ref hash) = info.sha256 {
        let short_hash: String = hash.trim().chars().take(12).collect();
        meta_parts.push(format!("SHA-256 {short_hash}…"));
    } else {
        meta_parts.push("SHA-256 verification required for in-app update".to_owned());
    }
    let detail_line = meta_parts.join(" · ");

    let info_box = col()
        .key("update-info-box")
        .w_full()
        .padding(12.0)
        .gap(4.0)
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.border)
        .child(text(version_line).font(T_ROW).color(p.text))
        .child(
            text(detail_line)
                .font(T_MONO)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    let mut dialog = col()
        .key("update-dialog")
        .role("dialog")
        .label("Update available")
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
                .key("update-header")
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon_update(p.emerald, 17.0))
                        .child(
                            text_static("Update available")
                                .font(T_CARD_TITLE)
                                .color(p.text),
                        ),
                )
                .child(close_btn),
        )
        .child(info_box);

    if let Some(notes) = info
        .release_notes
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        dialog = dialog.child(
            col()
                .key("update-notes-wrap")
                .w_full()
                .max_h(160.0)
                .min_h(0.0)
                .padding(10.0)
                .radius(10.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .scroll(ScrollSpec::default())
                .child(
                    text(notes)
                        .font(T_CAPTION)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        );
    }

    if change_busy {
        dialog = dialog.child(callout_banner(
            "update-change-busy-warn",
            BtnTone::Amber,
            "Changes in progress",
            "Wait for the active apply or undo operation to finish before installing an update.",
            p,
            None,
        ));
    }

    let track_w = 420.0;
    match &s.update_phase {
        UpdatePhase::Idle => {
            if info.can_self_update() {
                dialog = dialog.child(hero_cta_button(
                    "btn-start-update",
                    "Download & update now",
                    p.accent,
                    p.accent_hi,
                    !change_busy,
                    p,
                    |s, _| s.start_self_update(),
                ));
            }
            dialog = dialog.child(compact_button(
                "btn-update-github",
                "Open release on GitHub",
                if info.can_self_update() {
                    BtnTone::Subtle
                } else {
                    BtnTone::Accent
                },
                p,
                true,
                |s, _| {
                    if let Some(url) = s.available_update.as_ref().map(|u| u.release_url.clone()) {
                        s.open_url(&url);
                    }
                },
            ));
        }
        UpdatePhase::Checking => {
            dialog = dialog
                .child(
                    col()
                        .key("update-progress-group")
                        .w_full()
                        .gap(6.0)
                        .child(
                            text_static("Checking release metadata on GitHub…")
                                .font(T_CAPTION)
                                .color(p.text_secondary),
                        )
                        .child(progress_bar("update-progress", 0.15, track_w, p.emerald, p)),
                )
                .child(hero_cta_button(
                    "btn-cancel-update",
                    "Cancel download",
                    p.control_bg,
                    p.control_bg,
                    true,
                    p,
                    |s, _| s.cancel_self_update(),
                ));
        }
        UpdatePhase::Downloading { downloaded, total } => {
            let (label, frac) = match total {
                Some(t) if *t > 0 => {
                    let f = (*downloaded as f32 / *t as f32).clamp(0.0, 1.0);
                    let pct = (f * 100.0).round() as u32;
                    (
                        format!(
                            "Downloading update… {} / {} ({pct}%)",
                            format_mb(*downloaded),
                            format_mb(*t)
                        ),
                        f,
                    )
                }
                _ => (
                    format!("Downloading update… {}", format_mb(*downloaded)),
                    0.35,
                ),
            };
            dialog = dialog
                .child(
                    col()
                        .key("update-progress-group")
                        .w_full()
                        .gap(6.0)
                        .child(text(label).font(T_CAPTION).color(p.text_secondary))
                        .child(progress_bar("update-progress", frac, track_w, p.emerald, p)),
                )
                .child(hero_cta_button(
                    "btn-cancel-update",
                    "Cancel download",
                    p.control_bg,
                    p.control_bg,
                    true,
                    p,
                    |s, _| s.cancel_self_update(),
                ));
        }
        UpdatePhase::Verifying => {
            dialog = dialog
                .child(
                    col()
                        .key("update-progress-group")
                        .w_full()
                        .gap(6.0)
                        .child(
                            text_static("Verifying SHA-256 checksum and executable integrity…")
                                .font(T_CAPTION)
                                .color(p.text_secondary),
                        )
                        .child(progress_bar("update-progress", 1.0, track_w, p.emerald, p)),
                )
                .child(hero_cta_button(
                    "btn-update-verifying",
                    "Verifying update…",
                    p.accent,
                    p.accent,
                    false,
                    p,
                    |_, _| {},
                ));
        }
        UpdatePhase::Applying => {
            dialog = dialog
                .child(
                    col()
                        .key("update-progress-group")
                        .w_full()
                        .gap(6.0)
                        .child(
                            text_static("Applying update and restarting Zeroframe…")
                                .font(T_CAPTION)
                                .color(p.text_secondary),
                        )
                        .child(progress_bar("update-progress", 1.0, track_w, p.emerald, p)),
                )
                .child(hero_cta_button(
                    "btn-update-applying",
                    "Applying update…",
                    p.accent,
                    p.accent,
                    false,
                    p,
                    |_, _| {},
                ));
        }
        UpdatePhase::Failed {
            message,
            not_writable,
        } => {
            dialog = dialog.child(callout_banner(
                "update-error-box",
                BtnTone::Danger,
                "Update failed",
                message.as_str(),
                p,
                None,
            ));

            if *not_writable || !info.can_self_update() {
                dialog = dialog.child(hero_cta_button(
                    "btn-update-github",
                    "Open release on GitHub",
                    p.accent,
                    p.accent_hi,
                    true,
                    p,
                    |s, _| {
                        if let Some(url) =
                            s.available_update.as_ref().map(|u| u.release_url.clone())
                        {
                            s.open_url(&url);
                        }
                    },
                ));
            } else {
                dialog = dialog
                    .child(hero_cta_button(
                        "btn-start-update",
                        "Try again",
                        p.accent,
                        p.accent_hi,
                        !change_busy,
                        p,
                        |s, _| s.start_self_update(),
                    ))
                    .child(compact_button(
                        "btn-update-github",
                        "Open release on GitHub",
                        BtnTone::Subtle,
                        p,
                        true,
                        |s, _| {
                            if let Some(url) =
                                s.available_update.as_ref().map(|u| u.release_url.clone())
                            {
                                s.open_url(&url);
                            }
                        },
                    ));
            }
        }
    }

    modal_backdrop("update-modal", can_close, p, dialog, |s, tx| {
        s.close_update_modal();
        tx.request_cold_trim();
    })
}

/// Settings & About modal: theme selector, update checks, auto-check toggle, logs folder,
/// GitHub link, and third-party licenses.
pub fn render_settings_modal(s: &AppState, p: Palette) -> El {
    let close_btn = icon_button(
        "btn-close-settings",
        "Close settings",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        true,
        |s, tx| {
            s.show_settings_modal = false;
            tx.request_cold_trim();
        },
    );

    let theme_row = row()
        .key("settings-theme-row")
        .w_full()
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(text_static("Appearance").font(T_LABEL).color(p.text))
                .child(
                    text_static("Choose System, Light, or Dark theme.")
                        .font(T_CAPTION)
                        .color(p.text_muted),
                ),
        )
        .child(segmented_control(
            "seg-theme-mode",
            &[
                (
                    "seg-theme-system",
                    "System",
                    s.theme_mode == ThemeMode::System,
                ),
                ("seg-theme-light", "Light", s.theme_mode == ThemeMode::Light),
                ("seg-theme-dark", "Dark", s.theme_mode == ThemeMode::Dark),
            ],
            p,
            |s, idx| {
                let mode = match idx {
                    0 => ThemeMode::System,
                    1 => ThemeMode::Light,
                    _ => ThemeMode::Dark,
                };
                s.set_theme_mode(mode);
            },
        ));

    let update_subtitle = if let Some(ref upd) = s.available_update {
        text(format!("Update available: v{}", upd.version))
            .font(T_CAPTION)
            .color(p.emerald)
    } else {
        text(format!("Current version: v{APP_VERSION}"))
            .font(T_CAPTION)
            .color(p.text_muted)
    };

    let mut update_actions = row().gap(6.0).center_y();
    if s.available_update.is_some() {
        update_actions = update_actions.child(compact_button(
            "btn-settings-view-update",
            "View update",
            BtnTone::Emerald,
            p,
            !s.is_applying_update(),
            |s, _| {
                if matches!(s.update_phase, UpdatePhase::Failed { .. }) {
                    s.update_phase = UpdatePhase::Idle;
                }
                s.show_settings_modal = false;
                s.open_update_modal();
            },
        ));
    }
    update_actions = update_actions.child(compact_button(
        "btn-check-updates",
        if s.update_check_busy {
            "Checking…"
        } else {
            "Check for updates"
        },
        BtnTone::Neutral,
        p,
        !s.update_check_busy && !s.is_applying_update(),
        |s, _| s.check_updates_manual(),
    ));

    let updates_row = row()
        .key("settings-updates-row")
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(text_static("Updates").font(T_LABEL).color(p.text))
                .child(update_subtitle),
        )
        .child(update_actions);

    let update_feedback = s.update_check_feedback.as_ref().map(|(msg, is_error)| {
        let (fg, bg, border_col, icon) = if *is_error {
            (
                p.crimson,
                p.crimson.alpha(0.12),
                p.crimson.alpha(0.32),
                icon_alert(p.crimson, 13.0),
            )
        } else {
            (p.text_secondary, p.well, p.border, icon_info(p.info, 13.0))
        };
        row()
            .key("settings-update-feedback")
            .role(if *is_error { "alert" } else { "status" })
            .w_full()
            .px(10.0)
            .py(7.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .fill(bg)
            .border(p.hair, border_col)
            .child(icon)
            .child(
                text(msg.as_str())
                    .font(T_CAPTION)
                    .color(fg)
                    .grow(1.0)
                    .shrink()
                    .w_full()
                    .wrap(),
            )
    });

    let auto_check_row = toggle_switch(
        "toggle-auto-updates",
        "Check for updates automatically",
        s.auto_check_updates,
        !s.is_applying_update(),
        p,
        |s, _| s.toggle_auto_check_updates(),
    );

    let links_row = row()
        .key("settings-links-row")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            row()
                .key("btn-open-logs")
                .role("button")
                .label("Open logs folder")
                .h(30.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .fill(p.control_bg)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(|s: &mut AppState| s.open_logs_folder())
                .child(icon_folder(p.text_secondary, 13.0))
                .child(
                    text_static("Open logs folder")
                        .font(T_LABEL)
                        .color(p.text)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("btn-view-github")
                .role("button")
                .label("View on GitHub")
                .h(30.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .fill(p.control_bg)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(|s: &mut AppState| s.open_url(GITHUB_REPO_URL))
                .child(icon_external(p.text_secondary, 13.0))
                .child(
                    text_static("View on GitHub")
                        .font(T_LABEL)
                        .color(p.text)
                        .a11y_hidden(),
                ),
        )
        .child(spacer())
        .child(
            row()
                .key("btn-open-licenses")
                .role("button")
                .label("Third-party licenses")
                .h(30.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .fill(p.well)
                .border(p.hair, p.border)
                .focusable(true)
                .hover(p.hover)
                .press(p.press)
                .on_press(|s: &mut AppState| s.show_license_modal = true)
                .child(icon_file_text(p.text_secondary, 13.0))
                .child(
                    text_static("Third-party licenses")
                        .font(T_LABEL)
                        .color(p.text_secondary)
                        .a11y_hidden(),
                ),
        );

    let mut dialog = col()
        .key("settings-dialog")
        .role("dialog")
        .label("Settings")
        .w(480.0)
        .padding(20.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .key("settings-header")
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon_settings(p.text_secondary, 16.0))
                        .child(text_static("Settings").font(T_CARD_TITLE).color(p.text)),
                )
                .child(close_btn),
        )
        .child(hairline("settings-div-1", p))
        .child(theme_row)
        .child(hairline("settings-div-2", p))
        .child(updates_row);

    if let Some(feedback) = update_feedback {
        dialog = dialog.child(feedback);
    }

    let dialog = dialog
        .child(auto_check_row)
        .child(hairline("settings-div-3", p))
        .child(links_row);

    modal_backdrop("settings-modal", true, p, dialog, |s, tx| {
        s.show_settings_modal = false;
        tx.request_cold_trim();
    })
}

/// Scrollable license and third-party notices dialog embedding `LICENSE`,
/// `THIRD_PARTY_NOTICES.md`, and `assets/licenses/RUST_NOTICES.txt`.
pub fn render_license_modal(_s: &AppState, p: Palette) -> El {
    let close_btn = compact_button(
        "btn-close-license",
        "Close",
        BtnTone::Accent,
        p,
        true,
        |s, tx| {
            s.show_license_modal = false;
            tx.request_cold_trim();
        },
    );

    let dialog = col()
        .key("license-dialog")
        .role("dialog")
        .label("Third-party licenses")
        .w(560.0)
        .h(520.0)
        .padding(18.0)
        .gap(12.0)
        .radius(16.0)
        .continuous_corners()
        .fill(p.surface)
        .border(p.hair, p.border_strong)
        .shadow(8.0, 24.0, p.shadow)
        .child(
            row()
                .key("license-header")
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text_static("License & third-party notices")
                        .font(T_CARD_TITLE)
                        .color(p.text),
                )
                .child(close_btn),
        )
        .child(hairline("license-div-1", p))
        .child(
            col()
                .key("license-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .gap(12.0)
                .child(text_static("Zeroframe License").font(T_BODY).color(p.text))
                .child(
                    text_static(LICENSE_TEXT)
                        .font(T_MONO)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                )
                .child(hairline("license-div-2", p))
                .child(
                    text_static("Third-Party Notices")
                        .font(T_BODY)
                        .color(p.text),
                )
                .child(
                    text_static(THIRD_PARTY_NOTICES_TEXT)
                        .font(T_MONO)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                )
                .child(hairline("license-div-3", p))
                .child(text_static("Rust Crate Notices").font(T_BODY).color(p.text))
                .child(
                    text_static(RUST_NOTICES_TEXT)
                        .font(T_MONO)
                        .color(p.text_secondary)
                        .w_full()
                        .wrap(),
                ),
        );

    modal_backdrop("license-modal", true, p, dialog, |s, tx| {
        s.show_license_modal = false;
        tx.request_cold_trim();
    })
}
