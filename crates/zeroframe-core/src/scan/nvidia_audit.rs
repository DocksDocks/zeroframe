//! NVIDIA driver settings auditor and shader cache problem detector.
//! Faithful Rust port of `Zeroframe.Core/Scan/NvidiaAudit.cs`.

use crate::catalog::{Facts, NvidiaSetting, NvidiaSettings, NvidiaValue};
use crate::engine::{OpEval, TweakEngine};
use crate::games::GameModules;
use crate::model::{OpStatus, Operation, ServiceStart, Source, Tweak, hex_encode_upper};
use crate::platform::{
    NvidiaLookup, NvidiaProfiles, NvidiaSettingSource, NvidiaSettingValue, NvidiaSnapshot,
    NvidiaSnapshotProfile, NvidiaStoredSetting, NvidiaTypedValue, PlatformResult, ServiceInfo,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::OnceLock;

/// A supported game and the executable to which the driver applies a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaGameProgram {
    pub id: String,
    pub name: String,
    pub program: String,
}

/// A value that someone set in a profile, as the report shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaUserValue {
    pub id: u32,
    pub setting: String,
    pub value: String,
}

/// A profile and the values that someone set in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaProfileValues {
    pub name: String,
    pub candidate: bool,
    pub values: Vec<NvidiaUserValue>,
}

/// The value of one setting that the driver applies to a game, and the profile that supplies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaEffectiveValue {
    pub value: String,
    pub source: NvidiaSettingSource,
    pub profile: Option<String>,
    pub user_value: bool,
}

/// What a Zeroframe tweak can do on this PC for a key setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NvidiaTweakState {
    Pending,
    Done,
    CannotRun,
}

/// A Zeroframe tweak that sets a key setting for a game, and its state on this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaTweakLine {
    pub tweak: Tweak,
    pub sets: String,
    pub state: NvidiaTweakState,
    pub step: Option<String>,
    pub reason: Option<String>,
}

impl NvidiaTweakLine {
    pub const fn state_text(&self) -> &'static str {
        match self.state {
            NvidiaTweakState::Pending => "pending",
            NvidiaTweakState::Done => "counts the current value as done",
            NvidiaTweakState::CannotRun => "cannot run here",
        }
    }
}

/// A setting that matters in a competitive game, as the driver applies it to one game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaKeySetting {
    pub id: u32,
    pub setting: String,
    pub effective: Option<NvidiaEffectiveValue>,
    pub links: Vec<Source>,
    pub tweaks: Vec<NvidiaTweakLine>,
}

/// A supported game: the profile that the driver applies to it, and its key settings.
#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaGame {
    pub game: NvidiaGameProgram,
    pub lookup: NvidiaLookup,
    pub profile: Option<NvidiaProfileValues>,
    pub key_settings: Vec<NvidiaKeySetting>,
}

/// An NVIDIA service that this account can see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaService {
    pub name: String,
    pub display_name: String,
    pub start: String,
}

/// What NVIDIA's text ties to stutter in a shader cache value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NvidiaCacheFault {
    Off,
    NoSize,
    SmallSize,
}

/// A shader cache value that someone set in a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaCacheValue {
    pub id: u32,
    pub value: NvidiaTypedValue,
    pub default: Option<NvidiaTypedValue>,
    pub fault: Option<NvidiaCacheFault>,
}

impl NvidiaCacheValue {
    pub fn setting(&self) -> String {
        NvidiaAudit::setting_name(self.id)
    }

    pub fn value_text(&self) -> String {
        NvidiaAudit::show(self.id, &self.value)
    }

    pub fn default_text(&self) -> Option<String> {
        self.default.as_ref().map(|d| NvidiaAudit::show(self.id, d))
    }

    /// A size limit above 0 that has no driver default to compare with.
    pub fn uncompared(&self) -> bool {
        self.id == NvidiaAudit::CACHE_SIZE_ID
            && matches!(self.value, NvidiaTypedValue::Dword(size) if size > 0 && size != NvidiaAudit::CACHE_SIZE_UNLIMITED)
            && !matches!(self.default, Some(NvidiaTypedValue::Dword(_)))
    }

