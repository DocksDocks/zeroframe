import { bridge } from "@/bridge"
import { AppSidebar } from "@/components/app-sidebar"
import { PreviewBanner } from "@/components/preview-banner"
import { TweakDetailsDialog } from "@/components/tweak-details"
import { TooltipProvider } from "@/components/ui/tooltip"
import { useRoute, type Route } from "@/lib/router"
import { AppsScreen } from "@/screens/apps"
import { ChecklistScreen } from "@/screens/checklist"
import { GameSessionScreen } from "@/screens/game-session"
import { HistoryScreen } from "@/screens/history"
import { OptimizeScreen } from "@/screens/optimize"
import { OverviewScreen } from "@/screens/overview"
import { ReviewScreen } from "@/screens/review"

const screens: Record<Route, () => React.JSX.Element> = {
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
        className="sr-only z-50 rounded-md bg-popover px-3 py-2 text-sm shadow-popover focus:not-sr-only focus:fixed focus:top-3 focus:left-3"
      >
        Skip to content
      </button>
      <div className="flex min-h-svh">
        <AppSidebar route={route} />
        <div className="flex min-w-0 flex-1 flex-col">
          {bridge.kind === "mock" && <PreviewBanner />}
          <main id="main" className="min-w-0 flex-1">
            <Screen key={route} />
          </main>
        </div>
      </div>
      <TweakDetailsDialog />
    </TooltipProvider>
  )
}

export default App
