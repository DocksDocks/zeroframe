// Fixture data for the mock bridge: a made-up PC, so the browser preview is never taken for the PC it runs on. Its
// hardware, account, scan findings and history are invented, with fictional makers (Contoso, Fabrikam, Litware,
// Proseware, Wingtip) and example.com links for their pages; tweak and checklist text follows the catalog.
// Catalog metadata is generated; fixture-previews.ts supplies explicit fictional values for every catalog ID.
import {
  buildTweakFixtures,
  change,
  deriveState,
  tweakPreviews,
} from "./fixture-previews"
import type {
  AppEntry,
  AppRating,
  ChecklistGame,
  ChecklistItem,
  ChecklistReport,
  MemoryIntegrityBlocker,
  PackagePreview,
  ScanFinding,
  SystemInfo,
  TweakChange,
  TweakDetails,
} from "./types"

export { setupChoices, suggestRemove } from "./catalog-fixtures.generated"
export { deriveState } from "./fixture-previews"

export const systemInfo: SystemInfo = {
  os: {
    caption: "Windows 11 Pro",
    displayVersion: "25H2",
    build: "26200.7019",
  },
  cpu: { name: "AMD Ryzen 7 5700X3D 8-Core Processor", cores: 8, threads: 8 },
  gpus: [{ name: "NVIDIA GeForce RTX 4060 Ti", driver: "610.47" }],
  ramGb: 32,
  board: { name: "Contoso B550M Gaming Pro", bios: "2.10" },
  displays: [
    {
      name: "Fabrikam FX27G",
      width: 1920,
      height: 1080,
      refreshHz: 240,
      primary: true,
      virtual: false,
    },
    {
      name: "Fabrikam FX25",
      width: 1920,
      height: 1080,
      refreshHz: 239.757,
      primary: false,
      virtual: false,
    },
    {
      name: "Wingtip Remote Display",
      width: 1920,
      height: 1080,
      refreshHz: 60,
      primary: false,
      virtual: true,
    },
  ],
  vanguard: { tpm: true, secureBoot: true, hvci: true, serviceInstalled: true },
  elevated: true,
  otherAccount: null,
}

/** Non-catalog scanner fixes and installed app packages have their own authored metadata below. */
type TweakInput = Omit<
  TweakDetails,
  "scope" | "requiresReboot" | "state" | "stateReason" | "dependsOn"
> &
  Partial<Pick<TweakDetails, "scope" | "requiresReboot" | "dependsOn">>

function tweak(input: TweakInput): TweakDetails {
  return {
    scope: "machine",
    requiresReboot: false,
    dependsOn: [],
    ...input,
    ...deriveState(input.changes),
  }
}

// Catalog order and copy come from TweakCatalog.LoadEmbedded, not an authored second catalog.
export const tweaks: TweakDetails[] = buildTweakFixtures(tweakPreviews)

/**
 * Moderate tweaks the preview's saved selection adds to the safe-tier defaults, and a pick of Microsoft Edge an earlier
 * version saved, which this one skips with a note: Zeroframe keeps Edge.
 */
export const selectionIncludes = [
  "apps.xbox-app",
  "apps.onedrive",
  "apps.package.Microsoft.MicrosoftEdge.Stable",
]

/** A default the saved selection excludes, as `zeroframe select --exclude` saves it; applied, so Optimize offers to add it back. */
export const selectionExcludes = ["input.mouse-acceleration-off"]

/** Tweaks whose apply fails, with the error the engine reports; their changes roll back. */
export const applyFailures: Record<string, string> = {
  "network.interrupt-moderation-off":
    "Set-NetAdapterAdvancedProperty: The device is not ready.",
}

/** What a driver tweak installs on the made-up PC, from Zeroframe's list (Catalog/DriverUpdates.cs). */
export interface DriverInstall {
  /** Installs.Preview's fixed part; the device's driver now and the games running come from the mock. */
  package: Omit<PackagePreview, "current" | "target" | "closeFirst" | "recheck">
  /** The operation's requiresClosed: process names, as the handler checks them. */
  requiresClosed: string[]
  /** The version the install puts on the device, from Windows Update or the Update Catalog, which the device reports after. */
  installs: string
  /** AllowedDriver.KeepReason: undo leaves it installed, and says why; null when undo takes it off. */
  keepReason: string | null
  /** Taking it off needs a restart of Windows to finish, as pnputil can report. */
  undoNeedsRestart: boolean
  /** AllowedDriver.Recheck: the tweaks a new driver may reset. */
  recheck: string[]
  /** What the new driver's INF sets again on the made-up PC: a change of another tweak, with what it reads after. */
  resets: { tweakId: string; change: number; current: string }[]
}

