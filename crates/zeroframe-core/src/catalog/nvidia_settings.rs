//! Allowlisted NVIDIA driver settings (NVAPI DRS) with IDs, defaults, and named values from `NvApiDriverSettings.h`.
//! Faithful Rust port of `Zeroframe.Core/Catalog/NvidiaSettings.cs`.

use crate::model::{NvidiaReplacedValue, Operation};
use crate::platform::NvidiaAppSafety;

/// One named value of an NVIDIA driver setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvidiaValue {
    /// The value's name in NVIDIA's header, without the setting prefix.
    pub name: &'static str,
    pub value: u32,
    /// What the NVIDIA Control Panel calls it.
    pub label: &'static str,
}

/// An allowlisted NVIDIA driver setting that Zeroframe may read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvidiaSetting {
    pub name: &'static str,
    pub id: u32,
    pub label: &'static str,
    /// The driver's value when no profile sets one.
    pub default: u32,
    pub values: &'static [NvidiaValue],
    /// Settings that take a number accept `0..=max` as well as the named values.
    pub max: Option<u32>,
}

impl NvidiaSetting {
    /// Formats a raw DWORD value using its Control Panel label, decimal number (when numeric), or `0xXXXXXXXX`.
    pub fn show(&self, value: u32) -> String {
        if let Some(v) = self.values.iter().find(|v| v.value == value) {
            return v.label.to_owned();
        }
        match self.max {
            None => format!("0x{value:08X}"),
            Some(_) => value.to_string(),
        }
    }

    /// Returns the header value name (e.g. `"PASSIVE"`), if `value` is a named value of this setting.
    pub fn value_name(&self, value: u32) -> Option<&'static str> {
        self.values
            .iter()
            .find(|v| v.value == value)
            .map(|v| v.name)
    }

    /// Parses a named value (exact case) or an unsigned integer in `0..=max` (ASCII digits only).
    pub fn parse(&self, value: &str) -> Option<u32> {
        if let Some(v) = self.values.iter().find(|v| v.name == value) {
            return Some(v.value);
        }
        let max = self.max?;
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            let number = value.parse::<u32>().ok()?;
            if number <= max {
                return Some(number);
            }
        }
        None
    }
}

const PREFERRED_PSTATE_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "ADAPTIVE",
        value: 0,
        label: "Adaptive",
    },
    NvidiaValue {
        name: "PREFER_MAX",
        value: 1,
        label: "Prefer maximum performance",
    },
    NvidiaValue {
        name: "DRIVER_CONTROLLED",
        value: 2,
        label: "Driver controlled",
    },
    NvidiaValue {
        name: "PREFER_CONSISTENT_PERFORMANCE",
        value: 3,
        label: "Prefer consistent performance",
    },
    NvidiaValue {
        name: "PREFER_MIN",
        value: 4,
        label: "Prefer minimum power",
    },
    NvidiaValue {
        name: "OPTIMAL_POWER",
        value: 5,
        label: "Optimal power",
    },
];

const PRERENDERLIMIT_VALUES: &[NvidiaValue] = &[NvidiaValue {
    name: "APP_CONTROLLED",
    value: 0,
    label: "Use the 3D application setting",
}];

const VSYNCMODE_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "PASSIVE",
        value: 0x6092_5292,
        label: "Use the application setting",
    },
    NvidiaValue {
        name: "FORCEOFF",
        value: 0x0841_6747,
        label: "Off",
    },
    NvidiaValue {
        name: "FORCEON",
        value: 0x4781_4940,
        label: "On",
    },
    NvidiaValue {
        name: "VIRTUAL",
        value: 0x1888_8888,
        label: "Fast",
    },
];

const QUALITY_ENHANCEMENTS_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "HIGHQUALITY",
        value: 0xFFFF_FFF6,
        label: "High quality",
    },
    NvidiaValue {
        name: "QUALITY",
        value: 0,
        label: "Quality",
    },
    NvidiaValue {
        name: "PERFORMANCE",
        value: 0x0A,
        label: "Performance",
    },
    NvidiaValue {
        name: "HIGHPERFORMANCE",
        value: 0x14,
        label: "High performance",
    },
];

const ANSEL_ENABLE_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "OFF",
        value: 0,
        label: "Off",
    },
    NvidiaValue {
        name: "ON",
        value: 1,
        label: "On",
    },
];

