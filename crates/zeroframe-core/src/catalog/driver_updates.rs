//! Allowlisted security driver updates and pinned Microsoft Update Catalog packages.
//! Faithful Rust port of `Zeroframe.Core/Catalog/DriverUpdates.cs`.

use crate::model::{DriverRestart, DriverUndo, Guid, Operation};
use std::collections::HashSet;
use std::sync::OnceLock;

/// A driver package in Microsoft's Update Catalog, pinned to its exact bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPackage {
    pub url: String,
    pub bytes: i64,
    pub sha256: String,
    pub inf: String,
    pub version: String,
    pub files: Vec<String>,
}

/// A published security flaw a driver fixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityFix {
    pub cve: String,
    pub bulletin: String,
}

/// A driver Zeroframe may install from Windows Update, or Microsoft's Update Catalog where it pins one, for one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedDriver {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub hardware_id: String,
    pub class_name: String,
    pub class_guid: Guid,
    pub providers: Vec<String>,
    pub inf_names: Vec<String>,
    pub min_version: String,
    pub floor_note: Option<String>,
    pub expected: String,
    pub download: String,
    pub undo: DriverUndo,
    pub keep_reason: Option<String>,
    pub restart: DriverRestart,
    pub recheck: Vec<String>,
    pub catalog: Vec<CatalogPackage>,
    pub fixes: Option<SecurityFix>,
}

/// The drivers Zeroframe installs, each a fix of a published security flaw for one device,
/// or a released entry kept only so undo can roll it back (`realtek-lan`).
pub struct DriverUpdates;

impl DriverUpdates {
    pub const AMD_PSP: &'static str = "amd-psp";

    /// The only host Zeroframe downloads a driver from.
    pub const CATALOG_HOST: &'static str = "catalog.s.download.windowsupdate.com";

    /// The SecurityDevices setup class, which the TPM shares with the PSP: entries name PCI devices only.
    pub const SECURITY_DEVICES: Guid = Guid::parse_const("d94ee5d8-d189-4994-83d2-f68d7d41b0e6");

    pub const NET: Guid = Guid::parse_const("4d36e972-e325-11ce-bfc1-08002be10318");

    /// Exact publisher required for pinned cabs/CATs and newly verified Windows Update packages' applicable CATs.
    pub const SIGNER: &'static str = "Microsoft Windows Hardware Compatibility Publisher";

    /// Thumbprint of Microsoft Root Certificate Authority 2010 (compared case-insensitively).
    pub const MICROSOFT_ROOT: &'static str = "3B1EFD3A66EA28B16697394703A72CA340A05BD5";

