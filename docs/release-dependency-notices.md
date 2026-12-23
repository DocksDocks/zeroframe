# Windows release dependency notices

This inventory is a starting point for the self-contained win-x64 ZIP, not a claim that a particular archive has
passed review. Record the Git SHA, .NET SDK version, resolved dependency versions, and the notice files included for
each release. Do not ship an archive with an unresolved notice or a dependency whose redistribution terms are unclear.

## What to check

| Shipped material | What to preserve and where to verify |
| --- | --- |
| Zeroframe and root third-party notices | Keep the staged `LICENSE` and `THIRD_PARTY_NOTICES.md` together with the executables. `THIRD_PARTY_NOTICES.md` preserves the MIT notices for Win11Debloat, docks-kit, NVIDIA Profile Inspector, and [`anomalyco/rune`](https://github.com/anomalyco/rune). |
| Native desktop app (`Zeroframe.App.exe`, Rust + Rune) | Review external normal (runtime) dependencies of `zeroframe-app` resolved from [Cargo.lock](../Cargo.lock) via `cargo metadata --locked --format-version 1 --filter-platform <triple>` (excluding workspace crates and dev/build-only dependencies). This includes `anomalyco/rune` (`rune-*` crates, including `rune-svg` under `MIT AND BSD-3-Clause` and `rune-text-fonts` under `MIT AND OFL-1.1`) and its transitive crates. Verify every resolved crate has an allowed permissive SPDX expression (or reviewed `license_file`) and that on-disk `LICENSE*`, `COPYING*`, `UNLICENSE*`, and `NOTICE*` files are staged under `licenses/rust/`, with SPDX-only crates recorded in `licenses/rust/SPDX_MANIFEST.txt`. |
| .NET 10 self-contained CLI (`zeroframe.exe`) | Check the exact `Microsoft.NETCore.App.Runtime.win-x64` version resolved in `src/Zeroframe.Cli/obj/project.assets.json`. Preserve its license and third-party notice files alongside `assets/licenses/DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt`. Consult [Microsoft's Windows license inventory](https://github.com/dotnet/core/blob/main/license-information-windows.md): it distinguishes the Microsoft .NET Library License for certain Windows binaries (including single-file CoreCLR host/runtime components) from MIT for other files. Do not substitute the source repository's MIT license for the Windows distribution terms. |
| Managed NuGet dependencies (`zeroframe.exe`) | Check `Microsoft.Data.Sqlite.Core`, `System.Management`, `System.ServiceProcess.ServiceController` (MIT), `SQLitePCLRaw.provider.winsqlite3`, and resolved `SQLitePCLRaw.core` (Apache-2.0), plus transitive runtime assets including `System.CodeDom` and `System.Diagnostics.EventLog` where resolved. Copy exact license files and upstream `NOTICE` / `THIRD-PARTY-NOTICES` files where supplied. The SQLite provider uses Windows' `winsqlite3.dll`; it does not ship that OS DLL. |

## Automated staging in `scripts/publish.ps1`

`scripts/publish.ps1` calls `Copy-PublishNotices`, `Copy-PublishDependencyNotices`, and `Copy-PublishRustNotices`
(from `scripts/publish-output.ps1`) after building `Zeroframe.App.exe` and publishing `zeroframe.exe`, and before
writing `.zeroframe-publish`:

- **Root notices**: copies `LICENSE` and `THIRD_PARTY_NOTICES.md` byte-for-byte into the publish root.
- **`.NET` notices (`Copy-PublishDependencyNotices` -> `licenses/dotnet/`)**:
  - Parses `src/Zeroframe.Cli/obj/project.assets.json` (read-only).
  - Always copies `assets/licenses/DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt`.
  - Copies `LICENSE*`, `NOTICE*`, and `THIRD-PARTY-NOTICES*` from only the referenced `win-x64` runtime pack
    (`Microsoft.NETCore.App.Runtime.win-x64`), excluding unreferenced packs such as
    `Microsoft.AspNetCore.App.Runtime.win-x64`.
  - Copies per-package license and notice files for shipped `win-x64` NuGet packages (excluding project references and
    build-only packages such as `Microsoft.NET.ILLink.Tasks`), deduplicating byte-identical `THIRD-PARTY-NOTICES.TXT`
    files into `licenses/dotnet/dotnet-packages-THIRD-PARTY-NOTICES.TXT`, and staging checked-in texts from
    `assets/licenses/` (`MIT-Microsoft.txt`, `Apache-2.0.txt`) only when `.nuspec` declares a supported SPDX expression
    and Microsoft copyright attribution (for MIT). Fails closed on unmapped expressions or missing license files.
- **Rust notices (`Copy-PublishRustNotices` -> `licenses/rust/`)**:
  - Runs `cargo metadata --manifest-path Cargo.toml --locked --format-version 1 --filter-platform <triple>` (captured as
    UTF-8) and walks only normal (runtime) dependencies reachable from `zeroframe-app`, excluding workspace members and
    dev-only or build-only dependencies.
  - Enforces a permissive SPDX license token allowlist (failing closed on copyleft, unknown, or malformed expressions,
    or crates lacking both `license` and `license_file`).
  - Validates `license_file` relative paths against traversal, rooted paths, and reparse points inside the crate's
    manifest directory; stages declared `license_file` and on-disk `LICENSE*`, `COPYING*`, `UNLICENSE*`, and `NOTICE*`
    files under `licenses/rust/<crate>-<version>/`, deduplicating by resolved full path.
  - Records crates that have an allowed SPDX expression without on-disk license files inside their manifest directory
    (for example, git workspace members of `anomalyco/rune`, whose MIT notice also lives in `THIRD_PARTY_NOTICES.md`)
    in `licenses/rust/SPDX_MANIFEST.txt`.
- **Combined inventory (`licenses/INVENTORY.txt`)**: writes the Git SHA, `.NET` SDK version, `[Runtime Packs]`,
  `[NuGet Packages]` (including `.nuspec` copyright lines), and `[Rust Crates]` with each crate's license, source, and
  staged notice paths.

`scripts/publish.ps1` enables `-p:EnableCompressionInSingleFile=true` by default (pass `-NoCompress` to disable it)
and refuses to stage legacy WebView2 (`WebView2Loader.dll`) or `ui\` artifacts. Use `scripts/bench-publish.ps1`
(optionally with `-IncludeReadyToRun`) to benchmark folder/ZIP size and `zeroframe.exe` `status`/`plan` startup latency
across packaging variants in an isolated temp folder.

## Verify the extracted ZIP

1. Start from a clean checkout with the pinned Rust toolchain (`rust-toolchain.toml`) and `.NET 10` SDK (`global.json`).
   Run `scripts/publish.ps1 -Zip publish\Zeroframe-win-x64.zip` into a new output folder and inspect the generated
   `licenses/INVENTORY.txt` against `src/Zeroframe.Cli/obj/project.assets.json` and `Cargo.lock`. A package reference,
   SPDX identifier, or `global.json` SDK minimum alone is not proof of which binaries were shipped.
2. Verify `licenses/rust/` and `licenses/rust/SPDX_MANIFEST.txt` against `Cargo.lock` and `THIRD_PARTY_NOTICES.md`
   (including `anomalyco/rune` and `rune-text-fonts`'s `OFL-1.1` attribution). Confirm no crate with an unreviewed or
   disallowed license slipped into the normal runtime graph.
3. Verify that `licenses/`, `LICENSE`, and `THIRD_PARTY_NOTICES.md` are present in the clean publish folder, with
   source, logs, local profiles, test fixtures, and `.zeroframe-publish` kept out of the ZIP. Preserve any license
   files the SDK already emitted; do not overwrite them with different terms.
4. Extract `Zeroframe-win-x64.zip` into a fresh folder, check the extracted file inventory and notices there, and
   follow the [clean Windows smoke check](../README.md#prepare-a-public-windows-zip) on that same extracted release.
