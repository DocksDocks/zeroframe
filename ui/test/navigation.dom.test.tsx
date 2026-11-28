// @vitest-environment happy-dom

import { afterEach, expect, it } from "@effect/vitest"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"

import { App } from "@/App"

afterEach(() => {
  cleanup()
  window.location.hash = ""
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
  render(<App />)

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