    /// All allowlisted driver entries (including undo-only legacy entries).
    pub fn all() -> &'static [AllowedDriver] {
        static ALL: OnceLock<Vec<AllowedDriver>> = OnceLock::new();
        ALL.get_or_init(|| {
            vec![
                AllowedDriver {
                    id: Self::AMD_PSP.to_owned(),
                    name: "AMD PSP driver".to_owned(),
                    publisher: "AMD".to_owned(),
                    hardware_id: r"PCI\VEN_1022&DEV_1486".to_owned(),
                    class_name: "SecurityDevices".to_owned(),
                    class_guid: Self::SECURITY_DEVICES,
                    providers: vec!["Advanced Micro Devices Inc.".to_owned()],
                    inf_names: vec!["amdpsp.inf".to_owned()],
                    min_version: "5.17.0.0".to_owned(),
                    floor_note: Some("Versions before 5.17.0.0 have CVE-2021-26333.".to_owned()),
                    expected: "5.46.0.0 (Update Catalog, checked 2026-10-29)".to_owned(),
                    download: "about 338 KB".to_owned(),
                    undo: DriverUndo::Keep,
                    keep_reason: Some("it fixes CVE-2021-26333".to_owned()),
                    restart: DriverRestart::Required,
                    recheck: Vec::new(),
                    fixes: Some(SecurityFix {
                        cve: "CVE-2021-26333".to_owned(),
                        bulletin: "https://www.amd.com/en/resources/product-security/bulletin/amd-sb-1009.html"
                            .to_owned(),
                    }),
                    catalog: vec![CatalogPackage {
                        url: format!(
                            "https://{}/d/msdownload/update/driver/drvs/2026/08/1d96362b-41fb-4e1e-b903-1858d88fd26e_37966601d1760f34d3429e5aab117a396bf99c6b.cab",
                            Self::CATALOG_HOST
                        ),
                        bytes: 346_961,
                        sha256: "5AC17715A3298CB41976C3D05FB6D543EA63FA99C5E08844E664998C8EED822D"
                            .to_owned(),
                        inf: "amdpsp.inf".to_owned(),
                        version: "5.46.0.0".to_owned(),
                        files: vec![
                            "amdpsp.cat".to_owned(),
                            "amdpsp.inf".to_owned(),
                            "amdpsp.sys".to_owned(),
                            "amdtee_api32.dll".to_owned(),
                            "amdtee_api64.dll".to_owned(),
                        ],
                    }],
                },
                // Shipped in 3290a9d for its fixes, but it names no published flaw: no tweak may install it
                // (install_problem). It stays, with its pin, so undo takes back the driver an earlier version installed.
                AllowedDriver {
                    id: "realtek-lan".to_owned(),
                    name: "Realtek Ethernet driver".to_owned(),
                    publisher: "Realtek".to_owned(),
                    hardware_id: r"PCI\VEN_10EC&DEV_8168".to_owned(),
                    class_name: "Net".to_owned(),
                    class_guid: Self::NET,
                    providers: vec!["Realtek".to_owned()],
                    inf_names: vec!["rt640x64.inf".to_owned()],
                    min_version: "10.79.50.1003".to_owned(),
                    floor_note: None,
                    expected: "10.79.50.1003 (Update Catalog, checked 2026-10-29)".to_owned(),
                    download: "about 584 KB".to_owned(),
                    undo: DriverUndo::RollBack,
                    keep_reason: None,
                    restart: DriverRestart::IfWindowsAsks,
                    recheck: vec![
                        "network.realtek-green-ethernet-off".to_owned(),
                        "network.eee-off".to_owned(),
                        "network.interrupt-moderation-off".to_owned(),
                        "power.device-power-saving".to_owned(),
                    ],
                    fixes: None,
                    catalog: vec![CatalogPackage {
                        url: format!(
                            "https://{}/d/msdownload/update/driver/drvs/2026/01/16270d4d-ca9d-4fb6-a0f4-e4354f3f98bb_63e362b5d90631a42779ff2986cd9e92eb2dc96f.cab",
                            Self::CATALOG_HOST
                        ),
                        bytes: 598_115,
                        sha256: "E6CB34F14FF3365036F2AD2E1D26BB03A986A00D41C868D3A78853230E7DBD6F"
                            .to_owned(),
                        inf: "rt640x64.inf".to_owned(),
                        version: "10.79.50.1003".to_owned(),
                        files: vec![
                            "rt640x64.cat".to_owned(),
                            "rt640x64.inf".to_owned(),
                            "rt640x64.sys".to_owned(),
                        ],
                    }],
                },
            ]
        })
    }

    pub fn find(id: &str) -> Option<&'static AllowedDriver> {
        Self::all().iter().find(|d| d.id == id)
    }

    /// Lower-case ASCII letters and digits only: `"Advanced Micro Devices, Inc."` and
    /// `"Advanced Micro Devices Inc."` are one provider.
    pub fn normalize(provider: &str) -> String {
        provider
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    }

    /// Whether `provider` matches one of `driver.providers` after [`Self::normalize`].
    pub fn lists(driver: &AllowedDriver, provider: Option<&str>) -> bool {
        let Some(provider) = provider else {
            return false;
        };
        let norm = Self::normalize(provider);
        driver.providers.iter().any(|p| Self::normalize(p) == norm)
    }

    /// Whether `hardware_id` matches `driver.hardware_id` exactly or followed by `&...`.
    pub fn covers(driver: &AllowedDriver, hardware_id: &str) -> bool {
        if hardware_id.eq_ignore_ascii_case(&driver.hardware_id) {
            return true;
        }
        let prefix = format!("{}&", driver.hardware_id);
        hardware_id.len() >= prefix.len()
            && hardware_id[..prefix.len()].eq_ignore_ascii_case(&prefix)
    }

    /// Why Zeroframe won't make a `DriverUpdate` operation, or `None` when allowed.
    pub fn problem_op(op: &Operation) -> Option<String> {
        match op {
            Operation::DriverUpdate {
                driver,
                requires_closed,
            } => Self::problem(driver, requires_closed),
            _ => None,
        }
    }

    /// Why Zeroframe won't make a `DriverUpdate` operation, or `None` when allowed.
    pub fn problem(driver_id: &str, requires_closed: &[String]) -> Option<String> {
        let Some(driver) = Self::find(driver_id) else {
            return Some(format!(
                "Driver update {driver_id} isn't on Zeroframe's list."
            ));
        };
        if let Some(device) = Self::device_problem(driver) {
            return Some(device);
        }
        if let Some(bad) = requires_closed.iter().find(|name| !is_process_name(name)) {
            return Some(format!(
                "\"{bad}\" isn't a process name: no path, wildcard or .exe."
            ));
        }
        Self::catalog_problem(driver)
    }

    /// Why `driver`'s device isn't one Zeroframe updates: must be a bare `PCI\VEN_xxxx&DEV_xxxx`
    /// of the `SecurityDevices` or `Net` class.
    pub fn device_problem(driver: &AllowedDriver) -> Option<String> {
        if !is_pci_device(&driver.hardware_id)
            || (driver.class_guid != Self::SECURITY_DEVICES && driver.class_guid != Self::NET)
        {
            Some(
                "Zeroframe updates only the security and network drivers it lists, never storage, firmware, the TPM or the BIOS."
                    .to_owned(),
            )
        } else {
            None
        }
    }

    /// Why no tweak may install `driver`, or `None` when one may: must name a CVE and https bulletin link.
    pub fn install_problem(driver: &AllowedDriver) -> Option<String> {
        match &driver.fixes {
            Some(fix) if is_cve_id(&fix.cve) && is_https_link(&fix.bulletin) => None,
            _ => Some(format!(
                "Zeroframe installs only drivers that fix a published security flaw: driver {}'s entry names no CVE and security bulletin.",
                driver.id
            )),
        }
    }

    /// Why `driver`'s Update Catalog pins can't be installed from, or `None` when valid.
    pub fn catalog_problem(driver: &AllowedDriver) -> Option<String> {
        let min_version = parse_dotnet_version(&driver.min_version);
        let mut last: Option<(i32, i32, i32, i32)> = None;
        for pin in &driver.catalog {
            let version = parse_dotnet_version(&pin.version);
            let has_dup_file = {
                let mut seen = HashSet::with_capacity(pin.files.len());
                pin.files
                    .iter()
                    .any(|f| !seen.insert(f.to_ascii_lowercase()))
            };
            let has_cat = pin
                .files
                .iter()
                .any(|f| f.len() >= 4 && f[f.len() - 4..].eq_ignore_ascii_case(".cat"));
            let inf_in_driver = driver
                .inf_names
                .iter()
                .any(|i| i.eq_ignore_ascii_case(&pin.inf));
            let inf_in_files = pin.files.iter().any(|f| f.eq_ignore_ascii_case(&pin.inf));

            let problem: Option<String> = if !Self::is_catalog_url(&pin.url) {
                Some(format!(
                    "{} isn't an https link on {}",
                    pin.url,
                    Self::CATALOG_HOST
                ))
            } else if pin.bytes <= 0 {
                Some("it has no size".to_owned())
            } else if !is_sha256_upper(&pin.sha256) {
                Some("its SHA-256 isn't 64 upper-case hex digits".to_owned())
            } else if pin.files.is_empty() || pin.files.iter().any(|f| !is_file_name(f)) {
                Some("it lists a file that isn't a plain file name".to_owned())
            } else if has_dup_file {
                Some("it lists a file twice".to_owned())
            } else if !has_cat {
                Some("it has no catalog (.cat) file".to_owned())
            } else if !inf_in_driver || !inf_in_files {
                Some(format!(
                    "{} isn't one of the entry's INF names in the cab",
                    pin.inf
                ))
            } else if version.is_none() || min_version.is_none() || version < min_version {
                Some(format!(
                    "its version {} isn't {} or newer",
                    pin.version, driver.min_version
                ))
            } else if let (Some(prev), Some(curr)) = (last, version)
                && curr <= prev
            {
                Some("it isn't newer than the pin before it".to_owned())
            } else {
                None
            };

            if let Some(problem) = problem {
                return Some(format!(
                    "Driver {}'s Update Catalog package can't be installed: {problem}.",
                    driver.id
                ));
            }
            last = version;
        }
        None
    }

    /// An https link to [`Self::CATALOG_HOST`] on its default port, with no userinfo, query or fragment,
    /// whose path ends with `.cab`.
    pub fn is_catalog_url(url: &str) -> bool {
        if url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
            return false;
        }
        let Some(rest) = strip_prefix_ignore_ascii_case(url, "https://") else {
            return false;
        };
        if rest.contains(['?', '#', '\\']) {
            return false;
        }
        let Some(slash) = rest.find('/') else {
            return false;
        };
        let authority = &rest[..slash];
        let path = &rest[slash..];
        if authority.contains('@') {
            return false;
        }
        let host = match authority.split_once(':') {
            Some((h, port)) => {
                if port != "443" {
                    return false;
                }
                h
            }
            None => authority,
        };
        if !host.eq_ignore_ascii_case(Self::CATALOG_HOST) {
            return false;
        }
        path.len() >= 5 && path[path.len() - 4..].eq_ignore_ascii_case(".cab")
    }
}

