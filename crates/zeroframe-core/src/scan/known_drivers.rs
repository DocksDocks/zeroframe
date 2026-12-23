//! Drivers with a documented problem, matched by file name.
//! Faithful Rust port of `Zeroframe.Core/Scan/KnownDrivers.cs`.

use crate::model::Source;
use crate::platform::DriverInfo;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::sync::OnceLock;

/// Documented problem category for a known kernel driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverProblem {
    /// Riot lists it as not meeting Vanguard's security requirements. Game policy: stays in core.
    BlocksVanguard,
    /// Any program can use it to reach hardware or kernel memory, in every version.
    Vulnerable,
    /// Vulnerable up to a fixed release that the file version can't tell apart, so it's only reported.
    VulnerableInOldVersions,
}

/// 2-to-4 component version matching .NET `System.Version` comparison semantics
/// (absent build/revision components compare as `-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DriverVersion {
    pub major: u32,
    pub minor: u32,
    pub build: Option<u32>,
    pub revision: Option<u32>,
}

impl DriverVersion {
    pub const fn new(major: u32, minor: u32) -> Self {
        Self {
            major,
            minor,
            build: None,
            revision: None,
        }
    }

    /// Parses `"major.minor[.build[.revision]]"` like .NET `Version.TryParse`.
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.split('.');
        let major = parse_component(parts.next()?)?;
        let minor = parse_component(parts.next()?)?;
        let build = match parts.next() {
            Some(p) => Some(parse_component(p)?),
            None => None,
        };
        let revision = match parts.next() {
            Some(p) => Some(parse_component(p)?),
            None => None,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            build,
            revision,
        })
    }

    fn cmp_opt(a: Option<u32>, b: Option<u32>) -> Ordering {
        match (a, b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) => x.cmp(&y),
        }
    }
}

impl Ord for DriverVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| Self::cmp_opt(self.build, other.build))
            .then_with(|| Self::cmp_opt(self.revision, other.revision))
    }
}

impl PartialOrd for DriverVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_component(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v = part.parse::<i32>().ok()?;
    u32::try_from(v).ok()
}

/// A driver with a documented problem, matched by `.sys` file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDriver {
    /// Driver file names it ships as.
    pub files: Vec<String>,
    pub what: String,
    pub problem: DriverProblem,
    pub issue: String,
    /// What to do. `{service}` and `{file}` are filled in from the driver found.
    pub fix: String,
    pub sources: Vec<Source>,
    /// File version from which the problem is gone; `None` when every version has it.
    pub fixed_in: Option<DriverVersion>,
}

impl KnownDriver {
    pub fn applies_to(&self, driver: &DriverInfo) -> bool {
        let Some(fixed_in) = self.fixed_in else {
            return true;
        };
        match driver.version.as_deref().and_then(DriverVersion::parse) {
            Some(version) => version < fixed_in,
            None => true,
        }
    }

    pub fn fix_for(&self, driver: &DriverInfo) -> String {
        self.fix
            .replace("{service}", &driver.name)
            .replace("{file}", &driver.file)
    }
}

/// Extracts the file name component from a Windows or POSIX path (like `Path.GetFileName`).
pub(crate) fn file_name(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(idx) => &path[idx + 1..],
        None => path,
    }
}

/// Registry of drivers with documented problems.
pub struct KnownDrivers;

impl KnownDrivers {
    const RIOT_ISSUE: &'static str = "Riot lists it as not meeting Vanguard's security requirements (VAN: Incompatible OEM driver).";

    const LEFTOVER_REMOVAL: &'static str = " If no app needs it any more, remove it in an admin terminal: sc.exe delete {service}, restart, then delete {file}.";

