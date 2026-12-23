import { countChecklist } from "@/lib/checklist"
import { listOf } from "@/lib/labels"

import * as fixtures from "./fixtures"
import type {
  DriverInstall,
  JournalBatch,
  JournalEntry,
  OtherApp,
} from "./fixtures"
import type {
  AppEntry,
  ApplyFinished,
  ApplyStarted,
  Bridge,
  BridgeEvent,
  BridgeEvents,
  ChecklistItem,
  ExplorerRestartResult,
  HistoryBatch,
  PackagePreview,
  PlanItem,
  RevertBatchExtent,
  RevertDependent,
  RevertSummary,
  RpcMethod,
  RpcParams,
  RpcResult,
  RunStatus,
  TweakDetails,
  TweakStepStatus,
  TweakSummary,
  UndoStatus,
} from "./types"
import { HostError } from "./webview"

const STEP_MS = 420
const RESTORE_POINT_MS = 1600
const UNDO_MS = 900

const RESTORE_POINT_ERROR =
  "System Restore returned 0x80070422. Turn on System Protection for drive C: (Create a restore point → Configure) and try again."

const RESTART_ERROR =
  "Windows didn't restart: The system shutdown cannot be initiated because there are other users logged on to the computer. Restart it from the Start menu."

/** ExplorerRestart.ReadAtStart, on the engine's description of a registry change. */
const READ_AT_START = [
  /^HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\(HideFileExt|Hidden|TaskbarAl)( =|$)/i,
  /^HK(CU|LM)\\Software\\Policies\\Microsoft\\Windows\\Explorer\\HideRecommendedSection( =|$)/i,
  /^HKCU\\Software\\Classes\\CLSID\\\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2\}\\/i,
]

const readAtStart = (display: string) =>
  READ_AT_START.some((pattern) => pattern.test(display.replace(/^Delete /, "")))

type Mutable<T> = { -readonly [K in keyof T]: T[K] }

/** Only live fictional values change; catalog metadata and nested contract values remain read-only. */
type MutableTweak = Omit<TweakDetails, "changes" | "state" | "stateReason"> &
  Mutable<Pick<TweakDetails, "changes" | "state" | "stateReason">>

interface MutableRun extends Mutable<RunStatus> {
  progress: Mutable<RunStatus["progress"]>
}

interface MutableRevertSummary extends Mutable<RevertSummary> {
  errors: Mutable<RevertSummary["errors"]>
  kept: Mutable<RevertSummary["kept"]>
  otherAccounts: Mutable<RevertSummary["otherAccounts"]>
}

interface Selection {
  profiles: string[]
  include: string[]
  exclude: string[]
  /** Selection.BackWith: excluded tweaks out only because they need another, each with the excludes it needs. */
  backWith: Record<string, string[]>
}

/** SelectionEdit: what a run added to the includes, and those of them it took out of the excludes. */
interface SelectionEdit {
  included: string[]
  unexcluded: string[]
}

interface MockState {
  tweaks: MutableTweak[]
  packages: MutableTweak[]
  fixes: Record<string, MutableTweak>
  journal: JournalBatch[]
  checklist: readonly ChecklistItem[]
  done: Set<string>
  checklistIds: Set<string>
  selection: Selection
  edits: Map<string, SelectionEdit>
  changing: boolean
  run: MutableRun | null
  undo: UndoStatus | null
}

function delay(ms: number) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

function clone<T>(value: T): T {
  return structuredClone(value)
}

function distinct(ids: readonly string[]) {
  return [...new Set(ids)]
}

function fail(code: string, message: string): never {
  throw new HostError({ code, message })
}

function summarize(details: TweakDetails, leftOut: boolean): TweakSummary {
  const { changes, evidenceNote, undoNote, sources, dependsOn, ...summary } =
    details
  return { ...summary, leftOut }
}

const hasWork = (t: TweakDetails) =>
  t.state === "notApplied" || t.state === "partial"

const sentence = (text: string) => (text.endsWith(".") ? text : `${text}.`)

/** Why a tweak with nothing to do is left alone, as TweakEngine.SkipReason words it. */
function skipReason(t: TweakDetails) {
  if (t.state === "applied") return "Already in place."
  if (t.state === "unknown")
    return `Can't check: ${sentence(t.stateReason ?? "no reason given")}`
  return sentence(t.stateReason ?? "Doesn't apply to this PC")
}

/** The UTC time and eight random hex digits, as TweakEngine.NewBatchId makes them. */
function newBatchId() {
  const timestamp = new Date().toISOString()
  const date = timestamp.slice(0, 10)
  const time = timestamp.slice(11, 19)
  const hex = Math.floor(Math.random() * 0x100000000)
    .toString(16)
    .padStart(8, "0")
  return `${date.replaceAll("-", "")}-${time.slice(0, 8).replaceAll(":", "")}-${hex}`
}

const needsUndo = (entry: JournalEntry) =>
  entry.status === "pending" ||
  entry.status === "applied" ||
  entry.status === "revertFailed"

const validExtent = (value: unknown): value is number =>
  typeof value === "number" && Number.isInteger(value) && value >= -1

const lastEntry = (entries: readonly JournalEntry[]) =>
  entries.reduce((last, entry) => Math.max(last, entry.seq), -1)

const HISTORY_CHANGED =
  "The undo history changed since confirmation. Refresh History and try undo again."

