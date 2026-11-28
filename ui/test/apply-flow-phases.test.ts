import { describe, expect, it, onTestFinished, vi } from "@effect/vitest"
import type {
  ApplyFinished,
  ApplyProgress,
  BridgeEvent,
  BridgeEvents,
  PlanItem,
  PlanPreview,
  ScanFinding,
  SetupPreview,
  TweakStepStatus,
  TweakSummary,
} from "@/bridge"

import { fakeHost } from "./fake-host"

const item = (id: string, requiresReboot = false): PlanItem => ({
  id,
  title: id.toUpperCase(),
  category: "privacy",
  requiresReboot,
  package: null,
})

const pick = (id: string): TweakSummary => ({
  id,
  title: id.toUpperCase(),
  category: "privacy",
  description: "A fictional pending change.",
  evidence: "recommended",
  tier: "safe",
  vanguard: "safe",
  scope: "machine",
  requiresReboot: false,
  state: "notApplied",
  stateReason: null,
  profiles: [],
  leftOut: false,
})

const preview = (items: readonly PlanItem[]): PlanPreview => ({
  items,
  rebootRequired: items.some((planned) => planned.requiresReboot),
  addedDependencies: [],
  warnings: [],
  memoryIntegrityBlockers: [],
})

const setupPreview: SetupPreview = {
  ...preview([item("setup.selected"), item("setup.dependency", true)]),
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

const progress = (
  batchId: string,
  tweakId: string,
  index: number,
  total: number,
  status: TweakStepStatus,
  message: string | null = null
): ApplyProgress => ({ batchId, tweakId, index, total, status, message })

const finished = (batchId: string): ApplyFinished => ({
  batchId,
  journaled: true,
  restorePointError: null,
  rebootRequired: false,
  error: null,
  explorer: null,
  recheck: [],
})

async function load() {
  const fake = fakeHost()
  vi.stubGlobal("window", { chrome: { webview: fake.host } })
  vi.resetModules()
  // The bridge captures window on import; each node case needs the host and stores in one fresh graph.
  const flow = await import("@/lib/apply-flow")
  const pending = await import("@/lib/pending")
  onTestFinished(() => {
    flow.resetApply()
    pending.clearPending()
    fake.listeners.clear()
  })
  expect(fake.posted.map((request) => request.method)).toEqual([
    "changes.status",
  ])
  fake.send({ id: fake.idOf(0), result: { run: null, undo: null } })
  // Resolving changes.status queues adoption before this continuation.
  await Promise.resolve()
  const event = <E extends BridgeEvent>(name: E, payload: BridgeEvents[E]) =>
    fake.send({ event: name, payload })
  return { fake, flow, pending, event }
}

describe("normal local apply phases", () => {
  it("starts a plan, follows restore-point and tweak progress, and finishes only on the event", async () => {
    const { fake, flow, event } = await load()
    const batchId = "local-plan-phases"
    const requested = ["plan.target"]
    const planned = preview([
      item("plan.dependency"),
      item("plan.target", true),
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
    expect(flow.isChanging(flow.getApplyFlow())).toBe(true)
    expect(fake.posted[1]).toEqual({
      id: fake.idOf(1),
      method: "plan.apply",
      params: {
        tweakIds: requested,
        items: planned.items,
        skipRestorePoint: false,
      },
    })
    fake.send({ id: fake.idOf(1), result: { batchId } })
    await applying

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "starting",
      batchId,
      results: {},
      log: [],
    })
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(flow.isChanging(flow.getApplyFlow())).toBe(true)

    event("apply.restorePoint", { batchId })
    expect(flow.getApplyFlow().phase).toBe("restorePoint")
    expect(flow.getApplyFlow().log.map((line) => line.progress)).toEqual([null])
    expect(flow.isChanging(flow.getApplyFlow())).toBe(true)

    event(
      "apply.progress",
      progress(batchId, "plan.dependency", 0, 2, "running")
    )
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().results["plan.dependency"]).toEqual(
      progress(batchId, "plan.dependency", 0, 2, "running")
    )
    event("apply.progress", progress(batchId, "plan.dependency", 0, 2, "done"))
    event("apply.progress", progress(batchId, "plan.target", 1, 2, "done"))
    expect(flow.getApplyFlow().phase).toBe("applying")
    expect(flow.getApplyFlow().finished).toBeUndefined()
    expect(flow.isChanging(flow.getApplyFlow())).toBe(true)

    const outcome = { ...finished(batchId), rebootRequired: true }
    event("apply.finished", outcome)

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      batchId,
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
    expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
  })

  it("returns a refused request to idle with the host error and the current pending version", async () => {
    const { fake, flow, pending } = await load()
    pending.addPending([pick("refused.target"), pick("refused.unrelated")])
    const version = pending.pendingVersion()
    const applying = flow.applyPlan(
      ["refused.target"],
      preview([item("refused.target")])
    )
    expect(flow.getApplyFlow().phase).toBe("starting")
    pending.setPending(pick("refused.picked-before-reply"), true)
    const refusedVersion = pending.pendingVersion()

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
    expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
    expect(refusedVersion).toBe(version + 1)
    expect(pending.pendingVersion()).toBe(refusedVersion)
  })

  it("records required restore-point failure without changing pending and retries the same request and items only explicitly", async () => {
    const { fake, flow, pending, event } = await load()
    const firstBatch = "local-restore-point-required"
    const retryBatch = "local-restore-point-explicit-retry"
    const requested = ["restore.target"]
    const planned = preview([
      item("restore.dependency"),
      item("restore.target", true),
    ])
    pending.addPending([pick("restore.target"), pick("restore.unrelated")])
    const version = pending.pendingVersion()
    const applying = flow.applyPlan(requested, planned)
    const request = flow.getApplyFlow().request
    fake.send({ id: fake.idOf(1), result: { batchId: firstBatch } })
    await applying
    event("apply.restorePoint", { batchId: firstBatch })

    const failure = {
      ...finished(firstBatch),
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
    expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
    expect(pending.pendingVersion()).toBe(version)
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
      progress(retryBatch, "restore.dependency", 0, 2, "done")
    )
    event(
      "apply.progress",
      progress(retryBatch, "restore.target", 1, 2, "done")
    )
    event("apply.finished", finished(retryBatch))

    expect(flow.getApplyFlow()).toMatchObject({
      phase: "done",
      batchId: retryBatch,
      skipRestorePoint: true,
      finished: finished(retryBatch),
      pendingVersion: pending.pendingVersion(),
    })
    expect(pending.pendingVersion()).toBe(version + 1)
    expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
  })

  it.each([false, true])(
    "maps setup's newUsers=%s choice and the preview into its request",
    async (newUsers) => {
      const { fake, flow, event } = await load()
      const batchId = `local-setup-new-users-${newUsers}`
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
      fake.send({ id: fake.idOf(1), result: { batchId } })
      await applying
      expect(flow.getApplyFlow().phase).toBe("starting")
      event("apply.restorePoint", { batchId })
      event("apply.progress", progress(batchId, "setup.selected", 0, 2, "done"))
      event(
        "apply.progress",
        progress(batchId, "setup.dependency", 1, 2, "done")
      )
      const outcome = { ...finished(batchId), rebootRequired: true }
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
      expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
    }
  )

  it.each([false, true])(
    "maps scanner findings into ordered fix items with skipRestorePoint=%s",
    async (skipRestorePoint) => {
      const { fake, flow, event } = await load()
      const batchId = `local-scanner-skip-restore-${skipRestorePoint}`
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
      fake.send({ id: fake.idOf(1), result: { batchId } })
      await applying
      expect(flow.getApplyFlow().phase).toBe("starting")
      if (!skipRestorePoint) event("apply.restorePoint", { batchId })
      event(
        "apply.progress",
        progress(batchId, "scan.fictional-timer", 0, 2, "done")
      )
      event(
        "apply.progress",
        progress(batchId, "scan.fictional-network", 1, 2, "done")
      )
      const outcome = { ...finished(batchId), rebootRequired: true }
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
      expect(flow.isChanging(flow.getApplyFlow())).toBe(false)
    }
  )
})

