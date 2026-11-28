import * as React from "react"
import {
  ChevronDownIcon,
  FileArchiveIcon,
  RotateCcwIcon,
  ShieldCheckIcon,
  TriangleAlertIcon,
} from "lucide-react"

import type { HistoryBatch, HistoryTweak } from "@/bridge"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
import { ExplorerNotice } from "@/components/explorer-notice"
import { LeftOutNotice } from "@/components/left-out-notice"
import { ErrorNotice, LoadingState, Notice, Page } from "@/components/page"
import { RoleBadge } from "@/components/role-badge"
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
import { Spinner } from "@/components/ui/spinner"
import {
  isChanging,
  undoHistory,
  useApplyFlow,
  type HistoryUndo,
} from "@/lib/apply-flow"
import { formatDate, plural, quoted, type RoleVariant } from "@/lib/labels"
import { errorCode, useRpc } from "@/lib/rpc"
import { cn } from "@/lib/utils"

const statusBadge: Record<
  HistoryBatch["status"],
  { label: string; variant: RoleVariant }
> = {
  applied: { label: "Applied", variant: "success" },
  partial: { label: "Partly in effect", variant: "warning" },
  reverted: { label: "Undone", variant: "neutral" },
}

/** Tweak titles a batch shows before "+N more"; the fold below lists them all. */
const SHOWN_TWEAKS = 3

/** How HostMethods words a batch it can't read: "Batch {id} can't be read here: …". Undoing again won't help it. */
const UNREADABLE_BATCH = /^Batch \S+ can't be read here/

/** Codes the host refuses an undo with before it changes anything. */
const REFUSED = new Set([
  "busy",
  "sessionOpen",
  "needsAdmin",
  "notFound",
  "invalidParams",
  "historyChanged",
  "notImplemented",
])

type UndoConfirmation =
  | { kind: "all"; batches: readonly HistoryBatch[] }
  | { kind: "batch"; batch: HistoryBatch; tweak?: HistoryTweak }

