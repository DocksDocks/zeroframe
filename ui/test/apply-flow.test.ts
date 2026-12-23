import { describe, expect, it, onTestFinished, vi } from "@effect/vitest"
import type {
  ApplyFinished,
  ApplyProgress,
  BridgeEvent,
  BridgeEvents,
  ChangeStatus,
  PlanItem,
  PlanPreview,
  RevertSummary,
  RunStatus,
  ScanFinding,
  SetupPreview,
  TweakStepStatus,
  UndoStatus,
} from "@/bridge/types"
import { createWebViewBridge } from "@/bridge/webview"
import {
  createApplyFlow,
  isChanging,
  type ApplyFlowStorage,
} from "@/lib/apply-flow-core"

import { fakeHost } from "./fake-host"

const batchId = "20261030-210000-ab12"

const item = (id: string): PlanItem => ({
  id,
  title: id.toUpperCase(),
  category: "privacy",
  requiresReboot: false,
  package: null,
})

const progress = (
  tweakId: string,
  index: number,
  status: TweakStepStatus
): ApplyProgress => ({
  batchId,
  index,
  total: 2,
  tweakId,
  status,
  message: null,
})

const finished: ApplyFinished = {
  batchId,
  journaled: true,
  restorePointError: null,
  rebootRequired: false,
  error: null,
  explorer: null,
  recheck: [],
}

/** A setup run that has made its restore point and its first tweak. */
const setupRun: RunStatus = {
  method: "setup.apply",
  batchId,
  tweakIds: [],
  findingIds: [],
  newUsers: true,
  skipRestorePoint: false,
  items: [item("a"), item("b")],
  restorePoint: true,
  progress: [progress("a", 0, "running"), progress("a", 0, "done")],
  finished: null,
}

const preview: PlanPreview = {
  items: setupRun.items,
  rebootRequired: false,
  addedDependencies: [],
  warnings: [],
  memoryIntegrityBlockers: [],
}

const undo: UndoStatus = {
  batchId,
  tweakIds: null,
  running: true,
  summary: null,
  error: null,
}

const unreadable =
  "Zeroframe finished, but this window can't read how it went. History shows what changed."

const refreshedPrefixes = [
  "tweaks.",
  "history.",
  "apps.",
  "setup.",
  "scan.",
  "plan.",
  "checklist.",
]

const summary: RevertSummary = {
  restored: 3,
  errors: [],
  leftOut: [],
  explorer: null,
  kept: [],
  otherAccounts: [],
  rebootRequired: false,
  succeededDependents: [],
  failedDependents: [],
}

/** In-memory sessionStorage for a tab that keeps it across reloads. */
function memoryStorage(): ApplyFlowStorage {
  const items = new Map<string, string>()
  return {
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => {
      items.set(key, value)
    },
  }
}

/** Isolated pending picks store with a monotonic version counter, matching @/lib/pending. */
function memoryPending() {
  const items = new Set<string>()
  let version = 0
  return {
    version: () => version,
    add: (ids: readonly string[]) => {
      for (const id of ids) items.add(id)
      version++
    },
    set: (id: string, on: boolean) => {
      if (on) items.add(id)
      else items.delete(id)
      version++
    },
    remove: (ids: string[]) => {
      for (const id of ids) items.delete(id)
      version++
    },
    ids: () => [...items],
  }
}

/** The page as it loads in WebView2: apply-flow asks the host what is changing as it starts. */
function load(storage: ApplyFlowStorage = memoryStorage()) {
  const fake = fakeHost()
  const refresh = vi.fn<(prefix: string) => void>()
  const pending = memoryPending()
  const flow = createApplyFlow({
    bridge: createWebViewBridge(fake.host),
    invalidate: refresh,
    pending,
    storage,
  })
  onTestFinished(() => {
    flow.dispose()
    fake.listeners.clear()
  })
  expect(fake.posted.map((m) => m.method)).toEqual(["changes.status"])
  const answer = async (status: ChangeStatus) => {
    fake.send({ id: fake.idOf(0), result: status })
    // The reply settles a promise, so the flow takes it up after microtasks drain.
    await Promise.resolve()
    await Promise.resolve()
  }
  const event = (name: string, payload: unknown) =>
    fake.send({ event: name, payload })
  return { fake, flow, pending, answer, event, refresh }
}

describe("a page that loads during a run", () => {
  it("takes the run up with its steps so far, and ends it on apply.finished", async () => {
    const { flow, answer, event } = load()
    await answer({ run: setupRun, undo: null })

    const state = flow.getApplyFlow()
    expect(state).toMatchObject({
      phase: "applying",
      request: { method: "setup.apply", newUsers: true },
      batchId,
      items: setupRun.items,
      results: { a: { status: "done" } },
    })
    expect(state.log.map((line) => line.progress?.status ?? null)).toEqual([
      null,
      "running",
      "done",
    ])
    expect(isChanging(state)).toBe(true)

    // The host kept that step before it sent it, so it can come again.
    event("apply.progress", progress("a", 0, "done"))
    event("apply.progress", progress("b", 1, "running"))
    expect(flow.getApplyFlow().log).toHaveLength(4)
    event("apply.progress", progress("b", 1, "done"))
    event("apply.finished", finished)

    const done = flow.getApplyFlow()
    expect(done).toMatchObject({ phase: "done", finished })
    expect(done.results.b?.status).toBe("done")
    expect(isChanging(done)).toBe(false)
  })

  it("keeps the events that come before the status, without doubling those it holds", async () => {
    const { flow, answer, event } = load()
    event("apply.restorePoint", { batchId })
    event("apply.progress", progress("a", 0, "running"))
    event("apply.progress", progress("a", 0, "done"))

    await answer({
      run: { ...setupRun, progress: [progress("a", 0, "running")] },
      undo: null,
    })

    const state = flow.getApplyFlow()
    expect(state.log.map((line) => line.progress?.status ?? null)).toEqual([
      null,
      "running",
      "done",
    ])
    expect(state.results.a?.status).toBe("done")
  })

  it("follows the run's events when the host can't say what runs", async () => {
    const { fake, flow, event } = load()
    event("apply.progress", progress("a", 0, "running"))
    fake.send({
      id: fake.idOf(0),
      error: { code: "notFound", message: "No such method." },
    })
    await vi.waitFor(() => expect(flow.getApplyFlow().elsewhere).toBe(batchId))

    expect(isChanging(flow.getApplyFlow())).toBe(true)
    event("apply.finished", finished)
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
  })

  it("shows a run that finished while it loaded, until this tab puts it away", async () => {
    const storage = memoryStorage()
    const first = load(storage)
    const status = {
      run: { ...setupRun, finished },
      undo: null,
    }
    await first.answer(status)
    expect(first.flow.getApplyFlow()).toMatchObject({ phase: "done", finished })
    first.flow.resetApply()

    const again = load(storage)
    await again.answer(status)
    expect(again.flow.getApplyFlow().phase).toBe("idle")
  })

  it("stops observing bridge events after dispose", async () => {
    const { flow, answer, event, refresh } = load()
    await answer({ run: setupRun, undo: null })
    const before = flow.getApplyFlow()

    flow.dispose()
    event("apply.finished", finished)

    expect(flow.getApplyFlow()).toBe(before)
    expect(refresh).not.toHaveBeenCalled()
  })
})

