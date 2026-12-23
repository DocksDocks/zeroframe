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
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type {
  AppEntry,
  HistoryBatch,
  PackagePreview,
  PlanItem,
  PlanPreview,
  ScanFinding,
  TweakSummary,
} from "@/bridge/types"
import { InstallList } from "@/components/install-list"
import { LoadingState } from "@/components/page"
import { TooltipProvider } from "@/components/ui/tooltip"
import { installDomHost } from "./dom-harness"
import { systemInfo as elevatedSystem } from "./test-fixtures"

// Install the fake host before importing bridge consumers so the bridge binds to it.
const host = installDomHost()
const { AppsScreen } = await import("@/screens/apps")
const { HistoryScreen } = await import("@/screens/history")
const { OverviewScreen } = await import("@/screens/overview")
const { ReviewScreen } = await import("@/screens/review")
const { addPending, clearPending } = await import("@/lib/pending")
const { refetch } = await import("@/lib/rpc")

function findRequest(
  method: string,
  from = 0,
  match?: (params: unknown) => boolean
) {
  const index = host.posted.findIndex(
    (entry, i) =>
      i >= from && entry.method === method && (!match || match(entry.params))
  )
  if (index < 0) throw new Error(`No ${method} request from ${from}.`)
  return index
}

function maybeReplySystemInfo(from: number) {
  const index = host.posted.findIndex(
    (entry, i) => i >= from && entry.method === "system.getInfo"
  )
  if (index < 0) return Promise.resolve()
  return host.replyAfterTurn(index, "system.getInfo", elevatedSystem)
}