const LICENCE =
  "No licence to accept: Zeroframe skips any update that asks for one."
const SIGNER = "Microsoft Windows Hardware Compatibility Publisher"
/** Installs.WindowsUpdateOrCatalog: the PSP fix pins an Update Catalog package. */
const SOURCE =
  "Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC"
const RIOT = [
  "VALORANT-Win64-Shipping",
  "VALORANT",
  "Riot Client",
  "RiotClientServices",
]

export const driverInstalls: Record<string, DriverInstall> = {
  "drivers.amd-psp": {
    package: {
      name: "AMD PSP driver",
      publisher: "AMD",
      signer: SIGNER,
      source: SOURCE,
      expected: "5.46.0.0 (Update Catalog, checked 2026-10-29)",
      download: "about 338 KB",
      licence: LICENCE,
      restart: true,
      mayRestart: false,
      staysOnUndo: true,
      undoNote: "Stays installed on undo: it fixes CVE-2021-26333.",
      disruption: null,
    },
    requiresClosed: RIOT,
    installs: "5.46.0.0",
    keepReason: "it fixes CVE-2021-26333",
    undoNeedsRestart: false,
    recheck: [],
    resets: [],
  },
}

/** A journaled change: the value it replaced, so undo can put it back. */
export interface JournalEntry {
  /** Zero-based journal position, including failed and rolled-back entries. */
  seq: number
  tweakId: string
  /** The title captured for this batch, including an app package's historical display name. */
  title: string
  /** Index into the tweak's changes. */
  change: number
  readonly before: Readonly<Pick<TweakChange, "status" | "current">>
  status:
    | "pending"
    | "applied"
    | "failed"
    | "reverted"
    | "revertFailed"
    | "rolledBack"
  /** Why undoing it fails, as the engine words it; it then stays in effect. */
  undoError?: string
  /** Undo left it in place on purpose, as a security driver: reverted, but still installed. */
  kept?: boolean
}

export interface JournalBatch {
  /** yyyyMMdd-HHmmss-xxxxxxxx in UTC, as TweakEngine.NewBatchId makes it; older versions' ids end in four hex digits. */
  id: string
  kind: "tweaks" | "session" | "probe"
  appliedAt: string
  restorePoint: boolean
  /** Null when another Zeroframe version wrote the entries; then only the counts are known. */
  entries: JournalEntry[] | null
  counts?: { changes: number; inEffect: number; undoFailed: number }
}

const absent = { status: "pending", current: "(absent)" } as const

/** The journal, newest first. */
export const journal: JournalBatch[] = [
  {
    id: "20261027-014100-7c2e",
    kind: "tweaks",
    appliedAt: "2026-10-27T01:41:00Z",
    restorePoint: true,
    entries: [
      {
        seq: 0,
        tweakId: "ai.click-to-do-user",
        title: "Click to Do account policy",
        change: 0,
        before: absent,
        status: "applied",
      },
      {
        seq: 1,
        tweakId: "ai.click-to-do",
        title: "Click to Do off",
        change: 0,
        before: absent,
        status: "applied",
      },
      {
        seq: 2,
        tweakId: "shell.end-task",
        title: "End task on taskbar",
        change: 0,
        before: absent,
        status: "applied",
      },
    ],
  },
  {
    id: "20261025-220312-b41d",
    kind: "tweaks",
    appliedAt: "2026-10-25T22:03:12Z",
    restorePoint: true,
    entries: [
      {
        seq: 0,
        tweakId: "ads.start-recommended",
        title: "Hide Start Recommended",
        change: 0,
        before: absent,
        status: "reverted",
      },
      {
        seq: 1,
        tweakId: "apps.clipchamp",
        title: "Remove Clipchamp",
        change: 0,
        before: { status: "pending", current: "installed" },
        status: "revertFailed",
        undoError:
          "Windows already deleted the files of Clipchamp.Clipchamp. Reinstall it from the Microsoft Store.",
      },
    ],
  },
  {
    id: "20261019-180455-09fa",
    kind: "tweaks",
    appliedAt: "2026-10-19T18:04:55Z",
    restorePoint: false,
    entries: null,
    counts: { changes: 4, inEffect: 4, undoFailed: 0 },
  },
]

