import * as React from "react"

import type { TweakSummary } from "@/bridge"
import { ChangeButton } from "@/components/change-button"
import { EvidenceBadge } from "@/components/role-badge"
import { TweakDetailsButton } from "@/components/tweak-details"
import { Switch } from "@/components/ui/switch"
import { blockedNote } from "@/lib/labels"
import { setPending } from "@/lib/pending"
import { cn } from "@/lib/utils"

/**
 * Switch, title, description, one badge, Details. Nothing else, but for an applied tweak setup leaves out.
 * Applied tweaks show a read-only switch in the success color; undo lives in History. One the saved selection leaves
 * out says so and offers to add it back to setup, which changes nothing on the PC.
 * Tweaks the engine can't read or that don't apply can't be switched on; the reason replaces the description, and
 * only the switch dims, so the reason stays readable. A partly applied tweak says so before its description.
 */
export const TweakRow = React.memo(function TweakRow({
  tweak,
  pending,
  adding,
  changingNotice,
  onAddToSetup,
}: {
  tweak: TweakSummary
  pending: boolean
  /** Adding it to setup is under way. */
  adding: boolean
  /** The id of the ChangingNotice the add button points at while a change runs. */
  changingNotice: string
  onAddToSetup: (tweak: TweakSummary) => void
}) {
  const titleId = React.useId()
  const descriptionId = React.useId()
  const switchRef = React.useRef<HTMLElement>(null)
  const applied = tweak.state === "applied"
  const leftOut = applied && tweak.leftOut
  const blocked = blockedNote(tweak)

  return (
    <div
      role="listitem"
      className={cn(
        "flex min-h-14 items-center gap-3 px-4 py-2.5 transition-colors duration-(--motion-fast)",
        pending && "bg-panel"
      )}
    >
      <Switch
        ref={switchRef}
        checked={applied || pending}
        readOnly={applied}
        disabled={blocked !== null}
        onCheckedChange={(checked) => setPending(tweak, checked)}
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
        className="data-readonly:data-checked:bg-success"
      />
      <div className="flex min-w-0 flex-1 flex-col">
        <span id={titleId} className="truncate text-sm font-medium">
          {tweak.title}
          {applied && <span className="sr-only">, applied</span>}
        </span>
        <span
          id={descriptionId}
          className={cn(
            "truncate text-[13px]",
            tweak.state === "unknown"
              ? "text-warning-tint-foreground"
              : "text-muted-foreground"
          )}
        >
          {blocked ??
            (tweak.state === "partial"
              ? `Partly applied · ${tweak.description}`
              : leftOut
                ? `Left out of setup · ${tweak.description}`
                : tweak.description)}
        </span>
      </div>
      {/* Its name starts with the visible label, so saying "Add to setup" finds it. */}
      {leftOut && (
        <ChangeButton
          variant="outline"
          size="sm"
          disabled={adding}
          changingNotice={changingNotice}
          aria-label={`Add to setup: ${tweak.title}`}
          onClick={() => {
            // The button goes once the tweak is back in; the switch stays, so focus waits there.
            switchRef.current?.focus()
            onAddToSetup(tweak)
          }}
        >
          Add to setup
        </ChangeButton>
      )}
      <EvidenceBadge evidence={tweak.evidence} />
      <TweakDetailsButton id={tweak.id} title={tweak.title} />
    </div>
  )
})
