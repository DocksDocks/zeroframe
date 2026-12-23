use crate::components::{
    BtnTone, badge_pill, blockers_notice, callout_banner, card_container, checkbox_control,
    compact_button, hairline, icon_button, modal_backdrop, status_dot,
};
use crate::icons::{
    icon_apps, icon_checklist, icon_chevron_right, icon_close, icon_history, icon_optimize,
    icon_refresh, icon_shield, icon_sparkles,
};
use crate::state::{AppState, Route, SetupWizardState};
use crate::theme::{
    Palette, T_BODY, T_BTN, T_CAPTION, T_CARD_TITLE, T_LABEL, T_MICRO, T_MONO, T_PAGE_TITLE, T_ROW,
    T_SECTION,
};
use rune::{Color, El, ScrollSpec, col, row, text, text_static};
use zeroframe_core::api::dto::{
    ChecklistStatus, HistoryBatch, HistoryStatus, ScanFinding, ScanReport, Severity, SystemInfo,
    TweakState, VanguardReadiness,
};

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

fn readiness_badge(label: &str, state: Option<bool>, on_text: &str, p: Palette) -> El {
    let (status_str, fg, bg) = match state {
        Some(true) => (on_text, p.emerald, p.emerald.alpha(0.14)),
        Some(false) => ("Off", p.amber, p.amber.alpha(0.14)),
        None => ("Unknown", p.text_muted, p.control_bg),
    };
    badge_pill(format!("{label}: {status_str}"), fg, bg, p)
}

fn render_vanguard_card(vanguard: &VanguardReadiness, p: Palette) -> El {
    let vg_badge = if vanguard.service_installed {
        badge_pill("Vanguard: Installed", p.emerald, p.emerald.alpha(0.14), p)
    } else {
        badge_pill("Vanguard: Not installed", p.text_secondary, p.control_bg, p)
    };

    card_container("overview-card-vanguard", p)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon_shield(p.emerald, 14.0))
                        .child(
                            text_static("VANGUARD & SECURITY")
                                .font(T_MICRO)
                                .color(p.text_muted),
                        ),
                )
                .child(badge_pill("Read-only", p.text_secondary, p.well, p)),
        )
        .child(
            row()
                .key("vanguard-status-badges")
                .w_full()
                .gap(6.0)
                .flex_wrap()
                .child(readiness_badge("Memory Integrity", vanguard.hvci, "On", p))
                .child(readiness_badge(
                    "Secure Boot",
                    vanguard.secure_boot,
                    "On",
                    p,
                ))
                .child(readiness_badge("TPM", vanguard.tpm, "Ready", p))
                .child(vg_badge),
        )
        .child(
            text_static(
                "Zeroframe never modifies TPM, Secure Boot, Memory Integrity, or Riot Vanguard.",
            )
            .font(T_CAPTION)
            .color(p.text_muted)
            .w_full()
            .wrap(),
        )
}

