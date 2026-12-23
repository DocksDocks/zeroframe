import type * as React from "react"
import {
  DownloadIcon,
  Link2Icon,
  ShieldAlertIcon,
  ShieldCheckIcon,
  TriangleAlertIcon,
} from "lucide-react"

import type { MemoryIntegrityBlocker, PlanItem } from "@/bridge"
import { BlockersNotice } from "@/components/blockers-notice"
import { InstallList } from "@/components/install-list"
import { quoted } from "@/lib/labels"
import { useRpcEach } from "@/lib/rpc"

/**
 * Shared notes list for SetupDialog and ReviewList: restore point, added dependencies, driver installs,
 * Memory integrity blockers, warnings, and any caller-specific rows passed as children.
 */
export function PreviewNotes({
  items,
  addedDependencies,
  warnings,
  memoryIntegrityBlockers,
  restorePointNote,
  compact = false,
  children,
}: {
  items: readonly PlanItem[]
  addedDependencies: readonly string[]
  warnings: readonly string[]
  memoryIntegrityBlockers: readonly MemoryIntegrityBlocker[]
  restorePointNote?: React.ReactNode
  compact?: boolean
  children?: React.ReactNode
}) {
  const hasWork = items.length > 0
  // Added tweaks are usually in the list already; ones with nothing to do aren't, so read their titles.
  const missingDependencyIds = addedDependencies.filter(
    (id) => !items.some((item) => item.id === id)
  )
  const fetchedDependencies = useRpcEach(
    "tweaks.get",
    missingDependencyIds.map((id) => ({ id }))
  )
  const fetchedTitles = new Map(
    missingDependencyIds.map(
      (id, index) => [id, fetchedDependencies[index]?.data?.title] as const
    )
  )
  const addedTitles = addedDependencies.map(
    (id) =>
      items.find((item) => item.id === id)?.title ?? fetchedTitles.get(id) ?? id
  )
  const packages = items.flatMap((item) => item.package ?? [])
  const restoreNote =
    restorePointNote === undefined ? (
      compact ? (
        hasWork ? (
          "Windows saves a restore point first. Undo any batch from History."
        ) : null
      ) : (
        <div className="flex flex-col gap-0.5">
          <span className="font-medium">Restore point first</span>
          <span className="text-muted-foreground">
            Windows saves one before the first change. Every change can be
            undone from History.
          </span>
        </div>
      )
    ) : (
      restorePointNote
    )

  const list = (
    <ul
      className={
        compact
          ? "flex flex-col gap-2 px-3 py-2.5 text-[13px]"
          : "flex flex-col gap-2.5 rounded-xl border border-border bg-panel px-4 py-3 text-sm"
      }
    >
      {restoreNote && (
        <PreviewNoteItem
          icon={<ShieldCheckIcon className="text-success" />}
          compact={compact}
        >
          {restoreNote}
        </PreviewNoteItem>
      )}
      {hasWork && addedTitles.length > 0 && (
        <PreviewNoteItem
          icon={<Link2Icon className="text-info" />}
          compact={compact}
        >
          Also applies {quoted(addedTitles)}, which your selection needs.
        </PreviewNoteItem>
      )}
      {children}
      {packages.length > 0 && (
        <PreviewNoteItem
          icon={<DownloadIcon className="text-info" />}
          compact={compact}
        >
          <InstallList packages={packages} />
        </PreviewNoteItem>
      )}
      {memoryIntegrityBlockers.length > 0 && (
        <PreviewNoteItem
          icon={<ShieldAlertIcon className="text-warning" />}
          compact={compact}
        >
          <BlockersNotice blockers={memoryIntegrityBlockers} />
        </PreviewNoteItem>
      )}
      {warnings.map((warning, index) => (
        <PreviewNoteItem
          key={index}
          icon={<TriangleAlertIcon className="text-warning" />}
          compact={compact}
        >
          <span className="wrap-break-word">{warning}</span>
        </PreviewNoteItem>
      ))}
    </ul>
  )

  return compact ? (
    // Focusable like SetupDialog's change list, so it scrolls by keyboard when the window is short.
    <div
      role="region"
      aria-label="Notes"
      tabIndex={0}
      className="overflow-y-auto rounded-lg bg-panel"
    >
      {list}
    </div>
  ) : (
    list
  )
}

/** One row inside PreviewNotes: an icon beside wrapped text. */
export function PreviewNoteItem({
  icon,
  compact = false,
  children,
}: {
  icon: React.ReactElement
  compact?: boolean
  children: React.ReactNode
}) {
  return (
    <li
      className={compact ? "flex items-start gap-2" : "flex items-start gap-3"}
    >
      <span
        className={
          compact
            ? "mt-0.5 flex shrink-0 [&_svg]:size-3.5"
            : "mt-0.5 flex shrink-0 [&_svg]:size-4"
        }
        aria-hidden
      >
        {icon}
      </span>
      <div className="min-w-0">{children}</div>
    </li>
  )
}
