//! User tweak selection, profile upgrades, resolution, target de-duplication, and leftover detection.
//! Faithful Rust port of `Zeroframe.Core/Catalog/Selection.cs` and `ReadProfile` in `Commands.Selection.cs`.

use crate::catalog::app_packages::AppPackages;
use crate::catalog::facts::Facts;
use crate::catalog::tweak_catalog::TweakCatalog;
use crate::model::{
    EntryStatus, Operation, RegHive, RegKind, RegNative, RegValue, Tweak, TweakPrefixes,
    TweakScope, parse_jsonc_value,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

/// Which tweaks to apply: every Safe-tier tweak in the chosen profiles, plus explicit includes,
/// minus explicit excludes. Also the format of an exported profile file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    #[serde(default = "Selection::deserialize_default_version")]
    pub version: u32,
    #[serde(default = "Selection::default_profiles")]
    pub profiles: Vec<String>,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub back_with: BTreeMap<String, Vec<String>>,
}

impl Selection {
    pub const CURRENT_VERSION: u32 = 3;

    fn deserialize_default_version() -> u32 {
        1
    }

    fn default_profiles() -> Vec<String> {
        vec!["debloat".to_owned(), "competitive".to_owned()]
    }
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            version: Self::CURRENT_VERSION,
            profiles: Self::default_profiles(),
            include: Vec::new(),
            exclude: Vec::new(),
            back_with: BTreeMap::new(),
        }
    }
}

/// What a run added to the saved selection, so undoing the whole run takes it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionEdit {
    #[serde(default)]
    pub included: Vec<String>,
    #[serde(default)]
    pub unexcluded: Vec<String>,
}

/// Defaults the selection leaves out because they need `need`, which it excludes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOutDefaults {
    pub need: Tweak,
    pub tweaks: Vec<Tweak>,
}

impl LeftOutDefaults {
    /// Human-readable reason, e.g. `"Leaves out Offline maps service off: it needs Remove Maps, which your selection leaves out."`
    pub fn reason(&self) -> String {
        let titles: Vec<&str> = self.tweaks.iter().map(|t| t.title.as_str()).collect();
        let list = if titles.len() == 1 {
            titles[0].to_owned()
        } else {
            format!(
                "{} and {}",
                titles[..titles.len() - 1].join(", "),
                titles[titles.len() - 1]
            )
        };
        let verb = if titles.len() == 1 {
            "it needs"
        } else {
            "they need"
        };
        format!(
            "Leaves out {list}: {verb} {}, which your selection leaves out.",
            self.need.title
        )
    }

    /// What selecting `need` brings back, itself included: `"both"`, or `"them all"`.
    pub fn all(&self) -> &'static str {
        if self.tweaks.len() == 1 {
            "both"
        } else {
            "them all"
        }
    }
}

/// Result of resolving a [`Selection`] against a [`TweakCatalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSelection {
    pub tweaks: Vec<Tweak>,
    pub added_dependencies: Vec<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub left_out: Vec<LeftOutDefaults>,
}

/// Lightweight view of a journal entry used by leftover and split-off analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEntry {
    pub batch_id: String,
    pub seq: i32,
    pub tweak_id: String,
    pub operation: Operation,
    pub status: EntryStatus,
}

/// A tweak with journal entries still in effect, newest batch first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedTweak {
    pub tweak_id: String,
    pub batches: Vec<String>,
    pub entries: Vec<AppliedEntry>,
}

/// Changes setup no longer makes but leaves in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftInEffect {
    pub tweak_id: String,
    pub selected: bool,
    pub entries: Vec<AppliedEntry>,
    pub no_longer_applies: bool,
}

impl LeftInEffect {
    /// Each change once, from its newest batch, preserving order.
    pub fn changes(&self) -> Vec<&AppliedEntry> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in &self.entries {
            if seen.insert(SelectionResolver::op_key(&entry.operation)) {
                out.push(entry);
            }
        }
        out
    }
}

/// Result of [`SelectionEditor::choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooseResult {
    pub updated: Selection,
    /// Dependents left out with the excluded ids they need, in deterministic discovery order.
    pub left_out: Vec<(String, Vec<String>)>,
    /// Excluded tweaks brought back because every need they waited on is now included.
    pub back: Vec<String>,
}

pub struct SelectionResolver;

