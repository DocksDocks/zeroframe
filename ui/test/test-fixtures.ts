import type { SystemInfo, TweakDetails, TweakSummary } from "@/bridge/types"

export const systemInfo: SystemInfo = {
  os: {
    caption: "Windows 11 Pro",
    displayVersion: "24H2",
    build: "26100",
  },
  cpu: { name: "Test CPU", cores: 8, threads: 16 },
  gpus: [{ name: "Test GPU", driver: "566.03" }],
  ramGb: 32,
  board: { name: "Test Board", bios: "1.0" },
  displays: [
    {
      name: "Primary",
      width: 2560,
      height: 1440,
      refreshHz: 240,
      primary: true,
      virtual: false,
    },
  ],
  vanguard: {
    tpm: true,
    secureBoot: true,
    hvci: true,
    serviceInstalled: false,
  },
  elevated: true,
  otherAccount: null,
}

export function makeTweak(
  id: string,
  overrides?: Partial<Omit<TweakDetails, "id">>
): TweakDetails {
  return {
    id,
    category: "system",
    title: `Tweak ${id}`,
    description: `Description for ${id}`,
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    scope: "machine",
    requiresReboot: false,
    state: "notApplied",
    stateReason: null,
    profiles: ["competitive"],
    changes: [],
    evidenceNote: "Test fixture.",
    undoNote: "Restores the captured value.",
    sources: [],
    dependsOn: [],
    ...overrides,
  }
}

export function makeTweakSummary(
  id: string,
  overrides?: Partial<Omit<TweakSummary, "id">>
): TweakSummary {
  const {
    changes: _changes,
    evidenceNote: _evidenceNote,
    undoNote: _undoNote,
    sources: _sources,
    dependsOn: _dependsOn,
    ...base
  } = makeTweak(id)
  return {
    ...base,
    leftOut: false,
    ...overrides,
  }
}
