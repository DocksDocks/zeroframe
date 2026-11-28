import * as React from "react"
import {
  CircleHelpIcon,
  DownloadIcon,
  Link2Icon,
  RotateCwIcon,
  ShieldAlertIcon,
  ShieldCheckIcon,
  TriangleAlertIcon,
} from "lucide-react"

import { bridge } from "@/bridge"
import type { SetupChoice, SetupPreview } from "@/bridge"
import { BlockersNotice } from "@/components/blockers-notice"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
import { InstallList } from "@/components/install-list"
import { ErrorNotice, LoadingState } from "@/components/page"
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
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { applySetup, refreshAfterSelection } from "@/lib/apply-flow"
import { categoryLabel, groupByCategory, listOf, plural } from "@/lib/labels"
import { navigate } from "@/lib/router"
import { errorMessage, refetch, useRpc, useRpcEach } from "@/lib/rpc"

const SHOWN_PER_CATEGORY = 3

/** "Set up this PC": applies the saved selection after one confirmation, like `zeroframe setup`. */
export function SetupDialog() {
  const [open, setOpen] = React.useState(false)
  const cancelRef = React.useRef<HTMLButtonElement>(null)

  function changeOpen(next: boolean) {
    // The selection or the PC may have changed since the last look.
    if (next) refetch("setup.preview ")
    setOpen(next)
  }

  function apply(preview: SetupPreview, newUsers: boolean) {
    setOpen(false)
    void applySetup(preview, newUsers)
    navigate("review")
  }

  return (
    <AlertDialog open={open} onOpenChange={changeOpen}>
      <AlertDialogTrigger render={<Button size="lg" />}>
        Set up this PC
      </AlertDialogTrigger>
      {/* Three rows: header, body, footer. Only the body's lists scroll, so Apply stays in view. */}
      <AlertDialogContent
        initialFocus={cancelRef}
        className="max-h-[85svh] grid-rows-[auto_minmax(0,1fr)_auto] data-[size=default]:sm:max-w-lg"
      >
        <SetupBody cancelRef={cancelRef} onApply={apply} />
      </AlertDialogContent>
    </AlertDialog>
  )
}

function SetupBody({
  cancelRef,
  onApply,
}: {
  cancelRef: React.Ref<HTMLButtonElement>
  onApply: (preview: SetupPreview, newUsers: boolean) => void
}) {
  const { data, error, loading } = useRpc("setup.preview")
  // Set once the choices are answered: the titles of tweaks a kept feature left out with it, said in the preview.
  const [answered, setAnswered] = React.useState<{
    leftOut: readonly string[]
  }>()

  // Asked once: the answers join the saved selection, so the next preview has no choices left.
  if (data && data.choices.length > 0) {
    return (
      <ChooseStep
        key={data.choices.map((c) => c.id).join(" ")}
        choices={data.choices}
        loading={loading}
        reloadError={loading ? undefined : error}
        cancelRef={cancelRef}
        onAnswered={(leftOut) => setAnswered({ leftOut })}
      />
    )
  }
  return (
    <PreviewStep
      data={data}
      error={error}
      loading={loading}
      leftOut={answered?.leftOut ?? []}
      focusTitle={answered !== undefined}
      cancelRef={cancelRef}
      onApply={onApply}
    />
  )
}

/**
 * The first run's question: which features to keep. Each row is a tweak that takes one away; its switch, on when the
 * feature is gone already or Zeroframe suggests removing it, says whether setup removes it. Every row is answered at
 * once.
 */
