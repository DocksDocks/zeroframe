import {
  CircleAlertIcon,
  CircleCheckIcon,
  CircleHelpIcon,
  CircleXIcon,
} from "lucide-react"

import { cn } from "@/lib/utils"

export type Status = "ok" | "action" | "unknown" | "failed"

const icons = {
  ok: { Icon: CircleCheckIcon, className: "text-success", label: "OK" },
  action: {
    Icon: CircleAlertIcon,
    className: "text-warning",
    label: "Needs action",
  },
  unknown: {
    Icon: CircleHelpIcon,
    className: "text-muted-foreground",
    label: "Unknown",
  },
  failed: { Icon: CircleXIcon, className: "text-danger", label: "Off" },
} as const

/** Colored status glyph with an accessible label. */
export function StatusIcon({
  status,
  label,
  className,
}: {
  status: Status
  label?: string
  className?: string
}) {
  const { Icon, className: tone, label: fallback } = icons[status]
  return (
    <Icon
      role="img"
      aria-label={label ?? fallback}
      className={cn("size-4 shrink-0", tone, className)}
    />
  )
}

/** Maps a tri-state reading (null = unreadable) to a status. */
export function statusOf(value: boolean | null): Status {
  if (value === null) return "unknown"
  return value ? "ok" : "failed"
}
