import * as React from "react"

import { bridge } from "@/bridge"
import { AppSidebar } from "@/components/app-sidebar"
import { LoadingState } from "@/components/page"
import { PreviewBanner } from "@/components/preview-banner"
import { TweakDetailsDialog } from "@/components/tweak-details"
import { TooltipProvider } from "@/components/ui/tooltip"
import { useRoute, type Route } from "@/lib/router"
import { GameSessionScreen } from "@/screens/game-session"
import { OptimizeScreen } from "@/screens/optimize"
import { OverviewScreen } from "@/screens/overview"

const AppsScreen = React.lazy(() =>
  import("@/screens/apps").then((m) => ({ default: m.AppsScreen }))
)
const ChecklistScreen = React.lazy(() =>
  import("@/screens/checklist").then((m) => ({ default: m.ChecklistScreen }))
)
const HistoryScreen = React.lazy(() =>
  import("@/screens/history").then((m) => ({ default: m.HistoryScreen }))
)
const ReviewScreen = React.lazy(() =>
  import("@/screens/review").then((m) => ({ default: m.ReviewScreen }))
)

const screens: Record<Route, React.ComponentType> = {
  overview: OverviewScreen,
  optimize: OptimizeScreen,
  review: ReviewScreen,
  apps: AppsScreen,
  "game-session": GameSessionScreen,
  checklist: ChecklistScreen,
  history: HistoryScreen,
}

function skipToContent() {
  document.querySelector<HTMLElement>("#main h1")?.focus()
}

export function App() {
  const route = useRoute()
  const Screen = screens[route]

  return (
    <TooltipProvider>
      <button
        type="button"
        onClick={skipToContent}
        className="sr-only z-50 rounded-md bg-popover px-3 py-2 text-sm shadow-popover focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      >
        Skip to content
      </button>
      <div className="flex min-h-svh">
        <AppSidebar route={route} />
        <div className="flex min-w-0 flex-1 flex-col">
          {bridge.kind === "mock" && <PreviewBanner />}
          <main id="main" className="min-w-0 flex-1">
            <React.Suspense
              fallback={
                <div className="mx-auto w-full max-w-[880px] px-6 pt-8 md:px-10">
                  <LoadingState />
                </div>
              }
            >
              <Screen key={route} />
            </React.Suspense>
          </main>
        </div>
      </div>
      <TweakDetailsDialog />
    </TooltipProvider>
  )
}

export default App
