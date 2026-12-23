//! Human-readable `.reg` backup of registry values a batch of tweaks replaced.
//! Faithful Rust port of `Zeroframe.Core/Engine/RegistryBackup.cs`.

use crate::engine::handler::RegistryWrites;
use crate::engine::reg_file;
use crate::engine::tweak_engine::TweakReport;
use crate::model::{MsiKeys, Operation, RegHive, RegValue, ServiceStart};
use crate::platform::{
    AppxPackage, NetAdapterProperty, PciDevice, PlatformContext, ProvisionedAppx, ServiceRegistry,
    ServiceState,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

/// The file in the batch's folder: the only one Zeroframe writes there, and the only one it deletes.
pub const FILE_NAME: &str = "registry-before.reg";

/// Where the file names the Default user's hive under `HKEY_USERS`.
pub const DEFAULT_USER_MOUNT: &str = "ZeroframeDefaultUser";

/// Comment at the top of each block of lines undo can't put back exactly.
pub const UNRESOLVED: &str = "Undo can't put this back exactly; this file keeps it.";

const CHANGE_PREFIX: &str = "; Zeroframe change: ";
const MARK: &str = "; Undo can't put this back exactly; this file keeps it.";

const SETTINGS_PAGE_VISIBILITY_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const SETTINGS_PAGE_VISIBILITY_VALUE: &str = "SettingsPageVisibility";
const DIRECTX_GLOBAL_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const DIRECTX_GLOBAL_VALUE: &str = "DirectXUserGlobalSettings";
const ONEDRIVE_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const ONEDRIVE_RUN_ONCE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const ONEDRIVE_SETUP_VALUE: &str = "OneDriveSetup";
const APPX_DEPROVISIONED_ROOT: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";
const UPDATE_PAUSE_POLICY_KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
const UPDATE_PAUSE_QUALITY_VALUE: &str = "PauseQualityUpdatesStartTime";
const UPDATE_PAUSE_FEATURE_VALUE: &str = "PauseFeatureUpdatesStartTime";
const DRIVER_CLASSES: &str = r"SYSTEM\CurrentControlSet\Control\Class";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BlockChange {
    #[serde(rename = "Tweak", alias = "tweak")]
    tweak: String,
    #[serde(rename = "Op", alias = "op")]
    op: i32,
    #[serde(rename = "Target", alias = "target")]
    target: String,
}

/// What a change of the run wrote and took back once the run is over.
#[derive(Debug, Clone, Copy)]
pub struct ChangeWrites<'a> {
    pub writes: &'a RegistryWrites,
    /// Its journal entry says it was made whole and is in effect; `false` when it failed and was
    /// rolled back, whatever of it the rollback left.
    pub applied: bool,
}

impl<'a> ChangeWrites<'a> {
    pub const fn new(writes: &'a RegistryWrites, applied: bool) -> Self {
        Self { writes, applied }
    }
}

