//! Hardware and system facts that a tweak's or checklist row's `appliesWhen` conditions can test.
//! Faithful Rust port of `Zeroframe.Core/Catalog/Facts.cs`.

use crate::games::{GameModule, GameModules};
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

/// Hardware and system facts and condition evaluation (`Facts` in `Catalog/Facts.cs`).
pub struct Facts;

impl Facts {
    pub const GPU_NVIDIA: &'static str = "gpu.nvidia";
    pub const GPU_AMD: &'static str = "gpu.amd";
    pub const GPU_INTEL: &'static str = "gpu.intel";
    /// G-SYNC is on for the screen games run on, and the monitor offers it (NVAPI's VRR requested and possible).
    pub const NVIDIA_GSYNC: &'static str = "nvidia.gsync";
    /// The NVIDIA driver can't say whether G-SYNC is on for that screen: no NVAPI, a driver older than R525
    /// (no VRR call), no real screen, or the VRR call failed.
    pub const NVIDIA_GSYNC_UNKNOWN: &'static str = "nvidia.gsync-unknown";
    pub const CPU_AMD: &'static str = "cpu.amd";
    pub const CPU_INTEL: &'static str = "cpu.intel";
    pub const NIC_REALTEK: &'static str = "nic.realtek";
    pub const NIC_INTEL: &'static str = "nic.intel";
    pub const LAPTOP: &'static str = "form.laptop";
    pub const DESKTOP: &'static str = "form.desktop";
    pub const EDITION_HOME: &'static str = "edition.home";
    pub const EDITION_PRO: &'static str = "edition.pro";
    pub const EDITION_ENTERPRISE: &'static str = "edition.enterprise";
    /// A printer is installed, or connected for the signed-in account, other than ones that print to a file
    /// or nowhere (Microsoft Print to PDF, the XPS Document Writer).
    pub const PRINTER_INSTALLED: &'static str = "printer.installed";

    /// The 15 built-in hardware and Windows facts (without game module facts).
    pub const CORE_KNOWN: &'static [&'static str] = &[
        Self::GPU_NVIDIA,
        Self::GPU_AMD,
        Self::GPU_INTEL,
        Self::NVIDIA_GSYNC,
        Self::CPU_AMD,
        Self::CPU_INTEL,
        Self::NIC_REALTEK,
        Self::NIC_INTEL,
        Self::LAPTOP,
        Self::DESKTOP,
        Self::EDITION_HOME,
        Self::EDITION_PRO,
        Self::EDITION_ENTERPRISE,
        Self::PRINTER_INSTALLED,
        Self::NVIDIA_GSYNC_UNKNOWN,
    ];

    /// The installed fact for a game module: `app.<id>`.
    pub fn game_installed_fact(game_id: &str) -> String {
        format!("app.{game_id}")
    }

    /// The settings-read fact for a game module in a checklist build: `game.<id>.settings`.
    pub fn game_settings_fact(game_id: &str) -> String {
        format!("game.{game_id}.settings")
    }

    /// All known platform facts: [`Self::CORE_KNOWN`] plus every registered game module's installed fact.
    pub fn known() -> &'static BTreeSet<String> {
        static KNOWN: OnceLock<BTreeSet<String>> = OnceLock::new();
        KNOWN.get_or_init(|| Self::known_with_modules(GameModules::all()))
    }

    /// Core facts plus the installed facts of `modules`.
    pub fn known_with_modules(modules: &[Arc<dyn GameModule>]) -> BTreeSet<String> {
        let mut set: BTreeSet<String> = Self::CORE_KNOWN.iter().map(|s| (*s).to_owned()).collect();
        for module in modules {
            if let Some(detection) = module.detection() {
                set.insert(detection.fact().to_owned());
            }
        }
        set
    }

    /// Whether `condition` (optionally prefixed with `'!'`) names a known fact in [`Self::known`] or `extra_known`.
    pub fn is_known_condition(condition: &str, extra_known: &BTreeSet<String>) -> bool {
        let bare = condition.trim_start_matches('!');
        Self::known().contains(bare) || extra_known.contains(bare)
    }

    /// Whether all `conditions` hold given `facts`. A leading `'!'` negates the condition.
    pub fn holds(conditions: &[String], facts: &BTreeSet<String>) -> bool {
        conditions.iter().all(|c| match c.strip_prefix('!') {
            Some(rest) => !facts.contains(rest),
            None => facts.contains(c.as_str()),
        })
    }
}

pub const GPU_NVIDIA: &str = Facts::GPU_NVIDIA;
pub const GPU_AMD: &str = Facts::GPU_AMD;
pub const GPU_INTEL: &str = Facts::GPU_INTEL;
pub const NVIDIA_GSYNC: &str = Facts::NVIDIA_GSYNC;
pub const NVIDIA_GSYNC_UNKNOWN: &str = Facts::NVIDIA_GSYNC_UNKNOWN;
pub const CPU_AMD: &str = Facts::CPU_AMD;
pub const CPU_INTEL: &str = Facts::CPU_INTEL;
pub const NIC_REALTEK: &str = Facts::NIC_REALTEK;
pub const NIC_INTEL: &str = Facts::NIC_INTEL;
pub const LAPTOP: &str = Facts::LAPTOP;
pub const DESKTOP: &str = Facts::DESKTOP;
pub const EDITION_HOME: &str = Facts::EDITION_HOME;
pub const EDITION_PRO: &str = Facts::EDITION_PRO;
pub const EDITION_ENTERPRISE: &str = Facts::EDITION_ENTERPRISE;
pub const PRINTER_INSTALLED: &str = Facts::PRINTER_INSTALLED;

pub fn game_installed_fact(game_id: &str) -> String {
    Facts::game_installed_fact(game_id)
}

pub fn game_settings_fact(game_id: &str) -> String {
    Facts::game_settings_fact(game_id)
}

pub fn known() -> &'static BTreeSet<String> {
    Facts::known()
}

pub fn is_known_condition(condition: &str, extra_known: &BTreeSet<String>) -> bool {
    Facts::is_known_condition(condition, extra_known)
}

pub fn holds(conditions: &[String], facts: &BTreeSet<String>) -> bool {
    Facts::holds(conditions, facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_contains_core_and_valorant_facts() {
        let empty = BTreeSet::new();
        for &fact in Facts::CORE_KNOWN {
            assert!(is_known_condition(fact, &empty), "missing {fact}");
            assert!(is_known_condition(&format!("!{fact}"), &empty));
        }
        assert!(is_known_condition("app.valorant", &empty));
        assert!(is_known_condition("!app.valorant", &empty));
        assert!(!is_known_condition("unknown.fact", &empty));

        let mut extra = BTreeSet::new();
        extra.insert(game_settings_fact("valorant"));
        assert!(is_known_condition("game.valorant.settings", &extra));
        assert!(is_known_condition("!game.valorant.settings", &extra));
    }

    #[test]
    fn holds_evaluates_positive_and_negated_conditions() {
        let facts: BTreeSet<String> = [GPU_NVIDIA, CPU_AMD, "app.valorant"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        assert!(holds(&[], &facts));
        assert!(holds(
            &[
                GPU_NVIDIA.into(),
                "!nvidia.gsync".into(),
                "app.valorant".into()
            ],
            &facts
        ));
        assert!(!holds(&[GPU_NVIDIA.into(), "!cpu.amd".into()], &facts));
        assert!(!holds(&[GPU_AMD.into()], &facts));
    }
}
