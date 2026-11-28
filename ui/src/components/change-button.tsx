import { Notice } from "@/components/page"
import { Button } from "@/components/ui/button"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { ADMIN_NOTICE_ID, useAdminReason } from "@/lib/admin"
import { isChanging, useApplyFlow } from "@/lib/apply-flow"
import { cn } from "@/lib/utils"

/** Says changes are running while they are; the ChangeButtons near it point at it through changingNotice. */
export function ChangingNotice({ id }: { id: string }) {
  if (!isChanging(useApplyFlow())) return null
  return (
    <Notice id={id}>Changes are running. Try again when they finish.</Notice>
  )
}

/**
 * A button that changes the PC. Without admin, or while another change runs, it stays focusable but disabled and
 * says why, instead of letting each click fail. focusableWhenDisabled keeps focus on it while its own change runs.
 */
export function ChangeButton({
  className,
  disabled,
  changingNotice,
  children,
  ...props
}: React.ComponentProps<typeof Button> & {
  /** The id of the ChangingNotice this button points at while a change runs. */
  changingNotice: string
}) {
  const reason = useAdminReason()
  const changing = isChanging(useApplyFlow())

  if (!reason) {
    return (
      <Button
        className={cn("aria-disabled:opacity-50", className)}
        {...props}
        disabled={disabled || changing}
        focusableWhenDisabled={changing || props.focusableWhenDisabled}
        aria-describedby={changing ? changingNotice : props["aria-describedby"]}
      >
        {children}
      </Button>
    )
  }
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <Button
            {...props}
            disabled
            focusableWhenDisabled
            aria-describedby={ADMIN_NOTICE_ID}
            className={cn("aria-disabled:opacity-50", className)}
          />
        }
      >
        {children}
      </TooltipTrigger>
      <TooltipContent>{reason}</TooltipContent>
    </Tooltip>
  )
}
