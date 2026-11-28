import { afterEach, beforeEach, describe, expect, it, vi } from "@effect/vitest"
import { systemInfo } from "@/bridge/fixtures"
import type {
  ApplyProgress,
  RevertAllParams,
  RevertParams,
  RevertSummary,
  TweakDetails,
  TweakSummary,
  UndoStatus,
} from "@/bridge/types"
import {
  createWebViewBridge,
  getWebViewHost,
  HostError,
} from "@/bridge/webview"

import { fakeHost } from "./fake-host"

type Outcome =
  | { status: "pending" }
  | { status: "resolved"; value: unknown }
  | { status: "rejected"; reason: unknown }

/** Lets a test look at a call that hasn't settled yet. */
function observe(promise: Promise<unknown>) {
  let outcome: Outcome = { status: "pending" }
  const settled = promise.then(
    (value) => {
      outcome = { status: "resolved", value }
    },
    (reason: unknown) => {
      outcome = { status: "rejected", reason }
    }
  )
  return { outcome: () => outcome, settled }
}

const timeoutMessage =
  "Zeroframe didn't answer in time. If changes are running, wait for them to finish, then try again."
const invalidReadMessage =
  "Zeroframe sent a reply this window can't read. Restart Zeroframe, and reinstall it if this keeps happening."
const invalidChangeMessage =
  "Zeroframe sent a reply this window can't read, so it can't show how the change went. Check History before you try again."

const commonTweak = {
  id: "a",
  category: "system",
  title: "A tweak",
  description: "A fixture-shaped tweak",
  evidence: "recommended",
  tier: "safe",
  vanguard: "safe",
  scope: "user",
  requiresReboot: false,
  state: "notApplied",
  stateReason: null,
  profiles: ["debloat"],
} satisfies Omit<TweakSummary, "leftOut">
const summary = { ...commonTweak, leftOut: false } satisfies TweakSummary
const details = {
  ...commonTweak,
  changes: [],
  evidenceNote: "",
  undoNote: "",
  sources: [],
  dependsOn: [],
} satisfies TweakDetails
const revertSummary = {
  restored: 1,
  errors: [],
  leftOut: [],
  explorer: null,
  kept: [],
  otherAccounts: [],
  rebootRequired: false,
  succeededDependents: [],
  failedDependents: [],
} satisfies RevertSummary

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  vi.useRealTimers()
})

