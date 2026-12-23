---
name: verify
description: "Use when checking a change to Zeroframe end to end: build the CLI and native Rust + Rune desktop app, drive the CLI's read-only plan, checklist and NVIDIA commands plus its usage error, launch the desktop app in --demo mode, run its --smoke verification, and stop everything. Not for unit tests (run scripts\\gates.ps1), a release, or changing this PC."
metadata:
  updated: "2026-12-23"
---

# Verify Zeroframe

Zeroframe has two binaries: the CLI `zeroframe.exe` (which also serves `zeroframe host --stdio` over NDJSON JSON-RPC)
and the native Rust + Rune desktop app `zeroframe-app.exe` (staged as `Zeroframe.App.exe` in releases). These commands
build both and drive each surface the way a user does—including `--demo` mode on a made-up PC and `--smoke` against the
live `zeroframe.exe host --stdio`—without changing this PC.

## Rules

- Run nothing here while the user says they're playing VALORANT: these commands build, start programs and open a
  desktop window (`AGENTS.md`, Rules that never bend).
- Run every command from the repository root, in a shell that is not elevated. The scripts refuse to run elevated.
- Every program a script starts runs inside its own kill-on-close job (`.agents/skills/verify/scripts/JobLauncher.ps1`).
  Stopping the job ends every process in it (including the child `zeroframe.exe host --stdio` spawned by the desktop
  app) and waits until none is left; `job closed, process ended` means the whole tree ended, and each script fails when
  it did not. No script lists, opens or ends a process it did not start, and none reads a log before its job is closed.
- `--demo` runs `zeroframe-app.exe --demo` in-process against `MockRpcClient::demo()` (`crates/zeroframe-rpc/src/mock.rs`)
  with no dev server, no browser and no listening port. It never spawns `zeroframe.exe` or reads this PC.
- The scripts keep their logs and files in `zeroframe-verify` in this worktree's git folder (the `.git` folder, or the
  folder a worktree's `.git` file names) and remove each one they wrote. A file that the CLI saves goes in a folder of
  the run's own there, with the new file that the CLI writes first (`.zeroframe-<8 hexadecimal digits>.tmp`); V2 and V9
  also remove that new file when the job ended the CLI before the save, and then the folder.

## What to run for a change

| Changed | Run |
|---|---|
| `src/Zeroframe.Core`, `src/Zeroframe.Cli` | the CLI: P1, P2, B1, V1 to V3, V8, V9 |
| `crates/zeroframe-app`, `crates/zeroframe-rpc`, `crates/zeroframe-update` | the desktop app (`--demo` and `--smoke`): P1 to P3, B1, B2, V4, V6 |
| `src/Zeroframe.Host` | the host and desktop smoke: P1 to P3, B1, B2, V6 |
| `.agents/skills/verify/scripts` | every command, in order |
| docs, tests, skill text only | none |

## Commands

Run them in this order. Each expected result holds until a change breaks it.

