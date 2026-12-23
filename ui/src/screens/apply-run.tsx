import * as React from "react"
import {
  ChevronDownIcon,
  CircleDashedIcon,
  CircleSlashIcon,
  MinusCircleIcon,
  RotateCcwIcon,
  ShieldCheckIcon,
  ShieldOffIcon,
} from "lucide-react"

import { bridge } from "@/bridge"
import type {
  ApplyProgress,
  HistoryBatch,
  TweakStepStatus,
  TweaksListParams,
} from "@/bridge"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
import { ExplorerNotice } from "@/components/explorer-notice"
import { ErrorNotice, Notice, Page, RowList, Section } from "@/components/page"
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
  Progress,
  ProgressLabel,
  ProgressValue,
} from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import { UndoOutcomeNotices } from "@/components/undo-outcome"
import {
  isChanging,
  isRunning,
  resetApply,
  retryWithoutRestorePoint,
  undoApply,
  type ApplyFlow,
} from "@/lib/apply-flow"
import { plural, quoted } from "@/lib/labels"
import { navigate } from "@/lib/router"
import { errorMessage, useRpcEach } from "@/lib/rpc"
import { cn } from "@/lib/utils"

export function stageOf({ phase, undo }: ApplyFlow) {
  if (isRunning(phase)) return "running"
  if (undo?.running) return "undoing"
  return undo?.summary ? "undone" : phase
}

const statusText: Record<TweakStepStatus, string> = {
  running: "Running",
  done: "Done",
  failed: "Failed",
  skipped: "Skipped",
}

const logTimeFormat = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
})

/** How far the run is, counting the same results the list shows. */
function progressOf(itemCount: number, results: readonly ApplyProgress[]) {
  return {
    settled: results.filter((r) => r.status !== "running").length,
    total: Math.max(itemCount, results.length),
  }
}

/** Title, one-line summary and what a screen reader hears, for each stage of a run. */
function describe(flow: ApplyFlow, results: readonly ApplyProgress[]) {
  const { phase, finished, undo } = flow
  const { settled, total } = progressOf(flow.items.length, results)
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

export function ApplyRun({ flow }: { flow: ApplyFlow }) {
  const { phase, finished, undo } = flow
  const running = isRunning(phase)
  const titleOf = useRunTitles(flow)
  const planned = React.useMemo(
    () => new Set(flow.items.map((item) => item.id)),
    [flow.items]
  )
  // The results the Result list shows: the plan's, then any other tweak the run changed or failed on. A setup run
  // reports its whole selection, and the rest was already in place.
  const results = React.useMemo(
    () =>
      Object.values(flow.results).filter(
        (r) => planned.has(r.tweakId) || r.status !== "skipped"
      ),
    [flow.results, planned]
  )
  const { title, summary } = describe(flow, results)
  const rows = React.useMemo(
    () => [
      ...flow.items.map((item) => ({
        id: item.id,
        title: item.title,
        result: flow.results[item.id],
      })),
      ...results
        .filter((r) => !planned.has(r.tweakId))
        .sort((a, b) => a.index - b.index)
        .map((r) => ({ id: r.tweakId, title: titleOf(r.tweakId), result: r })),
    ],
    [flow.items, flow.results, planned, results, titleOf]
  )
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
  const { settled, total } = progressOf(flow.items.length, results)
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
      description={<span className="tabular-nums">{summary}</span>}
      actions={
        phase === "restorePointFailed" ? (
          <>
            <Button variant="ghost" size="lg" onClick={cancel}>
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
                  <Button
                    variant="ghost"
                    size="lg"
                    onClick={() => setRestartLater(true)}
                  >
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
      {undo?.summary && (
        <UndoOutcomeNotices summary={undo.summary} context="review" />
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
              <Spinner aria-hidden /> Restoring saved values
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
                  <ProgressValue className="tabular-nums">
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
                  <span className="text-[13px] wrap-break-word text-muted-foreground">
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
            size="lg"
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
          {preview?.loading ? "Loading the saved changes" : ""}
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
          <Notice>Changes are running. Try again when they finish.</Notice>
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
  const planTitles = React.useMemo(
    () => new Map(flow.items.map((item) => [item.id, item.title])),
    [flow.items]
  )
  const outside = React.useMemo(
    () => Object.keys(flow.results).some((id) => !planTitles.has(id)),
    [flow.results, planTitles]
  )
  const lists = useRpcEach("tweaks.list", outside ? CATALOG : [])
  const titles = React.useMemo(() => {
    if (!outside) return planTitles
    const map = new Map(planTitles)
    for (const { data } of lists) {
      for (const tweak of data ?? []) {
        if (!map.has(tweak.id)) map.set(tweak.id, tweak.title)
      }
    }
    return map
  }, [outside, planTitles, lists])
  return React.useCallback((id: string) => titles.get(id) ?? id, [titles])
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
        <Spinner className="text-primary" aria-hidden /> Starting
      </div>
    )
  }
  if (flow.phase === "restorePoint") {
    return (
      <div className="flex items-center gap-2 text-sm">
        <Spinner className="text-primary" aria-hidden /> Creating a restore
        point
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
        {requesting && <Spinner data-icon="inline-start" aria-hidden />}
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
  return (
    <Collapsible className="rounded-xl border border-border bg-card">
      <CollapsibleTrigger
        render={
          <Button
            variant="ghost"
            className="group/log h-10 w-full justify-between rounded-xl px-4 text-[13px] font-medium text-foreground-secondary tabular-nums data-panel-open:rounded-b-none"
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
                {logTimeFormat.format(at)}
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
                  <span className="min-w-0 wrap-break-word">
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
                  <span className="min-w-0 wrap-break-word">Restore point</span>
                </>
              )}
            </li>
          ))}
        </ol>
      </CollapsibleContent>
    </Collapsible>
  )
}
