# Architecture

Where things are and how a change flows through them. Names are files or types; open the file for the details. The
README's Development section has the commands, and the
[tweak-catalog skill](../.agents/skills/tweak-catalog/SKILL.md) the rules for tweaks, operations and handlers.

Zeroframe ships as two binaries that share the same .NET engine: `Zeroframe.App.exe` is a native Rust + Rune desktop
app (`crates/zeroframe-app`, with pure-Rust COFF `.rsrc` embedding, `ShareCordBR`-style chrome and a verified GitHub
Releases updater in `crates/zeroframe-update`), and `zeroframe.exe` (`src/Zeroframe.Cli`) is the .NET 10 CLI that also
serves `zeroframe host --stdio` over NDJSON JSON-RPC (`crates/zeroframe-rpc`). The service, automatic game sessions,
and temporary display layout planning are not part of the portable release.

## How a change flows

1. **Entry.** `zeroframe.exe` (`src/Zeroframe.Cli`: `Program.cs` → `CommandLine.cs` parses → `Commands*.cs` runs; `Session.cs`
   creates what a command needs on first use) or the native desktop window (`crates/zeroframe-app`: `main.rs` → `lib.rs`
   starts the trusted sibling `zeroframe.exe host --stdio` through `zeroframe_rpc::spawn::spawn_trusted_host`, exchanges
   multiplexed NDJSON messages via `StdioRpcClient`, and `HostStdioCommand` in `src/Zeroframe.Cli/HostStdioCommand.cs`
   redirects `Console.Out` to `Console.Error` and dispatches each request to `RpcDispatcher` in `src/Zeroframe.Host`).
2. **What to change.** `TweakCatalog` loads and validates `Catalog/*.json` at startup and refuses to run on any error.
   `SelectionResolver` (`Catalog/Selection.cs`) turns the saved selection into tweaks, and lists leftovers: changes in
   effect that the selection no longer asks for.
3. **The engine.** `TweakEngine` evaluates each operation, then for each change: Capture (exact prior state) → journal
   entry saved as pending → Apply → entry saved as applied. Undo restores the snapshot, newest first by journal insertion.
   An older snapshot of a fixed software registry value or Windows control-set value cannot overwrite an active newer
   journal entry on that value. Those changes stay in effect until the newer entry is undone. An unreadable newer active
   batch blocks older undo because its changes cannot be checked. Dynamic provider identities aren't inferred by this
   check. One handler per
   operation kind (`Engine/Handlers/*`), registered in `HandlerSet.CreateDefault` (`Engine/OperationHandler.cs`).
   Before a tweaks batch's first change, after the restore point, `RegistryBackup` reads the registry values the run will
   change and keeps them in memory; when the run ends, the engine writes the prior value of each registry write still in
   effect (`RegistryWrites`: each target a change wrote, as a handler implementing `IReportsRegistryWrites` names them,
   and no rollback put back) to a `.reg` file (`RegFile`) in the batch's admin-only folder (`IRegistryBackups`,
   `%ProgramData%\Zeroframe\backups\<batch>`), elevated runs only. The file exists only after a run ends: after an
   interrupted run, undo uses the journal and Windows' restore point. It goes once nothing of the batch is in effect,
   unless a block is marked as what undo can't put back exactly (`RegistryBackup.Unresolved`: a rolled-back change's
   leftovers, or a write `RegistryWrites.Inexact` names), whose only record it then is. Each marked block names its change
   and write; after every undo the engine takes out the marked blocks whose write that undo put back, and after a full undo
   everything unmarked (`RegistryBackup.AfterUndo`, `IRegistryBackups.Replace`), or deletes the file when it can't. It
   deletes no key: keys the batch made are only named in notes, while they are there when the run ends. Session and probe
   batches get none, and nothing imports it: undo runs from the journal.
4. **The PC.** Handlers reach Windows only through `PlatformContext` (`Platform/Abstractions.cs`): `WindowsPlatform.Create`
   builds the real one from `Platform/Windows/*`, and tests use `FakePlatform` (`tests/.../Fakes/FakePlatform.cs`).
   `Guardrails.Check` (`Catalog/Guardrails.cs`) refuses operations that would break Vanguard, updates or Windows itself.