const OGL_THREAD_CONTROL_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "DEFAULT",
        value: 0,
        label: "Auto",
    },
    NvidiaValue {
        name: "ENABLE",
        value: 1,
        label: "On",
    },
    NvidiaValue {
        name: "DISABLE",
        value: 2,
        label: "Off",
    },
];

const PS_SHADERDISKCACHE_MAX_SIZE_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "DEFAULT",
        value: 0x4000,
        label: "16 GB",
    },
    NvidiaValue {
        name: "MAX",
        value: 0xFFFF_FFFF,
        label: "Unlimited",
    },
];

const PS_SHADERDISKCACHE_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "OFF",
        value: 0,
        label: "Off",
    },
    NvidiaValue {
        name: "ON",
        value: 1,
        label: "On",
    },
];

/// The NVIDIA driver settings the catalog uses, and those earlier versions wrote.
/// Undo looks journal entries up here, so none is ever removed.
/// Never add a setting that changes what a player can see, such as LOD bias or digital vibrance.
pub struct NvidiaSettings;

impl NvidiaSettings {
    pub const PREFERRED_PSTATE: NvidiaSetting = NvidiaSetting {
        name: "PREFERRED_PSTATE",
        id: 0x1057_EB71,
        label: "Power management mode",
        default: 5,
        values: PREFERRED_PSTATE_VALUES,
        max: None,
    };

    /// The NVIDIA app's Low Latency Mode "On" is 1; "Ultra" needs settings the public header doesn't have.
    pub const PRERENDERLIMIT: NvidiaSetting = NvidiaSetting {
        name: "PRERENDERLIMIT",
        id: 0x007B_A09E,
        label: "Maximum pre-rendered frames",
        default: 0,
        values: PRERENDERLIMIT_VALUES,
        max: Some(0xFF),
    };

    /// Only the modes NVIDIA's Control Panel help names (`VIRTUAL` being Fast).
    pub const VSYNCMODE: NvidiaSetting = NvidiaSetting {
        name: "VSYNCMODE",
        id: 0x00A8_79CF,
        label: "Vertical Sync",
        default: 0x6092_5292,
        values: VSYNCMODE_VALUES,
        max: None,
    };

    pub const QUALITY_ENHANCEMENTS: NvidiaSetting = NvidiaSetting {
        name: "QUALITY_ENHANCEMENTS",
        id: 0x00CE_2691,
        label: "Texture filtering - Quality",
        default: 0,
        values: QUALITY_ENHANCEMENTS_VALUES,
        max: None,
    };

    pub const ANSEL_ENABLE: NvidiaSetting = NvidiaSetting {
        name: "ANSEL_ENABLE",
        id: 0x1075_D972,
        label: "Enable Ansel",
        default: 1,
        values: ANSEL_ENABLE_VALUES,
        max: None,
    };

    pub const OGL_THREAD_CONTROL: NvidiaSetting = NvidiaSetting {
        name: "OGL_THREAD_CONTROL",
        id: 0x20C1_221E,
        label: "Threaded optimization",
        default: 0,
        values: OGL_THREAD_CONTROL_VALUES,
        max: None,
    };

    /// In MB; Profile Inspector lists `0x4000` as 16 GB.
    pub const PS_SHADERDISKCACHE_MAX_SIZE: NvidiaSetting = NvidiaSetting {
        name: "PS_SHADERDISKCACHE_MAX_SIZE",
        id: 0x00AC_8497,
        label: "Shader disk cache maximum size",
        default: 0x4000,
        values: PS_SHADERDISKCACHE_MAX_SIZE_VALUES,
        max: None,
    };

    /// `NvidiaAudit` finds a user value of Off, and the fix of `zeroframe scan` sets it back to On
    /// in the profile of one game (`replaces`). No catalog tweak sets it.
    pub const PS_SHADERDISKCACHE: NvidiaSetting = NvidiaSetting {
        name: "PS_SHADERDISKCACHE",
        id: 0x0019_8FFF,
        label: "Shader Cache",
        default: 1,
        values: PS_SHADERDISKCACHE_VALUES,
        max: None,
    };

