//! Zeroframe desktop application built on Rune.
//!
//! Owns process-level lifecycle: GUI flag parsing (`--smoke`, `--demo`, `--wait-pid`,
//! `--cleanup-old`), post-update binary cleanup, per-session single-instance coordination,
//! Win32 dark-mode and `WM_QUERYENDSESSION` protection, bounded `--smoke` verification,
//! and clean shutdown of the in-process `Backend`.

pub mod chrome;
#[cfg(test)]
pub mod coff_rsrc;
pub mod components;
pub mod icons;
pub mod platform;
pub mod screens;
pub mod smoke;
pub mod state;
pub mod theme;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rune::{
    App, AppHandle, AppSpec, CloseResponse, ColorScheme, CpuFirst, FrameEncoded, FrameOutcome,
    QuitReason, QuitResponse, Titlebar, Tx, WindowHandle,
};
use zeroframe_core::api::{Backend, MockBackend};

use crate::platform::{AppLog, AppPrefs, SingleInstanceGuard};
use crate::smoke::{SmokeReport, run_smoke_check, write_smoke_log, write_smoke_running};
use crate::state::{AppState, Route};
use crate::theme::ThemeMode;

const APP_ID: &str = "Zeroframe.App";
const DEFAULT_WINDOW_SIZE: (f32, f32) = (1280.0, 820.0);
const MIN_WINDOW_SIZE: (f32, f32) = (960.0, 620.0);
const SMOKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(150);
const SMOKE_HYDRATE_TIMEOUT: Duration = Duration::from_secs(90);
const SMOKE_ROUTE_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const BACKEND_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Parsed Zeroframe application flags plus remaining Rune-owned CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliOptions {
    pub smoke: bool,
    pub demo: bool,
    pub wait_pid: Option<u32>,
    pub cleanup_old: Option<u32>,
    pub rune_args: Vec<String>,
}

fn is_positive_u32(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty()
        && trimmed.bytes().all(|b| b.is_ascii_digit())
        && trimmed.parse::<u32>().is_ok_and(|n| n >= 1)
}

fn is_valid_size_arg(val: &str) -> bool {
    let trimmed = val.trim();
    let Some((w, h)) = trimmed.split_once('x') else {
        return false;
    };
    !w.is_empty()
        && !h.is_empty()
        && w.bytes().all(|b| b.is_ascii_digit())
        && h.bytes().all(|b| b.is_ascii_digit())
        && w.parse::<u32>().is_ok_and(|n| n > 0)
        && h.parse::<u32>().is_ok_and(|n| n > 0)
}

fn is_valid_gui_value(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty() && !trimmed.starts_with('-') && !zeroframe_cli::is_cli_verb(trimmed)
}

/// Returns `true` when `args` (excluding `argv[0]`) should launch the GUI instead of the CLI:
/// - Empty argument list, OR
/// - Every argument belongs to the GUI/Rune flag set (`--demo`, `--smoke`, `--dist`, `--dist=*`,
///   `--wait-pid <pid>`, `--wait-pid=*`, `--cleanup-old <pid>`, `--cleanup-old=*`,
///   `--scene <name>`, `--scene=*`, `--size <WxH>`, `--size=*`) with valid values.
///
/// Any CLI verb (`--help`, `-h`, `/?`, `--version`, `-V`, `-v`, `plan`, `operations`, `valorant`,
/// etc.), invalid value, or unknown argument dispatches to the CLI.
pub fn is_gui_invocation(args: &[OsString]) -> bool {
    if args.is_empty() {
        return true;
    }
    let mut i = 0;
    while i < args.len() {
        let Some(arg) = args[i].to_str() else {
            return false;
        };
        if zeroframe_cli::is_cli_verb(arg) {
            return false;
        }
        match arg {
            "--demo" | "--smoke" => {
                i += 1;
            }
            "--dist" => {
                if let Some(next_os) = args.get(i + 1) {
                    let Some(next) = next_os.to_str() else {
                        return false;
                    };
                    if next.starts_with('-') {
                        i += 1;
                    } else if is_valid_gui_value(next) {
                        i += 2;
                    } else {
                        return false;
                    }
                } else {
                    i += 1;
                }
            }
            "--wait-pid" | "--cleanup-old" => {
                if let Some(next) = args.get(i + 1).and_then(|v| v.to_str())
                    && is_positive_u32(next)
                {
                    i += 2;
                } else {
                    return false;
                }
            }
            "--size" => {
                if let Some(next) = args.get(i + 1).and_then(|v| v.to_str())
                    && is_valid_size_arg(next)
                {
                    i += 2;
                } else {
                    return false;
                }
            }
            "--scene" => {
                if let Some(next) = args.get(i + 1).and_then(|v| v.to_str())
                    && is_valid_gui_value(next)
                {
                    i += 2;
                } else {
                    return false;
                }
            }
            other => {
                if let Some(val) = other
                    .strip_prefix("--wait-pid=")
                    .or_else(|| other.strip_prefix("--cleanup-old="))
                {
                    if is_positive_u32(val) {
                        i += 1;
                    } else {
                        return false;
                    }
                } else if let Some(val) = other.strip_prefix("--size=") {
                    if is_valid_size_arg(val) {
                        i += 1;
                    } else {
                        return false;
                    }
                } else if let Some(val) = other
                    .strip_prefix("--scene=")
                    .or_else(|| other.strip_prefix("--dist="))
                {
                    if is_valid_gui_value(val) {
                        i += 1;
                    } else {
                        return false;
                    }
                } else {
                    return false;
                }
            }
        }
    }
    true
}