    /// Why the value can cause stutter, in Zeroframe's words; `None` for a value without a problem.
    pub const fn why(&self) -> Option<&'static str> {
        match self.fault {
            Some(NvidiaCacheFault::Off) => Some(
                "Shader Cache is off. When the driver uses this value, it compiles the shaders of a game again each time that the game runs. The NVIDIA Control Panel help says that shader compilation often causes stutter.",
            ),
            Some(NvidiaCacheFault::NoSize) => Some(
                "The size limit of the shader cache is 0, which NVIDIA Profile Inspector shows as Off. When the driver uses this value, the cache cannot keep compiled shaders, and the driver compiles them again each time that a game runs. The NVIDIA Control Panel help says that shader compilation often causes stutter.",
            ),
            Some(NvidiaCacheFault::SmallSize) => Some(
                "The size limit of the shader cache is below the driver default. This is a risk only when the cache is full: then the driver can remove shaders that a game still uses, and the game can stutter, as the NVIDIA Control Panel help says.",
            ),
            None => None,
        }
    }
}

/// Where a driver profile is in the chain of the supported games.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NvidiaProfileRole {
    Global,
    Base,
    Game,
}

/// The shader cache values that someone set in one driver profile that the supported games use.
#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaCacheProfile {
    pub finding_id: String,
    pub role: NvidiaProfileRole,
    pub profile: String,
    pub games: Vec<NvidiaGameProgram>,
    pub values: Vec<NvidiaCacheValue>,
}

impl NvidiaCacheProfile {
    /// The values that NVIDIA's text ties to stutter.
    pub fn problems(&self) -> Vec<&NvidiaCacheValue> {
        self.values.iter().filter(|v| v.fault.is_some()).collect()
    }

    /// For a game profile, notes that NVIDIA does not document whether the driver reads a per-game value.
    pub const fn statement(&self) -> Option<&'static str> {
        match self.role {
            NvidiaProfileRole::Game => Some(NvidiaAudit::PER_GAME_STATEMENT),
            NvidiaProfileRole::Global | NvidiaProfileRole::Base => None,
        }
    }
}

/// What `zeroframe nvidia` shows.
#[derive(Debug, Clone, PartialEq)]
pub struct NvidiaReport {
    pub driver_version: Option<String>,
    pub gsync: String,
    pub services: Vec<NvidiaService>,
    pub global: NvidiaProfileValues,
    pub base: Option<NvidiaProfileValues>,
    pub games: Vec<NvidiaGame>,
    pub others: Vec<NvidiaProfileValues>,
    pub problems: Vec<NvidiaCacheProfile>,
}

// Extra read-only NVIDIA settings (never written by Zeroframe).
const MAX_FRAME_RATE_VALUES: &[NvidiaValue] = &[NvidiaValue {
    name: "DISABLED",
    value: 0,
    label: "Off",
}];
const MAX_FRAME_RATE: NvidiaSetting = NvidiaSetting {
    name: "FRL_FPS",
    id: 0x1083_5002,
    label: "Max Frame Rate",
    default: 0,
    values: MAX_FRAME_RATE_VALUES,
    max: Some(0x3FF),
};

const SILK_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "OFF",
        value: 4,
        label: "Off",
    },
    NvidiaValue {
        name: "LOW",
        value: 0,
        label: "Low",
    },
    NvidiaValue {
        name: "MEDIUM",
        value: 1,
        label: "Medium",
    },
    NvidiaValue {
        name: "HIGH",
        value: 2,
        label: "High",
    },
    NvidiaValue {
        name: "ULTRA",
        value: 3,
        label: "Ultra",
    },
];
const SILK: NvidiaSetting = NvidiaSetting {
    name: "SILK",
    id: 0x0098_7251,
    label: "SILK Smoothness",
    default: 0,
    values: SILK_VALUES,
    max: None,
};

const VSYNC_EXTENDED_VALUES: &[NvidiaValue] = &[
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
    NvidiaValue {
        name: "FLIPINTERVAL2",
        value: 0x3261_0244,
        label: "Flip interval 2",
    },
    NvidiaValue {
        name: "FLIPINTERVAL3",
        value: 0x7127_1021,
        label: "Flip interval 3",
    },
    NvidiaValue {
        name: "FLIPINTERVAL4",
        value: 0x1324_5256,
        label: "Flip interval 4",
    },
];

