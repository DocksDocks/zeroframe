import { describe, expect, it } from "@effect/vitest"
import type { ChecklistItem, ChecklistReport } from "@/bridge"
import { countChecklist, isSettled, withDone } from "@/lib/checklist"

const item = (
  id: string,
  status: ChecklistItem["status"],
  { done = false, optional = false } = {}
): ChecklistItem => ({
  id,
  section: "bios",
  title: id,
  status,
  detected: "Fixture reading",
  note: null,
  done,
  optional,
  why: "",
  steps: [],
  sources: [],
  tweak: null,
})

const zero = { toChange: 0, optional: 0, disputed: 0, fine: 0 }

describe("countChecklist", () => {
  it("puts each item in one bucket", () => {
    const cases: [ChecklistItem, keyof typeof zero][] = [
      [item("a", "action"), "toChange"],
      [item("b", "action", { optional: true }), "optional"],
      [item("c", "action", { done: true }), "disputed"],
      [item("d", "action", { done: true, optional: true }), "disputed"],
      [item("e", "ok"), "fine"],
      [item("f", "ok", { done: true }), "fine"],
      [item("g", "ok", { optional: true }), "fine"],
      [item("h", "ok", { done: true, optional: true }), "fine"],
    ]
    for (const [checklistItem, bucket] of cases) {
      expect(countChecklist([checklistItem]), checklistItem.id).toEqual({
        ...zero,
        [bucket]: 1,
      })
    }
  })

  it("adds the buckets up to the number of items", () => {
    expect(
      countChecklist([
        item("a", "action"),
        item("b", "action"),
        item("c", "action", { optional: true }),
        item("d", "ok"),
        item("e", "action", { done: true }),
      ])
    ).toEqual({ toChange: 2, optional: 1, disputed: 1, fine: 1 })
  })

  it("counts nothing in an empty list", () => {
    expect(countChecklist([])).toEqual(zero)
  })
})

describe("withDone", () => {
  const report = (items: ChecklistItem[]): ChecklistReport => ({
    items,
    games: [{ id: "valorant", name: "VALORANT", account: "7c1a90d4-eu" }],
    taken: "2026-10-27T10:00:00Z",
    // Stale on purpose: withDone counts again from the items.
    counts: zero,
    canMark: true,
    portHistory: {
      recentCount: 2,
      monthCount: 5,
      latest: "2026-10-24T10:00:00Z",
    },
  })

  it("marks one item and counts again without changing port history", () => {
    const before = report([item("a", "action"), item("b", "ok")])
    const after = withDone(before, "a", true)
    expect(after.items.map((i) => [i.id, i.done])).toEqual([
      ["a", true],
      ["b", false],
    ])
    expect(after.counts).toEqual({ ...zero, disputed: 1, fine: 1 })
    expect(after.games).toBe(before.games)
    expect(after.taken).toBe("2026-10-27T10:00:00Z")
    expect(after.canMark).toBe(true)
    expect(after.portHistory).toBe(before.portHistory)
  })

  it("unmarks an item", () => {
    const after = withDone(
      report([item("a", "action", { done: true })]),
      "a",
      false
    )
    expect(after.items[0]?.done).toBe(false)
    expect(after.counts).toEqual({ ...zero, toChange: 1 })
  })

  it("leaves the report it was given as it was", () => {
    const before = report([item("a", "action"), item("b", "ok")])
    const after = withDone(before, "a", true)
    expect(before.items[0]?.done).toBe(false)
    expect(before.counts).toBe(zero)
    expect(after).not.toBe(before)
    expect(after.items[1]).toBe(before.items[1])
  })

  it("changes no item for an id it doesn't have, but still counts", () => {
    const before = report([item("a", "action")])
    const after = withDone(before, "missing", true)
    expect(after.items).toEqual(before.items)
    expect(after.counts).toEqual({ ...zero, toChange: 1 })
  })
})

describe("isSettled", () => {
  it("is true for an item marked done or one Windows reads as fine", () => {
    expect(isSettled(item("a", "ok"))).toBe(true)
    expect(isSettled(item("b", "action", { done: true }))).toBe(true)
  })

  it("is false for an open item", () => {
    expect(isSettled(item("a", "action"))).toBe(false)
    expect(isSettled(item("b", "action", { optional: true }))).toBe(false)
  })
})
