import * as React from "react"
import {
  ChevronDownIcon,
  CircleDashedIcon,
  CircleSlashIcon,
  DownloadIcon,
  Link2Icon,
  MinusCircleIcon,
  RotateCcwIcon,
  ShieldAlertIcon,
  ShieldCheckIcon,
  ShieldOffIcon,
  TriangleAlertIcon,
  XIcon,
} from "lucide-react"

import { bridge } from "@/bridge"
import type {
  ApplyProgress,
  HistoryBatch,
  PlanPreview,
  TweakStepStatus,
  TweakSummary,
  TweaksListParams,
} from "@/bridge"
import { BlockersNotice } from "@/components/blockers-notice"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
import { ExplorerNotice } from "@/components/explorer-notice"
import { InstallList } from "@/components/install-list"
import { LeftOutNotice } from "@/components/left-out-notice"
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
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  Progress,
  ProgressLabel,
  ProgressValue,
} from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import {
  applyPlan,
  dismissApplyError,
  isChanging,
  isRunning,
  resetApply,
  retryWithoutRestorePoint,
  undoApply,
  useApplyFlow,
  type ApplyFlow,
} from "@/lib/apply-flow"
import {
  categoryLabel,
  groupByCategory,
  listOf,
  missingValueLabels,
  plural,
  quoted,
} from "@/lib/labels"
import { pendingVersion, setPending, usePending } from "@/lib/pending"
import { navigate } from "@/lib/router"
import { errorMessage, refetch, useRpc, useRpcEach } from "@/lib/rpc"
import { cn } from "@/lib/utils"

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

function stageOf({ phase, undo }: ApplyFlow) {
  if (isRunning(phase)) return "running"
  if (undo?.running) return "undoing"
  return undo?.summary ? "undone" : phase
}

