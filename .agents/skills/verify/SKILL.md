---
name: verify
description: "Use when checking a change to Zeroframe end to end: build it, drive the CLI's read-only plan and checklist page and its usage error, open the browser preview on demo data and click every page, run the desktop app's smoke run, and stop everything. Not for unit tests (run scripts\\gates.ps1), a release, or changing this PC."
metadata:
  updated: "2026-12-06"
---

# Verify Zeroframe

Zeroframe has three surfaces: the CLI `zeroframe.exe`, the React UI in a browser preview on a made-up PC, and the
desktop app that hosts the UI in WebView2. These commands build them and drive each one the way a user does, without
changing this PC.

## Rules

- Run nothing here while the user says they're playing VALORANT: these commands build, start programs and open a
  window and a browser page (`AGENTS.md`, Rules that never bend).
- Run every command from the repository root, in a shell that is not elevated. The scripts refuse to run elevated.
- Every program a script starts runs inside its own kill-on-close job (`.agents/skills/verify/scripts/JobLauncher.ps1`).
  Stopping the job ends every process in it and waits until none is left; `job closed, process ended` means the whole
  tree ended, and each script fails when it did not. No script lists, opens or ends a process it did not start, and
  none reads a log before its job is closed.
- The preview listens on 127.0.0.1 only (`--host 127.0.0.1`, Vite's `server.host`) and under a base path of its own,
  `/verify-<id>/` with a new id for each launch (`--base`). U1 is ready only when that URL serves a page that loads
  `/verify-<id>/@vite/client`, which no other server serves, and V4 and V5 open the URL U1 printed.
- The scripts keep their logs and files in `zeroframe-verify` in this worktree's git folder (the `.git` folder, or the
  folder a worktree's `.git` file names) and remove each one they wrote. A file that the CLI saves goes in a folder of
  the run's own there, with the new file that the CLI writes first (`.zeroframe-<8 hexadecimal digits>.tmp`); V2 and V9
  also remove that new file when the job ended the CLI before the save, and then the folder. B2 leaves `ui/dist`, which
  git ignores.
- U1 runs until U3 stops it: start it as a background command of the harness (omp: an `async` bash call or a service;
  Claude Code: a background Bash command), never in the foreground. After U1 started, U3 is the stop, also when a
  later command fails.

## What to run for a change

| Changed | Run |
|---|---|
| `src/Zeroframe.Core`, `src/Zeroframe.Cli` | the CLI: P1, P2, B1, V1 to V3, V8, V9 |
| `ui` | the preview and the smoke: P1 to P4, B1, B2, U1, V4, V5, U3, V6 |
| `src/Zeroframe.Host`, `src/Zeroframe.App` | the smoke: P1 to P4, B1, B2, V6 |
| `.agents/skills/verify/scripts` | every command, in order |
| docs, tests, skill text only | none |

## Commands

Run them in this order. Each expected result holds until a change breaks it.

| Id | Flow | Command or action | Expected result |
|---|---|---|---|
| P1 | Not elevated | `powershell -NoProfile -Command "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"` | `False` |
| P2 | .NET SDK | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 30 -- dotnet --version` | A `10.0.` version |
| P3 | Bun | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 30 -- bun --version` | The version in `ui/.bun-version` |
| P4 | UI packages | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 300 -- bun install --cwd ui --frozen-lockfile --ignore-scripts` | Exit 0 |
| B1 | Debug build | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 900 -- dotnet build Zeroframe.slnx -c Debug -nologo --disable-build-servers` | Exit 0 |
| B2 | Built UI for `--dist` | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 600 -- bun run --cwd ui build` | Exit 0, `ui/dist/index.html` exists |
| V1 | CLI plan, read-only | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 300 -- src/Zeroframe.Cli/bin/Debug/net10.0-windows/zeroframe.exe plan` | Exit 0, `Scanning...` and `default (run as admin to use your saved selection)` |
| V2 | Checklist page | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/checklist-html.ps1` | `checklist html: ok`, exit 0 |
| V3 | CLI usage error | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 60 -- src/Zeroframe.Cli/bin/Debug/net10.0-windows/zeroframe.exe plan --bogus` | Exit 2, `Unknown option --bogus.` |
| V8 | NVIDIA report, read-only | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-report.ps1` | `nvidia report: ok`, exit 0 |
| V9 | NVIDIA Profile Inspector file | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-nip.ps1` | `nvidia nip: ok`, exit 0 |
| U1 | Start the preview | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/ui-preview.ps1` as a background command; it supervises the server until U3 | `ui preview: ready http://127.0.0.1:5173/verify-<id>/?mock=1` |
| V4 | Demo data page | open the URL U1 printed with the harness browser tool; read the page text and the console messages | `Demo data.` and `This browser preview shows a made-up PC.`, no console error |
| V5 | Every page | click each link in the sidebar, reading the console after each | Each page renders, no console error |
| U3 | Stop the preview | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/ui-preview.ps1 -Stop`, which waits up to 15 s for the supervisor's acknowledgement, then `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/ui-preview.ps1 -Check` | `ui preview: stop sent`, then `ui preview: the supervisor closed its job` and exit 0; U1 ends with `ui preview: stopped`; `ui preview: port 5173 closed` |
| V6 | Desktop app smoke | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/app-smoke.ps1` | `app smoke: passed`, exit 0, from a smoke.log of this run ending `Result: 0 (passed)`, and `job closed, process ended` |
| V7 | Launcher limit (should-fail probe) | `powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds 3 -- powershell -NoProfile -Command "Start-Sleep 60"` | Exit 124, `run: timed out after 3 s`, `job closed, process ended` |

`run.ps1 -Seconds <s> -- <program> [arguments]` runs one program in a job for at most `<s>` seconds, or prints
`run: timed out after <s> s`; then it ends the job, which ends whatever the program left running, prints the last 64 KB
of its output and exits with the program's exit code, or 124 after a time-out. When the job's processes did not all
end, it prints `run: processes did not end` and exits 125, whatever the program's code. `<program>` is `dotnet` or
`bun` (found as `scripts/tools.ps1` finds them), a path, or an .exe on PATH.

V8 and V9 pass also on a PC without an NVIDIA driver, and V9 passes when the CLI has nothing to save. On a PC with an
NVIDIA driver, `nvidia-report.ps1 -ExpectDriver` also needs the line that starts `NVIDIA driver ` and prints the heading
lines it found (`NVIDIA driver`, `Global profile`, each `Game`); `nvidia-nip.ps1 -ExpectProfile <name>` needs the file
and, in it, the profile with that name and at least one `ProfileSetting`.

## Failure signs

| Sign | Meaning | Next step |
|---|---|---|
| `<script>: refusing to run elevated` | The shell is elevated | Run it from a shell that is not elevated |
| `run: timed out after <s> s` on P4, B1 or B2 | A restore, build or install hung or ran long | Read the output printed below that line, after `job closed, process ended` (the last 64 KB); run the command again with more seconds only when it was still making progress |
| V1 prints `This needs admin rights` | `plan` stopped reading only | `Plan` in `src/Zeroframe.Cli/Commands.Apply.cs` and `Session` in `src/Zeroframe.Cli/Session.cs`: an unelevated `plan` must use the default selection |
| `checklist html: no Debug CLI at <path>`, `nvidia report: no Debug CLI at <path>`, `nvidia nip: no Debug CLI at <path>` or `app smoke: no Debug app at <path>` | B1 did not run, or the Debug output path moved | Run B1; otherwise find the new path in the project's `bin\Debug` folder and update the script |
| `nvidia report: no line starts "NVIDIA driver "; the CLI says: No NVIDIA driver answered on this PC.` with `-ExpectDriver` | NVAPI did not answer: the PC has no NVIDIA driver, or the driver did not load | Use `-ExpectDriver` only on a PC with an NVIDIA driver; else `IsAvailable` in `src/Zeroframe.Core/Platform/Windows/WindowsNvidiaProfiles.cs` |
| `checklist html: could not remove <path>`, `nvidia report: could not remove <path>` or `nvidia nip: could not remove <path>`, after `Couldn't remove <path>: <error>` | The flow did not remove the log, the file that it wrote, the new file that the CLI wrote first, or the run's folder: another program holds a file open without delete sharing (for example an editor, a virus scanner or the search indexer), or the account cannot delete it; `<error>` says which | Close the program that holds the file, remove the file through the Recycle Bin, and run the flow again; never end a process that this skill did not start |
| Another `nvidia report: ...` line, after the CLI's output | `zeroframe nvidia` failed, ran longer than 120 s, or printed no reading line or driver line | `Nvidia` and `NvidiaLines` in `src/Zeroframe.Cli/Commands.Inspect.cs` print these lines; the output above names the error |
| `nvidia nip: the CLI saved no file ...` with `-ExpectProfile <name>` | No profile has a user value, a user-added profile or program, or the file cannot hold the data of each one; the CLI's line follows `it says:` | Use `-ExpectProfile` only with a profile that holds a user value; the CLI's output above names each profile that it left out |
| Another `nvidia nip: ...` line, after the CLI's output | `zeroframe nvidia --nip <file>` failed, or the file is not the XML of a Profile Inspector export, or it does not hold the expected profile and its settings | `SaveNip` in `src/Zeroframe.Cli/Commands.Inspect.cs` and `NvidiaNip` in `src/Zeroframe.Core/Scan/NvidiaNip.cs` |
| `ui preview: port 5173 already answers` | Another server holds 127.0.0.1:5173: another worktree's preview, or a dev server bound to that address | Stop it where it was started; never end a process this skill did not start |
| `ui preview: a supervisor already runs in this worktree` | An earlier U1 still runs | `ui-preview.ps1 -Stop`, then U1 again |
| `ui preview: this launch's dev server did not answer ... within 30 s` or `the dev server ended with code <n>` | Vite did not start, or another server took 127.0.0.1:5173 first and strictPort made Vite exit; the log's tail is printed above | Run P4; read the tail; for a taken port, stop that server where it was started |
| `ui preview: the supervisor in this worktree wrote no current instance id` | `-Stop` found the supervisor's event but no instance file naming a live acknowledgement event: the supervisor is starting or ending | Run U3 again; if it repeats, read U1's output |
| `ui preview: no acknowledgement within 15 s that the supervisor closed its job and port 5173 closed` | U1's supervisor did not confirm the stop: it hung, its processes did not end, or the port still answers | Read U1's output; run `ui-preview.ps1 -Check`; never end a process by hand |
| `app smoke: ...` with `Result: 1 (problems, listed above)` in smoke.log | The smoke saw a CSP violation, a script error, a failed method or an unanswered request | `SmokeRun` in `src/Zeroframe.App/SmokeRun.cs` explains each problem line; `app.log` next to smoke.log has the window's log |
| smoke.log ends `Result: 2 (the UI sent no request within 30 s)` | The window loaded no working UI from `ui/dist` | Run B2; `UiSource.RepoDist` in `src/Zeroframe.App/UiSource.cs` names the folder |
| `app smoke: the app exited with code 1` and `Zeroframe is already open.` in app.log | The user's Zeroframe window is open | Ask the user to close it; never end it |
| `CreateProcessW failed`, `UpdateProcThreadAttribute (job list) failed` or another `failed: Win32 error` | Windows refused to start the program inside the job | The message names the call and the error; nothing was left running |
| `job closed, but its processes did not all end within 5 s`, then `run: processes did not end` (exit 125) or the script's failure line | A process outlived its job | Report it with the command; do not end it by hand |
