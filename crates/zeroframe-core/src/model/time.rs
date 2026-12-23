//! Pure-Rust UTC timestamps (`UtcTime`), calendar dates (`DateOnly`), `Clock` abstraction,
//! batch ID formatting/validation, and pluggable entropy/timezone hooks.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::ops::{Add, Sub};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub use std::time::Duration;

const NANOS_PER_SEC: i128 = 1_000_000_000;
const NANOS_PER_MILLI: i128 = 1_000_000;
const NANOS_PER_TICK: i128 = 100;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

/// Seconds between 1601-01-01T00:00:00Z (Win32 FILETIME epoch) and 1970-01-01T00:00:00Z.
const FILETIME_UNIX_DIFF_SECS: i128 = 11_644_473_600;
/// 100-ns ticks between 1601-01-01T00:00:00Z and 1970-01-01T00:00:00Z.
const FILETIME_UNIX_DIFF_TICKS: i128 = FILETIME_UNIX_DIFF_SECS * 10_000_000;
/// 100-ns ticks between 0001-01-01T00:00:00Z (.NET DateTime epoch) and 1970-01-01T00:00:00Z.
const DOTNET_UNIX_DIFF_TICKS: i128 = 621_355_968_000_000_000;

/// Error returned when parsing a `UtcTime` or `DateOnly`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeParseError(pub String);

impl fmt::Display for TimeParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TimeParseError {}

/// A calendar date (`yyyy-MM-dd`) matching .NET `System.DateOnly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateOnly {
    year: i32,
    month: u8,
    day: u8,
}

impl DateOnly {
    /// Creates a validated calendar date in the proleptic Gregorian calendar (`0001-01-01`..=`9999-12-31`).
    pub const fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if year < 1 || year > 9999 || month < 1 || month > 12 {
            return None;
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub const fn year(self) -> i32 {
        self.year
    }

    pub const fn month(self) -> u8 {
        self.month
    }

    pub const fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01 (can be negative for earlier dates).
    pub const fn to_days_since_unix(self) -> i64 {
        days_from_civil(self.year as i64, self.month as u32, self.day as u32)
    }

    /// Constructs a `DateOnly` from days since 1970-01-01.
    pub const fn from_days_since_unix(days: i64) -> Option<Self> {
        let (y, m, d) = civil_from_days(days);
        if y < 1 || y > 9999 {
            return None;
        }
        Self::new(y as i32, m as u8, d as u8)
    }

    /// Adds signed days to this date.
    pub const fn add_days(self, delta: i64) -> Option<Self> {
        match self.to_days_since_unix().checked_add(delta) {
            Some(days) => Self::from_days_since_unix(days),
            None => None,
        }
    }

    /// Signed day difference `self - other`.
    pub const fn days_since(self, other: Self) -> i64 {
        self.to_days_since_unix() - other.to_days_since_unix()
    }

    /// Parses `MM/dd/yyyy` (INF `DriverVer` format) or `M/d/yyyy`.
    pub fn parse_mdy(s: &str) -> Option<Self> {
        let mut parts = s.trim().split('/');
        let m: u8 = parts.next()?.parse().ok()?;
        let d: u8 = parts.next()?.parse().ok()?;
        let y: i32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Self::new(y, m, d)
    }

    /// Parses `yyyyMMdd` (SMBIOS / WMI date prefix).
    pub fn parse_compact_ymd(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() != 8 || !b.iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let y: i32 = s[0..4].parse().ok()?;
        let m: u8 = s[4..6].parse().ok()?;
        let d: u8 = s[6..8].parse().ok()?;
        Self::new(y, m, d)
    }
}

impl fmt::Display for DateOnly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for DateOnly {
    type Err = TimeParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return Err(TimeParseError(format!("Invalid DateOnly '{s}'")));
        }
        let y = parse_digits_i32(&s[0..4])?;
        let m = parse_digits_u8(&s[5..7])?;
        let d = parse_digits_u8(&s[8..10])?;
        DateOnly::new(y, m, d).ok_or_else(|| TimeParseError(format!("Out-of-range DateOnly '{s}'")))
    }
}

