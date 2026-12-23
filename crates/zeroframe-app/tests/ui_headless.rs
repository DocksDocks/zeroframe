//! Headless Rune UI integration tests for Zeroframe.
//!
//! Drives `zeroframe_app::screens::render_app` directly inside `rune::Runtime` against
//! `MockBackend` without touching Win32 registry, network, `AppData`, or real system state.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Runtime};
use zeroframe_app::screens;
use zeroframe_app::state::{AppState, ApplyStage, Route, UpdatePhase};
use zeroframe_app::theme::ThemeMode;
use zeroframe_core::api::{
    ApplyFinished, ApplyProgress, ApplyRestorePoint, Backend, BridgeEvent, ChecklistStatus,
    MockBackend, MockConfig, Tier, TweakState, TweakStepStatus,
};
use zeroframe_update::AppUpdateInfo;

const FRAME_DT: f64 = 1.0 / 60.0;

fn demo_backend() -> Arc<MockBackend> {
    Arc::new(MockBackend::new(MockConfig {
        elevated: true,
        simulate_apply_delay: Duration::ZERO,
        ..MockConfig::default()
    }))
}

fn new_headless_runtime_with(backend: Arc<MockBackend>, size: (f32, f32)) -> Runtime<AppState> {
    rune::ensure_el_hooks();
    let state = AppState::new_headless(backend);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, screens::render_app, size, env);
    rt.frame(0.0);
    rt
}

fn new_headless_runtime(size: (f32, f32)) -> Runtime<AppState> {
    new_headless_runtime_with(demo_backend(), size)
}

/// Marks state dirty after direct `rt.state` mutation and advances one headless frame.
fn pump(rt: &mut Runtime<AppState>) {
    rt.invalidate();
    rt.frame(FRAME_DT);
}

/// Drains mock bridge events until `apply.finished` arrives and pumps a frame.
fn drain_until_apply_finished(rt: &mut Runtime<AppState>, rx: &Receiver<BridgeEvent>) {
    let mut saw_finished = false;
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(2)) {
        let is_finished = matches!(ev, BridgeEvent::ApplyFinished(_));
        rt.state.handle_bridge_event(ev);
        if is_finished {
            saw_finished = true;
            break;
        }
    }
    assert!(saw_finished, "expected mock backend to emit apply.finished");
    pump(rt);
}

/// Asserts that a scrollable container resolved to a non-collapsed height (> 50 pt).
fn assert_scroll_height(rt: &Runtime<AppState>, key: &str) {
    let (rect, _opacity) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected scrollable element `{key}` to be presented"));
    assert!(
        rect[3] > 50.0,
        "expected scrollable element `{key}` height > 50.0 pt, got {} (rect: {:?})",
        rect[3],
        rect
    );
}

/// Checks whether any accessibility node in the current frame exposes `needle` in its label or value.
fn a11y_contains_text(rt: &Runtime<AppState>, needle: &str) -> bool {
    let tree = rt.accessibility_tree();
    tree.nodes.iter().any(|(_, node)| {
        node.label().is_some_and(|s| s.contains(needle))
            || node.value().is_some_and(|s| s.contains(needle))
    })
}

fn sample_update_info() -> AppUpdateInfo {
    AppUpdateInfo {
        version: "0.2.0".into(),
        release_url: "https://github.com/DocksDocks/zeroframe/releases/tag/v0.2.0".into(),
        release_notes: Some("Perf improvements".into()),
        download_url: Some(
            "https://github.com/DocksDocks/zeroframe/releases/download/v0.2.0/Zeroframe-win-x64.zip"
                .into(),
        ),
        sha256: Some("a".repeat(64)),
        asset_size: Some(42 * 1024 * 1024),
    }
}

