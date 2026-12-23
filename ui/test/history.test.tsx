// @vitest-environment happy-dom

import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "@effect/vitest"
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { ApplyFinished, HistoryBatch, RevertSummary } from "@/bridge/types"
import { TooltipProvider } from "@/components/ui/tooltip"
import { installDomHost } from "./dom-harness"
import { systemInfo } from "./test-fixtures"

// Bridge consumers capture their host on import, so install the boundary before loading them.
const host = installDomHost()
const { HistoryScreen } = await import("@/screens/history")
const { refetch } = await import("@/lib/rpc")
let statusResolved = false

function savedBatch(id: string): HistoryBatch {
  return {
    id,
    appliedAt: "2026-11-01T12:00:00Z",
    restorePoint: true,
    status: "applied",
    changes: 1,
    inEffect: 1,
    undoFailed: 0,
    readable: true,
    lastEntry: 0,
    backupFolder: null,
    tweaks: [
      {
        id: "fictional.history.preference",
        title: "Fictional saved preference",
        changes: 1,
        inEffect: 1,
        undoFailed: 0,
        staysOnUndo: false,
        kept: 0,
        undoWith: [],
      },
    ],
  }
}

const summary: RevertSummary = {
  restored: 1,
  errors: [],
  leftOut: [],
  explorer: null,
  kept: [],
  otherAccounts: [],
  rebootRequired: false,
  succeededDependents: [],
  failedDependents: [],
}

function finished(batchId: string): ApplyFinished {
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

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
  if (!statusResolved) {
    await host.replyAfterTurn(0, "changes.status", { run: null, undo: null })
    statusResolved = true
  }
})

afterEach(async () => {
  cleanup()
  await host.settlePending()
})

afterAll(async () => {
  await host.dispose()
})

async function renderHistory(batch: HistoryBatch) {
  const start = host.posted.length
  await act(async () => {
    refetch("history.list")
    refetch("system.getInfo")
  })
  const view = render(
    <TooltipProvider>
      <HistoryScreen />
    </TooltipProvider>,
    { reactStrictMode: true }
  )
  const reads = host.posted.slice(start)
  expect(reads.map(({ method }) => method).sort()).toEqual([
    "history.list",
    "system.getInfo",
  ])
  await Promise.all(
    reads.flatMap((request, offset) => {
      if (request.method === "history.list") {
        return [host.replyAfterTurn(start + offset, "history.list", [batch])]
      }
      if (request.method === "system.getInfo") {
        return [
          host.replyAfterTurn(start + offset, "system.getInfo", systemInfo),
        ]
      }
      return []
    })
  )
  return view
}

