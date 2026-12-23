import * as React from "react"
import { ChevronDownIcon } from "lucide-react"

import { bridge } from "@/bridge"
import type {
  ChecklistCounts,
  ChecklistGame,
  ChecklistItem,
  ChecklistReport,
  ChecklistStatus,
} from "@/bridge"
import {
  DetailsDialogContent,
  DetailsDialogHeader,
  DetailsList,
} from "@/components/details-dialog"
import {
  ErrorNotice,
  LoadingState,
  Notice,
  Page,
  RowList,
  Section,
} from "@/components/page"
import { RoleBadge } from "@/components/role-badge"
import { StatusIcon } from "@/components/status-icon"
import { DetailField, SourceLinks } from "@/components/tweak-details"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  createDialogHandle,
  Dialog,
  DialogFooter,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import { Progress } from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import { isChanging, useApplyFlow } from "@/lib/apply-flow"
import { isSettled, withDone } from "@/lib/checklist"
import {
  formatDate,
  formatTime,
  groupBySection,
  plural,
  sectionLabel,
} from "@/lib/labels"
import { errorMessage, refetch, updateCached, useRpc } from "@/lib/rpc"
import { cn } from "@/lib/utils"

/** One dialog for every row; each Details button is a detached trigger carrying the item's id. */
const detailsHandle = createDialogHandle<string>()

/** A read-only mark looks disabled but keeps focus, so the reason it points at stays reachable. */
const LOCKED_CHECKBOX =
  "data-readonly:cursor-not-allowed data-readonly:opacity-50"

const statusLabels: Record<ChecklistStatus, string> = {
  ok: "Detected OK",
  action: "Needs change",
}

type MarkDone = (item: ChecklistItem, done: boolean) => void

export function ChecklistScreen() {
  const checklist = useRpc("checklist.list")
  const [error, setError] = React.useState<string>()
  const report = checklist.data
  const items = report?.items ?? []
  const games = report?.games ?? []
  const hasChecks = items.length > 0
  const settled = items.filter(isSettled).length
  // Rows keep their group until the next check, so a row ticked here doesn't jump into Done from under the pointer.
  const [placed, setPlaced] = React.useState<{
    taken: string
    done: ReadonlySet<string>
  }>()
  if (report && placed?.taken !== report.taken)
    setPlaced({
      taken: report.taken,
      done: new Set(report.items.filter(isSettled).map((i) => i.id)),
    })
  const inDone = (item: ChecklistItem) =>
    placed?.taken === report?.taken
      ? (placed?.done.has(item.id) ?? false)
      : isSettled(item)
  const toDo = items.filter((item) => !inDone(item))
  const done = items.filter(inDone)
  const sectionTotals = new Map(
    groupBySection(items).map(([section, list]) => [
      section,
      `${list.filter(isSettled).length} of ${list.length}`,
    ])
  )
  const canMark = report?.canMark ?? false
  // The host saves a mark only after a running change ends, so marks wait for it.
  const changing = isChanging(useApplyFlow())
  const adminId = React.useId()
  const changingId = React.useId()
  const lockedBy = !hasChecks
    ? undefined
    : !canMark
      ? adminId
      : changing
        ? changingId
        : undefined

  async function setDone(item: ChecklistItem, done: boolean) {
    setError(undefined)
    try {
      await updateCached(
        "checklist.list",
        undefined,
        (current) => withDone(current, item.id, done),
        () => bridge.call("checklist.setDone", { id: item.id, done })
      )
    } catch (e) {
      setError(`Couldn't save the mark on ${item.title}. ${errorMessage(e)}`)
      refetch("checklist.")
    }
  }

  return (
    <Page
      title="Checklist"
      description={
        checklist.loading || !report ? (
          checklist.error && !report ? (
            "Couldn't read this PC"
          ) : (
            "Reading this PC (nothing changes)"
          )
        ) : (
          <span className="tabular-nums">
            {[
              `Checked ${formatTime(report.taken)}`,
              ...report.games.map(
                (game) => `${game.name} account ${game.account}`
              ),
            ].join(" · ")}
          </span>
        )
      }
      actions={
        <Button
          variant="outline"
          disabled={checklist.loading}
          onClick={() => refetch("checklist.")}
        >
          {checklist.loading && (
            <Spinner data-icon="inline-start" aria-hidden />
          )}
          Check again
        </Button>
      }
    >
      {report && hasChecks && (
        <div className="flex flex-col gap-2">
          <Progress
            value={Math.round((settled / items.length) * 100)}
            getAriaValueText={() => `${settled} of ${items.length} done`}
            aria-label="Checklist progress"
            className="gap-2"
          >
            <span className="text-sm tabular-nums">
              <span className="font-medium">{settled}</span>
              <span className="text-muted-foreground">
                {" "}
                of {items.length} done
              </span>
            </span>
          </Progress>
          <p className="text-[13px] text-muted-foreground tabular-nums">
            {countsLine(report.counts)}
          </p>
        </div>
      )}

      {hasChecks && !canMark && (
        <Notice id={adminId}>
          Run Zeroframe as administrator to mark items done.
        </Notice>
      )}
      {hasChecks && lockedBy === changingId && (
        <Notice id={changingId}>
          Changes are running. Mark items when they finish.
        </Notice>
      )}
      {error && <ErrorNotice>{error}</ErrorNotice>}
      {checklist.error && (
        <ErrorNotice>
          Couldn't read this PC. {checklist.error.message} Check again.
        </ErrorNotice>
      )}
      {!report && !checklist.error && <LoadingState label="Reading this PC" />}

      {report && !hasChecks && (
        <Notice>No supported checks returned a result.</Notice>
      )}
      {report && hasChecks && report.counts.fine === items.length && (
        <Notice>Nothing needs you. Every item is done or fine.</Notice>
      )}
      {groupBySection(toDo).map(([section, list]) => (
        <Section
          key={section}
          title={sectionLabel(section, games)}
          aside={sectionTotals.get(section)}
        >
          <RowList label={sectionLabel(section, games)}>
            {list.map((item) => (
              <ChecklistRow key={item.id} item={item} />
            ))}
          </RowList>
        </Section>
      ))}
      {done.length > 0 && <DoneGroup items={done} games={games} />}
      {report && <PortHistorySection history={report.portHistory} />}

      <DetailsDialog lockedBy={lockedBy} onDone={setDone} />
    </Page>
  )
}

