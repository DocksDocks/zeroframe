# Contributing to Zeroframe

Zeroframe is a Windows 11 debloat and latency tool. Changes should remain understandable,
reversible and useful on a stock system. An NVIDIA GPU or a supported game is optional;
general Windows features must work without either.

## Report a bug or propose a change

Search [open issues](https://github.com/DocksDocks/zeroframe/issues) before creating one. For a
bug, include the Zeroframe version or commit, Windows edition and build, the shortest steps to
reproduce it, and what you expected instead. Mention whether the GUI or CLI was used, whether
it was elevated, and the GPU or driver version only if relevant. For a proposed tweak, explain
who benefits, link to evidence, and describe side effects and how to reverse it.

Remove account names, personal paths, identifiers, tokens and other private information from
screenshots or logs. For security reports, follow [SECURITY.md](SECURITY.md) instead of
opening a public issue.

## Set up a development checkout

Fork the repository on GitHub and start a branch from its latest `main`. Work from the repository
root in a non-elevated PowerShell terminal. For the full build, use Windows 11 x64, Git, the
[.NET 10 SDK](https://dotnet.microsoft.com/download) selected by [global.json](global.json), and
[Rust](https://www.rust-lang.org/tools/install) `1.99.1` pinned in
[rust-toolchain.toml](rust-toolchain.toml) (with `clippy` and `rustfmt`).

```powershell
git clone https://github.com/YOUR-USER/zeroframe.git
Set-Location zeroframe
git switch -c describe-your-change
cargo build --locked -p zeroframe-app
```

Use a fresh checkout or isolated worktree for local checks. [Cargo.lock](Cargo.lock) keeps Rust
dependency versions reproducible; do not change it unless your contribution needs to.

## Find the right place to make a change

Read the [architecture map](docs/architecture.md) and [repository rules](AGENTS.md). The
engine, tweak catalog and undo journal live in `src/Zeroframe.Core`; `src/Zeroframe.Host`
owns the UI contract and Rust contract generator, `src/Zeroframe.Cli` owns the command line
(including `zeroframe host --stdio`), `crates/zeroframe-app` owns the native Rust + Rune
desktop window, `crates/zeroframe-rpc` owns the stdio JSON-RPC client and mock, and
`crates/zeroframe-update` owns the verified GitHub Releases updater.

- **UI changes:** use demo mode for layout and interaction. Run `cargo build -p zeroframe-app`
  and launch `target\debug\zeroframe-app.exe --demo` (renders on `MockRpcClient::demo()`
  without spawning `zeroframe.exe` or reading this PC). Add a headless UI test in
  `crates/zeroframe-app/tests/ui_headless.rs` for changed behavior and include a screenshot if
  it helps review. Demo mode does not exercise the Windows backend.
- **Engine or catalog changes:** read the [tweak catalog guide](.agents/skills/tweak-catalog/SKILL.md).
  Cite the source, document applicability and side effects, and add tests using the platform
  fakes. Undo must restore the captured original value or absence, not an assumed default.
- **Host contract or catalog metadata changes:** regenerate `crates/zeroframe-rpc/src/contract.rs`
  and any affected fixtures using [Build and test](README.md#build-and-test). Use fictional data
  in new fixtures.

Do not add overclocking, disable Windows Update, remove Edge, change WebView2, weaken
platform protections, or interfere with anti-cheat processes. See [Safety](README.md#safety)
and the repository rules for the full scope.

## Verify locally

For a small change, run the applicable focused checks first. Before asking for a code change
to be merged, run the full local gate on the candidate Windows checkout. These are local
commands; opening or updating a pull request does not run CI.

```powershell
# For a UI-only iteration
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/gates.ps1 -Ui

# For a focused engine test iteration; change the filter to match your work
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/gates.ps1 -Dotnet -Configuration Debug -Filter "FullyQualifiedName~Engine"

# Full local gate
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/gates.ps1
```

Use the [end-to-end verification guide](.agents/skills/verify/SKILL.md) for read-only CLI and
desktop smoke checks. Do not apply tweaks, elevate, install packages or write system settings
on someone else's personal PC during development. If a change requires real Apply and Undo,
use a disposable Windows 11 VM or test machine: take a snapshot, apply a narrowly scoped
change, check the History entry, undo it, and compare the original state with the final
state. Test NVIDIA-specific behavior separately on compatible hardware; a VM without an
NVIDIA driver does not verify it. Packaging changes also need the
[Windows ZIP checks](README.md#prepare-a-public-windows-zip).

## Open a pull request

Push your branch to your fork and open a pull request against the upstream `main`. Keep it
focused, link the relevant issue, and describe what changed and why. List the exact checks
you ran, the environment, and anything you could not verify. Only mark a checklist item
complete if you actually did it. Do not mix unrelated formatting or generated files into
the patch. Maintainers handle merging and release uploads.

Submit your changes under the [MIT License](LICENSE). Preserve existing attribution and
[third-party notices](THIRD_PARTY_NOTICES.md); if you add a dependency or copy material,
identify its source and license in the pull request and update the notices as needed.