fn render_system_cards(info: Option<&SystemInfo>, p: Palette, window_w: f32) -> El {
    let Some(info) = info else {
        return card_container("overview-system-loading", p).child(
            text_static("Reading system hardware and security status…")
                .font(T_BODY)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    };

    // 1. OS card
    let mut os_meta = Vec::new();
    if let Some(ref ver) = info.os.display_version
        && !ver.is_empty()
    {
        os_meta.push(format!("Version {ver}"));
    }
    if let Some(ref build) = info.os.build
        && !build.is_empty()
    {
        os_meta.push(format!("Build {build}"));
    }
    let os_sub = if os_meta.is_empty() {
        "Windows 11".to_owned()
    } else {
        os_meta.join(" · ")
    };

    let mut os_header = row().w_full().center_y().justify_between().gap(8.0).child(
        text_static("OPERATING SYSTEM")
            .font(T_MICRO)
            .color(p.text_muted),
    );
    if let Some(ram) = info.ram_gb {
        os_header = os_header.child(badge_pill(
            format!("{ram} GB RAM"),
            p.text_secondary,
            p.well,
            p,
        ));
    }

    let mut os_card = card_container("overview-card-os", p)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(os_header)
        .child(
            text(info.os.caption.as_str())
                .font(T_CARD_TITLE)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .child(
            text(os_sub)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    if let Some(ref board) = info.board {
        let board_line = match board.bios.as_deref() {
            Some(bios) if !bios.is_empty() => format!("{} · BIOS {bios}", board.name),
            _ => board.name.clone(),
        };
        os_card = os_card.child(
            text(board_line)
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    // 2. CPU card
    let (cpu_name, cpu_sub) = match info.cpu.as_ref() {
        Some(cpu) => (
            cpu.name.clone(),
            format!("{} cores · {} threads", cpu.cores, cpu.threads),
        ),
        None => (
            "Processor unavailable".to_owned(),
            "Hardware summary not reported".to_owned(),
        ),
    };
    let cpu_card = card_container("overview-card-cpu", p)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text_static("PROCESSOR").font(T_MICRO).color(p.text_muted))
        .child(
            text(cpu_name)
                .font(T_CARD_TITLE)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .child(
            text(cpu_sub)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    // 3. GPU card
    let (gpu_name, gpu_driver) = match info.gpus.first() {
        Some(gpu) => {
            let extra = if info.gpus.len() > 1 {
                format!(" (+{} more)", info.gpus.len() - 1)
            } else {
                String::new()
            };
            let drv = match gpu.driver.as_deref() {
                Some(d) if !d.is_empty() => format!("Driver {d}"),
                _ => "Driver version unavailable".to_owned(),
            };
            (format!("{}{}", gpu.name, extra), drv)
        }
        None => (
            "Graphics adapter unavailable".to_owned(),
            "No GPU reported".to_owned(),
        ),
    };
    let primary_display = info
        .displays
        .iter()
        .find(|d| d.primary && !d.r#virtual)
        .or_else(|| info.displays.iter().find(|d| !d.r#virtual))
        .or_else(|| info.displays.first());

    let mut gpu_card = card_container("overview-card-gpu", p)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text_static("GRAPHICS").font(T_MICRO).color(p.text_muted))
        .child(
            text(gpu_name)
                .font(T_CARD_TITLE)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .child(
            text(gpu_driver)
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );
    if let Some(disp) = primary_display {
        let hz = disp.refresh_hz.round() as i32;
        gpu_card = gpu_card.child(
            text(format!("Display: {}×{} · {hz} Hz", disp.width, disp.height))
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    // 4. Vanguard & Security card
    let vanguard_card = render_vanguard_card(&info.vanguard, p);

    if window_w >= 780.0 {
        col()
            .key("overview-readiness-grid")
            .w_full()
            .gap(12.0)
            .child(
                row()
                    .key("overview-readiness-row-1")
                    .w_full()
                    .gap(12.0)
                    .child(os_card)
                    .child(cpu_card),
            )
            .child(
                row()
                    .key("overview-readiness-row-2")
                    .w_full()
                    .gap(12.0)
                    .child(gpu_card)
                    .child(vanguard_card),
            )
    } else {
        col()
            .key("overview-readiness-grid")
            .w_full()
            .gap(12.0)
            .child(os_card)
            .child(cpu_card)
            .child(gpu_card)
            .child(vanguard_card)
    }
}

fn severity_pill(severity: Severity, p: Palette) -> El {
    let (label, fg, bg) = match severity {
        Severity::Harmful => ("Harmful", p.crimson, p.crimson.alpha(0.14)),
        Severity::VanguardRisk => ("Vanguard risk", p.amber, p.amber.alpha(0.16)),
        Severity::Placebo => ("Placebo", p.info, p.info.alpha(0.14)),
    };
    badge_pill(label, fg, bg, p)
}

fn render_scan_finding_row(s: &AppState, finding: &ScanFinding, p: Palette) -> El {
    let can_fix = s.elevated && !s.is_change_busy();
    let finding_id = finding.id.clone();

    let mut pills = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(severity_pill(finding.severity, p));
    if finding.fix_requires_reboot {
        pills = pills.child(badge_pill("Restart", p.amber, p.amber.alpha(0.14), p));
    }

    let header_left = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(pills)
        .child(
            text(finding.title.as_str())
                .font(T_ROW)
                .color(p.text)
                .w_full()
                .wrap(),
        );

    let action = if finding.fixable {
        compact_button(
            format!("btn-fix-finding-{}", finding.id),
            "Fix",
            BtnTone::Accent,
            p,
            can_fix,
            move |s, _| s.fix_finding(&finding_id),
        )
    } else {
        badge_pill("Manual check", p.text_muted, p.control_bg, p)
    };

    let mut item = col()
        .key(format!("scan-finding-{}", finding.id))
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(10.0)
        .fill(p.well)
        .border(p.hair, p.border)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .justify_between()
                .child(header_left)
                .child(action),
        )
        .child(
            text(format!(
                "Now: {}  →  Recommended: {}",
                finding.current, finding.recommended
            ))
            .font(T_MONO)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        )
        .child(
            text(finding.explanation.as_str())
                .font(T_CAPTION)
                .color(p.text_secondary)
                .w_full()
                .wrap(),
        );

    if let Some(ref desc) = finding.fix_description
        && finding.fixable
        && !desc.is_empty()
    {
        item = item.child(
            text(format!("Fix: {desc}"))
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    } else if let Some(ref instructions) = finding.instructions
        && !instructions.is_empty()
    {
        item = item.child(
            text(instructions.as_str())
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }

    item
}

fn render_scan_section(s: &AppState, report: Option<&ScanReport>, p: Palette) -> El {
    let status_pill = match report {
        Some(r) if r.findings.is_empty() => {
            badge_pill("All clear", p.emerald, p.emerald.alpha(0.14), p)
        }
        Some(r) => {
            let n = r.findings.len();
            let label = if n == 1 {
                "1 finding".to_owned()
            } else {
                format!("{n} findings")
            };
            badge_pill(label, p.amber, p.amber.alpha(0.14), p)
        }
        None if s.scan_busy => badge_pill("Scanning…", p.info, p.info.alpha(0.14), p),
        None => badge_pill("Not run", p.text_muted, p.control_bg, p),
    };

    let mut card = card_container("overview-scan-card", p).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(10.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(text_static("System scan").font(T_SECTION).color(p.text))
                    .child(status_pill),
            )
            .child(
                text_static("Checks for harmful settings, Vanguard risks, and placebo tweaks")
                    .font(T_CAPTION)
                    .color(p.text_muted)
                    .shrink()
                    .truncate(),
            ),
    );

    match report {
        None => {
            let (title, body) = if s.scan_busy {
                (
                    "Scanning this PC…",
                    "Inspecting registry and driver state in read-only mode.",
                )
            } else {
                (
                    "No scan report yet",
                    "Run a read-only scan to check for harmful tweaks, vulnerable drivers, or Vanguard risks.",
                )
            };
            card = card.child(callout_banner(
                "overview-scan-empty",
                BtnTone::Neutral,
                title,
                body,
                p,
                None,
            ));
        }
        Some(r) if r.findings.is_empty() => {
            card = card.child(callout_banner(
                "overview-scan-clean",
                BtnTone::Emerald,
                "No issues found",
                "Zeroframe did not detect harmful tweaks, Vanguard conflicts, or placebo settings on this PC.",
                p,
                None,
            ));
            if !r.skipped.is_empty() {
                card = card.child(
                    text(format!("Skipped checks: {}", r.skipped.join(", ")))
                        .font(T_CAPTION)
                        .color(p.text_muted)
                        .w_full()
                        .wrap(),
                );
            }
        }
        Some(r) => {
            let mut list = col().key("overview-scan-findings").w_full().gap(8.0);
            for finding in &r.findings {
                list = list.child(render_scan_finding_row(s, finding, p));
            }
            card = card.child(list);
            if !r.skipped.is_empty() {
                card = card.child(
                    text(format!("Skipped checks: {}", r.skipped.join(", ")))
                        .font(T_CAPTION)
                        .color(p.text_muted)
                        .w_full()
                        .wrap(),
                );
            }
        }
    }

    card
}

#[allow(clippy::too_many_arguments)]
fn metric_card(
    key: &'static str,
    title: &'static str,
    value: String,
    subtitle: String,
    icon: El,
    route: Route,
    highlight: bool,
    p: Palette,
) -> El {
    let a11y_label = format!("{title}: {value}, {subtitle}");
    col()
        .key(key)
        .role("button")
        .label(a11y_label)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .padding(14.0)
        .gap(6.0)
        .radius(14.0)
        .continuous_corners()
        .fill(p.surface)
        .border(
            p.hair,
            if highlight {
                p.accent.alpha(0.38)
            } else {
                p.border
            },
        )
        .focusable(true)
        .hover(p.surface_raised)
        .press(p.press)
        .on_press(move |s: &mut AppState| s.navigate(route))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(6.0)
                .child(
                    row().gap(6.0).center_y().child(icon).child(
                        text_static(title)
                            .font(T_LABEL)
                            .color(p.text_secondary)
                            .a11y_hidden(),
                    ),
                )
                .child(icon_chevron_right(p.text_muted, 14.0)),
        )
        .child(
            text(value)
                .font(T_CARD_TITLE)
                .color(p.text)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(subtitle)
                .font(T_CAPTION)
                .color(p.text_muted)
                .w_full()
                .wrap()
                .a11y_hidden(),
        )
}

fn render_metrics_grid(s: &AppState, p: Palette, window_w: f32) -> El {
    let applied_tweaks = s
        .tweaks
        .iter()
        .filter(|t| t.state == TweakState::Applied)
        .count();
    let pending_tweaks = s.pending_tweak_count();
    let tweaks_sub = if pending_tweaks > 0 {
        format!("{applied_tweaks} applied · {pending_tweaks} staged")
    } else {
        format!("{applied_tweaks} applied")
    };

    let pending_apps = s.pending_app_count();
    let guarded_apps = s.apps.iter().filter(|a| a.guarded).count();
    let apps_sub = if pending_apps > 0 {
        format!("{pending_apps} pending removal")
    } else {
        format!("{guarded_apps} protected by guardrails")
    };

    let (ready_count, attention_count) = if let Some(ref counts) = s.checklist_counts {
        (
            counts.fine.max(0) as usize,
            counts.to_change.max(0) as usize,
        )
    } else {
        let ready = s
            .checklist
            .iter()
            .filter(|i| i.status == ChecklistStatus::Ok)
            .count();
        (ready, s.checklist_attention_count())
    };
    let checklist_value = if attention_count > 0 {
        format!("{attention_count} to check")
    } else {
        format!("{ready_count} ready")
    };
    let checklist_sub = format!("{ready_count} ready · {attention_count} attention");

    let active_batches = s.history.iter().filter(|b| b.in_effect > 0).count();
    let history_value = format!(
        "{} {}",
        s.history.len(),
        if s.history.len() == 1 {
            "batch"
        } else {
            "batches"
        }
    );
    let history_sub = format!("{active_batches} active in effect");

    let c_tweaks = metric_card(
        "metric-card-tweaks",
        "Tweaks",
        format!("{} catalog", s.tweaks.len()),
        tweaks_sub,
        icon_optimize(p.accent, 15.0),
        Route::Optimize,
        pending_tweaks > 0,
        p,
    );
    let c_apps = metric_card(
        "metric-card-apps",
        "Apps",
        format!("{} apps", s.apps.len()),
        apps_sub,
        icon_apps(p.accent, 15.0),
        Route::Apps,
        pending_apps > 0,
        p,
    );
    let c_checklist = metric_card(
        "metric-card-checklist",
        "Checklist",
        checklist_value,
        checklist_sub,
        icon_checklist(p.accent, 15.0),
        Route::Checklist,
        attention_count > 0,
        p,
    );
    let c_history = metric_card(
        "metric-card-history",
        "History",
        history_value,
        history_sub,
        icon_history(p.accent, 15.0),
        Route::History,
        false,
        p,
    );

    if window_w >= 980.0 {
        row()
            .key("overview-metrics-grid")
            .w_full()
            .gap(12.0)
            .child(c_tweaks)
            .child(c_apps)
            .child(c_checklist)
            .child(c_history)
    } else if window_w >= 640.0 {
        col()
            .key("overview-metrics-grid")
            .w_full()
            .gap(12.0)
            .child(row().w_full().gap(12.0).child(c_tweaks).child(c_apps))
            .child(row().w_full().gap(12.0).child(c_checklist).child(c_history))
    } else {
        col()
            .key("overview-metrics-grid")
            .w_full()
            .gap(10.0)
            .child(c_tweaks)
            .child(c_apps)
            .child(c_checklist)
            .child(c_history)
    }
}

fn history_status_pill(status: HistoryStatus, p: Palette) -> El {
    let (label, fg, bg) = match status {
        HistoryStatus::Applied => ("Applied", p.emerald, p.emerald.alpha(0.14)),
        HistoryStatus::Partial => ("Partial", p.amber, p.amber.alpha(0.14)),
        HistoryStatus::Reverted => ("Reverted", p.text_muted, p.control_bg),
    };
    badge_pill(label, fg, bg, p)
}

fn render_recent_history(batches: &[HistoryBatch], p: Palette) -> El {
    let mut card = card_container("overview-recent-history", p).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(text_static("Recent history").font(T_SECTION).color(p.text))
            .child(compact_button(
                "btn-overview-view-history",
                "View history",
                BtnTone::Subtle,
                p,
                true,
                |s, _| s.navigate(Route::History),
            )),
    );

    if batches.is_empty() {
        return card.child(
            text_static(
                "No changes applied yet. Every batch you apply is journaled here with snapshot-backed undo.",
            )
            .font(T_CAPTION)
            .color(p.text_muted)
            .w_full()
            .wrap(),
        );
    }

    let mut list = col().w_full().gap(6.0);
    for batch in batches.iter().take(3) {
        let tweak_summary = if batch.tweaks.is_empty() {
            format!(
                "{} {} ({} in effect)",
                batch.changes,
                if batch.changes == 1 {
                    "change"
                } else {
                    "changes"
                },
                batch.in_effect
            )
        } else {
            let names: Vec<&str> = batch
                .tweaks
                .iter()
                .take(3)
                .map(|t| t.title.as_str())
                .collect();
            let more = if batch.tweaks.len() > 3 {
                format!(" +{} more", batch.tweaks.len() - 3)
            } else {
                String::new()
            };
            format!("{}{}", names.join(", "), more)
        };

        list = list.child(
            row()
                .key(format!("overview-history-{}", batch.id))
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(p.well)
                .border(p.hair, p.border)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(
                            text(format_timestamp(&batch.applied_at))
                                .font(T_ROW)
                                .color(p.text)
                                .truncate(),
                        )
                        .child(
                            text(tweak_summary)
                                .font(T_CAPTION)
                                .color(p.text_secondary)
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(history_status_pill(batch.status, p)),
        );
    }

    card = card.child(list);
    card
}

/// Renders the Overview screen: system readiness, Vanguard status, scanner findings,
/// quick metrics cards, and recent history preview.
pub fn render(s: &AppState, p: Palette, window_w: f32) -> El {
    let can_setup = !s.is_change_busy();
    let can_scan = !s.scan_busy;

    let mut setup_btn = row()
        .key("btn-open-setup")
        .role("button")
        .label("Quick setup")
        .h(34.0)
        .px(14.0)
        .gap(7.0)
        .center()
        .radius(9.0)
        .border(p.hair, Color::WHITE.alpha(0.16));
    if can_setup {
        setup_btn = setup_btn
            .gradient(p.accent_hi, p.accent)
            .shadow(2.0, 10.0, p.accent.alpha(0.28))
            .focusable(true)
            .hover(Color::WHITE.alpha(0.10))
            .press(Color::BLACK.alpha(0.14))
            .on_press(|s: &mut AppState| s.open_setup_wizard());
    } else {
        setup_btn = setup_btn.fill(p.accent.alpha(0.45));
    }
    setup_btn = setup_btn
        .child(icon_sparkles(p.text_on_accent, 14.0))
        .child(
            text_static("Quick setup")
                .font(T_BTN)
                .color(if can_setup {
                    p.text_on_accent
                } else {
                    p.text_on_accent.alpha(0.55)
                })
                .a11y_hidden(),
        );

    let mut scan_btn = row()
        .key("btn-run-scan")
        .role("button")
        .label(if s.scan_busy { "Scanning" } else { "Run scan" })
        .h(34.0)
        .px(12.0)
        .gap(7.0)
        .center()
        .radius(9.0)
        .fill(if can_scan {
            p.control_bg
        } else {
            p.control_bg.alpha(0.45)
        })
        .border(
            p.hair,
            if can_scan {
                p.border_strong
            } else {
                p.border_strong.alpha(0.45)
            },
        );
    if can_scan {
        scan_btn = scan_btn
            .focusable(true)
            .hover(p.hover)
            .press(p.press)
            .on_press(|s: &mut AppState| s.run_scan());
    }
    scan_btn = scan_btn
        .child(icon_refresh(
            if can_scan {
                p.text_secondary
            } else {
                p.text_muted
            },
            14.0,
        ))
        .child(
            text_static(if s.scan_busy {
                "Scanning…"
            } else {
                "Run scan"
            })
            .font(T_LABEL)
            .color(if can_scan { p.text } else { p.text_muted })
            .a11y_hidden(),
        );

    let mut heading_row = row()
        .gap(8.0)
        .center_y()
        .child(text_static("Overview").font(T_PAGE_TITLE).color(p.text));
    if s.loading_initial {
        heading_row = heading_row.child(badge_pill("Loading…", p.info, p.info.alpha(0.14), p));
    }

    let title_block = col().grow(1.0).shrink().gap(4.0).child(heading_row).child(
        text_static("System readiness, Vanguard safety checks, and one-click setup.")
            .font(T_BODY)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
    );

    let actions = row()
        .key("overview-header-actions")
        .gap(8.0)
        .center_y()
        .child(scan_btn)
        .child(setup_btn);

    let header = if window_w >= 720.0 {
        row()
            .key("overview-header")
            .w_full()
            .gap(16.0)
            .items_start()
            .justify_between()
            .child(title_block)
            .child(actions)
    } else {
        col()
            .key("overview-header")
            .w_full()
            .gap(12.0)
            .child(title_block)
            .child(actions)
    };

    col()
        .key("screen-overview")
        .w_full()
        .gap(16.0)
        .child(header)
        .child(render_system_cards(s.system_info.as_ref(), p, window_w))
        .child(render_scan_section(s, s.scan_report.as_ref(), p))
        .child(render_metrics_grid(s, p, window_w))
        .child(render_recent_history(&s.history, p))
}

// ---------------------------------------------------------------------------
// 2-step Quick Setup wizard modal
// ---------------------------------------------------------------------------

fn render_setup_step_choices(wiz: &SetupWizardState, p: Palette) -> El {
    let mut choices_list = col().key("setup-choices-list").w_full().gap(6.0);
    for choice in &wiz.choices {
        let checked = wiz
            .selected_answers
            .get(&choice.id)
            .map(String::as_str)
            .unwrap_or(if choice.suggest_remove {
                "remove"
            } else {
                "keep"
            })
            == "remove";
        let choice_id = choice.id.clone();
        let next_val = if checked { "keep" } else { "remove" };

        let mut item = col()
            .key(format!("setup-choice-{}", choice.id))
            .w_full()
            .padding(10.0)
            .gap(4.0)
            .radius(10.0)
            .fill(p.well)
            .border(p.hair, p.border)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        checkbox_control(
                            format!("chk-setup-choice-{}", choice.id),
                            choice.title.clone(),
                            checked,
                            !wiz.loading,
                            p,
                            move |s, _| s.setup_set_answer(choice_id.clone(), next_val),
                        )
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                    )
                    .child(badge_pill(
                        if checked { "Remove" } else { "Keep" },
                        if checked { p.accent } else { p.text_secondary },
                        if checked { p.accent_soft } else { p.control_bg },
                        p,
                    )),
            );

        if !choice.loses.is_empty() {
            item = item.child(
                text(format!("Trade-off: {}", choice.loses))
                    .font(T_CAPTION)
                    .color(p.text_secondary)
                    .w_full()
                    .wrap(),
            );
        }
        choices_list = choices_list.child(item);
    }

    col()
        .key("setup-step-choices")
        .w_full()
        .gap(10.0)
        .child(
            text_static(
                "Choose which optional Windows features to remove or keep. Zeroframe backs up every changed value so you can undo anytime from History.",
            )
            .font(T_BODY)
            .color(p.text_secondary)
            .w_full()
            .wrap(),
        )
        .child(
            text_static("OPTIONAL ITEMS TO REMOVE")
                .font(T_MICRO)
                .color(p.text_muted),
        )
        .child(choices_list)
}

fn render_setup_step_preview(s: &AppState, wiz: &SetupWizardState, p: Palette) -> El {
    let mut body = col().key("setup-step-review").w_full().gap(12.0);

    // Dry-run preview summary
    if let Some(ref preview) = wiz.preview {
        let mut summary_pills = row()
            .key("setup-preview-pills")
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .child(badge_pill(
                format!("{} to apply", preview.change_count),
                p.accent,
                p.accent_soft,
                p,
            ))
            .child(badge_pill(
                format!("{} already applied", preview.already_applied),
                p.emerald,
                p.emerald.alpha(0.14),
                p,
            ))
            .child(badge_pill(
                format!("{} not applicable", preview.not_applicable),
                p.text_muted,
                p.control_bg,
                p,
            ));
        if preview.reboot_required {
            summary_pills = summary_pills.child(badge_pill(
                "Restart required",
                p.amber,
                p.amber.alpha(0.14),
                p,
            ));
        }

        let mut preview_box = col()
            .key("setup-preview-summary")
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .radius(10.0)
            .fill(p.well)
            .border(p.hair, p.border)
            .child(
                text_static("DRY-RUN PREVIEW")
                    .font(T_MICRO)
                    .color(p.text_muted),
            )
            .child(summary_pills);

        if preview.items.is_empty() {
            preview_box = preview_box.child(
                text_static("Everything in this setup is already applied on this PC.")
                    .font(T_CAPTION)
                    .color(p.emerald)
                    .w_full()
                    .wrap(),
            );
        } else {
            let mut items_col = col().w_full().gap(4.0);
            for item in preview.items.iter().take(8) {
                let mut item_row = row()
                    .key(format!("setup-preview-item-{}", item.id))
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(status_dot(p.accent))
                    .child(
                        text(item.title.as_str())
                            .font(T_CAPTION)
                            .color(p.text)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                    )
                    .child(
                        text(item.category.as_str())
                            .font(T_MICRO)
                            .color(p.text_muted),
                    );
                if item.requires_reboot {
                    item_row =
                        item_row.child(badge_pill("Restart", p.amber, p.amber.alpha(0.14), p));
                }
                items_col = items_col.child(item_row);
            }
            if preview.items.len() > 8 {
                items_col = items_col.child(
                    text(format!("+ {} more changes", preview.items.len() - 8))
                        .font(T_CAPTION)
                        .color(p.text_muted),
                );
            }
            preview_box = preview_box.child(items_col);
        }

        body = body.child(preview_box);

        if !preview.memory_integrity_blockers.is_empty() {
            body = body.child(blockers_notice(&preview.memory_integrity_blockers, p));
        }

        for (idx, warn) in preview.warnings.iter().enumerate() {
            body = body.child(
                row()
                    .key(format!("setup-preview-warn-{idx}"))
                    .w_full()
                    .px(10.0)
                    .py(8.0)
                    .radius(8.0)
                    .fill(p.amber.alpha(0.12))
                    .border(p.hair, p.amber.alpha(0.30))
                    .child(
                        text(warn.as_str())
                            .font(T_CAPTION)
                            .color(p.amber)
                            .w_full()
                            .wrap(),
                    ),
            );
        }

        body = body.child(checkbox_control(
            "chk-setup-new-users",
            "Also apply to new user accounts",
            wiz.new_users,
            !wiz.loading && !s.is_change_busy(),
            p,
            |s, _| {
                if let Some(ref mut w) = s.setup_wizard {
                    w.new_users = !w.new_users;
                }
            },
        ));
    } else if wiz.loading {
        body = body.child(
            text_static("Calculating dry-run setup preview…")
                .font(T_CAPTION)
                .color(p.text_secondary),
        );
    }

    if !s.elevated {
        body = body.child(callout_banner(
            "setup-admin-required",
            BtnTone::Amber,
            "Administrator rights required",
            "Restart Zeroframe as administrator to apply Quick setup changes.",
            p,
            None,
        ));
    }

    body
}

/// Renders the 2-step Quick Setup modal mounted at root level.
pub fn render_setup_wizard_modal(s: &AppState, wiz: &SetupWizardState, p: Palette) -> El {
    let can_close = !wiz.loading;
    let has_choices = !wiz.choices.is_empty();
    let is_choices_step = wiz.step == 0 && has_choices;
    let step_badge = if !has_choices {
        "Preview"
    } else if is_choices_step {
        "Step 1 of 2"
    } else {
        "Step 2 of 2"
    };

    let close_btn = icon_button(
        "btn-close-setup",
        "Close quick setup",
        icon_close(p.text_secondary, 14.0),
        false,
        None,
        p,
        can_close,
        |s, tx| {
            s.close_setup_wizard();
            tx.request_cold_trim();
        },
    );

    let mut scroll_body = col()
        .key("setup-wizard-scroll")
        .w_full()
        .max_h(420.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(12.0);

    if is_choices_step {
        scroll_body = scroll_body.child(render_setup_step_choices(wiz, p));
    } else {
        scroll_body = scroll_body.child(render_setup_step_preview(s, wiz, p));
    }

    if let Some(ref err) = wiz.error {
        scroll_body = scroll_body.child(callout_banner(
            "setup-wizard-error",
            BtnTone::Danger,
            "Setup error",
            err.as_str(),
            p,
            None,
        ));
    }

    let footer = if is_choices_step {
        row()
            .key("setup-wizard-footer")
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(compact_button(
                "btn-setup-cancel",
                "Cancel",
                BtnTone::Neutral,
                p,
                can_close,
                |s, tx| {
                    s.close_setup_wizard();
                    tx.request_cold_trim();
                },
            ))
            .child(compact_button(
                "btn-setup-next",
                if wiz.loading {
                    "Saving…"
                } else {
                    "Save & review"
                },
                BtnTone::Accent,
                p,
                !wiz.loading,
                |s, _| s.setup_next_step(),
            ))
    } else {
        let can_apply = s.elevated && !wiz.loading && !s.is_change_busy() && wiz.preview.is_some();
        let left_btn = if has_choices {
            compact_button(
                "btn-setup-back",
                "Back",
                BtnTone::Neutral,
                p,
                !wiz.loading,
                |s, _| s.setup_prev_step(),
            )
        } else {
            compact_button(
                "btn-setup-cancel",
                "Cancel",
                BtnTone::Neutral,
                p,
                can_close,
                |s, tx| {
                    s.close_setup_wizard();
                    tx.request_cold_trim();
                },
            )
        };
        row()
            .key("setup-wizard-footer")
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .child(left_btn)
            .child(compact_button(
                "btn-setup-apply",
                if wiz.loading {
                    "Preparing…"
                } else {
                    "Apply setup"
                },
                BtnTone::Accent,
                p,
                can_apply,
                |s, tx| {
                    s.setup_apply();
                    tx.request_cold_trim();
                },
            ))
    };

    let dialog = col()
        .key("setup-wizard-dialog")
        .role("dialog")
        .label("Quick setup")
        .w(580.0)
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
                .key("setup-wizard-header")
                .w_full()
                .center_y()
                .justify_between()
                .gap(10.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon_sparkles(p.accent, 17.0))
                        .child(text_static("Quick setup").font(T_CARD_TITLE).color(p.text))
                        .child(badge_pill(step_badge, p.text_secondary, p.well, p)),
                )
                .child(close_btn),
        )
        .child(hairline("setup-wizard-div-1", p))
        .child(scroll_body)
        .child(hairline("setup-wizard-div-2", p))
        .child(footer);

    modal_backdrop("setup-wizard-modal", can_close, p, dialog, |s, tx| {
        s.close_setup_wizard();
        tx.request_cold_trim();
    })
}
