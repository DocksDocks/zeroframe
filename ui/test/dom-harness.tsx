import { act } from "@testing-library/react"
import type {
  BridgeEvent,
  BridgeEvents,
  RpcError,
  RpcMethod,
  RpcResult,
} from "@/bridge/types"
import { fakeHost } from "./fake-host"

export interface HostRequest {
  readonly id: string
  readonly method: string
  readonly params: unknown
}

export interface DomHost {
  readonly posted: readonly HostRequest[]
  replyAfterTurn<M extends RpcMethod>(
    index: number,
    method: M,
    result: RpcResult<M>
  ): Promise<void>
  rejectAfterTurn(index: number, error: RpcError): Promise<void>
  emit<E extends BridgeEvent>(event: E, payload: BridgeEvents[E]): Promise<void>
  settlePending(): Promise<void>
  dispose(): Promise<void>
}

type Reply = { result: unknown } | { error: RpcError }

/** Install once per file before importing bridge consumers; the bridge captures this host. */
export function installDomHost(): DomHost {
  const fake = fakeHost()
  const originalChrome = Object.getOwnPropertyDescriptor(window, "chrome")
  const answered = new Set<string>()
  const scheduled = new Map<string, () => void>()

  Object.defineProperty(window, "chrome", {
    configurable: true,
    value: { ...window.chrome, webview: fake.host },
  })

  function deliverAfterTurn(index: number, reply: Reply): Promise<void> {
    const id = fake.idOf(index)
    // Promise.withResolvers is outside the project's ES2023 library target.
    return new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => {
        scheduled.delete(id)
        void (async () => {
          try {
            answered.add(id)
            await act(async () => {
              fake.send({ id, ...reply })
              await Promise.resolve()
            })
            resolve()
          } catch (error) {
            reject(error)
          }
        })()
      }, 0)
      scheduled.set(id, () => {
        clearTimeout(timer)
        resolve()
      })
    })
  }

  async function settlePending(): Promise<void> {
    for (const cancel of scheduled.values()) cancel()
    scheduled.clear()
    // Call after unmount. Rewritten reads may enqueue replacements when a rejected save settles.
    let pending = fake.posted.filter((request) => !answered.has(request.id))
    while (pending.length > 0) {
      await act(async () => {
        for (const request of pending) {
          answered.add(request.id)
          fake.send({
            id: request.id,
            error: { code: "testEnded", message: "The DOM test ended." },
          })
        }
      })
      pending = fake.posted.filter((request) => !answered.has(request.id))
    }
  }

  return {
    posted: fake.posted,
    replyAfterTurn(index, method, result) {
      const request = fake.posted[index]
      if (!request) throw new Error(`Nothing was posted at ${index}.`)
      if (request.method !== method) {
        throw new Error(
          `Request ${index} was ${request.method}, not ${method}.`
        )
      }
      return deliverAfterTurn(index, { result })
    },
    rejectAfterTurn: (index, error) => deliverAfterTurn(index, { error }),
    async emit(event, payload) {
      await act(async () => {
        fake.send({ event, payload })
      })
    },
    settlePending,
    async dispose() {
      try {
        await settlePending()
      } finally {
        fake.listeners.clear()
        if (originalChrome) {
          Object.defineProperty(window, "chrome", originalChrome)
        } else {
          Reflect.deleteProperty(window, "chrome")
        }
      }
    },
  }
}