impl Serialize for DateOnly {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for DateOnly {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        DateOnly::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// A UTC timestamp backed by `i128` nanoseconds since `1970-01-01T00:00:00Z`.
///
/// Covers years `0001`..=`9999` without overflow and converts losslessly to/from Win32 `FILETIME`,
/// .NET `DateTimeOffset` ticks, and ISO-8601 `"O"` (`yyyy-MM-ddTHH:mm:ss.fffffff+00:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct UtcTime(i128);

impl UtcTime {
    pub const UNIX_EPOCH: Self = Self(0);

    pub const fn from_unix_nanos(nanos: i128) -> Self {
        Self(nanos)
    }

    pub const fn unix_nanos(self) -> i128 {
        self.0
    }

    pub const fn from_unix_secs(secs: i64) -> Self {
        Self(secs as i128 * NANOS_PER_SEC)
    }

    pub const fn unix_secs(self) -> i64 {
        self.0.div_euclid(NANOS_PER_SEC) as i64
    }

    pub const fn from_unix_millis(millis: i64) -> Self {
        Self(millis as i128 * NANOS_PER_MILLI)
    }

    pub const fn unix_millis(self) -> i64 {
        self.0.div_euclid(NANOS_PER_MILLI) as i64
    }

    /// Converts from a Win32 `FILETIME` (100-ns ticks since 1601-01-01T00:00:00Z).
    pub const fn from_filetime(ticks: u64) -> Self {
        Self((ticks as i128 - FILETIME_UNIX_DIFF_TICKS) * NANOS_PER_TICK)
    }

    /// Converts to a Win32 `FILETIME` (100-ns ticks since 1601-01-01T00:00:00Z).
    pub const fn to_filetime(self) -> Option<u64> {
        let ticks = self.0.div_euclid(NANOS_PER_TICK) + FILETIME_UNIX_DIFF_TICKS;
        if ticks < 0 || ticks > u64::MAX as i128 {
            None
        } else {
            Some(ticks as u64)
        }
    }

    /// Converts from .NET UTC ticks (100-ns ticks since 0001-01-01T00:00:00Z).
    pub const fn from_dotnet_ticks(ticks: i64) -> Self {
        Self((ticks as i128 - DOTNET_UNIX_DIFF_TICKS) * NANOS_PER_TICK)
    }

    /// Converts to .NET UTC ticks (100-ns ticks since 0001-01-01T00:00:00Z).
    pub const fn to_dotnet_ticks(self) -> Option<i64> {
        let ticks = self.0.div_euclid(NANOS_PER_TICK) + DOTNET_UNIX_DIFF_TICKS;
        if ticks < 0 || ticks > i64::MAX as i128 {
            None
        } else {
            Some(ticks as i64)
        }
    }

    pub fn from_system_time(st: SystemTime) -> Self {
        match st.duration_since(UNIX_EPOCH) {
            Ok(d) => Self(d.as_secs() as i128 * NANOS_PER_SEC + d.subsec_nanos() as i128),
            Err(err) => {
                let d = err.duration();
                Self(-(d.as_secs() as i128 * NANOS_PER_SEC + d.subsec_nanos() as i128))
            }
        }
    }

    pub fn to_system_time(self) -> Option<SystemTime> {
        if self.0 >= 0 {
            let secs = (self.0 / NANOS_PER_SEC) as u64;
            let nanos = (self.0 % NANOS_PER_SEC) as u32;
            UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
        } else {
            let abs = self.0.checked_neg()?;
            let secs = (abs / NANOS_PER_SEC) as u64;
            let nanos = (abs % NANOS_PER_SEC) as u32;
            UNIX_EPOCH.checked_sub(Duration::new(secs, nanos))
        }
    }

    pub fn now() -> Self {
        Self::from_system_time(SystemTime::now())
    }

    pub const fn from_ymdhms_nanos(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        nanos: u32,
    ) -> Option<Self> {
        let Some(date) = DateOnly::new(year, month, day) else {
            return None;
        };
        if hour > 23 || minute > 59 || second > 59 || nanos >= 1_000_000_000 {
            return None;
        }
        let days = date.to_days_since_unix() as i128;
        let secs =
            days * SECS_PER_DAY + (hour as i128) * 3600 + (minute as i128) * 60 + (second as i128);
        Some(Self(secs * NANOS_PER_SEC + nanos as i128))
    }

