import * as React from "react"
import { CircleCheckIcon } from "lucide-react"

import type { ScanFinding, SystemInfo, TweakSummary } from "@/bridge"
import { ChangeButton, ChangingNotice } from "@/components/change-button"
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
import { SetupDialog } from "@/components/setup-dialog"
import { StatusIcon, statusOf } from "@/components/status-icon"
import { DetailField, SourceLinks } from "@/components/tweak-details"
import { Button } from "@/components/ui/button"
import {
  createDialogHandle,
  Dialog,
  DialogTrigger,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { fixFindings } from "@/lib/apply-flow"
import { listOf, plural, severityBadges } from "@/lib/labels"
import { navigate } from "@/lib/router"
import { refetch, useRpc } from "@/lib/rpc"

/** One dialog for every finding; each Details button is a detached trigger carrying its finding. */
const findingHandle = createDialogHandle<ScanFinding>()

const hz = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 })

/** How Scanner words a check it skipped for lack of rights: "{check}: needs admin". */
const NEEDS_ADMIN = ": needs admin"

export function OverviewScreen() {
  const info = useRpc("system.getInfo")
  const competitive = useRpc("tweaks.list", { profile: "competitive" })
  const debloat = useRpc("tweaks.list", { profile: "debloat" })
  const scan = useRpc("scan.run")
  const games = useRpc("games.list")
  const changingId = React.useId()

  const findings = scan.data?.findings ?? []
  const issues = findings.filter((f) => f.severity !== "placebo").length
  const idle = findings.length - issues
  const skipped = scan.data?.skipped ?? []
  const skippedForAdmin = skipped.every((s) => s.endsWith(NEEDS_ADMIN))
  const scanCurrent = !scan.loading && !scan.error
  const scanComplete = scanCurrent && skipped.length === 0
  const scanSummary = [
    scanComplete
      ? null
      : issues > 0
        ? plural(issues, "issue")
        : "No issues in completed checks",
    idle > 0
      ? `${plural(idle, "setting")} ${idle === 1 ? "does" : "do"} nothing`
      : null,
    skipped.length > 0
      ? `${plural(skipped.length, "check")} ${skippedForAdmin ? (skipped.length === 1 ? "needs admin" : "need admin") : "skipped"}`
      : null,
  ]
    .filter(Boolean)
    .join(" · ")
  const playing = games.data?.find((g) => g.running)

  function fix(finding: ScanFinding) {
    void fixFindings([finding])
    navigate("review")
  }

  return (
    <Page
      title="Overview"
      description={
        info.data
          ? osLine(info.data.os)
          : info.error
            ? "Couldn't read Windows"
            : "Reading this PC"
      }
      actions={<SetupDialog />}
    >
      {info.data?.otherAccount && (
        <Notice tone="warning">{info.data.otherAccount}</Notice>
      )}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <TweaksTile competitive={competitive} debloat={debloat} />
        <Tile label="Scan" loading={!scan.data && scan.loading}>
          {!scan.data ? (
            <TileCaption>Couldn't scan. Try Scan again.</TileCaption>
          ) : (
            <>
              <TileValue>
                {scan.loading
                  ? "Scanning"
                  : scan.error
                    ? "Previous scan"
                    : !scanComplete
                      ? "Partial scan"
                      : issues === 0
                        ? "Clean"
                        : plural(issues, "issue")}
              </TileValue>
              <TileCaption>{scanSummary || "Nothing to fix"}</TileCaption>
            </>
          )}
        </Tile>
        <Tile label="Vanguard readiness" loading={!info.data && !info.error}>
          {info.data ? (
            <ul className="mt-1 flex flex-col gap-1 text-[13px]">
              <Readiness label="TPM 2.0" value={info.data.vanguard.tpm} />
              <Readiness
                label="Secure Boot"
                value={info.data.vanguard.secureBoot}
              />
              <Readiness
                label="Memory integrity"
                value={info.data.vanguard.hvci}
              />
              <Readiness
                label="Vanguard"
                value={info.data.vanguard.serviceInstalled}
                states={["installed", "not installed"]}
              />
            </ul>
          ) : (
            <TileCaption>Couldn't read this PC.</TileCaption>
          )}
        </Tile>
        <Tile label="Game session" loading={!games.data && !games.error}>
          {!games.data ? (
            <>
              <TileValue>Unavailable</TileValue>
              <TileCaption>{games.error?.message}</TileCaption>
            </>
          ) : games.data.length === 0 ? (
            <TileCaption>Game sessions come in a later version.</TileCaption>
          ) : (
            <>
              <TileValue>{playing ? playing.displayName : "Idle"}</TileValue>
              <TileCaption>
                {playing
                  ? `Running · ${plural(playing.sessionActions.filter((a) => a.enabled).length, "action")} on`
                  : "No game running"}
              </TileCaption>
            </>
          )}
        </Tile>
      </div>

      <Section title="This PC">
        {info.error && <ErrorNotice>{info.error.message}</ErrorNotice>}
        {info.data ? (
          <Specs info={info.data} />
        ) : (
          !info.error && <LoadingState />
        )}
      </Section>

      <Section
        title="Scan findings"
        aside={
          <Button
            variant="ghost"
            size="sm"
            onClick={() => refetch("scan.")}
            disabled={scan.loading}
          >
            {scan.loading && <Spinner aria-hidden data-icon="inline-start" />}
            Scan again
          </Button>
        }
      >
        {scan.error && <ErrorNotice>{scan.error.message}</ErrorNotice>}
        <ChangingNotice id={changingId} />
        {scan.data && !scanCurrent && (
          <Notice>Showing results from the previous scan.</Notice>
        )}
        {!scan.data ? (
          !scan.error && <LoadingState label="Scanning" />
        ) : (
          <RowList label="Scan findings">
            {issues === 0 && (
              <div
                role="listitem"
                className="flex items-center gap-3 px-4 py-3 text-sm"
              >
                {scanComplete && (
                  <CircleCheckIcon
                    className="size-4 text-success"
                    aria-hidden
                  />
                )}
                {scanComplete
                  ? "No harmful tweaks found"
                  : "No harmful tweaks in completed checks"}
              </div>
            )}
            {findings.map((finding) => (
              <FindingRow
                key={finding.id}
                finding={finding}
                changingNotice={changingId}
                onFix={fix}
              />
            ))}
          </RowList>
        )}
        {skipped.length > 0 && (
          <p className="px-1 text-[13px] text-muted-foreground">
            {skippedForAdmin
              ? `Not checked without admin: ${listOf(skipped.map((s) => s.slice(0, -NEEDS_ADMIN.length)))}.`
              : `Not checked: ${skipped.join("; ")}.`}
          </p>
        )}
      </Section>

      <FindingDialog />
    </Page>
  )
}

