import type { ExplorerRestartResult } from "@/bridge"
import { Notice } from "@/components/page"

/**
 * After a run or an undo that changed settings Explorer reads only when it starts: Zeroframe restarted Explorer, or the
 * host's message says what to do instead, as a warning.
 */
export function ExplorerNotice({ result }: { result: ExplorerRestartResult }) {
  return (
    <Notice tone={result.restarted ? "info" : "warning"}>
      {result.message}
    </Notice>
  )
}
