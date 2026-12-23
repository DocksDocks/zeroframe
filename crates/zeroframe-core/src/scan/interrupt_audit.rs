//! PCI device MSI interrupt classification and auditing.
//! Faithful Rust port of `Zeroframe.Core/Scan/InterruptAudit.cs`.

use crate::catalog::Guardrails;
use crate::model::MsiKeys;
pub use crate::model::MsiStatus;
use crate::platform::{PciDevice, PciInterruptSupport};
use std::collections::{HashMap, HashSet};

/// Result of classifying a PCI device's MSI status: `(status, reason)`.
/// `reason` is `None` for `On` and `Switchable`.
pub type MsiClassification = (MsiStatus, Option<String>);

/// One audited PCI device with its MSI status and line-sharing peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedInterrupt {
    pub device: PciDevice,
    pub status: MsiStatus,
    /// The reason, for any status other than `On` and `Switchable`.
    pub why: Option<String>,
    /// Other PCI devices on the same line-based interrupts.
    pub shares_line_with: Vec<String>,
}

/// Device Manager's code for a device someone disabled (`CM_PROB_DISABLED`).
pub const DISABLED_PROBLEM: u32 = 22;

/// What to do about a device that fails with MSI set, if `devices.msi-mode` set it.
pub const UNDO_ADVICE: &str = "undo it (zeroframe revert --all --tweak devices.msi-mode), leave it out (zeroframe select --exclude devices.msi-mode) and restart";

// Device Manager codes (`cfg.h`, `CM_PROB_*`) for a device that was turned off, is being removed,
// blocked by DMA policy, or waiting for a restart/device/debugger/setup: no sign its driver failed.
const STOPPED_CODES: &[u32] = &[14, 21, 22, 29, 32, 44, 45, 46, 47, 51, 53, 55, 56];

// Codes for a driver that couldn't be installed or loaded, or for a registry problem:
// the driver never started the device, so MSI can't be the cause.
const NOT_LOADED_CODES: &[u32] = &[1, 18, 19, 28, 31, 37, 38, 39, 40, 41, 48, 49, 50, 52];

/// Classifies a single PCI device's MSI status (`InterruptAudit.Classify` in C#).
pub fn classify_pci_device(d: &PciDevice) -> MsiClassification {
    if d.msi_supported == Some(1) {
        return (MsiStatus::On, None);
    }
    if let Some(code) = d.problem {
        let reason = if code == DISABLED_PROBLEM {
            "It's disabled in Device Manager.".to_string()
        } else if InterruptAudit::failing(d) {
            format!("It isn't working (Device Manager code {code}), so it's left alone.")
        } else {
            format!("It isn't running now (Device Manager code {code}), so it's left alone.")
        };
        return (MsiStatus::NotRunning, Some(reason));
    }
    if let Some(problem) = Guardrails::msi_problem(d.class_code) {
        return (MsiStatus::Guarded, Some(problem));
    }
    if !InterruptAudit::msi_capable(d) {
        let reason = if d.supports == PciInterruptSupport::NONE {
            "It doesn't say whether it supports MSI.".to_string()
        } else {
            "The hardware has no MSI.".to_string()
        };
        return (MsiStatus::Unsupported, Some(reason));
    }
    if let Some(value) = d.msi_supported {
        let driver_part = match &d.driver {
            Some(driver) => format!(" ({driver})"),
            None => String::new(),
        };
        return (
            MsiStatus::DriverOff,
            Some(format!(
                "Its driver{driver_part} sets MSISupported={value}, so MSI stays off."
            )),
        );
    }
    if d.driver.is_none() || d.keys == MsiKeys::None {
        return (
            MsiStatus::Unsupported,
            Some("It has no driver.".to_string()),
        );
    }
    (MsiStatus::Switchable, None)
}

