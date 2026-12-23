//! Tweak catalog, facts, power/NVIDIA/driver allowlists, known apps, app packages, guardrails, and selection.

pub mod app_packages;
pub mod driver_updates;
pub mod facts;
pub mod guardrails;
pub mod known_apps;
pub mod nvidia_settings;
pub mod power_settings;
pub mod selection;
pub mod tweak_catalog;

pub use app_packages::AppPackages;
pub use driver_updates::{
    AllowedDriver, CatalogPackage, DriverUpdates, MICROSOFT_ROOT, SIGNER, SecurityFix,
    parse_dotnet_version,
};
pub use facts::{
    CPU_AMD, CPU_INTEL, DESKTOP, EDITION_ENTERPRISE, EDITION_HOME, EDITION_PRO, Facts, GPU_AMD,
    GPU_INTEL, GPU_NVIDIA, LAPTOP, NIC_INTEL, NIC_REALTEK, NVIDIA_GSYNC, NVIDIA_GSYNC_UNKNOWN,
    PRINTER_INSTALLED, game_installed_fact, game_settings_fact, holds, is_known_condition, known,
};
pub use guardrails::{Guardrails, KeptApp};
pub use known_apps::{AppRating, KnownApp, KnownApps};
pub use nvidia_settings::{NvidiaSetting, NvidiaSettings, NvidiaValue};
pub use power_settings::{
    BALANCED, BOOST_MODE, CORE_PARKING_MIN_CORES, ENERGY_PREFERENCE, HIGH_PERFORMANCE,
    IDLE_DISABLE, IDLE_TUNING, MAX_FREQUENCIES, MAX_FREQUENCY, MAX_STATE, MAX_STATES, MIN_STATE,
    PROCESSOR_SUBGROUP, PowerSchemes, PowerSettings, SUBGROUPS, TIMEOUTS, parse_token,
    subgroup_problem,
};
pub use selection::{
    AppliedEntry, AppliedTweak, ChooseResult, LeftInEffect, LeftOutDefaults, ResolvedSelection,
    Selection, SelectionEdit, SelectionEditor, SelectionResolver,
};
pub use tweak_catalog::TweakCatalog;
