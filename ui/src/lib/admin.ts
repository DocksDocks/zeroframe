import { useRpc } from "@/lib/rpc"

/** The sidebar's notice; every control it disables points screen readers at it. */
export const ADMIN_NOTICE_ID = "admin-notice"

export const NOT_ELEVATED =
  "Not running as administrator: Zeroframe can't change anything."

/** Why Zeroframe can't make changes, or undefined when it can (or doesn't know yet: the host still refuses then). */
export function useAdminReason() {
  const { data } = useRpc("system.getInfo")
  return data?.elevated === false ? NOT_ELEVATED : undefined
}