describe("a page that loads during an undo", () => {
  it("takes it up as History's and ends it on undo.finished", async () => {
    const { flow, answer, event } = load()
    await answer({ run: { ...setupRun, finished }, undo })

    const state = flow.getApplyFlow()
    expect(state.historyUndo).toEqual({ key: batchId, running: true })
    // Undoing the batch Review shows: Review shows it too.
    expect(state.undo).toEqual({ running: true })
    expect(isChanging(state)).toBe(true)

    event("undo.finished", { ...undo, running: false, summary })

    const ended = flow.getApplyFlow()
    expect(ended.historyUndo).toEqual({
      key: batchId,
      running: false,
      summary,
    })
    expect(ended.undo).toEqual({ running: false, summary })
    expect(isChanging(ended)).toBe(false)
  })

  it("shows how an undo that ended while it loaded went", async () => {
    const { flow, answer } = load()
    await answer({
      run: null,
      undo: {
        batchId: null,
        tweakIds: null,
        running: false,
        summary: null,
        error: { code: "sessionOpen", message: "Close the game first." },
      },
    })

    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: "all",
      running: false,
      error: "Close the game first.",
      code: "sessionOpen",
    })
  })
})

describe("an unreadable apply completion", () => {
  it.each([
    ["this run", { ...finished, rebootRequired: "no" }],
    ["a missing id", { error: null }],
    ["a non-string id", { ...finished, batchId: 12 }],
    ["a non-object payload", null],
  ])("ends an active run with an error for %s", async (_name, payload) => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: setupRun, undo: null })
    event("apply.progress", progress("b", 1, "running"))

    event("apply.finished", payload)

    const ended = flow.getApplyFlow()
    expect(ended).toMatchObject({
      phase: "done",
      batchId,
      finished: { error: unreadable, journaled: false },
      results: {
        a: { status: "done" },
        b: { status: "failed", message: unreadable },
      },
    })
    expect(isChanging(ended)).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)

    // A late, readable copy cannot turn an unreadable outcome into success.
    event("apply.finished", finished)
    expect(flow.getApplyFlow()).toBe(ended)
  })

  it("keeps a different run active, but refreshes reads", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: setupRun, undo: null })
    const running = flow.getApplyFlow()

    event("apply.finished", { batchId: "another-run", error: 42 })

    expect(flow.getApplyFlow()).toBe(running)
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
    event("apply.finished", finished)
    expect(flow.getApplyFlow().finished).toEqual(finished)
  })

  it.each([{ ...finished, error: 42 }, { error: null }])(
    "recovers a run adopted after the event arrives",
    async (payload) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { flow, answer, event, refresh } = load()
      event("apply.finished", payload)
      expect(flow.getApplyFlow().phase).toBe("idle")

      await answer({ run: setupRun, undo: null })

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "done",
        finished: { error: unreadable },
      })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
    }
  )

  it("ends a locally started run without an id before its reply arrives", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event, refresh } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)

    event("apply.finished", { error: null })

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      finished: { error: unreadable },
    })
    event("apply.progress", progress("a", 0, "running"))
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(flow.getApplyFlow().batchId).toBeUndefined()
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)

    fake.send({ id: fake.idOf(1), result: { batchId } })
    await applying
    event("apply.progress", progress("a", 0, "done"))
    event("apply.finished", finished)
    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      batchId,
      finished: { error: unreadable },
      results: {},
    })
  })

  it.each(["own", "other"])(
    "correlates an early readable %s id with the apply reply",
    async (which) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event } = load()
      await answer({ run: null, undo: null })
      const applying = flow.applyPlan(["a", "b"], preview)
      event("apply.finished", {
        batchId: which === "own" ? batchId : "another-run",
        error: 42,
      })
      expect(flow.getApplyFlow().phase).toBe("starting")

      fake.send({ id: fake.idOf(1), result: { batchId } })
      await applying

      if (which === "own") {
        expect(flow.getApplyFlow().finished?.error).toBe(unreadable)
        expect(isChanging(flow.getApplyFlow())).toBe(false)
      } else {
        expect(flow.getApplyFlow().finished).toBeUndefined()
        expect(isChanging(flow.getApplyFlow())).toBe(true)
        event("apply.finished", finished)
        expect(flow.getApplyFlow().finished).toEqual(finished)
      }
    }
  )

  it("keeps a replacement run when the old apply reply arrives", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const old = flow.applyPlan(["a"], preview)
    event("apply.finished", null)
    flow.resetApply()
    const replacement = flow.applyPlan(["b"], preview)

    fake.send({ id: fake.idOf(1), result: { batchId: "old-run" } })
    await old
    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      request: { tweakIds: ["b"] },
    })
    expect(flow.getApplyFlow().batchId).toBeUndefined()
    fake.send({ id: fake.idOf(2), result: { batchId } })
    await replacement
    event("apply.finished", finished)
    expect(flow.getApplyFlow().finished).toEqual(finished)
  })

  it.each([{ batchId: "another-run", error: 42 }, null])(
    "clears an elsewhere lock without changing a completed run",
    async (payload) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event, refresh } = load()
      await answer({ run: { ...setupRun, finished }, undo: null })
      event("apply.progress", {
        ...progress("a", 0, "running"),
        batchId: "another-run",
      })
      expect(isChanging(flow.getApplyFlow())).toBe(true)

      event("apply.finished", payload)

      expect(flow.getApplyFlow().elsewhere).toBeUndefined()
      expect(flow.getApplyFlow().finished).toEqual(finished)
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
      flow.resetApply()
      const next = flow.applyPlan(["a"], preview)
      fake.send({ id: fake.idOf(1), result: { batchId: "next-run" } })
      await next
      expect(flow.getApplyFlow().batchId).toBe("next-run")
      event("apply.finished", { ...finished, batchId: "next-run" })
    }
  )
})

describe("an unreadable undo completion", () => {
  it.each([
    ["this batch", { ...undo, running: false, summary: "restored" }],
    ["a missing id", { running: false, summary }],
    ["an invalid id", { ...undo, batchId: 12 }],
  ])("fails the adopted %s undo in both screens", async (_name, payload) => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: { ...setupRun, finished }, undo })

    event("undo.finished", payload)

    const ended = flow.getApplyFlow()
    expect(ended.historyUndo).toEqual({
      key: batchId,
      running: false,
      error: unreadable,
    })
    expect(ended.undo).toEqual({ running: false, error: unreadable })
    expect(isChanging(ended)).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
    event("undo.finished", { ...undo, running: false, summary })
    expect(flow.getApplyFlow()).toBe(ended)
  })

  it("recovers an adopted undo when its invalid completion preceded the status", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event } = load()
    event("undo.finished", { ...undo, summary: "restored" })
    await answer({ run: null, undo })

    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: batchId,
      running: false,
      error: unreadable,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("does not settle another batch or another tweak's undo", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: null, undo: { ...undo, tweakIds: ["a"] } })
    const running = flow.getApplyFlow()

    event("undo.finished", {
      ...undo,
      batchId: "another-batch",
      summary: "restored",
    })
    event("undo.finished", {
      ...undo,
      tweakIds: ["b"],
      summary: "restored",
    })

    expect(flow.getApplyFlow()).toBe(running)
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    expect(refresh.mock.calls.flat()).toEqual([
      ...refreshedPrefixes,
      ...refreshedPrefixes,
    ])
    event("undo.finished", {
      ...undo,
      tweakIds: ["a"],
      summary: "restored",
    })
    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: `${batchId} a`,
      running: false,
      error: unreadable,
    })
  })

  it("keeps a local Review undo failed after its successful reply arrives", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })
    const undoing = flow.undoApply(batchId, 1)

    event("undo.finished", { ...undo, summary: "restored" })
    expect(flow.getApplyFlow().undo).toEqual({
      running: false,
      error: unreadable,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)

    fake.send({ id: fake.idOf(1), result: summary })
    await undoing
    expect(flow.getApplyFlow().undo).toEqual({
      running: false,
      error: unreadable,
    })
  })

  it.each([
    ["undo everything", { ...undo, batchId: null, summary: "restored" }],
    ["an unreadable id", { summary }],
  ])("ignores the stale %s reply after recovery", async (_name, payload) => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const first = flow.undoHistory({ batches: [{ batchId, lastEntry: 1 }] })
    event("undo.finished", payload)
    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: "all",
      running: false,
      error: unreadable,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    const next = flow.undoHistory({ batchId, lastEntry: 1 })

    fake.send({ id: fake.idOf(1), result: summary })
    await first
    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: batchId,
      running: true,
    })
    fake.send({ id: fake.idOf(2), result: summary })
    await next
    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: batchId,
      running: false,
      summary,
    })
  })

  it("does not settle a local apply on an invalid undo completion", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    // A new page takes up the run; an undo completion must not end it.
    const active = load()
    await active.answer({ run: setupRun, undo: null })
    active.event("undo.finished", { ...undo, summary: "restored" })
    expect(active.flow.getApplyFlow().phase).toBe("applying")
    expect(isChanging(active.flow.getApplyFlow())).toBe(true)
    active.event("apply.finished", finished)
  })
})