const LOD_BIAS_ADJUST: NvidiaSetting = NvidiaSetting {
    name: "LODBIASADJUST",
    id: 0x0073_8E8F,
    label: "Texture filtering - LOD Bias",
    default: 0,
    values: &[],
    max: None,
};

const AUTO_LOD_VALUES: &[NvidiaValue] = &[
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
const AUTO_LOD_BIAS_ADJUST: NvidiaSetting = NvidiaSetting {
    name: "AUTO_LODBIASADJUST",
    id: 0x0063_8E8F,
    label: "Texture filtering - Driver Controlled LOD Bias",
    default: 1,
    values: AUTO_LOD_VALUES,
    max: None,
};

const NEG_LOD_VALUES: &[NvidiaValue] = &[
    NvidiaValue {
        name: "OFF",
        value: 0,
        label: "Allow",
    },
    NvidiaValue {
        name: "ON",
        value: 1,
        label: "Clamp",
    },
];
const NO_NEG_LOD_BIAS: NvidiaSetting = NvidiaSetting {
    name: "PS_TEXFILTER_NO_NEG_LODBIAS",
    id: 0x0019_BB68,
    label: "Texture filtering - Negative LOD bias",
    default: 0,
    values: NEG_LOD_VALUES,
    max: None,
};

struct KeyDef {
    setting: NvidiaSetting,
    guidance: Vec<Source>,
}

struct ChainLink<'a> {
    profile: &'a NvidiaSnapshotProfile,
    source: NvidiaSettingSource,
}

/// Reads and analyzes NVIDIA driver profiles without mutating anything.
pub struct NvidiaAudit;

impl NvidiaAudit {
    pub const PER_GAME_STATEMENT: &'static str =
        "NVIDIA does not document whether the driver reads a per-game shader cache value.";

    const FINDING_PREFIX: &'static str = "nvidia-shader-cache-";
    pub(crate) const CACHE_ID: u32 = NvidiaSettings::PS_SHADERDISKCACHE.id;
    pub(crate) const CACHE_SIZE_ID: u32 = NvidiaSettings::PS_SHADERDISKCACHE_MAX_SIZE.id;
    pub(crate) const CACHE_OFF: u32 = 0;
    pub(crate) const CACHE_SIZE_UNLIMITED: u32 = 0xFFFF_FFFF;

    pub fn control_panel_help() -> Source {
        Source {
            label: "NVIDIA Control Panel help: Manage 3D settings".to_string(),
            url: "https://www.nvidia.com/content/Control-Panel-Help/vLatest/en-us/mergedProjects/nv3d/Manage_3D_Settings_(reference).htm".to_string(),
        }
    }