    pub const ALL: &'static [NvidiaSetting] = &[
        Self::PREFERRED_PSTATE,
        Self::PRERENDERLIMIT,
        Self::VSYNCMODE,
        Self::QUALITY_ENHANCEMENTS,
        Self::ANSEL_ENABLE,
        Self::OGL_THREAD_CONTROL,
        Self::PS_SHADERDISKCACHE_MAX_SIZE,
        Self::PS_SHADERDISKCACHE,
    ];

    pub fn all() -> &'static [NvidiaSetting] {
        Self::ALL
    }

    pub fn find(name: &str) -> Option<&'static NvidiaSetting> {
        Self::ALL.iter().find(|s| s.name == name)
    }

    pub fn find_by_id(id: u32) -> Option<&'static NvidiaSetting> {
        Self::ALL.iter().find(|s| s.id == id)
    }

    /// Formats a raw DWORD value for a known setting by setting name, or returns `None` if the setting isn't listed.
    pub fn value_name(setting: &str, value: u32) -> Option<String> {
        Self::find(setting).map(|s| s.show(value))
    }

    /// Why an `Operation::NvidiaSetting` names no known setting/value or has an invalid app/replaces target.
    pub fn problem_op(op: &Operation) -> Option<String> {
        match op {
            Operation::NvidiaSetting {
                app,
                setting,
                value,
                also_done,
                replaces,
            } => Self::problem(app.as_deref(), setting, value, also_done, replaces.as_ref()),
            _ => None,
        }
    }

    /// Why the fields of an NVIDIA setting operation are invalid, or `None` when allowed.
    pub fn problem(
        app: Option<&str>,
        setting_name: &str,
        value: &str,
        also_done: &[String],
        replaces: Option<&NvidiaReplacedValue>,
    ) -> Option<String> {
        let Some(setting) = Self::find(setting_name) else {
            return Some(format!(
                "NVIDIA setting {setting_name} isn't on Zeroframe's list."
            ));
        };
        let Some(parsed_value) = setting.parse(value) else {
            return Some(format!(
                "{value} isn't a value of NVIDIA setting {setting_name}."
            ));
        };
        if let Some(other) = also_done.iter().find(|v| setting.parse(v).is_none()) {
            return Some(format!(
                "{other} isn't a value of NVIDIA setting {setting_name}."
            ));
        }
        if let Some(exe) = app
            && !is_exe_name(exe)
        {
            return Some(format!(
                "{exe}: NVIDIA program profiles are matched by an .exe file name."
            ));
        }
        if let Some(replaced) = replaces {
            return replaced_problem(app, setting, parsed_value, replaced);
        }
        None
    }

    /// Resolves and validates an NVIDIA setting operation's setting and target DWORD value.
    pub fn resolve(
        app: Option<&str>,
        setting_name: &str,
        value: &str,
        also_done: &[String],
        replaces: Option<&NvidiaReplacedValue>,
    ) -> Result<(&'static NvidiaSetting, u32), String> {
        if let Some(problem) = Self::problem(app, setting_name, value, also_done, replaces) {
            return Err(problem);
        }
        let setting = Self::find(setting_name).expect("validated setting exists");
        let parsed = setting.parse(value).expect("validated value parses");
        Ok((setting, parsed))
    }
}

fn replaced_problem(
    app: Option<&str>,
    setting: &NvidiaSetting,
    target_value: u32,
    replaced: &NvidiaReplacedValue,
) -> Option<String> {
    let Some(exe) = app else {
        return Some(format!(
            "NVIDIA setting {}: only a value in a program profile can be replaced.",
            setting.name
        ));
    };
    let Some(replaced_val) = setting.parse(&replaced.value) else {
        return Some(format!(
            "{} is not a value of NVIDIA setting {}.",
            replaced.value, setting.name
        ));
    };
    if replaced_val == target_value {
        return Some(format!(
            "NVIDIA setting {}: the operation replaces {} with the same value.",
            setting.name, replaced.value
        ));
    }
    if replaced.target.version != NvidiaAppSafety::BINDING_IDENTITY_VERSION
        || replaced.target.profile.trim().is_empty()
        || replaced.target.bindings.trim().is_empty()
    {
        return Some(format!(
            "{exe}: the NVIDIA profile in which a value is replaced has no verified identity."
        ));
    }
    None
}

fn is_exe_name(app: &str) -> bool {
    app.len() > 4
        && app[app.len() - 4..].eq_ignore_ascii_case(".exe")
        && !app.contains(['\\', '/', ':'])
}

pub fn find(name: &str) -> Option<&'static NvidiaSetting> {
    NvidiaSettings::find(name)
}

pub fn find_by_id(id: u32) -> Option<&'static NvidiaSetting> {
    NvidiaSettings::find_by_id(id)
}

