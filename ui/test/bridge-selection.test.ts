import { afterEach, beforeEach, describe, expect, it, vi } from "@effect/vitest"

import { fakeHost } from "./fake-host"

// Selection happens at module load, so dynamic imports must follow each test's host and DEV setup.
beforeEach(() => {
  vi.resetModules()
  vi.useFakeTimers()
})

afterEach(() => {
  vi.clearAllTimers()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.unstubAllEnvs()
  vi.resetModules()
})

describe("bridge selection", () => {
  it("serves dev fixtures without sending embedded-host RPC", async () => {
    vi.stubEnv("DEV", true)
    const fake = fakeHost()
    vi.stubGlobal("window", {
      location: { search: "?mock=1" },
      chrome: { webview: fake.host },
    })
    const { bridge } = await import("@/bridge")

    const details = bridge.call("tweaks.get", {
      id: "ads.windows-suggestions",
    })
    expect(fake.posted).toEqual([])
    expect(fake.listeners.size).toBe(0)
    await vi.runAllTimersAsync()
    await expect(details).resolves.toMatchObject({
      id: "ads.windows-suggestions",
      state: "applied",
      changes: expect.arrayContaining([
        expect.objectContaining({ status: "satisfied" }),
      ]),
    })
  })

  it.each([
    { dev: true, search: "" },
    { dev: true, search: "?mock=0" },
    { dev: true, search: "?mock=true" },
    { dev: false, search: "?mock=1" },
  ])("uses the host for DEV=$dev and '$search'", async ({ dev, search }) => {
    vi.stubEnv("DEV", dev)
    const fake = fakeHost()
    vi.stubGlobal("window", {
      location: { search },
      chrome: { webview: fake.host },
    })
    const { bridge } = await import("@/bridge")

    const rows = bridge.call("tweaks.list", { profile: "debloat" })
    expect(fake.posted).toEqual([
      {
        id: fake.idOf(0),
        method: "tweaks.list",
        params: { profile: "debloat" },
      },
    ])
    fake.send({ id: fake.idOf(0), result: [] })
    await expect(rows).resolves.toEqual([])
  })

  it.each([true, false])("uses browser fixtures with DEV=%s", async (dev) => {
    vi.stubEnv("DEV", dev)
    vi.stubGlobal("window", { location: { search: "" } })
    const { bridge } = await import("@/bridge")

    const details = bridge.call("tweaks.get", {
      id: "ads.windows-suggestions",
    })
    await vi.runAllTimersAsync()
    await expect(details).resolves.toMatchObject({
      id: "ads.windows-suggestions",
      state: "applied",
    })
  })
})
