//! Diagnostic scanner checking all 24 rules for harmful, Vanguard-risk, and placebo settings.
//! Faithful Rust port of `Zeroframe.Core/Scan/Scanner.cs`.

pub use crate::api::dto::Severity;
use crate::catalog::{Facts, NvidiaSettings, PowerSettings};
use crate::games::GameModules;
use crate::model::{
    Evidence, Guid, NvidiaReplacedValue, Operation, RegHive, RegKind, RegNative, Source, Tier,
    Tweak, TweakPrefixes, TweakScope, VanguardStatus,
};
use crate::platform::{
    BootElement, DriverInfo, NvidiaTypedValue, PlatformContext, PlatformError, PlatformResult,
    ScanSources,
};
use crate::scan::known_drivers::{DriverProblem, KnownDriver, KnownDrivers, file_name};
use crate::scan::nvidia_audit::{
    NvidiaAudit, NvidiaCacheFault, NvidiaCacheProfile, NvidiaCacheValue, NvidiaProfileRole,
};

/// A known-bad or pointless setting found on the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFinding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub current: String,
    pub expected: String,
    pub explanation: String,
    /// An undoable tweak that restores the default; `None` when only the user can fix it.
    pub fix: Option<Tweak>,
    /// What to do by hand when there is no automatic fix.
    pub instructions: Option<String>,
    pub sources: Vec<Source>,
}

/// Complete outcome of a [`Scanner::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub findings: Vec<ScanFinding>,
    pub skipped: Vec<String>,
}

impl ScanResult {
    /// The fix tweaks of the findings Zeroframe can fix itself.
    pub fn fixes(&self) -> Vec<Tweak> {
        self.findings.iter().filter_map(|f| f.fix.clone()).collect()
    }
}

fn severity_rank(s: Severity) -> u8 {
    match s {
        Severity::Harmful => 0,
        Severity::VanguardRisk => 1,
        Severity::Placebo => 2,
    }
}

struct RunCache {
    boot: Option<Vec<BootElement>>,
    drivers: Option<Vec<DriverInfo>>,
}

impl RunCache {
    fn new() -> Self {
        Self {
            boot: None,
            drivers: None,
        }
    }
}

struct ClassSetting {
    class: usize,
    setting: Guid,
    ac: Option<u32>,
    dc: Option<u32>,
}

impl ClassSetting {
    fn has(&self, bad: fn(u32) -> bool) -> bool {
        self.ac.is_some_and(bad) || self.dc.is_some_and(bad)
    }
}

/// Scans the machine for all 24 known harmful, Vanguard-risk, and placebo settings.
pub struct Scanner<'a> {
    platform: &'a PlatformContext,
    sources: &'a dyn ScanSources,
    applied_as_printed: bool,
}

impl<'a> Scanner<'a> {
    /// Starts the id of every fix tweak, which no selection ever includes.
    pub const FIX_PREFIX: &'static str = TweakPrefixes::SCAN;

    // Boot element types (`BcdOSLoaderElementTypes` / `BcdLibraryElementTypes`).
    pub const USE_PLATFORM_CLOCK: u32 = 0x2600_00A2;
    pub const USE_PLATFORM_TICK: u32 = 0x2600_00A4;
    pub const DISABLE_DYNAMIC_TICK: u32 = 0x2600_00A5;
    pub const TSC_SYNC_POLICY: u32 = 0x2500_00A6;
    pub const HYPERVISOR_LAUNCH_TYPE: u32 = 0x2500_00F0;
    pub const NO_INTEGRITY_CHECKS: u32 = 0x1600_0048;
    pub const TEST_SIGNING: u32 = 0x1600_0049;

    pub const MMCSS: &'static str =
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
    pub const PRIORITY_CONTROL: &'static str = r"SYSTEM\CurrentControlSet\Control\PriorityControl";
    pub const MEMORY_MANAGEMENT: &'static str =
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
    pub const TCPIP6: &'static str = r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters";
    /// Holds `UEFISecureBootEnabled`: 1 on, 0 off; absent on a legacy BIOS boot.
    pub const SECURE_BOOT_STATE: &'static str =
        r"SYSTEM\CurrentControlSet\Control\SecureBoot\State";
    pub const DEVICE_GUARD: &'static str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";
    pub const HVCI: &'static str =
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";

    pub const PROCESSOR_SUBGROUP: Guid = PowerSettings::PROCESSOR_SUBGROUP;
    pub const IDLE_DISABLE: Guid = PowerSettings::IDLE_DISABLE;