/// Computes the `.reg` backup file after an undo of the batch.
///
/// Drops marked (`UNRESOLVED`) blocks whose write this undo put back exactly, and when `full` is
/// `true` also drops unmarked blocks (which the undo put back). A marked note about a change as a
/// whole (`RegistryWrites::ANY`) stays while one of the change's marked writes does. Returns
/// `Ok(None)` when no block remains, or `Err(reason)` when the existing backup cannot be decoded
/// (so the caller leaves the existing file untouched instead of deleting it).
pub fn after_undo<F>(file: &[u8], mut put_back: F, full: bool) -> Result<Option<Vec<u8>>, String>
where
    F: FnMut(&str, i32, &str) -> bool,
{
    let decoded = reg_file::decode(file)?;
    let sep = format!("{}{}", reg_file::NEW_LINE, reg_file::NEW_LINE);
    let parts: Vec<&str> = decoded.split(&sep).collect();
    if parts.len() < 2 {
        return Err("The registry backup file does not contain a valid header.".to_owned());
    }

    let blocks: Vec<(&str, Option<BlockChange>)> = parts
        .iter()
        .skip(2)
        .copied()
        .filter(|b| !b.is_empty())
        .map(|b| (b, change_of(b)))
        .collect();

    let mut keep_index = vec![false; blocks.len()];
    let mut kept_changes: BTreeSet<(String, i32)> = BTreeSet::new();

    for (i, (_, change)) in blocks.iter().enumerate() {
        let keep = match change {
            None => !full,
            Some(c) if c.target == RegistryWrites::ANY => false,
            Some(c) if c.op < 0 => true,
            Some(c) => !put_back(&c.tweak, c.op, &c.target),
        };
        if keep {
            keep_index[i] = true;
            if let Some(c) = change {
                kept_changes.insert((c.tweak.clone(), c.op));
            }
        }
    }

    let mut kept: Vec<&str> = Vec::with_capacity(blocks.len());
    for (i, (text, change)) in blocks.iter().enumerate() {
        let keep_note = match change {
            Some(note) if note.target == RegistryWrites::ANY => {
                kept_changes.contains(&(note.tweak.clone(), note.op))
            }
            _ => false,
        };
        if keep_index[i] || keep_note {
            kept.push(*text);
        }
    }

    if kept.is_empty() {
        return Ok(None);
    }

    let mut out_parts: Vec<&str> = Vec::with_capacity(kept.len() + 3);
    out_parts.push(parts[0]);
    out_parts.push(parts[1]);
    out_parts.extend(kept);
    out_parts.push("");
    Ok(Some(reg_file::encode(&out_parts.join(&sep))))
}

fn change_of(block: &str) -> Option<BlockChange> {
    let lines: Vec<&str> = block.split(reg_file::NEW_LINE).collect();
    let at = lines.iter().position(|&l| l == MARK)?;
    if let Some(next) = lines.get(at + 1)
        && let Some(json) = next.strip_prefix(CHANGE_PREFIX)
        && let Ok(change) = serde_json::from_str::<BlockChange>(json)
    {
        return Some(change);
    }
    Some(BlockChange {
        tweak: String::new(),
        op: -1,
        target: String::new(),
    })
}

/// Reads what the pending changes of `reports` are about to replace in the registry.
pub fn read<'a>(
    reports: impl IntoIterator<Item = &'a TweakReport>,
    platform: &PlatformContext,
) -> Snapshot {
    let mut changes = Vec::new();
    for (report_idx, report) in reports.into_iter().enumerate() {
        for op in report.pending() {
            let lines = Reader::new(platform).read(&op.operation);
            changes.push(Change {
                report_idx,
                tweak_id: report.tweak.id.clone(),
                tweak_title: report.tweak.title.clone(),
                op_index: op.index,
                lines,
            });
        }
    }
    Snapshot { changes }
}

/// Convenience helper returning the full `.reg` backup text for all pending changes, or `None`
/// when none touch the registry.
pub fn text<'a>(
    batch_id: &str,
    reports: impl IntoIterator<Item = &'a TweakReport>,
    platform: &PlatformContext,
) -> Option<String> {
    read(reports, platform).text(batch_id)
}

enum Line {
    Value {
        target: String,
        key: String,
        name: String,
        data: Option<RegValue>,
    },
    MadeKey {
        target: String,
        key: String,
        is_there: Arc<dyn Fn() -> bool + Send + Sync>,
    },
    Note {
        target: String,
        text: String,
    },
}

impl Line {
    fn target(&self) -> &str {
        match self {
            Self::Value { target, .. }
            | Self::MadeKey { target, .. }
            | Self::Note { target, .. } => target,
        }
    }
}

struct Change {
    report_idx: usize,
    tweak_id: String,
    tweak_title: String,
    op_index: i32,
    lines: Vec<Line>,
}

/// What the changes of a run replace, read before the first of them, to serialize as `.reg`.
pub struct Snapshot {
    changes: Vec<Change>,
}

