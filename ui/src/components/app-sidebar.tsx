import {
  ClipboardCheckIcon,
  HistoryIcon,
  LayoutGridIcon,
  ListTodoIcon,
  PackageIcon,
  ShieldAlertIcon,
  SlidersHorizontalIcon,
  type LucideIcon,
} from "lucide-react"

import { bridge } from "@/bridge"
import { ADMIN_NOTICE_ID, useAdminReason } from "@/lib/admin"
import { usePending } from "@/lib/pending"
import { href, type Route } from "@/lib/router"
import { cn } from "@/lib/utils"

const items: { route: Route; label: string; icon: LucideIcon }[] = [
  { route: "overview", label: "Overview", icon: LayoutGridIcon },
  { route: "optimize", label: "Optimize", icon: SlidersHorizontalIcon },
  { route: "review", label: "Review and apply", icon: ClipboardCheckIcon },
  { route: "apps", label: "Apps", icon: PackageIcon },
  // The Game session route remains available for old bookmarks until the service ships.
  { route: "checklist", label: "Checklist", icon: ListTodoIcon },
  { route: "history", label: "History", icon: HistoryIcon },
]

export function AppSidebar({ route }: { route: Route }) {
  const pendingCount = usePending().size
  const adminReason = useAdminReason()

  return (
    <nav
      aria-label="Main"
      className="sticky top-0 flex h-svh w-14 shrink-0 flex-col overflow-y-auto border-r border-sidebar-border bg-sidebar md:w-56"
    >
      <div className="flex h-16 items-center gap-2.5 px-4">
        <Logo />
        <span className="hidden font-serif text-[18px] font-medium tracking-tight text-foreground md:inline">
          Zeroframe
        </span>
      </div>

      {/* Stays up while Zeroframe can't change anything; disabled controls point at it with aria-describedby. */}
      {adminReason && (
        <p
          id={ADMIN_NOTICE_ID}
          title={adminReason}
          className="mx-2 mb-3 flex items-start gap-2 rounded-md bg-warning-tint px-2.5 py-2 text-xs leading-snug text-warning-tint-foreground"
        >
          <ShieldAlertIcon className="size-4 shrink-0" aria-hidden />
          <span className="sr-only md:not-sr-only">{adminReason}</span>
        </p>
      )}

      <ul className="flex flex-col gap-0.5 px-2">
        {items.map(({ route: target, label, icon: Icon }) => {
          const active = target === route
          const count =
            target === "review" && pendingCount > 0 ? pendingCount : undefined
          return (
            <li key={target}>
              <a
                href={href(target)}
                aria-current={active ? "page" : undefined}
                aria-label={count ? `${label}, ${count} pending` : undefined}
                title={label}
                className={cn(
                  "flex h-8 items-center gap-2.5 rounded-md px-2.5 text-sm text-sidebar-foreground transition-colors duration-(--motion-fast)",
                  "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                  "focus-visible:outline-2 focus-visible:outline-offset-0 focus-visible:outline-ring",
                  active && "bg-sidebar-accent font-medium text-foreground"
                )}
              >
                <Icon className="size-4 shrink-0" aria-hidden />
                <span className="sr-only md:not-sr-only md:truncate">
                  {label}
                </span>
                {count !== undefined && (
                  <span className="ml-auto hidden rounded-full bg-primary px-1.5 text-[11px] leading-[18px] font-medium text-primary-foreground tabular-nums md:inline">
                    {count}
                  </span>
                )}
              </a>
            </li>
          )
        })}
      </ul>

      {bridge.kind === "mock" && (
        <p className="mt-auto hidden px-4 py-4 text-xs text-muted-foreground md:block">
          Demo data · not connected to Windows
        </p>
      )}
    </nav>
  )
}

/** The app icon, from assets/icon/make.mjs. */
function Logo() {
  return <img src="/zeroframe.png" alt="" className="size-6 shrink-0" />
}
