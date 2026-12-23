# Zeroframe

An open-source Windows 11 optimizer for debloating and latency tuning. Preview changes before applying,
and use History to undo supported changes. VALORANT is the first optional game module.
Optional NVIDIA profiles appear on supported hardware; they change driver settings, not hardware clocks or voltage.
Zeroframe does not overclock or undervolt hardware.

Use the Windows x64 ZIP from [Releases](https://github.com/DocksDocks/zeroframe/releases) when available.
Extract the entire ZIP, then start `Zeroframe.App.exe`. The desktop app is a native Rust + Rune executable with no
WebView2 Runtime dependency. See [build and verification instructions](#development) to build from source.

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [MIT License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

Zeroframe removes preinstalled apps, ads and telemetry, and sets the Windows, network, GPU and game settings that
lower input latency. Each change comes from a catalog that names its sources, its tier and how it's undone. Zeroframe
also finds harmful or pointless tweaks other tools left behind, lists drivers and interrupts, compares a supported
game's settings with competitive ones, and shows checklist items only when it can read a supported setting on this PC.

The checklist does not assess whether driver packages are current or recommend router changes. Setup still checks the AMD security processor driver for its known security fix. The checklist reports past Windows port exhaustion events separately. These events do not count as tasks or prove a current connection problem.

It comes as a native desktop window, `Zeroframe.App.exe` (Rust + Rune, talking to `zeroframe.exe host --stdio` over
NDJSON JSON-RPC), and a command line, `zeroframe.exe` (.NET 10). Both run the same engine.

## Safety

- **A restore point first.** `setup` and `apply` make a System Restore point before they change anything. When
  Windows can't make one, they stop and nothing changes. `--no-restore-point` skips it.
- **Undo.** Each change records what was there before, in an undo history at `C:\ProgramData\Zeroframe\zeroframe.db`
  that only administrators can open. A `Zeroframe` folder another account made there first is moved aside, never used.
  `zeroframe history` lists the batches, and `zeroframe revert <batch>` or `zeroframe revert --all` puts back the
  recorded state, never a "default". A removed app comes back from its files when Windows still has them; otherwise
  Zeroframe says to reinstall it from the Microsoft Store.
  Undoing one tweak also undoes its transitive dependents that still have changes in that same batch, never another
  batch. Confirmation names them first; the result separates completed dependent undo from dependents still needing
  undo. If a dependent can't finish, its prerequisites stay for a later retry. Per-user changes stay for the account
  that made them, and removed apps aren't restored for the wrong account. Game-session and pause-test batches undo
  themselves, not through History or `revert`.
- **A readable copy of the registry.** After the restore point and before the first change, `setup`, `apply`,
  `scan --fix` and the app read the registry values the run is about to change, as they are. When the run ends, they
  write what each of its registry writes still in effect replaced to
  `C:\ProgramData\Zeroframe\backups\<batch>\registry-before.reg`, in a folder only administrators can open: a value a
  change wrote is in it also when the change failed partway or its undo failed, and one it never wrote or put back
  isn't. The file exists only after a run ends: after an interrupted run, undo uses the undo history and Windows'
  restore point. A file that can't be written leaves none (the CLI says so). `zeroframe history` and History show the
  folder while the batch is in effect; once nothing of it is, as after a full undo, Zeroframe deletes its file, and the
  folder unless something else is in it. A file with a note that undo can't put something back exactly stays, cut down
  to those blocks, as their only record, and History keeps showing it: what a failed change's rollback left, or a
  network adapter property that had no value, where undo can only set the driver's default. An undo that puts one of
  those back after all, as a retry of an undo that failed, takes its block out. A file that can't be cut down is
  deleted, and the log says so. Undo still runs from the undo history only: Zeroframe never imports these files. Import
  one by hand in Registry Editor only when the undo history and the restore point are gone. A value that wasn't there
  is deleted by itself; the file deletes no key, and names each key Zeroframe created that is still there in a note, to
  delete by hand if nothing else uses it. Its header says what a `.reg` file can't hold. Game-session and pause-test
  batches get none: they run unattended, without a restore point, and undo themselves.
- **Tiers.** Only safe tweaks are selected by default; moderate and expert ones only when you include them. Setup
  asks once about each moderate tweak that takes a feature away, such as an app. VM feature removal is off by default
  and requires an explicit choice: it disables WSL 2, Windows Sandbox and Hyper-V. Zeroframe does not check whether
  these features are used by this or other accounts; saved choices are kept.
- **Vanguard.** Zeroframe ships no kernel driver of its own, never opens a handle to the game's processes, and never
  touches Exploit Protection, CFG, TPM, Secure Boot, IOMMU, Device Guard or test signing. Vanguard's services (vgc,
  vgk) are on the guarded list. A tweak that risks Vanguard can only be Expert tier. VALORANT's `RiotUserSettings.ini`
  follows your Riot account, so Zeroframe only reads it.
- **Updates and security.** Zeroframe never turns off Windows Update, Defender or the firewall: their services and
  scheduled tasks are guarded, and the policies that block updates are only ever removed. The update tweaks change
  when Windows restarts for updates, how it shares them and whether it takes early feature rollouts. The Microsoft
  Store, Microsoft Edge, WebView2 and its updater stay. Two moderate tweaks add to Defender and the firewall instead:
  an exclusion for the `Riot Games` folder that holds VALORANT, and a firewall rule of Zeroframe's own, named
  `Zeroframe-…`, that blocks DiagTrack's outbound traffic. Windows' own rules and exclusions stay as they are.
- **Drivers.** Zeroframe installs only the drivers on its list (`Catalog/DriverUpdates.cs`) that fix a published
  security flaw, each entry naming the CVE and the vendor's security bulletin, for the one device each names: never
  storage, firmware, the TPM or the BIOS. Each comes from Windows Update, or, if Windows Update doesn't
  offer it, from the one Microsoft Update Catalog package the list pins: downloaded over https from Microsoft's
  Catalog host only, and installed with pnputil only once its size, SHA-256, Microsoft signature, files and driver
  version match the pin. `plan`, `setup` and `apply` list each install before it runs, and Zeroframe skips any update
  that asks to accept a licence. Nothing installs where a policy keeps drivers out of Windows Update or points it at a
  company server, whether Group Policy or an MDM such as Intune set it. The Update Catalog is used only on a PC that
  isn't enrolled in an MDM, isn't joined to Microsoft Entra ID or a domain and has no Windows Update for Business
  policies: there Windows Update offering nothing may be an administrator's choice. Before pnputil reads Zeroframe's
  copy of a driver or an Update Catalog package, Zeroframe checks each file against the SHA-256 it recorded when it
  made the copy, and holds the files so nothing can change them while pnputil reads. The AMD PSP security fix stays
  installed on undo. Undo still takes back a Realtek Ethernet driver an earlier version installed, with pnputil, never
  forced.
- **One change at a time.** A process holds an exclusive ownership file beside the database for its whole change,
  even during sleep or after the lease timestamp expires. After process death, Windows releases the handle and the
  remaining lease follows its normal expiry policy. In production, the file has a protected Administrators/SYSTEM-only
  ACL; unsafe existing files are refused, not repaired in place.

The guards live in [Guardrails.cs](src/Zeroframe.Core/Catalog/Guardrails.cs). The catalog validator and the engine
check every change against them, whatever a catalog entry or a profile file says.

## Using it

Zeroframe needs an administrator to change anything. In an admin terminal, in the folder with `zeroframe.exe`:

```powershell
.\zeroframe status    # admin rights, detected hardware, history
.\zeroframe plan      # what setup would change; works without admin
.\zeroframe setup     # restore point, then your selection and the scan's fixes
.\zeroframe checklist # settings detected on this PC and local network history
```

Or start `Zeroframe.App.exe`, which asks for admin. For a new PC, see [Fresh install](docs/fresh-install.md).

### Commands

`zeroframe help` prints:

```
Zeroframe: Windows 11 debloat and latency tuning. Every change can be undone.

Usage: zeroframe <command> [options]

  setup                   Apply your selection and the scan's fixes, after a restore point
    --include a,b         Add tweaks to your selection and save it
    --exclude a,b         Drop tweaks from your selection and save it
    --restart             Restart Windows after, when a change needs it
  plan                    Show what setup would change (works without admin)
    --profile <file>      What applying a profile file would change instead
  apply                   Like setup, but lists every single change
    --profile <file>      Apply a profile file and save it as your selection
    --dry-run             Only show the changes
  list                    All tweaks; * marks your selection
    --tier <tier>         safe, moderate or expert
    --category <name>     apps, telemetry, network, ...
  show <id>               One tweak: evidence, exact changes and live state
  operations              Every change tweaks and the undo history make, as JSON for scripts
  scan                    Find harmful or pointless tweaks left by other tools
    --fix <ids|all>       Fix what it found (can be undone)
  nvidia                  NVIDIA driver settings that affect games (works without admin)
    --nip <file>          Also save the changed profiles as an NVIDIA Profile Inspector file
    --yes                 Replace that file when it exists
  drivers                 Drivers and filters that didn't come with Windows, and interrupts
  valorant                Your VALORANT settings next to the competitive ones
    --account <id>        Another account than the last one signed in
  valorant capture        Save the settings files, then change settings in game...
  valorant diff           ...and see which keys changed
  checklist               Show settings that Zeroframe detected on this PC
    --html <file>         Also save it as a web page with the steps and sources
    --done a,b            Mark items you did by hand (--undone a,b unmarks them)
  select                  Show or change your saved selection
    --include a,b  --exclude a,b  --profiles debloat,competitive  --reset
  history                 Batches of changes Zeroframe made
  revert <batch>          Undo a batch (--tweak a,b also undoes dependent tweaks in the same batch)
  revert --all            Undo everything Zeroframe changed
  export-profile <file>   Save your selection to use on another PC
  status                  Admin rights, detected hardware and history
  host --stdio            Run the NDJSON RPC host over standard I/O

Another installed app is apps.package.<name>, with its name as Get-AppxPackage shows it.
--yes skips the question before changing anything. --no-restore-point skips the restore point.
--new-users (setup, plan, apply) also makes per-user registry changes for accounts created later.
Driver updates come from Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer them.
A security driver stays installed on undo.
setup, apply, scan --fix, checklist --done, select, history, revert and export-profile need an admin terminal.
```

History and the CLI confirm a fixed undo scope. A named batch, including a whole-batch undo, must still have the
confirmed journal extent. Undo everything confirms the complete active batch set, including unreadable batches;
it allows already-undone or missing batches to drop out, but refuses new batches, appended entries or batches that
became readable or unreadable since confirmation. Refresh and confirm again; nothing is restored under a stale
confirmation, and there is no automatic retry.

Review's Undo first loads the finished batch from History and shows its remaining changes, tweak titles and any
security driver that stays installed. Confirmation is unavailable while loading, for a missing, unreadable or
already-undone batch, after the finished run changes, or while changes are running. Cancel sends no undo request.

### Change diagnostics

The CLI and app write private, best-effort change diagnostics to
`%ProgramData%\Zeroframe\logs\changes.jsonl`. Only Administrators and SYSTEM can read or write these logs.
There is one current file and one previous file, `changes.jsonl.1`, each at most 1 MiB (1,048,576 bytes).
The writer opens storage only when there is an outcome to record; it has no per-user fallback.
Read-only commands, dry runs, refused or cancelled requests and no-work changes do not write change diagnostics.

Records describe terminal outcomes, not every operation. Messages are fixed safe text, with an optional numeric
error code: no raw exception text, setting values, snapshots, account names, SIDs, personal paths or tool output.
Batch IDs join related records, but can name an attempted batch that was never saved, such as a failed restore-point
attempt. Session records use the session ID as `runId`; each global undo has its own `runId` shared across its batches.

If logging fails, the CLI warns on stderr and the app writes the warning through its separate startup/debug `AppLog`:
“Change log unavailable; undo history is separate.” Logging failure does not stop apply or undo, change their results
or trigger rollback. An incomplete final line in either generation refuses further writes; it is not repaired or
truncated. Normal flushing and rotation are not power-fail atomic. Missing records do not prove nothing changed:
the SQLite journal and History, not these diagnostics, are the authoritative undo state.

## Development

### Requirements

- Windows 11 x64
- [.NET 10 SDK](https://dotnet.microsoft.com/download). `global.json` selects the latest installed stable 10.0 SDK, not .NET 11 or a preview.
- [Rust](https://www.rust-lang.org/tools/install) `1.99.1` (pinned in `rust-toolchain.toml`, with `clippy` and `rustfmt`).
  `scripts/tools.ps1` locates `cargo` and `rustc` and configures the local GNU linker automatically when MSVC build tools
  are not installed.

### Layout

| Path | What it is |
| --- | --- |
| `src/Zeroframe.Core` | The catalog (`Catalog/*.json`), the engine and its handlers, the undo journal, the scanner, the checklist and the game modules (`Games/`) |
| `src/Zeroframe.Host` | The RPC methods the desktop UI calls (`HostMethods*.cs`, `RpcDispatcher.cs`), the shared contract (`Contract.cs`), and `RustContract.cs`, which generates `crates/zeroframe-rpc/src/contract.rs` |
| `src/Zeroframe.Cli` | `zeroframe.exe`, including `HostStdioCommand.cs` (`zeroframe host --stdio`) |
| `crates/zeroframe-app` | The native Rust + Rune desktop app (`Zeroframe.App.exe`): `ShareCordBR`-style frameless chrome (`chrome.rs`), screens (`screens/`), pure-Rust COFF `.rsrc` embedding (`build.rs`, `coff_rsrc.rs`), Win32 platform integration (`platform.rs`), `--demo` and `--smoke` modes (`smoke.rs`), and headless UI tests (`tests/ui_headless.rs`) |
| `crates/zeroframe-rpc` | Multiplexed NDJSON JSON-RPC client (`client.rs`), trusted sibling `zeroframe.exe` spawner (`spawn.rs`), generated contract (`contract.rs`), and in-memory mock (`mock.rs`) |
| `crates/zeroframe-update` | Verified GitHub Releases updater (`winhttp.rs`, `cache.rs`, `archive.rs`, `swap.rs`, `semver.rs`) |
| `tests/Zeroframe.Core.Tests` | xUnit tests for `Zeroframe.Core`, `Zeroframe.Host` (including `RustContract` parity), and `Zeroframe.Cli` (including `HostStdioTests`) |
| `scripts` | `gates.ps1` (the checks CI runs), `land.ps1` (merge a checked branch), `publish.ps1`, `bench-publish.ps1` (read-only publish size and startup benchmark), `undo-check.ps1`, `agent-first-check.sh` (the agent-first check CI runs in Git Bash), and `tools.ps1`, which the others share |
| `docs` | [architecture.md](docs/architecture.md), a map of the code and how a change flows through it; [fresh-install.md](docs/fresh-install.md), fresh-PC walkthrough; [release-dependency-notices.md](docs/release-dependency-notices.md), release license and notice checklist |

Before changing a tweak, a handler or the guards, read
[the tweak-catalog skill](.agents/skills/tweak-catalog/SKILL.md): it has the entry schema, the evidence and tier rules,
the Vanguard rules and the undo rules. A game's support is a module: its code and data in
`src/Zeroframe.Core/Games/<Game>/` and one line in `GameModules.All`; the skill's Game modules section says what a module
holds and which game policy stays in core. [AGENTS.md](AGENTS.md) has the rules and the workflow for agents, and the
GitHub issues are the backlog: the pinned `roadmap` issue lists them all.

### Build and test

Run the local Rust and .NET gates, in CI's order, stopping at the first that fails:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
```

`-Ui` or `-Dotnet` runs one half, `-Configuration Debug` one build, `-Filter "FullyQualifiedName~Engine"` some of the
.NET tests, and `-LowPriority` everything at Idle CPU priority without build servers. A full run on a checkout with
nothing uncommitted records the commit's tree; `scripts\land.ps1 -Branch <branch> -MessageFile <file>` then merges
that branch into `main` only if its tree is the one recorded, pushes and rebuilds the Release app without starting or waiting for GitHub Actions.

The steps one at a time:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
dotnet build Zeroframe.slnx
dotnet test Zeroframe.slnx
```

Some .NET tests read this PC's drivers, devices, displays and NVIDIA profiles; none of them change anything. The Rust
workspace tests (`cargo test --workspace`) include headless Rune UI tests (`crates/zeroframe-app/tests/ui_headless.rs`),
pure-Rust COFF `.rsrc` resource tests (`coff_rsrc.rs`), stdio RPC framing and spawner tests (`zeroframe-rpc`), and
verified GitHub Releases updater tests (`zeroframe-update`), all running without modifying this PC.

`src/Zeroframe.Host/RustContract.cs` generates serde-compatible Rust types and method/event constants in
`crates/zeroframe-rpc/src/contract.rs` from `src/Zeroframe.Host/Contract.cs`. When you change a record in `Contract.cs`,
`HostTests` fails until the generated `contract.rs` matches. Regenerate it with:

```powershell
$env:ZEROFRAME_WRITE_CONTRACT = '1'; dotnet test Zeroframe.slnx; Remove-Item Env:ZEROFRAME_WRITE_CONTRACT
```

`crates/zeroframe-rpc/src/mock.rs` (`MockRpcClient`) provides fictional hardware and realistic catalog, scanner, history
and checklist fixtures so the desktop UI can be previewed (`--demo`) and tested headlessly without spawning
`zeroframe.exe` or touching the host PC.

### Run

- **Demo mode (fictional PC, no admin required).** Build the desktop app with `cargo build -p zeroframe-app` and run
  `target\debug\zeroframe-app.exe --demo`. It renders the full native desktop UI on `MockRpcClient::demo()` without
  spawning `zeroframe.exe` or reading this PC.
- **Debug against the live host.** Build both `dotnet build Zeroframe.slnx -c Debug` and `cargo build -p zeroframe-app`,
  then run `target\debug\zeroframe-app.exe`. A Debug build runs as you, without admin, so it refuses changes. When not
  elevated, `spawn_trusted_host` in `crates/zeroframe-rpc/src/spawn.rs` resolves the sibling `zeroframe.exe` with a
  Debug-only fallback to `src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe` and starts `zeroframe.exe host --stdio`.
- **Smoke verification.** Run `target\debug\zeroframe-app.exe --smoke` (with Debug `zeroframe.exe` built). It hydrates
  the UI, exercises the read-only RPC endpoints against `zeroframe.exe host --stdio`, cycles through the screens, and
  writes `smoke.log` next to `app.log` ending in `Result: 0 (passed)` or `Result: 1 (failed)`.
- **Release.** `scripts\publish.ps1` builds the Release desktop binary (`cargo build -p zeroframe-app --release`,
  embedding `manifests/app.manifest` with `requireAdministrator`, icon frames and `VS_VERSION_INFO` via pure-Rust COFF
  `.rsrc` in `build.rs` / `coff_rsrc.rs`) and stages it as `Zeroframe.App.exe` beside the self-contained `zeroframe.exe`.
  Release `Zeroframe.App.exe` asks for admin and resolves only the sibling `zeroframe.exe` in its own directory.
- **The command line**: `src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe`.

The separate startup/debug `AppLog` (`crates/zeroframe-app/src/platform.rs`) writes `app.log` in
`C:\ProgramData\Zeroframe\logs` when Zeroframe runs as administrator, and in `%LOCALAPPDATA%\Zeroframe\logs` otherwise.
This is not the private `changes.jsonl` diagnostic log.

### Publish

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish.ps1 -Zip publish\Zeroframe-win-x64.zip
```

`scripts\publish.ps1` builds both binaries for win-x64 into `publish\Zeroframe`: `Zeroframe.App.exe` (native Rust + Rune
desktop app, no WebView2 or `ui/` payload) and `zeroframe.exe` (self-contained .NET 10 single-file executable, with
`-p:EnableCompressionInSingleFile=true` by default; `-NoCompress` disables it). Passing `-Zip <path>` (for example,
`-Zip publish\Zeroframe-win-x64.zip`) also creates a portable ZIP archive matching the verified updater's asset format
(`crates/zeroframe-update/src/lib.rs`) and prints its size and SHA-256 digest.

It stages `LICENSE`, `THIRD_PARTY_NOTICES.md`, and third-party dependency notices automatically under `licenses\`
(`INVENTORY.txt` plus `.NET` and Rust dependency notices), failing closed on unmapped licenses. It validates the staged
payload and runs the read-only `zeroframe.exe status` in a staging folder before replacing the previous publish.
`-Output <folder>` selects a new or empty folder, or an earlier publish. A republish only replaces files listed in the
previous `.zeroframe-publish` manifest; it refuses a collision with an unlisted file. Close the app before republishing.
If an install move fails the script tries to restore the previous files and reports the backup location if restoration
also fails. After a forced termination, check for the sibling staging and lock files before retrying.
`-ExecutionPolicy Bypass` lasts only for that PowerShell process.

To benchmark packaging size and `zeroframe.exe` `status` / `plan` startup latency across compression and ReadyToRun
variants in an isolated temporary folder (making no system changes; builds still write `src\*\obj`, `bin` and `target`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-publish.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-publish.ps1 -IncludeReadyToRun
```

### Prepare a public Windows ZIP

Build from the exact public revision you intend to tag with
`scripts\publish.ps1 -Zip publish\Zeroframe-win-x64.zip`, using a new output folder. The
publisher stages Zeroframe's `LICENSE`, `THIRD_PARTY_NOTICES.md`, and `licenses\` (`INVENTORY.txt` and dependency
notices). Automated staging does not replace final
[release dependency inventory and notice checks](docs/release-dependency-notices.md): review `licenses/INVENTORY.txt`
and keep the applicable license and notice texts for the versions actually shipped with the release payload.

Extract the final ZIP to a new folder on a disposable Windows 11 x64 machine without a separate .NET installation.
Check the license and notice files in the extracted copy, run `zeroframe.exe status`, and open `Zeroframe.App.exe`
(no WebView2 Runtime is required). Treat this as a separate check from Apply → History → Undo. Do not publish an old
build, a republish folder containing personal files, or an archive that has not passed those release checks.

### Check the undo

`scripts\undo-check.ps1` reads the state that Zeroframe's changes touch, runs `zeroframe revert --all` (which says
what it undoes and asks first), reads it again and reports every difference with the tweaks behind it. Run it in an
admin terminal, on a PC where you mean to undo everything:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1
```

To compare with the PC as it was before Zeroframe, take a snapshot first and pass it back later:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1 -SnapshotOnly -OutDir C:\zeroframe-baseline
.\zeroframe setup
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1 -Baseline C:\zeroframe-baseline\snapshot.json
```

The report ends with the kinds of change the script can't read, such as device power, display rates, NVIDIA settings,
game files and the Default user's profile, so check those by hand.

### CI

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs `scripts\gates.ps1` (Rust and .NET checks) on `windows-latest`
only when explicitly started using **Actions → CI → Run workflow**. Pushes and pull requests do not start CI. These
gates are shared with local runs: they run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, `cargo build`, then the Debug and Release .NET builds with warnings as errors, and the .NET
tests. Each action it uses is pinned to a commit.

Before the gates, CI checks the repository out with real symlinks (`core.symlinks true` on the elevated runner) and runs
`scripts/agent-first-check.sh` in Git Bash: the agent-first check of `AGENTS.md`, the `.claude/skills` links into
`.agents/skills`, the verify skill and the pull-request template. A `FAIL` or `ERROR` line fails the job. On a checkout
without symlinks, such as Git for Windows without Developer Mode, the links are plain files and the check fails there.

After the gates, CI runs `scripts\publish.ps1 -Output "$env:RUNNER_TEMP\Zeroframe" -VerifyBundledRuntime -SkipUiBuild`
in Windows PowerShell (reusing the Release `target\release\zeroframe-app.exe` built during the UI gate). A publish
failure fails the job, including missing `Zeroframe.App.exe`, `zeroframe.exe` or notices, loose `Zeroframe*.dll` files,
or a failed read-only `zeroframe.exe status`. It also verifies that the published CLI uses its bundled CoreCLR. Its
elapsed time is recorded in the log and job summary. CI never runs `setup` or `apply` through the packaged app or CLI.

CI then runs the Debug desktop app's `--smoke` check against `zeroframe.exe host --stdio` (no WebView2 Runtime is
required), followed by launching the packaged Release `Zeroframe.App.exe` and verifying clean startup and bundled
CoreCLR host usage for the child `zeroframe.exe` process. Traces are not uploaded. This proves startup, RPC hydration,
and bundled runtime resolution; it is not a clean Windows 11 acceptance test or an Apply/History/Undo test.

Public releases are built and published by [.github/workflows/release.yml](.github/workflows/release.yml) when an
annotated `v*.*.*` tag matching `Cargo.toml` and `Directory.Build.props` is pushed on a commit reachable from `main`:
it runs the full Rust and .NET verification gates, builds and verifies `Zeroframe-win-x64.zip` via `scripts\publish.ps1`,
and publishes a verified GitHub Release with the archive's SHA-256 digest.
