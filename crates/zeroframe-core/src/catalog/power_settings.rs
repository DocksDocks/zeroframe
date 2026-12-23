//! Power scheme GUIDs, processor power setting GUIDs, subgroup lookup, and Zeroframe power plan tokens.
//! Faithful Rust port of `Zeroframe.Core/Catalog/PowerSettings.cs` and `PowerSchemes` in
//! `Engine/Handlers/PowerHandlers.cs`.

use crate::model::{Guid, random_hex};

/// Well-known Windows power scheme GUIDs and Zeroframe plan description tokens (`PowerSchemes`).
pub struct PowerSchemes;

impl PowerSchemes {
    pub const BALANCED: Guid = Guid::parse_const("381b4222-f694-41f0-9685-ff5bb260df2e");
    pub const HIGH_PERFORMANCE: Guid = Guid::parse_const("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");

    /// Description of a plan Zeroframe makes, carrying the token of the change that made it.
    pub fn description(token: &str) -> String {
        format!("Made by Zeroframe ({token}).")
    }

    /// Parses the 16-hex-digit token from a plan description (`"Made by Zeroframe (<16-hex>)."`).
    /// Returns `None` when the description does not match the exact format.
    pub fn parse_token(description: &str) -> Option<String> {
        let inner = description
            .strip_prefix("Made by Zeroframe (")?
            .strip_suffix(").")?;
        if inner.len() == 16
            && inner
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Some(inner.to_owned())
        } else {
            None
        }
    }

    /// Alias matching C# `PowerSchemes.TokenOf(string?)`.
    pub fn token_of(description: Option<&str>) -> Option<String> {
        description.and_then(Self::parse_token)
    }

    /// Generates a new 16-character lowercase hex plan token.
    pub fn new_token() -> String {
        random_hex(8)
    }
}

/// Processor and system power settings Zeroframe reads or guards, by GUID (`PowerSettings`).
pub struct PowerSettings;

impl PowerSettings {
    /// Balanced power plan GUID (`SCHEME_BALANCED`).
    pub const BALANCED: Guid = PowerSchemes::BALANCED;
    /// High Performance power plan GUID (`SCHEME_MIN`).
    pub const HIGH_PERFORMANCE: Guid = PowerSchemes::HIGH_PERFORMANCE;

    /// Processor power management (`SUB_PROCESSOR`).
    pub const PROCESSOR_SUBGROUP: Guid = Guid::parse_const("54533251-82be-4824-96c1-47b60b740d00");

    /// `IDLEDISABLE`: 1 stops every core entering an idle state.
    pub const IDLE_DISABLE: Guid = Guid::parse_const("5d76a2ca-e8c0-402f-a133-2158492d58ad");

    /// `IDLESTATEMAX`, `IDLEPROMOTE`, `IDLEDEMOTE`, `IDLECHECK` and `IDLESCALING`: how Windows picks idle states.
    pub const IDLE_TUNING: [Guid; 5] = [
        Guid::parse_const("9943e905-9a30-4ec1-9b99-44dd3b76f7a2"),
        Guid::parse_const("7b224883-b3cc-4d79-819f-8374152cbe7c"),
        Guid::parse_const("4b92d758-5a24-4851-a470-815d78aee119"),
        Guid::parse_const("c4581c31-89ab-4597-8e2b-9c9cab440e6b"),
        Guid::parse_const("6c2993b0-8f48-481f-bcc6-00dd2742aa06"),
    ];

    /// `PERFBOOSTMODE`: 0 is Disabled on every platform type; 2 is Aggressive or Enabled.
    pub const BOOST_MODE: Guid = Guid::parse_const("be337238-0d82-4146-a960-4f3749d470c7");

    /// `PROCTHROTTLEMAX` (`MaxPerformance`): maximum processor state, 0-100 %.
    pub const MAX_STATE: Guid = Guid::parse_const("bc5038f7-23e0-4960-96da-33abaf5935ec");

    /// `PROCTHROTTLEMAX`, `PROCTHROTTLEMAX1`, and `PROCTHROTTLEMAX2` for efficiency classes 0, 1, and 2.
    pub const MAX_STATES: [Guid; 3] = [
        Self::MAX_STATE,
        Guid::parse_const("bc5038f7-23e0-4960-96da-33abaf5935ed"),
        Guid::parse_const("bc5038f7-23e0-4960-96da-33abaf5935ee"),
    ];

    /// `PROCTHROTTLEMIN` (`MinPerformance`): minimum processor state, 0-100 %.
    pub const MIN_STATE: Guid = Guid::parse_const("893dee8e-2bef-41e0-89c6-b55d0929964c");

