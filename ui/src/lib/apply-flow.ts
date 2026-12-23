import { bridge } from "@/bridge"
import { pendingVersion, removePending } from "@/lib/pending"
import { invalidate } from "@/lib/rpc"

import { createApplyFlow, type ApplyFlowStorage } from "./apply-flow-core"

export { createApplyFlow, isChanging, isRunning } from "./apply-flow-core"
export type {
  ApplyFlow,
  ApplyFlowDeps,
  ApplyFlowStorage,
  ApplyPhase,
  ApplyRequest,
  HistoryUndo,
  LogLine,
  UndoState,
} from "./apply-flow-core"

const browserStorage: ApplyFlowStorage = {
  getItem: (key) => sessionStorage.getItem(key),
  setItem: (key, value) => sessionStorage.setItem(key, value),
}

const defaultFlow = createApplyFlow({
  bridge,
  invalidate,
  pending: { version: pendingVersion, remove: removePending },
  storage: browserStorage,
})

/** Invalidates every read a change or an undo can make stale; mounted reads reload at once. */
export const refreshAfterChange = defaultFlow.refreshAfterChange

/**
 * Invalidates every read an edit of the saved selection can make stale: setup's preview, the Apps picks, which can
 * take other apps in or out with them, and the tweaks Optimize says setup leaves out.
 */
export const refreshAfterSelection = defaultFlow.refreshAfterSelection

export const useApplyFlow = defaultFlow.useApplyFlow

/** The flow as it is now, outside React. */
export const getApplyFlow = defaultFlow.getApplyFlow

/** Applies picks from Review; the preview lists them with the tweaks they need, in run order. */
export const applyPlan = defaultFlow.applyPlan

/** Applies the saved selection, as `zeroframe setup` does; with newUsers, also for accounts created later. */
export const applySetup = defaultFlow.applySetup

/** Fixes scanner findings. Each fix runs as a tweak named scan.<finding id>. */
export const fixFindings = defaultFlow.fixFindings

/** Runs the same changes again after the user accepted there's no restore point to go back to. */
export const retryWithoutRestorePoint = defaultFlow.retryWithoutRestorePoint

/** Undoes only the finished batch and journal extent the user confirmed. */
export const undoApply = defaultFlow.undoApply

/** Undoes from History: everything, one batch, or one tweak of a batch. History shows the outcome from here. */
export const undoHistory = defaultFlow.undoHistory

/** Forgets why the last run didn't start, once the user has left Review. */
export const dismissApplyError = defaultFlow.dismissApplyError

/**
 * Clears the finished run, which this tab then doesn't take up again when the page loads again. Changes running
 * elsewhere stay tracked, and History keeps its undo, running or done.
 */
export const resetApply = defaultFlow.resetApply
