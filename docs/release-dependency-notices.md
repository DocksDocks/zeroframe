# Windows release dependency notices

This checklist is a starting point for the single portable win-x64 `Zeroframe.exe` release, not a claim that a
particular binary has passed review. Record the Git SHA, Rust toolchain version, resolved dependency versions, and
verified notice texts for each release. Do not ship a binary with an unresolved notice or a dependency whose
redistribution terms are unclear.

## What to check

| Shipped material | What to preserve and where to verify |
| --- | --- |
| Zeroframe license and root third-party notices | [LICENSE](../LICENSE) and [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) are compiled directly into `Zeroframe.exe` via `include_str!` in `crates/zeroframe-app/src/chrome.rs` (`embedded_licenses_text()`). `THIRD_PARTY_NOTICES.md` preserves the MIT notices for Win11Debloat, docks-kit, NVIDIA Profile Inspector, and [`anomalyco/rune`](https://github.com/anomalyco/rune). |
| Rust runtime crate notices (`assets/licenses/RUST_NOTICES.txt`) | Review external normal (runtime) dependencies of `zeroframe-app` resolved from [Cargo.lock](../Cargo.lock) via `cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc` (excluding workspace crates and dev/build-only dependencies). This includes `anomalyco/rune` (`rune-*` crates, including `rune-svg` under `MIT AND BSD-3-Clause` and `rune-text-fonts` under `MIT AND OFL-1.1`) and its transitive crates. Verify every resolved crate has an allowed permissive SPDX expression (or reviewed `license_file`) and that its license/notice texts are included in [assets/licenses/RUST_NOTICES.txt](../assets/licenses/RUST_NOTICES.txt). |
| Built-in Windows SQLite (`winsqlite3.dll`) | SQLite storage dynamically loads Windows' built-in `System32\winsqlite3.dll` (`crates/zeroframe-win/src/winsqlite3.rs`). Zeroframe does not compile, bundle, or redistribute SQLite. |

## Automated generation and verification (`scripts/update-rust-notices.ps1`)

`Zeroframe.exe` ships as a single executable with no sidecar `licenses/` folder: `LICENSE`, `THIRD_PARTY_NOTICES.md`,
and `assets/licenses/RUST_NOTICES.txt` are embedded directly into the binary and exposed through **Settings →
Third-party licenses** in the desktop UI and `Zeroframe.exe licenses` in a terminal.

`scripts/update-rust-notices.ps1` generates and checks `assets/licenses/RUST_NOTICES.txt`:

- Runs `cargo metadata --manifest-path Cargo.toml --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc`
  (captured as UTF-8) and walks only normal (runtime) dependencies reachable from workspace member `zeroframe-app`,
  excluding workspace members and dev-only or build-only dependencies.
- Enforces a fail-closed permissive SPDX license token allowlist (`MIT`, `MIT-0`, `Apache-2.0`, `BSD-2-Clause`,
  `BSD-3-Clause`, `ISC`, `Zlib`, `Unlicense`, `CC0-1.0`, `0BSD`, `MPL-2.0`, `Unicode-3.0`, `Unicode-DFS-2016`,
  `BSL-1.0`, `ZPL-2.1`, `NCSA`, `OFL-1.1`, plus `LLVM-exception`), failing on copyleft, unknown, or malformed
  expressions, or crates lacking both `license` and `license_file`.
- Validates `license_file` relative paths against traversal, rooted paths, and reparse points inside each crate's
  manifest directory, collects declared `license_file` and on-disk `LICENSE*`, `COPYING*`, `UNLICENSE*`, and `NOTICE*`
  files, and deduplicates identical texts by SHA-256 into deterministic `[L001]`… blocks alongside a sorted
  `[Crate Inventory]` (recording SPDX-only crates such as git workspace members of `anomalyco/rune` as `[SPDX-only]`,
  with `anomalyco/rune`'s MIT notice also preserved in `THIRD_PARTY_NOTICES.md`).
- Writes UTF-8 without BOM and LF line endings.
- `scripts/update-rust-notices.ps1 -Check` regenerates the text in memory and compares exact UTF-8 bytes against
  `assets/licenses/RUST_NOTICES.txt`, failing closed if the file is missing or stale. Both `scripts/gates.ps1` and
  `scripts/publish.ps1` run `-Check`.

Whenever `Cargo.lock` changes a runtime crate, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1
```

## Verify the Release binary

1. Start from a clean checkout with the pinned Rust toolchain (`rust-toolchain.toml`). Run
   `scripts/update-rust-notices.ps1 -Check` and inspect `assets/licenses/RUST_NOTICES.txt` against `Cargo.lock` and
   `THIRD_PARTY_NOTICES.md` (including `anomalyco/rune` and `rune-text-fonts`'s `OFL-1.1` attribution). Confirm no crate
   with an unreviewed or disallowed license slipped into the normal runtime graph.
2. Run `scripts/publish.ps1` into a new output folder and verify that only `Zeroframe.exe` is produced (no loose DLLs,
   no WebView2 payload, no `.NET` files, no personal profiles or logs).
3. Copy the final `Zeroframe.exe` to a clean folder on a disposable Windows 11 x64 machine. Run `Zeroframe.exe status`
   and `Zeroframe.exe licenses`, verify the embedded notices print cleanly, and open `Zeroframe.exe` to check the
   desktop UI and **Settings → Third-party licenses** as described in
   [Prepare a public Windows release](../README.md#prepare-a-public-windows-release).