impl Snapshot {
    /// Serializes all captured lines into `.reg` text; `None` when empty.
    pub fn text(&self, batch_id: &str) -> Option<String> {
        self.text_filtered(
            batch_id,
            None::<fn(&str, i32) -> Option<ChangeWrites<'static>>>,
        )
    }

    /// Serializes lines filtered by what each change wrote and took back (`RegistryWrites`).
    pub fn text_filtered<'a, F>(&self, batch_id: &str, mut changes: Option<F>) -> Option<String>
    where
        F: FnMut(&str, i32) -> Option<ChangeWrites<'a>>,
    {
        let default_user_root = format!(r"{}\", reg_file::key_path(RegHive::DefaultUser, ""));
        let current_user_root = format!(r"{}\", reg_file::key_path(RegHive::Hkcu, ""));

        let mut blocks: Vec<Vec<String>> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut comments: Vec<String> = Vec::new();
        let mut open_idx: Option<usize> = None;
        let mut open_key: Option<String> = None;
        let mut heading = String::new();
        let mut marked: Option<BlockChange> = None;
        let mut current_report: Option<usize> = None;
        let mut current_user = false;
        let mut default_user = false;

        let begin =
            |pending: Vec<String>, marked: &Option<BlockChange>, heading: &str| -> Vec<String> {
                if let Some(c) = marked
                    && !pending.iter().any(|l| l == MARK)
                {
                    let json = serde_json::to_string(c).unwrap_or_default();
                    vec![
                        heading.to_string(),
                        MARK.to_string(),
                        format!("{CHANGE_PREFIX}{json}"),
                    ]
                } else {
                    pending
                }
            };

        for change in &self.changes {
            for line in &change.lines {
                let state = changes
                    .as_mut()
                    .and_then(|f| f(&change.tweak_id, change.op_index));
                if changes.is_some() {
                    let include = match state {
                        Some(cw) => match line {
                            Line::MadeKey {
                                target, is_there, ..
                            } => cw.writes.written(target) && (is_there)(),
                            other => cw.writes.in_effect(other.target()),
                        },
                        None => false,
                    };
                    if !include {
                        continue;
                    }
                }

                let dedup_key = match line {
                    Line::Value { key, name, .. } => {
                        format!(
                            "value {}|{}",
                            key.to_ascii_lowercase(),
                            name.to_ascii_lowercase()
                        )
                    }
                    Line::MadeKey { key, .. } => format!("made {}", key.to_ascii_lowercase()),
                    Line::Note { text, .. } => format!("note {}", text.to_ascii_lowercase()),
                };
                if !seen.insert(dedup_key) {
                    continue;
                }

                if current_report != Some(change.report_idx) {
                    if !comments.is_empty() {
                        blocks.push(std::mem::take(&mut comments));
                    }
                    heading = format!("; {}: {}", change.tweak_id, change.tweak_title);
                    comments = vec![heading.clone()];
                    current_report = Some(change.report_idx);
                    open_idx = None;
                    open_key = None;
                    marked = None;
                }

                let unresolved = match state {
                    Some(cw) => {
                        !cw.applied
                            || (matches!(line, Line::Value { .. })
                                && cw.writes.is_inexact(line.target()))
                    }
                    None => false,
                };

                let block = if unresolved {
                    let target = match line {
                        Line::MadeKey { target, .. } => RegistryWrites::keys_of(target),
                        other => other.target().to_string(),
                    };
                    Some(BlockChange {
                        tweak: change.tweak_id.clone(),
                        op: change.op_index,
                        target,
                    })
                } else {
                    None
                };

                if block != marked {
                    if !comments.is_empty() && !(comments.len() == 1 && comments[0] == heading) {
                        blocks.push(std::mem::take(&mut comments));
                    }
                    comments = vec![heading.clone()];
                    open_idx = None;
                    marked = block;
                }

                match line {
                    Line::Value {
                        key, name, data, ..
                    } => {
                        let same_key = open_key
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case(key));
                        if open_idx.is_none() || !comments.is_empty() || !same_key {
                            let mut blk = begin(std::mem::take(&mut comments), &marked, &heading);
                            blk.push(reg_file::key(key));
                            blocks.push(blk);
                            open_idx = Some(blocks.len() - 1);
                            open_key = Some(key.clone());
                        }
                        if let Ok(val_line) = reg_file::value(name, data.as_ref())
                            && let Some(idx) = open_idx
                        {
                            blocks[idx].push(val_line);
                        }
                        if starts_with_ignore_case(key, &current_user_root) {
                            current_user = true;
                        }
                        if starts_with_ignore_case(key, &default_user_root) {
                            default_user = true;
                        }
                    }
                    Line::MadeKey { key, .. } => {
                        comments = begin(comments, &marked, &heading);
                        comments.push(format!(
                            "; Zeroframe created {key}; delete it by hand if nothing else uses it."
                        ));
                        open_idx = None;
                    }
                    Line::Note { text, .. } => {
                        comments = begin(comments, &marked, &heading);
                        comments.push(format!("; {text}"));
                        open_idx = None;
                    }
                }
            }
        }

        if !comments.is_empty() {
            blocks.push(comments);
        }
        if blocks.is_empty() {
            return None;
        }

        let mut out = String::new();
        let append = |buf: &mut String, line: &str| {
            buf.push_str(line);
            buf.push_str(reg_file::NEW_LINE);
        };
        append(&mut out, reg_file::VERSION);
        append(&mut out, "");
        for line in header(batch_id, current_user, default_user) {
            append(&mut out, &format!("; {line}"));
        }
        for block in blocks {
            append(&mut out, "");
            for line in block {
                append(&mut out, &line);
            }
        }
        // Microsoft's article: a blank line at the bottom of the file.
        append(&mut out, "");
        Some(out)
    }
}

fn header(batch_id: &str, current_user: bool, default_user: bool) -> Vec<String> {
    let mut lines = vec![
        format!(
            "Zeroframe batch {batch_id}: the registry values its changes replaced, as they were before the first one."
        ),
        "Zeroframe never imports this file: its undo runs from the undo history (zeroframe revert, or History in the app).".to_string(),
        "Import it by hand, in Registry Editor or with reg import, only when that history and the restore point are gone.".to_string(),
        "\"name\"=- deletes a value that wasn't there. The file deletes no key: one Zeroframe created that is still there is named".to_string(),
        "in a note, to delete by hand if nothing else uses it, and importing a [key] line makes that key again if it is gone.".to_string(),
        "Each value Zeroframe wrote and hasn't put back is here, also when its change failed partway or its undo failed;".to_string(),
        "one it never wrote, or put back, isn't. The undo history has every change. Zeroframe deletes this file after a full".to_string(),
        "undo, unless a block's note says undo can't put it back exactly: a rollback left it, or undo writes a default in its".to_string(),
        "place. This file is its only record, so it stays, cut down to those blocks; an undo that puts one back takes it out.".to_string(),
    ];
    if current_user {
        lines.push(
            "HKEY_CURRENT_USER is the account Zeroframe ran as: import those lines signed in as that account."
                .to_string(),
        );
    }
    if default_user {
        lines.push(format!(
            r"HKEY_USERS\{DEFAULT_USER_MOUNT} is the Default user's profile, which new accounts copy. In an admin terminal, load it"
        ));
        lines.push(format!(
            r"there first: reg load HKU\{DEFAULT_USER_MOUNT} C:\Users\Default\NTUSER.DAT (its folder may differ on this PC),"
        ));
        lines.push(format!(
            r"import, then unload it: reg unload HKU\{DEFAULT_USER_MOUNT}"
        ));
    }
    lines.extend([
        "What a .reg file can't hold, so importing it differs from Zeroframe's undo:".to_string(),
        "  - who may read or change a key: its permissions and owner;".to_string(),
        "  - undo's checks: undo deletes the keys it made once they are empty, puts back only what a change edited in a".to_string(),
        "    value other settings share (a flag change's bits, a Settings page or DirectX setting in its list), and leaves".to_string(),
        "    a value that is no longer Zeroframe's, such as one a new driver wrote; an import writes each whole value back".to_string(),
        "    and deletes no key;".to_string(),
        "  - a value of a type Zeroframe doesn't read as such (anything but DWORD, QWORD, string, expandable string,".to_string(),
        "    multi-string and binary) is written as binary data, which an import stores as REG_BINARY;".to_string(),
        "  - anything but registry values: a service's running state, apps, scheduled tasks, power plans, files and".to_string(),
        "    devices. A service's start type takes effect at the next restart of Windows, and".to_string(),
        "    a network adapter's property when the adapter restarts.".to_string(),
    ]);
    lines
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Sets,
    Deletes,
    SetsWhereAbsent,
    SetsInWindowsKey,
    SetsExisting,
}

struct Reader<'a> {
    platform: &'a PlatformContext,
    lines: Vec<Line>,
    target: String,
}