#[test]
fn all_seven_routes_render_cleanly_in_headless_mode() {
    // 1. Standard desktop viewport (1280x820): navigate via sidebar buttons across all 7 routes.
    let mut rt = new_headless_runtime((1280.0, 820.0));
    assert!(!rt.state.loading_initial);
    assert!(rt.find("titlebar").is_some());
    assert!(rt.find("sidebar").is_some());
    assert!(rt.find("compact-nav").is_none());
    assert_scroll_height(&rt, "main-scroll");

    for &route in Route::all() {
        let nav_key = format!("nav-{}", route.key());
        rt.try_click(&nav_key)
            .unwrap_or_else(|e| panic!("expected sidebar button `{nav_key}` to click: {e}"));
        rt.frame(FRAME_DT);

        assert_eq!(rt.state.route, route);
        assert_scroll_height(&rt, "main-scroll");
        assert!(
            rt.panic_report().is_none(),
            "route {:?} triggered panic recovery at 1280x820",
            route
        );
        let tree = rt.accessibility_tree();
        assert!(
            !tree.nodes.is_empty(),
            "route {:?} produced an empty accessibility tree at 1280x820",
            route
        );
        assert!(
            a11y_contains_text(&rt, route.label()),
            "route {:?} missing expected label `{}` at 1280x820",
            route,
            route.label()
        );
    }

    // 2. Narrower viewport (720x640): verify all 7 routes still lay out and render cleanly.
    let mut narrow = new_headless_runtime((720.0, 640.0));
    for &route in Route::all() {
        let nav_key = format!("nav-{}", route.key());
        narrow
            .try_click(&nav_key)
            .unwrap_or_else(|e| panic!("expected sidebar button `{nav_key}` at 720x640: {e}"));
        narrow.frame(FRAME_DT);

        assert_eq!(narrow.state.route, route);
        assert_scroll_height(&narrow, "main-scroll");
        assert!(
            narrow.panic_report().is_none(),
            "route {:?} triggered panic recovery at 720x640",
            route
        );
        assert!(
            a11y_contains_text(&narrow, route.label()),
            "route {:?} missing expected label `{}` at 720x640",
            route,
            route.label()
        );
    }

    // 3. Compact viewport (< 640px): sidebar hides and compact top nav stays clickable.
    let mut compact = new_headless_runtime((560.0, 640.0));
    assert!(compact.find("sidebar").is_none());
    assert!(compact.find("compact-nav").is_some());
    assert_scroll_height(&compact, "main-scroll");

    compact
        .try_click("nav-optimize")
        .expect("click Optimize in compact top nav");
    compact.frame(FRAME_DT);
    assert_eq!(compact.state.route, Route::Optimize);
    assert!(compact.panic_report().is_none());
}

#[test]
fn sharecordbr_titlebar_update_button_and_modals() {
    let mut rt = new_headless_runtime((1280.0, 820.0));

    // No update available -> titlebar emerald update button must not be present.
    assert!(rt.state.available_update.is_none());
    assert!(rt.find("btn-update").is_none());
    assert!(rt.try_click("btn-update").is_err());

    // Populate available update metadata -> button appears and opens Idle modal.
    rt.state.available_update = Some(sample_update_info());
    pump(&mut rt);

    assert!(rt.find("btn-update").is_some());
    rt.try_click("btn-update")
        .expect("click titlebar update button");
    rt.frame(FRAME_DT);

    assert!(rt.state.show_update_modal);
    assert_eq!(rt.state.update_phase, UpdatePhase::Idle);
    assert!(rt.find("update-dialog").is_some());
    assert!(rt.find("btn-start-update").is_some());
    assert!(rt.find("btn-update-github").is_some());
    assert!(a11y_contains_text(&rt, "Perf improvements"));

    // Downloading phase displays progress text and Cancel returns cleanly to Idle.
    rt.state.update_phase = UpdatePhase::Downloading {
        downloaded: 10 * 1024 * 1024,
        total: Some(42 * 1024 * 1024),
    };
    pump(&mut rt);

    assert!(a11y_contains_text(&rt, "Downloading update"));
    assert!(a11y_contains_text(&rt, "10.0 MB"));
    assert!(a11y_contains_text(&rt, "42.0 MB"));

    rt.try_click("btn-cancel-update")
        .expect("cancel update download");
    rt.frame(FRAME_DT);

    assert_eq!(rt.state.update_phase, UpdatePhase::Idle);
    assert!(rt.state.cancel_update.load(Ordering::Acquire));

    // Failed phase renders the error message and the GitHub release fallback button.
    rt.state.update_phase = UpdatePhase::Failed {
        message: "Install folder is read-only.".into(),
        not_writable: true,
    };
    pump(&mut rt);

    assert!(a11y_contains_text(&rt, "Install folder is read-only."));
    assert!(a11y_contains_text(&rt, "Open release on GitHub"));
    assert!(rt.find("btn-update-github").is_some());

    // Applying phase blocks close (`can_close() == false`) and ignores Escape dismissal.
    rt.state.update_phase = UpdatePhase::Applying;
    rt.state.sync_busy_flag();
    pump(&mut rt);

    assert!(!rt.state.can_close());
    assert!(rt.state.is_applying_update());
    assert!(rt.state.busy_flag.load(Ordering::Acquire));

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(FRAME_DT);
    assert!(
        rt.state.show_update_modal,
        "Escape must not dismiss the update modal during UpdatePhase::Applying"
    );

    rt.state.close_update_modal();
    assert!(rt.state.show_update_modal);

    // Returning to Idle re-enables closing cleanly.
    rt.state.update_phase = UpdatePhase::Idle;
    rt.state.sync_busy_flag();
    pump(&mut rt);
    assert!(rt.state.can_close());

    rt.try_click("btn-close-update")
        .expect("close update modal once Idle");
    rt.frame(FRAME_DT);
    assert!(!rt.state.show_update_modal);
}

