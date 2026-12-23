# Zeroframe

An open-source Windows 11 optimizer for debloating and latency tuning. Preview changes before applying,
and use History to undo supported changes. VALORANT is the first optional game module.
Optional NVIDIA profiles appear on supported hardware; they change driver settings, not hardware clocks or voltage.
Zeroframe does not overclock or undervolt hardware.

Use the Windows x64 ZIP from [Releases](https://github.com/DocksDocks/zeroframe/releases) when available.
Extract the entire ZIP, then start `Zeroframe.App.exe`. The desktop app uses the machine-wide Microsoft Edge
WebView2 Runtime. See [build and verification instructions](#development) to build from source.

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [MIT License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

Zeroframe removes preinstalled apps, ads and telemetry, and sets the Windows, network, GPU and game settings that
lower input latency. Each change comes from a catalog that names its sources, its tier and how it's undone. Zeroframe
also finds harmful or pointless tweaks other tools left behind, lists drivers and interrupts, compares a supported
game's settings with competitive ones, and shows checklist items only when it can read a supported setting on this PC.

The checklist does not assess whether driver packages are current or recommend router changes. Setup still checks the AMD security processor driver for its known security fix. The checklist reports past Windows port exhaustion events separately. These events do not count as tasks or prove a current connection problem.

It comes as a window, `Zeroframe.App.exe` (WPF around a React UI in WebView2), and a command line, `zeroframe.exe`.
Both run the same engine.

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
- [Bun](https://bun.com/docs/installation) 1.5.0 (the version in `ui/.bun-version`), for the UI: it installs the
  packages, runs the checks and the build, and serves the dev server
- The WebView2 Runtime, for the window (it comes with Windows 11)

### Layout

| Path | What it is |
| --- | --- |
| `src/Zeroframe.Core` | The catalog (`Catalog/*.json`), the engine and its handlers, the undo journal, the scanner, the checklist and the game modules (`Games/`) |
| `src/Zeroframe.Host` | The methods the UI calls, and the contract `ui/src/bridge/contract.ts` is generated from |
| `src/Zeroframe.App` | The WPF window that hosts the UI in WebView2 |
| `src/Zeroframe.Cli` | `zeroframe.exe` |
| `ui` | The React UI (Vite, Tailwind, shadcn/ui on Base UI) |
| `tests/Zeroframe.Core.Tests` | xUnit tests for all of the above |
| `ui/test` | Vitest tests of the UI's labels, checklist counts and WebView2 bridge |
| `scripts` | `gates.ps1` (the checks CI runs), `land.ps1` (merge a checked branch), `publish.ps1`, `bench-publish.ps1` (read-only publish size and startup benchmark), `undo-check.ps1`, `agent-first-check.sh` (the agent-first check CI runs in Git Bash), and `tools.ps1`, which the others share |
| `docs` | [architecture.md](docs/architecture.md), a map of the code and how a change flows through it; [fresh-install.md](docs/fresh-install.md), fresh-PC walkthrough; [release-dependency-notices.md](docs/release-dependency-notices.md), release license and notice checklist |

Before changing a tweak, a handler or the guards, read
[the tweak-catalog skill](.agents/skills/tweak-catalog/SKILL.md): it has the entry schema, the evidence and tier rules,
the Vanguard rules and the undo rules. A game's support is a module: its code and data in
`src/Zeroframe.Core/Games/<Game>/` and one line in `GameModules.All`; the skill's Game modules section says what a module
holds and which game policy stays in core. [AGENTS.md](AGENTS.md) has the rules and the workflow for agents, and the
GitHub issues are the backlog: the pinned `roadmap` issue lists them all.

### Build and test

Run the local UI and .NET gates, in CI's order, stopping at the first that fails:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
```

`-Ui` or `-Dotnet` runs one half, `-Configuration Debug` one build, `-Filter "FullyQualifiedName~Engine"` some of the
.NET tests, and `-LowPriority` everything at Idle CPU priority without build servers. A full run on a checkout with
nothing uncommitted records the commit's tree; `scripts\land.ps1 -Branch <branch> -MessageFile <file>` then merges
that branch into `main` only if its tree is the one recorded, pushes and rebuilds the Release app without starting or waiting for GitHub Actions.

The steps one at a time:

```powershell
bun install --cwd ui --frozen-lockfile --ignore-scripts
dotnet build Zeroframe.slnx
dotnet test Zeroframe.slnx
```

`bun install` takes the versions in `ui/bun.lock` and runs no package's install scripts. Some tests read this PC's
drivers, devices, displays and NVIDIA profiles; none of them change anything. The UI has its own checks:

```powershell
bun --cwd ui check --no-script
bun run --cwd ui typecheck:effect
bun run --cwd ui lint
bun --cwd ui fmt --no-script --check
bun run --cwd ui test
bun run --cwd ui build
```

The scripts in `ui/package.json` run Vite, oxlint and Vitest on Bun, not Node (`bun --bun`). Put `--cwd` after `run`:
`bun --cwd ui run build` only lists the scripts and builds nothing.

The app, tooling and test TypeScript projects share the strict flags in `ui/tsconfig.base.json`, including
`noUncheckedIndexedAccess`, `exactOptionalPropertyTypes` and `noImplicitOverride`, with library types checked too.

`src/Zeroframe.Host/TypeScriptContract.cs` generates Effect 4.2.1 schemas in `ui/src/bridge/contract.ts` from the C#
contract. TypeScript types derive from those schemas (`typeof X.Type`), including the RPC and event maps; there is no
separate type emitter. The WebView bridge imports runtime schemas; other production consumers import only types.

UI parameters and props accept read-only contract arrays. Derive fields forwarded to RPCs from the contract's indexed
types, and keep mutable types local to state the mock owns; don't cast away `readonly` or copy arrays to satisfy a
signature.

The generated Effect schemas validate incoming host replies and events in the WebView bridge. Outgoing parameters
remain host-validated (`invalidParams`). An invalid completion event refreshes History instead of leaving the UI
waiting indefinitely. Debug `--smoke` waits for the page to acknowledge processing each reply, reports contract-decode
console errors in `smoke.log` and fails the run on decode errors or missing acknowledgements.

When you change a record in `src/Zeroframe.Host/Contract.cs`, a test fails until the generated `contract.ts` matches.
Write it again with:

```powershell
$env:ZEROFRAME_WRITE_CONTRACT = '1'; dotnet test Zeroframe.slnx; Remove-Item Env:ZEROFRAME_WRITE_CONTRACT
```

Catalog metadata for the browser preview is generated from `TweakCatalog.LoadEmbedded()`, without reading this PC.
After a catalog change, regenerate `ui/src/bridge/catalog-fixtures.generated.ts` with:

```powershell
$env:ZEROFRAME_WRITE_FIXTURES = '1'
try { dotnet test tests/Zeroframe.Core.Tests/Zeroframe.Core.Tests.csproj --filter "FullyQualifiedName~CatalogFixtureTests" }
finally { Remove-Item Env:ZEROFRAME_WRITE_FIXTURES }
```

`CatalogFixtureTests` checks every metadata field, setup choice and removal suggestion against the catalog. The
preview's states and current values stay hand-written in `ui/src/bridge/fixtures.ts`: use fictional hardware and
example.com links, and supply changes for every catalog ID exactly once. UI tests check that coverage and decode the
joined fixtures; do not copy values from the PC running the tests. For an embedded-browser fixture preview, start the
dev server and open `http://localhost:5173/?mock=1`: this development-only flag bypasses its `chrome.webview` host.
Production ignores the flag; without it, the desktop dev server still uses Zeroframe's host, and ordinary browsers use
fixtures.

### Run

- **Debug with the dev server**, for UI work. Start `bun run --cwd ui dev` (port 5173), then
  `src\Zeroframe.App\bin\Debug\net10.0-windows\win-x64\Zeroframe.App.exe`. A Debug build runs as you, without
  admin, so it refuses changes. Started as administrator, it refuses the dev server: any program on the PC could
  serve that port.
- **Debug with the built UI.** Run `bun run --cwd ui build`, then start the Debug exe with `--dist`. It loads
  `ui\dist` the way Release does, and works as administrator too. `--smoke` loads every page for a few seconds and
  writes `smoke.log` next to the app log, which lists the protected apps of each Apps reply the page processed.
- **Release.** Build the UI first: `dotnet build Zeroframe.slnx -c Release` stops when `ui\dist` is missing. The
  Release exe loads the UI from the `ui` folder next to it and asks for admin.
- **The command line**: `src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe`.

The separate startup/debug `AppLog` writes `app.log` in `C:\ProgramData\Zeroframe\logs` when Zeroframe runs as
administrator, and in `%LOCALAPPDATA%\Zeroframe\logs` otherwise. This is not the private `changes.jsonl` diagnostic log.

### Publish

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish.ps1
```

It builds the UI and publishes both exes, self-contained for win-x64, into `publish\Zeroframe`: a folder that runs on
a PC without .NET. It passes `-p:EnableCompressionInSingleFile=true` by default to compress embedded assemblies inside
the single-file executables (`-NoCompress` disables it). It also stages third-party dependency notices automatically
under `licenses\` (`INVENTORY.txt`, `dotnet\`, and `ui\`) from the restored `obj\project.assets.json` files and
`ui\node_modules`, failing closed on unmapped licenses or unrecognized bundled fonts. It builds and runs the read-only
`zeroframe.exe status` in a staging folder before replacing the previous publish. `-Output <folder>` selects a new or
empty folder, or an earlier publish. A republish only replaces files listed in the previous `.zeroframe-publish`
manifest; it refuses a collision with an unlisted file. Close the app before republishing. If an install move fails the
script tries to restore the previous files and reports the backup location if restoration also fails. After a forced
termination, check for the sibling staging and lock files before retrying. `-ExecutionPolicy Bypass` lasts only for that
PowerShell process.

Single-file compression is enabled by default based on `scripts\bench-publish.ps1` measurements (halving extracted disk
footprint for ~50–70 ms of median CLI startup):

| Variant | Publish (s) | App (MB) | CLI (MB) | Folder (MB) | ZIP (MB) | `status` cold / med / p95 (ms) | `plan` first / med / p95 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Baseline (`-NoCompress`) | 13.4 | 129.45 | 74.29 | 213.30 | 90.11 | 489.8 / 421.8 / 426.1 | 5,486.8 / 4,708.5 / 4,745.3 |
| Compressed (default) | 10.0 | 59.83 | 37.26 | 106.66 (-50.0%) | 90.64 (+0.53 MB) | 510.8 / 473.0 / 478.8 (+51.2 ms med) | 4,932.0 / 4,779.2 / 4,787.4 (+70.7 ms med) |

To re-run that comparison locally (reusing an existing `ui\dist\index.html`, making no system changes; `dotnet publish`
still writes `src\*\obj` and `bin`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-publish.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-publish.ps1 -IncludeReadyToRun
```

`bench-publish.ps1` publishes into a fresh temporary folder that it cleans up on exit, verifies the bundled CoreCLR host
trace and notices for each variant, and prints a markdown summary table. `-IncludeReadyToRun` adds non-composite
ReadyToRun (`PublishReadyToRun=true`, `PublishReadyToRunComposite=false`) variants.

### Prepare a public Windows ZIP

Build from the exact public revision you intend to tag, using a new output folder. The publisher stages Zeroframe's
`LICENSE`, `THIRD_PARTY_NOTICES.md`, and `licenses\` (`INVENTORY.txt`, `dotnet\`, and `ui\`), and the UI build emits
`ui/THIRD_PARTY_LICENSES.md` (verified to retain Lucide/Feather attribution). Automated staging does not replace final
[release dependency inventory and notice checks](docs/release-dependency-notices.md): review `licenses/INVENTORY.txt`
and keep the applicable license and notice texts for the versions actually shipped with the release payload.

Extract the final ZIP to a new folder on a disposable Windows 11 x64 machine without a separate .NET installation.
Check the license and notice files in the extracted copy, run `zeroframe.exe status`, and open `Zeroframe.App.exe` with
machine-wide Evergreen WebView2 installed. Treat this as a separate check from Apply → History → Undo. Do not publish
an old build, a republish folder containing personal files, or an archive that has not passed those release checks.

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

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs `scripts\gates.ps1 -Ui` and then `-Dotnet` on
`windows-latest` only when explicitly started using **Actions → CI → Run workflow**. Pushes and pull requests do not
start CI. These gates are shared with local runs: they install
the UI's packages with Bun from `ui/bun.lock`, run the UI's typecheck, scoped Effect diagnostics, lint, format check, tests and build, then the Debug
and Release builds with warnings as errors, then the .NET tests. Each action it uses is pinned to a commit.

Before the gates, CI checks the repository out with real symlinks (`core.symlinks true` on the elevated runner) and runs
`scripts/agent-first-check.sh` in Git Bash: the agent-first check of `AGENTS.md`, the `.claude/skills` links into
`.agents/skills`, the verify skill and the pull-request template. A `FAIL` or `ERROR` line fails the job. On a checkout
without symlinks, such as Git for Windows without Developer Mode, the links are plain files and the check fails there.

After the gates, CI runs `scripts\publish.ps1 -Output "$env:RUNNER_TEMP\Zeroframe" -VerifyBundledRuntime -SkipUiBuild` in Windows
PowerShell. A publish failure fails the job, including missing exes, `WebView2Loader.dll` or `ui\index.html`, loose
`Zeroframe*.dll` files, or a failed read-only `zeroframe.exe status`. With `-SkipUiBuild`, it reuses the `ui\dist`
folder the UI checks built above. It also verifies that the published CLI uses its bundled CoreCLR. Its elapsed time
is recorded in the log and job summary. CI never runs `setup` or `apply` through the packaged app or CLI.

CI then attempts the Debug app's `--smoke --dist` only when it detects an installed Evergreen WebView2 Runtime and an
interactive desktop session. [Edge Stable is not a WebView2 Runtime](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution#detect-if-a-webview2-runtime-is-already-installed):
CI checks the Runtime's registry `pv` version, not the browser's presence. Elevated runners require a machine-wide
Runtime, matching the app's safety check. Missing prerequisites are reported as **Debug UI smoke NOT RUN** in the log
and job summary; nothing is downloaded or installed. A green run with that notice does not establish UI smoke coverage.
When smoke runs, a timeout, nonzero exit or missing passing `smoke.log` fails the job; app and smoke logs are printed,
not uploaded. Publishing itself does not require the Runtime or a desktop.

A second check launches the actual packaged Release GUI, waits for its bundled UI to render, and closes it normally.
It runs only when the runner is already elevated, has an interactive desktop, and has machine-wide Evergreen WebView2.
For both Release executables, only the launched process gets empty .NET roots; the host trace must show the bundled
CoreCLR. Traces are not uploaded. This proves which runtime the hosted executables used; it is not a clean Windows 11
acceptance test or an Apply/History/Undo test. Public release ZIPs are built locally and uploaded to GitHub Releases manually.