    pub fn all() -> &'static [KnownDriver] {
        static ALL: OnceLock<Vec<KnownDriver>> = OnceLock::new();
        ALL.get_or_init(|| {
            let riot_oem = Source {
                label: "Riot: VAN: Incompatible OEM Driver".to_string(),
                url: "https://support.riotgames.com/riot/performance/van-incompatible-oem-driver"
                    .to_string(),
            };
            let gigabyte_advisory = Source {
                label: "GIGABYTE: Control Center kernel driver advisory (Sep 2026)".to_string(),
                url: "https://www.gigabyte.com/security/security-advisory/2454".to_string(),
            };
            let winring0_news = Source {
                label: "Neowin: Windows flags WinRing0 in monitoring and fan control apps"
                    .to_string(),
                url: "https://www.neowin.net/news/windows-1110-is-flagging-winring0-on-your-pc-monitoring-fan-control-apps-heres-why/"
                    .to_string(),
            };
            let winring0_fan_control = Source {
                label: "Fan Control: Defender flags WinRing0 (HackTool:Win32/Winring0)".to_string(),
                url: "https://github.com/Rem0o/FanControl.Releases/discussions/3017".to_string(),
            };
            let rtcore_any_user = Source {
                label: "CVE-2019-16098: RTCore64.sys in MSI Afterburner 4.6.2".to_string(),
                url: "https://www.cve.org/CVERecord?id=CVE-2019-16098".to_string(),
            };
            let rtcore_acl_bypass = Source {
                label: "CVE-2024-3745: RTCore64.sys in MSI Afterburner 4.6.6 beta 3".to_string(),
                url: "https://www.cve.org/CVERecord?id=CVE-2024-3745".to_string(),
            };

            vec![
                KnownDriver {
                    files: vec!["iastorvd.sys".to_string()],
                    what: "Intel VMD / Rapid Storage Technology storage driver".to_string(),
                    problem: DriverProblem::BlocksVanguard,
                    issue: Self::RIOT_ISSUE.to_string(),
                    fix: "Install Intel's current RST/VMD driver (linked in Riot's article), then restart."
                        .to_string(),
                    sources: vec![riot_oem.clone()],
                    fixed_in: None,
                },
                KnownDriver {
                    files: vec!["secnvme.sys".to_string(), "solidnvm.sys".to_string()],
                    what: "third-party NVMe storage driver".to_string(),
                    problem: DriverProblem::BlocksVanguard,
                    issue: Self::RIOT_ISSUE.to_string(),
                    fix: "Device Manager > Storage controllers > the NVMe controller > Properties > Driver > Update driver > Browse my computer > Let me pick: choose NVM Express Controller, then restart. Provider should then read Microsoft Corporation."
                        .to_string(),
                    sources: vec![riot_oem.clone()],
                    fixed_in: None,
                },
                KnownDriver {
                    files: vec!["asstahci64.sys".to_string()],
                    what: "third-party SATA AHCI driver".to_string(),
                    problem: DriverProblem::BlocksVanguard,
                    issue: Self::RIOT_ISSUE.to_string(),
                    fix: "Device Manager > IDE ATA/ATAPI controllers > the SATA controller > Properties > Driver > Update driver > Browse my computer > Let me pick: choose Standard SATA AHCI Controller, then restart. Provider should then read Microsoft Corporation."
                        .to_string(),
                    sources: vec![riot_oem.clone()],
                    fixed_in: None,
                },
                KnownDriver {
                    files: vec!["mtkwl6ex.sys".to_string()],
                    what: "MediaTek RZ616 Wi-Fi 6E driver before 3.5".to_string(),
                    problem: DriverProblem::BlocksVanguard,
                    issue: "Riot says Vanguard needs version 3.5 or later; older ones may also make the PC unstable."
                        .to_string(),
                    fix: "Settings > Windows Update > Advanced options > Optional updates: install the newest Wi-Fi driver, then restart."
                        .to_string(),
                    sources: vec![riot_oem],
                    fixed_in: Some(DriverVersion::new(3, 5)),
                },
                KnownDriver {
                    files: vec!["WinRing0x64.sys".to_string(), "WinRing0.sys".to_string()],
                    what: "WinRing0 hardware access driver (fan control and monitoring apps)"
                        .to_string(),
                    problem: DriverProblem::Vulnerable,
                    issue: "Lets any program read and write hardware and kernel memory; Microsoft Defender flags it as HackTool:Win32/Winring0."
                        .to_string(),
                    fix: format!(
                        "Update the app that installed it to a version without WinRing0, or uninstall it.{}",
                        Self::LEFTOVER_REMOVAL
                    ),
                    sources: vec![winring0_news, winring0_fan_control],
                    fixed_in: None,
                },
                KnownDriver {
                    files: vec!["RTCore64.sys".to_string(), "RTCore32.sys".to_string()],
                    what: "RTCore hardware access driver (MSI Afterburner)".to_string(),
                    problem: DriverProblem::Vulnerable,
                    issue: "Lets programs read and write kernel memory, I/O ports and CPU registers; in some Afterburner versions any signed-in user could (CVE-2019-16098, CVE-2024-3745)."
                        .to_string(),
                    fix: format!(
                        "Uninstall MSI Afterburner if you don't use it (in a terminal: winget uninstall --id Guru3D.Afterburner --exact), or keep it on its newest release.{}",
                        Self::LEFTOVER_REMOVAL
                    ),
                    sources: vec![rtcore_any_user, rtcore_acl_bypass],
                    fixed_in: None,
                },
                KnownDriver {
                    files: vec!["gdrv3.sys".to_string(), "GVCIDrv64.sys".to_string()],
                    what: "GIGABYTE Control Center hardware driver".to_string(),
                    problem: DriverProblem::VulnerableInOldVersions,
                    issue: "GIGABYTE's September 2026 advisory: in Control Center 26.03.31.01 and earlier, any signed-in user can use it to map physical memory and take over the PC."
                        .to_string(),
                    fix: format!(
                        "Update GIGABYTE Control Center to 26.08.28.01 or later (GBT_VGA 26.08.24.01 for graphics card tools).{}",
                        Self::LEFTOVER_REMOVAL
                    ),
                    sources: vec![gigabyte_advisory],
                    fixed_in: None,
                },
            ]
        })
    }

    pub fn find(driver: &DriverInfo) -> Option<&'static KnownDriver> {
        let name = file_name(&driver.file);
        Self::all()
            .iter()
            .find(|k| k.files.iter().any(|f| f.eq_ignore_ascii_case(name)) && k.applies_to(driver))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_driver(file: &str, version: Option<&str>) -> DriverInfo {
        DriverInfo {
            name: "svc".to_string(),
            display_name: "Svc".to_string(),
            file: file.to_string(),
            file_exists: true,
            company: None,
            version: version.map(str::to_string),
            running: true,
            start: "Manual".to_string(),
            owners: vec![],
        }
    }

    #[test]
    fn matches_mtkwl6ex_below_3_5_only() {
        let old = sample_driver(
            r"C:\Windows\System32\drivers\mtkwl6ex.sys",
            Some("3.4.0.100"),
        );
        assert_eq!(
            KnownDrivers::find(&old).map(|k| k.problem),
            Some(DriverProblem::BlocksVanguard)
        );

        let missing_ver = sample_driver(r"C:\Windows\System32\drivers\mtkwl6ex.sys", None);
        assert!(KnownDrivers::find(&missing_ver).is_some());

        let exact = sample_driver(r"C:\Windows\System32\drivers\mtkwl6ex.sys", Some("3.5"));
        assert!(KnownDrivers::find(&exact).is_none());

        let newer = sample_driver(r"C:\Windows\System32\drivers\mtkwl6ex.sys", Some("3.5.0.0"));
        assert!(KnownDrivers::find(&newer).is_none());
    }

    #[test]
    fn formats_fix_placeholders() {
        let drv = sample_driver(r"C:\Program Files\App\WinRing0x64.sys", Some("1.2.0.5"));
        let known = KnownDrivers::find(&drv).expect("should find WinRing0");
        assert_eq!(known.problem, DriverProblem::Vulnerable);
        let text = known.fix_for(&drv);
        assert!(text.contains("sc.exe delete svc"));
        assert!(text.contains(r"C:\Program Files\App\WinRing0x64.sys"));
    }
}
