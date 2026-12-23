import * as React from "react"

import { bridge } from "@/bridge"
import type { GameProfile } from "@/bridge"
import { ErrorNotice, LoadingState, Page } from "@/components/page"
import { RoleBadge } from "@/components/role-badge"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Switch } from "@/components/ui/switch"
import { errorMessage, refetch, updateCached, useRpc } from "@/lib/rpc"
import { cn } from "@/lib/utils"

export function GameSessionScreen() {
  const games = useRpc("games.list")
  const [error, setError] = React.useState<string>()

  async function toggle(game: GameProfile, actionId: string, enabled: boolean) {
    setError(undefined)
    try {
      await updateCached(
        "games.list",
        undefined,
        (list) =>
          list.map((g) =>
            g.exe !== game.exe
              ? g
              : {
                  ...g,
                  sessionActions: g.sessionActions.map((a) =>
                    a.id === actionId ? { ...a, enabled } : a
                  ),
                }
          ),
        () =>
          bridge.call("games.setAction", { exe: game.exe, actionId, enabled })
      )
    } catch (e) {
      setError(errorMessage(e))
      refetch("games.")
    }
  }

  return (
    <Page
      title="Game session"
      description="Session controls for supported games"
    >
      {error && <ErrorNotice>{error}</ErrorNotice>}
      {games.error && <ErrorNotice>{games.error.message}</ErrorNotice>}
      {!games.data ? (
        !games.error && <LoadingState />
      ) : games.data.length === 0 ? (
        <Empty className="border border-border bg-card py-10">
          <EmptyHeader>
            <EmptyTitle>No game sessions yet</EmptyTitle>
            <EmptyDescription>
              Game sessions come in a later version of Zeroframe.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <div className="flex flex-col gap-4">
          {games.data.map((game) => (
            <GameCard key={game.exe} game={game} onToggle={toggle} />
          ))}
        </div>
      )}
    </Page>
  )
}

function GameCard({
  game,
  onToggle,
}: {
  game: GameProfile
  onToggle: (game: GameProfile, actionId: string, enabled: boolean) => void
}) {
  const headingId = React.useId()
  const on = game.sessionActions.filter((a) => a.enabled).length

  return (
    <section
      aria-labelledby={headingId}
      className={cn(
        "overflow-hidden rounded-xl border bg-card",
        game.running ? "border-success/40" : "border-border"
      )}
    >
      <header className="flex items-center gap-3 border-b border-border px-4 py-3">
        <div className="flex min-w-0 flex-1 flex-col">
          <h2 id={headingId} className="text-[15px] font-medium">
            {game.displayName}
          </h2>
          <span className="truncate font-mono text-xs text-muted-foreground">
            {game.exe}
          </span>
        </div>
        {game.running ? (
          <span
            role="status"
            className="flex items-center gap-2 text-[13px] text-success tabular-nums"
          >
            <span className="relative flex size-2">
              <span className="absolute inline-flex size-full animate-ping rounded-full bg-success opacity-60 motion-reduce:hidden" />
              <span className="relative inline-flex size-2 rounded-full bg-success" />
            </span>
            Session active · {on} of {game.sessionActions.length} on
          </span>
        ) : (
          <RoleBadge variant="neutral">Not running</RoleBadge>
        )}
      </header>

      <ul className="divide-y divide-border">
        {game.sessionActions.map((action) => (
          <ActionRow
            key={action.id}
            title={action.title}
            enabled={action.enabled}
            live={game.running}
            onChange={(enabled) => onToggle(game, action.id, enabled)}
          />
        ))}
      </ul>
    </section>
  )
}

function ActionRow({
  title,
  enabled,
  live,
  onChange,
}: {
  title: string
  enabled: boolean
  live: boolean
  onChange: (enabled: boolean) => void
}) {
  const id = React.useId()
  return (
    <li className="flex min-h-11 items-center gap-3 px-4 py-2">
      <Switch
        checked={enabled}
        onCheckedChange={onChange}
        aria-labelledby={id}
      />
      <span id={id} className="min-w-0 flex-1 truncate text-sm">
        {title}
      </span>
      {live && (
        <span
          className={cn(
            "text-[13px]",
            enabled ? "text-success" : "text-muted-foreground"
          )}
        >
          {enabled ? "Active" : "Off"}
        </span>
      )}
    </li>
  )
}
