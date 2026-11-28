import { describe, expect, it } from "@effect/vitest"
import {
  blockedNote,
  categoryLabel,
  groupByCategory,
  groupBySection,
  listOf,
  plural,
  quoted,
  sectionLabel,
} from "@/lib/labels"

describe("sectionLabel", () => {
  const games = [
    { id: "valorant", name: "VALORANT", account: "7c1a90d4-eu" },
    { id: "example-game", name: "Example Game", account: "a1b2c3d4" },
  ]

  it("names the core sections", () => {
    expect(sectionLabel("bios")).toBe("BIOS")
    expect(sectionLabel("monitor")).toBe("Monitor")
    expect(sectionLabel("nvidia")).toBe("NVIDIA")
    expect(sectionLabel("network")).toBe("Network")
  })

  it("names a game's section from the report's games", () => {
    expect(sectionLabel("valorant", games)).toBe("VALORANT")
    expect(sectionLabel("example-game", games)).toBe("Example Game")
  })

  it("capitalizes a section from a newer host or a game the report doesn't name", () => {
    expect(sectionLabel("storage", games)).toBe("Storage")
    expect(sectionLabel("valorant")).toBe("Valorant")
    expect(sectionLabel("")).toBe("")
  })

  it("treats names on Object.prototype as unknown sections", () => {
    expect(sectionLabel("constructor")).toBe("Constructor")
    expect(sectionLabel("toString")).toBe("ToString")
    expect(sectionLabel("__proto__")).toBe("__proto__")
  })
})

describe("categoryLabel", () => {
  it("names the categories it knows", () => {
    expect(categoryLabel("ai")).toBe("AI features")
    expect(categoryLabel("shell")).toBe("Explorer and taskbar")
    expect(categoryLabel("scan")).toBe("Scan fixes")
  })

  it("capitalizes a category from a newer catalog", () => {
    expect(categoryLabel("storage")).toBe("Storage")
    // A Map, so names on Object.prototype are unknown too.
    expect(categoryLabel("constructor")).toBe("Constructor")
  })
})

describe("groupByCategory", () => {
  const item = (id: string, category: string) => ({ id, category })

  it("orders groups as the app shows them, unknown categories last", () => {
    const groups = groupByCategory([
      item("a", "update"),
      item("b", "zebra"),
      item("c", "power"),
      item("d", "apps"),
      item("e", "alpha"),
      item("f", "power"),
    ])
    expect(groups.map(([category]) => category)).toEqual([
      "power",
      "apps",
      "update",
      "zebra",
      "alpha",
    ])
  })

  it("keeps each item once, in the order it came", () => {
    const groups = groupByCategory([
      item("a", "network"),
      item("b", "power"),
      item("c", "network"),
    ])
    expect(groups).toEqual([
      ["power", [item("b", "power")]],
      ["network", [item("a", "network"), item("c", "network")]],
    ])
  })

  it("returns no groups for no items", () => {
    expect(groupByCategory([])).toEqual([])
  })
})

describe("groupBySection", () => {
  it("keeps the order sections first appear in, which is Core's", () => {
    const item = (id: string, section: string) => ({ id, section })
    const groups = groupBySection([
      item("a", "network"),
      item("b", "bios"),
      item("c", "network"),
      item("d", "storage"),
    ])
    expect(groups).toEqual([
      ["network", [item("a", "network"), item("c", "network")]],
      ["bios", [item("b", "bios")]],
      ["storage", [item("d", "storage")]],
    ])
  })
})

describe("plural", () => {
  it("uses the singular for one only", () => {
    expect(plural(1, "tweak")).toBe("1 tweak")
    expect(plural(0, "tweak")).toBe("0 tweaks")
    expect(plural(2, "tweak")).toBe("2 tweaks")
  })

  it("takes an irregular plural", () => {
    expect(plural(1, "fix", "fixes")).toBe("1 fix")
    expect(plural(3, "fix", "fixes")).toBe("3 fixes")
  })
})

describe("listOf", () => {
  it("joins with commas and a final and", () => {
    expect(listOf([])).toBe("")
    expect(listOf(["A"])).toBe("A")
    expect(listOf(["A", "B"])).toBe("A and B")
    expect(listOf(["A", "B", "C"])).toBe("A, B and C")
  })
})

describe("quoted", () => {
  it("puts each title in curly quotes", () => {
    expect(quoted([])).toBe("")
    expect(quoted(["Remove Mail and Calendar"])).toBe(
      "“Remove Mail and Calendar”"
    )
    expect(quoted(["A", "B", "C"])).toBe("“A”, “B” and “C”")
  })
})

describe("blockedNote", () => {
  it("explains a tweak that can't be checked", () => {
    expect(blockedNote({ state: "unknown", stateReason: "Needs admin" })).toBe(
      "Can't check · Needs admin"
    )
    expect(blockedNote({ state: "unknown", stateReason: null })).toBe(
      "Can't check"
    )
    expect(blockedNote({ state: "unknown", stateReason: "" })).toBe(
      "Can't check"
    )
  })

  it("explains a tweak that doesn't apply", () => {
    expect(
      blockedNote({ state: "notApplicable", stateReason: "No NVIDIA GPU" })
    ).toBe("Doesn't apply here · No NVIDIA GPU")
    expect(blockedNote({ state: "notApplicable", stateReason: null })).toBe(
      "Doesn't apply here"
    )
  })

  it("is null for a tweak that can be switched on", () => {
    for (const state of ["applied", "notApplied", "partial"] as const) {
      expect(blockedNote({ state, stateReason: "ignored" })).toBeNull()
    }
  })
})