type TweakList = {
  data: readonly TweakSummary[] | undefined
  error: Error | undefined
  loading: boolean
}

function TweaksTile({
  competitive,
  debloat,
}: {
  competitive: TweakList
  debloat: TweakList
}) {
  const {
    data: competitiveData,
    error: competitiveError,
    loading: competitiveLoading,
  } = competitive
  const {
    data: debloatData,
    error: debloatError,
    loading: debloatLoading,
  } = debloat

  const { readable, failed, loading, complete, applied, safeLeft } =
    React.useMemo(() => {
      const profiles = [
        {
          name: "Competitive",
          data: competitiveData,
          error: competitiveError,
          loading: competitiveLoading,
        },
        {
          name: "Debloat",
          data: debloatData,
          error: debloatError,
          loading: debloatLoading,
        },
      ]
      const readable = profiles.filter(({ data, error }) => data && !error)
      const failed = profiles
        .filter(({ error }) => error)
        .map(({ name }) => name)
      const loading = profiles.some(({ loading }) => loading)
      const complete = readable.length === profiles.length && !loading
      // Tweaks in both profiles appear in both lists; count each once.
      const all = [
        ...new Map(
          readable.flatMap(({ data }) =>
            (data ?? []).map((t) => [t.id, t] as const)
          )
        ).values(),
      ]
      const applied = all.filter((t) => t.state === "applied").length
      const safeLeft = all.filter(
        (t) =>
          t.tier === "safe" &&
          (t.state === "notApplied" || t.state === "partial")
      ).length
      return { readable, failed, loading, complete, applied, safeLeft }
    }, [
      competitiveData,
      competitiveError,
      competitiveLoading,
      debloatData,
      debloatError,
      debloatLoading,
    ])
  const [firstReadable, secondReadable] = readable

  return (
    <Tile
      label="Tweaks applied"
      loading={loading && readable.length === 0 && failed.length === 0}
    >
      {complete ? (
        <>
          <TileValue>{applied}</TileValue>
          <TileCaption>{safeLeft} safe left</TileCaption>
        </>
      ) : (
        <>
          <TileValue>
            {loading
              ? "Refreshing"
              : readable.length > 0
                ? "Partial count"
                : "Unavailable"}
          </TileValue>
          {firstReadable && (
            <TileCaption>
              {secondReadable ? "Last counts" : `${firstReadable.name} only`}:{" "}
              {applied} applied · {safeLeft} safe left
            </TileCaption>
          )}
          {failed.length > 0 && (
            <>
              <TileCaption>Couldn't read {listOf(failed)}.</TileCaption>
              <Button
                variant="ghost"
                size="sm"
                className="-ml-2 self-start"
                onClick={() => refetch("tweaks.list ")}
                disabled={loading}
              >
                Retry tweak counts
              </Button>
            </>
          )}
        </>
      )}
    </Tile>
  )
}