function ChooseStep({
  choices,
  loading,
  reloadError,
  cancelRef,
  onAnswered,
}: {
  choices: readonly SetupChoice[]
  loading: boolean
  reloadError: Error | undefined
  cancelRef: React.Ref<HTMLButtonElement>
  onAnswered: (leftOut: readonly string[]) => void
}) {
  const [remove, setRemove] = React.useState(
    () =>
      new Set(
        choices
          .filter((c) => c.state === "applied" || c.suggestRemove)
          .map((c) => c.id)
      )
  )
  const suggests = choices.some((c) => c.suggestRemove)
  // "saving" while the answers go to the host, "answered" while the preview reloads with them.
  const [phase, setPhase] = React.useState<"idle" | "saving" | "answered">(
    "idle"
  )
  const [error, setError] = React.useState<string>()
  const changingId = React.useId()
  const stale = loading || reloadError !== undefined
  const busy = phase !== "idle" || stale
  const shownError = reloadError?.message ?? error

  function toggle(id: string, on: boolean) {
    setRemove((current) => {
      const next = new Set(current)
      if (on) next.add(id)
      else next.delete(id)
      return next
    })
  }

  async function answer() {
    setPhase("saving")
    setError(undefined)
    try {
      const { alsoLeftOut } = await bridge.call("setup.answer", {
        remove: choices.filter((c) => remove.has(c.id)).map((c) => c.id),
        keep: choices.filter((c) => !remove.has(c.id)).map((c) => c.id),
      })
      onAnswered(alsoLeftOut)
      // The preview comes back with the removals in it and no choices; this step stays until it does.
      // Reload first, so an error left from an earlier load never reads as this one failing.
      refreshAfterSelection()
      setPhase("answered")
    } catch (e) {
      setError(errorMessage(e))
      setPhase("idle")
    }
  }

  return (
    <>
      <AlertDialogHeader>
        <AlertDialogTitle>Choose what to keep</AlertDialogTitle>
        <AlertDialogDescription>
          Each of these takes a feature away. Setup removes what's switched on
          and keeps the rest.
          {suggests &&
            " Zeroframe's suggestions start on: switch off what you use."}{" "}
          Zeroframe asks only once: to change your mind later, use the Apps
          screen for apps and Optimize for the others, or undo a removal in
          History.
        </AlertDialogDescription>
      </AlertDialogHeader>

      <div className="flex min-h-0 flex-col gap-4">
        <ChangingNotice id={changingId} />
        {shownError && <ErrorNotice>{shownError}</ErrorNotice>}
        {stale && (
          <p className="text-sm text-muted-foreground">
            Previous choices. Refresh the preview before continuing.
          </p>
        )}
        <div
          role="region"
          aria-label="Features to remove"
          tabIndex={0}
          className="-mx-1 flex min-h-0 flex-col gap-3 overflow-y-auto px-1"
        >
          {groupByCategory(choices).map(([category, items]) => (
            <ChoiceGroup
              key={category}
              title={categoryLabel(category)}
              choices={items}
              remove={remove}
              disabled={busy}
              onToggle={toggle}
            />
          ))}
        </div>
      </div>

      <AlertDialogFooter>
        <AlertDialogCancel ref={cancelRef}>Cancel</AlertDialogCancel>
        {reloadError ? (
          <RetrySetupPreview />
        ) : (
          <ChangeButton
            disabled={busy}
            changingNotice={changingId}
            onClick={() => !busy && void answer()}
          >
            {busy && <Spinner data-icon="inline-start" aria-hidden />}
            Continue
          </ChangeButton>
        )}
      </AlertDialogFooter>
    </>
  )
}

function ChoiceGroup({
  title,
  choices,
  remove,
  disabled,
  onToggle,
}: {
  title: string
  choices: readonly SetupChoice[]
  remove: ReadonlySet<string>
  disabled: boolean
  onToggle: (id: string, on: boolean) => void
}) {
  const id = React.useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-1">
      <h3 id={id} className="text-xs font-medium text-muted-foreground">
        {title}
      </h3>
      <ul className="flex flex-col">
        {choices.map((choice) => (
          <ChoiceRow
            key={choice.id}
            choice={choice}
            on={remove.has(choice.id)}
            disabled={disabled}
            onToggle={onToggle}
          />
        ))}
      </ul>
    </section>
  )
}

function ChoiceRow({
  choice,
  on,
  disabled,
  onToggle,
}: {
  choice: SetupChoice
  on: boolean
  disabled: boolean
  onToggle: (id: string, on: boolean) => void
}) {
  const titleId = React.useId()
  const losesId = React.useId()
  return (
    <li className="flex items-center gap-3 py-1.5">
      <Switch
        checked={on}
        disabled={disabled}
        onCheckedChange={(checked) => onToggle(choice.id, checked)}
        aria-labelledby={titleId}
        aria-describedby={losesId}
      />
      <div className="flex min-w-0 flex-1 flex-col">
        <span id={titleId} className="truncate text-sm font-medium">
          {choice.title}
        </span>
        {/* Keeping a feature that's gone only stops setup removing it again; it doesn't bring it back. */}
        <span id={losesId} className="text-[13px] text-muted-foreground">
          {choice.state === "applied"
            ? `Gone already: ${choice.loses}. Switching off won't bring it back.`
            : `You lose: ${choice.loses}`}
        </span>
      </div>
    </li>
  )
}