impl SelectionResolver {
    /// Resolves `selection` against `catalog`: dependencies first, then catalog order, then dynamic app packages.
    pub fn resolve(catalog: &TweakCatalog, selection: &Selection) -> ResolvedSelection {
        let mut errors = Vec::new();
        for p in &selection.profiles {
            if !TweakCatalog::is_known_profile(p) {
                errors.push(format!(
                    "Unknown profile \"{p}\". Profiles: {}.",
                    TweakCatalog::KNOWN_PROFILES.join(", ")
                ));
            }
        }
        let warnings = Self::skipped(catalog, selection);

        let excluded: HashSet<String> = selection
            .exclude
            .iter()
            .map(|id| AppPackages::id_key(id))
            .collect();
        let mut chosen: HashSet<String> = HashSet::new();
        for t in catalog.all() {
            if t.tier == crate::model::Tier::Safe
                && t.profiles.iter().any(|p| selection.profiles.contains(p))
            {
                chosen.insert(AppPackages::id_key(&t.id));
            }
        }
        let included: HashSet<String> = selection
            .include
            .iter()
            .filter(|id| catalog.find(id).is_some())
            .map(|id| AppPackages::id_key(id))
            .collect();
        for id in &included {
            chosen.insert(id.clone());
        }
        for id in &excluded {
            chosen.remove(id);
        }

        // Defaults that transitively need an excluded tweak are left out cleanly instead of erroring.
        let mut left_out_pairs: Vec<(Tweak, Tweak)> = Vec::new();
        if !excluded.is_empty() {
            let mut seen = HashSet::new();
            for t in catalog.all() {
                let key = AppPackages::id_key(&t.id);
                if t.depends_on.is_empty() || !chosen.contains(&key) || included.contains(&key) {
                    continue;
                }
                seen.clear();
                if let Some(need) = excluded_need(catalog, t, &excluded, &mut seen) {
                    chosen.remove(&key);
                    left_out_pairs.push((need, t.clone()));
                }
            }
        }

        let mut added = Vec::new();
        let mut ordered = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();

        #[allow(clippy::too_many_arguments)]
        fn visit(
            catalog: &TweakCatalog,
            t: Tweak,
            required_by: Option<&str>,
            chosen: &HashSet<String>,
            excluded: &HashSet<String>,
            visited: &mut HashSet<String>,
            added: &mut Vec<String>,
            errors: &mut Vec<String>,
            ordered: &mut Vec<Tweak>,
        ) {
            let key = AppPackages::id_key(&t.id);
            if !visited.insert(key.clone()) {
                return;
            }
            if let Some(req) = required_by
                && !chosen.contains(&key)
            {
                if excluded.contains(&key) {
                    errors.push(format!("{req} needs {}, which is excluded.", t.id));
                    return;
                }
                added.push(t.id.clone());
            }
            for dep_id in &t.depends_on {
                if let Some(dep) = catalog.find(dep_id) {
                    visit(
                        catalog,
                        dep,
                        Some(&t.id),
                        chosen,
                        excluded,
                        visited,
                        added,
                        errors,
                        ordered,
                    );
                }
            }
            ordered.push(t);
        }

        for t in catalog.all() {
            if chosen.contains(&AppPackages::id_key(&t.id)) {
                visit(
                    catalog,
                    t.clone(),
                    None,
                    &chosen,
                    &excluded,
                    &mut visited,
                    &mut added,
                    &mut errors,
                    &mut ordered,
                );
            }
        }
        // Dynamic app packages last, in the order picked.
        for id in &selection.include {
            if AppPackages::package(id).is_some()
                && chosen.contains(&AppPackages::id_key(id))
                && let Some(t) = catalog.find(id)
            {
                visit(
                    catalog,
                    t,
                    None,
                    &chosen,
                    &excluded,
                    &mut visited,
                    &mut added,
                    &mut errors,
                    &mut ordered,
                );
            }
        }

        // Group left-out defaults by need.id, preserving first-seen order.
        let mut left_out: Vec<LeftOutDefaults> = Vec::new();
        for (need, tweak) in left_out_pairs {
            if let Some(group) = left_out.iter_mut().find(|g| g.need.id == need.id) {
                group.tweaks.push(tweak);
            } else {
                left_out.push(LeftOutDefaults {
                    need,
                    tweaks: vec![tweak],
                });
            }
        }

        ResolvedSelection {
            tweaks: ordered,
            added_dependencies: added,
            errors,
            warnings,
            left_out,
        }
    }

    /// Resolves an explicit list of tweak picks (matching `HostMethods.ResolvePicks`).
    pub fn resolve_picks(
        catalog: &TweakCatalog,
        ids: &[String],
    ) -> Result<ResolvedSelection, String> {
        if ids.is_empty() {
            return Err("Pick at least one tweak.".to_owned());
        }
        let mut distinct = Vec::with_capacity(ids.len());
        let mut seen = HashSet::new();
        for id in ids {
            if id.is_empty() {
                return Err("The request has an empty id.".to_owned());
            }
            if catalog.find(id).is_none() {
                return Err(AppPackages::kept(id)
                    .unwrap_or_else(|| format!("Zeroframe has no tweak \"{id}\".")));
            }
            if seen.insert(id.clone()) {
                distinct.push(id.clone());
            }
        }
        let resolved = Self::resolve(
            catalog,
            &Selection {
                version: Selection::CURRENT_VERSION,
                profiles: Vec::new(),
                include: distinct,
                exclude: Vec::new(),
                back_with: BTreeMap::new(),
            },
        );
        if !resolved.errors.is_empty() {
            return Err(resolved.errors.join(" "));
        }
        Ok(resolved)
    }

    /// Notes for ids named in `selection` that `catalog` has no tweak for (kept packages say why).
    pub fn skipped(catalog: &TweakCatalog, selection: &Selection) -> Vec<String> {
        selection
            .include
            .iter()
            .chain(selection.exclude.iter())
            .filter(|id| catalog.find(id).is_none())
            .map(|id| {
                let reason = AppPackages::kept(id)
                    .unwrap_or_else(|| "this version has no tweak with that id.".to_owned());
                format!("Skipped \"{id}\": {reason}")
            })
            .collect()
    }

