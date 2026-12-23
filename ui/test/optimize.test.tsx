// @vitest-environment happy-dom

import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "@effect/vitest"
import { act, cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { ApplyFinished, PlanPreview, TweakSummary } from "@/bridge/types"
import { TooltipProvider } from "@/components/ui/tooltip"
import { setActiveProfile } from "@/lib/optimize-view"
import { clearPending } from "@/lib/pending"
import { installDomHost } from "./dom-harness"
import { makeTweakSummary } from "./test-fixtures"

const host = installDomHost()

// The real bridge captures its host on import; keep this React module graph for the file.
const { OptimizeScreen } = await import("@/screens/optimize")
const { applyPlan, getApplyFlow, resetApply } = await import("@/lib/apply-flow")
const { refetch } = await import("@/lib/rpc")

const optimizeFixtures: Record<string, TweakSummary> = {
  "graphics.game-mode": makeTweakSummary("graphics.game-mode", {
    title: "Game Mode on",
    category: "graphics",
    requiresReboot: false,
    state: "notApplied",
  }),
  "graphics.hags-on": makeTweakSummary("graphics.hags-on", {
    title: "Hardware-accelerated GPU scheduling",
    category: "graphics",
    requiresReboot: true,
    state: "notApplied",
  }),
  "memory.compression-off": makeTweakSummary("memory.compression-off", {
    title: "Memory compression off",
    category: "memory",
    requiresReboot: true,
    state: "unknown",
    stateReason: "Needs admin to read",
  }),
  "memory.sysmain-off": makeTweakSummary("memory.sysmain-off", {
    title: "SysMain off",
    category: "memory",
    requiresReboot: false,
    state: "notApplied",
  }),
  "input.mouse-acceleration-off": makeTweakSummary(
    "input.mouse-acceleration-off",
    {
      title: "Mouse acceleration off",
      category: "input",
      requiresReboot: false,
      state: "applied",
    }
  ),
  "input.pointer-speed-default": makeTweakSummary(
    "input.pointer-speed-default",
    {
      title: "Pointer speed default",
      category: "input",
      requiresReboot: false,
      state: "applied",
    }
  ),
}

function fixture(id: string): TweakSummary {
  const tweak = optimizeFixtures[id]
  if (!tweak) throw new Error(`Missing fictional tweak fixture: ${id}`)
  return { ...tweak }
}

function preview(rows: readonly TweakSummary[]): PlanPreview {
  return {
    items: rows.map(({ id, title, category, requiresReboot }) => ({
      id,
      title,
      category,
      requiresReboot,
      package: null,
    })),
    rebootRequired: rows.some((row) => row.requiresReboot),
    addedDependencies: [],
    warnings: [],
    memoryIntegrityBlockers: [],
  }
}

function completion(batchId: string): ApplyFinished {
  return {
    batchId,
    journaled: true,
    restorePointError: null,
    rebootRequired: false,
    error: null,
    explorer: null,
    recheck: [],
  }
}

async function renderOptimize(rows: readonly TweakSummary[]) {
  const start = host.posted.length
  // The profile key is shared between cases; reseed it through the public read path.
  await act(async () => {
    refetch("tweaks.list")
  })
  render(
    <TooltipProvider>
      <main id="main" tabIndex={-1}>
        <OptimizeScreen />
      </main>
    </TooltipProvider>,
    { reactStrictMode: true }
  )
  expect(
    host.posted.slice(start).map(({ method, params }) => ({ method, params }))
  ).toEqual([{ method: "tweaks.list", params: { profile: "competitive" } }])
  await host.replyAfterTurn(start, "tweaks.list", rows)
  await waitFor(() => {
    expect(screen.getAllByRole("switch")).toHaveLength(rows.length)
  })
}

function expectPending(text: string) {
  expect(
    screen.getAllByRole("status").map((status) => status.textContent)
  ).toContain(text)
}

function expectNoPendingBar() {
  expect(screen.queryByText(/\bchanges? ready\b/)).toBeNull()
  expect(screen.queryByRole("button", { name: /^Clear$/ })).toBeNull()
  expect(screen.queryByRole("button", { name: "Review changes" })).toBeNull()
}

let previousUrl: string
let previousDismissed: string | null

beforeAll(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
  await host.replyAfterTurn(0, "changes.status", { run: null, undo: null })
})

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
  previousUrl = window.location.href
  previousDismissed = sessionStorage.getItem("zeroframe.dismissedRun")
  clearPending()
  setActiveProfile("competitive")
  window.history.replaceState(null, "", "#/optimize")
})

