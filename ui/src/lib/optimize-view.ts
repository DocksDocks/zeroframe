import type { ProfileId } from "@/bridge"
import { createStore, useStore } from "@/lib/store"

/** Profile tab shown on Optimize; Overview sets it before navigating. */
const activeProfile = createStore<ProfileId>("competitive")

export function useActiveProfile() {
  return useStore(activeProfile)
}

export function setActiveProfile(profile: ProfileId) {
  activeProfile.set(profile)
}