    /// Scanner fixes that setup should run: drops fixes whose every operation is already covered by a
    /// selected or explicitly excluded tweak.
    pub fn setup_fixes(
        catalog: &TweakCatalog,
        selection: &Selection,
        resolved: &ResolvedSelection,
        fixes: &[Tweak],
    ) -> Vec<Tweak> {
        let mut covered = HashSet::new();
        for t in &resolved.tweaks {
            for op in &t.operations {
                covered.insert(Self::op_key(op));
            }
        }
        for id in &selection.exclude {
            if let Some(t) = catalog.find(id) {
                for op in &t.operations {
                    covered.insert(Self::op_key(op));
                }
            }
        }
        fixes
            .iter()
            .filter(|f| {
                !f.operations
                    .iter()
                    .all(|op| covered.contains(&Self::op_key(op)))
            })
            .cloned()
            .collect()
    }

    /// `askInSetup` tweaks not yet answered in `selection`, in catalog order.
    pub fn unanswered(catalog: &TweakCatalog, selection: &Selection) -> Vec<Tweak> {
        let answered: HashSet<&str> = selection
            .include
            .iter()
            .chain(selection.exclude.iter())
            .map(String::as_str)
            .collect();
        catalog
            .all()
            .iter()
            .filter(|t| t.ask_in_setup && !answered.contains(t.id.as_str()))
            .cloned()
            .collect()
    }

    /// Changes still in effect that `resolved` no longer makes (matching `SelectionResolver.Leftovers`).
    pub fn left_in_effect(
        applied: &[AppliedTweak],
        resolved: &ResolvedSelection,
        facts: &BTreeSet<String>,
    ) -> Vec<LeftInEffect> {
        let applies: Vec<&Tweak> = resolved
            .tweaks
            .iter()
            .filter(|t| Facts::holds(&t.applies_when, facts))
            .collect();
        let chosen: HashSet<String> = applies.iter().map(|t| AppPackages::id_key(&t.id)).collect();
        let inapplicable: HashSet<String> = resolved
            .tweaks
            .iter()
            .filter(|t| !Facts::holds(&t.applies_when, facts))
            .map(|t| AppPackages::id_key(&t.id))
            .collect();

        let mut current: HashSet<String> = HashSet::new();
        for t in &applies {
            for op in &t.operations {
                for target in Self::targets(op) {
                    current.insert(target);
                }
            }
            for copy in replay_new_user_ops_for_targets(t) {
                for target in Self::targets(&copy) {
                    current.insert(target);
                }
            }
        }

        let mut left = Vec::new();
        for a in applied
            .iter()
            .filter(|a| !a.tweak_id.starts_with(TweakPrefixes::SCAN))
        {
            let key = AppPackages::id_key(&a.tweak_id);
            if !chosen.contains(&key) {
                left.push(LeftInEffect {
                    tweak_id: a.tweak_id.clone(),
                    selected: false,
                    entries: a.entries.clone(),
                    no_longer_applies: inapplicable.contains(&key),
                });
                continue;
            }
            let dropped: Vec<AppliedEntry> = a
                .entries
                .iter()
                .filter(|e| {
                    !Self::targets(&e.operation)
                        .iter()
                        .all(|t| current.contains(t))
                })
                .cloned()
                .collect();
            if !dropped.is_empty() {
                left.push(LeftInEffect {
                    tweak_id: a.tweak_id.clone(),
                    selected: true,
                    entries: dropped,
                    no_longer_applies: false,
                });
            }
        }
        left
    }

    /// What an operation changes, without the value it sets or its wording.
    /// A `PowerSetting` has one target per side (`AC` / `DC`); every other operation has one target.
    pub fn targets(op: &Operation) -> Vec<String> {
        match op {
            Operation::PowerSetting {
                scheme,
                subgroup,
                setting,
                ac,
                dc,
                ..
            } => {
                let mut out = Vec::with_capacity(2);
                if ac.is_some() {
                    out.push(format!("powerSetting|{scheme}|{subgroup}|{setting}|AC"));
                }
                if dc.is_some() {
                    out.push(format!("powerSetting|{scheme}|{subgroup}|{setting}|DC"));
                }
                out
            }
            _ => vec![target_single(op)],
        }
    }

    /// Returns the untaken portion of `op` (for `PowerSetting`, stripping sides already in `taken`),
    /// or `None` when every target of `op` is already in `taken`.
    pub fn untaken_op(op: &Operation, taken: &HashSet<String>) -> Option<Operation> {
        match op {
            Operation::PowerSetting {
                scheme,
                subgroup,
                setting,
                label,
                ac,
                dc,
            } => {
                let keep_ac = ac.filter(|_| {
                    !taken.contains(&format!("powerSetting|{scheme}|{subgroup}|{setting}|AC"))
                });
                let keep_dc = dc.filter(|_| {
                    !taken.contains(&format!("powerSetting|{scheme}|{subgroup}|{setting}|DC"))
                });
                if keep_ac.is_none() && keep_dc.is_none() {
                    None
                } else {
                    Some(Operation::PowerSetting {
                        scheme: *scheme,
                        subgroup: *subgroup,
                        setting: *setting,
                        label: label.clone(),
                        ac: keep_ac,
                        dc: keep_dc,
                    })
                }
            }
            _ => {
                if taken.contains(&target_single(op)) {
                    None
                } else {
                    Some(op.clone())
                }
            }
        }
    }

    /// Checks whether any target of `op` is not yet in `taken`; if so, inserts all targets of `op`
    /// into `taken` and returns `true`, else returns `false`.
    pub fn untaken(op: &Operation, taken: &mut HashSet<String>) -> bool {
        let Some(remaining) = Self::untaken_op(op, taken) else {
            return false;
        };
        for target in Self::targets(&remaining) {
            taken.insert(target);
        }
        true
    }

