//! Checklist probe runner evaluating all 21 hardware, Windows, NVIDIA, game, and network checks.
//! Faithful Rust port of `Zeroframe.Core/Checklist/ChecklistBuilder.cs`.

use crate::catalog::{Facts, PowerSettings, TweakCatalog};
use crate::checklist::catalog::ChecklistCatalog;
use crate::checklist::firmware_fixes::FirmwareFixes;
use crate::checklist::{
    ChecklistEntry, ChecklistFinding, ChecklistGame, ChecklistItem, ChecklistReport,
    ChecklistStatus, PortHistory,
};
use crate::engine::TweakEngine;
use crate::games::{
    CheckStatus, GameChecklistFinding, GameChecklistRows, GameChecklistStatus, GameModule,
    GameReadings, GameSettingsFolder, SettingCheck, setting_id as games_setting_id,
    slug as games_slug,
};
use crate::model::{
    Clock, DateOnly, Duration, Guid, RegHive, RegKind, RegNative, Source, SystemClock, UtcTime,
};
use crate::platform::{
    BootFirmware, ChecklistDisplay, ChecklistSources, LinkDuplex, NetAdapterProperty, NetworkLink,
    OtherAccount, PlatformContext,
};
use crate::scan::{NvidiaAudit, NvidiaCacheProfile, NvidiaCacheValue, NvidiaProfileRole, Scanner};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

/// Optional fast path for reading a single adapter's `*SpeedDuplex` property without enumerating all adapters.
pub trait SpeedDuplexReader: Send + Sync {
    fn speed_duplex(&self, adapter: &str) -> Option<NetAdapterProperty>;
}

struct GameRead {
    game: Arc<dyn GameModule>,
    fact: String,
    rows: GameChecklistRows,
}

/// Checks supported settings against local evidence. An unavailable or inconclusive read omits
/// only its dependent rows. Nothing here changes the PC.
pub struct ChecklistBuilder<'a> {
    platform: &'a PlatformContext,
    sources: &'a dyn ChecklistSources,
    catalog: &'a ChecklistCatalog,
    games: Vec<GameSettingsFolder>,
    clock: Arc<dyn Clock>,
    other_account: Option<OtherAccount>,
    speed_duplex_reader: Option<&'a dyn SpeedDuplexReader>,
}

impl<'a> ChecklistBuilder<'a> {
    const NVIDIA_APP_KEY: &'static str = "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp";
    const SESSION_MANAGER: &'static str = r"SYSTEM\CurrentControlSet\Control\Session Manager";

    const PCI_EXPRESS_SUBGROUP: Guid = PowerSettings::PCI_EXPRESS_SUBGROUP;
    const LINK_STATE_POWER: Guid = PowerSettings::LINK_STATE_POWER_MANAGEMENT;

    // NDIS_PHYSICAL_MEDIUM values for the physical adapter on Windows' default route.
    const ETHERNET: u32 = 14;
    const NATIVE_WIFI: u32 = 9;
    const WIRELESS_LAN: u32 = 1;

    // 4266 (UDP) and 4231 (TCP): no port left; 4227 (TCP): only free ports recently used.
    const PORT_EXHAUSTION_EVENT_IDS: &'static [i32] = &[4227, 4231, 4266];

    const CONVERT_FIRST: &'static str = "Convert Windows' disk to GPT first if it uses MBR (see the steps), or Windows won't start after switching to UEFI.";