export function HistoryScreen() {
  const history = useRpc("history.list")
  const changingId = React.useId()
  const flow = useApplyFlow()
  const undo = flow.historyUndo
  const [confirmation, setConfirmation] = React.useState<UndoConfirmation>()
  // "all", a batch id, or "batch tweak" for one tweak of a batch.
  const busy = undo?.running ? undo.key : undefined
  // Kept until the next undo starts, so it's still here after visiting another screen.
  const result = undo?.running ? undefined : undo
  const resultRef = React.useRef<HTMLDivElement>(null)
  const shownOnMount = React.useRef(result)

  // The Undo button that was pressed can disappear with its batch, so the outcome takes focus. One from an earlier
  // visit doesn't: the heading keeps it.
  React.useEffect(() => {
    if (result && result !== shownOnMount.current) resultRef.current?.focus()
  }, [result])

  const batches = history.data ?? []
  const inEffect = batches.filter((batch) => batch.inEffect > 0)
  const undoable = inEffect.filter(
    (batch) => batch.readable && batch.lastEntry !== null
  )
  const confirmedBatches = confirmation
    ? confirmation.kind === "all"
      ? confirmation.batches
      : [confirmation.batch]
    : []
  const confirmedReadable = confirmedBatches.filter(
    (batch) => batch.readable && batch.lastEntry !== null
  )
  const stuck = confirmedBatches.length - confirmedReadable.length
  const confirmedTweak =
    confirmation?.kind === "batch" ? confirmation.tweak : undefined
  const selected = confirmedTweak
    ? new Set([confirmedTweak.id, ...confirmedTweak.undoWith])
    : undefined
  const confirmedTweaks = confirmedReadable.flatMap((batch) =>
    batch.tweaks.filter((tweak) =>
      selected ? selected.has(tweak.id) : tweak.inEffect > 0
    )
  )
  const remaining = confirmedTweaks.reduce(
    (count, tweak) => count + tweak.inEffect,
    0
  )
  const keeps = confirmedTweaks.filter((tweak) => tweak.staysOnUndo)
  const dependents = confirmedTweak
    ? confirmedTweaks.filter((tweak) => tweak.id !== confirmedTweak.id)
    : []
  const needsAdmin = errorCode(history.error) === "needsAdmin"

  function confirmUndo() {
    if (!confirmation) return
    if (confirmation.kind === "all") {
      void undoHistory({
        batches: confirmation.batches.map((batch) => ({
          batchId: batch.id,
          lastEntry: batch.lastEntry,
        })),
      })
    } else if (confirmation.batch.lastEntry !== null) {
      void undoHistory({
        batchId: confirmation.batch.id,
        lastEntry: confirmation.batch.lastEntry,
        ...(confirmation.tweak ? { tweakId: confirmation.tweak.id } : {}),
      })
    }
  }

  return (
    <AlertDialog
      open={confirmation !== undefined}
      onOpenChange={(open) => {
        if (!open) setConfirmation(undefined)
      }}
    >
      <Page
        title="History"
        description="Each batch saved what it changed, so undo restores this PC's own values. Undoing one tweak also leaves it out of setup, but setup runs an undone scan fix again whenever the scan finds the problem."
        actions={
          !needsAdmin && (
            <AlertDialogTrigger
              render={
                <ChangeButton
                  variant="outline"
                  disabled={undoable.length === 0}
                  focusableWhenDisabled
                  changingNotice={changingId}
                />
              }
              onClick={() =>
                setConfirmation({
                  kind: "all",
                  batches: structuredClone(inEffect),
                })
              }
            >
              {busy === "all" && <Spinner data-icon="inline-start" />}
              Undo everything
            </AlertDialogTrigger>
          )
        }
      >
        {!needsAdmin && <ChangingNotice id={changingId} />}
        {result && (
          <div
            ref={resultRef}
            tabIndex={-1}
            className="flex flex-col gap-2 outline-none"
          >
            <UndoOutcome result={result} />
          </div>
        )}

        {needsAdmin ? (
          <Empty className="border border-border bg-card py-10">
            <EmptyHeader>
              <EmptyTitle>History needs administrator rights</EmptyTitle>
              <EmptyDescription>
                Zeroframe keeps its history where only administrators can read
                it. Run Zeroframe as administrator to see and undo changes.
              </EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : history.error && !history.data ? (
          <ErrorNotice>
            Couldn't read the history. {history.error.message}
          </ErrorNotice>
        ) : !history.data ? (
          <LoadingState />
        ) : batches.length === 0 ? (
          <Empty className="border border-border bg-card py-10">
            <EmptyHeader>
              <EmptyTitle>No changes yet</EmptyTitle>
              <EmptyDescription>
                Applied batches show up here with an undo.
              </EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <ol aria-label="Applied batches" className="relative flex flex-col">
            {batches.map((batch, index) => (
              <TimelineEntry
                key={batch.id}
                batch={batch}
                last={index === batches.length - 1}
                busy={busy}
                changingNotice={changingId}
                onUndo={(tweak) =>
                  setConfirmation({
                    kind: "batch",
                    batch: structuredClone(batch),
                    ...(tweak ? { tweak: structuredClone(tweak) } : {}),
                  })
                }
              />
            ))}
          </ol>
        )}
      </Page>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {confirmation?.kind === "all"
              ? "Undo every change?"
              : confirmedTweak
                ? `Undo ${confirmedTweak.title}?`
                : "Undo this batch?"}
          </AlertDialogTitle>
          <AlertDialogDescription>
            Restores the saved values for{" "}
            {plural(remaining, "remaining change")}
            {confirmation?.kind === "all" &&
              ` in ${plural(confirmedReadable.length, "batch", "batches")}, newest first`}
            . Some changes need a restart.
            {stuck > 0 &&
              ` ${plural(stuck, "batch", "batches")} from another Zeroframe version ${stuck === 1 ? "stays as it is" : "stay as they are"}.`}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {confirmedTweak ? (
          dependents.length > 0 && (
            <p className="text-sm">
              Also undoes {quoted(dependents.map((tweak) => tweak.title))},
              which {dependents.length === 1 ? "depends" : "depend"} on{" "}
              {confirmedTweak.title}.
            </p>
          )
        ) : (
          <ul className="max-h-48 list-disc overflow-y-auto pl-4 text-sm">
            {confirmedTweaks.map((tweak, index) => (
              <li key={`${tweak.id} ${index}`}>{tweak.title}</li>
            ))}
          </ul>
        )}
        {keeps.length > 0 && (
          <p className="text-sm">
            Undo leaves {quoted(keeps.map((tweak) => tweak.title))} installed.
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogCancel
            variant="destructive"
            disabled={isChanging(flow) || confirmedReadable.length === 0}
            onClick={confirmUndo}
          >
            {confirmation?.kind === "all" ? "Undo everything" : "Undo"}
          </AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

function UndoOutcome({ result }: { result: HistoryUndo }) {
  if (!result.summary) {
    // Only a refusal means nothing changed; after another error, the batches below show what's still in effect.
    return (
      <ErrorNotice>
        {result.code && REFUSED.has(result.code) && "Nothing was undone. "}
        {result.error}
      </ErrorNotice>
    )
  }
  const {
    succeededDependents,
    failedDependents,
    restored,
    errors,
    leftOut,
    explorer,
    kept,
    otherAccounts,
    rebootRequired,
  } = result.summary
  const unreadable = errors.filter((error) => UNREADABLE_BATCH.test(error))
  const failed = errors.filter((error) => !UNREADABLE_BATCH.test(error))
  return (
    <>
      {/* A kept change, such as a security driver, isn't counted as undone, but had something to undo. */}
      {(restored > 0 ||
        (errors.length === 0 &&
          kept.length === 0 &&
          otherAccounts.length === 0)) && (
        <Notice>
          {restored === 0
            ? "Nothing needed undoing."
            : `${plural(restored, "change")} undone.`}
        </Notice>
      )}
      {kept.map((line) => (
        <Notice key={line}>{line}</Notice>
      ))}
      {rebootRequired && (
        <Notice tone="warning">Restart Windows to finish undoing.</Notice>
      )}
      {succeededDependents.length > 0 && (
        <Notice>
          Dependent undo completed:{" "}
          {quoted(succeededDependents.map((tweak) => tweak.title))}.
        </Notice>
      )}
      {failedDependents.length > 0 && (
        <Notice tone="warning">
          Dependent tweaks still need undo:{" "}
          {quoted(failedDependents.map((tweak) => tweak.title))}.
        </Notice>
      )}
      {leftOut.length > 0 && <LeftOutNotice tweaks={leftOut} />}
      {explorer && <ExplorerNotice result={explorer} />}
      {/* Undoing again from here can't help these, and putting a value back by hand would put it in the wrong account. */}
      {otherAccounts.length > 0 && (
        <Notice tone="warning">
          <p>
            {plural(otherAccounts.length, "change")}{" "}
            {otherAccounts.length === 1 ? "stays" : "stay"} in effect for
            another account to undo:
          </p>
          <MessageList messages={otherAccounts} />
        </Notice>
      )}
      {failed.length > 0 && (
        <ErrorNotice>
          <p>
            {plural(failed.length, "change")} couldn't be undone. Undo again to
            retry, or put the value back by hand:
          </p>
          <MessageList messages={failed} />
        </ErrorNotice>
      )}
      {unreadable.length > 0 && (
        <Notice>
          <p>
            {unreadable.length === 1
              ? "This batch stays as it is. Use the Zeroframe version that wrote it, or the restore point:"
              : "These batches stay as they are. Use the Zeroframe version that wrote them, or the restore point:"}
          </p>
          <MessageList messages={unreadable} />
        </Notice>
      )}
    </>
  )
}

function MessageList({ messages }: { messages: readonly string[] }) {
  return (
    <ul className="mt-1 flex list-disc flex-col gap-0.5 pl-4">
      {messages.map((message, index) => (
        <li key={index} className="break-words">
          {message}
        </li>
      ))}
    </ul>
  )
}

function TimelineEntry({
  batch,
  last,
  busy,
  changingNotice,
  onUndo,
}: {
  batch: HistoryBatch
  last: boolean
  busy: string | undefined
  changingNotice: string
  onUndo: (tweak?: HistoryTweak) => void
}) {
  const reverted = batch.status === "reverted"
  const badge = statusBadge[batch.status]
  const date = formatDate(batch.appliedAt)
  const canUndo =
    batch.readable && batch.lastEntry !== null && batch.inEffect > 0
  const undoing = busy === batch.id || busy === "all"
  const moreTweaks = batch.tweaks.length - SHOWN_TWEAKS
  const keeps = staysInstalled(batch)

  return (
    <li className="relative grid grid-cols-[20px_1fr] gap-x-3">
      <div className="flex flex-col items-center" aria-hidden>
        <span
          className={cn(
            "mt-[18px] size-2.5 shrink-0 rounded-full border-2",
            reverted
              ? "border-control bg-background"
              : "border-primary bg-primary"
          )}
        />
        {!last && <span className="w-px flex-1 bg-border" />}
      </div>
      <div className="pb-4">
        <div
          className={cn(
            "flex flex-col rounded-xl border border-border bg-card",
            reverted && "bg-transparent"
          )}
        >
          <div className="flex items-start gap-3 px-4 py-3">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <span className="text-sm font-medium">
                  <time dateTime={batch.appliedAt}>{date}</time>
                </span>
                <span className="text-[13px] text-muted-foreground">
                  · {plural(batch.changes, "change")}
                </span>
                <RoleBadge variant={badge.variant}>{badge.label}</RoleBadge>
                {batch.restorePoint && (
                  <RoleBadge variant="neutral">Restore point</RoleBadge>
                )}
              </div>
              {batch.readable ? (
                <span className="text-[13px] text-muted-foreground">
                  {batch.tweaks
                    .slice(0, SHOWN_TWEAKS)
                    .map((tweak) => tweak.title)
                    .join(", ")}
                  {moreTweaks > 0 && `, +${moreTweaks} more`}
                </span>
              ) : batch.inEffect > 0 ? (
                <span className="text-[13px] text-muted-foreground">
                  Another Zeroframe version wrote this batch, so it can't be
                  undone here. Use that version, or the restore point.
                </span>
              ) : (
                <span className="text-[13px] text-muted-foreground">
                  Written by another Zeroframe version
                </span>
              )}
              {canUndo && batch.undoFailed > 0 && (
                <span className="flex items-start gap-1.5 text-[13px] text-muted-foreground">
                  <TriangleAlertIcon
                    className="mt-0.5 size-3.5 shrink-0 text-warning"
                    aria-hidden
                  />
                  {plural(batch.undoFailed, "change")} couldn't be put back.
                  Undo to retry.
                </span>
              )}
              {canUndo && keeps.length > 0 && (
                <span className="flex items-start gap-1.5 text-[13px] text-muted-foreground">
                  <ShieldCheckIcon
                    className="mt-0.5 size-3.5 shrink-0 text-success"
                    aria-hidden
                  />
                  Undo leaves {quoted(keeps.map((tweak) => tweak.title))}{" "}
                  installed.
                </span>
              )}
              {batch.backupFolder !== null && (
                <BackupFolder folder={batch.backupFolder} />
              )}
            </div>
            {canUndo && (
              <AlertDialogTrigger
                render={
                  <ChangeButton
                    variant="ghost"
                    size="sm"
                    focusableWhenDisabled
                    changingNotice={changingNotice}
                    aria-label={`Undo batch from ${date}`}
                  />
                }
                onClick={() => onUndo()}
              >
                {undoing ? (
                  <Spinner data-icon="inline-start" />
                ) : (
                  <RotateCcwIcon data-icon="inline-start" />
                )}
                Undo
              </AlertDialogTrigger>
            )}
          </div>
          {batch.readable && batch.tweaks.length > 1 && (
            <BatchTweaks
              batch={batch}
              busy={busy}
              changingNotice={changingNotice}
              onUndo={onUndo}
            />
          )}
        </div>
      </div>
    </li>
  )
}

/** Where the registry values the batch replaced are, as a .reg file: to read, or to import by hand when undo can't run. */
function BackupFolder({ folder }: { folder: string }) {
  return (
    <span className="flex items-start gap-1.5 text-[13px] text-muted-foreground">
      <FileArchiveIcon className="mt-0.5 size-3.5 shrink-0" aria-hidden />
      <span className="min-w-0">
        Registry backup:{" "}
        <span className="font-mono text-xs break-all select-all">{folder}</span>
      </span>
    </span>
  )
}

/** Each tweak of a batch with its own undo, folded away: most undos are of the whole batch. */
function BatchTweaks({
  batch,
  busy,
  changingNotice,
  onUndo,
}: {
  batch: HistoryBatch
  busy: string | undefined
  changingNotice: string
  onUndo: (tweak: HistoryTweak) => void
}) {
  return (
    <Collapsible className="border-t border-border">
      <CollapsibleTrigger
        render={
          <Button
            variant="ghost"
            size="sm"
            className="group/tweaks h-9 w-full justify-between rounded-none rounded-b-xl px-4 text-[13px] font-normal text-muted-foreground"
          />
        }
      >
        Show {plural(batch.tweaks.length, "tweak")}
        <ChevronDownIcon
          className="transition-transform duration-(--motion-fast) group-data-panel-open/tweaks:rotate-180"
          aria-hidden
        />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <ul className="flex flex-col divide-y divide-border border-t border-border">
          {batch.tweaks.map((tweak) => (
            <li key={tweak.id} className="flex items-center gap-3 px-4 py-2">
              <div className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-[13px]">{tweak.title}</span>
                <span className="text-xs text-muted-foreground">
                  {tweakState(tweak)}
                </span>
              </div>
              {tweak.inEffect > 0 && (
                <AlertDialogTrigger
                  render={
                    <ChangeButton
                      variant="ghost"
                      size="sm"
                      focusableWhenDisabled
                      changingNotice={changingNotice}
                      aria-label={`Undo ${tweak.title}`}
                    />
                  }
                  onClick={() => onUndo(tweak)}
                >
                  {busy === `${batch.id} ${tweak.id}` && (
                    <Spinner data-icon="inline-start" />
                  )}
                  Undo
                </AlertDialogTrigger>
              )}
            </li>
          ))}
        </ul>
      </CollapsibleContent>
    </Collapsible>
  )
}

/** The tweaks of a batch whose security driver undo leaves installed: the host says so only while they're in effect. */
function staysInstalled(batch: HistoryBatch) {
  return batch.tweaks.filter((tweak) => tweak.staysOnUndo)
}

function tweakState(tweak: HistoryTweak) {
  const changes = plural(tweak.changes, "change")
  if (tweak.undoFailed > 0)
    return `${changes} · ${tweak.undoFailed} couldn't be put back`
  if (tweak.staysOnUndo) return `${changes} · stays installed on undo`
  // Undo marks it undone, but the driver stays.
  if (tweak.inEffect === 0 && tweak.kept > 0)
    return `${changes} · kept installed`
  if (tweak.inEffect === 0) return `${changes} · undone`
  if (tweak.inEffect < tweak.changes)
    return `${changes} · ${tweak.inEffect} still in effect`
  return changes
}