function PreviewStep({
  data,
  error,
  loading,
  leftOut,
  focusTitle,
  cancelRef,
  onApply,
}: {
  data: SetupPreview | undefined
  error: Error | undefined
  loading: boolean
  leftOut: readonly string[]
  /** It replaced the choose step, whose button had focus: the title takes it, so the new step is announced. */
  focusTitle: boolean
  cancelRef: React.Ref<HTMLButtonElement>
  onApply: (preview: SetupPreview, newUsers: boolean) => void
}) {
  const changingId = React.useId()
  const titleRef = React.useRef<HTMLHeadingElement>(null)
  // Off unless asked: the Default user's profile is then left as it is.
  const [newUsers, setNewUsers] = React.useState(false)
  const newUsersTitleId = React.useId()
  const newUsersHintId = React.useId()

  React.useEffect(() => {
    if (focusTitle) titleRef.current?.focus()
  }, [focusTitle])
  // Added tweaks are usually in the list already; ones with nothing to do aren't, so read their titles.
  const added = useRpcEach(
    "tweaks.get",
    (data?.addedDependencies ?? []).map((id) => ({ id }))
  )
  const restarts = data?.items.filter((item) => item.requiresReboot) ?? []
  const packages = data?.items.flatMap((item) => item.package ?? []) ?? []
  const hasWork = !!data && data.items.length > 0
  const current = !!data && !loading && !error
  const addedTitles = (data?.addedDependencies ?? []).map(
    (id, index) =>
      data?.items.find((item) => item.id === id)?.title ??
      added[index]?.data?.title ??
      id
  )

  return (
    <>
      <AlertDialogHeader>
        <AlertDialogTitle ref={titleRef} tabIndex={-1} className="outline-none">
          Set up this PC?
        </AlertDialogTitle>
        <AlertDialogDescription>
          {!data
            ? "Checking your selection"
            : data.items.length > 0
              ? workToDo(data)
              : nothingToChange(data)}
        </AlertDialogDescription>
      </AlertDialogHeader>

      {/* When the window is short, the change list and the notes split what's left and scroll, so both stay readable. */}
      <div className="grid min-h-0 auto-rows-[minmax(0,max-content)] gap-4">
        {hasWork && <ChangingNotice id={changingId} />}
        {error && !loading && <ErrorNotice>{error.message}</ErrorNotice>}
        {data && !current && (
          <p className="text-sm text-muted-foreground">
            Previous preview. Refresh it before applying changes.
          </p>
        )}
        {!data && loading && <LoadingState label="Checking your selection" />}

        {hasWork && (
          // Focusable so the list scrolls by keyboard when the window is short.
          <div
            role="region"
            aria-label="Changes by category"
            tabIndex={0}
            className="-mx-1 min-h-0 overflow-y-auto px-1"
          >
            <dl className="grid grid-cols-[minmax(88px,auto)_1fr] gap-x-4 gap-y-1.5 text-sm">
              {groupByCategory(data.items).map(([category, items]) => {
                const extra = items.length - SHOWN_PER_CATEGORY
                return (
                  <React.Fragment key={category}>
                    <dt className="text-muted-foreground">
                      {categoryLabel(category)}
                    </dt>
                    <dd className="min-w-0">
                      {items
                        .slice(0, SHOWN_PER_CATEGORY)
                        .map((item) => item.title)
                        .join(", ")}
                      {extra > 0 && (
                        <span className="text-muted-foreground">
                          , +{extra} more
                        </span>
                      )}
                    </dd>
                  </React.Fragment>
                )
              })}
            </dl>
          </div>
        )}

        {hasWork && (
          // User tweaks' registry changes reach accounts created later, through the Default user's profile or at their
          // first sign-in. Pointer, display refresh, DirectX and game .ini changes don't, so the hint names them.
          <div className="flex items-center gap-3">
            <Switch
              checked={newUsers}
              disabled={!current}
              onCheckedChange={setNewUsers}
              aria-labelledby={newUsersTitleId}
              aria-describedby={newUsersHintId}
            />
            <div className="flex min-w-0 flex-1 flex-col">
              <span id={newUsersTitleId} className="text-sm font-medium">
                Also for new accounts
              </span>
              <span
                id={newUsersHintId}
                className="text-[13px] text-muted-foreground"
              >
                Except mouse, display, DirectX and game settings
              </span>
            </div>
          </div>
        )}

        {data &&
          (hasWork ||
            data.warnings.length > 0 ||
            data.unknown.length > 0 ||
            leftOut.length > 0) && (
            // Focusable like the change list, to scroll by keyboard.
            <div
              role="region"
              aria-label="Notes"
              tabIndex={0}
              className="overflow-y-auto rounded-lg bg-panel"
            >
              <ul className="flex flex-col gap-2 px-3 py-2.5 text-[13px]">
                {hasWork && (
                  <Notice icon={<ShieldCheckIcon className="text-success" />}>
                    Windows saves a restore point first. Undo any batch from
                    History.
                  </Notice>
                )}
                {hasWork && addedTitles.length > 0 && (
                  <Notice icon={<Link2Icon className="text-info" />}>
                    Also applies {listOf(addedTitles)}, which your selection
                    needs.
                  </Notice>
                )}
                {leftOut.length > 0 && (
                  <Notice icon={<Link2Icon className="text-info" />}>
                    Also leaves out {listOf(leftOut)}, which{" "}
                    {leftOut.length === 1 ? "needs" : "need"} a feature you
                    kept.
                  </Notice>
                )}
                {restarts.length > 0 && (
                  <Notice icon={<RotateCwIcon className="text-warning" />}>
                    Needs a restart:{" "}
                    {restarts.map((item) => item.title).join(", ")}
                  </Notice>
                )}
                {packages.length > 0 && (
                  <Notice icon={<DownloadIcon className="text-info" />}>
                    <InstallList packages={packages} />
                  </Notice>
                )}
                {data.memoryIntegrityBlockers.length > 0 && (
                  <Notice icon={<ShieldAlertIcon className="text-warning" />}>
                    <BlockersNotice blockers={data.memoryIntegrityBlockers} />
                  </Notice>
                )}
                {data.unknown.map((item) => (
                  <Notice
                    key={item.id}
                    icon={<CircleHelpIcon className="text-muted-foreground" />}
                  >
                    Can't check, so skipped: {item.title}
                    {item.reason && ` · ${item.reason}`}
                  </Notice>
                ))}
                {data.warnings.map((warning) => (
                  <Notice
                    key={warning}
                    icon={<TriangleAlertIcon className="text-warning" />}
                  >
                    {warning}
                  </Notice>
                ))}
              </ul>
            </div>
          )}
      </div>

      <AlertDialogFooter>
        <AlertDialogCancel ref={cancelRef}>
          {hasWork ? "Cancel" : "Close"}
        </AlertDialogCancel>
        {error && !loading ? (
          <RetrySetupPreview />
        ) : (
          hasWork && (
            <ChangeButton
              disabled={!current}
              changingNotice={changingId}
              onClick={() => current && onApply(data, newUsers)}
            >
              Apply {plural(data.changeCount, "change")}
            </ChangeButton>
          )
        )}
      </AlertDialogFooter>
    </>
  )
}

