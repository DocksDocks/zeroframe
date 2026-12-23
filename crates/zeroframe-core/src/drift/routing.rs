//! Operation routing rules for DriftGuard.
//! Faithful Rust port of `Zeroframe.Core/Drift/DriftRouting.cs`.

use crate::model::{Operation, RegHive};
use serde::{Deserialize, Serialize};

/// What DriftGuard does with a change of an operation's kind that it finds changed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriftRoute {
    /// A machine setting with a documented, plain handler (policies, services, tasks, power): made again.
    Reapply,
    /// A policy value in the user's own profile, which the user can only read: made again in that profile.
    ReapplyUserPolicy,
    /// The user's own preference (a value in their profile, the mouse, a game's .ini, the refresh rate),
    /// which they change in Settings on purpose: only reported.
    UserPreference,
    /// Only reported: removing apps, installs, kinds that run PowerShell or a vendor's API,
    /// and per-device or per-driver settings.
    Report,
    /// Not read at all: the Default user's profile, which only Zeroframe loads, and only for a change the user makes.
    NotChecked,
}

/// The route of every operation kind.
pub struct DriftRouting;

impl DriftRouting {
    /// Where Windows reads the user's policies: Group Policy's two per-user trees,
    /// which a standard user can only read.
    const USER_POLICY_ROOTS: [&'static str; 2] = [
        r"Software\Policies",
        r"Software\Microsoft\Windows\CurrentVersion\Policies",
    ];

    /// Routes an [`Operation`] to its [`DriftRoute`]. Covers all 28 operation kinds exhaustively.
    pub fn route(op: &Operation) -> DriftRoute {
        // An install is never made again by itself, whatever its kind.
        if op.is_install_operation() {
            return DriftRoute::Report;
        }
        match op {
            Operation::Registry { hive, path, .. }
            | Operation::RegistryFlags { hive, path, .. } => Self::registry(*hive, path),
            Operation::Service { .. }
            | Operation::ScheduledTask { .. }
            | Operation::SettingsPageVisibility { .. }
            | Operation::PowerPlan { .. }
            | Operation::PowerSetting { .. } => DriftRoute::Reapply,
            Operation::Pointer { .. }
            | Operation::Ini { .. }
            | Operation::DisplayRefresh { .. }
            | Operation::DirectXGlobalSetting { .. } => DriftRoute::UserPreference,
            // PowerShell or a vendor's API, unproven under the service's account, or a choice of the user's too:
            // the active plan is also what the user picks in Settings.
            Operation::AppxRemove { .. }
            | Operation::OptionalFeature { .. }
            | Operation::OneDriveUninstall
            | Operation::DefenderExclusion { .. }
            | Operation::MemoryAgent { .. }
            | Operation::NvidiaSetting { .. }
            | Operation::NetAdapterProperty { .. }
            | Operation::FirewallRule { .. }
            | Operation::QosPolicy { .. }
            | Operation::Hibernation { .. }
            | Operation::PowerActive { .. }
            // Per device and its driver: a driver update brings its own settings, which the app shows.
            | Operation::DevicePower
            | Operation::MsiMode
            // Installs (also caught above by is_install_operation).
            | Operation::DriverUpdate { .. }
            // A game session's or the pause test's kinds, which are never in the user's batches;
            // if one were, it is only shown.
            | Operation::ServiceStop { .. }
            | Operation::PnpDevice { .. }
            | Operation::UpdatePause { .. } => DriftRoute::Report,
        }
    }

    fn registry(hive: RegHive, path: &str) -> DriftRoute {
        match hive {
            RegHive::Hklm => DriftRoute::Reapply,
            RegHive::Hkcu => {
                if Self::is_user_policy(path) {
                    DriftRoute::ReapplyUserPolicy
                } else {
                    DriftRoute::UserPreference
                }
            }
            RegHive::DefaultUser => DriftRoute::NotChecked,
            // Another account's profile by SID (Network Service's for Delivery Optimization): only shown.
            RegHive::Hku => DriftRoute::Report,
        }
    }

    /// True if `path` is one of the user's policy trees or a descendant of one.
    pub fn is_user_policy(path: &str) -> bool {
        let pb = path.as_bytes();
        Self::USER_POLICY_ROOTS.iter().any(|root| {
            let rb = root.as_bytes();
            if pb.len() == rb.len() {
                pb.eq_ignore_ascii_case(rb)
            } else {
                pb.len() > rb.len()
                    && pb[..rb.len()].eq_ignore_ascii_case(rb)
                    && pb[rb.len()] == b'\\'
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ExcludedGame, Guid, QosProtocol, RegKind, ServiceStart};

    #[test]
    fn routes_registry_hives_and_user_policies() {
        let hklm = Operation::Registry {
            hive: RegHive::Hklm,
            path: r"SOFTWARE\Policies\Microsoft\Windows\DataCollection".to_string(),
            name: "AllowTelemetry".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(0)),
            delete: false,
        };
        assert_eq!(DriftRouting::route(&hklm), DriftRoute::Reapply);

        let hkcu_policy = Operation::Registry {
            hive: RegHive::Hkcu,
            path: r"SOFTWARE\Policies\Microsoft\Windows\Explorer".to_string(),
            name: "DisableSearchBoxSuggestions".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        };
        assert_eq!(
            DriftRouting::route(&hkcu_policy),
            DriftRoute::ReapplyUserPolicy
        );

        let hkcu_cv_policy = Operation::RegistryFlags {
            hive: RegHive::Hkcu,
            path: r"Software\Microsoft\Windows\CurrentVersion\Policies".to_string(),
            name: "Flags".to_string(),
            clear: 0,
            set: 1,
            create_when_missing: false,
        };
        assert_eq!(
            DriftRouting::route(&hkcu_cv_policy),
            DriftRoute::ReapplyUserPolicy
        );

        // Prefix lookalike without backslash is NOT a policy tree.
        let hkcu_lookalike = Operation::Registry {
            hive: RegHive::Hkcu,
            path: r"Software\PoliciesExtra\Foo".to_string(),
            name: "Bar".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(1)),
            delete: false,
        };
        assert_eq!(
            DriftRouting::route(&hkcu_lookalike),
            DriftRoute::UserPreference
        );

        let default_user = Operation::Registry {
            hive: RegHive::DefaultUser,
            path: r"Software\Microsoft\Windows\CurrentVersion\Explorer".to_string(),
            name: "X".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(0)),
            delete: false,
        };
        assert_eq!(DriftRouting::route(&default_user), DriftRoute::NotChecked);

        let hku = Operation::Registry {
            hive: RegHive::Hku,
            path:
                r"S-1-5-20\Software\Microsoft\Windows\CurrentVersion\DeliveryOptimization\Settings"
                    .to_string(),
            name: "DownloadMode".to_string(),
            reg_type: RegKind::Dword,
            value: Some(serde_json::json!(0)),
            delete: false,
        };
        assert_eq!(DriftRouting::route(&hku), DriftRoute::Report);
    }