// Made up to show a fix, a manual finding and a placebo, in the scanner's own words.
export const scanFindings: ScanFinding[] = [
  {
    id: "network-throttling",
    title: "Network throttling turned off",
    severity: "harmful",
    current: "NetworkThrottlingIndex = 0xFFFFFFFF",
    recommended: "10",
    explanation:
      "A popular tweak that measurably raises the network driver's (NDIS) DPC latency instead of lowering it.",
    instructions: null,
    sources: [
      {
        label:
          "djdallmann GamingPCSetup: NetworkThrottlingIndex (NDIS DPC latency)",
        url: "https://github.com/djdallmann/GamingPCSetup/blob/master/CONTENT/RESEARCH/NETWORK/README.md",
      },
    ],
    fixable: true,
    fixRequiresReboot: false,
    fixDescription: "Restores the Windows default",
  },
  {
    id: "vulnerable-driver",
    title: "Driver with a known security hole",
    severity: "harmful",
    current: "WinRing0x64.sys (installed)",
    recommended: "Not installed",
    explanation:
      "Lets any program read and write hardware and kernel memory; Microsoft Defender flags it as HackTool:Win32/Winring0.",
    instructions:
      "WinRing0x64.sys: Update the app that installed it to a version without WinRing0, or uninstall it. If no app needs it any more, remove it in an admin terminal: sc.exe delete ContosoFanHub, restart, then delete C:\\Program Files\\Contoso\\Fan Hub\\WinRing0x64.sys.",
    sources: [
      {
        label:
          "Neowin: Windows flags WinRing0 in monitoring and fan control apps",
        url: "https://www.neowin.net/news/windows-1110-is-flagging-winring0-on-your-pc-monitoring-fan-control-apps-heres-why/",
      },
      {
        label: "Fan Control: Defender flags WinRing0 (HackTool:Win32/Winring0)",
        url: "https://github.com/Rem0o/FanControl.Releases/discussions/3017",
      },
    ],
    fixable: false,
    fixRequiresReboot: false,
    fixDescription: null,
  },
  {
    id: "priority-separation",
    title: "Custom CPU priority split",
    severity: "placebo",
    current: "Win32PrioritySeparation = 0x28",
    recommended: "0x2",
    explanation:
      "Changes how CPU time is split between the active window and background work. No measured gain for games.",
    instructions: null,
    sources: [
      {
        label: "Microsoft: Win32PrioritySeparation",
        url: "https://learn.microsoft.com/en-us/previous-versions/cc976120(v=technet.10)",
      },
    ],
    fixable: true,
    fixRequiresReboot: false,
    fixDescription: "Restores the Windows default",
  },
]

function fix(id: string, title: string, changes: TweakChange[]): TweakDetails {
  return tweak({
    id: `scan.${id}`,
    category: "scan",
    title,
    description: "Restores the Windows default",
    evidence: "recommended",
    tier: "safe",
    vanguard: "safe",
    profiles: [],
    evidenceNote: "Undoes a setting the scanner found.",
    undoNote: "Puts back the value that was there before.",
    sources: [],
    changes,
  })
}

/** The undoable tweak behind each fixable finding, by finding id; a finding goes away once its fix is in place. */
export const scanFixes: Record<string, TweakDetails> = {
  "network-throttling": fix(
    "network-throttling",
    "Network throttling back to 10",
    [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile\\NetworkThrottlingIndex = 10 (0xA)",
        "4294967295 (0xFFFFFFFF)",
        "10 (0xA)"
      ),
    ]
  ),
  "priority-separation": fix(
    "priority-separation",
    "CPU priority split back to default",
    [
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\PriorityControl\\Win32PrioritySeparation = 2 (0x2)",
        "40 (0x28)",
        "2 (0x2)"
      ),
    ]
  ),
}

/**
 * What setup.preview and plan.preview list while Memory integrity is pending: the vulnerable-driver finding's WinRing0,
 * and an input filter the mouse maker's software puts on the made-up PC's receiver.
 */