describe("invalid completion correlation", () => {
  it.each(["before", "after"])(
    "recovers an adopted apply with an empty completion id %s changes.status",
    async (when) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event, refresh } = load()
      const payload = { ...finished, batchId: "", error: 42 }
      if (when === "before") event("apply.finished", payload)
      await answer({ run: setupRun, undo: null })
      if (when === "after") event("apply.finished", payload)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "done",
        batchId,
        finished: { batchId, error: unreadable, journaled: false },
        results: { a: { status: "done" } },
      })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
      await flow.undoApply(batchId, 1)
      expect(fake.posted).toHaveLength(1)
    }
  )

  it("recovers an empty-id apply completion buffered before a valid apply reply", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    event("apply.progress", progress("a", 0, "running"))
    event("apply.finished", { ...finished, batchId: "", error: 42 })
    const beforeReply = flow.getApplyFlow()
    event("apply.progress", progress("a", 0, "done"))

    fake.send({ id: fake.idOf(1), result: { batchId } })
    await applying

    expect(beforeReply).toMatchObject({
      phase: "done",
      finished: { error: unreadable, journaled: false },
    })
    expect(beforeReply.batchId).toBeUndefined()
    const ended = flow.getApplyFlow()
    expect(ended).toMatchObject({
      phase: "done",
      batchId,
      finished: { batchId, error: unreadable, journaled: false },
    })
    expect(ended.results).toEqual({})
    expect(ended.elsewhere).toBeUndefined()
    expect(isChanging(ended)).toBe(false)
    event("apply.finished", finished)
    expect(flow.getApplyFlow()).toBe(ended)
    await flow.undoApply(batchId, 1)
    expect(fake.posted).toHaveLength(2)
  })

  it("recovers an active undo with an empty completion id in both screens", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: { ...setupRun, finished }, undo })

    event("undo.finished", { ...undo, batchId: "", summary: "restored" })

    const ended = flow.getApplyFlow()
    expect(ended.historyUndo).toEqual({
      key: batchId,
      running: false,
      error: unreadable,
    })
    expect(ended.undo).toEqual({ running: false, error: unreadable })
    expect(isChanging(ended)).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
    event("undo.finished", { ...undo, running: false, summary })
    expect(flow.getApplyFlow()).toBe(ended)
  })

  it.each([
    {
      name: "another batch's undo",
      eventName: "undo.finished",
      payload: { ...undo, batchId: "old-run", summary: "restored" },
    },
    {
      name: "the external batch's undo",
      eventName: "undo.finished",
      payload: { ...undo, batchId: "external-run", summary: "restored" },
    },
    {
      name: "an undo without a batch id",
      eventName: "undo.finished",
      payload: { summary: "restored" },
    },
    {
      name: "another batch's apply",
      eventName: "apply.finished",
      payload: { batchId: "old-run", error: 42 },
    },
  ])(
    "keeps an external apply locked after invalid $name",
    async ({ eventName, payload }) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event, refresh } = load()
      await answer({ run: { ...setupRun, finished }, undo: null })
      event("apply.progress", {
        ...progress("a", 0, "running"),
        batchId: "external-run",
      })
      const running = flow.getApplyFlow()

      event(eventName, payload)

      expect(flow.getApplyFlow()).toBe(running)
      expect(flow.getApplyFlow().elsewhere).toBe("external-run")
      expect(flow.getApplyFlow().finished).toEqual(finished)
      expect(isChanging(flow.getApplyFlow())).toBe(true)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
      await flow.applyPlan(["a"], preview)
      await flow.undoHistory({ batchId, lastEntry: 1 })
      expect(fake.posted).toHaveLength(1)

      event("apply.finished", { ...finished, batchId: "external-run" })
      expect(flow.getApplyFlow().elsewhere).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(false)
    }
  )

  it("keeps an external apply locked after an old valid apply completion", async () => {
    const { fake, flow, answer, event, refresh } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    const running = flow.getApplyFlow()

    event("apply.finished", { ...finished, batchId: "old-run" })

    expect(flow.getApplyFlow()).toBe(running)
    expect(flow.getApplyFlow().elsewhere).toBe("external-run")
    expect(flow.getApplyFlow().finished).toEqual(finished)
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
    await flow.applyPlan(["a"], preview)
    await flow.undoHistory({ batchId, lastEntry: 1 })
    expect(fake.posted).toHaveLength(1)

    event("apply.finished", { ...finished, batchId: "external-run" })
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })
})