    /// `PROCFREQMAX` (`MaxFrequency`): a cap in MHz; 0 means uncapped.
    pub const MAX_FREQUENCY: Guid = Guid::parse_const("75b0ae3f-bce0-45a7-8c89-c9611c25e100");

    /// `PROCFREQMAX`, `PROCFREQMAX1`, and `PROCFREQMAX2` for efficiency classes 0, 1, and 2.
    pub const MAX_FREQUENCIES: [Guid; 3] = [
        Self::MAX_FREQUENCY,
        Guid::parse_const("75b0ae3f-bce0-45a7-8c89-c9611c25e101"),
        Guid::parse_const("75b0ae3f-bce0-45a7-8c89-c9611c25e102"),
    ];

    /// `PERFEPP` (`PerfEnergyPreference`): 0 programs CPPC energy performance preference to favour performance.
    pub const ENERGY_PREFERENCE: Guid = Guid::parse_const("36687f9e-e3a5-4dbf-b1dc-15eb381c6863");

    /// `CPMINCORES`: core parking minimum cores, %.
    pub const CORE_PARKING_MIN_CORES: Guid =
        Guid::parse_const("0cc5b647-c1df-4637-891a-dec35c318583");

    /// PCI Express subgroup and Link State Power Management (ASPM).
    pub const PCI_EXPRESS_SUBGROUP: Guid =
        Guid::parse_const("501a4d13-42af-4429-9fd1-a8218c268e20");
    pub const LINK_STATE_POWER_MANAGEMENT: Guid =
        Guid::parse_const("ee12f906-d277-404b-b6da-e5fa1a576df5");

    /// USB settings subgroup and USB selective suspend setting.
    pub const USB_SUBGROUP: Guid = Guid::parse_const("2a737441-1930-4402-8d77-b2bebba308a3");
    pub const USB_SELECTIVE_SUSPEND: Guid =
        Guid::parse_const("48e6b7a6-50f5-4782-a5d4-53bb8f07e226");

    /// Hard disk subgroup and Turn off hard disk after.
    pub const DISK_SUBGROUP: Guid = Guid::parse_const("0012ee47-9041-4b5d-9b77-535fba8b1442");
    pub const DISK_IDLE: Guid = Guid::parse_const("6738e2c4-e8a5-4a42-b16a-e040e769756e");

    /// Wireless Adapter Settings subgroup and Power Saving Mode.
    pub const WIRELESS_SUBGROUP: Guid = Guid::parse_const("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1");
    pub const WIRELESS_POWER_SAVING: Guid =
        Guid::parse_const("12bbebe6-58d6-4636-95bb-3217ef867c1a");

    /// The user's timeouts, in seconds (0 is never), as `(subgroup, setting)`:
    /// `VIDEOIDLE` and `VIDEODIM` in `SUB_VIDEO`, `STANDBYIDLE` and `HIBERNATEIDLE` in `SUB_SLEEP`.
    pub const TIMEOUTS: [(Guid, Guid); 4] = [
        (
            Guid::parse_const("7516b95f-f776-4464-8c53-06167f40cc99"),
            Guid::parse_const("3c0bc021-c8a8-4e07-a973-6b14cbcb2b7e"),
        ),
        (
            Guid::parse_const("7516b95f-f776-4464-8c53-06167f40cc99"),
            Guid::parse_const("17aaa29b-8b43-4b94-aafe-35f64daaf1ee"),
        ),
        (
            Guid::parse_const("238c9fa8-0aad-41ed-83f4-97be242c8f20"),
            Guid::parse_const("29f6c1db-86da-48c5-9fdb-f2b67b1f44da"),
        ),
        (
            Guid::parse_const("238c9fa8-0aad-41ed-83f4-97be242c8f20"),
            Guid::parse_const("9d7815a6-7ee4-497e-8888-515a05f02364"),
        ),
    ];

    /// `(setting, subgroup)` table of every setting the catalog or scanner reads or writes.
    pub const SUBGROUPS: [(Guid, Guid); 15] = [
        (Self::CORE_PARKING_MIN_CORES, Self::PROCESSOR_SUBGROUP),
        (Self::IDLE_DISABLE, Self::PROCESSOR_SUBGROUP),
        (Self::BOOST_MODE, Self::PROCESSOR_SUBGROUP),
        (Self::MAX_STATE, Self::PROCESSOR_SUBGROUP),
        (Self::MAX_STATES[1], Self::PROCESSOR_SUBGROUP),
        (Self::MAX_STATES[2], Self::PROCESSOR_SUBGROUP),
        (Self::MIN_STATE, Self::PROCESSOR_SUBGROUP),
        (Self::MAX_FREQUENCY, Self::PROCESSOR_SUBGROUP),
        (Self::MAX_FREQUENCIES[1], Self::PROCESSOR_SUBGROUP),
        (Self::MAX_FREQUENCIES[2], Self::PROCESSOR_SUBGROUP),
        (Self::ENERGY_PREFERENCE, Self::PROCESSOR_SUBGROUP),
        (
            Self::LINK_STATE_POWER_MANAGEMENT,
            Self::PCI_EXPRESS_SUBGROUP,
        ),
        (Self::USB_SELECTIVE_SUSPEND, Self::USB_SUBGROUP),
        (Self::DISK_IDLE, Self::DISK_SUBGROUP),
        (Self::WIRELESS_POWER_SAVING, Self::WIRELESS_SUBGROUP),
    ];

