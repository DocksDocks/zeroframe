//! Hard safety guardrails enforced on both catalog validation and engine apply/undo.
//! Faithful Rust port of `Zeroframe.Core/Catalog/Guardrails.cs`.

use crate::catalog::driver_updates::DriverUpdates;
use crate::catalog::nvidia_settings::NvidiaSettings;
use crate::catalog::power_settings::PowerSettings;
use crate::model::{Guid, Operation, RegHive, RegNative, RegValue};
use crate::platform::ActiveDisplay;
use std::borrow::Cow;

/// A kept app named on the Apps screen with why Zeroframe keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptApp {
    pub title: &'static str,
    /// Package family name prefixes; empty for software that isn't an app package (WebView2).
    pub packages: &'static [&'static str],
    pub reason: &'static str,
}

/// Changes Zeroframe never makes, whatever the catalog or a profile file says.
pub struct Guardrails;

impl Guardrails {
    // -----------------------------------------------------------------------
    // 1. Game policy (Vanguard & Riot Games Defender exclusion)
    // -----------------------------------------------------------------------

    /// Vanguard's services, VALORANT's anti-cheat: Zeroframe never stops, disables, edits or firewalls them.
    pub const ANTI_CHEAT_SERVICES: &'static [&'static str] = &["vgc", "vgk"];

    /// The only folder name Zeroframe excludes from Defender's scans.
    pub const RIOT_GAMES_FOLDER: &'static str = "Riot Games";

    const NOT_IN_EXCLUSIONS: &'static [char] = &['*', '?', '%', ':', '/', '"', '<', '>', '|'];

    /// Why Zeroframe won't exclude `folder` from Microsoft Defender Antivirus scans, or `None` when allowed.
    pub fn defender_exclusion_problem(folder: &str, install: &str) -> Option<String> {
        let bytes = folder.as_bytes();
        let parts: Vec<&str> = folder.split('\\').collect();
        let bad_shape = bytes.len() < 4
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || bytes[2] != b'\\'
            || folder[2..].contains(Self::NOT_IN_EXCLUSIONS)
            || folder.chars().any(char::is_control)
            || parts
                .iter()
                .skip(1)
                .any(|p| p.trim().is_empty() || matches!(*p, "." | ".."));
        if bad_shape {
            return Some(format!("{folder} isn't a plain folder on a drive."));
        }
        let last = parts.last().copied().unwrap_or("");
        if !last.eq_ignore_ascii_case(Self::RIOT_GAMES_FOLDER) {
            return Some(format!(
                "{folder} isn't a {} folder.",
                Self::RIOT_GAMES_FOLDER
            ));
        }
        let prefix = format!(r"{folder}\");
        let holds_install = install.eq_ignore_ascii_case(folder)
            || (install.len() >= prefix.len()
                && install[..prefix.len()].eq_ignore_ascii_case(&prefix));
        if !holds_install {
            return Some(format!("The game isn't installed in {folder}."));
        }
        None
    }

    // -----------------------------------------------------------------------
    // 2. Guarded services, session services, scheduled tasks, and kept apps
    // -----------------------------------------------------------------------

    /// Services Zeroframe never disables, stops, edits in registry, or firewalls.
    pub const GUARDED_SERVICES: &'static [&'static str] = &[
        "vgc",
        "vgk",
        "wuauserv",
        "UsoSvc",
        "WaaSMedicSvc",
        "BITS",
        "WinDefend",
        "SecurityHealthService",
        "wscsvc",
        "mpssvc",
        "BFE",
        "CryptSvc",
        "TrustedInstaller",
        "AppXSvc",
        "ClipSVC",
        "StateRepository",
        "RpcSs",
        "DcomLaunch",
        "EventLog",
        "Winmgmt",
        "Schedule",
        "gpsvc",
        "Power",
        "TPM",
        "edgeupdate",
        "edgeupdatem",
    ];

    /// The only services a game session stops and starts again after (sorted in Ordinal order for messages).
    pub const SESSION_SERVICES: &'static [&'static str] = &["Parsec", "Tailscale"];

    /// Scheduled task folder prefixes belonging to Windows Update or security.
    pub const GUARDED_TASK_FOLDERS: &'static [&'static str] = &[
        r"\Microsoft\Windows\WindowsUpdate\",
        r"\Microsoft\Windows\UpdateOrchestrator\",
        r"\Microsoft\Windows\WaaSMedic\",
        r"\Microsoft\Windows\Windows Defender\",
        r"\Microsoft\Windows\TPM\",
    ];

    const LANGUAGE_PACKS: &'static str = "Microsoft.LanguageExperiencePack";

    /// App package prefixes Zeroframe never removes.
    pub const GUARDED_APP_PREFIXES: &'static [&'static str] = &[
        "Microsoft.WindowsStore",
        "Microsoft.StorePurchaseApp",
        "Microsoft.XboxGameCallableUI",
        "Microsoft.Win32WebViewHost",
        "Microsoft.DesktopAppInstaller",
        "Microsoft.Winget.Source",
        "Microsoft.MicrosoftEdge",
        "Microsoft.WindowsTerminal",
        "Microsoft.SecHealthUI",
        "Microsoft.GetHelp",
        "Microsoft.VCLibs",
        "Microsoft.UI.Xaml",
        "Microsoft.NET.Native",
        "Microsoft.WindowsAppRuntime",
        "MicrosoftCorporationII.WinAppRuntime",
        "MicrosoftCorporationII.WindowsAppRuntime",
        "Microsoft.WinAppRuntime.DDLM",
        "MicrosoftWindows.Client.AIX",
        "MicrosoftWindows.Client.CoreAI",
        "Microsoft.AAD.BrokerPlugin",
        "Microsoft.AccountsControl",
        "Microsoft.Windows.ShellExperienceHost",
        "Microsoft.Windows.StartMenuExperienceHost",
        "MicrosoftWindows.Client.Core",
        "MicrosoftWindows.Client.CBS",
        "Microsoft.Windows.SecHealthUI",
        Self::LANGUAGE_PACKS,
    ];

    /// The kept apps shown on the Apps screen, with why each stays.
    pub const KEPT_APPS: &'static [KeptApp] = &[
        KeptApp {
            title: "Microsoft Store",
            packages: &["Microsoft.WindowsStore"],
            reason: "Removed apps come back through it",
        },
        KeptApp {
            title: "WebView2 Runtime",
            packages: &[],
            reason: "Zeroframe's window runs on it",
        },
        KeptApp {
            title: "Microsoft Edge",
            packages: &["Microsoft.MicrosoftEdge"],
            reason: "Widgets and web apps need it",
        },
        KeptApp {
            title: "App Installer",
            packages: &["Microsoft.DesktopAppInstaller"],
            reason: "Provides winget",
        },
        KeptApp {
            title: "Windows Security",
            packages: &["Microsoft.SecHealthUI"],
            reason: "Security settings live here",
        },
    ];

    pub fn kept_apps() -> &'static [KeptApp] {
        Self::KEPT_APPS
    }

    /// The kept app a package belongs to, or `None`.
    pub fn kept_app_for(package: &str) -> Option<&'static KeptApp> {
        Self::KEPT_APPS.iter().find(|k| {
            k.packages
                .iter()
                .any(|p| starts_with_ignore_ascii_case(package, p))
        })
    }

    /// Why the keep list keeps `package`, or `None` when it doesn't.
    pub fn keep_reason(package: &str) -> Option<&'static str> {
        if !Self::GUARDED_APP_PREFIXES
            .iter()
            .any(|p| starts_with_ignore_ascii_case(package, p))
        {
            return None;
        }
        if let Some(kept) = Self::kept_app_for(package) {
            return Some(kept.reason);
        }
        if starts_with_ignore_ascii_case(package, Self::LANGUAGE_PACKS) {
            Some("Windows' display language")
        } else {
            Some("On Zeroframe's keep list")
        }
    }

    pub fn is_guarded_service(name: &str) -> bool {
        Self::GUARDED_SERVICES
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name))
    }

    pub fn is_session_service(name: &str) -> bool {
        Self::SESSION_SERVICES
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name))
    }

    // -----------------------------------------------------------------------
    // 3. Registry guardrails (Edge Uninstall, Deprovisioned, DeleteOnlyValues)
    // -----------------------------------------------------------------------

    /// `(path, value_name or "*")` pairs that only ever get deleted, never written.
    pub const DELETE_ONLY_VALUES: &'static [(&'static str, &'static str)] = &[
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
            "MitigationOptions",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
            "MitigationAuditOptions",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "FeatureSettingsOverride",
        ),
        (
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "FeatureSettingsOverrideMask",
        ),
        (
            r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU",
            "NoAutoUpdate",
        ),
        (
            r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate",
            "DisableWindowsUpdateAccess",
        ),
    ];

    /// Registry key prefixes blocked on BOTH write and delete (exact key and any subkey),
    /// across both `CurrentControlSet` and numbered `ControlSetNNN` paths.
    pub const PROTECTED_REGISTRY_KEYS: &'static [&'static str] = &[
        r"SYSTEM\CurrentControlSet\Control\SecureBoot",
        r"SYSTEM\CurrentControlSet\Control\CI",
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard",
        r"SYSTEM\CurrentControlSet\Services\TPM",
    ];

    /// The Deprovisioned markers key that keeps removed apps from coming back at a feature update.
    pub const APPX_DEPROVISIONED_ROOT: &'static str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";

    const EDGE_UPDATE_POLICIES: &'static str = r"SOFTWARE\Policies\Microsoft\EdgeUpdate";

    const EDGE_UNINSTALL_POLICIES: &'static [&'static str] = &[
        "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}", // Stable
        "Uninstall{2CD8A007-E189-409D-A2C8-9AF4EF3C72AA}", // Beta
        "Uninstall{65C35B14-6C1D-4122-AC46-7148CC9D6497}", // Canary
        "Uninstall{0D50BFEC-CD6A-4F9A-964C-C7416E3ACB10}", // Dev
    ];

    /// Checks a registry operation path/name against Zeroframe's registry guardrails.
    pub fn check_registry(
        hive: RegHive,
        key_path: &str,
        value_name: &str,
        delete: bool,
    ) -> Option<String> {
        if key_path.is_empty() {
            return Some(format!(r#"Malformed registry path "{key_path}"."#));
        }
        if key_path.starts_with('\\') || key_path.ends_with('\\') || key_path.contains(r"\\") {
            return Some(format!(
                r#"Registry path "{key_path}" has a leading, trailing or doubled backslash."#
            ));
        }
        if key_path.contains('/') {
            return Some(format!(r#"Malformed registry path "{key_path}"."#));
        }
        if starts_with_ignore_ascii_case(key_path, "HKEY_")
            || (key_path.starts_with("HK") && key_path.contains(':'))
        {
            return Some(format!(
                r#"Registry path "{key_path}" must not include the hive."#
            ));
        }
        let normalized = normalize_control_set(key_path);
        let norm_path = normalized.as_ref();

        if hive == RegHive::Hklm
            && let Some(service_name) = service_name_from_path(norm_path)
            && Self::is_guarded_service(service_name)
        {
            return Some(format!("Registry key of protected service {service_name}."));
        }
        // Protected boot/security/TPM/CI/DeviceGuard trees: forbidden on write AND delete,
        // exact key or any subkey, across CurrentControlSet and ControlSetNNN.
        for &protected in Self::PROTECTED_REGISTRY_KEYS {
            if is_key_or_subkey(norm_path, protected) {
                return Some(format!(
                    "{key_path} belongs to Windows boot, code integrity, Device Guard, or TPM security and is never modified."
                ));
            }
        }
        // Set or cleared, Edge Update's uninstall policy uninstalls Edge. Forbidden in any hive, write or delete.
        if norm_path.eq_ignore_ascii_case(Self::EDGE_UPDATE_POLICIES)
            && Self::EDGE_UNINSTALL_POLICIES
                .iter()
                .any(|v| v.eq_ignore_ascii_case(value_name))
        {
            return Some(
                "Microsoft Edge stays installed: Zeroframe never sets or clears Edge Update's uninstall policy."
                    .to_owned(),
            );
        }
        // AppxAllUserStore\Deprovisioned root and subkeys: forbidden in any hive, write or delete.
        if is_key_or_subkey(norm_path, Self::APPX_DEPROVISIONED_ROOT) {
            return Some(format!(
                "{key_path}: only removing an app makes the marker that keeps it from coming back, and only undoing that clears it."
            ));
        }
        if delete {
            return None;
        }
        for &(path, name) in Self::DELETE_ONLY_VALUES {
            if norm_path.eq_ignore_ascii_case(path)
                && (name == "*" || value_name.eq_ignore_ascii_case(name))
            {
                return Some(format!(
                    r"{path}\{value_name} lowers security or blocks updates; Zeroframe only removes it."
                ));
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // 4. PnP device, MSI, display refresh rate, firewall, power, and INI rules
    // -----------------------------------------------------------------------

    /// The Display setup class GUID.
    pub const DISPLAY_CLASS: Guid = Guid::parse_const("4d36e968-e325-11ce-bfc1-08002be10318");

    /// The only devices a game session turns off: Parsec's virtual display in the Display class.
    pub const SESSION_DEVICES: &'static [(&'static str, Guid)] =
        &[(r"Root\Parsec\VDA", Self::DISPLAY_CLASS)];

    /// Device classes Zeroframe never disables: SecurityDevices (TPM), System, Firmware, Processor, storage.
    pub const NEVER_OFF_CLASSES: &'static [Guid] = &[
        DriverUpdates::SECURITY_DEVICES,
        Guid::parse_const("4d36e97d-e325-11ce-bfc1-08002be10318"), // System
        Guid::parse_const("f2e7dd72-6468-4e36-b6f1-6488f42c1b52"), // Firmware
        Guid::parse_const("50127dc3-0f36-415e-a6cc-4cb3be910b65"), // Processor
        Guid::parse_const("4d36e97b-e325-11ce-bfc1-08002be10318"), // SCSIAdapter
        Guid::parse_const("4d36e96a-e325-11ce-bfc1-08002be10318"), // HDC
        Guid::parse_const("4d36e967-e325-11ce-bfc1-08002be10318"), // DiskDrive
    ];

    pub fn pnp_device_problem(hardware_id: &str, class_guid: Guid) -> Option<String> {
        if Self::NEVER_OFF_CLASSES.contains(&class_guid) {
            return Some(format!(
                "Device class {} holds security, system, firmware or storage devices, which Zeroframe never turns off.",
                class_guid.to_braced_string()
            ));
        }
        let allowed = Self::SESSION_DEVICES
            .iter()
            .any(|&(id, guid)| id.eq_ignore_ascii_case(hardware_id) && guid == class_guid);
        if !allowed {
            return Some(format!(
                "Device {hardware_id}: a game session turns off only Parsec's virtual display."
            ));
        }
        None
    }

    /// Why Zeroframe never switches a PCI device to MSI, or `None` when allowed.
    /// Allows display (`0x03xx`), network (`0x02xx`), audio (`0x0401`, `0x0403`), and USB (`0x0C03`).
    pub fn msi_problem(class_code: Option<u16>) -> Option<String> {
        match class_code {
            None => Some("It doesn't report its PCI class.".to_owned()),
            Some(0x0200..=0x03FF | 0x0401 | 0x0403 | 0x0C03) => None,
            Some(0x0100..=0x01FF) => Some(
                "A storage controller: if its driver can't handle MSI, Windows can't boot."
                    .to_owned(),
            ),
            Some(code) => Some(format!(
                "PCI class {code:04X} isn't a display, network, audio or USB controller."
            )),
        }
    }

    /// Why Zeroframe won't switch `display` to `hz`, or `None` when allowed.
    pub fn refresh_rate_problem(display: &ActiveDisplay, hz: u32) -> Option<String> {
        if hz <= 1 {
            Some("0 and 1 Hz stand for the hardware's default rate, not a rate to set.".to_owned())
        } else if display.r#virtual {
            Some(format!("{} is a virtual display.", display.name))
        } else if !display.rates.contains(&hz) {
            Some(format!(
                "{} doesn't offer {hz} Hz at {}x{}.",
                display.name, display.width, display.height
            ))
        } else {
            None
        }
    }

    /// Why Zeroframe won't add a firewall rule, or `None` when allowed.
    pub fn firewall_rule_problem(name: &str, service: &str) -> Option<String> {
        if !name.starts_with("Zeroframe-")
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Some(format!(
                "Firewall rule {name}: Zeroframe only adds and removes its own rules, named Zeroframe-…"
            ));
        }
        if service.is_empty()
            || service.eq_ignore_ascii_case("Any")
            || !service
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Some(format!(
                "Firewall rule {name}: \"{service}\" isn't the name of one service."
            ));
        }
        if Self::is_guarded_service(service) {
            return Some(format!(
                "Service {service} is required by Windows Update, security, Xbox or Vanguard."
            ));
        }
        None
    }

    /// Why Zeroframe won't write a power setting, or `None` when allowed.
    pub fn power_setting_problem(
        label: &str,
        setting: Guid,
        ac: Option<u32>,
        dc: Option<u32>,
    ) -> Option<String> {
        let mut values = Vec::with_capacity(2);
        if let Some(v) = ac {
            values.push(v);
        }
        if let Some(v) = dc {
            values.push(v);
        }

        if setting == PowerSettings::IDLE_DISABLE && values.iter().any(|&v| v != 0) {
            Some(format!(
                "{label}: Zeroframe keeps CPU idle states on; idle cores let the busy ones boost."
            ))
        } else if PowerSettings::IDLE_TUNING.contains(&setting) {
            Some(format!(
                "{label}: Zeroframe leaves how Windows picks CPU idle states alone."
            ))
        } else if setting == PowerSettings::BOOST_MODE && values.contains(&0) {
            Some(format!(
                "{label}: Zeroframe never turns processor boost off."
            ))
        } else if PowerSettings::MAX_STATES.contains(&setting) && values.iter().any(|&v| v < 100) {
            Some(format!(
                "{label}: Zeroframe never caps the processor state."
            ))
        } else if PowerSettings::MAX_FREQUENCIES.contains(&setting)
            && values.iter().any(|&v| v != 0)
        {
            Some(format!(
                "{label}: Zeroframe never caps the processor frequency."
            ))
        } else {
            None
        }
    }

    /// Whether `path` is a safe user `.ini` path under `%LOCALAPPDATA%\` or `%APPDATA%\`.
    pub fn is_user_ini_file(path: &str) -> bool {
        (starts_with_ignore_ascii_case(path, r"%LOCALAPPDATA%\")
            || starts_with_ignore_ascii_case(path, r"%APPDATA%\"))
            && path.len() >= 4
            && path[path.len() - 4..].eq_ignore_ascii_case(".ini")
            && path.bytes().filter(|&b| b == b'%').count() == 2
            && !path.contains('/')
            && !path.split('\\').any(|part| matches!(part, "." | ".."))
    }

    // -----------------------------------------------------------------------
    // 5. Top-level Check & CheckUndo
    // -----------------------------------------------------------------------

    /// Returns why `op` is forbidden, or `None` when allowed.
    pub fn check(op: &Operation) -> Option<String> {
        match op {
            Operation::Service { name, .. } if Self::is_guarded_service(name) => Some(format!(
                "Service {name} is required by Windows Update, security, Xbox or Vanguard."
            )),
            Operation::ServiceStop { name } if Self::is_guarded_service(name) => Some(format!(
                "Service {name} is required by Windows Update, security, Xbox or Vanguard."
            )),
            Operation::ServiceStop { name } if !Self::is_session_service(name) => Some(format!(
                "Service {name}: a game session stops only {}.",
                Self::SESSION_SERVICES.join(" and ")
            )),
            Operation::PnpDevice {
                hardware_id,
                class_guid,
            } => Self::pnp_device_problem(hardware_id, *class_guid),
            Operation::ScheduledTask { path, enabled } => {
                Self::check_scheduled_task(path, *enabled)
            }
            Operation::AppxRemove { name }
                if Self::GUARDED_APP_PREFIXES
                    .iter()
                    .any(|p| starts_with_ignore_ascii_case(name, p)) =>
            {
                Some(format!("App {name} is on the keep list."))
            }
            Operation::Registry {
                hive,
                path,
                name,
                delete,
                ..
            } => {
                if is_memory_integrity_enable_op(op) {
                    None
                } else {
                    Self::check_registry(*hive, path, name, *delete)
                }
            }
            Operation::RegistryFlags {
                hive, path, name, ..
            } => {
                if is_memory_integrity_enable_op(op) {
                    None
                } else {
                    Self::check_registry(*hive, path, name, false)
                }
            }
            Operation::Ini { path, .. } if !Self::is_user_ini_file(path) => Some(format!(
                "{path}: Zeroframe only edits .ini files in the user's app data."
            )),
            Operation::NvidiaSetting { .. } => NvidiaSettings::problem_op(op),
            Operation::FirewallRule { name, service, .. } => {
                Self::firewall_rule_problem(name, service)
            }
            Operation::PowerSetting {
                label,
                setting,
                ac,
                dc,
                ..
            } => Self::power_setting_problem(label, *setting, *ac, *dc),
            Operation::DriverUpdate { .. } => DriverUpdates::problem_op(op),
            // ExcludedGame is a closed Rust enum (only ExcludedGame::Valorant), so all variants are known.
            Operation::DefenderExclusion { .. } => None,
            _ => None,
        }
    }

    /// Validates a scheduled task path against traversal/formatting bypasses and guarded folders.
    pub fn check_scheduled_task(path: &str, enabled: bool) -> Option<String> {
        if !path.starts_with('\\')
            || path.ends_with('\\')
            || path.contains('/')
            || path.contains(r"\\")
            || path
                .split('\\')
                .skip(1)
                .any(|seg| seg.is_empty() || matches!(seg, "." | ".."))
        {
            return Some(format!(r#"Malformed scheduled task path "{path}"."#));
        }
        if !enabled
            && Self::GUARDED_TASK_FOLDERS
                .iter()
                .any(|f| starts_with_ignore_ascii_case(path, f))
        {
            return Some(format!(
                "Task {path} belongs to Windows Update or security."
            ));
        }
        None
    }

    /// Why undoing a journaled operation is forbidden, or `None` when allowed.
    /// Identical to [`Self::check`], except `AppxRemove` skips the keep list so a package added to the
    /// keep list since (such as Microsoft Edge) can still be restored.
    pub fn check_undo(op: &Operation) -> Option<String> {
        match op {
            Operation::AppxRemove { .. } => None,
            _ => Self::check(op),
        }
    }
}

/// Normalizes `SYSTEM\ControlSetNNN` (3 ASCII digits) to `SYSTEM\CurrentControlSet` so guarded
/// service and protected key rules cannot be bypassed via numbered control sets.
fn normalize_control_set(path: &str) -> Cow<'_, str> {
    const SYSTEM_PREFIX: &str = r"SYSTEM\";
    if !starts_with_ignore_ascii_case(path, SYSTEM_PREFIX) {
        return Cow::Borrowed(path);
    }
    let after_system = &path[SYSTEM_PREFIX.len()..];
    let seg_end = after_system.find('\\').unwrap_or(after_system.len());
    let segment = &after_system[..seg_end];
    if segment.len() == 13
        && segment.is_char_boundary(10)
        && segment[..10].eq_ignore_ascii_case("ControlSet")
        && segment[10..].bytes().all(|b| b.is_ascii_digit())
    {
        let tail = &after_system[seg_end..];
        Cow::Owned(format!(r"SYSTEM\CurrentControlSet{tail}"))
    } else {
        Cow::Borrowed(path)
    }
}

fn is_key_or_subkey(path: &str, root: &str) -> bool {
    path.eq_ignore_ascii_case(root)
        || (path.len() > root.len()
            && path.is_char_boundary(root.len())
            && path[..root.len()].eq_ignore_ascii_case(root)
            && path.as_bytes()[root.len()] == b'\\')
}

/// Exact allowlist for the built-in `security.memory-integrity` tweak's enable-only Device Guard
/// operations. Every other write or delete under `DeviceGuard` (including disabling VBS/HVCI,
/// deleting values, numbered control sets, or other subkeys) remains blocked by `check_registry`.
fn is_memory_integrity_enable_op(op: &Operation) -> bool {
    const DEVICE_GUARD: &str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";
    const HVCI: &str =
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";
    match op {
        Operation::Registry {
            hive: RegHive::Hklm,
            path,
            name,
            reg_type,
            value: Some(val),
            delete: false,
        } => {
            let Ok(RegNative::Dword(dword)) = RegValue::new(*reg_type, val.clone()).to_native()
            else {
                return false;
            };
            (path.eq_ignore_ascii_case(DEVICE_GUARD)
                && ((name.eq_ignore_ascii_case("EnableVirtualizationBasedSecurity") && dword == 1)
                    || (name.eq_ignore_ascii_case("Locked") && dword == 0)))
                || (path.eq_ignore_ascii_case(HVCI)
                    && ((name.eq_ignore_ascii_case("Enabled") && dword == 1)
                        || (name.eq_ignore_ascii_case("Locked") && dword == 0)
                        || (name.eq_ignore_ascii_case("WasEnabledBy") && dword == 2)))
        }
        Operation::RegistryFlags {
            hive: RegHive::Hklm,
            path,
            name,
            clear: 0,
            set: 1,
            create_when_missing: true,
        } => {
            path.eq_ignore_ascii_case(DEVICE_GUARD)
                && name.eq_ignore_ascii_case("RequirePlatformSecurityFeatures")
        }
        _ => false,
    }
}

fn service_name_from_path(path: &str) -> Option<&str> {
    const CURRENT_PREFIX: &str = r"SYSTEM\CurrentControlSet\Services\";
    const SYSTEM_PREFIX: &str = r"SYSTEM\";
    const SERVICES_SEGMENT: &str = r"\Services\";

    let rest = if starts_with_ignore_ascii_case(path, CURRENT_PREFIX) {
        &path[CURRENT_PREFIX.len()..]
    } else if starts_with_ignore_ascii_case(path, SYSTEM_PREFIX) {
        let after_system = &path[SYSTEM_PREFIX.len()..];
        let seg_end = after_system.find('\\')?;
        let segment = &after_system[..seg_end];
        if segment.len() == 13
            && segment.is_char_boundary(10)
            && segment[..10].eq_ignore_ascii_case("ControlSet")
            && segment[10..].bytes().all(|b| b.is_ascii_digit())
            && starts_with_ignore_ascii_case(&after_system[seg_end..], SERVICES_SEGMENT)
        {
            &after_system[seg_end + SERVICES_SEGMENT.len()..]
        } else {
            return None;
        }
    } else {
        return None;
    };
    match rest.find('\\') {
        Some(end) => Some(&rest[..end]),
        None => Some(rest),
    }
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len()
        && haystack.is_char_boundary(prefix.len())
        && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RegKind, ServiceStart};

    #[test]
    fn guards_vanguard_update_edge_and_mitigations() {
        assert!(
            Guardrails::check(&Operation::Service {
                name: "vgc".into(),
                start: ServiceStart::Disabled,
                stop: true,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::Service {
                name: "wuauserv".into(),
                start: ServiceStart::Disabled,
                stop: false,
            })
            .is_some()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: "Tailscale".into()
            })
            .is_none()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: "Parsec".into()
            })
            .is_none()
        );
        assert!(
            Guardrails::check(&Operation::ServiceStop {
                name: "Spooler".into()
            })
            .is_some()
        );
        assert!(Guardrails::check(&Operation::ServiceStop { name: "vgc".into() }).is_some());

        // Edge Appx blocked on check, allowed on check_undo.
        let remove_edge = Operation::AppxRemove {
            name: "Microsoft.MicrosoftEdge.Stable".into(),
        };
        assert!(Guardrails::check(&remove_edge).is_some());
        assert!(Guardrails::check_undo(&remove_edge).is_none());

        // Edge Uninstall policy blocked on write AND delete in ANY hive, and on undo!
        for hive in [
            RegHive::Hklm,
            RegHive::Hkcu,
            RegHive::Hku,
            RegHive::DefaultUser,
        ] {
            for delete in [false, true] {
                let op = Operation::Registry {
                    hive,
                    path: r"SOFTWARE\Policies\Microsoft\EdgeUpdate".into(),
                    name: "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}".into(),
                    reg_type: RegKind::Dword,
                    value: if delete {
                        None
                    } else {
                        Some(serde_json::json!(1))
                    },
                    delete,
                };
                assert!(Guardrails::check(&op).is_some());
                assert!(Guardrails::check_undo(&op).is_some());
            }
        }

        // Deprovisioned root blocked in any hive.
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned\Foo",
                "x",
                true
            )
            .is_some()
        );

        // DeleteOnlyValues blocked on write, allowed on delete.
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
                "MitigationOptions",
                false
            )
            .is_some()
        );
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
                "MitigationOptions",
                true
            )
            .is_none()
        );
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"SYSTEM\CurrentControlSet\Services\vgc",
                "Start",
                true
            )
            .is_some()
        );
        // Backslash bypass attempts blocked.
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"\SYSTEM\CurrentControlSet\Services\vgc",
                "Start",
                false
            )
            .is_some()
        );
        assert!(
            Guardrails::check_registry(
                RegHive::Hklm,
                r"SYSTEM\\CurrentControlSet\Services\vgc",
                "Start",
                false
            )
            .is_some()
        );
        assert!(
            Guardrails::check_registry(RegHive::Hklm, r"HKLM:\SOFTWARE\Foo", "x", false).is_some()
        );
    }

    #[test]
    fn guards_pnp_power_msi_defender_firewall_and_refresh() {
        assert!(
            Guardrails::pnp_device_problem(r"Root\Parsec\VDA", Guardrails::DISPLAY_CLASS).is_none()
        );
        assert!(
            Guardrails::pnp_device_problem(r"Root\Parsec\VDA", DriverUpdates::SECURITY_DEVICES)
                .is_some()
        );
        assert!(
            Guardrails::pnp_device_problem(r"PCI\VEN_10DE&DEV_2684", Guardrails::DISPLAY_CLASS)
                .is_some()
        );

        assert!(
            Guardrails::power_setting_problem(
                "Idle disable",
                PowerSettings::IDLE_DISABLE,
                Some(1),
                None
            )
            .is_some()
        );
        assert!(
            Guardrails::power_setting_problem(
                "Idle disable",
                PowerSettings::IDLE_DISABLE,
                Some(0),
                None
            )
            .is_none()
        );
        assert!(
            Guardrails::power_setting_problem("Boost", PowerSettings::BOOST_MODE, Some(0), None)
                .is_some()
        );
        assert!(
            Guardrails::power_setting_problem(
                "Max state",
                PowerSettings::MAX_STATES[1],
                None,
                Some(99)
            )
            .is_some()
        );
        assert!(
            Guardrails::power_setting_problem(
                "Max freq",
                PowerSettings::MAX_FREQUENCIES[2],
                Some(3500),
                None
            )
            .is_some()
        );

        assert_eq!(Guardrails::msi_problem(Some(0x0300)), None);
        assert_eq!(Guardrails::msi_problem(Some(0x0200)), None);
        assert_eq!(Guardrails::msi_problem(Some(0x0403)), None);
        assert_eq!(Guardrails::msi_problem(Some(0x0C03)), None);
        assert!(
            Guardrails::msi_problem(Some(0x0108))
                .unwrap()
                .contains("storage")
        );
        assert!(Guardrails::msi_problem(None).is_some());

        assert_eq!(
            Guardrails::defender_exclusion_problem(
                r"C:\Riot Games",
                r"C:\Riot Games\VALORANT\live"
            ),
            None
        );
        assert!(
            Guardrails::defender_exclusion_problem(r"C:\", r"C:\Riot Games\VALORANT\live")
                .is_some()
        );
        assert!(
            Guardrails::defender_exclusion_problem(
                r"C:\Riot Games",
                r"D:\Riot Games\VALORANT\live"
            )
            .is_some()
        );
        assert!(
            Guardrails::defender_exclusion_problem(
                r"C:\Riot Games\*",
                r"C:\Riot Games\VALORANT\live"
            )
            .is_some()
        );

        assert_eq!(
            Guardrails::firewall_rule_problem("Zeroframe-Block-DiagTrack", "DiagTrack"),
            None
        );
        assert!(Guardrails::firewall_rule_problem("Other-Rule", "DiagTrack").is_some());
        assert!(Guardrails::firewall_rule_problem("Zeroframe-Bad", "Any").is_some());
        assert!(Guardrails::firewall_rule_problem("Zeroframe-Vgc", "vgc").is_some());

        let disp = ActiveDisplay {
            id: "1".into(),
            device: r"\\.\DISPLAY1".into(),
            name: "Monitor".into(),
            r#virtual: false,
            width: 2560,
            height: 1440,
            hz: 60,
            rates: vec![60, 144, 240],
        };
        assert_eq!(Guardrails::refresh_rate_problem(&disp, 240), None);
        assert!(Guardrails::refresh_rate_problem(&disp, 1).is_some());
        assert!(Guardrails::refresh_rate_problem(&disp, 360).is_some());
    }

    #[test]
    fn keep_reason_matches_kept_apps_and_language_packs() {
        assert_eq!(
            Guardrails::keep_reason("Microsoft.MicrosoftEdge.Stable"),
            Some("Widgets and web apps need it")
        );
        assert_eq!(
            Guardrails::keep_reason("Microsoft.LanguageExperiencePacken-US"),
            Some("Windows' display language")
        );
        assert_eq!(
            Guardrails::keep_reason("Microsoft.VCLibs.140.00"),
            Some("On Zeroframe's keep list")
        );
        assert_eq!(Guardrails::keep_reason("SpotifyAB.SpotifyMusic"), None);
    }
}
