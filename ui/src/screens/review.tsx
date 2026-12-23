import * as React from "react"
import { Link2Icon, XIcon } from "lucide-react"

import type { PlanPreview, TweakSummary } from "@/bridge"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
import {
  ErrorNotice,
  LoadingState,
  Notice,
  Page,
  RowList,
  Section,
} from "@/components/page"
import { PreviewNoteItem, PreviewNotes } from "@/components/preview-notes"
import { RoleBadge } from "@/components/role-badge"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { applyPlan, dismissApplyError, useApplyFlow } from "@/lib/apply-flow"
import {
  categoryLabel,
  groupByCategory,
  listOf,
  missingValueLabels,
  plural,
} from "@/lib/labels"
import { pendingVersion, setPending, usePending } from "@/lib/pending"
import { navigate } from "@/lib/router"
import { refetch, useRpc, useRpcEach } from "@/lib/rpc"
import { ApplyRun, stageOf } from "@/screens/apply-run"

export function ReviewScreen() {
  const flow = useApplyFlow()
  const pendingCount = usePending().size
  // Why a run didn't start (busy, say) answers that click: it goes when the user leaves Review or changes the picks.
  React.useEffect(() => dismissApplyError, [])
  // A finished run stays visible until new changes are switched on.
  const ended = flow.phase === "done" || flow.phase === "restorePointFailed"
  const samePicks = pendingVersion() === flow.pendingVersion
  if (
    flow.phase === "idle" ||
    (ended && pendingCount > 0 && !samePicks && !flow.undo?.running)
  ) {
    return <ReviewPlan error={samePicks ? flow.error : undefined} />
  }
  // A new key at each stage moves focus to the new heading, so the change is announced.
  return <ApplyRun key={stageOf(flow)} flow={flow} />
}

function ReviewPlan({ error }: { error: string | undefined }) {
  const pending = usePending()
  const tweakIds = [...pending.keys()]

  if (tweakIds.length === 0) {
    return (
      <Page title="Review changes" description="Nothing picked to change yet">
        {error && <ErrorNotice>{error}</ErrorNotice>}
        <Empty className="border border-border bg-card py-10">
          <EmptyHeader>
            <EmptyTitle>Nothing to review</EmptyTitle>
            <EmptyDescription>
              Switch on tweaks in Optimize or pick apps to remove.
            </EmptyDescription>
          </EmptyHeader>
          <Button variant="outline" onClick={() => navigate("optimize")}>
            Go to Optimize
          </Button>
        </Empty>
      </Page>
    )
  }

  return <ReviewList tweakIds={tweakIds} pending={pending} error={error} />
}

/** "Also applies X, which Y needs" for each tweak the plan pulled in. */
function useAddedDependencies(plan: PlanPreview | undefined) {
  const items = plan?.items ?? []
  const details = useRpcEach(
    "tweaks.get",
    items.map((item) => ({ id: item.id }))
  )
  return (plan?.addedDependencies ?? []).map((id) => {
    const dependents = items
      .filter((_, index) => details[index]?.data?.dependsOn.includes(id))
      .map((item) => item.title)
    return {
      id,
      title: items.find((item) => item.id === id)?.title ?? id,
      dependents,
    }
  })
}