    /// Compact JSON representation of `op` (matching C# `ZeroframeJson.CompactOptions`).
    pub fn op_key(op: &Operation) -> String {
        serde_json::to_string(op).expect("Operation serialization is infallible")
    }
}

fn excluded_need(
    catalog: &TweakCatalog,
    tweak: &Tweak,
    excluded: &HashSet<String>,
    seen: &mut HashSet<String>,
) -> Option<Tweak> {
    for dep_id in &tweak.depends_on {
        if let Some(dep) = catalog.find(dep_id)
            && seen.insert(dep.id.clone())
        {
            if excluded.contains(&AppPackages::id_key(&dep.id)) {
                return Some(dep);
            }
            if let Some(need) = excluded_need(catalog, &dep, excluded, seen) {
                return Some(need);
            }
        }
    }
    None
}

fn target_single(op: &Operation) -> String {
    match op {
        Operation::Registry {
            hive, path, name, ..
        } => format!("registry|{hive}|{}|{}", fold(path), fold(name)),
        Operation::RegistryFlags {
            hive,
            path,
            name,
            clear,
            set,
            ..
        } => format!(
            "registryFlags|{hive}|{}|{}|{:08X}",
            fold(path),
            fold(name),
            clear | set
        ),
        Operation::Service { name, .. } | Operation::ServiceStop { name } => {
            format!("service|{}", fold(name))
        }
        Operation::PnpDevice { hardware_id, .. } => format!("pnpDevice|{}", fold(hardware_id)),
        Operation::ScheduledTask { path, .. } => format!("scheduledTask|{}", fold(path)),
        Operation::AppxRemove { name } => format!("appxRemove|{}", fold(name)),
        Operation::OptionalFeature { name, .. } => format!("optionalFeature|{}", fold(name)),
        Operation::PowerPlan { scheme, .. } => format!("powerPlan|{scheme}"),
        Operation::NetAdapterProperty {
            adapter, keyword, ..
        } => format!(
            "netAdapterProperty|{}|{}",
            fold(adapter.as_deref().unwrap_or("")),
            fold(keyword)
        ),
        Operation::SettingsPageVisibility { token } => {
            format!("settingsPageVisibility|{}", fold(token))
        }
        Operation::DirectXGlobalSetting { name, .. } => {
            format!("directxGlobalSetting|{}", fold(name))
        }
        Operation::Pointer {
            acceleration,
            speed,
        } => format!("pointer|{}|{}", acceleration.is_some(), speed.is_some()),
        Operation::QosPolicy { name, .. } => format!("qosPolicy|{}", fold(name)),
        Operation::FirewallRule { name, .. } => format!("firewallRule|{}", fold(name)),
        Operation::Ini {
            path, section, key, ..
        } => format!("ini|{}|{}|{}", fold(path), fold(section), fold(key)),
        Operation::NvidiaSetting { app, setting, .. } => {
            format!(
                "nvidiaSetting|{}|{setting}",
                fold(app.as_deref().unwrap_or(""))
            )
        }
        Operation::DriverUpdate { driver, .. } => format!("driverUpdate|{}", fold(driver)),
        Operation::PowerActive { .. } => "PowerActiveOp".to_owned(),
        Operation::DevicePower => "DevicePowerOp".to_owned(),
        Operation::MsiMode => "MsiModeOp".to_owned(),
        Operation::MemoryAgent { .. } => "MemoryAgentOp".to_owned(),
        Operation::DisplayRefresh { .. } => "DisplayRefreshOp".to_owned(),
        _ => SelectionResolver::op_key(op),
    }
}

fn fold(text: &str) -> String {
    text.to_uppercase()
}

/// Computes the `DefaultUser` copy and `RunOnce` operations that `NewUsers.Replay(tweak, _ => RegValue.Dword(0))`
/// generates, used by [`SelectionResolver::left_in_effect`] to recognize targets belonging to new-account copies.
fn replay_new_user_ops_for_targets(tweak: &Tweak) -> Vec<Operation> {
    if tweak.scope != TweakScope::User {
        return Vec::new();
    }
    const RUN_ONCE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    let mut copies = Vec::new();
    let mut commands = Vec::new();

    for op in &tweak.operations {
        match op {
            Operation::Registry {
                hive: RegHive::Hkcu,
                path,
                name,
                reg_type,
                value,
                delete,
            } => {
                if in_classes(path) {
                    if !delete
                        && let Some(val) = value
                        && let Some(cmd) =
                            reg_add_command(path, name, &RegValue::new(*reg_type, val.clone()))
                    {
                        commands.push(cmd);
                    }
                } else {
                    copies.push(Operation::Registry {
                        hive: RegHive::DefaultUser,
                        path: path.clone(),
                        name: name.clone(),
                        reg_type: *reg_type,
                        value: value.clone(),
                        delete: *delete,
                    });
                    if !delete
                        && is_set_at_first_sign_in(path, name)
                        && let Some(val) = value
                        && let Some(cmd) =
                            reg_add_command(path, name, &RegValue::new(*reg_type, val.clone()))
                    {
                        commands.push(cmd);
                    }
                }
            }
            Operation::RegistryFlags {
                hive: RegHive::Hkcu,
                path,
                name,
                clear,
                set,
                create_when_missing,
            } if !in_classes(path) => {
                copies.push(Operation::RegistryFlags {
                    hive: RegHive::DefaultUser,
                    path: path.clone(),
                    name: name.clone(),
                    clear: *clear,
                    set: *set,
                    create_when_missing: *create_when_missing,
                });
                if is_set_at_first_sign_in(path, name) {
                    let whole = RegValue::dword(*set);
                    if let Some(cmd) = reg_add_command(path, name, &whole) {
                        commands.push(cmd);
                    }
                }
            }
            _ => {}
        }
    }

    let count = commands.len();
    for (i, command) in commands.into_iter().enumerate() {
        let name = if count > 1 {
            format!("Zeroframe.{}.{}", tweak.id, i + 1)
        } else {
            format!("Zeroframe.{}", tweak.id)
        };
        copies.push(Operation::Registry {
            hive: RegHive::DefaultUser,
            path: RUN_ONCE_KEY.to_owned(),
            name,
            reg_type: RegKind::String,
            value: Some(serde_json::Value::String(command)),
            delete: false,
        });
    }
    copies
}

