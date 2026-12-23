# Zeroframe

A Windows 11 debloat and latency optimizer, with VALORANT as the first supported game: a pure Rust `1.99.1` / Rune
single portable `Zeroframe.exe` (`crates/zeroframe-core`, `zeroframe-win`, `zeroframe-cli`, `zeroframe-update`,
`zeroframe-app`; `requireAdministrator` in Release, `asInvoker` in Debug). Read before changing code:

- `README.md`, Development section: requirements, layout, run, publish, CI.
- `docs/architecture.md`: where things are and how a change flows through them.
- `.agents/skills/tweak-catalog/SKILL.md`, before touching a tweak, an operation kind, a handler or `guardrails.rs`.

Pointers here name concepts, not coordinates — if a path or symbol moved,
trust the stated purpose and re-locate it (grep the symbol) before acting.

## Backlog

- GitHub issues track the public backlog. Read the relevant issue and its dependencies before starting.
- New work gets an issue from the task template (`.github/ISSUE_TEMPLATE/task.md`). Cite code by file and symbol, not by
  line number: line numbers go stale with the next commit.
- A user decision written in an issue, the plan or this file is final. Don't ask it again.

## Rules that never bend

- Vanguard: never open a handle to a game process (VALORANT, the Riot Client, vgc/vgk), no kernel drivers, never touch
  Exploit Protection or CFG, TPM, Secure Boot, IOMMU or Device Guard, no `testsigning` or `nointegritychecks`, no LOD bias
  or digital vibrance.
- Never disable Windows Update; never remove Microsoft Edge; never touch WebView2 or its updater; no overclocking; CPU
  idle states stay on.
- Undo restores the snapshot the handler captured, never a default.
- Never apply tweaks, elevate, install packages, or write system settings on a contributor's personal PC during development.
  Use the test fakes for changes and use a disposable Windows test machine for real Apply/Undo validation.
- If resources are constrained, run builds and tests one at a time with `-LowPriority`.
- Remove files through the Recycle Bin or `git rm`; never delete recursively, `git clean`, `git reset --hard` or
  force-push.

## Commands

```powershell
# Every check CI runs, in CI's order; a full pass on a clean checkout records its tree for land.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
# While iterating: one configuration, package, or test filter
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1 -Configuration Debug -Package zeroframe-core -Filter engine
# Merge a locally checked branch into main, push, rebuild the Release exe (no GitHub Actions)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\land.ps1 -Branch <branch> -MessageFile <file>
```

- `scripts\gates.ps1` runs the Rust checks in CI's order: formatting (`cargo fmt`), lint (`cargo clippy`), embedded
  notices check (`scripts\update-rust-notices.ps1 -Check`), test (`cargo test`), and build (`cargo build`).
- The scripts find `cargo` / `rustc` via `scripts/tools.ps1` (including automatic local GNU linker handling when MSVC
  build tools are not installed).
- `-LowPriority` on `gates.ps1` or `land.ps1` runs at Idle CPU priority.
- After changing dependencies in `Cargo.lock`, regenerate `assets/licenses/RUST_NOTICES.txt` with
  `scripts\update-rust-notices.ps1` (`-Check` verifies exact UTF-8/LF parity).
- End to end, the way a user runs Zeroframe: `.agents/skills/verify/SKILL.md` builds `target/debug/Zeroframe.exe` and
  drives its CLI, `--demo` mode and `--smoke` run without changing this PC; its folder map says which commands a change
  needs.

## Workflow

- One branch per task, in a worktree at `<data>/agent-worktrees/<repository>/<name>` (`<data>` is `$XDG_DATA_HOME`,
  else `.local/share` in the home directory). Nothing is committed straight to main.
- Narrow to broad: the tests you touch while iterating (`cargo test -p <crate> <filter>`), then one full `gates.ps1`
  before landing. Run it again only after an edit.
- To land: merge main into the branch, run `gates.ps1` on that merge commit, then `land.ps1` from the main checkout. It
  refuses a tree `gates.ps1` didn't pass and checks main ends on exactly that tree. Push only when the user asked for it;
  otherwise `-NoPush`.
- Commits: one logical change each; a plain imperative subject without a type prefix; a body that says why; written to a
  file and passed with `git commit -F <file>`; agents end it with the Co-Authored-By trailer they're given. A fix comes
  with a test that failed before it.
- CI's runners are elevated and local runs aren't: a test that depends on file owners or admin rights sets them up itself.
- Don't merge into or rebase main while agents are reading it; give them a fixed commit to read instead.