pub const SIGNER: &str = DriverUpdates::SIGNER;
pub const MICROSOFT_ROOT: &str = DriverUpdates::MICROSOFT_ROOT;

pub fn all() -> &'static [AllowedDriver] {
    DriverUpdates::all()
}

pub fn find(id: &str) -> Option<&'static AllowedDriver> {
    DriverUpdates::find(id)
}

pub fn install_problem(driver: &AllowedDriver) -> Option<String> {
    DriverUpdates::install_problem(driver)
}

pub fn catalog_problem(driver: &AllowedDriver) -> Option<String> {
    DriverUpdates::catalog_problem(driver)
}

/// Parses a .NET `System.Version` string (`major.minor[.build[.revision]]`) into a comparable 4-tuple
/// with `-1` for omitted optional components, matching `System.Version.TryParse`.
pub fn parse_dotnet_version(s: &str) -> Option<(i32, i32, i32, i32)> {
    let parts: Vec<&str> = s.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let mut nums = [-1i32; 4];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n = part.parse::<i32>().ok()?;
        if n < 0 {
            return None;
        }
        nums[i] = n;
    }
    Some((nums[0], nums[1], nums[2], nums[3]))
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_https_link(url: &str) -> bool {
    if url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return false;
    }
    let Some(rest) = strip_prefix_ignore_ascii_case(url, "https://") else {
        return false;
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    !rest[..host_end].is_empty()
}

