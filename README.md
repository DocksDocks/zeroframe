# Zeroframe

An open-source Windows 11 optimizer for debloating and latency tuning. Preview changes before applying,
and use History to undo supported changes. VALORANT is the first optional game module.
Optional NVIDIA profiles appear on supported hardware; they change driver settings, not hardware clocks or voltage.
Zeroframe does not overclock or undervolt hardware.

Download the single portable `Zeroframe.exe` (Windows x64) from
[Releases](https://github.com/DocksDocks/zeroframe/releases) when available. No installer, ZIP archive, .NET runtime,
or WebView2 Runtime is required. Start `Zeroframe.exe` to open the native Rust + Rune desktop app, or pass a command
in a terminal to use the CLI. See [build and verification instructions](#development) to build from source.

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [MIT License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

Zeroframe removes preinstalled apps, ads and telemetry, and sets the Windows, network, GPU and game settings that
lower input latency. Each change comes from a catalog that names its sources, its tier and how it's undone. Zeroframe
also finds harmful or pointless tweaks other tools left behind, lists drivers and interrupts, compares a supported
game's settings with competitive ones, and shows checklist items only when it can read a supported setting on this PC.

The checklist does not assess whether driver packages are current or recommend router changes. Setup still checks the AMD security processor driver for its known security fix. The checklist reports past Windows port exhaustion events separately. These events do not count as tasks or prove a current connection problem.

Everything ships inside one native Rust + Rune executable, `Zeroframe.exe`: opening it directly launches the desktop
window backed by an in-process Rust engine, and invoking it with a verb (`Zeroframe.exe plan`, `Zeroframe.exe setup`,
and so on) runs the CLI on that same engine. Open **Settings → Third-party licenses** in the app or run
`Zeroframe.exe licenses` in a terminal to view the embedded MIT license and third-party notices.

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
- **Drivers.** Zeroframe installs only the drivers on its list (`crates/zeroframe-core/src/catalog/driver_updates.rs`) that fix a published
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

The guards live in [guardrails.rs](crates/zeroframe-core/src/catalog/guardrails.rs). The catalog validator and the engine
check every change against them, whatever a catalog entry or a profile file says.

## Using it

Zeroframe needs an administrator to change anything. In an admin terminal, in the folder with `Zeroframe.exe`:

```powershell
.\Zeroframe.exe status    # admin rights, detected hardware, history
.\Zeroframe.exe plan      # what setup would change; works without admin
.\Zeroframe.exe setup     # restore point, then your selection and the scan's fixes
.\Zeroframe.exe checklist # settings detected on this PC and local network history
.\Zeroframe.exe licenses  # embedded license and third-party notices
```

Or double-click `Zeroframe.exe` to open the desktop window (Release builds always embed `requireAdministrator` and ask
for admin on launch). In the desktop app, open **Settings → Third-party licenses** to read the embedded license and
third-party notices. For a new PC, see [Fresh install](docs/fresh-install.md).

### Commands

`Zeroframe.exe help` prints:

```
Zeroframe: Windows 11 debloat and latency tuning. Every change can be undone.

Usage: Zeroframe.exe <command> [options]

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
  version                 Print Zeroframe's version (--version, -V)
  licenses                Print third-party open-source license notices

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
- [Rust](https://www.rust-lang.org/tools/install) `1.99.1` (pinned in `rust-toolchain.toml`, with `clippy` and `rustfmt`).
  `scripts/tools.ps1` locates `cargo` and `rustc` and configures the local GNU linker automatically when MSVC build tools
  are not installed.

### Layout

| Path | What it is |
| --- | --- |
| `crates/zeroframe-core` | Pure-Rust (`#![forbid(unsafe_code)]`) catalog (`data/catalog/*.json`), checklist (`data/checklist/*.json`), game modules (`src/games/`, `data/games/<id>/`), engine & handlers, guardrails, scanner, SQLite journal/storage logic, drift & session support, and in-process `Backend` trait (`LiveBackend`, `MockBackend`, `EventHub`) |
| `crates/zeroframe-win` | Windows platform adapters (`WindowsPlatform`): Win32 registry/services/tasks/power/devices/displays/firewall/Defender/OneDrive/Appx, NVAPI DRS, Windows Update & Update Catalog verification, dynamic `System32\winsqlite3.dll` loader, admin-only ACLs, and integration/roundtrip/machine tests |
| `crates/zeroframe-cli` | Pure-Rust (`#![forbid(unsafe_code)]`) command-line parser, verb handlers (`setup`, `plan`, `apply`, `scan`, `nvidia`, `drivers`, `checklist`, `history`, `revert`, `licenses`, etc.), printable output rules, and atomic file saves |
| `crates/zeroframe-update` | Verified GitHub Releases single-exe (`Zeroframe.exe`) updater (`winhttp.rs`, `cache.rs`, `secure_dir.rs`, `swap.rs`, `semver.rs`) |
| `crates/zeroframe-app` | Single portable `Zeroframe.exe` entry point (`main.rs` dispatches GUI vs CLI and attaches parent console for CLI verbs) and native Rust + Rune desktop app: `ShareCordBR`-style frameless chrome (`chrome.rs`, embedding `LICENSE`, `THIRD_PARTY_NOTICES.md`, and `assets/licenses/RUST_NOTICES.txt`), screens (`screens/`), pure-Rust COFF `.rsrc` embedding (`build.rs`, `coff_rsrc.rs`), Win32 platform integration (`platform.rs`), `--demo` and `--smoke` modes (`smoke.rs`), and headless UI tests (`tests/ui_headless.rs`) |
| `assets` | Application icon (`assets/zeroframe.ico`) and consolidated Rust crate notices (`assets/licenses/RUST_NOTICES.txt`) embedded into `Zeroframe.exe` |
| `scripts` | `gates.ps1` (the checks CI runs), `land.ps1` (merge a checked branch), `publish.ps1`, `update-rust-notices.ps1` (generate/check `assets/licenses/RUST_NOTICES.txt`), `bench-publish.ps1` (read-only publish size and startup benchmark), `undo-check.ps1`, `agent-first-check.sh` (the agent-first check CI runs in Git Bash), and `tools.ps1`, which the others share |
| `docs` | [architecture.md](docs/architecture.md), a map of the code and how a change flows through it; [fresh-install.md](docs/fresh-install.md), fresh-PC walkthrough; [release-dependency-notices.md](docs/release-dependency-notices.md), release license and notice checklist |

Before changing a tweak, a handler or the guards, read
[the tweak-catalog skill](.agents/skills/tweak-catalog/SKILL.md): it has the entry schema, the evidence and tier rules,
the Vanguard rules and the undo rules. A game's support is a module: its code in `crates/zeroframe-core/src/games/`, its
embedded data in `crates/zeroframe-core/data/games/<id>/`, and one line in `GameModules::all`; the skill's Game modules
section says what a module holds and which game policy stays in core. [AGENTS.md](AGENTS.md) has the rules and the
workflow for agents, and the GitHub issues are the backlog: the pinned `roadmap` issue lists them all.

### Build and test

Run the local Rust gates, in CI's order, stopping at the first that fails:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
```

`-Configuration Debug` runs one build configuration, `-Package zeroframe-core` / `-Filter engine` narrow the test run,
and `-LowPriority` runs at Idle CPU priority. A full run on a checkout with nothing uncommitted records the commit's
tree; `scripts\land.ps1 -Branch <branch> -MessageFile <file>` then merges that branch into `main` only if its tree is
the one recorded, pushes and rebuilds the Release `Zeroframe.exe` without starting or waiting for GitHub Actions.

The steps one at a time:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1 -Check
cargo test --locked --workspace
cargo build --locked -p zeroframe-app --bin Zeroframe
cargo build --locked --release -p zeroframe-app --bin Zeroframe
```

Some tests in `zeroframe-win` read this PC's drivers, devices, displays and NVIDIA profiles; none of them change
anything. The workspace tests (`cargo test --locked --workspace`) include whole-catalog Apply → SQLite reload → Revert
round-trips (`crates/zeroframe-win/tests/engine_roundtrip.rs`), repository security and skill-link invariants
(`crates/zeroframe-win/tests/repo_invariants.rs`), CLI tests (`crates/zeroframe-cli/tests/cli_tests.rs`), verified
GitHub Releases updater tests (`zeroframe-update`), COFF `.rsrc` resource tests (`coff_rsrc.rs`), and headless Rune UI
tests (`crates/zeroframe-app/tests/ui_headless.rs`), all running without modifying this PC.

`assets/licenses/RUST_NOTICES.txt` is embedded directly into `Zeroframe.exe` and verified by
`scripts\update-rust-notices.ps1 -Check`. Whenever you add, remove or update a runtime crate in `Cargo.lock`, regenerate
it with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1
```

`crates/zeroframe-core/src/api/mock.rs` (`MockBackend`) provides fictional hardware and realistic catalog, scanner,
history and checklist fixtures so the desktop UI can be previewed (`--demo`) and tested headlessly without touching the
host PC.

### Run

- **Demo mode (fictional PC, no admin required).** Build the Debug binary with
  `cargo build -p zeroframe-app --bin Zeroframe` and run `target\debug\Zeroframe.exe --demo`. It renders the full native
  desktop UI on `MockBackend::demo()` in-process without reading or changing this PC.
- **Debug live UI.** Run `target\debug\Zeroframe.exe`. A Debug build embeds `manifests/app.debug.manifest` (`asInvoker`)
  and runs without admin, so it reads live hardware and catalog state while refusing changes.
- **Smoke verification.** Run `target\debug\Zeroframe.exe --smoke`. It hydrates the UI against the in-process
  `LiveBackend`, exercises the read-only endpoints, cycles through the screens, and writes `smoke.log` next to `app.log`
  ending in `Result: 0 (passed)` or `Result: 1 (failed)`.
- **Release.** `scripts\publish.ps1` builds the Release `Zeroframe.exe`
  (`cargo build --locked --release -p zeroframe-app --bin Zeroframe`, embedding `manifests/app.manifest` with
  `requireAdministrator`, icon frames and `VS_VERSION_INFO` via pure-Rust COFF `.rsrc` in `build.rs` / `coff_rsrc.rs`,
  plus `LICENSE`, `THIRD_PARTY_NOTICES.md` and `assets/licenses/RUST_NOTICES.txt`) and stages it at
  `publish\Zeroframe\Zeroframe.exe`.
- **The command line:** `target\debug\Zeroframe.exe <command>` (or `publish\Zeroframe\Zeroframe.exe <command>`). Release
  builds use the Windows GUI subsystem and attach to the parent console when invoked with a CLI verb, preserving
  redirected stdout/stderr handles.

The separate startup/debug `AppLog` (`crates/zeroframe-app/src/platform.rs`) writes `app.log` in
`C:\ProgramData\Zeroframe\logs` when Zeroframe runs as administrator, and in `%LOCALAPPDATA%\Zeroframe\logs` otherwise.
This is not the private `changes.jsonl` diagnostic log.

### Publish

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish.ps1
```

`scripts\publish.ps1` runs `scripts\update-rust-notices.ps1 -Check`, builds the single portable win-x64 Release binary
`Zeroframe.exe` (no ZIP archive, no .NET runtime, no WebView2 or loose DLL payload; notices are embedded inside the
executable), validates the staged binary with read-only `Zeroframe.exe status` and `Zeroframe.exe licenses`, and moves
it into `publish\Zeroframe\Zeroframe.exe` with its size and SHA-256 digest.

`-Output <folder>` selects a new or empty folder, or an earlier publish. A republish only replaces files listed in the
previous `.zeroframe-publish` manifest; it refuses a collision with an unlisted file. Close Zeroframe before
republishing. If an install move fails the script tries to restore the previous file and reports the backup location if
restoration also fails. After a forced termination, check for the sibling staging and lock files before retrying.
`-ExecutionPolicy Bypass` lasts only for that PowerShell process.

To benchmark Release binary size and `Zeroframe.exe status` / `plan` startup latency in an isolated temporary folder
(making no system changes; builds still write `target`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-publish.ps1
```

### Prepare a public Windows release

Build from the exact public revision you intend to tag with `scripts\publish.ps1`, using a new output folder. Because
Zeroframe ships as a single portable `Zeroframe.exe` with its notices embedded, run
`scripts\update-rust-notices.ps1 -Check` and follow the
[release dependency inventory and notice checks](docs/release-dependency-notices.md) to verify `Cargo.lock`,
`THIRD_PARTY_NOTICES.md`, and `assets/licenses/RUST_NOTICES.txt`.

Copy the final `Zeroframe.exe` to a new folder on a disposable Windows 11 x64 machine. Run `Zeroframe.exe status` and
`Zeroframe.exe licenses`, then open `Zeroframe.exe` to verify the desktop UI and **Settings → Third-party licenses** (no
.NET installation or WebView2 Runtime is required). Treat this as a separate check from Apply → History → Undo. Do not
publish an old build, a republish folder containing personal files, or an executable that has not passed those release
checks.

### Check the undo

`scripts\undo-check.ps1` reads the state that Zeroframe's changes touch, runs `Zeroframe.exe revert --all` (which says
what it undoes and asks first), reads it again and reports every difference with the tweaks behind it. Run it in an
admin terminal, on a PC where you mean to undo everything:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1
```

To compare with the PC as it was before Zeroframe, take a snapshot first and pass it back later:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1 -SnapshotOnly -OutDir C:\zeroframe-baseline
.\Zeroframe.exe setup
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\undo-check.ps1 -Baseline C:\zeroframe-baseline\snapshot.json
```

The report ends with the kinds of change the script can't read, such as device power, display rates, NVIDIA settings,
game files and the Default user's profile, so check those by hand.

### CI

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs on `windows-latest` only when explicitly started using
**Actions → CI → Run workflow**. Pushes and pull requests do not start CI. Each action it uses is pinned to a commit.

1. **Build, gates, and smoke (`build` job):** checks the repository out with real symlinks (`core.symlinks true` on the
   elevated runner), runs `scripts/agent-first-check.sh` in Git Bash (the agent-first check of `AGENTS.md`, the
   `.claude/skills` links into `.agents/skills`, the verify skill and the pull-request template; a `FAIL` or `ERROR`
   line fails the job), then runs `scripts\gates.ps1` with `ZEROFRAME_MACHINE_TESTS=1` (`cargo fmt --all -- --check`,
   `cargo clippy --locked --workspace --all-targets -- -D warnings`, `scripts\update-rust-notices.ps1 -Check`,
   `cargo test --locked --workspace`, and Debug + Release `Zeroframe.exe` builds). Next it publishes the single portable
   `Zeroframe.exe` via `scripts\publish.ps1` (verifying read-only `status` and `licenses`), runs Debug
   `Zeroframe.exe --smoke`, and launches the published Release `Zeroframe.exe` to verify clean startup and shutdown.
2. **Throwaway-VM Apply & Undo (`vm-apply-undo` job):** runs on a separate disposable `windows-latest` runner to
   exercise real elevated Apply → History → Undo end-to-end against Windows itself (taking a baseline snapshot, applying
   tweaks with `Zeroframe.exe`, verifying History, reverting, and checking the post-undo diff), isolated from the main
   build job so live OS mutations never leak into unit or packaging checks.

Public releases are built and published by [.github/workflows/release.yml](.github/workflows/release.yml) when an
annotated `v*.*.*` tag matching `Cargo.toml` is pushed on a commit reachable from `main`: it runs the full pure-Rust
verification gates (including `scripts\update-rust-notices.ps1 -Check`), builds and verifies the single portable
`Zeroframe.exe` via `scripts\publish.ps1`, and publishes a verified GitHub Release with the executable's SHA-256 digest.
