pub mod apps;
pub mod checklist;
pub mod game_session;
pub mod history;
pub mod optimize;
pub mod overview;
pub mod review;

use rune::{Color, Cx, El, ScrollSpec, col, el, row, text, text_static};

use crate::chrome::{
    render_compact_nav, render_license_modal, render_notice_toast, render_settings_modal,
    render_sidebar, render_titlebar, render_update_modal,
};
use crate::components::{
    BtnTone, badge_pill, card_container, compact_button, pending_bar, preview_mode_banner,
    render_checklist_details_modal, render_expert_risk_modal, render_tweak_details_loading_modal,
    render_tweak_details_modal, render_undo_confirm_modal,
};
use crate::icons::icon_alert;
use crate::platform;
use crate::state::{AppState, Route};
use crate::theme::{
    Palette, T_BODY, T_CAPTION, T_CARD_TITLE, T_MONO, T_PAGE_TITLE, TITLEBAR_HEIGHT, palette,
};

fn render_fatal_error(err: &str, p: Palette) -> El {
    let err_for_copy = err.to_owned();

    let detail_box = col()
        .key("fatal-error-details")
        .w_full()
        .padding(12.0)
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.crimson.alpha(0.30))
        .child(text(err).font(T_MONO).color(p.crimson).w_full().wrap());

    let actions = row()
        .key("fatal-error-actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(compact_button(
            "btn-fatal-copy",
            "Copy details",
            BtnTone::Neutral,
            p,
            true,
            move |s, _| {
                if s.headless || s.smoke {
                    s.show_notice("Error details copied to clipboard.", false);
                    return;
                }
                match platform::copy_to_clipboard(&err_for_copy) {
                    Ok(()) => s.show_notice("Error details copied to clipboard.", false),
                    Err(msg) => s.show_notice(msg, true),
                }
            },
        ))
        .child(compact_button(
            "btn-fatal-open-logs",
            "Open logs folder",
            BtnTone::Subtle,
            p,
            true,
            |s, _| s.open_logs_folder(),
        ));

    let card = card_container("fatal-error-card", p)
        .border(p.hair, p.crimson.alpha(0.38))
        .child(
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
                        .child(icon_alert(p.crimson, 18.0))
                        .child(
                            text_static("Zeroframe could not start")
                                .font(T_CARD_TITLE)
                                .color(p.text),
                        ),
                )
                .child(badge_pill(
                    "Startup error",
                    p.crimson,
                    p.crimson.alpha(0.14),
                    p,
                )),
        )
        .child(
            text_static(
                "The Zeroframe backend failed to initialize. Check the details below or inspect app.log in the logs folder.",
            )
            .font(T_BODY)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        )
        .child(detail_box)
        .child(
            text_static("No system settings were modified.")
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        )
        .child(actions);

    col()
        .key("screen-fatal-error")
        .w_full()
        .gap(14.0)
        .child(
            text_static("Startup error")
                .font(T_PAGE_TITLE)
                .color(p.text),
        )
        .child(card)
}

/// Top-level Rune view rendering the Zeroframe chrome shell, active route content,
/// sticky pending bar, and all root-mounted modals.
pub fn render_app(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.theme_mode.resolve_dark(cx.system_dark());
    let scale = cx.env().scale;
    let p = palette(dark).with_scale(scale);

    cx.caption_color(if dark { Color::WHITE } else { Color::BLACK });
    cx.titlebar_height(TITLEBAR_HEIGHT);
    let insets = cx.chrome_insets();
    let window_w = cx.window_width();
    let show_sidebar = window_w >= 640.0;
    let pad_x = if window_w < 820.0 { 16.0 } else { 28.0 };

    let mut content = col()
        .key("main-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(pad_x)
        .py(20.0)
        .gap(14.0);

    if let Some(ref err) = s.fatal_error {
        content = content.child(render_fatal_error(err, p));
    } else {
        if !s.elevated {
            content = content.child(preview_mode_banner(p));
        }
        let screen = match s.route {
            Route::Overview => overview::render(s, p, window_w),
            Route::Optimize => optimize::render(s, p, window_w),
            Route::Apps => apps::render(s, p, window_w),
            Route::Review => review::render(s, p, window_w),
            Route::Checklist => checklist::render(s, p, window_w),
            Route::History => history::render(s, p, window_w),
            Route::GameSession => game_session::render(s, p, window_w),
        };
        content = content.child(screen);
    }

    let mut main_pane = col()
        .key("main-pane")
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0);

    if s.notice.is_some() {
        main_pane = main_pane.child(
            el().key("notice-toast-pinned")
                .w_full()
                .px(pad_x)
                .pt(14.0)
                .child(render_notice_toast(s, p)),
        );
    }

    main_pane = main_pane.child(content);

    let pending_tweaks = s.pending_tweak_count();
    let pending_apps = s.pending_app_count();
    if s.fatal_error.is_none() && pending_tweaks + pending_apps > 0 && s.route != Route::Review {
        main_pane = main_pane.child(
            el().key("pending-bar-sticky")
                .w_full()
                .px(pad_x)
                .py(12.0)
                .fill(p.bg)
                .border_sides([p.hair, 0.0, 0.0, 0.0], p.border)
                .child(pending_bar(s, pending_tweaks, pending_apps, p)),
        );
    }

    let mut body = row().key("app-body").w_full().grow(1.0).min_h(0.0);
    if show_sidebar {
        body = body.child(render_sidebar(s, p));
    }
    body = body.child(main_pane);

    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(render_titlebar(s, p, dark, scale, insets));

    if !show_sidebar {
        root = root.child(render_compact_nav(s, p));
    }

    root = root.child(body);

    // Mount all modals at root level AFTER base content so scrims cover the entire window
    // and modal focus traps isolate background content cleanly.
    if let Some(ref wiz) = s.setup_wizard {
        root = root.child(overview::render_setup_wizard_modal(s, wiz, p));
    }
    if let Some(ref detail) = s.tweak_details {
        root = root.child(render_tweak_details_modal(s, detail, p));
    } else if s.tweak_details_loading {
        root = root.child(render_tweak_details_loading_modal(p));
    }
    if let Some(ref d) = s.checklist_details {
        let live_item = s.checklist.iter().find(|item| item.id == d.id).unwrap_or(d);
        root = root.child(render_checklist_details_modal(s, live_item, p));
    }
    if let Some(ref tweak_id) = s.expert_risk_target {
        root = root.child(render_expert_risk_modal(s, tweak_id, p));
    }
    if let Some(ref confirm) = s.undo_confirm {
        root = root.child(render_undo_confirm_modal(s, confirm, p));
    }
    if s.show_settings_modal {
        root = root.child(render_settings_modal(s, p));
    }
    if s.show_update_modal && s.available_update.is_some() {
        root = root.child(render_update_modal(s, p));
    }
    if s.show_license_modal {
        root = root.child(render_license_modal(s, p));
    }

    root
}