/// Parses Zeroframe-owned flags (`--smoke`, `--demo`, `--dist`, `--wait-pid <pid>`,
/// `--cleanup-old <pid>`) and preserves remaining arguments for Rune.
pub fn parse_cli_args(raw: &[String]) -> CliOptions {
    let mut opts = CliOptions::default();
    let mut iter = raw.iter().skip(1).peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--smoke" => opts.smoke = true,
            "--demo" => opts.demo = true,
            // Accepted and ignored for compatibility with legacy smoke invocations (`--smoke --dist`).
            "--dist" => {
                if let Some(next) = iter.peek()
                    && !next.starts_with('-')
                    && !zeroframe_cli::is_cli_verb(next)
                {
                    let _ = iter.next();
                }
            }
            "--wait-pid" => {
                if let Some(val) = iter.next() {
                    opts.wait_pid = val.trim().parse::<u32>().ok().filter(|&p| p > 0);
                }
            }
            "--cleanup-old" => {
                if let Some(val) = iter.next() {
                    opts.cleanup_old = val.trim().parse::<u32>().ok().filter(|&p| p > 0);
                }
            }
            other => {
                if let Some(val) = other.strip_prefix("--wait-pid=") {
                    opts.wait_pid = val.trim().parse::<u32>().ok().filter(|&p| p > 0);
                } else if let Some(val) = other.strip_prefix("--cleanup-old=") {
                    opts.cleanup_old = val.trim().parse::<u32>().ok().filter(|&p| p > 0);
                } else if other.starts_with("--dist=") {
                    // Ignored legacy flag with value.
                } else {
                    opts.rune_args.push(other.to_owned());
                }
            }
        }
    }
    opts
}

fn parse_theme_mode(raw: &str) -> ThemeMode {
    match raw {
        "dark" => ThemeMode::Dark,
        "light" => ThemeMode::Light,
        _ => ThemeMode::System,
    }
}

fn theme_mode_to_color_scheme(mode: ThemeMode) -> ColorScheme {
    match mode {
        ThemeMode::System => ColorScheme::System,
        ThemeMode::Light => ColorScheme::Light,
        ThemeMode::Dark => ColorScheme::Dark,
    }
}

fn extract_hwnd(window: &WindowHandle) -> Option<isize> {
    #[cfg(windows)]
    {
        window
            .with_raw_handle(|raw| match raw.as_raw() {
                rune::raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            })
            .ok()
            .flatten()
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}

fn on_close_request(s: &mut AppState, _tx: &mut Tx) -> CloseResponse {
    if !s.can_close() {
        let msg = if s.is_applying_update() {
            "Zeroframe is applying an update. Please wait until it finishes."
        } else {
            "Zeroframe is still making changes. Close it when they finish."
        };
        s.show_notice(msg, false);
        CloseResponse::Defer
    } else {
        CloseResponse::Close
    }
}

fn on_quit_request(s: &mut AppState, reason: QuitReason, _tx: &mut Tx) -> QuitResponse {
    if !s.can_close() {
        let msg = if s.is_applying_update() {
            "Zeroframe is applying an update. Please wait until it finishes."
        } else {
            "Zeroframe is still making changes. Close it when they finish."
        };
        s.show_notice(msg, false);
        if let Some(ref log) = s.log {
            log.info(&format!(
                "Deferred quit request ({reason:?}) while changes or update are active."
            ));
        }
        QuitResponse::Defer
    } else {
        QuitResponse::Quit
    }
}

struct PrewarmResult {
    backend: Result<Arc<dyn Backend>, String>,
}

type HydrateSignal = Arc<(Mutex<Option<Result<(), String>>>, Condvar)>;
type FrameSignal = Arc<(Mutex<u64>, Condvar)>;

#[allow(clippy::too_many_arguments)]
fn maybe_complete_hydration_signal(
    outcome: FrameOutcome,
    hydrate_done: &AtomicBool,
    any_frame_drawn: &AtomicBool,
    ready_logged: &AtomicBool,
    fatal_error_slot: &Mutex<Option<String>>,
    hydrate_signal: &HydrateSignal,
    log: &AppLog,
    smoke: bool,
    headless: bool,
) {
    if outcome == FrameOutcome::Drawn {
        any_frame_drawn.store(true, Ordering::Release);
    }
    if outcome == FrameOutcome::Skipped {
        return;
    }
    if !any_frame_drawn.load(Ordering::Acquire) || !hydrate_done.load(Ordering::Acquire) {
        return;
    }
    let fatal_opt = fatal_error_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(fatal) = fatal_opt {
        if smoke {
            let (lock, cv) = &**hydrate_signal;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(Err(fatal));
                cv.notify_all();
            }
        }
        return;
    }
    if !ready_logged.swap(true, Ordering::AcqRel) {
        if !headless {
            log.log_ui_ready();
        }
        let (lock, cv) = &**hydrate_signal;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Ok(()));
            cv.notify_all();
        }
    }
}

