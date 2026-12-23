---
name: tweak-catalog
description: Use when adding, changing or removing a Zeroframe tweak (crates/zeroframe-core/data/catalog/*.json or a game module's <id>.tweaks.json), adding an operation kind or handler, adding a game module, or touching guardrails.rs — covers the entry schema, evidence and tier rules, Vanguard rules, game modules and game policy, undo semantics, and the tests that must pass.
metadata:
  updated: "2026-12-23"
---

# Zeroframe tweak catalog

Tweaks are JSON entries embedded from `crates/zeroframe-core/data/catalog/*.json` (one file per category,
`//` comments allowed) and from each game module's `<id>.tweaks.json` under `crates/zeroframe-core/data/games/<id>/`
(see Game modules). `TweakCatalog::load_embedded()` validates them at startup and refuses to run on any error, so a bad
entry breaks the CLI, not just a test.

## Entry shape

```jsonc
{
  "id": "network.eee-off",            // <category>.<kebab-name>; must start with its category
  "category": "network", "title": "Energy-Efficient Ethernet off", "description": "No link sleep between packets",
  "evidence": "measured",             // measured | recommended | situational | harmful
  "tier": "safe",                     // safe (on by default) | moderate | expert
  "vanguard": "safe",                 // safe | required | risk | unknown (default safe)
  "scope": "machine",                 // machine | user (required for HKCU, pointer and DirectX ops); session is the session catalog's
  "requiresReboot": false,
  "profiles": ["competitive"],        // debloat and/or competitive
  "appliesWhen": ["nic.realtek"],     // facts from crates/zeroframe-core/src/catalog/facts.rs, "!" negates
  "dependsOn": ["apps.maps"],
  "askInSetup": true,                 // Moderate only: setup asks once whether to keep the feature it takes away
  "loses": "Win+Shift+S screenshots", // with askInSetup only: what applying it takes away, a short noun phrase
  "suggestRemove": true,              // with askInSetup only: Zeroframe suggests removing it, so setup's switch starts on
  "evidenceNote": "One or two sentences: what it does and the evidence.",
  "undoNote": "What undo restores.",
  "sources": [{ "label": "Microsoft: ...", "url": "https://learn.microsoft.com/..." }],
  "operations": [{ "kind": "netAdapterProperty", "keyword": "*EEE", "value": "0" }]
}
```

UI copy rules: title 3–5 words (app rows may be just the app name), description ≤ 6 words, sentence case
(Windows' own casing: "Memory integrity", "Fast startup"), no "please".

## Operation kinds (`crates/zeroframe-core/src/model/tweak.rs`)

| kind | fields | notes |
|---|---|---|
| `registry` | hive, path, name, type (dword), value \| delete | `name: ""` is the key's default value; hive `HKLM`, `HKCU`, `HKU` or `DefaultUser`, the Default user's NTUSER.DAT that new accounts copy, which `WindowsRegistry` loads under HKU (RegLoadKey, needs admin) while it is used or held (`Registry::hold`) and unloads after, as a mount of each process's own that another Zeroframe process never unloads; never another person's profile |
| `registryFlags` | hive, path, name, clear, set, createWhenMissing | bit edits on a DWORD, a REG_SZ number or the first four bytes of a binary value (bit n is bit n % 8 of byte n / 8, Microsoft's UserPreferencesMask numbering); other bits and bytes stay; undo restores only these bits |
| `service` | name, start, stop | Disabled counts as done for a Manual target; undo restarts stopped dependents |
| `scheduledTask` | path, enabled | missing task = not applicable |
| `appxRemove` | name | all users + image + Deprovisioned marker; undo needs the files, else "reinstall from Store" |
| `oneDriveUninstall` | — | the signed-in user's per-user OneDrive (an HKCU Uninstall entry named "Microsoft OneDrive"), removed with the OneDriveSetup.exe Windows ships in System32 or SysWOW64 (`/uninstall`, Microsoft's VDI guide), never the user-writable copy the entry names; also deletes HKCU Run/RunOnce `OneDriveSetup`; refused while an `Accounts\*` key has a `UserEmail` (signed in, as Sophia checks); not applicable to a per-machine install (HKLM `SOFTWARE\Microsoft\OneDrive` `Version`, Microsoft's detection rule); undo puts the Run entries back and, when it was installed, writes RunOnce `OneDriveSetup` = `<setup> /thfirstsetup` (Microsoft's Sysprep article) so it installs at the next sign-in, or fails with "reinstall OneDrive from Microsoft" when Windows has no setup; user scope |
| `optionalFeature` | name, enabled | |
| `powerPlan` | scheme, baseScheme, name, keepTimeouts? | falls back to Balanced when the base is missing; `keepTimeouts` copies the screen, dim, sleep and hibernate timeouts (AC and DC, `PowerSettings::TIMEOUTS`) from the plan active at creation, once: they aren't targets and nothing checks them again; a recording handler: the plan's description carries a token the journal keeps (`PowerSchemes::description`), and undo deletes only the plan with its own change's token (a journal from before tokens: only a plan without one), switching first, when it is active, to the plan active before (`active_before`; Balanced when that is gone or the journal predates it); a plan another run made since is kept, and one no change in the journal made gets the note `TweakEngine::MADE_ELSEWHERE`; DriftGuard makes a deleted plan again with the token of the change in effect (`OperationHandler::is_replayable` / `OperationHandler::replay`) |
| `powerSetting` | scheme, subgroup, setting, label, ac?, dc? | at least one of ac and dc (the validator checks); a side left out is neither written, captured nor undone, so a scanner fix sets only the side it flagged; undo writes back only into the plan the change was made in (the plan's token at capture); `Guardrails` refuse, by setting GUID (`crates/zeroframe-core/src/catalog/power_settings.rs`) in any plan, idle disable other than 0, any write to idle-state tuning, boost mode 0, maximum processor state below 100 and any maximum frequency but 0, the last two also for efficiency classes 1 and 2 (`PROCTHROTTLEMAX1/2`, `PROCFREQMAX1/2`) |
| `powerActive` | scheme | undo switches back to the previous plan only while this one is still active (an exception to "undo restores the snapshot": a plan the user picked since stays); a later DriftGuard must not switch it back either |
| `hibernation` | enabled | `powercfg /hibernate on\|off`; read from GetPwrCapabilities' HiberFilePresent, never the undocumented registry values; off deletes hiberfil.sys, so Hibernate, hybrid sleep and Fast startup go with it; undo runs powercfg only when the state differs from the snapshot |
| `netAdapterProperty` | keyword, value, adapter? | physical adapters whose valid values include `value`; `adapter` only for scanner fixes |
| `devicePower` | — | every device's "allow turn off" |
| `msiMode` | — | MSISupported=1 on PCI devices that support MSI and whose driver never set the value; an explicit 0 (Microsoft's HD Audio INF) stays; `Guardrails::msi_problem` allows only display, network, audio and USB classes; devices with any Device Manager problem code are never switched, and only start or run failures (not `InterruptAudit`'s turned-off, waiting or driver-never-loaded codes) count as failing with MSI; undo removes the value where it is still 1 unless the device was installed again after the snapshot's `at` (DEVPKEY_Device_InstallDate) and its MessageSignaledInterruptProperties key was written after `at` plus a minute, which means that install's INF wrote it (driver updates and unplugging keep the value; Windows doesn't touch the key at boot), and deletes the keys Zeroframe created also when the value is gone already; `InterruptAudit::classify` picks the devices and `InterruptAudit::verdict` explains them, for both the tweak and `Zeroframe.exe drivers` |
| `settingsPageVisibility` | token | merged into `hide:` |
| `directxGlobalSetting` | name, value | one token of DirectXUserGlobalSettings |
| `pointer` | acceleration?, speed? | live via SystemParametersInfo; undo restores only the fields set |
| `qosPolicy` | name, appPath, protocol, dscp | |
| `firewallRule` | name, displayName, service | a rule of Zeroframe's own in the local store (NetSecurity cmdlets) blocking the service's outbound traffic on every profile; a block rule wins over any allow rule, so Windows' rules and the firewall's settings are never changed; `Guardrails` allow only names `Zeroframe-` plus letters, digits and dashes (the cmdlets read wildcards in names) and one named service that isn't guarded or "Any"; a rule of that name changed in the console (disabled, or on fewer profiles) is replaced, but not one with conditions `New-NetFirewallRule` can't make again (addresses, ports, programs, interfaces, authentication); undo removes the rule, or puts back the one of that name it replaced with its profiles and description |
| `defenderExclusion` | game | one Microsoft Defender Antivirus folder exclusion (Add-MpPreference / Remove-MpPreference `-ExclusionPath`, never Set-MpPreference, which replaces the list): the `Riot Games` folder holding the game's install, read from the Riot Client's Uninstall entry in HKCU (`Riot Game valorant.live`, `InstallLocation`); `Guardrails::defender_exclusion_problem` allows only a folder of that name on a drive that holds the install, never a root, a network path, wildcards, environment variables or a contextual exclusion, and the op can't name a process, an extension or real-time protection; not applicable when `TPExclusions` = 1 (tamper protection guards the organization's exclusions); reading needs admin; apply fails when Defender doesn't keep the path; undo removes only an exclusion Zeroframe added |
| `memoryAgent` | memoryCompression | the evaluation's note gives the memory compressed now (the Memory Compression process' working set, read without opening it) |
| `ini` | path, section, key, value, requiresClosed | every file matching `path` (`%LOCALAPPDATA%\…\*\…\x.ini`, `*` = one folder); refuses while a `requiresClosed` process runs; other lines, encoding and line endings stay; written through a temporary file swapped in; no copy of the file is kept, since the journal holds each file's old value of the key and a copy put back would also wipe what the game wrote since |
| `displayRefresh` | requiresClosed? | every monitor on the desktop at the highest rate its driver lists at its current resolution (ChangeDisplaySettingsEx, saved to the user profile); `Guardrails::refresh_rate_problem` allows only listed rates, never virtual displays, and nothing but the rate changes; refuses while a `requiresClosed` process runs (Windows sends every running program WM_DISPLAYCHANGE), undo too when a monitor needs a mode change; undo puts each old rate back by the monitor's device path when it is connected at the same resolution and still lists the rate, and otherwise fails naming the monitor, so a later undo finishes |
| `nvidiaSetting` | app, setting, value, alsoDone?, replaces? | NVIDIA driver profile (NVAPI DRS) of a program by its bare .exe name. The existing profile must have exactly the requested simple binding, or that binding and the known VALORANT stub for the VALORANT executable. Never writes a global profile or a profile shared with another program, creates or deletes a profile, or changes app associations. `setting`/`value` are names from `crates/zeroframe-core/src/catalog/nvidia_settings.rs`; `alsoDone` lists other values left as the user set them. Apply requires the captured binding and local value; undo requires that binding and either the applied value or the previous value. A failed check or a legacy entry without identity needs manual review in NVIDIA Control Panel; it doesn't silently overwrite another setting. NVAPI exposes no persistent ID for an identically recreated profile and cannot exclude an external save concurrent with Zeroframe. Writes wait for both VALORANT executables (or the requested game in any other case) to close; DriftGuard doesn't replay this handler. `replaces` is for scanner fixes only, never a catalog entry: the whole `NvidiaAppTarget` that the scan certified and the user value that it saw (`NvidiaReplacedValue`); `NvidiaSettings::problem` requires a program profile, a value of the setting other than `value`, and a verified identity. Until the value is in place, Evaluate reports the op not applicable and Capture refuses when the profile identity or the profile's own user value differs (an inherited value or one NVIDIA ships is not the profile's own), and the engine journals the op inside the writing session (`OperationHandler::journals_in_session`): the session's check, then the journal entry, then a second check that the game is closed, then the write, so a refusal before the entry leaves no entry, and a game that starts while the entry is saved, or any failure of that second check, stops the write, with the entry kept as one that wrote nothing (`no_write`). Without `replaces`, the op and its journal order are as above |
| `driverUpdate` | driver, requiresClosed | installs the driver an entry of `crates/zeroframe-core/src/catalog/driver_updates.rs` names (device ID, class, providers, INF names, floor version, undo kind, restart kind, re-check ids, Update Catalog pins), for that one device, from Windows Update or, when it offers nothing newer, the entry's last pinned Update Catalog package (`CatalogPackage`: an https link on `catalog.s.download.windowsupdate.com`, the cab's bytes and SHA-256, the INF, its DriverVer version and every file in the cab); the op holds nothing else, so a profile file or a journal can't widen it; `Guardrails` allow only listed ids whose entry is a bare `PCI\VEN_xxxx&DEV_xxxx` of the SecurityDevices or Net class, and plain process names; in place from `min_version` on, from a listed provider; Evaluate reads only the device (cfgmgr32) and the registry, never Windows Update; not applicable with two such devices, another class's driver, wuauserv disabled, `AU\UseWUServer` = 1, `ExcludeWUDriversInQualityUpdate` or `ExcludeWUDriversFromQualityUpdates` = 1, or `AU\UseUpdateClassPolicySource` = 1 without `SetPolicyDrivenUpdateSourceForDriverUpdates` = 0, the same set through an MDM under `PolicyManager\current\device\Update` (`UpdateServiceUrl` non-empty, `ExcludeWUDriversInQualityUpdate` not 0, a value of another type, or only its `_ProviderSet`; either source blocks, and `PolicyManager\default` is never read), `UpdatePolicy\PolicyState` `SetPolicyDrivenUpdateSourceForDriverUpdates` = 1, or a policy read that fails; Capture refuses without admin, from SYSTEM or while a `requiresClosed` process runs (by name), and skips (nothing journaled) when the old package isn't in the driver store, Windows Update is offline, busy or waits for a restart, or offers two updates, a bundle, one that asks questions, one that asks to accept a licence, which Zeroframe never does, or one that may be the device's but that it can't check (no device ID, another of the device's IDs, no or another class, no date); when it offers nothing newer, Capture skips without a pin or on a managed PC (a `PolicyManager\current\device\Update` key, a `PolicyState` deferral, dual scan, class source or `SetPolicyDrivenUpdateSourceFor*Updates` of 0 or 1, `Management` MDM enrollment, Microsoft Entra device join or domain join, or any of those failing to read; Windows Update's own offer still installs there), or downloads the pin into a new folder in `%ProgramData%\Zeroframe\drivers` (no redirect, nothing past its size; an unreachable Catalog skips) and checks, each before the next step reads the file, the size and SHA-256, the cab's signer (WinVerifyTrust: `DriverUpdates::SIGNER`, root `DriverUpdates::MICROSOFT_ROOT`), that `expand -F:*` gives exactly the pinned files, the `.cat`'s signer, every DriverVer against the pin and that the INF's models list the device; a mismatch fails with nothing journaled; Windows Update's update downloads in Capture too, and for a `RollBack` entry Capture exports the old package to `%ProgramData%\Zeroframe\drivers`; each package's folder there is new, admin-only and made in one step (`secure_dir::create_new`) under a name with 8 random hex digits, and the copy's and the expanded package's files are hashed into a `PackageManifest` while `driver_folders` holds them (`export_manifest`, `CatalogRecord.manifest`, which must be exactly the pinned cab and files); Apply installs that one update, or the checked package with `pnputil /add-driver /install` (3010 waits for a restart; 259, no device took it, always takes the staged package back out, never the one the device runs, and reads as a skip on the old driver or as a failure that installed nothing on another), deleting the package's folder entry by entry through a handle to each (`driver_folders::delete_tree`, never through a link and never by a recursive delete by path), as it does a copy of the driver from before and any folder a failed Capture left; the journal records the source and what came on the device; undo refuses an entry naming a package no pin of the entry has, keeps a verified `Keep` entry (a security fix) and reports it kept, and otherwise removes the installed package with `pnputil /delete-driver /uninstall`, never `/force` or `/reboot`, restaging the copy when Windows dropped the old package; pnputil gets a copy or a Catalog package only while its folder chain and files are held and match the manifest (a copy that changed is never used again, and one in an entry without `export_manifest` is never reinstalled); a driver installed since stays; the engine makes it only with `ApplyOptions.allow_installs` (`OperationHandler::is_install_operation`) and checks the tweaks after it again |
| `serviceStop` | name | game sessions only (`crates/zeroframe-core/src/sessions/`), never the catalog: stops the service and its running dependents (`Services::stop`) and never writes the start type, so a restart of Windows brings it back as it was; `Guardrails` allow only Tailscale and Parsec, never a guarded service; undo starts it, then the dependents, only when it ran before and is stopped and not disabled now |
| `pnpDevice` | hardwareId, classGuid | game sessions only: turns off every present device of the class that lists the hardware ID (`DeviceControl`, `CM_Disable_DevNode` with `CM_DISABLE_UI_NOT_OK` and never `CM_DISABLE_PERSIST`, so Windows turns it on again at the next restart) and checks each reads Code 22 after; `Guardrails` allow only `Root\Parsec\VDA` in the Display class, and never a SecurityDevices (TPM), System, Firmware, Processor or storage class; undo turns on only the devices that were on and are still off, and checks they came back; a session's undo counts the change as still ours while any such device is off (`OperationHandler::is_still_ours`), so one the user turned back on doesn't keep the others off |
| `updatePause` | quality, feature | game sessions and the pause test only: writes the Policy CSP's `PauseQualityUpdatesStartTime`/`PauseFeatureUpdatesStartTime` (REG_SZ `yyyy-MM-dd`, today's local date from the engine's `Clock`, read by Capture and journaled as `planned` before Apply writes it) under `HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate`, only where absent (in place while both are set, to any date, so someone else's pause is never overwritten and midnight never writes again), journaling what it wrote (a recording handler); never a deferral or a block; undo deletes only a value that still holds the date written, or the planned date when the apply died before journaling what it wrote (`OperationHandler::is_still_ours`), reports one changed since as kept, and prunes only the keys it made |

## Rules the validator enforces

- Ids are unique, look like `category.kebab-name` and start with their category. No catalog id starts with
  `apps.package.`: those ids name the other installed packages (`crates/zeroframe-core/src/catalog/app_packages.rs`).
- No catalog id starts with `session.`, no tweak has scope `session`, and no operation is a game session's own (`serviceStop`, `pnpDevice`, `updatePause`):
  the session catalog (`crates/zeroframe-core/src/sessions/catalog.rs`) makes those for the length of a game, and Zeroframe's session support undoes them.
- Titles have 3–5 words, or 1–5 on an app row (every operation `appxRemove`); descriptions at most 6.
- Profiles must exist and may be empty only on Expert tier; `appliesWhen` facts and `dependsOn` ids must exist;
  every tweak has at least one operation, an evidenceNote and an undoNote.
- Sources are required. Prefer Microsoft docs, then the tool the value
  came from (Win11Debloat, winutil, Sophia, WindowsMize), with a link to the exact file.
- `harmful` evidence can't be Safe tier; Vanguard `risk` must be Expert tier.
- `askInSetup` is for Moderate tweaks that take away a feature (an app, printing, search, location, VM features) and
  needs `loses`; `loses` needs `askInSetup`. Setup asks about each once: the answer is saved in the selection,
  `include` to remove the feature and `exclude` to keep it.
- `suggestRemove` needs `askInSetup`. Setup's switch for it starts on and the CLI marks it, but it isn't an answer:
  the tweak stays out of setup until the user gives one.
- Registry paths have no hive prefix, no leading/trailing or doubled backslashes (`Guardrails::check` refuses those in
  `registry` and `registryFlags` ops on apply and undo too: Windows opens such a path as the key spelled without them,
  past the guards' comparisons); `delete` ops have no value; values must match their `type` (dword default; string,
  expandString, multiString, qword, binary hex).
- HKCU registry and flag ops, `pointer`, `directxGlobalSetting`, `ini`, `displayRefresh` and `oneDriveUninstall` need `"scope": "user"`;
  `DefaultUser` registry and flag ops need `"scope": "machine"`. A user tweak has no other ops: the service (M4)
  applies machine ops and the user's own process the per-user ones, so a tweak is one or the other.
- A tweak's `registry` and `registryFlags` ops are all policies (under `SOFTWARE\Policies`, HKLM or HKCU) or all
  preferences: a policy locks what the preference only sets, so they are separate tweaks.
- `nvidiaSetting` settings and values must be listed in `crates/zeroframe-core/src/catalog/nvidia_settings.rs` (Guardrails), with IDs and values
  copied from NVIDIA's `NvApiDriverSettings.h`; `app` is a bare .exe name. Never remove a setting from that list
  that a released version wrote: undo looks journal entries up there.
- `ini` paths start with `%LOCALAPPDATA%\` or `%APPDATA%\`, end in `.ini` and have no `..` (Guardrails);
  section and key are non-empty single lines. Write only files that stay on this PC: VALORANT's
  `RiotUserSettings.ini` follows the Riot account and is replaced at sign-in, so it is only read.
- A `driverUpdate` tweak has that one operation, category `drivers` and scope machine. Its entry names the published
  security flaw the driver fixes (`AllowedDriver.fixes`: a CVE id and an https link to the vendor's bulletin, checked by
  `DriverUpdates::install_problem`), and the tweak's sources link that bulletin: Zeroframe installs no other driver.
  `requiresReboot` is true exactly when its entry's restart is `Required`; an entry undo takes back (`RollBack`) can't be
  Safe tier, so setup never installs an optional driver by default. Never remove an entry from `crates/zeroframe-core/src/catalog/driver_updates.rs`
  that a released version installed: undo looks journal entries up there. An entry without `fixes` is a released install
  kept only for undo, and no tweak may name it (`realtek-lan`, which versions before #72 installed). Never edit or remove
  a released Update Catalog pin either: undo checks a journal entry's package against them, so a later version gets a
  new pin after them, and `DriverUpdates::catalog_problem` must pass.
- Every operation passes `Guardrails::check`.
- A `powerSetting` op's setting is listed in `PowerSettings::SUBGROUPS` (read with `powercfg /qh`) under the subgroup the op
  names: Windows reads a setting under another subgroup as missing (error 2), which would show as not applicable on
  every PC. The scanner's tests check its fixes the same way.

## Rules the validator can't check

- **Verify every value before adding it.** Read the source file or Microsoft's page; don't write values from memory.
  Note edition limits (many CloudContent/search policies only work on Enterprise/Education → `appliesWhen`).
- **Undo restores the snapshot, never a "default".** Handlers capture the exact prior state; don't add
  revert values to entries. One exception: a security driver on `crates/zeroframe-core/src/catalog/driver_updates.rs` (`DriverUndo::Keep`)
  stays installed once verified, since the old driver has the flaw, and undo reports it kept (`RevertResult.kept`).
  `powerActive` undo also leaves the active plan alone once the user has switched away from Zeroframe's.
- **Retired tweaks keep their handlers.** No catalog tweak or session action uses `powerPlan` or `powerActive` since
  `power.plan`, `power.plan-always` and the session's `power-plan` action were removed (2026-12-06: Balanced stays the
  user's plan). Released journals still undo through those handlers, so never delete an op kind or handler that a released
  version wrote. Tests construct legacy `powerPlan` / `powerActive` tweaks directly to verify journal compatibility.
- **Targeted undo includes same-batch dependents.** `TweakEngine::dependent_undo_ids` follows transitive `dependsOn`
  links, including through tweaks without entries, but adds only dependents with entries still needing undo in this
  Tweaks batch. Never cross batches or expand whole-batch, Session or Probe undo. Expand before `LeaseHold::revert`
  so the lease covers dependent resources. Restore dependents first; keep a prerequisite undoable, with its reason,
  if a selected dependent still needs undo. Retry remains available. `succeeded_dependents` and `failed_dependents`
  report completed and incomplete dependent attempts separately; partial failures, session holds, account skips and
  deadlines remain incomplete. A completed attempt can include intentionally kept changes: keep `kept` and
  `other_accounts` visible, and never call a kept driver a restored snapshot.
- **Undo only the confirmed scope.** Readable History counts, status, tweak details, `undo_with` and `last_entry`
  come from one loaded batch. `last_entry` is the highest zero-based journal `seq`, including rolled-back entries:
  `-1` for readable-empty, `None` for unreadable. Named targeted and whole-batch undo require that exact extent.
  Global undo confirms every active batch ID and extent, including unreadable ones, and preflights the complete
  current active set under the lease before any restoration. Allow only safe shrinking, never new batches,
  appended entries or increased readability; losing readability also refuses a previously readable batch.
  History and Review retain immutable confirmation data and kept-driver warnings; Review loads the finished batch
  before enabling Undo, and Cancel sends no undo request. On `historyChanged`, refresh and require confirmation
  again, never silently fetch a new extent and retry.
- **Keep lease ownership for the whole change.** Retain and deterministically dispose the acquired
  `ChangeLeaseOwner`, not just its token. Its exclusive `.change-owner` sidecar handle outlives timestamp expiry
  and sleep; after process death releases it, the surviving row expires normally. Production atomically creates a
  protected Administrators/SYSTEM-only file and validates existing ownership, ACL and identity; unsafe files and
  missing or inconsistent held-owner metadata refuse changes. Never repair an unsafe sidecar in place or disable
  locking for tests; explicit `secure: false` test storage omits only the production ACL requirement.
- **Never** (Vanguard and update safety): kernel drivers of Zeroframe's own, handles to game processes, Exploit
  Protection/CFG, TPM/Secure Boot/IOMMU/DeviceGuard devices (the TPM device stays untouched; the AMD PSP driver
  `crates/zeroframe-core/src/catalog/driver_updates.rs` lists, from Windows Update or its pinned Update Catalog cab, is the user's 2026-10-29
  exception), driver updaters or
  repackaged drivers, storage drivers, firmware or BIOS updates, installs from the service (DriftGuard only evaluates
  `OperationHandler::is_install_operation` tweaks; only a confirmed interactive run sets `ApplyOptions.allow_installs`),
  testsigning/nointegritychecks, disabling Windows Update, Defender, the firewall, IPv6, TCP autotuning, NIC offloads
  or RSS, `NetworkThrottlingIndex=0xFFFFFFFF`, BBR2, forced SpeedDuplex or jumbo frames, `netsh` resets, Tailscale's
  adapter, removing Microsoft Edge, WebView2 or its updater, NVIDIA LOD bias or digital vibrance (Riot: settings used
  to see through smokes can get players banned).
- The keep list (`crates/zeroframe-core/src/catalog/guardrails.rs`) is Microsoft Store, WebView2, Microsoft Edge (every `Microsoft.MicrosoftEdge*`
  package, any channel), system/framework packages, and Local Experience Packs (display languages). Xbox and OneDrive
  are removable (Moderate, opt-in). No operation writes or clears Edge Update's uninstall policy
  (`Uninstall{<channel>}` under `SOFTWARE\Policies\Microsoft\EdgeUpdate`, in any hive), which uninstalls Edge, or
  anything under the Deprovisioned markers' key (`DEPROVISIONED_ROOT` in `crates/zeroframe-core/src/engine/handlers/apps.rs`), which only an app's removal
  and its undo touch. Undo checks the journaled operation with `Guardrails::check_undo`: `check`, but an app's removal
  skips the keep list, so a package the list gained since (Edge, which earlier versions could remove) comes back.
  `Guardrails::keep_reason` says why a package is kept; `KEPT_APPS` are the kept apps the Apps screen names.
- Every other installed package is a tweak of its own, `apps.package.<Name>`, made by `AppPackages::tweak` (one
  `appxRemove`, no profiles, so only a pick includes it) and rated from Win11Debloat's `Config/Apps.json`, pinned in
  `crates/zeroframe-core/src/catalog/known_apps.rs` with its MIT notice: safe → recommended/Moderate, optional or unrated → situational/Moderate,
  unsafe → harmful/Expert. A package on the keep list, or one a catalog tweak removes, gets none. One that is a
  framework, signed as part of Windows or NonRemovable stays (`AppPackages::lock`): the engine reports it not
  applicable, so it is never removed whatever the id came from. Refresh `known_apps.rs` from a pinned commit, not
  from memory; adding an app to the catalog takes it off the Apps screen's other packages.
- Classic myths are not catalog entries: Zeroframe offers only changes with an effect. If a myth is worth
  finding and undoing when another tool set it, add a scanner rule (`crates/zeroframe-core/src/scan/scanner.rs`, `Severity::Placebo`).
- Two tweaks must never write the same registry value with different data (a test checks `registry` ops only).
- Match network adapters by registry keyword (`*EEE`), never by display name: driver strings are localized.
- Don't overwrite a value that other settings share: use `registryFlags` for bit fields
  (e.g. `RequirePlatformSecurityFeatures`, where 3 adds DMA protection to Secure Boot, or `UserPreferencesMask`,
  where each visual effect is a bit). Clear or set only bits a Microsoft page names.
- Splitting a tweak (machine and per-user ops, or a policy and its preference): a split keeps the id on one part; journals still undo, and a change that moved to the new tweak isn't listed
  as left over while that tweak is selected. A saved selection or profile file that excludes the old tweak must
  keep the moved change out too: bump `Selection::CURRENT_VERSION` and add the pair to `SelectionEditor::SPLITS`
  with that version, so `SelectionEditor::upgrade` excludes the new tweak when it reads an older selection.
- Every save of a selection or a profile file (`Session::save_selection`, `LiveBackend::save_selection`, `export-profile`)
  drops the ids this version has no tweak for (`SelectionEditor::clean`): a retired tweak, or a package on the keep
  list such as an earlier version's Edge pick. Resolving one skips it with a note (`SelectionResolver::skipped`, the
  keep list's reason for a kept package), which the CLI prints, also before a command writes over the saved selection
  (an edit, `select --reset`, `apply --profile`), and the app shows only in setup's preview; its other saves drop the ids
  without one. So a tweak retired without a successor needs no alias and no version bump. One whose change moves to a new
  id (renamed, or split as above) does: the saved choice must move with it, or the next save drops the old id, an
  exclusion of it is lost and the new tweak applies. Bump `Selection::CURRENT_VERSION` and carry the choice over in
  `SelectionEditor::upgrade`, as `SPLITS` carries an exclusion.
- With `ApplyOptions.new_users`, a user tweak's HKCU `registry` and `registryFlags` ops are also made in the
  `DefaultUser` hive (`new_users::replay`), journaled after the tweak's own ops; other kinds aren't copied. As
  Win11Debloat's `Regfiles/Sysprep` files do, ops under `Software\Classes` (UsrClass.dat, which the Default profile
  lacks) aren't copied, and they and the values Windows sets at the first sign-in (`SET_AT_FIRST_SIGN_IN` in
  `crates/zeroframe-core/src/engine/new_users.rs`:
  `SearchboxTaskbarMode`, `UserPreferencesMask`) get a `DefaultUser` RunOnce value `Zeroframe.<id>` holding a
  `reg add` for HKCU instead, a flag op's with the whole value the Default profile would have; undo deletes it. The copies
  never hold back the signed-in user's changes: when the Default user's profile can't be read they're left out
  (`TweakReport.new_accounts_problem`), and one that fails is rolled back alone, a `warning` on the tweak's result. The
  round-trip test runs both ways, and `FakePlatform::fresh_install` seeds the copies too.
- Explorer reads some values only when it starts. `crates/zeroframe-core/src/engine/explorer_restart.rs` (`read_at_start`) names them by registry value
  (HKCU `Explorer\Advanced` `HideFileExt`, `Hidden` and `TaskbarAl`; `HideRecommendedSection` under either hive's
  `Software\Policies\Microsoft\Windows\Explorer`; anything under the classic context menu's or Gallery's CLSID), each one
  Win11Debloat or winutil restarts Explorer for; not the `DefaultUser` copies. After a run that changed one and needs no restart of Windows, or
  an undo that put one back, the CLI and the live backend end the user's Explorer and Windows starts it again (`Shell`,
  only with AutoRestartShell on); Zeroframe never starts explorer.exe, which would run as administrator. Add a value
  only with a source that restarts Explorer for it; `crates/zeroframe-core/tests/catalog_and_guardrails.rs` lists the tweaks the rule covers.

## Game modules

A game's support lives behind `GameModule` (`crates/zeroframe-core/src/games/mod.rs`), with its Rust code in
`crates/zeroframe-core/src/games/<id>.rs`, its embedded data files in `crates/zeroframe-core/data/games/<id>/`, and one
line in `GameModules::all` (`crates/zeroframe-core/src/games/registry.rs`). VALORANT (`valorant.rs` and
`data/games/valorant/`) is the first; nothing outside its module and that line names the game, except game policy below.
The tests run a fictional example game through the checklist, the CLI and sessions: a new game needs no other change.

- **Id**: lowercase words with dashes (`GameModules::is_id`). It is the game's tweak category, checklist section, session
  key and CLI verb, and never a core name of those: each namespace refuses a clash at load with its own core names only
  (`TweakCatalog::module_refusals`: the core `data/catalog/*.json` names, `scan` and `session`;
  `ChecklistCatalog::module_refusals`: `bios`, `monitor`, `nvidia`, `network`; `SessionCatalog::module_refusals`:
  `test`, the pause test's key; the CLI: `CORE_VERBS` in `crates/zeroframe-cli/src/commands/mod.rs`).
- **`<id>.tweaks.json`** in `crates/zeroframe-core/data/games/<id>/`: a tweak that needs the
  game's installed fact lives there, and every tweak there needs it (`TweakCatalog::file_problems`); a module that can't
  detect its game has none. Ids and categories never change: selections, profiles and journals name them.
- **`<id>.checklist.json`** in `crates/zeroframe-core/data/games/<id>/`: the text of
  the game's rows and of the core-section rows that compare a PC setting with the game's (VALORANT's `nvidia.vsync` and
  `nvidia.low-latency`). The module's `GameChecklist` (`GameSettings.checklist`) checks them; a setting row without
  written text gets steps in the game's menu.
- **Facts**: `app.<id>` (`GameDetection::fact`) holds while the game is installed and gates Setup's tweaks only;
  `game.<id>.settings` (`GameSettings::fact`) holds in a checklist build that read an account's settings in this account's
  profile and gates the rows that compare with them. Rows and tweaks name them in `appliesWhen`; no code tests a fact.
- **Ops that wait for games**: core `displayRefresh` and `driverUpdate` ops and the scanner's refresh fix name no game
  process: `TweakCatalog::load_embedded` adds every module's `processes` to their `requiresClosed`.
- **Settings**: `GameSettings` holds the folder (`%LOCALAPPDATA%\…`), the checklist rows and the `Zeroframe.exe <id>` report
  (`GameReport`), whose `capture` saves `<id>-capture.json` for `diff` (`GameCapture`).
- **Sessions**: a module's `GameSession` (exe, the launcher and anti-cheat processes that never open a session, the actions
  on by default) joins `SessionCatalog::default_catalog` keyed by its id. A game Zeroframe supports only with sessions registers as
  a `SessionOnlyGame` (`r6`, `lol`). Keys and exes never change: session tweak ids and saved choices name them.
- **Game policy stays in core**, never in a module, so adding or changing a module can't widen or drop a guard: Vanguard's
  services (`vgc`, `vgk`) and the Riot Games folder rule, in `Guardrails`' game-policy block
  (`defender_exclusion_problem`); the `defenderExclusion` op, `ExcludedGame` and `DefenderExclusionHandler` (an exclusion
  lowers Defender's coverage); `Tweak.vanguard`, `VanguardStatus` and the rule that Vanguard `risk` is Expert tier; the
  scanner's Vanguard findings (`Severity::VanguardRisk`) and `KnownDrivers`' `blocks_vanguard`; `VanguardReadiness`, which
  reads the VALORANT module's fact; `WindowsProcesses` (`crates/zeroframe-win/src/processes.rs`), which lists processes without opening a game's.

## Adding an operation kind

1. Variant in `Operation` (`crates/zeroframe-core/src/model/tweak.rs`) with `#[serde(tag = "kind", rename_all = "camelCase")]`.
2. Adapter trait in `crates/zeroframe-core/src/platform/mod.rs`, Windows implementation in `crates/zeroframe-win/src/`,
   wired in `WindowsPlatform::create` (`crates/zeroframe-win/src/windows_platform.rs`), fake in `crates/zeroframe-core/src/platform/fake.rs` (plus a `dump()` line).
3. Handler implementing `OperationHandler` (`crates/zeroframe-core/src/engine/handler.rs`, evaluate / capture / apply / restore),
   placed in `crates/zeroframe-core/src/engine/handlers/` and registered in `HandlerSet::create_default`. Snapshots are
   serde structs serialized as JSON; `Option<T>` fields mean "was absent" and must round-trip. A field added later needs
   `#[serde(default)]`, so journals written by older versions still load (see `ServiceSnapshot.dependents`).
   `TweakEngine` saves each entry with status Pending before Apply. A recording handler whose op is correct only while
   the PC is as a scan saw it returns `true` from `OperationHandler::journals_in_session`: the engine then saves
   no entry before Apply, and Apply calls the journal step in its writing session, after that session's check and before
   the write. A refusal before that step, or a save in it that fails, leaves no entry (the entry joins the rollback only
   once it is saved); a failure after it keeps the entry for the rollback, as for any op.
4. Seed it in `FakePlatform::fresh_install` so the whole-catalog round-trip test covers it.
5. If it can lower security, extend `Guardrails::check` (`crates/zeroframe-core/src/catalog/guardrails.rs`).
6. Give it a DriftGuard route in `DriftRouting::route` (`crates/zeroframe-core/src/drift/routing.rs`; tests require one for every kind):
   `Reapply` only for a documented machine setting with a plain handler; a preference of the user's, an install, a
   recording handler, or anything that runs PowerShell or a vendor's API is `Report` or `UserPreference`.
7. If it writes or deletes registry values or keys, itself or through an adapter that names them, add them to
   `RegistryBackup` (`crates/zeroframe-core/src/engine/registry_backup.rs`), with the `Effect` its Apply has: only values Apply
   actually writes or deletes (reuse the handler's own check), keys it makes as notes with a check that they are there
   (`MadeKey`), never a `[-key]` line or a value it leaves alone. Settings Windows stores behind an API stay out. A
   handler that writes several targets (devices, adapters, values, marker keys), or does more after its one write,
   reports its writes through `RegistryWrites`: Apply reports each write once it is made; Restore reports one taken back
   as soon as the value is exactly as before (or someone else's replaced it), before any later step such as deleting keys,
   and never when it wrote something else in its place, such as a driver's default where no value was; the keys it made
   once that later step is done. Apply also reports a write no undo can put back exactly (`inexact`), so the file marks it
   (`UNRESOLVED`) and a full undo keeps the file, cut down to such blocks. So the file keeps a write still in effect after
   a partway failure or a failed undo, and leaves out one never made.

## Verify

```powershell
cargo test -p zeroframe-core -p zeroframe-win
target\debug\Zeroframe.exe show <id>   # live state, no admin needed
```

`applying_the_whole_catalog_and_reverting_restores_every_value_current_user` and
`applying_the_whole_catalog_and_reverting_restores_every_value_new_users` in
`crates/zeroframe-win/tests/engine_roundtrip.rs` apply every tweak to a fresh-install fake, reload the journal from
SQLite (`winsqlite3.dll`), revert, and require the fake's state to match byte for byte. A new entry that doesn't undo
cleanly fails there. They run with `allow_installs`: `fresh_install` gives each `RollBack` driver a device on an older
package and a Windows Update offer, and a `Keep` driver none, since undo leaves that one installed.
