import type { ChecklistCounts, ChecklistItem, ChecklistReport } from "@/bridge"

/** Same rules as Core's ChecklistCounts.Of, so a mark can update the summary before the next check. */
export function countChecklist(
  items: readonly ChecklistItem[]
): ChecklistCounts {
  let toChange = 0
  let optional = 0
  let disputed = 0
  for (const item of items) {
    if (item.status !== "action") continue
    if (item.done) disputed++
    else if (item.optional) optional++
    else toChange++
  }
  return {
    toChange,
    optional,
    disputed,
    fine: items.length - toChange - optional - disputed,
  }
}

/** The report with one item marked or unmarked, and its counts to match. */
export function withDone(
  report: ChecklistReport,
  id: string,
  done: boolean
): ChecklistReport {
  const items = report.items.map((item) =>
    item.id === id ? { ...item, done } : item
  )
  return { ...report, items, counts: countChecklist(items) }
}

/** Done by the user or fine as Windows reads it. */
export const isSettled = (item: ChecklistItem) =>
  item.done || item.status === "ok"
