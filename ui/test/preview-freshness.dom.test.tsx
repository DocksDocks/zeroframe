// @vitest-environment happy-dom

import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  expect,
  it,
  vi,
} from "@effect/vitest"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"

import type {
  PlanItem,
  PlanPreview,
  SetupPreview,
  TweakSummary,
} from "@/bridge"
import { TooltipProvider } from "@/components/ui/tooltip"
import { installDomHost } from "./dom-harness"

const host = installDomHost()
const { SetupDialog } = await import("@/components/setup-dialog")
const { ReviewScreen } = await import("@/screens/review")
const { addPending, clearPending } = await import("@/lib/pending")

beforeAll(async () => {
  await host.replyAfterTurn(request("changes.status"), "changes.status", {
    run: null,
    undo: null,
  })
})

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
})

afterEach(async () => {
  cleanup()
  await host.settlePending()
  clearPending()
  window.location.hash = ""
})

afterAll(async () => {
  await host.dispose()
})

const oldItem: PlanItem = {
  id: "example.old",
  category: "system",
  title: "Old recommendation",
  requiresReboot: false,
  package: null,
}

const newItem: PlanItem = {
  ...oldItem,
  title: "Current recommendation",
  requiresReboot: true,
}

const choice: SetupPreview["choices"][number] = {
  id: "example.choice",
  category: "system",
  title: "A feature to keep",
  loses: "Example feature",
  state: "notApplied",
  suggestRemove: true,
}

const previewError = {
  code: "readFailed",
  message: "Preview could not refresh.",
}

function reviewPreview(item: PlanItem): PlanPreview {
  return {
    items: [item],
    rebootRequired: item.requiresReboot,
    addedDependencies: [],
    warnings: [],
    memoryIntegrityBlockers: [],
  }
}

function setupPreview(
  item: PlanItem,
  choices: SetupPreview["choices"] = []
): SetupPreview {
  return {
    ...reviewPreview(item),
    changeCount: 1,
    alreadyApplied: 0,
    notApplicable: 0,
    unknown: [],
    choices,
  }
}

function request(method: string, from = 0) {
  const index = host.posted.findIndex(
    (entry, i) => i >= from && entry.method === method
  )
  if (index < 0) throw new Error(`No ${method} request`)
  return index
}

function mutationRequests(method: string, from: number) {
  return host.posted.slice(from).filter((entry) => entry.method === method)
}

function renderSetup() {
  return render(
    <TooltipProvider>
      <SetupDialog />
    </TooltipProvider>
  )
}

const applyButton = () =>
  screen.getByRole<HTMLButtonElement>("button", { name: "Apply 1 change" })
const retryButton = () => screen.getByRole("button", { name: "Retry preview" })

it("waits for the reopened Setup preview and applies only refreshed rows after an explicit retry", async () => {
  const user = userEvent.setup()
  const trigger = () => screen.getByRole("button", { name: "Set up this PC" })
  renderSetup()
  await user.click(trigger())
  await host.replyAfterTurn(
    request("setup.preview"),
    "setup.preview",
    setupPreview(oldItem)
  )
  expect(await screen.findByText(oldItem.title)).not.toBeNull()
  await waitFor(() => expect(applyButton().disabled).toBe(false))
  await user.click(screen.getByRole("button", { name: "Cancel" }))
  await screen.findByRole("button", { name: "Set up this PC" })

  const start = host.posted.length
  await user.click(trigger())
  expect(screen.getByText(/Previous preview/)).not.toBeNull()
  expect(applyButton().disabled).toBe(true)
  await user.click(applyButton())
  await host.rejectAfterTurn(request("setup.preview", start), previewError)
  expect(await screen.findByText(previewError.message)).not.toBeNull()
  expect(await screen.findByText(oldItem.title)).not.toBeNull()
  expect(screen.queryByRole("button", { name: "Apply 1 change" })).toBeNull()
  expect(mutationRequests("setup.apply", start)).toHaveLength(0)

  const retry = host.posted.length
  await user.click(retryButton())
  expect(applyButton().disabled).toBe(true)
  await host.replyAfterTurn(
    request("setup.preview", retry),
    "setup.preview",
    setupPreview(newItem)
  )
  expect(await screen.findByText(newItem.title)).not.toBeNull()
  expect(screen.queryByText(oldItem.title)).toBeNull()
  expect(mutationRequests("setup.apply", start)).toHaveLength(0)

  await user.click(applyButton())
  const sent = mutationRequests("setup.apply", start)
  expect(sent).toHaveLength(1)
  expect(sent[0]?.params).toMatchObject({ items: [newItem], newUsers: false })
})

