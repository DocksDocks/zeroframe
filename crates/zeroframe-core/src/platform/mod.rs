//! Platform abstraction traits, DTOs, error types, and pure path/safety helpers.
//! Faithful Rust port of `Zeroframe.Core/Platform/Abstractions.cs`, `WindowsUpdateInfo.cs`,
//! `Scan/ScanModel.cs` (`IScanSources`), `Checklist/ChecklistModel.cs` (`IChecklistSources`),
//! `Sessions/SessionPlatform.cs`, `Platform/Windows/WindowsSystemInfo.cs`, and `Engine/OtherAccount.cs`.

pub mod fake;
pub mod inf;
pub mod ini;

pub use inf::{InfDriverVer, InfFile};
pub use ini::{FileIniFiles, IniDocument, IniEncoding, expand_env_vars};

use crate::model::{
    DateOnly, Duration, FeatureState, Guid, MsiKeys, NvidiaAppTarget, QosProtocol, RegHive,
    RegValue, ServiceStart, ShellRestart, Tweak, TweakScope, UtcTime,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::io;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Typed platform error replacing the specialized .NET exception hierarchy in `Zeroframe.Core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformError {
    NotFound(String),
    PermissionDenied(String),
    Skipped(String),
    PowerSettingMissing { subgroup: Guid, setting: Guid },
    WindowsUpdateUnavailable { message: String, code: i32 },
    DriverCatalogUnavailable(String),
    PackageChanged(String),
    NvidiaProfileRefused(String),
    InvalidData(String),
    Io(String),
    Other(String),
}

impl PlatformError {
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn permission_denied(msg: impl Into<String>) -> Self {
        Self::PermissionDenied(msg.into())
    }

    pub fn skipped(reason: impl Into<String>) -> Self {
        Self::Skipped(reason.into())
    }

    pub fn power_setting_missing(subgroup: Guid, setting: Guid) -> Self {
        Self::PowerSettingMissing { subgroup, setting }
    }

    pub fn windows_update_unavailable(message: impl Into<String>, code: i32) -> Self {
        Self::WindowsUpdateUnavailable {
            message: message.into(),
            code,
        }
    }

    pub fn driver_catalog_unavailable(msg: impl Into<String>) -> Self {
        Self::DriverCatalogUnavailable(msg.into())
    }

    pub fn package_changed(msg: impl Into<String>) -> Self {
        Self::PackageChanged(msg.into())
    }

    pub fn nvidia_profile_refused(msg: impl Into<String>) -> Self {
        Self::NvidiaProfileRefused(msg.into())
    }

    pub fn invalid_data(msg: impl Into<String>) -> Self {
        Self::InvalidData(msg.into())
    }

    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(m)
            | Self::PermissionDenied(m)
            | Self::Skipped(m)
            | Self::DriverCatalogUnavailable(m)
            | Self::PackageChanged(m)
            | Self::NvidiaProfileRefused(m)
            | Self::InvalidData(m)
            | Self::Io(m)
            | Self::Other(m) => f.write_str(m),
            Self::PowerSettingMissing { subgroup, setting } => {
                write!(
                    f,
                    "This PC doesn't have power setting {setting} (subgroup {subgroup})."
                )
            }
            Self::WindowsUpdateUnavailable { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for PlatformError {}

impl From<io::Error> for PlatformError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => Self::NotFound(err.to_string()),
            io::ErrorKind::PermissionDenied => Self::PermissionDenied(err.to_string()),
            io::ErrorKind::InvalidData => Self::InvalidData(err.to_string()),
            _ => Self::Io(err.to_string()),
        }
    }
}

pub type PlatformResult<T> = Result<T, PlatformError>;

// ---------------------------------------------------------------------------
// 1. Registry
// ---------------------------------------------------------------------------

/// RAII guard returned by [`Registry::hold`], keeping a loaded hive (such as `DefaultUser`) open
/// until dropped.
pub struct RegistryHold {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl RegistryHold {
    pub fn noop() -> Self {
        Self { on_drop: None }
    }

    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl fmt::Debug for RegistryHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryHold")
            .field("active", &self.on_drop.is_some())
            .finish()
    }
}

impl Drop for RegistryHold {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

pub trait Registry: Send + Sync {
    fn key_exists(&self, hive: RegHive, path: &str) -> PlatformResult<bool>;
    /// Names of direct subkeys; empty when the key doesn't exist.
    fn sub_key_names(&self, hive: RegHive, path: &str) -> PlatformResult<Vec<String>>;
    fn get(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<Option<RegValue>>;
    fn set(&self, hive: RegHive, path: &str, name: &str, value: &RegValue) -> PlatformResult<()>;
    fn delete(&self, hive: RegHive, path: &str, name: &str) -> PlatformResult<()>;
    fn create_key(&self, hive: RegHive, path: &str) -> PlatformResult<()>;
    /// Deletes the key when it has no values and no subkeys. Returns true when deleted.
    fn delete_key_if_empty(&self, hive: RegHive, path: &str) -> PlatformResult<bool>;
    /// Keeps a hive Zeroframe loads itself (`DefaultUser`) loaded from its first use until dropped.
    fn hold(&self, hive: RegHive) -> PlatformResult<RegistryHold>;
}

// ---------------------------------------------------------------------------
// 2. Services & ServiceRegistry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceState {
    pub start: Option<ServiceStart>,
    pub running: bool,
}

/// Registry paths and value names where Windows stores service configuration.
pub struct ServiceRegistry;

impl ServiceRegistry {
    /// The value holding a service's start type under [`Self::key`]; 2 is automatic.
    pub const START_VALUE: &'static str = "Start";
    /// 1 makes an automatic start delayed; `ChangeServiceConfig2` writes it for an automatic start type.
    pub const DELAYED_VALUE: &'static str = "DelayedAutostart";

    /// Where Windows keeps a service's configuration.
    pub fn key(name: &str) -> String {
        format!(r"SYSTEM\CurrentControlSet\Services\{name}")
    }
}

pub trait Services: Send + Sync {
    /// `None` when the service is not installed. `ServiceState::start` is `None` for boot/system drivers.
    fn get(&self, name: &str) -> PlatformResult<Option<ServiceState>>;
    fn set_start(&self, name: &str, start: ServiceStart) -> PlatformResult<()>;
    /// Stops the service and every service that depends on it.
    fn stop(&self, name: &str) -> PlatformResult<()>;
    fn start(&self, name: &str) -> PlatformResult<()>;
    /// Running services that depend on this one, which `stop` also stops.
    fn running_dependents(&self, name: &str) -> PlatformResult<Vec<String>>;
}

// ---------------------------------------------------------------------------
// 3. Scheduled Tasks
// ---------------------------------------------------------------------------

pub trait ScheduledTasks: Send + Sync {
    /// `None` when the task does not exist.
    fn get_enabled(&self, path: &str) -> PlatformResult<Option<bool>>;
    fn set_enabled(&self, path: &str, enabled: bool) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 4. Appx
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppxPackage {
    pub name: String,
    pub full_name: String,
    pub family_name: String,
    #[serde(default)]
    pub install_location: Option<String>,
    pub non_removable: bool,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub framework: bool,
    #[serde(default)]
    pub system_signed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionedAppx {
    pub display_name: String,
    pub package_name: String,
}

pub trait Appx: Send + Sync {
    /// Packages installed for any user (all users when elevated, otherwise the current user).
    fn get_installed(&self, name: &str) -> PlatformResult<Vec<AppxPackage>>;
    /// Provisioned copies in the OS image; `None` when that can't be read without elevation.
    fn get_provisioned(&self, name: &str) -> PlatformResult<Option<Vec<ProvisionedAppx>>>;
    /// Every main and framework package `get_installed` can see.
    fn list_installed(&self) -> PlatformResult<Vec<AppxPackage>>;
    /// Every provisioned copy in the OS image; `None` when that can't be read without elevation.
    fn list_provisioned(&self) -> PlatformResult<Option<Vec<ProvisionedAppx>>>;
    fn remove(&self, package: &AppxPackage) -> PlatformResult<()>;
    fn remove_provisioned(&self, package: &ProvisionedAppx) -> PlatformResult<()>;
    /// Re-registers a removed package from its install folder. Returns `false` when the folder is gone.
    fn register(&self, install_location: &str) -> PlatformResult<bool>;
}

// ---------------------------------------------------------------------------
// 5. OneDrive Setup
// ---------------------------------------------------------------------------

pub trait OneDriveSetup: Send + Sync {
    /// Windows' copy of `OneDriveSetup.exe`, or `None` when Windows has none.
    fn find(&self) -> PlatformResult<Option<String>>;
    /// Runs Windows' copy with `/uninstall` and waits for it to finish.
    fn uninstall(&self) -> PlatformResult<()>;
    /// Schedules Windows' copy with `/thfirstsetup` at the user's next sign-in (`HKCU RunOnce`).
    fn install_at_next_sign_in(&self) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 6. Optional Features
// ---------------------------------------------------------------------------

pub trait OptionalFeatures: Send + Sync {
    fn get(&self, name: &str) -> PlatformResult<FeatureState>;
    fn set(&self, name: &str, enabled: bool) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 7. Power
// ---------------------------------------------------------------------------

pub trait Power: Send + Sync {
    fn scheme_exists(&self, scheme: Guid) -> PlatformResult<bool>;
    fn duplicate_scheme(
        &self,
        source: Guid,
        destination: Guid,
        name: &str,
        description: Option<&str>,
    ) -> PlatformResult<()>;
    /// The scheme's own description; `None` when the scheme does not exist.
    fn read_description(&self, scheme: Guid) -> PlatformResult<Option<String>>;
    fn delete_scheme(&self, scheme: Guid) -> PlatformResult<()>;
    fn get_active(&self) -> PlatformResult<Guid>;
    fn set_active(&self, scheme: Guid) -> PlatformResult<()>;
    /// `Ok(None)` when the scheme does not exist; `Err(PlatformError::PowerSettingMissing)` when
    /// the scheme exists but this PC doesn't have the setting.
    fn read(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
    ) -> PlatformResult<Option<u32>>;
    fn write(
        &self,
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        ac: bool,
        value: u32,
    ) -> PlatformResult<()>;
    fn hibernation_enabled(&self) -> PlatformResult<bool>;
    fn set_hibernation(&self, enabled: bool) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 8. Net Adapters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetAdapterProperty {
    pub adapter: String,
    pub keyword: String,
    #[serde(default)]
    pub value: Option<String>,
    pub valid_values: Vec<String>,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub driver_key: Option<String>,
}

pub trait NetAdapters: Send + Sync {
    /// The keyword on every physical adapter that exposes it.
    fn get(&self, keyword: &str) -> PlatformResult<Vec<NetAdapterProperty>>;
    fn set(&self, adapter: &str, keyword: &str, value: &str) -> PlatformResult<()>;
    /// Forgets cached adapter state after a driver install or rollback.
    fn refresh(&self) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 9. Device Power
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePowerEntry {
    pub instance_name: String,
    pub enabled: bool,
}

pub trait DevicePower: Send + Sync {
    fn list(&self) -> PlatformResult<Vec<DevicePowerEntry>>;
    fn set(&self, instance_name: &str, enabled: bool) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 10. Device Control (cfgmgr32)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceNodeState {
    pub instance_id: String,
    #[serde(default)]
    pub problem: Option<u32>,
}

impl DeviceNodeState {
    /// Device Manager's Code 22 (`CM_PROB_DISABLED`).
    pub const DISABLED_PROBLEM: u32 = 22;

    pub const fn disabled(&self) -> bool {
        matches!(self.problem, Some(Self::DISABLED_PROBLEM))
    }
}

pub trait DeviceControl: Send + Sync {
    fn find(&self, hardware_id: &str, class_guid: Guid) -> PlatformResult<Vec<DeviceNodeState>>;
    /// Disables the device until enabled again or Windows restarts (no `CM_DISABLE_PERSIST`).
    fn disable(&self, instance_id: &str) -> PlatformResult<()>;
    fn enable(&self, instance_id: &str) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 11. PCI Devices & MSI
// ---------------------------------------------------------------------------

/// Interrupt types a PCI device's hardware supports (`DevProp_PciDevice_InterruptType_*` in `pciprop.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PciInterruptSupport(pub u32);

impl PciInterruptSupport {
    pub const NONE: Self = Self(0);
    pub const LINE_BASED: Self = Self(1);
    pub const MSI: Self = Self(2);
    pub const MSI_X: Self = Self(4);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    pub const fn supports_msi(self) -> bool {
        self.intersects(Self(Self::MSI.0 | Self::MSI_X.0))
    }
}

impl BitOr for PciInterruptSupport {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PciInterruptSupport {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for PciInterruptSupport {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for PciInterruptSupport {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PciDevice {
    pub instance_id: String,
    pub name: String,
    #[serde(default)]
    pub class_code: Option<u16>,
    pub supports: PciInterruptSupport,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub msi_supported: Option<u32>,
    pub keys: MsiKeys,
    pub messages: i32,
    pub lines: Vec<u32>,
    #[serde(default)]
    pub problem: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MsiSetting {
    pub value: u32,
    pub written: UtcTime,
    #[serde(default)]
    pub installed: Option<UtcTime>,
}

pub trait PciDevices: Send + Sync {
    fn list(&self) -> PlatformResult<Vec<PciDevice>>;
    fn get_msi_supported(&self, instance_id: &str) -> PlatformResult<Option<MsiSetting>>;
    fn get_msi_keys(&self, instance_id: &str) -> PlatformResult<MsiKeys>;
    fn set_msi_supported(&self, instance_id: &str, value: Option<u32>) -> PlatformResult<()>;
    fn delete_empty_keys(&self, instance_id: &str, keep: MsiKeys) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 12. Device Drivers, Export Paths, Windows Update & Driver Catalog
// ---------------------------------------------------------------------------

/// Pure path rules for Zeroframe's admin-only driver export and Update Catalog folder.
pub struct DriverExportPaths;

impl DriverExportPaths {
    /// Where Zeroframe keeps exported driver copies and Update Catalog downloads.
    pub fn export_root() -> PathBuf {
        let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
        PathBuf::from(base).join("Zeroframe").join("drivers")
    }

    /// The folder directly under `export_root()` that holds an exported driver copy.
    pub fn export_folder(exported_inf: &str) -> PlatformResult<PathBuf> {
        Self::export_folder_in(&Self::export_root(), exported_inf)
    }

    pub fn export_folder_in(root: &Path, exported_inf: &str) -> PlatformResult<PathBuf> {
        let full = Self::exported_inf_in(root, exported_inf)?;
        let norm_root = normalize_windows_path(&root.to_string_lossy());
        let full_str = full.to_string_lossy();
        let rel = &full_str[norm_root.len() + 1..];
        let first = rel.split('\\').next().unwrap_or("");
        Ok(PathBuf::from(format!(r"{norm_root}\{first}")))
    }

    /// An INF in a subfolder under `export_root()`, the only kind Zeroframe adds to the store.
    pub fn exported_inf(path: &str) -> PlatformResult<PathBuf> {
        Self::exported_inf_in(&Self::export_root(), path)
    }

    pub fn exported_inf_in(root: &Path, path: &str) -> PlatformResult<PathBuf> {
        let full = Self::under_export_root_in(root, path)?;
        let full_str = full.to_string_lossy();
        let norm_root = normalize_windows_path(&root.to_string_lossy());
        let parent_len = full_str.rfind('\\').unwrap_or(0);
        if full_str.len() >= 4
            && full_str[full_str.len() - 4..].eq_ignore_ascii_case(".inf")
            && parent_len > norm_root.len()
        {
            Ok(full)
        } else {
            Err(PlatformError::invalid_data(format!(
                "{path} isn't one of Zeroframe's copies of a driver."
            )))
        }
    }

    /// A full path under `export_root()`, without wildcards or alternate data streams.
    pub fn under_export_root(path: &str) -> PlatformResult<PathBuf> {
        Self::under_export_root_in(&Self::export_root(), path)
    }

    pub fn under_export_root_in(root: &Path, path: &str) -> PlatformResult<PathBuf> {
        if !is_windows_fully_qualified(path) {
            return Err(PlatformError::invalid_data(format!(
                "{path} isn't in Zeroframe's folder for copies of drivers."
            )));
        }
        let full = normalize_windows_path(path);
        let norm_root = normalize_windows_path(&root.to_string_lossy());
        let prefix = format!(r"{norm_root}\");
        let under = full.len() > prefix.len() && full[..prefix.len()].eq_ignore_ascii_case(&prefix);
        let no_wildcards = !full.contains('*') && !full.contains('?');
        let no_ads = full.len() <= 2 || !full[2..].contains(':');
        if under && no_wildcards && no_ads {
            Ok(PathBuf::from(full))
        } else {
            Err(PlatformError::invalid_data(format!(
                "{path} isn't in Zeroframe's folder for copies of drivers."
            )))
        }
    }
}

fn is_windows_fully_qualified(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') {
        return true;
    }
    b.len() >= 2 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/')
}

fn normalize_windows_path(path: &str) -> String {
    let replaced = path.replace('/', "\\");
    let (prefix, rest) = if replaced.len() >= 2 && replaced.as_bytes()[1] == b':' {
        let drive = replaced[..2].to_string();
        let after = replaced[2..].trim_start_matches('\\');
        (format!(r"{drive}\"), after)
    } else if let Some(unc) = replaced.strip_prefix(r"\\") {
        (r"\\".to_string(), unc.trim_start_matches('\\'))
    } else {
        (String::new(), replaced.as_str())
    };

    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }

    if prefix.is_empty() {
        stack.join("\\")
    } else if stack.is_empty() {
        prefix.trim_end_matches('\\').to_string()
    } else {
        format!("{prefix}{}", stack.join("\\"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverDevice {
    pub instance_id: String,
    pub hardware_ids: Vec<String>,
    pub compatible_ids: Vec<String>,
    #[serde(default)]
    pub class_name: Option<String>,
    #[serde(default)]
    pub class_guid: Option<Guid>,
    #[serde(default)]
    pub published_inf: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub date: Option<DateOnly>,
    #[serde(default)]
    pub problem: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorePackage {
    pub published_name: String,
    pub package_id: String,
    pub original_inf: String,
    pub store_inf: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageFile {
    pub path: String,
    pub bytes: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManifest {
    pub files: Vec<PackageFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedDriver {
    pub inf: String,
    pub manifest: PackageManifest,
}

pub trait DeviceDrivers: Send + Sync {
    /// Root folder where Zeroframe keeps exported driver copies and Update Catalog downloads.
    /// Windows overrides this via `SHGetKnownFolderPath(FOLDERID_ProgramData)`.
    fn export_root(&self) -> PathBuf {
        DriverExportPaths::export_root()
    }
    fn find(&self, device: &str) -> PlatformResult<Vec<DriverDevice>>;
    fn get(&self, instance_id: &str) -> PlatformResult<Option<DriverDevice>>;
    fn wait_for(
        &self,
        instance_id: &str,
        settled: &mut dyn FnMut(Option<&DriverDevice>) -> bool,
        limit: Duration,
    ) -> PlatformResult<Option<DriverDevice>>;
    fn started_at(&self) -> UtcTime;
    fn package(&self, inf: &str) -> PlatformResult<Option<StorePackage>>;
    fn catalog_file(&self, package: &StorePackage) -> PlatformResult<Option<String>>;
    fn store(&self) -> PlatformResult<Vec<StorePackage>>;
    fn export(&self, published_name: &str) -> PlatformResult<ExportedDriver>;
    fn stage(&self, exported_inf: &str, manifest: &PackageManifest) -> PlatformResult<i32>;
    fn stage_and_install(
        &self,
        exported_inf: &str,
        manifest: &PackageManifest,
    ) -> PlatformResult<i32>;
    fn delete(&self, published_name: &str) -> PlatformResult<i32>;
    fn remove_export(&self, exported_inf: &str) -> PlatformResult<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverOffer {
    pub update_id: String,
    pub revision: i32,
    pub title: String,
    #[serde(default)]
    pub hardware_id: Option<String>,
    #[serde(default)]
    pub driver_class: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub date: Option<DateOnly>,
    pub browse_only: bool,
    pub eula_accepted: bool,
    pub needs_input: bool,
    pub bundled: bool,
    pub downloaded: bool,
    #[serde(default)]
    pub max_download_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverInstallResult {
    pub succeeded: bool,
    pub result_code: i32,
    pub hresult: i32,
    pub reboot_required: bool,
}

pub trait WindowsUpdate: Send + Sync {
    fn runs_as_system(&self) -> bool;
    fn cant_install_now(&self) -> PlatformResult<Option<String>>;
    fn search_drivers(&self) -> PlatformResult<Vec<DriverOffer>>;
    fn download(&self, update_id: &str, revision: i32) -> PlatformResult<()>;
    fn install(&self, update_id: &str, revision: i32) -> PlatformResult<DriverInstallResult>;
}

/// Windows Update HRESULT classifiers matching `Zeroframe.Core/Platform/WindowsUpdateInfo.cs`.
pub struct WindowsUpdateInfo;

impl WindowsUpdateInfo {
    pub const FROM_SERVICE: &'static str =
        "Zeroframe installs drivers only when you run it, never from its service.";

    pub const NO_CONNECTION: i32 = 0x8024_001Fu32 as i32; // WU_E_NO_CONNECTION
    pub const NAME_NOT_RESOLVED: i32 = 0x8024_402Cu32 as i32; // WU_E_PT_WINHTTP_NAME_NOT_RESOLVED
    pub const CANCELLED_BY_POLICY: i32 = 0x8024_002Fu32 as i32; // WU_E_CALL_CANCELLED_BY_POLICY
    pub const USER_ACCESS_DISABLED: i32 = 0x8024_0025u32 as i32; // WU_E_USER_ACCESS_DISABLED
    pub const UNMANAGED_SERVER_BLOCKED: i32 = 0x8024_002Eu32 as i32; // WU_E_WU_DISABLED
    pub const INSTALL_NOT_ALLOWED: i32 = 0x8024_0016u32 as i32; // WU_E_INSTALL_NOT_ALLOWED
    pub const OPERATION_IN_PROGRESS: i32 = 0x8024_0009u32 as i32; // WU_E_OPERATIONINPROGRESS
    pub const SELF_UPDATE_IN_PROGRESS: i32 = 0x8024_001Bu32 as i32; // WU_E_SELFUPDATE_IN_PROGRESS
    pub const SERVICE_DISABLED: i32 = 0x8007_0422u32 as i32; // ERROR_SERVICE_DISABLED
    pub const PER_MACHINE_ACCESS_DENIED: i32 = 0x8024_0044u32 as i32; // WU_E_PER_MACHINE_UPDATE_ACCESS_DENIED
    pub const ACCESS_DENIED: i32 = 0x8007_0005u32 as i32; // E_ACCESSDENIED
    pub const NEED_ANOTHER_DOWNLOAD: i32 = 0x8024_200Du32 as i32; // WU_E_UH_NEEDANOTHERDOWNLOAD

    /// Why Windows Update can't be used now, for a code that says so; `None` for any other code.
    pub const fn unavailable(hr: i32) -> Option<&'static str> {
        match hr {
            Self::NO_CONNECTION | Self::NAME_NOT_RESOLVED => {
                Some("Can't reach Windows Update. Connect to the internet and run setup again.")
            }
            Self::CANCELLED_BY_POLICY
            | Self::USER_ACCESS_DISABLED
            | Self::UNMANAGED_SERVER_BLOCKED => Some("A policy keeps this PC off Windows Update."),
            Self::INSTALL_NOT_ALLOWED
            | Self::OPERATION_IN_PROGRESS
            | Self::SELF_UPDATE_IN_PROGRESS => {
                Some("Windows Update is busy or waiting for a restart. Run setup again later.")
            }
            Self::SERVICE_DISABLED => Some("The Windows Update service is disabled."),
            _ => None,
        }
    }

    /// Classifies a Windows Update HRESULT into a typed [`PlatformError`].
    pub fn describe(hr: i32, action: &str) -> PlatformError {
        if let Some(reason) = Self::unavailable(hr) {
            return PlatformError::windows_update_unavailable(reason, hr);
        }
        match hr {
            Self::PER_MACHINE_ACCESS_DENIED | Self::ACCESS_DENIED => {
                PlatformError::permission_denied(format!(
                    "Windows Update refused to {action}: that needs admin."
                ))
            }
            Self::NEED_ANOTHER_DOWNLOAD => PlatformError::other(
                "Windows Update needs another download for it. Run setup again.",
            ),
            0 => PlatformError::other(format!("Windows Update couldn't {action}.")),
            _ => PlatformError::other(format!(
                "Windows Update couldn't {action} (0x{:08X}).",
                hr as u32
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedFile {
    pub bytes: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandedPackage {
    pub entries: Vec<String>,
    pub manifest: PackageManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSigner {
    pub name: String,
    pub root: String,
}

pub trait DriverCatalog: Send + Sync {
    fn new_folder(&self, name: &str) -> PlatformResult<String>;
    fn download(&self, url: &str, max_bytes: i64, path: &str) -> PlatformResult<DownloadedFile>;
    fn signer(&self, path: &str) -> PlatformResult<Option<FileSigner>>;
    fn expand(&self, cab: &str, folder: &str) -> PlatformResult<ExpandedPackage>;
    fn read_text(&self, path: &str) -> PlatformResult<String>;
    fn remove(&self, folder: &str) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 13. Management, Restore Points, Registry Backups
// ---------------------------------------------------------------------------

pub trait Management: Send + Sync {
    fn enrolled_in_mdm(&self) -> PlatformResult<bool>;
    fn joined_to_entra(&self) -> PlatformResult<bool>;
    fn joined_to_domain(&self) -> PlatformResult<bool>;
}

pub trait RestorePoints: Send + Sync {
    fn create(&self, description: &str) -> PlatformResult<()>;
}

pub trait RegistryBackups: Send + Sync {
    fn write(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<String>;
    fn find(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<String>>;
    fn read(&self, batch_id: &str, file_name: &str) -> PlatformResult<Option<Vec<u8>>>;
    fn replace(&self, batch_id: &str, file_name: &str, content: &[u8]) -> PlatformResult<()>;
    fn remove(&self, batch_id: &str, file_name: &str) -> PlatformResult<()>;
}

// ---------------------------------------------------------------------------
// 14. Pointer, QoS, Firewall, Defender, Memory Agent, INI, Processes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerState {
    pub mouse: [i32; 3],
    pub speed: u32,
}

pub trait Pointer: Send + Sync {
    fn get(&self) -> PlatformResult<PointerState>;
    fn set(&self, state: &PointerState) -> PlatformResult<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QosPolicy {
    pub name: String,
    pub app_path: String,
    pub protocol: QosProtocol,
    pub dscp: u32,
}

pub trait QosPolicies: Send + Sync {
    fn get(&self, name: &str) -> PlatformResult<Option<QosPolicy>>;
    fn create(&self, policy: &QosPolicy) -> PlatformResult<()>;
    fn remove(&self, name: &str) -> PlatformResult<()>;
}

fn default_firewall_profile() -> String {
    "Any".to_string()
}

fn default_firewall_description() -> String {
    FirewallRule::ZEROFRAME_DESCRIPTION.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirewallRule {
    pub name: String,
    pub display_name: String,
    pub service: String,
    pub outbound: bool,
    pub block: bool,
    pub enabled: bool,
    #[serde(default = "default_firewall_profile")]
    pub profile: String,
    #[serde(default = "default_firewall_description")]
    pub description: String,
    #[serde(default)]
    pub other_conditions: bool,
}

impl FirewallRule {
    pub const ZEROFRAME_DESCRIPTION: &'static str = "Added by Zeroframe.";
}

pub trait FirewallRules: Send + Sync {
    fn get(&self, name: &str) -> PlatformResult<Option<FirewallRule>>;
    fn create(&self, rule: &FirewallRule) -> PlatformResult<()>;
    fn remove(&self, name: &str) -> PlatformResult<()>;
}

pub trait DefenderExclusions: Send + Sync {
    fn get_paths(&self) -> PlatformResult<Vec<String>>;
    fn add_path(&self, path: &str) -> PlatformResult<()>;
    fn remove_path(&self, path: &str) -> PlatformResult<()>;
}

pub trait MemoryAgent: Send + Sync {
    fn get_memory_compression(&self) -> PlatformResult<bool>;
    fn set_memory_compression(&self, enabled: bool) -> PlatformResult<()>;
    fn compressed_bytes(&self) -> PlatformResult<Option<u64>>;
}

pub trait IniFiles: Send + Sync {
    fn find(&self, pattern: &str) -> PlatformResult<Vec<String>>;
    fn get(&self, path: &str, section: &str, key: &str) -> PlatformResult<Option<String>>;
    fn set(&self, path: &str, section: &str, key: &str, value: Option<&str>) -> PlatformResult<()>;
}

pub trait Processes: Send + Sync {
    /// Whether a process with this image name (without `.exe`) is running. Never opens a handle to it.
    fn is_running(&self, name: &str) -> PlatformResult<bool>;
}

// ---------------------------------------------------------------------------
// 15. NVIDIA Driver Profile Database (NVAPI DRS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaProfile {
    pub name: String,
    pub predefined: bool,
    pub settings: i32,
    pub programs: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NvidiaSettingSource {
    Profile,
    Global,
    Base,
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaSettingValue {
    pub value: u32,
    pub source: NvidiaSettingSource,
    pub user_value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaAppSetting {
    pub target: NvidiaAppTarget,
    #[serde(default)]
    pub effective: Option<NvidiaSettingValue>,
}

impl NvidiaAppSetting {
    pub fn user_value(&self) -> Option<u32> {
        match &self.effective {
            Some(NvidiaSettingValue {
                value,
                source: NvidiaSettingSource::Profile,
                user_value: true,
            }) => Some(*value),
            _ => None,
        }
    }
}

/// Typed NVDRS setting value (`NVDRS_SETTING_TYPE`).
#[derive(Debug, Clone, PartialEq)]
pub enum NvidiaTypedValue {
    Dword(u32),
    Binary(Vec<u8>),
    AnsiText(String),
    AnsiBytes(Vec<u8>),
    WideText(String),
    Qword(u64),
    Float(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaStoredSetting {
    pub id: u32,
    pub name: String,
    pub value: NvidiaTypedValue,
    pub user_value: bool,
    pub shipped: Option<NvidiaTypedValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaProgram {
    pub name: String,
    #[serde(default)]
    pub predefined: bool,
    #[serde(default)]
    pub friendly_name: String,
    #[serde(default)]
    pub find_file: String,
    #[serde(default)]
    pub launcher: String,
    #[serde(default)]
    pub command_line: String,
    #[serde(default)]
    pub metro: bool,
    #[serde(default)]
    pub matches_command_line: bool,
}

impl NvidiaProgram {
    pub fn simple(&self) -> bool {
        self.find_file.is_empty()
            && self.launcher.is_empty()
            && self.command_line.is_empty()
            && !self.metro
            && !self.matches_command_line
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaBinding {
    pub profile_name: String,
    pub program: NvidiaProgram,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaSnapshotProfile {
    pub name: String,
    pub predefined: bool,
    pub programs: Vec<NvidiaProgram>,
    pub settings: Vec<NvidiaStoredSetting>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NvidiaLookup {
    Unlisted {
        program: String,
    },
    Established {
        program: String,
        bindings: Vec<NvidiaBinding>,
        profile: NvidiaSnapshotProfile,
    },
    Candidate {
        program: String,
        bindings: Vec<NvidiaBinding>,
        profile: NvidiaSnapshotProfile,
    },
    Ambiguous {
        program: String,
        bindings: Vec<NvidiaBinding>,
    },
}

impl NvidiaLookup {
    pub fn program(&self) -> &str {
        match self {
            Self::Unlisted { program }
            | Self::Established { program, .. }
            | Self::Candidate { program, .. }
            | Self::Ambiguous { program, .. } => program,
        }
    }

    pub fn bindings(&self) -> &[NvidiaBinding] {
        match self {
            Self::Unlisted { .. } => &[],
            Self::Established { bindings, .. }
            | Self::Candidate { bindings, .. }
            | Self::Ambiguous { bindings, .. } => bindings,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaSnapshot {
    pub driver_version: Option<String>,
    pub base: NvidiaSnapshotProfile,
    pub global: NvidiaSnapshotProfile,
    pub lookups: Vec<NvidiaLookup>,
    pub defaults: BTreeMap<u32, NvidiaTypedValue>,
    pub customized: Vec<NvidiaSnapshotProfile>,
}

pub trait NvidiaProfiles: Send + Sync {
    fn is_available(&self) -> bool;
    fn read_app(&self, app: &str, setting: u32) -> PlatformResult<NvidiaAppSetting>;
    #[allow(clippy::too_many_arguments)]
    fn update_app(
        &self,
        app: &str,
        setting: u32,
        target: &NvidiaAppTarget,
        expected: Option<u32>,
        value: Option<u32>,
        restoring: bool,
        before_write: &mut dyn FnMut() -> PlatformResult<()>,
    ) -> PlatformResult<()>;
    fn snapshot(
        &self,
        programs: &[String],
        settings: &[u32],
        customized: bool,
    ) -> PlatformResult<NvidiaSnapshot>;
}

/// Snapshot classification rules shared by all [`NvidiaProfiles`] implementations.
pub struct NvidiaProfileRead;

impl NvidiaProfileRead {
    /// Someone changed the profile: created it, set a value on it, or added a program to it.
    pub fn is_customized(profile: &NvidiaSnapshotProfile) -> bool {
        !profile.predefined
            || profile.settings.iter().any(|s| s.user_value)
            || profile.programs.iter().any(|p| !p.predefined)
    }

    /// True if `entry`'s executable file name (last path segment) matches `program` case-insensitively.
    pub fn binds(entry: &NvidiaProgram, program: &str) -> bool {
        let tail = match entry.name.rfind(['/', '\\']) {
            Some(idx) => &entry.name[idx + 1..],
            None => &entry.name,
        };
        tail.eq_ignore_ascii_case(program)
    }

    /// Resolves `bindings` into an [`NvidiaLookup`] matching `NvidiaProfileRead.Lookup` in C#.
    pub fn lookup<FProfile, FBare>(
        program: &str,
        bindings: Vec<NvidiaBinding>,
        profile_of: FProfile,
        bare_lookup: FBare,
    ) -> NvidiaLookup
    where
        FProfile: FnOnce(&NvidiaBinding) -> NvidiaSnapshotProfile,
        FBare: FnOnce() -> Option<NvidiaSnapshotProfile>,
    {
        if bindings.is_empty() {
            return NvidiaLookup::Unlisted {
                program: program.to_owned(),
            };
        }
        if bindings.len() == 1
            && bindings[0].program.name.eq_ignore_ascii_case(program)
            && bindings[0].program.simple()
        {
            let profile = profile_of(&bindings[0]);
            return NvidiaLookup::Established {
                program: program.to_owned(),
                bindings,
                profile,
            };
        }
        match bare_lookup() {
            Some(profile) => NvidiaLookup::Candidate {
                program: program.to_owned(),
                bindings,
                profile,
            },
            None => NvidiaLookup::Ambiguous {
                program: program.to_owned(),
                bindings,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaAppSafetyBinding {
    pub name: String,
    pub simple: bool,
    pub predefined: bool,
}

/// Safety certification for per-application NVIDIA profile writes (`NvidiaAppSafety` in `Abstractions.cs`).
pub struct NvidiaAppSafety;

impl NvidiaAppSafety {
    pub const BINDING_IDENTITY_VERSION: i32 = 1;
    pub const VALORANT_GAME: &'static str = "VALORANT-Win64-Shipping.exe";
    pub const VALORANT_STUB: &'static str = "VALORANT.exe";

    pub fn allowed_bindings(app: &str) -> Vec<&str> {
        if app.eq_ignore_ascii_case(Self::VALORANT_GAME) {
            vec![Self::VALORANT_GAME, Self::VALORANT_STUB]
        } else {
            vec![app]
        }
    }

    pub fn certify(
        app: &str,
        profile: &NvidiaProfile,
        bindings: &[NvidiaAppSafetyBinding],
        foreign_names: &BTreeSet<String>,
    ) -> PlatformResult<NvidiaAppTarget> {
        let allowed = Self::allowed_bindings(app);
        if profile.programs < 0 || bindings.len() != profile.programs as usize {
            return Err(Self::refuse(
                app,
                "the driver reported an incomplete application list",
            ));
        }
        if !bindings.iter().any(|b| b.name.eq_ignore_ascii_case(app)) {
            return Err(Self::refuse(
                app,
                "the requested executable could not be verified in the profile",
            ));
        }
        if bindings.iter().any(|b| !b.simple) {
            return Err(Self::refuse(
                app,
                "an executable binding is qualified or conditional",
            ));
        }
        if bindings
            .iter()
            .any(|b| !allowed.iter().any(|a| a.eq_ignore_ascii_case(&b.name)))
        {
            return Err(Self::refuse(
                app,
                "the profile is shared with another program",
            ));
        }

        let mut distinct = HashSet::with_capacity(bindings.len());
        let has_dup = bindings
            .iter()
            .any(|b| !distinct.insert(b.name.to_ascii_uppercase()));
        let has_foreign = bindings.iter().any(|b| {
            foreign_names
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&b.name))
        });
        if has_dup || has_foreign {
            return Err(Self::refuse(
                app,
                "more than one binding could match an executable in this profile",
            ));
        }

        let mut ordered: Vec<&NvidiaAppSafetyBinding> = bindings.iter().collect();
        ordered.sort_by(|a, b| {
            a.name
                .to_ascii_uppercase()
                .cmp(&b.name.to_ascii_uppercase())
        });
        let signature = ordered
            .into_iter()
            .map(|b| {
                format!(
                    "{}:{}",
                    b.name.to_uppercase(),
                    if b.predefined { '1' } else { '0' }
                )
            })
            .collect::<Vec<_>>()
            .join("|");

        Ok(NvidiaAppTarget {
            profile: profile.name.clone(),
            profile_predefined: profile.predefined,
            bindings: signature,
            version: Self::BINDING_IDENTITY_VERSION,
        })
    }

    pub fn refuse(app: &str, reason: &str) -> PlatformError {
        PlatformError::nvidia_profile_refused(format!(
            "NVIDIA profile for {app}: {reason}. Review Program Settings in NVIDIA Control Panel and try again."
        ))
    }

    pub fn needs_write(
        app: &str,
        current: &NvidiaAppSetting,
        target: &NvidiaAppTarget,
        expected: Option<u32>,
        value: Option<u32>,
        restoring: bool,
    ) -> PlatformResult<bool> {
        if &current.target != target {
            return Err(Self::refuse(
                app,
                &format!(
                    "the binding no longer matches the recorded profile \"{}\"",
                    target.profile
                ),
            ));
        }
        if restoring && current.user_value() == value {
            return Ok(false);
        }
        if current.user_value() != expected {
            return Err(Self::refuse(
                app,
                "the saved override no longer matches the recorded value",
            ));
        }
        Ok(current.user_value() != value)
    }
}

// ---------------------------------------------------------------------------
// 16. Displays & Shell
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveDisplay {
    pub id: String,
    pub device: String,
    pub name: String,
    #[serde(rename = "virtual")]
    pub r#virtual: bool,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub rates: Vec<u32>,
}

pub trait Displays: Send + Sync {
    fn list(&self) -> PlatformResult<Vec<ActiveDisplay>>;
    fn set_refresh_rate(&self, display: &ActiveDisplay, hz: u32) -> PlatformResult<()>;
}

pub trait Shell: Send + Sync {
    fn restart_explorer(&self) -> PlatformResult<ShellRestart>;
}

// ---------------------------------------------------------------------------
// 17. OtherAccount & PlatformContext
// ---------------------------------------------------------------------------

/// Zeroframe runs elevated as another account than the user signed in to its session
/// (`Zeroframe.Core/Engine/OtherAccount.cs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherAccount {
    pub runs_as: String,
    pub signed_in: String,
}

impl OtherAccount {
    pub fn new(runs_as: impl Into<String>, signed_in: impl Into<String>) -> Self {
        Self {
            runs_as: runs_as.into(),
            signed_in: signed_in.into(),
        }
    }

    pub fn message(&self) -> String {
        format!(
            "Zeroframe runs as {}, not {}: your own settings would change in the wrong account.",
            self.runs_as, self.signed_in
        )
    }

    pub fn with_new_accounts(&self) -> String {
        format!(
            "{} Its copies for new accounts are left out with it.",
            self.message()
        )
    }

    pub fn app_message(&self) -> String {
        format!(
            "Zeroframe runs as {}, not {}: the app would come back for {} only.",
            self.runs_as, self.signed_in, self.runs_as
        )
    }

    pub fn leaves_out_tweak(tweak: &Tweak) -> bool {
        tweak.scope == TweakScope::User
    }

    pub fn notice(&self) -> String {
        format!(
            "Zeroframe runs as {}, not {}, so your own settings are left out: they would change in {}'s profile. Machine settings apply as usual.",
            self.runs_as, self.signed_in, self.runs_as
        )
    }

    pub fn profile(&self) -> String {
        format!(
            "{}, the account Zeroframe runs as, not of {}",
            self.runs_as, self.signed_in
        )
    }

    pub fn game_settings_heading(&self, game: &str) -> String {
        format!("These are the {game} settings of {}.", self.profile())
    }

    pub fn as_signed_in(&self, command: &str) -> String {
        format!(
            "For {}'s, run {command} in a terminal that isn't elevated, as {}.",
            self.signed_in, self.signed_in
        )
    }

    pub fn find(
        process_sid: &str,
        process_name: &str,
        session_sid: Option<&str>,
        session_name: Option<&str>,
    ) -> Option<Self> {
        let session_sid = session_sid?;
        if process_sid.eq_ignore_ascii_case(session_sid) {
            None
        } else {
            Some(Self::new(process_name, session_name.unwrap_or(session_sid)))
        }
    }
}

/// Everything the engine can see and change on the machine (all 27 adapters from `Abstractions.cs`).
#[derive(Clone)]
pub struct PlatformContext {
    pub is_elevated: bool,
    pub facts: BTreeSet<String>,
    pub other_account: Option<OtherAccount>,
    pub registry: Arc<dyn Registry>,
    pub services: Arc<dyn Services>,
    pub tasks: Arc<dyn ScheduledTasks>,
    pub appx: Arc<dyn Appx>,
    pub features: Arc<dyn OptionalFeatures>,
    pub power: Arc<dyn Power>,
    pub net_adapters: Arc<dyn NetAdapters>,
    pub device_power: Arc<dyn DevicePower>,
    pub restore_points: Arc<dyn RestorePoints>,
    pub pointer: Arc<dyn Pointer>,
    pub qos: Arc<dyn QosPolicies>,
    pub memory_agent: Arc<dyn MemoryAgent>,
    pub ini: Arc<dyn IniFiles>,
    pub processes: Arc<dyn Processes>,
    pub nvidia: Arc<dyn NvidiaProfiles>,
    pub pci_devices: Arc<dyn PciDevices>,
    pub displays: Arc<dyn Displays>,
    pub firewall: Arc<dyn FirewallRules>,
    pub defender: Arc<dyn DefenderExclusions>,
    pub one_drive: Arc<dyn OneDriveSetup>,
    pub shell: Arc<dyn Shell>,
    pub drivers: Arc<dyn DeviceDrivers>,
    pub windows_update: Arc<dyn WindowsUpdate>,
    pub driver_catalog: Arc<dyn DriverCatalog>,
    pub management: Arc<dyn Management>,
    pub device_control: Arc<dyn DeviceControl>,
    pub backups: Arc<dyn RegistryBackups>,
}

// ---------------------------------------------------------------------------
// 18. ScanSources & DTOs (ScanModel.cs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootElement {
    #[serde(rename = "type")]
    pub element_type: u32,
    #[serde(default)]
    pub boolean: Option<bool>,
    #[serde(default)]
    pub integer: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TpmInfo {
    pub spec_version: String,
    pub enabled: bool,
    pub activated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverOwner {
    pub inf: String,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverInfo {
    pub name: String,
    pub display_name: String,
    pub file: String,
    pub file_exists: bool,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub running: bool,
    pub start: String,
    pub owners: Vec<DriverOwner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInfo {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub start: Option<ServiceStart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceFilter {
    pub device: String,
    pub service: String,
    pub upper: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkComponent {
    pub id: String,
    #[serde(default)]
    pub inf: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkBinding {
    pub component_id: String,
    pub display_name: String,
    pub kind: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterBindings {
    pub name: String,
    pub description: String,
    pub bindings: Vec<NetworkBinding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub name: String,
    pub device: String,
    pub connection: String,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: f64,
    pub max_refresh_hz: i32,
    #[serde(default)]
    pub native_width: i32,
    #[serde(default)]
    pub native_height: i32,
    #[serde(default)]
    pub primary: bool,
}

impl DisplayInfo {
    pub fn is_virtual(&self) -> bool {
        Self::is_virtual_connection(&self.connection)
    }

    pub fn is_virtual_connection(connection: &str) -> bool {
        matches!(connection, "Virtual" | "Indirect" | "Miracast")
    }
}

/// Read-only sources only the scanner needs (`IScanSources` in `ScanModel.cs`).
pub trait ScanSources: Send + Sync {
    fn system_mitigations(&self) -> PlatformResult<BTreeMap<String, String>>;
    fn tcp_auto_tuning(&self) -> PlatformResult<BTreeMap<String, String>>;
    fn boot_elements(&self, types: &[u32]) -> PlatformResult<Vec<BootElement>>;
    fn tpm(&self) -> PlatformResult<Option<TpmInfo>>;
    fn drivers(&self) -> PlatformResult<Vec<DriverInfo>>;
    fn services(&self) -> PlatformResult<Vec<ServiceInfo>>;
    fn windows_signed(&self, files: &[String]) -> PlatformResult<BTreeSet<String>>;
    fn input_filters(&self) -> PlatformResult<Vec<DeviceFilter>>;
    fn network_components(&self) -> PlatformResult<Vec<NetworkComponent>>;
    fn internet_adapter_bindings(&self) -> PlatformResult<Option<AdapterBindings>>;
    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>>;
    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>>;
    fn last_boot(&self) -> PlatformResult<UtcTime>;
    fn key_written(&self, path: &str) -> PlatformResult<Option<UtcTime>>;
}

// ---------------------------------------------------------------------------
// 19. ChecklistSources & DTOs (ChecklistModel.cs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareInfo {
    #[serde(default)]
    pub bios_version: Option<String>,
    #[serde(default)]
    pub bios_date: Option<DateOnly>,
    #[serde(default)]
    pub board_maker: Option<String>,
    #[serde(default)]
    pub board_product: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BootFirmware {
    Unknown,
    Bios,
    Uefi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryModule {
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessorInfo {
    pub name: String,
    pub cores: i32,
    pub logical_processors: i32,
    #[serde(default)]
    pub virtualization_enabled: Option<bool>,
    pub hypervisor_present: bool,
    pub virtual_machine: bool,
    #[serde(default)]
    pub virtualization_supported: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuPowerInfo {
    pub cpu: i32,
    pub idle_states: i32,
    pub cppc: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaDisplayInfo {
    pub vrr_possible: bool,
    pub vrr_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaDriverInfo {
    pub version: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledProgram {
    pub key: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkDuplex {
    Unknown,
    Half,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCounters {
    pub receive_errors: u64,
    pub send_errors: u64,
    pub received: u128,
    pub sent: u128,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkLink {
    pub name: String,
    pub description: String,
    pub medium: u32,
    pub hardware: bool,
    pub connected: bool,
    pub receive_bits_per_second: u64,
    pub transmit_bits_per_second: u64,
    pub duplex: LinkDuplex,
    #[serde(default)]
    pub counters: Option<LinkCounters>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedEvent {
    pub provider: String,
    pub id: i32,
    pub time: UtcTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistDisplay {
    pub device: String,
    #[serde(default)]
    pub name: Option<String>,
    pub connection: String,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
}

impl ChecklistDisplay {
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.device),
            None => self.device.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayRefreshRates {
    pub current_hz: u32,
    pub max_hz: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuMemory {
    pub name: String,
    pub dedicated_bytes: u64,
}

/// Read-only sources only the checklist needs (`IChecklistSources` in `ChecklistModel.cs`).
pub trait ChecklistSources: Send + Sync {
    fn firmware(&self) -> PlatformResult<FirmwareInfo>;
    fn boot_firmware(&self) -> PlatformResult<BootFirmware>;
    fn acpi_tables(&self) -> PlatformResult<BTreeSet<String>>;
    fn acpi_table(&self, signature: &str) -> PlatformResult<Option<Vec<u8>>>;
    fn tpm_version(&self) -> PlatformResult<Option<i32>>;
    fn memory(&self) -> PlatformResult<Vec<MemoryModule>>;
    fn processor(&self) -> PlatformResult<ProcessorInfo>;
    fn processor_power(&self) -> PlatformResult<Vec<CpuPowerInfo>>;
    fn displays(&self) -> PlatformResult<Vec<DisplayInfo>>;
    fn desktop_display(&self) -> PlatformResult<Option<ChecklistDisplay>>;
    fn display_refresh(&self, device: &str) -> PlatformResult<Option<DisplayRefreshRates>>;
    fn graphics_adapters(&self) -> PlatformResult<Vec<GpuMemory>>;
    fn nvidia_display(&self, device: &str) -> PlatformResult<Option<NvidiaDisplayInfo>>;
    fn nvidia_driver(&self) -> PlatformResult<Option<NvidiaDriverInfo>>;
    fn programs(&self) -> PlatformResult<Vec<InstalledProgram>>;
    fn default_route(&self) -> PlatformResult<Option<NetworkLink>>;
    fn system_events(
        &self,
        provider: &str,
        ids: &[i32],
        within: Duration,
    ) -> PlatformResult<Vec<LoggedEvent>>;
}

// ---------------------------------------------------------------------------
// 20. Session Platform (BootInfo, ConsoleUser, ProcessEvents)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsBuild {
    pub current_build: i32,
    pub ubr: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessEvent {
    pub name: String,
    pub pid: u32,
    pub session_id: u32,
    pub at: UtcTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningProcess {
    pub name: String,
    pub pid: u32,
}

pub trait BootInfo: Send + Sync {
    fn last_boot_up_time(&self) -> PlatformResult<UtcTime>;
    fn build(&self) -> PlatformResult<OsBuild>;
    fn fast_startup_enabled(&self) -> PlatformResult<bool>;
}

pub trait ConsoleUser: Send + Sync {
    fn console_session_id(&self) -> PlatformResult<Option<u32>>;
    fn user_sid(&self, session_id: u32) -> PlatformResult<Option<String>>;
    fn signed_in_sessions(&self) -> PlatformResult<Vec<u32>>;
}

pub trait ProcessEvents: Send + Sync {
    fn watch(&self, exes: &[String]) -> PlatformResult<()>;
    fn unwatch(&self) -> PlatformResult<()>;
    fn snapshot(&self, exes: &BTreeSet<String>) -> PlatformResult<Vec<RunningProcess>>;
}

#[derive(Clone)]
pub struct SessionPlatform {
    pub processes: Arc<dyn ProcessEvents>,
    pub boot: Arc<dyn BootInfo>,
    pub console: Arc<dyn ConsoleUser>,
}

// ---------------------------------------------------------------------------
// 21. SystemReader (WindowsSystemInfo.cs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsInfo {
    pub caption: String,
    #[serde(default)]
    pub display_version: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    #[serde(default)]
    pub driver: Option<String>,
    pub instance_id: String,
}

/// Read-only OS/hardware summary reader for Overview / System Info (`WindowsSystemInfo.cs`).
pub trait SystemReader: Send + Sync {
    fn os_info(&self) -> PlatformResult<OsInfo>;
    fn gpus(&self) -> PlatformResult<Vec<GpuInfo>>;
    fn memory_integrity_running(&self) -> PlatformResult<Option<bool>>;
    fn machine_name(&self) -> String;
    fn current_user(&self) -> String;
    fn current_user_sid(&self) -> Option<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_export_paths_enforce_root_and_reject_escapes() {
        let root = Path::new(r"C:\ProgramData\Zeroframe\drivers");
        let ok = DriverExportPaths::exported_inf_in(
            root,
            r"C:\ProgramData\Zeroframe\drivers\amd-psp-123\amdpsp.inf",
        )
        .unwrap();
        assert_eq!(
            ok,
            PathBuf::from(r"C:\ProgramData\Zeroframe\drivers\amd-psp-123\amdpsp.inf")
        );
        assert_eq!(
            DriverExportPaths::export_folder_in(
                root,
                r"C:\ProgramData\Zeroframe\drivers\amd-psp-123\sub\amdpsp.inf"
            )
            .unwrap(),
            PathBuf::from(r"C:\ProgramData\Zeroframe\drivers\amd-psp-123")
        );

        // Reject INF directly under root, path traversal, wildcards, and ADS.
        assert!(
            DriverExportPaths::exported_inf_in(
                root,
                r"C:\ProgramData\Zeroframe\drivers\amdpsp.inf"
            )
            .is_err()
        );
        assert!(
            DriverExportPaths::under_export_root_in(
                root,
                r"C:\ProgramData\Zeroframe\drivers\..\evil.inf"
            )
            .is_err()
        );
        assert!(
            DriverExportPaths::under_export_root_in(
                root,
                r"C:\ProgramData\Zeroframe\drivers\sub\a*.inf"
            )
            .is_err()
        );
        assert!(
            DriverExportPaths::under_export_root_in(
                root,
                r"C:\ProgramData\Zeroframe\drivers\sub\a.inf:stream"
            )
            .is_err()
        );
    }

    #[test]
    fn nvidia_app_safety_certifies_valorant_pair_and_rejects_foreign() {
        let profile = NvidiaProfile {
            name: "Valorant".to_string(),
            predefined: true,
            settings: 4,
            programs: 2,
        };
        let bindings = vec![
            NvidiaAppSafetyBinding {
                name: "VALORANT-Win64-Shipping.exe".to_string(),
                simple: true,
                predefined: true,
            },
            NvidiaAppSafetyBinding {
                name: "valorant.exe".to_string(),
                simple: true,
                predefined: false,
            },
        ];
        let target = NvidiaAppSafety::certify(
            "VALORANT-Win64-Shipping.exe",
            &profile,
            &bindings,
            &BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(target.version, NvidiaAppSafety::BINDING_IDENTITY_VERSION);
        assert_eq!(
            target.bindings,
            "VALORANT-WIN64-SHIPPING.EXE:1|VALORANT.EXE:0"
        );

        let mut foreign = BTreeSet::new();
        foreign.insert("VALORANT.EXE".to_string());
        assert!(matches!(
            NvidiaAppSafety::certify("VALORANT-Win64-Shipping.exe", &profile, &bindings, &foreign),
            Err(PlatformError::NvidiaProfileRefused(_))
        ));
    }

    #[test]
    fn windows_update_info_classifies_hresults() {
        assert!(WindowsUpdateInfo::unavailable(WindowsUpdateInfo::NO_CONNECTION).is_some());
        assert!(matches!(
            WindowsUpdateInfo::describe(WindowsUpdateInfo::SERVICE_DISABLED, "search"),
            PlatformError::WindowsUpdateUnavailable {
                code: WindowsUpdateInfo::SERVICE_DISABLED,
                ..
            }
        ));
        assert!(matches!(
            WindowsUpdateInfo::describe(WindowsUpdateInfo::ACCESS_DENIED, "install it"),
            PlatformError::PermissionDenied(_)
        ));
    }
}