    /// Decomposes into `(year, month, day, hour, minute, second, subsec_nanos)`.
    pub const fn to_ymdhms_nanos(self) -> (i32, u8, u8, u8, u8, u8, u32) {
        let days = self.0.div_euclid(NANOS_PER_DAY);
        let day_nanos = self.0.rem_euclid(NANOS_PER_DAY);
        let day_secs = (day_nanos / NANOS_PER_SEC) as u32;
        let nanos = (day_nanos % NANOS_PER_SEC) as u32;
        let hour = (day_secs / 3600) as u8;
        let minute = ((day_secs % 3600) / 60) as u8;
        let second = (day_secs % 60) as u8;
        let (y, m, d) = civil_from_days(days as i64);
        (y as i32, m as u8, d as u8, hour, minute, second, nanos)
    }

    /// The UTC calendar date of this timestamp.
    pub const fn date(self) -> DateOnly {
        let (y, m, d, _, _, _, _) = self.to_ymdhms_nanos();
        DateOnly {
            year: y,
            month: m,
            day: d,
        }
    }

    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration.as_nanos() as i128).map(Self)
    }

    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration.as_nanos() as i128).map(Self)
    }

    /// Non-negative elapsed duration since `earlier`, or `None` if `self < earlier`.
    pub fn duration_since(self, earlier: Self) -> Option<Duration> {
        let diff = self.0.checked_sub(earlier.0)?;
        if diff < 0 {
            return None;
        }
        let secs = u64::try_from(diff / NANOS_PER_SEC).ok()?;
        let nanos = (diff % NANOS_PER_SEC) as u32;
        Some(Duration::new(secs, nanos))
    }

    /// Signed difference in milliseconds (`self - earlier`).
    pub const fn millis_since(self, earlier: Self) -> i64 {
        ((self.0 - earlier.0) / NANOS_PER_MILLI) as i64
    }

    /// Signed difference in whole seconds (`self - earlier`).
    pub const fn secs_since(self, earlier: Self) -> i64 {
        ((self.0 - earlier.0) / NANOS_PER_SEC) as i64
    }

    /// Formats in .NET round-trip ISO-8601 `"O"` UTC format: `yyyy-MM-ddTHH:mm:ss.fffffff+00:00`.
    pub fn to_iso8601_o(self) -> String {
        let (y, mo, d, h, mi, s, nanos) = self.to_ymdhms_nanos();
        let frac7 = nanos / 100;
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{frac7:07}+00:00")
    }

    /// Formats in UTC ISO-8601 with `Z` suffix: `yyyy-MM-ddTHH:mm:ss.fffffffZ`.
    pub fn to_iso8601_z(self) -> String {
        let (y, mo, d, h, mi, s, nanos) = self.to_ymdhms_nanos();
        let frac7 = nanos / 100;
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{frac7:07}Z")
    }

    /// Parses an ISO-8601 timestamp (with `Z` or `[+-]HH:MM` / `[+-]HHMM` offset) into UTC.
    pub fn parse_iso8601(s: &str) -> Result<Self, TimeParseError> {
        let b = s.as_bytes();
        if b.len() < 20 {
            return Err(TimeParseError(format!("Invalid ISO-8601 timestamp '{s}'")));
        }
        if b[4] != b'-'
            || b[7] != b'-'
            || !matches!(b[10], b'T' | b't' | b' ')
            || b[13] != b':'
            || b[16] != b':'
        {
            return Err(TimeParseError(format!("Invalid ISO-8601 timestamp '{s}'")));
        }
        let year = parse_digits_i32(&s[0..4])?;
        let month = parse_digits_u8(&s[5..7])?;
        let day = parse_digits_u8(&s[8..10])?;
        let hour = parse_digits_u8(&s[11..13])?;
        let minute = parse_digits_u8(&s[14..16])?;
        let second = parse_digits_u8(&s[17..19])?;

        let mut pos = 19;
        let mut nanos: u32 = 0;
        if pos < b.len() && b[pos] == b'.' {
            pos += 1;
            let frac_start = pos;
            while pos < b.len() && b[pos].is_ascii_digit() {
                pos += 1;
            }
            let frac_len = pos - frac_start;
            if frac_len == 0 {
                return Err(TimeParseError(format!("Empty fractional seconds in '{s}'")));
            }
            let mut scale: u32 = 100_000_000;
            for &digit in &b[frac_start..pos] {
                if scale > 0 {
                    nanos += (digit - b'0') as u32 * scale;
                    scale /= 10;
                }
            }
        }

        let offset_secs: i128 = if pos < b.len() && matches!(b[pos], b'Z' | b'z') {
            pos += 1;
            0
        } else if pos < b.len() && matches!(b[pos], b'+' | b'-') {
            let sign: i128 = if b[pos] == b'+' { 1 } else { -1 };
            pos += 1;
            let rem = &s[pos..];
            let (oh, om) = if rem.len() == 5 && rem.as_bytes()[2] == b':' {
                (parse_digits_u8(&rem[0..2])?, parse_digits_u8(&rem[3..5])?)
            } else if rem.len() == 4 {
                (parse_digits_u8(&rem[0..2])?, parse_digits_u8(&rem[2..4])?)
            } else {
                return Err(TimeParseError(format!("Invalid timezone offset in '{s}'")));
            };
            if oh > 23 || om > 59 {
                return Err(TimeParseError(format!(
                    "Out-of-range timezone offset in '{s}'"
                )));
            }
            pos = b.len();
            sign * ((oh as i128) * 3600 + (om as i128) * 60)
        } else {
            return Err(TimeParseError(format!(
                "Missing timezone designator in '{s}'"
            )));
        };

        if pos != b.len() {
            return Err(TimeParseError(format!("Trailing characters in '{s}'")));
        }

        let base = Self::from_ymdhms_nanos(year, month, day, hour, minute, second, nanos)
            .ok_or_else(|| TimeParseError(format!("Out-of-range date/time in '{s}'")))?;
        // Local time = UTC + offset, so UTC = local - offset.
        Ok(Self(base.0 - offset_secs * NANOS_PER_SEC))
    }
}