    /// Supported games with their game-session executables, in `GameModules::all()` order.
    pub fn games() -> &'static [NvidiaGameProgram] {
        static GAMES: OnceLock<Vec<NvidiaGameProgram>> = OnceLock::new();
        GAMES.get_or_init(|| {
            GameModules::all()
                .iter()
                .filter_map(|m| {
                    let session = m.session()?;
                    Some(NvidiaGameProgram {
                        id: m.id().to_string(),
                        name: m.name().to_string(),
                        program: session.exe.clone(),
                    })
                })
                .collect()
        })
    }

    fn key_defs() -> &'static [KeyDef] {
        static KEYS: OnceLock<Vec<KeyDef>> = OnceLock::new();
        KEYS.get_or_init(|| {
            let latency_guide = Source {
                label: "NVIDIA: System latency optimization guide".to_string(),
                url: "https://www.nvidia.com/en-us/geforce/guides/system-latency-optimization-guide/".to_string(),
            };
            let low_latency_launch = Source {
                label: "NVIDIA: Gamescom 2019 Game Ready driver (Low Latency Mode at its launch)".to_string(),
                url: "https://www.nvidia.com/en-gb/geforce/news/gamescom-2019-game-ready-driver".to_string(),
            };
            let ultra_low_latency = Source {
                label: "NVIDIA: Game Ready driver 551.23 (Ultra Low Latency Mode in DirectX 12 games)".to_string(),
                url: "https://www.nvidia.com/en-us/geforce/news/geforce-rtx-4070-ti-super-rtx-video-hdr-game-ready-driver/".to_string(),
            };
            let prefer_maximum = Source {
                label: "NVIDIA: Reflex low latency platform (Prefer Maximum Performance)".to_string(),
                url: "https://www.nvidia.com/en-us/geforce/news/reflex-low-latency-platform/#prefer-maximum-performance".to_string(),
            };
            let power_issue = Source {
                label: "NVIDIA: 610.88 release notes (open issue 6007998)".to_string(),
                url: "https://us.download.nvidia.com/Windows/610.88/610.88-win11-win10-release-notes.pdf".to_string(),
            };
            let frame_rate_limit = Source {
                label: "NVIDIA: CES 2020 Game Ready driver (Max Frame Rate)".to_string(),
                url: "https://www.nvidia.com/en-us/geforce/news/nvidia-geforce-ces-2020-game-ready-driver/#frame-rate-limiter".to_string(),
            };
            vec![
                KeyDef {
                    setting: NvidiaSettings::VSYNCMODE,
                    guidance: vec![latency_guide],
                },
                KeyDef {
                    setting: NvidiaSettings::PRERENDERLIMIT,
                    guidance: vec![low_latency_launch, ultra_low_latency],
                },
                KeyDef {
                    setting: NvidiaSettings::PREFERRED_PSTATE,
                    guidance: vec![prefer_maximum, power_issue],
                },
                KeyDef {
                    setting: MAX_FRAME_RATE,
                    guidance: vec![frame_rate_limit],
                },
                KeyDef {
                    setting: SILK,
                    guidance: vec![],
                },
                KeyDef {
                    setting: NvidiaSettings::PS_SHADERDISKCACHE,
                    guidance: vec![],
                },
                KeyDef {
                    setting: NvidiaSettings::PS_SHADERDISKCACHE_MAX_SIZE,
                    guidance: vec![],
                },
            ]
        })
    }

    fn named_settings() -> &'static HashMap<u32, NvidiaSetting> {
        static NAMED: OnceLock<HashMap<u32, NvidiaSetting>> = OnceLock::new();
        NAMED.get_or_init(|| {
            let mut map = HashMap::new();
            for &s in NvidiaSettings::ALL {
                if s.id == NvidiaSettings::VSYNCMODE.id {
                    map.insert(
                        s.id,
                        NvidiaSetting {
                            values: VSYNC_EXTENDED_VALUES,
                            ..s
                        },
                    );
                } else {
                    map.insert(s.id, s);
                }
            }
            map.insert(MAX_FRAME_RATE.id, MAX_FRAME_RATE);
            map.insert(SILK.id, SILK);
            map.insert(LOD_BIAS_ADJUST.id, LOD_BIAS_ADJUST);
            map.insert(AUTO_LOD_BIAS_ADJUST.id, AUTO_LOD_BIAS_ADJUST);
            map.insert(NO_NEG_LOD_BIAS.id, NO_NEG_LOD_BIAS);
            map
        })
    }

    /// Reads the driver settings database in one session and changes nothing.
    pub fn read(nvidia: &dyn NvidiaProfiles, customized: bool) -> PlatformResult<NvidiaSnapshot> {
        let programs: Vec<String> = Self::games().iter().map(|g| g.program.clone()).collect();
        let settings: Vec<u32> = Self::key_defs().iter().map(|k| k.setting.id).collect();
        nvidia.snapshot(&programs, &settings, customized)
    }

    /// Builds the full `zeroframe nvidia` report from a snapshot.
    pub fn report(
        snapshot: &NvidiaSnapshot,
        facts: &BTreeSet<String>,
        services: &[ServiceInfo],
        tweaks: &[Tweak],
        evaluate: &mut dyn FnMut(&Operation) -> OpEval,
    ) -> NvidiaReport {
        let games: Vec<NvidiaGame> = Self::games()
            .iter()
            .map(|game| build_game(snapshot, game, facts, tweaks, evaluate))
            .collect();

        let mut shown: HashSet<&str> = HashSet::new();
        shown.insert(&snapshot.global.name);
        shown.insert(&snapshot.base.name);
        for g in &games {
            if let Some(p) = &g.profile {
                shown.insert(&p.name);
            }
        }

        let others: Vec<NvidiaProfileValues> = snapshot
            .customized
            .iter()
            .filter(|p| !shown.contains(p.name.as_str()) && p.settings.iter().any(|s| s.user_value))
            .map(|p| profile_values(p, false))
            .collect();

        NvidiaReport {
            driver_version: snapshot.driver_version.clone(),
            gsync: gsync_state(facts).to_string(),
            services: nvidia_services(services),
            global: profile_values(&snapshot.global, false),
            base: under_preset(snapshot).then(|| profile_values(&snapshot.base, false)),
            games,
            others,
            problems: Self::problems(snapshot),
        }
    }

    /// Shader cache user values set in the profiles that supported games use:
    /// selected global profile, base profile under a preset, then each established game profile.
    pub fn shader_cache(snapshot: &NvidiaSnapshot) -> Vec<NvidiaCacheProfile> {
        let mut found = Vec::new();
        add_cache_profile(
            &mut found,
            snapshot,
            NvidiaProfileRole::Global,
            &snapshot.global,
            "global",
            Vec::new(),
        );
        if under_preset(snapshot) {
            add_cache_profile(
                &mut found,
                snapshot,
                NvidiaProfileRole::Base,
                &snapshot.base,
                "base",
                Vec::new(),
            );
        }

        let mut used: Vec<(&NvidiaSnapshotProfile, Vec<NvidiaGameProgram>)> = Vec::new();
        for game in Self::games() {
            let Ok(lookup) = find_lookup(snapshot, &game.program) else {
                continue;
            };
            let NvidiaLookup::Established { profile, .. } = lookup else {
                continue;
            };
            if is_global(snapshot, profile) {
                continue;
            }
            if let Some(entry) = used.iter_mut().find(|(p, _)| p.name == profile.name) {
                entry.1.push(game.clone());
            } else {
                used.push((profile, vec![game.clone()]));
            }
        }

        for (profile, games) in used {
            let slug = games
                .iter()
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>()
                .join("-");
            add_cache_profile(
                &mut found,
                snapshot,
                NvidiaProfileRole::Game,
                profile,
                &slug,
                games,
            );
        }
        found
    }

    /// Driver profiles that supported games use and that hold a shader cache fault.
    pub fn problems(snapshot: &NvidiaSnapshot) -> Vec<NvidiaCacheProfile> {
        Self::shader_cache(snapshot)
            .into_iter()
            .filter(|p| !p.problems().is_empty())
            .collect()
    }

    /// Effective DWORD value of `setting` for `program` across established profile -> global -> base.
    /// `None` when not stored in that chain or when lookup is `Candidate` / `Ambiguous`.
    pub fn effective_value(
        snapshot: &NvidiaSnapshot,
        program: &str,
        setting: u32,
    ) -> Result<Option<NvidiaSettingValue>, String> {
        let lookup = find_lookup(snapshot, program)?;
        if matches!(lookup, NvidiaLookup::Candidate { .. }) {
            return Ok(None);
        }
        let Some(chain) = build_chain(snapshot, lookup) else {
            return Ok(None);
        };
        let Some((stored, link)) = find_stored(&chain, setting) else {
            return Ok(None);
        };
        match stored.value {
            NvidiaTypedValue::Dword(value) => Ok(Some(NvidiaSettingValue {
                value,
                source: link.source,
                user_value: stored.user_value,
            })),
            _ => Err(format!(
                "NVIDIA setting 0x{setting:08X} does not hold a DWORD value."
            )),
        }
    }

    pub fn setting_name(id: u32) -> String {
        Self::named_settings()
            .get(&id)
            .map(|s| s.label.to_string())
            .unwrap_or_else(|| format!("0x{id:08X}"))
    }

    pub fn show(id: u32, value: &NvidiaTypedValue) -> String {
        match value {
            NvidiaTypedValue::Dword(v) => Self::show_dword(id, *v),
            NvidiaTypedValue::Qword(v) => format!("0x{v:016X}"),
            NvidiaTypedValue::Float(v) => format!("{v}"),
            NvidiaTypedValue::AnsiText(text) | NvidiaTypedValue::WideText(text) => {
                format!("\"{}\"", Self::printable(text))
            }
            NvidiaTypedValue::Binary(data) | NvidiaTypedValue::AnsiBytes(data) => {
                format!("bytes {}", hex_encode_upper(data))
            }
        }
    }

    pub fn show_dword(id: u32, value: u32) -> String {
        let Some(setting) = Self::named_settings().get(&id) else {
            return format!("0x{value:08X}");
        };
        if let Some(named) = setting.values.iter().find(|v| v.value == value) {
            return named.label.to_string();
        }
        if id == Self::CACHE_SIZE_ID {
            return format!("{value} MB");
        }
        if id == MAX_FRAME_RATE.id {
            return format!("{value} FPS");
        }
        setting.show(value)
    }

    /// Escapes control characters, format characters, and line/paragraph separators as
    /// `\uXXXX` or `\UXXXXXXXX` so driver text cannot break lines or emit terminal escapes.
    pub fn printable(text: &str) -> String {
        if Self::is_printable(text) {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len() + 16);
        for ch in text.chars() {
            if Self::escaped(ch) {
                let code = ch as u32;
                if code <= 0xFFFF {
                    let _ = write!(out, "\\u{code:04X}");
                } else {
                    let _ = write!(out, "\\U{code:08X}");
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    pub fn is_printable(text: &str) -> bool {
        text.chars().all(|ch| !Self::escaped(ch))
    }

    /// True for Unicode Control (`Cc`), LineSeparator (`Zl`), ParagraphSeparator (`Zp`), and Format (`Cf`).
    pub fn escaped(ch: char) -> bool {
        if ch.is_control() {
            return true;
        }
        let c = ch as u32;
        matches!(
            c,
            0x00AD
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
    }
}

fn add_cache_profile(
    found: &mut Vec<NvidiaCacheProfile>,
    snapshot: &NvidiaSnapshot,
    role: NvidiaProfileRole,
    profile: &NvidiaSnapshotProfile,
    slug: &str,
    games: Vec<NvidiaGameProgram>,
) {
    let values: Vec<NvidiaCacheValue> = profile
        .settings
        .iter()
        .filter(|s| {
            s.user_value && (s.id == NvidiaAudit::CACHE_ID || s.id == NvidiaAudit::CACHE_SIZE_ID)
        })
        .map(|s| cache_value(snapshot, s))
        .collect();
    if !values.is_empty() {
        found.push(NvidiaCacheProfile {
            finding_id: format!("{}{slug}", NvidiaAudit::FINDING_PREFIX),
            role,
            profile: profile.name.clone(),
            games,
            values,
        });
    }
}

fn cache_value(snapshot: &NvidiaSnapshot, stored: &NvidiaStoredSetting) -> NvidiaCacheValue {
    let fallback = snapshot.defaults.get(&stored.id).cloned();
    let fault = cache_fault(stored.id, &stored.value, fallback.as_ref());
    NvidiaCacheValue {
        id: stored.id,
        value: stored.value.clone(),
        default: fallback,
        fault,
    }
}

fn cache_fault(
    id: u32,
    value: &NvidiaTypedValue,
    fallback: Option<&NvidiaTypedValue>,
) -> Option<NvidiaCacheFault> {
    let NvidiaTypedValue::Dword(number) = *value else {
        return None;
    };
    if id == NvidiaAudit::CACHE_ID {
        return (number == NvidiaAudit::CACHE_OFF).then_some(NvidiaCacheFault::Off);
    }
    if number == 0 {
        return Some(NvidiaCacheFault::NoSize);
    }
    if let Some(NvidiaTypedValue::Dword(limit)) = fallback
        && number < *limit
    {
        return Some(NvidiaCacheFault::SmallSize);
    }
    None
}

fn build_game(
    snapshot: &NvidiaSnapshot,
    game: &NvidiaGameProgram,
    facts: &BTreeSet<String>,
    tweaks: &[Tweak],
    evaluate: &mut dyn FnMut(&Operation) -> OpEval,
) -> NvidiaGame {
    let lookup = find_lookup(snapshot, &game.program).expect("snapshot looked up every game");
    let chain = build_chain(snapshot, lookup);
    let key_settings = NvidiaAudit::key_defs()
        .iter()
        .map(|key| {
            let mut links = Vec::with_capacity(1 + key.guidance.len());
            links.push(NvidiaAudit::control_panel_help());
            links.extend(key.guidance.iter().cloned());
            NvidiaKeySetting {
                id: key.setting.id,
                setting: NvidiaAudit::setting_name(key.setting.id),
                effective: chain
                    .as_deref()
                    .and_then(|c| effective_for_chain(snapshot, c, key.setting.id)),
                links,
                tweaks: tweak_lines(key.setting.id, &game.program, facts, tweaks, evaluate),
            }
        })
        .collect();
    let profile = own_profile(lookup)
        .map(|own| profile_values(own, matches!(lookup, NvidiaLookup::Candidate { .. })));
    NvidiaGame {
        game: game.clone(),
        lookup: lookup.clone(),
        profile,
        key_settings,
    }
}

fn effective_for_chain(
    snapshot: &NvidiaSnapshot,
    chain: &[ChainLink<'_>],
    id: u32,
) -> Option<NvidiaEffectiveValue> {
    if let Some((stored, link)) = find_stored(chain, id) {
        return Some(NvidiaEffectiveValue {
            value: NvidiaAudit::show(id, &stored.value),
            source: link.source,
            profile: Some(link.profile.name.clone()),
            user_value: stored.user_value,
        });
    }
    snapshot
        .defaults
        .get(&id)
        .map(|fallback| NvidiaEffectiveValue {
            value: NvidiaAudit::show(id, fallback),
            source: NvidiaSettingSource::Default,
            profile: None,
            user_value: false,
        })
}

fn build_chain<'a>(
    snapshot: &'a NvidiaSnapshot,
    lookup: &'a NvidiaLookup,
) -> Option<Vec<ChainLink<'a>>> {
    if matches!(lookup, NvidiaLookup::Ambiguous { .. }) {
        return None;
    }
    let mut chain = Vec::new();
    if let Some(own) = own_profile(lookup)
        && !is_global(snapshot, own)
    {
        chain.push(ChainLink {
            profile: own,
            source: NvidiaSettingSource::Profile,
        });
    }
    chain.push(ChainLink {
        profile: &snapshot.global,
        source: NvidiaSettingSource::Global,
    });
    if under_preset(snapshot) {
        chain.push(ChainLink {
            profile: &snapshot.base,
            source: NvidiaSettingSource::Base,
        });
    }
    Some(chain)
}

fn own_profile(lookup: &NvidiaLookup) -> Option<&NvidiaSnapshotProfile> {
    match lookup {
        NvidiaLookup::Established { profile, .. } | NvidiaLookup::Candidate { profile, .. } => {
            Some(profile)
        }
        NvidiaLookup::Unlisted { .. } | NvidiaLookup::Ambiguous { .. } => None,
    }
}

fn find_stored<'a>(
    chain: &'a [ChainLink<'a>],
    id: u32,
) -> Option<(&'a NvidiaStoredSetting, &'a ChainLink<'a>)> {
    for link in chain {
        if let Some(stored) = link.profile.settings.iter().find(|s| s.id == id) {
            return Some((stored, link));
        }
    }
    None
}

fn find_lookup<'a>(
    snapshot: &'a NvidiaSnapshot,
    program: &str,
) -> Result<&'a NvidiaLookup, String> {
    snapshot
        .lookups
        .iter()
        .find(|l| l.program().eq_ignore_ascii_case(program))
        .ok_or_else(|| format!("The NVIDIA snapshot did not look up {program}."))
}

