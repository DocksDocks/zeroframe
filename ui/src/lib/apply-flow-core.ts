import type {
  ApplyFinished,
  ApplyProgress,
  Bridge,
  BridgeEvents,
  ChangeStatus,
  PlanApplyParams,
  PlanPreview,
  RevertAllParams,
  RevertParams,
  RevertSummary,
  RunStatus,
  ScanFinding,
  ScanFixParams,
  SetupPreview,
  UndoStatus,
} from "@/bridge"
import { createStore, useStore } from "@/lib/store"

/**
 * idle → starting (until the reply names the batch) → restorePoint → applying → done, or restorePointFailed when
 * Windows couldn't save one and nothing changed. A run ends only on apply.finished.
 */
export type ApplyPhase =
  | "idle"
  | "starting"
  | "restorePoint"
  | "applying"
  | "done"
  | "restorePointFailed"

/** What started the run, so it can run again without a restore point. */
export type ApplyRequest =
  | { method: "plan.apply"; tweakIds: PlanApplyParams["tweakIds"] }
  /** newUsers: also for accounts created later, as `zeroframe setup --new-users` does. */
  | { method: "setup.apply"; newUsers: boolean }
  | { method: "scan.fix"; findingIds: ScanFixParams["findingIds"] }

export interface LogLine {
  at: Date
  /** Null for the restore point. */
  progress: ApplyProgress | null
}

export interface UndoState {
  running: boolean
  summary?: RevertSummary
  error?: string
  /** Undone by History's "Undo everything": the summary's count covers every batch, not only this one. */
  everything?: boolean
}

/** What an undo from History is doing or did. */
export interface HistoryUndo extends UndoState {
  /** "all", a batch id, or "batch tweak" for one tweak of a batch. */
  key: string
  /** The host's error code, such as busy, when it failed. */
  code?: string
}

/** An unreadable completion can arrive before the reply names this page's batch. */
type ApplyOutcome = Omit<ApplyFinished, "batchId"> & { batchId?: string }

export interface ApplyFlow {
  phase: ApplyPhase
  request?: ApplyRequest
  batchId?: string
  /** What the run was planned to change, in order. */
  items: RunStatus["items"]
  /** Latest step per tweak id, including tweaks outside the plan (a setup run reports its whole selection). */
  results: Record<string, ApplyProgress>
  skipRestorePoint: boolean
  finished?: ApplyOutcome
  log: LogLine[]
  /** Why the run didn't start, such as busy or needsAdmin, in the host's words. */
  error?: string
  /** Pending version when the run finished or was refused; a different one means new picks since. */
  pendingVersion?: number
  undo?: UndoState
  /** Kept here, not in History, so it outlives the screen and locks the others while it runs. */
  historyUndo?: HistoryUndo
  /** The batch id of a run this page didn't start and couldn't take up (changes.status failed, say), until that run finishes. */
  elsewhere?: string
}

export interface ApplyFlowStorage {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
}

export interface ApplyFlowDeps {
  bridge: Pick<Bridge, "call" | "on">
  invalidate: (prefix: string) => void
  pending: {
    version: () => number
    remove: (ids: string[]) => void
  }
  storage?: ApplyFlowStorage | null | undefined
}

type AnyEvent = {
  [E in keyof BridgeEvents]: { name: E; payload: BridgeEvents[E] }
}[keyof BridgeEvents]

/** A run's events. */
type FlowEvent = Exclude<AnyEvent, { name: "undo.finished" }>

type InvalidApplyEvent = { name: "apply.invalid"; raw: unknown }
type BufferedEvent =
  AnyEvent | InvalidApplyEvent | { name: "undo.invalid"; raw: unknown }

const initial: ApplyFlow = {
  phase: "idle",
  items: [],
  results: {},
  skipRestorePoint: false,
  log: [],
}

/** Where this tab notes the finished run it put away, so it doesn't take that run up again when the page loads again. */
const DISMISSED_KEY = "zeroframe.dismissedRun"

const UNREADABLE_COMPLETION =
  "Zeroframe finished, but this window can't read how it went. History shows what changed."

function errorMessage(error: unknown) {
  return error instanceof Error
    ? error.message
    : "Something went wrong. Try again."
}

function errorCode(error: unknown) {
  return error instanceof Error &&
    error.name === "HostError" &&
    "code" in error &&
    typeof error.code === "string"
    ? error.code
    : undefined
}