function PortHistorySection({
  history,
}: {
  history: ChecklistReport["portHistory"]
}) {
  return (
    <Section title="Port exhaustion history">
      <div className="flex flex-col gap-1 rounded-xl border border-border bg-card px-4 py-3 text-sm text-muted-foreground">
        {history === null ? (
          <p>Port exhaustion history is unavailable.</p>
        ) : history.monthCount === 0 ? (
          <p>No matching events in the last 30 days.</p>
        ) : (
          <>
            <p className="tabular-nums">
              {plural(history.recentCount, "event")} in the last 7 days
            </p>
            <p className="tabular-nums">
              {plural(history.monthCount, "event")} in the last 30 days
            </p>
            {history.latest && (
              <p>
                Latest event:{" "}
                <time dateTime={history.latest} className="tabular-nums">
                  {formatDate(history.latest)}
                </time>
              </p>
            )}
          </>
        )}
      </div>
    </Section>
  )
}

/** "3 to change · 2 optional to change · 30 done or fine", the CLI's buckets. */
function countsLine(counts: ChecklistCounts) {
  return [
    counts.toChange > 0 && `${counts.toChange} to change`,
    counts.optional > 0 && `${counts.optional} optional to change`,
    counts.disputed > 0 && `${counts.disputed} marked done but still detected`,
    `${counts.fine} done or fine`,
  ]
    .filter(Boolean)
    .join(" · ")
}

/** Rows marked done or detected OK, collapsed under one heading. */
function DoneGroup({
  items,
  games,
}: {
  items: readonly ChecklistItem[]
  games: readonly ChecklistGame[]
}) {
  return (
    <Collapsible className="flex flex-col gap-6">
      <h2>
        <CollapsibleTrigger
          render={
            <Button
              variant="ghost"
              className="group/done h-10 w-full justify-between rounded-xl border border-border bg-card px-4 text-[13px] font-medium text-foreground-secondary tabular-nums"
            />
          }
        >
          Done · {items.length}
          <ChevronDownIcon
            className="transition-transform duration-(--motion-fast) group-data-panel-open/done:rotate-180"
            aria-hidden
          />
        </CollapsibleTrigger>
      </h2>
      <CollapsibleContent className="flex flex-col gap-6">
        {groupBySection(items).map(([section, list]) => (
          <Section
            key={section}
            title={sectionLabel(section, games)}
            heading="h3"
          >
            <RowList label={`${sectionLabel(section, games)}, done`}>
              {list.map((item) => (
                <ChecklistRow key={item.id} item={item} />
              ))}
            </RowList>
          </Section>
        ))}
      </CollapsibleContent>
    </Collapsible>
  )
}