describe("schema-valid empty completion IDs", () => {
  it.each(["before", "after"])(
    "recovers an otherwise valid empty-id adopted apply %s changes.status",
    async (when) => {
      const { fake, flow, answer, event, refresh } = load()
      const payload: ApplyFinished = { ...finished, batchId: "" }
      if (when === "before") event("apply.finished", payload)
      await answer({ run: setupRun, undo: null })
      if (when === "after") event("apply.finished", payload)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "done",
        batchId,
        finished: { batchId, error: unreadable, journaled: false },
      })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
      await flow.undoApply(batchId, 1)
      expect(fake.posted).toHaveLength(1)
    }
  )

  it("recovers an otherwise valid empty-id apply completion before its reply", async () => {
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    event("apply.progress", progress("a", 0, "running"))
    event("apply.finished", { ...finished, batchId: "" })
    const beforeReply = flow.getApplyFlow()
    event("apply.progress", progress("a", 0, "done"))

    fake.send({ id: fake.idOf(1), result: { batchId } })
    await applying

    expect(beforeReply).toMatchObject({
      phase: "done",
      finished: { error: unreadable, journaled: false },
    })
    expect(beforeReply.batchId).toBeUndefined()
    const ended = flow.getApplyFlow()
    expect(ended).toMatchObject({
      phase: "done",
      batchId,
      finished: { batchId, error: unreadable, journaled: false },
    })
    expect(ended.results).toEqual({})
    expect(ended.elsewhere).toBeUndefined()
    expect(isChanging(ended)).toBe(false)
    event("apply.finished", finished)
    expect(flow.getApplyFlow()).toBe(ended)
    await flow.undoApply(batchId, 1)
    expect(fake.posted).toHaveLength(2)
  })

  it.each(["before", "after"])(
    "fails an otherwise valid empty-id adopted undo %s changes.status",
    async (when) => {
      const { flow, answer, event, refresh } = load()
      const payload: UndoStatus = {
        ...undo,
        batchId: "",
        running: false,
        summary,
      }
      if (when === "before") event("undo.finished", payload)
      await answer({ run: { ...setupRun, finished }, undo })
      if (when === "after") event("undo.finished", payload)

      const ended = flow.getApplyFlow()
      expect(ended.historyUndo).toEqual({
        key: batchId,
        running: false,
        error: unreadable,
      })
      expect(ended.undo).toEqual({ running: false, error: unreadable })
      expect(isChanging(ended)).toBe(false)
      expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
      event("undo.finished", { ...undo, running: false, summary })
      expect(flow.getApplyFlow()).toBe(ended)
    }
  )

  it("keeps a local undo failed after an otherwise valid empty-id completion and late reply", async () => {
    const { fake, flow, answer, event } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })
    const undoing = flow.undoApply(batchId, 1)

    event("undo.finished", {
      ...undo,
      batchId: "",
      running: false,
      summary,
    })
    const beforeReply = flow.getApplyFlow()
    fake.send({ id: fake.idOf(1), result: summary })
    await undoing

    expect(beforeReply.undo).toEqual({ running: false, error: unreadable })
    expect(flow.getApplyFlow().undo).toEqual({
      running: false,
      error: unreadable,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(fake.posted).toHaveLength(2)
  })

  it("keeps an external apply locked after an otherwise valid empty-id undo completion", async () => {
    const { flow, answer, event } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    const running = flow.getApplyFlow()

    event("undo.finished", {
      ...undo,
      batchId: "",
      running: false,
      summary,
    })

    expect(flow.getApplyFlow()).toBe(running)
    expect(flow.getApplyFlow().elsewhere).toBe("external-run")
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    event("apply.finished", { ...finished, batchId: "external-run" })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("still accepts null as a readable global undo completion", async () => {
    const { flow, answer, event, refresh } = load()
    await answer({ run: null, undo: { ...undo, batchId: null } })

    event("undo.finished", {
      ...undo,
      batchId: null,
      running: false,
      summary,
    })

    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: "all",
      running: false,
      summary,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
  })
})

describe("stale unreadable completions", () => {
  it("keeps the readable result of a completed apply", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })
    const completed = flow.getApplyFlow()

    event("apply.finished", { ...finished, error: 42 })

    expect(flow.getApplyFlow()).toBe(completed)
    expect(flow.getApplyFlow().finished).toEqual(finished)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
  })

  it("keeps the readable result of a completed undo", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { flow, answer, event, refresh } = load()
    await answer({
      run: { ...setupRun, finished },
      undo: { ...undo, running: false, summary },
    })
    const completed = flow.getApplyFlow()

    event("undo.finished", { ...undo, summary: "restored" })

    expect(flow.getApplyFlow()).toBe(completed)
    expect(flow.getApplyFlow().undo).toEqual({ running: false, summary })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(refresh.mock.calls.flat()).toEqual(refreshedPrefixes)
  })
})

describe("a failed apply reply after an unreadable completion", () => {
  const refusedReply = {
    error: { code: "busy", message: "Another change is running." },
  }
  const invalidResultReply = { result: { batchId: 12 } }

  it.each([
    { name: "a refused reply", reply: refusedReply },
    { name: "an invalid result", reply: invalidResultReply },
  ])("$name stops buffering later external runs", async ({ reply }) => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    event("apply.finished", { error: null })
    const outcome = flow.getApplyFlow().finished
    expect(outcome?.error).toBe(unreadable)

    fake.send({ id: fake.idOf(1), ...reply })
    await applying

    expect(flow.getApplyFlow().finished).toBe(outcome)
    expect(flow.getApplyFlow().batchId).toBeUndefined()
    expect(flow.getApplyFlow().error).toBeUndefined()
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    expect(flow.getApplyFlow().elsewhere).toBe("external-run")
    expect(isChanging(flow.getApplyFlow())).toBe(true)

    event("apply.finished", { ...finished, batchId: "external-run" })
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(flow.getApplyFlow().finished).toBe(outcome)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("a refused reply drains queued runs in completion order", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    // This earlier progress must not relock the unreadable run when the reply fails.
    event("apply.progress", progress("a", 0, "running"))
    event("apply.finished", null)
    const outcome = flow.getApplyFlow().finished
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()

    fake.send({ id: fake.idOf(1), ...refusedReply })
    await applying

    expect(flow.getApplyFlow().elsewhere).toBe("external-run")
    expect(flow.getApplyFlow().finished).toBe(outcome)
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    event("apply.finished", { ...finished, batchId: "external-run" })
    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(flow.getApplyFlow().finished?.error).toBe(unreadable)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("an invalid result does not revive progress queued before unreadable completions", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    event("apply.progress", progress("a", 0, "running"))
    event("apply.finished", null)
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    event("apply.finished", { error: null })
    const outcome = flow.getApplyFlow().finished

    fake.send({ id: fake.idOf(1), ...invalidResultReply })
    await applying

    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(flow.getApplyFlow().finished).toBe(outcome)
    expect(flow.getApplyFlow().finished?.error).toBe(unreadable)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    // A later run is still observed, rather than disappearing into the old queue.
    event("apply.restorePoint", { batchId: "later-run" })
    expect(flow.getApplyFlow().elsewhere).toBe("later-run")
    event("apply.finished", { ...finished, batchId: "later-run" })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("drains a readable external completion queued before an invalid reply", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const applying = flow.applyPlan(["a", "b"], preview)
    event("apply.progress", progress("a", 0, "running"))
    event("apply.finished", null)
    event("apply.restorePoint", { batchId: "external-run" })
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "external-run",
    })
    event("apply.finished", { ...finished, batchId: "external-run" })

    fake.send({ id: fake.idOf(1), result: { batchId: null } })
    await applying

    expect(flow.getApplyFlow().elsewhere).toBeUndefined()
    expect(flow.getApplyFlow().finished?.error).toBe(unreadable)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    event("apply.progress", {
      ...progress("a", 0, "running"),
      batchId: "later-run",
    })
    expect(flow.getApplyFlow().elsewhere).toBe("later-run")
    event("apply.finished", { ...finished, batchId: "later-run" })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("keeps a replacement run's correlation and queued progress when the old reply fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { fake, flow, answer, event } = load()
    await answer({ run: null, undo: null })
    const old = flow.applyPlan(["a"], preview)
    event("apply.finished", null)
    flow.resetApply()
    const replacement = flow.applyPlan(["b"], preview)
    event("apply.progress", progress("b", 1, "running"))

    fake.send({ id: fake.idOf(1), result: { batchId: 12 } })
    await old
    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      request: { tweakIds: ["b"] },
    })
    expect(flow.getApplyFlow().batchId).toBeUndefined()
    expect(flow.getApplyFlow().finished).toBeUndefined()

    fake.send({ id: fake.idOf(2), result: { batchId } })
    await replacement
    expect(flow.getApplyFlow()).toMatchObject({
      phase: "applying",
      batchId,
      results: { b: { status: "running" } },
    })
    event("apply.finished", finished)
    expect(flow.getApplyFlow().finished).toEqual(finished)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })
})