describe("History keyboard interaction and change ownership", () => {
  it("focuses Cancel and restores the exact global trigger after Escape or keyboard cancellation without undoing", async () => {
    const start = host.posted.length
    const user = userEvent.setup()
    const { container } = await renderHistory(
      savedBatch("20261101-120000-a101")
    )
    const trigger = screen.getByRole("button", { name: "Undo everything" })

    await user.tab()
    expect(document.activeElement).toBe(trigger)
    await user.keyboard("{Enter}")

    const dialog = await screen.findByRole("alertdialog", {
      name: "Undo every change?",
    })
    const cancel = within(dialog).getByRole("button", { name: "Cancel" })
    expect(container.contains(dialog)).toBe(false)
    await waitFor(() => expect(document.activeElement).toBe(cancel))

    await user.keyboard("{Escape}")
    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull()
      expect(document.activeElement).toBe(trigger)
    })
    expect(
      host.posted
        .slice(start)
        .filter(({ method }) => method.startsWith("history.revert"))
    ).toEqual([])

    await user.keyboard("[Space]")
    const reopened = await screen.findByRole("alertdialog", {
      name: "Undo every change?",
    })
    const keyboardCancel = within(reopened).getByRole("button", {
      name: "Cancel",
    })
    await waitFor(() => expect(document.activeElement).toBe(keyboardCancel))
    await user.tab()
    expect(document.activeElement).toBe(
      within(reopened).getByRole("button", { name: "Undo everything" })
    )
    await user.tab({ shift: true })
    expect(document.activeElement).toBe(keyboardCancel)
    await user.keyboard("{Enter}")

    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).toBeNull()
      expect(document.activeElement).toBe(trigger)
    })
    expect(
      host.posted
        .slice(start)
        .filter(({ method }) => method.startsWith("history.revert"))
    ).toEqual([])
  })

  it("focuses a confirmed undo outcome when its invoking batch trigger disappears", async () => {
    const batch = savedBatch("20261101-120000-a102")
    const user = userEvent.setup()
    await renderHistory(batch)
    const trigger = screen.getByRole("button", {
      name: /^Undo batch from /,
    })

    await user.tab()
    await user.tab()
    expect(document.activeElement).toBe(trigger)
    await user.keyboard("{Enter}")
    const dialog = await screen.findByRole("alertdialog", {
      name: "Undo this batch?",
    })
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(dialog).getByRole("button", { name: "Cancel" })
      )
    )
    await user.tab()
    expect(document.activeElement).toBe(
      within(dialog).getByRole("button", { name: "Undo" })
    )

    const undoIndex = host.posted.length
    let completed = false
    async function completeUndo() {
      if (completed || host.posted[undoIndex]?.method !== "history.revert")
        return
      await host.replyAfterTurn(undoIndex, "history.revert", summary)
      await host.emit("undo.finished", {
        batchId: batch.id,
        tweakIds: null,
        running: false,
        summary,
        error: null,
      })
      completed = true
    }

    try {
      await user.keyboard("{Enter}")
      expect(host.posted[undoIndex]?.method).toBe("history.revert")
      await waitFor(() => {
        expect(screen.queryByRole("alertdialog")).toBeNull()
        expect(document.activeElement).toBe(trigger)
      })

      const refreshIndex = host.posted.length
      await completeUndo()
      await host.replyAfterTurn(refreshIndex, "history.list", [
        {
          ...batch,
          status: "reverted",
          inEffect: 0,
          tweaks: batch.tweaks.map((tweak) => ({ ...tweak, inEffect: 0 })),
        },
      ])

      const outcome = await screen.findByText("1 change undone.")
      const focusTarget = outcome.closest("[tabindex='-1']")
      expect(focusTarget).not.toBeNull()
      await waitFor(() => {
        expect(trigger.isConnected).toBe(false)
        expect(
          screen.queryByRole("button", { name: /^Undo batch from / })
        ).toBeNull()
        expect(document.activeElement).toBe(focusTarget)
      })
    } finally {
      await completeUndo()
    }
  })

  it("keeps undo disabled for an external run until its matching completion", async () => {
    const batch = savedBatch("20261101-120000-a103")
    const externalId = "20261102-120000-b101"
    const user = userEvent.setup()
    await renderHistory(batch)
    const trigger = screen.getByRole("button", { name: "Undo everything" })
    expect(trigger.getAttribute("aria-disabled")).not.toBe("true")

    let completed = false
    async function completeExternal() {
      if (completed) return
      await host.emit("apply.finished", finished(externalId))
      completed = true
    }

    try {
      await host.emit("apply.progress", {
        batchId: externalId,
        index: 0,
        total: 1,
        tweakId: "fictional.external.preference",
        status: "running",
        message: null,
      })
      const runningReason = "Changes are running. Try again when they finish."
      expect(
        screen.getByRole("button", {
          name: "Undo everything",
          description: runningReason,
        })
      ).toBe(trigger)
      expect(trigger.getAttribute("aria-disabled")).toBe("true")

      const start = host.posted.length
      await user.tab()
      expect(document.activeElement).toBe(trigger)
      await user.keyboard("{Enter}")
      expect(screen.queryByRole("alertdialog")).toBeNull()
      expect(
        host.posted
          .slice(start)
          .filter(({ method }) => method.startsWith("history.revert"))
      ).toEqual([])

      const unrelatedRefresh = host.posted.length
      await host.emit("apply.finished", finished("20261102-120000-b102"))
      await host.replyAfterTurn(unrelatedRefresh, "history.list", [batch])
      expect(trigger.getAttribute("aria-disabled")).toBe("true")
      expect(
        screen.getByRole("button", {
          name: "Undo everything",
          description: runningReason,
        })
      ).toBe(trigger)

      const matchingRefresh = host.posted.length
      await completeExternal()
      await host.replyAfterTurn(matchingRefresh, "history.list", [batch])
      await waitFor(() => {
        expect(trigger.getAttribute("aria-disabled")).not.toBe("true")
        expect(trigger.hasAttribute("disabled")).toBe(false)
        expect(trigger.getAttribute("aria-describedby")).toBeNull()
        expect(screen.queryByText(runningReason)).toBeNull()
      })

      await user.keyboard("{Enter}")
      const dialog = await screen.findByRole("alertdialog", {
        name: "Undo every change?",
      })
      await waitFor(() =>
        expect(document.activeElement).toBe(
          within(dialog).getByRole("button", { name: "Cancel" })
        )
      )
      await user.keyboard("{Escape}")
      await waitFor(() => {
        expect(screen.queryByRole("alertdialog")).toBeNull()
        expect(document.activeElement).toBe(trigger)
      })
    } finally {
      await completeExternal()
    }
  })
})

describe("History batch details", () => {
  it("shows the folder of a batch's registry backup", async () => {
    const id = "20261101-120000-a103"
    const folder = `C:\\ProgramData\\Zeroframe\\backups\\${id}`
    await renderHistory({ ...savedBatch(id), backupFolder: folder })

    expect(await screen.findByText(folder)).toBeTruthy()
    expect(screen.getByText(/Registry backup:/)).toBeTruthy()
  })

  it("names no registry backup for a batch without one", async () => {
    await renderHistory(savedBatch("20261101-120000-a104"))

    await screen.findByText("Fictional saved preference")
    expect(screen.queryByText(/Registry backup:/)).toBeNull()
  })
})