    /// Looks up the expected subgroup for `setting`, if listed in [`Self::SUBGROUPS`].
    pub fn subgroup_for(setting: Guid) -> Option<Guid> {
        Self::SUBGROUPS
            .iter()
            .find(|&&(s, _)| s == setting)
            .map(|&(_, subgroup)| subgroup)
    }

    /// Why a power setting operation names the wrong subgroup or a setting the table lacks, or `None` when listed.
    pub fn subgroup_problem(subgroup: Guid, setting: Guid) -> Option<String> {
        match Self::subgroup_for(setting) {
            None => Some(format!(
                "power setting {setting} isn't in PowerSettings.Subgroups (read it with powercfg /qh)"
            )),
            Some(listed) if listed != subgroup => Some(format!(
                "power setting {setting} is in subgroup {listed}, not {subgroup}"
            )),
            Some(_) => None,
        }
    }
}

pub const BALANCED: Guid = PowerSchemes::BALANCED;
pub const HIGH_PERFORMANCE: Guid = PowerSchemes::HIGH_PERFORMANCE;
pub const PROCESSOR_SUBGROUP: Guid = PowerSettings::PROCESSOR_SUBGROUP;
pub const IDLE_DISABLE: Guid = PowerSettings::IDLE_DISABLE;
pub const IDLE_TUNING: [Guid; 5] = PowerSettings::IDLE_TUNING;
pub const BOOST_MODE: Guid = PowerSettings::BOOST_MODE;
pub const MAX_STATE: Guid = PowerSettings::MAX_STATE;
pub const MAX_STATES: [Guid; 3] = PowerSettings::MAX_STATES;
pub const MIN_STATE: Guid = PowerSettings::MIN_STATE;
pub const MAX_FREQUENCY: Guid = PowerSettings::MAX_FREQUENCY;
pub const MAX_FREQUENCIES: [Guid; 3] = PowerSettings::MAX_FREQUENCIES;
pub const ENERGY_PREFERENCE: Guid = PowerSettings::ENERGY_PREFERENCE;
pub const CORE_PARKING_MIN_CORES: Guid = PowerSettings::CORE_PARKING_MIN_CORES;
pub const TIMEOUTS: [(Guid, Guid); 4] = PowerSettings::TIMEOUTS;
pub const SUBGROUPS: [(Guid, Guid); 15] = PowerSettings::SUBGROUPS;

pub fn subgroup_problem(subgroup: Guid, setting: Guid) -> Option<String> {
    PowerSettings::subgroup_problem(subgroup, setting)
}

pub fn parse_token(description: &str) -> Option<String> {
    PowerSchemes::parse_token(description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subgroup_problem_validates_known_and_mismatched_pairs() {
        assert_eq!(
            subgroup_problem(PROCESSOR_SUBGROUP, CORE_PARKING_MIN_CORES),
            None
        );
        assert_eq!(
            subgroup_problem(
                PowerSettings::PCI_EXPRESS_SUBGROUP,
                PowerSettings::LINK_STATE_POWER_MANAGEMENT
            ),
            None
        );
        assert!(
            subgroup_problem(PowerSettings::USB_SUBGROUP, CORE_PARKING_MIN_CORES)
                .unwrap()
                .contains("is in subgroup")
        );
        assert!(
            subgroup_problem(PROCESSOR_SUBGROUP, Guid::ZERO)
                .unwrap()
                .contains("isn't in PowerSettings.Subgroups")
        );
    }

    #[test]
    fn power_scheme_tokens_round_trip_and_reject_malformed() {
        let token = PowerSchemes::new_token();
        assert_eq!(token.len(), 16);
        let desc = PowerSchemes::description(&token);
        assert_eq!(desc, format!("Made by Zeroframe ({token})."));
        assert_eq!(parse_token(&desc).as_deref(), Some(token.as_str()));

        assert_eq!(parse_token("Made by Zeroframe (ABCDEF0123456789)."), None);
        assert_eq!(parse_token("Made by Zeroframe (0123456789abcde)."), None);
        assert_eq!(parse_token("Made by Zeroframe (0123456789abcdef)"), None);
        assert_eq!(parse_token("Other plan"), None);
    }
}