    const CORE_RULE_IDS: &'static [&'static str] = &[
        "bios.version",
        "bios.cstates",
        "bios.cppc",
        "bios.csm",
        "bios.ftpm",
        "bios.secure-boot",
        "bios.iommu",
        "bios.svm",
        "bios.aspm",
        "bios.smt",
        "bios.app-center",
        "monitor.refresh",
        "nvidia.overlay",
        "nvidia.gsync",
        "nvidia.scaling",
        "nvidia.shader-cache",
        "network.wired",
        "network.link-speed",
        "network.link-errors",
    ];

    pub fn new(
        platform: &'a PlatformContext,
        sources: &'a dyn ChecklistSources,
        catalog: &'a ChecklistCatalog,
        games: Vec<GameSettingsFolder>,
    ) -> Self {
        Self {
            platform,
            sources,
            catalog,
            games,
            clock: Arc::new(SystemClock),
            other_account: platform.other_account.clone(),
            speed_duplex_reader: None,
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_other_account(mut self, other_account: Option<OtherAccount>) -> Self {
        self.other_account = other_account;
        self
    }

    pub fn with_speed_duplex_reader(mut self, reader: &'a dyn SpeedDuplexReader) -> Self {
        self.speed_duplex_reader = Some(reader);
        self
    }

    /// The id of a game setting's row: `("valorant", "NVIDIA Reflex")` -> `"valorant.nvidia-reflex"`.
    pub fn setting_id(game: &str, setting: &str) -> String {
        games_setting_id(game, setting)
    }

    /// `"NVIDIA Reflex"` -> `"nvidia-reflex"`.
    pub fn slug(setting: &str) -> String {
        games_slug(setting)
    }

    /// All row ids that have a check: the 19 core rules plus each game's checklist ids.
    pub fn checked_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Self::CORE_RULE_IDS.iter().map(|&s| s.to_string()).collect();
        for g in &self.games {
            if let Some(settings) = g.game.settings() {
                ids.extend(settings.checklist().ids().iter().cloned());
            }
        }
        ids
    }

    /// Runs all applicable probes and returns the complete [`ChecklistReport`].
    pub fn build(&self, done: &BTreeSet<String>) -> ChecklistReport {
        // One shared NVIDIA snapshot read for this build, used by nvidia.shader-cache and game rows.
        let readings = GameReadings::new(self.platform, self.sources);
        let read_games = self.read_games(&readings);

        let mut facts = self.platform.facts.clone();
        for g in &read_games {
            facts.insert(g.fact.clone());
        }

        let mut game_core_checks: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, g) in read_games.iter().enumerate() {
            for id in g.rows.checks.keys() {
                game_core_checks.insert(id.clone(), idx);
            }
        }

        let mut items = Vec::new();
        let mut named = Vec::new();
        let modules: Vec<Arc<dyn GameModule>> =
            self.games.iter().map(|g| Arc::clone(&g.game)).collect();

        for section in ChecklistCatalog::sections(&modules) {
            if modules.iter().any(|m| m.id() == section) {
                if let Some(game) = read_games.iter().find(|g| g.game.id() == section)
                    && self.add_game_rows(game, &facts, &mut items, done)
                {
                    named.push(ChecklistGame {
                        id: game.game.id().to_string(),
                        name: game.game.name().to_string(),
                        account: game.rows.account.clone(),
                    });
                }
                continue;
            }
            for entry in self.catalog.entries() {
                if entry.section != section || !applies(entry, &facts) {
                    continue;
                }
                let finding = if let Some(&game_idx) = game_core_checks.get(&entry.id) {
                    read_games[game_idx]
                        .rows
                        .checks
                        .get(&entry.id)
                        .and_then(|check| check())
                        .map(from_game_finding)
                } else {
                    self.run_core_rule(&entry.id, &readings)
                };
                if let Some(finding) = finding {
                    items.push(self.build_item(entry, finding, done));
                }
            }
        }

        let port_history = self.read_port_history();
        ChecklistReport {
            items,
            games: named,
            taken: self.clock.now_utc(),
            taken_offset_minutes: self.clock.offset_minutes_local(),
            port_history,
        }
    }

    fn run_core_rule(&self, id: &str, readings: &GameReadings<'_>) -> Option<ChecklistFinding> {
        match id {
            "bios.version" => self.bios_version(),
            "bios.cstates" => self.c_states(),
            "bios.cppc" => self.cppc(),
            "bios.csm" => self.csm(),
            "bios.ftpm" => self.tpm(),
            "bios.secure-boot" => self.secure_boot(),
            "bios.iommu" => self.iommu(),
            "bios.svm" => self.svm(),
            "bios.aspm" => self.aspm(),
            "bios.smt" => self.smt(),
            "bios.app-center" => self.firmware_app(),
            "monitor.refresh" => self.refresh(),
            "nvidia.overlay" => self.overlay(),
            "nvidia.gsync" => self.gsync(),
            "nvidia.scaling" => self.scaling(),
            "nvidia.shader-cache" => self.shader_cache(readings),
            "network.wired" => self.wired(),
            "network.link-speed" => self.link_speed(),
            "network.link-errors" => self.link_errors(),
            _ => None,
        }
    }

    fn build_item(
        &self,
        entry: &ChecklistEntry,
        finding: ChecklistFinding,
        done: &BTreeSet<String>,
    ) -> ChecklistItem {
        let tweak = entry
            .tweak
            .as_deref()
            .filter(|id| self.setup_applies(id))
            .map(str::to_string);
        let mut steps = Vec::with_capacity(entry.steps.len() + usize::from(tweak.is_some()));
        if let Some(ref tweak_id) = tweak {
            steps.push(setup_step(tweak_id));
        }
        steps.extend(entry.steps.iter().cloned());

        let mut links = entry.sources.clone();
        if !finding.sources.is_empty() {
            links.extend(finding.sources);
        }

        ChecklistItem {
            id: entry.id.clone(),
            section: entry.section.clone(),
            title: entry.title.clone(),
            status: finding.status,
            detected: finding.detected,
            note: finding.note,
            done: done.contains(&entry.id),
            optional: entry.optional,
            why: entry.why.clone(),
            steps,
            sources: links,
            tweak,
        }
    }

    fn setup_applies(&self, tweak_id: &str) -> bool {
        let Some(tweak) = embedded_tweaks().and_then(|c| c.find(tweak_id)) else {
            return false;
        };
        TweakEngine::makes(&tweak, &self.platform.facts, self.other_account.as_ref())
    }

    fn setup_or(&self, tweak_id: &str, by_hand: &str) -> String {
        if self.setup_applies(tweak_id) {
            format!(
                "Run Zeroframe's setup to set it, or apply \"{}\" on its own.",
                title_of(tweak_id)
            )
        } else {
            by_hand.to_string()
        }
    }

    // -----------------------------------------------------------------------
    // BIOS probes (1 - 11)
    // -----------------------------------------------------------------------

    fn bios_version(&self) -> Option<ChecklistFinding> {
        let firmware = self.sources.firmware().ok()?;
        let version = firmware.bios_version.as_deref()?;
        let fixes = FirmwareFixes::load_embedded().ok()?;
        let (board, line) = fixes.find(&firmware)?;

        let current = match firmware.bios_date {
            Some(date) => format!(
                "{version} from {}, rev {}",
                format_day(date),
                line.revisions
            ),
            None => format!("{version}, rev {}", line.revisions),
        };
        let support = Source {
            label: format!(
                "{} rev {}: BIOS files and release notes",
                board.product, line.revisions
            ),
            url: line.support_page.clone(),
        };
        let missing = FirmwareFixes::missing(line, version);
        if !missing.is_empty() {
            let newest = missing.last().expect("non-empty missing fixes");
            let flaw_items: Vec<String> = missing
                .iter()
                .map(|f| format!("{} {} ({})", f.flaw, f.cve, f.version))
                .collect();
            let mut sources = Vec::with_capacity(1 + missing.len());
            sources.push(support);
            for f in &missing {
                sources.push(f.source.clone());
            }
            Some(ChecklistFinding {
                status: ChecklistStatus::Action,
                detected: Some(format!("{current}, needs {} or newer", newest.version)),
                note: Some(format!(
                    "{version} predates the fixes for {}. Get the newest BIOS for rev {} from the PC maker's page: {}",
                    and_list(&flaw_items),
                    line.revisions,
                    line.support_page
                )),
                sources,
            })
        } else {
            Some(ChecklistFinding {
                status: ChecklistStatus::Ok,
                detected: Some(current),
                note: Some("It has every fix Zeroframe knows of for this BIOS line.".to_string()),
                sources: vec![support],
            })
        }
    }

    fn c_states(&self) -> Option<ChecklistFinding> {
        let cpus = self.sources.processor_power().ok()?;
        let min_states = cpus.iter().map(|c| c.idle_states).min()?;
        if min_states >= 2 {
            Some(ok(
                format!("On: {min_states} idle states"),
                Some("Minimum reported across the logical CPUs Windows logged.".to_string()),
            ))
        } else {
            None
        }
    }

    fn cppc(&self) -> Option<ChecklistFinding> {
        let cpus = self.sources.processor_power().ok()?;
        if !cpus.is_empty() && cpus.iter().all(|c| c.cppc) {
            Some(ok("Windows reports ACPI CPPC", None))
        } else {
            None
        }
    }

    fn csm(&self) -> Option<ChecklistFinding> {
        match self.sources.boot_firmware().ok()? {
            BootFirmware::Bios => Some(action(
                "Legacy BIOS boot",
                Some(format!(
                    "Windows isn't booting in UEFI mode, which Secure Boot requires. {}",
                    Self::CONVERT_FIRST
                )),
            )),
            BootFirmware::Uefi if self.secure_boot_state() == Some(1) => {
                Some(ok("UEFI with Secure Boot", None))
            }
            _ => None,
        }
    }

    fn tpm(&self) -> Option<ChecklistFinding> {
        match self.sources.tpm_version().ok()? {
            Some(2) => Some(ok("TPM 2.0", None)),
            Some(1) => Some(action(
                "TPM 1",
                Some(
                    "Windows reports a TPM 1.2 device. Check whether your PC supports TPM 2.0 before changing firmware settings."
                        .to_string(),
                ),
            )),
            _ => None,
        }
    }

    fn secure_boot(&self) -> Option<ChecklistFinding> {
        match self.secure_boot_state() {
            Some(1) => Some(ok("On", None)),
            Some(0) => Some(action(
                "Off",
                Some(
                    "Check your PC maker's Secure Boot instructions before changing firmware settings."
                        .to_string(),
                ),
            )),
            _ => match self.sources.boot_firmware().ok()? {
                BootFirmware::Bios => Some(action(
                    "Not available: legacy BIOS boot",
                    Some(format!("Secure Boot requires UEFI. {}", Self::CONVERT_FIRST)),
                )),
                _ => None,
            },
        }
    }

    fn secure_boot_state(&self) -> Option<u32> {
        let val = self
            .platform
            .registry
            .get(
                RegHive::Hklm,
                Scanner::SECURE_BOOT_STATE,
                "UEFISecureBootEnabled",
            )
            .ok()??;
        if val.kind != RegKind::Dword {
            return None;
        }
        match val.to_native().ok()? {
            RegNative::Dword(v) => Some(v),
            _ => None,
        }
    }

    fn iommu(&self) -> Option<ChecklistFinding> {
        let tables = self.sources.acpi_tables().ok()?;
        let sig = ["IVRS", "DMAR"].into_iter().find(|&s| tables.contains(s))?;
        Some(ok(
            format!("{sig} table present"),
            Some(
                "The table describes IOMMU hardware; it does not confirm that Windows is using it."
                    .to_string(),
            ),
        ))
    }

    fn svm(&self) -> Option<ChecklistFinding> {
        let cpu = self.sources.processor().ok()?;
        if cpu.virtual_machine || cpu.logical_processors <= 0 || cpu.name.trim().is_empty() {
            return None;
        }
        if cpu.hypervisor_present {
            return Some(ok("On: Windows' hypervisor runs", None));
        }
        match cpu.virtualization_enabled {
            Some(true) => Some(ok("On", None)),
            Some(false) if cpu.virtualization_supported == Some(true) => Some(action(
                "Off",
                Some(
                    "Windows reports firmware virtualization is disabled. Follow the PC maker's instructions for Intel VT-x or AMD-V (SVM)."
                        .to_string(),
                ),
            )),
            _ => None,
        }
    }

    fn aspm(&self) -> Option<ChecklistFinding> {
        // FADT IAPC_BOOT_ARCH (offset 109), bit 4: firmware tells Windows not to control ASPM.
        if let Ok(Some(fadt)) = self.sources.acpi_table("FACP")
            && fadt.len() > 110
            && (fadt[109] & 0x10) != 0
        {
            return None;
        }
        const FIX: &str = "Change it by hand in the active power plan only if you prefer responsiveness to power savings.";
        let scheme = self.platform.power.get_active().ok()?;
        match self
            .platform
            .power
            .read(
                scheme,
                Self::PCI_EXPRESS_SUBGROUP,
                Self::LINK_STATE_POWER,
                true,
            )
            .ok()?
        {
            Some(0) => Some(ok("Off in the active power plan", None)),
            Some(1) => Some(action("Moderate power savings", Some(FIX.to_string()))),
            Some(2) => Some(action("Maximum power savings", Some(FIX.to_string()))),
            _ => None,
        }
    }

    fn smt(&self) -> Option<ChecklistFinding> {
        let cpu = self.sources.processor().ok()?;
        if !cpu.virtual_machine && cpu.cores > 0 && cpu.logical_processors > cpu.cores {
            Some(ok(
                format!(
                    "SMT on: {} cores, {} threads",
                    cpu.cores, cpu.logical_processors
                ),
                None,
            ))
        } else {
            None
        }
    }

    fn firmware_app(&self) -> Option<ChecklistFinding> {
        let tables = self.sources.acpi_tables().ok()?;
        if !tables.contains("WPBT") {
            return None;
        }
        let val = self
            .platform
            .registry
            .get(RegHive::Hklm, Self::SESSION_MANAGER, "DisableWpbtExecution")
            .ok()??;
        if matches!(val.to_native().ok(), Some(RegNative::Dword(1))) {
            Some(ok("WPBT present; blocked by Windows", None))
        } else {
            None
        }
    }

    // -----------------------------------------------------------------------
    // Monitor probe (12)
    // -----------------------------------------------------------------------

    fn desktop_display(&self) -> Option<ChecklistDisplay> {
        self.sources.desktop_display().ok()?
    }

    fn refresh(&self) -> Option<ChecklistFinding> {
        let display = self.desktop_display()?;
        let rates = self.sources.display_refresh(&display.device).ok()??;
        if rates.current_hz < 2 || rates.max_hz < rates.current_hz {
            return None;
        }
        if rates.current_hz == rates.max_hz {
            Some(ok(
                format!(
                    "{}: {} Hz, highest comparable driver mode",
                    display.label(),
                    rates.current_hz
                ),
                None,
            ))
        } else {
            Some(action(
                format!(
                    "{}: {} Hz of {} Hz",
                    display.label(),
                    rates.current_hz,
                    rates.max_hz
                ),
                None,
            ))
        }
    }

    // -----------------------------------------------------------------------
    // NVIDIA probes (13 - 16)
    // -----------------------------------------------------------------------

    fn overlay(&self) -> Option<ChecklistFinding> {
        if !self.platform.processes.is_running("NVIDIA Overlay").ok()? {
            return None;
        }
        let programs = self.sources.programs().ok()?;
        if programs
            .iter()
            .any(|p| p.key.eq_ignore_ascii_case(Self::NVIDIA_APP_KEY))
        {
            Some(action(
                "Overlay running",
                Some("Turn it off in the NVIDIA App if you don't use it.".to_string()),
            ))
        } else {
            None
        }
    }

    fn gsync(&self) -> Option<ChecklistFinding> {
        let display = self.desktop_display()?;
        let nvidia = self.sources.nvidia_display(&display.device).ok()??;
        if !nvidia.vrr_possible && !nvidia.vrr_requested {
            return None;
        }
        if !nvidia.vrr_requested {
            return Some(ok(
                format!("{}: G-SYNC not requested", display.label()),
                None,
            ));
        }
        if nvidia.vrr_possible {
            Some(ok(
                format!("{}: G-SYNC requested; VRR available", display.label()),
                None,
            ))
        } else {
            Some(action(
                format!(
                    "{}: G-SYNC requested, VRR unavailable on this link",
                    display.label()
                ),
                Some(
                    "Check the display and connection for G-SYNC support. If you prefer fixed refresh, turn the request off."
                        .to_string(),
                ),
            ))
        }
    }

    fn scaling(&self) -> Option<ChecklistFinding> {
        let display = self.desktop_display()?;
        if display.width == 0
            || display.height == 0
            || display.native_width == 0
            || display.native_height == 0
        {
            return None;
        }
        self.sources.nvidia_display(&display.device).ok()??;
        let preferred = format!("{}x{}", display.native_width, display.native_height);
        if display.width == display.native_width && display.height == display.native_height {
            Some(ok(
                format!("{}: desktop matches preferred {preferred}", display.label()),
                None,
            ))
        } else {
            Some(action(
                format!(
                    "{}: {}x{}, preferred {preferred}",
                    display.label(),
                    display.width,
                    display.height
                ),
                Some(
                    "Windows is using a different desktop mode than the display's preferred mode. Change only if the current resolution isn't intentional."
                        .to_string(),
                ),
            ))
        }
    }

    fn shader_cache(&self, readings: &GameReadings<'_>) -> Option<ChecklistFinding> {
        let snapshot = readings.nvidia.get()?;
        let stored = NvidiaAudit::shader_cache(snapshot);
        if stored.is_empty() {
            return None;
        }

        let detected = stored
            .iter()
            .map(|p| {
                let vals = p
                    .values
                    .iter()
                    .map(format_cache_value)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}: {vals}", format_cache_profile(p, true))
            })
            .collect::<Vec<_>>()
            .join("; ");

        let problems: Vec<&NvidiaCacheProfile> =
            stored.iter().filter(|p| !p.problems().is_empty()).collect();
        let uncompared: Vec<(&NvidiaCacheProfile, &NvidiaCacheValue)> = stored
            .iter()
            .flat_map(|p| {
                p.values
                    .iter()
                    .filter(|v| v.uncompared())
                    .map(move |v| (p, v))
            })
            .collect();

        if problems.is_empty() && uncompared.is_empty() {
            return Some(ok(
                detected,
                Some(
                    "None of these values turns the shader cache off or limits its size below the driver default."
                        .to_string(),
                ),
            ));
        }

        let mut note_parts: Vec<String> = Vec::new();
        for p in &problems {
            for v in p.problems() {
                if let Some(why) = v.why()
                    && !note_parts.iter().any(|s| s == why)
                {
                    note_parts.push(why.to_string());
                }
            }
        }
        for p in &problems {
            if let Some(stmt) = p.statement()
                && !note_parts.iter().any(|s| s == stmt)
            {
                note_parts.push(stmt.to_string());
            }
        }
        if !problems.is_empty() {
            let list = problems
                .iter()
                .flat_map(|p| {
                    p.problems()
                        .into_iter()
                        .map(move |v| format_cache_value_in(p, v))
                })
                .collect::<Vec<_>>()
                .join("; ");
            note_parts.push(format!("Change only these values: {list}."));
        }
        if !uncompared.is_empty() {
            let list = uncompared
                .iter()
                .map(|(p, v)| format_cache_value_in(p, v))
                .collect::<Vec<_>>()
                .join("; ");
            note_parts.push(format!(
                "The driver gives no default for {}, so the check cannot tell if a size limit is below the default. Check each size limit without a driver default against the needs of the games that you play: {list}.",
                uncompared[0].1.setting()
            ));
        }

        Some(action(detected, sentences(&note_parts)))
    }

    // -----------------------------------------------------------------------
    // Network probes (17 - 19) + PortHistory (21)
    // -----------------------------------------------------------------------

    fn wired(&self) -> Option<ChecklistFinding> {
        let link = self.sources.default_route().ok()??;
        if !link.hardware || !link.connected {
            return None;
        }
        match link.medium {
            Self::ETHERNET => Some(ok(format!("Wired: {}", adapter_label(&link)), None)),
            Self::NATIVE_WIFI | Self::WIRELESS_LAN => Some(action(
                format!("Wi-Fi: {}", adapter_label(&link)),
                Some(
                    "Try Ethernet if your PC has a port and a wired connection is available."
                        .to_string(),
                ),
            )),
            _ => None,
        }
    }

    fn ethernet_link(&self) -> Option<NetworkLink> {
        let link = self.sources.default_route().ok()??;
        (link.hardware && link.connected && link.medium == Self::ETHERNET).then_some(link)
    }

    fn link_speed(&self) -> Option<ChecklistFinding> {
        let link = self.ethernet_link()?;
        if link.receive_bits_per_second == 0 || link.transmit_bits_per_second == 0 {
            return None;
        }
        if !matches!(link.duplex, LinkDuplex::Half | LinkDuplex::Full) {
            return None;
        }
        let speed = link
            .receive_bits_per_second
            .min(link.transmit_bits_per_second);
        let duplex_text = if link.duplex == LinkDuplex::Full {
            "full duplex"
        } else {
            "half duplex"
        };
        let detected = format!("{}, {duplex_text}", format_speed(speed));
        if link.duplex == LinkDuplex::Half {
            return Some(action(
                detected,
                Some("Check this PC's Ethernet cable and adapter settings.".to_string()),
            ));
        }

        let speed_duplex: Option<NetAdapterProperty> = match self.speed_duplex_reader {
            Some(reader) => reader.speed_duplex(&link.name),
            None => self
                .platform
                .net_adapters
                .get("*SpeedDuplex")
                .ok()?
                .into_iter()
                .find(|p| p.adapter.eq_ignore_ascii_case(&link.name)),
        };

        if let Some(prop) = speed_duplex
            && let Some(forced) = prop.value.as_deref()
            && forced != "0"
            && prop.valid_values.iter().any(|v| v == forced)
            && prop.valid_values.iter().any(|v| v == "0")
        {
            return Some(action(
                detected,
                Some(
                    "Speed & Duplex is forced on this adapter. Set it back to Auto Negotiation: Zeroframe's scan fix does."
                        .to_string(),
                ),
            ));
        }

        Some(ok(detected, None))
    }

    fn link_errors(&self) -> Option<ChecklistFinding> {
        let link = self.ethernet_link()?;
        let counters = link.counters?;
        if counters.receive_errors != 0 || counters.send_errors != 0 {
            return None;
        }
        let packets = counters.received.saturating_add(counters.sent);
        if packets > 0 {
            Some(ok(
                format!(
                    "0 adapter errors; {} successful packets",
                    format_thousands(packets)
                ),
                None,
            ))
        } else {
            None
        }
    }

    fn read_port_history(&self) -> Option<PortHistory> {
        let month = Duration::from_secs(30 * 86_400);
        let week = Duration::from_secs(7 * 86_400);
        let events = self
            .sources
            .system_events("Tcpip", Self::PORT_EXHAUSTION_EVENT_IDS, month)
            .ok()?;
        let now = self.clock.now_utc();
        let mut recent_count = 0i32;
        let mut month_count = 0i32;
        let mut latest: Option<UtcTime> = None;

        for entry in events {
            let Some(age) = now.duration_since(entry.time) else {
                continue;
            };
            if age > month {
                continue;
            }
            month_count += 1;
            if age <= week {
                recent_count += 1;
            }
            if latest.is_none_or(|prev| entry.time > prev) {
                latest = Some(entry.time);
            }
        }

        Some(PortHistory {
            recent_count,
            month_count,
            latest,
        })
    }

    // -----------------------------------------------------------------------
    // Game checklist probe (20)
    // -----------------------------------------------------------------------

    fn read_games(&self, readings: &GameReadings<'_>) -> Vec<GameRead> {
        let mut read = Vec::new();
        if self.other_account.is_some() {
            return read;
        }
        for folder in &self.games {
            let Some(settings) = folder.game.settings() else {
                continue;
            };
            if let Some(rows) = settings.checklist().read(&folder.root, readings) {
                read.push(GameRead {
                    game: Arc::clone(&folder.game),
                    fact: settings.fact().to_string(),
                    rows,
                });
            }
        }
        read
    }

    fn add_game_rows(
        &self,
        game: &GameRead,
        facts: &BTreeSet<String>,
        items: &mut Vec<ChecklistItem>,
        done: &BTreeSet<String>,
    ) -> bool {
        let before = items.len();
        for row in &game.rows.settings {
            let id = Self::setting_id(game.game.id(), &row.check.setting);
            let entry = match self.catalog.find(&id) {
                Some(written) => {
                    let mut cloned = written.clone();
                    if cloned.tweak.is_none() {
                        cloned.tweak = row.check.tweak.clone();
                    }
                    cloned
                }
                None => fallback_entry(game, &id, &row.check),
            };
            if !applies(&entry, facts) {
                continue;
            }
            let by_hand = format!("Set it to {}.", row.check.recommended);
            let finding = if row.check.status == CheckStatus::Change {
                let first = match entry.tweak.as_deref() {
                    Some(tweak) => self.setup_or(tweak, &by_hand),
                    None => by_hand,
                };
                let mut parts = vec![first];
                if let Some(ev) = &row.evidence {
                    parts.push(ev.clone());
                }
                if let Some(note) = &row.check.note {
                    parts.push(note.clone());
                }
                action(row.check.current.clone(), sentences(&parts))
            } else {
                let mut parts = Vec::new();
                if let Some(ev) = &row.evidence {
                    parts.push(ev.clone());
                }
                if let Some(note) = &row.check.note {
                    parts.push(note.clone());
                }
                ok(row.check.current.clone(), sentences(&parts))
            };
            items.push(self.build_item(&entry, finding, done));
        }
        items.len() > before
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn embedded_tweaks() -> Option<&'static TweakCatalog> {
    static TWEAKS: OnceLock<Option<TweakCatalog>> = OnceLock::new();
    TWEAKS
        .get_or_init(|| TweakCatalog::load_embedded().ok())
        .as_ref()
}