fn under_preset(snapshot: &NvidiaSnapshot) -> bool {
    snapshot.global.name != snapshot.base.name
}

fn is_global(snapshot: &NvidiaSnapshot, profile: &NvidiaSnapshotProfile) -> bool {
    profile.name == snapshot.global.name || profile.name == snapshot.base.name
}

fn profile_values(profile: &NvidiaSnapshotProfile, candidate: bool) -> NvidiaProfileValues {
    let named = NvidiaAudit::named_settings();
    let values = profile
        .settings
        .iter()
        .filter(|s| s.user_value)
        .map(|stored| {
            let setting = if named.contains_key(&stored.id) || stored.name.is_empty() {
                NvidiaAudit::setting_name(stored.id)
            } else {
                format!("{} (0x{:08X})", stored.name, stored.id)
            };
            NvidiaUserValue {
                id: stored.id,
                setting,
                value: NvidiaAudit::show(stored.id, &stored.value),
            }
        })
        .collect();
    NvidiaProfileValues {
        name: profile.name.clone(),
        candidate,
        values,
    }
}

fn tweak_lines(
    id: u32,
    program: &str,
    facts: &BTreeSet<String>,
    tweaks: &[Tweak],
    evaluate: &mut dyn FnMut(&Operation) -> OpEval,
) -> Vec<NvidiaTweakLine> {
    let mut lines = Vec::new();
    for tweak in tweaks {
        for op in &tweak.operations {
            let Operation::NvidiaSetting {
                app,
                setting,
                value,
                also_done,
                replaces,
            } = op
            else {
                continue;
            };
            if !app
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(program))
            {
                continue;
            }
            if NvidiaSettings::find(setting).map(|s| s.id) != Some(id) {
                continue;
            }
            let Ok((resolved_setting, resolved_value)) = NvidiaSettings::resolve(
                app.as_deref(),
                setting,
                value,
                also_done,
                replaces.as_ref(),
            ) else {
                continue;
            };
            let sets = NvidiaAudit::show_dword(resolved_setting.id, resolved_value);
            if !TweakEngine::makes(tweak, facts, None) {
                lines.push(NvidiaTweakLine {
                    tweak: tweak.clone(),
                    sets,
                    state: NvidiaTweakState::CannotRun,
                    step: None,
                    reason: Some(unmet_conditions(tweak, facts)),
                });
                continue;
            }
            let eval = evaluate(op);
            let line = match eval.status {
                OpStatus::Pending => NvidiaTweakLine {
                    tweak: tweak.clone(),
                    sets,
                    state: NvidiaTweakState::Pending,
                    step: eval.note,
                    reason: None,
                },
                OpStatus::Satisfied => NvidiaTweakLine {
                    tweak: tweak.clone(),
                    sets,
                    state: NvidiaTweakState::Done,
                    step: None,
                    reason: None,
                },
                OpStatus::NotApplicable | OpStatus::Unknown => NvidiaTweakLine {
                    tweak: tweak.clone(),
                    sets,
                    state: NvidiaTweakState::CannotRun,
                    step: None,
                    reason: eval.note,
                },
            };
            lines.push(line);
        }
    }
    lines
}

