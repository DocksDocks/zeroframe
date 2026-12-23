import type { PackagePreview } from "@/bridge"
import { listOf, quoted } from "@/lib/labels"

const distinct = (items: string[]) => [...new Set(items)]

/**
 * The drivers a run installs, which applying accepts: where each comes from (Windows Update, or the Update Catalog
 * package Zeroframe pins when Windows Update offers nothing newer), what each device runs now and gets, the download,
 * what restarts and what undo does with it, from Zeroframe's list rather than asking either. The notice's text only, as
 * BlockersNotice's: setup's preview and Review each give it a row of their list, with an info-colored DownloadIcon.
 */
export function InstallList({
  packages,
}: {
  packages: readonly PackagePreview[]
}) {
  const one = packages.length === 1
  const closeFirst = distinct(packages.flatMap((p) => p.closeFirst))
  const recheck = distinct(packages.flatMap((p) => p.recheck))
  const sources = distinct(packages.map((p) => p.source))
  // A source all of them share reads once; otherwise each row names its own.
  const shared = sources.length === 1 ? sources[0] : null
  return (
    <>
      Applying installs {one ? "this driver" : "these drivers"}
      {shared ? ` from ${shared}` : ""}. {packages[0]?.licence}
      {/* Spans, since each row's text is a span. */}
      <span className="mt-1 flex flex-col gap-1">
        {packages.map((p) => {
          const publisher = p.publisher.trim()
          return (
            <span key={p.name} className="flex flex-col wrap-break-word">
              <span>
                <span className="font-medium">{p.name}</span>{" "}
                <span className="text-muted-foreground">
                  {publisher ? `(${publisher}) · ` : "· "}
                  {p.current}
                  <span className="px-1" aria-label="to">
                    →
                  </span>
                  {p.target}, expected {p.expected}, {p.download}
                  {shared ? "" : ` from ${p.source}`}
                </span>
              </span>
              <span className="text-muted-foreground">
                {[
                  p.restart
                    ? "Needs a restart."
                    : p.mayRestart && "May need a restart.",
                  p.disruption && `${p.disruption}.`,
                  p.undoNote,
                ]
                  .filter((part) => typeof part === "string")
                  .join(" ")}
              </span>
            </span>
          )
        })}
      </span>
      {closeFirst.length > 0 && (
        <span className="mt-1 block">
          Close {listOf(closeFirst)} before applying: installing a driver
          restarts the device.
        </span>
      )}
      {recheck.length > 0 && (
        <span className="mt-1 block">
          Then checks {quoted(recheck)} again: a new driver can reset{" "}
          {recheck.length === 1 ? "it" : "them"}.
        </span>
      )}
    </>
  )
}
