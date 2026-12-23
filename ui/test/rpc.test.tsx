// @vitest-environment happy-dom

import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "@effect/vitest"
import { act, cleanup, renderHook, waitFor } from "@testing-library/react"
import type { PlanPreview, SelectionChange, TweakDetails } from "@/bridge/types"
import { installDomHost } from "./dom-harness"
import { makeTweak, systemInfo } from "./test-fixtures"

const host = installDomHost()
// These modules capture the installed host; keep this one graph with the real React renderer.
const { bridge } = await import("@/bridge")
const { invalidate, refetch, updateCached, useRpc, useRpcEach } =
  await import("@/lib/rpc")

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true)
})

afterEach(async () => {
  cleanup()
  await host.settlePending()
})

afterAll(async () => {
  await host.dispose()
})

const knownTweaks = new Map<string, TweakDetails>()

function fixture(id: string): TweakDetails {
  let tweak = knownTweaks.get(id)
  if (!tweak) {
    tweak = makeTweak(id)
    knownTweaks.set(id, tweak)
  }
  return tweak
}

function isReadOf(params: unknown, id: string) {
  return JSON.stringify(params) === JSON.stringify({ id })
}

function readIndex(id: string, since: number) {
  const index = host.posted.findIndex(
    (request, position) =>
      position >= since &&
      request.method === "tweaks.get" &&
      isReadOf(request.params, id)
  )
  if (index < 0) throw new Error(`No details request for ${id} after ${since}.`)
  return index
}

function renderTweak(id: string) {
  return renderHook(() => useRpc("tweaks.get", { id }), {
    reactStrictMode: true,
  })
}

async function loadedTweak(tweak: TweakDetails) {
  const since = host.posted.length
  const rendered = renderTweak(tweak.id)
  expect(rendered.result.current).toEqual({
    data: undefined,
    error: undefined,
    loading: true,
  })
  await act(async () => {
    await host.replyAfterTurn(readIndex(tweak.id, since), "tweaks.get", tweak)
  })
  expect(rendered.result.current).toEqual({
    data: tweak,
    error: undefined,
    loading: false,
  })
  return rendered
}

/** Seed other already-cached fixtures through RPC, without reaching into the private cache. */
async function refreshOtherFixtures(...ids: string[]) {
  const since = host.posted.length
  await act(async () => {
    refetch("tweaks.")
  })
  const requests = host.posted.slice(since)
  const replies: Promise<void>[] = []
  for (const [offset, request] of requests.entries()) {
    if (request.method !== "tweaks.get") {
      throw new Error(`Unexpected refresh method: ${request.method}`)
    }
    if (ids.some((id) => isReadOf(request.params, id))) continue
    const id =
      typeof request.params === "object" &&
      request.params !== null &&
      "id" in request.params &&
      typeof request.params.id === "string"
        ? request.params.id
        : undefined
    const other = id === undefined ? undefined : knownTweaks.get(id)
    if (!other) throw new Error("A refresh did not name a fictional fixture.")
    replies.push(host.replyAfterTurn(since + offset, "tweaks.get", other))
  }
  await Promise.all(replies)
  return since
}

type SaveOutcome = { result: SelectionChange } | { error: unknown }

// A small real consumer of the generic cache API: expose an optimistic field and save through RPC.
function saveTitle(id: string, title: string): Promise<SaveOutcome> {
  let saved: Promise<SelectionChange> | undefined
  act(() => {
    saved = updateCached(
      "tweaks.get",
      { id },
      (current) => ({ ...current, title }),
      () => bridge.call("tweaks.select", { id })
    )
  })
  if (!saved) throw new Error("The optimistic save did not start.")
  // Observe rejections immediately, including when an assertion fails before host settlement.
  return saved.then(
    (result) => ({ result }),
    (error: unknown) => ({ error })
  )
}

const selectionSaved: SelectionChange = { alsoLeftOut: [], alsoBack: [] }