/** A run is under way: another can't start, and nothing resets it. */
export function isRunning(phase: ApplyPhase) {
  return (
    phase === "starting" || phase === "restorePoint" || phase === "applying"
  )
}

/** A run or an undo is under way: the host refuses other changes and selection edits as busy until it ends. */
export function isChanging(state: ApplyFlow) {
  return (
    isRunning(state.phase) ||
    !!state.undo?.running ||
    !!state.historyUndo?.running ||
    state.elsewhere !== undefined
  )
}

/**
 * An event the state has already. The host keeps each event for changes.status before it sends it, so a page that took
 * a run up can get some of them again, before or after the status.
 */
function seen(state: ApplyFlow, event: FlowEvent) {
  switch (event.name) {
    case "apply.restorePoint":
      return state.log.some((line) => line.progress === null)
    case "apply.progress":
      return state.log.some(
        ({ progress }) =>
          progress?.tweakId === event.payload.tweakId &&
          progress.status === event.payload.status
      )
    case "apply.finished":
      return state.finished !== undefined
  }
}

/** Only the correlation id is read from an event that failed the contract. */
function completionId(raw: unknown) {
  if (typeof raw !== "object" || raw === null || !("batchId" in raw)) return
  if (raw.batchId === null) return null
  return typeof raw.batchId === "string" && raw.batchId.length > 0
    ? raw.batchId
    : undefined
}

function isStringArray(value: unknown): value is readonly string[] {
  return (
    Array.isArray(value) &&
    value.every((part: unknown) => typeof part === "string")
  )
}

function matchesInvalidUndo(raw: unknown, key: string) {
  const batchId = completionId(raw)
  if (batchId === undefined) return true
  if (batchId === null) return key === "all"
  if (key !== batchId && !key.startsWith(`${batchId} `)) return false
  if (typeof raw === "object" && raw !== null && "tweakIds" in raw) {
    if (raw.tweakIds === null) return key === batchId
    if (isStringArray(raw.tweakIds))
      return key === [batchId, ...raw.tweakIds].join(" ")
  }
  // An unreadable tweak list cannot rule out this batch's running undo.
  return true
}

/** "all", a batch id, or "batch tweak", as History names its undos. */
function undoKey({ batchId, tweakIds }: UndoStatus) {
  return batchId === null ? "all" : [batchId, ...(tweakIds ?? [])].join(" ")
}

function outcomeOf(undo: UndoStatus): HistoryUndo {
  const key = undoKey(undo)
  return undo.summary
    ? { key, running: false, summary: undo.summary }
    : {
        key,
        running: false,
        ...(undo.error
          ? { error: undo.error.message, code: undo.error.code }
          : {}),
      }
}

/**
 * Where an undo's outcome goes: History keeps it. Undoing the whole batch Review shows ends Review's offer to undo it,
 * and so does undoing everything without errors or changes left for another account. When something failed, Review
 * keeps its own Undo: the errors may belong to other batches.
 */
function settleUndo(state: ApplyFlow, next: HistoryUndo): ApplyFlow {
  const settled = { ...state, historyUndo: next }
  const { summary } = next
  if (!summary || !state.finished?.journaled) {
    // An undo this page took up showed in Review too, running: it ends there as well.
    return state.undo?.running
      ? {
          ...settled,
          undo: {
            running: false,
            ...(next.error === undefined ? {} : { error: next.error }),
          },
        }
      : settled
  }
  if (next.key === state.batchId)
    return { ...settled, undo: { running: false, summary } }
  if (
    next.key === "all" &&
    summary.errors.length === 0 &&
    summary.otherAccounts.length === 0
  )
    return { ...settled, undo: { running: false, summary, everything: true } }
  return settled
}

function requestOf(run: RunStatus): ApplyRequest {
  switch (run.method) {
    case "setup.apply":
      return { method: "setup.apply", newUsers: run.newUsers }
    case "scan.fix":
      return { method: "scan.fix", findingIds: run.findingIds }
    default:
      return { method: "plan.apply", tweakIds: run.tweakIds }
  }
}

function takeUndo(state: ApplyFlow, undo: UndoStatus): ApplyFlow {
  if (!undo.running) return settleUndo(state, outcomeOf(undo))
  const key = undoKey(undo)
  return {
    ...state,
    historyUndo: { key, running: true },
    // It may be Review's own Undo, so Review shows it too.
    ...(key === state.batchId && state.finished?.journaled
      ? { undo: { running: true } }
      : {}),
  }
}

