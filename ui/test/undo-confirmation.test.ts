import { beforeEach, describe, expect, it } from "@effect/vitest"
import { vi, type Mock } from "vitest"
import { createElement } from "react"
import type * as ReactModule from "react"
import type { ReactElement, ReactNode } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import type { HistoryBatch, RevertSummary } from "@/bridge"
import type { ApplyFlow } from "@/lib/apply-flow"
import { HistoryScreen } from "@/screens/history"
import { ReviewScreen } from "@/screens/review"

type DialogButton = {
  label: string
  kind: "trigger" | "close"
  disabled: boolean
  click: () => void
}

/** Only test-owned history is mutable; confirmations still receive the readonly wire contract. */
type MutableHistoryBatch = {
  -readonly [Field in keyof HistoryBatch]: HistoryBatch[Field]
}

interface UndoTestState {
  states: Map<string, unknown>
  buttons: DialogButton[]
  dialog: { open: boolean; onOpenChange: (open: boolean) => void } | undefined
  flow: ApplyFlow | undefined
  history: MutableHistoryBatch[]
  call: Mock<(method: string) => Promise<readonly HistoryBatch[]>>
  undoApply: Mock<(batchId: string, lastEntry: number) => void>
  undoHistory: Mock<(target: unknown) => void>
}

const ui: UndoTestState = vi.hoisted(() => ({
  states: new Map<string, unknown>(),
  buttons: [],
  dialog: undefined,
  flow: undefined,
  history: [],
  call: vi.fn<(method: string) => Promise<readonly HistoryBatch[]>>(),
  undoApply: vi.fn<(batchId: string, lastEntry: number) => void>(),
  undoHistory: vi.fn<(target: unknown) => void>(),
}))

// The existing suite has no DOM environment. Keep React's server renderer and component tree, retaining only state
// slots between explicit renders. Dialog primitives expose their click/close callbacks, not a second undo controller.
vi.mock("react", async () => {
  const actual = await vi.importActual<typeof ReactModule>("react")
  function isUpdater(value: unknown): value is (previous: unknown) => unknown {
    return typeof value === "function"
  }

  return {
    ...actual,
    useState(initial: unknown) {
      const key = actual.useId()
      if (!ui.states.has(key)) {
        ui.states.set(key, isUpdater(initial) ? initial(undefined) : initial)
      }
      return [
        ui.states.get(key),
        (next: unknown) => {
          ui.states.set(key, isUpdater(next) ? next(ui.states.get(key)) : next)
        },
      ]
    },
  }
})

vi.mock("@/bridge", () => ({ bridge: { call: ui.call } }))
vi.mock("@/lib/apply-flow", () => ({
  useApplyFlow: () => ui.flow,
  isRunning: (phase: string) =>
    ["starting", "restorePoint", "applying"].includes(phase),
  isChanging: (flow: ApplyFlow) =>
    ["starting", "restorePoint", "applying"].includes(flow.phase) ||
    !!flow.undo?.running ||
    !!flow.historyUndo?.running ||
    flow.elsewhere !== undefined,
  undoApply: ui.undoApply,
  undoHistory: ui.undoHistory,
  dismissApplyError: () => {},
}))
vi.mock("@/lib/rpc", () => ({
  useRpc: () => ({ data: ui.history, loading: false }),
  useRpcEach: () => [],
  errorCode: () => undefined,
  errorMessage: (error: unknown) =>
    error instanceof Error ? error.message : "Something went wrong. Try again.",
}))
vi.mock("@/lib/pending", () => ({
  usePending: () => new Map(),
  pendingVersion: () => 0,
}))
vi.mock("@/components/change-button", () => ({
  ChangeButton: ({ children }: { children: ReactNode }) => children,
  ChangingNotice: () => null,
}))
vi.mock("@/components/ui/button", async () => {
  const React = await vi.importActual<typeof ReactModule>("react")
  return {
    Button: ({ children }: { children: ReactNode }) =>
      React.createElement("button", null, children),
  }
})
vi.mock("@/components/ui/collapsible", () => {
  const content = ({ children }: { children: ReactNode }) => children
  return {
    Collapsible: content,
    CollapsibleTrigger: content,
    CollapsibleContent: content,
  }
})
vi.mock("@/components/ui/alert-dialog", async () => {
  const React = await vi.importActual<typeof ReactModule>("react")
  type Props = {
    children?: ReactNode
    render?: ReactElement<{
      disabled?: boolean
      "aria-label"?: string
    }>
    disabled?: boolean
    onClick?: () => void
  }
  function text(node: ReactNode): string {
    if (typeof node === "string" || typeof node === "number")
      return String(node)
    if (React.isValidElement<{ children?: ReactNode }>(node))
      return text(node.props.children)
    if (Array.isArray(node)) return node.map(text).join("")
    return ""
  }
  function renderButton(kind: DialogButton["kind"], props: Props) {
    const label =
      props.render?.props["aria-label"] ?? text(props.children).trim()
    const disabled = !!(props.disabled || props.render?.props.disabled)
    const dialog = ui.dialog
    ui.buttons.push({
      label,
      kind,
      disabled,
      click: () => {
        if (disabled) return
        props.onClick?.()
        dialog?.onOpenChange(kind === "trigger")
      },
    })
    return React.createElement("button", { disabled }, props.children)
  }
  const content = ({ children }: Props) => children
  return {
    AlertDialog: ({
      open,
      onOpenChange,
      children,
    }: {
      open: boolean
      onOpenChange: (open: boolean) => void
      children: ReactNode
    }) => {
      ui.dialog = { open, onOpenChange }
      return children
    },
    AlertDialogTrigger: (props: Props) => renderButton("trigger", props),
    AlertDialogCancel: (props: Props) => renderButton("close", props),
    AlertDialogContent: ({ children }: Props) =>
      ui.dialog?.open
        ? React.createElement("div", { role: "alertdialog" }, children)
        : null,
    AlertDialogHeader: content,
    AlertDialogTitle: content,
    AlertDialogDescription: content,
    AlertDialogFooter: content,
  }
})

