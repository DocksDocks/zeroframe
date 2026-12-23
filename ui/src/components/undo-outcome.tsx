import type { RevertSummary } from "@/bridge"
import { ExplorerNotice } from "@/components/explorer-notice"
import { LeftOutNotice } from "@/components/left-out-notice"
import { ErrorNotice, Notice } from "@/components/page"
import { plural, quoted } from "@/lib/labels"

/** How HostMethods words a batch it can't read: "Batch {id} can't be read here: …". Undoing again won't help it. */
const UNREADABLE_BATCH = /^Batch \S+ can't be read here/

export function isUnreadableBatchError(error: string): boolean {
  return UNREADABLE_BATCH.test(error)
}

/**
 * Notice stack summarizing an undo outcome for History and Review/ApplyRun.
 * In "history" context, includes the restored-count summary, reboot warning, and ExplorerNotice.
 * In "review" context, omits those three because ApplyRun renders the summary in its page header,
 * manages an interactive restart state, and renders the combined run/undo ExplorerNotice.
 */
export function UndoOutcomeNotices({
  summary,
  context,
}: {
  summary: RevertSummary
  /** "review" omits header/restart/explorer notices owned by ApplyRun; "history" renders the full stack. */
  context: "history" | "review"
}) {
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
  } = summary
  const unreadable = errors.filter(isUnreadableBatchError)
  const failed = errors.filter((error) => !isUnreadableBatchError(error))

  return (
    <>
      {/* A kept change, such as a security driver, isn't counted as undone, but had something to undo. */}
      {context === "history" &&
        (restored > 0 ||
          (errors.length === 0 &&
            kept.length === 0 &&
            otherAccounts.length === 0)) && (
          <Notice>
            {restored === 0
              ? "Nothing needed undoing."
              : `${plural(restored, "change")} undone.`}
          </Notice>
        )}
      {kept.map((line, index) => (
        <Notice key={index}>{line}</Notice>
      ))}
      {context === "history" && rebootRequired && (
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
      {context === "history" && explorer && (
        <ExplorerNotice result={explorer} />
      )}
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
        <li key={index} className="wrap-break-word">
          {message}
        </li>
      ))}
    </ul>
  )
}