describe("pending picks after a local run", () => {
  it("records one pending-version change after partial failure and keeps that snapshot when new picks arrive", async () => {
    const { fake, flow, pending, event } = await load()
    const batchId = "local-pending-partial-failure"
    const planned = preview([
      item("pending.done"),
      item("pending.failed"),
      item("pending.skipped"),
      item("pending.interrupted"),
      item("pending.unreached"),
    ])
    const picks = [
      "pending.done",
      "pending.failed",
      "pending.skipped",
      "pending.interrupted",
      "pending.unreached",
      "pending.unrelated",
    ]
    pending.addPending(picks.map(pick))
    const version = pending.pendingVersion()
    const applying = flow.applyPlan(
      planned.items.map((plannedItem) => plannedItem.id),
      planned
    )
    fake.send({ id: fake.idOf(1), result: { batchId } })
    await applying
    event("apply.restorePoint", { batchId })
    event("apply.progress", progress(batchId, "pending.done", 0, 5, "done"))
    event(
      "apply.progress",
      progress(batchId, "pending.failed", 1, 5, "failed", "Could not apply.")
    )
    event(
      "apply.progress",
      progress(batchId, "pending.skipped", 2, 5, "skipped", "Not applicable.")
    )
    event(
      "apply.progress",
      progress(batchId, "pending.interrupted", 3, 5, "running")
    )
    // Setup can report selection items outside its preview; those picks are not this plan's to remove.
    event(
      "apply.progress",
      progress(batchId, "pending.unrelated", 4, 5, "done")
    )
    expect(pending.pendingVersion()).toBe(version)

    const outcome = {
      ...finished(batchId),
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
      pendingVersion: pending.pendingVersion(),
    })
    expect(flow.getApplyFlow().results["pending.unreached"]).toBeUndefined()
    expect(pending.pendingVersion()).toBe(version + 1)
    expect(flow.isChanging(flow.getApplyFlow())).toBe(false)

    const finishedVersion = flow.getApplyFlow().pendingVersion
    pending.setPending(pick("pending.picked-after-finish"), true)
    expect(pending.pendingVersion()).toBe(version + 2)
    expect(flow.getApplyFlow().pendingVersion).toBe(finishedVersion)
  })
})