/** Creates an isolated apply/undo flow bound to the supplied bridge, cache invalidator, pending store and storage. */
export function createApplyFlow(deps: ApplyFlowDeps) {
  const flow = createStore<ApplyFlow>(initial)

  /** Events waiting for a local apply reply's batch id; null once the reply settles or the run is put away. */
  let early: (FlowEvent | InvalidApplyEvent)[] | null = null

  /** Events that came before changes.status answered, taken up after it; null once it has. */
  let waiting: BufferedEvent[] | null = []

  /** Local undo replies still out; their readable completion events do not settle them. */
  let undoCalls = 0

  let disposed = false

  /** Invalidates every read a change or an undo can make stale; mounted reads reload at once. */
  function refreshAfterChange() {
    if (disposed) return
    deps.invalidate("tweaks.")
    deps.invalidate("history.")
    deps.invalidate("apps.")
    deps.invalidate("setup.")
    deps.invalidate("scan.")
    // Review's plan says whether Memory integrity still has work, which drivers would block it, and which drivers it
    // still installs.
    deps.invalidate("plan.")
    // The checklist reads game and driver settings that valorant.* and nvidia.* tweaks write.
    deps.invalidate("checklist.")
  }

  /**
   * Invalidates every read an edit of the saved selection can make stale: setup's preview, the Apps picks, which can
   * take other apps in or out with them, and the tweaks Optimize says setup leaves out.
   */
  function refreshAfterSelection() {
    if (disposed) return
    deps.invalidate("setup.")
    deps.invalidate("apps.")
    deps.invalidate("tweaks.")
  }

  function finish(state: ApplyFlow, finished: ApplyOutcome): ApplyFlow {
    const { error } = finished
    return {
      ...state,
      phase:
        finished.restorePointError === null ? "done" : "restorePointFailed",
      finished,
      // The tweak the run stopped on never reports its end.
      results:
        error === null
          ? state.results
          : Object.fromEntries(
              Object.entries(state.results).map(
                ([id, result]): [string, ApplyProgress] => [
                  id,
                  result.status === "running"
                    ? { ...result, status: "failed", message: error }
                    : result,
                ]
              )
            ),
      pendingVersion: deps.pending.version(),
    }
  }

  function step(state: ApplyFlow, event: FlowEvent): ApplyFlow {
    if (seen(state, event)) return state
    const at = new Date()
    switch (event.name) {
      case "apply.restorePoint":
        return {
          ...state,
          phase: "restorePoint",
          log: [...state.log, { at, progress: null }],
        }
      case "apply.progress": {
        const progress = event.payload
        return {
          ...state,
          phase: "applying",
          results: { ...state.results, [progress.tweakId]: progress },
          log: [...state.log, { at, progress }],
        }
      }
      case "apply.finished":
        return finish(state, event.payload)
    }
  }

  /** Only a matching apply completion, or one without a usable id, releases an external apply's lock. */
  function clearElsewhere(batchId: string | null | undefined) {
    const { elsewhere } = flow.get()
    if (elsewhere === undefined || (batchId && batchId !== elsewhere)) return
    flow.set((state) => {
      const next = { ...state }
      delete next.elsewhere
      return next
    })
  }

  /** Events of a run this page didn't start: changes stay locked until it finishes, then its reads reload. */
  function receiveElsewhere(event: FlowEvent) {
    const { batchId, elsewhere } = flow.get()
    if (event.payload.batchId === batchId) return
    if (event.name === "apply.finished") {
      clearElsewhere(event.payload.batchId)
      refreshAfterChange()
    } else if (elsewhere !== event.payload.batchId) {
      flow.set((state) => ({ ...state, elsewhere: event.payload.batchId }))
    }
  }

  function receive(event: FlowEvent) {
    if (event.name === "apply.finished" && event.payload.batchId === "") {
      receiveInvalidApply(event.payload)
      return
    }
    if (waiting) {
      waiting.push(event)
      return
    }
    const state = flow.get()
    // An unreadable completion may have ended this call before its reply named the batch. Keep later events correlated.
    if (state.batchId === undefined && early) {
      early.push(event)
      return
    }
    if (!isRunning(state.phase)) {
      receiveElsewhere(event)
      return
    }
    if (event.payload.batchId !== state.batchId) return

    const finished = event.name === "apply.finished"
    // Picks the run didn't reach, and picks that weren't part of it (say, from Optimize before a setup run), stay pending.
    if (finished && event.payload.restorePointError === null) {
      deps.pending.remove(
        state.items
          .filter((item) => {
            const result = state.results[item.id]
            return result && result.status !== "running"
          })
          .map((item) => item.id)
      )
    }
    if (disposed) return
    flow.set(step(flow.get(), event))
    // The selection changes even when the restore point fails: plan.apply saves the picks first.
    if (finished) refreshAfterChange()
  }

  function receiveInvalidApply(raw: unknown) {
    if (waiting) {
      waiting.push({ name: "apply.invalid", raw })
      return
    }
    const state = flow.get()
    const batchId = completionId(raw)
    if (state.batchId === undefined && early) {
      // Preserve completion order when a failed reply leaves these events to be followed as elsewhere runs.
      early.push({ name: "apply.invalid", raw })
      if (typeof batchId === "string") return
    }
    if (isRunning(state.phase)) {
      if (typeof batchId !== "string" || batchId === state.batchId) {
        flow.set(
          finish(state, {
            ...(state.batchId === undefined ? {} : { batchId: state.batchId }),
            journaled: false,
            restorePointError: null,
            rebootRequired: false,
            error: UNREADABLE_COMPLETION,
            explorer: null,
            recheck: [],
          })
        )
      }
    }
    if (disposed) return
    clearElsewhere(batchId)
    refreshAfterChange()
  }

  function receiveInvalidUndo(raw: unknown) {
    if (waiting) {
      waiting.push({ name: "undo.invalid", raw })
      return
    }
    const state = flow.get()
    const key = state.historyUndo?.running
      ? state.historyUndo.key
      : state.undo?.running
        ? state.batchId
        : undefined
    if (key !== undefined && matchesInvalidUndo(raw, key)) {
      const error = UNREADABLE_COMPLETION
      flow.set(
        state.historyUndo?.running
          ? settleUndo(state, { key, running: false, error })
          : { ...state, undo: { running: false, error } }
      )
    }
    refreshAfterChange()
  }

  function receiveBuffered(event: BufferedEvent) {
    if (disposed) return
    switch (event.name) {
      case "apply.invalid":
        receiveInvalidApply(event.raw)
        break
      case "undo.invalid":
        receiveInvalidUndo(event.raw)
        break
      case "undo.finished":
        receiveUndo(event.payload)
        break
      default:
        receive(event)
    }
  }

  /** Releases reply correlation before following the events it held, without dropping their lock changes. */
  function flushEarly() {
    const buffered = early
    early = null
    buffered?.forEach(receiveBuffered)
  }

  function prepareChange() {
    if (disposed || isChanging(flow.get())) return false
    flushEarly()
    return !disposed && !isChanging(flow.get())
  }

  /** The end of an undo no reply is coming for here: one this page took up when it loaded again. */
  function receiveUndo(undo: UndoStatus) {
    if (undo.batchId === "") {
      receiveInvalidUndo(undo)
      return
    }
    if (waiting) {
      waiting.push({ name: "undo.finished", payload: undo })
      return
    }
    if (undoCalls > 0 || !flow.get().historyUndo?.running) return
    flow.set((state) => settleUndo(state, outcomeOf(undo)))
    refreshAfterChange()
  }

  /** A run as this page would show it had it started the run: its rows, then each event it sent so far. */
  function takeRun(state: ApplyFlow, run: RunStatus): ApplyFlow {
    const { batchId } = run
    const events: FlowEvent[] = [
      ...(run.restorePoint
        ? [{ name: "apply.restorePoint", payload: { batchId } } as const]
        : []),
      ...run.progress.map(
        (payload) => ({ name: "apply.progress", payload }) as const
      ),
      ...(run.finished
        ? [{ name: "apply.finished", payload: run.finished } as const]
        : []),
    ]
    return events.reduce(step, {
      ...state,
      phase: "starting",
      request: requestOf(run),
      batchId,
      items: run.items,
      skipRestorePoint: run.skipRestorePoint,
    })
  }

  function dismissed() {
    try {
      return deps.storage?.getItem(DISMISSED_KEY) ?? null
    } catch {
      return null
    }
  }

  /**
   * Takes up the change the host is making, or made last, as this page would show it had it started the change: after a
   * reload in the middle of a run, say. The events from then on carry it on. A run or undo this page started meanwhile,
   * and a finished run this tab put away before, stay as they are.
   */
  function take(state: ApplyFlow, { run, undo }: ChangeStatus): ApplyFlow {
    let next = state
    if (
      run &&
      next.phase === "idle" &&
      (run.finished === null || run.batchId !== dismissed())
    )
      next = takeRun(next, run)
    if (undo && !next.historyUndo && !next.undo?.running)
      next = takeUndo(next, undo)
    return next
  }

  async function adopt() {
    let status: ChangeStatus | undefined
    try {
      status = await deps.bridge.call("changes.status")
    } catch {
      // The events still lock changes until the run ends (receiveElsewhere).
    }
    if (disposed) return
    const buffered = waiting ?? []
    waiting = null
    if (status) flow.set((state) => take(state, status))
    if (disposed) return
    buffered.forEach(receiveBuffered)
  }

  const unsubscribes = [
    deps.bridge.on("apply.restorePoint", (payload) =>
      receive({ name: "apply.restorePoint", payload })
    ),
    deps.bridge.on("apply.progress", (payload) =>
      receive({ name: "apply.progress", payload })
    ),
    deps.bridge.on(
      "apply.finished",
      (payload) => receive({ name: "apply.finished", payload }),
      receiveInvalidApply
    ),
    deps.bridge.on("undo.finished", receiveUndo, receiveInvalidUndo),
  ]

  void adopt()

  function call(
    request: ApplyRequest,
    skipRestorePoint: boolean,
    items: RunStatus["items"]
  ) {
    switch (request.method) {
      case "plan.apply":
        return deps.bridge.call("plan.apply", {
          tweakIds: request.tweakIds,
          skipRestorePoint,
          items,
        })
      case "setup.apply":
        return deps.bridge.call("setup.apply", {
          skipRestorePoint,
          newUsers: request.newUsers,
          items,
        })
      case "scan.fix":
        return deps.bridge.call("scan.fix", {
          findingIds: request.findingIds,
          skipRestorePoint,
          items,
        })
    }
  }

  async function start(
    request: ApplyRequest,
    items: RunStatus["items"],
    skipRestorePoint: boolean
  ) {
    if (disposed || !prepareChange()) return
    early = []
    flow.set({
      ...initial,
      phase: "starting",
      request,
      items,
      skipRestorePoint,
    })
    if (disposed) return
    try {
      const { batchId } = await call(request, skipRestorePoint, items)
      if (disposed || flow.get().request !== request) return
      flow.set((state) => ({
        ...state,
        batchId,
        ...(state.finished === undefined
          ? {}
          : { finished: { ...state.finished, batchId } }),
      }))
      if (!disposed) flushEarly()
    } catch (error) {
      if (disposed || flow.get().request !== request) return
      // Keep an unreadable completion's outcome, but release correlation and follow every queued event.
      if (isRunning(flow.get().phase))
        flow.set({
          ...initial,
          error: errorMessage(error),
          pendingVersion: deps.pending.version(),
        })
      if (!disposed) flushEarly()
    }
  }

  function useApplyFlow() {
    return useStore(flow)
  }

  /** The flow as it is now, outside React. */
  function getApplyFlow() {
    return flow.get()
  }

  /** Applies picks from Review; the preview lists them with the tweaks they need, in run order. */
  function applyPlan(
    tweakIds: PlanApplyParams["tweakIds"],
    preview: PlanPreview,
    skipRestorePoint = false
  ) {
    return start(
      { method: "plan.apply", tweakIds },
      preview.items,
      skipRestorePoint
    )
  }

  /** Applies the saved selection, as `zeroframe setup` does; with newUsers, also for accounts created later. */
  function applySetup(
    preview: SetupPreview,
    newUsers = false,
    skipRestorePoint = false
  ) {
    return start(
      { method: "setup.apply", newUsers },
      preview.items,
      skipRestorePoint
    )
  }

  /** Fixes scanner findings. Each fix runs as a tweak named scan.<finding id>. */
  function fixFindings(
    findings: readonly ScanFinding[],
    skipRestorePoint = false
  ) {
    const items = findings.map((f) => ({
      id: `scan.${f.id}`,
      title: f.title,
      category: "scan",
      requiresReboot: f.fixRequiresReboot,
      package: null,
    }))
    return start(
      { method: "scan.fix", findingIds: findings.map((f) => f.id) },
      items,
      skipRestorePoint
    )
  }

  /** Runs the same changes again after the user accepted there's no restore point to go back to. */
  function retryWithoutRestorePoint() {
    const { phase, request, items } = flow.get()
    if (phase !== "restorePointFailed" || !request) return
    return start(request, items, true)
  }

  /** Undoes only the finished batch and journal extent the user confirmed. */
  async function undoApply(
    batchId: RevertParams["batchId"],
    lastEntry: RevertParams["lastEntry"]
  ) {
    if (disposed) return
    // A rejected confirmation must not release events still waiting for the apply reply's batch id.
    const state = flow.get()
    if (isChanging(state)) return
    if (
      !batchId ||
      state.phase !== "done" ||
      state.batchId !== batchId ||
      state.finished?.batchId !== batchId ||
      !state.finished.journaled
    ) {
      flow.set((current) => ({
        ...current,
        undo: {
          running: false,
          error: "The finished run changed. Refresh History and retry undo.",
        },
      }))
      return
    }
    if (!prepareChange()) return
    const running: UndoState = { running: true }
    flow.set((current) => ({ ...current, undo: running }))
    if (disposed) return
    // A completion may already have ended this undo; its late reply cannot replace that outcome or a newer undo.
    const settle = (next: UndoState) =>
      flow.set((state) =>
        state.batchId === batchId && state.undo === running
          ? { ...state, undo: next }
          : state
      )
    undoCalls++
    try {
      const summary = await deps.bridge.call("history.revert", {
        batchId,
        lastEntry,
      })
      if (disposed) return
      settle({ running: false, summary })
    } catch (error) {
      if (disposed) return
      settle({ running: false, error: errorMessage(error) })
    } finally {
      undoCalls--
    }
    refreshAfterChange()
  }

  /** Undoes from History: everything, one batch, or one tweak of a batch. History shows the outcome from here. */
  async function undoHistory(
    target:
      | RevertAllParams
      | (Pick<RevertParams, "batchId" | "lastEntry"> & { tweakId?: string })
  ) {
    if (disposed || !prepareChange()) return
    const key =
      "batches" in target
        ? "all"
        : [target.batchId, target.tweakId].filter(Boolean).join(" ")
    const running: HistoryUndo = { key, running: true }
    flow.set((state) => ({ ...state, historyUndo: running }))
    if (disposed) return
    let next: HistoryUndo
    undoCalls++
    try {
      const summary =
        "batches" in target
          ? await deps.bridge.call("history.revertAll", target)
          : await deps.bridge.call("history.revert", {
              batchId: target.batchId,
              lastEntry: target.lastEntry,
              tweakIds: target.tweakId ? [target.tweakId] : null,
            })
      next = { key, running: false, summary }
    } catch (error) {
      const code = errorCode(error)
      next = {
        key,
        running: false,
        error: errorMessage(error),
        ...(code === undefined ? {} : { code }),
      }
    } finally {
      undoCalls--
    }
    if (disposed) return
    flow.set((state) =>
      state.historyUndo === running ? settleUndo(state, next) : state
    )
    refreshAfterChange()
  }

  /** Forgets why the last run didn't start, once the user has left Review. */
  function dismissApplyError() {
    if (disposed) return
    if (flow.get().error)
      flow.set((state) => {
        const next = { ...state }
        delete next.error
        return next
      })
  }

  /**
   * Clears the finished run, which this tab then doesn't take up again when the page loads again. Changes running
   * elsewhere stay tracked, and History keeps its undo, running or done.
   */
  function resetApply() {
    if (disposed) return
    const previous = flow.get()
    if (isRunning(previous.phase) || previous.undo?.running) return
    flushEarly()
    if (disposed) return
    const state = flow.get()
    if (state.batchId) {
      try {
        deps.storage?.setItem(DISMISSED_KEY, state.batchId)
      } catch {
        // Storage can be unavailable; a reload then shows the finished run again.
      }
    }
    flow.set({
      ...initial,
      ...(state.elsewhere === undefined ? {} : { elsewhere: state.elsewhere }),
      ...(state.historyUndo === undefined
        ? {}
        : { historyUndo: state.historyUndo }),
    })
  }

  /** Unsubscribes bridge listeners and ignores late replies from this flow instance. */
  function dispose() {
    if (disposed) return
    disposed = true
    for (const unsubscribe of unsubscribes) unsubscribe()
    waiting = null
    early = null
  }

  return {
    useApplyFlow,
    getApplyFlow,
    subscribe: flow.subscribe,
    applyPlan,
    applySetup,
    fixFindings,
    retryWithoutRestorePoint,
    undoApply,
    undoHistory,
    dismissApplyError,
    resetApply,
    refreshAfterChange,
    refreshAfterSelection,
    dispose,
  }
}