impl<'a> Reader<'a> {
    fn new(platform: &'a PlatformContext) -> Self {
        Self {
            platform,
            lines: Vec::new(),
            target: RegistryWrites::WHOLE.to_string(),
        }
    }

    fn read(mut self, op: &Operation) -> Vec<Line> {
        if matches!(
            op,
            Operation::MsiMode
                | Operation::NetAdapterProperty { .. }
                | Operation::OneDriveUninstall
                | Operation::AppxRemove { .. }
                | Operation::UpdatePause { .. }
        ) {
            self.target = RegistryWrites::ANY.to_string();
        }

        match op {
            Operation::Registry {
                hive,
                path,
                name,
                delete,
                ..
            } => {
                self.value(
                    *hive,
                    path,
                    name,
                    if *delete {
                        Effect::Deletes
                    } else {
                        Effect::Sets
                    },
                );
            }
            Operation::RegistryFlags {
                hive, path, name, ..
            } => {
                self.value(*hive, path, name, Effect::Sets);
            }
            Operation::SettingsPageVisibility { .. } => {
                self.value(
                    RegHive::Hklm,
                    SETTINGS_PAGE_VISIBILITY_KEY,
                    SETTINGS_PAGE_VISIBILITY_VALUE,
                    Effect::Sets,
                );
            }
            Operation::DirectXGlobalSetting { .. } => {
                self.value(
                    RegHive::Hkcu,
                    DIRECTX_GLOBAL_KEY,
                    DIRECTX_GLOBAL_VALUE,
                    Effect::Sets,
                );
            }
            Operation::Service { name, start, .. } => {
                self.service(name, *start);
            }
            Operation::MsiMode => {
                self.msi();
            }
            Operation::NetAdapterProperty {
                adapter,
                keyword,
                value,
            } => {
                self.adapters(adapter.as_deref(), keyword, value);
            }
            Operation::OneDriveUninstall => {
                for key in [ONEDRIVE_RUN_KEY, ONEDRIVE_RUN_ONCE_KEY] {
                    self.target = key.to_string();
                    self.value(RegHive::Hkcu, key, ONEDRIVE_SETUP_VALUE, Effect::Deletes);
                }
            }
            Operation::AppxRemove { name } => {
                self.markers(name);
            }
            Operation::UpdatePause { quality, feature } => {
                let mut names = Vec::new();
                if *quality {
                    names.push(UPDATE_PAUSE_QUALITY_VALUE);
                }
                if *feature {
                    names.push(UPDATE_PAUSE_FEATURE_VALUE);
                }
                for name in names {
                    self.target = name.to_string();
                    self.value(
                        RegHive::Hklm,
                        UPDATE_PAUSE_POLICY_KEY,
                        name,
                        Effect::SetsWhereAbsent,
                    );
                }
            }
            _ => {}
        }

        self.lines
    }

