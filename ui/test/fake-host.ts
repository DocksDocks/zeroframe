import type { createWebViewBridge } from "@/bridge/webview"

type WebViewHost = Parameters<typeof createWebViewBridge>[0]

/** Stands in for window.chrome.webview: records what the UI posts, and sends what the shell would. */
export function fakeHost() {
  const posted: { id: string; method: string; params: unknown }[] = []
  const listeners = new Set<(event: MessageEvent) => void>()
  const host: WebViewHost = {
    postMessage: (message) => {
      posted.push(message as (typeof posted)[number])
    },
    addEventListener: (_type, listener) => {
      listeners.add(listener)
    },
    removeEventListener: (_type, listener) => {
      listeners.delete(listener)
    },
  }
  /** PostWebMessageAsJson delivers an object, PostWebMessageAsString a string. */
  const send = (data: unknown) => {
    for (const listener of listeners) {
      listener(new MessageEvent("message", { data }))
    }
  }
  const idOf = (index: number) => {
    const message = posted[index]
    if (!message) throw new Error(`Nothing was posted at ${index}.`)
    return message.id
  }
  return { host, posted, send, idOf, listeners }
}
