import { readFileSync } from "node:fs"
import { runInNewContext } from "node:vm"
import { MessageChannel } from "node:worker_threads"
import { afterEach, expect, it, vi } from "@effect/vitest"

function smokeListenerScript(): string {
  const source = readFileSync(
    new URL("../../src/Zeroframe.App/SmokeRun.cs", import.meta.url),
    "utf8"
  )
  const script = source.match(
    /public const string ListenerScript = """\r?\n([\s\S]*?)\r?\n\s*""";/
  )?.[1]
  if (!script) throw new Error("The smoke listener script is missing.")
  return script
}

const script = smokeListenerScript()

const channels: MessageChannel[] = []
afterEach(() => {
  for (const channel of channels) {
    channel.port1.close()
    channel.port2.close()
  }
  channels.length = 0
})

type Report = { smoke: { kind: string; id?: string; message?: string } }

function page() {
  const listeners: ((event: { data: unknown }) => void)[] = []
  const posted: Report[] = []
  const nativeError = vi.fn()
  const pageConsole = { error: nativeError }
  let acknowledge: (() => void) | undefined
  const processed = new Promise<void>((resolve) => {
    acknowledge = resolve
  })
  const host = {
    postMessage(message: Report) {
      posted.push(message)
      if (message.smoke.kind === "replyProcessed") acknowledge?.()
    },
    addEventListener(
      _type: string,
      listener: (event: { data: unknown }) => void
    ) {
      listeners.push(listener)
    },
  }
  runInNewContext(script, {
    console: pageConsole,
    window: { chrome: { webview: host }, addEventListener: vi.fn() },
    document: { addEventListener: vi.fn() },
    MessageChannel: class extends MessageChannel {
      constructor() {
        super()
        channels.push(this)
      }
    },
  })
  return {
    host,
    posted,
    processed,
    nativeError,
    console: pageConsole,
    async receive(data: unknown) {
      for (const listener of listeners) {
        listener({ data })
        // Native event dispatch can checkpoint microtasks between listeners.
        await Promise.resolve()
      }
    },
  }
}

it("reports a final reply decode error before acknowledging page processing", async () => {
  const test = page()
  const message =
    "Zeroframe: the reply to tweaks.list doesn't match the contract.\nBad result"
  test.host.addEventListener("message", () => {
    expect(test.posted).toEqual([])
    test.console.error(message)
  })

  await test.receive({ id: "last", result: {} })

  expect(test.posted).toEqual([{ smoke: { kind: "console.error", message } }])
  expect(test.nativeError).toHaveBeenCalledExactlyOnceWith(message)
  await test.processed
  expect(test.posted).toEqual([
    { smoke: { kind: "console.error", message } },
    { smoke: { kind: "replyProcessed", id: "last" } },
  ])
})

it("acknowledges string replies without reporting unrelated console errors", async () => {
  const test = page()
  const detail = { detail: "preserved" }
  test.console.error("Unrelated failure", detail)

  await test.receive('{"id":"string-reply","result":null}')
  await test.processed

  expect(test.nativeError).toHaveBeenCalledExactlyOnceWith(
    "Unrelated failure",
    detail
  )
  expect(test.posted).toEqual([
    { smoke: { kind: "replyProcessed", id: "string-reply" } },
  ])
})

it("does not acknowledge events or malformed messages as replies", async () => {
  const test = page()
  for (const message of [
    { event: "apply.finished", id: "not-a-reply", payload: {} },
    { id: 42 },
    null,
    "not JSON",
  ]) {
    await test.receive(message)
  }
  await test.receive({ id: "sentinel", result: null })
  await test.processed
  expect(test.posted).toEqual([
    { smoke: { kind: "replyProcessed", id: "sentinel" } },
  ])
})
