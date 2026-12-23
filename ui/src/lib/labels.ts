import type {
  AppRating,
  ChecklistGame,
  Evidence,
  HistoryStatus,
  OpStatus,
  ProfileId,
  Severity,
  Tier,
  TweakSummary,
  VanguardStatus,
} from "@/bridge"

export type RoleVariant = "success" | "warning" | "danger" | "info" | "neutral"

export const evidenceLabels: Record<
  Evidence,
  { label: string; variant: RoleVariant }
> = {
  measured: { label: "Measured", variant: "success" },
  recommended: { label: "Recommended", variant: "info" },
  situational: { label: "Situational", variant: "warning" },
  harmful: { label: "Harmful", variant: "danger" },
}

/** The Optimize filter chips; no tweak is rated harmful, so it gets none. */
export const evidenceOrder: Evidence[] = [
  "measured",
  "recommended",
  "situational",
]

export const tierLabels: Record<Tier, string> = {
  safe: "Safe",
  moderate: "Moderate",
  expert: "Expert",
}

export const tierBadgeVariant: Record<Tier, RoleVariant> = {
  safe: "success",
  moderate: "warning",
  expert: "danger",
}

/** Win11Debloat's rating of another installed package. */
export const ratingBadges = {
  safe: { label: "Rated safe", variant: "success" },
  optional: { label: "Rated optional", variant: "warning" },
  unsafe: { label: "Rated unsafe", variant: "danger" },
} as const satisfies Record<AppRating, { label: string; variant: RoleVariant }>

export const severityBadges = {
  harmful: { label: "Harmful", variant: "danger" },
  vanguardRisk: { label: "Vanguard risk", variant: "warning" },
  placebo: { label: "Does nothing", variant: "neutral" },
} as const satisfies Record<Severity, { label: string; variant: RoleVariant }>

export const historyStatusBadges = {
  applied: { label: "Applied", variant: "success" },
  partial: { label: "Partly in effect", variant: "warning" },
  reverted: { label: "Undone", variant: "neutral" },
} as const satisfies Record<
  HistoryStatus,
  { label: string; variant: RoleVariant }
>

/** How a live value reads when the engine has none to show. */
export const missingValueLabels: Record<OpStatus, string> = {
  satisfied: "Not set",
  pending: "Not set",
  notApplicable: "Doesn't apply",
  unknown: "Can't check",
}

/** One line for a tweak that can't be switched on, or null when it can. */
export function blockedNote(
  tweak: Pick<TweakSummary, "state" | "stateReason">
) {
  if (tweak.state === "unknown") {
    return tweak.stateReason
      ? `Can't check · ${tweak.stateReason}`
      : "Can't check"
  }
  if (tweak.state === "notApplicable") {
    return tweak.stateReason
      ? `Doesn't apply here · ${tweak.stateReason}`
      : "Doesn't apply here"
  }
  return null
}

export const vanguardLabels: Record<VanguardStatus, string> = {
  safe: "Vanguard safe",
  required: "Vanguard requires it",
  risk: "Vanguard risk",
  unknown: "Vanguard untested",
}

export const profileLabels: Record<ProfileId, string> = {
  debloat: "Debloat",
  competitive: "Competitive",
  expert: "Expert",
}

// The core sections; a game's section is its id, named by the report's games. A Map, so a section named like an
// Object.prototype member ("constructor", "__proto__") gets the fallback too.
const sectionLabels: ReadonlyMap<string, string> = new Map([
  ["bios", "BIOS"],
  ["monitor", "Monitor"],
  ["nvidia", "NVIDIA"],
  ["network", "Network"],
])

/**
 * A checklist section's heading: a core section's name, the game's name from the report's games, or else the
 * section capitalized, so a section this version doesn't know still gets one.
 */
export function sectionLabel(
  section: string,
  games: readonly ChecklistGame[] = []
) {
  return (
    sectionLabels.get(section) ??
    games.find((game) => game.id === section)?.name ??
    section.charAt(0).toUpperCase() + section.slice(1)
  )
}

/** Groups items by section in the order they arrive, which is Core's order. */
export function groupBySection<T extends { section: string }>(
  items: readonly T[]
) {
  const groups = new Map<string, T[]>()
  for (const item of items) {
    const list = groups.get(item.section) ?? []
    list.push(item)
    groups.set(item.section, list)
  }
  return [...groups.entries()]
}

/** Catalog category ids in display order, with their labels. */
const categories: [id: string, label: string][] = [
  ["power", "Power"],
  ["security", "Security"],
  ["graphics", "Graphics"],
  ["nvidia", "NVIDIA"],
  ["valorant", "VALORANT"],
  ["input", "Input"],
  ["devices", "Devices"],
  ["drivers", "Drivers"],
  ["network", "Network"],
  ["memory", "Memory"],
  ["services", "Services"],
  ["telemetry", "Telemetry"],
  ["ai", "AI features"],
  ["ads", "Ads and suggestions"],
  ["gamebar", "Game Bar"],
  ["apps", "Apps"],
  ["shell", "Explorer and taskbar"],
  ["update", "Windows Update"],
  // The scan's fixes: Windows defaults put back, applied by setup with the selection.
  ["scan", "Scan fixes"],
]

const categoryRank = new Map(categories.map(([id], index) => [id, index]))
const categoryLabels = new Map(categories)

export function categoryLabel(id: string) {
  return categoryLabels.get(id) ?? id.charAt(0).toUpperCase() + id.slice(1)
}

/** Groups items by category id, in display order. */
export function groupByCategory<T extends { category: string }>(
  items: readonly T[]
) {
  const groups = new Map<string, T[]>()
  for (const item of items) {
    const list = groups.get(item.category) ?? []
    list.push(item)
    groups.set(item.category, list)
  }
  const rank = (category: string) =>
    categoryRank.get(category) ?? categories.length
  return [...groups.entries()].sort(([a], [b]) => rank(a) - rank(b))
}

export function plural(count: number, noun: string, pluralNoun = `${noun}s`) {
  return `${count} ${count === 1 ? noun : pluralNoun}`
}

const dateFormat = new Intl.DateTimeFormat(undefined, {
  month: "short",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
})

export function formatDate(iso: string) {
  return dateFormat.format(new Date(iso))
}

const timeFormat = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit",
  minute: "2-digit",
})

export function formatTime(iso: string) {
  return timeFormat.format(new Date(iso))
}

/** "A", "A and B", "A, B and C". */
export function listOf(items: readonly string[]) {
  return items.length < 2
    ? (items[0] ?? "")
    : `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`
}

/** Titles in quotes, as listOf joins them: tweak titles read as phrases ("Remove Mail and Calendar"). */
export const quoted = (titles: readonly string[]) =>
  listOf(titles.map((title) => `“${title}”`))
