# Architecture

Where things are and how a change flows through them. Names are files or types; open the file for the details. The
README's Development section has the commands, and the
[tweak-catalog skill](../.agents/skills/tweak-catalog/SKILL.md) the rules for tweaks, operations and handlers.

Zeroframe is a pure-Rust single portable executable (`Zeroframe.exe`) split across five workspace crates:
`zeroframe-core` (`#![forbid(unsafe_code)]`), `zeroframe-win` (Win32 / COM / NVAPI / `winsqlite3.dll`),
`zeroframe-cli` (`#![forbid(unsafe_code)]`), `zeroframe-update` (verified GitHub Releases single-exe updater), and
`zeroframe-app` (native Rust + Rune desktop UI, pure-Rust COFF `.rsrc` embedding, and unified `Zeroframe.exe` entry
point). The GUI calls the engine directly in-process through the `Backend` trait (`crates/zeroframe-core/src/api/backend.rs`)—there
is no child host process, no stdio RPC bridge, and no .NET or WebView2 Runtime dependency. Background service hosting,
automatic game sessions, and temporary display layout planning remain deferred.

## How a change flows

1. **Entry.** `crates/zeroframe-app/src/main.rs` hardens DLL search order (`platform::harden_dll_search_order()`) and
   inspects the arguments with `zeroframe_app::is_gui_invocation`:
   - **Desktop UI** (no arguments, or GUI/Rune flags such as `--demo`, `--smoke`, `--wait-pid`, `--cleanup-old`):
     `zeroframe_app::run_gui()` opens the native Rune window backed in-process by `Arc<dyn Backend>`—`LiveBackend`
     (`crates/zeroframe-core/src/api/live.rs`) wired to `WindowsPlatform::create()` in normal and `--smoke` runs, or
     `MockBackend::demo()` (`crates/zeroframe-core/src/api/mock.rs`) in `--demo` mode. Push events (`ApplyRestorePoint`,
     `ApplyProgress`, `ApplyFinished`, `ChangeError`) fan out via `EventHub` (`crates/zeroframe-core/src/api/backend.rs`).
   - **CLI** (any CLI verb such as `plan`, `setup`, `apply`, `scan`, `nvidia`, `checklist`, `history`, `revert`,
     `licenses`, or an unknown option): `main.rs` attaches to the parent console while preserving redirected
     stdin/stdout/stderr handles and UTF-8 output code page, then calls `zeroframe_cli::run_live`
     (`crates/zeroframe-cli/src/lib.rs` → `command_line.rs` parses → `commands/*.rs` runs; `session.rs` creates what a
     command needs on first use).
   - Release builds compile with `windows_subsystem = "windows"` and embed `manifests/app.manifest`
     (`requireAdministrator`); Debug builds embed `manifests/app.debug.manifest` (`asInvoker`).
2. **What to change.** `TweakCatalog` (`crates/zeroframe-core/src/catalog/tweak_catalog.rs`) loads and validates the
   embedded `data/catalog/*.json` and `data/games/<id>/<id>.tweaks.json` files at startup and refuses to run on any
   error. `SelectionResolver` (`crates/zeroframe-core/src/catalog/selection.rs`) turns the saved selection into tweaks,
   and lists leftovers: changes in effect that the selection no longer asks for.