#[test]
fn settings_modal_theme_switch_update_feedback_and_license_modal() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    assert!(!rt.state.show_settings_modal);

    // Open Settings modal from the titlebar gear button.
    rt.try_click("btn-settings").expect("click settings button");
    rt.frame(FRAME_DT);

    assert!(rt.state.show_settings_modal);
    assert!(rt.find("btn-check-updates").is_some());
    assert!(rt.find("toggle-auto-updates").is_some());
    assert!(rt.find("seg-theme-mode").is_some());
    assert!(rt.find("btn-open-licenses").is_some());

    // Click "Check for updates" and verify inline feedback appears inside Settings modal.
    rt.try_click("btn-check-updates")
        .expect("click check for updates");
    rt.frame(FRAME_DT);

    assert!(
        rt.state.update_check_feedback.is_some(),
        "expected inline update_check_feedback after clicking btn-check-updates"
    );
    assert!(rt.find("settings-update-feedback").is_some());
    assert!(a11y_contains_text(&rt, "up to date"));

    // Toggle automatic update check switch.
    let initial_auto = rt.state.auto_check_updates;
    rt.try_click("toggle-auto-updates")
        .expect("toggle auto updates");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.auto_check_updates, !initial_auto);

    // Switch theme mode: System -> Light -> Dark, verifying `dark_mode` flips properly.
    rt.try_click("seg-theme-system")
        .expect("select System theme");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.theme_mode, ThemeMode::System);
    assert!(rt.state.dark_mode);

    rt.try_click("seg-theme-light").expect("select Light theme");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.theme_mode, ThemeMode::Light);
    assert!(!rt.state.dark_mode);

    rt.try_click("seg-theme-dark").expect("select Dark theme");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.theme_mode, ThemeMode::Dark);
    assert!(rt.state.dark_mode);

    // Open Third-Party Licenses modal and verify non-collapsed scroll viewport + MIT text.
    rt.try_click("btn-open-licenses")
        .expect("open license modal");
    rt.frame(FRAME_DT);

    assert!(rt.state.show_license_modal);
    assert!(rt.find("license-dialog").is_some());
    assert_scroll_height(&rt, "license-scroll");
    assert!(
        a11y_contains_text(&rt, "MIT License"),
        "expected embedded LICENSE text (`MIT License`) inside license modal"
    );

    rt.try_click("btn-close-license")
        .expect("close license modal");
    rt.frame(FRAME_DT);
    assert!(!rt.state.show_license_modal);
    assert!(rt.state.show_settings_modal);

    // When an update is available, "View update" appears in Settings and opens the update modal.
    rt.state.available_update = Some(sample_update_info());
    pump(&mut rt);
    rt.try_click("btn-settings-view-update")
        .expect("click View update in settings");
    rt.frame(FRAME_DT);
    assert!(!rt.state.show_settings_modal);
    assert!(rt.state.show_update_modal);

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(FRAME_DT);
    assert!(!rt.state.show_update_modal);

    // Titlebar quick theme toggle cycles Dark -> System -> Light -> Dark cleanly.
    rt.try_click("btn-theme").expect("cycle Dark -> System");
    assert_eq!(rt.state.theme_mode, ThemeMode::System);
    rt.try_click("btn-theme").expect("cycle System -> Light");
    assert_eq!(rt.state.theme_mode, ThemeMode::Light);
    assert!(!rt.state.dark_mode);
    rt.try_click("btn-theme").expect("cycle Light -> Dark");
    assert_eq!(rt.state.theme_mode, ThemeMode::Dark);
    assert!(rt.state.dark_mode);
}

