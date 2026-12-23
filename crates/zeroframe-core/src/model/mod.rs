//! Pure-Rust domain model: JSONC parsing, time/clock primitives, tweaks, operations, and registry values.

pub mod jsonc;
pub mod time;
pub mod tweak;

pub use jsonc::{parse_jsonc, parse_jsonc_value, strip_jsonc};
pub use time::{
    Clock, DateOnly, Duration, EntropyFn, FixedClock, LocalOffsetFn, SystemClock, TimeParseError,
    UtcTime, format_batch_id, is_valid_batch_id, new_batch_id, random_bytes, random_hex,
    set_entropy_source, set_local_offset_source,
};
pub use tweak::{
    BatchKind, DriverRestart, DriverSource, DriverUndo, EntryStatus, Evidence, ExcludedGame,
    FeatureState, Guid, GuidParseError, InterruptStatus, MsiKeys, MsiStatus, NvidiaAppTarget,
    NvidiaReplacedValue, OpStatus, Operation, QosProtocol, RegHive, RegKind, RegNative, RegValue,
    RegValueError, ServiceStart, ShellRestart, Source, Tier, Tweak, TweakPrefixes, TweakScope,
    TweakState, TweakStepStatus, VanguardStatus, hex_decode, hex_encode_lower, hex_encode_upper,
};
