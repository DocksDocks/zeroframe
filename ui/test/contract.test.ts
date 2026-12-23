import { describe, expect, it } from "@effect/vitest"
import { Schema, Struct } from "effect"
import {
  AppEntry,
  AppRating,
  ChecklistItem,
  HistoryBatch,
  HistoryTweak,
  MemoryIntegrityBlocker,
  PackagePreview,
  PlanApplyParams,
  RevertAllParams,
  RevertBatchExtent,
  RevertParams,
  RevertSummary,
  ScanFinding,
  SystemInfo,
  Tier,
  TweakChange,
  TweakDetails,
} from "@/bridge/contract"
import * as fixtures from "@/bridge/fixtures"

const strict = <S extends Schema.ConstraintDecoder<unknown>>(schema: S) =>
  Schema.decodeUnknownSync(schema, {
    errors: "all",
    onExcessProperty: "error",
  })

const historyTweak = {
  id: "base",
  title: "Historical prerequisite",
  changes: 1,
  inEffect: 1,
  undoFailed: 0,
  staysOnUndo: false,
  kept: 0,
  undoWith: ["dependent"],
} satisfies HistoryTweak
const historyBatch = {
  id: "b1",
  appliedAt: "2026-10-29T12:00:00Z",
  restorePoint: true,
  status: "applied",
  changes: 2,
  inEffect: 2,
  undoFailed: 0,
  readable: true,
  tweaks: [
    historyTweak,
    {
      ...historyTweak,
      id: "dependent",
      title: "Historical dependent",
      undoWith: [],
    },
  ],
  lastEntry: 1,
  backupFolder: "C:\\ProgramData\\Zeroframe\\backups\\b1",
} satisfies HistoryBatch

describe("generated contract fixtures", () => {
  it("decodes the system and all nested hardware summaries", () => {
    expect(strict(SystemInfo)(fixtures.systemInfo)).toEqual(fixtures.systemInfo)
  })

  it("decodes every tweak, including nested changes and sources", () => {
    expect(strict(Schema.Array(TweakDetails))(fixtures.tweaks)).toEqual(
      fixtures.tweaks
    )
    const fixes = Object.values(fixtures.scanFixes)
    expect(strict(Schema.Array(TweakDetails))(fixes)).toEqual(fixes)
  })

  it("decodes every scan finding and its sources", () => {
    expect(strict(Schema.Array(ScanFinding))(fixtures.scanFindings)).toEqual(
      fixtures.scanFindings
    )
  })

  it("decodes every Memory integrity blocker", () => {
    expect(
      strict(Schema.Array(MemoryIntegrityBlocker))(
        fixtures.memoryIntegrityBlockers
      )
    ).toEqual(fixtures.memoryIntegrityBlockers)
  })

  it("decodes every kept app", () => {
    expect(strict(Schema.Array(AppEntry))(fixtures.keepList)).toEqual(
      fixtures.keepList
    )
  })

  it("decodes every checklist item and its sources", () => {
    expect(
      strict(Schema.Array(ChecklistItem))(fixtures.checklistItems)
    ).toEqual(fixtures.checklistItems)
  })

  it("decodes the contract data derived from every other app", () => {
    const tweaks = fixtures.otherApps.map(fixtures.packageTweak)
    expect(strict(Schema.Array(TweakDetails))(tweaks)).toEqual(tweaks)
    for (const app of fixtures.otherApps) {
      if (app.known) {
        expect(strict(AppRating)(app.known.rating)).toBe(app.known.rating)
      }
    }
  })

  it("decodes the package fields nested in driver-install metadata", () => {
    const packageFields = PackagePreview.mapFields(
      Struct.omit(["current", "target", "closeFirst", "recheck"])
    )
    for (const driver of Object.values(fixtures.driverInstalls)) {
      expect(strict(packageFields)(driver.package)).toEqual(driver.package)
    }
  })

  it("decodes the captured change fields nested in journal metadata", () => {
    const beforeFields = TweakChange.mapFields(
      Struct.pick(["status", "current"])
    )
    for (const batch of fixtures.journal) {
      for (const entry of batch.entries ?? []) {
        expect(strict(beforeFields)(entry.before)).toEqual(entry.before)
      }
    }
  })
})

