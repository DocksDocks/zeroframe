// Wire contract between the UI and the Zeroframe host (camelCase JSON).
// Requests:  {id, method, params}
// Replies:   {id, result} | {id, error: {code, message}}
// Events:    {event, payload}
// Every DTO, method and event comes from ./contract, which Zeroframe.Host generates from its records.

import type { BridgeEvents, RpcMethods } from "./contract"

export type * from "./contract"

export type RpcMethod = keyof RpcMethods
export type RpcParams<M extends RpcMethod> = RpcMethods[M]["params"]
export type RpcResult<M extends RpcMethod> = RpcMethods[M]["result"]
export type BridgeEvent = keyof BridgeEvents

export interface Bridge {
  readonly kind: "webview" | "mock"
  // The RPC cache calls call as a plain function, so it can't use `this`.
  call<M extends RpcMethod>(
    this: void,
    method: M,
    ...params: RpcParams<M> extends void ? [] : [RpcParams<M>]
  ): Promise<RpcResult<M>>
  on<E extends BridgeEvent>(
    event: E,
    handler: (payload: BridgeEvents[E]) => void,
    onInvalid?: (raw: unknown) => void
  ): () => void
}

/**
 * The host's codes: notFound, invalidParams, selection, busy, sessionOpen, needsAdmin, storage, restart, notImplemented and
 * internal.
 * The UI adds timeout when no reply comes and invalidReply when a reply can't be decoded. The message is one sentence
 * for the user, shown as is.
 */
export interface RpcError {
  code: string
  message: string
}

export type HostMessage =
  | { id: string; result: unknown }
  | { id: string; error: RpcError }
  | { event: string; payload: unknown }
