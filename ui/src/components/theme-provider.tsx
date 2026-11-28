import * as React from "react"

type ResolvedTheme = "dark" | "light"

const COLOR_SCHEME_QUERY = "(prefers-color-scheme: dark)"

const ThemeProviderContext = React.createContext<ResolvedTheme | undefined>(
  undefined
)

function getSystemTheme(): ResolvedTheme {
  return window.matchMedia(COLOR_SCHEME_QUERY).matches ? "dark" : "light"
}

function subscribe(listener: () => void) {
  const mediaQuery = window.matchMedia(COLOR_SCHEME_QUERY)
  mediaQuery.addEventListener("change", listener)
  return () => mediaQuery.removeEventListener("change", listener)
}

/** A class with a rule in index.css rather than an injected <style>, which the Content Security Policy blocks. */
function disableTransitionsTemporarily() {
  const root = document.documentElement
  root.classList.add("theme-switching")

  return () => {
    window.getComputedStyle(document.body)
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        root.classList.remove("theme-switching")
      })
    })
  }
}

/** Follows Windows light/dark through prefers-color-scheme; the app has no theme setting. */
export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const theme = React.useSyncExternalStore(subscribe, getSystemTheme)

  React.useLayoutEffect(() => {
    const root = document.documentElement
    const restoreTransitions = disableTransitionsTemporarily()
    root.classList.remove("light", "dark")
    root.classList.add(theme)
    restoreTransitions()
  }, [theme])

  return (
    <ThemeProviderContext.Provider value={theme}>
      {children}
    </ThemeProviderContext.Provider>
  )
}

export const useTheme = () => {
  const context = React.useContext(ThemeProviderContext)

  if (context === undefined) {
    throw new Error("useTheme must be used within a ThemeProvider")
  }

  return context
}
