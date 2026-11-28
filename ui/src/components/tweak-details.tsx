import * as React from "react"
import { ArrowRightIcon, ExternalLinkIcon } from "lucide-react"

import type { OpStatus, Source, TweakChange } from "@/bridge"
import { ErrorNotice, LoadingState } from "@/components/page"
import { EvidenceBadge } from "@/components/role-badge"
import { Button } from "@/components/ui/button"
import {
  createDialogHandle,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import {
  categoryLabel,
  missingValueLabels,
  tierLabels,
  vanguardLabels,
} from "@/lib/labels"
import { useRpc, useRpcEach } from "@/lib/rpc"

/** One dialog for every row; each Details button is a detached trigger carrying the tweak id. */
export const tweakDetailsHandle = createDialogHandle<string>()

const MAX_CHANGES = 4

export function TweakDetailsButton({
  id,
  title,
}: {
  id: string
  title: string
}) {
  return (
    <DialogTrigger
      handle={tweakDetailsHandle}
      payload={id}
      aria-label={`Details for ${title}`}
      render={<Button variant="ghost" size="sm" />}
    >
      Details
    </DialogTrigger>
  )
}

export function TweakDetailsDialog() {
  const popupRef = React.useRef<HTMLDivElement>(null)
  return (
    <Dialog handle={tweakDetailsHandle}>
      {({ payload }) => (
        <DialogContent
          ref={popupRef}
          initialFocus={popupRef}
          className="max-h-[85svh] overflow-y-auto sm:max-w-2xl"
        >
          {payload !== undefined && <TweakDetailsBody id={payload} />}
        </DialogContent>
      )}
    </Dialog>
  )
}

function TweakDetailsBody({ id }: { id: string }) {
  const { data, error } = useRpc("tweaks.get", { id })
  const needs = useRpcEach(
    "tweaks.get",
    (data?.dependsOn ?? []).map((dependency) => ({ id: dependency }))
  )

  if (error) {
    return (
      <>
        <DialogTitle>Details unavailable</DialogTitle>
        <ErrorNotice>{error.message}</ErrorNotice>
      </>
    )
  }
  if (!data || data.id !== id) {
    return (
      <>
        <DialogTitle className="sr-only">Loading details</DialogTitle>
        <LoadingState />
      </>
    )
  }

  const shown = byRelevance(data.changes).slice(0, MAX_CHANGES)
  const hidden = data.changes.length - shown.length
  const notes = [...new Set(shown.flatMap((change) => change.note ?? []))]

  return (
    <>
      <DialogHeader className="gap-1 pr-8">
        <DialogTitle className="text-[17px] leading-snug">
          {data.title}
        </DialogTitle>
        <DialogDescription className="text-[13px]">
          {categoryLabel(data.category)} · {tierLabels[data.tier]} ·{" "}
          {vanguardLabels[data.vanguard]}
        </DialogDescription>
      </DialogHeader>

      <dl className="grid grid-cols-1 gap-x-5 gap-y-4 sm:grid-cols-[92px_1fr]">
        <DetailField label="Change">
          {shown.length === 0 ? (
            <span className="text-muted-foreground">
              {data.stateReason ?? "Nothing to change."}
            </span>
          ) : (
            <div className="flex flex-col gap-1.5">
              {shown.map((change, index) => (
                <code
                  key={index}
                  className="block rounded-md bg-panel px-2.5 py-1.5 font-mono text-xs leading-relaxed wrap-break-word text-foreground"
                >
                  {change.display}
                </code>
              ))}
              {hidden > 0 && (
                <span className="text-xs text-muted-foreground">
                  {hidden} more
                </span>
              )}
            </div>
          )}
        </DetailField>

        {shown.length > 0 && (
          <DetailField label="Now → After">
            <div className="flex flex-col gap-1.5">
              {shown.map((change, index) => (
                <NowAfter key={index} change={change} />
              ))}
              {notes.map((note) => (
                <span key={note} className="text-xs text-muted-foreground">
                  {note}
                </span>
              ))}
            </div>
          </DetailField>
        )}

        <DetailField label="Evidence">
          <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
            <EvidenceBadge evidence={data.evidence} />
            <span>{data.evidenceNote}</span>
          </div>
        </DetailField>

        <DetailField label="Undo">{data.undoNote}</DetailField>

        {data.dependsOn.length > 0 && (
          <DetailField label="Needs">
            <div className="flex flex-col gap-0.5">
              <span>
                {data.dependsOn
                  .map(
                    (dependency, index) =>
                      needs[index]?.data?.title ?? dependency
                  )
                  .join(", ")}
              </span>
              <span className="text-xs text-muted-foreground">
                Applied along with this tweak.
              </span>
            </div>
          </DetailField>
        )}

        {data.sources.length > 0 && (
          <DetailField label="Sources">
            <SourceLinks sources={data.sources} />
          </DetailField>
        )}
      </dl>
    </>
  )
}

/** Links open in the browser: the host routes target="_blank" out of the app window. */
export function SourceLinks({ sources }: { sources: readonly Source[] }) {
  return (
    <ul className="flex flex-col gap-1">
      {sources.map((source) => (
        <li key={source.url}>
          <a
            href={source.url}
            target="_blank"
            rel="noreferrer"
            className="inline-flex items-center gap-1 text-foreground underline decoration-border underline-offset-3 hover:decoration-foreground"
          >
            {source.label}
            <ExternalLinkIcon
              className="size-3 shrink-0 text-muted-foreground"
              aria-hidden
            />
            <span className="sr-only">(opens in browser)</span>
          </a>
        </li>
      ))}
    </ul>
  )
}

/** One row of a details list: a muted label beside its value. */
export function DetailField({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <>
      <dt className="pt-0.5 text-[13px] font-medium text-muted-foreground">
        {label}
      </dt>
      <dd className="min-w-0 text-sm text-foreground">{children}</dd>
    </>
  )
}

const relevance: Record<OpStatus, number> = {
  pending: 0,
  unknown: 1,
  satisfied: 2,
  notApplicable: 3,
}

/** Changes still to make come first, so the dialog leads with what Apply would do. */
function byRelevance(changes: readonly TweakChange[]) {
  return [...changes].sort((a, b) => relevance[a.status] - relevance[b.status])
}

function NowAfter({ change }: { change: TweakChange }) {
  const missing = missingValueLabels[change.status]
  return (
    <div className="grid grid-cols-[1fr_auto_1fr] gap-2">
      <ValueTile label="Now" value={change.current} missing={missing} />
      <ArrowRightIcon
        className="size-3.5 self-center text-muted-foreground"
        aria-hidden
      />
      <ValueTile label="After" value={change.target} missing={missing} />
    </div>
  )
}

function ValueTile({
  label,
  value,
  missing,
}: {
  label: string
  value: string | null
  missing: string
}) {
  return (
    <div className="min-w-0 rounded-md border border-border bg-panel px-2.5 py-1.5">
      <div className="text-[11px] leading-tight text-muted-foreground">
        {label}
      </div>
      <div className="font-mono text-[13px] wrap-break-word">
        {value ?? (
          <span className="font-sans text-muted-foreground">{missing}</span>
        )}
      </div>
    </div>
  )
}