5. **The journal.** `SqliteJournalStore` in `%ProgramData%\Zeroframe\zeroframe.db` (`Storage/ZeroframeDatabase.cs`,
   Windows' own winsqlite3.dll, migrations keyed on `user_version`). Batches have a kind: tweaks (History, Undo
   everything), session (a game session's changes) or probe (the Windows Update pause test). Every run that changes the
   journal holds the change lease (`Storage/ChangeLease.cs`); the CLI and the app take it through `Sessions/LeaseHold.cs`,
   which renews it, refuses with "Close the game first" or "Another Zeroframe change is running", and leaves alone what an
   open game session holds. Session and Probe batches stay outside ordinary History/CLI undo.

For targeted Tweaks undo, `TweakEngine.DependentUndoIds` follows transitive catalog dependencies, even through
intermediate tweaks without pending entries, and adds only same-batch dependents still needing undo. Callers expand
the target before `LeaseHold.Revert` so its resource keys cover them too. The engine restores dependents before
prerequisites; a prerequisite remains undoable, with a reason, while any selected dependent entry still needs undo.
`RevertResult.SucceededDependents` and `FailedDependents` separate completed attempts from incomplete ones, including
partial failures, session holds, account skips and deadlines. Completion means no selected entry needs undo, not
that intentionally kept changes were restored; `Kept` and `OtherAccounts` remain separate. Whole-batch, Session and
Probe undo keep their existing restoration rules, with no cross-batch dependent expansion.

`HostMethods.ListHistory` derives readable batches' counts, status, tweak details, `HistoryTweak.UndoWith` and
`HistoryBatch.LastEntry` from one loaded `JournalBatch`, not mixed list/load metadata. Failed entries count;
apply's RolledBack entries do not. `LastEntry` is the highest zero-based `Seq` across all entries, including
rolled-back entries: `-1` for readable-empty, `null` only for unreadable. `history.revert` requires the displayed
extent in `RevertParams`, for both targeted and whole-batch undo, and checks it before and after leasing.
The CLI captures the extent before confirmation and rechecks under the lease before restoring anything.
Already-undone entries safely shrink the work; appended entries invalidate confirmation.

`history.revertAll` requires `RevertAllParams.Batches` (`RevertBatchExtent`): the immutable complete active set,
including unreadable batches with null extents. Under the global lease, it preflights every current active batch
before restoring any, newest first from those loaded snapshots. New IDs, changed extents, unreadable-to-readable
transitions and formerly readable batches that can no longer be read refuse the request. Duplicate IDs and extents
below `-1` are invalid. Only absent or fully undone batches and already-undone entries may safely shrink the target;
still-unreadable batches stay skipped with errors. CLI `revert --all` uses the same complete-set preflight.

History and Review freeze confirmation modal data, counts and kept-driver warnings rather than following background
refreshes (`open_undo_batch`, `open_undo_single_tweak`, `open_undo_all`, `confirm_undo`, `cancel_undo_confirm` in
`crates/zeroframe-app/src/state.rs`). Review loads `history.list`, freezes the finished batch's titles, remaining count
and warnings, and passes its ID and extent together when confirming undo. Loading, missing, unreadable or undone
history, a changed finished run, or a running change disables confirmation; Cancel sends no undo. A `historyChanged`
refusal triggers refresh and requires a new confirmation, never an automatic token replacement or retry.

`ChangeLease.TryAcquire` acquires a process-held `LeaseOwnerFile` beside the database (`.change-owner`) within the
acquisition transaction and transfers it only on success to disposable `ChangeLeaseOwner`. Its exclusive
`FileShare.None` handle stays held across sleep and timestamp expiry; `ChangeLease.Live` and session Open/Claim
checks still treat the owner as live. After process death releases the handle, the remaining row follows the normal
two-minute expiry policy. Only a sharing violation identifies a live owner; other I/O failures and held files with
missing or inconsistent metadata refuse changes. Production's `secure: true` policy creates the sidecar atomically
with an Administrators owner and protected Administrators/SYSTEM-only ACL, then validates existing ownership, ACL
and file identity; links, redirection and unsafe files are refused, never relocked in place. Tests' explicit
`secure: false` policy omits that ACL requirement, not locking. `LeaseHold`, `DriftGuard`, `SessionCoordinator`,
`SessionLeftovers` and `UpdatePauseProbe` retain and deterministically dispose their acquired owner. Disposal
releases only its own row and closes the handle even if database cleanup fails; failed acquisitions also close it.

## Change diagnostics

`Engine/ChangeLog.cs` defines the optional `IChangeLog.TryWrite(in ChangeEvent)` sink. `TweakEngine` emits terminal
tweak, apply, restore-point and per-batch revert outcomes, plus ordinary engine exceptions, independently of UI
progress callbacks. It does not duplicate every journal entry. `ChangeDiagnostic` selects a fixed `ChangeMessage`
and optional numeric error code; `ChangeOutcome` is separate from the Host contract's `ChangeStatus`.

The CLI's `Session` supplies one `JsonChangeLog` with `ChangeProcess.Cli` to leased mutation engines; evaluation
engines stay log-free. `Commands` sets `ApplyOptions.RunKind` to `Setup`, `Apply` or `ScanFix`. In the stdio host that
backs the desktop app, `HostStdioCommand.Run` calls `HostServices.Create`, which supplies one `ChangeProcess.App` writer
in `HostServices.ChangeLog`. `HostMethods` passes it to mutation engines and maps `plan.apply`, `setup.apply` and
`scan.fix` to those run kinds. There is no second App writer. Named and global undo use `RevertOptions`, retaining
confirmation, scope preflight and lease. Read-only, dry-run, unelevated, refused, cancelled and no-work frontend paths
do not write diagnostics.

`ChangeEvent.BatchId` links batch outcomes, including the app's reserved ID. It can describe an attempted batch that
was never persisted; a required restore-point failure is one example. `RunId` is not a universal event ID:
session workflows use their existing session ID across lifecycle and batch records; each accepted `revert --all` or
`history.revertAll` invocation gets one fresh ID shared across its batch reverts. Ordinary apply and named undo leave
it null. Logs are not an ordered audit journal and cannot authorize undo.

Core's `SessionCoordinator`, `SessionLeftovers` and `UpdatePauseProbe` accept the same optional sink for existing
session/probe engine work and lifecycle or cleanup outcomes. Session adoption means no reapply; session closure does
not mean every change was restored, and incomplete undo is reported separately. `DriftGuard` records typed reapply,
failure, kept or skipped outcomes against the original batch without creating a new snapshot. This is Core support,
not a running service or new session/probe CLI or UI commands; those composition paths remain deferred.

`Storage/JsonChangeLog.cs` opens storage lazily under `SecureDirectory.DefaultDataDirectory`:
`%ProgramData%\Zeroframe\logs\changes.jsonl`, with one previous generation, `changes.jsonl.1`.
Each file is at most 1 MiB (1,048,576 bytes). The logs directory and files are private to Administrators and SYSTEM;
production has no configurable root or unelevated per-user fallback. `SecureFile` validates ownership, ACLs and file
identity and refuses unsafe files or redirected paths. The stable exclusive `.changes-lock` sidecar serializes
append and rotation across processes, is not replaced on release or rotation, and has a 250 ms contention timeout.
An incomplete final line in either generation refuses further writes without tail repair or truncation.
Normal flush and two-file rotation are not power-fail atomic.

The writer supplies schema version, UTC time and process; records contain reviewed IDs, kinds, outcomes, duration,
fixed safe messages and optional numeric error codes. It never exports raw exception text, operation values,
snapshots, user or computer names, SIDs, personal paths, command lines or tool output. Existing detailed History and
on-screen errors are unchanged. After a failed write, an engine mutation suppresses further attempts until its next
invocation. Writer warning callbacks run after its locks are released: CLI stderr or the app's separate startup/debug
`AppLog` receives “Change log unavailable; undo history is separate.” Ordinary logging or warning failures must not
alter results, rollback, UI completion or lease release. `AppLog` still writes `app.log`, with its existing
unelevated LocalAppData fallback; it is not the change writer. SQLite and History remain the authoritative undo
state, and an absent diagnostic record is not evidence that no change occurred.

## src/Zeroframe.Core

| Folder | What it holds |
| --- | --- |
| `Model` | `Tweak.cs`: tweaks and every operation record (`[JsonDerivedType]` per kind); `ZeroframeJson.cs` options |
| `Catalog` | Tweak JSON by category; `TweakCatalog` (load, validate), `Selection.cs` (saved selection, resolver, leftovers, splits), `Guardrails.cs`, `Facts.cs` (hardware facts for `appliesWhen`), `DriverUpdates.cs` (the security-fix drivers setup installs, their pinned packages, and released entries undo still looks up), `PowerSettings.cs`, `NvidiaSettings.cs`, `AppPackages.cs`, `KnownApps.cs` |
| `Engine` | `TweakEngine.cs` (evaluate, apply, revert, options), `Journal.cs` (batches, entries, `IJournalStore`), `ChangeLog.cs` (typed best-effort diagnostics), `OperationHandler.cs` (handler contract, `HandlerSet`), `Installs.cs` (install previews), `NewUsers.cs` (Default user hive), `ExplorerRestart.cs`, `OtherAccount.cs` (elevated as another admin: per-user changes left out), `RegistryBackup.cs` and `RegFile.cs` (the `.reg` copy of what a batch's registry changes replace), `Handlers/` |
| `Platform` | `Abstractions.cs` (every interface handlers use), `Windows/` (real implementations, `NativeMethods.cs` P/Invoke), `IniDocument.cs`, `InfFile.cs`, `RegValue.cs` |
| `Scan` | `Scanner.cs` (harmful or placebo tweaks other tools set, each with a fix tweak or instructions), `DriverAudit.cs`, `InterruptAudit.cs` (MSI), `KnownDrivers.cs`, `NvidiaAudit.cs` (the NVIDIA driver profile values that affect games, from one snapshot of the driver settings database, and the shader cache problems), `NvidiaNip.cs` (the customized driver profiles as an NVIDIA Profile Inspector file) |
| `Checklist` | `ChecklistBuilder` matches local readings with supported settings, and shows a row only where its `appliesWhen` facts hold. `Checklist/*.json` and each game module's `<id>.checklist.json` supply instructions; `GameChecklist.cs` is how a module adds its rows (its settings, and core-section rows that read them); `FirmwareFixes.cs` compares the BIOS with the security floors in `Firmware/firmware-fixes.json`. The report keeps dated port events separate from tasks. `ChecklistHtml` renders both. |
| `Games` | Game modules: `IGameModule.cs` (a game's parts: detection, the processes core changes wait for, settings with their checklist rows and CLI report, the game session), `GameModules.cs` (the registry, id rules), `GameCapture.cs`, `SettingCheck.cs`, `SessionOnlyGame.cs` (r6, lol). `Valorant/`, the first module: `ValorantModule`, its settings reader, checklist rows and report, `valorant.tweaks.json`, `valorant.checklist.json` |
| `Storage` | SQLite database, journal, settings, session and drift stores; `ChangeLease.cs` (one writer of the journal at a time); `SecureDirectory.cs` (admin-only folders), `SecureFile.cs` (validated file access), `JsonChangeLog.cs` (bounded private JSON-lines diagnostics) |
| `Sessions` | Game-session Core support (M4): `SessionCatalog` (the game modules' sessions, actions), `SessionSettings`, `SessionCoordinator` (state machine for the deferred service), `SessionStore`, `SessionLeftovers`, `UpdatePauseProbe` (the pause test), `EngineGate`, `ITrayLink`, `LeaseHold` (the lease a CLI or app run holds) |
| `Drift` | DriftGuard: `DriftRouting` (re-apply, report or skip per operation kind), `DriftGuard`, `DriftSchedule`, `DriftStore`, `UserHiveRegistry` |
| `Ipc` | Named-pipe infrastructure for the deferred service: `Messages.cs`, `FrameCodec.cs`, `PipeServer.cs`, `PipeDispatcher.cs`, `PipeServerPolicy.cs`, `PipeSecurityFactory.cs` |

## The other projects and crates

| Project / Crate | What it holds |
| --- | --- |
| `src/Zeroframe.Host` | `HostMethods*.cs` (every method the desktop UI calls, registered in `HostMethods.cs` and split by area across `HostMethods.Apply.cs`, `History.cs`, `Inventory.cs`, `Selection.cs`, `System.cs`), `Contract.cs` (the records they exchange), `RpcDispatcher.cs` (requests, replies, events, error codes), `HostServices.cs`, `RustContract.cs` (writes `crates/zeroframe-rpc/src/contract.rs`) |
| `src/Zeroframe.Cli` | `zeroframe.exe`: `CommandLine.cs`, `Commands*.cs` (verb dispatch in `Commands.cs` and handlers in `Commands.Apply.cs`, `History.cs`, `Inspect.cs`, `Selection.cs`), `HostStdioCommand.cs` (`host --stdio` NDJSON bridge with `Console.Out` redirected to stderr and a 16 MiB per-line limit), `CliOutput.cs`, `Session.cs`, `PrintableWriter.cs` (the output rule: a control or format character from the PC prints as its code) |
| `crates/zeroframe-app` | Native Rust + Rune desktop app (`Zeroframe.App.exe`): `main.rs` / `lib.rs` (lifecycle, `--demo`, `--smoke`, `--wait-pid`, `--cleanup-old`, single-instance guard, close/quit deferral while busy), `build.rs` + `coff_rsrc.rs` (pure-Rust AMD64 COFF `.rsrc` embedding for icon frames, `VS_VERSION_INFO`, and `manifests/app.manifest` / `app.debug.manifest`, plus MSVC `/DELAYLOAD`), `chrome.rs` (`ShareCordBR`-style frameless titlebar, sidebar, settings/update/license modals, toasts), `theme.rs` + `icons.rs` + `components.rs`, `state.rs` (`AppState`, off-UI-thread `rune::task::spawn` RPC and updater orchestration, headless synchronous path), `screens/` (one module per sidebar route: `overview`, `optimize`, `apps`, `review`, `checklist`, `history`, `game_session`), `platform.rs` (Win32 DWM dark mode, `WM_QUERYENDSESSION` guard, `SingleInstanceGuard`, unelevated Explorer COM URL/folder launching via `IShellWindows` / `IShellDispatch2` with clipboard fallback, atomic `ui-settings.json`, rolling `AppLog`), `smoke.rs` (`run_smoke_check`, `write_smoke_log`) |
| `crates/zeroframe-rpc` | `client.rs` (`RpcTransport`, `StdioRpcClient`, multiplexed NDJSON framing, 16 MiB line cap, `EventHub`), `spawn.rs` (`spawn_trusted_host`, sibling-only path validation, reparse-point rejection, `GetFinalPathNameByHandleW` check, `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), `contract.rs` (generated from `Contract.cs` by `RustContract.cs`), `mock.rs` (`MockRpcClient` in-memory transport for `--demo` and headless tests) |
| `crates/zeroframe-update` | Verified GitHub Releases updater: `winhttp.rs` (WinHTTP TLS downloads and strict release/redirect host allowlist), `cache.rs` (30-minute ETag cache and `DO_NOT_TRACK` suppression), `archive.rs` (verified ZIP extraction and required entry checks), `swap.rs` (staged binary swap, relaunch and old-binary cleanup), `semver.rs` |
| `tests/Zeroframe.Core.Tests` | xUnit, one file per area (`EngineTests`, `CatalogTests`, `GuardrailTests`, `Session*Tests`, `DriftGuardTests`, `PipeTests`, `HostTests`, `HostStdioTests`, `CliChangeTests` …). `Fakes/` holds the fake platform and sources; `TempDatabase`/`TempFolder` give each test its own files |
| `crates/zeroframe-app/tests` | Headless Rune UI tests (`ui_headless.rs`) driving `AppState` and screens against `MockRpcClient` |

Unreadable completion events refresh History and fail the matching active change, or recover it when no usable batch
ID is available, without claiming success. Empty IDs use this recovery even when the event decodes cleanly; an
unreadable apply result cannot offer undo. `null` still identifies global undo. Only a matching or unidentified apply
completion releases an external apply's lock, never an undo completion.

## Tests that matter most

- `EngineTests.Applying_the_whole_catalog_and_reverting_restores_every_value`: every tweak applied to a fresh-install fake,
  the journal reloaded from SQLite, everything reverted, and the fake's dump compared byte for byte. A new tweak or
  handler that doesn't undo cleanly fails here.
- `CatalogTests` and `GuardrailTests`: the catalog rules and the operations Zeroframe refuses.
- `HostTests` and `HostStdioTests`: `crates/zeroframe-rpc/src/contract.rs` must match `Contract.cs` (regenerate it with
  `ZEROFRAME_WRITE_CONTRACT=1`, see README), and `HostStdioCommand` must keep stdout strictly NDJSON while enforcing line
  limits and shutdown grace.
- `cargo test --workspace`: unit and integration tests across `zeroframe-rpc` (framing, trusted sibling spawner, mock),
  `zeroframe-update` (host allowlist, SHA-256 verification, ZIP extraction, swap), and `zeroframe-app` (COFF `.rsrc`
  emitter, smoke report, and headless Rune UI flows in `tests/ui_headless.rs`).
- Some tests read this PC (devices, displays, NVIDIA profiles, sessions) without changing anything. CI's runners are
  elevated and local runs aren't: a test that depends on file owners or admin rights sets them up itself. A test that
  reads the NVIDIA driver (`[NvidiaGpuFact]`) is skipped on a PC without an NVIDIA GPU, so a run can tell that it did
  not run. A test that makes a hard link or sets an access control list in the temporary folder (`[NtfsOrRefsTheory]`)
  is skipped where that folder is not on NTFS or ReFS.
- Tests that change Windows itself, on throwaway objects (`[MachineFact]`, `WindowsPowerTests` say), run only in CI: they
  are skipped unless `GITHUB_ACTIONS` is `true` and `ZEROFRAME_MACHINE_TESTS` is `1`, which `ci.yml` sets.

## Adding things

- **A tweak or an operation kind:** the tweak-catalog skill's checklists (record, handler, fake, `HandlerSet`, guardrail,
  drift route, fresh-install seed).
- **A method the UI calls:** the record in `Contract.cs`, the method in `HostMethods*.cs` (registered in `HostMethods.cs`),
  regenerate `crates/zeroframe-rpc/src/contract.rs` (`ZEROFRAME_WRITE_CONTRACT=1`), update `MockRpcClient` in
  `crates/zeroframe-rpc/src/mock.rs`, then wire `crates/zeroframe-app/src/state.rs` and the screen in
  `crates/zeroframe-app/src/screens/`.
- **A checklist item:** Add supported settings to `ChecklistBuilder`. Add instructions to `Checklist/*.json`, or a game's to its `<id>.checklist.json`, with `appliesWhen`: the facts the row needs, in the tweaks' language (`[]` for every PC, a game's settings fact for a row that reads them). The builder shows a row only where they hold, so no rule tests a fact in code. Write the steps by hand, since the builder puts Setup's step first, and give the row its tweak only where the engine would make that tweak (`TweakEngine.Makes`: it applies to the PC, and isn't a user tweak while Zeroframe runs as another account). Omit the item when the probe fails, the device does not match, the result is informational, or it depends on an assumed default. Only visible tasks accept new marks.
- **A game:** a module in `src/Zeroframe.Core/Games/<Game>/` implementing `IGameModule` (a part the game lacks is null), its line in `GameModules.All`, its `<id>.tweaks.json` and `<id>.checklist.json`; nothing else changes. A game Zeroframe supports only with game sessions is a `SessionOnlyGame`. The tweak-catalog skill's Game modules section has the rules; game policy (anti-cheat guards, the Defender exclusion) stays in core.
