import { afterEach, beforeEach, describe, expect, it, vi } from "@effect/vitest"
import type { JournalBatch, JournalEntry } from "@/bridge/fixtures"
import type { Bridge, HistoryBatch, TweakDetails } from "@/bridge/types"

function tweak(
  id: string,
  dependsOn: string[] = [],
  pending = false
): TweakDetails {
  return {
    id,
    title: `Current ${id}`,
    category: "power",
    description: `Change ${id}`,
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    scope: "machine",
    requiresReboot: false,
    state: pending ? "notApplied" : "applied",
    stateReason: null,
    profiles: ["competitive"],
    changes: [
      {
        kind: "registry",
        display: `Setting ${id}`,
        status: pending ? "pending" : "satisfied",
        current: pending ? `before ${id}` : `after ${id}`,
        target: `after ${id}`,
        note: null,
      },
    ],
    evidenceNote: "Fake-backed mock fixture.",
    undoNote: "Restores the captured value.",
    sources: [],
    dependsOn,
  }
}

function entry(
  seq: number,
  tweakId: string,
  overrides: Partial<JournalEntry> = {}
): JournalEntry {
  return {
    seq,
    tweakId,
    title: `Historical ${tweakId}`,
    change: 0,
    before: { status: "pending", current: `before ${tweakId}` },
    status: "applied",
    ...overrides,
  }
}

function batch(
  id: string,
  entries: JournalEntry[] | null,
  overrides: Partial<JournalBatch> = {}
): JournalBatch {
  return {
    id,
    kind: "tweaks",
    appliedAt: "2026-10-27T01:41:00Z",
    restorePoint: true,
    entries,
    ...(entries === null
      ? { counts: { changes: 1, inEffect: 1, undoFailed: 0 } }
      : {}),
    ...overrides,
  }
}

const graph = () => [
  tweak("root"),
  tweak("middle", ["root"]),
  tweak("dependent", ["middle"]),
]

async function load(journal: JournalBatch[], tweaks = graph(), search = "") {
  vi.resetModules()
  vi.stubGlobal("window", { location: { search } })
  // Import after resetting modules: the mock captures window's account/admin flags at module initialization.
  const fixtures = await import("@/bridge/fixtures")
  fixtures.journal.splice(0, fixtures.journal.length, ...journal)
  fixtures.tweaks.splice(0, fixtures.tweaks.length, ...tweaks)
  const { createMockBridge } = await import("@/bridge/mock")
  return createMockBridge()
}

/** Attach both handlers before advancing timers, including for deliberately rejected requests. */
async function settle<T>(request: Promise<T>): Promise<T> {
  const pending = request.then(
    (value) => ({ value }),
    (error: unknown) => ({ error })
  )
  await vi.runAllTimersAsync()
  const outcome = await pending
  if ("error" in outcome) throw outcome.error
  return outcome.value
}

function confirmed(batches: readonly HistoryBatch[]) {
  return {
    batches: batches
      .filter((b) => b.inEffect > 0)
      .map((b) => ({ batchId: b.id, lastEntry: b.lastEntry })),
  }
}

/** Exercise malformed wire input without weakening the typed Bridge API. */
function rawRequest(
  bridge: Bridge,
  method: string,
  params?: unknown
): Promise<unknown> {
  return Promise.resolve(
    Reflect.apply(
      bridge.call,
      undefined,
      params === undefined ? [method] : [method, params]
    )
  )
}

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  vi.useRealTimers()
})