describe("calls", () => {
  it("listens on the host once", () => {
    const { host, listeners } = fakeHost()
    createWebViewBridge(host)
    expect(listeners.size).toBe(1)
  })

  it("posts the id, the method and its params, or null for none", () => {
    const { host, posted } = fakeHost()
    const bridge = createWebViewBridge(host)
    void bridge.call("tweaks.list", { profile: "debloat" })
    void bridge.call("system.getInfo")
    expect(posted).toEqual([
      {
        id: expect.stringMatching(/^[0-9a-z]+-0$/),
        method: "tweaks.list",
        params: { profile: "debloat" },
      },
      {
        id: expect.stringMatching(/^[0-9a-z]+-1$/),
        method: "system.getInfo",
        params: null,
      },
    ])
  })

  it("keeps the confirmed extents and dependent outcomes on the wire", async () => {
    const { host, send, posted, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const named: RevertParams = {
      batchId: "b1",
      lastEntry: 0,
      tweakIds: ["power.plan"],
    }
    const all: RevertAllParams = {
      batches: [
        { batchId: "b1", lastEntry: 0 },
        { batchId: "unreadable", lastEntry: null },
      ],
    }
    const first = bridge.call("history.revert", named)
    const second = bridge.call("history.revertAll", all)
    expect(posted.map(({ method, params }) => ({ method, params }))).toEqual([
      { method: "history.revert", params: named },
      { method: "history.revertAll", params: all },
    ])
    const result: RevertSummary = {
      restored: 1,
      errors: ["Failed change: still held by a game session."],
      leftOut: [],
      explorer: null,
      kept: [],
      otherAccounts: [],
      rebootRequired: false,
      succeededDependents: [
        { id: "done", title: "Historical successful title" },
      ],
      failedDependents: [{ id: "held", title: "Historical failed title" }],
    }
    send({ id: idOf(0), result })
    const finished: UndoStatus = {
      batchId: "b1",
      tweakIds: ["power.plan"],
      running: false,
      summary: result,
      error: null,
    }
    const events: unknown[] = []
    bridge.on("undo.finished", (payload) => events.push(payload))
    send({ event: "undo.finished", payload: finished })
    send(JSON.stringify({ id: idOf(1), result }))
    await expect(first).resolves.toEqual(result)
    await expect(second).resolves.toEqual(result)
    expect(events).toEqual([finished])
  })

  it("resolves a reply sent as an object or as a JSON string", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)

    const first = bridge.call("tweaks.list", { profile: "debloat" })
    send({ id: idOf(0), result: [summary] })
    await expect(first).resolves.toEqual([summary])

    const second = bridge.call("tweaks.list", { profile: "expert" })
    const secondSummary = { ...summary, id: "b" }
    send(JSON.stringify({ id: idOf(1), result: [secondSummary] }))
    await expect(second).resolves.toEqual([secondSummary])
  })

  it("reads an envelope that writes every field, nulls included", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    send({
      id: idOf(0),
      result: details,
      error: null,
      event: null,
      payload: null,
    })
    await expect(reply).resolves.toEqual(details)
  })

  it("resolves undefined for a void reply without a result", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("checklist.setDone", { id: "a", done: true })
    send({ id: idOf(0) })
    await expect(reply).resolves.toBeUndefined()
  })

  it("rejects an error reply with a HostError", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.select", { id: "a" })
    send({
      id: idOf(0),
      error: { code: "busy", message: "Changes are running." },
    })
    await expect(reply).rejects.toBeInstanceOf(HostError)
    await expect(reply).rejects.toMatchObject({
      name: "HostError",
      code: "busy",
      message: "Changes are running.",
    })
  })

  it("rejects when a reply has both an error and a result", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    send({
      id: idOf(0),
      result: details,
      error: { code: "notFound", message: "No such tweak." },
    })
    await expect(reply).rejects.toMatchObject({ code: "notFound" })
  })

  it("drops what it can't read and still takes the reply after it", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = observe(bridge.call("tweaks.get", { id: "a" }))
    const id = idOf(0)

    for (const data of [
      "{not json",
      "42",
      42,
      null,
      undefined,
      true,
      [],
      {},
      { result: { id: "a" } },
      { id: 7, result: { id: "a" } },
      { id: "someone-else", result: { id: "a" } },
    ]) {
      expect(() => send(data)).not.toThrow()
    }
    await vi.advanceTimersByTimeAsync(0)
    expect(reply.outcome()).toEqual({ status: "pending" })

    send({ id, result: details })
    await reply.settled
    expect(reply.outcome()).toEqual({
      status: "resolved",
      value: details,
    })
  })

  it("settles on the first reply to an id, and a second one doesn't throw", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    send({ id: idOf(0), result: details })
    expect(() =>
      send({ id: idOf(0), result: { ...details, id: "second" } })
    ).not.toThrow()
    await expect(reply).resolves.toEqual(details)
  })
})