fn is_pci_device(s: &str) -> bool {
    let b = s.as_bytes();
    // Exact pattern: ^PCI\\VEN_[0-9A-F]{4}&DEV_[0-9A-F]{4}\z (21 bytes)
    b.len() == 21
        && &b[0..8] == b"PCI\\VEN_"
        && b[8..12].iter().all(is_upper_hex)
        && &b[12..17] == b"&DEV_"
        && b[17..21].iter().all(is_upper_hex)
}

fn is_sha256_upper(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 64 && b.iter().all(is_upper_hex)
}

fn is_cve_id(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("CVE-") else {
        return false;
    };
    let Some((year, num)) = rest.split_once('-') else {
        return false;
    };
    year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && num.len() >= 4
        && num.bytes().all(|b| b.is_ascii_digit())
}

fn is_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['*', '?', ':', '/', '\\'])
        && !name.trim_matches('.').is_empty()
}

fn is_process_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains(['\\', '/', ':', '*', '?'])
        && !(name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe"))
}

fn is_upper_hex(b: &u8) -> bool {
    b.is_ascii_digit() || (b'A'..=b'F').contains(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_drivers_match_catalog_and_install_rules() {
        assert_eq!(all().len(), 2);

        let psp = find(DriverUpdates::AMD_PSP).unwrap();
        assert_eq!(DriverUpdates::device_problem(psp), None);
        assert_eq!(install_problem(psp), None);
        assert_eq!(catalog_problem(psp), None);
        assert_eq!(psp.undo, DriverUndo::Keep);
        assert_eq!(psp.restart, DriverRestart::Required);

        let lan = find("realtek-lan").unwrap();
        assert_eq!(DriverUpdates::device_problem(lan), None);
        assert!(install_problem(lan).is_some());
        assert_eq!(catalog_problem(lan), None);
        assert_eq!(lan.undo, DriverUndo::RollBack);
        assert_eq!(lan.restart, DriverRestart::IfWindowsAsks);
    }

    #[test]
    fn provider_normalization_and_hardware_id_matching() {
        let psp = find(DriverUpdates::AMD_PSP).unwrap();
        assert!(DriverUpdates::lists(
            psp,
            Some("Advanced Micro Devices, Inc.")
        ));
        assert!(!DriverUpdates::lists(psp, Some("Other Vendor")));
        assert!(DriverUpdates::covers(psp, r"PCI\VEN_1022&DEV_1486"));
        assert!(DriverUpdates::covers(
            psp,
            r"pci\ven_1022&dev_1486&SUBSYS_12345678"
        ));
        assert!(!DriverUpdates::covers(psp, r"PCI\VEN_1022&DEV_14860"));
    }

    #[test]
    fn catalog_url_and_version_validation() {
        assert!(DriverUpdates::is_catalog_url(
            "https://catalog.s.download.windowsupdate.com/d/pkg.cab"
        ));
        assert!(!DriverUpdates::is_catalog_url(
            "http://catalog.s.download.windowsupdate.com/d/pkg.cab"
        ));
        assert!(!DriverUpdates::is_catalog_url(
            "https://catalog.s.download.windowsupdate.com:8443/d/pkg.cab"
        ));
        assert!(!DriverUpdates::is_catalog_url(
            "https://user@catalog.s.download.windowsupdate.com/d/pkg.cab"
        ));
        assert!(!DriverUpdates::is_catalog_url(
            "https://catalog.s.download.windowsupdate.com/d/pkg.cab?x=1"
        ));
        assert!(!DriverUpdates::is_catalog_url(
            "https://catalog.s.download.windowsupdate.com/d/pkg.exe"
        ));
        assert_eq!(
            parse_dotnet_version("10.079.50.1003"),
            parse_dotnet_version("10.79.50.1003")
        );
    }
}
