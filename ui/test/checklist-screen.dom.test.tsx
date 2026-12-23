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
import { act, cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { ChecklistItem, ChecklistReport } from "@/bridge/types"
import { TooltipProvider } from "@/components/ui/tooltip"
import { countChecklist } from "@/lib/checklist"
import { installDomHost } from "./dom-harness"

// Install the fake before importing consumers: the bridge captures its host at module load.
const host = installDomHost()
const { ChecklistScreen } = await import("@/screens/checklist")
const { refetch } = await import("@/lib/rpc")

const noSupportedChecks = "No supported checks returned a result."
const allChecksSatisfied = /nothing needs you|every item is done or fine/i
const unavailableHistory = /unavailable|unreadable|could(?:n't|n’t| not) read/i
const noPortEvents = /no (?:matching |port exhaustion )?events/i
const pastEvents = {
  recentCount: 2,
  monthCount: 5,
  latest: "2026-11-15T12:00:00Z",
}
const satisfiedCheck = {
  id: "monitor.refresh",
  section: "monitor",
  title: "Desktop refresh rate",
  status: "ok",
  detected: "120 Hz matches the highest comparable source mode.",
  note: null,
  done: false,
  optional: false,
  why: "A higher refresh rate can reduce display latency.",
  steps: [],
  sources: [],
  tweak: null,
} satisfies ChecklistItem
const halfDuplexCheck = {
  id: "network.link-speed",
  section: "network",
  title: "Check link speed and duplex",
  status: "action",
  detected: "100 Mbps, half duplex",
  note: "Check this PC's Ethernet cable and adapter settings.",
  done: false,
  optional: false,
  why: "Windows reports the negotiated settings of the Ethernet link.",
  steps: [],
  sources: [],
  tweak: null,
} satisfies ChecklistItem

beforeAll(async () => {
  await host.replyAfterTurn(0, "changes.status", { run: null, undo: null })
})

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
})

afterEach(async () => {
  cleanup()
  await host.settlePending()
})

afterAll(async () => {
  await host.dispose()
})

async function renderChecklist(
  portHistory: ChecklistReport["portHistory"],
  {
    items = [],
    canMark = true,
    games = [],
  }: {
    items?: ChecklistReport["items"]
    canMark?: boolean
    games?: ChecklistReport["games"]
  } = {}
) {
  const start = host.posted.length
  await act(async () => {
    refetch("checklist.list")
  })
  render(
    <TooltipProvider>
      <ChecklistScreen />
    </TooltipProvider>,
    { reactStrictMode: true }
  )
  expect(host.posted.slice(start).map(({ method }) => method)).toEqual([
    "checklist.list",
  ])
  const report: ChecklistReport = {
    items,
    games,
    taken: "2026-11-18T12:00:00Z",
    counts: countChecklist(items),
    canMark,
    portHistory,
  }
  await host.replyAfterTurn(start, "checklist.list", report)
  await screen.findByText(/^Checked /)
}

function portHistoryRegion() {
  return screen.getByRole("region", { name: /port exhaustion history/i })
}

function eventCount(count: number, days: 7 | 30) {
  return new RegExp(
    `(?<!\\d)${count} (?:events? )?in (?:the )?last ${days} days`,
    "i"
  )
}

function expectNoCheckResults() {
  expect(screen.getByText(noSupportedChecks)).not.toBeNull()
  expect(screen.queryByText(allChecksSatisfied)).toBeNull()
  expect(screen.queryByRole("progressbar")).toBeNull()
  expect(screen.queryByText(/\b\d+ done or fine\b/i)).toBeNull()
  expect(screen.queryByText(/mark items done/i)).toBeNull()
  expect(screen.queryByRole("listitem")).toBeNull()
  expect(screen.queryByRole("checkbox")).toBeNull()
  expect(
    screen.queryByRole("button", { name: /mark|details|^done\b/i })
  ).toBeNull()
  expect(
    screen.queryByRole("img", {
      name: /detected ok|needs change|check yourself|marked done/i,
    })
  ).toBeNull()
}