describe("reply decoding", () => {
  it("decodes out-of-order replies with their pending methods", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const tweak = bridge.call("tweaks.get", { id: "a" })
    const info = bridge.call("system.getInfo")

    send({ id: idOf(1), result: systemInfo })
    send({ id: idOf(0), result: details })

    await expect(tweak).resolves.toEqual(details)
    await expect(info).resolves.toEqual(systemInfo)
  })

  it.each([
    { label: "missing", raw: undefined },
    { label: "null", raw: null },
    { label: "not an array", raw: {} },
    { label: "incomplete item", raw: [{ id: "a" }] },
    { label: "unknown enum value", raw: [{ ...summary, tier: "new-tier" }] },
  ])("rejects a bad read result: $label", async ({ raw }) => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.list", { profile: "debloat" })

    expect(() => send({ id: idOf(0), result: raw })).not.toThrow()

    await expect(reply).rejects.toBeInstanceOf(HostError)
    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidReadMessage,
    })
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the reply to tweaks\.list doesn't match the contract\.\n[\s\S]+$/
      )
    )
    expect(vi.getTimerCount()).toBe(0)
  })

  it("reports all invalid fields in a read result", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("system.getInfo")
    send({
      id: idOf(0),
      result: {
        ...systemInfo,
        cpu: { name: "CPU", cores: 1.5, threads: 2 },
        elevated: "yes",
      },
    })

    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidReadMessage,
    })
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("cores"))
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("elevated"))
  })

  it("uses the change wording for all five change methods", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, posted } = fakeHost()
    const bridge = createWebViewBridge(host)
    const replies = [
      observe(bridge.call("plan.apply", { tweakIds: ["a"] })),
      observe(bridge.call("setup.apply", {})),
      observe(bridge.call("scan.fix", { findingIds: ["f"] })),
      observe(bridge.call("history.revert", { batchId: "b1", lastEntry: 0 })),
      observe(
        bridge.call("history.revertAll", {
          batches: [{ batchId: "b1", lastEntry: 0 }],
        })
      ),
    ]

    for (const { id } of posted) send({ id, result: {} })
    await Promise.all(replies.map((reply) => reply.settled))

    for (const reply of replies) {
      expect(reply.outcome()).toMatchObject({
        status: "rejected",
        reason: {
          name: "HostError",
          code: "invalidReply",
          message: invalidChangeMessage,
        },
      })
    }
    expect(errors).toHaveBeenCalledTimes(5)
    for (const { method } of posted) {
      expect(errors).toHaveBeenCalledWith(
        expect.stringContaining(
          `Zeroframe: the reply to ${method} doesn't match the contract.\n`
        )
      )
    }
  })

  it.each([
    {
      label: "missing completed dependents",
      raw: { ...revertSummary, succeededDependents: undefined },
    },
    {
      label: "missing incomplete dependents",
      raw: { ...revertSummary, failedDependents: undefined },
    },
    {
      label: "completed dependent without a title",
      raw: { ...revertSummary, succeededDependents: [{ id: "done" }] },
    },
    {
      label: "incomplete dependent with an invalid ID",
      raw: {
        ...revertSummary,
        failedDependents: [{ id: 7, title: "Historical failed title" }],
      },
    },
  ])("rejects malformed undo outcomes: $label", async ({ raw }) => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("history.revert", { batchId: "b1", lastEntry: 0 })
    const received: unknown[] = []
    const invalid: unknown[] = []
    bridge.on(
      "undo.finished",
      (payload) => received.push(payload),
      (payload) => invalid.push(payload)
    )
    const finished = {
      batchId: "b1",
      tweakIds: null,
      running: false,
      summary: raw,
      error: null,
    }

    send({ id: idOf(0), result: raw })
    send({ event: "undo.finished", payload: finished })

    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidChangeMessage,
    })
    expect(received).toEqual([])
    expect(invalid).toEqual([finished])
    expect(invalid[0]).toBe(finished)
    expect(errors).toHaveBeenCalledTimes(2)
  })

  it("strips excess result keys recursively without changing the host data", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("system.getInfo")
    const raw = {
      ...systemInfo,
      extra: true,
      os: { ...systemInfo.os, extra: "os" },
      gpus: systemInfo.gpus.map((gpu) => ({ ...gpu, extra: "gpu" })),
    }
    send({ id: idOf(0), result: raw })

    await expect(reply).resolves.toEqual(systemInfo)
    expect(raw.extra).toBe(true)
    expect(raw.os.extra).toBe("os")
    expect(raw.gpus.every((gpu) => gpu.extra === "gpu")).toBe(true)
  })

  it("normalizes all void methods to undefined", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const replies = [
      bridge.call("system.restart"),
      bridge.call("games.setAction", {
        exe: "game.exe",
        actionId: "action",
        enabled: true,
      }),
      bridge.call("checklist.setDone", { id: "a", done: true }),
    ]
    send({ id: idOf(0), result: null })
    send({ id: idOf(1), result: { ignored: true } })
    send({ id: idOf(2) })

    await expect(Promise.all(replies)).resolves.toEqual([
      undefined,
      undefined,
      undefined,
    ])
  })

  it.each([
    { label: "missing fields", raw: {} },
    { label: "wrong field types", raw: { code: 7, message: false } },
    { label: "missing message", raw: { code: "busy" } },
    { label: "string", raw: "busy" },
    { label: "empty string", raw: "" },
    { label: "false", raw: false },
    { label: "zero", raw: 0 },
    { label: "array", raw: [] },
  ])("rejects a malformed error envelope: $label", async ({ raw }) => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    send({ id: idOf(0), result: details, error: raw })

    await expect(reply).rejects.toBeInstanceOf(HostError)
    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidReadMessage,
    })
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the reply to tweaks\.get doesn't match the contract\.\n[\s\S]+$/
      )
    )
    expect(vi.getTimerCount()).toBe(0)
  })

  it("uses change wording for an invalid error envelope", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("plan.apply", { tweakIds: ["a"] })
    send({ id: idOf(0), error: { code: 7, message: false } })

    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidChangeMessage,
    })
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("code"))
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("message"))
  })

  it("accepts string error fields and strips excess envelope keys", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    send({
      id: idOf(0),
      error: { code: "newHostCode", message: "A host error.", extra: true },
    })

    await expect(reply).rejects.toMatchObject({
      name: "HostError",
      code: "newHostCode",
      message: "A host error.",
    })
    await expect(reply).rejects.not.toHaveProperty("extra")
  })

  it("rejects thrown result decoder defects and accepts the next reply", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    const raw = {
      ...details,
      get id() {
        throw new Error("result decoder defect")
      },
    }

    expect(() => send({ id: idOf(0), result: raw })).not.toThrow()
    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidReadMessage,
    })
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the reply to tweaks\.get doesn't match the contract\.\n.+/s
      )
    )
    expect(vi.getTimerCount()).toBe(0)

    const later = bridge.call("tweaks.get", { id: "a" })
    send({ id: idOf(1), result: details })
    await expect(later).resolves.toEqual(details)
  })

  it("rejects thrown error-envelope decoder defects", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("tweaks.get", { id: "a" })
    const error = {
      get code() {
        throw new Error("error decoder defect")
      },
      message: "A host error.",
    }

    expect(() => send({ id: idOf(0), error })).not.toThrow()
    await expect(reply).rejects.toMatchObject({
      code: "invalidReply",
      message: invalidReadMessage,
    })
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the reply to tweaks\.get doesn't match the contract\.\n.+/s
      )
    )
  })

  it("leaves outgoing params unchanged", () => {
    const { host, posted } = fakeHost()
    const bridge = createWebViewBridge(host)
    const params = { profile: "debloat" as const, extra: true }
    void bridge.call("tweaks.list", params)

    expect(posted[0]?.params).toBe(params)
    expect(posted[0]?.params).toEqual({ profile: "debloat", extra: true })
  })
})

