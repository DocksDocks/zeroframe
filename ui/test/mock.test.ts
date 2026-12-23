import { afterEach, beforeEach, describe, expect, it, vi } from "@effect/vitest"
import { Schema } from "effect"
import { BridgeEvents, RpcMethods } from "@/bridge/contract"
import {
  journal as fixtureJournal,
  tweaks as fixtureTweaks,
  type JournalBatch,
  type JournalEntry,
} from "@/bridge/fixtures"
import { createMockBridge } from "@/bridge/mock"
import type {
  Bridge,
  BridgeEvent,
  HistoryBatch,
  RpcMethod,
  RpcParams,
  RpcResult,
  TweakDetails,
} from "@/bridge/types"

const REPLY_MS = 260
const pendingId = "ads.start-recommended"
const existingBatchId = "20261027-014100-7c2e"
const actionableChecklistId = "network.link-speed"
/** The note for the pick of Edge an earlier version saved, which the fixtures' saved selection holds. */
const edgeNote = `Skipped "apps.package.Microsoft.MicrosoftEdge.Stable": Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.`

const originalJournal = [...fixtureJournal]
const originalTweaks = [...fixtureTweaks]

const strict = <S extends Schema.ConstraintDecoder<unknown>>(schema: S) =>
  Schema.decodeUnknownSync(schema, {
    errors: "all",
    onExcessProperty: "error",
  })

function load(search = "") {
  vi.stubGlobal("window", { location: { search } })
  const bridge = createMockBridge()
  const called = new Set<RpcMethod>()

  async function call<M extends RpcMethod>(
    method: M,
    ...params: RpcParams<M> extends void ? [] : [RpcParams<M>]
  ): Promise<RpcResult<M>> {
    strict(RpcMethods[method].params)(params[0])
    called.add(method)
    const result = await bridge.call(method, ...params)
    expect(strict(RpcMethods[method].result)(result)).toEqual(result)
    return result
  }

  return { bridge, call, called }
}

/** Some assertions need just the reply, not the end of the run it started. */
async function settle<T>(pending: Promise<T>, ms?: number) {
  const [result] = await Promise.all([
    pending,
    ms === undefined ? vi.runAllTimersAsync() : vi.advanceTimersByTimeAsync(ms),
  ])
  return result
}

function capture(bridge: Bridge) {
  const order: BridgeEvent[] = []
  const payloads: { [E in BridgeEvent]: BridgeEvents[E][] } = {
    "apply.restorePoint": [],
    "apply.progress": [],
    "apply.finished": [],
    "undo.finished": [],
  }

  function listen<E extends BridgeEvent>(event: E) {
    bridge.on(event, (payload) => {
      expect(strict(BridgeEvents[event])(payload)).toEqual(payload)
      payloads[event].push(payload)
      order.push(event)
    })
  }

  listen("apply.restorePoint")
  listen("apply.progress")
  listen("apply.finished")
  listen("undo.finished")
  return { order, payloads }
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(new Date("2026-10-30T21:00:00Z"))
  vi.spyOn(Math, "random").mockReturnValue(0.5)
})

afterEach(() => {
  vi.clearAllTimers()
  vi.useRealTimers()
  fixtureJournal.splice(0, fixtureJournal.length, ...originalJournal)
  fixtureTweaks.splice(0, fixtureTweaks.length, ...originalTweaks)
  vi.unstubAllGlobals()
  vi.unstubAllEnvs()
  vi.restoreAllMocks()
})

