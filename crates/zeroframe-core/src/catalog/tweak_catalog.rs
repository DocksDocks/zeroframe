//! Embedded tweak catalog loader, validator, dependency queries, and game-module integration.
//! Faithful Rust port of `Zeroframe.Core/Catalog/TweakCatalog.cs`.

use crate::catalog::app_packages::AppPackages;
use crate::catalog::driver_updates::DriverUpdates;
use crate::catalog::facts::Facts;
use crate::catalog::guardrails::Guardrails;
use crate::catalog::power_settings::PowerSettings;
use crate::games::{GameModule, GameModules};
use crate::model::{
    DriverRestart, DriverUndo, Evidence, Operation, RegHive, RegValue, Tier, Tweak, TweakPrefixes,
    TweakScope, VanguardStatus, parse_jsonc,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

/// All 17 embedded catalog files in exact `StringComparer.Ordinal` resource-name order.
const EMBEDDED_FILES: &[(&str, &str)] = &[
    (
        "Zeroframe.Catalog.ads.json",
        include_str!("../../data/catalog/ads.json"),
    ),
    (
        "Zeroframe.Catalog.ai.json",
        include_str!("../../data/catalog/ai.json"),
    ),
    (
        "Zeroframe.Catalog.apps.json",
        include_str!("../../data/catalog/apps.json"),
    ),
    (
        "Zeroframe.Catalog.devices.json",
        include_str!("../../data/catalog/devices.json"),
    ),
    (
        "Zeroframe.Catalog.drivers.json",
        include_str!("../../data/catalog/drivers.json"),
    ),
    (
        "Zeroframe.Catalog.gamebar.json",
        include_str!("../../data/catalog/gamebar.json"),
    ),
    (
        "Zeroframe.Catalog.graphics.json",
        include_str!("../../data/catalog/graphics.json"),
    ),
    (
        "Zeroframe.Catalog.input.json",
        include_str!("../../data/catalog/input.json"),
    ),
    (
        "Zeroframe.Catalog.memory.json",
        include_str!("../../data/catalog/memory.json"),
    ),
    (
        "Zeroframe.Catalog.network.json",
        include_str!("../../data/catalog/network.json"),
    ),
    (
        "Zeroframe.Catalog.power.json",
        include_str!("../../data/catalog/power.json"),
    ),
    (
        "Zeroframe.Catalog.security.json",
        include_str!("../../data/catalog/security.json"),
    ),
    (
        "Zeroframe.Catalog.services.json",
        include_str!("../../data/catalog/services.json"),
    ),
    (
        "Zeroframe.Catalog.shell.json",
        include_str!("../../data/catalog/shell.json"),
    ),
    (
        "Zeroframe.Catalog.telemetry.json",
        include_str!("../../data/catalog/telemetry.json"),
    ),
    (
        "Zeroframe.Catalog.update.json",
        include_str!("../../data/catalog/update.json"),
    ),
    (
        "Zeroframe.Catalog.valorant.tweaks.json",
        include_str!("../../data/games/valorant/valorant.tweaks.json"),
    ),
];

const MODULE_SUFFIX: &str = ".tweaks";
const MIN_TITLE_WORDS: usize = 3;
const MAX_TITLE_WORDS: usize = 5;
const MAX_DESCRIPTION_WORDS: usize = 6;
const POLICY_ROOT: &str = r"SOFTWARE\Policies";
const DRIVERS_CATEGORY: &str = "drivers";

/// A validated collection of Zeroframe tweaks, with lookup, dependency graph, and dynamic app package support.
#[derive(Debug, Clone)]
pub struct TweakCatalog {
    tweaks: Vec<Tweak>,
    by_id: HashMap<String, usize>,
    packages: HashSet<String>,
    dependents_map: BTreeMap<String, Vec<String>>,
}

impl TweakCatalog {
    pub const RESOURCE_PREFIX: &'static str = "Zeroframe.Catalog.";
    pub const SESSION_PREFIX: &'static str = TweakPrefixes::SESSION;
    pub const KNOWN_PROFILES: &'static [&'static str] = &["debloat", "competitive"];

    pub fn is_known_profile(profile: &str) -> bool {
        Self::KNOWN_PROFILES.contains(&profile)
    }

    /// Builds a catalog from an explicit list of tweaks (without running [`Self::validate`]).
    pub fn new(tweaks: Vec<Tweak>) -> Self {
        let mut by_id = HashMap::with_capacity(tweaks.len());
        let mut packages = HashSet::new();
        let mut dependents_map: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for (idx, tweak) in tweaks.iter().enumerate() {
            by_id.entry(tweak.id.clone()).or_insert(idx);
            for op in &tweak.operations {
                if let Operation::AppxRemove { name } = op {
                    packages.insert(name.to_ascii_lowercase());
                }
            }
            for prereq in &tweak.depends_on {
                dependents_map
                    .entry(prereq.clone())
                    .or_default()
                    .push(tweak.id.clone());
            }
        }

        Self {
            tweaks,
            by_id,
            packages,
            dependents_map,
        }
    }

    /// Loads and validates the embedded catalog (all 16 core files + game module tweak files).
    pub fn load_embedded() -> Result<Self, String> {
        static CACHED: OnceLock<Result<TweakCatalog, String>> = OnceLock::new();
        CACHED.get_or_init(Self::load_embedded_uncached).clone()
    }

    /// Returns a static reference to the validated embedded catalog, panicking if embedded data is invalid.
    pub fn embedded() -> &'static Self {
        static EMBEDDED: OnceLock<TweakCatalog> = OnceLock::new();
        EMBEDDED.get_or_init(|| {
            Self::load_embedded_uncached().expect("embedded tweak catalog must be valid")
        })
    }

    fn load_embedded_uncached() -> Result<Self, String> {
        let files = Self::read_embedded()?;
        let mut all_tweaks = Vec::new();
        for (file, tweaks) in &files {
            if is_module_file(file) {
                all_tweaks.extend(tweaks.iter().cloned());
            } else {
                all_tweaks.extend(tweaks.iter().cloned().map(Self::wait_for_games));
            }
        }
        let catalog = Self::new(all_tweaks);
        let mut errors = Vec::new();
        errors.extend(Self::module_refusals(GameModules::all()));
        errors.extend(Self::file_problems(&files, GameModules::all()));
        errors.extend(catalog.validate());
        if errors.is_empty() {
            Ok(catalog)
        } else {
            Err(format!("Catalog is invalid:\n{}", errors.join("\n")))
        }
    }

    /// Parses each embedded catalog JSONC file in resource-name order, as written.
    pub fn read_embedded() -> Result<Vec<(String, Vec<Tweak>)>, String> {
        let mut out = Vec::with_capacity(EMBEDDED_FILES.len());
        for &(resource, content) in EMBEDDED_FILES {
            let parsed: Vec<Tweak> =
                parse_jsonc(content).map_err(|e| format!("{resource}: {e}"))?;
            out.push((resource.to_owned(), parsed));
        }
        Ok(out)
    }

    /// All catalog tweaks in load order.
    pub fn all(&self) -> &[Tweak] {
        &self.tweaks
    }

    /// Alias for [`Self::all`], matching C# `TweakCatalog.Tweaks`.
    pub fn tweaks(&self) -> &[Tweak] {
        &self.tweaks
    }

    /// Looks up a catalog tweak by id, falling back to [`AppPackages::tweak`] for `apps.package.*` ids.
    pub fn find(&self, id: &str) -> Option<Tweak> {
        if let Some(&idx) = self.by_id.get(id) {
            return Some(self.tweaks[idx].clone());
        }
        AppPackages::tweak(self, id)
    }

    /// Whether any catalog tweak removes the Appx package `package` (case-insensitive).
    pub fn removes(&self, package: &str) -> bool {
        self.packages.contains(&package.to_ascii_lowercase())
    }

    /// Direct dependents of `id` in catalog order.
    pub fn dependents(&self, id: &str) -> &[String] {
        self.dependents_map
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Full reverse dependency map (`prerequisite_id -> direct dependents`).
    pub fn dependents_map(&self) -> &BTreeMap<String, Vec<String>> {
        &self.dependents_map
    }

    /// All transitive dependents of `id` in BFS order (excluding `id` itself).
    pub fn transitive_dependents(&self, id: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(id.to_owned());
        let mut queue = VecDeque::new();
        queue.push_back(id.to_owned());
        while let Some(current) = queue.pop_front() {
            for dep in self.dependents(&current) {
                if seen.insert(dep.clone()) {
                    found.push(dep.clone());
                    queue.push_back(dep.clone());
                }
            }
        }
        found
    }

    /// Core category names reserved so no game module can take them: each core JSON file's name,
    /// `"scan"`, and `"session"`.
    pub fn core_categories() -> BTreeSet<String> {
        let mut set: BTreeSet<String> = EMBEDDED_FILES
            .iter()
            .map(|&(name, _)| name)
            .filter(|name| !is_module_file(name))
            .map(|name| file_name(name).to_owned())
            .collect();
        set.insert(TweakPrefixes::SCAN.trim_end_matches('.').to_owned());
        set.insert(Self::SESSION_PREFIX.trim_end_matches('.').to_owned());
        set
    }

    /// Why `modules` can't add their tweaks to this catalog.
    pub fn module_refusals(modules: &[Arc<dyn GameModule>]) -> Vec<String> {
        GameModules::refusals(modules, &Self::core_categories())
    }

    /// Why any tweak sits in the wrong file: tweaks needing a game's `app.<id>` fact belong in
    /// `<id>.tweaks.json`, and every tweak in `<id>.tweaks.json` must need `app.<id>`.
    pub fn file_problems(
        files: &[(String, Vec<Tweak>)],
        modules: &[Arc<dyn GameModule>],
    ) -> Vec<String> {
        let owners: HashMap<&str, &Arc<dyn GameModule>> = modules
            .iter()
            .filter_map(|m| m.detection().map(|d| (d.fact(), m)))
            .collect();
        let mut problems = Vec::new();
        for (file, tweaks) in files {
            let mut module: Option<&Arc<dyn GameModule>> = None;
            if is_module_file(file) {
                let stem = file_name(file);
                let id = &stem[..stem.len() - MODULE_SUFFIX.len()];
                module = modules.iter().find(|m| m.id() == id);
                match module {
                    None => {
                        problems.push(format!("{file}: no game module has the id {id}"));
                        continue;
                    }
                    Some(m) if m.detection().is_none() => {
                        problems.push(format!(
                            "{file}: Zeroframe can't tell whether {} is installed, so it has no tweaks",
                            m.name()
                        ));
                        continue;
                    }
                    Some(_) => {}
                }
            }

            let module_id = module.map(|m| m.id());
            for t in tweaks {
                for cond in &t.applies_when {
                    if let Some(owner) = owners.get(cond.as_str())
                        && Some(owner.id()) != module_id
                    {
                        problems.push(format!(
                            "{}: it needs {cond}, so it belongs in {}{MODULE_SUFFIX}.json",
                            t.id,
                            owner.id()
                        ));
                    }
                }
                if let Some(m) = module
                    && let Some(detection) = m.detection()
                    && !t.applies_when.iter().any(|c| c == detection.fact())
                {
                    problems.push(format!(
                        "{}: a tweak in {}{MODULE_SUFFIX}.json needs {}",
                        t.id,
                        m.id(),
                        detection.fact()
                    ));
                }
            }
        }
        problems
    }

    /// Appends every game module's processes to `DisplayRefresh` and `DriverUpdate` ops on core tweaks.
    pub fn wait_for_games(mut tweak: Tweak) -> Tweak {
        let has_wait_op = tweak.operations.iter().any(|op| {
            matches!(
                op,
                Operation::DisplayRefresh { .. } | Operation::DriverUpdate { .. }
            )
        });
        if !has_wait_op {
            return tweak;
        }
        let game_procs = GameModules::processes();
        for op in &mut tweak.operations {
            match op {
                Operation::DisplayRefresh { requires_closed }
                | Operation::DriverUpdate {
                    requires_closed, ..
                } => {
                    for p in &game_procs {
                        if !requires_closed.iter().any(|e| e.eq_ignore_ascii_case(p)) {
                            requires_closed.push(p.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        tweak
    }

    /// Whether `op` is a session-only operation that never belongs in the tweak catalog.
    pub fn is_session_only(op: &Operation) -> bool {
        matches!(
            op,
            Operation::ServiceStop { .. }
                | Operation::PnpDevice { .. }
                | Operation::UpdatePause { .. }
        )
    }

    /// Whether `op` writes the profile of the account the process runs as (requiring `"scope": "user"`).
    pub fn is_per_user(op: &Operation) -> bool {
        matches!(
            op,
            Operation::Registry {
                hive: RegHive::Hkcu,
                ..
            } | Operation::RegistryFlags {
                hive: RegHive::Hkcu,
                ..
            } | Operation::Pointer { .. }
                | Operation::DirectXGlobalSetting { .. }
                | Operation::Ini { .. }
                | Operation::DisplayRefresh { .. }
                | Operation::OneDriveUninstall
        )
    }

    /// Validates every rule a catalog entry must satisfy. Returns one message per problem.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let empty_extra = BTreeSet::new();

        // Duplicate id check.
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for t in &self.tweaks {
            *counts.entry(t.id.as_str()).or_insert(0) += 1;
        }
        let mut reported_dups = HashSet::new();
        for t in &self.tweaks {
            if counts[t.id.as_str()] > 1 && reported_dups.insert(t.id.as_str()) {
                errors.push(format!("{}: duplicate id", t.id));
            }
        }

        for t in &self.tweaks {
            let mut err = |msg: String| errors.push(format!("{}: {msg}", t.id));

            if !is_valid_tweak_id(&t.id) {
                err("id must look like category.name-with-dashes".to_owned());
            }
            if !t.id.starts_with(&format!("{}.", t.category)) {
                err(format!(
                    "id must start with its category \"{}.\"",
                    t.category
                ));
            }
            if t.id.starts_with(AppPackages::PREFIX) {
                err(format!(
                    "ids starting \"{}\" name installed app packages",
                    AppPackages::PREFIX
                ));
            }
            if t.id.starts_with(Self::SESSION_PREFIX) || t.scope == TweakScope::Session {
                err(format!(
                    "game session actions (\"{}\" ids, session scope) live in the session catalog",
                    Self::SESSION_PREFIX
                ));
            }
            if t.profiles.is_empty() && t.tier != Tier::Expert {
                err("needs at least one profile".to_owned());
            }
            for p in &t.profiles {
                if !Self::is_known_profile(p) {
                    err(format!("unknown profile \"{p}\""));
                }
            }
            for c in &t.applies_when {
                if !Facts::is_known_condition(c, &empty_extra) {
                    err(format!("unknown condition \"{c}\""));
                }
            }
            for d in &t.depends_on {
                if !self.by_id.contains_key(d) {
                    err(format!("depends on unknown tweak \"{d}\""));
                }
            }
            if t.sources.is_empty() {
                err("needs sources".to_owned());
            }
            if t.evidence == Evidence::Harmful && t.tier == Tier::Safe {
                err("harmful tweaks can't be Safe tier".to_owned());
            }
            if t.vanguard == VanguardStatus::Risk && t.tier != Tier::Expert {
                err("Vanguard-risk tweaks must be Expert tier".to_owned());
            }
            if t.ask_in_setup && t.tier != Tier::Moderate {
                err("only Moderate tweaks can askInSetup".to_owned());
            }
            let has_loses = t.loses.as_deref().is_some_and(|s| !s.trim().is_empty());
            if t.ask_in_setup != has_loses {
                err("askInSetup and loses go together: say what applying it takes away".to_owned());
            }
            if t.suggest_remove && !t.ask_in_setup {
                err("only askInSetup tweaks can suggestRemove".to_owned());
            }
            if t.evidence_note.trim().is_empty() || t.undo_note.trim().is_empty() {
                err("evidenceNote and undoNote are required".to_owned());
            }
            let app_row = !t.operations.is_empty()
                && t.operations
                    .iter()
                    .all(|op| matches!(op, Operation::AppxRemove { .. }));
            let title_words = word_count(&t.title);
            let min_words = if app_row { 1 } else { MIN_TITLE_WORDS };
            if title_words > MAX_TITLE_WORDS || title_words < min_words {
                err(format!("title must be {min_words}-{MAX_TITLE_WORDS} words"));
            }
            if word_count(&t.description) > MAX_DESCRIPTION_WORDS {
                err(format!(
                    "description must be at most {MAX_DESCRIPTION_WORDS} words"
                ));
            }
            if t.operations.is_empty() {
                err("has no operations".to_owned());
            }

            // Registry operations must all be policies (SOFTWARE\Policies) or all preferences.
            let mut has_policy = false;
            let mut has_pref = false;
            for op in &t.operations {
                let path = match op {
                    Operation::Registry { path, .. } | Operation::RegistryFlags { path, .. } => {
                        Some(path.as_str())
                    }
                    _ => None,
                };
                if let Some(p) = path {
                    if is_policy_path(p) {
                        has_policy = true;
                    } else {
                        has_pref = true;
                    }
                }
            }
            if has_policy && has_pref {
                err(r"registry operations must all be policies (SOFTWARE\Policies) or all preferences: split the tweak".to_owned());
            }

            if let Some(Operation::DriverUpdate { driver, .. }) = t
                .operations
                .iter()
                .find(|op| matches!(op, Operation::DriverUpdate { .. }))
            {
                validate_driver_update(t, driver, &mut err);
            }

            for (index, op) in t.operations.iter().enumerate() {
                if let Some(reason) = Guardrails::check(op) {
                    err(format!("operation {index}: {reason}"));
                }
                if Self::is_session_only(op) {
                    err(format!(
                        "operation {index}: only game sessions make this change, and undo it when the game closes"
                    ));
                }
                if let Operation::Registry {
                    path,
                    reg_type,
                    value,
                    delete,
                    ..
                } = op
                {
                    validate_registry(path, *reg_type, value.as_ref(), *delete, index, &mut err);
                }
                if let Operation::PowerSetting {
                    subgroup,
                    setting,
                    ac,
                    dc,
                    ..
                } = op
                {
                    if let Some(problem) = PowerSettings::subgroup_problem(*subgroup, *setting) {
                        err(format!("operation {index}: {problem}"));
                    }
                    if ac.is_none() && dc.is_none() {
                        err(format!(
                            "operation {index}: a power setting needs an AC or DC value, or both"
                        ));
                    }
                }
                if let Operation::Ini {
                    section,
                    key,
                    value,
                    ..
                } = op
                    && (section.is_empty()
                        || key.is_empty()
                        || key.contains('=')
                        || section.chars().any(char::is_control)
                        || key.chars().any(char::is_control)
                        || value.chars().any(char::is_control))
                {
                    err(format!(
                        "operation {index}: ini section and key must be set, on one line, and the key can't contain \"=\""
                    ));
                }

                let per_user = Self::is_per_user(op);
                if per_user && t.scope != TweakScope::User {
                    err(format!(
                        "operation {index}: per-user changes need scope \"user\""
                    ));
                }
                if !per_user && t.scope == TweakScope::User {
                    err(format!(
                        "operation {index}: a user tweak makes only per-user changes: split the machine's into a tweak of its own"
                    ));
                }
                if matches!(
                    op,
                    Operation::Registry {
                        hive: RegHive::DefaultUser,
                        ..
                    } | Operation::RegistryFlags {
                        hive: RegHive::DefaultUser,
                        ..
                    }
                ) && t.scope != TweakScope::Machine
                {
                    err(format!(
                        "operation {index}: Default user changes need scope \"machine\""
                    ));
                }
            }
        }

        errors
    }
}

fn file_name(resource: &str) -> &str {
    let without_prefix = resource
        .strip_prefix(TweakCatalog::RESOURCE_PREFIX)
        .unwrap_or(resource);
    without_prefix
        .strip_suffix(".json")
        .unwrap_or(without_prefix)
}

fn is_module_file(resource: &str) -> bool {
    file_name(resource).ends_with(MODULE_SUFFIX)
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn is_policy_path(path: &str) -> bool {
    path.eq_ignore_ascii_case(POLICY_ROOT)
        || (path.len() > POLICY_ROOT.len()
            && path[..POLICY_ROOT.len()].eq_ignore_ascii_case(POLICY_ROOT)
            && path.as_bytes()[POLICY_ROOT.len()] == b'\\')
}

/// Matches `^[a-z0-9]+(-[a-z0-9]+)*(\.[a-z0-9]+(-[a-z0-9]+)*)+$`.
fn is_valid_tweak_id(id: &str) -> bool {
    let segments: Vec<&str> = id.split('.').collect();
    if segments.len() < 2 {
        return false;
    }
    segments.iter().all(|seg| is_kebab_words(seg))
}

fn is_kebab_words(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.split('-').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn validate_driver_update(t: &Tweak, driver_id: &str, err: &mut impl FnMut(String)) {
    if t.operations.len() != 1 {
        err("a driverUpdate tweak has no other operation".to_owned());
    }
    if t.category != DRIVERS_CATEGORY || t.scope != TweakScope::Machine {
        err(format!(
            "driverUpdate tweaks need category \"{DRIVERS_CATEGORY}\" and scope \"machine\""
        ));
    }
    let Some(driver) = DriverUpdates::find(driver_id) else {
        return;
    };
    if let Some(problem) = DriverUpdates::install_problem(driver) {
        err(problem);
    } else if let Some(fix) = &driver.fixes
        && !t.sources.iter().any(|s| s.url == fix.bulletin)
    {
        err(format!(
            "driverUpdate of driver {}: its sources must link {}, the bulletin of the flaw it fixes ({})",
            driver.id, fix.bulletin, fix.cve
        ));
    }
    let needs_reboot = driver.restart == DriverRestart::Required;
    if t.requires_reboot != needs_reboot {
        err(format!(
            "requiresReboot must be {}: driver {} restarts {}",
            if needs_reboot { "true" } else { "false" },
            driver.id,
            if needs_reboot {
                "always"
            } else {
                "only when Windows asks"
            }
        ));
    }
    if driver.undo == DriverUndo::RollBack && t.tier == Tier::Safe {
        err(
            "setup never installs an optional driver by default: a driver undo takes back can't be Safe tier"
                .to_owned(),
        );
    }
}

fn validate_registry(
    path: &str,
    reg_type: crate::model::RegKind,
    value: Option<&serde_json::Value>,
    delete: bool,
    index: usize,
    err: &mut impl FnMut(String),
) {
    if path.is_empty()
        || path.starts_with('\\')
        || path.ends_with('\\')
        || path.contains('/')
        || path.contains(r"\\")
    {
        err(format!(
            "operation {index}: malformed registry path \"{path}\""
        ));
    }
    if (path.len() >= 5 && path[..5].eq_ignore_ascii_case("HKEY_"))
        || (path.starts_with("HK") && path.contains(':'))
    {
        err(format!("operation {index}: path must not include the hive"));
    }
    if delete && value.is_some() {
        err(format!("operation {index}: delete must not have a value"));
    }
    if !delete {
        let well_formed =
            value.is_some_and(|v| RegValue::new(reg_type, v.clone()).is_well_formed());
        if !well_formed {
            err(format!(
                "operation {index}: value doesn't match type {reg_type:?}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_loads_and_validates_cleanly() {
        let catalog = TweakCatalog::load_embedded().expect("embedded catalog must validate");
        assert!(catalog.all().len() > 50);
        assert!(catalog.find("drivers.amd-psp").is_some());
        assert!(catalog.find("valorant.fullscreen").is_some());
        assert!(catalog.find("valorant.vsync-off").is_some());

        // Dynamic app package fallback works for uncataloged, unguarded packages.
        let spotify = catalog
            .find("apps.package.SpotifyAB.SpotifyMusic")
            .expect("spotify fallback");
        assert_eq!(spotify.title, "Remove Spotify");
        assert_eq!(spotify.tier, Tier::Moderate);
        assert_eq!(spotify.evidence, Evidence::Recommended);

        // Kept apps return None.
        assert!(
            catalog
                .find("apps.package.Microsoft.MicrosoftEdge")
                .is_none()
        );

        // wait_for_games attaches VALORANT/R6/LoL processes to drivers.amd-psp and graphics.highest-refresh-rate.
        let psp = catalog.find("drivers.amd-psp").unwrap();
        let Operation::DriverUpdate {
            requires_closed, ..
        } = &psp.operations[0]
        else {
            panic!("expected DriverUpdate");
        };
        assert!(
            requires_closed
                .iter()
                .any(|p| p == "VALORANT-Win64-Shipping")
        );
        assert!(requires_closed.iter().any(|p| p == "RainbowSix"));
        assert!(requires_closed.iter().any(|p| p == "League of Legends"));
    }

    #[test]
    fn core_categories_includes_all_16_core_files_scan_and_session() {
        let cats = TweakCatalog::core_categories();
        assert_eq!(cats.len(), 18);
        assert!(cats.contains("ads"));
        assert!(cats.contains("drivers"));
        assert!(cats.contains("update"));
        assert!(cats.contains("scan"));
        assert!(cats.contains("session"));
        assert!(!cats.contains("valorant"));
    }
}
