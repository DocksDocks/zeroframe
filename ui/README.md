# Zeroframe UI

React, TypeScript, Vite, Tailwind CSS, and shadcn/ui (on Base UI) frontend hosted in WebView2 by `Zeroframe.App`.

See the root [README.md](../README.md) for project requirements, architecture, and build/test workflows, and [CONTRIBUTING.md](../CONTRIBUTING.md) for contribution guidelines.

## Scripts

Install locked dependencies from the repository root using the Bun version in [`.bun-version`](.bun-version):

```powershell
bun install --cwd ui --frozen-lockfile --ignore-scripts
```

Run scripts from [`package.json`](package.json) with `--cwd ui` placed after `run`:

- `bun run --cwd ui dev` — start the Vite dev server on `http://localhost:5173`
- `bun run --cwd ui typecheck` — TypeScript check (`bun check --no-script`)
- `bun run --cwd ui typecheck:effect` — scoped Effect diagnostics
- `bun run --cwd ui lint` — type-aware oxlint check
- `bun run --cwd ui format` — format with `bun fmt --no-script` (use `bun --cwd ui fmt --no-script --check` to verify)
- `bun run --cwd ui test` — run Vitest unit tests
- `bun run --cwd ui build` — typecheck and bundle `ui/dist`
- `bun run --cwd ui build:bundle` — bundle `ui/dist` only (used by `scripts/gates.ps1` after typecheck)
- `bun run --cwd ui preview` — preview the built bundle

## Browser fixture preview (`?mock=1`)

For UI iteration without the Windows desktop host, start `bun run --cwd ui dev` and open:

```text
http://localhost:5173/?mock=1
```

`?mock=1` is a development-only flag that serves fictional fixture data and bypasses `chrome.webview` (for example in embedded browser previews). Production builds ignore the flag, and ordinary browsers without `chrome.webview` fall back to fixtures automatically. Mock mode does not exercise the Windows backend.

## Generated bridge files

- `src/bridge/contract.ts` is generated from `src/Zeroframe.Host/Contract.cs`.
- `src/bridge/catalog-fixtures.generated.ts` is generated from `TweakCatalog.LoadEmbedded()`.

See [Build and test](../README.md#build-and-test) for the commands that regenerate both files.