describe("mock history snapshots", () => {
  it("uses every sequence for the extent but omits rolled-back work from counts", async () => {
    const bridge = await load([
      batch("b1", [
        entry(0, "root"),
        entry(1, "dependent", { status: "failed" }),
        entry(2, "dependent", { status: "rolledBack" }),
      ]),
      batch("unreadable", null),
      batch("empty", []),
    ])
    const history = await settle(bridge.call("history.list"))
    expect(history).toMatchObject([
      {
        id: "b1",
        lastEntry: 2,
        changes: 2,
        inEffect: 1,
        undoFailed: 1,
        tweaks: [
          { id: "root", title: "Historical root", undoWith: [] },
          { id: "dependent", changes: 1, inEffect: 0, undoWith: [] },
        ],
      },
      { id: "unreadable", readable: false, lastEntry: null, tweaks: [] },
    ])
    const result = await settle(
      bridge.call("history.revert", { batchId: "empty", lastEntry: -1 })
    )
    expect(result).toMatchObject({
      restored: 0,
      succeededDependents: [],
      failedDependents: [],
    })
  })

  it("keeps history, request, reply and event snapshots detached from live state", async () => {
    const bridge = await load([
      batch("b1", [entry(0, "root"), entry(1, "dependent")]),
    ])
    const history = await settle(bridge.call("history.list"))
    expect(history[0]?.tweaks[0]?.undoWith).toEqual(["dependent"])
    const tweakIds = ["root"]
    bridge.on("undo.finished", (status) => {
      if (status.summary) Reflect.set(status.summary, "restored", 999)
    })
    const pending = bridge.call("history.revert", {
      batchId: "b1",
      lastEntry: 1,
      tweakIds,
    })
    tweakIds.splice(0, 1, "missing")
    const result = await settle(pending)
    expect(result.restored).toBe(2)
    expect(history[0]?.inEffect).toBe(2)
    expect(history[0]?.tweaks[0]?.undoWith).toEqual(["dependent"])
    Reflect.set(result, "restored", 999)
    const status = await settle(bridge.call("changes.status"))
    expect(status.undo?.summary?.restored).toBe(2)
    const after = await settle(bridge.call("history.list"))
    expect(after[0]).toMatchObject({ lastEntry: 1, inEffect: 0 })
    expect(after[0]?.tweaks[0]?.undoWith).toEqual([])
    const root = await settle(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("before root")
  })
})

describe("mock named-batch confirmation", () => {
  it("accepts a confirmed zero extent and never defaults a missing token to zero", async () => {
    const bridge = await load([batch("b1", [entry(0, "root")])])
    for (const params of [
      { batchId: "b1" },
      { batchId: "b1", lastEntry: null },
      { batchId: "b1", lastEntry: -2 },
      { batchId: "b1", lastEntry: 0.5 },
      { lastEntry: 0 },
    ]) {
      await expect(
        settle(rawRequest(bridge, "history.revert", params))
      ).rejects.toMatchObject({ code: "invalidParams" })
    }
    const history = await settle(bridge.call("history.list"))
    expect(history[0]?.inEffect).toBe(1)
    const result = await settle(
      bridge.call("history.revert", { batchId: "b1", lastEntry: 0 })
    )
    expect(result.restored).toBe(1)
  })

  it.each([false, true])(
    "rejects a growing batch after its preview (targeted=%s)",
    async (targeted) => {
      const bridge = await load(
        [],
        [tweak("root", [], true), tweak("dependent", ["root"], true)]
      )
      const applying = bridge.call("plan.apply", {
        tweakIds: ["dependent"],
        skipRestorePoint: true,
      })
      await vi.advanceTimersByTimeAsync(500)
      const started = await applying
      const previewRequest = bridge.call("history.list")
      await vi.advanceTimersByTimeAsync(300)
      const preview = await previewRequest
      expect(preview[0]).toMatchObject({ lastEntry: 0, inEffect: 1 })
      await vi.runAllTimersAsync()
      await expect(
        settle(
          bridge.call("history.revert", {
            batchId: started.batchId,
            lastEntry: 0,
            ...(targeted ? { tweakIds: ["root"] } : {}),
          })
        )
      ).rejects.toMatchObject({
        code: "historyChanged",
        message: expect.stringMatching(/refresh/i),
      })
      const after = await settle(bridge.call("history.list"))
      expect(after[0]).toMatchObject({ lastEntry: 1, inEffect: 2 })
      expect(preview[0]).toMatchObject({ lastEntry: 0, inEffect: 1 })
      const root = await settle(bridge.call("tweaks.get", { id: "root" }))
      expect(root.changes[0]?.current).toBe("after root")
    }
  )

  it.each(["session", "probe"] as const)(
    "refuses a %s batch without exposing it in History",
    async (kind) => {
      const bridge = await load([
        batch("private", [entry(0, "root")], { kind }),
      ])
      expect(await settle(bridge.call("history.list"))).toEqual([])
      await expect(
        settle(
          bridge.call("history.revert", { batchId: "private", lastEntry: 0 })
        )
      ).rejects.toMatchObject({ code: "invalidParams" })
      const root = await settle(bridge.call("tweaks.get", { id: "root" }))
      expect(root.changes[0]?.current).toBe("after root")
    }
  )
})

describe("mock dependent undo", () => {
  it("traverses missing intermediate entries and never crosses batch boundaries", async () => {
    const bridge = await load([
      batch("b1", [entry(0, "root"), entry(1, "dependent")]),
      batch("b0", [entry(0, "dependent")]),
    ])
    const result = await settle(
      bridge.call("history.revert", {
        batchId: "b1",
        lastEntry: 1,
        tweakIds: ["root"],
      })
    )
    expect(result).toMatchObject({
      restored: 2,
      succeededDependents: [{ id: "dependent", title: "Historical dependent" }],
      failedDependents: [],
    })
    const after = await settle(bridge.call("history.list"))
    expect(after.map((b) => b.inEffect)).toEqual([0, 1])
  })

  it("reports partial dependent failure and preserves the prerequisite snapshot", async () => {
    const bridge = await load([
      batch("b1", [
        entry(0, "root"),
        entry(1, "dependent"),
        entry(2, "dependent", { undoError: "Still held by a game session." }),
      ]),
    ])
    const result = await settle(
      bridge.call("history.revert", {
        batchId: "b1",
        lastEntry: 2,
        tweakIds: ["root"],
      })
    )
    expect(result).toMatchObject({
      restored: 1,
      succeededDependents: [],
      failedDependents: [{ id: "dependent", title: "Historical dependent" }],
    })
    expect(result.errors).toContain(
      "Setting root: Undo dependent first: its changes still need undo."
    )
    const root = await settle(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("after root")
    const history = await settle(bridge.call("history.list"))
    expect(history[0]).toMatchObject({ inEffect: 2, undoFailed: 2 })
  })

  it("retries an auto-added dependent even when the requested prerequisite is already undone", async () => {
    const bridge = await load([
      batch("b1", [
        entry(0, "root", { status: "reverted" }),
        entry(1, "dependent"),
      ]),
    ])
    const result = await settle(
      bridge.call("history.revert", {
        batchId: "b1",
        lastEntry: 1,
        tweakIds: ["root"],
      })
    )
    expect(result).toMatchObject({
      restored: 1,
      succeededDependents: [{ id: "dependent", title: "Historical dependent" }],
      failedDependents: [],
    })
  })

  it("keeps other-account details and reports the skipped dependent as failed", async () => {
    const own: TweakDetails = {
      ...tweak("dependent", ["root"]),
      scope: "user",
    }
    const bridge = await load(
      [batch("b1", [entry(0, "root"), entry(1, "dependent")])],
      [tweak("root"), own],
      "?account=other"
    )
    const result = await settle(
      bridge.call("history.revert", {
        batchId: "b1",
        lastEntry: 1,
        tweakIds: ["root"],
      })
    )
    expect(result.restored).toBe(0)
    expect(result.failedDependents).toEqual([
      { id: "dependent", title: "Historical dependent" },
    ])
    expect(result.otherAccounts).toHaveLength(1)
    const root = await settle(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("after root")
  })

  it("reports intentionally kept drivers without counting a snapshot restoration", async () => {
    const bridge = await load(
      [batch("b1", [entry(0, "root"), entry(1, "drivers.amd-psp")])],
      [tweak("root"), tweak("drivers.amd-psp", ["root"])]
    )
    const result = await settle(
      bridge.call("history.revert", {
        batchId: "b1",
        lastEntry: 1,
        tweakIds: ["root"],
      })
    )
    expect(result).toMatchObject({
      restored: 1,
      succeededDependents: [
        { id: "drivers.amd-psp", title: "Historical drivers.amd-psp" },
      ],
      failedDependents: [],
    })
    expect(result.kept).toHaveLength(1)
    const driver = await settle(
      bridge.call("tweaks.get", { id: "drivers.amd-psp" })
    )
    expect(driver.changes[0]?.current).toBe("after drivers.amd-psp")
  })

  it("preserves whole-batch restoration when a dependent fails", async () => {
    const bridge = await load([
      batch("b1", [
        entry(0, "root"),
        entry(1, "dependent", { undoError: "Failed." }),
      ]),
    ])
    const result = await settle(
      bridge.call("history.revert", { batchId: "b1", lastEntry: 1 })
    )
    expect(result).toMatchObject({
      restored: 1,
      succeededDependents: [],
      failedDependents: [],
    })
    const root = await settle(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("before root")
  })
})

describe("mock complete-set confirmation", () => {
  it("rejects a newly active batch before restoring an earlier snapshot", async () => {
    const bridge = await load(
      [batch("b1", [entry(0, "root")])],
      [tweak("root"), tweak("new", [], true)]
    )
    const preview = await settle(bridge.call("history.list"))
    await settle(
      bridge.call("plan.apply", { tweakIds: ["new"], skipRestorePoint: true })
    )
    const before = await settle(bridge.call("history.list"))
    await expect(
      settle(bridge.call("history.revertAll", confirmed(preview)))
    ).rejects.toMatchObject({ code: "historyChanged" })
    expect(await settle(bridge.call("history.list"))).toEqual(before)
    const root = await settle(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("after root")
  })

  it("validates every batch before undo and rejects extent and readability changes", async () => {
    const bridge = await load([
      batch("newest", [entry(0, "root")], {
        appliedAt: "2026-10-29T01:41:00Z",
      }),
      batch("older", [entry(0, "dependent")], {
        appliedAt: "2026-10-28T01:41:00Z",
      }),
      batch("unreadable", null),
    ])
    const preview = await settle(bridge.call("history.list"))
    for (const changed of [
      { batchId: "older", lastEntry: 1 },
      { batchId: "older", lastEntry: null },
      { batchId: "unreadable", lastEntry: 0 },
    ]) {
      const params = confirmed(preview)
      params.batches = params.batches.map((b) =>
        b.batchId === changed.batchId ? changed : b
      )
      await expect(
        settle(bridge.call("history.revertAll", params))
      ).rejects.toMatchObject({ code: "historyChanged" })
      expect(await settle(bridge.call("history.list"))).toEqual(preview)
    }
  })

  it("allows already-undone and missing batches to shrink the scope and keeps unreadable errors", async () => {
    const bridge = await load([
      batch("b1", [entry(0, "root")]),
      batch("b0", [entry(0, "dependent")]),
      batch("unreadable", null),
    ])
    const preview = await settle(bridge.call("history.list"))
    const params = confirmed(preview)
    params.batches.push({ batchId: "removed", lastEntry: 12 })
    await settle(bridge.call("history.revert", { batchId: "b1", lastEntry: 0 }))
    const result = await settle(bridge.call("history.revertAll", params))
    expect(result.restored).toBe(1)
    expect(result.errors).toEqual([
      "Batch unreadable can't be read here: another Zeroframe version may have written it.",
    ])
    expect(result.succeededDependents).toEqual([])
    const after = await settle(bridge.call("history.list"))
    expect(after.map((b) => b.inEffect)).toEqual([0, 0, 1])
  })

  it("rejects missing, duplicate and invalid global tokens rather than using a legacy all path", async () => {
    const bridge = await load([batch("b1", [entry(0, "root")])])
    for (const params of [
      undefined,
      {},
      { batches: [{ batchId: "b1" }] },
      { batches: [{ batchId: "b1", lastEntry: -2 }] },
      {
        batches: [
          { batchId: "b1", lastEntry: 0 },
          { batchId: "b1", lastEntry: 0 },
        ],
      },
    ]) {
      await expect(
        settle(rawRequest(bridge, "history.revertAll", params))
      ).rejects.toMatchObject({ code: "invalidParams" })
    }
    await expect(
      settle(bridge.call("history.revertAll", { batches: [] }))
    ).rejects.toMatchObject({ code: "historyChanged" })
    const history = await settle(bridge.call("history.list"))
    expect(history[0]?.inEffect).toBe(1)
  })
})
