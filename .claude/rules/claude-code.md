# Claude Code

## Commands

- `.claude/settings.json` lets the Bash and PowerShell tools run the reading `git` and `gh` commands, the builds, tests,
  UI checks and `gates.ps1` without asking. `land.ps1`, `publish.ps1`, `undo-check.ps1` and anything that writes still
  ask. Add allow rules only: on Windows with Git Bash, a Bash deny rule also turns the PowerShell tool off. Personal
  rules go in `.claude/settings.local.json`, which git ignores.

## Worktrees

- `--worktree` and desktop worktree sessions create their worktree under `.claude/worktrees/` by default, which is not
  the worktree location in `AGENTS.md` (Workflow). Create the worktree there with `git worktree add` and start the
  session in it, or add a `WorktreeCreate` hook that creates it there.

## Verify

- Where `.claude/skills/<name>` is a plain file holding its link target (git without symlinks), Claude Code lists no
  project skill, so the bundled `/verify` runs instead of the project's: follow `.agents/skills/verify/SKILL.md`, and
  write nothing under `.claude/skills/`.
- The Claude desktop app's Dev servers menu can start the same browser preview from `.claude/launch.json`
  (`zeroframe-ui`); that path is not one of the verified flows of `.agents/skills/verify/SKILL.md`.