fn title_of(tweak_id: &str) -> String {
    embedded_tweaks()
        .and_then(|c| c.find(tweak_id))
        .map(|t| t.title)
        .unwrap_or_else(|| tweak_id.to_string())
}

fn setup_step(tweak_id: &str) -> String {
    format!(
        "Zeroframe's setup can set this with its \"{}\" tweak; the check confirms it.",
        title_of(tweak_id)
    )
}

fn applies(entry: &ChecklistEntry, facts: &BTreeSet<String>) -> bool {
    entry
        .applies_when
        .as_deref()
        .is_some_and(|conditions| Facts::holds(conditions, facts))
}

fn from_game_finding(f: GameChecklistFinding) -> ChecklistFinding {
    ChecklistFinding {
        status: match f.status {
            GameChecklistStatus::Ok => ChecklistStatus::Ok,
            GameChecklistStatus::Action => ChecklistStatus::Action,
        },
        detected: f.detected,
        note: f.note,
        sources: f.sources,
    }
}

fn fallback_entry(game: &GameRead, id: &str, check: &SettingCheck) -> ChecklistEntry {
    let steps = if !check.where_in_game.is_empty() && !check.recommended.is_empty() {
        vec![format!(
            "In {}: Settings > {} > {} > {}.",
            game.game.name(),
            check.where_in_game,
            check.setting,
            check.recommended
        )]
    } else {
        Vec::new()
    };
    let mut applies_when = Vec::with_capacity(1 + check.applies_when.len());
    applies_when.push(game.fact.clone());
    applies_when.extend(check.applies_when.iter().cloned());

    ChecklistEntry {
        id: id.to_string(),
        section: game.game.id().to_string(),
        title: check.setting.clone(),
        why: check.note.clone().unwrap_or_default(),
        steps,
        sources: Vec::new(),
        optional: false,
        tweak: check.tweak.clone(),
        applies_when: Some(applies_when),
    }
}