export const memoryIntegrityBlockers: MemoryIntegrityBlocker[] = [
  {
    file: "WinRing0x64.sys",
    what: "WinRing0 hardware access driver (fan control and monitoring apps)",
    kind: "knownHole",
  },
  {
    file: "litware_lighting.sys",
    what: "Litware Glide Pro Receiver (USB\\VID_FFF0&PID_0A11)",
    kind: "inputFilter",
  },
]

/** Scanner rules that need admin, as a scan without it reports them. */
export const scanSkippedWithoutAdmin = [
  "Boot timer options: needs admin",
  "Boot signing options: needs admin",
  "TPM: needs admin",
]

function keep(title: string, packages: string[], reason: string): AppEntry {
  return {
    tweakId: null,
    title,
    description: "On the keep list",
    packages,
    tier: null,
    state: null,
    guarded: true,
    reason,
    selected: false,
    rating: null,
    package: false,
  }
}

/** Apps Zeroframe never removes (Guardrails.KeptApps). */
export const keepList: AppEntry[] = [
  keep(
    "Microsoft Store",
    ["Microsoft.WindowsStore"],
    "Removed apps come back through it"
  ),
  keep("WebView2 Runtime", [], "Zeroframe's window runs on it"),
  keep(
    "Microsoft Edge",
    ["Microsoft.MicrosoftEdge"],
    "Widgets and web apps need it"
  ),
  keep("App Installer", ["Microsoft.DesktopAppInstaller"], "Provides winget"),
  keep(
    "Windows Security",
    ["Microsoft.SecHealthUI"],
    "Security settings live here"
  ),
]

/** An app package Windows lists that the catalog doesn't remove, and isn't one of the keep list's apps (HostMethods.OtherApp). */
export interface OtherApp {
  name: string
  /** Windows' name for it; null when it gives none. */
  displayName: string | null
  /** Installed for a user; otherwise only in the OS image. */
  installed: boolean
  /** Why Zeroframe never removes it; null when it may. */
  kept: string | null
  /** Win11Debloat's name and rating (KnownApps); null when it doesn't list the app. */
  known: { name: string; rating: AppRating } | null
}

/** The other packages on the made-up PC: some Win11Debloat rates, one it doesn't, one only in the OS image, and kept ones. */
export const otherApps: OtherApp[] = [
  {
    name: "SpotifyAB.SpotifyMusic",
    displayName: "Spotify Music",
    installed: true,
    kept: null,
    known: { name: "Spotify", rating: "safe" },
  },
  {
    name: "Microsoft.WindowsCalculator",
    displayName: "Calculator",
    installed: true,
    kept: null,
    known: { name: "Calculator", rating: "optional" },
  },
  {
    name: "Microsoft.WindowsNotepad",
    displayName: "Notepad",
    installed: true,
    kept: null,
    known: { name: "Notepad", rating: "optional" },
  },
  {
    name: "Contoso.PhotoStudio",
    displayName: "Contoso Photo Studio",
    installed: true,
    kept: null,
    known: null,
  },
  {
    name: "Fabrikam.Companion",
    displayName: null,
    installed: false,
    kept: null,
    known: null,
  },
  {
    name: "Contoso.Runtime.2",
    displayName: "Contoso Runtime",
    installed: true,
    kept: "Other apps run on it",
    known: null,
  },
  {
    name: "Microsoft.Windows.CloudExperienceHost",
    displayName: null,
    installed: true,
    kept: "Part of Windows",
    known: null,
  },
  {
    name: "Microsoft.LanguageExperiencePacken-GB",
    displayName: "English (United Kingdom) Local Experience Pack",
    installed: true,
    kept: "Windows' display language",
    known: null,
  },
  {
    name: "Microsoft.VCLibs.140.00.UWPDesktop",
    displayName: "Microsoft Visual C++ 2015 UWP Desktop Runtime Package",
    installed: true,
    kept: "On Zeroframe's keep list",
    known: null,
  },
]

const ratingEvidence = {
  safe: "recommended",
  optional: "situational",
  unsafe: "harmful",
} as const