#[test]
fn setup_wizard_two_step_flow() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    assert!(rt.state.setup_wizard.is_none());

    rt.try_click("btn-open-setup")
        .expect("open quick setup modal from Overview");
    rt.frame(FRAME_DT);

    {
        let wiz = rt.state.setup_wizard.as_ref().expect("setup wizard opened");
        assert_eq!(wiz.step, 0);
        assert!(!wiz.loading);
        assert!(!wiz.new_users);
        assert!(!wiz.choices.is_empty());
        assert!(wiz.preview.is_some());
    }
    assert!(rt.find("setup-wizard-dialog").is_some());
    assert!(rt.find("setup-step-choices").is_some());
    assert_scroll_height(&rt, "setup-wizard-scroll");

    // Toggle an optional choice on Step 0 and advance to Step 1 (preview).
    rt.try_click("chk-setup-choice-apps.snipping-tool")
        .expect("toggle optional setup choice");
    rt.frame(FRAME_DT);

    rt.try_click("btn-setup-next")
        .expect("click Save & review to enter Step 1 preview");
    rt.frame(FRAME_DT);

    {
        let wiz = rt
            .state
            .setup_wizard
            .as_ref()
            .expect("setup wizard at Step 1");
        assert_eq!(wiz.step, 1);
        assert!(!wiz.loading);
        assert!(wiz.error.is_none());
        let preview = wiz.preview.as_ref().expect("setup preview populated");
        assert!(!preview.items.is_empty());
    }
    assert!(rt.find("setup-step-review").is_some());
    assert_scroll_height(&rt, "setup-wizard-scroll");
    assert!(rt.find("btn-setup-apply").is_some());

    // Toggle "Also apply to new user accounts" checkbox inside Step 1.
    rt.try_click("chk-setup-new-users")
        .expect("toggle new user accounts checkbox");
    rt.frame(FRAME_DT);
    assert!(rt.state.setup_wizard.as_ref().is_some_and(|w| w.new_users));

    // Close modal via Escape key.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(FRAME_DT);
    assert!(rt.state.setup_wizard.is_none());
    assert!(rt.panic_report().is_none());
}

#[test]
fn optimize_details_filters_left_out_and_expert_risk_gate() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    rt.try_click("nav-optimize").expect("navigate to Optimize");
    rt.frame(FRAME_DT);

    assert!(rt.find("optimize-apps-link-card").is_some());
    assert!(rt.find("optimize-evidence-chips").is_some());

    // Evidence filter narrows to Measured tweaks (`input.mouse-acceleration-off` + `display.mpo-on`).
    rt.try_click("ev-chip-measured")
        .expect("filter by Measured evidence");
    rt.frame(FRAME_DT);
    assert!(rt.find("tweak-card-display.mpo-on").is_some());
    assert!(rt.find("tweak-card-input.mouse-acceleration-off").is_some());
    assert!(rt.find("tweak-card-ads.start-recommended").is_none());

    // Applied + left-out tweak exposes explicit "Add back to setup" action button.
    assert!(
        rt.state
            .tweaks
            .iter()
            .any(|t| t.id == "input.mouse-acceleration-off"
                && t.state == TweakState::Applied
                && t.left_out)
    );
    rt.try_click("btn-add-back-setup-input.mouse-acceleration-off")
        .expect("click Add back to setup");
    rt.frame(FRAME_DT);
    assert!(
        rt.state
            .tweaks
            .iter()
            .any(|t| t.id == "input.mouse-acceleration-off" && !t.left_out)
    );

    // Open Tweak Details modal via real click and verify non-collapsed scroll viewport.
    rt.try_click("btn-tweak-details-display.mpo-on")
        .expect("open tweak details modal");
    rt.frame(FRAME_DT);

    assert!(rt.state.tweak_details.is_some());
    assert!(rt.find("tweak-details-dialog").is_some());
    assert_scroll_height(&rt, "tweak-details-scroll");
    assert!(a11y_contains_text(&rt, "Multi-Plane Overlay enabled"));

    rt.try_click("btn-tweak-details-done")
        .expect("close tweak details modal");
    rt.frame(FRAME_DT);
    assert!(rt.state.tweak_details.is_none());

    // Reset evidence filter and select Expert tier so the Expert tweak sits at top of viewport.
    rt.try_click("ev-chip-all").expect("reset evidence chip");
    rt.frame(FRAME_DT);
    rt.try_click("tier-expert").expect("select Expert tier");
    rt.frame(FRAME_DT);

    let expert_id = rt
        .state
        .tweaks
        .iter()
        .find(|t| t.tier == Tier::Expert)
        .expect("demo catalog includes an Expert tier tweak")
        .id
        .clone();
    let expert_chk = format!("chk-tweak-{expert_id}");

    assert!(!rt.state.expert_acknowledged);
    assert!(!rt.state.is_tweak_pending(&expert_id));

    // First click opens Expert risk dialog without staging the tweak.
    rt.try_click(&expert_chk)
        .expect("click Expert tweak checkbox");
    rt.frame(FRAME_DT);

    assert_eq!(
        rt.state.expert_risk_target.as_deref(),
        Some(expert_id.as_str())
    );
    assert!(!rt.state.is_tweak_pending(&expert_id));
    assert!(rt.find("expert-risk-dialog").is_some());

    // Cancelling leaves the tweak unstaged and unacknowledged.
    rt.try_click("btn-expert-cancel")
        .expect("cancel expert risk dialog");
    rt.frame(FRAME_DT);

    assert!(rt.state.expert_risk_target.is_none());
    assert!(!rt.state.is_tweak_pending(&expert_id));
    assert!(!rt.state.expert_acknowledged);

    // Re-clicking and approving stages the tweak and displays the sticky pending bar.
    rt.try_click(&expert_chk)
        .expect("re-click Expert tweak checkbox");
    rt.frame(FRAME_DT);
    rt.try_click("btn-expert-approve")
        .expect("approve expert risk dialog");
    rt.frame(FRAME_DT);

    assert!(rt.state.expert_risk_target.is_none());
    assert!(rt.state.is_tweak_pending(&expert_id));
    assert!(rt.state.expert_acknowledged);
    assert!(rt.find("pending-bar").is_some());
    assert!(rt.find("btn-pending-clear").is_some());
}