    fn value(&mut self, hive: RegHive, path: &str, name: &str, effect: Effect) {
        let key = reg_file::key_path(hive, path);
        let value = match self.platform.registry.get(hive, path, name) {
            Ok(v) => v,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                if hive == RegHive::DefaultUser {
                    self.note(format!(
                        "Not in this file: the Default user's {path} {}: its profile couldn't be loaded ({reason}).",
                        shown(name)
                    ));
                } else {
                    self.note(format!(
                        "Not in this file: {key} {}, which couldn't be read ({reason}).",
                        shown(name)
                    ));
                }
                return;
            }
        };

        let key_exists = if value.is_some() {
            true
        } else {
            match self.platform.registry.key_exists(hive, path) {
                Ok(exists) => exists,
                Err(err) => {
                    let reason = trim_period(&err.to_string());
                    if hive == RegHive::DefaultUser {
                        self.note(format!(
                            "Not in this file: the Default user's {path} {}: its profile couldn't be loaded ({reason}).",
                            shown(name)
                        ));
                    } else {
                        self.note(format!(
                            "Not in this file: {key} {}, which couldn't be read ({reason}).",
                            shown(name)
                        ));
                    }
                    return;
                }
            }
        };

        if (value.is_none() && effect == Effect::Deletes)
            || (value.is_some() && effect == Effect::SetsWhereAbsent)
        {
            return;
        }
        if value.is_some() || (key_exists && effect != Effect::SetsExisting) {
            self.lines.push(Line::Value {
                target: self.target.clone(),
                key,
                name: name.to_string(),
                data: value,
            });
        } else if effect == Effect::SetsExisting {
            self.note(format!(
                "Not in this file: {key} {}, which couldn't be read.",
                shown(name)
            ));
        } else if effect == Effect::SetsInWindowsKey {
            self.note(format!(
                "Not in this file: {key} {}: the key isn't there.",
                shown(name)
            ));
        } else if self.made(hive, path, &format!("{key} {}", shown(name))) {
            self.lines.push(Line::Value {
                target: self.target.clone(),
                key,
                name: name.to_string(),
                data: None,
            });
        }
    }

    fn made(&mut self, hive: RegHive, path: &str, what: &str) -> bool {
        let missing = match self.first_missing(hive, path) {
            Ok(m) => m,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: {what}, whose key couldn't be read ({reason})."
                ));
                return false;
            }
        };
        if !missing.contains('\\') {
            self.note(format!(
                "Not in this file: {what}: {} isn't there, and a key at the top of a hive is never deleted.",
                reg_file::key_path(hive, &missing)
            ));
            return false;
        }

        let mut made = missing;
        loop {
            let key_rel = made.clone();
            let full_key = reg_file::key_path(hive, &key_rel);
            let registry = Arc::clone(&self.platform.registry);
            self.lines.push(Line::MadeKey {
                target: self.target.clone(),
                key: full_key,
                is_there: Arc::new(move || registry.key_exists(hive, &key_rel).unwrap_or(true)),
            });
            if made.len() == path.len() {
                return true;
            }
            let tail = &path[made.len() + 1..];
            made = match tail.find('\\') {
                Some(idx) => path[..made.len() + 1 + idx].to_string(),
                None => path.to_string(),
            };
        }
    }

    fn service(&mut self, name: &str, start: ServiceStart) {
        let state = match self.platform.services.get(name) {
            Ok(s) => s,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: the start type of service {name}, which couldn't be read ({reason})."
                ));
                return;
            }
        };
        let Some(state) = state else {
            return;
        };
        if !service_sets_start(&state, start) {
            return;
        }
        let key = ServiceRegistry::key(name);
        self.value(
            RegHive::Hklm,
            &key,
            ServiceRegistry::START_VALUE,
            Effect::SetsExisting,
        );
        if matches!(
            start,
            ServiceStart::Automatic | ServiceStart::AutomaticDelayed
        ) {
            self.value(
                RegHive::Hklm,
                &key,
                ServiceRegistry::DELAYED_VALUE,
                Effect::Sets,
            );
        }
    }

    fn adapters(&mut self, adapter_filter: Option<&str>, keyword: &str, value: &str) {
        let all = match self.platform.net_adapters.get(keyword) {
            Ok(list) => list,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: the {keyword} property of the network adapters, which couldn't be read ({reason})."
                ));
                return;
            }
        };
        let changed: Vec<NetAdapterProperty> = all
            .into_iter()
            .filter(|p| {
                adapter_filter.is_none_or(|a| p.adapter.eq_ignore_ascii_case(a))
                    && (p.valid_values.is_empty() || p.valid_values.iter().any(|v| v == value))
                    && p.value.as_deref() != Some(value)
            })
            .collect();

        for adapter in changed {
            self.target = adapter.adapter.clone();
            if let Some(driver) = &adapter.driver_key {
                self.value(
                    RegHive::Hklm,
                    &format!(r"{DRIVER_CLASSES}\{driver}"),
                    keyword,
                    Effect::SetsInWindowsKey,
                );
            } else {
                self.note(format!(
                    "Not in this file: the {keyword} property of {}, whose driver key Windows doesn't name.",
                    adapter.adapter
                ));
            }
        }
    }

    fn markers(&mut self, name: &str) {
        let installed = match self.platform.appx.get_installed(name) {
            Ok(list) => list,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: the Deprovisioned markers of {name}, which couldn't be read ({reason})."
                ));
                return;
            }
        };
        let provisioned = match self.platform.appx.get_provisioned(name) {
            Ok(list) => list.unwrap_or_default(),
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: the Deprovisioned markers of {name}, which couldn't be read ({reason})."
                ));
                return;
            }
        };

        let mut missing = Vec::new();
        for family in appx_families(&installed, &provisioned) {
            let marker = format!(r"{APPX_DEPROVISIONED_ROOT}\{family}");
            match self.platform.registry.key_exists(RegHive::Hklm, &marker) {
                Ok(false) => missing.push(marker),
                Ok(true) => {}
                Err(err) => {
                    let reason = trim_period(&err.to_string());
                    self.note(format!(
                        "Not in this file: the Deprovisioned markers of {name}, which couldn't be read ({reason})."
                    ));
                    return;
                }
            }
        }

        for marker in missing {
            self.target = marker.clone();
            let full = reg_file::key_path(RegHive::Hklm, &marker);
            self.made(RegHive::Hklm, &marker, &full);
        }
    }

    fn msi(&mut self) {
        let devices = match self.platform.pci_devices.list() {
            Ok(list) => list,
            Err(err) => {
                let reason = trim_period(&err.to_string());
                self.note(format!(
                    "Not in this file: the MSI setting of the devices msiMode switches, which couldn't be read ({reason})."
                ));
                return;
            }
        };

        for device in devices.into_iter().filter(is_msi_switchable) {
            self.target = device.instance_id.clone();
            let id = device.instance_id.clone();
            let enum_root = reg_file::key_path(RegHive::Hklm, r"SYSTEM\CurrentControlSet\Enum");
            let management = format!(r"{enum_root}\{id}\Device Parameters\Interrupt Management");
            let properties = format!(r"{management}\MessageSignaledInterruptProperties");

            if device.keys == MsiKeys::HardwareKey {
                let pci = Arc::clone(&self.platform.pci_devices);
                let id_clone = id.clone();
                self.lines.push(Line::MadeKey {
                    target: self.target.clone(),
                    key: management,
                    is_there: Arc::new(move || {
                        pci.get_msi_keys(&id_clone)
                            .map(|k| k >= MsiKeys::InterruptManagement)
                            .unwrap_or(true)
                    }),
                });
            }
            if matches!(
                device.keys,
                MsiKeys::HardwareKey | MsiKeys::InterruptManagement
            ) {
                let pci = Arc::clone(&self.platform.pci_devices);
                let id_clone = id.clone();
                self.lines.push(Line::MadeKey {
                    target: self.target.clone(),
                    key: properties.clone(),
                    is_there: Arc::new(move || {
                        pci.get_msi_keys(&id_clone)
                            .map(|k| k == MsiKeys::Properties)
                            .unwrap_or(true)
                    }),
                });
            }
            if matches!(
                device.keys,
                MsiKeys::HardwareKey | MsiKeys::InterruptManagement | MsiKeys::Properties
            ) {
                self.lines.push(Line::Value {
                    target: self.target.clone(),
                    key: properties,
                    name: "MSISupported".to_string(),
                    data: device.msi_supported.map(RegValue::dword),
                });
            }
        }
    }

    fn first_missing(&self, hive: RegHive, path: &str) -> crate::platform::PlatformResult<String> {
        let mut missing = path.to_string();
        let mut current = parent(path);
        while !current.is_empty() && !self.platform.registry.key_exists(hive, current)? {
            missing = current.to_string();
            current = parent(current);
        }
        Ok(missing)
    }

    fn note(&mut self, text: String) {
        self.lines.push(Line::Note {
            target: self.target.clone(),
            text,
        });
    }
}