describe("events", () => {
  const progress: ApplyProgress = {
    batchId: "b1",
    index: 0,
    total: 2,
    tweakId: "a",
    status: "running",
    message: null,
  }

  it("delivers an event to every handler for it, and no other", () => {
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const first: unknown[] = []
    const second: unknown[] = []
    const finished: unknown[] = []
    bridge.on("apply.progress", (payload) => first.push(payload))
    bridge.on("apply.progress", (payload) => second.push(payload))
    bridge.on("apply.finished", (payload) => finished.push(payload))

    send({ event: "apply.progress", payload: progress })
    send(JSON.stringify({ event: "apply.progress", payload: progress }))

    expect(first).toEqual([progress, progress])
    expect(second).toEqual([progress, progress])
    expect(finished).toEqual([])
  })

  it("stops delivering to a handler once it unsubscribes", () => {
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const kept: unknown[] = []
    const dropped: unknown[] = []
    bridge.on("apply.progress", (payload) => kept.push(payload))
    const unsubscribe = bridge.on("apply.progress", (payload) =>
      dropped.push(payload)
    )

    send({ event: "apply.progress", payload: progress })
    unsubscribe()
    send({ event: "apply.progress", payload: progress })

    expect(kept).toHaveLength(2)
    expect(dropped).toHaveLength(1)
  })

  it("logs and drops an event whose payload isn't an object", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    bridge.on("apply.restorePoint", (payload) => received.push(payload))

    send({ event: "apply.restorePoint" })
    send({ event: "apply.restorePoint", payload: null })
    send({ event: "apply.restorePoint", payload: "b1" })
    send({ event: "apply.restorePoint", payload: 1 })

    expect(received).toEqual([])
    expect(errors).toHaveBeenCalledTimes(4)
  })

  it("ignores unknown events, including inherited object keys", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const invalid: unknown[] = []
    bridge.on(
      "apply.restorePoint",
      (payload) => received.push(payload),
      (raw) => invalid.push(raw)
    )
    for (const event of [
      "apply.somethingNew",
      "constructor",
      "__proto__",
      "toString",
    ]) {
      expect(() => send({ event, payload: null })).not.toThrow()
    }
    expect(received).toEqual([])
    expect(invalid).toEqual([])
    expect(errors).not.toHaveBeenCalled()
  })

  it("reads an envelope with an event as an event, even with an id", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    bridge.on("apply.restorePoint", (payload) => received.push(payload))
    const reply = observe(bridge.call("tweaks.get", { id: "a" }))

    send({
      id: idOf(0),
      result: details,
      event: "apply.restorePoint",
      payload: { batchId: "b1" },
    })
    await vi.advanceTimersByTimeAsync(0)

    expect(received).toEqual([{ batchId: "b1" }])
    expect(reply.outcome()).toEqual({ status: "pending" })
  })
})

