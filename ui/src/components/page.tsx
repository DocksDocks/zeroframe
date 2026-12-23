import * as React from "react"
import { CircleAlertIcon, InfoIcon, TriangleAlertIcon } from "lucide-react"

import { cn } from "@/lib/utils"
import { Spinner } from "@/components/ui/spinner"

/** Screen shell. Focuses the heading on mount so route changes are announced. */
export function Page({
  title,
  description,
  actions,
  children,
  className,
}: {
  title: string
  description?: React.ReactNode
  actions?: React.ReactNode
  children: React.ReactNode
  className?: string
}) {
  const headingRef = React.useRef<HTMLHeadingElement>(null)

  React.useEffect(() => {
    headingRef.current?.focus({ preventScroll: true })
  }, [])

  return (
    <div
      className={cn(
        "mx-auto flex w-full max-w-[880px] flex-col gap-6 px-6 pt-8 pb-12 md:px-10",
        className
      )}
    >
      <header className="flex flex-wrap items-end justify-between gap-x-6 gap-y-3">
        <div className="flex min-w-0 flex-col gap-1">
          <h1
            ref={headingRef}
            tabIndex={-1}
            className="font-serif text-[26px] leading-tight font-medium tracking-tight outline-none"
          >
            {title}
          </h1>
          {description && (
            <p className="text-sm text-muted-foreground">{description}</p>
          )}
        </div>
        {actions && (
          <div className="flex shrink-0 items-center gap-2">{actions}</div>
        )}
      </header>
      {children}
    </div>
  )
}

/** Titled group on a page. */
export function Section({
  title,
  aside,
  children,
  className,
  heading: Heading = "h2",
}: {
  title: string
  aside?: React.ReactNode
  children: React.ReactNode
  className?: string
  /** h3 for a group inside another titled group. */
  heading?: "h2" | "h3"
}) {
  const id = React.useId()
  return (
    <section
      aria-labelledby={id}
      className={cn("flex flex-col gap-2", className)}
    >
      <div className="flex items-baseline justify-between gap-4 px-1">
        <Heading
          id={id}
          className="text-[13px] font-medium text-foreground-secondary"
        >
          {title}
        </Heading>
        {aside && (
          <div className="text-xs text-muted-foreground tabular-nums">
            {aside}
          </div>
        )}
      </div>
      {children}
    </section>
  )
}

/** Card whose children are rows split by hairlines. */
export function RowList({
  children,
  className,
  label,
}: {
  children: React.ReactNode
  className?: string
  label?: string
}) {
  return (
    <div
      role="list"
      aria-label={label}
      className={cn(
        "divide-y divide-border overflow-hidden rounded-xl border border-border bg-card",
        className
      )}
    >
      {children}
    </div>
  )
}

export function LoadingState({ label = "Loading" }: { label?: string }) {
  return (
    <div
      role="status"
      className="flex items-center gap-2 px-1 py-6 text-sm text-muted-foreground"
    >
      <Spinner className="size-4" aria-hidden />
      {label}
    </div>
  )
}

export function ErrorNotice({ children }: { children: React.ReactNode }) {
  return (
    <div
      role="alert"
      className="flex items-start gap-2 rounded-lg bg-danger-tint px-3 py-2 text-sm text-danger-tint-foreground"
    >
      <CircleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden />
      <div className="min-w-0">{children}</div>
    </div>
  )
}

const noticeTones = {
  info: { Icon: InfoIcon, className: "bg-info-tint text-info-tint-foreground" },
  warning: {
    Icon: TriangleAlertIcon,
    className: "bg-warning-tint text-warning-tint-foreground",
  },
} as const

/** A note that isn't an error: what else changed, or what to do next. */
export function Notice({
  tone = "info",
  id,
  children,
}: {
  tone?: keyof typeof noticeTones
  /** For controls it explains, through aria-describedby. */
  id?: string
  children: React.ReactNode
}) {
  const { Icon, className } = noticeTones[tone]
  return (
    <div
      id={id}
      className={cn(
        "flex items-start gap-2 rounded-lg px-3 py-2 text-sm",
        className
      )}
    >
      <Icon className="mt-0.5 size-4 shrink-0" aria-hidden />
      <div className="min-w-0">{children}</div>
    </div>
  )
}

/**
 * Always-mounted status region so screen readers hear notice text when it appears.
 * When empty, `sr-only` (`position: absolute`) takes it out of flex flow so it adds no gap inside `Page`.
 */
export function LiveNotice({
  message,
  tone = "info",
}: {
  message: string | undefined
  tone?: "info" | "warning"
}) {
  return (
    <div role="status" className={message ? undefined : "sr-only"}>
      {message && <Notice tone={tone}>{message}</Notice>}
    </div>
  )
}