    /// Offload keywords whose `"0"` means disabled (Microsoft's enumeration keyword table).
    pub const OFFLOAD_KEYWORDS: &'static [&'static str] = &[
        "*RSS",
        "*IPChecksumOffloadIPv4",
        "*TCPChecksumOffloadIPv4",
        "*TCPChecksumOffloadIPv6",
        "*UDPChecksumOffloadIPv4",
        "*UDPChecksumOffloadIPv6",
        "*TCPUDPChecksumOffloadIPv4",
        "*TCPUDPChecksumOffloadIPv6",
        "*LsoV2IPv4",
        "*LsoV2IPv6",
    ];

    const CACHE_LIMIT: &'static str = "a limit that is large enough for the games that you play and not larger than your free disk space";

    pub fn new(platform: &'a PlatformContext, sources: &'a dyn ScanSources) -> Self {
        Self {
            platform,
            sources,
            applied_as_printed: false,
        }
    }

    pub fn with_applied_as_printed(
        platform: &'a PlatformContext,
        sources: &'a dyn ScanSources,
        applied_as_printed: bool,
    ) -> Self {
        Self {
            platform,
            sources,
            applied_as_printed,
        }
    }

    /// Runs all 24 diagnostic rules and returns findings sorted by severity (`Harmful`, `VanguardRisk`, `Placebo`).
    pub fn run(&self) -> ScanResult {
        self.run_rules(self.applied_as_printed, false)
    }

    /// Returns the exact same fix tweaks as [`Self::run`]'s `fixes()` while running only
    /// fix-capable rules, skipping manual-only PowerShell, WMI, driver, boot, and NVAPI checks.
    pub fn run_fixes(&self, applied_as_printed: bool) -> Vec<Tweak> {
        let with_nvidia_fixes = applied_as_printed || self.applied_as_printed;
        self.run_rules(with_nvidia_fixes, true).fixes()
    }

    fn run_rules(&self, with_nvidia_fixes: bool, fixes_only: bool) -> ScanResult {
        type RuleFn<'b> = fn(&Scanner<'b>, &mut RunCache, bool) -> PlatformResult<Vec<ScanFinding>>;

        let rules: [(&'static str, bool, bool, RuleFn<'a>); 24] = [
            ("Network throttling", false, true, |s, _, _| {
                s.network_throttling()
            }),
            ("Multimedia scheduler", false, true, |s, _, _| {
                s.system_responsiveness()
            }),
            ("CPU priority split", false, true, |s, _, _| {
                s.priority_separation()
            }),
            ("Page file", false, false, |s, _, _| s.page_file()),
            ("System cache", false, true, |s, _, _| {
                s.large_system_cache()
            }),
            ("CPU security mitigations", false, true, |s, _, _| {
                s.speculation_mitigations()
            }),
            ("CPU idle states", false, true, |s, _, _| s.idle_states()),
            ("Processor boost", false, true, |s, _, _| s.boost_disabled()),
            ("Maximum processor state", false, true, |s, _, _| {
                s.max_state_capped()
            }),
            ("Maximum processor frequency", false, false, |s, _, _| {
                s.max_frequency_capped()
            }),
            ("IPv6", false, true, |s, _, _| s.ipv6()),
            ("Network card offloads", false, true, |s, _, _| s.offloads()),
            ("Network card speed", false, true, |s, _, _| {
                s.speed_duplex()
            }),
            ("TCP auto-tuning", false, false, |s, _, _| s.auto_tuning()),
            ("Exploit protection", false, false, |s, _, _| {
                s.exploit_protection()
            }),
            ("Secure Boot", false, false, |s, _, _| s.secure_boot()),
            ("Memory integrity", false, false, |s, _, _| {
                s.memory_integrity()
            }),
            ("Drivers Vanguard rejects", false, false, |s, c, _| {
                s.vanguard_drivers(c)
            }),
            ("Vulnerable drivers", false, false, |s, c, _| {
                s.vulnerable_drivers(c)
            }),
            ("Refresh rate", false, true, |s, _, _| s.refresh_rate()),
            (
                "NVIDIA driver profiles",
                false,
                with_nvidia_fixes,
                |s, _, wf| s.nvidia_profiles(wf),
            ),
            ("Boot timer options", true, false, |s, c, _| {
                s.boot_timers(c)
            }),
            ("Boot signing options", true, false, |s, c, _| {
                s.boot_signing(c)
            }),
            ("TPM", true, false, |s, _, _| s.tpm()),
        ];

        let mut cache = RunCache::new();
        let mut findings = Vec::new();
        let mut skipped = Vec::new();

        for (name, needs_admin, can_fix, check) in rules {
            if fixes_only && !can_fix {
                continue;
            }
            if needs_admin && !self.platform.is_elevated {
                skipped.push(format!("{name}: needs admin"));
                continue;
            }
            match check(self, &mut cache, with_nvidia_fixes) {
                Ok(mut list) => findings.append(&mut list),
                Err(PlatformError::PermissionDenied(_)) => {
                    skipped.push(format!("{name}: needs admin"));
                }
                Err(err) => {
                    skipped.push(format!("{name}: {err}"));
                }
            }
        }

        findings.sort_by_key(|f| severity_rank(f.severity));
        ScanResult { findings, skipped }
    }

    // -----------------------------------------------------------------------
    // Rules 1 - 24
    // -----------------------------------------------------------------------

    fn network_throttling(&self) -> PlatformResult<Vec<ScanFinding>> {
        if self.dword(Self::MMCSS, "NetworkThrottlingIndex")? != Some(0xFFFF_FFFF) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "network-throttling".into(),
            title: "Network throttling turned off".into(),
            severity: Severity::Harmful,
            current: "NetworkThrottlingIndex = 0xFFFFFFFF".into(),
            expected: "10".into(),
            explanation: "A popular tweak that measurably raises the network driver's (NDIS) DPC latency instead of lowering it.".into(),
            fix: Some(fix_tweak(
                "network-throttling",
                "Network throttling back to 10",
                false,
                vec![set_dword(Self::MMCSS, "NetworkThrottlingIndex", 10)],
            )),
            instructions: None,
            sources: vec![src_throttling_research()],
        }])
    }

    fn system_responsiveness(&self) -> PlatformResult<Vec<ScanFinding>> {
        let Some(value) = self.dword(Self::MMCSS, "SystemResponsiveness")? else {
            return Ok(Vec::new());
        };
        if (10..100).contains(&value) {
            return Ok(Vec::new());
        }
        let fix = fix_tweak(
            "system-responsiveness",
            "SystemResponsiveness back to 20",
            false,
            vec![set_dword(Self::MMCSS, "SystemResponsiveness", 20)],
        );
        if value == 100 {
            Ok(vec![ScanFinding {
                id: "system-responsiveness".into(),
                title: "Multimedia scheduler turned off".into(),
                severity: Severity::Harmful,
                current: "SystemResponsiveness = 100".into(),
                expected: "20".into(),
                explanation: "A value of 100 disables MMCSS, the scheduler that keeps audio and game threads on time.".into(),
                fix: Some(fix),
                instructions: None,
                sources: vec![src_mmcss_doc()],
            }])
        } else {
            Ok(vec![ScanFinding {
                id: "system-responsiveness".into(),
                title: "SystemResponsiveness tweak does nothing".into(),
                severity: Severity::Placebo,
                current: format!("SystemResponsiveness = {value}"),
                expected: "20".into(),
                explanation: "Windows clamps values below 10 or above 100 to 20, so this setting has no effect.".into(),
                fix: Some(fix),
                instructions: None,
                sources: vec![src_mmcss_doc()],
            }])
        }
    }

    fn priority_separation(&self) -> PlatformResult<Vec<ScanFinding>> {
        let Some(value) = self.dword(Self::PRIORITY_CONTROL, "Win32PrioritySeparation")? else {
            return Ok(Vec::new());
        };
        if matches!(value, 0x2 | 0x26 | 0x18) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "priority-separation".into(),
            title: "Custom CPU priority split".into(),
            severity: Severity::Placebo,
            current: format!("Win32PrioritySeparation = 0x{value:X}"),
            expected: "0x2".into(),
            explanation: "Changes how CPU time is split between the active window and background work. No measured gain for games.".into(),
            fix: Some(fix_tweak(
                "priority-separation",
                "CPU priority split back to default",
                false,
                vec![set_dword(Self::PRIORITY_CONTROL, "Win32PrioritySeparation", 2)],
            )),
            instructions: None,
            sources: vec![src_priority_doc()],
        }])
    }

    fn page_file(&self) -> PlatformResult<Vec<ScanFinding>> {
        let raw =
            self.platform
                .registry
                .get(RegHive::Hklm, Self::MEMORY_MANAGEMENT, "PagingFiles")?;
        let files: Vec<String> = match raw.and_then(|v| v.to_native().ok()) {
            Some(RegNative::MultiString(multi)) => multi,
            Some(RegNative::String(single) | RegNative::ExpandString(single)) => vec![single],
            _ => Vec::new(),
        };
        if files.iter().any(|f| !f.trim().is_empty()) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "page-file-off".into(),
            title: "No page file".into(),
            severity: Severity::Harmful,
            current: "No page file on any drive".into(),
            expected: "System managed".into(),
            explanation: "Without one, Windows can't write a crash dump and the commit limit drops below your RAM size.".into(),
            fix: None,
            instructions: Some(
                "System Properties > Advanced > Performance Settings > Advanced > Virtual memory > Change: tick \"Automatically manage paging file size for all drives\", then restart.".into(),
            ),
            sources: vec![src_pagefile_doc()],
        }])
    }

    fn large_system_cache(&self) -> PlatformResult<Vec<ScanFinding>> {
        if self.dword(Self::MEMORY_MANAGEMENT, "LargeSystemCache")? != Some(1) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "large-system-cache".into(),
            title: "Large system cache on".into(),
            severity: Severity::Harmful,
            current: "LargeSystemCache = 1".into(),
            expected: "0".into(),
            explanation: "A file server setting: Windows favours the file cache's memory over programs'. 0, the default on a PC, favours programs.".into(),
            fix: Some(fix_tweak(
                "large-system-cache",
                "System cache back to default",
                true,
                vec![set_dword(Self::MEMORY_MANAGEMENT, "LargeSystemCache", 0)],
            )),
            instructions: None,
            sources: vec![src_system_cache_doc(), src_system_cache_defaults()],
        }])
    }

    fn speculation_mitigations(&self) -> PlatformResult<Vec<ScanFinding>> {
        let Some(value) = self.dword(Self::MEMORY_MANAGEMENT, "FeatureSettingsOverride")? else {
            return Ok(Vec::new());
        };
        if (value & 3) == 0 {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "speculation-mitigations-off".into(),
            title: "CPU security mitigations off".into(),
            severity: Severity::Harmful,
            current: format!("FeatureSettingsOverride = {value}"),
            expected: "Not set (Windows defaults)".into(),
            explanation: "Turns off Windows' protection against Spectre variant 2 and/or Meltdown."
                .into(),
            fix: Some(fix_tweak(
                "speculation-mitigations-off",
                "CPU security mitigations back on",
                true,
                vec![
                    delete_value(Self::MEMORY_MANAGEMENT, "FeatureSettingsOverride"),
                    delete_value(Self::MEMORY_MANAGEMENT, "FeatureSettingsOverrideMask"),
                ],
            )),
            instructions: None,
            sources: vec![src_speculation_doc()],
        }])
    }

    fn idle_states(&self) -> PlatformResult<Vec<ScanFinding>> {
        let scheme = self.platform.power.get_active()?;
        let ac =
            self.platform
                .power
                .read(scheme, Self::PROCESSOR_SUBGROUP, Self::IDLE_DISABLE, true)?;
        let dc = self.platform.power.read(
            scheme,
            Self::PROCESSOR_SUBGROUP,
            Self::IDLE_DISABLE,
            false,
        )?;
        fn disabled(v: u32) -> bool {
            v == 1
        }
        if ac != Some(1) && dc != Some(1) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "idle-disabled".into(),
            title: "CPU idle states off".into(),
            severity: Severity::Harmful,
            current: format!("Processor idle disable = 1 in the active power plan ({scheme})"),
            expected: "0".into(),
            explanation: "Stops cores entering idle states, so they run hot all the time and leave less headroom for boost clocks.".into(),
            fix: Some(fix_tweak(
                "idle-disabled",
                "CPU idle states back on",
                false,
                vec![processor_fix(
                    scheme,
                    Self::IDLE_DISABLE,
                    "Processor idle disable",
                    ac,
                    dc,
                    disabled,
                    0,
                )],
            )),
            instructions: None,
            sources: vec![src_power_doc()],
        }])
    }

    fn active_processor_setting(
        &self,
        setting: Guid,
    ) -> PlatformResult<(Guid, Option<u32>, Option<u32>)> {
        let scheme = self.platform.power.get_active()?;
        let (ac, dc) = self.processor_setting(scheme, setting)?;
        Ok((scheme, ac, dc))
    }

    fn processor_setting(
        &self,
        scheme: Guid,
        setting: Guid,
    ) -> PlatformResult<(Option<u32>, Option<u32>)> {
        let ac = self
            .platform
            .power
            .read(scheme, Self::PROCESSOR_SUBGROUP, setting, true)?;
        let dc = if self.platform.facts.contains(Facts::DESKTOP) {
            self.platform
                .power
                .read(scheme, Self::PROCESSOR_SUBGROUP, setting, false)?
        } else {
            None
        };
        Ok((ac, dc))
    }

    fn active_class_settings(
        &self,
        by_class: &[Guid],
    ) -> PlatformResult<(Guid, Vec<ClassSetting>)> {
        let scheme = self.platform.power.get_active()?;
        let mut classes = Vec::with_capacity(by_class.len());
        for (c, &setting) in by_class.iter().enumerate() {
            match self.processor_setting(scheme, setting) {
                Ok((ac, dc)) => classes.push(ClassSetting {
                    class: c,
                    setting,
                    ac,
                    dc,
                }),
                Err(PlatformError::PowerSettingMissing { .. }) if c > 0 => {
                    // No such efficiency class on this PC, so nothing of it to cap.
                }
                Err(err) => return Err(err),
            }
        }
        Ok((scheme, classes))
    }

    fn boost_disabled(&self) -> PlatformResult<Vec<ScanFinding>> {
        let (scheme, ac, dc) = self.active_processor_setting(PowerSettings::BOOST_MODE)?;
        fn off(v: u32) -> bool {
            v == 0
        }
        if ac != Some(0) && dc != Some(0) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "boost-disabled".into(),
            title: "Processor boost off".into(),
            severity: Severity::Harmful,
            current: format!(
                "{} in the active power plan ({scheme})",
                flagged("Processor performance boost mode", ac, dc, off)
            ),
            expected: "2 (Aggressive, or Enabled under autonomous CPPC)".into(),
            explanation: "Boost mode 0 is Disabled on every kind of processor, so cores never go above their base clock. Only the plan's base value is checked.".into(),
            fix: Some(fix_tweak(
                "boost-disabled",
                "Processor boost back on",
                false,
                vec![processor_fix(
                    scheme,
                    PowerSettings::BOOST_MODE,
                    "Processor performance boost mode",
                    ac,
                    dc,
                    off,
                    2,
                )],
            )),
            instructions: None,
            sources: vec![src_boost_doc()],
        }])
    }

    fn max_state_capped(&self) -> PlatformResult<Vec<ScanFinding>> {
        let (scheme, classes) = self.active_class_settings(&PowerSettings::MAX_STATES)?;
        fn capped(v: u32) -> bool {
            v < 100
        }
        let flagged_classes: Vec<&ClassSetting> =
            classes.iter().filter(|c| c.has(capped)).collect();
        if flagged_classes.is_empty() {
            return Ok(Vec::new());
        }
        let (note, docs) = class_note_and_sources(&flagged_classes, src_max_state_doc());
        let current_list = flagged_classes
            .iter()
            .map(|c| {
                flagged(
                    &class_label("Maximum processor state", "%", c.class),
                    c.ac,
                    c.dc,
                    capped,
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ops: Vec<Operation> = flagged_classes
            .iter()
            .map(|c| {
                processor_fix(
                    scheme,
                    c.setting,
                    &class_label("Maximum processor state", "%", c.class),
                    c.ac,
                    c.dc,
                    capped,
                    100,
                )
            })
            .collect();
        Ok(vec![ScanFinding {
            id: "max-state-capped".into(),
            title: "Processor state capped".into(),
            severity: Severity::Harmful,
            current: format!("{current_list} in the active power plan ({scheme})"),
            expected: "100".into(),
            explanation: format!(
                "Caps the cores below their full performance, boost included.{note} Only the plan's base value is checked."
            ),
            fix: Some(fix_tweak(
                "max-state-capped",
                "Full processor state back",
                false,
                ops,
            )),
            instructions: None,
            sources: docs,
        }])
    }

    fn max_frequency_capped(&self) -> PlatformResult<Vec<ScanFinding>> {
        let (scheme, classes) = self.active_class_settings(&PowerSettings::MAX_FREQUENCIES)?;
        fn is_set(v: u32) -> bool {
            v != 0
        }
        let flagged_classes: Vec<&ClassSetting> =
            classes.iter().filter(|c| c.has(is_set)).collect();
        if flagged_classes.is_empty() {
            return Ok(Vec::new());
        }
        let mut commands = Vec::new();
        for c in &flagged_classes {
            let alias = class_alias("PROCFREQMAX", c.class);
            if c.ac.is_some_and(is_set) {
                commands.push(format!(
                    "powercfg /setacvalueindex SCHEME_CURRENT SUB_PROCESSOR {alias} 0"
                ));
            }
            if c.dc.is_some_and(is_set) {
                commands.push(format!(
                    "powercfg /setdcvalueindex SCHEME_CURRENT SUB_PROCESSOR {alias} 0"
                ));
            }
        }
        commands.push("powercfg /setactive SCHEME_CURRENT".to_string());

        let (note, docs) = class_note_and_sources(&flagged_classes, src_max_frequency_doc());
        let current_list = flagged_classes
            .iter()
            .map(|c| {
                flagged(
                    &class_label("Maximum processor frequency", "MHz", c.class),
                    c.ac,
                    c.dc,
                    is_set,
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut instructions =
            "If the cap is below your CPU's boost clock, remove it: run each in an administrator terminal:"
                .to_string();
        for cmd in commands {
            instructions.push_str("\n  ");
            instructions.push_str(&cmd);
        }

        Ok(vec![ScanFinding {
            id: "max-frequency-capped".into(),
            title: "Processor frequency capped".into(),
            severity: Severity::Harmful,
            current: format!("{current_list} in the active power plan ({scheme})"),
            expected: "0, as High performance and Balanced ship (Learn doesn't say what 0 means)"
                .into(),
            explanation: format!(
                "A cap in MHz on the cores. It slows the CPU only when it is below the CPU's boost clock, which Windows doesn't report, so Zeroframe leaves it to you.{note} Only the plan's base value is checked."
            ),
            fix: None,
            instructions: Some(instructions),
            sources: docs,
        }])
    }

    fn ipv6(&self) -> PlatformResult<Vec<ScanFinding>> {
        let Some(value) = self.dword(Self::TCPIP6, "DisabledComponents")? else {
            return Ok(Vec::new());
        };
        if (value & 0x10) == 0 {
            return Ok(Vec::new());
        }
        let prefer_ipv4 = (value & 0x20) != 0;
        let op = if prefer_ipv4 {
            set_dword(Self::TCPIP6, "DisabledComponents", 0x20)
        } else {
            delete_value(Self::TCPIP6, "DisabledComponents")
        };
        Ok(vec![ScanFinding {
            id: "ipv6-disabled".into(),
            title: "IPv6 turned off".into(),
            severity: Severity::Harmful,
            current: format!("DisabledComponents = 0x{value:X}"),
            expected: if prefer_ipv4 {
                "0x20 (prefer IPv4)".into()
            } else {
                "Not set".into()
            },
            explanation: "Microsoft advises against disabling IPv6 because parts of Windows rely on it. To favour IPv4, 0x20 (prefer IPv4) is the supported setting.".into(),
            fix: Some(fix_tweak("ipv6-disabled", "IPv6 back on", true, vec![op])),
            instructions: None,
            sources: vec![src_ipv6_doc()],
        }])
    }

    fn offloads(&self) -> PlatformResult<Vec<ScanFinding>> {
        let mut off = Vec::new();
        for &kw in Self::OFFLOAD_KEYWORDS {
            for prop in self.platform.net_adapters.get(kw)? {
                if prop.value.as_deref() == Some("0")
                    && let Some(def) = &prop.default
                    && def != "0"
                {
                    off.push(prop);
                }
            }
        }
        if off.is_empty() {
            return Ok(Vec::new());
        }
        let current = off
            .iter()
            .map(|p| format!("{}: {} = 0", p.adapter, p.keyword))
            .collect::<Vec<_>>()
            .join(", ");
        let ops: Vec<Operation> = off
            .into_iter()
            .map(|p| Operation::NetAdapterProperty {
                adapter: Some(p.adapter),
                keyword: p.keyword,
                value: p.default.unwrap_or_default(),
            })
            .collect();
        Ok(vec![ScanFinding {
            id: "offloads-off".into(),
            title: "Network card offloads turned off".into(),
            severity: Severity::Harmful,
            current,
            expected: "Driver defaults".into(),
            explanation: "Moves checksum, segmentation and receive work from the network card onto the CPU; with RSS off, onto a single core.".into(),
            fix: Some(fix_tweak(
                "offloads-off",
                "Network card offloads back to driver defaults",
                false,
                ops,
            )),
            instructions: None,
            sources: vec![src_offload_doc()],
        }])
    }

    fn speed_duplex(&self) -> PlatformResult<Vec<ScanFinding>> {
        let forced: Vec<_> = self
            .platform
            .net_adapters
            .get("*SpeedDuplex")?
            .into_iter()
            .filter(|p| {
                !matches!(p.value.as_deref(), None | Some("0"))
                    && (p.valid_values.is_empty() || p.valid_values.iter().any(|v| v == "0"))
            })
            .collect();
        if forced.is_empty() {
            return Ok(Vec::new());
        }
        let current = forced
            .iter()
            .map(|p| {
                format!(
                    "{}: {} = {}",
                    p.adapter,
                    p.keyword,
                    p.value.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ops: Vec<Operation> = forced
            .into_iter()
            .map(|p| Operation::NetAdapterProperty {
                adapter: Some(p.adapter),
                keyword: p.keyword,
                value: "0".to_string(),
            })
            .collect();
        Ok(vec![ScanFinding {
            id: "speed-duplex-forced".into(),
            title: "Network card speed forced".into(),
            severity: Severity::Harmful,
            current,
            expected: "Auto Negotiation".into(),
            explanation: "A forced speed turns off auto-negotiation, so a router port left on auto can't detect the duplex: one end runs half duplex and the link loses packets.".into(),
            fix: Some(fix_tweak(
                "speed-duplex-forced",
                "Speed & Duplex back to Auto Negotiation",
                false,
                ops,
            )),
            instructions: None,
            sources: vec![src_offload_doc(), src_duplex_doc()],
        }])
    }

    fn auto_tuning(&self) -> PlatformResult<Vec<ScanFinding>> {
        let disabled: Vec<String> = self
            .sources
            .tcp_auto_tuning()?
            .into_iter()
            .filter(|(_, v)| v.eq_ignore_ascii_case("Disabled"))
            .map(|(k, _)| k)
            .collect();
        if disabled.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "autotuning-off".into(),
            title: "TCP auto-tuning off".into(),
            severity: Severity::Harmful,
            current: format!("Receive window auto-tuning disabled ({})", disabled.join(", ")),
            expected: "Normal".into(),
            explanation: "Stops the TCP receive window from growing, which caps download speed on fast or distant connections.".into(),
            fix: None,
            instructions: Some(
                "In an admin terminal: netsh interface tcp set global autotuninglevel=normal".into(),
            ),
            sources: vec![src_tcp_doc()],
        }])
    }

    fn exploit_protection(&self) -> PlatformResult<Vec<ScanFinding>> {
        const NAMES: [(&str, &str); 6] = [
            ("Cfg.Enable", "Control flow guard (CFG)"),
            ("Dep.Enable", "Data Execution Prevention (DEP)"),
            ("Aslr.BottomUp", "Bottom-up ASLR"),
            ("Aslr.HighEntropy", "High-entropy ASLR"),
            ("Sehop.Enable", "Validate exception chains (SEHOP)"),
            ("Heap.TerminateOnError", "Validate heap integrity"),
        ];
        let mitigations = self.sources.system_mitigations()?;
        let off: Vec<&str> = NAMES
            .iter()
            .filter(|&&(key, _)| {
                mitigations
                    .get(key)
                    .is_some_and(|v| v.eq_ignore_ascii_case("OFF"))
            })
            .map(|&(_, label)| label)
            .collect();
        if off.is_empty() {
            return Ok(Vec::new());
        }
        let cfg_off = off.contains(&"Control flow guard (CFG)");
        Ok(vec![ScanFinding {
            id: "exploit-protection-off".into(),
            title: "Exploit protection weakened".into(),
            severity: if cfg_off {
                Severity::VanguardRisk
            } else {
                Severity::Harmful
            },
            current: format!("Turned off system-wide: {}", off.join(", ")),
            expected: "Use default".into(),
            explanation: if cfg_off {
                "These protections stop memory-corruption exploits in every app, and Vanguard won't run with Control Flow Guard off (error VAN 9002).".into()
            } else {
                "These protections stop memory-corruption exploits in every app. Riot's fix for Vanguard error VAN 9002 sets them back to Use default too.".into()
            },
            fix: None,
            instructions: Some(
                "Windows Security > App & browser control > Exploit protection settings > System settings: set each listed item to \"Use default\".\nUnder Program settings, remove any entry for Riot Vanguard or a Riot game, then restart.".into(),
            ),
            sources: vec![src_exploit_doc(), src_van9002()],
        }])
    }

    fn secure_boot(&self) -> PlatformResult<Vec<ScanFinding>> {
        if self.dword(Self::SECURE_BOOT_STATE, "UEFISecureBootEnabled")? != Some(0) {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "secure-boot-off".into(),
            title: "Secure Boot off".into(),
            severity: Severity::VanguardRisk,
            current: "UEFISecureBootEnabled = 0".into(),
            expected: "On".into(),
            explanation: "Vanguard requires Secure Boot (error VAN 9003).".into(),
            fix: None,
            instructions: Some(
                "Turn on Secure Boot in the BIOS. It usually needs CSM (legacy boot support) turned off first.".into(),
            ),
            sources: vec![src_van9003()],
        }])
    }

    fn memory_integrity(&self) -> PlatformResult<Vec<ScanFinding>> {
        if self.dword(Self::HVCI, "Enabled")? != Some(1)
            || self.sources.memory_integrity_running()? != Some(false)
        {
            return Ok(Vec::new());
        }
        let Some(written) = self.sources.key_written(Self::HVCI)? else {
            return Ok(Vec::new());
        };
        if written >= self.sources.last_boot()? {
            return Ok(Vec::new());
        }
        Ok(vec![ScanFinding {
            id: "memory-integrity-not-running".into(),
            title: "Memory integrity didn't start".into(),
            severity: Severity::VanguardRisk,
            current: "Turned on, not running after a restart".into(),
            expected: "Running".into(),
            explanation: "Windows didn't start it at the last restart: an incompatible driver, or CPU virtualization off in the BIOS, stops it. Vanguard can require it before VALORANT launches (VAN: RESTRICTION).".into(),
            fix: None,
            instructions: Some(
                "Open Windows Security > Device security > Core isolation details. It names any incompatible driver.\n\
Get an updated driver from the device's maker, or remove the device or app that uses it, then restart.\n\
If it names none, check that CPU virtualization (SVM Mode on AMD, VT-x on Intel) is on in the BIOS.\n\
Can't fix it? Undo \"Memory integrity on\" in History, which also leaves it out of setup.\n\
In a terminal: zeroframe revert --all --tweak security.memory-integrity, then zeroframe select --exclude security.memory-integrity".into(),
            ),
            sources: vec![
                src_memory_integrity_doc(),
                src_core_isolation_doc(),
                src_van_restriction(),
            ],
        }])
    }

    fn vanguard_drivers(&self, cache: &mut RunCache) -> PlatformResult<Vec<ScanFinding>> {
        let found: Vec<(DriverInfo, &'static KnownDriver)> = self
            .known_drivers(cache, DriverProblem::BlocksVanguard)?
            .into_iter()
            .filter(|(d, _)| d.running)
            .collect();
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let current = found
            .iter()
            .map(|(d, k)| format!("{} ({})", file_name(&d.file), k.what))
            .collect::<Vec<_>>()
            .join(", ");
        let instructions = found
            .iter()
            .map(|(d, k)| format!("{}: {}", file_name(&d.file), k.fix_for(d)))
            .collect::<Vec<_>>()
            .join("\n");
        let sources = distinct_sources(found.iter().flat_map(|(_, k)| k.sources.iter()));
        Ok(vec![ScanFinding {
            id: "vanguard-oem-driver".into(),
            title: "Driver Vanguard won't run with".into(),
            severity: Severity::VanguardRisk,
            current,
            expected: "Microsoft's or a newer vendor driver".into(),
            explanation: "Riot lists these drivers as not meeting Vanguard's security requirements, so VALORANT stops with VAN: Incompatible OEM driver.".into(),
            fix: None,
            instructions: Some(instructions),
            sources,
        }])
    }

    fn vulnerable_drivers(&self, cache: &mut RunCache) -> PlatformResult<Vec<ScanFinding>> {
        let found: Vec<(DriverInfo, &'static KnownDriver)> = self
            .known_drivers(cache, DriverProblem::Vulnerable)?
            .into_iter()
            .filter(|(d, _)| d.file_exists)
            .collect();
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let current = found
            .iter()
            .map(|(d, _)| {
                format!(
                    "{} ({})",
                    file_name(&d.file),
                    if d.running { "running" } else { "installed" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut issues: Vec<&str> = Vec::new();
        for (_, k) in &found {
            if !issues.contains(&k.issue.as_str()) {
                issues.push(&k.issue);
            }
        }
        let instructions = found
            .iter()
            .map(|(d, k)| format!("{}: {}", file_name(&d.file), k.fix_for(d)))
            .collect::<Vec<_>>()
            .join("\n");
        let sources = distinct_sources(found.iter().flat_map(|(_, k)| k.sources.iter()));
        Ok(vec![ScanFinding {
            id: "vulnerable-driver".into(),
            title: "Driver with a known security hole".into(),
            severity: Severity::Harmful,
            current,
            expected: "Not installed".into(),
            explanation: issues.join(" "),
            fix: None,
            instructions: Some(instructions),
            sources,
        }])
    }

    fn refresh_rate(&self) -> PlatformResult<Vec<ScanFinding>> {
        let slow: Vec<_> = self
            .sources
            .displays()?
            .into_iter()
            .filter(|d| !d.is_virtual() && d.refresh_hz < (d.max_refresh_hz - 1) as f64)
            .collect();
        if slow.is_empty() {
            return Ok(Vec::new());
        }
        let current = slow
            .iter()
            .map(|d| format!("{} at {} Hz", d.name, format_hz(d.refresh_hz)))
            .collect::<Vec<_>>()
            .join(", ");
        let expected = slow
            .iter()
            .map(|d| format!("{} Hz", d.max_refresh_hz))
            .collect::<Vec<_>>()
            .join(", ");
        let mut fix = fix_tweak(
            "refresh-below-max",
            "Every monitor at its top refresh rate",
            false,
            vec![Operation::DisplayRefresh {
                requires_closed: GameModules::processes(),
            }],
        );
        fix.scope = TweakScope::User;
        fix.description = "Sets the top rate on offer".to_string();

        Ok(vec![ScanFinding {
            id: "refresh-below-max".into(),
            title: "Monitor below its top refresh rate".into(),
            severity: Severity::Harmful,
            current,
            expected,
            explanation: "Every frame waits for the screen: at 60 Hz a new image appears every 16.7 ms, at 240 Hz every 4.2 ms.".into(),
            fix: Some(fix),
            instructions: None,
            sources: vec![src_refresh_doc()],
        }])
    }

    fn nvidia_profiles(&self, with_fixes: bool) -> PlatformResult<Vec<ScanFinding>> {
        if !self.platform.nvidia.is_available() {
            return Ok(Vec::new());
        }
        let snapshot = NvidiaAudit::read(self.platform.nvidia.as_ref(), false)?;
        let mut findings = Vec::new();
        for profile in NvidiaAudit::problems(&snapshot) {
            let (fix, no_fix) = if with_fixes {
                self.cache_fix(&profile)
            } else {
                (None, None)
            };
            let problems = profile.problems();
            let steps: Vec<String> = problems
                .iter()
                .filter(|v| fix.is_none() || v.fault != Some(NvidiaCacheFault::Off))
                .map(|v| cache_step(&profile, v))
                .collect();

            let mut explanation_parts: Vec<String> = Vec::new();
            for v in &problems {
                if let Some(why) = v.why()
                    && !explanation_parts.iter().any(|s| s == why)
                {
                    explanation_parts.push(why.to_string());
                }
            }
            if let Some(stmt) = profile.statement() {
                explanation_parts.push(stmt.to_string());
            }
            if let Some(nf) = no_fix {
                explanation_parts.push(nf);
            }

            let current_vals = problems
                .iter()
                .map(|v| format!("{} = {}", v.setting(), v.value_text()))
                .collect::<Vec<_>>()
                .join(", ");
            let expected_vals = problems
                .iter()
                .map(|v| cache_expected(v))
                .collect::<Vec<_>>()
                .join(", ");

            findings.push(ScanFinding {
                id: profile.finding_id.clone(),
                title: cache_title(&profile),
                severity: Severity::Harmful,
                current: format!("{}: {current_vals}", cache_profile(&profile)),
                expected: expected_vals,
                explanation: explanation_parts.join(" "),
                fix,
                instructions: if steps.is_empty() {
                    None
                } else {
                    Some(steps.join("\n"))
                },
                sources: vec![NvidiaAudit::control_panel_help()],
            });
        }
        Ok(findings)
    }

    fn cache_fix(&self, profile: &NvidiaCacheProfile) -> (Option<Tweak>, Option<String>) {
        let cache_on = NvidiaSettings::PS_SHADERDISKCACHE
            .values
            .iter()
            .find(|v| v.name == "ON")
            .expect("PS_SHADERDISKCACHE has ON");
        let cache_off = NvidiaSettings::PS_SHADERDISKCACHE
            .values
            .iter()
            .find(|v| v.name == "OFF")
            .expect("PS_SHADERDISKCACHE has OFF");

        if profile.role != NvidiaProfileRole::Game || profile.games.len() != 1 {
            return (None, None);
        }
        let game = &profile.games[0];
        let has_off_with_on_default = profile.problems().iter().any(|v| {
            v.fault == Some(NvidiaCacheFault::Off)
                && v.default == Some(NvidiaTypedValue::Dword(cache_on.value))
        });
        if !has_off_with_on_default {
            return (None, None);
        }

        let certified = match self
            .platform
            .nvidia
            .read_app(&game.program, NvidiaSettings::PS_SHADERDISKCACHE.id)
        {
            Ok(c) => c,
            Err(err) => {
                let reason = NvidiaAudit::printable(&err.to_string());
                let suffix = if reason.ends_with('.') { "" } else { "." };
                return (
                    None,
                    Some(format!(
                        "Zeroframe could not check the profile for an automatic fix: {reason}{suffix}"
                    )),
                );
            }
        };

        if certified.target.profile != profile.profile
            || certified.user_value() != Some(cache_off.value)
        {
            return (None, None);
        }

        let op = Operation::NvidiaSetting {
            app: Some(game.program.clone()),
            setting: NvidiaSettings::PS_SHADERDISKCACHE.name.to_string(),
            value: cache_on.name.to_string(),
            also_done: Vec::new(),
            replaces: Some(NvidiaReplacedValue {
                target: certified.target,
                value: cache_off.name.to_string(),
            }),
        };
        let mut fix = fix_tweak(
            &profile.finding_id,
            &format!("Shader Cache back to On for {}", game.name),
            false,
            vec![op],
        );
        fix.description = "Sets Shader Cache to On, the NVIDIA default".to_string();
        (Some(fix), None)
    }

    fn boot_timers(&self, cache: &mut RunCache) -> PlatformResult<Vec<ScanFinding>> {
        let boot = self.boot(cache)?.to_vec();
        let mut set: Vec<(&str, String)> = Vec::new();
        if boot_flag(&boot, Self::USE_PLATFORM_CLOCK) {
            set.push(("useplatformclock", "useplatformclock = Yes".into()));
        }
        if boot_flag(&boot, Self::USE_PLATFORM_TICK) {
            set.push(("useplatformtick", "useplatformtick = Yes".into()));
        }
        if boot_flag(&boot, Self::DISABLE_DYNAMIC_TICK) {
            set.push(("disabledynamictick", "disabledynamictick = Yes".into()));
        }
        if let Some(policy) = boot_number(&boot, Self::TSC_SYNC_POLICY)
            && policy != 0
        {
            let label = if policy == 1 { "Legacy" } else { "Enhanced" };
            set.push(("tscsyncpolicy", format!("tscsyncpolicy = {label}")));
        }

        let mut findings = Vec::new();
        if !set.is_empty() {
            let current = set
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let mut instructions = "In an admin terminal, run each, then restart:".to_string();
            for (name, _) in &set {
                instructions.push_str(&format!("\n  bcdedit /deletevalue {{current}} {name}"));
            }
            findings.push(ScanFinding {
                id: "boot-debug-timers".into(),
                title: "Debug timer options in boot config".into(),
                severity: Severity::Harmful,
                current,
                expected: "Not set".into(),
                explanation: "Microsoft documents these boot options for debugging only; Windows picks the best timer source by itself.".into(),
                fix: None,
                instructions: Some(instructions),
                sources: vec![src_bcd_doc()],
            });
        }

        if boot_number(&boot, Self::HYPERVISOR_LAUNCH_TYPE) == Some(0)
            && (self.dword(Self::DEVICE_GUARD, "EnableVirtualizationBasedSecurity")? == Some(1)
                || self.dword(Self::HVCI, "Enabled")? == Some(1))
        {
            findings.push(ScanFinding {
                id: "hypervisor-off".into(),
                title: "Hypervisor turned off at boot".into(),
                severity: Severity::Harmful,
                current: "hypervisorlaunchtype = Off while Memory Integrity or VBS is turned on"
                    .into(),
                expected: "Auto".into(),
                explanation: "Memory Integrity and virtualization-based security are switched on but can't run without the hypervisor, so they are silently off.".into(),
                fix: None,
                instructions: Some(
                    "In an admin terminal: bcdedit /set {current} hypervisorlaunchtype auto, then restart.".into(),
                ),
                sources: vec![src_bcd_doc()],
            });
        }

        Ok(findings)
    }

    fn boot_signing(&self, cache: &mut RunCache) -> PlatformResult<Vec<ScanFinding>> {
        let boot = self.boot(cache)?;
        let mut commands = Vec::new();
        let mut current = Vec::new();
        if boot_flag(boot, Self::TEST_SIGNING) {
            current.push("testsigning = Yes");
            commands.push("bcdedit /set {current} testsigning off");
        }
        if boot_flag(boot, Self::NO_INTEGRITY_CHECKS) {
            current.push("nointegritychecks = Yes");
            commands.push("bcdedit /deletevalue {current} nointegritychecks");
        }
        if current.is_empty() {
            return Ok(Vec::new());
        }
        let mut instructions = "BitLocker checks these boot settings, so suspend BitLocker first if it's on (Manage BitLocker > Suspend protection). Then in an admin terminal, run each and restart:".to_string();
        for cmd in commands {
            instructions.push_str("\n  ");
            instructions.push_str(cmd);
        }
        Ok(vec![ScanFinding {
            id: "unsigned-drivers-allowed".into(),
            title: "Driver signature checks off".into(),
            severity: Severity::VanguardRisk,
            current: current.join(", "),
            expected: "Off".into(),
            explanation: "Lets kernel drivers load without a valid signature.".into(),
            fix: None,
            instructions: Some(instructions),
            sources: vec![src_bcd_doc(), src_bitlocker_bcd_doc()],
        }])
    }

    fn tpm(&self) -> PlatformResult<Vec<ScanFinding>> {
        let tpm = self.sources.tpm()?;
        let problem = match tpm {
            None => Some("No TPM found".to_string()),
            Some(t) if !t.enabled || !t.activated => Some("TPM is turned off".to_string()),
            Some(t) if !t.spec_version.trim_start().starts_with("2.") => {
                let first = t.spec_version.split(',').next().unwrap_or("").trim();
                Some(format!("TPM version {first}"))
            }
            Some(_) => None,
        };
        let Some(current) = problem else {
            return Ok(Vec::new());
        };
        Ok(vec![ScanFinding {
            id: "tpm-missing".into(),
            title: "No usable TPM 2.0".into(),
            severity: Severity::VanguardRisk,
            current,
            expected: "TPM 2.0, enabled".into(),
            explanation: "Vanguard requires TPM 2.0 (error VAN 9001).".into(),
            fix: None,
            instructions: Some(
                "Turn on the firmware TPM in the BIOS: fTPM on AMD boards, PTT on Intel boards."
                    .into(),
            ),
            sources: vec![src_van9001()],
        }])
    }

    // -----------------------------------------------------------------------
    // Cached per-run readers and registry helpers
    // -----------------------------------------------------------------------

    fn boot<'b>(&self, cache: &'b mut RunCache) -> PlatformResult<&'b [BootElement]> {
        if cache.boot.is_none() {
            let elements = self.sources.boot_elements(&[
                Self::USE_PLATFORM_CLOCK,
                Self::USE_PLATFORM_TICK,
                Self::DISABLE_DYNAMIC_TICK,
                Self::TSC_SYNC_POLICY,
                Self::HYPERVISOR_LAUNCH_TYPE,
                Self::NO_INTEGRITY_CHECKS,
                Self::TEST_SIGNING,
            ])?;
            cache.boot = Some(elements);
        }
        Ok(cache.boot.as_deref().unwrap_or(&[]))
    }

    fn known_drivers(
        &self,
        cache: &mut RunCache,
        problem: DriverProblem,
    ) -> PlatformResult<Vec<(DriverInfo, &'static KnownDriver)>> {
        if cache.drivers.is_none() {
            cache.drivers = Some(self.sources.drivers()?);
        }
        let drivers = cache.drivers.as_deref().unwrap_or(&[]);
        Ok(drivers
            .iter()
            .filter_map(|d| {
                let k = KnownDrivers::find(d)?;
                (k.problem == problem).then(|| (d.clone(), k))
            })
            .collect())
    }

    fn dword(&self, path: &str, name: &str) -> PlatformResult<Option<u32>> {
        let Some(val) = self.platform.registry.get(RegHive::Hklm, path, name)? else {
            return Ok(None);
        };
        Ok(match val.to_native().ok() {
            Some(RegNative::Dword(v)) => Some(v),
            Some(RegNative::String(s) | RegNative::ExpandString(s)) => s.trim().parse::<u32>().ok(),
            _ => None,
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn boot_flag(boot: &[BootElement], elem_type: u32) -> bool {
    boot.iter()
        .any(|e| e.element_type == elem_type && e.boolean == Some(true))
}

fn boot_number(boot: &[BootElement], elem_type: u32) -> Option<u64> {
    boot.iter()
        .find(|e| e.element_type == elem_type)
        .and_then(|e| e.integer)
}

fn class_label(what: &str, unit: &str, class: usize) -> String {
    if class == 0 {
        format!("{what} ({unit})")
    } else {
        format!("{what} for efficiency class {class} ({unit})")
    }
}

fn class_alias(alias: &str, class: usize) -> String {
    if class == 0 {
        alias.to_string()
    } else {
        format!("{alias}{class}")
    }
}

fn class_note_and_sources(flagged: &[&ClassSetting], doc: Source) -> (&'static str, Vec<Source>) {
    if flagged.iter().any(|c| c.class > 0) {
        (
            " On a hybrid CPU, efficiency class 0 holds its most efficient cores and a higher class faster ones.",
            vec![doc, src_efficiency_class_doc()],
        )
    } else {
        ("", vec![doc])
    }
}

fn processor_fix(
    scheme: Guid,
    setting: Guid,
    label: &str,
    ac: Option<u32>,
    dc: Option<u32>,
    bad: fn(u32) -> bool,
    good: u32,
) -> Operation {
    Operation::PowerSetting {
        scheme,
        subgroup: Scanner::PROCESSOR_SUBGROUP,
        setting,
        label: label.to_string(),
        ac: ac.filter(|&a| bad(a)).map(|_| good),
        dc: dc.filter(|&d| bad(d)).map(|_| good),
    }
}

fn flagged(what: &str, ac: Option<u32>, dc: Option<u32>, bad: fn(u32) -> bool) -> String {
    let mut parts = Vec::new();
    if let Some(a) = ac
        && bad(a)
    {
        parts.push(format!("{what} = {a} on AC"));
    }
    if let Some(d) = dc
        && bad(d)
    {
        parts.push(format!("{what} = {d} on DC"));
    }
    parts.join(", ")
}

fn set_dword(path: &str, name: &str, value: u32) -> Operation {
    Operation::Registry {
        hive: RegHive::Hklm,
        path: path.to_string(),
        name: name.to_string(),
        reg_type: RegKind::Dword,
        value: Some(serde_json::Value::from(value)),
        delete: false,
    }
}

fn delete_value(path: &str, name: &str) -> Operation {
    Operation::Registry {
        hive: RegHive::Hklm,
        path: path.to_string(),
        name: name.to_string(),
        reg_type: RegKind::Dword,
        value: None,
        delete: true,
    }
}

fn fix_tweak(id: &str, title: &str, reboot: bool, operations: Vec<Operation>) -> Tweak {
    Tweak {
        id: format!("{}{id}", Scanner::FIX_PREFIX),
        category: "scan".to_string(),
        title: title.to_string(),
        description: "Restores the Windows default".to_string(),
        evidence: Evidence::Recommended,
        tier: Tier::Safe,
        vanguard: VanguardStatus::Safe,
        scope: TweakScope::Machine,
        requires_reboot: reboot,
        profiles: vec![],
        applies_when: vec![],
        depends_on: vec![],
        ask_in_setup: false,
        loses: None,
        suggest_remove: false,
        evidence_note: "Undoes a setting the scanner found.".to_string(),
        undo_note: "Puts back the value that was there before.".to_string(),
        sources: vec![],
        operations,
    }
}

fn cache_title(profile: &NvidiaCacheProfile) -> String {
    let problems = profile.problems();
    let what = if problems
        .iter()
        .any(|v| v.fault == Some(NvidiaCacheFault::Off))
    {
        "NVIDIA shader cache off"
    } else if problems
        .iter()
        .any(|v| v.fault == Some(NvidiaCacheFault::NoSize))
    {
        "NVIDIA shader cache size 0"
    } else {
        "NVIDIA shader cache limit below the default"
    };
    match profile.role {
        NvidiaProfileRole::Global => format!("{what} in the global profile"),
        NvidiaProfileRole::Base => format!("{what} in the base profile"),
        NvidiaProfileRole::Game => {
            let names = profile
                .games
                .iter()
                .map(|g| g.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{what} for {names}")
        }
    }
}

fn cache_profile(profile: &NvidiaCacheProfile) -> String {
    let name = NvidiaAudit::printable(&profile.profile);
    match profile.role {
        NvidiaProfileRole::Global => format!("Global profile \"{name}\""),
        NvidiaProfileRole::Base => format!("Base profile \"{name}\" under the global preset"),
        NvidiaProfileRole::Game => {
            let names = profile
                .games
                .iter()
                .map(|g| g.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("Profile \"{name}\" of {names}")
        }
    }
}

fn cache_expected(value: &NvidiaCacheValue) -> String {
    let cache_on_label = NvidiaSettings::PS_SHADERDISKCACHE
        .values
        .iter()
        .find(|v| v.name == "ON")
        .map(|v| v.label)
        .unwrap_or("On");
    if value.fault == Some(NvidiaCacheFault::Off) {
        return format!("{} = {cache_on_label}", value.setting());
    }
    if matches!(value.default, Some(NvidiaTypedValue::Dword(v)) if v > 0) {
        return format!(
            "{} of at least {} (the driver default)",
            value.setting(),
            value.default_text().unwrap_or_default()
        );
    }
    format!("{} above 0", value.setting())
}

fn cache_step(profile: &NvidiaCacheProfile, value: &NvidiaCacheValue) -> String {
    let cache_on_label = NvidiaSettings::PS_SHADERDISKCACHE
        .values
        .iter()
        .find(|v| v.name == "ON")
        .map(|v| v.label)
        .unwrap_or("On");
    let found = format!(
        "{} = {} in the profile \"{}\": ",
        value.setting(),
        value.value_text(),
        NvidiaAudit::printable(&profile.profile)
    );
    if value.fault == Some(NvidiaCacheFault::Off) {
        return format!(
            "{found}in NVIDIA Profile Inspector, open that profile and set {} to {cache_on_label}.",
            value.setting()
        );
    }
    let limit = Scanner::CACHE_LIMIT;
    match profile.role {
        NvidiaProfileRole::Global => format!(
            "{found}in the NVIDIA Control Panel, open Manage 3D settings > Global Settings and set Shader Cache Size to {limit}."
        ),
        NvidiaProfileRole::Base => format!(
            "{found}in NVIDIA Profile Inspector, open that profile and set {} to {limit}.",
            value.setting()
        ),
        NvidiaProfileRole::Game => {
            let games = profile
                .games
                .iter()
                .map(|g| g.name.as_str())
                .collect::<Vec<_>>()
                .join(" or ");
            format!(
                "{found}in the NVIDIA Control Panel, open Manage 3D settings > Program Settings, select {games}, and set Shader Cache Size to {limit}. If the Control Panel does not show Shader Cache Size for {games}, open that profile in NVIDIA Profile Inspector and set {} to that limit.",
                value.setting()
            )
        }
    }
}

fn distinct_sources<'a>(iter: impl IntoIterator<Item = &'a Source>) -> Vec<Source> {
    let mut out = Vec::new();
    for s in iter {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// Formats `hz` like .NET `ToString("0.##", CultureInfo.InvariantCulture)`.
fn format_hz(hz: f64) -> String {
    let formatted = format!("{hz:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

// ---------------------------------------------------------------------------
// Source definitions
// ---------------------------------------------------------------------------

fn src_mmcss_doc() -> Source {
    Source {
        label: "Microsoft: Multimedia Class Scheduler Service".into(),
        url: "https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service".into(),
    }
}
fn src_throttling_research() -> Source {
    Source {
        label: "djdallmann GamingPCSetup: NetworkThrottlingIndex (NDIS DPC latency)".into(),
        url: "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md".into(),
    }
}
fn src_priority_doc() -> Source {
    Source {
        label: "Microsoft: Win32PrioritySeparation".into(),
        url: "https://learn.microsoft.com/en-us/previous-versions/cc976120(v=technet.10)".into(),
    }
}
fn src_system_cache_doc() -> Source {
    Source {
        label: "Microsoft: Understanding memory and the file system cache (LargeSystemCache)".into(),
        url: "https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc938576(v=technet.10)".into(),
    }
}
fn src_system_cache_defaults() -> Source {
    Source {
        label: "Microsoft: LargeSystemCache option (client 0, server 1)".into(),
        url: "https://learn.microsoft.com/en-us/archive/blogs/sankim/largesystemcache".into(),
    }
}
fn src_pagefile_doc() -> Source {
    Source {
        label: "Microsoft: How to determine the appropriate page file size".into(),
        url: "https://learn.microsoft.com/en-us/troubleshoot/windows-client/performance/how-to-determine-the-appropriate-page-file-size-for-64-bit-versions-of-windows".into(),
    }
}
fn src_speculation_doc() -> Source {
    Source {
        label: "Microsoft KB4073119: speculative execution mitigations".into(),
        url: "https://support.microsoft.com/en-us/topic/windows-client-guidance-for-it-pros-to-protect-against-silicon-based-microarchitectural-and-speculative-execution-side-channel-vulnerabilities-35820a8a-ae13-1299-88cc-357f104f5b11".into(),
    }
}
fn src_power_doc() -> Source {
    Source {
        label: "Microsoft: Processor power management options".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/configure-processor-power-management-options".into(),
    }
}
fn src_boost_doc() -> Source {
    Source {
        label: "Microsoft: PERFBOOSTMODE".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-perfboostmode".into(),
    }
}
fn src_max_state_doc() -> Source {
    Source {
        label: "Microsoft: MaxPerformance (maximum processor state)".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-maxperformance".into(),
    }
}
fn src_max_frequency_doc() -> Source {
    Source {
        label: "Microsoft: MaxFrequency".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/customize/power-settings/options-for-perf-state-engine-maxfrequency".into(),
    }
}
fn src_efficiency_class_doc() -> Source {
    Source {
        label: "Microsoft: PROCESSOR_RELATIONSHIP (EfficiencyClass)".into(),
        url: "https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-processor_relationship".into(),
    }
}
fn src_ipv6_doc() -> Source {
    Source {
        label: "Microsoft: Configure IPv6 in Windows".into(),
        url: "https://learn.microsoft.com/en-us/troubleshoot/windows-server/networking/configure-ipv6-in-windows".into(),
    }
}
fn src_offload_doc() -> Source {
    Source {
        label: "Microsoft: Network enumeration keywords".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/drivers/network/enumeration-keywords".into(),
    }
}
fn src_duplex_doc() -> Source {
    Source {
        label: "Cisco: Ethernet half/full duplex auto-negotiation".into(),
        url: "https://www.cisco.com/c/en/us/support/docs/lan-switching/ethernet/10561-3.html"
            .into(),
    }
}
fn src_tcp_doc() -> Source {
    Source {
        label: "Microsoft: Set-NetTCPSetting (AutoTuningLevelLocal)".into(),
        url: "https://learn.microsoft.com/en-us/powershell/module/nettcpip/set-nettcpsetting"
            .into(),
    }
}
fn src_bcd_doc() -> Source {
    Source {
        label: "Microsoft: BCDEdit /set".into(),
        url: "https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/bcdedit--set"
            .into(),
    }
}
fn src_bitlocker_bcd_doc() -> Source {
    Source {
        label: "Microsoft: BCD settings and BitLocker".into(),
        url: "https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/bcd-settings-and-bitlocker".into(),
    }
}
fn src_exploit_doc() -> Source {
    Source {
        label: "Microsoft: Customize exploit protection".into(),
        url: "https://learn.microsoft.com/en-us/defender-endpoint/customize-exploit-protection"
            .into(),
    }
}
fn src_van9001() -> Source {
    Source {
        label: "Riot: VAN 9001 (TPM 2.0)".into(),
        url: "https://support.riotgames.com/riot/client/error-van-9001".into(),
    }
}
fn src_van9002() -> Source {
    Source {
        label: "Riot: VAN 9002 (Control Flow Guard)".into(),
        url: "https://support.riotgames.com/riot/client/error-van-9002".into(),
    }
}
fn src_van9003() -> Source {
    Source {
        label: "Riot: VAN 9003 (Secure Boot)".into(),
        url: "https://support.riotgames.com/riot/client/error-van-9003".into(),
    }
}
fn src_van_restriction() -> Source {
    Source {
        label: "Riot: VAN RESTRICTION".into(),
        url: "https://support.riotgames.com/en-us/riot/penalties/error-van-restriction".into(),
    }
}
fn src_memory_integrity_doc() -> Source {
    Source {
        label: "Microsoft: Enable memory integrity".into(),
        url: "https://learn.microsoft.com/en-us/windows/security/hardware-security/enable-virtualization-based-protection-of-code-integrity".into(),
    }
}
fn src_core_isolation_doc() -> Source {
    Source {
        label: "Microsoft: Device protection in Windows Security".into(),
        url: "https://support.microsoft.com/en-us/windows/device-protection-in-windows-security-afa11526-de57-b1c5-599f-3a4c6a61c5e2".into(),
    }
}
fn src_refresh_doc() -> Source {
    Source {
        label: "Microsoft: Change the refresh rate on your monitor in Windows".into(),
        url: "https://support.microsoft.com/en-us/windows/change-your-screen-refresh-rate-c8ea729e-0678-015c-c415-f806f04aae5a".into(),
    }
}