/// One-line human verdict on an [`AuditedInterrupt`] for the drivers report.
pub fn verdict(a: &AuditedInterrupt) -> String {
    match a.device.problem {
        Some(DISABLED_PROBLEM) => "It's disabled in Device Manager.".to_string(),
        Some(code) if !InterruptAudit::failing(&a.device) => {
            format!("It isn't running now (Device Manager code {code}).")
        }
        Some(code) => {
            let mut msg = format!("It isn't working (Device Manager code {code}).");
            if InterruptAudit::failed_with_msi(&a.device) {
                msg.push_str(&format!(
                    " If devices.msi-mode switched it to MSI, {UNDO_ADVICE}."
                ));
            }
            msg
        }
        None => match a.status {
            MsiStatus::Switchable => "Supports MSI: devices.msi-mode turns it on.".to_string(),
            MsiStatus::On if InterruptAudit::msi_capable(&a.device) => {
                "MSISupported is 1: it switches to MSI at the next restart.".to_string()
            }
            MsiStatus::On => {
                "MSISupported is 1, but Windows still gives it a line-based interrupt.".to_string()
            }
            _ => a.why.clone().unwrap_or_default(),
        },
    }
}

/// Which PCI devices use line-based interrupts, and which `devices.msi-mode` switches to MSI.
pub struct InterruptAudit;

impl InterruptAudit {
    pub const DISABLED_PROBLEM: u32 = DISABLED_PROBLEM;
    pub const UNDO_ADVICE: &'static str = UNDO_ADVICE;

    /// Devices that hold an interrupt now, that the tweak would switch, or that aren't working.
    pub fn run(devices: &[PciDevice]) -> Vec<AuditedInterrupt> {
        let mut by_line: HashMap<u32, Vec<(usize, &PciDevice)>> = HashMap::new();
        for (i, device) in devices.iter().enumerate() {
            for &line in &device.lines {
                let list = by_line.entry(line).or_default();
                if list.last().is_none_or(|&(last_idx, _)| last_idx != i) {
                    list.push((i, device));
                }
            }
        }

        let shared_with = |index: usize, device: &PciDevice| -> Vec<String> {
            if device.lines.is_empty() {
                return Vec::new();
            }
            if device.lines.len() == 1 {
                let Some(peers) = by_line.get(&device.lines[0]) else {
                    return Vec::new();
                };
                if peers.len() <= 1 {
                    return Vec::new();
                }
                return peers
                    .iter()
                    .filter(|&&(other_idx, _)| other_idx != index)
                    .map(|&(_, other)| other.name.clone())
                    .collect();
            }
            let mut seen = HashSet::new();
            seen.insert(index);
            let mut shared: Vec<(usize, String)> = Vec::new();
            for &line in &device.lines {
                if let Some(peers) = by_line.get(&line) {
                    for &(other_idx, other) in peers {
                        if seen.insert(other_idx) {
                            shared.push((other_idx, other.name.clone()));
                        }
                    }
                }
            }
            if shared.len() > 1 {
                shared.sort_by_key(|&(idx, _)| idx);
            }
            shared.into_iter().map(|(_, name)| name).collect()
        };

        let mut results = Vec::new();
        for (i, device) in devices.iter().enumerate() {
            let (status, why) = classify_pci_device(device);
            if device.messages > 0
                || !device.lines.is_empty()
                || device.problem.is_some()
                || status == MsiStatus::Switchable
            {
                results.push(AuditedInterrupt {
                    device: device.clone(),
                    status,
                    why,
                    shares_line_with: shared_with(i, device),
                });
            }
        }

        results.sort_by(|a, b| cmp_ascii_case_insensitive(&a.device.name, &b.device.name));
        results
    }

    pub fn classify(d: &PciDevice) -> MsiClassification {
        classify_pci_device(d)
    }

    pub fn verdict(a: &AuditedInterrupt) -> String {
        verdict(a)
    }

    /// A kind of device the tweak may switch, with hardware that supports MSI, whatever its driver set.
    pub fn msi_capable(d: &PciDevice) -> bool {
        Guardrails::msi_problem(d.class_code).is_none() && d.supports.supports_msi()
    }

    /// The device has a problem code that means it failed, not that it was turned off or waits for something.
    pub fn failing(d: &PciDevice) -> bool {
        d.problem.is_some_and(|code| !STOPPED_CODES.contains(&code))
    }

    /// MSI is set on a device the tweak could have switched, and its driver loaded but failed to start or run.
    pub fn failed_with_msi(d: &PciDevice) -> bool {
        d.msi_supported == Some(1)
            && Self::msi_capable(d)
            && Self::failing(d)
            && d.problem
                .is_some_and(|code| !NOT_LOADED_CODES.contains(&code))
    }
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    for (ca, cb) in a.chars().zip(b.chars()) {
        let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}