| Id | Flow | Command or action | Expected result |
|---|---|---|---|
| P1 | Not elevated | `powershell -NoProfile -Command "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"` | `False` |
| P2 | .NET SDK | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 30 -- dotnet --version` | A `10.0.` version |
| P3 | Rust toolchain | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 30 -- cargo --version` | Cargo from the `rust-toolchain.toml` channel (`1.99.1`) |
| B1 | Debug .NET build | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 900 -- dotnet build Zeroframe.slnx -c Debug -nologo --disable-build-servers` | Exit 0 |
| B2 | Debug Rust app build | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 900 -- cargo build -p zeroframe-app` | Exit 0, `target/debug/zeroframe-app.exe` exists |
| V1 | CLI plan, read-only | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 300 -- src/Zeroframe.Cli/bin/Debug/net10.0-windows/zeroframe.exe plan` | Exit 0, `Scanning...` and `default (run as admin to use your saved selection)` |
| V2 | Checklist page | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/checklist-html.ps1` | `checklist html: ok`, exit 0 |
| V3 | CLI usage error | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 60 -- src/Zeroframe.Cli/bin/Debug/net10.0-windows/zeroframe.exe plan --bogus` | Exit 2, `Unknown option --bogus.` |
| V8 | NVIDIA report, read-only | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-report.ps1` | `nvidia report: ok`, exit 0 |
| V9 | NVIDIA Profile Inspector file | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-nip.ps1` | `nvidia nip: ok`, exit 0 |
| V4 | Desktop app demo mode | Launch `target/debug/zeroframe-app.exe --demo` (no dev server or browser); verify the preview banner, click each sidebar route (Overview, Optimize, Apps, Review, Checklist, History, Game session), then close the window | Native window opens on `MockRpcClient::demo()` without spawning `zeroframe.exe`, every route renders cleanly, and the process exits cleanly on close |
| V6 | Desktop app smoke | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/app-smoke.ps1` | `app smoke: passed`, exit 0, from a `smoke.log` of this run ending `Result: 0 (passed)`, and `job closed, process ended` |
| V7 | Launcher limit (should-fail probe) | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 3 -- powershell -NoProfile -Command "Start-Sleep 60"` | Exit 124, `run: timed out after 3 s`, `job closed, process ended` |

`run.ps1 -Seconds <s> -- <program> [arguments]` runs one program in a job for at most `<s>` seconds, or prints
`run: timed out after <s> s`; then it ends the job, which ends whatever the program left running, prints the last 64 KB
of its output and exits with the program's exit code, or 124 after a time-out. When the job's processes did not all
end, it prints `run: processes did not end` and exits 125, whatever the program's code. `<program>` is `dotnet`,
`cargo` or `rustc` (found as `scripts/tools.ps1` finds them, including local GNU linker setup when needed), a path, or
an .exe on PATH.

V8 and V9 pass also on a PC without an NVIDIA driver, and V9 passes when the CLI has nothing to save. On a PC with an
NVIDIA driver, `nvidia-report.ps1 -ExpectDriver` also needs the line that starts `NVIDIA driver ` and prints the heading
lines it found (`NVIDIA driver`, `Global profile`, each `Game`); `nvidia-nip.ps1 -ExpectProfile <name>` needs the file
and, in it, the profile with that name and at least one `ProfileSetting`.

## Failure signs

| Sign | Meaning | Next step |
|---|---|---|
| `<script>: refusing to run elevated` | The shell is elevated | Run it from a shell that is not elevated |
| `run: timed out after <s> s` on B1 or B2 | A restore or build hung or ran long | Read the output printed below that line, after `job closed, process ended` (the last 64 KB); run the command again with more seconds only when it was still making progress |
| V1 prints `This needs admin rights` | `plan` stopped reading only | `Plan` in `src/Zeroframe.Cli/Commands.Apply.cs` and `Session` in `src/Zeroframe.Cli/Session.cs`: an unelevated `plan` must use the default selection |
| `checklist html: no Debug CLI at <path>`, `nvidia report: no Debug CLI at <path>`, `nvidia nip: no Debug CLI at <path>` or `app smoke: no Debug app at <path>` | B1 or B2 did not run, or the Debug output path moved | Run B1 and B2; otherwise check `src/Zeroframe.Cli/bin/Debug` or `target/debug` and update the script |
| `nvidia report: no line starts "NVIDIA driver "; the CLI says: No NVIDIA driver answered on this PC.` with `-ExpectDriver` | NVAPI did not answer: the PC has no NVIDIA driver, or the driver did not load | Use `-ExpectDriver` only on a PC with an NVIDIA driver; else `IsAvailable` in `src/Zeroframe.Core/Platform/Windows/WindowsNvidiaProfiles.cs` |
| `checklist html: could not remove <path>`, `nvidia report: could not remove <path>` or `nvidia nip: could not remove <path>`, after `Couldn't remove <path>: <error>` | The flow did not remove the log, the file that it wrote, the new file that the CLI wrote first, or the run's folder: another program holds a file open without delete sharing (for example an editor, a virus scanner or the search indexer), or the account cannot delete it; `<error>` says which | Close the program that holds the file, remove the file through the Recycle Bin, and run the flow again; never end a process that this skill did not start |
| Another `nvidia report: ...` line, after the CLI's output | `zeroframe nvidia` failed, ran longer than 120 s, or printed no reading line or driver line | `Nvidia` and `NvidiaLines` in `src/Zeroframe.Cli/Commands.Inspect.cs` print these lines; the output above names the error |
| `nvidia nip: the CLI saved no file ...` with `-ExpectProfile <name>` | No profile has a user value, a user-added profile or program, or the file cannot hold the data of each one; the CLI's line follows `it says:` | Use `-ExpectProfile` only with a profile that holds a user value; the CLI's output above names each profile that it left out |
| Another `nvidia nip: ...` line, after the CLI's output | `zeroframe nvidia --nip <file>` failed, or the file is not the XML of a Profile Inspector export, or it does not hold the expected profile and its settings | `SaveNip` in `src/Zeroframe.Cli/Commands.Inspect.cs` and `NvidiaNip` in `src/Zeroframe.Core/Scan/NvidiaNip.cs` |
| `app smoke: ...` with `Result: 1 (failed)` in `smoke.log` | Initial hydration, a read-only RPC check or a route render failed | Inspect `smoke.log` and `app.log` next to it; check `run_smoke_check` in `crates/zeroframe-app/src/smoke.rs`, `run_smoke_driver` in `crates/zeroframe-app/src/lib.rs`, `spawn_trusted_host` in `crates/zeroframe-rpc/src/spawn.rs` and `HostStdioCommand` in `src/Zeroframe.Cli/HostStdioCommand.cs` |
| `smoke.log` ends `Result: running (still going, or killed before it ended)` | The smoke run crashed or timed out before finishing | Read `app.log` next to `smoke.log`; verify Debug `zeroframe.exe` was built by B1 and `zeroframe.exe host --stdio` starts cleanly |
| `CreateProcessW failed`, `UpdateProcThreadAttribute (job list) failed` or another `failed: Win32 error` | Windows refused to start the program inside the job | The message names the call and the error; nothing was left running |
| `job closed, but its processes did not all end within 5 s`, then `run: processes did not end` (exit 125) or the script's failure line | A process outlived its job | Report it with the command; do not end it by hand |