impl Add<Duration> for UtcTime {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        Self(self.0 + rhs.as_nanos() as i128)
    }
}

impl Sub<Duration> for UtcTime {
    type Output = Self;

    fn sub(self, rhs: Duration) -> Self::Output {
        Self(self.0 - rhs.as_nanos() as i128)
    }
}

impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso8601_o())
    }
}

impl FromStr for UtcTime {
    type Err = TimeParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_iso8601(s)
    }
}

impl Serialize for UtcTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_iso8601_o())
    }
}

impl<'de> Deserialize<'de> for UtcTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        UtcTime::parse_iso8601(&s).map_err(serde::de::Error::custom)
    }
}

/// Pluggable clock matching .NET `TimeProvider`.
pub trait Clock: Send + Sync {
    fn now_utc(&self) -> UtcTime;

    /// Signed offset from UTC to local time in minutes (e.g. `-300` for UTC-5, `+60` for UTC+1).
    fn offset_minutes_local(&self) -> i32 {
        0
    }

    /// Today's local calendar date.
    fn today_local(&self) -> DateOnly {
        let offset_nanos = self.offset_minutes_local() as i128 * 60 * NANOS_PER_SEC;
        UtcTime(self.now_utc().unix_nanos() + offset_nanos).date()
    }
}

/// Function returning the OS local UTC offset in minutes (`zeroframe-win` registers this at startup).
pub type LocalOffsetFn = fn() -> i32;

static LOCAL_OFFSET_SOURCE: RwLock<Option<LocalOffsetFn>> = RwLock::new(None);

/// Registers the OS local timezone offset provider (called by `zeroframe-win` on startup).
pub fn set_local_offset_source(source: LocalOffsetFn) {
    if let Ok(mut guard) = LOCAL_OFFSET_SOURCE.write() {
        *guard = Some(source);
    }
}

/// Live system clock using `SystemTime::now()` and the registered local-offset hook (defaulting to UTC).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> UtcTime {
        UtcTime::now()
    }

    fn offset_minutes_local(&self) -> i32 {
        LOCAL_OFFSET_SOURCE
            .read()
            .ok()
            .and_then(|g| *g)
            .map(|f| f())
            .unwrap_or(0)
    }
}