#[test]
fn apps_filter_toggle_and_review_flow() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    rt.try_click("nav-apps").expect("navigate to Apps");
    rt.frame(FRAME_DT);

    // Protected group displays shield lock indicator instead of a checkbox.
    rt.try_click("chip-apps-group-protected")
        .expect("filter Protected apps");
    rt.frame(FRAME_DT);
    assert!(rt.find("app-guarded-indicator-guarded-1").is_some());
    assert!(rt.find("chk-app-guarded-1").is_none());

    // Safe group shows Clipchamp (initially selected -> pending_bar shown, Clear hidden because
    // only app selection is pending and no Optimize tweaks are staged).
    rt.try_click("chip-apps-group-safe")
        .expect("filter Safe apps");
    rt.frame(FRAME_DT);
    assert!(rt.find("pending-bar").is_some());
    assert!(
        rt.find("btn-pending-clear").is_none(),
        "Clear button must hide when only selected apps are pending"
    );

    // Toggle Clipchamp off -> pending bar hides.
    rt.try_click("chk-app-apps.clipchamp")
        .expect("unselect Clipchamp");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.pending_app_count(), 0);
    assert!(rt.find("pending-bar").is_none());

    // Toggle Clipchamp back on -> pending bar reappears, and "Review & apply" stages it & navigates.
    rt.try_click("chk-app-apps.clipchamp")
        .expect("reselect Clipchamp");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.pending_app_count(), 1);
    assert!(rt.find("pending-bar").is_some());

    rt.try_click("btn-pending-review")
        .expect("click Review & apply on pending bar");
    rt.frame(FRAME_DT);
    assert_eq!(rt.state.route, Route::Review);
    assert!(rt.state.is_tweak_pending("apps.clipchamp"));
    assert!(rt.find("review-plan-item-apps.clipchamp").is_some());
    assert!(rt.panic_report().is_none());
}

#[test]
fn game_session_action_toggle() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    rt.try_click("nav-game-session")
        .expect("navigate to Game session");
    rt.frame(FRAME_DT);

    let toggle_key = "toggle-game-VALORANT-Win64-Shipping.exe-pause-indexing";
    assert!(rt.find(toggle_key).is_some());
    assert!(
        !rt.state.games[0]
            .session_actions
            .iter()
            .find(|a| a.id == "pause-indexing")
            .expect("pause-indexing action present")
            .enabled
    );

    rt.try_click(toggle_key)
        .expect("enable pause-indexing game session action");
    rt.frame(FRAME_DT);
    assert!(
        rt.state.games[0]
            .session_actions
            .iter()
            .find(|a| a.id == "pause-indexing")
            .expect("pause-indexing action present")
            .enabled
    );

    rt.try_click(toggle_key)
        .expect("disable pause-indexing game session action");
    rt.frame(FRAME_DT);
    assert!(
        !rt.state.games[0]
            .session_actions
            .iter()
            .find(|a| a.id == "pause-indexing")
            .expect("pause-indexing action present")
            .enabled
    );
}

