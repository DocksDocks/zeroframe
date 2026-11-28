#!/usr/bin/env bash
# The agent-first check: root AGENTS.md, nested nodes, Claude-only instruction files, the .claude/skills links into
# .agents/skills, the durable-doc scan, skill descriptions, the project verify skill and the pull-request template. CI's
# "Agent-first check" step runs it in Git Bash on a checkout with real symlinks; a checkout whose links are plain files
# fails C4 and C9.
#
# Source: the docks plugin 0.25.0, skill agent-first-setup: the pr_templates function of
# references/pull-request-template.md and the Step 3 block of SKILL.md, copied verbatim between the markers below.
# Refresh rule: never edit the copied blocks here. When a newer docks kit changes either block, replace both with that
# kit's text, update the version above, and run "agent-first-setup audit" with the new kit.
#
# Prints every line the check prints (FAIL, FINDING or ERROR); exits 1 when a line starts with FAIL or ERROR.
# The copied blocks ignore the exit status of most commands and send some errors to /dev/null, so a git or tool error
# would let a check pass in silence. This wrapper fails closed instead, in three layers:
# - before the blocks run, it runs every git listing they use, with the same pathspecs and options, and opens every
#   file they read; a failure stops it with an ERROR line;
# - while they run, shell functions shadow git, awk, sort, sed and tr, the commands whose errors the blocks discard or
#   whose status a pipeline drops; each failure is recorded and fails the check afterwards. A function is found before
#   a command in PATH (GNU Bash manual, "Command Search and Execution"), so the verbatim blocks call them. grep stays
#   real: its exit 1 means no match;
# - each line the blocks write to standard error becomes an ERROR line.
# Bash itself, with no other command, turns standard error into ERROR lines and reads the verdict.
#
#   bash scripts/agent-first-check.sh

root=$(git rev-parse --show-toplevel) || { echo "ERROR git rev-parse --show-toplevel failed (see the message above)"; exit 1; }
cd "$root" || { echo "ERROR cannot enter $root"; exit 1; }

private=$(mktemp -d) || { echo "ERROR mktemp -d failed"; exit 1; }
trap 'rm -f "$private"/*; rmdir "$private"' EXIT
stderr_file="$private/preflight-stderr"
failures="$private/failures"
listed=
# The first line of a file, or the fallback when it has none; bash alone, so no other command can lose the message.
first_line() {
  local line=
  IFS= read -r line < "$1" || [ -n "$line" ] || line=$2
  printf '%s' "${line:-$2}"
}
# Runs one listing the blocks use and keeps its files; stops with an ERROR line when it fails.
preflight_listing() {
  local out
  if ! out=$("$@" 2>"$stderr_file"); then
    echo "ERROR $* failed: $(first_line "$stderr_file" "no message")"
    exit 1
  fi
  listed=$listed$out$'\n'
}
preflight_listing git ls-files -co --exclude-standard -- ':(glob)**/AGENTS.md'
preflight_listing git ls-files -co --exclude-standard -- ':(glob)**/CLAUDE.md'
preflight_listing git ls-files -co -- ':(glob)**/CLAUDE.local.md'
preflight_listing git ls-files -co --exclude-standard -- ':(glob)**/AGENTS.md' ':(glob)**/SKILL.md' ':(glob)**/skills/**/references/*.md'
preflight_listing git ls-files -co --exclude-standard -- ':(glob)**/SKILL.md'

# Every file the blocks read must open. An open, not test -r: Git Bash mounts Windows drives without ACLs, so test -r
# says yes to a file that a deny rule keeps from being read. Bash alone decides it.
for f in AGENTS.md .agents/skills/verify/SKILL.md; do
  if test -e "$f"; then listed=$listed$f$'\n'; fi
done
declare -A seen=()
unreadable=0
while IFS= read -r f || [ -n "$f" ]; do
  if [ -z "$f" ] || [ -n "${seen[$f]}" ]; then continue; fi
  seen[$f]=1
  if ! { : < "$f"; } 2>/dev/null; then echo "ERROR cannot read $f, which the checks read"; unreadable=1; fi
done <<< "$listed"
if [ "$unreadable" -ne 0 ]; then exit 1; fi

