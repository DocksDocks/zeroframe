import { Schema, Result } from "effect"
import { BridgeEvents as eventSchemas, RpcMethods } from "./contract"
import type {
  Bridge,
  BridgeEvent,
  BridgeEvents,
  RpcError,
  RpcMethod,
  RpcParams,
  RpcResult,
} from "./types"

interface WebViewHost {
  postMessage(message: unknown): void
  addEventListener(
    type: "message",
    listener: (event: MessageEvent) => void
  ): void
  removeEventListener(
    type: "message",
    listener: (event: MessageEvent) => void
  ): void
}

declare global {
  interface Window {
    chrome?: { webview?: WebViewHost }
  }
}

const REQUEST_TIMEOUT_MS = 60_000

/** Reads that check the whole PC. */
const SLOW_TIMEOUT_MS = 5 * 60_000
const slowMethods: ReadonlySet<RpcMethod> = new Set<RpcMethod>([
  "scan.run",
  "checklist.list",
  "setup.preview",
])

/**
 * Changes wait for their reply however long they take: the host always sends one, and the shell keeps the window open
 * until then. Giving up early would say a change failed while the PC is still changing.
 */
const changeMethods: ReadonlySet<RpcMethod> = new Set<RpcMethod>([
  "plan.apply",
  "setup.apply",
  "scan.fix",
  "history.revert",
  "history.revertAll",
])

export class HostError extends Error {
  readonly code: string

  constructor(error: RpcError) {
    super(error.message)
    this.name = "HostError"
    this.code = error.code
  }
}

type Decoder<T> = (input: unknown) => Result.Result<T, Schema.SchemaError>
type RpcResults = { [M in RpcMethod]: RpcResult<M> }
type DecoderCache<T> = { [K in keyof T]?: Decoder<T[K]> }

// These mapped views retain the key-to-result relationship during generic lookups.
const methods: {
  readonly [M in RpcMethod]: {
    readonly result: Schema.Codec<RpcResults[M], unknown>
  }
} = RpcMethods
const events: {
  readonly [E in BridgeEvent]: Schema.Codec<BridgeEvents[E], unknown>
} = eventSchemas
const resultDecoders: DecoderCache<RpcResults> = {}
const eventDecoders: DecoderCache<BridgeEvents> = {}
const ErrorEnvelope = Schema.Struct({
  code: Schema.String,
  message: Schema.String,
})
let errorDecoder: Decoder<RpcError> | undefined

function cachedDecoder<T, K extends keyof T>(
  cache: DecoderCache<T>,
  key: K,
  schema: Schema.Codec<T[K], unknown>
): Decoder<T[K]> {
  let decoder: Decoder<T[K]> | undefined = cache[key]
  if (!decoder) {
    decoder = Schema.decodeUnknownResult(schema, { errors: "all" })
    cache[key] = decoder
  }
  return decoder
}

function isBridgeEvent(name: string): name is BridgeEvent {
  return Object.hasOwn(eventSchemas, name)
}

function invalidReply(method: RpcMethod, error: unknown): HostError {
  console.error(
    `Zeroframe: the reply to ${method} doesn't match the contract.\n` +
      (error instanceof Error ? error.message : String(error))
  )
  return new HostError({
    code: "invalidReply",
    message: changeMethods.has(method)
      ? "Zeroframe sent a reply this window can't read, so it can't show how the change went. Check History before you try again."
      : "Zeroframe sent a reply this window can't read. Restart Zeroframe, and reinstall it if this keeps happening.",
  })
}

interface Pending {
  method: RpcMethod
  decodeResult: (raw: unknown) => void
  reject: (reason: Error) => void
  timer: ReturnType<typeof setTimeout> | undefined
}

interface Subscription<T> {
  handler: (payload: T) => void
  onInvalid: ((raw: unknown) => void) | undefined
}

type Subscriptions<T> = {
  [K in keyof T]?: Set<Subscription<T[K]>>
}

function subscriptionsFor<T, K extends keyof T>(
  handlers: Subscriptions<T>,
  event: K
): Set<Subscription<T[K]>> {
  const existing = handlers[event]
  if (existing) return existing
  const created = new Set<Subscription<T[K]>>()
  handlers[event] = created
  return created
}