function osLine(os: SystemInfo["os"]) {
  return [os.caption, os.displayVersion, os.build && `build ${os.build}`]
    .filter(Boolean)
    .join(" · ")
}

function FindingRow({
  finding,
  changingNotice,
  onFix,
}: {
  finding: ScanFinding
  changingNotice: string
  onFix: (finding: ScanFinding) => void
}) {
  const badge = severityBadges[finding.severity]
  return (
    <div role="listitem" className="flex items-center gap-3 px-4 py-3">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-sm font-medium">{finding.title}</span>
        <span
          className="truncate text-[13px] text-muted-foreground"
          title={finding.current}
        >
          {finding.current} → {finding.recommended}
        </span>
      </div>
      <RoleBadge variant={badge.variant}>{badge.label}</RoleBadge>
      {finding.fixable && (
        <ChangeButton
          variant="outline"
          size="sm"
          changingNotice={changingNotice}
          aria-label={`Fix ${finding.title}`}
          onClick={() => onFix(finding)}
        >
          Fix
        </ChangeButton>
      )}
      <DialogTrigger
        handle={findingHandle}
        payload={finding}
        aria-label={`Details for ${finding.title}`}
        render={<Button variant="ghost" size="sm" />}
      >
        Details
      </DialogTrigger>
    </div>
  )
}

function FindingDialog() {
  return (
    <Dialog handle={findingHandle}>
      {({ payload: finding }) => (
        <DetailsDialogContent>
          {finding && (
            <>
              <DetailsDialogHeader
                title={finding.title}
                description={
                  <>
                    {severityBadges[finding.severity].label} ·{" "}
                    {finding.fixable
                      ? "Zeroframe can fix it"
                      : "Fix it yourself"}
                  </>
                }
              />
              <DetailsList>
                <DetailField label="Found">
                  <span className="font-mono text-[13px] wrap-break-word">
                    {finding.current}
                  </span>
                </DetailField>
                {/* Mostly the Windows default, but not always: the refresh finding expects a monitor's top rate. */}
                <DetailField label="Expected">
                  <span className="font-mono text-[13px] wrap-break-word">
                    {finding.recommended}
                  </span>
                </DetailField>
                <DetailField label="Why">{finding.explanation}</DetailField>
                {finding.instructions && (
                  <DetailField label="Steps">
                    <div className="flex flex-col gap-1.5">
                      {finding.instructions
                        .split("\n")
                        .filter((line) => line.trim())
                        .map((line, index) => (
                          <p key={index} className="wrap-break-word">
                            {line}
                          </p>
                        ))}
                    </div>
                  </DetailField>
                )}
                {finding.fixable && finding.fixDescription && (
                  <DetailField label="Fix">
                    {finding.fixDescription}
                    {finding.fixRequiresReboot && ", after a restart"}. Undo it
                    from History.
                  </DetailField>
                )}
                {finding.sources.length > 0 && (
                  <DetailField label="Sources">
                    <SourceLinks sources={finding.sources} />
                  </DetailField>
                )}
              </DetailsList>
            </>
          )}
        </DetailsDialogContent>
      )}
    </Dialog>
  )
}