it("keeps a reopened Setup choice read-only until the preview responds", async () => {
  const user = userEvent.setup()
  const trigger = () => screen.getByRole("button", { name: "Set up this PC" })
  renderSetup()
  let from = host.posted.length
  await user.click(trigger())
  await host.replyAfterTurn(
    request("setup.preview", from),
    "setup.preview",
    setupPreview(oldItem, [choice])
  )
  await waitFor(() =>
    expect(
      screen.getByRole<HTMLButtonElement>("button", { name: "Continue" })
        .disabled
    ).toBe(false)
  )
  await user.click(screen.getByRole("button", { name: "Cancel" }))
  await screen.findByRole("button", { name: "Set up this PC" })

  from = host.posted.length
  await user.click(trigger())
  expect(screen.getByText(/Previous choices/)).not.toBeNull()
  expect(
    screen.getByRole<HTMLButtonElement>("button", { name: "Continue" }).disabled
  ).toBe(true)
  await host.rejectAfterTurn(request("setup.preview", from), previewError)
  await screen.findByText(previewError.message)
  expect(screen.queryByRole("button", { name: "Continue" })).toBeNull()
  expect(mutationRequests("setup.answer", from)).toHaveLength(0)
  const retry = host.posted.length
  await user.click(retryButton())
  await host.replyAfterTurn(
    request("setup.preview", retry),
    "setup.preview",
    setupPreview(newItem, [choice])
  )
  await waitFor(() =>
    expect(
      screen.getByRole<HTMLButtonElement>("button", { name: "Continue" })
        .disabled
    ).toBe(false)
  )
  expect(mutationRequests("setup.answer", from)).toHaveLength(0)

  const afterAnswer = host.posted.length
  await user.click(screen.getByRole("button", { name: "Continue" }))
  await host.replyAfterTurn(
    request("setup.answer", afterAnswer),
    "setup.answer",
    {
      alsoLeftOut: [],
      alsoBack: [],
    }
  )
  await waitFor(() =>
    expect(request("setup.preview", afterAnswer)).toBeGreaterThan(afterAnswer)
  )
  await host.rejectAfterTurn(
    request("setup.preview", afterAnswer),
    previewError
  )
  await screen.findByText(previewError.message)
  const afterFailure = host.posted.length
  await user.click(retryButton())
  await host.replyAfterTurn(
    request("setup.preview", afterFailure),
    "setup.preview",
    setupPreview(newItem)
  )
  await waitFor(() => expect(applyButton().disabled).toBe(false))
  expect(mutationRequests("setup.answer", from)).toHaveLength(1)
  expect(mutationRequests("setup.apply", from)).toHaveLength(0)
})

it("blocks Review Apply on a cached plan until the current preview has succeeded", async () => {
  const pending: TweakSummary = {
    ...oldItem,
    description: "Example action",
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    scope: "machine",
    state: "notApplied",
    stateReason: null,
    profiles: ["competitive"],
    leftOut: false,
  }
  const user = userEvent.setup()
  const review = () =>
    render(
      <TooltipProvider>
        <ReviewScreen />
      </TooltipProvider>
    )
  addPending([pending])
  const initial = review()
  await host.replyAfterTurn(
    request("plan.preview"),
    "plan.preview",
    reviewPreview(oldItem)
  )
  await waitFor(() => expect(applyButton().disabled).toBe(false))
  initial.unmount()

  const start = host.posted.length
  review()
  expect(screen.getByText(/Previous preview/)).not.toBeNull()
  expect(applyButton().disabled).toBe(true)
  await user.click(applyButton())
  await host.rejectAfterTurn(request("plan.preview", start), previewError)
  expect(await screen.findByText(previewError.message)).not.toBeNull()
  expect(screen.queryByRole("button", { name: "Apply 1 change" })).toBeNull()
  expect(mutationRequests("plan.apply", start)).toHaveLength(0)

  const retry = host.posted.length
  await user.click(retryButton())
  expect(applyButton().disabled).toBe(true)
  await host.replyAfterTurn(
    request("plan.preview", retry),
    "plan.preview",
    reviewPreview(newItem)
  )
  expect(await screen.findByText(newItem.title)).not.toBeNull()
  expect(screen.queryByText(oldItem.title)).toBeNull()
  expect(mutationRequests("plan.apply", start)).toHaveLength(0)

  await user.click(applyButton())
  const sent = mutationRequests("plan.apply", start)
  expect(sent).toHaveLength(1)
  expect(sent[0]?.params).toMatchObject({
    items: [newItem],
    tweakIds: [pending.id],
  })
})
