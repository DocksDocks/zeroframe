import type { TweakSummary } from "@/bridge"
import { createStore, useStore } from "@/lib/store"

/** Tweaks the user switched on but hasn't applied yet. */
const pending = createStore<ReadonlyMap<string, TweakSummary>>(new Map())

/** Bumped on every change, so a finished run can tell new picks from leftovers. */
let version = 0

function update(change: (next: Map<string, TweakSummary>) => void) {
  pending.set((previous) => {
    const next = new Map(previous)
    change(next)
    version++
    return next
  })
}

export function usePending() {
  return useStore(pending)
}

export function pendingVersion() {
  return version
}

export function setPending(tweak: TweakSummary, on: boolean) {
  update((next) => {
    if (on) next.set(tweak.id, tweak)
    else next.delete(tweak.id)
  })
}

export function addPending(tweaks: TweakSummary[]) {
  update((next) => {
    for (const tweak of tweaks) next.set(tweak.id, tweak)
  })
}

export function removePending(ids: string[]) {
  update((next) => {
    for (const id of ids) next.delete(id)
  })
}

export function clearPending() {
  update((next) => next.clear())
}
