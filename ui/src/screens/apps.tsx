import * as React from "react"
import { LockIcon, SearchIcon } from "lucide-react"

import { bridge } from "@/bridge"
import type {
  AppEntry,
  AppRating,
  Tier,
  TweakDetails,
  TweakSummary,
} from "@/bridge"
import {
  ErrorNotice,
  LoadingState,
  Notice,
  Page,
  RowList,
  Section,
} from "@/components/page"
import { RoleBadge } from "@/components/role-badge"
import { TweakDetailsButton } from "@/components/tweak-details"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
} from "@/components/ui/input-group"
import { ADMIN_NOTICE_ID, useAdminReason } from "@/lib/admin"
import {
  isChanging,
  refreshAfterSelection,
  useApplyFlow,
} from "@/lib/apply-flow"
import {
  blockedNote,
  plural,
  quoted,
  tierLabels,
  type RoleVariant,
} from "@/lib/labels"
import { addPending } from "@/lib/pending"
import { navigate } from "@/lib/router"
import {
  errorMessage,
  refetch,
  updateCached,
  useRpc,
  useRpcEach,
} from "@/lib/rpc"
import { cn } from "@/lib/utils"

const tierVariant: Record<Tier, RoleVariant> = {
  safe: "success",
  moderate: "warning",
  expert: "danger",
}

/** Win11Debloat's rating of another installed package. */
const ratingBadges: Record<AppRating, { label: string; variant: RoleVariant }> =
  {
    safe: { label: "Rated safe", variant: "success" },
    optional: { label: "Rated optional", variant: "warning" },
    unsafe: { label: "Rated unsafe", variant: "danger" },
  }

/** What Review keeps for a pick: tweaks.list leaves out the other app packages, so theirs comes from their details. */
function summaryOf({
  changes,
  evidenceNote,
  undoNote,
  sources,
  dependsOn,
  ...summary
}: TweakDetails): TweakSummary {
  return { ...summary, leftOut: false }
}

const done = (app: AppEntry) => app.state === "applied"

/** Removing it would change something: it's installed, wholly or in part, and Zeroframe can read that. */
const hasWork = (app: AppEntry) =>
  app.state === "notApplied" || app.state === "partial"

const groups: { title: string; test: (app: AppEntry) => boolean }[] = [
  {
    title: "Safe to remove",
    test: (a) => !a.guarded && !done(a) && a.tier === "safe",
  },
  {
    title: "Optional",
    test: (a) => !a.guarded && !done(a) && !a.package && a.tier !== "safe",
  },
  {
    title: "More installed apps",
    test: (a) => !a.guarded && !done(a) && a.package,
  },
  { title: "Already in place", test: (a) => !a.guarded && done(a) },
  { title: "Protected", test: (a) => a.guarded },
]

