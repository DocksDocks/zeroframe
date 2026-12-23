//! Preview of pending driver installs before interactive confirmation.
//! Faithful Rust port of `Zeroframe.Core/Engine/Installs.cs`.

pub use crate::api::dto::PackagePreview;

use crate::catalog::TweakCatalog;
use crate::catalog::driver_updates::DriverUpdates;
use crate::engine::tweak_engine::TweakReport;
use crate::model::{DriverRestart, DriverUndo, Operation, Tweak};
use crate::platform::Processes;

pub const LICENCE: &str = "No licence to accept: Zeroframe skips any update that asks for one.";

/// Source of a driver whose list entry pins an Update Catalog package.
pub const WINDOWS_UPDATE_OR_CATALOG: &str = "Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC";

/// Source of a driver from Windows Update only.
pub const WINDOWS_UPDATE_ONLY: &str = "Windows Update (optional driver)";

/// True when the tweak downloads and installs software (`Operation::is_install_operation`).
pub fn any(tweak: &Tweak) -> bool {
    tweak.operations.iter().any(Operation::is_install_operation)
}

/// Builds a [`PackagePreview`] from `report`'s pending driver install without contacting
/// Windows Update or the Update Catalog; `None` when the report installs nothing.
pub fn preview(
    report: &TweakReport,
    catalog: &TweakCatalog,
    processes: &dyn Processes,
) -> Option<PackagePreview> {
    let pending = report
        .pending()
        .find(|o| matches!(o.operation, Operation::DriverUpdate { .. }))?;
    let Operation::DriverUpdate {
        driver: driver_id,
        requires_closed,
    } = &pending.operation
    else {
        return None;
    };
    let driver = DriverUpdates::find(driver_id)?;
    let keep = driver.undo == DriverUndo::Keep;

    let close_first: Vec<String> = requires_closed
        .iter()
        .filter(|name| processes.is_running(name).unwrap_or(false))
        .cloned()
        .collect();
    let recheck: Vec<String> = driver
        .recheck
        .iter()
        .filter_map(|id| catalog.find(id).map(|t| t.title))
        .collect();

    Some(PackagePreview {
        name: driver.name.clone(),
        publisher: driver.publisher.clone(),
        source: if !driver.catalog.is_empty() {
            WINDOWS_UPDATE_OR_CATALOG.to_string()
        } else {
            WINDOWS_UPDATE_ONLY.to_string()
        },
        current: pending.evaluation.current.clone(),
        target: pending.evaluation.target.clone(),
        expected: driver.expected.clone(),
        download: driver.download.clone(),
        licence: LICENCE.to_string(),
        restart: driver.restart == DriverRestart::Required,
        may_restart: driver.restart == DriverRestart::IfWindowsAsks,
        stays_on_undo: keep,
        undo_note: if keep {
            format!(
                "Stays installed on undo: {}.",
                driver.keep_reason.as_deref().unwrap_or("")
            )
        } else {
            "Undo takes it off and puts back the driver it replaced.".to_string()
        },
        disruption: if driver.class_guid == DriverUpdates::NET {
            Some("The network drops for a few seconds".to_string())
        } else {
            None
        },
        close_first,
        recheck,
    })
}

/// Formats `p` as one line for CLI confirmation prompts.
pub fn line(p: &PackagePreview) -> String {
    let mut parts = vec![format!(
        "{} ({}): {} now -> {}, expected {}, {} from {}.",
        p.name, p.publisher, p.current, p.target, p.expected, p.download, p.source
    )];
    if p.restart {
        parts.push("Needs a restart.".to_string());
    } else if p.may_restart {
        parts.push("May need a restart.".to_string());
    }
    if let Some(stops) = &p.disruption {
        parts.push(format!("{stops}."));
    }
    parts.push(if p.stays_on_undo {
        "Stays installed on undo.".to_string()
    } else {
        "Undo takes it off.".to_string()
    });
    parts.join(" ")
}