describe("putting away an unreadable run before its reply", () => {
  const lateReplies: readonly {
    name: string
    reply: { error: unknown } | { result: unknown }
  }[] = [
    { name: "a successful reply", reply: { result: { batchId: "old-run" } } },
    {
      name: "a failed reply",
      reply: { error: { code: "busy", message: "Another change is running." } },
    },
  ]

  it.each(lateReplies)(
    "preserves the external lock across reset and $name",
    async ({ reply }) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event } = load()
      await answer({ run: null, undo: null })
      const old = flow.applyPlan(["a"], preview)
      event("apply.progress", {
        ...progress("a", 0, "running"),
        batchId: "old-run",
      })
      event("apply.finished", null)
      event("apply.progress", {
        ...progress("b", 1, "running"),
        batchId: "external-run",
      })

      flow.resetApply()

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "idle",
        elsewhere: "external-run",
      })
      expect(flow.getApplyFlow().finished).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(true)
      await flow.applyPlan(["b"], preview)
      expect(fake.posted).toHaveLength(2)

      fake.send({ id: fake.idOf(1), ...reply })
      await old
      expect(flow.getApplyFlow()).toMatchObject({
        phase: "idle",
        elsewhere: "external-run",
      })
      expect(flow.getApplyFlow().batchId).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(true)

      event("apply.finished", { ...finished, batchId: "external-run" })
      expect(flow.getApplyFlow().elsewhere).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      const replacement = flow.applyPlan(["b"], preview)
      fake.send({ id: fake.idOf(2), result: { batchId } })
      await replacement
      event("apply.finished", finished)
      expect(flow.getApplyFlow().finished).toEqual(finished)
    }
  )

  it.each(["apply", "undo"])(
    "reconciles queued external progress before starting a replacement %s",
    async (replacement) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event } = load()
      await answer({ run: null, undo: null })
      const old = flow.applyPlan(["a"], preview)
      event("apply.finished", null)
      const outcome = flow.getApplyFlow().finished
      event("apply.restorePoint", { batchId: "external-run" })

      if (replacement === "apply") await flow.applyPlan(["b"], preview)
      else await flow.undoHistory({ batchId: "history-batch", lastEntry: 1 })

      expect(flow.getApplyFlow().elsewhere).toBe("external-run")
      expect(flow.getApplyFlow().finished).toBe(outcome)
      expect(isChanging(flow.getApplyFlow())).toBe(true)
      expect(fake.posted).toHaveLength(2)
      fake.send({ id: fake.idOf(1), result: { batchId: "old-run" } })
      await old
      expect(flow.getApplyFlow().finished?.error).toBe(unreadable)
      expect(flow.getApplyFlow().elsewhere).toBe("external-run")

      event("apply.finished", { ...finished, batchId: "external-run" })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
    }
  )

  it.each(["readable", "unreadable"])(
    "keeps a queued %s external completion settled through reset and replacement",
    async (completion) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event } = load()
      await answer({ run: null, undo: null })
      const old = flow.applyPlan(["a"], preview)
      event("apply.progress", {
        ...progress("a", 0, "running"),
        batchId: "old-run",
      })
      event("apply.finished", null)
      event("apply.progress", {
        ...progress("a", 0, "running"),
        batchId: "external-run",
      })
      event(
        "apply.finished",
        completion === "readable"
          ? { ...finished, batchId: "external-run" }
          : { batchId: "external-run", error: 42 }
      )

      flow.resetApply()

      expect(flow.getApplyFlow().phase).toBe("idle")
      expect(flow.getApplyFlow().elsewhere).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      const replacement = flow.applyPlan(["b"], preview)
      event("apply.progress", progress("b", 1, "running"))
      fake.send({ id: fake.idOf(1), result: { batchId: "old-run" } })
      await old
      expect(flow.getApplyFlow()).toMatchObject({
        phase: "starting",
        request: { tweakIds: ["b"] },
      })
      expect(flow.getApplyFlow().batchId).toBeUndefined()
      fake.send({ id: fake.idOf(2), result: { batchId } })
      await replacement
      expect(flow.getApplyFlow()).toMatchObject({
        phase: "applying",
        batchId,
        results: { b: { status: "running" } },
      })
      event("apply.finished", finished)
      expect(isChanging(flow.getApplyFlow())).toBe(false)
    }
  )
})

describe("confirmed undo scope", () => {
  it.each([batchId, 12])(
    "cannot target undo after an invalid completion and a late %s reply",
    async (replyBatchId) => {
      vi.spyOn(console, "error").mockImplementation(() => {})
      const { fake, flow, answer, event } = load()
      await answer({ run: null, undo: null })
      const applying = flow.applyPlan(["a"], preview)
      event("apply.finished", { error: null })
      expect(flow.getApplyFlow().finished).toMatchObject({
        error: unreadable,
        journaled: false,
      })
      expect(flow.getApplyFlow().finished?.batchId).toBeUndefined()

      await flow.undoApply(batchId, 0)

      expect(flow.getApplyFlow().undo).toEqual({
        running: false,
        error: "The finished run changed. Refresh History and retry undo.",
      })
      expect(fake.posted.map((request) => request.method)).toEqual([
        "changes.status",
        "plan.apply",
      ])
      event("apply.progress", progress("a", 0, "running"))
      fake.send({ id: fake.idOf(1), result: { batchId: replyBatchId } })
      await applying
      event("apply.finished", finished)

      await flow.undoApply(batchId, 0)

      expect(flow.getApplyFlow().finished).toMatchObject({
        error: unreadable,
        journaled: false,
      })
      expect(flow.getApplyFlow().batchId).toBe(
        typeof replyBatchId === "string" ? batchId : undefined
      )
      expect(flow.getApplyFlow().elsewhere).toBeUndefined()
      expect(isChanging(flow.getApplyFlow())).toBe(false)
      expect(fake.posted).toHaveLength(2)
    }
  )

  it("refuses an empty confirmed batch id", async () => {
    const { fake, flow, answer } = load()
    await answer({
      run: {
        ...setupRun,
        batchId: "",
        finished: { ...finished, batchId: "" },
      },
      undo: null,
    })

    await flow.undoApply("", 0)

    expect(fake.posted).toHaveLength(1)
    expect(flow.getApplyFlow().undo).toEqual({
      running: false,
      error: "The finished run changed. Refresh History and retry undo.",
    })
  })

  it("submits the confirmed first-entry token without replacing zero", async () => {
    const { fake, flow, answer } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })

    const undo = flow.undoApply(batchId, 0)
    expect(fake.posted[1]).toMatchObject({
      method: "history.revert",
      params: { batchId, lastEntry: 0 },
    })
    expect(flow.getApplyFlow().undo).toEqual({ running: true })
    fake.send({ id: fake.idOf(1), result: summary })
    await undo
    expect(flow.getApplyFlow().undo).toEqual({ running: false, summary })
  })

  it("keeps a stale-scope error and requires a fresh confirmation instead of retrying", async () => {
    const { fake, flow, answer } = load()
    await answer({ run: { ...setupRun, finished }, undo: null })

    const undo = flow.undoApply(batchId, 1)
    expect(fake.posted[1]?.params).toEqual({ batchId, lastEntry: 1 })
    fake.send({
      id: fake.idOf(1),
      error: {
        code: "historyChanged",
        message: "History changed. Refresh and retry.",
      },
    })
    await undo

    expect(flow.getApplyFlow().undo).toEqual({
      running: false,
      error: "History changed. Refresh and retry.",
    })
    expect(fake.posted.map((request) => request.method)).toEqual([
      "changes.status",
      "history.revert",
    ])
  })

  it("refuses a confirmation for a different finished run", async () => {
    const { fake, flow, answer } = load()
    await answer({
      run: {
        ...setupRun,
        batchId: "new-batch",
        finished: { ...finished, batchId: "new-batch" },
      },
      undo: null,
    })

    await flow.undoApply(batchId, 1)
    expect(fake.posted).toHaveLength(1)
    expect(flow.getApplyFlow()).toMatchObject({
      batchId: "new-batch",
      undo: {
        running: false,
        error: "The finished run changed. Refresh History and retry undo.",
      },
    })
  })

  it("cannot undo while another change is running", async () => {
    const { fake, flow, answer } = load()
    await answer({ run: setupRun, undo: null })

    await flow.undoApply(batchId, 1)
    expect(fake.posted).toHaveLength(1)
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().undo).toBeUndefined()
  })

  it("submits every confirmed global extent, including unreadable batches", async () => {
    const { fake, flow, answer } = load()
    await answer({ run: null, undo: null })
    const batches = [
      { batchId, lastEntry: 0 },
      { batchId: "unreadable", lastEntry: null },
    ]

    const undo = flow.undoHistory({ batches })
    expect(fake.posted[1]).toMatchObject({
      method: "history.revertAll",
      params: { batches },
    })
    fake.send({ id: fake.idOf(1), result: summary })
    await undo
    expect(flow.getApplyFlow().historyUndo).toEqual({
      key: "all",
      running: false,
      summary,
    })
  })

  it("preserves separate dependent outcomes for a targeted undo", async () => {
    const { fake, flow, answer } = load()
    await answer({ run: null, undo: null })
    const outcome = {
      ...summary,
      succeededDependents: [{ id: "awake", title: "Stay awake" }],
      failedDependents: [{ id: "display", title: "Display policy" }],
    }

    const undo = flow.undoHistory({ batchId, lastEntry: 3, tweakId: "power" })
    expect(fake.posted[1]?.params).toEqual({
      batchId,
      lastEntry: 3,
      tweakIds: ["power"],
    })
    fake.send({ id: fake.idOf(1), result: outcome })
    await undo
    expect(flow.getApplyFlow().historyUndo?.summary).toEqual(outcome)
  })
})