/// Deterministic clock for tests and simulations.
#[derive(Debug)]
pub struct FixedClock {
    now: Mutex<UtcTime>,
    offset_minutes: i32,
}

impl FixedClock {
    pub fn new(now: UtcTime) -> Self {
        Self {
            now: Mutex::new(now),
            offset_minutes: 0,
        }
    }

    pub fn with_offset(now: UtcTime, offset_minutes: i32) -> Self {
        Self {
            now: Mutex::new(now),
            offset_minutes,
        }
    }

    pub fn set(&self, now: UtcTime) {
        if let Ok(mut guard) = self.now.lock() {
            *guard = now;
        }
    }

    pub fn advance(&self, delta: Duration) {
        if let Ok(mut guard) = self.now.lock() {
            *guard = *guard + delta;
        }
    }
}

impl Clock for FixedClock {
    fn now_utc(&self) -> UtcTime {
        *self.now.lock().expect("FixedClock lock poisoned")
    }

    fn offset_minutes_local(&self) -> i32 {
        self.offset_minutes
    }
}

/// Formats a batch ID as `yyyyMMdd-HHmmss-{hex8}`, e.g. `"20261028-142501-3fa9c27e"`.
pub fn format_batch_id(now_utc: UtcTime, hex8: &str) -> String {
    let (y, mo, d, h, mi, s, _) = now_utc.to_ymdhms_nanos();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{hex8}")
}

/// Generates a new batch ID using `clock` and 4 random bytes (8 lowercase hex digits).
pub fn new_batch_id(clock: &dyn Clock) -> String {
    format_batch_id(clock.now_utc(), &random_hex(4))
}

/// Validates batch IDs against `^\d{8}-\d{6}-(?:[0-9a-f]{4}|[0-9a-f]{8})$`.
pub fn is_valid_batch_id(id: &str) -> bool {
    let b = id.as_bytes();
    if b.len() != 20 && b.len() != 24 {
        return false;
    }
    if b[8] != b'-' || b[15] != b'-' {
        return false;
    }
    b[0..8].iter().all(|c| c.is_ascii_digit())
        && b[9..15].iter().all(|c| c.is_ascii_digit())
        && b[16..]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// Pluggable OS CSPRNG callback (`zeroframe-win` registers `BCryptGenRandom`).
pub type EntropyFn = fn(&mut [u8]);

static ENTROPY_SOURCE: RwLock<Option<EntropyFn>> = RwLock::new(None);
static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Registers a cryptographic entropy provider (e.g. Windows `BCryptGenRandom`).
pub fn set_entropy_source(source: EntropyFn) {
    if let Ok(mut guard) = ENTROPY_SOURCE.write() {
        *guard = Some(source);
    }
}

/// Fills `buf` with random bytes using the registered entropy source, or a pure-Rust
/// `RandomState` + timestamp + SHA-256 fallback when none is registered.
pub fn random_bytes(buf: &mut [u8]) {
    if let Ok(guard) = ENTROPY_SOURCE.read()
        && let Some(source) = *guard
    {
        source(buf);
        return;
    }

    let mut offset = 0;
    while offset < buf.len() {
        let state = RandomState::new();
        let mut h = state.build_hasher();
        let seq = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let now = UtcTime::now().unix_nanos();
        h.write_u64(seq);
        h.write_i128(now);
        let a = h.finish();

        let state2 = RandomState::new();
        let mut h2 = state2.build_hasher();
        h2.write_u64(a);
        h2.write_usize(offset);
        let b = h2.finish();

        let mut hasher = Sha256::new();
        hasher.update(a.to_le_bytes());
        hasher.update(b.to_le_bytes());
        hasher.update(seq.to_le_bytes());
        hasher.update(now.to_le_bytes());
        let digest = hasher.finalize();

        let take = (buf.len() - offset).min(digest.len());
        buf[offset..offset + take].copy_from_slice(&digest[..take]);
        offset += take;
    }
}

/// Generates `byte_len` random bytes formatted as `2 * byte_len` lowercase hex characters.
pub fn random_hex(byte_len: usize) -> String {
    let mut bytes = vec![0u8; byte_len];
    random_bytes(&mut bytes);
    let mut out = String::with_capacity(byte_len * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's proleptic Gregorian `days_from_civil`: returns days since 1970-01-01.
const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's proleptic Gregorian `civil_from_days`: inverse of `days_from_civil`.
const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn parse_digits_i32(s: &str) -> Result<i32, TimeParseError> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TimeParseError(format!("Expected digits, got '{s}'")));
    }
    s.parse::<i32>()
        .map_err(|_| TimeParseError(format!("Invalid integer '{s}'")))
}

