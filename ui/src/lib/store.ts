import { useSyncExternalStore } from "react"

export interface Store<T> {
  // useSyncExternalStore calls get and subscribe as plain functions, so they can't use `this`.
  get(this: void): T
  set(next: T | ((previous: T) => T)): void
  subscribe(this: void, listener: () => void): () => void
}

/** Minimal external store for state shared across screens. */
export function createStore<T>(initial: T): Store<T> {
  let value = initial
  const listeners = new Set<() => void>()

  return {
    get: () => value,
    set(next) {
      value =
        typeof next === "function" ? (next as (previous: T) => T)(value) : next
      listeners.forEach((listener) => listener())
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}

export function useStore<T>(store: Store<T>): T {
  return useSyncExternalStore(store.subscribe, store.get)
}