function Specs({ info }: { info: SystemInfo }) {
  const { os, cpu, gpus, ramGb, board, displays } = info
  return (
    <dl className="grid grid-cols-[minmax(96px,auto)_1fr] gap-x-6 gap-y-2.5 rounded-xl border border-border bg-card px-4 py-3.5 text-sm">
      <Spec label="Windows">
        {osLine(os)}
        {!os.displayVersion && !os.build && (
          <>
            {" "}
            · <Known value={null} />
          </>
        )}
      </Spec>
      <Spec label="Processor">
        {cpu ? (
          `${cpu.name}, ${plural(cpu.cores, "core")}${cpu.threads !== cpu.cores ? `, ${cpu.threads} threads` : ""}`
        ) : (
          <Known value={null} />
        )}
      </Spec>
      <Spec label="Graphics">
        {gpus.length === 0 ? (
          <Known value={null} />
        ) : (
          <ul className="flex flex-col gap-0.5">
            {gpus.map((gpu, index) => (
              <li key={index}>
                {gpu.name} · driver <Known value={gpu.driver} />
              </li>
            ))}
          </ul>
        )}
      </Spec>
      <Spec label="Memory">
        {ramGb !== null ? `${ramGb} GB` : <Known value={null} />}
      </Spec>
      <Spec label="Board">
        {board ? (
          <>
            {board.name} · BIOS <Known value={board.bios} />
          </>
        ) : (
          <Known value={null} />
        )}
      </Spec>
      <Spec label="Displays">
        {displays.length === 0 ? (
          <Known value={null} />
        ) : (
          <ul className="flex flex-col gap-0.5">
            {displays.map((d, index) => (
              <li key={index}>
                {d.name} · {d.width}×{d.height} at {hz.format(d.refreshHz)} Hz
                {d.primary && (
                  <span className="text-muted-foreground"> · primary</span>
                )}
                {d.virtual && (
                  <span className="text-muted-foreground"> · virtual</span>
                )}
              </li>
            ))}
          </ul>
        )}
      </Spec>
    </dl>
  )
}

/** A value Windows may not report; null reads as Unknown. */
function Known({ value }: { value: string | null }) {
  return value ?? <span className="text-muted-foreground">Unknown</span>
}

function Tile({
  label,
  loading,
  children,
}: {
  label: string
  loading?: boolean
  children: React.ReactNode
}) {
  return (
    <div className="flex min-h-[104px] flex-col gap-1 rounded-xl border border-border bg-card px-4 py-3.5">
      <div className="text-[13px] font-medium text-muted-foreground">
        {label}
      </div>
      {loading ? (
        <Spinner className="mt-2 size-4 text-muted-foreground" />
      ) : (
        children
      )}
    </div>
  )
}

function TileValue({ children }: { children: React.ReactNode }) {
  return (
    <div className="text-[22px] leading-tight font-medium tabular-nums">
      {children}
    </div>
  )
}

function TileCaption({ children }: { children: React.ReactNode }) {
  return (
    <div className="text-[13px] text-muted-foreground tabular-nums">
      {children}
    </div>
  )
}

function Readiness({
  label,
  value,
  states = ["on", "off"],
}: {
  label: string
  value: boolean | null
  states?: [on: string, off: string]
}) {
  const state = value === null ? "unknown" : value ? states[0] : states[1]
  return (
    <li className="flex items-center gap-2">
      <StatusIcon
        status={statusOf(value)}
        label={`${label} ${state}`}
        className="size-3.5"
      />
      <span>{label}</span>
    </li>
  )
}

function Spec({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 tabular-nums">{children}</dd>
    </>
  )
}
