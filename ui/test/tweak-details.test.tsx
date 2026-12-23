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
import type { TweakDetails } from "@/bridge/types"
import { installDomHost } from "./dom-harness"
import { makeTweak } from "./test-fixtures"

const host = installDomHost()

const detailsFixtures: Record<string, TweakDetails> = {
  "ads.consumer-features": makeTweak("ads.consumer-features", {
    title: "Consumer features policy",
    category: "ads",
    state: "notApplicable",
    stateReason: "Requires Enterprise or Education",
    profiles: ["debloat"],
    sources: [
      {
        label: "Microsoft: Experience policy CSP",
        url: "https://example.com/experience-policy",
      },
    ],
  }),
  "ads.consumer-features-user": makeTweak("ads.consumer-features-user", {
    title: "Consumer features for this account",
    category: "ads",
    scope: "user",
    state: "notApplied",
    profiles: ["debloat"],
  }),
}

function fixture(id: string): TweakDetails {
  const tweak = detailsFixtures[id]
  if (!tweak) throw new Error(`Missing fictional tweak fixture: ${id}`)
  return tweak
}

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

describe("shared tweak details dialog", () => {
  it("opens with Enter and Space, traps focus, recovers delayed reads and restores each invoking trigger", async () => {
    // The bridge chooses its host on import. Never reset modules after importing React or RTL.
    const { TweakDetailsButton, TweakDetailsDialog } =
      await import("@/components/tweak-details")
    const { refetch } = await import("@/lib/rpc")
    const first = fixture("ads.consumer-features")
    const second = fixture("ads.consumer-features-user")
    const user = userEvent.setup()
    const { container } = render(
      <>
        <TweakDetailsButton id={first.id} title={first.title} />
        <TweakDetailsButton id={second.id} title={second.title} />
        <TweakDetailsDialog />
      </>,
      { reactStrictMode: true }
    )
    const firstTrigger = screen.getByRole("button", {
      name: `Details for ${first.title}`,
    })
    const secondTrigger = screen.getByRole("button", {
      name: `Details for ${second.title}`,
    })

    await user.tab()
    expect(document.activeElement).toBe(firstTrigger)
    await user.keyboard("{Enter}")

    const loading = await screen.findByRole("dialog", {
      name: "Loading details",
    })
    expect(container.contains(loading)).toBe(false)
    await waitFor(() => expect(document.activeElement).toBe(loading))
    expect(host.posted[0]).toMatchObject({
      method: "tweaks.get",
      params: { id: first.id },
    })

    // Start the real async query before a native-timer host reply, not after the update settled.
    const [firstDialog] = await Promise.all([
      screen.findByRole("dialog", { name: first.title }),
      host.replyAfterTurn(0, "tweaks.get", first),
    ])
    expect(firstDialog).toBe(loading)
    expect(
      within(firstDialog).getByText("Requires Enterprise or Education")
    ).not.toBeNull()
    expect(document.activeElement).toBe(firstDialog)
    const firstClose = within(firstDialog).getByRole("button", {
      name: "Close",
    })
    const source = within(firstDialog).getByRole("link", {
      name: "Microsoft: Experience policy CSP (opens in browser)",
    })

    await user.tab()
    expect(document.activeElement).toBe(source)
    await user.tab()
    expect(document.activeElement).toBe(firstClose)
    await user.tab()
    expect(document.activeElement).toBe(source)
    await user.tab({ shift: true })
    expect(document.activeElement).toBe(firstClose)
    await user.tab({ shift: true })
    expect(document.activeElement).toBe(source)

    await user.keyboard("{Escape}")
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull()
      expect(document.activeElement).toBe(firstTrigger)
    })

    await user.tab()
    expect(document.activeElement).toBe(secondTrigger)
    await user.keyboard("[Space]")

    const secondLoading = await screen.findByRole("dialog", {
      name: "Loading details",
    })
    await waitFor(() => expect(document.activeElement).toBe(secondLoading))
    expect(
      within(secondLoading).queryByRole("heading", { name: first.title })
    ).toBeNull()
    expect(host.posted[1]).toMatchObject({
      method: "tweaks.get",
      params: { id: second.id },
    })

    const failure = "The fictional details are temporarily unavailable."
    const [unavailable] = await Promise.all([
      screen.findByRole("dialog", { name: "Details unavailable" }),
      host.rejectAfterTurn(1, { code: "storage", message: failure }),
    ])
    expect(within(unavailable).getByRole("alert").textContent).toContain(
      failure
    )
    expect(
      within(unavailable).queryByRole("heading", { name: first.title })
    ).toBeNull()

    await act(async () => {
      refetch("tweaks.get")
    })
    expect(
      host.posted.slice(2).map(({ method, params }) => ({ method, params }))
    ).toEqual([
      { method: "tweaks.get", params: { id: first.id } },
      { method: "tweaks.get", params: { id: second.id } },
    ])
    await act(async () => {
      await host.replyAfterTurn(2, "tweaks.get", first)
    })
    const [recovered] = await Promise.all([
      screen.findByRole("dialog", { name: second.title }),
      host.replyAfterTurn(3, "tweaks.get", second),
    ])
    expect(within(recovered).queryByRole("alert")).toBeNull()
    expect(
      within(recovered).queryByRole("heading", { name: first.title })
    ).toBeNull()
    expect(
      within(recovered).getByRole("heading", { name: second.title })
    ).not.toBeNull()
    expect(document.activeElement).toBe(recovered)

    const secondClose = within(recovered).getByRole("button", { name: "Close" })
    await user.tab({ shift: true })
    expect(document.activeElement).toBe(secondClose)
    await user.keyboard("{Enter}")
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull()
      expect(document.activeElement).toBe(secondTrigger)
    })
    expect(host.posted).toHaveLength(4)
  })
})
