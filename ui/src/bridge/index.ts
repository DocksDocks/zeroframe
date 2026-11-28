import type { Bridge } from "./types"
import { createWebViewBridge, getWebViewHost } from "./webview"

const mockRequested =
  import.meta.env.DEV &&
  new URLSearchParams(window.location?.search).get("mock") === "1"
const host = mockRequested ? undefined : getWebViewHost()

/** Dev previews may opt out of an embedded browser's host; fixtures stay lazy and outside the main chunk. */
export const bridge: Bridge = host
  ? createWebViewBridge(host)
  : (await import("./mock")).createMockBridge()

export type * from "./types"
