import { useCallback, useEffect, useRef, useSyncExternalStore } from "react"

import { bridge } from "@/bridge"
import type { RpcMethod, RpcParams, RpcResult } from "@/bridge"
import { HostError } from "@/bridge/webview"

type Args<M extends RpcMethod> = RpcParams<M> extends void ? [] : [RpcParams<M>]

interface Entry {
  data?: unknown
  error?: Error
  loading: boolean
  stale?: boolean
}

const EMPTY: Entry = { loading: true }
const cache = new Map<string, Entry>()
const keyListeners = new Map<string, Set<() => void>>()
/** Monotonic token for each load; an older one's reply is dropped, even after invalidation deletes its key. */
let nextGeneration = 0
const generations = new Map<string, number>()
/** Keys written in place while a load was out. That load read the old state, so a new one replaces its reply. */
const rewritten = new Set<string>()
/** The write saving each key's latest in-place change; a load waits for it, since the host may read before it saves. */
const writes = new Map<string, Promise<unknown>>()

function notifyKey(key: string) {
  keyListeners.get(key)?.forEach((listener) => listener())
}

function subscribeKey(key: string, listener: () => void) {
  let listeners = keyListeners.get(key)
  if (!listeners) {
    listeners = new Set()
    keyListeners.set(key, listeners)
  }
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0) keyListeners.delete(key)
  }
}

function subscribeKeys(keys: readonly string[], listener: () => void) {
  const unsubscribes = [...new Set(keys)].map((key) =>
    subscribeKey(key, listener)
  )
  return () => {
    for (const unsubscribe of unsubscribes) unsubscribe()
  }
}

function keyOf(method: RpcMethod, params: unknown) {
  return `${method} ${JSON.stringify(params ?? null)}`
}

const call = bridge.call as (
  method: RpcMethod,
  params?: unknown
) => Promise<unknown>

function load(key: string) {
  const split = key.indexOf(" ")
  const method = key.slice(0, split) as RpcMethod
  const params: unknown = JSON.parse(key.slice(split + 1))
  const generation = ++nextGeneration
  generations.set(key, generation)

  function settle(entry: () => Entry) {
    if (generations.get(key) !== generation) return
    if (rewritten.delete(key)) {
      load(key)
      return
    }
    cache.set(key, entry())
    notifyKey(key)
  }

  function send() {
    if (generations.get(key) !== generation) return
    call(method, params ?? undefined).then(
      (data) => settle(() => ({ data, loading: false })),
      (error: Error) =>
        settle(() => ({ ...cache.get(key), error, loading: false }))
    )
  }

  const next: Entry = { ...cache.get(key), loading: true }
  delete next.stale
  cache.set(key, next)
  notifyKey(key)
  const saving = writes.get(key)
  if (saving) void saving.then(send, send)
  else send()
}

/** Cached read of an RPC method; stale data stays visible while it reloads. */
export function useRpc<M extends RpcMethod>(method: M, ...args: Args<M>) {
  const key = keyOf(method, args[0])
  const subscribe = useCallback(
    (listener: () => void) => subscribeKey(key, listener),
    [key]
  )
  const entry = useSyncExternalStore(subscribe, () => cache.get(key) ?? EMPTY)

  useEffect(() => {
    const current = cache.get(key)
    if (!current || (current.stale && !current.loading)) load(key)
  }, [key])

  return {
    data: entry.data as RpcResult<M> | undefined,
    error: entry.error,
    loading: entry.loading || !!entry.stale,
  }
}

/** Cached reads of one method for several params, in their order; shares the cache with useRpc. */
export function useRpcEach<M extends RpcMethod>(
  method: M,
  params: RpcParams<M>[]
) {
  // JSON never contains a raw newline, so it separates keys safely.
  const group = params.map((p) => keyOf(method, p)).join("\n")
  const snapshotRef = useRef<{ group: string; entries: Entry[] } | null>(null)
  const subscribe = useCallback(
    (listener: () => void) =>
      subscribeKeys(group ? group.split("\n") : [], listener),
    [group]
  )
  const getSnapshot = useCallback(() => {
    const next = group
      ? group.split("\n").map((key) => cache.get(key) ?? EMPTY)
      : []
    const previous = snapshotRef.current
    if (
      previous?.group === group &&
      previous.entries.length === next.length &&
      previous.entries.every((entry, i) => entry === next[i])
    ) {
      return previous.entries
    }
    snapshotRef.current = { group, entries: next }
    return next
  }, [group])
  const entries = useSyncExternalStore(subscribe, getSnapshot)

  useEffect(() => {
    for (const key of group ? group.split("\n") : []) {
      const current = cache.get(key)
      if (!current || (current.stale && !current.loading)) load(key)
    }
  }, [group])

  return entries.map((entry) => ({
    data: entry.data as RpcResult<M> | undefined,
    error: entry.error,
    loading: entry.loading || !!entry.stale,
  }))
}

/** Reloads every cached read whose method starts with the prefix, e.g. "tweaks.". */
export function refetch(prefix: string) {
  for (const key of [...cache.keys()]) {
    if (key.startsWith(prefix)) load(key)
  }
}

/**
 * Marks cached reads whose method starts with `prefix` out of date: subscribed reads reload at once, unsubscribed
 * `plan.preview ` entries are dropped, and other unsubscribed entries wait until a hook mounts them again.
 */
export function invalidate(prefix: string) {
  for (const key of [...cache.keys()]) {
    if (!key.startsWith(prefix)) continue
    if ((keyListeners.get(key)?.size ?? 0) > 0) {
      load(key)
      continue
    }
    const entry = cache.get(key)
    if (
      !entry ||
      key.startsWith("plan.preview ") ||
      (entry.data === undefined && entry.error === undefined)
    ) {
      cache.delete(key)
      generations.delete(key)
      rewritten.delete(key)
    } else {
      generations.delete(key)
      rewritten.delete(key)
      cache.set(key, { ...entry, loading: false, stale: true })
    }
  }
}

/**
 * Shows a change in a cached read at once, then saves it with `write`. A load of that read already out
 * answers from the old state, so its reply is dropped for a new load sent once the write is done.
 */
export async function updateCached<M extends RpcMethod, T>(
  method: M,
  params: RpcParams<M> | undefined,
  update: (data: RpcResult<M>) => RpcResult<M>,
  write: () => Promise<T>
): Promise<T> {
  const key = keyOf(method, params)
  const entry = cache.get(key)
  if (entry?.data !== undefined) {
    cache.set(key, { ...entry, data: update(entry.data as RpcResult<M>) })
    if (entry.loading) rewritten.add(key)
    notifyKey(key)
  }
  const saving = write()
  writes.set(key, saving)
  try {
    return await saving
  } finally {
    if (writes.get(key) === saving) writes.delete(key)
  }
}

/** Turns a host error into one line of UI copy. */
export function errorMessage(error: unknown) {
  return error instanceof Error
    ? error.message
    : "Something went wrong. Try again."
}

/** The host's error code, such as "needsAdmin" or "busy"; undefined for other failures. */
export function errorCode(error: unknown) {
  return error instanceof HostError ? error.code : undefined
}