function savedBatch(): MutableHistoryBatch {
  return {
    id: "finished-batch",
    appliedAt: "2026-11-01T12:00:00Z",
    restorePoint: true,
    status: "applied",
    changes: 4,
    inEffect: 4,
    undoFailed: 0,
    readable: true,
    lastEntry: 3,
    backupFolder: null,
    tweaks: [
      {
        id: "power",
        title: "Saved power plan",
        changes: 1,
        inEffect: 1,
        undoFailed: 0,
        staysOnUndo: false,
        kept: 0,
        undoWith: ["awake"],
      },
      {
        id: "awake",
        title: "Stay awake",
        changes: 2,
        inEffect: 2,
        undoFailed: 0,
        staysOnUndo: false,
        kept: 0,
        undoWith: [],
      },
      {
        id: "driver",
        title: "Security driver",
        changes: 1,
        inEffect: 1,
        undoFailed: 0,
        staysOnUndo: true,
        kept: 0,
        undoWith: [],
      },
    ],
  }
}

function finishedFlow(): ApplyFlow {
  return {
    phase: "done",
    batchId: "finished-batch",
    items: [],
    results: {},
    log: [],
    skipRestorePoint: false,
    pendingVersion: 0,
    finished: {
      batchId: "finished-batch",
      journaled: true,
      restorePointError: null,
      rebootRequired: false,
      error: null,
      explorer: null,
      recheck: [],
    },
  }
}

function render(screen: typeof HistoryScreen | typeof ReviewScreen) {
  ui.buttons = []
  return renderToStaticMarkup(createElement(screen))
}

function button(label: string, kind: DialogButton["kind"]) {
  const result = ui.buttons.find(
    (button) => button.label === label && button.kind === kind
  )
  if (!result) throw new Error(`No ${kind} button named ${label}.`)
  return result
}

async function openReview() {
  render(ReviewScreen)
  button("Undo", "trigger").click()
  const loading = render(ReviewScreen)
  expect(loading).toContain("Loading the saved changes")
  expect(button("Undo", "close").disabled).toBe(true)
  await Promise.resolve()
  return render(ReviewScreen)
}

beforeEach(() => {
  ui.states.clear()
  ui.buttons = []
  ui.dialog = undefined
  ui.flow = finishedFlow()
  ui.history = [savedBatch()]
  ui.call.mockReset()
  ui.call.mockImplementation(() => Promise.resolve(ui.history))
  ui.undoApply.mockReset()
  ui.undoHistory.mockReset()
})

