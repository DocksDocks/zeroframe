// @vitest-environment happy-dom

import { afterEach, expect, it } from "@effect/vitest"
import { cleanup, render, screen } from "@testing-library/react"
import { Spinner } from "@/components/ui/spinner"

afterEach(cleanup)

it("provides rotating and reduced-motion shapes under one busy status", () => {
  render(<Spinner aria-label="Scanning Windows" />)

  const status = screen.getByRole("status", { name: "Scanning Windows" })
  expect(screen.getAllByRole("status")).toHaveLength(1)
  expect(status.querySelector(".spinner-arc")).not.toBeNull()
  expect(status.querySelector(".spinner-still")).not.toBeNull()
})

it("can be decorative inside an already labelled control", () => {
  const { container } = render(<Spinner aria-hidden data-icon="inline-start" />)

  expect(screen.queryByRole("status")).toBeNull()
  expect(
    container.querySelector('[data-slot="spinner"][data-icon="inline-start"]')
  ).not.toBeNull()
})