/** The tweak that removes another app package, as AppPackages.Tweak makes it and the host names it. */
export function packageTweak({
  name,
  displayName,
  installed,
  known,
}: OtherApp): TweakDetails {
  const rating = known?.rating
  return tweak({
    id: `apps.package.${name}`,
    category: "apps",
    title: `Remove ${known?.name ?? displayName ?? name}`,
    description: name,
    evidence: rating ? ratingEvidence[rating] : "situational",
    tier: rating === "unsafe" ? "expert" : "moderate",
    vanguard: "safe",
    profiles: [],
    evidenceNote: rating
      ? `Win11Debloat rates it ${rating} to remove.`
      : "Win11Debloat doesn't rate it. Find out what it does before removing it.",
    undoNote:
      "Re-registers the app if its files remain; otherwise reinstall it.",
    sources: [
      ...(known
        ? [
            {
              label: "Win11Debloat Apps.json",
              url: "https://github.com/Raphire/Win11Debloat/blob/3ecb01efa057078ca022de7d370109eb1839f982/Config/Apps.json",
            },
          ]
        : []),
      {
        label: "Microsoft: Remove-AppxPackage",
        url: "https://learn.microsoft.com/powershell/module/appx/remove-appxpackage",
      },
      {
        label: "Microsoft: Keep removed apps from returning during an update",
        url: "https://learn.microsoft.com/windows/application-management/remove-provisioned-apps-during-update",
      },
    ],
    changes: [
      change(
        "pending",
        `Remove app ${name} for all users`,
        installed ? "installed" : "provisioned",
        "removed"
      ),
    ],
  })
}

type ItemInput = Pick<
  ChecklistItem,
  "id" | "section" | "title" | "status" | "detected" | "why" | "steps"
> &
  Partial<ChecklistItem>

function item(input: ItemInput): ChecklistItem {
  return {
    note: null,
    done: false,
    optional: false,
    sources: [],
    ...input,
  }
}

/** The games whose rows the checklist holds, with the account their settings come from. */
export const checklistGames: readonly ChecklistGame[] = [
  { id: "valorant", name: "VALORANT", account: "7c1a90d4-eu" },
]

export function checklistPortHistory(
  taken: Date
): NonNullable<ChecklistReport["portHistory"]> {
  return {
    recentCount: 2,
    monthCount: 5,
    latest: new Date(taken.getTime() - 2 * 24 * 60 * 60 * 1000).toISOString(),
  }
}

