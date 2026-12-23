//! Core domain model for tweaks, operations, registry values, GUIDs, and shared enums.
//! Faithful Rust port of `Zeroframe.Core/Model/Tweak.cs` and `Platform/RegValue.cs`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Id prefixes reserved for tweaks generated outside the core catalog (scanner fixes and game session actions).
pub struct TweakPrefixes;

impl TweakPrefixes {
    pub const SCAN: &'static str = "scan.";
    pub const SESSION: &'static str = "session.";
}

/// Error returned when parsing a `Guid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidParseError(pub String);

impl fmt::Display for GuidParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GuidParseError {}

/// A 128-bit GUID matching .NET `System.Guid`, normalized to lowercase hyphenated hex (`8-4-4-4-12`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Guid([u8; 16]);

impl Guid {
    pub const ZERO: Self = Self([0; 16]);

    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Constructs a `Guid` from Win32 `GUID` fields (`Data1`, `Data2`, `Data3`, `Data4`).
    pub const fn from_windows_fields(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Self {
        let b1 = d1.to_be_bytes();
        let b2 = d2.to_be_bytes();
        let b3 = d3.to_be_bytes();
        Self([
            b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], d4[0], d4[1], d4[2], d4[3],
            d4[4], d4[5], d4[6], d4[7],
        ])
    }

    /// Extracts Win32 `GUID` fields (`Data1`, `Data2`, `Data3`, `Data4`).
    pub const fn to_windows_fields(self) -> (u32, u16, u16, [u8; 8]) {
        let b = self.0;
        let d1 = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        let d2 = u16::from_be_bytes([b[4], b[5]]);
        let d3 = u16::from_be_bytes([b[6], b[7]]);
        let d4 = [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]];
        (d1, d2, d3, d4)
    }

    /// Compile-time parser for canonical `"xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"` GUID literals.
    pub const fn parse_const(s: &str) -> Self {
        let b = s.as_bytes();
        assert!(b.len() == 36, "GUID literal must be 36 ASCII bytes");
        assert!(
            b[8] == b'-' && b[13] == b'-' && b[18] == b'-' && b[23] == b'-',
            "GUID literal must have hyphens at 8, 13, 18, 23"
        );
        const POS: [usize; 16] = [0, 2, 4, 6, 9, 11, 14, 16, 19, 21, 24, 26, 28, 30, 32, 34];
        let mut out = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            let hi = hex_nibble_const(b[POS[i]]);
            let lo = hex_nibble_const(b[POS[i] + 1]);
            out[i] = (hi << 4) | lo;
            i += 1;
        }
        Self(out)
    }

    /// Parses a GUID in hyphenated (`8-4-4-4-12`), braced (`{...}`), parenthesized (`(...)`),
    /// or compact 32-hex form, case-insensitively.
    pub fn parse(s: &str) -> Result<Self, GuidParseError> {
        let trimmed = s.trim();
        let inner = if let Some(rest) = trimmed.strip_prefix('{').and_then(|x| x.strip_suffix('}'))
        {
            rest
        } else if let Some(rest) = trimmed.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
            rest
        } else {
            trimmed
        };

        let b = inner.as_bytes();
        let mut out = [0u8; 16];
        if b.len() == 36 {
            if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
                return Err(GuidParseError(format!("Invalid GUID '{s}'")));
            }
            const POS: [usize; 16] = [0, 2, 4, 6, 9, 11, 14, 16, 19, 21, 24, 26, 28, 30, 32, 34];
            for (i, &p) in POS.iter().enumerate() {
                let hi = hex_nibble(b[p])
                    .ok_or_else(|| GuidParseError(format!("Invalid GUID '{s}'")))?;
                let lo = hex_nibble(b[p + 1])
                    .ok_or_else(|| GuidParseError(format!("Invalid GUID '{s}'")))?;
                out[i] = (hi << 4) | lo;
            }
            Ok(Self(out))
        } else if b.len() == 32 {
            for i in 0..16 {
                let hi = hex_nibble(b[i * 2])
                    .ok_or_else(|| GuidParseError(format!("Invalid GUID '{s}'")))?;
                let lo = hex_nibble(b[i * 2 + 1])
                    .ok_or_else(|| GuidParseError(format!("Invalid GUID '{s}'")))?;
                out[i] = (hi << 4) | lo;
            }
            Ok(Self(out))
        } else {
            Err(GuidParseError(format!("Invalid GUID '{s}'")))
        }
    }

    /// Formats as lowercase braced `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`.
    pub fn to_braced_string(self) -> String {
        format!("{{{self}}}")
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[0],
            b[1],
            b[2],
            b[3],
            b[4],
            b[5],
            b[6],
            b[7],
            b[8],
            b[9],
            b[10],
            b[11],
            b[12],
            b[13],
            b[14],
            b[15]
        )
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Guid(\"{self}\")")
    }
}

