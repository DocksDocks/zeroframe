import { readFileSync } from "node:fs"
import { expect, it } from "@effect/vitest"

function parseVersion(version: string | undefined) {
  if (version === undefined) throw new Error("Bun version is missing.")
  const [major, minor, patch] = version.split(".").map(Number)
  if (major === undefined || minor === undefined || patch === undefined)
    throw new Error(
      `Bun version "${version}" must have major, minor and patch components.`
    )
  return { major, minor, patch }
}

it("runs on a stable Bun release in the series .bun-version pins", () => {
  const actual = process.versions.bun
  expect(actual, "Vitest workers must run on Bun, not Node").toBeDefined()
  expect(actual, "Use a stable Bun, not a canary").toMatch(/^\d+\.\d+\.\d+$/)

  const pin = readFileSync(
    new URL("../.bun-version", import.meta.url),
    "utf8"
  ).trim()
  expect(pin, "Pin an exact Bun release").toMatch(/^\d+\.\d+\.\d+$/)

  const { major, minor, patch } = parseVersion(pin)
  const actualVersion = parseVersion(actual)
  expect(actualVersion.major).toBe(major)
  expect(actualVersion.minor).toBe(minor)
  expect(actualVersion.patch).toBeGreaterThanOrEqual(patch)
})