fn in_classes(path: &str) -> bool {
    const CLASSES_PREFIX: &str = r"Software\Classes\";
    path.eq_ignore_ascii_case(r"Software\Classes")
        || (path.len() >= CLASSES_PREFIX.len()
            && path[..CLASSES_PREFIX.len()].eq_ignore_ascii_case(CLASSES_PREFIX))
}

fn is_set_at_first_sign_in(path: &str, name: &str) -> bool {
    const FIRST_SIGN_IN: &[(&str, &str)] = &[
        (
            r"Software\Microsoft\Windows\CurrentVersion\Search",
            "SearchboxTaskbarMode",
        ),
        (r"Control Panel\Desktop", "UserPreferencesMask"),
    ];
    FIRST_SIGN_IN
        .iter()
        .any(|&(p, n)| path.eq_ignore_ascii_case(p) && name.eq_ignore_ascii_case(n))
}

fn reg_add_command(path: &str, name: &str, value: &RegValue) -> Option<String> {
    let (reg_type, data) = match value.to_native().ok()? {
        RegNative::Dword(d) => ("REG_DWORD", d.to_string()),
        RegNative::Binary(b) => ("REG_BINARY", crate::model::hex_encode_upper(&b)),
        RegNative::String(s) if value.kind == RegKind::String => ("REG_SZ", s),
        _ => return None,
    };
    let key = reg_arg(&format!(r"HKCU\{path}"))?;
    let val_name = reg_arg(name)?;
    let arg = reg_arg(&data)?;
    let v_part = if name.is_empty() {
        "/ve".to_owned()
    } else {
        format!("/v {val_name}")
    };
    let d_part = if data.is_empty() {
        String::new()
    } else {
        format!(" /d {arg}")
    };
    let cmd = format!("reg add {key} {v_part} /t {reg_type}{d_part} /f");
    if cmd.encode_utf16().count() <= 260 {
        Some(cmd)
    } else {
        None
    }
}

fn reg_arg(text: &str) -> Option<String> {
    if text
        .chars()
        .any(|c| matches!(c, '"' | '%') || c.is_control())
    {
        return None;
    }
    if !text.contains(' ') {
        Some(text.to_owned())
    } else if text.ends_with('\\') {
        None
    } else {
        Some(format!("\"{text}\""))
    }
}

pub struct SelectionEditor;