describe("normal local apply phases", () => {
  const planItem = (id: string, requiresReboot = false): PlanItem => ({
    id,
    title: id.toUpperCase(),
    category: "privacy",
    requiresReboot,
    package: null,
  })

  const makePreview = (items: readonly PlanItem[]): PlanPreview => ({
    items,
    rebootRequired: items.some((planned) => planned.requiresReboot),
    addedDependencies: [],
    warnings: [],
    memoryIntegrityBlockers: [],
  })

  const setupPreview: SetupPreview = {
    ...makePreview([
      planItem("setup.selected"),
      planItem("setup.dependency", true),
    ]),
    changeCount: 2,
    alreadyApplied: 1,
    notApplicable: 0,
    unknown: [],
    choices: [],
  }

  const findings: readonly ScanFinding[] = [
    {
      id: "fictional-timer",
      title: "Remove a fictional timer override",
      severity: "harmful",
      current: "Overridden",
      recommended: "Let Windows choose",
      explanation: "A fictional scanner finding.",
      instructions: null,
      sources: [],
      fixable: true,
      fixRequiresReboot: true,
      fixDescription: "Remove the override.",
    },
    {
      id: "fictional-network",
      title: "Remove a fictional network override",
      severity: "placebo",
      current: "Overridden",
      recommended: "Let Windows choose",
      explanation: "Another fictional scanner finding.",
      instructions: null,
      sources: [],
      fixable: true,
      fixRequiresReboot: false,
      fixDescription: "Remove the override.",
    },
  ]

  const stepProgress = (
    id: string,
    tweakId: string,
    index: number,
    total: number,
    status: TweakStepStatus,
    message: string | null = null
  ): ApplyProgress => ({ batchId: id, tweakId, index, total, status, message })

  const makeFinished = (id: string): ApplyFinished => ({
    batchId: id,
    journaled: true,
    restorePointError: null,
    rebootRequired: false,
    error: null,
    explorer: null,
    recheck: [],
  })

  async function loadIdle() {
    const { fake, flow, pending, answer } = load()
    await answer({ run: null, undo: null })
    const typedEvent = <E extends BridgeEvent>(
      name: E,
      payload: BridgeEvents[E]
    ) => fake.send({ event: name, payload })
    return { fake, flow, pending, event: typedEvent }
  }

  it("starts a plan, follows restore-point and tweak progress, and finishes only on the event", async () => {
    const { fake, flow, event } = await loadIdle()
    const id = "local-plan-phases"
    const requested = ["plan.target"]
    const planned = makePreview([
      planItem("plan.dependency"),
      planItem("plan.target", true),
    ])
    expect(flow.getApplyFlow().phase).toBe("idle")

    const applying = flow.applyPlan(requested, planned)

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      request: { method: "plan.apply", tweakIds: requested },
      items: planned.items,
      results: {},
      log: [],
      skipRestorePoint: false,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(true)
    expect(fake.posted[1]).toEqual({
      id: fake.idOf(1),
      method: "plan.apply",
      params: {
        tweakIds: requested,
        items: planned.items,
        skipRestorePoint: false,
      },
    })
    fake.send({ id: fake.idOf(1), result: { batchId: id } })
    await applying

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      batchId: id,
      results: {},
      log: [],
    })
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(isChanging(flow.getApplyFlow())).toBe(true)

    event("apply.restorePoint", { batchId: id })
    expect(flow.getApplyFlow().phase).toBe("restorePoint")
    expect(flow.getApplyFlow().log.map((line) => line.progress)).toEqual([null])
    expect(isChanging(flow.getApplyFlow())).toBe(true)

    event(
      "apply.progress",
      stepProgress(id, "plan.dependency", 0, 2, "running")
    )
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().results["plan.dependency"]).toEqual(
      stepProgress(id, "plan.dependency", 0, 2, "running")
    )
    event("apply.progress", stepProgress(id, "plan.dependency", 0, 2, "done"))
    event("apply.progress", stepProgress(id, "plan.target", 1, 2, "done"))
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(isChanging(flow.getApplyFlow())).toBe(true)

    const outcome = { ...makeFinished(id), rebootRequired: true }
    event("apply.finished", outcome)

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      batchId: id,
      items: planned.items,
      finished: outcome,
      results: {
        "plan.dependency": { status: "done" },
        "plan.target": { status: "done" },
      },
    })
    expect(
      flow.getApplyFlow().log.map((line) => line.progress?.status ?? null)
    ).toEqual([null, "running", "done", "done"])
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("returns a refused request to idle with the host error and the current pending version", async () => {
    const { fake, flow, pending } = await loadIdle()
    pending.add(["refused.target", "refused.unrelated"])
    const version = pending.version()
    const applying = flow.applyPlan(
      ["refused.target"],
      makePreview([planItem("refused.target")])
    )
    expect(flow.getApplyFlow().phase).toBe("starting")
    pending.set("refused.picked-before-reply", true)
    const refusedVersion = pending.version()

    fake.send({
      id: fake.idOf(1),
      error: {
        code: "busy",
        message: "Another Zeroframe change is running.",
      },
    })
    await applying

    expect(flow.getApplyFlow()).toEqual({
      phase: "idle",
      items: [],
      results: {},
      log: [],
      skipRestorePoint: false,
      error: "Another Zeroframe change is running.",
      pendingVersion: refusedVersion,
    })
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(refusedVersion).toBe(version + 1)
    expect(pending.version()).toBe(refusedVersion)
  })

  it("records required restore-point failure without changing pending and retries the same request and items only explicitly", async () => {
    const { fake, flow, pending, event } = await loadIdle()
    const firstBatch = "local-restore-point-required"
    const retryBatch = "local-restore-point-explicit-retry"
    const requested = ["restore.target"]
    const planned = makePreview([
      planItem("restore.dependency"),
      planItem("restore.target", true),
    ])
    pending.add(["restore.target", "restore.unrelated"])
    const version = pending.version()
    const applying = flow.applyPlan(requested, planned)
    const request = flow.getApplyFlow().request
    fake.send({ id: fake.idOf(1), result: { batchId: firstBatch } })
    await applying
    event("apply.restorePoint", { batchId: firstBatch })

    const failure = {
      ...makeFinished(firstBatch),
      journaled: false,
      restorePointError: "System Restore is unavailable.",
    }
    event("apply.finished", failure)

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "restorePointFailed",
      request: { method: "plan.apply", tweakIds: requested },
      items: planned.items,
      finished: failure,
      results: {},
      pendingVersion: version,
    })
    expect(flow.getApplyFlow().request).toBe(request)
    expect(flow.getApplyFlow().items).toBe(planned.items)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
    expect(pending.version()).toBe(version)
    expect(fake.posted).toHaveLength(2)

    const retrying = flow.retryWithoutRestorePoint()

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      skipRestorePoint: true,
      results: {},
      log: [],
    })
    expect(flow.getApplyFlow().request).toBe(request)
    expect(flow.getApplyFlow().items).toBe(planned.items)
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(flow.getApplyFlow().batchId).toBeUndefined()
    expect(fake.posted[2]).toEqual({
      id: fake.idOf(2),
      method: "plan.apply",
      params: {
        tweakIds: requested,
        items: planned.items,
        skipRestorePoint: true,
      },
    })
    fake.send({ id: fake.idOf(2), result: { batchId: retryBatch } })
    await retrying
    expect(flow.getApplyFlow().phase).toBe("starting")
    event(
      "apply.progress",
      stepProgress(retryBatch, "restore.dependency", 0, 2, "done")
    )
    event(
      "apply.progress",
      stepProgress(retryBatch, "restore.target", 1, 2, "done")
    )
    event("apply.finished", makeFinished(retryBatch))

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      batchId: retryBatch,
      skipRestorePoint: true,
      finished: makeFinished(retryBatch),
      pendingVersion: pending.version(),
    })
    expect(pending.version()).toBe(version + 1)
    expect(isChanging(flow.getApplyFlow())).toBe(false)
  })

  it.each([false, true])(
    "maps setup's newUsers=%s choice and the preview into its request",
    async (newUsers) => {
      const { fake, flow, event } = await loadIdle()
      const id = `local-setup-new-users-${newUsers}`
      const applying = newUsers
        ? flow.applySetup(setupPreview, true)
        : flow.applySetup(setupPreview)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "starting",
        request: { method: "setup.apply", newUsers },
        items: setupPreview.items,
        skipRestorePoint: false,
      })
      expect(fake.posted[1]).toEqual({
        id: fake.idOf(1),
        method: "setup.apply",
        params: {
          newUsers,
          items: setupPreview.items,
          skipRestorePoint: false,
        },
      })
      fake.send({ id: fake.idOf(1), result: { batchId: id } })
      await applying
      expect(flow.getApplyFlow().phase).toBe("starting")
      event("apply.restorePoint", { batchId: id })
      event("apply.progress", stepProgress(id, "setup.selected", 0, 2, "done"))
      event(
        "apply.progress",
        stepProgress(id, "setup.dependency", 1, 2, "done")
      )
      const outcome = { ...makeFinished(id), rebootRequired: true }
      event("apply.finished", outcome)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "done",
        request: { method: "setup.apply", newUsers },
        finished: outcome,
        results: {
          "setup.selected": { status: "done" },
          "setup.dependency": { status: "done" },
        },
      })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
    }
  )

  it.each([false, true])(
    "maps scanner findings into ordered fix items with skipRestorePoint=%s",
    async (skipRestorePoint) => {
      const { fake, flow, event } = await loadIdle()
      const id = `local-scanner-skip-restore-${skipRestorePoint}`
      const expectedItems: readonly PlanItem[] = [
        {
          id: "scan.fictional-timer",
          title: "Remove a fictional timer override",
          category: "scan",
          requiresReboot: true,
          package: null,
        },
        {
          id: "scan.fictional-network",
          title: "Remove a fictional network override",
          category: "scan",
          requiresReboot: false,
          package: null,
        },
      ]
      const findingIds = ["fictional-timer", "fictional-network"]
      const applying = skipRestorePoint
        ? flow.fixFindings(findings, true)
        : flow.fixFindings(findings)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "starting",
        request: { method: "scan.fix", findingIds },
        items: expectedItems,
        skipRestorePoint,
      })
      expect(fake.posted[1]).toEqual({
        id: fake.idOf(1),
        method: "scan.fix",
        params: { findingIds, items: expectedItems, skipRestorePoint },
      })
      fake.send({ id: fake.idOf(1), result: { batchId: id } })
      await applying
      expect(flow.getApplyFlow().phase).toBe("starting")
      if (!skipRestorePoint) event("apply.restorePoint", { batchId: id })
      event(
        "apply.progress",
        stepProgress(id, "scan.fictional-timer", 0, 2, "done")
      )
      event(
        "apply.progress",
        stepProgress(id, "scan.fictional-network", 1, 2, "done")
      )
      const outcome = { ...makeFinished(id), rebootRequired: true }
      event("apply.finished", outcome)

      expect(flow.getApplyFlow()).toMatchObject({
        phase: "done",
        request: { method: "scan.fix", findingIds },
        items: expectedItems,
        finished: outcome,
        results: {
          "scan.fictional-timer": { status: "done" },
          "scan.fictional-network": { status: "done" },
        },
      })
      expect(isChanging(flow.getApplyFlow())).toBe(false)
    }
  )

  it("records one pending-version change after partial failure and keeps that snapshot when new picks arrive", async () => {
    const { fake, flow, pending, event } = await loadIdle()
    const id = "local-pending-partial-failure"
    const planned = makePreview([
      planItem("pending.done"),
      planItem("pending.failed"),
      planItem("pending.skipped"),
      planItem("pending.interrupted"),
      planItem("pending.unreached"),
    ])
    const picks = [
      "pending.done",
      "pending.failed",
      "pending.skipped",
      "pending.interrupted",
      "pending.unreached",
      "pending.unrelated",
    ]
    pending.add(picks)
    const version = pending.version()
    const applying = flow.applyPlan(
      planned.items.map((plannedItem) => plannedItem.id),
      planned
    )
    fake.send({ id: fake.idOf(1), result: { batchId: id } })
    await applying
    event("apply.restorePoint", { batchId: id })
    event("apply.progress", stepProgress(id, "pending.done", 0, 5, "done"))
    event(
      "apply.progress",
      stepProgress(id, "pending.failed", 1, 5, "failed", "Could not apply.")
    )
    event(
      "apply.progress",
      stepProgress(id, "pending.skipped", 2, 5, "skipped", "Not applicable.")
    )
    event(
      "apply.progress",
      stepProgress(id, "pending.interrupted", 3, 5, "running")
    )
    // Setup can report selection items outside its preview; those picks are not this plan's to remove.
    event("apply.progress", stepProgress(id, "pending.unrelated", 4, 5, "done"))
    expect(pending.version()).toBe(version)

    const outcome = {
      ...makeFinished(id),
      error: "The run stopped before the remaining changes.",
    }
    event("apply.finished", outcome)

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      finished: outcome,
      results: {
        "pending.done": { status: "done" },
        "pending.failed": { status: "failed", message: "Could not apply." },
        "pending.skipped": { status: "skipped", message: "Not applicable." },
        "pending.interrupted": { status: "failed", message: outcome.error },
        "pending.unrelated": { status: "done" },
      },
      pendingVersion: pending.version(),
    })
    expect(flow.getApplyFlow().results["pending.unreached"]).toBeUndefined()
    expect(pending.version()).toBe(version + 1)
    expect(isChanging(flow.getApplyFlow())).toBe(false)

    const finishedVersion = flow.getApplyFlow().pendingVersion
    expect(pending.ids()).toEqual([
      "pending.interrupted",
      "pending.unreached",
      "pending.unrelated",
    ])
    pending.set("pending.picked-after-finish", true)
    expect(pending.version()).toBe(version + 2)
    expect(flow.getApplyFlow().pendingVersion).toBe(finishedVersion)
  })
})