export function getWebViewHost(): WebViewHost | undefined {
  return window.chrome?.webview
}

/** Bridge over WebView2: postMessage out, PostWebMessageAsJson back. */
export function createWebViewBridge(host: WebViewHost): Bridge {
  const pending = new Map<string, Pending>()
  const handlers: Subscriptions<BridgeEvents> = {}
  let sequence = 0

  function receiveEvent<E extends BridgeEvent>(name: E, raw: unknown) {
    let payload: BridgeEvents[E]
    try {
      const decoded = cachedDecoder<BridgeEvents, E>(
        eventDecoders,
        name,
        events[name]
      )(raw)
      if (Result.isFailure(decoded)) throw decoded.failure
      payload = decoded.success
    } catch (error) {
      console.error(
        `Zeroframe: the ${name} event doesn't match the contract.\n` +
          (error instanceof Error ? error.message : String(error))
      )
      handlers[name]?.forEach(({ onInvalid }) => onInvalid?.(raw))
      return
    }
    // Consumer failures must not be mistaken for decoder failures.
    handlers[name]?.forEach(({ handler }) => handler(payload))
  }

  host.addEventListener("message", (event) => {
    // PostWebMessageAsJson delivers an object; PostWebMessageAsString a string.
    let data: unknown = event.data
    if (typeof data === "string") {
      try {
        data = JSON.parse(data)
      } catch {
        return
      }
    }
    if (typeof data !== "object" || data === null) return
    if ("event" in data && typeof data.event === "string") {
      if (isBridgeEvent(data.event)) {
        receiveEvent(data.event, "payload" in data ? data.payload : undefined)
      }
      return
    }
    if (!("id" in data) || typeof data.id !== "string") return
    const request = pending.get(data.id)
    if (!request) return
    pending.delete(data.id)
    clearTimeout(request.timer)

    // A null error belongs to the full envelope; other present values must decode.
    const error = "error" in data ? data.error : undefined
    if (error !== null && error !== undefined) {
      let decoded: Result.Result<RpcError, Schema.SchemaError>
      try {
        errorDecoder ??= Schema.decodeUnknownResult(ErrorEnvelope, {
          errors: "all",
        })
        decoded = errorDecoder(error)
        if (Result.isFailure(decoded)) throw decoded.failure
      } catch (cause) {
        request.reject(invalidReply(request.method, cause))
        return
      }
      request.reject(new HostError(decoded.success))
    } else {
      request.decodeResult(("result" in data ? data.result : undefined) ?? null)
    }
  })

  return {
    kind: "webview",

    call<M extends RpcMethod>(
      method: M,
      ...params: RpcParams<M> extends void ? [] : [RpcParams<M>]
    ): Promise<RpcResult<M>> {
      const id = `${Date.now().toString(36)}-${(sequence++).toString(36)}`

      return new Promise((resolve, reject) => {
        const timer = changeMethods.has(method)
          ? undefined
          : setTimeout(
              () => {
                pending.delete(id)
                // The host queues reads and writes behind a running change, so a slow reply usually means one is running.
                reject(
                  new HostError({
                    code: "timeout",
                    message:
                      "Zeroframe didn't answer in time. If changes are running, wait for them to finish, then try again.",
                  })
                )
              },
              slowMethods.has(method) ? SLOW_TIMEOUT_MS : REQUEST_TIMEOUT_MS
            )

        pending.set(id, {
          method,
          decodeResult(raw) {
            try {
              const decoded = cachedDecoder<RpcResults, M>(
                resultDecoders,
                method,
                methods[method].result
              )(raw)
              if (Result.isFailure(decoded)) throw decoded.failure
              resolve(decoded.success)
            } catch (error) {
              reject(invalidReply(method, error))
            }
          },
          reject,
          timer,
        })
        host.postMessage({ id, method, params: params[0] ?? null })
      })
    },

    on<E extends BridgeEvent>(
      event: E,
      handler: (payload: BridgeEvents[E]) => void,
      onInvalid?: (raw: unknown) => void
    ) {
      const set = subscriptionsFor<BridgeEvents, E>(handlers, event)
      const subscription = { handler, onInvalid }
      set.add(subscription)
      return () => {
        set.delete(subscription)
      }
    },
  }
}
