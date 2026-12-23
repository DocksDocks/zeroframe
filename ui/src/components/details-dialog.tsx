import * as React from "react"

import {
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { cn } from "@/lib/utils"

/**
 * Scrollable dialog surface for detail views. Focuses the popup itself on open so keyboard focus lands predictably
 * while content loads or when the first focusable control is a link near the bottom.
 */
export function DetailsDialogContent({
  className,
  children,
}: {
  className?: string
  children: React.ReactNode
}) {
  const popupRef = React.useRef<HTMLDivElement>(null)
  return (
    <DialogContent
      ref={popupRef}
      initialFocus={popupRef}
      className={cn("max-h-[85svh] overflow-y-auto sm:max-w-2xl", className)}
    >
      {children}
    </DialogContent>
  )
}

export function DetailsDialogHeader({
  title,
  description,
}: {
  title: React.ReactNode
  description?: React.ReactNode
}) {
  return (
    <DialogHeader className="gap-1 pr-8">
      <DialogTitle className="text-[17px] leading-snug">{title}</DialogTitle>
      {description && (
        <DialogDescription className="text-[13px]">
          {description}
        </DialogDescription>
      )}
    </DialogHeader>
  )
}

/** Two-column definition list paired with DetailField. */
export function DetailsList({
  className,
  children,
}: {
  className?: string
  children: React.ReactNode
}) {
  return (
    <dl
      className={cn(
        "grid grid-cols-1 gap-x-5 gap-y-4 sm:grid-cols-[96px_1fr]",
        className
      )}
    >
      {children}
    </dl>
  )
}