function ReviewPlan({ error }: { error: string | undefined }) {
  const pending = usePending()
  const tweakIds = [...pending.keys()]

  if (tweakIds.length === 0) {
    return (
      <Page title="Review changes">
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
  const packages = plan?.items.flatMap((i) => i.package ?? []) ?? []
  const changingId = React.useId()

  return (
    <Page
      title="Review changes"
      description={
        plan
          ? `${plural(plan.items.length, "change")}${restarts ? ` · ${restarts} ${restarts === 1 ? "needs" : "need"} a restart` : ""}`
          : "Building the plan"
      }
      actions={
        <>
          <Button variant="ghost" onClick={() => navigate("optimize")}>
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

      <ul className="flex flex-col gap-2.5 rounded-xl border border-border bg-panel px-4 py-3 text-sm">
        <li className="flex items-start gap-3">
          <ShieldCheckIcon
            className="mt-0.5 size-4 shrink-0 text-success"
            aria-hidden
          />
          <div className="flex flex-col gap-0.5">
            <span className="font-medium">Restore point first</span>
            <span className="text-muted-foreground">
              Windows saves one before the first change. Every change can be
              undone from History.
            </span>
          </div>
        </li>
        {added.map((dependency) => (
          <li key={dependency.id} className="flex items-start gap-3">
            <Link2Icon
              className="mt-0.5 size-4 shrink-0 text-info"
              aria-hidden
            />
            <span>
              Also applies{" "}
              <span className="font-medium">{dependency.title}</span>, which{" "}
              {dependency.dependents.length > 0
                ? `${listOf(dependency.dependents)} ${dependency.dependents.length === 1 ? "needs" : "need"}`
                : "your picks need"}
              .
            </span>
          </li>
        ))}
        {packages.length > 0 && (
          <li className="flex items-start gap-3">
            <DownloadIcon
              className="mt-0.5 size-4 shrink-0 text-info"
              aria-hidden
            />
            <span className="min-w-0">
              <InstallList packages={packages} />
            </span>
          </li>
        )}
        {plan && plan.memoryIntegrityBlockers.length > 0 && (
          <li className="flex items-start gap-3">
            <ShieldAlertIcon
              className="mt-0.5 size-4 shrink-0 text-warning"
              aria-hidden
            />
            <span className="min-w-0">
              <BlockersNotice blockers={plan.memoryIntegrityBlockers} />
            </span>
          </li>
        )}
        {plan?.warnings.map((warning) => (
          <li key={warning} className="flex items-start gap-3">
            <TriangleAlertIcon
              className="mt-0.5 size-4 shrink-0 text-warning"
              aria-hidden
            />
            <span className="min-w-0">{warning}</span>
          </li>
        ))}
      </ul>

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
      {!details.data ? (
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
            <li className="px-1 text-xs text-muted-foreground">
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

const statusText: Record<TweakStepStatus, string> = {
  running: "Running",
  done: "Done",
  failed: "Failed",
  skipped: "Skipped",
}

/**
 * The results the Result list shows: the plan's, then any other tweak the run changed or failed on. A setup run
 * reports its whole selection, and the rest was already in place.
 */
function shownResults(flow: ApplyFlow): ApplyProgress[] {
  const planned = new Set(flow.items.map((item) => item.id))
  return Object.values(flow.results).filter(
    (r) => planned.has(r.tweakId) || r.status !== "skipped"
  )
}

/** How far the run is, counting the same results the list shows. */
function progressOf(flow: ApplyFlow) {
  const results = shownResults(flow)
  return {
    settled: results.filter((r) => r.status !== "running").length,
    total: Math.max(flow.items.length, results.length),
  }
}

/** Title, one-line summary and what a screen reader hears, for each stage of a run. */
function describe(flow: ApplyFlow) {
  const { phase, finished, undo } = flow
  const results = shownResults(flow)
  const { settled, total } = progressOf(flow)
  const applied = results.filter((r) => r.status === "done").length
  const failed = results.filter((r) => r.status === "failed").length
  const skipped = results.filter((r) => r.status === "skipped").length

  if (phase === "starting")
    return { title: "Applying changes", summary: "Starting" }
  if (phase === "restorePoint") {
    return {
      title: "Creating a restore point",
      summary: "Nothing changes until Windows has saved it",
    }
  }
  if (phase === "applying")
    return { title: "Applying changes", summary: `${settled} of ${total}` }
  if (phase === "restorePointFailed") {
    return { title: "Restore point failed", summary: "Nothing changed" }
  }
  if (undo?.running)
    return { title: "Undoing changes", summary: "Restoring saved values" }
  if (undo?.everything)
    return { title: "Changes undone", summary: "Undone with everything else" }
  if (undo?.summary) {
    const { restored, errors, kept, otherAccounts } = undo.summary
    return {
      title:
        errors.length > 0 || otherAccounts.length > 0
          ? "Some changes weren't undone"
          : // Only drivers undo leaves in place: nothing was undone.
            restored === 0 && kept.length > 0
            ? kept.length === 1
              ? "Driver kept"
              : "Drivers kept"
            : "Changes undone",
      summary: [
        `${plural(restored, "value")} restored`,
        // Left in place on purpose, such as a security driver: not counted as restored.
        kept.length > 0 ? `${kept.length} kept` : null,
        otherAccounts.length > 0
          ? `${otherAccounts.length} for another account`
          : null,
        errors.length > 0 ? `${errors.length} couldn't be undone` : null,
      ]
        .filter(Boolean)
        .join(" · "),
    }
  }
  const counts = [
    `${applied} applied`,
    failed ? `${failed} failed` : null,
    skipped ? `${skipped} skipped` : null,
  ]
    .filter(Boolean)
    .join(" · ")
  if (finished?.error) return { title: "Changes stopped", summary: counts }
  // Every failed tweak rolled back, so there's nothing to undo.
  if (!finished?.journaled && failed > 0)
    return { title: "Changes failed", summary: counts }
  // A planned install the run skipped, such as offline, still needs making; its row says why.
  const notInstalled = flow.items.some(
    (item) => item.package && flow.results[item.id]?.status === "skipped"
  )
  if (!finished?.journaled && notInstalled)
    return { title: "Nothing installed", summary: counts }
  // Each row says why: already in place, can't be checked, or doesn't apply.
  if (!finished?.journaled)
    return { title: "No changes made", summary: "Nothing needed changing" }
  return {
    title: failed > 0 ? "Some changes failed" : "Changes applied",
    summary: counts,
  }
}

function ApplyRun({ flow }: { flow: ApplyFlow }) {
  const { phase, finished, undo } = flow
  const running = isRunning(phase)
  const { title, summary } = describe(flow)
  const titleOf = useRunTitles(flow)
  const planned = new Set(flow.items.map((item) => item.id))
  const rows = [
    ...flow.items.map((item) => ({
      id: item.id,
      title: item.title,
      result: flow.results[item.id],
    })),
    ...shownResults(flow)
      .filter((r) => !planned.has(r.tweakId))
      .sort((a, b) => a.index - b.index)
      .map((r) => ({ id: r.tweakId, title: titleOf(r.tweakId), result: r })),
  ]
  // Rows read as undone only when the whole undo worked; otherwise the error list says what's left. A security driver
  // the undo kept stays installed, so its row stays done; one undo found already gone reads as undone.
  const undone =
    !!undo?.summary &&
    undo.summary.errors.length === 0 &&
    undo.summary.otherAccounts.length === 0
  const kept = new Set(
    undo?.summary?.kept.length
      ? flow.items
          .filter((item) => item.package?.staysOnUndo)
          .map((item) => item.id)
      : []
  )
  const { settled, total } = progressOf(flow)
  const changingId = React.useId()
  const current =
    rows.find((r) => r.result?.status === "running") ??
    rows.find((r) => !r.result)
  const [restart, setRestart] = React.useState<
    "idle" | "requesting" | "requested"
  >("idle")
  // Once Windows takes the restart, an undo would race it and Later has nothing left to put off.
  const restarting = restart === "requested"
  const canUndo =
    phase === "done" &&
    !!finished?.journaled &&
    !!finished.batchId &&
    flow.batchId === finished.batchId &&
    !undo?.running &&
    !restarting &&
    (!undo?.summary || undo.summary.errors.length > 0)
  // Setup's next step is the checklist: what Zeroframe can't do for the user.
  const fromSetup = flow.request?.method === "setup.apply"
  // Once undone here, whether the undo needs one, as removing a driver can; until then, whether the run does.
  const needsRestart =
    phase === "done" &&
    (undo?.summary ? undo.summary.rebootRequired : !!finished?.rebootRequired)
  // Tweaks from earlier runs a new driver may have reset; an undo since takes that driver back off.
  const recheck = undo?.summary ? [] : (finished?.recheck ?? [])
  // Once undone here, what the undo did to Explorer; until then, the run's.
  const explorer = undo?.summary ? undo.summary.explorer : finished?.explorer
  const [restartLater, setRestartLater] = React.useState(false)
  const [restartError, setRestartError] = React.useState<string>()
  const offerRestart = needsRestart && !restartLater
  const nextRef = React.useRef<HTMLButtonElement>(null)

  // Later takes its buttons away, so the next step takes focus.
  React.useEffect(() => {
    if (restartLater) nextRef.current?.focus()
  }, [restartLater])

  function next() {
    resetApply()
    navigate(fromSetup ? "checklist" : "overview")
  }

  async function restartNow() {
    setRestart("requesting")
    setRestartError(undefined)
    try {
      await bridge.call("system.restart")
      setRestart("requested")
    } catch (e) {
      setRestartError(errorMessage(e))
      setRestart("idle")
    }
  }

  function cancel() {
    const fromPlan = flow.request?.method === "plan.apply"
    resetApply()
    // Review shows the picks again; setup and scan fixes start elsewhere.
    if (!fromPlan) navigate("overview")
  }

  return (
    <Page
      title={title}
      description={summary}
      actions={
        phase === "restorePointFailed" ? (
          <>
            <Button variant="ghost" onClick={cancel}>
              Cancel
            </Button>
            <RetryWithoutRestorePoint changingNotice={changingId} />
          </>
        ) : phase === "done" && !undo?.running ? (
          <>
            {canUndo && (
              <UndoAppliedBatch flow={flow} changingNotice={changingId} />
            )}
            {offerRestart ? (
              <>
                {!restarting && (
                  <Button variant="ghost" onClick={() => setRestartLater(true)}>
                    Later
                  </Button>
                )}
                <RestartNow
                  changingNotice={changingId}
                  requesting={restart === "requesting"}
                  again={restarting}
                  checklistNext={fromSetup}
                  onRestart={() => void restartNow()}
                />
              </>
            ) : (
              <Button ref={nextRef} size="lg" onClick={next}>
                {fromSetup ? "Open the checklist" : "Finish"}
              </Button>
            )}
          </>
        ) : undefined
      }
    >
      {/* Running stages share one mount, so this region announces each stage once, not each step. */}
      <p role="status" className="sr-only">
        {running ? `${title}.` : restarting ? "Windows is restarting." : ""}
      </p>

      {/* Another change, such as an undo from History, locks this page's buttons. */}
      {!running && !undo?.running && <ChangingNotice id={changingId} />}
      {phase === "restorePointFailed" && finished?.restorePointError && (
        <ErrorNotice>{finished.restorePointError}</ErrorNotice>
      )}
      {finished?.error && (
        <ErrorNotice>
          {finished.error}
          {finished.journaled &&
            " Changes made before it can be undone here or in History."}
        </ErrorNotice>
      )}
      {undo?.error && <ErrorNotice>{undo.error}</ErrorNotice>}
      {undo?.summary && undo.summary.errors.length > 0 && (
        <ErrorNotice>
          <p>
            These changes couldn't be undone. Fix what each says, then undo
            again:
          </p>
          <ul className="mt-1 list-disc pl-4">
            {undo.summary.errors.map((error) => (
              <li key={error} className="break-words">
                {error}
              </li>
            ))}
          </ul>
        </ErrorNotice>
      )}
      {/* Undoing again from here can't help these: no Undo comes back for them. */}
      {undo?.summary && undo.summary.otherAccounts.length > 0 && (
        <Notice tone="warning">
          <p>These changes stay in effect for another account to undo:</p>
          <ul className="mt-1 list-disc pl-4">
            {undo.summary.otherAccounts.map((line) => (
              <li key={line} className="break-words">
                {line}
              </li>
            ))}
          </ul>
        </Notice>
      )}
      {undo?.summary && undo.summary.leftOut.length > 0 && (
        <LeftOutNotice tweaks={undo.summary.leftOut} />
      )}
      {undo?.summary?.kept.map((line) => (
        <Notice key={line}>{line}</Notice>
      ))}
      {!!undo?.summary?.succeededDependents.length && (
        <Notice>
          Dependent undo completed:{" "}
          {quoted(undo.summary.succeededDependents.map((tweak) => tweak.title))}
          .
        </Notice>
      )}
      {!!undo?.summary?.failedDependents.length && (
        <Notice tone="warning">
          Dependent tweaks still need undo:{" "}
          {quoted(undo.summary.failedDependents.map((tweak) => tweak.title))}.
        </Notice>
      )}
      {recheck.length > 0 && (
        <Notice tone="warning">
          The new driver may have reset {quoted(recheck)}. Set up this PC again
          to apply {recheck.length === 1 ? "it" : "them"}.
        </Notice>
      )}
      {restartError && <ErrorNotice>{restartError}</ErrorNotice>}
      {needsRestart &&
        (restarting ? (
          <Notice>
            Windows is restarting. If an app with unsaved work holds it up, save
            there and restart again.
            {fromSetup &&
              " When it's back, open the checklist for what Zeroframe can't do."}
          </Notice>
        ) : (
          <Notice tone="warning">
            {undo?.summary
              ? "Restart Windows to finish undoing."
              : "Restart Windows to finish: some changes take effect after a restart."}
          </Notice>
        ))}
      {explorer && <ExplorerNotice result={explorer} />}

      {(running || undo?.running) && (
        <div className="flex flex-col gap-3 rounded-xl border border-border bg-card px-4 py-3.5">
          {undo?.running ? (
            <div className="flex items-center gap-2 text-sm">
              <Spinner /> Restoring saved values
            </div>
          ) : (
            <>
              <RestorePointStage flow={flow} />
              {phase === "applying" && (
                <Progress
                  value={total ? Math.round((settled / total) * 100) : 0}
                  getAriaValueText={() => `${settled} of ${total} done`}
                >
                  <ProgressLabel className="font-normal">
                    {current?.title ?? "Finishing"}
                  </ProgressLabel>
                  <ProgressValue>
                    {() => `${settled} of ${total}`}
                  </ProgressValue>
                </Progress>
              )}
            </>
          )}
        </div>
      )}

      <Section title={running ? "Changes" : "Result"}>
        <RowList label={running ? "Changes" : "Result"}>
          {rows.map(({ id, title: name, result }) => (
            <div
              key={id}
              role="listitem"
              className="flex items-center gap-3 px-4 py-2.5"
            >
              <ResultIcon
                status={
                  undone && result?.status === "done" && !kept.has(id)
                    ? "undone"
                    : (result?.status ?? (running ? undefined : "notRun"))
                }
              />
              <div className="flex min-w-0 flex-1 flex-col">
                <span
                  className={cn(
                    "truncate text-sm font-medium",
                    !result && running && "text-muted-foreground"
                  )}
                >
                  {name}
                </span>
                {result?.message && !undo?.summary && (
                  <span className="text-[13px] break-words text-muted-foreground">
                    {result.message}
                  </span>
                )}
              </div>
            </div>
          ))}
        </RowList>
      </Section>

      <ApplyLog flow={flow} titleOf={titleOf} />
    </Page>
  )
}

type UndoPreview =
  | { batchId: string; loading: true }
  | {
      batchId: string
      loading: false
      batch?: HistoryBatch
      error?: string
    }

/** A fresh journal read belongs to this confirmation, not to a later run or a background refresh. */
function UndoAppliedBatch({
  flow,
  changingNotice,
}: {
  flow: ApplyFlow
  changingNotice: string
}) {
  const [preview, setPreview] = React.useState<UndoPreview>()

  function changeOpen(open: boolean) {
    if (!open) {
      setPreview(undefined)
      return
    }
    const batchId = flow.finished?.batchId
    if (!batchId) return
    const loading = { batchId, loading: true } as const
    setPreview(loading)
    void bridge.call("history.list").then(
      (batches) => {
        const batch = batches.find((entry) => entry.id === batchId)
        setPreview((current) =>
          current === loading
            ? {
                batchId,
                loading: false,
                ...(batch ? { batch: structuredClone(batch) } : {}),
              }
            : current
        )
      },
      (error: unknown) =>
        setPreview((current) =>
          current === loading
            ? { batchId, loading: false, error: errorMessage(error) }
            : current
        )
    )
  }

  const batch = preview && !preview.loading ? preview.batch : undefined
  const changedRun =
    preview !== undefined &&
    (flow.phase !== "done" ||
      flow.batchId !== preview.batchId ||
      flow.finished?.batchId !== preview.batchId)
  const problem = changedRun
    ? "The finished run changed. Close this dialog and refresh History to retry."
    : preview && !preview.loading
      ? preview.error
        ? `Couldn't read the history. ${preview.error}`
        : !batch
          ? "This batch is missing from History. Refresh History and retry."
          : !batch.readable || batch.lastEntry === null
            ? "This batch can't be read here. Use the Zeroframe version that wrote it, or the restore point."
            : batch.inEffect === 0 || batch.status === "reverted"
              ? "This batch is already undone."
              : undefined
      : undefined
  const tweaks = batch?.tweaks.filter((tweak) => tweak.inEffect > 0) ?? []
  const keeps = tweaks.filter((tweak) => tweak.staysOnUndo)
  const disabled =
    !batch ||
    batch.lastEntry === null ||
    !!preview?.loading ||
    problem !== undefined ||
    isChanging(flow)

  return (
    <AlertDialog open={preview !== undefined} onOpenChange={changeOpen}>
      <AlertDialogTrigger
        render={
          <ChangeButton
            variant="outline"
            focusableWhenDisabled
            changingNotice={changingNotice}
          />
        }
      >
        <RotateCcwIcon data-icon="inline-start" />
        Undo
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Undo this batch?</AlertDialogTitle>
          <AlertDialogDescription>
            {batch
              ? `Restores the saved values for ${plural(batch.inEffect, "remaining change")}. Some changes need a restart.`
              : "Reads the saved batch before you confirm what to undo."}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <p role="status" className="text-sm text-muted-foreground">
          {preview?.loading ? "Loading the saved changes…" : ""}
        </p>
        {problem && <ErrorNotice>{problem}</ErrorNotice>}
        {tweaks.length > 0 && (
          <ul className="max-h-48 list-disc overflow-y-auto pl-4 text-sm">
            {tweaks.map((tweak) => (
              <li key={tweak.id}>{tweak.title}</li>
            ))}
          </ul>
        )}
        {keeps.length > 0 && (
          <p className="text-sm">
            Undo leaves {quoted(keeps.map((tweak) => tweak.title))} installed.
          </p>
        )}
        {isChanging(flow) && (
          <p className="text-sm">
            Changes are running. Try again when they finish.
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogCancel
            variant="destructive"
            disabled={disabled}
            onClick={() => {
              if (!disabled && batch && batch.lastEntry !== null)
                void undoApply(batch.id, batch.lastEntry)
            }}
          >
            Undo
          </AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

/** Every catalog tweak, read only when a run reports tweaks outside its plan. */
const CATALOG: TweaksListParams[] = [
  { profile: "competitive" },
  { profile: "debloat" },
  { profile: "expert" },
]

/** The title of each tweak a run reports on: the plan's, else the catalog's, else its id. */
function useRunTitles(flow: ApplyFlow) {
  const titles = new Map(flow.items.map((item) => [item.id, item.title]))
  const outside = Object.keys(flow.results).some((id) => !titles.has(id))
  const lists = useRpcEach("tweaks.list", outside ? CATALOG : [])
  for (const { data } of lists) {
    for (const tweak of data ?? []) {
      if (!titles.has(tweak.id)) titles.set(tweak.id, tweak.title)
    }
  }
  return (id: string) => titles.get(id) ?? id
}

/** The first stage of a run: Windows saves a restore point, unless the user chose to go without. */
function RestorePointStage({ flow }: { flow: ApplyFlow }) {
  if (flow.skipRestorePoint) {
    return (
      <div className="flex items-center gap-2 text-sm text-muted-foreground">
        <ShieldOffIcon className="size-4 shrink-0" aria-hidden />
        No restore point. History can still undo each change.
      </div>
    )
  }
  if (flow.phase === "starting") {
    return (
      <div className="flex items-center gap-2 text-sm">
        <Spinner className="text-primary" /> Starting
      </div>
    )
  }
  if (flow.phase === "restorePoint") {
    return (
      <div className="flex items-center gap-2 text-sm">
        <Spinner className="text-primary" /> Creating a restore point
      </div>
    )
  }
  // A run with nothing to change makes none, and the host then sends no restore point event.
  if (!flow.log.some((line) => line.progress === null)) return null
  return (
    <div className="flex items-center gap-2 text-sm text-muted-foreground">
      <ShieldCheckIcon className="size-4 shrink-0 text-success" aria-hidden />
      Restore point saved
    </div>
  )
}

/** Restarts Windows after one confirmation; Windows still lets each open app ask to save first. */
function RestartNow({
  changingNotice,
  requesting,
  again,
  checklistNext,
  onRestart,
}: {
  changingNotice: string
  requesting: boolean
  /** Windows took a restart already; an app with unsaved work may have held it up. */
  again: boolean
  /** Setup ran: the checklist comes next, once Windows is back. */
  checklistNext: boolean
  onRestart: () => void
}) {
  return (
    <AlertDialog>
      {/* Stays focusable while the request goes out, so the dialog can hand focus back to it. */}
      <AlertDialogTrigger
        render={
          <ChangeButton
            size="lg"
            disabled={requesting}
            focusableWhenDisabled
            changingNotice={changingNotice}
          />
        }
      >
        {requesting && <Spinner data-icon="inline-start" />}
        {again ? "Restart again" : "Restart now"}
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Restart Windows now?</AlertDialogTitle>
          <AlertDialogDescription>
            Windows asks every open app to close, so save your work first.
            {checklistNext &&
              " When it's back, open the checklist in Zeroframe for what it can't do."}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogCancel variant="default" onClick={onRestart}>
            Restart now
          </AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

function RetryWithoutRestorePoint({
  changingNotice,
}: {
  changingNotice: string
}) {
  return (
    <AlertDialog>
      <AlertDialogTrigger
        render={<ChangeButton size="lg" changingNotice={changingNotice} />}
      >
        Apply without restore point
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Apply without a restore point?</AlertDialogTitle>
          <AlertDialogDescription>
            Windows couldn't save one, so there's no restore point to go back
            to. History can still undo each change Zeroframe makes.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogCancel
            variant="default"
            onClick={retryWithoutRestorePoint}
          >
            Apply without restore point
          </AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

function ResultIcon({
  status,
}: {
  /** undefined: waiting. notRun: the run ended without reaching it. */
  status: TweakStepStatus | "undone" | "notRun" | undefined
}) {
  switch (status) {
    case "done":
      return <StatusIcon status="ok" label="Done" />
    case "failed":
      return <StatusIcon status="failed" label="Failed" />
    case "running":
      return <Spinner aria-label="Running" className="text-primary" />
    case "skipped":
      return (
        <MinusCircleIcon
          role="img"
          aria-label="Skipped"
          className="size-4 shrink-0 text-muted-foreground"
        />
      )
    case "undone":
      return (
        <RotateCcwIcon
          role="img"
          aria-label="Undone"
          className="size-4 shrink-0 text-muted-foreground"
        />
      )
    case "notRun":
      return (
        <CircleSlashIcon
          role="img"
          aria-label="Not run"
          className="size-4 shrink-0 text-muted-foreground"
        />
      )
    default:
      return (
        <CircleDashedIcon
          role="img"
          aria-label="Waiting"
          className="size-4 shrink-0 text-muted-foreground"
        />
      )
  }
}

function ApplyLog({
  flow,
  titleOf,
}: {
  flow: ApplyFlow
  titleOf: (id: string) => string
}) {
  const time = new Intl.DateTimeFormat(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  })

  return (
    <Collapsible className="rounded-xl border border-border bg-card">
      <CollapsibleTrigger
        render={
          <Button
            variant="ghost"
            className="group/log h-10 w-full justify-between rounded-xl px-4 text-[13px] font-medium text-foreground-secondary"
          />
        }
      >
        Log · {plural(flow.log.length, "line")}
        <ChevronDownIcon
          className="transition-transform duration-(--motion-fast) group-data-panel-open/log:rotate-180"
          aria-hidden
        />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <ol className="max-h-64 overflow-y-auto border-t border-border px-4 py-3 font-mono text-xs leading-relaxed">
          {flow.log.length === 0 && (
            <li className="text-muted-foreground">No entries yet</li>
          )}
          {flow.log.map(({ at, progress }, index) => (
            <li key={index} className="grid grid-cols-[auto_64px_1fr] gap-x-3">
              <span className="text-muted-foreground tabular-nums">
                {time.format(at)}
              </span>
              {progress ? (
                <>
                  <span
                    className={cn(
                      progress.status === "done" && "text-success",
                      progress.status === "failed" && "text-danger",
                      (progress.status === "running" ||
                        progress.status === "skipped") &&
                        "text-muted-foreground"
                    )}
                  >
                    {statusText[progress.status]}
                  </span>
                  <span className="min-w-0 break-words">
                    {titleOf(progress.tweakId)}
                    {progress.message && (
                      <span className="text-muted-foreground">
                        {" "}
                        · {progress.message}
                      </span>
                    )}
                  </span>
                </>
              ) : (
                <>
                  <span className="text-muted-foreground">Saving</span>
                  <span className="min-w-0 break-words">Restore point</span>
                </>
              )}
            </li>
          ))}
        </ol>
      </CollapsibleContent>
    </Collapsible>
  )
}