## Sizing the effort

- Bookkeeping (issues, notes, docs, small fixes): do it directly. No multi-agent workflow, no second agent re-checking
  line numbers.
- Building a feature, an audit or a review: multi-agent runs with adversarial verification earn their cost.

## Windows PowerShell 5.1, the shell agents get here

- No `&&` or `||` (`a; if ($?) { b }`), and no `??`, `?:` or `?.`.
- `ConvertFrom-Json` hands a top-level array on as one object: `foreach ($x in (Get-Content f -Raw | ConvertFrom-Json)) { … }`.
- Native programs lose inner double quotes in arguments, so a `gh --jq` filter with strings breaks: take `--json` and
  filter in PowerShell.
- `Set-Content` writes the ANSI code page: write files with `[IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding $false))`.
- Cargo and git write progress to stderr, which becomes an error under `$ErrorActionPreference = 'Stop'` when output is
  redirected: judge native commands by `$LASTEXITCODE`.
- Names ignore case: `$check = …` in a script with a `-Check` switch assigns to the switch. `$args` is automatic.
- More than a few commands belong in a `.ps1` file, not a one-liner.
- Text is LF in the repository (`.gitattributes`). Keep edited files UTF-8 without BOM and LF.

## Context tree

Per-folder conventions live in nested `AGENTS.md` nodes. Claude Code loads a
folder's AGENTS.md when it reads a file there; Codex loads only the nodes from
the root down to its working directory, so open the node for the folder you
edit from this table. Do not add CLAUDE.md files: a CLAUDE.md without an
`@AGENTS.md` import makes Claude read it instead of AGENTS.md. Edit the node,
not this list, when a folder's rules change. `context-tree audit` checks this
table against the AGENTS.md files on disk.

| Node | Governs |
|---|---|

Check (must print nothing). A row is a table line whose first cell is
`<dir>/AGENTS.md` in backticks; a leading `@` inside the backticks is stripped.

```bash
routes=$(awk -F'|' '/^[[:space:]]*\|/ { c = $2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", c); if (c ~ /^`@?[^` ]*AGENTS\.md`$/) { gsub(/`/, "", c); sub(/^@/, "", c); sub(/^\.\//, "", c); print c } }' AGENTS.md 2>/dev/null | sort -u)
git ls-files -co --exclude-standard -- ':(glob)*/**/AGENTS.md' ':(exclude,glob)**/node_modules/**' | while IFS= read -r n; do
  printf '%s\n' "$routes" | grep -qxF "$n" || echo "UNROUTED: $n"
done
printf '%s\n' "$routes" | while IFS= read -r p; do
  if [ -n "$p" ] && ! test -f "$p"; then echo "DEAD ROUTE: $p"; fi
done
```

## Canonical locations

- Skills live in `.agents/skills/<name>/`, the only copy: write and edit them there. Codex and omp read that folder.
  Claude Code reads only `.claude/skills/<name>`, which is a git symlink (mode 120000) to `../../.agents/skills/<name>`:
  never write under it. Link a new skill with these commands in Git Bash, from the repository root (Git Bash `ln -s`
  copies the folder instead of linking it); skip the `git mv` when the skill is already in `.agents/skills`:

  ```sh
  mkdir -p .agents/skills
  git mv .claude/skills/<name> .agents/skills/<name>
  blob=$(printf '%s' "../../.agents/skills/<name>" | git hash-object -w --stdin)
  git update-index --add --cacheinfo "120000,$blob,.claude/skills/<name>"
  git checkout -- .claude/skills/<name>
  ```

  `agent_skill_links` (`crates/zeroframe-win/tests/repo_invariants.rs`) fails on a `.claude/skills` entry that is neither that link nor its plain-file form, and on a
  skill without its entry.
- Where git makes no symlinks (`git config core.symlinks` prints `false`, as Git for Windows does without Developer Mode
  or the symlink privilege), each `.claude/skills/<name>` is a plain file holding its target and Claude Code lists no
  project skill: read `.agents/skills/<name>/SKILL.md` when a rule or task names the skill. Real links are the user's
  step, since Developer Mode is a system setting: turn on Developer Mode, run `git config core.symlinks true` and
  `git checkout -- .claude/skills` in the main checkout, and that `git checkout` in each worktree.
- Claude Code-only rules: `.claude/rules/claude-code.md`.
- Never create a `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md`: a CLAUDE.md without an `@AGENTS.md` import
  makes Claude read it instead of this file.
