import { useSyncExternalStore } from "react"

export const routes = [
  "overview",
  "optimize",
  "review",
  "apps",
  "game-session",
  "checklist",
  "history",
] as const

export type Route = (typeof routes)[number]

function current(): Route {
  const hash = window.location.hash.replace(/^#\/?/, "")
  return (routes as readonly string[]).includes(hash)
    ? (hash as Route)
    : "overview"
}

function subscribe(listener: () => void) {
  window.addEventListener("hashchange", listener)
  return () => window.removeEventListener("hashchange", listener)
}

/** Hash routing keeps deep links working under the WebView2 virtual host. */
export function useRoute(): Route {
  return useSyncExternalStore(subscribe, current)
}

export function navigate(route: Route) {
  window.location.hash = `/${route}`
}

export function href(route: Route) {
  return `#/${route}`
}