# The shadows: each runs the real command, passes its standard error on (to /dev/null where a block sends it there),
# records a failure and returns the real status, so the blocks behave as they would without it. For git, awk, sort,
# sed and tr every non-zero status is an error in the way the blocks call them (git ls-files and rev-parse return
# 0 on success), 141 included: their readers are command substitutions, sort, grep -v and while loops, which read to
# the end. The one exception is C6's awk (program '/^description:...'), which writes into grep -q: grep -q stops at the
# first match, so 141, the status of a writer whose reader closed the pipe, is not an error there.
reader_may_stop_early() {
  [ "$1" = awk ] && case "$2" in '/^description:'*) true;; *) false;; esac
}
shadow() {
  local name=$1 err status
  shift
  err="$private/stderr.$BASHPID.$RANDOM"
  command "$name" "$@" 2>"$err"
  status=$?
  local line
  while IFS= read -r line || [ -n "$line" ]; do printf '%s\n' "$line" >&2; done < "$err"
  if [ "$status" -ne 0 ] && ! { [ "$status" -eq 141 ] && reader_may_stop_early "$name" "$@"; }; then
    printf 'ERROR %s failed: %s\n' "$name" "$(first_line "$err" "exit $status")" >>"$failures"
  fi
  command rm -f "$err"
  return "$status"
}
git() { shadow git "$@"; }
awk() { shadow awk "$@"; }
sort() { shadow sort "$@"; }
sed() { shadow sed "$@"; }
tr() { shadow tr "$@"; }

agent_first_check() {
# --- begin docks 0.25.0 pr_templates (verbatim) ---
pr_templates() (
  root=$(git rev-parse --show-toplevel) && cd "$root" || exit 2
  usable=0
  for d in . docs .github; do
    test -d "$d" || continue
    hits=$(find "$d" -mindepth 1 -maxdepth 1 \( -iname pull_request_template -o -iname pull_request_template.md -o -iname pull_request_template.txt \) -print) || exit 2
    for p in $hits; do
      n=$(printf '%s' "${p##*/}" | tr '[:upper:]' '[:lower:]'); l=; test -L "$p" && l='symlink to '
      if test -f "$p"; then usable=1; echo "pull-request template: $p (${l}file)"
      elif test -d "$p" && [ "$n" = pull_request_template ]; then
        f=$(find "$p/" -mindepth 1 -maxdepth 1 -type f \( -iname '*.md' -o -iname '*.txt' \) -print) || exit 2
        if [ -n "$f" ]; then usable=1; echo "pull-request template: $p (${l}folder)"
        else echo "pull-request template: unusable $p (${l}folder without a .md or .txt file)"; fi
      elif test -d "$p"; then echo "pull-request template: unusable $p (${l}folder with a file name)"
      elif test -L "$p"; then echo "pull-request template: unusable $p (broken symlink)"
      else echo "pull-request template: unusable $p (not a regular file)"; fi
    done
  done
  [ "$usable" = 1 ] || echo "pull-request template: none"
)
# --- end docks 0.25.0 pr_templates ---
# --- begin docks 0.25.0 Step 3 block (verbatim) ---
ls_repo() { git ls-files -co --exclude-standard -- "$@"; }
# C1 root AGENTS.md exists and names its build, test, and lint commands
if test -f AGENTS.md; then
  for k in build test lint; do grep -qiw "$k" AGENTS.md || echo "FINDING C1 root AGENTS.md names no $k command (add it, or accept: the repo has none or one gate covers it)"; done
else echo "FAIL C1 root AGENTS.md missing"; fi
# C2 every nested node is a row in a root table, and every row resolves.
# A row is a table line whose first cell is `<dir>/AGENTS.md` in backticks; a leading @ inside the backticks is stripped.
routes=$(awk -F'|' '/^[[:space:]]*\|/ { c = $2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", c); if (c ~ /^`@?[^` ]*AGENTS\.md`$/) { gsub(/`/, "", c); sub(/^@/, "", c); sub(/^\.\//, "", c); print c } }' AGENTS.md 2>/dev/null | sort -u)
ls_repo ':(glob)**/AGENTS.md' | grep -v '^AGENTS\.md$' | while IFS= read -r n; do
  printf '%s\n' "$routes" | grep -qxF "$n" || echo "FAIL C2 node not routed from root: $n"
done
printf '%s\n' "$routes" | while IFS= read -r p; do
  if [ -n "$p" ] && ! test -f "$p"; then echo "FAIL C2 dead route in root table: $p"; fi
done
# C3 CLAUDE.md files. Claude reads a CLAUDE.md, .claude/CLAUDE.md, or CLAUDE.local.md instead of AGENTS.md.
# A file that imports AGENTS.md still delivers it: a stub is redundant (FINDING, cleanup); a CLAUDE.md with no import is a FAIL.
{ ls_repo ':(glob)**/CLAUDE.md'; git ls-files -co -- ':(glob)**/CLAUDE.local.md' 2>/dev/null; } | sort -u | while IFS= read -r f; do
  case "$f" in .claude/CLAUDE.md|*/.claude/CLAUDE.md) imp='@\.\./AGENTS\.md';; *) imp='@AGENTS\.md';; esac
  if test -L "$f" && [ "$(basename "$(readlink "$f")")" = AGENTS.md ]; then
    echo "FINDING C3 redundant symlink to AGENTS.md (content still loads; cleanup): $f"
  elif ! grep -qE "(^|[[:space:]])$imp([[:space:]]|$)" "$f"; then
    case "$f" in
      *CLAUDE.local.md) echo "FINDING C3 CLAUDE.local.md without an @AGENTS.md import makes Claude read it instead of AGENTS.md (personal file; user decides): $f";;
      *) echo "FAIL C3 CLAUDE.md without an @AGENTS.md import makes Claude read it instead of AGENTS.md: $f";;
    esac
  elif grep -vE "^[[:space:]]*$imp[[:space:]]*$" "$f" | grep -q '[^[:space:]]'; then
    echo "FINDING C3 CLAUDE.md imports AGENTS.md and holds other lines (move them, then delete the file): $f"
  else echo "FINDING C3 redundant import stub (AGENTS.md still loads; cleanup): $f"; fi