describe("RPC consumers", () => {
  it("loads decoded data and refetches only matching existing keys, retaining stale data through failure and recovery", async () => {
    const first = fixture("ads.consumer-features")
    const second = fixture("ads.consumer-features-user")
    const since = host.posted.length
    const { result } = renderHook(
      () => ({
        first: useRpc("tweaks.get", { id: first.id }),
        second: useRpc("tweaks.get", { id: second.id }),
        info: useRpc("system.getInfo"),
      }),
      { reactStrictMode: true }
    )
    expect(result.current.first.loading).toBe(true)
    expect(result.current.first.data).toBeUndefined()
    expect(result.current.second.loading).toBe(true)
    expect(result.current.info.loading).toBe(true)
    expect(host.posted.slice(since).map(({ method }) => method)).toEqual([
      "tweaks.get",
      "tweaks.get",
      "system.getInfo",
    ])
    await act(async () => {
      await host.replyAfterTurn(since, "tweaks.get", first)
      await host.replyAfterTurn(since + 1, "tweaks.get", second)
      await host.replyAfterTurn(since + 2, "system.getInfo", systemInfo)
    })
    expect(result.current.first.data).toEqual(first)
    expect(result.current.second.data).toEqual(second)
    expect(result.current.info.data).toEqual(systemInfo)
    expect(result.current.info.loading).toBe(false)

    const cachedReads = new Set(
      host.posted
        .filter(({ method }) => method === "tweaks.get")
        .map(({ params }) => JSON.stringify(params))
    )
    const refresh = await refreshOtherFixtures(first.id, second.id)
    const refreshed = host.posted.slice(refresh)
    expect(refreshed).toHaveLength(cachedReads.size)
    expect(refreshed.every(({ method }) => method === "tweaks.get")).toBe(true)
    expect(
      new Set(refreshed.map(({ params }) => JSON.stringify(params)))
    ).toEqual(cachedReads)
    expect(result.current.first).toEqual({
      data: first,
      error: undefined,
      loading: true,
    })
    expect(result.current.second.data).toEqual(second)
    expect(result.current.second.loading).toBe(true)
    expect(result.current.info.loading).toBe(false)

    const failure = "The fictional catalog could not be read."
    const changedSecond = { ...second, title: `${second.title} refreshed` }
    await Promise.all([
      waitFor(() => {
        expect(result.current.first.error?.message).toBe(failure)
        expect(result.current.first.loading).toBe(false)
        expect(result.current.second.data).toEqual(changedSecond)
      }),
      host.rejectAfterTurn(readIndex(first.id, refresh), {
        code: "storage",
        message: failure,
      }),
      host.replyAfterTurn(
        readIndex(second.id, refresh),
        "tweaks.get",
        changedSecond
      ),
    ])
    expect(result.current.first.data).toEqual(first)
    expect(result.current.second.error).toBeUndefined()
    expect(result.current.second.loading).toBe(false)

    const recovery = await refreshOtherFixtures(first.id, second.id)
    const recovered = { ...first, title: `${first.title} recovered` }
    await Promise.all([
      waitFor(() => {
        expect(result.current.first).toEqual({
          data: recovered,
          error: undefined,
          loading: false,
        })
        expect(result.current.second.loading).toBe(false)
      }),
      host.replyAfterTurn(
        readIndex(first.id, recovery),
        "tweaks.get",
        recovered
      ),
      host.replyAfterTurn(readIndex(second.id, recovery), "tweaks.get", second),
    ])
    const answered = host.posted.length
    await act(async () => {
      refetch("not-a-cached-method.")
    })
    expect(host.posted).toHaveLength(answered)
    expect(result.current.info.data).toEqual(systemInfo)
  })

  it("exposes an initial read failure without data and clears it after an explicit successful refetch", async () => {
    const tweak = fixture("ads.windows-suggestions")
    const since = host.posted.length
    const { result } = renderTweak(tweak.id)
    const failure = "The fictional details are unavailable."
    await Promise.all([
      waitFor(() => {
        expect(result.current.error?.message).toBe(failure)
        expect(result.current.data).toBeUndefined()
        expect(result.current.loading).toBe(false)
      }),
      host.rejectAfterTurn(readIndex(tweak.id, since), {
        code: "storage",
        message: failure,
      }),
    ])
    const refresh = await refreshOtherFixtures(tweak.id)
    expect(result.current.loading).toBe(true)
    expect(result.current.error?.message).toBe(failure)
    await Promise.all([
      waitFor(() => {
        expect(result.current).toEqual({
          data: tweak,
          error: undefined,
          loading: false,
        })
      }),
      host.replyAfterTurn(readIndex(tweak.id, refresh), "tweaks.get", tweak),
    ])
  })

  it("shares a same-key result while independent and changed parameters keep their own loading and data", async () => {
    const first = fixture("ads.desktop-spotlight")
    const second = fixture("ads.edge")
    const next = fixture("ads.firmware-app-installs")
    const since = host.posted.length
    const { result, rerender } = renderHook(
      ({ id }) => ({
        moving: useRpc("tweaks.get", { id }),
        shared: useRpc("tweaks.get", { id: first.id }),
        independent: useRpc("tweaks.get", { id: second.id }),
      }),
      { initialProps: { id: first.id }, reactStrictMode: true }
    )
    expect(host.posted.slice(since)).toHaveLength(2)
    await Promise.all([
      waitFor(() => {
        expect(result.current.moving.data).toEqual(first)
        expect(result.current.shared.data).toBe(result.current.moving.data)
      }),
      host.replyAfterTurn(readIndex(first.id, since), "tweaks.get", first),
    ])
    expect(result.current.independent).toEqual({
      data: undefined,
      error: undefined,
      loading: true,
    })
    await act(async () => {
      await host.replyAfterTurn(
        readIndex(second.id, since),
        "tweaks.get",
        second
      )
    })
    expect(result.current.independent.data).toEqual(second)
    const changed = host.posted.length
    rerender({ id: next.id })
    expect(result.current.moving).toEqual({
      data: undefined,
      error: undefined,
      loading: true,
    })
    expect(result.current.shared.data).toEqual(first)
    expect(result.current.independent.data).toEqual(second)
    await Promise.all([
      waitFor(() => expect(result.current.moving.data).toEqual(next)),
      host.replyAfterTurn(readIndex(next.id, changed), "tweaks.get", next),
    ])
    expect(host.posted.slice(since)).toHaveLength(3)
  })

  it("keeps useRpcEach in requested order, shares duplicate and single reads, and accepts an empty group", async () => {
    const first = fixture("ads.lockscreen-tips")
    const second = fixture("ads.preinstalled-apps")
    const since = host.posted.length
    const { result, rerender } = renderHook(
      ({ ids }) => ({
        group: useRpcEach(
          "tweaks.get",
          ids.map((id) => ({ id }))
        ),
        single: useRpc("tweaks.get", { id: second.id }),
      }),
      {
        initialProps: { ids: [second.id, first.id, second.id] },
        reactStrictMode: true,
      }
    )
    expect(host.posted.slice(since)).toHaveLength(2)
    expect(result.current.group.map(({ loading }) => loading)).toEqual([
      true,
      true,
      true,
    ])
    await act(async () => {
      await host.replyAfterTurn(readIndex(first.id, since), "tweaks.get", first)
    })
    expect(result.current.group.map(({ data }) => data)).toEqual([
      undefined,
      first,
      undefined,
    ])
    await Promise.all([
      waitFor(() => {
        expect(result.current.group.map(({ data }) => data)).toEqual([
          second,
          first,
          second,
        ])
        expect(result.current.single.data).toBe(result.current.group[0]?.data)
      }),
      host.replyAfterTurn(readIndex(second.id, since), "tweaks.get", second),
    ])
    expect(result.current.group.every(({ loading }) => !loading)).toBe(true)
    expect(result.current.group[0]?.data).toBe(result.current.group[2]?.data)
    rerender({ ids: [] })
    expect(result.current.group).toEqual([])
    rerender({ ids: [] })
    expect(result.current.group).toEqual([])
    expect(result.current.single.data).toEqual(second)
    expect(host.posted.slice(since)).toHaveLength(2)
  })

  it("ignores an older generation that replies after the replacement read", async () => {
    const tweak = fixture("ads.search-web")
    const initial = host.posted.length
    const { result } = renderTweak(tweak.id)
    const refresh = await refreshOtherFixtures(tweak.id)
    const newer = { ...tweak, title: `${tweak.title} newest` }
    await Promise.all([
      waitFor(() => expect(result.current.data).toEqual(newer)),
      host.replyAfterTurn(readIndex(tweak.id, refresh), "tweaks.get", newer),
    ])
    await act(async () => {
      await host.replyAfterTurn(
        readIndex(tweak.id, initial),
        "tweaks.get",
        tweak
      )
    })
    expect(result.current).toEqual({
      data: newer,
      error: undefined,
      loading: false,
    })
  })

  it("publishes optimistic data immediately and returns the decoded save result without an automatic reread", async () => {
    const tweak = fixture("ads.search-web-setting")
    const { result } = await loadedTweak(tweak)
    const since = host.posted.length
    const title = `${tweak.title} local preview`
    const saved = saveTitle(tweak.id, title)
    expect(result.current.data?.title).toBe(title)
    expect(result.current.loading).toBe(false)
    const response: SelectionChange = {
      alsoLeftOut: [],
      alsoBack: [tweak.title],
    }
    await act(async () => {
      await host.replyAfterTurn(since, "tweaks.select", response)
    })
    await expect(saved).resolves.toEqual({ result: response })
    expect(result.current.data?.title).toBe(title)
    expect(host.posted.slice(since).map(({ method }) => method)).toEqual([
      "tweaks.select",
    ])
  })

  it("discards a pre-save read and waits for the save before requesting its replacement", async () => {
    const tweak = fixture("ads.search-web-user")
    const { result } = await loadedTweak(tweak)
    const refresh = await refreshOtherFixtures(tweak.id)
    const staleRead = readIndex(tweak.id, refresh)
    const title = `${tweak.title} local preview`
    const write = host.posted.length
    const saved = saveTitle(tweak.id, title)
    expect(result.current.data?.title).toBe(title)
    expect(result.current.loading).toBe(true)
    await act(async () => {
      await host.replyAfterTurn(staleRead, "tweaks.get", tweak)
    })
    expect(result.current.data?.title).toBe(title)
    expect(result.current.loading).toBe(true)
    expect(host.posted.slice(write).map(({ method }) => method)).toEqual([
      "tweaks.select",
    ])
    await act(async () => {
      await host.replyAfterTurn(write, "tweaks.select", selectionSaved)
    })
    await expect(saved).resolves.toEqual({ result: selectionSaved })
    await waitFor(() =>
      expect(readIndex(tweak.id, write + 1)).toBeGreaterThan(write)
    )
    expect(result.current.data?.title).toBe(title)
    const persisted = { ...tweak, title }
    await Promise.all([
      waitFor(() =>
        expect(result.current).toEqual({
          data: persisted,
          error: undefined,
          loading: false,
        })
      ),
      host.replyAfterTurn(
        readIndex(tweak.id, write + 1),
        "tweaks.get",
        persisted
      ),
    ])
  })

  it.each([
    { id: "ads.settings-home", rejects: false },
    { id: "ads.start-phone-link", rejects: true },
  ])(
    "defers refetch until a save settles (rejects: $rejects), without inventing rollback",
    async ({ id, rejects }) => {
      const tweak = fixture(id)
      const { result } = await loadedTweak(tweak)
      const title = `${tweak.title} local preview`
      const write = host.posted.length
      const saved = saveTitle(id, title)
      const refresh = await refreshOtherFixtures(id)
      expect(
        host.posted
          .slice(refresh)
          .filter((request) => isReadOf(request.params, id))
      ).toEqual([])
      expect(result.current.data?.title).toBe(title)
      expect(result.current.loading).toBe(true)
      const failure = {
        code: "storage",
        message: "The fictional selection could not be saved.",
      }
      await act(async () => {
        if (rejects) await host.rejectAfterTurn(write, failure)
        else await host.replyAfterTurn(write, "tweaks.select", selectionSaved)
      })
      if (rejects)
        await expect(saved).resolves.toMatchObject({ error: failure })
      else await expect(saved).resolves.toEqual({ result: selectionSaved })
      // A rejected write leaves the optimistic value until the explicitly requested read answers.
      expect(result.current.data?.title).toBe(title)
      await waitFor(() =>
        expect(readIndex(id, refresh)).toBeGreaterThanOrEqual(refresh)
      )
      const persisted = rejects ? tweak : { ...tweak, title }
      await Promise.all([
        waitFor(() =>
          expect(result.current).toEqual({
            data: persisted,
            error: undefined,
            loading: false,
          })
        ),
        host.replyAfterTurn(readIndex(id, refresh), "tweaks.get", persisted),
      ])
    }
  )

  it.each([
    { id: "ads.start-recommended", newestFinishesFirst: false },
    { id: "ads.suggestions-policy", newestFinishesFirst: true },
  ])(
    "tracks the newest overlapping save (newest finishes first: $newestFinishesFirst)",
    async ({ id, newestFinishesFirst }) => {
      const tweak = fixture(id)
      const { result } = await loadedTweak(tweak)
      const olderWrite = host.posted.length
      const older = saveTitle(id, `${tweak.title} first preview`)
      const newerWrite = host.posted.length
      const title = `${tweak.title} latest preview`
      const newer = saveTitle(id, title)
      expect(result.current.data?.title).toBe(title)
      await act(async () => {
        await host.replyAfterTurn(
          newestFinishesFirst ? newerWrite : olderWrite,
          "tweaks.select",
          selectionSaved
        )
      })
      const refresh = await refreshOtherFixtures(id)
      if (!newestFinishesFirst) {
        expect(
          host.posted
            .slice(refresh)
            .filter((request) => isReadOf(request.params, id))
        ).toEqual([])
        expect(result.current.data?.title).toBe(title)
        await act(async () => {
          await host.replyAfterTurn(newerWrite, "tweaks.select", selectionSaved)
        })
      }
      await waitFor(() =>
        expect(readIndex(id, refresh)).toBeGreaterThanOrEqual(refresh)
      )
      const persisted = { ...tweak, title }
      await Promise.all([
        waitFor(() => expect(result.current.data).toEqual(persisted)),
        host.replyAfterTurn(readIndex(id, refresh), "tweaks.get", persisted),
      ])
      if (newestFinishesFirst) {
        await act(async () => {
          await host.replyAfterTurn(olderWrite, "tweaks.select", selectionSaved)
        })
      }
      await expect(older).resolves.toEqual({ result: selectionSaved })
      await expect(newer).resolves.toEqual({ result: selectionSaved })
      expect(result.current).toEqual({
        data: persisted,
        error: undefined,
        loading: false,
      })
      expect(
        host.posted
          .slice(refresh)
          .filter((request) => isReadOf(request.params, id))
      ).toHaveLength(1)
    }
  )

  it("saves an uncached key without calling its updater or manufacturing cached data", async () => {
    const tweak = fixture("ads.widgets-policy")
    const write = host.posted.length
    const saved = updateCached(
      "tweaks.get",
      { id: tweak.id },
      () => {
        throw new Error("An uncached value must not be updated.")
      },
      () => bridge.call("tweaks.select", { id: tweak.id })
    ).then(
      (result) => ({ result }),
      (error: unknown) => ({ error })
    )
    await act(async () => {
      await host.replyAfterTurn(write, "tweaks.select", selectionSaved)
    })
    await expect(saved).resolves.toEqual({ result: selectionSaved })
    const since = host.posted.length
    const { result } = renderTweak(tweak.id)
    expect(result.current).toEqual({
      data: undefined,
      error: undefined,
      loading: true,
    })
    await Promise.all([
      waitFor(() =>
        expect(result.current).toEqual({
          data: tweak,
          error: undefined,
          loading: false,
        })
      ),
      host.replyAfterTurn(readIndex(tweak.id, since), "tweaks.get", tweak),
    ])
    expect(host.posted.slice(write).map(({ method }) => method)).toEqual([
      "tweaks.select",
      "tweaks.get",
    ])
  })

  it("isolates per-key subscriptions so updating key A does not re-render a subscriber on key B", async () => {
    const keyA = fixture("ai.click-to-do")
    const keyB = fixture("ai.click-to-do-user")
    const since = host.posted.length
    let rendersA = 0
    let rendersB = 0
    const subA = renderHook(() => {
      rendersA++
      return useRpc("tweaks.get", { id: keyA.id })
    })
    const subB = renderHook(() => {
      rendersB++
      return useRpc("tweaks.get", { id: keyB.id })
    })

    await act(async () => {
      await host.replyAfterTurn(readIndex(keyA.id, since), "tweaks.get", keyA)
      await host.replyAfterTurn(readIndex(keyB.id, since), "tweaks.get", keyB)
    })
    expect(subA.result.current.data).toEqual(keyA)
    expect(subB.result.current.data).toEqual(keyB)

    const rendersABefore = rendersA
    const rendersBBefore = rendersB
    const write = host.posted.length
    const optimisticTitle = `${keyA.title} local`
    const saved = saveTitle(keyA.id, optimisticTitle)
    expect(subA.result.current.data?.title).toBe(optimisticTitle)
    expect(rendersA).toBeGreaterThan(rendersABefore)
    expect(rendersB).toBe(rendersBBefore)

    await act(async () => {
      await host.replyAfterTurn(write, "tweaks.select", selectionSaved)
    })
    await expect(saved).resolves.toEqual({ result: selectionSaved })

    const reloadStart = host.posted.length
    await act(async () => {
      refetch(`tweaks.get ${JSON.stringify({ id: keyA.id })}`)
    })
    expect(subA.result.current.loading).toBe(true)
    expect(rendersB).toBe(rendersBBefore)

    const refreshedA = { ...keyA, title: `${keyA.title} refreshed` }
    await act(async () => {
      await host.replyAfterTurn(
        readIndex(keyA.id, reloadStart),
        "tweaks.get",
        refreshedA
      )
    })
    expect(subA.result.current.data).toEqual(refreshedA)
    expect(subB.result.current.data).toEqual(keyB)
    expect(rendersB).toBe(rendersBBefore)
  })

  it("invalidates matching keys by eagerly reloading active subscribers, dropping unsubscribed plan previews, and marking other unsubscribed keys stale", async () => {
    const active = fixture("ai.copilot")
    const idle = fixture("ai.copilot-button")
    const previewParams = { tweakIds: [active.id] }
    const preview: PlanPreview = {
      items: [],
      rebootRequired: false,
      addedDependencies: [],
      warnings: [],
      memoryIntegrityBlockers: [],
    }

    const activeHook = await loadedTweak(active)
    const idleHook = await loadedTweak(idle)
    idleHook.unmount()

    const previewStart = host.posted.length
    const previewHook = renderHook(
      () => useRpc("plan.preview", previewParams),
      { reactStrictMode: true }
    )
    expect(host.posted[previewStart]?.method).toBe("plan.preview")
    await act(async () => {
      await host.replyAfterTurn(previewStart, "plan.preview", preview)
    })
    expect(previewHook.result.current).toEqual({
      data: preview,
      error: undefined,
      loading: false,
    })
    previewHook.unmount()

    const afterInvalidateTweaks = host.posted.length
    await act(async () => {
      invalidate("tweaks.")
    })
    expect(host.posted.slice(afterInvalidateTweaks)).toHaveLength(1)
    expect(host.posted[afterInvalidateTweaks]).toMatchObject({
      method: "tweaks.get",
      params: { id: active.id },
    })
    expect(activeHook.result.current).toEqual({
      data: active,
      error: undefined,
      loading: true,
    })

    const refreshedActive = { ...active, title: `${active.title} fresh` }
    await act(async () => {
      await host.replyAfterTurn(
        afterInvalidateTweaks,
        "tweaks.get",
        refreshedActive
      )
    })
    expect(activeHook.result.current).toEqual({
      data: refreshedActive,
      error: undefined,
      loading: false,
    })

    const afterInvalidatePlan = host.posted.length
    await act(async () => {
      invalidate("plan.")
    })
    expect(host.posted.slice(afterInvalidatePlan)).toHaveLength(0)

    const remountPreviewStart = host.posted.length
    const remountedPreview = renderHook(
      () => useRpc("plan.preview", previewParams),
      { reactStrictMode: true }
    )
    expect(remountedPreview.result.current).toEqual({
      data: undefined,
      error: undefined,
      loading: true,
    })
    expect(host.posted.slice(remountPreviewStart)).toHaveLength(1)
    expect(host.posted[remountPreviewStart]?.method).toBe("plan.preview")
    await act(async () => {
      await host.replyAfterTurn(remountPreviewStart, "plan.preview", preview)
    })
    expect(remountedPreview.result.current).toEqual({
      data: preview,
      error: undefined,
      loading: false,
    })

    const remountIdleStart = host.posted.length
    const remountedIdle = renderTweak(idle.id)
    expect(remountedIdle.result.current).toEqual({
      data: idle,
      error: undefined,
      loading: true,
    })
    expect(host.posted.slice(remountIdleStart)).toHaveLength(1)
    expect(host.posted[remountIdleStart]).toMatchObject({
      method: "tweaks.get",
      params: { id: idle.id },
    })

    const refreshedIdle = { ...idle, title: `${idle.title} fresh` }
    await act(async () => {
      await host.replyAfterTurn(remountIdleStart, "tweaks.get", refreshedIdle)
    })
    expect(remountedIdle.result.current).toEqual({
      data: refreshedIdle,
      error: undefined,
      loading: false,
    })
  })

  it("does not fire an orphaned queued load after invalidate when an in-flight write settles", async () => {
    const subscribed = fixture("rpc.orphaned-subscribed")
    const subscribedHook = await loadedTweak(subscribed)
    const writeSubscribed = host.posted.length
    const savedSubscribed = saveTitle(
      subscribed.id,
      `${subscribed.title} saved`
    )
    const afterWriteStart = host.posted.length
    await act(async () => {
      refetch(`tweaks.get ${JSON.stringify({ id: subscribed.id })}`)
      invalidate("tweaks.")
    })
    expect(
      host.posted
        .slice(afterWriteStart)
        .filter((request) => isReadOf(request.params, subscribed.id))
    ).toEqual([])

    await act(async () => {
      await host.replyAfterTurn(
        writeSubscribed,
        "tweaks.select",
        selectionSaved
      )
    })
    await expect(savedSubscribed).resolves.toEqual({ result: selectionSaved })
    await act(async () => {
      await Promise.resolve()
    })

    const subscribedReloads = host.posted
      .slice(afterWriteStart)
      .filter(
        (request) =>
          request.method === "tweaks.get" &&
          isReadOf(request.params, subscribed.id)
      )
    expect(subscribedReloads).toHaveLength(1)
    const persistedSubscribed = {
      ...subscribed,
      title: `${subscribed.title} persisted`,
    }
    await act(async () => {
      await host.replyAfterTurn(
        readIndex(subscribed.id, afterWriteStart),
        "tweaks.get",
        persistedSubscribed
      )
    })
    expect(subscribedHook.result.current).toEqual({
      data: persistedSubscribed,
      error: undefined,
      loading: false,
    })
    subscribedHook.unmount()

    const unsubscribed = fixture("rpc.orphaned-unsubscribed")
    const unsubscribedHook = await loadedTweak(unsubscribed)
    const writeUnsubscribed = host.posted.length
    const savedUnsubscribed = saveTitle(
      unsubscribed.id,
      `${unsubscribed.title} saved`
    )
    await act(async () => {
      refetch(`tweaks.get ${JSON.stringify({ id: unsubscribed.id })}`)
    })
    unsubscribedHook.unmount()
    await act(async () => {
      invalidate("tweaks.")
    })
    const beforeUnsubscribedSettle = host.posted.length
    await act(async () => {
      await host.replyAfterTurn(
        writeUnsubscribed,
        "tweaks.select",
        selectionSaved
      )
    })
    await expect(savedUnsubscribed).resolves.toEqual({ result: selectionSaved })
    await act(async () => {
      await Promise.resolve()
    })
    expect(host.posted.slice(beforeUnsubscribedSettle)).toEqual([])
  })

  it("marks a stale useRpcEach remount loading on the first render and clears stale after a failed reload", async () => {
    const first = fixture("rpc.each-stale-first")
    const second = fixture("rpc.each-stale-second")
    const initialStart = host.posted.length
    const initialHook = renderHook(
      () => useRpcEach("tweaks.get", [{ id: first.id }]),
      { reactStrictMode: true }
    )
    await act(async () => {
      await host.replyAfterTurn(
        readIndex(first.id, initialStart),
        "tweaks.get",
        first
      )
    })
    expect(initialHook.result.current).toEqual([
      { data: first, error: undefined, loading: false },
    ])
    initialHook.unmount()

    await act(async () => {
      invalidate("tweaks.")
    })

    const remountStart = host.posted.length
    const renderLoading: boolean[] = []
    const { result, rerender } = renderHook(
      ({ ids }) => {
        const rows = useRpcEach(
          "tweaks.get",
          ids.map((id) => ({ id }))
        )
        const firstRow = rows[0]
        if (firstRow) renderLoading.push(firstRow.loading)
        return rows
      },
      { initialProps: { ids: [first.id] }, reactStrictMode: true }
    )
    expect(renderLoading.length).toBeGreaterThan(0)
    expect(renderLoading.every(Boolean)).toBe(true)
    expect(result.current).toEqual([
      { data: first, error: undefined, loading: true },
    ])
    expect(host.posted.slice(remountStart)).toHaveLength(1)

    const failure = "Reload of stale key failed."
    await Promise.all([
      waitFor(() => {
        expect(result.current[0]?.loading).toBe(false)
        expect(result.current[0]?.error?.message).toBe(failure)
      }),
      host.rejectAfterTurn(readIndex(first.id, remountStart), {
        code: "storage",
        message: failure,
      }),
    ])
    expect(result.current[0]?.data).toEqual(first)

    const expandStart = host.posted.length
    rerender({ ids: [first.id, second.id] })
    const expandedRequests = host.posted.slice(expandStart)
    expect(expandedRequests).toHaveLength(1)
    expect(expandedRequests[0]).toMatchObject({
      method: "tweaks.get",
      params: { id: second.id },
    })

    await act(async () => {
      await host.replyAfterTurn(
        readIndex(second.id, expandStart),
        "tweaks.get",
        second
      )
    })
    expect(result.current[0]?.data).toEqual(first)
    expect(result.current[0]?.error?.message).toBe(failure)
    expect(result.current[0]?.loading).toBe(false)
    expect(result.current[1]).toEqual({
      data: second,
      error: undefined,
      loading: false,
    })
  })
})
