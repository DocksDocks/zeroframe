// @vitest-environment happy-dom

import { afterAll, expect, it } from "@effect/vitest"
import { cleanup, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"

import type { ScanFinding, TweakSummary } from "@/bridge"
import { TooltipProvider } from "@/components/ui/tooltip"
import { installDomHost } from "./dom-harness"

const host = installDomHost()
const { OverviewScreen } = await import("@/screens/overview")

afterAll(async () => {
  cleanup()
  await host.dispose()
})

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

function request(method: string, start = 0, profile?: string) {
  const index = host.posted.findIndex(
    (item, i) =>
      i >= start &&
      item.method === method &&
      (profile === undefined ||
        JSON.stringify(item.params) === JSON.stringify({ profile }))
  )
  if (index < 0) throw new Error(`Expected ${method} ${profile ?? ""}`)
  return index
}

it("keeps scan and tweak results scoped to the checks that completed and lets both recover", async () => {
  render(
    <TooltipProvider>
      <OverviewScreen />
    </TooltipProvider>
  )
  const user = userEvent.setup()

  await host.replyAfterTurn(request("scan.run"), "scan.run", {
    findings: [placeboFinding],
    skipped: ["Display: needs admin"],
  })
  expect(await screen.findByText("Partial scan")).not.toBeNull()
  expect(screen.getByText(/1 check needs admin/)).not.toBeNull()
  expect(screen.getByText(/1 setting does nothing/)).not.toBeNull()
  expect(screen.getByText("Example setting")).not.toBeNull()
  expect(screen.queryByText("Clean")).toBeNull()
  expect(screen.queryByText("No harmful tweaks found")).toBeNull()

  await host.rejectAfterTurn(request("tweaks.list", 0, "competitive"), {
    code: "readFailed",
    message: "Competitive read failed.",
  })
  await host.replyAfterTurn(
    request("tweaks.list", 0, "debloat"),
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
    request("tweaks.list", start, "competitive"),
    "tweaks.list",
    [sample]
  )
  await host.rejectAfterTurn(request("tweaks.list", start, "debloat"), {
    code: "readFailed",
    message: "Debloat read failed.",
  })
  expect(await screen.findByText("Couldn't read Debloat.")).not.toBeNull()
  expect(
    screen.getByText("Competitive only: 1 applied · 0 safe left")
  ).not.toBeNull()
  expect(screen.queryByText("Debloat only: 1 applied · 0 safe left")).toBeNull()

  start = host.posted.length
  await user.click(screen.getByRole("button", { name: "Retry tweak counts" }))
  await host.replyAfterTurn(
    request("tweaks.list", start, "competitive"),
    "tweaks.list",
    [sample]
  )
  await host.replyAfterTurn(
    request("tweaks.list", start, "debloat"),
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
  await host.replyAfterTurn(request("scan.run", start), "scan.run", {
    findings: [],
    skipped: [],
  })
  expect(await screen.findByText("Clean")).not.toBeNull()
  expect(screen.getByText("No harmful tweaks found")).not.toBeNull()

  start = host.posted.length
  await user.click(screen.getByRole("button", { name: "Scan again" }))
  await host.rejectAfterTurn(request("scan.run", start), {
    code: "readFailed",
    message: "Scan read failed.",
  })
  expect(await screen.findByText("Previous scan")).not.toBeNull()
  expect(screen.queryByText("Clean")).toBeNull()
  expect(screen.queryByText("No harmful tweaks found")).toBeNull()

  start = host.posted.length
  await user.click(screen.getByRole("button", { name: "Scan again" }))
  await host.replyAfterTurn(request("scan.run", start), "scan.run", {
    findings: [
      { ...placeboFinding, title: "Problem setting", severity: "harmful" },
    ],
    skipped: ["Display: device unavailable"],
  })
  expect(await screen.findByText("Partial scan")).not.toBeNull()
  expect(screen.getByText(/1 issue.*1 check skipped/)).not.toBeNull()
  expect(screen.getByText("Problem setting")).not.toBeNull()
})
