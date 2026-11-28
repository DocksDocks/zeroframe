import { describe, expect, it } from "@effect/vitest"
import { Schema } from "effect"
import { ChecklistItem, PlanItem } from "@/bridge/contract"
import type { ChecklistReport } from "@/bridge/contract"
import { countChecklist, withDone } from "@/lib/checklist"
import { groupByCategory } from "@/lib/labels"

const options = { arbitrary: { seed: 39 } }

describe("schema-derived checklist properties", () => {
  it.prop(
    "partitions every checklist item into exactly one count",
    { items: Schema.Array(ChecklistItem) },
    ({ items }) => {
      const counts = countChecklist(items)
      expect(Object.values(counts).reduce((sum, count) => sum + count, 0)).toBe(
        items.length
      )
      for (const count of Object.values(counts)) {
        expect(Number.isInteger(count)).toBe(true)
        expect(count).toBeGreaterThanOrEqual(0)
      }
      expect(counts.toChange).toBe(
        items.filter(
          (item) => !item.done && item.status === "action" && !item.optional
        ).length
      )
      expect(counts.optional).toBe(
        items.filter(
          (item) => !item.done && item.status === "action" && item.optional
        ).length
      )
      expect(counts.disputed).toBe(
        items.filter((item) => item.done && item.status === "action").length
      )
      expect(counts.fine).toBe(
        items.filter((item) => item.status === "ok").length
      )
    },
    options
  )

  it.prop(
    "restores report semantics after marking and unmarking an actual item ID",
    { item: ChecklistItem, items: Schema.Array(ChecklistItem) },
    ({ item, items }) => {
      const initial = { ...item, done: false }
      // A mark affects every matching ID, so all of its initial marks must agree.
      const initialItems = [
        initial,
        ...items.map((other) =>
          other.id === initial.id ? { ...other, done: false } : other
        ),
      ]
      const report: ChecklistReport = {
        items: initialItems,
        games: [
          {
            id: "fixture-game",
            name: "Fixture Game",
            account: "fixture-account",
          },
        ],
        taken: "2026-10-29T12:00:00Z",
        counts: countChecklist(initialItems),
        canMark: true,
        portHistory: null,
      }
      const marked = withDone(report, initial.id, true)
      expect(marked.items).toEqual(
        initialItems.map((other) =>
          other.id === initial.id ? { ...other, done: true } : other
        )
      )
      expect(marked.counts).toEqual(countChecklist(marked.items))
      expect(withDone(marked, initial.id, false)).toEqual(report)
      expect(report.items).toEqual(initialItems)
      expect(report.items[0]?.done).toBe(false)
    },
    options
  )
})

describe("schema-derived plan properties", () => {
  it.prop(
    "groups every item exactly once, including duplicate IDs and categories",
    { items: Schema.Array(PlanItem) },
    ({ items }) => {
      const inputs = [
        items,
        items.map((item) => ({
          ...item,
          id: "duplicate",
          category: "duplicate",
        })),
        items.map((item, index) => ({
          ...item,
          id: "duplicate",
          category: index % 2 === 0 ? "__proto__" : "constructor",
        })),
      ]
      for (const input of inputs) {
        const groups = groupByCategory(input)
        expect(groups).toHaveLength(
          new Set(input.map((item) => item.category)).size
        )
        const grouped = groups.flatMap(([, group]) => group)
        expect(grouped).toHaveLength(input.length)
        for (const [category, group] of groups) {
          expect(group).toEqual(
            input.filter((item) => item.category === category)
          )
        }
        const occurrences = new Map<PlanItem, number>()
        for (const item of input) {
          occurrences.set(item, (occurrences.get(item) ?? 0) + 1)
        }
        for (const item of grouped) {
          expect(occurrences.has(item)).toBe(true)
          const remaining = occurrences.get(item) ?? 0
          expect(remaining).toBeGreaterThan(0)
          occurrences.set(item, remaining - 1)
        }
        expect([...occurrences.values()].every((count) => count === 0)).toBe(
          true
        )
      }
    },
    options
  )
})