function ReviewList({
  tweakIds,
  pending,
  error,
}: {
  tweakIds: string[]
  pending: ReadonlyMap<string, TweakSummary>
  error: string | undefined
}) {
  // Re-read the PC on every visit and when the picks change. A cached plan stays read-only until this visit's
  // request succeeds. This effect precedes useRpc's initial load, so an uncached plan is sent only once.
  const params = { tweakIds }
  const previewKey = `plan.preview ${JSON.stringify(params)}`
  const [refreshedKey, setRefreshedKey] = React.useState<string>()
  React.useEffect(() => {
    refetch(previewKey)
    // Let the current key be confirmed only after its fresh read has started, even when the cache already has data.
    // oxlint-disable-next-line react/set-state-in-effect
    setRefreshedKey(previewKey)
  }, [previewKey])
  const preview = useRpc("plan.preview", params)
  const loading = refreshedKey !== previewKey || preview.loading
  const current = !loading && !preview.error ? preview.data : undefined
  // The last plan stays up while the next one builds, so rows (and the focus on them) don't vanish on each edit.
  const [lastPlan, setLastPlan] = React.useState(preview.data)
  if (preview.data && preview.data !== lastPlan) setLastPlan(preview.data)
  const plan = preview.data ?? lastPlan
  const added = useAddedDependencies(plan)
  const count = plan?.items.length ?? tweakIds.length
  const restarts = plan?.items.filter((i) => i.requiresReboot).length ?? 0
  const changingId = React.useId()

  return (
    <Page
      title="Review changes"
      description={
        plan ? (
          <span className="tabular-nums">
            {plural(plan.items.length, "change")}
            {restarts
              ? ` · ${restarts} ${restarts === 1 ? "needs" : "need"} a restart`
              : ""}
          </span>
        ) : preview.error && !loading ? (
          "Couldn't build the plan"
        ) : (
          "Building the plan"
        )
      }
      actions={
        <>
          <Button
            variant="ghost"
            size="lg"
            onClick={() => navigate("optimize")}
          >
            Edit changes
          </Button>
          {preview.error && !loading ? (
            <Button size="lg" onClick={() => refetch(previewKey)}>
              Retry preview
            </Button>
          ) : (
            <ChangeButton
              size="lg"
              disabled={!current}
              changingNotice={changingId}
              onClick={() => current && void applyPlan(tweakIds, current)}
            >
              Apply {plural(count, "change")}
            </ChangeButton>
          )}
        </>
      }
    >
      <ChangingNotice id={changingId} />
      {error && <ErrorNotice>{error}</ErrorNotice>}
      {preview.error && !loading && (
        <ErrorNotice>{preview.error.message}</ErrorNotice>
      )}
      {plan && !current && (
        <Notice>Previous preview. Refresh it before applying changes.</Notice>
      )}

      <PreviewNotes
        items={plan?.items ?? []}
        addedDependencies={[]}
        warnings={plan?.warnings ?? []}
        memoryIntegrityBlockers={plan?.memoryIntegrityBlockers ?? []}
      >
        {added.map((dependency) => (
          <PreviewNoteItem
            key={dependency.id}
            icon={<Link2Icon className="text-info" />}
          >
            Also applies <span className="font-medium">{dependency.title}</span>
            , which{" "}
            {dependency.dependents.length > 0
              ? `${listOf(dependency.dependents)} ${dependency.dependents.length === 1 ? "needs" : "need"}`
              : "your picks need"}
            .
          </PreviewNoteItem>
        ))}
      </PreviewNotes>

      {!plan
        ? loading && <LoadingState label="Building the plan" />
        : groupByCategory(plan.items).map(([category, items]) => (
            <Section key={category} title={categoryLabel(category)}>
              <RowList label={categoryLabel(category)}>
                {items.map((item) => (
                  <DiffRow
                    key={item.id}
                    id={item.id}
                    title={item.title}
                    requiresReboot={item.requiresReboot}
                    installs={item.package !== null}
                    tweak={pending.get(item.id)}
                  />
                ))}
              </RowList>
            </Section>
          ))}
    </Page>
  )
}

function DiffRow({
  id,
  title,
  requiresReboot,
  installs,
  tweak,
}: {
  id: string
  title: string
  requiresReboot: boolean
  /** It installs a driver from Windows Update or the Update Catalog, which the notes above list. */
  installs: boolean
  tweak: TweakSummary | undefined
}) {
  const details = useRpc("tweaks.get", { id })
  const changes =
    details.data?.changes.filter((change) => change.status === "pending") ?? []

  return (
    <div role="listitem" className="flex flex-col gap-1.5 px-4 py-3">
      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate text-sm font-medium">
          {title}
        </span>
        {installs && <RoleBadge variant="info">Install</RoleBadge>}
        {requiresReboot && <RoleBadge variant="warning">Restart</RoleBadge>}
        {tweak && (
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={`Remove ${title} from the plan`}
            data-remove-pick
            onClick={(event) => {
              focusNextRemove(event.currentTarget)
              setPending(tweak, false)
            }}
          >
            <XIcon />
          </Button>
        )}
      </div>
      {details.error && !details.data ? (
        <span className="text-xs wrap-break-word text-danger">
          Couldn't read current values. {details.error.message}
        </span>
      ) : !details.data ? (
        <span className="text-xs text-muted-foreground">
          Reading current values
        </span>
      ) : changes.length === 0 ? (
        <span className="text-xs text-muted-foreground">
          {details.data.stateReason ?? "Already in place"}
        </span>
      ) : (
        <ul className="flex flex-col gap-1">
          {changes.slice(0, 3).map((change, index) => (
            <li
              key={index}
              className="grid grid-cols-1 gap-x-4 gap-y-0.5 rounded-md bg-panel px-2.5 py-1.5 font-mono text-xs sm:grid-cols-[1fr_auto]"
            >
              <span
                className="truncate text-foreground-secondary"
                title={change.display}
              >
                {change.display}
              </span>
              <span className="whitespace-nowrap">
                <span className="text-muted-foreground">
                  {change.current ?? missingValueLabels[change.status]}
                </span>
                <span className="px-1.5 text-muted-foreground" aria-label="to">
                  →
                </span>
                <span className="text-foreground">{change.target}</span>
              </span>
            </li>
          ))}
          {changes.length > 3 && (
            <li className="px-1 text-xs text-muted-foreground tabular-nums">
              {changes.length - 3} more
            </li>
          )}
        </ul>
      )}
    </div>
  )
}

/** Hands focus to the next remove button, else the previous, else the heading, before this one goes with its pick. */
function focusNextRemove(from: HTMLElement) {
  const buttons = [
    ...document.querySelectorAll<HTMLElement>("[data-remove-pick]"),
  ]
  const index = buttons.indexOf(from)
  const next =
    buttons[index + 1] ??
    buttons[index - 1] ??
    document.querySelector<HTMLElement>("#main h1")
  next?.focus()
}
