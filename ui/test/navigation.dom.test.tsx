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
import { act, cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"

import { installDomHost } from "./dom-harness"

const host = installDomHost()
const { App } = await import("@/App")
const { refetch } = await import("@/lib/rpc")

function findRequest(method: string, from = 0) {
  const index = host.posted.findIndex(
    (entry, i) => i >= from && entry.method === method
  )
  if (index < 0) throw new Error(`No ${method} request from ${from}.`)
  return index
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
  window.location.hash = ""
})

afterAll(async () => {
  await host.dispose()
})

it("falls back to Overview for a retired hash and still navigates to Optimize", async () => {
  window.location.hash = "#/lab"
  render(<App />)

  const nav = within(screen.getByRole("navigation", { name: "Main" }))
  expect(nav.queryByRole("link", { name: "Lab" })).toBeNull()
  expect(
    nav.getByRole("link", { name: "Overview" }).getAttribute("aria-current")
  ).toBe("page")
  expect(
    within(screen.getByRole("main")).getByRole("heading", {
      level: 1,
      name: "Overview",
    })
  ).not.toBeNull()

  await userEvent.setup().click(nav.getByRole("link", { name: "Optimize" }))

  expect(
    await within(screen.getByRole("main")).findByRole("heading", {
      level: 1,
      name: "Optimize",
    })
  ).not.toBeNull()
})

it("keeps an old Game session bookmark honest without advertising it in navigation", async () => {
  window.location.hash = "#/game-session"
  const start = host.posted.length
  await act(async () => {
    refetch("games.list")
  })
  render(<App />)
  await host.replyAfterTurn(findRequest("games.list", start), "games.list", [])

  const nav = within(screen.getByRole("navigation", { name: "Main" }))
  const main = within(screen.getByRole("main"))
  expect(nav.queryByRole("link", { name: "Game session" })).toBeNull()
  expect(
    main.getByRole("heading", { level: 1, name: "Game session" })
  ).not.toBeNull()
  expect(
    await main.findByText("Game sessions come in a later version of Zeroframe.")
  ).not.toBeNull()
  expect(main.queryByText(/actions run when a game starts/i)).toBeNull()
  expect(main.queryByRole("switch")).toBeNull()

  await userEvent.setup().click(nav.getByRole("link", { name: "Optimize" }))
  expect(
    await main.findByRole("heading", { level: 1, name: "Optimize" })
  ).not.toBeNull()
})