fn ok(detected: impl Into<String>, note: Option<String>) -> ChecklistFinding {
    ChecklistFinding {
        status: ChecklistStatus::Ok,
        detected: Some(detected.into()),
        note,
        sources: Vec::new(),
    }
}

fn action(detected: impl Into<String>, note: Option<String>) -> ChecklistFinding {
    ChecklistFinding {
        status: ChecklistStatus::Action,
        detected: Some(detected.into()),
        note,
        sources: Vec::new(),
    }
}

fn format_cache_profile(profile: &NvidiaCacheProfile, capital: bool) -> String {
    let name = NvidiaAudit::printable(&profile.profile);
    let text = match profile.role {
        NvidiaProfileRole::Global => format!("global profile \"{name}\""),
        NvidiaProfileRole::Base => format!("base profile \"{name}\" under the global preset"),
        NvidiaProfileRole::Game => {
            let names: Vec<String> = profile.games.iter().map(|g| g.name.clone()).collect();
            format!("profile \"{name}\" of {}", and_list(&names))
        }
    };
    if capital {
        let mut chars = text.chars();
        match chars.next() {
            None => String::new(),
            Some(first) => {
                let mut out = String::with_capacity(text.len());
                for c in first.to_uppercase() {
                    out.push(c);
                }
                out.push_str(chars.as_str());
                out
            }
        }
    } else {
        text
    }
}

