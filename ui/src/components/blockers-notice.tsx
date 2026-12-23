import type { MemoryIntegrityBlocker } from "@/bridge"

/**
 * Drivers Memory integrity may keep from loading after the restart: known holes, which Windows' vulnerable driver
 * blocklist is for, then input filters from outside Windows, which only Windows Security can judge. The notice's text
 * only: setup's preview and Review each give it a row of their list, with a warning-colored ShieldAlertIcon.
 */
export function BlockersNotice({
  blockers,
}: {
  blockers: readonly MemoryIntegrityBlocker[]
}) {
  const one = blockers.length === 1
  return (
    <>
      After the restart, Memory integrity may block{" "}
      {one ? "this driver" : "these drivers"}, and what uses{" "}
      {one ? "it" : "them"} can stop working. Core isolation in Windows Security
      names any it finds incompatible.
      {/* Spans, since each row's text is a span. Keyed by place: two services can ship a driver of the same name. */}
      <span className="mt-1 flex flex-col gap-0.5">
        {blockers.map((blocker, index) => (
          <span key={index} className="wrap-break-word">
            <span className="font-medium">{blocker.file}</span>
            <span className="text-muted-foreground">
              {" · "}
              {blocker.kind === "knownHole"
                ? `known security hole: ${blocker.what}`
                : `filter on ${blocker.what}`}
            </span>
          </span>
        ))}
      </span>
    </>
  )
}
