import { beforeEach, describe, expect, it, vi } from "@effect/vitest"
import {
  catalogTweaks,
  setupChoices as catalogSetupChoices,
  suggestRemove as catalogSuggestRemove,
} from "@/bridge/catalog-fixtures.generated"
import { buildTweakFixtures, tweakPreviews } from "@/bridge/fixture-previews"
import {
  journal,
  selectionExcludes,
  selectionIncludes,
  setupChoices,
  suggestRemove,
  tweaks,
} from "@/bridge/fixtures"
import type { TweakDetails } from "@/bridge/types"

function metadataOf({
  state,
  stateReason,
  changes,
  ...metadata
}: TweakDetails) {
  return metadata
}

const idsOf = (items: readonly { id: string }[]) =>
  items.map((item) => item.id).sort()

beforeEach(() => {
  vi.stubGlobal("window", { location: { search: "" } })
  vi.resetModules()
})

async function browserBridge() {
  // Reload after installing browser globals to exercise the real entry point's lazy mock boundary.
  const { bridge } = await import("@/bridge")
  expect(bridge.kind).toBe("mock")
  return bridge
}

describe("authored catalog previews", () => {
  it("joins every catalog ID exactly once without overriding generated metadata", () => {
    expect(idsOf(tweakPreviews)).toEqual(idsOf(catalogTweaks))
    expect(new Set(tweakPreviews.map((preview) => preview.id)).size).toBe(
      catalogTweaks.length
    )
    expect(tweaks.map(metadataOf)).toEqual(catalogTweaks)
    expect(setupChoices).toEqual(catalogSetupChoices)
    expect(suggestRemove).toEqual(catalogSuggestRemove)
  })

  it("names an omitted authored preview instead of inventing a fallback", () => {
    expect(() =>
      buildTweakFixtures(
        tweakPreviews.filter(
          (preview) => preview.id !== "ads.windows-suggestions"
        )
      )
    ).toThrow(/missing: \[ads\.windows-suggestions\]/)
  })

  it("names an obsolete authored preview", () => {
    expect(() =>
      buildTweakFixtures([
        ...tweakPreviews,
        { id: "ads.obsolete-preview", changes: [] },
      ])
    ).toThrow(/extra: \[ads\.obsolete-preview\]/)
  })

  it("rejects duplicate authored IDs before a map could overwrite one", () => {
    expect(() =>
      buildTweakFixtures([
        ...tweakPreviews,
        { id: "ads.windows-suggestions", changes: [] },
      ])
    ).toThrow("Duplicate authored catalog preview: ads.windows-suggestions")
  })

  it("keeps the existing applied, pending, partial, unknown and inapplicable scenarios", () => {
    const states = new Map(tweaks.map((tweak) => [tweak.id, tweak.state]))
    expect(states.get("ads.windows-suggestions")).toBe("applied")
    expect(states.get("apps.outlook")).toBe("notApplied")
    expect(states.get("ads.search-web")).toBe("partial")
    expect(states.get("memory.compression-off")).toBe("unknown")
    expect(states.get("ads.consumer-features")).toBe("notApplicable")
  })

  it("keeps both journaled Click to Do changes attached to their split fixtures", () => {
    const entries = journal
      .flatMap((batch) => batch.entries ?? [])
      .filter((entry) => entry.tweakId.startsWith("ai.click-to-do"))
    expect(entries.map((entry) => [entry.tweakId, entry.change])).toEqual([
      ["ai.click-to-do-user", 0],
      ["ai.click-to-do", 0],
    ])
    for (const entry of entries) {
      const tweak = tweaks.find((candidate) => candidate.id === entry.tweakId)
      expect(tweak?.changes[entry.change]).toMatchObject({
        status: "satisfied",
        current: "1 (0x1)",
        target: "1 (0x1)",
      })
    }
  })
})