describe("Checklist TCP port history", () => {
  it("shows dated history without treating it as a check or a success", async () => {
    await renderChecklist(pastEvents)

    expectNoCheckResults()
    const history = portHistoryRegion()
    expect(within(history).getByText(eventCount(2, 7))).not.toBeNull()
    expect(within(history).getByText(eventCount(5, 30))).not.toBeNull()
    const latest = history.querySelector("time")
    expect(latest?.dateTime).toBe(pastEvents.latest)
    expect(latest?.textContent?.trim()).toBeTruthy()
  })

  it("shows an honest empty result when readable history has no events", async () => {
    await renderChecklist(
      { recentCount: 0, monthCount: 0, latest: null },
      { canMark: false }
    )

    expectNoCheckResults()
    const history = portHistoryRegion()
    const text = history.textContent ?? ""
    expect(
      noPortEvents.test(text) ||
        (eventCount(0, 7).test(text) && eventCount(0, 30).test(text))
    ).toBe(true)
    expect(history.textContent).not.toMatch(unavailableHistory)
    expect(history.querySelector("time")).toBeNull()
  })

  it("reports unreadable history without implying there were zero events", async () => {
    await renderChecklist(null)

    expectNoCheckResults()
    const history = portHistoryRegion()
    expect(history.textContent).toMatch(unavailableHistory)
    expect(history.textContent).not.toMatch(noPortEvents)
    expect(history.textContent).not.toMatch(/\d+ (?:events? )?in (?:the )?last/)
    expect(history.querySelector("time")).toBeNull()
  })

  it("counts a satisfied check, but not historical events, when both exist", async () => {
    await renderChecklist(pastEvents, { items: [satisfiedCheck] })

    expect(screen.queryByText(noSupportedChecks)).toBeNull()
    expect(screen.getByText(allChecksSatisfied)).not.toBeNull()
    expect(screen.getByText("1 done or fine")).not.toBeNull()
    expect(
      screen
        .getByRole("progressbar", { name: "Checklist progress" })
        .getAttribute("aria-valuetext")
    ).toBe("1 of 1 done")
    const history = within(portHistoryRegion())
    expect(history.queryByRole("checkbox")).toBeNull()
    expect(history.queryByRole("button")).toBeNull()
  })
})

it("names each game's account and section from the report's games", async () => {
  const gameSetting = {
    id: "valorant.vsync",
    section: "valorant",
    title: "Turn off VSync",
    status: "action",
    detected: "On",
    note: "Set it to Off.",
    done: false,
    optional: false,
    why: "VSync waits for the screen.",
    steps: [],
    sources: [],
    tweak: null,
  } satisfies ChecklistItem
  await renderChecklist(null, {
    items: [gameSetting],
    games: [{ id: "valorant", name: "VALORANT", account: "7c1a90d4-eu" }],
  })

  expect(screen.getByText(/ · VALORANT account 7c1a90d4-eu$/)).not.toBeNull()
  expect(screen.getByRole("heading", { name: "VALORANT" })).not.toBeNull()
})

it("keeps progress but does not announce success after marking the last detected action", async () => {
  const user = userEvent.setup()
  await renderChecklist(pastEvents, { items: [halfDuplexCheck] })
  expect(screen.getByText("1 to change · 0 done or fine")).not.toBeNull()

  await user.click(
    screen.getByRole("button", { name: `Details for ${halfDuplexCheck.title}` })
  )
  const details = await screen.findByRole("dialog", {
    name: halfDuplexCheck.title,
  })
  const save = host.posted.length
  await user.click(
    within(details).getByRole("checkbox", { name: "I've done this" })
  )
  expect(host.posted[save]?.params).toEqual({
    id: halfDuplexCheck.id,
    done: true,
  })
  await act(async () => {
    await host.replyAfterTurn(save, "checklist.setDone", undefined)
  })
  expect(
    within(details).getByText(
      "Marked done, but the check still found the value below."
    )
  ).not.toBeNull()

  await user.keyboard("{Escape}")
  const progress = await screen.findByRole("progressbar", {
    name: "Checklist progress",
  })
  expect(progress.getAttribute("aria-valuetext")).toBe("1 of 1 done")
  expect(
    screen.getByText("1 marked done but still detected · 0 done or fine")
  ).not.toBeNull()
  expect(screen.queryByText(allChecksSatisfied)).toBeNull()
})