fn unmet_conditions(tweak: &Tweak, facts: &BTreeSet<String>) -> String {
    let unmet: Vec<&str> = tweak
        .applies_when
        .iter()
        .filter(|c| !Facts::holds(&[(*c).clone()], facts))
        .map(String::as_str)
        .collect();
    if unmet.len() == 1 {
        format!("This PC does not meet its condition {}.", unmet[0])
    } else {
        format!("This PC does not meet its conditions {}.", unmet.join(", "))
    }
}

fn gsync_state(facts: &BTreeSet<String>) -> &'static str {
    if facts.contains(Facts::NVIDIA_GSYNC_UNKNOWN) {
        "unknown"
    } else if facts.contains(Facts::NVIDIA_GSYNC) {
        "on"
    } else {
        "not reported as on"
    }
}

fn nvidia_services(services: &[ServiceInfo]) -> Vec<NvidiaService> {
    let mut matching: Vec<&ServiceInfo> = services
        .iter()
        .filter(|s| {
            let b = s.display_name.as_bytes();
            b.len() >= 6 && b[..6].eq_ignore_ascii_case(b"NVIDIA")
        })
        .collect();
    matching.sort_by(|a, b| {
        for (ca, cb) in a.display_name.chars().zip(b.display_name.chars()) {
            let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        a.display_name.len().cmp(&b.display_name.len())
    });
    matching
        .into_iter()
        .map(|s| NvidiaService {
            name: s.name.clone(),
            display_name: s.display_name.clone(),
            start: start_type_text(s.start).to_string(),
        })
        .collect()
}

fn start_type_text(start: Option<ServiceStart>) -> &'static str {
    match start {
        Some(ServiceStart::Automatic) => "Automatic",
        Some(ServiceStart::AutomaticDelayed) => "Automatic (delayed start)",
        Some(ServiceStart::Manual) => "Manual",
        Some(ServiceStart::Disabled) => "Disabled",
        None => "start type unreadable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_escapes_controls_and_format_chars() {
        assert!(NvidiaAudit::is_printable("Valorant 123"));
        assert!(!NvidiaAudit::is_printable("Bad\nLine"));
        assert_eq!(
            NvidiaAudit::printable("A\x1b[31m\u{202E}B"),
            "A\\u001B[31m\\u202EB"
        );
        assert_eq!(NvidiaAudit::printable("\u{E0020}"), "\\U000E0020");
    }
}