describe("browser catalog consumers", () => {
  it("returns the generated metadata and authored values for every tweak details request", async () => {
    const bridge = await browserBridge()
    const details = await Promise.all(
      catalogTweaks.map(({ id }) => bridge.call("tweaks.get", { id }))
    )
    expect(details.map(metadataOf)).toEqual(catalogTweaks)
    expect(details).toEqual(tweaks)
  })

  it("exposes every catalog ID and category through Optimize's three profiles", async () => {
    const bridge = await browserBridge()
    const rows = (
      await Promise.all(
        (["debloat", "competitive", "expert"] as const).map((profile) =>
          bridge.call("tweaks.list", { profile })
        )
      )
    ).flat()
    expect([...new Set(rows.map((row) => row.id))].sort()).toEqual(
      idsOf(catalogTweaks)
    )
    expect([...new Set(rows.map((row) => row.category))].sort()).toEqual(
      [...new Set(catalogTweaks.map((tweak) => tweak.category))].sort()
    )
    const metadata = new Map(catalogTweaks.map((tweak) => [tweak.id, tweak]))
    for (const row of rows) {
      const expected = metadata.get(row.id)
      expect(row, row.id).toMatchObject({
        title: expected?.title,
        description: expected?.description,
        category: expected?.category,
        evidence: expected?.evidence,
        tier: expected?.tier,
        scope: expected?.scope,
        vanguard: expected?.vanguard,
        profiles: expected?.profiles,
        requiresReboot: expected?.requiresReboot,
      })
    }
  })

  it("keeps each machine policy separate from its per-user change", async () => {
    const bridge = await browserBridge()
    for (const [id, machineChanges] of [
      ["ads.search-web", 3],
      ["ai.click-to-do", 1],
      ["ai.copilot", 1],
    ] as const) {
      const machine = await bridge.call("tweaks.get", { id })
      const user = await bridge.call("tweaks.get", { id: `${id}-user` })
      expect(machine.scope).toBe("machine")
      expect(machine.changes).toHaveLength(machineChanges)
      expect(
        machine.changes.every((change) => change.display.startsWith("HKLM\\"))
      ).toBe(true)
      expect(user.scope).toBe("user")
      expect(user.changes).toHaveLength(1)
      expect(user.changes[0]).toMatchObject({
        kind: "registry",
        status: "satisfied",
        current: "1 (0x1)",
        target: "1 (0x1)",
      })
      expect(user.changes[0]?.display).toMatch(/^HKCU\\/)
    }
  })

  it("undoes the split account policy without changing its machine policy or catalog metadata", async () => {
    const bridge = await browserBridge()
    // Read the bridge's post-reset seeds; the static imports belong to the pre-reset coverage tests.
    const seeds = await import("@/bridge/fixtures")
    const before = await bridge.call("history.list")
    const batch = before.find((item) => item.id === "20261027-014100-7c2e")
    if (batch?.lastEntry == null)
      throw new Error("The split Click to Do fixtures need a readable batch.")
    const machine = await bridge.call("tweaks.get", { id: "ai.click-to-do" })
    const account = await bridge.call("tweaks.get", {
      id: "ai.click-to-do-user",
    })
    const summary = await bridge.call("history.revert", {
      batchId: batch.id,
      lastEntry: batch.lastEntry,
      tweakIds: [account.id],
    })
    expect(summary).toMatchObject({
      restored: 1,
      errors: [],
      succeededDependents: [],
      failedDependents: [],
    })
    expect(await bridge.call("tweaks.get", { id: machine.id })).toEqual(machine)
    const undone = await bridge.call("tweaks.get", { id: account.id })
    expect(undone.changes[0]).toMatchObject({
      status: "pending",
      current: "(absent)",
      target: "1 (0x1)",
    })
    expect(metadataOf(undone)).toEqual(metadataOf(account))
    expect(seeds.tweaks.map(metadataOf)).toEqual(catalogTweaks)
    expect(seeds.tweaks.find((item) => item.id === account.id)).toEqual(account)
    expect(batch).toMatchObject({ lastEntry: 2, inEffect: 3 })
    const after = await bridge.call("history.list")
    expect(after.find((item) => item.id === batch.id)).toMatchObject({
      lastEntry: 2,
      inEffect: 2,
    })
  })

  it("offers every unanswered setup feature with generated copy and suggestions", async () => {
    const bridge = await browserBridge()
    const preview = await bridge.call("setup.preview")
    const expected = tweaks
      .filter(
        (tweak) =>
          Object.hasOwn(catalogSetupChoices, tweak.id) &&
          !selectionIncludes.includes(tweak.id) &&
          !selectionExcludes.includes(tweak.id) &&
          tweak.state !== "notApplicable"
      )
      .map((tweak) => ({
        id: tweak.id,
        title: tweak.title,
        category: tweak.category,
        loses: catalogSetupChoices[tweak.id],
        state: tweak.state,
        suggestRemove: catalogSuggestRemove.has(tweak.id),
      }))
    expect(preview.choices).toEqual(expected)
    expect(preview.choices).toContainEqual(
      expect.objectContaining({
        id: "power.hibernation-off",
        loses: "Hibernate and hybrid sleep",
        suggestRemove: false,
      })
    )
    expect(preview.choices).toContainEqual(
      expect.objectContaining({
        id: "security.unused-virtualization",
        suggestRemove: false,
      })
    )
    expect(preview.items.map((item) => item.id)).not.toContain(
      "power.hibernation-off"
    )
    expect(preview.items.map((item) => item.id)).not.toContain(
      "security.unused-virtualization"
    )
  })

  it("adds hibernation and VM removal only after an explicit setup answer", async () => {
    const bridge = await browserBridge()
    await bridge.call("setup.answer", {
      remove: ["power.hibernation-off", "security.unused-virtualization"],
      keep: [],
    })
    const preview = await bridge.call("setup.preview")
    expect(preview.items.map((item) => item.id)).toEqual(
      expect.arrayContaining([
        "power.fast-startup-off",
        "power.hibernation-off",
        "security.unused-virtualization",
      ])
    )
    expect(preview.choices.map((choice) => choice.id)).not.toContain(
      "power.hibernation-off"
    )
    expect(preview.choices.map((choice) => choice.id)).not.toContain(
      "security.unused-virtualization"
    )
  })
})