describe("History undo confirmations", () => {
  it("names same-batch dependents and submits the captured tweak scope after a refresh", () => {
    render(HistoryScreen)
    button("Undo Saved power plan", "trigger").click()
    const preview = render(HistoryScreen)
    expect(preview).toContain("Undo Saved power plan?")
    expect(preview).toContain("Also undoes")
    expect(preview).toContain("Stay awake")
    expect(preview).toContain("3 remaining changes")
    expect(ui.undoHistory).not.toHaveBeenCalled()

    ui.history = [{ ...savedBatch(), lastEntry: 4, inEffect: 5 }]
    expect(render(HistoryScreen)).toContain("3 remaining changes")
    button("Undo", "close").click()
    expect(ui.undoHistory).toHaveBeenCalledWith({
      batchId: "finished-batch",
      lastEntry: 3,
      tweakId: "power",
    })
  })

  it("cancels a whole-batch confirmation without undoing anything", () => {
    render(HistoryScreen)
    const batchUndo = ui.buttons.find((button) =>
      button.label.startsWith("Undo batch from")
    )
    if (!batchUndo) throw new Error("No batch undo trigger.")
    batchUndo.click()
    const preview = render(HistoryScreen)
    expect(preview).toContain("Undo this batch?")
    expect(preview).toContain("4 remaining changes")
    expect(preview).toContain("Security driver")
    expect(preview).toContain("installed.")
    button("Cancel", "close").click()
    expect(render(HistoryScreen)).not.toContain('role="alertdialog"')
    expect(ui.undoHistory).not.toHaveBeenCalled()
  })

  it("confirms a whole batch without accepting in-place changes to the displayed history", () => {
    render(HistoryScreen)
    const trigger = ui.buttons.find((button) =>
      button.label.startsWith("Undo batch from")
    )
    if (!trigger) throw new Error("No batch undo trigger.")
    trigger.click()
    expect(render(HistoryScreen)).toContain("4 remaining changes")

    const batch = ui.history[0]
    if (!batch) throw new Error("No saved batch.")
    batch.lastEntry = 4
    batch.inEffect = 5
    batch.tweaks = []
    const preview = render(HistoryScreen)
    expect(preview).toContain("4 remaining changes")
    expect(preview).toContain("Saved power plan")
    expect(preview).toContain("Undo leaves")
    button("Undo", "close").click()
    expect(ui.undoHistory).toHaveBeenCalledWith({
      batchId: "finished-batch",
      lastEntry: 3,
    })
  })

  it("keeps the global batch set, counts and warnings frozen, including unreadable extents", () => {
    ui.history.push({
      ...savedBatch(),
      id: "unreadable",
      readable: false,
      lastEntry: null,
      tweaks: [],
    })
    render(HistoryScreen)
    button("Undo everything", "trigger").click()
    let preview = render(HistoryScreen)
    expect(preview).toContain("4 remaining changes")
    expect(preview).toContain("another Zeroframe version stays as it is")
    expect(preview).toContain("Undo leaves")

    ui.history = [
      {
        ...savedBatch(),
        id: "new-batch",
        inEffect: 10,
        lastEntry: 9,
        tweaks: [],
      },
    ]
    preview = render(HistoryScreen)
    expect(preview).toContain("4 remaining changes")
    expect(preview).toContain("Undo leaves")
    button("Undo everything", "close").click()
    expect(ui.undoHistory).toHaveBeenCalledWith({
      batches: [
        { batchId: "finished-batch", lastEntry: 3 },
        { batchId: "unreadable", lastEntry: null },
      ],
    })
  })
})