// Detected results for the fictional PC above. Unreadable settings and Ethernet counters are omitted.
export const checklistItems: ChecklistItem[] = [
  item({
    id: "bios.cstates",
    section: "bios",
    title: "Keep CPU idle states enabled",
    status: "ok",
    detected: "On: 2 idle states",
    note: "Minimum reported across the logical CPUs Windows logged.",
    why: "Windows' boot report lists the idle states the firmware offered. Idle states reduce idle power and heat.",
    steps: [
      "Leave CPU idle states enabled. See the PC maker's firmware guide for the setting name if you need to check it.",
    ],
  }),
  item({
    id: "bios.secure-boot",
    section: "bios",
    title: "Keep Secure Boot on",
    status: "ok",
    detected: "On",
    why: "Windows 11 requires a PC capable of Secure Boot, and a game's anti-cheat may restrict a PC when Secure Boot is off or cannot be verified, as VALORANT's Vanguard does. Secure Boot has no latency effect.",
    steps: [
      "Check BIOS Mode and Secure Boot State in System Information (msinfo32). If the state is On, leave it as it is.",
    ],
    sources: [
      {
        label: "Riot: VAN: RESTRICTION 1",
        url: "https://support.riotgames.com/en-us/riot/penalties/error-van-restriction-1",
      },
      {
        label: "Microsoft: Windows 11 and Secure Boot",
        url: "https://support.microsoft.com/en-us/windows/security/devicesecurity/windows-11-and-secure-boot",
      },
    ],
  }),
  item({
    id: "bios.svm",
    section: "bios",
    title: "Check CPU virtualization",
    status: "ok",
    detected: "On: Windows' hypervisor runs",
    why: "Firmware virtualization supports Windows features such as Memory integrity, which a game's anti-cheat can require, as VALORANT's Vanguard can.",
    steps: [
      "If Windows reports virtualization is enabled, leave it on. Otherwise, follow the PC maker's instructions for your CPU and firmware.",
    ],
    sources: [
      {
        label: "Riot: Vanguard security requirements",
        url: "https://support.riotgames.com/en-us/riot/performance/vanguard-security-requirements",
      },
    ],
  }),
  item({
    id: "bios.aspm",
    section: "bios",
    title: "Check PCIe link power policy",
    status: "ok",
    detected: "Off in the active power plan",
    optional: true,
    tweak: "power.plan-always",
    why: "This is the active Windows power plan's plugged-in policy, not a readout of the physical PCIe link.",
    steps: [
      'Zeroframe\'s setup can set this with its "Zeroframe plan always on" tweak; the check confirms it.',
      "To review it by hand, open Power Options > PCI Express > Link State Power Management in the active plan.",
    ],
  }),
  item({
    id: "bios.app-center",
    section: "bios",
    title: "Block firmware-supplied programs",
    status: "ok",
    detected: "WPBT present; blocked by Windows",
    optional: true,
    tweak: "ads.firmware-app-installs",
    why: "Firmware can supply a Windows program through its WPBT table, which Windows runs at every start. PC makers use it to install their apps, and anti-theft or recovery software to reinstall itself. The check reads only whether Windows blocks it; nothing on the PC identifies the program the table supplies.",
    steps: [
      'Zeroframe\'s setup can set this with its "Firmware app installs off" tweak; the check confirms it.',
      "If you rely on anti-theft or recovery software from your PC maker, ask the maker whether it needs the firmware's program: the block stops Windows from running it at startup.",
    ],
  }),
  item({
    id: "monitor.refresh",
    section: "monitor",
    title: "Use the highest refresh rate",
    status: "ok",
    detected:
      "Fabrikam FX27G (\\\\.\\DISPLAY1): 240 Hz, highest comparable driver mode",
    why: "Higher refresh rates can show new frames sooner. This check compares driver modes at the current resolution, orientation, color depth and scan type; it does not measure the panel's limits.",
    steps: [
      "In Windows, open Settings > System > Display > Advanced display for the checked display.",
      "Choose a higher rate only if it keeps the current resolution, and keep the change only if the display works as expected.",
    ],
    sources: [
      {
        label: "Microsoft: Change the refresh rate on your monitor in Windows",
        url: "https://support.microsoft.com/en-us/windows/hardware/display-graphics/change-the-refresh-rate-on-your-monitor-in-windows",
      },
    ],
  }),
  item({
    id: "nvidia.overlay",
    section: "nvidia",
    title: "Review the running NVIDIA overlay",
    status: "action",
    detected: "Overlay running",
    note: "Turn it off in the NVIDIA App if you don't use it.",
    optional: true,
    why: "Windows can see the overlay running, but it does not report Instant Replay or all overlay preferences.",
    steps: [
      "If you don't use the overlay, open the NVIDIA App and turn off NVIDIA Overlay in Settings.",
    ],
    sources: [
      {
        label: "NVIDIA: NVIDIA App overview",
        url: "https://www.nvidia.com/en-us/software/nvidia-app/",
      },
    ],
  }),
  item({
    id: "nvidia.vsync",
    section: "nvidia",
    title: "Check driver V-Sync",
    status: "ok",
    detected: "Off (driver override)",
    why: "The NVIDIA setting applies to VALORANT's driver profile. It does not identify the display the game uses.",
    steps: [
      "In the NVIDIA settings, review Vertical Sync in VALORANT's program settings. If it uses the 3D application setting, V-Sync is controlled in the game.",
    ],
    sources: [
      {
        label: "NVIDIA: System latency optimization guide",
        url: "https://www.nvidia.com/en-us/geforce/guides/system-latency-optimization-guide/",
      },
    ],
  }),
  item({
    id: "nvidia.low-latency",
    section: "nvidia",
    title: "Check Reflex and render queue",
    status: "ok",
    detected: "Reflex On + Boost in VALORANT",
    note: "Reflex takes over, so Low Latency Mode doesn't matter.",
    why: "NVIDIA says Reflex takes priority over driver low-latency settings when enabled in the game. The published driver setting reports the pre-rendered-frame limit, not every mode the driver offers.",
    steps: [
      "In VALORANT, find NVIDIA Reflex Low Latency under Video > Graphics Quality. If Reflex is already enabled, leave the driver's render queue alone.",
    ],
    sources: [
      {
        label: "NVIDIA: Reflex low latency platform",
        url: "https://www.nvidia.com/en-us/geforce/news/reflex-low-latency-platform/",
      },
      {
        label: "NVIDIA: System latency optimization guide",
        url: "https://www.nvidia.com/en-us/geforce/guides/system-latency-optimization-guide/",
      },
    ],
  }),
  item({
    id: "valorant.display-mode",
    section: "valorant",
    title: "Display mode",
    status: "ok",
    detected: "Fullscreen",
    tweak: "valorant.fullscreen",
    why: "",
    steps: [
      'Zeroframe\'s setup can set this with its "Fullscreen display mode" tweak; the check confirms it.',
      "In VALORANT: Settings > Video > General > Display mode > Fullscreen.",
    ],
  }),
  item({
    id: "valorant.vsync",
    section: "valorant",
    title: "VSync",
    status: "ok",
    detected: "Off",
    tweak: "valorant.vsync-off",
    why: "",
    steps: [
      'Zeroframe\'s setup can set this with its "In-game VSync off" tweak; the check confirms it.',
      "In VALORANT: Settings > Video > Graphics quality > VSync > Off.",
    ],
  }),
  item({
    id: "valorant.nvidia-reflex",
    section: "valorant",
    title: "NVIDIA Reflex",
    status: "ok",
    detected: "On + Boost",
    why: "",
    steps: [
      "In VALORANT: Settings > Video > Graphics quality > NVIDIA Reflex > On + Boost.",
    ],
  }),
  item({
    id: "valorant.network-buffering",
    section: "valorant",
    title: "Keep Network Buffering at Minimum",
    status: "ok",
    detected: "Minimum",
    why: "Every buffering level holds back your actions to smooth over a bad connection, and Riot warns that too much of it raises latency. Riot advises buffering only when the network has problems.",
    steps: [
      "In VALORANT, open Settings > General and set Network Buffering to Minimum.",
      "If your own matches have recurring network problems, compare how they feel at a higher setting before keeping the change.",
    ],
    sources: [
      {
        label: "Riot: Game and Network Instability Basics",
        url: "https://playvalorant.com/en-us/news/game-updates/valorant-game-and-network-instability-basics",
      },
      {
        label: "Riot: Gameplay Consistency Update 2",
        url: "https://playvalorant.com/en-us/news/game-updates/valorant-gameplay-consistency-update-2/",
      },
    ],
  }),
  item({
    id: "network.wired",
    section: "network",
    title: "Play on a wired connection",
    status: "ok",
    detected: "Wired: Litware PCIe Ethernet Adapter",
    why: "Riot recommends a wired connection to help with network instability. This check reads the local interface selected for the default route, not the path to a particular game server.",
    steps: [
      "If Windows routes through Wi-Fi and the PC has a wired connection available, try connecting the PC through Ethernet.",
    ],
    sources: [
      {
        label: "Riot: Game and Network Instability Basics",
        url: "https://playvalorant.com/en-us/news/game-updates/valorant-game-and-network-instability-basics",
      },
    ],
  }),
  item({
    id: "network.link-speed",
    section: "network",
    title: "Check link speed and duplex",
    status: "action",
    detected: "100 Mbps, half duplex",
    note: "Check this PC's Ethernet cable and adapter settings.",
    why: "Windows reports the negotiated speed and duplex of the connected Ethernet adapter. A lower speed can be normal for the link; it does not by itself identify a fault.",
    steps: [
      "If the connection has problems at half duplex, check the Ethernet cable attached to the PC.",
      "In Device Manager, open the detected adapter under Network adapters. If it offers Advanced > Speed & Duplex, use Auto Negotiation instead of forcing a speed or duplex.",
    ],
    sources: [
      {
        label: "Microsoft: Enumeration keywords (*SpeedDuplex)",
        url: "https://learn.microsoft.com/en-us/windows-hardware/drivers/network/enumeration-keywords",
      },
      {
        label: "Microsoft: NET_IF_MEDIA_DUPLEX_STATE",
        url: "https://learn.microsoft.com/en-us/windows/win32/api/ifdef/ne-ifdef-net_if_media_duplex_state",
      },
    ],
  }),
]