describe("event decoding", () => {
  const progress: ApplyProgress = {
    batchId: "b1",
    index: 0,
    total: 1,
    tweakId: "a",
    status: "running",
    message: null,
  }

  it.each([
    { label: "missing", raw: undefined },
    { label: "null", raw: null },
    { label: "array", raw: [] },
    { label: "incomplete object", raw: { batchId: "b1" } },
    { label: "unknown enum value", raw: { ...progress, status: "new-status" } },
    { label: "fractional index", raw: { ...progress, index: 0.5 } },
    {
      label: "missing nullable field",
      raw: { ...progress, message: undefined },
    },
  ])("drops a malformed event and delivers the next one: $label", ({ raw }) => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const invalid: unknown[] = []
    bridge.on(
      "apply.progress",
      (payload) => received.push(payload),
      (payload) => invalid.push(payload)
    )

    expect(() => send({ event: "apply.progress", payload: raw })).not.toThrow()
    send({ event: "apply.progress", payload: progress })

    expect(received).toEqual([progress])
    expect(invalid).toEqual([raw])
    expect(invalid[0]).toBe(raw)
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the apply\.progress event doesn't match the contract\.\n[\s\S]+$/
      )
    )
  })

  it("strips excess event keys without changing the host payload", () => {
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const raw = { ...progress, extra: true }
    bridge.on("apply.progress", (payload) => received.push(payload))

    send({ event: "apply.progress", payload: raw })

    expect(received).toEqual([progress])
    expect(raw.extra).toBe(true)
  })

  it("notifies every invalid-finish subscriber with the raw value and unsubscribes both callbacks", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const kept: unknown[] = []
    const removed: unknown[] = []
    bridge.on(
      "apply.finished",
      (payload) => received.push(payload),
      (raw) => kept.push(raw)
    )
    const unsubscribe = bridge.on(
      "apply.finished",
      (payload) => received.push(payload),
      (raw) => removed.push(raw)
    )
    const raw = { batchId: "b1" }
    const finished = {
      batchId: "b1",
      journaled: true,
      restorePointError: null,
      rebootRequired: false,
      error: null,
      explorer: null,
      recheck: [],
    }

    send({ event: "apply.finished", payload: raw })
    unsubscribe()
    send({ event: "apply.finished", payload: null })
    send({ event: "apply.finished", payload: finished })

    expect(kept).toEqual([raw, null])
    expect(kept[0]).toBe(raw)
    expect(removed).toEqual([raw])
    expect(removed[0]).toBe(raw)
    expect(received).toEqual([finished])
    expect(errors).toHaveBeenCalledTimes(2)
  })

  it("logs a known malformed event even without subscribers", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    createWebViewBridge(host)

    expect(() => send({ event: "undo.finished", payload: {} })).not.toThrow()

    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the undo\.finished event doesn't match the contract\.\n[\s\S]+$/
      )
    )
  })

  it("drops thrown event decoder defects and delivers later events", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const invalid: unknown[] = []
    bridge.on(
      "apply.restorePoint",
      (payload) => received.push(payload),
      (raw) => invalid.push(raw)
    )
    const raw = {
      get batchId() {
        throw new Error("event decoder defect")
      },
    }

    expect(() =>
      send({ event: "apply.restorePoint", payload: raw })
    ).not.toThrow()
    send({ event: "apply.restorePoint", payload: { batchId: "b2" } })

    expect(received).toEqual([{ batchId: "b2" }])
    expect(invalid).toHaveLength(1)
    expect(invalid[0]).toBe(raw)
    expect(errors).toHaveBeenCalledExactlyOnceWith(
      expect.stringMatching(
        /^Zeroframe: the apply\.restorePoint event doesn't match the contract\.\n.+/s
      )
    )
  })

  it("doesn't treat a consumer handler exception as a decode failure", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { host, send } = fakeHost()
    const bridge = createWebViewBridge(host)
    const received: unknown[] = []
    const invalid: unknown[] = []
    const failure = new Error("consumer failure")
    const unsubscribe = bridge.on(
      "apply.progress",
      () => {
        throw failure
      },
      (raw) => invalid.push(raw)
    )
    bridge.on("apply.progress", (payload) => received.push(payload))

    expect(() => send({ event: "apply.progress", payload: progress })).toThrow(
      failure
    )
    unsubscribe()
    send({ event: "apply.progress", payload: progress })

    expect(received).toEqual([progress])
    expect(invalid).toEqual([])
    expect(errors).not.toHaveBeenCalled()
  })
})