describe("generated contract validation", () => {
  it("rejects a fractional integer field", () => {
    expect(() =>
      strict(SystemInfo)({
        ...fixtures.systemInfo,
        cpu: { ...fixtures.systemInfo.cpu, cores: 1.5 },
      })
    ).toThrow()
  })

  it("rejects an unknown enum value", () => {
    expect(() => strict(Tier)("unrated")).toThrow()
  })

  it("allows an absent optional key but rejects explicit undefined", () => {
    expect(strict(PlanApplyParams)({ tweakIds: [] })).toEqual({ tweakIds: [] })
    expect(() =>
      strict(PlanApplyParams)({ tweakIds: [], skipRestorePoint: undefined })
    ).toThrow()
  })

  it("requires nullable fields even when their value may be null", () => {
    expect(strict(SystemInfo)(fixtures.systemInfo).otherAccount).toBeNull()
    expect(() =>
      strict(SystemInfo)(Struct.omit(fixtures.systemInfo, ["otherAccount"]))
    ).toThrow()
    const firstItem = fixtures.checklistItems[0]
    expect(firstItem).toBeDefined()
    if (firstItem) {
      expect(strict(ChecklistItem)(firstItem).tweak).toBeNull()
      expect(() =>
        strict(ChecklistItem)(Struct.omit(firstItem, ["tweak"]))
      ).toThrow()
    }
  })

  it("preserves readable, empty and unreadable history extents", () => {
    const batches: readonly HistoryBatch[] = [
      historyBatch,
      {
        ...historyBatch,
        id: "empty",
        status: "reverted",
        changes: 0,
        inEffect: 0,
        tweaks: [],
        lastEntry: -1,
        backupFolder: null,
      },
      {
        ...historyBatch,
        id: "unreadable",
        readable: false,
        changes: 0,
        inEffect: 0,
        tweaks: [],
        lastEntry: null,
      },
    ]
    expect(strict(Schema.Array(HistoryBatch))(batches)).toEqual(batches)
    expect(() =>
      strict(HistoryBatch)(Struct.omit(historyBatch, ["lastEntry"]))
    ).toThrow()
    expect(() =>
      strict(HistoryBatch)({ ...historyBatch, lastEntry: undefined })
    ).toThrow()
    expect(() =>
      strict(HistoryBatch)({ ...historyBatch, lastEntry: 0.5 })
    ).toThrow()
    expect(() =>
      strict(HistoryBatch)(Struct.omit(historyBatch, ["backupFolder"]))
    ).toThrow()
    expect(() =>
      strict(HistoryTweak)(Struct.omit(historyTweak, ["undoWith"]))
    ).toThrow()
    expect(() =>
      strict(HistoryTweak)({ ...historyTweak, undoWith: [7] })
    ).toThrow()
  })

  it.each([-1, 0, 17])(
    "requires the confirmed extent %i for targeted and whole-batch undo",
    (lastEntry) => {
      const whole: RevertParams = { batchId: "b1", lastEntry }
      const targeted: RevertParams = {
        ...whole,
        tweakIds: ["base"],
      }
      expect(strict(RevertParams)(whole)).toEqual(whole)
      expect(strict(RevertParams)(targeted)).toEqual(targeted)
      expect(strict(RevertParams)({ ...whole, tweakIds: null })).toEqual({
        ...whole,
        tweakIds: null,
      })
      expect(() =>
        strict(RevertParams)(Struct.omit(whole, ["lastEntry"]))
      ).toThrow()
      expect(() =>
        strict(RevertParams)(Struct.omit(whole, ["batchId"]))
      ).toThrow()
      expect(() =>
        strict(RevertParams)({ ...whole, lastEntry: null })
      ).toThrow()
      expect(() =>
        strict(RevertParams)({ ...whole, lastEntry: undefined })
      ).toThrow()
      expect(() =>
        strict(RevertParams)({ ...whole, tweakIds: undefined })
      ).toThrow()
    }
  )

  it("requires the complete batch list and explicit nullable extents for undo everything", () => {
    const params: RevertAllParams = {
      batches: [
        { batchId: "b1", lastEntry: 0 },
        { batchId: "empty", lastEntry: -1 },
        { batchId: "unreadable", lastEntry: null },
      ],
    }
    expect(strict(RevertAllParams)(params)).toEqual(params)
    expect(() => strict(RevertAllParams)({})).toThrow()
    expect(() => strict(RevertAllParams)({ batches: undefined })).toThrow()
    expect(() =>
      strict(RevertAllParams)({ batches: [{ batchId: "b1" }] })
    ).toThrow()
    expect(() => strict(RevertBatchExtent)({ lastEntry: null })).toThrow()
    expect(() =>
      strict(RevertBatchExtent)({ batchId: "b1", lastEntry: undefined })
    ).toThrow()
    expect(() =>
      strict(RevertBatchExtent)({ batchId: "b1", lastEntry: 0.5 })
    ).toThrow()
  })

  it("requires separate completed and incomplete dependent outcomes with their historical titles", () => {
    const summary: RevertSummary = {
      restored: 1,
      errors: ["Held change: a game session still needs it."],
      leftOut: [],
      explorer: null,
      kept: [],
      otherAccounts: [],
      rebootRequired: false,
      succeededDependents: [
        { id: "done", title: "Historical completed title" },
      ],
      failedDependents: [{ id: "held", title: "Historical incomplete title" }],
    }
    expect(strict(RevertSummary)(summary)).toEqual(summary)
    expect(() =>
      strict(RevertSummary)(Struct.omit(summary, ["succeededDependents"]))
    ).toThrow()
    expect(() =>
      strict(RevertSummary)(Struct.omit(summary, ["failedDependents"]))
    ).toThrow()
    expect(() =>
      strict(RevertSummary)({
        ...summary,
        succeededDependents: [{ id: "done" }],
      })
    ).toThrow()
    expect(() =>
      strict(RevertSummary)({
        ...summary,
        failedDependents: [{ id: 7, title: "Historical incomplete title" }],
      })
    ).toThrow()
    expect(() =>
      strict(RevertSummary)({
        ...summary,
        failedDependents: [{ id: "held", title: "Held", leaked: true }],
      })
    ).toThrow()
  })

  it("rejects excess fields inside nested records", () => {
    expect(() =>
      strict(SystemInfo)({
        ...fixtures.systemInfo,
        cpu: { ...fixtures.systemInfo.cpu, leaked: true },
      })
    ).toThrow()
  })

  it("accepts fractional display refresh rates", () => {
    const result = strict(SystemInfo)({
      ...fixtures.systemInfo,
      displays: fixtures.systemInfo.displays.map((display) => ({
        ...display,
        refreshHz: 239.757,
      })),
    })
    expect(result.displays.length).toBeGreaterThan(0)
    expect(
      result.displays.every((display) => display.refreshHz === 239.757)
    ).toBe(true)
  })

  it("decodes a null void reply to undefined", () => {
    expect(strict(Schema.Void)(null)).toBeUndefined()
  })
})