#[test]
fn review_apply_run_events_log_scroll_and_close_deferral() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    let tweak_id = "display.mpo-on";

    rt.state.toggle_tweak(tweak_id);
    rt.try_click("nav-review").expect("navigate to Review");
    rt.frame(FRAME_DT);

    assert!(rt.state.plan_preview.is_some());
    assert!(rt.find("chk-review-new-users").is_none());
    assert!(rt.state.can_close());

    rt.try_click("btn-apply-changes")
        .expect("click Apply changes");
    rt.frame(FRAME_DT);

    let batch_id = rt
        .state
        .apply_run
        .batch_id
        .clone()
        .expect("apply run batch id");
    assert!(!rt.state.can_close());
    assert!(rt.state.busy_flag.load(Ordering::Acquire));
    assert!(rt.find("titlebar-applying-pill").is_some());

    // 1. Restore point event
    rt.state
        .handle_bridge_event(BridgeEvent::ApplyRestorePoint(ApplyRestorePoint {
            batch_id: batch_id.clone(),
        }));
    pump(&mut rt);

    assert_eq!(rt.state.apply_run.stage, ApplyStage::RestorePoint);
    assert!(!rt.state.can_close());
    let logs_after_rp = rt.state.apply_run.log_lines.len();
    assert!(logs_after_rp >= 1);

    // 2. Progress running event
    rt.state
        .handle_bridge_event(BridgeEvent::ApplyProgress(ApplyProgress {
            batch_id: batch_id.clone(),
            index: 0,
            total: 1,
            tweak_id: tweak_id.to_owned(),
            status: TweakStepStatus::Running,
            message: None,
        }));
    pump(&mut rt);

    assert_eq!(rt.state.apply_run.stage, ApplyStage::Running);
    assert_eq!(rt.state.apply_run.completed, 0);
    assert_eq!(rt.state.apply_run.total, 1);
    assert!(rt.state.apply_run.log_lines.len() > logs_after_rp);
    assert!(!rt.state.can_close());

    let logs_after_running = rt.state.apply_run.log_lines.len();

    // 3. Progress done event
    rt.state
        .handle_bridge_event(BridgeEvent::ApplyProgress(ApplyProgress {
            batch_id: batch_id.clone(),
            index: 0,
            total: 1,
            tweak_id: tweak_id.to_owned(),
            status: TweakStepStatus::Done,
            message: Some("Takes effect after a restart.".to_owned()),
        }));
    pump(&mut rt);

    assert_eq!(rt.state.apply_run.completed, 1);
    assert!(rt.state.apply_run.log_lines.len() > logs_after_running);
    assert!(!rt.state.can_close());

    let logs_after_done = rt.state.apply_run.log_lines.len();

    // 4. Finished event releases close deferral
    rt.state
        .handle_bridge_event(BridgeEvent::ApplyFinished(ApplyFinished {
            batch_id,
            journaled: true,
            restore_point_error: None,
            reboot_required: true,
            error: None,
            explorer: None,
            recheck: Vec::new(),
        }));
    pump(&mut rt);

    assert_eq!(rt.state.apply_run.stage, ApplyStage::Finished);
    assert!(rt.state.apply_run.show_reboot_prompt);
    assert!(rt.state.apply_run.log_lines.len() > logs_after_done);
    assert_eq!(rt.state.pending_tweak_count(), 0);
    assert!(rt.state.can_close());
    assert!(!rt.state.busy_flag.load(Ordering::Acquire));
    assert!(rt.find("titlebar-applying-pill").is_none());

    // 5. Expand apply output log and verify non-collapsed scroll height.
    rt.try_click("btn-toggle-apply-log")
        .expect("expand apply output log");
    rt.frame(FRAME_DT);

    assert!(rt.state.apply_run.log_expanded);
    assert!(rt.find("apply-log-scroll").is_some());
    assert_scroll_height(&rt, "apply-log-scroll");
}

#[test]
fn review_restore_point_failure_retry_and_skip() {
    let backend = Arc::new(MockBackend::new(MockConfig {
        elevated: true,
        simulate_restore_point_failure: true,
        simulate_apply_delay: Duration::ZERO,
        ..MockConfig::default()
    }));
    let rx = backend.subscribe_events();
    let mut rt = new_headless_runtime_with(backend, (1280.0, 820.0));

    rt.state.toggle_tweak("display.mpo-on");
    rt.try_click("nav-review").expect("navigate to Review");
    rt.frame(FRAME_DT);

    // 1. Initial apply fails at restore point.
    rt.try_click("btn-apply-changes").expect("start apply run");
    drain_until_apply_finished(&mut rt, &rx);

    assert_eq!(rt.state.apply_run.stage, ApplyStage::Finished);
    assert!(
        rt.state
            .apply_run
            .finished
            .as_ref()
            .and_then(|f| f.restore_point_error.as_deref())
            .is_some()
    );
    assert!(rt.find("btn-retry-apply").is_some());
    assert!(rt.find("btn-skip-restore-point").is_some());

    // 2. Clicking "Retry" calls `retry_apply(false)` and attempts restore point again.
    rt.try_click("btn-retry-apply")
        .expect("click Retry after restore point failure");
    drain_until_apply_finished(&mut rt, &rx);

    assert!(
        rt.state
            .apply_run
            .finished
            .as_ref()
            .and_then(|f| f.restore_point_error.as_deref())
            .is_some()
    );
    assert!(rt.find("btn-skip-restore-point").is_some());

    // 3. Clicking "Skip restore point & continue" calls `retry_apply(true)` and succeeds.
    rt.try_click("btn-skip-restore-point")
        .expect("click Skip restore point & continue");
    drain_until_apply_finished(&mut rt, &rx);

    let fin = rt
        .state
        .apply_run
        .finished
        .as_ref()
        .expect("finished result after skip");
    assert!(fin.restore_point_error.is_none());
    assert!(fin.error.is_none());
    assert!(fin.journaled);
    assert!(rt.find("btn-undo-this-run").is_some());
    assert!(rt.panic_report().is_none());
}

