use rune::{El, col, el, row, text, text_static};
use zeroframe_core::api::dto::{GameProfile, SessionAction};

use crate::components::{
    BtnTone, badge_pill, callout_banner, card_container, empty_state, hairline, status_dot,
    toggle_switch,
};
use crate::icons::{icon_game, icon_shield};
use crate::state::AppState;
use crate::theme::{Palette, T_BODY, T_CAPTION, T_CARD_TITLE, T_MICRO, T_MONO, T_PAGE_TITLE};

fn render_game_card(s: &AppState, game: &GameProfile, p: Palette) -> El {
    let can_edit = s.elevated && !s.is_change_busy();
    let enabled_count = game.session_actions.iter().filter(|a| a.enabled).count();
    let total_count = game.session_actions.len();

    let status_badge = if game.running {
        row()
            .h(24.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(999.0)
            .fill(p.emerald.alpha(0.14))
            .border(p.hair, p.emerald.alpha(0.32))
            .child(status_dot(p.emerald))
            .child(
                text(format!("Running · {enabled_count} of {total_count} active"))
                    .font(T_MICRO)
                    .color(p.emerald),
            )
    } else {
        badge_pill(
            format!("Detected · {enabled_count} of {total_count} enabled"),
            p.text_secondary,
            p.well,
            p,
        )
    };

    let mut card = card_container(format!("game-card-{}", game.exe), p);
    if game.running {
        card = card.border(p.hair, p.emerald.alpha(0.38));
    }

    card = card
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .grow(1.0)
                        .shrink()
                        .child(
                            el().size(34.0, 34.0)
                                .radius(9.0)
                                .fill(if game.running {
                                    p.emerald.alpha(0.14)
                                } else {
                                    p.well
                                })
                                .border(
                                    p.hair,
                                    if game.running {
                                        p.emerald.alpha(0.32)
                                    } else {
                                        p.border
                                    },
                                )
                                .center()
                                .a11y_hidden()
                                .child(icon_game(
                                    if game.running {
                                        p.emerald
                                    } else {
                                        p.text_secondary
                                    },
                                    16.0,
                                )),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .gap(2.0)
                                .child(
                                    text(game.display_name.as_str())
                                        .font(T_CARD_TITLE)
                                        .color(p.text)
                                        .w_full()
                                        .wrap(),
                                )
                                .child(
                                    text(game.exe.as_str())
                                        .font(T_MONO)
                                        .color(p.text_muted)
                                        .w_full()
                                        .wrap(),
                                ),
                        ),
                )
                .child(status_badge),
        )
        .child(hairline("game-card-div", p));

    if game.session_actions.is_empty() {
        card = card.child(
            text_static("No session actions configured for this game profile.")
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    } else {
        let mut actions_col = col().w_full().gap(4.0);
        for (idx, action) in game.session_actions.iter().enumerate() {
            if idx > 0 {
                actions_col =
                    actions_col.child(el().w_full().h(p.hair).fill(p.border).a11y_hidden());
            }
            let exe_owned = game.exe.clone();
            let toggled = SessionAction {
                id: action.id.clone(),
                title: action.title.clone(),
                enabled: !action.enabled,
            };

            let toggle = toggle_switch(
                format!("toggle-game-{}-{}", game.exe, action.id),
                action.title.clone(),
                action.enabled,
                can_edit,
                p,
                move |s, _| s.set_game_action(&exe_owned, toggled.clone()),
            );

            if game.running {
                actions_col = actions_col.child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(col().grow(1.0).shrink().child(toggle))
                        .child(badge_pill(
                            if action.enabled { "Active" } else { "Off" },
                            if action.enabled {
                                p.emerald
                            } else {
                                p.text_muted
                            },
                            if action.enabled {
                                p.emerald.alpha(0.14)
                            } else {
                                p.control_bg
                            },
                            p,
                        )),
                );
            } else {
                actions_col = actions_col.child(toggle);
            }
        }
        card = card.child(actions_col);
    }

    card
}

/// Renders the Game session screen listing detected game profiles, per-session action toggles,
/// and the read-only Vanguard safety commitment.
pub fn render(s: &AppState, p: Palette, _window_w: f32) -> El {
    let header = col()
        .key("game-session-header")
        .w_full()
        .gap(4.0)
        .child(text_static("Game session").font(T_PAGE_TITLE).color(p.text))
        .child(
            text_static(
                "Session controls for supported games. Selected actions apply only while the game runs and revert automatically when it exits.",
            )
            .font(T_BODY)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        );

    let vanguard_note = row()
        .key("game-session-vanguard-note")
        .role("status")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .items_start()
        .radius(10.0)
        .fill(p.emerald.alpha(0.11))
        .border(p.hair, p.emerald.alpha(0.30))
        .child(el().pt(2.0).child(icon_shield(p.emerald, 15.0)))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text_static("Vanguard-safe by design")
                        .font(T_CARD_TITLE)
                        .color(p.emerald),
                )
                .child(
                    text_static(
                        "Zeroframe detects game sessions passively and never opens a handle to game processes, the Riot Client, or Vanguard (vgc/vgk). No kernel drivers, no memory edits, and no Exploit Protection, CFG, TPM, Secure Boot, or HVCI changes.",
                    )
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
                ),
        );

    let mut page = col()
        .key("screen-game-session")
        .w_full()
        .gap(14.0)
        .child(header)
        .child(vanguard_note);

    if s.is_change_busy() && !s.games.is_empty() {
        page = page.child(callout_banner(
            "game-session-busy-notice",
            BtnTone::Amber,
            "Changes are running",
            "Session action toggles unlock once the active apply or undo finishes.",
            p,
            None,
        ));
    }

    if s.games.is_empty() {
        page = page.child(empty_state(
            "game-session-empty",
            icon_game(p.text_muted, 20.0),
            "No game sessions yet",
            "Supported game session profiles will appear here once detected or added in a future version of Zeroframe.",
            p,
            None,
        ));
    } else {
        let mut cards = col().key("game-session-list").w_full().gap(12.0);
        for game in &s.games {
            cards = cards.child(render_game_card(s, game, p));
        }
        page = page.child(cards);
    }

    page
}
