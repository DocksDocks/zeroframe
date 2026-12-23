import * as React from "react"
import { SearchIcon } from "lucide-react"

import { bridge } from "@/bridge"
import type { Evidence, ProfileId, TweakSummary } from "@/bridge"
import { ChangingNotice } from "@/components/change-button"
import {
  ErrorNotice,
  LiveNotice,
  LoadingState,
  Page,
  RowList,
  Section,
} from "@/components/page"
import { PendingBar } from "@/components/pending-bar"
import { TweakRow } from "@/components/tweak-row"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
} from "@/components/ui/input-group"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { refreshAfterSelection } from "@/lib/apply-flow"
import { acknowledgeExpert, useExpertAcknowledged } from "@/lib/expert"
import {
  categoryLabel,
  evidenceLabels,
  evidenceOrder,
  groupByCategory,
  profileLabels,
  quoted,
} from "@/lib/labels"
import { setActiveProfile, useActiveProfile } from "@/lib/optimize-view"
import { usePending } from "@/lib/pending"
import { href } from "@/lib/router"
import { errorMessage, updateCached, useRpc } from "@/lib/rpc"

const profiles: ProfileId[] = ["debloat", "competitive", "expert"]

const profileNotes: Record<ProfileId, string> = {
  debloat: "Privacy, bloat, ads and AI. Your keep list stays.",
  competitive: "Safe and recommended for this hardware.",
  expert: "Each item is opt-in. Read Details first.",
}

function matches(tweak: TweakSummary, query: string) {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return [tweak.title, tweak.description, categoryLabel(tweak.category)].some(
    (text) => text.toLowerCase().includes(q)
  )
}