impl SelectionEditor {
    /// Tweaks that took over part of an older one, with the first selection version that knows them.
    pub const SPLITS: &'static [(u32, &'static str, &'static str)] = &[
        (2, "ai.recall-user", "ai.recall"),
        (2, "ai.copilot-button", "ai.copilot"),
        (2, "gamebar.capture-policy", "gamebar.capture-off"),
        (
            2,
            "telemetry.diagnostic-data-setting",
            "telemetry.diagnostic-data",
        ),
        (
            2,
            "telemetry.advertising-id-policy",
            "telemetry.advertising-id",
        ),
        (
            2,
            "update.no-peer-sharing-setting",
            "update.no-peer-sharing",
        ),
        (2, "ads.suggestions-policy", "ads.windows-suggestions"),
        (3, "ai.click-to-do-user", "ai.click-to-do"),
        (3, "ai.copilot-user", "ai.copilot"),
        (3, "ads.consumer-features-user", "ads.consumer-features"),
        (3, "ads.search-web-user", "ads.search-web"),
    ];

    /// Upgrades a selection from an older version to [`Selection::CURRENT_VERSION`], carrying over
    /// exclusions across every split introduced after `selection.version`.
    pub fn upgrade(mut selection: Selection) -> Selection {
        if selection.version >= Selection::CURRENT_VERSION {
            return selection;
        }
        let named: HashSet<String> = selection
            .include
            .iter()
            .chain(selection.exclude.iter())
            .cloned()
            .collect();
        let excluded: HashSet<String> = selection.exclude.iter().cloned().collect();
        let old_version = selection.version;
        selection.version = Selection::CURRENT_VERSION;
        for &(since, new_id, old_id) in Self::SPLITS {
            if since > old_version && excluded.contains(old_id) && !named.contains(new_id) {
                selection.exclude.push(new_id.to_owned());
            }
        }
        selection
    }

    /// Parses a profile JSON/JSONC string, defaulting a missing `"version"` field to `1`, validating
    /// `1..=Selection::CURRENT_VERSION`, and running [`Self::upgrade`].
    pub fn load_profile_json(json: &str) -> Result<Selection, String> {
        let value = parse_jsonc_value(json).map_err(|e| format!("Invalid profile JSON: {e}"))?;
        let Some(obj) = value.as_object() else {
            return Err("Profile JSON must be an object.".to_owned());
        };
        let has_version = obj.keys().any(|k| k.eq_ignore_ascii_case("version"));

        // Normalize property names case-insensitively (matching .NET JsonSerializerDefaults.Web).
        let mut normalized = serde_json::Map::new();
        for (k, v) in obj {
            let canonical = if k.eq_ignore_ascii_case("version") {
                "version"
            } else if k.eq_ignore_ascii_case("profiles") {
                "profiles"
            } else if k.eq_ignore_ascii_case("include") {
                "include"
            } else if k.eq_ignore_ascii_case("exclude") {
                "exclude"
            } else if k.eq_ignore_ascii_case("backWith") {
                "backWith"
            } else {
                k.as_str()
            };
            normalized.insert(canonical.to_owned(), v.clone());
        }

        let mut selection: Selection =
            serde_json::from_value(serde_json::Value::Object(normalized))
                .map_err(|e| format!("Invalid profile JSON: {e}"))?;
        if !has_version {
            selection.version = 1;
        }
        if selection.version < 1 || selection.version > Selection::CURRENT_VERSION {
            return Err(format!(
                "Profile version {} isn't supported; this Zeroframe reads versions 1 to {}.",
                selection.version,
                Selection::CURRENT_VERSION
            ));
        }
        Ok(Self::upgrade(selection))
    }

    /// Tweaks split from `ids` whose change one of `ids` made in `entries` (before the split).
    pub fn split_off(
        catalog: &TweakCatalog,
        ids: &HashSet<String>,
        entries: &[AppliedEntry],
    ) -> Vec<String> {
        let mut made = HashSet::new();
        for e in entries {
            if e.status != EntryStatus::RolledBack && ids.contains(&e.tweak_id) {
                for target in SelectionResolver::targets(&e.operation) {
                    made.insert(format!("{}|{target}", e.tweak_id));
                }
            }
        }
        let mut out = Vec::new();
        for &(_, new_id, old_id) in Self::SPLITS {
            if !ids.contains(new_id)
                && let Some(split) = catalog.find(new_id)
                && split.operations.iter().any(|op| {
                    SelectionResolver::targets(op)
                        .iter()
                        .any(|target| made.contains(&format!("{old_id}|{target}")))
                })
            {
                out.push(new_id.to_owned());
            }
        }
        out
    }

    /// Drops ids (and `back_with` keys) that `catalog` has no tweak for.
    pub fn clean(selection: &Selection, catalog: &TweakCatalog) -> Selection {
        Selection {
            version: selection.version,
            profiles: selection.profiles.clone(),
            include: selection
                .include
                .iter()
                .filter(|id| catalog.find(id).is_some())
                .cloned()
                .collect(),
            exclude: selection
                .exclude
                .iter()
                .filter(|id| catalog.find(id).is_some())
                .cloned()
                .collect(),
            back_with: selection
                .back_with
                .iter()
                .filter(|(k, _)| catalog.find(k).is_some())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// Modifies a selection's includes, excludes, optional profiles, and `back_with` metadata.
    pub fn modify(
        selection: &Selection,
        catalog: &TweakCatalog,
        include: &[String],
        exclude: &[String],
        profiles: Option<&[String]>,
        left_out: Option<&BTreeMap<String, Vec<String>>>,
    ) -> Selection {
        let cleaned = Self::clean(selection, catalog);
        let mut excluded_all: Vec<String> = exclude.to_vec();
        if let Some(lo) = left_out {
            excluded_all.extend(lo.keys().cloned());
        }

        let mut back_with: BTreeMap<String, Vec<String>> = cleaned
            .back_with
            .into_iter()
            .filter(|(k, _)| !exclude.contains(k))
            .collect();
        if let Some(lo) = left_out {
            for (id, needs) in lo {
                back_with.insert(id.clone(), needs.clone());
            }
        }

        let new_profiles = match profiles {
            Some(p) if !p.is_empty() => {
                let mut seen = HashSet::new();
                p.iter()
                    .filter(|item| seen.insert((*item).clone()))
                    .cloned()
                    .collect()
            }
            _ => cleaned.profiles,
        };

        Selection {
            version: cleaned.version,
            profiles: new_profiles,
            include: edit_id_list(&cleaned.include, &excluded_all, include),
            exclude: edit_id_list(&cleaned.exclude, include, &excluded_all),
            back_with,
        }
    }

    /// Excluded tweaks brought back by including `include`: those in `back_with` that needed one of
    /// `include` and have no other need remaining excluded.
    pub fn back(selection: &Selection, include: &[String]) -> Vec<String> {
        let include_set: HashSet<&str> = include.iter().map(String::as_str).collect();
        let remaining_excluded: HashSet<&str> = selection
            .exclude
            .iter()
            .map(String::as_str)
            .filter(|id| !include_set.contains(id))
            .collect();
        selection
            .exclude
            .iter()
            .filter(|id| {
                remaining_excluded.contains(id.as_str())
                    && selection.back_with.get(id.as_str()).is_some_and(|needs| {
                        needs.iter().any(|n| include_set.contains(n.as_str()))
                            && !needs
                                .iter()
                                .any(|n| remaining_excluded.contains(n.as_str()))
                    })
            })
            .cloned()
            .collect()
    }

    /// Undoes a [`SelectionEdit`] recorded when a batch was applied.
    pub fn take_back(selection: &Selection, edit: &SelectionEdit) -> Selection {
        let mut exclude = selection.exclude.clone();
        for id in &edit.unexcluded {
            if !exclude.iter().any(|e| AppPackages::id_eq(e, id)) {
                exclude.push(id.clone());
            }
        }
        let include: Vec<String> = selection
            .include
            .iter()
            .filter(|id| !edit.included.iter().any(|inc| AppPackages::id_eq(id, inc)))
            .cloned()
            .collect();
        let back_with: BTreeMap<String, Vec<String>> = selection
            .back_with
            .iter()
            .filter(|(k, needs)| {
                let was_unexcluded = edit.unexcluded.iter().any(|u| AppPackages::id_eq(k, u));
                !was_unexcluded
                    || needs
                        .iter()
                        .any(|need| exclude.iter().any(|e| AppPackages::id_eq(e, need)))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        Selection {
            version: selection.version,
            profiles: selection.profiles.clone(),
            include,
            exclude,
            back_with,
        }
    }

    /// Transitive dependents of `id` within `resolved`.
    pub fn dependents(resolved: &ResolvedSelection, id: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(id.to_owned());
        let mut queue = VecDeque::new();
        queue.push_back(id.to_owned());
        while let Some(needed) = queue.pop_front() {
            for t in &resolved.tweaks {
                if t.depends_on.iter().any(|d| d == &needed) && seen.insert(t.id.clone()) {
                    found.push(t.id.clone());
                    queue.push_back(t.id.clone());
                }
            }
        }
        found
    }

    /// Applies `include` and `exclude` to `saved`: excluding a tweak also leaves out its selected
    /// dependents (recording them in `back_with`), and including a tweak brings back dependents that
    /// were only out because of it.
    pub fn choose(
        saved: &Selection,
        catalog: &TweakCatalog,
        include: &[String],
        exclude: &[String],
    ) -> ChooseResult {
        let mut left_out_ordered: Vec<(String, Vec<String>)> = Vec::new();
        if !exclude.is_empty() {
            let resolved = SelectionResolver::resolve(catalog, saved);
            for need in exclude {
                for dependent in Self::dependents(&resolved, need) {
                    if exclude.contains(&dependent) {
                        continue;
                    }
                    if let Some((_, needs)) =
                        left_out_ordered.iter_mut().find(|(k, _)| k == &dependent)
                    {
                        needs.push(need.clone());
                    } else {
                        left_out_ordered.push((dependent, vec![need.clone()]));
                    }
                }
            }
        }
        let back = Self::back(saved, include);
        let mut include_all = include.to_vec();
        include_all.extend(back.iter().cloned());
        let left_out_map: BTreeMap<String, Vec<String>> =
            left_out_ordered.iter().cloned().collect();
        let updated = Self::modify(
            saved,
            catalog,
            &include_all,
            exclude,
            None,
            Some(&left_out_map),
        );
        ChooseResult {
            updated,
            left_out: left_out_ordered,
            back,
        }
    }
}

fn edit_id_list(saved: &[String], dropped: &[String], added: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen_keys = HashSet::new();
    for id in saved {
        if dropped.iter().any(|d| AppPackages::id_eq(id, d)) {
            continue;
        }
        let replacement = added
            .iter()
            .find(|a| AppPackages::id_eq(a, id))
            .unwrap_or(id);
        if seen_keys.insert(AppPackages::id_key(replacement)) {
            result.push(replacement.clone());
        }
    }
    for id in added {
        if seen_keys.insert(AppPackages::id_key(id)) {
            result.push(id.clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::power_settings::PowerSettings;
    use crate::model::Guid;

    #[test]
    fn load_profile_json_defaults_missing_version_to_1_and_upgrades_splits() {
        let v1_json = r#"{
            // v1 profile with no version field
            "profiles": ["debloat", "competitive"],
            "exclude": ["ai.recall", "ai.copilot", "ads.search-web"]
        }"#;
        let sel = SelectionEditor::load_profile_json(v1_json).unwrap();
        assert_eq!(sel.version, Selection::CURRENT_VERSION);
        assert!(sel.exclude.contains(&"ai.recall-user".to_owned()));
        assert!(sel.exclude.contains(&"ai.copilot-button".to_owned()));
        assert!(sel.exclude.contains(&"ai.copilot-user".to_owned()));
        assert!(sel.exclude.contains(&"ads.search-web-user".to_owned()));
    }

    #[test]
    fn load_profile_json_rejects_future_or_zero_version() {
        assert!(SelectionEditor::load_profile_json(r#"{"version": 0}"#).is_err());
        assert!(SelectionEditor::load_profile_json(r#"{"version": 99}"#).is_err());
    }

    #[test]
    fn upgrade_v2_only_applies_v3_splits_and_respects_explicit_include() {
        let v2 = Selection {
            version: 2,
            profiles: vec!["debloat".into()],
            include: vec!["ai.copilot-user".into()],
            exclude: vec![
                "ai.recall".into(),
                "ai.copilot".into(),
                "ads.search-web".into(),
            ],
            back_with: BTreeMap::new(),
        };
        let up = SelectionEditor::upgrade(v2);
        assert_eq!(up.version, 3);
        // v2 split is NOT applied when upgrading from v2.
        assert!(!up.exclude.contains(&"ai.recall-user".to_owned()));
        // v3 split for ai.copilot-user is NOT excluded because it's explicitly included.
        assert!(!up.exclude.contains(&"ai.copilot-user".to_owned()));
        // v3 split for ads.search-web IS excluded.
        assert!(up.exclude.contains(&"ads.search-web-user".to_owned()));
    }

    #[test]
    fn untaken_splits_power_setting_ac_and_dc_independently() {
        let both = Operation::PowerSetting {
            scheme: PowerSettings::BALANCED,
            subgroup: PowerSettings::PROCESSOR_SUBGROUP,
            setting: PowerSettings::CORE_PARKING_MIN_CORES,
            label: "Core parking".into(),
            ac: Some(100),
            dc: Some(50),
        };
        let ac_only = Operation::PowerSetting {
            scheme: PowerSettings::BALANCED,
            subgroup: PowerSettings::PROCESSOR_SUBGROUP,
            setting: PowerSettings::CORE_PARKING_MIN_CORES,
            label: "Core parking".into(),
            ac: Some(100),
            dc: None,
        };
        let mut taken = HashSet::new();
        assert!(SelectionResolver::untaken(&ac_only, &mut taken));
        let rem = SelectionResolver::untaken_op(&both, &taken).unwrap();
        assert!(matches!(
            rem,
            Operation::PowerSetting {
                ac: None,
                dc: Some(50),
                ..
            }
        ));
        assert!(SelectionResolver::untaken(&both, &mut taken));
        assert!(!SelectionResolver::untaken(&both, &mut taken));

        let plan = Operation::PowerPlan {
            scheme: Guid::ZERO,
            base_scheme: PowerSettings::BALANCED,
            name: "Test".into(),
            keep_timeouts: false,
        };
        assert_eq!(
            SelectionResolver::targets(&plan),
            vec![format!("powerPlan|{}", Guid::ZERO)]
        );
    }

    #[test]
    fn resolve_choose_and_take_back_with_embedded_catalog() {
        let catalog = TweakCatalog::load_embedded().unwrap();
        let default_sel = Selection::default();
        let resolved = SelectionResolver::resolve(&catalog, &default_sel);
        assert!(resolved.errors.is_empty(), "{:?}", resolved.errors);
        assert!(resolved.warnings.is_empty(), "{:?}", resolved.warnings);
        assert!(!resolved.tweaks.is_empty());

        // Choosing to exclude apps.maps also leaves out its dependent services.maps-off if selected.
        let maps_deps = catalog.dependents("apps.maps");
        if !maps_deps.is_empty() {
            let ch =
                SelectionEditor::choose(&default_sel, &catalog, &[], &["apps.maps".to_owned()]);
            assert!(ch.updated.exclude.contains(&"apps.maps".to_owned()));
            for (dep, _) in &ch.left_out {
                assert!(ch.updated.back_with.contains_key(dep));
            }
            // Re-including apps.maps brings back the dependent.
            let back =
                SelectionEditor::choose(&ch.updated, &catalog, &["apps.maps".to_owned()], &[]);
            for (dep, _) in &ch.left_out {
                assert!(back.back.contains(dep));
                assert!(back.updated.include.contains(dep));
            }
        }

        // TakeBack restores excluded and removes included.
        let edit = SelectionEdit {
            included: vec!["apps.package.SpotifyAB.SpotifyMusic".into()],
            unexcluded: vec!["ai.recall".into()],
        };
        let with_pick = Selection {
            include: vec!["apps.package.spotifyab.spotifymusic".into()],
            exclude: vec![],
            ..Selection::default()
        };
        let undone = SelectionEditor::take_back(&with_pick, &edit);
        assert!(undone.include.is_empty());
        assert!(undone.exclude.contains(&"ai.recall".to_owned()));
    }

    #[test]
    fn selection_missing_version_deserializes_to_1_while_default_is_current() {
        assert_eq!(Selection::default().version, Selection::CURRENT_VERSION);
        let parsed: Selection =
            serde_json::from_str(r#"{"profiles":["debloat"],"exclude":["ai.recall"]}"#).unwrap();
        assert_eq!(parsed.version, 1);
        let upgraded = SelectionEditor::upgrade(parsed);
        assert_eq!(upgraded.version, Selection::CURRENT_VERSION);
        assert!(upgraded.exclude.contains(&"ai.recall-user".to_owned()));
    }

    #[test]
    fn reg_add_command_enforces_utf16_code_unit_limit_not_utf8_bytes() {
        // Base template without data: "reg add HKCU\Software\Test /v Val /t REG_SZ /d  /f"
        let base_len = "reg add HKCU\\Software\\Test /v Val /t REG_SZ /d  /f"
            .encode_utf16()
            .count();
        let remaining = 260 - base_len;
        // 'é' is 2 UTF-8 bytes but 1 UTF-16 code unit: total UTF-8 bytes > 260, UTF-16 == 260.
        let exact_fit: String = "é".repeat(remaining);
        assert!(exact_fit.len() + base_len > 260);
        let cmd = reg_add_command(r"Software\Test", "Val", &RegValue::string(exact_fit));
        assert!(cmd.is_some());
        assert_eq!(cmd.unwrap().encode_utf16().count(), 260);

        let too_long: String = "é".repeat(remaining + 1);
        assert!(reg_add_command(r"Software\Test", "Val", &RegValue::string(too_long)).is_none());
    }
}