/// GUI entry point invoked by `main.rs` when no CLI verb is passed.
pub fn run_gui() -> ExitCode {
    platform::harden_dll_search_order();

    let raw_args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let opts = parse_cli_args(&raw_args);

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    if let Some(pid) = opts.wait_pid {
        zeroframe_update::wait_for_pid_exit(pid, 30_000);
        if let Some(ref dir) = exe_dir {
            zeroframe_update::cleanup_old_binaries(dir, Some(pid));
            zeroframe_update::cleanup_old_binaries(dir, None);
        }
    }
    if let Some(pid) = opts.cleanup_old
        && opts.wait_pid != Some(pid)
        && let Some(ref dir) = exe_dir
    {
        zeroframe_update::cleanup_old_binaries(dir, Some(pid));
    }

    let elevated = platform::is_elevated();
    let app_log = AppLog::init(elevated);
    let headless = rune::is_headless();

    app_log.info(&format!(
        "Starting Zeroframe v{} (elevated={}, smoke={}, demo={}, headless={}).",
        env!("CARGO_PKG_VERSION"),
        elevated,
        opts.smoke,
        opts.demo,
        headless,
    ));

    if opts.smoke {
        let _ = write_smoke_running(app_log.dir());
    }

    // Single-instance guard (skipped in --smoke, --demo, and headless runs).
    let single_instance_slot: Arc<Mutex<Option<SingleInstanceGuard>>> =
        if !opts.smoke && !opts.demo && !headless {
            match SingleInstanceGuard::acquire() {
                Some(guard) => Arc::new(Mutex::new(Some(guard))),
                None => {
                    app_log
                        .info("Another Zeroframe window is open; bringing it forward and exiting.");
                    SingleInstanceGuard::signal_existing();
                    return ExitCode::SUCCESS;
                }
            }
        } else {
            Arc::new(Mutex::new(None))
        };

    let prefs: AppPrefs = if headless {
        AppPrefs::default()
    } else {
        platform::load_app_prefs(elevated)
    };
    let theme_mode = parse_theme_mode(&prefs.theme_mode);
    let system_dark = if headless {
        true
    } else {
        platform::system_prefers_dark()
    };
    let initial_dark = theme_mode.resolve_dark(system_dark);

    rune::ensure_el_hooks();
    rune::set_app_id(APP_ID);
    #[cfg(target_os = "windows")]
    if !headless {
        rune::set_app_icon_resource(1);
    }

    let initial_size = if headless {
        DEFAULT_WINDOW_SIZE
    } else {
        platform::clamp_window_size(DEFAULT_WINDOW_SIZE)
    };

    let mut spec = AppSpec::without_init("Zeroframe", initial_size, screens::render_app);
    spec.min_size = Some(MIN_WINDOW_SIZE);
    spec.families = ("Segoe UI", "Consolas");

    let busy_flag = Arc::new(AtomicBool::new(false));
    let hwnd_slot = Arc::new(AtomicIsize::new(0));
    let backend_slot: Arc<Mutex<Option<Arc<dyn Backend>>>> = Arc::new(Mutex::new(None));
    let hydrate_signal: HydrateSignal = Arc::new((Mutex::new(None), Condvar::new()));
    let hydrate_pending: Arc<Mutex<BTreeSet<&'static str>>> = Arc::new(Mutex::new(BTreeSet::new()));
    let hydrate_done = Arc::new(AtomicBool::new(false));
    let fatal_error_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let any_frame_drawn = Arc::new(AtomicBool::new(false));
    let ready_logged = Arc::new(AtomicBool::new(false));
    let encoded_frames = Arc::new(AtomicU64::new(0));
    let frame_signal: FrameSignal = Arc::new((Mutex::new(0), Condvar::new()));
    let smoke_exit = Arc::new(AtomicU8::new(1));
    let smoke_finished = Arc::new(AtomicBool::new(false));
    let smoke_exiting = Arc::new(AtomicBool::new(false));
    let smoke_worker: Arc<Mutex<Option<thread::JoinHandle<()>>>> = Arc::new(Mutex::new(None));

    let mut app = App::new(spec)
        .args(opts.rune_args)
        .titlebar(Titlebar::new(theme::TITLEBAR_HEIGHT))
        .cpu_first(CpuFirst::Only)
        .color_scheme(theme_mode_to_color_scheme(theme_mode))
        .on_close_request(on_close_request)
        .on_quit_request_with_reason(on_quit_request);

    let app_handle = app.handle();

    if !headless {
        let on_win_hwnd = Arc::clone(&hwnd_slot);
        let on_win_busy = Arc::clone(&busy_flag);
        app = app.on_window(move |window: &WindowHandle| {
            if let Some(hwnd) = extract_hwnd(window) {
                on_win_hwnd.store(hwnd, Ordering::Release);
                platform::set_window_dark_mode(hwnd, initial_dark);
                platform::install_query_end_session_guard(hwnd, Arc::clone(&on_win_busy));
            }
        });

        let on_rel_hwnd = Arc::clone(&hwnd_slot);
        app = app.on_window_released(move |window: &WindowHandle| {
            let hwnd = extract_hwnd(window).unwrap_or_else(|| on_rel_hwnd.load(Ordering::Acquire));
            if hwnd != 0 {
                platform::set_shutdown_block(hwnd, None);
                platform::uninstall_query_end_session_guard(hwnd);
            }
            on_rel_hwnd.store(0, Ordering::Release);
        });
    }

    // Track UI readiness across both drawn and unchanged post-hydrate frames (since Rune skips
    // `on_frame_drawn` when a hydrate update changes only off-screen elements on Overview).
    let enc_log = app_log.clone();
    let enc_hydrate_done = Arc::clone(&hydrate_done);
    let enc_any_frame_drawn = Arc::clone(&any_frame_drawn);
    let enc_ready_logged = Arc::clone(&ready_logged);
    let enc_fatal_error_slot = Arc::clone(&fatal_error_slot);
    let enc_hydrate_signal = Arc::clone(&hydrate_signal);
    let enc_encoded_frames = Arc::clone(&encoded_frames);
    let enc_smoke = opts.smoke;
    let enc_headless = headless;

    app = app.on_frame_encoded(move |frame: &FrameEncoded| {
        enc_encoded_frames.fetch_add(1, Ordering::Relaxed);
        maybe_complete_hydration_signal(
            frame.outcome(),
            &enc_hydrate_done,
            &enc_any_frame_drawn,
            &enc_ready_logged,
            &enc_fatal_error_slot,
            &enc_hydrate_signal,
            &enc_log,
            enc_smoke,
            enc_headless,
        );
    });

    // Track UI readiness, shutdown block reason, DWM dark mode, and smoke frame steps.
    let drawn_log = app_log.clone();
    let drawn_hwnd = Arc::clone(&hwnd_slot);
    let drawn_busy_flag = Arc::clone(&busy_flag);
    let drawn_hydrate_done = Arc::clone(&hydrate_done);
    let drawn_any_frame_drawn = Arc::clone(&any_frame_drawn);
    let drawn_fatal_error_slot = Arc::clone(&fatal_error_slot);
    let drawn_hydrate_signal = Arc::clone(&hydrate_signal);
    let drawn_frame_signal = Arc::clone(&frame_signal);
    let drawn_ready_logged = Arc::clone(&ready_logged);
    let drawn_last_dark = Arc::new(AtomicBool::new(initial_dark));
    let drawn_last_shutdown_block = Arc::new(AtomicBool::new(false));
    let drawn_smoke = opts.smoke;
    let drawn_headless = headless;

    app = app.on_frame_drawn(move |rt| {
        let state = &rt.state;
        let hwnd = drawn_hwnd.load(Ordering::Acquire);

        if !drawn_headless && hwnd != 0 {
            let busy = !state.can_close();
            drawn_busy_flag.store(busy, Ordering::Release);
            let prev_block = drawn_last_shutdown_block.swap(busy, Ordering::AcqRel);
            if prev_block != busy {
                platform::set_shutdown_block(
                    hwnd,
                    if busy {
                        Some("Zeroframe is making changes")
                    } else {
                        None
                    },
                );
            }

            let dark = state.theme_mode.resolve_dark(rt.env().system_dark);
            let prev_dark = drawn_last_dark.swap(dark, Ordering::AcqRel);
            if prev_dark != dark {
                platform::set_window_dark_mode(hwnd, dark);
            }
        }

        // Notify waiters on each drawn frame (used by --smoke route stepping).
        {
            let (lock, cv) = &*drawn_frame_signal;
            let mut seq = lock.lock().unwrap_or_else(|e| e.into_inner());
            *seq = seq.wrapping_add(1);
            cv.notify_all();
        }

        if let Some(ref fatal) = state.fatal_error {
            let mut slot = drawn_fatal_error_slot
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(fatal.clone());
            }
        }
        if !state.loading_initial {
            drawn_hydrate_done.store(true, Ordering::Release);
        }
        maybe_complete_hydration_signal(
            FrameOutcome::Drawn,
            &drawn_hydrate_done,
            &drawn_any_frame_drawn,
            &drawn_ready_logged,
            &drawn_fatal_error_slot,
            &drawn_hydrate_signal,
            &drawn_log,
            drawn_smoke,
            drawn_headless,
        );
    });

    // Overlap backend initialization with native event-loop startup via `init_send`.
    let prewarm_demo = opts.demo || headless;
    let prewarm_smoke = opts.smoke;
    let prewarm_log = app_log.clone();
    let finish_backend_slot = Arc::clone(&backend_slot);
    let finish_handle = app_handle.clone();
    let finish_log = app_log.clone();
    let finish_single = Arc::clone(&single_instance_slot);
    let finish_busy = Arc::clone(&busy_flag);
    let finish_hydrate_pending = Arc::clone(&hydrate_pending);
    let finish_hydrate_done = Arc::clone(&hydrate_done);
    let finish_fatal_error = Arc::clone(&fatal_error_slot);
    let finish_smoke = opts.smoke;
    let finish_demo = opts.demo;
    let auto_check_updates = prefs.auto_check_updates;

    app = app.init_send(
        move || -> PrewarmResult {
            if prewarm_demo {
                PrewarmResult {
                    backend: Ok(Arc::new(MockBackend::demo()) as Arc<dyn Backend>),
                }
            } else {
                #[cfg(windows)]
                {
                    let live_res = if prewarm_smoke {
                        let timing_log = prewarm_log.clone();
                        zeroframe_win::windows_platform::new_live_backend_with_timing(Some(
                            Arc::new(move |msg: &str| timing_log.info(msg)),
                        ))
                    } else {
                        zeroframe_win::windows_platform::new_live_backend()
                    };
                    match live_res {
                        Ok(live) => PrewarmResult {
                            backend: Ok(Arc::new(live) as Arc<dyn Backend>),
                        },
                        Err(err) => {
                            let msg = format!("Could not initialize Zeroframe backend: {err}");
                            prewarm_log.error(&msg);
                            PrewarmResult { backend: Err(msg) }
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    let msg = "Live backend is only supported on Windows.".to_owned();
                    prewarm_log.error(&msg);
                    PrewarmResult { backend: Err(msg) }
                }
            }
        },
        move |prewarm| match prewarm.backend {
            Ok(backend) => {
                *finish_backend_slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&backend));

                if headless {
                    let mut st = AppState::new_headless(backend);
                    st.busy_flag = finish_busy;
                    st
                } else {
                    let mut st = AppState::new_live(
                        backend,
                        elevated,
                        finish_demo,
                        finish_smoke,
                        initial_dark,
                        theme_mode,
                        auto_check_updates,
                        Some(finish_log),
                        finish_single,
                    );
                    st.busy_flag = finish_busy;
                    st.hydrate_pending = finish_hydrate_pending;
                    st.hydrate_done = finish_hydrate_done;
                    st.set_app_handle(finish_handle);
                    st
                }
            }
            Err(err_msg) => {
                *finish_fatal_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(err_msg.clone());
                finish_hydrate_done.store(true, Ordering::Release);
                let mut st =
                    AppState::new_fatal(err_msg, initial_dark, theme_mode, Some(finish_log));
                st.busy_flag = finish_busy;
                st.hydrate_done = finish_hydrate_done;
                st.app_handle = Some(finish_handle);
                st
            }
        },
    );

    if !headless {
        let ready_started = Arc::new(AtomicBool::new(false));
        let ready_handle = app_handle.clone();
        let ready_log = app_log.clone();
        let ready_single = Arc::clone(&single_instance_slot);
        let ready_backend_slot = Arc::clone(&backend_slot);
        let ready_hydrate = Arc::clone(&hydrate_signal);
        let ready_hydrate_pending = Arc::clone(&hydrate_pending);
        let ready_hydrate_done = Arc::clone(&hydrate_done);
        let ready_encoded_frames = Arc::clone(&encoded_frames);
        let ready_frame = Arc::clone(&frame_signal);
        let ready_smoke_exit = Arc::clone(&smoke_exit);
        let ready_smoke_finished = Arc::clone(&smoke_finished);
        let ready_smoke_exiting = Arc::clone(&smoke_exiting);
        let ready_smoke_worker = Arc::clone(&smoke_worker);
        let ready_smoke = opts.smoke;
        let ready_demo = opts.demo;
        let ready_auto_update = prefs.auto_check_updates;

        app = app.on_ready(move |_: &WindowHandle| {
            if ready_started.swap(true, Ordering::AcqRel) {
                return;
            }

            if !ready_smoke && !ready_demo {
                let show_handle = ready_handle.clone();
                if let Ok(mut slot) = ready_single.lock()
                    && let Some(ref mut guard) = *slot
                {
                    guard.start_show_listener(move || {
                        show_handle.open();
                    });
                }
            }

            let start_update_check = !ready_smoke
                && !ready_demo
                && ready_auto_update
                && !zeroframe_update::auto_check_suppressed();

            let ready_on_ready_log = ready_log.clone();
            ready_handle.update(move |state, _tx| {
                if state.fatal_error.is_none() {
                    if ready_smoke {
                        ready_on_ready_log.info("Smoke on_ready fired; dispatching hydrate_async.");
                    }
                    state.hydrate_async();
                    if start_update_check {
                        state.start_startup_update_check();
                    }
                }
            });

            if ready_smoke {
                let h = ready_handle.clone();
                let b_slot = Arc::clone(&ready_backend_slot);
                let l = ready_log.clone();
                let hyd = Arc::clone(&ready_hydrate);
                let hyd_pending = Arc::clone(&ready_hydrate_pending);
                let hyd_done = Arc::clone(&ready_hydrate_done);
                let enc_frames = Arc::clone(&ready_encoded_frames);
                let frm = Arc::clone(&ready_frame);
                let exit_slot = Arc::clone(&ready_smoke_exit);
                let fin_slot = Arc::clone(&ready_smoke_finished);
                let exiting_slot = Arc::clone(&ready_smoke_exiting);
                if let Ok(jh) = thread::Builder::new()
                    .name("zeroframe-smoke-driver".into())
                    .spawn(move || {
                        run_smoke_driver(
                            h,
                            b_slot,
                            l,
                            hyd,
                            hyd_pending,
                            hyd_done,
                            enc_frames,
                            frm,
                            exit_slot,
                            fin_slot,
                            exiting_slot,
                        );
                    })
                {
                    *ready_smoke_worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(jh);
                }
            }
        });
    }

    app.run();

    // Signal the smoke driver to exit immediately (preventing up to a 90s wait if the window
    // closed before hydration or a route step finished) before joining the worker thread.
    smoke_exiting.store(true, Ordering::Release);
    {
        let (lock, cv) = &*hydrate_signal;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        cv.notify_all();
    }
    {
        let (lock, cv) = &*frame_signal;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        cv.notify_all();
    }

    // Ensure the smoke driver finishes cleanly before shutting down the backend.
    if let Some(jh) = smoke_worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = jh.join();
    }

    // Explicitly shut down the in-process backend before process exit so background workers
    // and database/lease handles are always released cleanly.
    if let Some(backend) = backend_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        && let Err(err) = backend.shutdown(BACKEND_SHUTDOWN_TIMEOUT)
    {
        app_log.error(&format!("Backend shutdown warning: {err}"));
    }

    // Release single-instance guard explicitly before exit.
    if let Ok(mut guard) = single_instance_slot.lock()
        && let Some(ref mut g) = *guard
    {
        g.release();
    }

    if opts.smoke {
        if !smoke_finished.load(Ordering::Acquire) {
            let report = SmokeReport {
                passed: false,
                lines: vec![
                    format!("Zeroframe smoke run (pid {})", std::process::id()),
                    "FAIL Zeroframe exited before smoke verification finished.".to_owned(),
                ],
            };
            let _ = write_smoke_log(app_log.dir(), &report);
            return ExitCode::from(1);
        }
        return ExitCode::from(smoke_exit.load(Ordering::Acquire));
    }

    app_log.info("Exiting cleanly.");
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn run_smoke_driver(
    handle: AppHandle<AppState>,
    backend_slot: Arc<Mutex<Option<Arc<dyn Backend>>>>,
    log: AppLog,
    hydrate_signal: HydrateSignal,
    hydrate_pending: Arc<Mutex<BTreeSet<&'static str>>>,
    hydrate_done: Arc<AtomicBool>,
    encoded_frames: Arc<AtomicU64>,
    frame_signal: FrameSignal,
    smoke_exit: Arc<AtomicU8>,
    smoke_finished: Arc<AtomicBool>,
    smoke_exiting: Arc<AtomicBool>,
) {
    let deadline = Instant::now() + SMOKE_TOTAL_TIMEOUT;
    let mut lines = Vec::new();
    let mut passed = true;

    // 1. Wait for initial hydration and first hydrated frame.
    let hydrate_outcome = {
        let (lock, cv) = &*hydrate_signal;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let hyd_deadline = Instant::now() + SMOKE_HYDRATE_TIMEOUT;
        while guard.is_none() && !smoke_exiting.load(Ordering::Acquire) {
            let now = Instant::now();
            if now >= hyd_deadline || now >= deadline {
                break;
            }
            let wait = hyd_deadline.min(deadline).saturating_duration_since(now);
            let (g, _) = cv
                .wait_timeout(guard, wait)
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
        guard.clone()
    };

    if smoke_exiting.load(Ordering::Acquire) {
        return;
    }

    match hydrate_outcome {
        Some(Ok(())) => {
            lines.push("OK   ui.hydrate: initial hydrated frame rendered".to_owned());
        }
        Some(Err(err)) => {
            passed = false;
            lines.push(format!("FAIL ui.hydrate: {err}"));
        }
        None => {
            passed = false;
            let pending: Vec<&'static str> = hydrate_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .copied()
                .collect();
            let frames = *frame_signal.0.lock().unwrap_or_else(|e| e.into_inner());
            let hyd_done = hydrate_done.load(Ordering::Acquire);
            let encoded = encoded_frames.load(Ordering::Relaxed);
            let msg = format!(
                "FAIL ui.hydrate: timed out waiting for initial hydrated frame (pending={pending:?}, hydrate_done={hyd_done}, frames={frames}, encoded_frames={encoded})"
            );
            log.error(&msg);
            lines.push(msg);
        }
    }

    // 2. Run all 7 read-only backend verification checks against the in-process backend.
    if passed {
        if smoke_exiting.load(Ordering::Acquire) {
            return;
        }
        let backend_opt = backend_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(backend) = backend_opt {
            let check_report = run_smoke_check(backend.as_ref(), &log);
            if !check_report.passed {
                passed = false;
            }
            lines.extend(check_report.lines);
        } else {
            passed = false;
            lines.push("FAIL backend: in-process backend unavailable".to_owned());
        }
    }

    // 3. Visit and render all 7 desktop routes inside the live Rune window.
    if passed {
        for &route in Route::all() {
            if smoke_exiting.load(Ordering::Acquire) {
                return;
            }
            let now = Instant::now();
            if now >= deadline {
                passed = false;
                lines.push(format!(
                    "FAIL route.{}: exceeded total 150s smoke timeout",
                    route.key()
                ));
                break;
            }

            let before_seq = {
                let (lock, _) = &*frame_signal;
                *lock.lock().unwrap_or_else(|e| e.into_inner())
            };

            handle.update(move |state, _tx| {
                state.navigate(route);
            });

            let rendered = {
                let (lock, cv) = &*frame_signal;
                let mut seq = lock.lock().unwrap_or_else(|e| e.into_inner());
                let step_deadline = (Instant::now() + SMOKE_ROUTE_FRAME_TIMEOUT).min(deadline);
                while *seq == before_seq && !smoke_exiting.load(Ordering::Acquire) {
                    let t = Instant::now();
                    if t >= step_deadline {
                        break;
                    }
                    let (g, _) = cv
                        .wait_timeout(seq, step_deadline.saturating_duration_since(t))
                        .unwrap_or_else(|e| e.into_inner());
                    seq = g;
                }
                *seq != before_seq
            };

            if smoke_exiting.load(Ordering::Acquire) {
                return;
            }

            if rendered {
                lines.push(format!("OK   route.{}: rendered", route.key()));
            } else {
                // Navigation may not force a redraw if already on the initial route (Overview);
                // accept Overview if it already rendered during hydration.
                if route == Route::Overview {
                    lines.push("OK   route.overview: rendered (initial)".to_owned());
                } else {
                    passed = false;
                    lines.push(format!(
                        "FAIL route.{}: timed out waiting for rendered frame",
                        route.key()
                    ));
                }
            }
        }
    }

    if smoke_exiting.load(Ordering::Acquire) {
        return;
    }

    let report = SmokeReport { passed, lines };
    if let Err(err) = write_smoke_log(log.dir(), &report) {
        log.error(&format!("Failed writing smoke.log: {err}"));
        smoke_exit.store(1, Ordering::Release);
    } else {
        smoke_exit.store(if passed { 0 } else { 1 }, Ordering::Release);
    }
    smoke_finished.store(true, Ordering::Release);
    handle.quit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_args_extracts_app_flags_and_preserves_rune_args() {
        let raw: Vec<String> = [
            "Zeroframe.exe",
            "--smoke",
            "--dist",
            "--demo",
            "--wait-pid",
            "4321",
            "--cleanup-old=9876",
            "--scene",
            "overview",
            "--size",
            "1280x820",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let opts = parse_cli_args(&raw);
        assert!(opts.smoke);
        assert!(opts.demo);
        assert_eq!(opts.wait_pid, Some(4321));
        assert_eq!(opts.cleanup_old, Some(9876));
        assert_eq!(
            opts.rune_args,
            vec!["--scene", "overview", "--size", "1280x820"]
        );
    }

    #[test]
    fn parse_cli_args_rejects_zero_or_invalid_pids() {
        let raw: Vec<String> = ["Zeroframe.exe", "--wait-pid", "0", "--cleanup-old", "abc"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let opts = parse_cli_args(&raw);
        assert_eq!(opts.wait_pid, None);
        assert_eq!(opts.cleanup_old, None);
        assert!(opts.rune_args.is_empty());
    }

    #[test]
    fn is_gui_invocation_distinguishes_gui_flags_from_cli_commands() {
        let os = |items: &[&str]| -> Vec<OsString> { items.iter().map(OsString::from).collect() };

        assert!(is_gui_invocation(&os(&[])));
        assert!(is_gui_invocation(&os(&["--demo"])));
        assert!(is_gui_invocation(&os(&["--smoke", "--dist"])));
        assert!(is_gui_invocation(&os(&["--smoke", "--dist", "C:\\out"])));
        assert!(is_gui_invocation(&os(&[
            "--demo",
            "--wait-pid",
            "4321",
            "--cleanup-old=9876",
            "--scene",
            "overview",
            "--size",
            "1280x820",
        ])));
        assert!(is_gui_invocation(&os(&["--dist=dist", "--size=1280x820"])));

        assert!(!is_gui_invocation(&os(&["--help"])));
        assert!(!is_gui_invocation(&os(&["-h"])));
        assert!(!is_gui_invocation(&os(&["/?"])));
        assert!(!is_gui_invocation(&os(&["--version"])));
        assert!(!is_gui_invocation(&os(&["-V"])));
        assert!(!is_gui_invocation(&os(&["-v"])));
        assert!(!is_gui_invocation(&os(&["plan"])));
        assert!(!is_gui_invocation(&os(&["operations"])));
        assert!(!is_gui_invocation(&os(&["valorant"])));
        assert!(!is_gui_invocation(&os(&["licenses"])));
        assert!(!is_gui_invocation(&os(&["--unknown"])));
        assert!(!is_gui_invocation(&os(&["--wait-pid"])));
        assert!(!is_gui_invocation(&os(&["--demo", "plan"])));
    }

    #[test]
    fn is_gui_invocation_rejects_invalid_flag_values() {
        let os = |items: &[&str]| -> Vec<OsString> { items.iter().map(OsString::from).collect() };

        // --wait-pid / --cleanup-old require positive u32 (>= 1)
        assert!(!is_gui_invocation(&os(&["--wait-pid", "0"])));
        assert!(!is_gui_invocation(&os(&["--wait-pid=0"])));
        assert!(!is_gui_invocation(&os(&["--wait-pid", "abc"])));
        assert!(!is_gui_invocation(&os(&["--wait-pid="])));
        assert!(!is_gui_invocation(&os(&["--wait-pid=+1"])));
        assert!(!is_gui_invocation(&os(&["--cleanup-old", "0"])));
        assert!(!is_gui_invocation(&os(&["--cleanup-old=0"])));
        assert!(!is_gui_invocation(&os(&["--cleanup-old", "abc"])));
        assert!(!is_gui_invocation(&os(&["--cleanup-old="])));

        // --size requires <u32>x<u32> with both > 0
        assert!(!is_gui_invocation(&os(&["--size", "0x820"])));
        assert!(!is_gui_invocation(&os(&["--size", "1280x0"])));
        assert!(!is_gui_invocation(&os(&["--size", "1280"])));
        assert!(!is_gui_invocation(&os(&["--size", "axb"])));
        assert!(!is_gui_invocation(&os(&["--size=0x0"])));
        assert!(!is_gui_invocation(&os(&["--size=1280x"])));
        assert!(!is_gui_invocation(&os(&["--size="])));

        // --scene / --dist require non-empty non-CLI-verb values
        assert!(!is_gui_invocation(&os(&["--scene", ""])));
        assert!(!is_gui_invocation(&os(&["--scene="])));
        assert!(!is_gui_invocation(&os(&["--scene", "plan"])));
        assert!(!is_gui_invocation(&os(&["--scene=plan"])));
        assert!(!is_gui_invocation(&os(&["--scene", "--demo"])));
        assert!(!is_gui_invocation(&os(&["--scene=--demo"])));
        assert!(!is_gui_invocation(&os(&["--dist="])));
        assert!(!is_gui_invocation(&os(&["--dist=plan"])));
        assert!(!is_gui_invocation(&os(&["--dist", ""])));
        assert!(!is_gui_invocation(&os(&["--dist", "plan"])));
        assert!(!is_gui_invocation(&os(&["--dist=--help"])));
    }

    #[test]
    fn hydration_signal_completes_on_unchanged_frame_after_initial_draw() {
        let hydrate_done = AtomicBool::new(false);
        let any_frame_drawn = AtomicBool::new(false);
        let ready_logged = AtomicBool::new(false);
        let fatal_error_slot = Mutex::new(None);
        let hydrate_signal: HydrateSignal = Arc::new((Mutex::new(None), Condvar::new()));
        let log = AppLog::init_at(std::path::PathBuf::new());

        // (a) Before any Drawn frame, Unchanged does not signal even if hydrate_done is true.
        hydrate_done.store(true, Ordering::Release);
        maybe_complete_hydration_signal(
            FrameOutcome::Unchanged,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );
        assert!(hydrate_signal.0.lock().unwrap().is_none());
        assert!(!ready_logged.load(Ordering::Acquire));

        // (b) After a Drawn frame with hydrate_done=false, nothing signals.
        hydrate_done.store(false, Ordering::Release);
        maybe_complete_hydration_signal(
            FrameOutcome::Drawn,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );
        assert!(any_frame_drawn.load(Ordering::Acquire));
        assert!(hydrate_signal.0.lock().unwrap().is_none());
        assert!(!ready_logged.load(Ordering::Acquire));

        // (c) Once hydrate_done=true, Skipped does not signal.
        hydrate_done.store(true, Ordering::Release);
        maybe_complete_hydration_signal(
            FrameOutcome::Skipped,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );
        assert!(hydrate_signal.0.lock().unwrap().is_none());
        assert!(!ready_logged.load(Ordering::Acquire));

        // (d) Unchanged after an initial Drawn frame and hydrate_done=true signals Ok(()).
        maybe_complete_hydration_signal(
            FrameOutcome::Unchanged,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );
        assert_eq!(*hydrate_signal.0.lock().unwrap(), Some(Ok(())));
        assert!(ready_logged.load(Ordering::Acquire));

        // (e) Subsequent calls are idempotent.
        maybe_complete_hydration_signal(
            FrameOutcome::Drawn,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );
        assert_eq!(*hydrate_signal.0.lock().unwrap(), Some(Ok(())));
        assert!(ready_logged.load(Ordering::Acquire));
    }

    #[test]
    fn hydration_signal_reports_fatal_error_in_smoke_without_logging_ready() {
        let hydrate_done = AtomicBool::new(true);
        let any_frame_drawn = AtomicBool::new(false);
        let ready_logged = AtomicBool::new(false);
        let fatal_error_slot = Mutex::new(Some("backend init failed".to_owned()));
        let hydrate_signal: HydrateSignal = Arc::new((Mutex::new(None), Condvar::new()));
        let log = AppLog::init_at(std::path::PathBuf::new());

        maybe_complete_hydration_signal(
            FrameOutcome::Drawn,
            &hydrate_done,
            &any_frame_drawn,
            &ready_logged,
            &fatal_error_slot,
            &hydrate_signal,
            &log,
            true,
            true,
        );

        assert_eq!(
            *hydrate_signal.0.lock().unwrap(),
            Some(Err("backend init failed".to_owned()))
        );
        assert!(!ready_logged.load(Ordering::Acquire));
    }
}