export function AppsScreen() {
  const apps = useRpc("apps.list")
  const debloat = useRpc("tweaks.list", { profile: "debloat" })
  const [query, setQuery] = React.useState("")
  const [error, setError] = React.useState<string>()
  // What else left or rejoined the selection with the last pick.
  const [also, setAlso] = React.useState<string>()
  const adminReason = useAdminReason()
  // The host saves a selection only after a running change ends, so picks wait for it.
  const changing = isChanging(useApplyFlow())
  const changingId = React.useId()
  const lockedBy = adminReason
    ? ADMIN_NOTICE_ID
    : changing
      ? changingId
      : undefined

  const toDo =
    apps.data?.filter((a) => a.selected && hasWork(a) && a.tweakId) ?? []
  const picked = apps.data?.filter((a) => a.selected).length ?? 0
  const packagePicks = useRpcEach(
    "tweaks.get",
    toDo.flatMap((a) => (a.package && a.tweakId ? [{ id: a.tweakId }] : []))
  )
  const ready = !!debloat.data && packagePicks.every((p) => p.data)

  async function toggle(app: AppEntry, next: boolean) {
    if (!app.tweakId) return
    setError(undefined)
    setAlso(undefined)
    const tweakId = app.tweakId
    try {
      const { alsoLeftOut, alsoBack } = await updateCached(
        "apps.list",
        undefined,
        (list) =>
          list.map((a) =>
            a.tweakId === tweakId ? { ...a, selected: next } : a
          ),
        () => bridge.call("apps.setSelected", { tweakId, selected: next })
      )
      // Keeping an app keeps out the tweaks that only work once it's gone; removing it again brings them back.
      if (alsoLeftOut.length > 0) {
        const one = alsoLeftOut.length === 1
        setAlso(
          `${quoted(alsoLeftOut)} ${one ? "is" : "are"} left out too: ${one ? "it needs" : "they need"} “${app.title}”.`
        )
      } else if (alsoBack.length > 0) {
        setAlso(
          `${quoted(alsoBack)} ${alsoBack.length === 1 ? "is" : "are"} back in too.`
        )
      }
      // Only the ticked row changed in place; the rest of what the pick changed comes with the reload.
      refreshAfterSelection()
    } catch (e) {
      setError(errorMessage(e))
      refetch("apps.")
    }
  }

  function review() {
    const ids = new Set(toDo.map((a) => a.tweakId))
    addPending([
      ...(debloat.data?.filter((t) => ids.has(t.id)) ?? []),
      ...packagePicks.flatMap((p) => (p.data ? [summaryOf(p.data)] : [])),
    ])
    navigate("review")
  }

  const q = query.trim().toLowerCase()
  const visible =
    apps.data?.filter(
      (a) =>
        !q ||
        a.title.toLowerCase().includes(q) ||
        a.description.toLowerCase().includes(q) ||
        a.packages.some((name) => name.toLowerCase().includes(q))
    ) ?? []

  return (
    <Page
      title="Apps"
      description={
        apps.data
          ? `${picked} in your selection · ${apps.data.filter((a) => a.guarded).length} protected`
          : "Reading installed packages"
      }
      actions={
        <Button
          size="lg"
          disabled={toDo.length === 0 || !ready}
          onClick={review}
        >
          Review {plural(toDo.length, "change")}
        </Button>
      }
    >
      <InputGroup className="w-full sm:w-72">
        <InputGroupAddon>
          <SearchIcon aria-hidden />
        </InputGroupAddon>
        <InputGroupInput
          type="search"
          placeholder="Search apps"
          aria-label="Search apps"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
      </InputGroup>

      {adminReason && (
        <Notice>
          Showing the default selection. Run Zeroframe as administrator to
          choose which apps go.
        </Notice>
      )}
      {lockedBy === changingId && (
        <Notice id={changingId}>
          Changes are running. Edit the selection when they finish.
        </Notice>
      )}
      {/* Always mounted, so screen readers hear what else left or rejoined the selection; takes no room while empty. */}
      <div role="status" className="-mt-6">
        {also && (
          <div className="mt-6">
            <Notice>{also}</Notice>
          </div>
        )}
      </div>
      {error && <ErrorNotice>{error}</ErrorNotice>}
      {apps.error && <ErrorNotice>{apps.error.message}</ErrorNotice>}
      {!apps.data && !apps.error && <LoadingState />}

      {groups.map(({ title, test }) => {
        const list = visible.filter(test)
        if (list.length === 0) return null
        return (
          <Section key={title} title={title} aside={list.length}>
            <RowList label={title}>
              {list.map((app) => (
                <AppRow
                  key={app.tweakId ?? (app.packages.join(" ") || app.title)}
                  app={app}
                  lockedBy={lockedBy}
                  onToggle={toggle}
                />
              ))}
            </RowList>
          </Section>
        )
      })}

      {apps.data && visible.length === 0 && (
        <p className="px-1 text-sm text-muted-foreground">
          No apps match “{query}”.
        </p>
      )}
    </Page>
  )
}

function AppRow({
  app,
  lockedBy,
  onToggle,
}: {
  app: AppEntry
  /** The id of the notice saying why the selection can't change now (no admin, or a change running). */
  lockedBy: string | undefined
  onToggle: (app: AppEntry, selected: boolean) => void
}) {
  const nameId = React.useId()
  const detailId = React.useId()
  const badge =
    app.guarded || !app.tier
      ? { label: "Protected", variant: "neutral" as const }
      : app.package
        ? app.rating
          ? ratingBadges[app.rating]
          : { label: "Not rated", variant: "neutral" as const }
        : { label: tierLabels[app.tier], variant: tierVariant[app.tier] }
  // An app Zeroframe can't read or can't remove says so; the run would skip it.
  const note =
    (app.state && blockedNote({ state: app.state, stateReason: null })) ??
    app.reason ??
    (app.state === "partial"
      ? `Partly removed · ${app.description}`
      : app.description)

  return (
    <div
      role="listitem"
      className={cn(
        "flex min-h-12 items-center gap-3 px-4 py-2",
        app.selected && !done(app) && "bg-panel"
      )}
    >
      {app.guarded ? (
        <span className="flex size-4 items-center justify-center text-muted-foreground">
          <LockIcon className="size-3.5" aria-hidden />
        </span>
      ) : (
        // Read-only rather than disabled, so the reason stays reachable by keyboard.
        <Checkbox
          checked={app.selected}
          readOnly={!!lockedBy}
          onCheckedChange={(checked) => onToggle(app, checked)}
          aria-labelledby={nameId}
          aria-describedby={lockedBy ? `${detailId} ${lockedBy}` : detailId}
          className="data-readonly:cursor-not-allowed data-readonly:opacity-50"
        />
      )}
      <div className="flex min-w-0 flex-1 flex-col">
        <span id={nameId} className="truncate text-sm font-medium">
          {app.title}
        </span>
        <span
          id={detailId}
          className="truncate text-[13px] text-muted-foreground"
          title={app.packages.join(", ") || undefined}
        >
          {note}
        </span>
      </div>
      <RoleBadge variant={badge.variant}>{badge.label}</RoleBadge>
      {app.tweakId && <TweakDetailsButton id={app.tweakId} title={app.title} />}
    </div>
  )
}