#[test]
fn history_undo_confirmation_and_outcome_notices() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    rt.try_click("nav-history").expect("navigate to History");
    rt.frame(FRAME_DT);

    let readable_batch = rt
        .state
        .history
        .iter()
        .find(|b| b.readable && b.last_entry.is_some() && b.in_effect > 0)
        .expect("demo history contains a readable in-effect batch")
        .clone();
    let expected_last_entry = readable_batch.last_entry.unwrap().to_string();
    let expected_token = format!("{}:{expected_last_entry}", readable_batch.id);
    let undo_batch_btn = format!("btn-undo-batch-{}", readable_batch.id);

    // Single-batch undo confirmation carries batch_id, last_entry, and expected_tokens.
    rt.try_click(&undo_batch_btn)
        .expect("open single-batch undo confirmation");
    rt.frame(FRAME_DT);

    {
        let uc = rt
            .state
            .undo_confirm
            .as_ref()
            .expect("batch undo confirm open");
        assert!(!uc.all);
        assert_eq!(uc.batch_id.as_deref(), Some(readable_batch.id.as_str()));
        assert_eq!(uc.last_entry.as_deref(), Some(expected_last_entry.as_str()));
        assert_eq!(uc.expected_tokens, vec![expected_token.clone()]);
    }
    assert!(rt.find("undo-confirm-dialog").is_some());

    rt.try_click("btn-undo-cancel")
        .expect("cancel single-batch undo");
    rt.frame(FRAME_DT);
    assert!(rt.state.undo_confirm.is_none());

    // Undo-all confirmation carries per-batch extent tokens for every in-effect batch.
    rt.try_click("btn-undo-all")
        .expect("open undo-all confirmation");
    rt.frame(FRAME_DT);

    {
        let uc = rt
            .state
            .undo_confirm
            .as_ref()
            .expect("undo-all confirm open");
        assert!(uc.all);
        assert!(uc.batch_id.is_none());
        assert!(uc.last_entry.is_none());
        assert!(
            uc.expected_tokens.iter().any(|t| t == &expected_token),
            "expected undo-all tokens {:?} to contain `{expected_token}`",
            uc.expected_tokens
        );
    }

    rt.try_click("btn-undo-cancel")
        .expect("cancel undo-all confirmation");
    rt.frame(FRAME_DT);
    assert!(rt.state.undo_confirm.is_none());

    // Confirming single-batch undo executes `confirm_undo()` and renders `undo-outcome-notices`.
    rt.try_click(&undo_batch_btn)
        .expect("reopen single-batch undo confirmation");
    rt.frame(FRAME_DT);
    rt.try_click("btn-undo-confirm")
        .expect("confirm single-batch undo");
    rt.frame(FRAME_DT);

    assert!(rt.state.undo_confirm.is_none());
    assert!(rt.state.last_undo_outcome.is_some());
    assert!(rt.find("undo-outcome-notices").is_some());
    assert!(a11y_contains_text(&rt, "Undo complete"));
}

