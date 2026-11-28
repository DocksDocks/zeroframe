import { useEffect, useSyncExternalStore } from "react"

import { bridge } from "@/bridge"
import type { RpcMethod, RpcParams, RpcResult } from "@/bridge"
import { HostError } from "@/bridge/webview"

type Args<M extends RpcMethod> = RpcParams<M> extends void ? [] : [RpcParams<M>]

interface Entry {
  data?: unknown
  error?: Error
  loading: boolean
}

const EMPTY: Entry = { loading: true }
const cache = new Map<string, Entry>()
const listeners = new Set<() => void>()
/** The latest load of each key; an older one's reply is dropped. */
const generations = new Map<string, number>()
/** Keys written in place while a load was out. That load read the old state, so a new one replaces its reply. */
const rewritten = new Set<string>()
/** The write saving each key's latest in-place change; a load waits for it, since the host may read before it saves. */
const writes = new Map<string, Promise<unknown>>()

function notify() {
  listeners.forEach((listener) => listener())
}

function subscribe(listener: () => void) {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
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
  const generation = (generations.get(key) ?? 0) + 1
  generations.set(key, generation)

  function settle(entry: () => Entry) {
    if (generations.get(key) !== generation) return
    if (rewritten.delete(key)) {
      load(key)
      return
    }
    cache.set(key, entry())
    notify()
  }

  function send() {
    call(method, params ?? undefined).then(
      (data) => settle(() => ({ data, loading: false })),
      (error: Error) =>
        settle(() => ({ ...cache.get(key), error, loading: false }))
    )
  }

  cache.set(key, { ...cache.get(key), loading: true })
  notify()
  const saving = writes.get(key)
  if (saving) void saving.then(send, send)
  else send()
}

/** Cached read of an RPC method; stale data stays visible while it reloads. */
export function useRpc<M extends RpcMethod>(method: M, ...args: Args<M>) {
  const key = keyOf(method, args[0])
  const entry = useSyncExternalStore(subscribe, () => cache.get(key) ?? EMPTY)

  useEffect(() => {
    if (!cache.has(key)) load(key)
  }, [key])

  return {
    data: entry.data as RpcResult<M> | undefined,
    error: entry.error,
    loading: entry.loading,
  }
}

const groups = new Map<string, Entry[]>()

/** The entries of several keys as one snapshot, the same array until one of them changes. */
function snapshot(group: string) {
  const next = group
    ? group.split("\n").map((key) => cache.get(key) ?? EMPTY)
    : []
  const previous = groups.get(group)
  if (
    previous?.length === next.length &&
    previous.every((entry, i) => entry === next[i])
  ) {
    return previous
  }
  groups.set(group, next)
  return next
}

/** Cached reads of one method for several params, in their order; shares the cache with useRpc. */
export function useRpcEach<M extends RpcMethod>(
  method: M,
  params: RpcParams<M>[]
) {
  // JSON never contains a raw newline, so it separates keys safely.
  const group = params.map((p) => keyOf(method, p)).join("\n")
  const entries = useSyncExternalStore(subscribe, () => snapshot(group))

  useEffect(() => {
    for (const key of group ? group.split("\n") : []) {
      if (!cache.has(key)) load(key)
    }
  }, [group])

  return entries.map((entry) => ({
    data: entry.data as RpcResult<M> | undefined,
    error: entry.error,
    loading: entry.loading,
  }))
}

/** Reloads every cached read whose method starts with the prefix, e.g. "tweaks.". */
export function refetch(prefix: string) {
  for (const key of cache.keys()) {
    if (key.startsWith(prefix)) load(key)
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
    notify()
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