3. **The engine.** `TweakEngine` (`crates/zeroframe-core/src/engine/tweak_engine.rs`) evaluates each operation, then for
   each change: Capture (exact prior state) → journal entry saved as pending → Apply → entry saved as applied. Undo
   restores the snapshot, newest first by journal insertion. An older snapshot of a fixed software registry value or
   Windows control-set value cannot overwrite an active newer journal entry on that value
   (`crates/zeroframe-core/src/engine/active_undo_history.rs`). Those changes stay in effect until the newer entry is
   undone. An unreadable newer active batch blocks older undo because its changes cannot be checked. Dynamic provider
   identities aren't inferred by this check. One handler per operation kind (`crates/zeroframe-core/src/engine/handlers/*`),
   registered in `HandlerSet::create_default` (`crates/zeroframe-core/src/engine/handler.rs`).
   Before a tweaks batch's first change, after the restore point, `RegistryBackup`
   (`crates/zeroframe-core/src/engine/registry_backup.rs`) reads the registry values the run will change and keeps them
   in memory; when the run ends, the engine writes the prior value of each registry write still in effect
   (`RegistryWrites`: each target a change wrote and no rollback put back) to a `.reg` file (`reg_file.rs`) in the
   batch's admin-only folder (`RegistryBackups`, `%ProgramData%\Zeroframe\backups\<batch>`), elevated runs only. The
   file exists only after a run ends: after an interrupted run, undo uses the journal and Windows' restore point. It
   goes once nothing of the batch is in effect, unless a block is marked as what undo can't put back exactly
   (`Unresolved`: a rolled-back change's leftovers, or an inexact write), whose only record it then is. Each marked
   block names its change and write; after every undo the engine takes out the marked blocks whose write that undo put
   back, and after a full undo everything unmarked (`after_undo`, `RegistryBackups::replace`), or deletes the file when
   it can't. It deletes no key: keys the batch made are only named in notes, while they are there when the run ends.
   Session and probe batches get none, and nothing imports it: undo runs from the journal.
4. **The PC.** Handlers reach Windows only through `PlatformContext` (`crates/zeroframe-core/src/platform/mod.rs`):
   `WindowsPlatform::create` (`crates/zeroframe-win/src/windows_platform.rs`) builds the real one from
   `crates/zeroframe-win/src/*`, and tests use `FakePlatform` (`crates/zeroframe-core/src/platform/fake.rs`).
   `Guardrails::check` (`crates/zeroframe-core/src/catalog/guardrails.rs`) refuses operations that would break Vanguard,
   updates or Windows itself.
5. **The journal.** `SqliteJournalStore` (`crates/zeroframe-core/src/storage/journal_store.rs`) in
   `%ProgramData%\Zeroframe\zeroframe.db` (`crates/zeroframe-core/src/storage/database.rs`, migrations keyed on
   `user_version`), backed on Windows by `WinSqliteBackend` (`crates/zeroframe-win/src/winsqlite3.rs`), which
   dynamically loads Windows' built-in `System32\winsqlite3.dll` with `LOAD_LIBRARY_SEARCH_SYSTEM32` (no bundled C
   SQLite build). Batches have a kind: tweaks (History, Undo everything), session (a game session's changes) or probe
   (the Windows Update pause test). Every run that changes the journal holds the change lease
   (`crates/zeroframe-core/src/storage/change_lease.rs`); the CLI and the app take it through
   `LeaseHold` (`crates/zeroframe-core/src/sessions/lease_hold.rs`), which renews it, refuses with "Close the game
   first" or "Another Zeroframe change is running", and leaves alone what an open game session holds. Session and Probe
   batches stay outside ordinary History/CLI undo.

For targeted Tweaks undo, `revert_selection::dependent_undo_ids` (`crates/zeroframe-core/src/engine/revert_selection.rs`)
follows transitive catalog dependencies, even through intermediate tweaks without pending entries, and adds only
same-batch dependents still needing undo. Callers expand the target before `LeaseHold::revert` so its resource keys
cover them too. The engine restores dependents before prerequisites; a prerequisite remains undoable, with a reason,
while any selected dependent entry still needs undo. `RevertResult.succeeded_dependents` and `failed_dependents`
separate completed attempts from incomplete ones, including partial failures, session holds, account skips and
deadlines. Completion means no selected entry needs undo, not that intentionally kept changes were restored; `kept` and
`other_accounts` remain separate. Whole-batch, Session and Probe undo keep their existing restoration rules, with no
cross-batch dependent expansion.

`LiveBackend::history_list` (`crates/zeroframe-core/src/api/live.rs`) derives readable batches' counts, status, tweak
details, `HistoryTweak.undo_with` and `HistoryBatch.last_entry` from one loaded `JournalBatch`, not mixed list/load
metadata. Failed entries count; apply's RolledBack entries do not. `last_entry` is the highest zero-based `seq` across
all entries, including rolled-back entries: `-1` for readable-empty, `None` only for unreadable. `history_revert`
requires the displayed extent in `RevertParams`, for both targeted and whole-batch undo, and checks it before and after
leasing. The CLI captures the extent before confirmation and rechecks under the lease before restoring anything.
Already-undone entries safely shrink the work; appended entries invalidate confirmation.

`history_revert_all` requires `RevertAllParams.batches` (`RevertBatchExtent`): the immutable complete active set,
including unreadable batches with `None` extents. Under the global lease, it preflights every current active batch
before restoring any, newest first from those loaded snapshots. New IDs, changed extents, unreadable-to-readable
transitions and formerly readable batches that can no longer be read refuse the request. Duplicate IDs and extents
below `-1` are invalid. Only absent or fully undone batches and already-undone entries may safely shrink the target;
still-unreadable batches stay skipped with errors. CLI `revert --all` uses the same complete-set preflight.

History and Review freeze confirmation modal data, counts and kept-driver warnings rather than following background
refreshes (`open_undo_batch`, `open_undo_single_tweak`, `open_undo_all`, `confirm_undo`, `cancel_undo_confirm` in
`crates/zeroframe-app/src/state.rs`). Review loads `history_list`, freezes the finished batch's titles, remaining count
and warnings, and passes its ID and extent together when confirming undo. Loading, missing, unreadable or undone
history, a changed finished run, or a running change disables confirmation; Cancel sends no undo. A `historyChanged`
refusal triggers refresh and requires a new confirmation, never an automatic token replacement or retry.

`ChangeLease::try_acquire` acquires a process-held lease owner sidecar beside the database (`.change-owner`) within the
acquisition transaction and transfers it only on success to an owned handle dropped on release. Its exclusive handle
stays held across sleep and timestamp expiry; live-lease and session Open/Claim checks still treat the owner as live.
After process death releases the handle, the remaining row follows the normal two-minute expiry policy. Only a sharing
violation identifies a live owner; other I/O failures and held files with missing or inconsistent metadata refuse
changes. Production's `secure: true` policy creates the sidecar atomically with an Administrators owner and protected
Administrators/SYSTEM-only ACL (`crates/zeroframe-win/src/security.rs`), then validates existing ownership, ACL and
file identity; links, redirection and unsafe files are refused, never relocked in place. Tests' explicit `secure: false`
policy omits that ACL requirement, not locking. `LeaseHold` and session cleanup retain and deterministically drop their
acquired owner, releasing only their own row and closing the handle even if database cleanup fails.

## Change diagnostics

`crates/zeroframe-core/src/engine/change_event.rs` defines the optional `ChangeLog::try_write(&ChangeEvent)` sink.
`TweakEngine` emits terminal tweak, apply, restore-point and per-batch revert outcomes, plus ordinary engine errors,
independently of UI progress callbacks. It does not duplicate every journal entry. `ChangeDiagnostic` selects a fixed
`ChangeMessage` and optional numeric error code; `ChangeOutcome` is separate from the API DTO's `ChangeStatus`.

The CLI's `Session` (`crates/zeroframe-cli/src/session.rs`) supplies one `JsonChangeLog` with `ChangeProcess::Cli` to
leased mutation engines; evaluation engines stay log-free. CLI commands set `ApplyOptions.run_kind` to `Setup`, `Apply`
or `ScanFix`. In the desktop app, `LiveBackend` supplies one `ChangeProcess::App` writer to mutation engines and maps
`plan_apply`, `setup_apply` and `scan_fix` to those run kinds. There is no second App writer. Named and global undo use
`RevertOptions`, retaining confirmation, scope preflight and lease. Read-only, dry-run, unelevated, refused, cancelled
and no-work paths do not write diagnostics.

`ChangeEvent.batch_id` links batch outcomes, including the app's reserved ID. It can describe an attempted batch that
was never persisted; a required restore-point failure is one example. `run_id` is not a universal event ID: session
workflows use their existing session ID across lifecycle and batch records; each accepted `revert --all` or
`history_revert_all` invocation gets one fresh ID shared across its batch reverts. Ordinary apply and named undo leave it
`None`. Logs are not an ordered audit journal and cannot authorize undo.

`crates/zeroframe-core/src/storage/change_log.rs` (`JsonChangeLog`) opens storage lazily under
`%ProgramData%\Zeroframe\logs\changes.jsonl`, with one previous generation, `changes.jsonl.1`. Each file is at most
1 MiB (1,048,576 bytes). The logs directory and files are private to Administrators and SYSTEM; production has no
configurable root or unelevated per-user fallback. `crates/zeroframe-win/src/security.rs` validates ownership, ACLs and
file identity and refuses unsafe files or redirected paths. The stable exclusive `.changes-lock` sidecar serializes
append and rotation across processes, is not replaced on release or rotation, and has a 250 ms contention timeout. An
incomplete final line in either generation refuses further writes without tail repair or truncation. Normal flush and
two-file rotation are not power-fail atomic.

The writer supplies schema version, UTC time and process; records contain reviewed IDs, kinds, outcomes, duration,
fixed safe messages and optional numeric error codes. It never exports raw exception text, operation values, snapshots,
user or computer names, SIDs, personal paths, command lines or tool output. Existing detailed History and on-screen
errors are unchanged. After a failed write, an engine mutation suppresses further attempts until its next invocation.
Writer warning callbacks run after its locks are released: CLI stderr or the app's separate startup/debug `AppLog`
receives “Change log unavailable; undo history is separate.” Ordinary logging or warning failures must not alter
results, rollback, UI completion or lease release. `AppLog` still writes `app.log`, with its existing unelevated
LocalAppData fallback; it is not the change writer. SQLite and History remain the authoritative undo state, and an
absent diagnostic record is not evidence that no change occurred.

## Workspace crates

| Crate | What it holds |
| --- | --- |
| `crates/zeroframe-core` | `#![forbid(unsafe_code)]`. Embedded JSON data (`data/catalog/*.json`, `data/checklist/*.json`, `data/checklist/firmware/firmware-fixes.json`, `data/games/valorant/*`) and all platform-independent logic:<br>- `model/`: `tweak.rs` (tweaks & `Operation` enum), `jsonc.rs`, `time.rs`<br>- `catalog/`: `tweak_catalog.rs`, `selection.rs`, `guardrails.rs`, `facts.rs`, `driver_updates.rs`, `power_settings.rs`, `nvidia_settings.rs`, `app_packages.rs`, `known_apps.rs`<br>- `engine/`: `tweak_engine.rs`, `handler.rs`, `handlers/*`, `journal.rs`, `active_undo_history.rs`, `revert_selection.rs`, `change_event.rs`, `installs.rs`, `new_users.rs`, `explorer_restart.rs`, `other_account.rs`, `registry_backup.rs`, `reg_file.rs`<br>- `platform/`: `mod.rs` (adapter traits and `PlatformContext`), `fake.rs` (`FakePlatform` & `fresh_install`), `ini.rs`, `inf.rs`<br>- `scan/`: `scanner.rs`, `driver_audit.rs`, `interrupt_audit.rs`, `known_drivers.rs`, `nvidia_audit.rs`, `nvidia_nip.rs`<br>- `checklist/`: `builder.rs`, `catalog.rs`, `firmware_fixes.rs`, `html.rs`<br>- `games/`: `mod.rs` (`GameModule`), `registry.rs` (`GameModules::all`), `capture.rs`, `valorant.rs`<br>- `storage/`: `database.rs`, `sqlite_trait.rs`, `journal_store.rs`, `settings_store.rs`, `change_lease.rs`, `change_log.rs`<br>- `sessions/` & `drift/`: `lease_hold.rs`, `catalog.rs`, `settings.rs`, `store.rs`, `leftovers.rs`, `drift/routing.rs`<br>- `api/`: `backend.rs` (`Backend` trait, `BackendError`, `EventHub`), `dto.rs` (shared DTOs & `BridgeEvent`), `live.rs` (`LiveBackend`, 30 s coalesced evaluation cache, concurrency lanes, `historyChanged` preflight, background apply worker), `mock.rs` (`MockBackend::demo()` & `NoopBackend`) |
| `crates/zeroframe-win` | Windows implementations wired in `windows_platform.rs`: `winsqlite3.rs` (dynamic `System32\winsqlite3.dll`), `security.rs` (admin-only ACLs, `SecureFs`, reparse-safe `driver_folders::delete_tree`), `registry.rs`, `default_user_hive.rs`, `services.rs`, `scheduled_tasks.rs`, `appx.rs`, `onedrive.rs`, `optional_features.rs`, `power.rs`, `net_adapters.rs`, `device_control.rs`, `pci_devices.rs`, `devnodes.rs`, `displays.rs`, `pointer.rs`, `qos.rs`, `firewall.rs`, `defender.rs`, `memory_agent.rs`, `nvapi.rs`, `device_drivers.rs`, `windows_update.rs`, `driver_catalog.rs`, `processes.rs` (no `OpenProcess`), `accounts.rs`, `management.rs`, `powershell.rs`, `restart.rs`, `shell.rs`, `wmi.rs`, `scan_sources.rs`, `checklist_sources.rs` |
| `crates/zeroframe-cli` | `#![forbid(unsafe_code)]`. `lib.rs` (`run_live`), `command_line.rs`, `commands/*.rs` (verb dispatch in `mod.rs`; `apply.rs`, `history.rs`, `inspect.rs`, `selection.rs`, `game.rs`), `session.rs`, `printable.rs` (control/format characters print as escape codes), `save_file.rs` (atomic temp-file save) |
| `crates/zeroframe-update` | Verified GitHub Releases single-exe (`Zeroframe.exe`) updater: `winhttp.rs` (WinHTTP TLS downloads, strict release/redirect host allowlist, PE64 AMD64 verification, SHA-256 check), `cache.rs` (30-minute ETag cache and `DO_NOT_TRACK` suppression), `secure_dir.rs` (admin-only staging directory), `swap.rs` (atomic binary swap, relaunch via `--wait-pid` / `--cleanup-old`), `semver.rs` |
| `crates/zeroframe-app` | Single portable `Zeroframe.exe`: `main.rs` (DLL search hardening, GUI vs CLI dispatch, parent console attachment preserving redirections), `lib.rs` (Rune app lifecycle, `--demo`, `--smoke`, `--wait-pid`, `--cleanup-old`, single-instance guard, close/quit deferral while busy), `build.rs` + `coff_rsrc.rs` (pure-Rust AMD64 COFF `.rsrc` embedding for icon frames, `VS_VERSION_INFO`, `manifests/app.manifest` / `app.debug.manifest`, and MSVC `/DELAYLOAD`), `chrome.rs` (`ShareCordBR`-style frameless titlebar, sidebar, settings/update/license modals, `embedded_licenses_text()`), `theme.rs` + `icons.rs` + `components.rs`, `state.rs` (`AppState`, off-UI-thread `rune::task::spawn` backend and updater orchestration, headless synchronous path), `screens/` (`overview`, `optimize`, `apps`, `review`, `checklist`, `history`, `game_session`), `platform.rs` (Win32 DWM dark mode, `WM_QUERYENDSESSION` guard, `SingleInstanceGuard`, unelevated Explorer COM URL/folder launching via `IShellWindows` / `IShellDispatch2` with clipboard fallback, atomic `ui-settings.json`, rolling `AppLog`), `smoke.rs` (`run_smoke_check`, `write_smoke_log`) |

Unreadable completion events refresh History and fail the matching active change, or recover it when no usable batch
ID is available, without claiming success. Empty IDs use this recovery even when the event decodes cleanly; an
unreadable apply result cannot offer undo. `None` still identifies global undo. Only a matching or unidentified apply
completion releases an external apply's lock, never an undo completion.

## Tests that matter most

- `crates/zeroframe-win/tests/engine_roundtrip.rs`:
  `applying_the_whole_catalog_and_reverting_restores_every_value_current_user` and `_new_users` apply every tweak to
  `FakePlatform::fresh_install`, reload the journal from real SQLite (`winsqlite3.dll`), revert everything, and
  compare the fake's dump byte for byte. Also covers transitive dependent undo, active-undo-history collision checks,
  registry backup `.reg` round-trips, `LiveBackend` 22-method / 4-event round-trip, and `historyChanged` preflight.
- `crates/zeroframe-core/tests/catalog_and_guardrails.rs` and `handlers_and_scan.rs`: catalog schema rules, guardrails,
  game modules, drift routing, scanner rules, and handler unit tests.
- `crates/zeroframe-win/tests/repo_invariants.rs`: `.claude/skills` ↔ `.agents/skills` parity (`agent_skill_links`),
  production security source audit (`security_source_audit`: no `OpenProcess`, no `AcceptEula`/`SetIsForced`, no
  `remove_dir_all` in `driver_folders`, WinHTTP-only downloads, `#![forbid(unsafe_code)]` in core and CLI), and Windows
  PowerShell 5.1 verification of `.agents/skills/verify/scripts`.
- `crates/zeroframe-cli/tests/cli_tests.rs`, `crates/zeroframe-update`, and `crates/zeroframe-app/tests/ui_headless.rs`:
  CLI parsing/dispatch/printable output, updater allowlist/SHA-256/PE64/swap verification, COFF `.rsrc` emitter, and
  headless Rune UI flows against `MockBackend`.
- Some `zeroframe-win` tests read this PC (devices, displays, NVIDIA profiles) without changing anything. Tests that
  mutate throwaway Windows objects (`crates/zeroframe-win/tests/machine_tests.rs`) run only when `GITHUB_ACTIONS=true`
  and `ZEROFRAME_MACHINE_TESTS=1` (which `ci.yml` sets). CI also runs a separate `vm-apply-undo` throwaway-VM job to
  exercise real elevated Apply → History → Undo end to end.

## Adding things

- **A tweak or an operation kind:** follow the [tweak-catalog skill](../.agents/skills/tweak-catalog/SKILL.md)
  checklists (variant in `Operation`, handler, `FakePlatform`, `HandlerSet`, `Guardrails`, `DriftRouting`,
  `RegistryBackup`, `FakePlatform::fresh_install`).
- **A backend method or UI flow:** add the DTO in `crates/zeroframe-core/src/api/dto.rs`, the trait method in
  `crates/zeroframe-core/src/api/backend.rs`, implement it in `LiveBackend` (`live.rs`) and `MockBackend` (`mock.rs`),
  then wire `crates/zeroframe-app/src/state.rs`, the screen in `crates/zeroframe-app/src/screens/`, and a headless test
  in `crates/zeroframe-app/tests/ui_headless.rs`.
- **A checklist item:** add supported settings to `ChecklistBuilder` (`crates/zeroframe-core/src/checklist/builder.rs`).
  Add instructions to `crates/zeroframe-core/data/checklist/*.json`, or a game's to its `<id>.checklist.json`, with
  `appliesWhen`: the facts the row needs, in the tweaks' language (`[]` for every PC, a game's settings fact for a row
  that reads them). The builder shows a row only where they hold, so no rule tests a fact in code. Write the steps by
  hand, since the builder puts Setup's step first, and give the row its tweak only where the engine would make that tweak
  (`TweakEngine::makes`: it applies to the PC, and isn't a user tweak while Zeroframe runs as another account). Omit
  the item when the probe fails, the device does not match, the result is informational, or it depends on an assumed
  default. Only visible tasks accept new marks.
- **A game:** implement `GameModule` (`crates/zeroframe-core/src/games/mod.rs`) in `crates/zeroframe-core/src/games/<id>.rs`,
  register one line in `GameModules::all` (`registry.rs`), and add `crates/zeroframe-core/data/games/<id>/<id>.tweaks.json`
  and `<id>.checklist.json`; nothing else changes. A game Zeroframe supports only with game sessions is a
  `SessionOnlyGame`. The tweak-catalog skill's Game modules section has the rules; game policy (anti-cheat guards, the
  Defender exclusion) stays in core.