fn service_sets_start(state: &ServiceState, target: ServiceStart) -> bool {
    match state.start {
        None => true,
        Some(start) => {
            !(start == target
                || (target == ServiceStart::Manual && start == ServiceStart::Disabled))
        }
    }
}

fn is_msi_switchable(d: &PciDevice) -> bool {
    d.msi_supported.is_none()
        && d.problem.is_none()
        && matches!(
            d.class_code,
            Some(0x0200..=0x03FF | 0x0401 | 0x0403 | 0x0C03)
        )
        && d.supports.supports_msi()
        && d.driver.is_some()
        && d.keys != MsiKeys::None
}

fn appx_families(installed: &[AppxPackage], provisioned: &[ProvisionedAppx]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for pkg in installed {
        if seen.insert(pkg.family_name.to_ascii_lowercase()) {
            out.push(pkg.family_name.clone());
        }
    }
    for prov in provisioned {
        let fam = family_from_full_name(&prov.package_name);
        if seen.insert(fam.to_ascii_lowercase()) {
            out.push(fam);
        }
    }
    out
}

fn family_from_full_name(full_name: &str) -> String {
    let parts: Vec<&str> = full_name.split('_').collect();
    if parts.len() >= 5 {
        format!("{}_{}", parts[0], parts[parts.len() - 1])
    } else {
        full_name.to_string()
    }
}