beforeAll(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
  await host.replyAfterTurn(findRequest("changes.status"), "changes.status", {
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

describe("LoadingState", () => {
  it("exposes a status region with the custom label and hides the decorative spinner", () => {
    render(<LoadingState label="Building the plan" />)

    const status = screen.getByRole("status")
    expect(screen.getAllByRole("status")).toHaveLength(1)
    expect(status.textContent).toBe("Building the plan")
    expect(screen.queryByRole("status", { name: "Loading" })).toBeNull()
    const spinner = status.querySelector('[data-slot="spinner"]')
    expect(spinner).not.toBeNull()
    expect(spinner?.getAttribute("aria-hidden")).toBe("true")
  })
})

describe("InstallList", () => {
  const basePackage: PackagePreview = {
    name: "Intel Wi-Fi 6E",
    publisher: "Intel",
    source: "Windows Update",
    current: "22.100.0",
    target: "23.40.0",
    expected: "23.40.0",
    download: "12 MB",
    licence: "Installing accepts the vendor licence.",
    restart: false,
    mayRestart: true,
    staysOnUndo: true,
    undoNote: "Undo keeps the newer driver.",
    disruption: "Wi-Fi drops briefly",
    closeFirst: ["VALORANT"],
    recheck: ["Power management"],
  }

  it("renders a single package with its publisher, shared source, and notices", () => {
    const { container } = render(<InstallList packages={[basePackage]} />)

    expect(container.textContent).toContain(
      "Applying installs this driver from Windows Update. Installing accepts the vendor licence."
    )
    expect(container.textContent).toContain(
      "Intel Wi-Fi 6E (Intel) · 22.100.0→23.40.0, expected 23.40.0, 12 MB"
    )
    expect(container.textContent).not.toContain("from Windows Update from")
    expect(container.textContent).toContain(
      "May need a restart. Wi-Fi drops briefly. Undo keeps the newer driver."
    )
    expect(container.textContent).toContain(
      "Close VALORANT before applying: installing a driver restarts the device."
    )
    expect(container.textContent).toContain(
      "Then checks “Power management” again: a new driver can reset it."
    )
  })

  it("renders multiple packages with per-row sources and omits empty publisher parentheses", () => {
    const packages: readonly PackagePreview[] = [
      basePackage,
      {
        ...basePackage,
        name: "Realtek PCIe GbE",
        publisher: "",
        source: "Microsoft Update Catalog",
        current: "10.56",
        target: "10.68",
        expected: "10.68",
        download: "4 MB",
        restart: true,
        mayRestart: false,
        disruption: null,
        closeFirst: ["VALORANT", "Discord"],
        recheck: ["Power management", "Interrupt moderation"],
      },
      {
        ...basePackage,
        name: "Chipset INF",
        publisher: "   ",
        source: "Windows Update",
        current: "10.1",
        target: "10.2",
        expected: "10.2",
        download: "2 MB",
        restart: false,
        mayRestart: false,
        disruption: null,
        closeFirst: [],
        recheck: [],
      },
    ]

    const { container } = render(<InstallList packages={packages} />)

    expect(container.textContent).toContain(
      "Applying installs these drivers. Installing accepts the vendor licence."
    )
    expect(container.textContent).toContain(
      "Intel Wi-Fi 6E (Intel) · 22.100.0→23.40.0, expected 23.40.0, 12 MB from Windows Update"
    )
    expect(container.textContent).toContain(
      "Realtek PCIe GbE · 10.56→10.68, expected 10.68, 4 MB from Microsoft Update Catalog"
    )
    expect(container.textContent).toContain(
      "Chipset INF · 10.1→10.2, expected 10.2, 2 MB from Windows Update"
    )
    expect(container.textContent).not.toContain("()")
    expect(container.textContent).not.toContain("(   )")
    expect(container.textContent).toContain(
      "Needs a restart. Undo keeps the newer driver."
    )
    expect(container.textContent).toContain(
      "Close VALORANT and Discord before applying: installing a driver restarts the device."
    )
    expect(container.textContent).toContain(
      "Then checks “Power management” and “Interrupt moderation” again: a new driver can reset them."
    )
  })
})

describe("AppsScreen", () => {
  const debloatApp: AppEntry = {
    tweakId: "apps.sample-bloat",
    title: "Sample Bloat",
    description: "Optional vendor utility",
    packages: ["Vendor.SampleBloat"],
    tier: "safe",
    state: "notApplied",
    guarded: false,
    reason: null,
    selected: true,
    rating: null,
    package: false,
  }

  const packageApp: AppEntry = {
    tweakId: "pkg.sample-utility",
    title: "Extra Package",
    description: "Installed Store package",
    packages: ["Vendor.ExtraPackage"],
    tier: "moderate",
    state: "notApplied",
    guarded: false,
    reason: null,
    selected: true,
    rating: "optional",
    package: true,
  }

  const protectedApp: AppEntry = {
    tweakId: null,
    title: "Microsoft Store",
    description: "Required for Store apps",
    packages: ["Microsoft.WindowsStore"],
    tier: null,
    state: null,
    guarded: true,
    reason: "Zeroframe keeps this app.",
    selected: false,
    rating: null,
    package: false,
  }

  it("shows an error description when apps.list fails with no cached data", async () => {
    const start = host.posted.length
    render(
      <TooltipProvider>
        <AppsScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    expect(screen.getByText("Reading installed packages")).not.toBeNull()
    await act(async () => {
      await maybeReplySystemInfo(start)
      await host.rejectAfterTurn(findRequest("apps.list", start), {
        code: "storage",
        message: "Installed packages could not be enumerated.",
      })
    })

    expect(
      await screen.findByText("Couldn't read installed packages")
    ).not.toBeNull()
    expect(screen.queryByText("Reading installed packages")).toBeNull()
    expect(screen.getByRole("alert").textContent).toContain(
      "Installed packages could not be enumerated."
    )
  })

  it("shows an error notice when debloat tweaks fail to load instead of silently disabling Review", async () => {
    const start = host.posted.length
    await act(async () => {
      refetch("apps.list")
      refetch("tweaks.list")
    })
    render(
      <TooltipProvider>
        <AppsScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    await act(async () => {
      await maybeReplySystemInfo(start)
      await host.replyAfterTurn(findRequest("apps.list", start), "apps.list", [
        debloatApp,
      ])
      await host.rejectAfterTurn(findRequest("tweaks.list", start), {
        code: "storage",
        message: "Debloat catalog failed to load.",
      })
    })

    expect(
      await screen.findByText("Debloat catalog failed to load.")
    ).not.toBeNull()
    expect(
      screen.getByRole<HTMLButtonElement>("button", { name: "Review 1 change" })
        .disabled
    ).toBe(true)
  })

  it("shows an error notice when a selected package's tweaks.get fails instead of silently disabling Review", async () => {
    const start = host.posted.length
    await act(async () => {
      refetch("apps.list")
      refetch("tweaks.list")
    })
    render(
      <TooltipProvider>
        <AppsScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    await act(async () => {
      await maybeReplySystemInfo(start)
      await host.replyAfterTurn(
        findRequest("tweaks.list", start),
        "tweaks.list",
        []
      )
      await host.replyAfterTurn(findRequest("apps.list", start), "apps.list", [
        packageApp,
      ])
    })
    const detailsReq = await waitFor(() =>
      findRequest(
        "tweaks.get",
        start,
        (params) =>
          JSON.stringify(params) === JSON.stringify({ id: packageApp.tweakId })
      )
    )
    await act(async () => {
      await host.rejectAfterTurn(detailsReq, {
        code: "storage",
        message: "Package details could not be read.",
      })
    })

    expect(
      await screen.findByText("Package details could not be read.")
    ).not.toBeNull()
    expect(
      screen.getByRole<HTMLButtonElement>("button", { name: "Review 1 change" })
        .disabled
    ).toBe(true)
  })

  it("shows Empty with Clear search and restores focus to the search input", async () => {
    const user = userEvent.setup()
    const start = host.posted.length
    await act(async () => {
      refetch("apps.list")
    })
    render(
      <TooltipProvider>
        <AppsScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    await act(async () => {
      await maybeReplySystemInfo(start)
      await host.replyAfterTurn(findRequest("apps.list", start), "apps.list", [
        debloatApp,
        protectedApp,
      ])
    })
    expect(await screen.findByText(debloatApp.title)).not.toBeNull()

    const search = screen.getByRole<HTMLInputElement>("searchbox", {
      name: "Search apps",
    })
    await user.type(search, "nonexistent-app")

    expect(screen.getByText("No apps match")).not.toBeNull()
    const clearButton = screen.getByRole("button", { name: "Clear search" })
    await user.click(clearButton)

    expect(search.value).toBe("")
    expect(document.activeElement).toBe(search)
    expect(screen.getByText(debloatApp.title)).not.toBeNull()
    expect(screen.queryByText("No apps match")).toBeNull()
  })
})

describe("HistoryScreen", () => {
  const batch: HistoryBatch = {
    id: "20261101-120000-e101",
    appliedAt: "2026-11-01T12:00:00Z",
    restorePoint: false,
    status: "applied",
    changes: 1,
    inEffect: 1,
    undoFailed: 0,
    readable: true,
    lastEntry: 0,
    backupFolder: null,
    tweaks: [
      {
        id: "sample.tweak",
        title: "Sample saved tweak",
        changes: 1,
        inEffect: 1,
        undoFailed: 0,
        staysOnUndo: false,
        kept: 0,
        undoWith: [],
      },
    ],
  }

  it("keeps showing an error notice when refetch fails even with cached history data", async () => {
    const start = host.posted.length
    render(
      <TooltipProvider>
        <HistoryScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    await act(async () => {
      await maybeReplySystemInfo(start)
      await host.replyAfterTurn(
        findRequest("history.list", start),
        "history.list",
        [batch]
      )
    })
    expect(await screen.findByText("Sample saved tweak")).not.toBeNull()
    expect(screen.queryByRole("alert")).toBeNull()

    const reloadStart = host.posted.length
    await act(async () => {
      refetch("history.list")
    })
    await act(async () => {
      await host.rejectAfterTurn(findRequest("history.list", reloadStart), {
        code: "storage",
        message: "Journal file is locked.",
      })
    })

    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toContain(
      "Couldn't read the history. Journal file is locked."
    )
    expect(screen.getByText("Sample saved tweak")).not.toBeNull()
  })
})

describe("ReviewScreen DiffRow", () => {
  const pendingTweak: TweakSummary = {
    id: "review.diff-error",
    category: "system",
    title: "Broken detail tweak",
    description: "Example tweak whose details read fails",
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    scope: "machine",
    requiresReboot: false,
    state: "notApplied",
    stateReason: null,
    profiles: ["competitive"],
    leftOut: false,
  }

  const planItem: PlanItem = {
    id: pendingTweak.id,
    title: pendingTweak.title,
    category: pendingTweak.category,
    requiresReboot: false,
    package: null,
  }

  const preview: PlanPreview = {
    items: [planItem],
    rebootRequired: false,
    addedDependencies: [],
    warnings: [],
    memoryIntegrityBlockers: [],
  }

  it("displays the tweaks.get error instead of staying stuck on Reading current values", async () => {
    addPending([pendingTweak])
    const start = host.posted.length
    render(
      <TooltipProvider>
        <ReviewScreen />
      </TooltipProvider>,
      { reactStrictMode: true }
    )

    const planRequests = host.posted
      .map((entry, index) => ({ entry, index }))
      .filter(
        ({ entry, index }) => index >= start && entry.method === "plan.preview"
      )
    expect(planRequests.length).toBeGreaterThan(0)
    await act(async () => {
      await maybeReplySystemInfo(start)
      for (const { index } of planRequests) {
        await host.replyAfterTurn(index, "plan.preview", preview)
      }
    })

    const sectionList = await screen.findByRole("list", { name: "System" })
    const row = within(sectionList).getByRole("listitem")
    expect(within(row).getByText("Reading current values")).not.toBeNull()

    const detailsReq = await waitFor(() =>
      findRequest(
        "tweaks.get",
        start,
        (params) =>
          JSON.stringify(params) === JSON.stringify({ id: pendingTweak.id })
      )
    )
    await act(async () => {
      await host.rejectAfterTurn(detailsReq, {
        code: "storage",
        message: "Registry key denied.",
      })
    })

    expect(
      await within(row).findByText(
        "Couldn't read current values. Registry key denied."
      )
    ).not.toBeNull()
    expect(within(row).queryByText("Reading current values")).toBeNull()
  })
})

describe("OverviewScreen", () => {
  const placeboFinding = {
    id: "placebo",
    title: "Example setting",
    severity: "placebo",
    current: "on",
    recommended: "off",
    explanation: "This setting does nothing.",
    instructions: null,
    sources: [],
    fixable: false,
    fixRequiresReboot: false,
    fixDescription: null,
  } satisfies ScanFinding

  const sample = {
    id: "both-profiles",
    title: "Example tweak",
    category: "Example",
    description: "Available in both profiles.",
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    scope: "machine",
    requiresReboot: false,
    state: "applied",
    stateReason: null,
    profiles: ["competitive", "debloat"],
    leftOut: false,
  } satisfies TweakSummary

  function overviewRequest(method: string, start: number, profile?: string) {
    return findRequest(
      method,
      start,
      profile === undefined
        ? undefined
        : (params) => JSON.stringify(params) === JSON.stringify({ profile })
    )
  }

  it("keeps scan and tweak results scoped to the checks that completed and lets both recover", async () => {
    const initialStart = host.posted.length
    await act(async () => {
      refetch("scan.run")
      refetch("tweaks.list")
    })
    render(
      <TooltipProvider>
        <OverviewScreen />
      </TooltipProvider>
    )
    const user = userEvent.setup()

    await host.replyAfterTurn(
      overviewRequest("scan.run", initialStart),
      "scan.run",
      {
        findings: [placeboFinding],
        skipped: ["Display: needs admin"],
      }
    )
    expect(await screen.findByText("Partial scan")).not.toBeNull()
    expect(screen.getByText(/1 check needs admin/)).not.toBeNull()
    expect(screen.getByText(/1 setting does nothing/)).not.toBeNull()
    expect(screen.getByText("Example setting")).not.toBeNull()
    expect(screen.queryByText("Clean")).toBeNull()
    expect(screen.queryByText("No harmful tweaks found")).toBeNull()

    await host.rejectAfterTurn(
      overviewRequest("tweaks.list", initialStart, "competitive"),
      {
        code: "readFailed",
        message: "Competitive read failed.",
      }
    )
    await host.replyAfterTurn(
      overviewRequest("tweaks.list", initialStart, "debloat"),
      "tweaks.list",
      [sample]
    )
    expect(await screen.findByText("Couldn't read Competitive.")).not.toBeNull()
    expect(
      screen.getByText("Debloat only: 1 applied · 0 safe left")
    ).not.toBeNull()

    let start = host.posted.length
    await user.click(screen.getByRole("button", { name: "Retry tweak counts" }))
    await host.replyAfterTurn(
      overviewRequest("tweaks.list", start, "competitive"),
      "tweaks.list",
      [sample]
    )
    await host.rejectAfterTurn(
      overviewRequest("tweaks.list", start, "debloat"),
      {
        code: "readFailed",
        message: "Debloat read failed.",
      }
    )
    expect(await screen.findByText("Couldn't read Debloat.")).not.toBeNull()
    expect(
      screen.getByText("Competitive only: 1 applied · 0 safe left")
    ).not.toBeNull()
    expect(
      screen.queryByText("Debloat only: 1 applied · 0 safe left")
    ).toBeNull()

    start = host.posted.length
    await user.click(screen.getByRole("button", { name: "Retry tweak counts" }))
    await host.replyAfterTurn(
      overviewRequest("tweaks.list", start, "competitive"),
      "tweaks.list",
      [sample]
    )
    await host.replyAfterTurn(
      overviewRequest("tweaks.list", start, "debloat"),
      "tweaks.list",
      [sample]
    )
    expect(await screen.findByText("0 safe left")).not.toBeNull()
    expect(screen.getByText(/^1$/)).not.toBeNull()
    expect(
      screen.queryByRole("button", { name: "Retry tweak counts" })
    ).toBeNull()

    start = host.posted.length
    await user.click(screen.getByRole("button", { name: "Scan again" }))
    await host.replyAfterTurn(overviewRequest("scan.run", start), "scan.run", {
      findings: [],
      skipped: [],
    })
    expect(await screen.findByText("Clean")).not.toBeNull()
    expect(screen.getByText("No harmful tweaks found")).not.toBeNull()

    start = host.posted.length
    await user.click(screen.getByRole("button", { name: "Scan again" }))
    await host.rejectAfterTurn(overviewRequest("scan.run", start), {
      code: "readFailed",
      message: "Scan read failed.",
    })
    expect(await screen.findByText("Previous scan")).not.toBeNull()
    expect(screen.queryByText("Clean")).toBeNull()
    expect(screen.queryByText("No harmful tweaks found")).toBeNull()

    start = host.posted.length
    await user.click(screen.getByRole("button", { name: "Scan again" }))
    await host.replyAfterTurn(overviewRequest("scan.run", start), "scan.run", {
      findings: [
        { ...placeboFinding, title: "Problem setting", severity: "harmful" },
      ],
      skipped: ["Display: device unavailable"],
    })
    expect(await screen.findByText("Partial scan")).not.toBeNull()
    expect(screen.getByText(/1 issue.*1 check skipped/)).not.toBeNull()
    expect(screen.getByText("Problem setting")).not.toBeNull()
  })
})