#[test]
fn checklist_details_and_live_done_toggle() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    rt.try_click("nav-checklist")
        .expect("navigate to Checklist");
    rt.frame(FRAME_DT);

    let item = rt
        .state
        .checklist
        .iter()
        .find(|i| i.status == ChecklistStatus::Action && !i.done)
        .expect("demo checklist includes an actionable undone item")
        .clone();
    let details_btn = format!("btn-checklist-details-{}", item.id);

    // Open checklist item details modal via real click and verify non-collapsed scroll viewport.
    rt.try_click(&details_btn)
        .expect("open checklist details modal");
    rt.frame(FRAME_DT);

    assert!(rt.state.checklist_details.is_some());
    assert!(rt.find("checklist-details-dialog").is_some());
    assert_scroll_height(&rt, "checklist-details-scroll");
    assert!(rt.find("chk-checklist-done").is_some());
    assert!(rt.find("checklist-disputed-notice").is_none());
    assert!(a11y_contains_text(&rt, &item.title));

    // Toggle "I've done this" LIVE inside the open modal and verify modal updates immediately.
    let attention_before = rt.state.checklist_attention_count();
    rt.try_click("chk-checklist-done")
        .expect("toggle done checkbox inside open modal");
    rt.frame(FRAME_DT);

    assert!(rt.state.checklist_details.is_some());
    assert!(
        rt.state
            .checklist
            .iter()
            .find(|i| i.id == item.id)
            .expect("checklist item present")
            .done
    );
    assert_eq!(
        rt.state.checklist_attention_count(),
        attention_before.saturating_sub(1)
    );
    assert!(
        rt.find("checklist-disputed-notice").is_some(),
        "open checklist details modal must reflect live done state immediately"
    );

    // Toggle back to undone inside the still-open modal.
    rt.try_click("chk-checklist-done")
        .expect("uncheck done checkbox inside open modal");
    rt.frame(FRAME_DT);

    assert!(
        !rt.state
            .checklist
            .iter()
            .find(|i| i.id == item.id)
            .expect("checklist item present")
            .done
    );
    assert_eq!(rt.state.checklist_attention_count(), attention_before);
    assert!(rt.find("checklist-disputed-notice").is_none());

    // Close details modal via its close button.
    rt.try_click("btn-close-checklist-details")
        .expect("close checklist details modal");
    rt.frame(FRAME_DT);

    assert!(rt.state.checklist_details.is_none());
    assert!(rt.find("checklist-details-dialog").is_none());
    assert!(rt.panic_report().is_none());
}

#[test]
fn unelevated_preview_mode_renders_cleanly_across_routes() {
    let backend = Arc::new(MockBackend::new(MockConfig::unelevated()));
    let mut rt = new_headless_runtime_with(backend, (1280.0, 820.0));

    assert!(!rt.state.elevated);
    assert!(rt.find("preview-mode-banner").is_some());
    assert!(a11y_contains_text(&rt, "Preview mode"));
    assert_scroll_height(&rt, "main-scroll");

    for &route in Route::all() {
        let nav_key = format!("nav-{}", route.key());
        rt.try_click(&nav_key)
            .unwrap_or_else(|e| panic!("click `{nav_key}` in unelevated preview mode: {e}"));
        rt.frame(FRAME_DT);
        assert_eq!(rt.state.route, route);
        assert!(rt.find("preview-mode-banner").is_some());
        assert!(rt.panic_report().is_none());
    }
}

#[test]
fn fatal_error_screen_renders_and_shows_pinned_notice() {
    rune::ensure_el_hooks();
    let state = AppState::new_fatal(
        "Host exited unexpectedly with code 1.".into(),
        true,
        ThemeMode::Dark,
        None,
    );
    let mut rt = Runtime::new(
        state,
        screens::render_app,
        (1080.0, 720.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);

    assert!(rt.find("screen-fatal-error").is_some());
    assert!(rt.find("fatal-error-card").is_some());
    assert!(a11y_contains_text(
        &rt,
        "Host exited unexpectedly with code 1."
    ));
    assert!(rt.panic_report().is_none());

    // Clicking "Copy details" mounts the pinned notice toast above main-scroll.
    rt.try_click("btn-fatal-copy")
        .expect("click Copy details on fatal screen");
    rt.frame(FRAME_DT);
    assert!(rt.find("notice-toast-pinned").is_some());
    assert!(rt.find("notice-toast").is_some());

    rt.try_click("btn-dismiss-notice")
        .expect("dismiss pinned notice toast");
    rt.frame(FRAME_DT);
    assert!(rt.find("notice-toast").is_none());
}

#[test]
fn overview_shows_loading_badge_only_while_loading_initial() {
    let mut rt = new_headless_runtime((1280.0, 820.0));
    assert!(!rt.state.loading_initial);
    assert!(!a11y_contains_text(&rt, "Loading…"));

    rt.state.loading_initial = true;
    pump(&mut rt);
    assert!(a11y_contains_text(&rt, "Loading…"));

    rt.state.loading_initial = false;
    pump(&mut rt);
    assert!(!a11y_contains_text(&rt, "Loading…"));
}