pub fn problem(
    app: Option<&str>,
    setting: &str,
    value: &str,
    also_done: &[String],
    replaces: Option<&NvidiaReplacedValue>,
) -> Option<String> {
    NvidiaSettings::problem(app, setting, value, also_done, replaces)
}

pub fn value_name(setting: &str, value: u32) -> Option<String> {
    NvidiaSettings::value_name(setting, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NvidiaAppTarget;

    #[test]
    fn contains_exact_eight_settings() {
        assert_eq!(NvidiaSettings::ALL.len(), 8);
        assert_eq!(find("PREFERRED_PSTATE").unwrap().id, 0x1057_EB71);
        assert_eq!(find("PRERENDERLIMIT").unwrap().id, 0x007B_A09E);
        assert_eq!(find("VSYNCMODE").unwrap().id, 0x00A8_79CF);
        assert_eq!(find("QUALITY_ENHANCEMENTS").unwrap().id, 0x00CE_2691);
        assert_eq!(find("ANSEL_ENABLE").unwrap().id, 0x1075_D972);
        assert_eq!(find("OGL_THREAD_CONTROL").unwrap().id, 0x20C1_221E);
        assert_eq!(find("PS_SHADERDISKCACHE_MAX_SIZE").unwrap().id, 0x00AC_8497);
        assert_eq!(find("PS_SHADERDISKCACHE").unwrap().id, 0x0019_8FFF);
        assert_eq!(find_by_id(0x00A8_79CF).unwrap().name, "VSYNCMODE");
        assert!(find("LODBIASADJUST").is_none());
    }

    #[test]
    fn parse_and_show_match_csharp() {
        let prerender = find("PRERENDERLIMIT").unwrap();
        assert_eq!(prerender.parse("APP_CONTROLLED"), Some(0));
        assert_eq!(prerender.parse("1"), Some(1));
        assert_eq!(prerender.parse("255"), Some(255));
        assert_eq!(prerender.parse("256"), None);
        assert_eq!(prerender.parse("+1"), None);
        assert_eq!(prerender.parse(" 1 "), None);
        assert_eq!(prerender.show(0), "Use the 3D application setting");
        assert_eq!(prerender.show(1), "1");

        let vsync = find("VSYNCMODE").unwrap();
        assert_eq!(vsync.show(0x0841_6747), "Off");
        assert_eq!(vsync.show(0x1234_5678), "0x12345678");
        assert_eq!(
            value_name("VSYNCMODE", 0x6092_5292).as_deref(),
            Some("Use the application setting")
        );
    }

    #[test]
    fn validates_exe_name_and_replaces_identity() {
        assert!(
            problem(
                Some(r"C:\Games\valorant.exe"),
                "VSYNCMODE",
                "PASSIVE",
                &[],
                None
            )
            .is_some()
        );
        assert_eq!(
            problem(
                Some("VALORANT-Win64-Shipping.exe"),
                "VSYNCMODE",
                "PASSIVE",
                &["FORCEOFF".into(), "VIRTUAL".into()],
                None
            ),
            None
        );

        let good_replaces = NvidiaReplacedValue {
            target: NvidiaAppTarget {
                profile: "Valorant".into(),
                profile_predefined: true,
                bindings: "VALORANT-WIN64-SHIPPING.EXE:1".into(),
                version: NvidiaAppSafety::BINDING_IDENTITY_VERSION,
            },
            value: "OFF".into(),
        };
        assert_eq!(
            problem(
                Some("VALORANT-Win64-Shipping.exe"),
                "PS_SHADERDISKCACHE",
                "ON",
                &[],
                Some(&good_replaces)
            ),
            None
        );

        let same_value = NvidiaReplacedValue {
            value: "ON".into(),
            ..good_replaces.clone()
        };
        assert!(
            problem(
                Some("VALORANT-Win64-Shipping.exe"),
                "PS_SHADERDISKCACHE",
                "ON",
                &[],
                Some(&same_value)
            )
            .unwrap()
            .contains("same value")
        );

        let unverified = NvidiaReplacedValue {
            target: NvidiaAppTarget {
                version: 0,
                ..good_replaces.target
            },
            value: "OFF".into(),
        };
        assert!(
            problem(
                Some("VALORANT-Win64-Shipping.exe"),
                "PS_SHADERDISKCACHE",
                "ON",
                &[],
                Some(&unverified)
            )
            .unwrap()
            .contains("no verified identity")
        );
    }
}