export function OptimizeScreen() {
  const profile = useActiveProfile()
  const acknowledged = useExpertAcknowledged()
  const [askExpert, setAskExpert] = React.useState(false)
  const [query, setQuery] = React.useState("")
  const deferredQuery = React.useDeferredValue(query)
  const [evidence, setEvidence] = React.useState<Evidence[]>([])
  const searchRef = React.useRef<HTMLInputElement>(null)

  function changeProfile(value: ProfileId) {
    if (value === "expert" && !acknowledged) {
      setAskExpert(true)
      return
    }
    setActiveProfile(value)
  }

  function clearFilters() {
    // The button goes with the empty state, so focus moves to the search box.
    searchRef.current?.focus()
    setQuery("")
    setEvidence([])
  }

  return (
    <Page
      title="Optimize"
      description="Nothing changes until you review and apply."
    >
      <Tabs
        value={profile}
        onValueChange={(value) => changeProfile(value as ProfileId)}
      >
        <div className="flex flex-wrap items-center justify-between gap-3">
          <TabsList aria-label="Profile">
            {profiles.map((p) => (
              <TabsTrigger key={p} value={p} className="px-3">
                {profileLabels[p]}
              </TabsTrigger>
            ))}
          </TabsList>
          <InputGroup className="w-full sm:w-64">
            <InputGroupAddon>
              <SearchIcon aria-hidden />
            </InputGroupAddon>
            <InputGroupInput
              ref={searchRef}
              type="search"
              placeholder="Search tweaks"
              aria-label="Search tweaks"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </InputGroup>
        </div>

        <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-2">
          <span className="text-[13px] text-muted-foreground">Evidence</span>
          <ToggleGroup
            multiple
            value={evidence}
            onValueChange={(value) => setEvidence(value as Evidence[])}
            aria-label="Filter by evidence"
            variant="outline"
            size="sm"
            spacing={1}
            className="flex-wrap"
          >
            {evidenceOrder.map((e) => (
              <ToggleGroupItem
                key={e}
                value={e}
                className="rounded-full border-border px-3 text-muted-foreground aria-pressed:border-control aria-pressed:bg-secondary aria-pressed:text-foreground"
              >
                {evidenceLabels[e].label}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>

        {profiles.map((p) => (
          <TabsContent key={p} value={p} className="mt-3 flex flex-col gap-6">
            {p === profile && (
              <ProfileTweaks
                profile={p}
                query={deferredQuery}
                evidence={evidence}
                onClearFilters={clearFilters}
              />
            )}
          </TabsContent>
        ))}
      </Tabs>

      <PendingBar />

      <AlertDialog open={askExpert} onOpenChange={setAskExpert}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Show expert tweaks?</AlertDialogTitle>
            <AlertDialogDescription>
              These can lower security or stability, and some are untested with
              Vanguard. Each stays off until you switch it on.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                acknowledgeExpert()
                setActiveProfile("expert")
                setAskExpert(false)
              }}
            >
              Show expert tweaks
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Page>
  )
}

function ProfileTweaks({
  profile,
  query,
  evidence,
  onClearFilters,
}: {
  profile: ProfileId
  query: string
  evidence: Evidence[]
  onClearFilters: () => void
}) {
  const { data, error } = useRpc("tweaks.list", { profile })
  const pending = usePending()
  // The tweak being added back to setup, and what came of the last one.
  const [adding, setAdding] = React.useState<string>()
  const [added, setAdded] = React.useState<string>()
  const [addError, setAddError] = React.useState<string>()
  const changingId = React.useId()

  const addToSetup = React.useCallback(
    async (tweak: TweakSummary) => {
      setAdding(tweak.id)
      setAdded(undefined)
      setAddError(undefined)
      try {
        const { alsoBack } = await updateCached(
          "tweaks.list",
          { profile },
          (list) =>
            list.map((t) => (t.id === tweak.id ? { ...t, leftOut: false } : t)),
          () => bridge.call("tweaks.select", { id: tweak.id })
        )
        // What it needs, or what leaving it out left out, is back with it.
        setAdded(
          `${quoted([tweak.title, ...alsoBack])} ${alsoBack.length === 0 ? "is" : "are"} back in setup.`
        )
      } catch (e) {
        setAddError(errorMessage(e))
      } finally {
        setAdding(undefined)
      }
      refreshAfterSelection()
    },
    [profile]
  )

  // App removals are picked on the Apps screen, which edits the saved selection.
  const hasApps = React.useMemo(
    () => data?.some((t) => t.category === "apps") ?? false,
    [data]
  )
  const visible = React.useMemo(
    () =>
      data
        ? data.filter(
            (t) =>
              t.category !== "apps" &&
              (evidence.length === 0 || evidence.includes(t.evidence)) &&
              matches(t, query)
          )
        : [],
    [data, evidence, query]
  )
  const groups = React.useMemo(() => groupByCategory(visible), [visible])

  if (!data) {
    return error ? <ErrorNotice>{error.message}</ErrorNotice> : <LoadingState />
  }

  const offersAdd = visible.some((t) => t.state === "applied" && t.leftOut)

  return (
    <>
      <p className="-mt-1 px-1 text-[13px] text-muted-foreground">
        {profileNotes[profile]}
      </p>
      {error && <ErrorNotice>{error.message}</ErrorNotice>}
      {offersAdd && <ChangingNotice id={changingId} />}
      <LiveNotice message={added} />
      {addError && <ErrorNotice>{addError}</ErrorNotice>}
      {groups.length === 0 ? (
        <Empty className="border border-border bg-card py-10">
          <EmptyHeader>
            <EmptyTitle>No tweaks match</EmptyTitle>
            <EmptyDescription>
              Try another word or evidence filter.
            </EmptyDescription>
          </EmptyHeader>
          <Button variant="outline" onClick={onClearFilters}>
            Clear filters
          </Button>
        </Empty>
      ) : (
        groups.map(([category, items]) => {
          const applied = items.filter((t) => t.state === "applied").length
          const partly = items.filter((t) => t.state === "partial").length
          return (
            <Section
              key={category}
              title={categoryLabel(category)}
              aside={
                applied + partly > 0
                  ? `${applied} of ${items.length} applied${partly > 0 ? `, ${partly} partly` : ""}`
                  : undefined
              }
            >
              <RowList label={categoryLabel(category)}>
                {items.map((tweak) => (
                  <TweakRow
                    key={tweak.id}
                    tweak={tweak}
                    pending={pending.has(tweak.id)}
                    adding={adding === tweak.id}
                    changingNotice={changingId}
                    onAddToSetup={addToSetup}
                  />
                ))}
              </RowList>
            </Section>
          )
        })
      )}
      {hasApps && (
        <Section title={categoryLabel("apps")}>
          <div className="flex items-center gap-3 rounded-xl border border-border bg-card px-4 py-3">
            <span className="min-w-0 flex-1 text-sm text-muted-foreground">
              Pick apps to remove or keep on the Apps screen.
            </span>
            <a
              href={href("apps")}
              className={buttonVariants({ variant: "outline", size: "sm" })}
            >
              Open Apps
            </a>
          </div>
        </Section>
      )}
    </>
  )
}
