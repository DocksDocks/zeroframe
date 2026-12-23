import { availableParallelism } from "node:os"
import { resolve } from "node:path"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vitest/config"

// bun run test starts Vitest on Bun, and its workers inherit it. Started any other way, it would run on Node.
if (!process.versions.bun) {
  throw new Error("Run the UI tests with bun run test: they run on Bun.")
}

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": resolve(import.meta.dirname, "./src"),
    },
  },
  test: {
    include: ["test/**/*.test.{ts,tsx}"],
    environment: "node",
    pool: "forks",
    maxWorkers:
      Number(process.env.VITEST_MAX_WORKERS) ||
      Math.min(4, availableParallelism()),
    isolate: true,
    sequence: { concurrent: false },
    testTimeout: 10_000,
    // Each test starts with the real globals and no spies left over from the one before.
    unstubGlobals: true,
    restoreMocks: true,
  },
})