fn parent(path: &str) -> &str {
    match path.rfind('\\') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

fn shown(name: &str) -> String {
    if name.is_empty() {
        "(Default)".to_string()
    } else {
        format!("\"{name}\"")
    }
}

fn trim_period(s: &str) -> String {
    s.trim_end_matches('.').to_owned()
}

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_undo_returns_err_on_corrupt_reg_file_instead_of_none() {
        // Odd byte length / missing UTF-16LE BOM -> decode error.
        let corrupt = b"not a valid utf-16le reg file!";
        assert!(after_undo(corrupt, |_, _, _| true, false).is_err());
        assert!(after_undo(corrupt, |_, _, _| true, true).is_err());

        // Valid UTF-16LE BOM, but missing header separator -> Err.
        let truncated = reg_file::encode("Windows Registry Editor Version 5.00");
        assert!(after_undo(&truncated, |_, _, _| true, true).is_err());

        // Valid empty-after-full-undo file -> Ok(None).
        let valid = reg_file::encode(
            "Windows Registry Editor Version 5.00\r\n\r\n; header\r\n\r\n; tweak\r\n[HKEY_CURRENT_USER\\Software\\Test]\r\n\"A\"=dword:00000001\r\n\r\n",
        );
        assert_eq!(after_undo(&valid, |_, _, _| true, true).unwrap(), None);
        assert!(
            after_undo(&valid, |_, _, _| false, false)
                .unwrap()
                .is_some()
        );
    }
}