describe("the mock's wire contract", () => {
  it.each(["", "?restorePoint=fail"])(
    "strictly decodes every method's successful reply with flags %j",
    async (search) => {
      const { bridge, call, called } = load(search)
      const events = capture(bridge)
      expect((await settle(call("system.getInfo"))).elevated).toBe(true)
      expect(await settle(call("system.restart"))).toBeUndefined()

      for (const profile of ["debloat", "competitive", "expert"] as const) {
        const tweaks = await settle(call("tweaks.list", { profile }))
        expect(tweaks.length).toBeGreaterThan(0)
      }
      expect((await settle(call("tweaks.get", { id: pendingId }))).id).toBe(
        pendingId
      )
      await settle(
        call("tweaks.select", { id: "input.mouse-acceleration-off" })
      )
      const plan = await settle(call("plan.preview", { tweakIds: [pendingId] }))
      expect(plan.items.map((item) => item.id)).toEqual([pendingId])

      const setup = await settle(call("setup.preview"))
      expect(setup.choices.length).toBeGreaterThan(0)
      await settle(
        call("setup.answer", {
          remove: setup.choices
            .filter((choice) => choice.suggestRemove)
            .map((choice) => choice.id),
          keep: setup.choices
            .filter((choice) => !choice.suggestRemove)
            .map((choice) => choice.id),
        })
      )
      const history = await settle(call("history.list"))
      expect(history.some((batch) => batch.id === existingBatchId)).toBe(true)
      const existingBatch = history.find(
        (batch) => batch.id === existingBatchId
      )
      if (existingBatch?.lastEntry == null)
        throw new Error("The mock needs a readable existing batch.")
      const scan = await settle(call("scan.run"))
      const finding = scan.findings.find((item) => item.fixable)
      if (!finding) throw new Error("The mock needs an automatic scan fix.")
      expect(await settle(call("changes.status"))).toEqual({
        run: null,
        undo: null,
      })
      const apps = await settle(call("apps.list"))
      const app = apps.find((item) => item.tweakId !== null && !item.guarded)
      if (!app?.tweakId) throw new Error("The mock needs a selectable app.")
      await settle(
        call("apps.setSelected", {
          tweakId: app.tweakId,
          selected: !app.selected,
        })
      )
      expect(await settle(call("games.list"))).toEqual([])
      // This method intentionally has no successful mock reply yet.
      await expect(
        settle(
          call("games.setAction", {
            exe: "VALORANT-Win64-Shipping.exe",
            actionId: "pause-updates",
            enabled: true,
          })
        )
      ).rejects.toMatchObject({ code: "notImplemented" })
      const checklist = await settle(call("checklist.list"))
      const item = checklist.items.find(
        (entry) => entry.id === actionableChecklistId
      )
      if (item?.status !== "action" || !item.detected)
        throw new Error(
          `The mock needs a detected action for ${actionableChecklistId}.`
        )
      expect(
        await settle(
          call("checklist.setDone", { id: item.id, done: !item.done })
        )
      ).toBeUndefined()
      expect(
        (await settle(call("checklist.list"))).items.find(
          (entry) => entry.id === item.id
        )?.done
      ).toBe(!item.done)

      await settle(
        call("plan.apply", { tweakIds: [pendingId], items: plan.items })
      )
      const summary = await settle(
        call("history.revert", {
          batchId: existingBatchId,
          lastEntry: existingBatch.lastEntry,
        })
      )
      expect(summary.restored).toBeGreaterThan(0)
      await settle(call("scan.fix", { findingIds: [finding.id] }))
      await settle(call("setup.apply", { newUsers: true }))
      const active = await settle(call("history.list"))
      const all = await settle(
        call("history.revertAll", {
          batches: active
            .filter((batch) => batch.inEffect > 0)
            .map((batch) => ({
              batchId: batch.id,
              lastEntry: batch.lastEntry,
            })),
        })
      )
      expect(all.errors.some((error) => error.includes("can't be read"))).toBe(
        true
      )
      const status = await settle(call("changes.status"))
      expect(events.payloads["apply.finished"]).toHaveLength(3)
      expect(status.run?.finished).toEqual(
        events.payloads["apply.finished"].at(-1)
      )
      expect(status.undo).toMatchObject({ running: false, summary: all })
      expect(events.payloads["undo.finished"].at(-1)?.summary).toEqual(all)
      expect([...called].sort()).toEqual(Object.keys(RpcMethods).sort())
    }
  )

  it("returns supported checklist items, WPBT status and port history while omitting retired and inapplicable items", async () => {
    const retiredIds = [
      "valorant.fps-limit",
      "valorant.instability-indicators",
      "valorant.network-stats",
      "mouse.firmware",
      "mouse.polling",
      "mouse.onboard-memory",
      "mouse.dpi-lod",
      "keyboard.firmware",
      "keyboard.polling",
      "keyboard.onboard-memory",
      "network.sqm",
      "network.bufferbloat-test",
      "drivers.nvidia-minimal",
      "drivers.chipset",
      "drivers.psp-security",
      "network.port-exhaustion",
    ]
    const omittedIds = [
      "bios.rebar",
      "nvidia.color",
      "nvidia.gsync",
      "network.link-errors",
    ]
    const { call } = load()
    const { items, counts, portHistory } = await settle(call("checklist.list"))
    const reportedIds = items.map((item) => item.id)
    expect(retiredIds.filter((id) => reportedIds.includes(id))).toEqual([])
    expect(omittedIds.filter((id) => reportedIds.includes(id))).toEqual([])
    expect(items.find((item) => item.id === "bios.app-center")).toMatchObject({
      detected: "WPBT present; blocked by Windows",
      note: null,
    })
    expect(portHistory).toMatchObject({
      recentCount: 2,
      monthCount: 5,
      latest: expect.any(String),
    })
    expect(Object.values(counts).reduce((sum, count) => sum + count, 0)).toBe(
      items.length
    )
  })

  it("rejects new marks and accepts idempotent unmarking for absent checklist items", async () => {
    const { call } = load()
    await settle(call("checklist.list"))
    for (const id of ["network.port-exhaustion", "drivers.chipset"]) {
      await expect(
        settle(call("checklist.setDone", { id, done: true }))
      ).rejects.toMatchObject({ code: "notFound" })
      await expect(
        settle(call("checklist.setDone", { id, done: false }))
      ).resolves.toBeUndefined()
    }
  })

  it("marks and unmarks the detected half-duplex link", async () => {
    const { call } = load()
    const before = await settle(call("checklist.list"))
    expect(
      before.items.find((item) => item.id === actionableChecklistId)
    ).toMatchObject({
      status: "action",
      detected: "100 Mbps, half duplex",
      done: false,
      optional: false,
    })

    await settle(
      call("checklist.setDone", { id: actionableChecklistId, done: true })
    )
    const marked = await settle(call("checklist.list"))
    expect(
      marked.items.find((item) => item.id === actionableChecklistId)?.done
    ).toBe(true)
    expect(marked.counts).toEqual({
      ...before.counts,
      toChange: before.counts.toChange - 1,
      disputed: before.counts.disputed + 1,
    })

    await settle(
      call("checklist.setDone", { id: actionableChecklistId, done: false })
    )
    const after = await settle(call("checklist.list"))
    expect(after.items).toEqual(before.items)
    expect(after.counts).toEqual(before.counts)
  })

  it("can preview an empty report in explicit development mock mode", async () => {
    vi.stubEnv("DEV", true)
    const { call } = load("?mock=1&checklist=empty")
    expect(await settle(call("checklist.list"))).toMatchObject({
      items: [],
      games: [],
      counts: { toChange: 0, optional: 0, disputed: 0, fine: 0 },
      portHistory: null,
    })
  })

  it.each([
    { dev: true, search: "?checklist=empty" },
    { dev: false, search: "?mock=1&checklist=empty" },
  ])(
    "keeps the populated fixture with DEV=$dev and '$search'",
    async ({ dev, search }) => {
      vi.stubEnv("DEV", dev)
      const { call } = load(search)
      const report = await settle(call("checklist.list"))
      expect(report.items.length).toBeGreaterThan(0)
      expect(report.games).toEqual([
        { id: "valorant", name: "VALORANT", account: "7c1a90d4-eu" },
      ])
      expect(report.portHistory).not.toBeNull()
    }
  )

  it("decodes ordered apply events and undo completion without bypassing the busy lane", async () => {
    const { bridge, call } = load()
    const events = capture(bridge)
    const before = await settle(call("tweaks.get", { id: pendingId }))
    const tweakIds = [
      pendingId,
      "network.interrupt-moderation-off",
      "shell.end-task",
    ]
    const plan = await settle(call("plan.preview", { tweakIds }))
    const started = await settle(
      call("plan.apply", { tweakIds, items: plan.items }),
      REPLY_MS
    )
    expect(events.order).toEqual(["apply.restorePoint"])
    expect(events.payloads["apply.restorePoint"]).toEqual([
      { batchId: started.batchId },
    ])
    const running = await settle(call("changes.status"), REPLY_MS)
    expect(running.run).toMatchObject({
      batchId: started.batchId,
      items: plan.items,
      restorePoint: true,
      progress: [],
      finished: null,
    })
    await expect(
      settle(call("plan.apply", { tweakIds }), REPLY_MS)
    ).rejects.toMatchObject({ code: "busy" })

    await vi.runAllTimersAsync()
    expect(events.order).toEqual([
      "apply.restorePoint",
      "apply.progress",
      "apply.progress",
      "apply.progress",
      "apply.progress",
      "apply.progress",
      "apply.finished",
    ])
    expect(
      events.payloads["apply.progress"].map(
        ({ batchId, index, total, tweakId, status }) => ({
          batchId,
          index,
          total,
          tweakId,
          status,
        })
      )
    ).toEqual([
      {
        batchId: started.batchId,
        index: 0,
        total: 3,
        tweakId: pendingId,
        status: "running",
      },
      {
        batchId: started.batchId,
        index: 0,
        total: 3,
        tweakId: pendingId,
        status: "done",
      },
      {
        batchId: started.batchId,
        index: 1,
        total: 3,
        tweakId: "network.interrupt-moderation-off",
        status: "running",
      },
      {
        batchId: started.batchId,
        index: 1,
        total: 3,
        tweakId: "network.interrupt-moderation-off",
        status: "failed",
      },
      {
        batchId: started.batchId,
        index: 2,
        total: 3,
        tweakId: "shell.end-task",
        status: "skipped",
      },
    ])
    const finished = events.payloads["apply.finished"][0]
    if (!finished) throw new Error("The run never finished.")
    expect(finished).toMatchObject({
      batchId: started.batchId,
      journaled: true,
      restorePointError: null,
      rebootRequired: false,
      error: null,
      recheck: [],
    })
    const completed = await settle(call("changes.status"))
    expect(completed.run).toMatchObject({
      progress: events.payloads["apply.progress"],
      finished,
    })
    expect(running.run?.progress).toEqual([])
    expect((await settle(call("tweaks.get", { id: pendingId }))).state).toBe(
      "applied"
    )

    expect(() =>
      strict(BridgeEvents["apply.finished"])({ ...finished, internal: true })
    ).toThrow(Schema.SchemaError)
    expect(() =>
      strict(BridgeEvents["apply.finished"])({ ...finished, journaled: "yes" })
    ).toThrow(Schema.SchemaError)
    expect(() =>
      strict(RpcMethods["changes.status"].result)({
        ...completed,
        run: { ...completed.run, internal: true },
      })
    ).toThrow(Schema.SchemaError)

    const history = await settle(call("history.list"))
    const batch = history.find((entry) => entry.id === started.batchId)
    if (batch?.lastEntry == null)
      throw new Error("The completed run needs a readable batch.")
    const reverting = call("history.revert", {
      batchId: started.batchId,
      lastEntry: batch.lastEntry,
    })
    const undoing = await settle(call("changes.status"), REPLY_MS)
    expect(undoing.undo).toEqual({
      batchId: started.batchId,
      tweakIds: null,
      running: true,
      summary: null,
      error: null,
    })
    await expect(
      settle(call("plan.apply", { tweakIds }), REPLY_MS)
    ).rejects.toMatchObject({ code: "busy" })
    const summary = await settle(reverting)
    expect(summary).toMatchObject({
      restored: 1,
      errors: [],
      leftOut: [{ id: pendingId }],
    })
    const undone = await settle(call("changes.status"))
    expect(undone.undo).toEqual({
      batchId: started.batchId,
      tweakIds: null,
      running: false,
      summary,
      error: null,
    })
    expect(events.payloads["undo.finished"]).toEqual([undone.undo])
    expect(events.order.at(-1)).toBe("undo.finished")
    expect([...new Set(events.order)].sort()).toEqual(
      Object.keys(BridgeEvents).sort()
    )
    expect(await settle(call("tweaks.get", { id: pendingId }))).toEqual(before)
  })

  it("finishes a failed restore point before applying anything and restores the saved selection", async () => {
    const { bridge, call } = load("?restorePoint=fail")
    const events = capture(bridge)
    const before = await settle(call("tweaks.get", { id: pendingId }))
    const selection = await settle(call("setup.preview"))
    const history = await settle(call("history.list"))
    const plan = await settle(call("plan.preview", { tweakIds: [pendingId] }))
    const started = await settle(
      call("plan.apply", { tweakIds: [pendingId], items: plan.items }),
      REPLY_MS
    )
    expect(events.order).toEqual(["apply.restorePoint"])
    await vi.runAllTimersAsync()
    expect(events.order).toEqual(["apply.restorePoint", "apply.finished"])
    expect(events.payloads["apply.progress"]).toEqual([])
    const finished = events.payloads["apply.finished"][0]
    if (!finished) throw new Error("The failed restore point never finished.")
    expect(finished).toEqual({
      batchId: started.batchId,
      journaled: false,
      restorePointError: expect.stringContaining("System Restore returned"),
      rebootRequired: false,
      error: null,
      explorer: null,
      recheck: [],
    })
    expect((await settle(call("changes.status"))).run?.finished).toEqual(
      finished
    )
    expect(await settle(call("history.list"))).toEqual(history)
    expect(await settle(call("tweaks.get", { id: pendingId }))).toEqual(before)
    // As it was saved, without the ids this version has no tweak for: the host saves it so (SelectionEditor.Clean).
    expect(await settle(call("setup.preview"))).toEqual({
      ...selection,
      warnings: selection.warnings.filter((warning) => warning !== edgeNote),
    })
    expect(await settle(call("system.restart"))).toBeUndefined()
  })

  it("decodes standard-user reads and refuses protected methods without starting a change", async () => {
    const { bridge, call, called } = load("?admin=0")
    const events = capture(bridge)
    expect((await settle(call("system.getInfo"))).elevated).toBe(false)
    expect(
      (await settle(call("tweaks.list", { profile: "debloat" }))).length
    ).toBeGreaterThan(0)
    await settle(call("tweaks.get", { id: pendingId }))
    await settle(call("plan.preview", { tweakIds: [pendingId] }))
    const setup = await settle(call("setup.preview"))
    expect(setup.choices).toEqual([])
    expect(setup.warnings).toContain(
      "Showing the default selection: run Zeroframe as administrator to use yours."
    )
    expect((await settle(call("scan.run"))).skipped.length).toBeGreaterThan(0)
    const apps = await settle(call("apps.list"))
    const app = apps.find((item) => item.tweakId !== null && !item.guarded)
    if (!app?.tweakId) throw new Error("The mock needs a selectable app.")
    const tweakId = app.tweakId
    expect(await settle(call("games.list"))).toEqual([])
    const checklist = await settle(call("checklist.list"))
    expect(checklist.canMark).toBe(false)
    expect(checklist.items.every((item) => !item.done)).toBe(true)
    const item = checklist.items.find(
      (entry) => entry.id === actionableChecklistId
    )
    if (item?.status !== "action" || !item.detected)
      throw new Error(
        `The mock needs a detected action for ${actionableChecklistId}.`
      )

    const protectedRequests: (() => Promise<unknown>)[] = [
      () => call("system.restart"),
      () => call("tweaks.select", { id: "input.mouse-acceleration-off" }),
      () => call("plan.apply", { tweakIds: [pendingId] }),
      () => call("setup.answer", { remove: [pendingId], keep: [] }),
      () => call("setup.apply", {}),
      () => call("history.list"),
      () =>
        call("history.revert", {
          batchId: existingBatchId,
          lastEntry: 2,
        }),
      () => call("history.revertAll", { batches: [] }),
      () => call("scan.fix", { findingIds: ["network-throttling"] }),
      () => call("apps.setSelected", { tweakId, selected: true }),
      () => call("checklist.setDone", { id: item.id, done: true }),
    ]
    for (const request of protectedRequests) {
      await expect(settle(request())).rejects.toMatchObject({
        code: "needsAdmin",
      })
    }
    await expect(
      settle(
        call("games.setAction", {
          exe: "VALORANT-Win64-Shipping.exe",
          actionId: "pause-updates",
          enabled: true,
        })
      )
    ).rejects.toMatchObject({ code: "notImplemented" })
    expect(await settle(call("changes.status"))).toEqual({
      run: null,
      undo: null,
    })
    expect(events.order).toEqual([])
    expect([...called].sort()).toEqual(Object.keys(RpcMethods).sort())
  })
})