afterEach(async () => {
  cleanup()
  await host.settlePending()
  const flow = getApplyFlow()
  if (
    flow.batchId !== undefined &&
    (flow.phase === "starting" ||
      flow.phase === "restorePoint" ||
      flow.phase === "applying")
  ) {
    await host.emit("apply.finished", {
      ...completion(flow.batchId),
      journaled: false,
      error: "The fictional test run stopped during cleanup.",
    })
    await host.settlePending()
  }
  resetApply()
  clearPending()
  setActiveProfile("competitive")
  window.history.replaceState(null, "", previousUrl)
  if (previousDismissed === null)
    sessionStorage.removeItem("zeroframe.dismissedRun")
  else sessionStorage.setItem("zeroframe.dismissedRun", previousDismissed)
})

afterAll(async () => {
  await host.dispose()
})

describe("Optimize pending selections", () => {
  it("toggles named switches with Space and updates counts, restart wording and final deselection", async () => {
    const immediate = fixture("graphics.game-mode")
    const restart = fixture("graphics.hags-on")
    const secondRestart: TweakSummary = {
      ...fixture("memory.compression-off"),
      state: "notApplied",
      stateReason: null,
    }
    await renderOptimize([immediate, restart, secondRestart])
    const user = userEvent.setup()
    const immediateSwitch = screen.getByRole("switch", {
      name: immediate.title,
    })
    const restartSwitch = screen.getByRole("switch", { name: restart.title })
    const secondRestartSwitch = screen.getByRole("switch", {
      name: secondRestart.title,
    })
    const start = host.posted.length
    expectNoPendingBar()
    for (const control of [
      immediateSwitch,
      restartSwitch,
      secondRestartSwitch,
    ]) {
      expect(control.getAttribute("aria-checked")).toBe("false")
    }

    act(() => immediateSwitch.focus())
    expect(document.activeElement).toBe(immediateSwitch)
    await user.keyboard("[Space]")
    expect(immediateSwitch.getAttribute("aria-checked")).toBe("true")
    expectPending("1 change ready")

    act(() => restartSwitch.focus())
    await user.keyboard("[Space]")
    expect(restartSwitch.getAttribute("aria-checked")).toBe("true")
    expectPending("2 changes ready · 1 needs a restart")

    act(() => secondRestartSwitch.focus())
    await user.keyboard("[Space]")
    expect(secondRestartSwitch.getAttribute("aria-checked")).toBe("true")
    expectPending("3 changes ready · 2 need a restart")

    act(() => restartSwitch.focus())
    await user.keyboard("[Space]")
    expect(restartSwitch.getAttribute("aria-checked")).toBe("false")
    expectPending("2 changes ready · 1 needs a restart")

    act(() => secondRestartSwitch.focus())
    await user.keyboard("[Space]")
    expect(secondRestartSwitch.getAttribute("aria-checked")).toBe("false")
    expectPending("1 change ready")

    act(() => immediateSwitch.focus())
    await user.keyboard("[Space]")
    expect(immediateSwitch.getAttribute("aria-checked")).toBe("false")
    expectNoPendingBar()
    expect(host.posted.slice(start)).toEqual([])
  })

  it("clears the real selections and focuses the page heading before the bar disappears", async () => {
    const immediate = fixture("graphics.game-mode")
    const restart = fixture("graphics.hags-on")
    await renderOptimize([immediate, restart])
    const user = userEvent.setup()
    for (const row of [immediate, restart]) {
      act(() => screen.getByRole("switch", { name: row.title }).focus())
      await user.keyboard("[Space]")
    }
    expectPending("2 changes ready · 1 needs a restart")
    const start = host.posted.length
    const clear = screen.getByRole("button", { name: /^Clear$/ })
    act(() => clear.focus())
    await user.keyboard("{Enter}")

    expectNoPendingBar()
    for (const row of [immediate, restart]) {
      expect(
        screen
          .getByRole("switch", { name: row.title })
          .getAttribute("aria-checked")
      ).toBe("false")
    }
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { name: "Optimize", level: 1 })
    )
    expect(host.posted.slice(start)).toEqual([])
  })

  it("navigates to Review without applying or discarding the selected change", async () => {
    const row = fixture("graphics.game-mode")
    await renderOptimize([row])
    const user = userEvent.setup()
    const control = screen.getByRole("switch", { name: row.title })
    act(() => control.focus())
    await user.keyboard("[Space]")
    const start = host.posted.length
    act(() => screen.getByRole("button", { name: "Review changes" }).focus())
    await user.keyboard("{Enter}")

    await waitFor(() => expect(window.location.hash).toBe("#/review"))
    expect(control.getAttribute("aria-checked")).toBe("true")
    expectPending("1 change ready")
    expect(getApplyFlow().phase).toBe("idle")
    expect(host.posted.slice(start)).toEqual([])
  })

  it("keeps applied rows read-only and blocks unreadable or inapplicable rows with their reasons", async () => {
    const applied = fixture("input.mouse-acceleration-off")
    const unreadable = fixture("memory.compression-off")
    const inapplicable: TweakSummary = {
      ...fixture("graphics.hags-on"),
      state: "notApplicable",
      stateReason: "No compatible GPU in the fictional PC.",
    }
    await renderOptimize([applied, unreadable, inapplicable])
    const user = userEvent.setup()
    const appliedSwitch = screen.getByRole("switch", {
      name: /Mouse acceleration off.*applied/,
    })
    const unreadableSwitch = screen.getByRole("switch", {
      name: unreadable.title,
    })
    const inapplicableSwitch = screen.getByRole("switch", {
      name: inapplicable.title,
    })
    const start = host.posted.length
    expect(appliedSwitch.getAttribute("aria-checked")).toBe("true")
    expect(appliedSwitch.getAttribute("aria-readonly")).toBe("true")
    expect(unreadableSwitch.getAttribute("aria-disabled")).toBe("true")
    expect(inapplicableSwitch.getAttribute("aria-disabled")).toBe("true")
    expect(screen.getByText("Can't check · Needs admin to read")).not.toBeNull()
    expect(
      screen.getByText(
        "Doesn't apply here · No compatible GPU in the fictional PC."
      )
    ).not.toBeNull()

    act(() => appliedSwitch.focus())
    await user.keyboard("[Space]")
    await user.click(appliedSwitch)
    await user.click(unreadableSwitch)
    await user.click(inapplicableSwitch)

    expect(appliedSwitch.getAttribute("aria-checked")).toBe("true")
    expect(unreadableSwitch.getAttribute("aria-checked")).toBe("false")
    expect(inapplicableSwitch.getAttribute("aria-checked")).toBe("false")
    expectNoPendingBar()
    expect(host.posted.slice(start)).toEqual([])
  })

  it("retains checked picks and their pending summary when the real run fails to create a restore point", async () => {
    const immediate = fixture("graphics.game-mode")
    const restart = fixture("graphics.hags-on")
    const rows = [immediate, restart]
    await renderOptimize(rows)
    const user = userEvent.setup()
    for (const row of rows) {
      act(() => screen.getByRole("switch", { name: row.title }).focus())
      await user.keyboard("[Space]")
    }
    const batchId = "optimize-dom-restore-point-failed"
    const start = host.posted.length
    await act(async () => {
      const started = applyPlan(
        rows.map((row) => row.id),
        preview(rows)
      )
      await host.replyAfterTurn(start, "plan.apply", { batchId })
      await started
    })
    await host.emit("apply.restorePoint", { batchId })
    const refresh = host.posted.length
    await host.emit("apply.finished", {
      ...completion(batchId),
      journaled: false,
      restorePointError: "The fictional restore-point service is unavailable.",
    })
    await host.replyAfterTurn(refresh, "tweaks.list", rows)

    expect(getApplyFlow().phase).toBe("restorePointFailed")
    expectPending("2 changes ready · 1 needs a restart")
    for (const row of rows) {
      expect(
        screen
          .getByRole("switch", { name: row.title })
          .getAttribute("aria-checked")
      ).toBe("true")
    }
  })

  it("removes reached terminal picks, including failures, but retains running, unreached and unrelated picks", async () => {
    const succeeded = fixture("graphics.game-mode")
    const failed = fixture("graphics.hags-on")
    const running = fixture("memory.sysmain-off")
    const skipped: TweakSummary = {
      ...fixture("input.pointer-speed-default"),
      state: "notApplied",
    }
    const unreached: TweakSummary = {
      ...fixture("memory.compression-off"),
      state: "notApplied",
      stateReason: null,
    }
    const unrelated: TweakSummary = {
      ...fixture("input.mouse-acceleration-off"),
      state: "notApplied",
    }
    const rows = [succeeded, failed, skipped, running, unreached, unrelated]
    await renderOptimize(rows)
    const user = userEvent.setup()
    for (const row of rows) {
      act(() => screen.getByRole("switch", { name: row.title }).focus())
      await user.keyboard("[Space]")
    }
    expectPending("6 changes ready · 2 need a restart")
    const planned = [succeeded, failed, skipped, running, unreached]
    const batchId = "optimize-dom-reached-results"
    const start = host.posted.length
    await act(async () => {
      const started = applyPlan(
        planned.map((row) => row.id),
        preview(planned)
      )
      await host.replyAfterTurn(start, "plan.apply", { batchId })
      await started
    })
    for (const [index, row, status] of [
      [0, succeeded, "done"],
      [1, failed, "failed"],
      [2, skipped, "skipped"],
      [3, running, "running"],
    ] as const) {
      await host.emit("apply.progress", {
        batchId,
        index,
        total: planned.length,
        tweakId: row.id,
        status,
        message:
          status === "failed" ? "The fictional change was refused." : null,
      })
    }
    expectPending("6 changes ready · 2 need a restart")
    const refresh = host.posted.length
    await host.emit("apply.finished", {
      ...completion(batchId),
      error: "The fictional run stopped before reaching the remaining tweak.",
    })
    await act(async () => {
      await host.replyAfterTurn(
        refresh,
        "tweaks.list",
        rows.map((row): TweakSummary =>
          row.id === succeeded.id ? { ...row, state: "applied" } : row
        )
      )
    })
    const appliedSwitch = await screen.findByRole("switch", {
      name: /Game Mode on.*applied/,
    })

    expect(getApplyFlow().phase).toBe("done")
    expectPending("3 changes ready · 1 needs a restart")
    for (const row of [failed, skipped]) {
      expect(
        screen
          .getByRole("switch", { name: row.title })
          .getAttribute("aria-checked")
      ).toBe("false")
    }
    for (const row of [running, unreached, unrelated]) {
      expect(
        screen
          .getByRole("switch", { name: row.title })
          .getAttribute("aria-checked")
      ).toBe("true")
    }
    expect(appliedSwitch.getAttribute("aria-checked")).toBe("true")
    expect(appliedSwitch.getAttribute("aria-readonly")).toBe("true")

    act(() => screen.getByRole("button", { name: /^Clear$/ }).focus())
    await user.keyboard("{Enter}")
    expectNoPendingBar()
    for (const row of [failed, skipped, running, unreached, unrelated]) {
      expect(
        screen
          .getByRole("switch", { name: row.title })
          .getAttribute("aria-checked")
      ).toBe("false")
    }
    expect(appliedSwitch.getAttribute("aria-checked")).toBe("true")
  })
})
