import { Button } from "@/components/ui/button"
import { plural } from "@/lib/labels"
import { clearPending, usePending } from "@/lib/pending"
import { navigate } from "@/lib/router"

/** Sticky summary of switched-on tweaks; holds the view's primary action. */
export function PendingBar() {
  const pending = usePending()
  const count = pending.size
  const restarts = [...pending.values()].filter((t) => t.requiresReboot).length

  if (count === 0) return null

  function clear() {
    // The bar goes once nothing is pending, so focus moves to the page heading, as Skip to content does.
    document.querySelector<HTMLElement>("#main h1")?.focus()
    clearPending()
  }

  return (
    <div className="sticky bottom-4 z-10 mt-2">
      <div className="flex items-center gap-3 rounded-xl border border-border bg-popover py-2 pr-2 pl-4 shadow-popover">
        <p
          role="status"
          className="min-w-0 flex-1 truncate text-sm tabular-nums"
        >
          <span className="font-medium">{plural(count, "change")} ready</span>
          {restarts > 0 && (
            <span className="text-muted-foreground">
              {" "}
              · {restarts} {restarts === 1 ? "needs" : "need"} a restart
            </span>
          )}
        </p>
        <Button variant="ghost" onClick={clear}>
          Clear
        </Button>
        <Button onClick={() => navigate("review")}>Review changes</Button>
      </div>
    </div>
  )
}
