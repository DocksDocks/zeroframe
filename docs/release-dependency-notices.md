# Windows release dependency notices

This inventory is a starting point for the self-contained win-x64 ZIP, not a claim that a particular archive has
passed review. Record the Git SHA, SDK version, resolved dependency versions, and the notice files included for each
release. Do not ship an archive with an unresolved notice or a dependency whose redistribution terms are unclear.

## What to check

| Shipped material | What to preserve and where to verify |
| --- | --- |
| ZeroFrame and the adapted Win11Debloat catalog | Keep the staged `LICENSE` and `THIRD_PARTY_NOTICES.md` together with the executables. The latter contains the Win11Debloat notice, which would otherwise live only in a source comment. |
| .NET and WPF self-contained executables and native libraries | Check the exact `Microsoft.NETCore.App.Runtime.win-x64` and `Microsoft.WindowsDesktop.App.Runtime.win-x64` versions resolved for the build. Preserve their license and third-party notice files. Consult [Microsoft's Windows license inventory](https://github.com/dotnet/core/blob/main/license-information-windows.md): it distinguishes the .NET Library License for certain files, including CoreCLR in single-file builds and some WPF DLLs, from the Windows SDK license for `D3DCompiler_47_cor3.dll` and MIT for other files. Do not substitute the source repository's MIT license for the Windows distribution terms. |
| WebView2 managed SDK and native x64 loader | Carry the copyright, conditions, and disclaimer from the [WebView2 SDK 1.0.4314.35 license](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.4314.35/License). The separately installed Evergreen Runtime is not in the ZeroFrame ZIP; the SDK assemblies and `WebView2Loader.dll` are. |
| Managed NuGet dependencies | Check [Microsoft.Data.Sqlite.Core](https://www.nuget.org/packages/Microsoft.Data.Sqlite.Core/10.0.14), [System.Management](https://www.nuget.org/packages/System.Management/10.0.14), and [System.ServiceProcess.ServiceController](https://www.nuget.org/packages/System.ServiceProcess.ServiceController/10.0.14) (MIT), and [SQLitePCLRaw.provider.winsqlite3](https://www.nuget.org/packages/SQLitePCLRaw.provider.winsqlite3/2.1.11) and resolved SQLitePCLRaw.core (Apache-2.0). Inspect transitive runtime assets including System.CodeDom and System.Diagnostics.EventLog where resolved. Copy exact license files and upstream NOTICE where supplied. The SQLite provider uses Windows' `winsqlite3.dll`; it does not ship that OS DLL. |
| Bundled UI JavaScript and CSS | Use [Vite's build report](https://v8.vite.dev/config/build-options#build-license), `ui/THIRD_PARTY_LICENSES.md`, as one input. Compare it with the emitted chunks and styles. Review the frozen versions of React, React DOM, Scheduler, Base UI and its transitive code, Effect, class-variance-authority (Apache-2.0), cn and clsx where bundled. Check CSS imported from Tailwind, shadcn and tw-animate-css, and account for shadcn components copied into source. For Lucide, retain the full [upstream license](https://github.com/lucide-icons/lucide/blob/main/LICENSE), including its Feather attribution, not just the package's license label. Build and test tools are not shipped merely because they are in the lockfile. |
| Bundled fonts | Keep the full SIL Open Font License 1.1 texts and copyright headers from the frozen installed `@fontsource-variable/geist` 5.3.0 and `@fontsource-variable/source-serif-4` 5.3.1 packages. Verify the emitted WOFF2 files, not just JavaScript module attribution. |

## Verify the extracted ZIP

1. Start from a clean checkout and frozen UI install. After publishing, use the app and CLI's
   `obj/project.assets.json` files to inventory the exact `win-x64` runtime assets, direct and transitive packages,
   and their package roots. Inspect the restored package files for exact license and notice texts. A package
   reference, SPDX identifier or `global.json` SDK minimum is not proof of which binaries were shipped.
2. Compare `ui/dist`, its Vite report, and `ui/bun.lock`. Verify exact packages for emitted JavaScript, CSS, and
   fonts and separately account for copied static assets. The report is not proof that every asset or every
   additional upstream notice was captured. The [Vite 8.3.5 collector](https://github.com/vitejs/vite/blob/v8.3.5/packages/vite/src/node/plugins/license.ts)
   looks at JavaScript chunk modules, skips output assets, and only reads one matching license file per package.
3. Put the reviewed dependency texts in a dedicated directory such as `licenses/` in a clean archive staging
   folder. Keep source, logs, local profiles, and test fixtures out of the ZIP. Preserve any license files the
   SDK already emitted; do not overwrite them with different terms. Make a fresh archive and extract it again.
4. Check the extracted file inventory and open the required notices there. Follow the
   [clean Windows smoke check](../README.md#prepare-a-public-windows-zip) on that same extracted release.
