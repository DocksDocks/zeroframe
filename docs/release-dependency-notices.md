# Windows release dependency notices

This inventory is a starting point for the self-contained win-x64 ZIP, not a claim that a particular archive has
passed review. Record the Git SHA, SDK version, resolved dependency versions, and the notice files included for each
release. Do not ship an archive with an unresolved notice or a dependency whose redistribution terms are unclear.

## What to check

| Shipped material | What to preserve and where to verify |
| --- | --- |
| Zeroframe and the adapted Win11Debloat catalog | Keep the staged `LICENSE` and `THIRD_PARTY_NOTICES.md` together with the executables. The latter contains the Win11Debloat notice, which would otherwise live only in a source comment. |
| .NET and WPF self-contained executables and native libraries | Check the exact `Microsoft.NETCore.App.Runtime.win-x64` and `Microsoft.WindowsDesktop.App.Runtime.win-x64` versions resolved for the build. Preserve their license and third-party notice files. Consult [Microsoft's Windows license inventory](https://github.com/dotnet/core/blob/main/license-information-windows.md): it distinguishes the .NET Library License for certain files, including CoreCLR in single-file builds and some WPF DLLs, from the Windows SDK license for `D3DCompiler_47_cor3.dll` and MIT for other files. Do not substitute the source repository's MIT license for the Windows distribution terms. |
| WebView2 managed SDK and native x64 loader | Carry the copyright, conditions, and disclaimer from the [WebView2 SDK 1.0.4402.50 license](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.4402.50/License). The separately installed Evergreen Runtime is not in the Zeroframe ZIP; the SDK assemblies and `WebView2Loader.dll` are. |
| Managed NuGet dependencies | Check [Microsoft.Data.Sqlite.Core](https://www.nuget.org/packages/Microsoft.Data.Sqlite.Core/10.0.16), [System.Management](https://www.nuget.org/packages/System.Management/10.0.16), and [System.ServiceProcess.ServiceController](https://www.nuget.org/packages/System.ServiceProcess.ServiceController/10.0.16) (MIT), and [SQLitePCLRaw.provider.winsqlite3](https://www.nuget.org/packages/SQLitePCLRaw.provider.winsqlite3/2.1.11) and resolved SQLitePCLRaw.core (Apache-2.0). Inspect transitive runtime assets including System.CodeDom and System.Diagnostics.EventLog where resolved. Copy exact license files and upstream NOTICE where supplied. The SQLite provider uses Windows' `winsqlite3.dll`; it does not ship that OS DLL. |
| Bundled UI JavaScript and CSS | Use [Vite's build report](https://v8.vite.dev/config/build-options#build-license), `ui/THIRD_PARTY_LICENSES.md`, as one input. Compare it with the emitted chunks and styles. Review the frozen versions of React, React DOM, Scheduler, Base UI and its transitive code, Effect, class-variance-authority (Apache-2.0), cn and clsx where bundled. Check CSS imported from Tailwind, shadcn and tw-animate-css, and account for shadcn components copied into source. For Lucide, retain the full [upstream license](https://github.com/lucide-icons/lucide/blob/main/LICENSE), including its Feather attribution, not just the package's license label. Build and test tools are not shipped merely because they are in the lockfile. |
| Bundled fonts | Keep the full SIL Open Font License 1.1 texts and copyright headers from the frozen installed `@fontsource-variable/geist` 5.3.1 and `@fontsource-variable/source-serif-4` 5.3.2 packages. Verify the emitted WOFF2 files, not just JavaScript module attribution. |

## Automated staging in `scripts/publish.ps1`

`scripts/publish.ps1` calls `Copy-PublishDependencyNotices` (from `scripts/publish-output.ps1`) after publishing both
executables and before writing `.zeroframe-publish`:

- Parses `src/Zeroframe.App/obj/project.assets.json` and `src/Zeroframe.Cli/obj/project.assets.json` (read-only) to
  stage `licenses/dotnet/`:
  - Always copies `assets/licenses/DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt`.
  - Copies `LICENSE*`, `NOTICE*`, and `THIRD-PARTY-NOTICES*` from only the referenced `win-x64` runtime packs
    (`Microsoft.NETCore.App.Runtime.win-x64`, `Microsoft.WindowsDesktop.App.Runtime.win-x64`), excluding unreferenced
    packs such as `Microsoft.AspNetCore.App.Runtime.win-x64`.
  - Copies per-package license and notice files for shipped `win-x64` NuGet packages (excluding project references and
    build-only packages such as `Microsoft.NET.ILLink.Tasks`), deduplicating byte-identical `THIRD-PARTY-NOTICES.TXT`
    files into `licenses/dotnet/dotnet-packages-THIRD-PARTY-NOTICES.TXT`, and staging checked-in texts from
    `assets/licenses/` (`MIT-Microsoft.txt`, `Apache-2.0.txt`) only when `.nuspec` declares a supported SPDX expression
    and Microsoft attribution (for MIT). Fails closed on unmapped expressions or missing license files.
- Stages supplemental UI notices into `licenses/ui/` from `ui/node_modules` for bundled fonts
  (`@fontsource-variable/geist`, `@fontsource-variable/source-serif-4`), CSS packages (`tailwindcss`,
  `tw-animate-css`, `shadcn`), and `effect`'s `THIRD_PARTY_NOTICES.md`. Fails closed if any bundled `.woff2` file under
  `ui/assets/` does not match a staged font family or if `ui/THIRD_PARTY_LICENSES.md` lacks `lucide-react` / `Feather`
  attribution.
- Writes `licenses/INVENTORY.txt` with the Git SHA, `.NET` SDK version, resolved runtime packs, shipped NuGet packages
  (including `.nuspec` copyright lines), staged UI notices, and a pointer to `ui/THIRD_PARTY_LICENSES.md`.

`scripts/publish.ps1` enables `-p:EnableCompressionInSingleFile=true` by default (pass `-NoCompress` to disable it).
Use `scripts/bench-publish.ps1` (optionally with `-IncludeReadyToRun`) to benchmark folder/ZIP size and `zeroframe.exe`
`status`/`plan` startup latency across packaging variants in an isolated temp folder.

## Verify the extracted ZIP

1. Start from a clean checkout and frozen UI install. Run `scripts/publish.ps1` into a new output folder and inspect
   the generated `licenses/INVENTORY.txt` against `src/Zeroframe.App/obj/project.assets.json` and
   `src/Zeroframe.Cli/obj/project.assets.json`. A package reference, SPDX identifier or `global.json` SDK minimum is not
   proof of which binaries were shipped.
2. Compare `ui/dist`, its Vite report (`ui/THIRD_PARTY_LICENSES.md`), `licenses/ui/`, and `ui/bun.lock`. Verify exact
   packages for emitted JavaScript, CSS, and fonts and separately account for copied static assets. The report is not
   proof that every asset or every additional upstream notice was captured. The
   [Vite 8.4.5 collector](https://github.com/vitejs/vite/blob/v8.4.5/packages/vite/src/node/plugins/license.ts) looks at
   JavaScript chunk modules, skips output assets, and only reads one matching license file per package.
3. Verify that `licenses/` and the root notices (`LICENSE`, `THIRD_PARTY_NOTICES.md`) are present in the clean publish
   folder, with source, logs, local profiles, and test fixtures kept out of the ZIP. Preserve any license files the SDK
   already emitted; do not overwrite them with different terms. Make a fresh archive and extract it again.
4. Check the extracted file inventory and open the required notices there. Follow the
   [clean Windows smoke check](../README.md#prepare-a-public-windows-zip) on that same extracted release.