/** In-memory host used when the UI runs outside WebView2. Follows Zeroframe.Host's HostMethods. */
export function createMockBridge(): Bridge {
  // Query flags only the mock reads, to preview edge states in a browser:
  // ?admin=0 runs as a standard user, ?restorePoint=fail makes every restore point fail, ?restart=fail has Windows
  // refuse to restart, ?explorer=fail has Explorer not come back after Zeroframe restarts it, ?game=running has VALORANT
  // open, which a driver install needs closed, ?installs=offline has neither Windows Update nor the Update Catalog reachable,
  // ?account=other runs as another administrator than the signed-in user.
  // In development, ?mock=1&checklist=empty shows a PC with no supported checklist results.
  const flags = new URLSearchParams(
    typeof window === "undefined" ? "" : window.location?.search
  )
  const elevated = flags.get("admin") !== "0"
  /** OtherAccount.Notice, as the host words it. */
  const otherAccount =
    flags.get("account") === "other"
      ? "Zeroframe runs as PC\\admin, not PC\\player, so your own settings are left out: they would change in PC\\admin's profile. Machine settings apply as usual."
      : null
  /** TweakEngine.ForAnotherAccount: the made-up journal's batches are the signed-in user's, so their own settings stay. */
  const otherAccountUndo = otherAccount
    ? "It changed player's own settings, and Zeroframe runs as admin: undo it while Zeroframe runs as player."
    : null
  const restorePointFails = flags.get("restorePoint") === "fail"
  const restartFails = flags.get("restart") === "fail"
  const explorerFails = flags.get("explorer") === "fail"
  const runningGame =
    flags.get("game") === "running" ? "VALORANT-Win64-Shipping" : null
  const installsOffline = flags.get("installs") === "offline"
  const emptyChecklist =
    import.meta.env.DEV &&
    flags.get("mock") === "1" &&
    flags.get("checklist") === "empty"

  /** ExplorerRestart.Run, as it reads when Explorer comes back or doesn't. */
  function restartExplorer(): ExplorerRestartResult {
    return explorerFails
      ? {
          restarted: false,
          message:
            "Explorer didn't start again. Sign out with Ctrl+Alt+Delete, then sign back in.",
        }
      : { restarted: true, message: "Explorer restarted to show the changes." }
  }

  /** Installs.Preview: what the tweak's pending driver install puts on the PC, from the list and the change; never asked of Windows Update or the Update Catalog. */
  function packageOf(tweak: TweakDetails): PackagePreview | null {
    const install = fixtures.driverInstalls[tweak.id]
    const change = tweak.changes.find(
      (c) => c.kind === "driverUpdate" && c.status === "pending"
    )
    if (!install || !change) return null
    return {
      ...install.package,
      current: change.current ?? "no driver",
      target: change.target ?? "",
      closeFirst: install.requiresClosed.filter((name) => name === runningGame),
      recheck: install.recheck.flatMap(
        (id) => fixtures.tweaks.find((t) => t.id === id)?.title ?? []
      ),
    }
  }

  function planItem(tweak: TweakDetails): PlanItem {
    const { id, title, category, requiresReboot } = tweak
    return { id, title, category, requiresReboot, package: packageOf(tweak) }
  }

  const checklist = emptyChecklist ? [] : fixtures.checklistItems
  const state: MockState = {
    tweaks: clone(fixtures.tweaks),
    // The tweaks that remove the other app packages Zeroframe may remove (AppPackages), apart from the catalog's.
    packages: fixtures.otherApps
      .filter((app) => !app.kept)
      .map(fixtures.packageTweak),
    fixes: clone(fixtures.scanFixes),
    journal: clone(fixtures.journal),
    checklist,
    done: new Set(checklist.filter((i) => i.done).map((i) => i.id)),
    checklistIds: new Set<string>(),
    // The saved selection: both profiles' safe tweaks plus the fixtures' includes and excludes.
    selection: {
      profiles: ["debloat", "competitive"],
      include: [...fixtures.selectionIncludes],
      exclude: [...fixtures.selectionExcludes],
      backWith: {},
    },
    // By batch id: what plan.apply added to the selection, as the host keeps it with the batch.
    edits: new Map<string, SelectionEdit>(),
    changing: false,
    // The last run and the last undo, for changes.status.
    run: null,
    undo: null,
  }
  const handlers = new Map<string, Set<(payload: unknown) => void>>()

  function emit<E extends BridgeEvent>(event: E, payload: BridgeEvents[E]) {
    handlers.get(event)?.forEach((handler) => handler(clone(payload)))
  }

  function requireAdmin() {
    if (!elevated)
      fail("needsAdmin", "This needs Zeroframe running as administrator.")
  }

  /** Selection edits and checklist marks are refused while a change runs, instead of waiting behind it. */
  function refuseWhileChanging() {
    if (state.changing)
      fail(
        "busy",
        "Zeroframe is still making other changes. Try again when they finish."
      )
  }

  function beginChange() {
    refuseWhileChanging()
    state.changing = true
  }

  /** TweakCatalog.Find: a catalog tweak, or the one that removes another app package. */
  function catalogTweak(id: string) {
    return (
      state.tweaks.find((t) => t.id === id) ??
      state.packages.find((t) => t.id === id)
    )
  }

  function find(id: string) {
    return (
      catalogTweak(id) ?? fail("notFound", `Zeroframe has no tweak "${id}".`)
    )
  }

  /** A catalog tweak or a scanner fix, as the journal names them. */
  function journaled(id: string) {
    return (
      catalogTweak(id) ?? Object.values(state.fixes).find((t) => t.id === id)
    )
  }

  function setChanges(tweak: MutableTweak, changes: TweakDetails["changes"]) {
    tweak.changes = changes
    Object.assign(tweak, fixtures.deriveState(changes))
  }

  /**
   * AppPackages.Kept: why Zeroframe never removes the app package an id names, when the keep list keeps it. Package
   * names match a kept app's prefixes without case, as Guardrails.KeepReason matches them.
   */
  function keptNote(id: string) {
    const prefix = "apps.package."
    if (!id.startsWith(prefix)) return null
    const name = id.slice(prefix.length)
    const kept = fixtures.keepList.find((app) =>
      app.packages.some((p) => name.toLowerCase().startsWith(p.toLowerCase()))
    )
    return kept?.reason
      ? `Zeroframe doesn't remove ${name}. ${kept.reason}.`
      : null
  }

  /** SelectionResolver.Resolve: safe tweaks of the profiles, plus includes, minus excludes, dependencies first. */
  function resolve(selection: Selection) {
    const known = (id: string) => catalogTweak(id) !== undefined
    const warnings = [...selection.include, ...selection.exclude]
      .filter((id) => !known(id))
      .map(
        (id) =>
          `Skipped "${id}": ${keptNote(id) ?? "this version has no tweak with that id."}`
      )
    const excluded = new Set(selection.exclude)
    const chosen = new Set(
      state.tweaks
        .filter(
          (t) =>
            t.tier === "safe" &&
            t.profiles.some((p) => selection.profiles.includes(p))
        )
        .map((t) => t.id)
    )
    const included = new Set(selection.include.filter(known))
    for (const id of included) chosen.add(id)
    for (const id of excluded) chosen.delete(id)

    // A default that needs an excluded tweak goes too; only an include of it is an error.
    function excludedNeed(t: TweakDetails, seen: Set<string>): string | null {
      for (const dependency of state.tweaks.filter(
        (d) => t.dependsOn.includes(d.id) && !seen.has(d.id)
      )) {
        seen.add(dependency.id)
        if (excluded.has(dependency.id)) return dependency.id
        const need = excludedNeed(dependency, seen)
        if (need) return need
      }
      return null
    }
    const leftOut = new Map<string, MutableTweak[]>()
    for (const t of state.tweaks.filter(
      (t) => chosen.has(t.id) && !included.has(t.id)
    )) {
      const need = excludedNeed(t, new Set())
      if (need) {
        chosen.delete(t.id)
        leftOut.set(need, [...(leftOut.get(need) ?? []), t])
      }
    }
    // HostMethods.LeftOutWarning: by title, with the screen that brings them back. Optimize locks an applied tweak but
    // offers to add it to setup; one it can do neither with leaves a default that needs it, which brings it along.
    const switchable = (t: TweakDetails) => t.category !== "apps" && hasWork(t)
    for (const [id, tweaks] of leftOut) {
      const need = find(id)
      const one = tweaks.length === 1
      const reason = `Leaves out ${listOf(tweaks.map((t) => t.title))}: ${one ? "it needs" : "they need"} ${need.title}, which your selection leaves out.`
      const pick = switchable(need) ? need : tweaks.find(switchable)
      const step =
        need.category === "apps"
          ? `select ${need.title} on the Apps screen`
          : !switchable(need) && need.state === "applied"
            ? `add ${need.title} to setup from Optimize`
            : pick && `apply ${pick.title} from Optimize`
      warnings.push(
        step
          ? `${reason} To have setup apply ${one ? "both" : "them all"}, ${step}.`
          : reason
      )
    }

    const errors: string[] = []
    const added: string[] = []
    const ordered: MutableTweak[] = []
    const visited = new Set<string>()
    function visit(t: MutableTweak, requiredBy: string | null) {
      if (visited.has(t.id)) return
      visited.add(t.id)
      if (requiredBy !== null && !chosen.has(t.id)) {
        if (excluded.has(t.id)) {
          errors.push(`${requiredBy} needs ${t.id}, which is excluded.`)
          return
        }
        added.push(t.id)
      }
      for (const dependency of state.tweaks.filter((d) =>
        t.dependsOn.includes(d.id)
      ))
        visit(dependency, t.id)
      ordered.push(t)
    }
    for (const t of state.tweaks.filter((t) => chosen.has(t.id))) visit(t, null)
    // Then the other app packages, in the order they were picked.
    for (const t of selection.include.flatMap(
      (id) => state.packages.find((p) => p.id === id && chosen.has(id)) ?? []
    ))
      visit(t, null)
    // HostMethods.LeftOut: the excludes, and the defaults that need one of them.
    const left = new Set([
      ...excluded,
      ...[...leftOut.values()].flat().map((t) => t.id),
    ])
    return { tweaks: ordered, added, warnings, errors, leftOut: left }
  }

  function strict(resolved: ReturnType<typeof resolve>) {
    if (resolved.errors.length > 0) fail("selection", resolved.errors.join(" "))
    return resolved
  }

  function resolvePicks(ids: readonly string[]) {
    if (ids.length === 0) fail("invalidParams", "Pick at least one tweak.")
    ids.forEach(find)
    return strict(
      resolve({
        profiles: [],
        include: distinct(ids),
        exclude: [],
        backWith: {},
      })
    )
  }

  /**
   * SelectionEditor.Clean: the selection without the ids this version has no tweak for, such as the pick of Edge an
   * earlier version saved, and without their backWith entries.
   */
  function clean(selection: Selection): Selection {
    const known = (id: string) => catalogTweak(id) !== undefined
    return {
      ...selection,
      include: selection.include.filter(known),
      exclude: selection.exclude.filter(known),
      backWith: Object.fromEntries(
        Object.entries(selection.backWith).filter(([id]) => known(id))
      ),
    }
  }

  /** HostMethods.SaveSelection: every save of the selection drops the ids this version has no tweak for. */
  function saveSelection(selection: Selection) {
    state.selection = clean(selection)
  }

  /**
   * SelectionEditor.Modify: the excludes are left out on purpose, and only a pick of their own brings them back; the
   * tweaks left out with them keep the excludes they need, so picking those again brings them back. Ids this version
   * has no tweak for are dropped.
   */
  function modify(
    selection: Selection,
    include: string[],
    exclude: string[],
    leftOut: Record<string, string[]> = {}
  ): Selection {
    const saved = clean(selection)
    const excluded = [...exclude, ...Object.keys(leftOut)]
    return {
      ...saved,
      include: distinct([
        ...saved.include.filter((id) => !excluded.includes(id)),
        ...include,
      ]),
      exclude: distinct([
        ...saved.exclude.filter((id) => !include.includes(id)),
        ...excluded,
      ]),
      backWith: {
        ...Object.fromEntries(
          Object.entries(saved.backWith).filter(([id]) => !exclude.includes(id))
        ),
        ...leftOut,
      },
    }
  }

  /** SelectionEditor.Dependents: selected tweaks that need the id, directly or through another. */
  function dependents(tweaks: readonly TweakDetails[], id: string) {
    const found: string[] = []
    const queue = [id]
    for (const dependency of queue) {
      for (const t of tweaks) {
        if (
          t.dependsOn.includes(dependency) &&
          t.id !== id &&
          !found.includes(t.id)
        ) {
          found.push(t.id)
          queue.push(t.id)
        }
      }
    }
    return found
  }

  /** HostMethods.Undone: the tweaks whose every change was undone already, read before the next undo. */
  function undoneAlready(entries: readonly JournalEntry[]) {
    return new Set(
      entries
        .filter((e) => e.status !== "rolledBack")
        .map((e) => e.tweakId)
        .filter((id) =>
          entries.every(
            (e) =>
              e.tweakId !== id ||
              e.status === "rolledBack" ||
              e.status === "reverted"
          )
        )
    )
  }

  /**
   * HostMethods.TakeBack: what an undone run added to the selection leaves it, unless a later pick needs it. Tweaks an
   * earlier undo took out of effect stay as they are, and so do those a later run still has in effect.
   */
  function takeBack(batchId: string, undoneBefore: ReadonlySet<string>) {
    const edit = state.edits.get(batchId)
    if (!edit) return
    // The journal is newest first.
    const later = state.journal.slice(
      0,
      state.journal.findIndex((b) => b.id === batchId)
    )
    const kept = new Set([
      ...undoneBefore,
      ...later.flatMap(
        (b) => b.entries?.filter(needsUndo).map((e) => e.tweakId) ?? []
      ),
    ])
    const included = edit.included.filter((id) => !kept.has(id))
    const unexcluded = edit.unexcluded.filter((id) => !kept.has(id))
    const exclude = distinct([...state.selection.exclude, ...unexcluded])
    const updated = {
      ...state.selection,
      include: state.selection.include.filter((id) => !included.includes(id)),
      exclude,
      // SelectionEditor.TakeBack: one that goes back out keeps why it was out only while a tweak it needs goes out too.
      backWith: Object.fromEntries(
        Object.entries(state.selection.backWith).filter(
          ([id, needs]) =>
            !unexcluded.includes(id) ||
            needs.some((need) => exclude.includes(need))
        )
      ),
    }
    saveSelection(
      resolve(updated).errors.length === 0
        ? updated
        : {
            ...updated,
            exclude: state.selection.exclude,
            backWith: state.selection.backWith,
          }
    )
  }

  /** The saved selection, or the default when Zeroframe can't read it without admin. */
  function loadSelection(): { selection: Selection; warning: string | null } {
    if (!elevated) {
      return {
        selection: {
          profiles: ["debloat", "competitive"],
          include: [],
          exclude: [],
          backWith: {},
        },
        warning:
          "Showing the default selection: run Zeroframe as administrator to use yours.",
      }
    }
    return { selection: state.selection, warning: null }
  }

  /**
   * Starts the run and returns its id at once; progress and the end arrive as events. Ends the change lane. A run that
   * saved new picks puts the previous selection back when it stops for the restore point.
   */
  /** What started a run, which changes.status hands back; items null lists the tweaks it applies. */
  type RunRequest = Pick<
    RunStatus,
    "method" | "tweakIds" | "findingIds" | "newUsers"
  > & { items?: RunStatus["items"] | null }

  function startApply(
    { items, ...request }: RunRequest,
    tweaks: readonly MutableTweak[],
    skipRestorePoint: boolean,
    previous?: Selection
  ): ApplyStarted {
    const batchId = newBatchId()
    // Before the reply, so a read right after it finds the run. The last undo goes, as the page that starts a run puts it away.
    const run: MutableRun = {
      ...request,
      batchId,
      skipRestorePoint,
      items: items ?? tweaks.map(planItem),
      restorePoint: false,
      progress: [],
      finished: null,
    }
    state.run = run
    state.undo = null
    void runApply(run, tweaks, previous)
    return { batchId }
  }

  /** Runs the batch, keeping each event in the run for changes.status before it goes out, as HostMethods.Publish does. */
  async function runApply(
    run: MutableRun,
    tweaks: readonly MutableTweak[],
    previous?: Selection
  ) {
    const { batchId, skipRestorePoint } = run
    const progress = (
      index: number,
      tweakId: string,
      status: TweakStepStatus,
      message: string | null
    ) => {
      const step = {
        batchId,
        index,
        total: tweaks.length,
        tweakId,
        status,
        message,
      }
      run.progress.push(step)
      emit("apply.progress", step)
    }
    const finish = (finished: Omit<ApplyFinished, "batchId">) => {
      state.changing = false
      run.finished = { batchId, ...finished }
      emit("apply.finished", run.finished)
    }

    // Short enough that the first events can beat the reply, as they can from the host.
    await delay(40)
    if (!tweaks.some(hasWork)) {
      tweaks.forEach((t, index) =>
        progress(index, t.id, "skipped", skipReason(t))
      )
      finish({
        journaled: false,
        restorePointError: null,
        rebootRequired: false,
        error: null,
        explorer: null,
        recheck: [],
      })
      return
    }
    if (!skipRestorePoint) {
      run.restorePoint = true
      emit("apply.restorePoint", { batchId })
      await delay(RESTORE_POINT_MS)
      if (restorePointFails) {
        if (previous) saveSelection(previous)
        finish({
          journaled: false,
          restorePointError: RESTORE_POINT_ERROR,
          rebootRequired: false,
          error: null,
          explorer: null,
          recheck: [],
        })
        return
      }
    }

    const entries: JournalEntry[] = []
    state.journal.unshift({
      id: batchId,
      kind: "tweaks",
      appliedAt: new Date().toISOString(),
      restorePoint: !skipRestorePoint,
      entries,
    })
    const failed = new Set<string>()
    let rebootRequired = false
    let explorerChanged = false
    const recheck: string[] = []
    for (const [index, tweak] of tweaks.entries()) {
      if (!hasWork(tweak)) {
        progress(index, tweak.id, "skipped", skipReason(tweak))
        continue
      }
      const dependency = tweak.dependsOn.find((id) => failed.has(id))
      if (dependency) {
        failed.add(tweak.id)
        progress(
          index,
          tweak.id,
          "skipped",
          `Skipped because ${dependency} failed.`
        )
        continue
      }
      progress(index, tweak.id, "running", null)
      await delay(STEP_MS)
      const install = fixtures.driverInstalls[tweak.id]
      // A skip, as the handler makes it: nothing is journaled.
      if (install && installsOffline) {
        progress(
          index,
          tweak.id,
          "skipped",
          `Windows Update doesn't offer a newer ${install.package.name} for this PC, and Zeroframe couldn't download it from Microsoft's Update Catalog: Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.`
        )
        continue
      }
      // By name only, as the handler checks them.
      const game = install?.requiresClosed.find((name) => name === runningGame)
      const error =
        fixtures.applyFailures[tweak.id] ??
        (game &&
          `Close ${game} first: installing the driver restarts the device.`)
      if (error) {
        failed.add(tweak.id)
        progress(index, tweak.id, "failed", error)
        continue
      }
      tweak.changes.forEach(({ status, current, display }, change) => {
        if (status !== "pending") return
        entries.push({
          seq: entries.length,
          tweakId: tweak.id,
          title: tweak.title,
          change,
          before: { status, current },
          status: "applied",
        })
        explorerChanged ||= readAtStart(display)
      })
      setChanges(
        tweak,
        tweak.changes.map((c) =>
          c.status !== "pending"
            ? c
            : install && c.kind === "driverUpdate"
              ? // The device reports the version the install put on it.
                {
                  ...c,
                  status: "satisfied",
                  current: install.installs,
                  note:
                    install.keepReason &&
                    `Stays installed on undo: ${install.keepReason}.`,
                }
              : { ...c, status: "satisfied", current: c.target }
        )
      )
      if (install) recheck.push(...resetBy(install, tweaks, index, batchId))
      rebootRequired ||= tweak.requiresReboot
      progress(
        index,
        tweak.id,
        "done",
        tweak.requiresReboot ? "Takes effect after a restart." : null
      )
    }
    // A failed tweak rolls back and leaves no entry, so a run where every tweak failed has nothing in History. Explorer
    // restarts only when Windows doesn't need to.
    finish({
      journaled: entries.length > 0,
      restorePointError: null,
      rebootRequired,
      error: null,
      explorer: explorerChanged && !rebootRequired ? restartExplorer() : null,
      recheck,
    })
  }

  /**
   * What a driver install sets again on other tweaks, as its INF does. Returns the titles of those an earlier batch made
   * and this run doesn't make later, for the run to name (ApplyResult.Recheck).
   */
  function resetBy(
    install: DriverInstall,
    run: readonly TweakDetails[],
    index: number,
    batchId: string
  ) {
    const titles: string[] = []
    for (const { tweakId, change, current } of install.resets) {
      const reset = catalogTweak(tweakId)
      if (reset?.changes[change]?.status !== "satisfied") continue
      setChanges(
        reset,
        reset.changes.map((c, i) =>
          i === change ? { ...c, status: "pending", current } : c
        )
      )
      const later = run.indexOf(reset) > index
      const earlier = state.journal.some(
        (b) =>
          b.id !== batchId &&
          b.entries?.some((e) => e.tweakId === tweakId && needsUndo(e))
      )
      if (earlier && !later) titles.push(reset.title)
    }
    return titles
  }

  /** Transitive catalog traversal includes dependencies without entries, but only this batch contributes undo work. */
  function dependentUndoIds(
    batch: JournalBatch,
    requested: ReadonlySet<string> | null
  ) {
    if (batch.kind !== "tweaks" || requested === null) return []
    const reached = new Set(
      [...requested].flatMap((id) => dependents(state.tweaks, id))
    )
    return distinct(
      (batch.entries ?? [])
        .filter(
          (entry) =>
            needsUndo(entry) &&
            reached.has(entry.tweakId) &&
            !requested.has(entry.tweakId)
        )
        .map((entry) => entry.tweakId)
    )
  }

  function historyTitle(batch: JournalBatch, id: string) {
    return (
      batch.entries?.find(
        (entry) => entry.tweakId === id && entry.status !== "rolledBack"
      )?.title ??
      journaled(id)?.title ??
      id
    )
  }

  function historyBatch(batch: JournalBatch): HistoryBatch {
    const { id, appliedAt, restorePoint, entries } = batch
    const visible = entries?.filter((entry) => entry.status !== "rolledBack")
    const counts = visible
      ? {
          changes: visible.length,
          inEffect: visible.filter(needsUndo).length,
          undoFailed: visible.filter(
            (e) => e.status === "failed" || e.status === "revertFailed"
          ).length,
        }
      : (batch.counts ?? { changes: 0, inEffect: 0, undoFailed: 0 })
    const ids = distinct(visible?.map((e) => e.tweakId) ?? [])
    return {
      id,
      appliedAt,
      restorePoint,
      status:
        counts.inEffect === 0
          ? "reverted"
          : counts.inEffect === counts.changes
            ? "applied"
            : "partial",
      ...counts,
      readable: entries !== null,
      lastEntry: entries === null ? null : lastEntry(entries),
      tweaks: ids.map((tweakId) => {
        const own = visible?.filter((e) => e.tweakId === tweakId) ?? []
        const title = historyTitle(batch, tweakId)
        return {
          id: tweakId,
          title,
          changes: own.length,
          inEffect: own.filter(needsUndo).length,
          undoFailed: own.filter((e) => e.status === "revertFailed").length,
          // Like DriverUpdateHandler.StaysOnUndo: the mock's installs always check out, so one still in effect stays.
          staysOnUndo:
            (fixtures.driverInstalls[tweakId]?.package.staysOnUndo ?? false) &&
            own.some(needsUndo),
          kept: own.filter((e) => e.status === "reverted" && e.kept).length,
          undoWith: dependentUndoIds(batch, new Set([tweakId])),
        }
      }),
      // TweakEngine keeps a batch's registry backup while anything of it is in effect, and deletes it after a full undo.
      backupFolder:
        counts.inEffect > 0
          ? `C:\\ProgramData\\Zeroframe\\backups\\${id}`
          : null,
    }
  }

  /**
   * TweakEngine.Revert: newest change first; a change whose undo fails stays in effect, a security driver stays
   * installed, and as another account the user's own settings stay for them to undo.
   */
  function revert(
    batch: JournalBatch,
    only: ReadonlySet<string> | null,
    /** Receives the tweaks whose change stays for another account to undo. */
    elsewhere = new Set<string>()
  ): MutableRevertSummary {
    const entries = batch.entries ?? fail("storage", unreadable(batch.id))
    const dependentIds = dependentUndoIds(batch, only)
    const target = only && new Set([...only, ...dependentIds])
    const selected = entries
      .filter(
        (entry) => needsUndo(entry) && (!target || target.has(entry.tweakId))
      )
      .sort((a, b) => b.seq - a.seq)
    const dependencies = new Map<string, JournalEntry[]>()
    let ordered = selected
    if (only && batch.kind === "tweaks") {
      const byId = new Map<string, JournalEntry[]>()
      for (const entry of selected) {
        const own = byId.get(entry.tweakId) ?? []
        own.push(entry)
        byId.set(entry.tweakId, own)
      }
      for (const id of byId.keys()) {
        dependencies.set(
          id,
          dependents(state.tweaks, id).flatMap(
            (dependent) => byId.get(dependent) ?? []
          )
        )
      }
      ordered = []
      const visited = new Set<string>()
      function visit(id: string) {
        if (visited.has(id)) return
        visited.add(id)
        for (const dependent of dependencies.get(id) ?? [])
          visit(dependent.tweakId)
        ordered.push(...(byId.get(id) ?? []))
      }
      for (const entry of selected) visit(entry.tweakId)
    }
    let restored = 0
    const errors: string[] = []
    const kept: string[] = []
    const otherAccounts: string[] = []
    let rebootRequired = false
    let explorerChanged = false
    for (const entry of ordered) {
      const tweak = journaled(entry.tweakId)
      const change = tweak?.changes[entry.change]
      if (!tweak || !change) {
        entry.status = "revertFailed"
        errors.push(
          `${change?.display ?? entry.tweakId}: Zeroframe no longer knows this change.`
        )
        continue
      }
      // Untouched, still applied.
      if (otherAccountUndo && tweak.scope === "user") {
        otherAccounts.push(`${change.display}: ${otherAccountUndo}`)
        elsewhere.add(entry.tweakId)
        continue
      }
      const blocked = dependencies.get(entry.tweakId)?.find(needsUndo)
      const error = blocked
        ? `Undo ${blocked.tweakId} first: its changes still need undo.`
        : entry.undoError
      if (error) {
        entry.status = "revertFailed"
        errors.push(`${change.display}: ${error}`)
        continue
      }
      const install = fixtures.driverInstalls[entry.tweakId]
      if (install?.keepReason) {
        // Nothing is left to undo, but nothing was put back either. The made-up PC never restarts, so a driver that
        // needs one still waits for it.
        entry.status = "reverted"
        entry.kept = true
        kept.push(
          `${change.display}: ${install.package.name} ${change.current} stays installed: ${install.keepReason}.`
        )
        rebootRequired ||= install.package.restart
        continue
      }
      setChanges(
        tweak,
        tweak.changes.map((c, index) =>
          index === entry.change ? { ...c, ...entry.before } : c
        )
      )
      entry.status = "reverted"
      restored++
      rebootRequired ||= !!install?.undoNeedsRestart
      explorerChanged ||= readAtStart(change.display)
    }
    const succeededDependents: RevertDependent[] = []
    const failedDependents: RevertDependent[] = []
    for (const id of dependentIds) {
      const dependent = { id, title: historyTitle(batch, id) }
      if (selected.some((entry) => entry.tweakId === id && needsUndo(entry)))
        failedDependents.push(dependent)
      else succeededDependents.push(dependent)
    }
    return {
      restored,
      errors,
      leftOut: [],
      succeededDependents,
      failedDependents,
      explorer: explorerChanged ? restartExplorer() : null,
      kept,
      otherAccounts,
      rebootRequired,
    }
  }

  const unreadable = (id: string) =>
    `Batch ${id} can't be read here: another Zeroframe version may have written it.`

  function confirmedBatch(batchId: string, confirmedLastEntry: number) {
    const batch =
      state.journal.find((b) => b.id === batchId) ??
      fail("notFound", `Zeroframe has no batch "${batchId}".`)
    if (batch.kind !== "tweaks")
      fail(
        "invalidParams",
        batch.kind === "session"
          ? "Game sessions are undone by the service."
          : "The Windows Update pause test undoes itself."
      )
    const entries = batch.entries ?? fail("historyChanged", HISTORY_CHANGED)
    if (lastEntry(entries) !== confirmedLastEntry)
      fail("historyChanged", HISTORY_CHANGED)
    return batch
  }

  /** Validate the complete active set before restoring anything; completed or removed batches may safely drop out. */
  function confirmedActiveBatches(
    confirmed: ReadonlyMap<string, number | null>
  ) {
    const active = state.journal
      .filter(
        (batch) =>
          batch.kind === "tweaks" &&
          (batch.entries === null
            ? (batch.counts?.inEffect ?? 0) > 0
            : batch.entries.some(needsUndo))
      )
      .sort(
        (a, b) =>
          b.appliedAt.localeCompare(a.appliedAt) || b.id.localeCompare(a.id)
      )
    for (const batch of active) {
      if (!confirmed.has(batch.id)) fail("historyChanged", HISTORY_CHANGED)
      const expected = confirmed.get(batch.id)
      if (batch.entries === null) {
        if (expected !== null) fail("historyChanged", HISTORY_CHANGED)
      } else if (expected === null || lastEntry(batch.entries) !== expected) {
        fail("historyChanged", HISTORY_CHANGED)
      }
    }
    return active
  }

  function confirmExtents(batches: readonly RevertBatchExtent[]) {
    const confirmed = new Map<string, number | null>()
    for (const batch of batches) {
      if (
        !batch ||
        typeof batch.batchId !== "string" ||
        batch.batchId.trim().length === 0 ||
        (batch.lastEntry !== null && !validExtent(batch.lastEntry))
      )
        fail("invalidParams", "Provide each batch's confirmed journal extent.")
      if (confirmed.has(batch.batchId))
        fail("invalidParams", "Confirm each batch only once.")
      confirmed.set(batch.batchId, batch.lastEntry)
    }
    return confirmed
  }

  /**
   * An undo, which finishes before it replies. changes.status reports it from when it starts until the next one, and
   * undo.finished says how it ended.
   */
  async function runUndo(
    batchId: string | null,
    tweakIds: UndoStatus["tweakIds"],
    work: () => RevertSummary
  ) {
    requireAdmin()
    beginChange()
    let undo: UndoStatus = {
      batchId,
      tweakIds,
      running: true,
      summary: null,
      error: null,
    }
    state.undo = undo
    try {
      await delay(UNDO_MS)
      const summary = work()
      undo = { ...undo, running: false, summary }
      return summary
    } catch (error) {
      undo = {
        ...undo,
        running: false,
        error:
          error instanceof HostError
            ? { code: error.code, message: error.message }
            : { code: "internal", message: String(error) },
      }
      throw error
    } finally {
      state.changing = false
      state.undo = undo
      emit("undo.finished", undo)
    }
  }

  function findings() {
    return fixtures.scanFindings.filter((f) => {
      const fix = state.fixes[f.id]
      return !fix || hasWork(fix)
    })
  }

  /** The scan's automatic fixes, which setup runs with the selection; findings without one are the user's. */
  function scanFixes() {
    return findings().flatMap((f) => state.fixes[f.id] ?? [])
  }

  /** Features the selection doesn't say whether to keep (SelectionResolver.Unanswered), unless they don't apply. */
  function unanswered(selection: Selection) {
    return state.tweaks.filter(
      (t) =>
        t.id in fixtures.setupChoices &&
        !selection.include.includes(t.id) &&
        !selection.exclude.includes(t.id) &&
        t.state !== "notApplicable"
    )
  }

  /** HostMethods.Choose: leaving a tweak out leaves out what needs it; picking it brings back what that left out. */
  function choose(include: string[], exclude: string[]) {
    const { left, back } = chooseIds(include, exclude)
    return {
      alsoLeftOut: Object.keys(left).map((id) => find(id).title),
      alsoBack: back.map((id) => find(id).title),
    }
  }

  /**
   * SelectionEditor.Back: the excluded tweaks out only because they need one of the ids, once nothing else they need
   * stays excluded. One excluded on purpose, such as a feature setup was told to keep, stays out.
   */
  function excludedDependents(selection: Selection, include: string[]) {
    const excluded = selection.exclude.filter((id) => !include.includes(id))
    return distinct(
      excluded.filter((id) => {
        const needs = selection.backWith[id] ?? []
        return (
          needs.some((need) => include.includes(need)) &&
          !needs.some((need) => excluded.includes(need))
        )
      })
    )
  }

  /** HostMethods.ChooseIds: choose, by id; each tweak left out comes with the excludes it needs. */
  function chooseIds(include: string[], exclude: string[]) {
    const left: Record<string, string[]> = {}
    if (exclude.length > 0) {
      const resolved = strict(resolve(state.selection)).tweaks
      for (const need of exclude)
        for (const dependent of dependents(resolved, need))
          if (!exclude.includes(dependent))
            left[dependent] = [...(left[dependent] ?? []), need]
    }
    const back = excludedDependents(state.selection, include)
    const updated = modify(
      state.selection,
      [...include, ...back],
      exclude,
      left
    )
    strict(resolve(updated))
    saveSelection(updated)
    return { left, back }
  }

  function appEntry(tweak: TweakDetails, selected: boolean): AppEntry {
    return {
      tweakId: tweak.id,
      title: tweak.title,
      description: tweak.description,
      packages: tweak.changes.flatMap(
        (c) => c.display.match(/^Remove app (\S+) for all users$/)?.[1] ?? []
      ),
      tier: tweak.tier,
      state: tweak.state,
      guarded: false,
      reason: null,
      selected,
      rating: null,
      package: false,
    }
  }

  /** An app package Windows lists that the catalog doesn't remove. */
  function otherApp(id: string) {
    return fixtures.otherApps.find((app) => `apps.package.${app.name}` === id)
  }

  /** HostMethods.ListApps' row for another app package. */
  function packageEntry(tweak: TweakDetails, selected: boolean): AppEntry {
    const app = otherApp(tweak.id)
    return {
      ...appEntry(tweak, selected),
      description: app?.installed
        ? tweak.description
        : "Only in the Windows image",
      rating: app?.known?.rating ?? null,
      package: true,
    }
  }

  /** HostMethods.ListApps' row for a package Zeroframe keeps. */
  function keptEntry(app: OtherApp): AppEntry {
    return {
      tweakId: null,
      title: app.displayName ?? app.known?.name ?? app.name,
      description: app.name,
      packages: [app.name],
      tier: null,
      state: null,
      guarded: true,
      reason: app.kept,
      selected: false,
      rating: null,
      package: true,
    }
  }

  const byTitle = (a: AppEntry, b: AppEntry) =>
    a.title.toLowerCase().localeCompare(b.title.toLowerCase())

  const methods: {
    [M in RpcMethod]: (
      params: RpcParams<M>
    ) => RpcResult<M> | Promise<RpcResult<M>>
  } = {
    "system.getInfo": () => ({
      ...clone(fixtures.systemInfo),
      elevated,
      otherAccount,
    }),

    // A browser can't restart Windows: the request is checked as the host checks it, then nothing happens.
    "system.restart": () => {
      requireAdmin()
      refuseWhileChanging()
      if (restartFails) fail("restart", RESTART_ERROR)
    },

    "tweaks.list": ({ profile }) => {
      const { leftOut } = resolve(loadSelection().selection)
      return state.tweaks
        .filter((t) =>
          profile === "expert"
            ? t.tier === "expert"
            : t.tier !== "expert" && t.profiles.includes(profile)
        )
        .map((t) => summarize(t, leftOut.has(t.id)))
    },

    "tweaks.get": ({ id }) => clone(find(id)),

    // HostMethods.SelectTweak: back in the selection with what it needs, changing nothing on the PC.
    "tweaks.select": ({ id }) => {
      requireAdmin()
      const tweak = find(id)
      if (tweak.category === "apps")
        fail(
          "invalidParams",
          `${tweak.title} is an app: select it on the Apps screen.`
        )
      const picks = resolvePicks([tweak.id])
      refuseWhileChanging()
      const chosen = (selection: Selection) =>
        new Set(resolve(selection).tweaks.map((t) => t.id))
      const before = chosen(state.selection)
      const added = picks.tweaks
        .map((t) => t.id)
        .filter((pick) => !before.has(pick))
      if (added.length === 0) return { alsoLeftOut: [], alsoBack: [] }
      chooseIds(added, [])
      const after = chosen(state.selection)
      return {
        alsoLeftOut: [],
        alsoBack: state.tweaks
          .filter((t) => t.id !== id && after.has(t.id) && !before.has(t.id))
          .map((t) => t.title),
      }
    },

    "plan.preview": ({ tweakIds }) => {
      const resolved = resolvePicks(tweakIds)
      return {
        items: resolved.tweaks.map(planItem),
        rebootRequired: resolved.tweaks.some((t) => t.requiresReboot),
        addedDependencies: resolved.added,
        warnings: [],
        // As setup.preview: read only when the plan turns Memory integrity on.
        memoryIntegrityBlockers: resolved.tweaks.some(
          (t) => t.id === "security.memory-integrity" && hasWork(t)
        )
          ? clone(fixtures.memoryIntegrityBlockers)
          : [],
      }
    },

    "plan.apply": ({ tweakIds, skipRestorePoint, items }) => {
      requireAdmin()
      const resolved = resolvePicks(tweakIds)
      beginChange()
      // Everything the run applies joins the saved selection, as setup --include does, so a dependency the selection
      // excluded comes back in, and so do the tweaks that leaving a pick out left out, as selecting an app brings them
      // back; a selection that no longer resolves isn't saved.
      const previous = state.selection
      const chosen = new Set(resolve(previous).tweaks.map((t) => t.id))
      const added = resolved.tweaks
        .map((t) => t.id)
        .filter((id) => !chosen.has(id))
      added.push(...excludedDependents(previous, added))
      const updated = modify(previous, added, [])
      try {
        strict(resolve(updated))
      } catch (error) {
        state.changing = false
        throw error
      }
      saveSelection(updated)
      const started = startApply(
        {
          method: "plan.apply",
          tweakIds,
          findingIds: [],
          newUsers: false,
          ...(items === undefined ? {} : { items }),
        },
        resolved.tweaks,
        skipRestorePoint ?? false,
        previous
      )
      // The batch keeps what joined, so undoing the whole run takes it back out. App picks joined already: the Apps
      // screen saves one when it's ticked, so the batch keeps those too.
      const included = distinct([
        ...added.filter((id) => !previous.include.includes(id)),
        ...tweakIds.filter(
          (id) => previous.include.includes(id) && find(id).category === "apps"
        ),
      ])
      const unexcluded = added.filter((id) => previous.exclude.includes(id))
      if (included.length + unexcluded.length > 0)
        state.edits.set(started.batchId, { included, unexcluded })
      return started
    },

    "setup.preview": () => {
      const { selection, warning } = loadSelection()
      const resolved = strict(resolve(selection))
      const pending = [...resolved.tweaks.filter(hasWork), ...scanFixes()]
      return {
        items: pending.map(planItem),
        rebootRequired: pending.some((t) => t.requiresReboot),
        addedDependencies: resolved.added,
        changeCount: pending.reduce(
          (sum, t) =>
            sum + t.changes.filter((c) => c.status === "pending").length,
          0
        ),
        alreadyApplied: resolved.tweaks.filter((t) => t.state === "applied")
          .length,
        notApplicable: resolved.tweaks.filter(
          (t) => t.state === "notApplicable"
        ).length,
        unknown: resolved.tweaks
          .filter((t) => t.state === "unknown")
          .map((t) => ({ id: t.id, title: t.title, reason: t.stateReason })),
        warnings: warning ? [...resolved.warnings, warning] : resolved.warnings,
        // Without admin the saved selection, and so its answers, can't be read.
        choices: elevated
          ? unanswered(selection).flatMap((t) => {
              const loses = fixtures.setupChoices[t.id]
              if (loses === undefined) return []
              return [
                {
                  id: t.id,
                  title: t.title,
                  category: t.category,
                  loses,
                  state: t.state,
                  suggestRemove: fixtures.suggestRemove.has(t.id),
                },
              ]
            })
          : [],
        // Read only when a pending tweak turns Memory integrity on.
        memoryIntegrityBlockers: pending.some(
          (t) => t.id === "security.memory-integrity"
        )
          ? clone(fixtures.memoryIntegrityBlockers)
          : [],
      }
    },

    "setup.answer": ({ remove, keep }) => {
      requireAdmin()
      const ids = [...remove, ...keep]
      if (ids.length === 0) fail("invalidParams", "Answer at least one choice.")
      for (const id of ids) {
        const tweak = find(id)
        if (!(id in fixtures.setupChoices))
          fail("invalidParams", `${tweak.title} isn't one of setup's choices.`)
      }
      const both = remove.find((id) => keep.includes(id))
      if (both)
        fail(
          "invalidParams",
          `${find(both).title} can't be both kept and removed.`
        )
      refuseWhileChanging()
      return choose(distinct(remove), distinct(keep))
    },

    // newUsers adds the Default user profile's copies of per-user changes; the mock keeps no such profile, so it runs as without.
    "setup.apply": ({ skipRestorePoint, newUsers, items }) => {
      requireAdmin()
      beginChange()
      let tweaks: MutableTweak[]
      try {
        // The scan runs now, so its fixes join the same batch.
        tweaks = [...strict(resolve(state.selection)).tweaks, ...scanFixes()]
      } catch (error) {
        state.changing = false
        throw error
      }
      return startApply(
        {
          method: "setup.apply",
          tweakIds: [],
          findingIds: [],
          newUsers: newUsers ?? false,
          ...(items === undefined ? {} : { items }),
        },
        tweaks,
        skipRestorePoint ?? false
      )
    },

    "history.list": () => {
      requireAdmin()
      // A batch with no entries is one whose every tweak failed before changing anything.
      return state.journal
        .filter((batch) => batch.kind === "tweaks")
        .map(historyBatch)
        .filter((b) => b.changes > 0)
    },

    "history.revert": (params) => {
      if (
        !params ||
        typeof params.batchId !== "string" ||
        params.batchId.trim().length === 0 ||
        !validExtent(params.lastEntry)
      )
        fail("invalidParams", "Provide the batch's confirmed journal extent.")
      const { batchId, lastEntry: confirmedLastEntry, tweakIds } = params
      // Null undoes the whole batch; an empty list is a mistake, not "everything".
      if (tweakIds?.length === 0)
        fail("invalidParams", "Pick at least one tweak to undo.")
      requireAdmin()
      confirmedBatch(batchId, confirmedLastEntry)
      return runUndo(batchId, tweakIds ?? null, () => {
        const batch = confirmedBatch(batchId, confirmedLastEntry)
        const entries = batch.entries ?? fail("historyChanged", HISTORY_CHANGED)
        const undoneBefore = undoneAlready(entries)
        const elsewhere = new Set<string>()
        const summary = revert(
          batch,
          tweakIds ? new Set(tweakIds) : null,
          elsewhere
        )
        // Undoing a tweak by name, or a batch of that one tweak, leaves it out of setup. Undoing a whole run also
        // takes back what it added to the selection. A tweak whose change stays for another account to undo is still
        // in effect, so its place in the selection stays too.
        const undone =
          tweakIds ??
          distinct(
            entries
              .filter((entry) => entry.status !== "rolledBack")
              .map((entry) => entry.tweakId)
          )
        if (tweakIds || undone.length === 1) {
          const chosen = new Set(
            resolve(state.selection).tweaks.map((t) => t.id)
          )
          const drop = undone.filter(
            (id) => chosen.has(id) && !elsewhere.has(id)
          )
          // One that leaving another out left out already is out on purpose now, so picking that other again leaves it out.
          const recorded = undone.filter(
            (id) =>
              !chosen.has(id) &&
              !elsewhere.has(id) &&
              Object.hasOwn(state.selection.backWith, id)
          )
          // Selecting an app again, or applying a tweak again, brings back what leaving it out left out, so those need
          // no step of their own. An undone tweak does, even one that needs another undone with it.
          if (drop.length + recorded.length > 0) {
            const { left } = chooseIds([], [...drop, ...recorded])
            summary.leftOut = [...drop, ...Object.keys(left)].map((id) => ({
              id,
              title: historyTitle(batch, id),
              category: find(id).category,
              backWith: left[id]?.[0] ?? null,
            }))
          }
        }
        if (!tweakIds)
          takeBack(batch.id, new Set([...undoneBefore, ...elsewhere]))
        return summary
      })
    },

    "history.revertAll": (params) => {
      if (!params || !Array.isArray(params.batches))
        fail(
          "invalidParams",
          "Provide the confirmed batches and their extents."
        )
      const confirmed = confirmExtents(params.batches)
      return runUndo(null, null, () => {
        const batches = confirmedActiveBatches(confirmed)
        const summary: MutableRevertSummary = {
          restored: 0,
          errors: [],
          leftOut: [],
          succeededDependents: [],
          failedDependents: [],
          explorer: null,
          kept: [],
          otherAccounts: [],
          rebootRequired: false,
        }
        for (const batch of batches) {
          if (!batch.entries) {
            summary.errors.push(unreadable(batch.id))
            continue
          }
          const undoneBefore = undoneAlready(batch.entries)
          const elsewhere = new Set<string>()
          const result = revert(batch, null, elsewhere)
          takeBack(batch.id, new Set([...undoneBefore, ...elsewhere]))
          summary.restored += result.restored
          summary.errors.push(...result.errors)
          summary.kept.push(...result.kept)
          summary.otherAccounts.push(...result.otherAccounts)
          summary.rebootRequired ||= result.rebootRequired
          // The host restarts Explorer once, after the last batch.
          summary.explorer ??= result.explorer
        }
        return summary
      })
    },

    "scan.run": () => ({
      findings: clone(findings()),
      skipped: elevated ? [] : [...fixtures.scanSkippedWithoutAdmin],
    }),

    "scan.fix": ({ findingIds, skipRestorePoint, items }) => {
      requireAdmin()
      if (findingIds.length === 0)
        fail("invalidParams", "Pick at least one finding.")
      beginChange()
      let fixes: MutableTweak[]
      try {
        // Scan again: the fixes are made for what the PC has now.
        const found = findings()
        fixes = distinct(findingIds.map((id) => id.toLowerCase())).map((id) => {
          const finding =
            found.find((f) => f.id.toLowerCase() === id) ??
            fail(
              "notFound",
              `"${id}" isn't found on this PC any more. Scan again.`
            )
          return (
            state.fixes[finding.id] ??
            fail(
              "invalidParams",
              `${finding.title} has no automatic fix: follow its steps.`
            )
          )
        })
      } catch (error) {
        state.changing = false
        throw error
      }
      return startApply(
        {
          method: "scan.fix",
          tweakIds: [],
          findingIds,
          newUsers: false,
          ...(items === undefined ? {} : { items }),
        },
        fixes,
        skipRestorePoint ?? false
      )
    },

    // Answered at once: never behind the run it reports.
    "changes.status": () => ({
      run: state.run && clone(state.run),
      undo: state.undo && clone(state.undo),
    }),

    "apps.list": () => {
      const { selection } = loadSelection()
      const chosen = new Set(resolve(selection).tweaks.map((t) => t.id))
      return [
        ...state.tweaks
          .filter((t) => t.category === "apps")
          .map((t) => appEntry(t, chosen.has(t.id))),
        // A removed package Windows no longer lists stays only while it's picked.
        ...state.packages
          .filter((t) => t.state !== "applied" || chosen.has(t.id))
          .map((t) => packageEntry(t, chosen.has(t.id)))
          .sort(byTitle),
        ...clone(fixtures.keepList),
        ...fixtures.otherApps
          .filter((app) => app.kept)
          .map(keptEntry)
          .sort(byTitle),
      ]
    },

    "apps.setSelected": ({ tweakId, selected }) => {
      requireAdmin()
      refuseWhileChanging()
      // Only a package Windows lists can be picked, and not one Zeroframe keeps.
      const kept = otherApp(tweakId)
      if (selected && kept?.kept)
        fail(
          "invalidParams",
          `Zeroframe doesn't remove ${kept.name}. ${kept.kept}.`
        )
      const tweak = find(tweakId)
      if (tweak.category !== "apps")
        fail("invalidParams", `${tweak.title} isn't an app.`)
      // Leaving an app installed leaves out the tweaks that need it removed; removing it brings back those it left out.
      return selected ? choose([tweak.id], []) : choose([], [tweak.id])
    },

    "games.list": () => [],

    "games.setAction": () =>
      fail(
        "notImplemented",
        "Game sessions come in a later version of Zeroframe."
      ),

    "checklist.list": () => {
      const items = state.checklist.map((item) => ({
        ...clone(item),
        done: elevated && state.done.has(item.id),
      }))
      state.checklistIds = new Set(items.map((i) => i.id))
      const taken = new Date()
      return {
        items,
        games: emptyChecklist ? [] : clone(fixtures.checklistGames),
        taken: taken.toISOString(),
        counts: countChecklist(items),
        canMark: elevated,
        portHistory: emptyChecklist
          ? null
          : fixtures.checklistPortHistory(taken),
      }
    },

    "checklist.setDone": ({ id, done }) => {
      requireAdmin()
      refuseWhileChanging()
      // Only current checks can be newly marked; removing an old saved mark still works.
      if (done && !state.checklistIds.has(id))
        fail(
          "notFound",
          `The checklist has no item "${id}". Check again and retry.`
        )
      if (done) state.done.add(id)
      else state.done.delete(id)
    },
  }

  return {
    kind: "mock",

    async call<M extends RpcMethod>(
      method: M,
      ...params: RpcParams<M> extends void ? [] : [RpcParams<M>]
    ): Promise<RpcResult<M>> {
      const handler = methods[method] as (
        p: RpcParams<M>
      ) => RpcResult<M> | Promise<RpcResult<M>>
      const reply = delay(120 + Math.random() * 140)
      try {
        // The host checks and starts the work before it replies, so events can arrive first.
        return clone(await handler(clone(params[0]) as RpcParams<M>))
      } finally {
        await reply
      }
    },

    on<E extends BridgeEvent>(
      event: E,
      handler: (payload: BridgeEvents[E]) => void
    ) {
      const set = handlers.get(event) ?? new Set()
      const wrapped = handler as (payload: unknown) => void
      set.add(wrapped)
      handlers.set(event, set)
      return () => {
        set.delete(wrapped)
      }
    },
  }
}