done
# While the root has a CLAUDE.md file, Claude does not load a nested AGENTS.md by itself; only a sibling import stub (or symlink) delivers it.
claude_mode=; for c in CLAUDE.md .claude/CLAUDE.md CLAUDE.local.md; do test -e "$c" && claude_mode=1; done
if [ -n "$claude_mode" ]; then
  ls_repo ':(glob)**/AGENTS.md' | grep -v '^AGENTS\.md$' | while IFS= read -r n; do
    d=${n%/AGENTS.md}
    { test -L "$d/CLAUDE.md" && [ "$(basename "$(readlink "$d/CLAUDE.md")")" = AGENTS.md ]; } \
      || grep -qsE '(^|[[:space:]])@AGENTS\.md([[:space:]]|$)' "$d/CLAUDE.md" || grep -qsE '(^|[[:space:]])@\.\./AGENTS\.md([[:space:]]|$)' "$d/.claude/CLAUDE.md" \
      || echo "FAIL C3 node hidden from Claude (the root has a CLAUDE.md file and $d has no import stub): $n"
  done
fi
# C4 every .claude/skills entry is a symlink that resolves into .agents/skills
for e in .claude/skills/*; do
  { test -e "$e" || test -L "$e"; } || continue
  test -L "$e" || { echo "FAIL C4 not a symlink: $e"; continue; }
  case "$(readlink "$e")" in ../../.agents/skills/*) ;; *) echo "FAIL C4 target outside .agents/skills: $e";; esac
  test -f "$e/SKILL.md" || echo "FAIL C4 broken symlink: $e"
done
# C5 durable-doc scan: fenced blocks and URLs skipped everywhere; inline code spans and quoted text skipped for the time and count checks only
# (a line anchor inside backticks still counts); findings only, never auto-fixed.
# A line anchor counts only when its path exists from the repo root or from the file's folder (fictional example paths pass).
ls_repo ':(glob)**/AGENTS.md' ':(glob)**/SKILL.md' ':(glob)**/skills/**/references/*.md' | while IFS= read -r f; do
  awk -v f="$f" '
    /^[[:space:]]*```/ { fence = !fence; next }
    fence { next }
    { s = $0; gsub(/https?:\/\/[^ )>]*/, "", s); t = s; gsub(/`[^`]*`/, "", t); gsub(/"[^"]*"|“[^”]*”/, "", t); l = tolower(t); gsub(/(phase|step|tier)[ -]?[0-9]+/, "", l) }
    { r = s; while (match(r, /[A-Za-z0-9_.\/-]+\.[A-Za-z]+:[0-9]+/)) { a = substr(r, RSTART, RLENGTH); sub(/:[0-9]+$/, "", a); print "ANCHOR " a " " f ":" NR; r = substr(r, RSTART + RLENGTH) } }
    l ~ /(^|[^a-z])(currently|as of|now has|recently)([^a-z]|$)/ { print "FINDING C5 time-relative " f ":" NR }
    l !~ /verify:/ && l ~ /(^|[^0-9.])[0-9]+ (skills|nodes|files|tests|tables|tabs|commands|agents|plugins|rules)([^a-z]|$)/ { print "FINDING C5 bare-count " f ":" NR }
  ' "$f"
done | while read -r kind a loc; do
  if [ "$kind" = ANCHOR ]; then d=$(dirname "${loc%:*}"); { test -e "$a" || test -e "$d/$a"; } && echo "FINDING C5 line-anchor $loc ($a exists)"; else echo "$kind $a $loc"; fi
done
ls_repo ':(glob)**/AGENTS.md' | while IFS= read -r f; do
  grep -qiE 'pointers (here )?name concepts' "$f" || echo "FINDING C5 no stale-tolerance line: $f"
done
# C6 every skill description starts with "Use when" (block scalars `>`, `|`, `>-`, `|-` read the first indented line)
ls_repo ':(glob)**/SKILL.md' | while IFS= read -r s; do
  awk '/^description:[[:space:]]*[>|][-+]?[[:space:]]*$/ { blk = 1; next }
       blk && NF { sub(/^[[:space:]]+/, ""); print; exit }
       /^description:/ { sub(/^description:[[:space:]]*["'\'']?/, ""); print; exit }' "$s" | grep -q '^Use when' \
    || echo "FAIL C6 description does not start with 'Use when': $s"
done
# C7 no bare @path import in an AGENTS.md: Claude expands it into context every time that file loads.
# Code spans and fenced blocks are not imports, so `@<dir>/AGENTS.md` in a routing row passes. Relative paths resolve from the file's folder.
ls_repo ':(glob)**/AGENTS.md' | while IFS= read -r f; do
  awk -v f="$f" '
    /^[[:space:]]*```/ { fence = !fence; next }
    fence { next }
    { t = $0; gsub(/`[^`]*`/, "", t)
      while (match(t, /(^|[[:space:](\[])@[A-Za-z0-9._~\/-]*[A-Za-z0-9_-]\.[A-Za-z0-9]+/)) { a = substr(t, RSTART, RLENGTH); sub(/^[^@]*@/, "", a); print a, f ":" NR; t = substr(t, RSTART + RLENGTH) } }
  ' "$f"
done | while read -r a loc; do
  case "$a" in /*) p=$a;; "~/"*) p=$HOME/${a#"~/"};; *) p=$(dirname "${loc%:*}")/$a;; esac
  if test -f "$p"; then echo "FINDING C7 eager import $loc: @$a ($p, $(wc -l < "$p") lines, loads with this file)"
  else echo "FINDING C7 eager import $loc: @$a (no file at $p)"; fi
done
# C8 every AGENTS.md is at most 500 lines (kit policy, not an Anthropic doc limit)
ls_repo ':(glob)**/AGENTS.md' | while IFS= read -r f; do
  n=$(wc -l < "$f"); if [ "$n" -gt 500 ]; then echo "FINDING C8 over the 500-line kit policy: $f ($n lines)"; fi
done
# C9 project verify skill: .agents/skills/verify/SKILL.md exists, and .claude/skills/verify resolves to it
if test -f .agents/skills/verify/SKILL.md; then
  [ .claude/skills/verify/SKILL.md -ef .agents/skills/verify/SKILL.md ] || echo "FAIL C9 .claude/skills/verify does not resolve to .agents/skills/verify"
else echo "FINDING C9 no .agents/skills/verify/SKILL.md (add it in Step 2b, or accept: the repo has no runnable surface)"; fi
# C9 every command of the verify skill showed its expected result (a `not observed:` entry is a command that failed or that no run finished)
if test -f .agents/skills/verify/SKILL.md; then
  marks=$(grep -n 'not observed:' .agents/skills/verify/SKILL.md); s=$?
  if [ "$s" -eq 0 ]; then printf '%s\n' "$marks" | sed 's|^|FAIL C9 unverified command (rerun every command in Step 2b): .agents/skills/verify/SKILL.md:|'
  elif [ "$s" -gt 1 ]; then echo "ERROR C9 cannot read .agents/skills/verify/SKILL.md"; fi
fi
# C10 a usable pull-request template exists (pr_templates from Step 0; each unusable entry is named; an error is not a missing template)
if t=$(pr_templates); then printf '%s\n' "$t" | sed -n 's/^pull-request template: unusable /FINDING C10 unusable pull-request template: /p'; case "$t" in *"pull-request template: none"*) echo "FINDING C10 no usable pull-request template (add it in Step 2c, or accept: the repository wants none)";; esac; else echo "ERROR C10 pull-request template check failed (see the message above)"; fi
# --- end docks 0.25.0 Step 3 block ---
}

# Standard output stays as it is; a bash loop marks each line of standard error ERROR. File descriptor 3 carries
# standard output past that pipe into the capture.
output=$( { agent_first_check 2>&1 1>&3 | while IFS= read -r line || [ -n "$line" ]; do
  printf 'ERROR from a check command: %s\n' "$line"; done; } 3>&1 )
if test -s "$failures"; then
  while IFS= read -r line || [ -n "$line" ]; do output=$output$'\n'$line; done < "$failures"
fi
output=${output#$'\n'}
if [ -n "$output" ]; then printf '%s\n' "$output"; fi
# The verdict, in bash alone: a FAIL or ERROR line fails the check.
verdict=0
while IFS= read -r line || [ -n "$line" ]; do
  case $line in FAIL*|ERROR*) verdict=1;; esac
done <<< "$output"
exit "$verdict"