impl FromStr for Guid {
    type Err = GuidParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Guid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Guid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Guid::parse(&s).map_err(serde::de::Error::custom)
    }
}

const fn hex_nibble_const(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("Invalid hex digit in GUID literal"),
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Encodes raw bytes as uppercase hex (matching .NET `Convert.ToHexString`).
pub fn hex_encode_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Encodes raw bytes as lowercase hex.
pub fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Decodes an even-length ASCII hex string (case-insensitive, matching .NET `Convert.FromHexString`).
pub fn hex_decode(hex: &str) -> Result<Vec<u8>, RegValueError> {
    let b = hex.as_bytes();
    if !b.len().is_multiple_of(2) {
        return Err(RegValueError(format!("Odd-length hex string '{hex}'")));
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for chunk in b.as_chunks::<2>().0 {
        let hi = hex_nibble(chunk[0])
            .ok_or_else(|| RegValueError(format!("Invalid hex character in '{hex}'")))?;
        let lo = hex_nibble(chunk[1])
            .ok_or_else(|| RegValueError(format!("Invalid hex character in '{hex}'")))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Measured,
    Recommended,
    Situational,
    Harmful,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tier {
    Safe,
    Moderate,
    Expert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VanguardStatus {
    #[default]
    Safe,
    Required,
    Risk,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakScope {
    #[default]
    Machine,
    User,
    Session,
}

/// Registry hive.
///
/// `DefaultUser` is the Default user's profile (`NTUSER.DAT` in `C:\Users\Default`), which Windows
/// copies for each new account; Zeroframe loads it while it reads or changes it. Other people's
/// profiles are never loaded.
///
/// Serializes as EXACT `"HKLM"`, `"HKCU"`, `"HKU"`, `"DefaultUser"` (matching `JsonStringEnumConverter<RegHive>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RegHive {
    #[serde(rename = "HKLM")]
    Hklm,
    #[serde(rename = "HKCU")]
    Hkcu,
    #[serde(rename = "HKU")]
    Hku,
    #[serde(rename = "DefaultUser")]
    DefaultUser,
}

impl RegHive {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hklm => "HKLM",
            Self::Hkcu => "HKCU",
            Self::Hku => "HKU",
            Self::DefaultUser => "DefaultUser",
        }
    }
}

impl fmt::Display for RegHive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RegHive {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("HKLM") {
            Ok(Self::Hklm)
        } else if s.eq_ignore_ascii_case("HKCU") {
            Ok(Self::Hkcu)
        } else if s.eq_ignore_ascii_case("HKU") {
            Ok(Self::Hku)
        } else if s.eq_ignore_ascii_case("DefaultUser") {
            Ok(Self::DefaultUser)
        } else {
            Err(format!("Unknown registry hive '{s}'"))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RegKind {
    #[default]
    Dword,
    Qword,
    String,
    ExpandString,
    MultiString,
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceStart {
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QosProtocol {
    Tcp,
    #[default]
    Udp,
    Both,
}

/// Games whose install folder Zeroframe can exclude from Microsoft Defender Antivirus scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExcludedGame {
    Valorant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FeatureState {
    Enabled,
    Disabled,
    Absent,
    Unknown,
}

/// How much of the MSI settings path exists under a device's hardware key (`Device Parameters`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MsiKeys {
    None = 0,
    HardwareKey = 1,
    InterruptManagement = 2,
    Properties = 3,
}

/// Where a driver install got its package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverSource {
    #[default]
    WindowsUpdate,
    Catalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakState {
    Applied,
    NotApplied,
    Partial,
    NotApplicable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpStatus {
    Satisfied,
    Pending,
    NotApplicable,
    Unknown,
}

/// What undo does with a driver Zeroframe installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverUndo {
    Keep,
    RollBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DriverRestart {
    Required,
    IfWindowsAsks,
}

/// Whether a PCI device is set to use message-signaled interrupts (MSI), and why Zeroframe would or wouldn't change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MsiStatus {
    On,
    Switchable,
    NotRunning,
    DriverOff,
    Guarded,
    Unsupported,
}

/// Alias matching interrupt audit terminology.
pub type InterruptStatus = MsiStatus;

/// What became of restarting Explorer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellRestart {
    Restarted,
    NoExplorer,
    NotBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryStatus {
    Pending,
    Applied,
    Failed,
    Reverted,
    RevertFailed,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BatchKind {
    #[default]
    Tweaks,
    Session,
    Probe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TweakStepStatus {
    Running,
    Done,
    Failed,
    Skipped,
}

/// Error converting a `RegValue` into its native typed representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegValueError(pub String);

impl fmt::Display for RegValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RegValueError {}

/// Native typed representation of a `RegValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegNative {
    Dword(u32),
    Qword(u64),
    String(String),
    ExpandString(String),
    MultiString(Vec<String>),
    Binary(Vec<u8>),
}

/// A registry value in its catalog form: DWORD/QWORD are JSON numbers, strings are JSON strings,
/// multi-strings are JSON string arrays, and binary data is an uppercase hex string (`"90120780"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegValue {
    pub kind: RegKind,
    pub data: serde_json::Value,
}

impl RegValue {
    pub fn new(kind: RegKind, data: serde_json::Value) -> Self {
        Self { kind, data }
    }

    pub fn dword(value: u32) -> Self {
        Self {
            kind: RegKind::Dword,
            data: serde_json::Value::from(value),
        }
    }

    pub fn qword(value: u64) -> Self {
        Self {
            kind: RegKind::Qword,
            data: serde_json::Value::from(value),
        }
    }

    pub fn string(value: impl Into<String>) -> Self {
        Self {
            kind: RegKind::String,
            data: serde_json::Value::String(value.into()),
        }
    }

    pub fn expand_string(value: impl Into<String>) -> Self {
        Self {
            kind: RegKind::ExpandString,
            data: serde_json::Value::String(value.into()),
        }
    }

    pub fn multi_string(value: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let items = value
            .into_iter()
            .map(|s| serde_json::Value::String(s.into()))
            .collect();
        Self {
            kind: RegKind::MultiString,
            data: serde_json::Value::Array(items),
        }
    }

    pub fn binary(value: &[u8]) -> Self {
        Self {
            kind: RegKind::Binary,
            data: serde_json::Value::String(hex_encode_upper(value)),
        }
    }

    /// Validates that `data` has the JSON shape `kind` requires.
    pub fn is_well_formed(&self) -> bool {
        self.to_native().is_ok()
    }

    /// Converts `data` into its native typed value (`u32`, `u64`, `String`, `Vec<String>`, or `Vec<u8>`).
    pub fn to_native(&self) -> Result<RegNative, RegValueError> {
        match self.kind {
            RegKind::Dword => {
                let n = self
                    .data
                    .as_u64()
                    .ok_or_else(|| RegValueError("expected unsigned 32-bit integer".to_string()))?;
                let v =
                    u32::try_from(n).map_err(|_| RegValueError(format!("DWORD overflow: {n}")))?;
                Ok(RegNative::Dword(v))
            }
            RegKind::Qword => {
                let v = self
                    .data
                    .as_u64()
                    .ok_or_else(|| RegValueError("expected unsigned 64-bit integer".to_string()))?;
                Ok(RegNative::Qword(v))
            }
            RegKind::String => {
                let s = self
                    .data
                    .as_str()
                    .ok_or_else(|| RegValueError("expected string".to_string()))?;
                Ok(RegNative::String(s.to_owned()))
            }
            RegKind::ExpandString => {
                let s = self
                    .data
                    .as_str()
                    .ok_or_else(|| RegValueError("expected expandString".to_string()))?;
                Ok(RegNative::ExpandString(s.to_owned()))
            }
            RegKind::MultiString => {
                let arr = self
                    .data
                    .as_array()
                    .ok_or_else(|| RegValueError("expected array of strings".to_string()))?;
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        RegValueError("null or non-string in multiString".to_string())
                    })?;
                    out.push(s.to_owned());
                }
                Ok(RegNative::MultiString(out))
            }
            RegKind::Binary => {
                let hex = self
                    .data
                    .as_str()
                    .ok_or_else(|| RegValueError("expected hex string for binary".to_string()))?;
                Ok(RegNative::Binary(hex_decode(hex)?))
            }
        }
    }

    /// Compares two `RegValue`s by kind and decoded native content (e.g. case-insensitive binary hex).
    pub fn same_as(&self, other: &RegValue) -> bool {
        if self.kind != other.kind {
            return false;
        }
        match (self.to_native(), other.to_native()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    /// Formats the value for human-readable reports, matching `RegValue.Display()` in C#.
    pub fn display(&self) -> String {
        match self.to_native() {
            Ok(RegNative::Dword(v)) => format!("{v} (0x{v:X})"),
            Ok(RegNative::Qword(v)) => v.to_string(),
            Ok(RegNative::String(s) | RegNative::ExpandString(s)) => format!("\"{s}\""),
            Ok(RegNative::MultiString(m)) => {
                let joined = m
                    .iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{joined}]")
            }
            Ok(RegNative::Binary(b)) => format!("hex:{}", hex_encode_upper(&b)),
            Err(_) => self.data.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub label: String,
    pub url: String,
}

/// Observable identity of scoped NVIDIA application bindings (NVAPI doesn't expose a persistent profile ID).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaAppTarget {
    pub profile: String,
    pub profile_predefined: bool,
    #[serde(default)]
    pub bindings: String,
    #[serde(default)]
    pub version: i32,
}

/// A user value that a scan saw in a program profile, which the driver certified for that program.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaReplacedValue {
    pub target: NvidiaAppTarget,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tweak {
    pub id: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub evidence: Evidence,
    pub tier: Tier,
    #[serde(default)]
    pub vanguard: VanguardStatus,
    #[serde(default)]
    pub scope: TweakScope,
    #[serde(default)]
    pub requires_reboot: bool,
    pub profiles: Vec<String>,
    #[serde(default)]
    pub applies_when: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub ask_in_setup: bool,
    #[serde(default)]
    pub loses: Option<String>,
    #[serde(default)]
    pub suggest_remove: bool,
    pub evidence_note: String,
    pub undo_note: String,
    #[serde(default)]
    pub sources: Vec<Source>,
    pub operations: Vec<Operation>,
}

fn default_true() -> bool {
    true
}

/// All 28 polymorphic operation variants matching `Zeroframe.Core/Model/Tweak.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Operation {
    /// Sets a registry value, or removes it when `delete` is true.
    Registry {
        hive: RegHive,
        path: String,
        /// Empty string addresses the key's default value.
        name: String,
        #[serde(rename = "type", default)]
        reg_type: RegKind,
        #[serde(default)]
        value: Option<serde_json::Value>,
        #[serde(default)]
        delete: bool,
    },
    Service {
        name: String,
        start: ServiceStart,
        #[serde(default)]
        stop: bool,
    },
    ScheduledTask {
        path: String,
        #[serde(default)]
        enabled: bool,
    },
    AppxRemove {
        name: String,
    },
    OptionalFeature {
        name: String,
        #[serde(default)]
        enabled: bool,
    },
    PowerPlan {
        scheme: Guid,
        base_scheme: Guid,
        name: String,
        #[serde(default)]
        keep_timeouts: bool,
    },
    PowerSetting {
        scheme: Guid,
        subgroup: Guid,
        setting: Guid,
        label: String,
        #[serde(default)]
        ac: Option<u32>,
        #[serde(default)]
        dc: Option<u32>,
    },
    PowerActive {
        scheme: Guid,
    },
    NetAdapterProperty {
        #[serde(default)]
        adapter: Option<String>,
        keyword: String,
        value: String,
    },
    DevicePower,
    SettingsPageVisibility {
        token: String,
    },
    RegistryFlags {
        hive: RegHive,
        path: String,
        name: String,
        #[serde(default)]
        clear: u32,
        #[serde(default)]
        set: u32,
        #[serde(default)]
        create_when_missing: bool,
    },
    #[serde(rename = "directxGlobalSetting")]
    DirectXGlobalSetting {
        name: String,
        value: String,
    },
    Pointer {
        #[serde(default)]
        acceleration: Option<bool>,
        #[serde(default)]
        speed: Option<u32>,
    },
    QosPolicy {
        name: String,
        app_path: String,
        #[serde(default)]
        protocol: QosProtocol,
        dscp: u32,
    },
    MemoryAgent {
        memory_compression: bool,
    },
    Ini {
        path: String,
        section: String,
        key: String,
        value: String,
        #[serde(default)]
        requires_closed: Vec<String>,
    },
    NvidiaSetting {
        #[serde(default)]
        app: Option<String>,
        setting: String,
        value: String,
        #[serde(default)]
        also_done: Vec<String>,
        #[serde(default)]
        replaces: Option<NvidiaReplacedValue>,
    },
    MsiMode,
    DisplayRefresh {
        #[serde(default)]
        requires_closed: Vec<String>,
    },
    Hibernation {
        #[serde(default)]
        enabled: bool,
    },
    FirewallRule {
        name: String,
        display_name: String,
        service: String,
    },
    DefenderExclusion {
        game: ExcludedGame,
    },
    OneDriveUninstall,
    DriverUpdate {
        driver: String,
        #[serde(default)]
        requires_closed: Vec<String>,
    },
    ServiceStop {
        name: String,
    },
    PnpDevice {
        hardware_id: String,
        class_guid: Guid,
    },
    UpdatePause {
        #[serde(default = "default_true")]
        quality: bool,
        #[serde(default = "default_true")]
        feature: bool,
    },
}

impl Operation {
    /// Returns the exact JSON `kind` discriminator string for this operation.
    pub const fn op_kind_name(&self) -> &'static str {
        match self {
            Self::Registry { .. } => "registry",
            Self::Service { .. } => "service",
            Self::ScheduledTask { .. } => "scheduledTask",
            Self::AppxRemove { .. } => "appxRemove",
            Self::OptionalFeature { .. } => "optionalFeature",
            Self::PowerPlan { .. } => "powerPlan",
            Self::PowerSetting { .. } => "powerSetting",
            Self::PowerActive { .. } => "powerActive",
            Self::NetAdapterProperty { .. } => "netAdapterProperty",
            Self::DevicePower => "devicePower",
            Self::SettingsPageVisibility { .. } => "settingsPageVisibility",
            Self::RegistryFlags { .. } => "registryFlags",
            Self::DirectXGlobalSetting { .. } => "directxGlobalSetting",
            Self::Pointer { .. } => "pointer",
            Self::QosPolicy { .. } => "qosPolicy",
            Self::MemoryAgent { .. } => "memoryAgent",
            Self::Ini { .. } => "ini",
            Self::NvidiaSetting { .. } => "nvidiaSetting",
            Self::MsiMode => "msiMode",
            Self::DisplayRefresh { .. } => "displayRefresh",
            Self::Hibernation { .. } => "hibernation",
            Self::FirewallRule { .. } => "firewallRule",
            Self::DefenderExclusion { .. } => "defenderExclusion",
            Self::OneDriveUninstall => "oneDriveUninstall",
            Self::DriverUpdate { .. } => "driverUpdate",
            Self::ServiceStop { .. } => "serviceStop",
            Self::PnpDevice { .. } => "pnpDevice",
            Self::UpdatePause { .. } => "updatePause",
        }
    }

    /// Alias for [`Self::op_kind_name`], matching C# `Operation.Kind`.
    pub const fn kind(&self) -> &'static str {
        self.op_kind_name()
    }

    /// True for operations that download and install software (`IInstallOperation` in C#).
    pub const fn is_install_operation(&self) -> bool {
        matches!(self, Self::DriverUpdate { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::jsonc::parse_jsonc;

    #[test]
    fn reg_hive_serializes_exact_casing() {
        assert_eq!(serde_json::to_string(&RegHive::Hklm).unwrap(), "\"HKLM\"");
        assert_eq!(serde_json::to_string(&RegHive::Hkcu).unwrap(), "\"HKCU\"");
        assert_eq!(serde_json::to_string(&RegHive::Hku).unwrap(), "\"HKU\"");
        assert_eq!(
            serde_json::to_string(&RegHive::DefaultUser).unwrap(),
            "\"DefaultUser\""
        );
        assert_eq!(
            serde_json::from_str::<RegHive>("\"HKLM\"").unwrap(),
            RegHive::Hklm
        );
        assert_eq!(
            serde_json::from_str::<RegHive>("\"DefaultUser\"").unwrap(),
            RegHive::DefaultUser
        );
    }

    #[test]
    fn reg_value_semantics_match_csharp() {
        let dw = RegValue::dword(16);
        assert!(dw.is_well_formed());
        assert_eq!(dw.display(), "16 (0x10)");

        let bin1 = RegValue::binary(&[0x90, 0x12, 0x07, 0x80]);
        let bin2 = RegValue::new(RegKind::Binary, serde_json::json!("90120780"));
        let bin_lower = RegValue::new(
            RegKind::Binary,
            serde_json::json!("90120780".to_lowercase()),
        );
        assert!(bin1.same_as(&bin2));
        assert!(bin1.same_as(&bin_lower));
        assert_eq!(bin1.display(), "hex:90120780");

        let ms = RegValue::multi_string(["a", "b"]);
        assert_eq!(ms.display(), "[\"a\", \"b\"]");

        let bad_dw = RegValue::new(RegKind::Dword, serde_json::json!("not-a-number"));
        assert!(!bad_dw.is_well_formed());
    }

    #[test]
    fn guid_parse_and_windows_fields() {
        const DISPLAY_CLASS: Guid = Guid::parse_const("4d36e968-e325-11ce-bfc1-08002be10318");
        assert_eq!(
            DISPLAY_CLASS.to_string(),
            "4d36e968-e325-11ce-bfc1-08002be10318"
        );
        assert_eq!(
            Guid::parse("{4D36E968-E325-11CE-BFC1-08002BE10318}").unwrap(),
            DISPLAY_CLASS
        );
        let (d1, d2, d3, d4) = DISPLAY_CLASS.to_windows_fields();
        assert_eq!(d1, 0x4d36e968);
        assert_eq!(d2, 0xe325);
        assert_eq!(d3, 0x11ce);
        assert_eq!(d4, [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18]);
        assert_eq!(Guid::from_windows_fields(d1, d2, d3, d4), DISPLAY_CLASS);
    }

    #[test]
    fn operation_discriminators_and_defaults() {
        let dx: Operation = serde_json::from_str(
            r#"{"kind":"directxGlobalSetting","name":"AutoHDREnable","value":"0"}"#,
        )
        .unwrap();
        assert_eq!(dx.op_kind_name(), "directxGlobalSetting");
        assert_eq!(
            serde_json::to_value(&dx).unwrap()["kind"],
            "directxGlobalSetting"
        );

        let pause: Operation = serde_json::from_str(r#"{"kind":"updatePause"}"#).unwrap();
        assert_eq!(
            pause,
            Operation::UpdatePause {
                quality: true,
                feature: true
            }
        );

        let driver: Operation =
            serde_json::from_str(r#"{"kind":"driverUpdate","driver":"amd-psp"}"#).unwrap();
        assert!(driver.is_install_operation());
        assert!(!pause.is_install_operation());

        let msi: Operation = serde_json::from_str(r#"{"kind":"msiMode"}"#).unwrap();
        assert_eq!(msi, Operation::MsiMode);
        assert_eq!(
            serde_json::to_string(&msi).unwrap(),
            r#"{"kind":"msiMode"}"#
        );
    }

    #[test]
    fn tweak_deserializes_from_catalog_jsonc() {
        let sample = r#"
        // comment
        [
          {
            "id": "power.fast-startup-off", "category": "power", "title": "Fast startup off", "description": "Clean boot",
            "evidence": "recommended", "tier": "safe", "profiles": ["debloat", "competitive"],
            "evidenceNote": "note", "undoNote": "undo",
            "operations": [
              { "kind": "registry", "hive": "HKLM", "path": "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power", "name": "HiberbootEnabled", "value": 0, }
            ],
          }
        ]
        "#;
        let tweaks: Vec<Tweak> = parse_jsonc(sample).unwrap();
        assert_eq!(tweaks.len(), 1);
        assert_eq!(tweaks[0].vanguard, VanguardStatus::Safe);
        assert_eq!(tweaks[0].scope, TweakScope::Machine);
        assert_eq!(tweaks[0].operations[0].op_kind_name(), "registry");
    }
}