fn format_cache_value(value: &NvidiaCacheValue) -> String {
    let suffix = match value.default_text() {
        Some(fallback) => format!(" (driver default: {fallback})"),
        None if value.uncompared() => " (no driver default)".to_string(),
        None => String::new(),
    };
    format!("{} = {}{suffix}", value.setting(), value.value_text())
}

fn format_cache_value_in(profile: &NvidiaCacheProfile, value: &NvidiaCacheValue) -> String {
    format!(
        "{} = {} in the {}",
        value.setting(),
        value.value_text(),
        format_cache_profile(profile, false)
    )
}

fn adapter_label(link: &NetworkLink) -> &str {
    if !link.description.is_empty() {
        &link.description
    } else {
        &link.name
    }
}

fn format_day(date: DateOnly) -> String {
    date.to_string()
}

fn format_speed(bits_per_second: u64) -> String {
    if bits_per_second >= 1_000_000_000 {
        let gbps = format!("{:.1}", bits_per_second as f64 / 1e9);
        let trimmed = gbps.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed} Gbps")
    } else {
        format!("{} Mbps", bits_per_second / 1_000_000)
    }
}

fn format_thousands(n: u128) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    let len = s.len();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn and_list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        many => format!(
            "{} and {}",
            many[..many.len() - 1].join(", "),
            many[many.len() - 1]
        ),
    }
}

fn sentences(parts: &[String]) -> Option<String> {
    let non_empty: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    if non_empty.is_empty() {
        None
    } else {
        Some(non_empty.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_speed_thousands_and_lists() {
        assert_eq!(format_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_speed(2_500_000_000), "2.5 Gbps");
        assert_eq!(format_speed(100_000_000), "100 Mbps");
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1_234_567), "1,234,567");
        assert_eq!(and_list(&["a".into()]), "a");
        assert_eq!(and_list(&["a".into(), "b".into()]), "a and b");
        assert_eq!(
            and_list(&["a".into(), "b".into(), "c".into()]),
            "a, b and c"
        );
    }
}
