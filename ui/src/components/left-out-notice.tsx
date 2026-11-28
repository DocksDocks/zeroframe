import type { LeftOutTweak } from "@/bridge"
import { Notice } from "@/components/page"
import { quoted } from "@/lib/labels"

const titles = (tweaks: readonly LeftOutTweak[]) =>
  quoted(tweaks.map((t) => t.title))

/**
 * After undoing one tweak: setup leaves it out, so its next run doesn't make the change again. Each is picked again where
 * it's listed: Optimize doesn't list apps, the Apps screen does. Selecting an app there, or applying a tweak from
 * Optimize, brings back the tweaks that need it.
 */
export function LeftOutNotice({ tweaks }: { tweaks: readonly LeftOutTweak[] }) {
  const them = tweaks.length === 1 ? "it" : "them"
  const own = tweaks.filter((t) => t.backWith === null)
  const apps = own.filter((t) => t.category === "apps")
  const rest = own.filter((t) => t.category !== "apps")
  const along = tweaks.filter((t) => t.backWith !== null)
  // A step names its tweaks unless it covers them all.
  const named = (list: readonly LeftOutTweak[]) =>
    list.length === tweaks.length ? them : titles(list)
  const steps = [
    apps.length > 0 && `select ${named(apps)} on the Apps screen`,
    rest.length > 0 && `apply ${named(rest)} from Optimize`,
  ].filter((step) => typeof step === "string")
  const back =
    along.length === 0
      ? ""
      : `, and ${titles(along)} ${along.length === 1 ? "is" : "are"} back in with ${own.length === 1 ? "it" : "them"}`
  return (
    <Notice>
      Setup won't apply {titles(tweaks)} again. To have setup apply {them},{" "}
      {steps.join(" and ")}
      {back}.
    </Notice>
  )
}
