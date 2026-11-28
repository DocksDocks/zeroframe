import { defineConfig, mergeConfig } from "vitest/config"
import viteConfig from "./vite.config.ts"

// bun run test starts Vitest on Bun, and its workers inherit it. Started any other way, it would run on Node.
if (!process.versions.bun) {
  throw new Error("Run the UI tests with bun run test: they run on Bun.")
}

// The app's own config, so tests resolve @/ as the app does.
export default mergeConfig(
  viteConfig,
  defineConfig({
    test: {
      include: ["test/**/*.test.{ts,tsx}"],
      environment: "node",
      pool: "forks",
      maxWorkers: 2,
      isolate: true,
      sequence: { concurrent: false },
      testTimeout: 10_000,
      // Each test starts with the real globals and no spies left over from the one before.
      unstubGlobals: true,
      restoreMocks: true,
    },
  })
)