function ChecklistRow({ item }: { item: ChecklistItem }) {
  const hint = item.detected

  return (
    <div role="listitem" className="flex min-h-12 items-center gap-3 px-4 py-2">
      {item.done ? (
        <StatusIcon status="ok" label="Marked done" />
      ) : (
        <StatusIcon status={item.status} label={statusLabels[item.status]} />
      )}
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-sm font-medium" title={item.title}>
          {item.title}
        </span>
        {hint && (
          <span
            className="truncate text-[13px] text-muted-foreground"
            title={hint}
          >
            {hint}
          </span>
        )}
      </div>
      {item.optional && <RoleBadge variant="neutral">Optional</RoleBadge>}
      {/* "Can": whether setup sets it depends on the selection, and the check says whether it did. */}
      {item.tweak && (
        <RoleBadge variant="info">Zeroframe can set this</RoleBadge>
      )}
      <DialogTrigger
        handle={detailsHandle}
        payload={item.id}
        aria-label={`Details for ${item.title}`}
        render={<Button variant="ghost" size="sm" />}
      >
        Details
      </DialogTrigger>
    </div>
  )
}

function DetailsDialog({
  lockedBy,
  onDone,
}: {
  lockedBy: string | undefined
  onDone: MarkDone
}) {
  return (
    <Dialog handle={detailsHandle}>
      {({ payload }) => (
        <DetailsDialogContent className="sm:max-w-lg">
          {payload !== undefined && (
            <DetailsBody id={payload} lockedBy={lockedBy} onDone={onDone} />
          )}
        </DetailsDialogContent>
      )}
    </Dialog>
  )
}

/** Reads the item from the cached report, so a mark made here shows at once. */
function DetailsBody({
  id,
  lockedBy,
  onDone,
}: {
  id: string
  lockedBy: string | undefined
  onDone: MarkDone
}) {
  const { data } = useRpc("checklist.list")
  const item = data?.items.find((i) => i.id === id)

  if (!data || !item) {
    return (
      <>
        <DialogTitle>Item not found</DialogTitle>
        <p className="text-sm text-muted-foreground">
          This item isn't in the latest check. Close this and check again.
        </p>
      </>
    )
  }

  const disputed = item.done && item.status === "action"

  return (
    <>
      <DetailsDialogHeader
        title={item.title}
        description={[
          sectionLabel(item.section, data.games),
          statusLabels[item.status],
          item.optional && "Optional",
          item.tweak && "Zeroframe can set this",
        ]
          .filter(Boolean)
          .join(" · ")}
      />

      {disputed && (
        <Notice tone="warning">
          Marked done, but the check still found the value below.
        </Notice>
      )}

      <DetailsList className="sm:grid-cols-[100px_1fr]">
        {(item.detected || item.note) && (
          <DetailField label="Detected">
            <div className="flex flex-col gap-1">
              {item.detected && <span>{item.detected}</span>}
              {item.note && <span className="font-medium">{item.note}</span>}
            </div>
          </DetailField>
        )}
        {item.why && <DetailField label="Why">{item.why}</DetailField>}
        {item.steps.length > 0 && (
          <DetailField label="Steps">
            <ol className="flex flex-col gap-2">
              {item.steps.map((step, index) => (
                <li key={index} className="flex gap-3">
                  <span
                    className="flex size-5 shrink-0 items-center justify-center rounded-full bg-panel text-xs font-medium text-muted-foreground tabular-nums"
                    aria-hidden
                  >
                    {index + 1}
                  </span>
                  <span className="min-w-0 pt-px wrap-break-word">{step}</span>
                </li>
              ))}
            </ol>
          </DetailField>
        )}
        {item.sources.length > 0 && (
          <DetailField label="Sources">
            <SourceLinks sources={item.sources} />
          </DetailField>
        )}
      </DetailsList>

      <DialogFooter className="items-center sm:justify-between">
        {item.status !== "ok" || item.done ? (
          <label
            className={cn(
              "flex items-center gap-2 text-sm",
              lockedBy ? "text-muted-foreground" : "cursor-pointer"
            )}
          >
            <Checkbox
              checked={item.done}
              readOnly={!!lockedBy}
              onCheckedChange={(checked) => onDone(item, checked)}
              aria-describedby={lockedBy}
              className={LOCKED_CHECKBOX}
            />
            I've done this
          </label>
        ) : (
          <span className="text-sm text-muted-foreground">Nothing to do</span>
        )}
        <code className="font-mono text-xs text-muted-foreground">
          {item.id}
        </code>
      </DialogFooter>
    </>
  )
}