describe("Microsoft Edge in the mock", () => {
  it("lists Edge only as a protected keep-list row and notes a saved legacy Edge pick in setup preview", async () => {
    const { call } = load()
    const apps = await settle(call("apps.list"))
    const edge = apps.filter((app) =>
      app.packages.some((name) =>
        name.toLowerCase().startsWith("microsoft.microsoftedge")
      )
    )
    expect(edge).toEqual([
      expect.objectContaining({
        tweakId: null,
        title: "Microsoft Edge",
        packages: ["Microsoft.MicrosoftEdge"],
        guarded: true,
        reason: "Widgets and web apps need it",
      }),
    ])
    const setup = await settle(call("setup.preview"))
    expect(setup.warnings).toContain(edgeNote)
  })
})

describe("mock undo confirmation and dependents", () => {
  function undoTweak(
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

  function journalEntry(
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

  function journalBatch(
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

  const dependencyGraph = () => [
    undoTweak("root"),
    undoTweak("middle", ["root"]),
    undoTweak("dependent", ["middle"]),
  ]

  function loadUndo(
    journal: JournalBatch[],
    tweaks = dependencyGraph(),
    search = ""
  ) {
    vi.stubGlobal("window", { location: { search } })
    fixtureJournal.splice(0, fixtureJournal.length, ...journal)
    fixtureTweaks.splice(0, fixtureTweaks.length, ...tweaks)
    return createMockBridge()
  }

  async function settleUndo<T>(request: Promise<T>): Promise<T> {
    const pending = request.then(
      (value) => ({ value }),
      (error: unknown) => ({ error })
    )
    await vi.runAllTimersAsync()
    const outcome = await pending
    if ("error" in outcome) throw outcome.error
    return outcome.value
  }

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

  function confirmed(batches: readonly HistoryBatch[]) {
    return {
      batches: batches
        .filter((b) => b.inEffect > 0)
        .map((b) => ({ batchId: b.id, lastEntry: b.lastEntry })),
    }
  }

  it("validates named-batch extents and invalidParams while omitting rolled-back and private batches", async () => {
    const bridge = loadUndo([
      journalBatch("b1", [
        journalEntry(0, "root"),
        journalEntry(1, "dependent", { status: "failed" }),
        journalEntry(2, "dependent", { status: "rolledBack" }),
      ]),
      journalBatch("zero", [journalEntry(0, "root")]),
      journalBatch("unreadable", null),
      journalBatch("empty", []),
      journalBatch("private", [journalEntry(0, "root")], { kind: "session" }),
    ])
    const history = await settleUndo(bridge.call("history.list"))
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
      { id: "zero", lastEntry: 0, inEffect: 1 },
      { id: "unreadable", readable: false, lastEntry: null, tweaks: [] },
    ])

    for (const params of [
      { batchId: "zero" },
      { batchId: "zero", lastEntry: null },
      { batchId: "zero", lastEntry: -2 },
      { batchId: "zero", lastEntry: 0.5 },
      { lastEntry: 0 },
      { batchId: "private", lastEntry: 0 },
    ]) {
      await expect(
        settleUndo(rawRequest(bridge, "history.revert", params))
      ).rejects.toMatchObject({ code: "invalidParams" })
    }

    expect(
      await settleUndo(
        bridge.call("history.revert", { batchId: "empty", lastEntry: -1 })
      )
    ).toMatchObject({
      restored: 0,
      succeededDependents: [],
      failedDependents: [],
    })
    expect(
      (
        await settleUndo(
          bridge.call("history.revert", { batchId: "zero", lastEntry: 0 })
        )
      ).restored
    ).toBe(1)
  })

  it("refuses whole-batch and targeted revert on a growing batch after its preview", async () => {
    const bridge = loadUndo(
      [],
      [undoTweak("root", [], true), undoTweak("dependent", ["root"], true)]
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

    for (const extra of [{}, { tweakIds: ["root"] }]) {
      await expect(
        settleUndo(
          bridge.call("history.revert", {
            batchId: started.batchId,
            lastEntry: 0,
            ...extra,
          })
        )
      ).rejects.toMatchObject({
        code: "historyChanged",
        message: expect.stringMatching(/refresh/i),
      })
    }

    const after = await settleUndo(bridge.call("history.list"))
    expect(after[0]).toMatchObject({ lastEntry: 1, inEffect: 2 })
    expect(preview[0]).toMatchObject({ lastEntry: 0, inEffect: 1 })
    const root = await settleUndo(bridge.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("after root")
  })

  it("traverses transitive dependents within a batch and preserves prerequisite snapshots on partial failure", async () => {
    const crossBatch = loadUndo([
      journalBatch("b1", [
        journalEntry(0, "root"),
        journalEntry(1, "dependent"),
      ]),
      journalBatch("b0", [journalEntry(0, "dependent")]),
    ])
    const succeeded = await settleUndo(
      crossBatch.call("history.revert", {
        batchId: "b1",
        lastEntry: 1,
        tweakIds: ["root"],
      })
    )
    expect(succeeded).toMatchObject({
      restored: 2,
      succeededDependents: [{ id: "dependent", title: "Historical dependent" }],
      failedDependents: [],
    })
    expect(
      (await settleUndo(crossBatch.call("history.list"))).map((b) => b.inEffect)
    ).toEqual([0, 1])

    const partial = loadUndo([
      journalBatch("b1", [
        journalEntry(0, "root"),
        journalEntry(1, "dependent"),
        journalEntry(2, "dependent", {
          undoError: "Still held by a game session.",
        }),
      ]),
    ])
    const failed = await settleUndo(
      partial.call("history.revert", {
        batchId: "b1",
        lastEntry: 2,
        tweakIds: ["root"],
      })
    )
    expect(failed).toMatchObject({
      restored: 1,
      succeededDependents: [],
      failedDependents: [{ id: "dependent", title: "Historical dependent" }],
    })
    expect(failed.errors).toContain(
      "Setting root: Undo dependent first: its changes still need undo."
    )
    const root = await settleUndo(partial.call("tweaks.get", { id: "root" }))
    expect(root.changes[0]?.current).toBe("after root")
    expect((await settleUndo(partial.call("history.list")))[0]).toMatchObject({
      inEffect: 2,
      undoFailed: 2,
    })
  })

  it("validates revertAll tokens and allows shrinking scope while keeping unreadable errors", async () => {
    const bridge = loadUndo([
      journalBatch("b1", [journalEntry(0, "root")], {
        appliedAt: "2026-10-29T01:41:00Z",
      }),
      journalBatch("b0", [journalEntry(0, "dependent")], {
        appliedAt: "2026-10-28T01:41:00Z",
      }),
      journalBatch("unreadable", null),
    ])
    const preview = await settleUndo(bridge.call("history.list"))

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
        settleUndo(rawRequest(bridge, "history.revertAll", params))
      ).rejects.toMatchObject({ code: "invalidParams" })
    }

    await expect(
      settleUndo(bridge.call("history.revertAll", { batches: [] }))
    ).rejects.toMatchObject({ code: "historyChanged" })

    for (const changed of [
      { batchId: "b0", lastEntry: 1 },
      { batchId: "b0", lastEntry: null },
      { batchId: "unreadable", lastEntry: 0 },
    ]) {
      const params = confirmed(preview)
      params.batches = params.batches.map((b) =>
        b.batchId === changed.batchId ? changed : b
      )
      await expect(
        settleUndo(bridge.call("history.revertAll", params))
      ).rejects.toMatchObject({ code: "historyChanged" })
      expect(await settleUndo(bridge.call("history.list"))).toEqual(preview)
    }

    const shrinking = confirmed(preview)
    shrinking.batches.push({ batchId: "removed", lastEntry: 12 })
    await settleUndo(
      bridge.call("history.revert", { batchId: "b1", lastEntry: 0 })
    )
    const result = await settleUndo(bridge.call("history.revertAll", shrinking))
    expect(result.restored).toBe(1)
    expect(result.errors).toEqual([
      "Batch unreadable can't be read here: another Zeroframe version may have written it.",
    ])
    expect(result.succeededDependents).toEqual([])
    expect(
      (await settleUndo(bridge.call("history.list"))).map((b) => b.inEffect)
    ).toEqual([0, 0, 1])
  })
})