describe("Review undo confirmations", () => {
  it.each([undefined, ""])(
    "does not offer undo without a usable finished batch id (%s)",
    (batchId) => {
      const state = finishedFlow()
      if (!state.finished) throw new Error("No finished run.")
      delete state.finished.batchId
      if (batchId !== undefined) state.finished.batchId = batchId
      ui.flow = state

      const result = render(ReviewScreen)

      expect(result).toContain("Finish")
      expect(
        ui.buttons.some(
          (button) => button.kind === "trigger" && button.label === "Undo"
        )
      ).toBe(false)
      expect(ui.call).not.toHaveBeenCalled()
      expect(ui.undoApply).not.toHaveBeenCalled()
    }
  )

  it("loads history only on opening, shows saved titles and kept warnings, and confirms that extent", async () => {
    render(ReviewScreen)
    expect(ui.call).not.toHaveBeenCalled()
    const preview = await openReview()
    expect(ui.call).toHaveBeenCalledWith("history.list")
    expect(preview).toContain("4 remaining changes")
    expect(preview).toContain("Saved power plan")
    expect(preview).toContain("Stay awake")
    expect(preview).toContain("Undo leaves")
    expect(preview).toContain("Security driver")
    expect(button("Undo", "close").disabled).toBe(false)
    expect(ui.undoApply).not.toHaveBeenCalled()

    // An apply appending entries after this confirmation must reach the host with the old extent and be refused.
    ui.history = [{ ...savedBatch(), lastEntry: 4, inEffect: 5 }]
    expect(render(ReviewScreen)).toContain("4 remaining changes")
    button("Undo", "close").click()
    expect(ui.undoApply).toHaveBeenCalledWith("finished-batch", 3)
    expect(ui.call).toHaveBeenCalledTimes(1)
  })

  it("shows a stale-scope error without silently loading a replacement token", async () => {
    await openReview()
    button("Undo", "close").click()
    ui.flow = {
      ...finishedFlow(),
      undo: {
        running: false,
        error: "History changed. Refresh and retry.",
      },
    }
    const result = render(ReviewScreen)
    expect(result).toContain("History changed. Refresh and retry.")
    expect(result).not.toContain('role="alertdialog"')
    expect(ui.call).toHaveBeenCalledTimes(1)
    expect(ui.undoApply).toHaveBeenCalledTimes(1)

    button("Undo", "trigger").click()
    expect(render(ReviewScreen)).toContain("Loading the saved changes")
    expect(ui.call).toHaveBeenCalledTimes(2)
    await Promise.resolve()
    expect(render(ReviewScreen)).toContain("4 remaining changes")
  })

  it("cancels without undo and ignores a history read that finishes after cancellation", async () => {
    let reply: ((batches: HistoryBatch[]) => void) | undefined
    // Promise.withResolvers isn't in this branch's TypeScript library target.
    const pending = new Promise<HistoryBatch[]>((resolve) => {
      reply = resolve
    })
    ui.call.mockReturnValue(pending)
    render(ReviewScreen)
    button("Undo", "trigger").click()
    expect(render(ReviewScreen)).toContain("Loading the saved changes")
    button("Cancel", "close").click()
    expect(render(ReviewScreen)).not.toContain('role="alertdialog"')
    if (!reply) throw new Error("No pending history read.")
    reply([savedBatch()])
    await Promise.resolve()
    expect(render(ReviewScreen)).not.toContain('role="alertdialog"')
    expect(ui.undoApply).not.toHaveBeenCalled()
  })

  it.each([
    {
      kind: "missing",
      batches: [],
      message: "missing from History",
    },
    {
      kind: "unreadable",
      batches: [{ ...savedBatch(), readable: false, lastEntry: null }],
      message: "be read here",
    },
    {
      kind: "undone",
      batches: [{ ...savedBatch(), status: "reverted" as const, inEffect: 0 }],
      message: "already undone",
    },
  ])(
    "disables confirmation for a $kind batch",
    async ({ batches, message }) => {
      ui.history = batches
      const preview = await openReview()
      expect(preview).toContain(message)
      expect(button("Undo", "close").disabled).toBe(true)
      button("Undo", "close").click()
      expect(ui.undoApply).not.toHaveBeenCalled()
    }
  )

  it("keeps confirmation disabled when history cannot be loaded", async () => {
    ui.call.mockRejectedValue(new Error("History is unavailable."))
    const preview = await openReview()
    expect(preview).toContain("History is unavailable.")
    expect(button("Undo", "close").disabled).toBe(true)
    expect(ui.undoApply).not.toHaveBeenCalled()
  })

  it("refuses a different finished run while its dialog is open", async () => {
    await openReview()
    const next = finishedFlow()
    next.batchId = "new-batch"
    if (!next.finished) throw new Error("No finished run.")
    next.finished = { ...next.finished, batchId: "new-batch" }
    ui.flow = next
    const preview = render(ReviewScreen)
    expect(preview).toContain("The finished run changed")
    expect(button("Undo", "close").disabled).toBe(true)
    button("Undo", "close").click()
    expect(ui.undoApply).not.toHaveBeenCalled()
  })

  it("disables an open confirmation when another change starts", async () => {
    await openReview()
    ui.flow = { ...finishedFlow(), elsewhere: "running-elsewhere" }
    expect(render(ReviewScreen)).toContain("Changes are running")
    expect(button("Undo", "close").disabled).toBe(true)
    button("Undo", "close").click()
    expect(ui.undoApply).not.toHaveBeenCalled()
  })
})

it("renders successful and failed dependent outcomes separately on both screens", () => {
  const summary: RevertSummary = {
    restored: 1,
    errors: ["Display policy is held by a session."],
    leftOut: [],
    explorer: null,
    kept: [],
    otherAccounts: [],
    rebootRequired: false,
    succeededDependents: [{ id: "awake", title: "Stay awake" }],
    failedDependents: [{ id: "display", title: "Display policy" }],
  }
  ui.flow = {
    ...finishedFlow(),
    historyUndo: { key: "finished-batch power", running: false, summary },
    undo: { running: false, summary },
  }
  for (const screen of [HistoryScreen, ReviewScreen]) {
    ui.states.clear()
    const result = render(screen)
    expect(result).toContain("Dependent undo completed:")
    expect(result).toContain("Stay awake")
    expect(result).toContain("Dependent tweaks still need undo:")
    expect(result).toContain("Display policy")
  }
})