fn parse_digits_u8(s: &str) -> Result<u8, TimeParseError> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TimeParseError(format!("Expected digits, got '{s}'")));
    }
    s.parse::<u8>()
        .map_err(|_| TimeParseError(format!("Invalid byte '{s}'")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_time_iso8601_roundtrips() {
        let t = UtcTime::parse_iso8601("2026-10-28T14:25:01.1234567+00:00").unwrap();
        assert_eq!(t.to_iso8601_o(), "2026-10-28T14:25:01.1234567+00:00");
        assert_eq!(t.to_iso8601_z(), "2026-10-28T14:25:01.1234567Z");

        let from_z = UtcTime::parse_iso8601("2026-10-28T14:25:01.1234567Z").unwrap();
        assert_eq!(t, from_z);

        let with_offset = UtcTime::parse_iso8601("2026-10-28T16:25:01.1234567+02:00").unwrap();
        assert_eq!(t, with_offset);

        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"2026-10-28T14:25:01.1234567+00:00\"");
        let back: UtcTime = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn filetime_and_dotnet_ticks_roundtrip() {
        let epoch = UtcTime::UNIX_EPOCH;
        assert_eq!(epoch.to_filetime(), Some(116_444_736_000_000_000));
        assert_eq!(UtcTime::from_filetime(116_444_736_000_000_000), epoch);
        assert_eq!(epoch.to_dotnet_ticks(), Some(621_355_968_000_000_000));
        assert_eq!(UtcTime::from_dotnet_ticks(621_355_968_000_000_000), epoch);

        let min_date = UtcTime::parse_iso8601("0001-01-01T00:00:00Z").unwrap();
        assert_eq!(min_date.to_dotnet_ticks(), Some(0));
        let max_date = UtcTime::parse_iso8601("9999-12-31T23:59:59.9999999Z").unwrap();
        assert_eq!(max_date.to_iso8601_o(), "9999-12-31T23:59:59.9999999+00:00");
    }

    #[test]
    fn date_only_roundtrip_and_leap_years() {
        let leap = DateOnly::from_str("2024-02-29").unwrap();
        assert_eq!(leap.to_string(), "2024-02-29");
        assert!(DateOnly::from_str("2023-02-29").is_err());
        assert_eq!(leap.add_days(1), DateOnly::new(2024, 3, 1));
        assert_eq!(
            DateOnly::parse_mdy("03/22/2024"),
            DateOnly::new(2024, 3, 22)
        );
    }

    #[test]
    fn batch_id_format_and_validation() {
        let t = UtcTime::parse_iso8601("2026-10-28T14:25:01Z").unwrap();
        let id = format_batch_id(t, "3fa9c27e");
        assert_eq!(id, "20261028-142501-3fa9c27e");
        assert!(is_valid_batch_id(&id));
        assert!(is_valid_batch_id("20261028-142501-3fa9"));
        assert!(!is_valid_batch_id("20261028-142501-3FA9C27E"));
        assert!(!is_valid_batch_id("../20261028-142501-3fa9"));
        assert!(!is_valid_batch_id("20261028-142501-3fa9c2"));
    }

    #[test]
    fn clock_local_date_shifts_with_offset() {
        let t = UtcTime::parse_iso8601("2026-10-28T23:30:00Z").unwrap();
        let clock = FixedClock::with_offset(t, 120);
        assert_eq!(clock.today_local(), DateOnly::new(2026, 10, 29).unwrap());
    }

    #[test]
    fn random_hex_generates_expected_length() {
        let hex = random_hex(4);
        assert_eq!(hex.len(), 8);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
}