describe("dispose lifecycle", () => {
  const setupPreview: SetupPreview = {
    ...preview,
    changeCount: 2,
    alreadyApplied: 0,
    notApplicable: 0,
    unknown: [],
    choices: [],
  }

  const finding: ScanFinding = {
    id: "dispose-finding",
    title: "Dispose finding",
    severity: "harmful",
    current: "On",
    recommended: "Off",
    explanation: "Example finding.",
    instructions: null,
    sources: [],
    fixable: true,
    fixRequiresReboot: false,
    fixDescription: "Fix it.",
  }

  it("ignores a late changes.status settlement after dispose", async () => {
    const { fake, flow, pending, refresh } = load()
    pending.add(["a"])
    const before = flow.getApplyFlow()

    flow.dispose()
    fake.send({
      id: fake.idOf(0),
      result: { run: { ...setupRun, finished }, undo },
    })
    await Promise.resolve()
    await Promise.resolve()

    expect(flow.getApplyFlow()).toBe(before)
    expect(refresh).not.toHaveBeenCalled()
    expect(pending.ids()).toEqual(["a"])
  })

  it.each(["resolved", "rejected"] as const)(
    "ignores a late %s applyPlan reply after dispose",
    async (outcome) => {
      const { fake, flow, pending, answer, event, refresh } = load()
      await answer({ run: null, undo: null })
      pending.add(["a", "b"])

      const applying = flow.applyPlan(["a", "b"], preview)
      const before = flow.getApplyFlow()
      flow.dispose()

      fake.send(
        outcome === "resolved"
          ? { id: fake.idOf(1), result: { batchId } }
          : {
              id: fake.idOf(1),
              error: { code: "busy", message: "Another change is running." },
            }
      )
      await applying
      event("apply.finished", finished)

      expect(flow.getApplyFlow()).toBe(before)
      expect(refresh).not.toHaveBeenCalled()
      expect(pending.ids()).toEqual(["a", "b"])
    }
  )

  it.each(["resolved", "rejected"] as const)(
    "ignores a late %s undoApply reply after dispose",
    async (outcome) => {
      const { fake, flow, answer, refresh } = load()
      await answer({ run: { ...setupRun, finished }, undo: null })

      const undoing = flow.undoApply(batchId, 1)
      const before = flow.getApplyFlow()
      flow.dispose()

      fake.send(
        outcome === "resolved"
          ? { id: fake.idOf(1), result: summary }
          : {
              id: fake.idOf(1),
              error: { code: "busy", message: "Another change is running." },
            }
      )
      await undoing

      expect(flow.getApplyFlow()).toBe(before)
      expect(refresh).not.toHaveBeenCalled()
    }
  )

  it.each(["resolved", "rejected"] as const)(
    "ignores a late %s undoHistory reply after dispose",
    async (outcome) => {
      const { fake, flow, answer, refresh } = load()
      await answer({ run: null, undo: null })

      const undoing = flow.undoHistory({ batchId, lastEntry: 1 })
      const before = flow.getApplyFlow()
      flow.dispose()

      fake.send(
        outcome === "resolved"
          ? { id: fake.idOf(1), result: summary }
          : {
              id: fake.idOf(1),
              error: { code: "sessionOpen", message: "Close the game first." },
            }
      )
      await undoing

      expect(flow.getApplyFlow()).toBe(before)
      expect(refresh).not.toHaveBeenCalled()
    }
  )

  it("treats all mutating actions as no-ops after dispose", async () => {
    const base = memoryStorage()
    const setItem = vi.fn((key: string, value: string) =>
      base.setItem(key, value)
    )
    const storage: ApplyFlowStorage = {
      getItem: (key) => base.getItem(key),
      setItem,
    }
    const { fake, flow, answer, refresh } = load(storage)
    await answer({ run: { ...setupRun, finished }, undo: null })
    const before = flow.getApplyFlow()
    const postedBefore = fake.posted.length

    flow.dispose()
    flow.dispose()

    await flow.applyPlan(["a"], preview)
    await flow.applySetup(setupPreview)
    await flow.fixFindings([finding])
    await flow.undoApply(batchId, 1)
    await flow.undoHistory({ batchId, lastEntry: 1 })
    flow.resetApply()

    expect(flow.getApplyFlow()).toBe(before)
    expect(fake.posted).toHaveLength(postedBefore)
    expect(setItem).not.toHaveBeenCalled()
    expect(refresh).not.toHaveBeenCalled()
  })

  it("treats retryWithoutRestorePoint and dismissApplyError as no-ops after dispose", async () => {
    const restoreFlow = load()
    await restoreFlow.answer({
      run: {
        ...setupRun,
        finished: {
          ...finished,
          journaled: false,
          restorePointError: "System Restore is disabled.",
        },
      },
      undo: null,
    })
    const beforeRetry = restoreFlow.flow.getApplyFlow()
    expect(beforeRetry.phase).toBe("restorePointFailed")
    restoreFlow.flow.dispose()

    await restoreFlow.flow.retryWithoutRestorePoint()
    expect(restoreFlow.flow.getApplyFlow()).toBe(beforeRetry)
    expect(restoreFlow.fake.posted).toHaveLength(1)

    const errorFlow = load()
    await errorFlow.answer({ run: null, undo: null })
    const applying = errorFlow.flow.applyPlan(["a"], preview)
    errorFlow.fake.send({
      id: errorFlow.fake.idOf(1),
      error: { code: "busy", message: "Another change is running." },
    })
    await applying
    const beforeDismiss = errorFlow.flow.getApplyFlow()
    expect(beforeDismiss.error).toBe("Another change is running.")
    errorFlow.flow.dispose()

    errorFlow.flow.dismissApplyError()
    expect(errorFlow.flow.getApplyFlow()).toBe(beforeDismiss)
  })

  it("skips remaining buffered events when a subscriber disposes mid-flush", async () => {
    const { flow, pending, answer, event, refresh } = load()
    pending.add(["a", "b"])
    event("apply.progress", progress("b", 1, "running"))
    event("apply.finished", finished)
    flow.subscribe(() => {
      if (flow.getApplyFlow().results.b?.status === "running") {
        flow.dispose()
      }
    })

    await answer({ run: setupRun, undo: null })

    expect(flow.getApplyFlow().results.b?.status).toBe("running")
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(refresh).not.toHaveBeenCalled()
    expect(pending.ids()).toEqual(["a", "b"])
  })
})