    #[test]
    fn routes_all_other_operation_kinds() {
        let g = Guid::ZERO;
        let cases: Vec<(Operation, DriftRoute)> = vec![
            (
                Operation::Service {
                    name: "DiagTrack".into(),
                    start: ServiceStart::Disabled,
                    stop: true,
                },
                DriftRoute::Reapply,
            ),
            (
                Operation::ScheduledTask {
                    path:
                        r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator"
                            .into(),
                    enabled: false,
                },
                DriftRoute::Reapply,
            ),
            (
                Operation::SettingsPageVisibility {
                    token: "home".into(),
                },
                DriftRoute::Reapply,
            ),
            (
                Operation::PowerPlan {
                    scheme: g,
                    base_scheme: g,
                    name: "ZF".into(),
                    keep_timeouts: false,
                },
                DriftRoute::Reapply,
            ),
            (
                Operation::PowerSetting {
                    scheme: g,
                    subgroup: g,
                    setting: g,
                    label: "x".into(),
                    ac: Some(0),
                    dc: None,
                },
                DriftRoute::Reapply,
            ),
            (
                Operation::Pointer {
                    acceleration: Some(false),
                    speed: None,
                },
                DriftRoute::UserPreference,
            ),
            (
                Operation::Ini {
                    path: r"%LOCALAPPDATA%\a.ini".into(),
                    section: "s".into(),
                    key: "k".into(),
                    value: "v".into(),
                    requires_closed: vec![],
                },
                DriftRoute::UserPreference,
            ),
            (
                Operation::DisplayRefresh {
                    requires_closed: vec![],
                },
                DriftRoute::UserPreference,
            ),
            (
                Operation::DirectXGlobalSetting {
                    name: "AutoHDREnable".into(),
                    value: "0".into(),
                },
                DriftRoute::UserPreference,
            ),
            (
                Operation::AppxRemove {
                    name: "Microsoft.BingNews".into(),
                },
                DriftRoute::Report,
            ),
            (
                Operation::OptionalFeature {
                    name: "Recall".into(),
                    enabled: false,
                },
                DriftRoute::Report,
            ),
            (Operation::OneDriveUninstall, DriftRoute::Report),
            (
                Operation::DefenderExclusion {
                    game: ExcludedGame::Valorant,
                },
                DriftRoute::Report,
            ),
            (
                Operation::MemoryAgent {
                    memory_compression: false,
                },
                DriftRoute::Report,
            ),
            (
                Operation::NvidiaSetting {
                    app: None,
                    setting: "VSYNCMODE".into(),
                    value: "FORCEOFF".into(),
                    also_done: vec![],
                    replaces: None,
                },
                DriftRoute::Report,
            ),
            (
                Operation::NetAdapterProperty {
                    adapter: None,
                    keyword: "*EEE".into(),
                    value: "0".into(),
                },
                DriftRoute::Report,
            ),
            (
                Operation::FirewallRule {
                    name: "Zeroframe-Test".into(),
                    display_name: "Test".into(),
                    service: "DiagTrack".into(),
                },
                DriftRoute::Report,
            ),
            (
                Operation::QosPolicy {
                    name: "Zeroframe-Test".into(),
                    app_path: "a.exe".into(),
                    protocol: QosProtocol::Udp,
                    dscp: 46,
                },
                DriftRoute::Report,
            ),
            (
                Operation::Hibernation { enabled: false },
                DriftRoute::Report,
            ),
            (Operation::PowerActive { scheme: g }, DriftRoute::Report),
            (Operation::DevicePower, DriftRoute::Report),
            (Operation::MsiMode, DriftRoute::Report),
            (
                Operation::DriverUpdate {
                    driver: "amd-psp".into(),
                    requires_closed: vec![],
                },
                DriftRoute::Report,
            ),
            (
                Operation::ServiceStop {
                    name: "Tailscale".into(),
                },
                DriftRoute::Report,
            ),
            (
                Operation::PnpDevice {
                    hardware_id: r"Root\Parsec\VDA".into(),
                    class_guid: g,
                },
                DriftRoute::Report,
            ),
            (
                Operation::UpdatePause {
                    quality: true,
                    feature: true,
                },
                DriftRoute::Report,
            ),
        ];

        for (op, expected) in cases {
            assert_eq!(DriftRouting::route(&op), expected, "for {:?}", op.kind());
        }
    }
}