function RetrySetupPreview() {
  return (
    <Button onClick={() => refetch("setup.preview ")}>Retry preview</Button>
  )
}

/** What will run: the selection's tweaks and, apart from them, the scan's fixes that join the same batch. */
function workToDo(preview: SetupPreview) {
  const fixes = preview.items.filter((item) => item.category === "scan").length
  const tweaks = preview.items.length - fixes
  const parts = [
    tweaks > 0 && `${plural(tweaks, "tweak")} from your selection`,
    fixes > 0 && plural(fixes, "scan fix", "scan fixes"),
  ].filter((part) => typeof part === "string")
  return `${plural(preview.changeCount, "change")} in ${listOf(parts)}.`
}

/** Why nothing will run: what's already in place, what can't be checked, and what doesn't apply. */
function nothingToChange(preview: SetupPreview) {
  const { alreadyApplied, unknown, notApplicable } = preview
  if (unknown.length === 0 && notApplicable === 0)
    return "Everything in your selection is already in place."
  const counts = [
    alreadyApplied > 0 && `${alreadyApplied} already in place`,
    unknown.length > 0 && `${unknown.length} can't be checked`,
    notApplicable > 0 &&
      `${notApplicable} ${notApplicable === 1 ? "doesn't" : "don't"} apply`,
  ]
  return `Nothing to change: ${counts.filter(Boolean).join(" · ")}.`
}

function Notice({
  icon,
  children,
}: {
  icon: React.ReactElement
  children: React.ReactNode
}) {
  return (
    <li className="flex items-start gap-2">
      <span className="mt-0.5 flex shrink-0 [&_svg]:size-3.5" aria-hidden>
        {icon}
      </span>
      <span className="min-w-0">{children}</span>
    </li>
  )
}