describe("timeouts", () => {
  const expectTimedOut = (outcome: Outcome) => {
    expect(outcome.status).toBe("rejected")
    const reason = outcome.status === "rejected" ? outcome.reason : undefined
    expect(reason).toBeInstanceOf(HostError)
    expect(reason).toMatchObject({ code: "timeout", message: timeoutMessage })
  }

  it("gives up on a read after 60 seconds", async () => {
    const { host } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = observe(bridge.call("tweaks.list", { profile: "debloat" }))

    await vi.advanceTimersByTimeAsync(59_999)
    expect(reply.outcome()).toEqual({ status: "pending" })
    await vi.advanceTimersByTimeAsync(1)
    expectTimedOut(reply.outcome())
  })

  it("waits 5 minutes for the reads that check the whole PC", async () => {
    const { host } = fakeHost()
    const bridge = createWebViewBridge(host)
    const replies = [
      observe(bridge.call("scan.run")),
      observe(bridge.call("checklist.list")),
      observe(bridge.call("setup.preview")),
    ]

    await vi.advanceTimersByTimeAsync(5 * 60_000 - 1)
    for (const reply of replies) {
      expect(reply.outcome()).toEqual({ status: "pending" })
    }
    await vi.advanceTimersByTimeAsync(1)
    for (const reply of replies) expectTimedOut(reply.outcome())
  })

  it("waits for a change however long it takes", async () => {
    const { host, send, posted } = fakeHost()
    const bridge = createWebViewBridge(host)
    const replies = [
      observe(bridge.call("plan.apply", { tweakIds: ["a"] })),
      observe(bridge.call("setup.apply", {})),
      observe(bridge.call("scan.fix", { findingIds: ["f"] })),
      observe(bridge.call("history.revert", { batchId: "b1", lastEntry: 0 })),
      observe(
        bridge.call("history.revertAll", {
          batches: [{ batchId: "b1", lastEntry: 0 }],
        })
      ),
    ]
    expect(vi.getTimerCount()).toBe(0)

    await vi.advanceTimersByTimeAsync(24 * 60 * 60_000)
    for (const reply of replies) {
      expect(reply.outcome()).toEqual({ status: "pending" })
    }

    for (const { id, method } of posted) {
      send({
        id,
        result: method.startsWith("history.") ? revertSummary : { batchId: id },
      })
    }
    await Promise.all(replies.map((reply) => reply.settled))
    expect(replies.map((reply) => reply.outcome())).toEqual(
      posted.map(({ id, method }) => ({
        status: "resolved",
        value: method.startsWith("history.") ? revertSummary : { batchId: id },
      }))
    )
  })

  it("stops the clock when the reply comes", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = bridge.call("system.getInfo")
    expect(vi.getTimerCount()).toBe(1)
    send({ id: idOf(0), result: systemInfo })
    expect(vi.getTimerCount()).toBe(0)
    await expect(reply).resolves.toEqual(systemInfo)
  })

  it("stays timed out when a reply comes after it gave up, and doesn't throw", async () => {
    const { host, send, idOf } = fakeHost()
    const bridge = createWebViewBridge(host)
    const reply = observe(bridge.call("system.getInfo"))
    await vi.advanceTimersByTimeAsync(60_000)

    expect(() => send({ id: idOf(0), result: systemInfo })).not.toThrow()
    await vi.advanceTimersByTimeAsync(0)
    expectTimedOut(reply.outcome())
  })
})

describe("getWebViewHost", () => {
  it("returns the host WebView2 puts on window", () => {
    const { host } = fakeHost()
    vi.stubGlobal("window", { chrome: { webview: host } })
    expect(getWebViewHost()).toBe(host)
  })

  it("returns undefined outside WebView2", () => {
    vi.stubGlobal("window", {})
    expect(getWebViewHost()).toBeUndefined()
    vi.stubGlobal("window", { chrome: {} })
    expect(getWebViewHost()).toBeUndefined()
  })
})
