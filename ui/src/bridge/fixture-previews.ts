// Authored values for a fictional PC, never a probe of the machine running the preview.
// Catalog copy comes only from catalog-fixtures.generated.ts; add an explicit scenario here for each new ID.
import { catalogTweaks } from "./catalog-fixtures.generated"
import type { OpStatus, TweakChange, TweakDetails, TweakState } from "./types"

/** Operation kind, inferred from the engine's description of the change. */
const kinds: [RegExp, string][] = [
  [/^HK\w+\\.*: (clear|set) 0x/, "registryFlags"],
  [/^HK/, "registry"],
  [/^(Delete )?Default user\\/, "registry"],
  [/^Service /, "service"],
  [/^Task /, "scheduledTask"],
  [/^Remove app /, "appxRemove"],
  [/^Uninstall the OneDrive app/, "oneDriveUninstall"],
  [/^Windows feature /, "optionalFeature"],
  [/^Power plan /, "powerPlan"],
  [/^Power setting /, "powerSetting"],
  [/^Active power plan/, "powerActive"],
  [/^Network adapter property /, "netAdapterProperty"],
  [/^Clear "Allow/, "devicePower"],
  [/^DirectX global setting /, "directxGlobalSetting"],
  [/^Mouse: /, "pointer"],
  [/^QoS policy /, "qosPolicy"],
  [/^Memory compression /, "memoryAgent"],
  [/^Hide Settings page /, "settingsPageVisibility"],
  [/^MSI mode on /, "msiMode"],
  [/^Every monitor /, "displayRefresh"],
  [/^NVIDIA /, "nvidiaSetting"],
  [/^Hibernation /, "hibernation"],
  [/^Firewall rule /, "firewallRule"],
  [/^Defender exclusion: /, "defenderExclusion"],
  [/^\w+=.* in .*GameUserSettings\.ini$/, "ini"],
  [/^Delete HK/, "registry"],
  [/^Install .* from Windows Update/, "driverUpdate"],
]

export function change(
  status: OpStatus,
  display: string,
  current: string | null,
  target: string | null,
  note: string | null = null
): TweakChange {
  const kind = kinds.find(([pattern]) => pattern.test(display))?.[1] ?? "other"
  return { kind, display, status, current, target, note }
}

/** Same rules as the engine's TweakEngine.Derive; the reason is the first blocking change's note. */
export function deriveState(changes: readonly TweakChange[]): {
  state: TweakState
  stateReason: string | null
} {
  const relevant = changes.filter((c) => c.status !== "notApplicable")
  if (relevant.length === 0) {
    return {
      state: "notApplicable",
      stateReason: changes[0]?.note ?? "Doesn't apply to this PC",
    }
  }
  const unknown = relevant.find((c) => c.status === "unknown")
  if (unknown) return { state: "unknown", stateReason: unknown.note }
  if (relevant.every((c) => c.status === "satisfied"))
    return { state: "applied", stateReason: null }
  if (relevant.every((c) => c.status === "pending"))
    return { state: "notApplied", stateReason: null }
  return { state: "partial", stateReason: null }
}

/** Literal fixture strings, not registry reads or an implementation of a registry handler. */
function registryValue(
  address: string,
  current: string,
  target: string
): TweakChange {
  return change(
    current === target ? "satisfied" : "pending",
    `${address} = ${target}`,
    current,
    target
  )
}

export interface TweakPreview {
  id: string
  changes: TweakChange[]
  /** An authored applicability reason when the fictional PC doesn't meet the catalog's conditions. */
  stateReason?: string
}

/** Each catalog ID occurs exactly once; no generic or machine-derived fallback scenario. */
export const tweakPreviews: readonly TweakPreview[] = [
  {
    id: "ads.consumer-features",
    changes: [],
    stateReason: "Requires Enterprise or Education",
  },
  {
    id: "ads.consumer-features-user",
    changes: [],
    stateReason: "Requires Enterprise or Education",
  },
  {
    id: "ads.desktop-spotlight",
    changes: [],
    stateReason: "Requires Enterprise or Education",
  },
  {
    id: "ads.edge",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\NewTabPageContentEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\NewTabPageHideDefaultTopSites",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\EdgeShoppingAssistantEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\TabServicesEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\UserFeedbackAllowed",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\SpotlightExperiencesAndRecommendationsEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\ShowAcrobatSubscriptionButton",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.edge-first-run",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\HideFirstRunExperience",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\VisualSearchEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\QuickSearchShowMiniMenu",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\EdgeWorkspacesEnabled",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.firmware-app-installs",
    changes: [
      registryValue(
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\DisableWpbtExecution",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ads.lockscreen-tips",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-338387Enabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\RotatingLockScreenOverlayEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.preinstalled-apps",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\ContentDeliveryAllowed",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\OemPreInstalledAppsEnabled",
        "0 (0x0)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\PreInstalledAppsEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\PreInstalledAppsEverEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.search-highlights-setting",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings\\IsDynamicSearchBoxEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.search-web",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search\\AllowCortana = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search\\ConnectedSearchUseWeb = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search\\EnableDynamicContentInWSB = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.search-web-setting",
    changes: [
      change(
        "pending",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Search\\BingSearchEnabled = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.search-web-user",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\Explorer\\DisableSearchBoxSuggestions = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ads.settings-home",
    changes: [
      change(
        "pending",
        'Hide Settings page "home"',
        "(absent)",
        "hide includes home"
      ),
    ],
  },
  {
    id: "ads.start-phone-link",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Start\\Companions\\Microsoft.YourPhone_8wekyb3d8bbwe\\IsEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ads.start-recommended",
    changes: [
      change(
        "pending",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\Explorer\\HideRecommendedSection = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ads.suggestions-policy",
    changes: [
      change(
        "pending",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\CloudContent\\DisableTailoredExperiencesWithDiagnosticData = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\CloudContent\\DisableThirdPartySuggestions = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ads.widgets-policy",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Dsh\\AllowNewsAndInterests",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Dsh\\DisableWidgetsOnLockScreen",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ads.windows-suggestions",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-310093Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-338388Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-338389Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-338393Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-353694Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-353696Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-353698Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SystemPaneSuggestionsEnabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SoftLandingEnabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SilentInstalledAppsEnabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\Start_IrisRecommendations = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\Start_AccountNotifications = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\ShowSyncProviderNotifications = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\SystemSettings\\AccountNotifications\\EnableAccountNotifications = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\UserProfileEngagement\\ScoobeSystemSettingEnabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Windows.SystemToast.Suggested\\Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Windows.SystemToast.BackupReminder\\Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Mobility\\OptedIn = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ai.click-to-do",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI\\DisableClickToDo = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.click-to-do-user",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\WindowsAI\\DisableClickToDo = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.copilot",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsCopilot\\TurnOffWindowsCopilot = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.copilot-button",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\ShowCopilotButton = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ai.copilot-user",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\WindowsCopilot\\TurnOffWindowsCopilot = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.edge",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\CopilotCDPPageContext",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\CopilotPageContext",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\HubsSidebarEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\Microsoft365CopilotChatIconEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\EdgeEntraCopilotPageContext",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\EdgeHistoryAISearchEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\ComposeInlineEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\GenAILocalFoundationalModelSettings",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\NewTabPageBingChatEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\BuiltInAIAPIsEnabled",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "ai.fabric-service",
    changes: [
      change(
        "satisfied",
        "Service WSAIFabricSvc: start Manual",
        "Disabled, stopped",
        "Manual"
      ),
    ],
  },
  {
    id: "ai.notepad",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\WindowsNotepad\\DisableAIFeatures",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.paint",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint\\DisableCocreator",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint\\DisableGenerativeFill",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint\\DisableImageCreator",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint\\DisableGenerativeErase",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Paint\\DisableRemoveBackground",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.recall",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI\\DisableAIDataAnalysis = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI\\AllowRecallEnablement = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsAI\\TurnOffSavingSnapshots = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
      change(
        "notApplicable",
        "Windows feature Recall: off",
        null,
        null,
        "Feature not present in this edition"
      ),
    ],
  },
  {
    id: "ai.recall-user",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Policies\\Microsoft\\Windows\\WindowsAI\\DisableAIDataAnalysis = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "ai.settings-agent",
    changes: [],
    stateReason: "Requires Enterprise or Education",
  },
  {
    id: "ai.settings-page",
    changes: [
      change(
        "pending",
        'Hide Settings page "aicomponents"',
        "(absent)",
        "hide includes aicomponents"
      ),
    ],
  },
  {
    id: "apps.ai-hub",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Windows.AIHub for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.bing",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.BingSearch for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingNews for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingWeather for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingFinance for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingSports for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingTravel for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingFoodAndDrink for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingHealthAndFitness for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.BingTranslator for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.camera",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.WindowsCamera for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.clipchamp",
    changes: [
      change(
        "satisfied",
        "Remove app Clipchamp.Clipchamp for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.clock",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.WindowsAlarms for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.copilot",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Copilot for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.cortana",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.549981C3F5F10 for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.dev-home",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Windows.DevHome for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.edge-shortcut",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\EdgeUpdate\\CreateDesktopShortcutDefault",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\EdgeUpdate\\CreateDesktopShortcut{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "apps.family",
    changes: [
      change(
        "satisfied",
        "Remove app MicrosoftCorporationII.MicrosoftFamily for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.feedback-hub",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.WindowsFeedbackHub for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.gamebar",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.XboxGamingOverlay for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.XboxGameOverlay for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.legacy-3d",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.3DBuilder for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.Microsoft3DViewer for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.Print3D for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.MSPaint for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.legacy-extras",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Messaging for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.OneConnect for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.SkypeApp for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.Office.Sway for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftPowerBIForWindows for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.NetworkSpeedTest for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftJournal for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.XboxApp for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.m365-companions",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.M365Companions for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.m365-copilot",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftOfficeHub for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.mail-calendar",
    changes: [
      change(
        "satisfied",
        "Remove app microsoft.windowscommunicationsapps for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.maps",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.WindowsMaps for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.media-player",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.ZuneMusic for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.mixed-reality",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.MixedReality.Portal for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.movies-tv",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.ZuneVideo for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.onedrive",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\OneDrive\\DisableFileSyncNGSC = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "Remove app Microsoft.OneDriveSync for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.onedrive-app",
    changes: [
      change(
        "pending",
        "Uninstall the OneDrive app for this account",
        "installed",
        "not installed"
      ),
    ],
  },
  {
    id: "apps.onedrive-new-users",
    changes: [
      change(
        "satisfied",
        "Delete Default user\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\OneDriveSetup",
        "(absent)",
        "(absent)"
      ),
    ],
  },
  {
    id: "apps.onenote-legacy",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Office.OneNote for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.outlook",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.OutlookForWindows for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.paint",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.Paint for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.pc-manager",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.PCManager for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftPCManager for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.people",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.People for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.phone-link",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.YourPhone for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "pending",
        "Remove app MicrosoftWindows.CrossDevice for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.photos",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.Windows.Photos for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.power-automate",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.PowerAutomateDesktop for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.quick-assist",
    changes: [
      change(
        "satisfied",
        "Remove app MicrosoftCorporationII.QuickAssist for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.snipping-tool",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.ScreenSketch for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.solitaire",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftSolitaireCollection for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.sound-recorder",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.WindowsSoundRecorder for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.sponsored-games",
    changes: [
      change(
        "satisfied",
        "Remove app king.com.CandyCrushSaga for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app king.com.CandyCrushSodaSaga for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app king.com.BubbleWitch3Saga for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.sticky-notes",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.MicrosoftStickyNotes for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.teams",
    changes: [
      change(
        "satisfied",
        "Remove app MSTeams for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app MicrosoftTeams for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.tips",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Getstarted for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.todo",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.Todos for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.widgets",
    changes: [
      change(
        "pending",
        "Remove app MicrosoftWindows.Client.WebExperience for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "pending",
        "Remove app Microsoft.WidgetsPlatformRuntime for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.StartExperiencesApp for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.windows-365",
    changes: [
      change(
        "pending",
        "Remove app MicrosoftCorporationII.Windows365 for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.xbox-app",
    changes: [
      change(
        "satisfied",
        "Remove app Microsoft.GamingApp for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "satisfied",
        "Remove app Microsoft.GamingServices for all users",
        "not installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "apps.xbox-components",
    changes: [
      change(
        "pending",
        "Remove app Microsoft.XboxIdentityProvider for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "pending",
        "Remove app Microsoft.Xbox.TCUI for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
      change(
        "pending",
        "Remove app Microsoft.XboxSpeechToTextOverlay for all users",
        "installed",
        "removed",
        "Provisioned copies are only visible as admin"
      ),
    ],
  },
  {
    id: "devices.msi-mode",
    changes: [
      change(
        "pending",
        "MSI mode on for display, network, audio and USB devices whose driver never set it",
        "MSI set on 3 of 4 devices (not on Contoso USB controller)",
        "MSI set on 4 of 4 devices",
        "Left alone, because their driver turns MSI off: Litware HD Audio"
      ),
    ],
  },
  {
    id: "drivers.amd-psp",
    changes: [
      change(
        "pending",
        "Install AMD PSP driver 5.17.0.0 or newer from Windows Update or Microsoft's Update Catalog (stays installed on undo)",
        "5.12.0.0 (Advanced Micro Devices Inc.)",
        "5.17.0.0 or newer",
        "Versions before 5.17.0.0 have CVE-2021-26333."
      ),
    ],
  },
  {
    id: "gamebar.capture-off",
    changes: [
      change(
        "pending",
        "HKCU\\System\\GameConfigStore\\GameDVR_Enabled = 0 (0x0)",
        "1 (0x1)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR\\AppCaptureEnabled = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "gamebar.capture-policy",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\GameDVR\\AllowGameDVR = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "gamebar.controller-button",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\GameBar\\UseNexusForGameBarEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "gamebar.protocol-popups",
    changes: [
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebar\\(Default) = "URL:ms-gamebar"',
        "(absent)",
        '"URL:ms-gamebar"'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebar\\URL Protocol = ""',
        "(absent)",
        '""'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebar\\NoOpenWith = ""',
        "(absent)",
        '""'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebar\\shell\\open\\command\\(Default) = "%SystemRoot%\\System32\\systray.exe"',
        "(absent)",
        '"%SystemRoot%\\System32\\systray.exe"'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebarservices\\(Default) = "URL:ms-gamebarservices"',
        "(absent)",
        '"URL:ms-gamebarservices"'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebarservices\\URL Protocol = ""',
        "(absent)",
        '""'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebarservices\\NoOpenWith = ""',
        "(absent)",
        '""'
      ),
      change(
        "pending",
        'HKLM\\SOFTWARE\\Classes\\ms-gamebarservices\\shell\\open\\command\\(Default) = "%SystemRoot%\\System32\\systray.exe"',
        "(absent)",
        '"%SystemRoot%\\System32\\systray.exe"'
      ),
    ],
  },
  {
    id: "graphics.auto-hdr-off",
    changes: [
      change(
        "pending",
        "DirectX global setting AutoHDREnable=0",
        "(default)",
        "0"
      ),
    ],
  },
  {
    id: "graphics.game-mode",
    changes: [
      change(
        "pending",
        "HKCU\\Software\\Microsoft\\GameBar\\AutoGameModeEnabled = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "graphics.hags-on",
    changes: [
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers\\HwSchMode = 2 (0x2)",
        "(absent)",
        "2 (0x2)"
      ),
    ],
  },
  {
    id: "graphics.highest-refresh-rate",
    changes: [
      change(
        "satisfied",
        "Every monitor at the highest refresh rate it offers at its resolution",
        "Fabrikam FX27G: 240 Hz, Fabrikam FX25: 239.757 Hz",
        "Fabrikam FX27G: 240 Hz, Fabrikam FX25: 239.757 Hz"
      ),
    ],
  },
  {
    id: "graphics.mpo-off",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm\\OverlayTestMode = 5 (0x5)",
        "(absent)",
        "5 (0x5)"
      ),
    ],
  },
  {
    id: "graphics.valorant-priority",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\VALORANT-Win64-Shipping.exe\\PerfOptions\\CpuPriorityClass = 3 (0x3)",
        "(absent)",
        "3 (0x3)"
      ),
    ],
  },
  {
    id: "graphics.windowed-optimizations",
    changes: [
      change(
        "pending",
        "DirectX global setting SwapEffectUpgradeEnable=1",
        "(default)",
        "1"
      ),
    ],
  },
  {
    id: "input.accessibility-hotkeys-off",
    changes: [
      change(
        "pending",
        "HKCU\\Control Panel\\Accessibility\\StickyKeys\\Flags: clear 0x4",
        "510",
        "506"
      ),
      change(
        "pending",
        "HKCU\\Control Panel\\Accessibility\\Keyboard Response\\Flags: clear 0x4",
        "126",
        "122"
      ),
      change(
        "pending",
        "HKCU\\Control Panel\\Accessibility\\ToggleKeys\\Flags: clear 0x4",
        "62",
        "58"
      ),
    ],
  },
  {
    id: "input.keyboard-repeat",
    changes: [
      change(
        "pending",
        'HKCU\\Control Panel\\Keyboard\\KeyboardDelay = "0"',
        '"1"',
        '"0"'
      ),
      change(
        "satisfied",
        'HKCU\\Control Panel\\Keyboard\\KeyboardSpeed = "31"',
        '"31"',
        '"31"'
      ),
    ],
  },
  {
    id: "input.mouse-acceleration-off",
    changes: [
      change(
        "satisfied",
        "Mouse: pointer precision off",
        "precision off, speed 10",
        "precision off, speed 10"
      ),
    ],
  },
  {
    id: "input.pointer-speed-default",
    changes: [
      change(
        "satisfied",
        "Mouse: pointer speed 10",
        "precision off, speed 10",
        "precision off, speed 10"
      ),
    ],
  },
  {
    id: "memory.compression-off",
    changes: [
      change(
        "unknown",
        "Memory compression off",
        null,
        null,
        "Needs admin to read"
      ),
    ],
  },
  {
    id: "memory.sysmain-off",
    changes: [
      change(
        "pending",
        "Service SysMain: start Disabled, stop now",
        "Automatic, running",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "network.eee-off",
    changes: [
      change(
        "satisfied",
        "Network adapter property *EEE = 0",
        "Ethernet: 0",
        "0"
      ),
    ],
  },
  {
    id: "network.interrupt-moderation-off",
    changes: [
      change(
        "pending",
        "Network adapter property *InterruptModeration = 0",
        "Ethernet: 1",
        "0"
      ),
    ],
  },
  {
    id: "network.qos-valorant",
    changes: [
      change(
        "pending",
        'HKLM\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\QoS\\Do not use NLA = "1"',
        "(absent)",
        '"1"'
      ),
      change(
        "pending",
        'QoS policy "Zeroframe VALORANT": VALORANT-Win64-Shipping.exe Udp → DSCP 46',
        "none",
        "VALORANT-Win64-Shipping.exe Udp → DSCP 46"
      ),
    ],
  },
  {
    id: "network.realtek-green-ethernet-off",
    changes: [
      change(
        "pending",
        "Network adapter property EnableGreenEthernet = 0",
        "Ethernet: 1",
        "0"
      ),
      change(
        "pending",
        "Network adapter property PowerSavingMode = 0",
        "Ethernet: 1",
        "0"
      ),
      change(
        "satisfied",
        "Network adapter property AdvancedEEE = 0",
        "Ethernet: 0",
        "0"
      ),
    ],
  },
  {
    id: "nvidia.valorant-low-latency-mode",
    changes: [
      change(
        "pending",
        "NVIDIA VALORANT-Win64-Shipping.exe profile: Maximum pre-rendered frames = 1",
        "Use the 3D application setting (driver default)",
        "1"
      ),
    ],
  },
  {
    id: "nvidia.valorant-max-power",
    changes: [
      change(
        "pending",
        "NVIDIA VALORANT-Win64-Shipping.exe profile: Power management mode = Prefer maximum performance",
        "Optimal power (driver default)",
        "Prefer maximum performance"
      ),
    ],
  },
  {
    id: "nvidia.valorant-vsync-app",
    changes: [
      change(
        "satisfied",
        "NVIDIA VALORANT-Win64-Shipping.exe profile: Vertical Sync = Use the application setting, unless Off or Fast",
        "Use the application setting (driver default)",
        "Use the application setting"
      ),
    ],
  },
  {
    id: "power.device-power-saving",
    changes: [
      change(
        "pending",
        'Clear "Allow the computer to turn off this device" on all devices',
        "17 of 17 devices can power off",
        "0 devices can power off"
      ),
    ],
  },
  {
    id: "power.fast-startup-off",
    changes: [
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power\\HiberbootEnabled = 0 (0x0)",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "power.hibernation-off",
    changes: [change("pending", "Hibernation off", "on", "off")],
  },
  {
    id: "security.memory-integrity",
    changes: [
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\EnableVirtualizationBasedSecurity = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\RequirePlatformSecurityFeatures = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Locked = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Scenarios\\HypervisorEnforcedCodeIntegrity\\Enabled = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Scenarios\\HypervisorEnforcedCodeIntegrity\\Locked = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Scenarios\\HypervisorEnforcedCodeIntegrity\\WasEnabledBy = 2 (0x2)",
        "(absent)",
        "2 (0x2)"
      ),
    ],
  },
  {
    id: "security.unused-virtualization",
    changes: [
      change(
        "satisfied",
        "Windows feature Microsoft-Hyper-V-All: off",
        "Disabled",
        "Disabled"
      ),
      change(
        "pending",
        "Windows feature Containers-DisposableClientVM: off",
        "Enabled",
        "Disabled"
      ),
      change(
        "pending",
        "Windows feature VirtualMachinePlatform: off",
        "Enabled",
        "Disabled"
      ),
      change(
        "satisfied",
        "Windows feature HypervisorPlatform: off",
        "Disabled",
        "Disabled"
      ),
    ],
  },
  {
    id: "services.defender-valorant",
    changes: [
      change(
        "pending",
        "Defender exclusion: the Riot Games folder VALORANT is in",
        "not excluded",
        "C:\\Riot Games"
      ),
    ],
  },
  {
    id: "services.edge-background",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\StartupBoostEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\BackgroundModeEnabled",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "services.maps-broker",
    changes: [
      change(
        "pending",
        "Service MapsBroker: start Disabled, stop now",
        "AutomaticDelayed, stopped",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "services.print-spooler-off",
    changes: [
      change(
        "pending",
        "Service Spooler: start Disabled, stop now",
        "Automatic, running",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "services.retail-demo",
    changes: [
      change(
        "pending",
        "Service RetailDemo: start Disabled, stop now",
        "Manual, stopped",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "services.search-indexing-off",
    changes: [
      change(
        "pending",
        "Service WSearch: start Disabled, stop now",
        "AutomaticDelayed, running",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "shell.alt-tab-windows-only",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\MultiTaskingAltTabFilter",
        "0 (0x0)",
        "3 (0x3)"
      ),
    ],
  },
  {
    id: "shell.animations-off",
    changes: [
      change(
        "pending",
        "HKCU\\Control Panel\\Desktop\\UserPreferencesMask: clear 0xC0E",
        "9E1E078012000000",
        "9012078012000000"
      ),
      registryValue(
        "HKCU\\Control Panel\\Desktop\\WindowMetrics\\MinAnimate",
        '"1"',
        '"0"'
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarAnimations",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Control Panel\\Desktop\\MenuShowDelay",
        '"400"',
        '"200"'
      ),
    ],
  },
  {
    id: "shell.classic-context-menu",
    changes: [
      registryValue(
        "HKCU\\Software\\Classes\\CLSID\\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\\InprocServer32\\(Default)",
        "(absent)",
        '""'
      ),
    ],
  },
  {
    id: "shell.end-task",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings\\TaskbarEndTask = 1 (0x1)",
        "1 (0x1)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "shell.explorer-clean-home",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShowRecent",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShowFrequent",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShowCloudFilesInQuickAccess",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "shell.file-extensions",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\HideFileExt = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "shell.hidden-files",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\Hidden",
        "2 (0x2)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "shell.hide-gallery",
    changes: [
      registryValue(
        "HKCU\\Software\\Classes\\CLSID\\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}\\System.IsPinnedToNameSpaceTree",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "shell.open-this-pc",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\LaunchTo",
        "2 (0x2)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "shell.search-icon",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Search\\SearchboxTaskbarMode",
        "2 (0x2)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "shell.taskbar-left",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarAl",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "shell.taskview-button",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\ShowTaskViewButton",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "shell.transparency-off",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\\EnableTransparency",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.activation-ticket",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows NT\\CurrentVersion\\Software Protection Platform\\NoGenTicket",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.activity-history",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System\\PublishUserActivities = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System\\UploadUserActivities = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System\\EnableActivityFeed = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.advertising-id",
    changes: [
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo\\Enabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Privacy\\TailoredExperiencesWithDiagnosticDataEnabled = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.advertising-id-policy",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\AdvertisingInfo\\DisabledByGroupPolicy = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.app-diagnostics",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\appDiagnostics\\Value",
        '"Allow"',
        '"Deny"'
      ),
    ],
  },
  {
    id: "telemetry.app-launch-tracking",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\Start_TrackProgs",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.appcompat-ceip",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\AppCompat\\AITEnable",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\AppCompat\\DisableInventory",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\SQMClient\\Windows\\CEIPEnable",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.cloud-clipboard",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System\\AllowCrossDeviceClipboard",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.cloud-search",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings\\IsMSACloudSearchEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings\\IsAADCloudSearchEnabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.device-metadata",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Device Metadata\\PreventDeviceMetadataFromNetwork",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.diagnostic-data",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection\\AllowTelemetry = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection\\DoNotShowFeedbackNotifications = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.diagnostic-data-setting",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\DataCollection\\AllowTelemetry = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.diagtrack-firewall",
    changes: [
      change(
        "pending",
        'Firewall rule "Zeroframe: block Connected User Experiences and Telemetry": block DiagTrack outbound',
        "none",
        "block DiagTrack outbound"
      ),
    ],
  },
  {
    id: "telemetry.edge-data",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\PersonalizationReportingEnabled",
        "(absent)",
        "0 (0x0)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Edge\\DiagnosticData",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.error-reporting",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\Disabled",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Windows Error Reporting\\QueueReporting: disabled",
        "enabled",
        "disabled"
      ),
    ],
  },
  {
    id: "telemetry.feedback-prompts",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Siuf\\Rules\\NumberOfSIUFInPeriod",
        "(absent)",
        "0 (0x0)"
      ),
      change(
        "satisfied",
        "Delete HKCU\\Software\\Microsoft\\Siuf\\Rules\\PeriodInNanoSeconds",
        "(absent)",
        "(absent)"
      ),
    ],
  },
  {
    id: "telemetry.find-my-device",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\FindMyDevice\\AllowFindMyDevice = 0 (0x0)",
        "(absent)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.inking-typing",
    changes: [
      registryValue(
        "HKCU\\Software\\Microsoft\\Speech_OneCore\\Settings\\OnlineSpeechPrivacy\\HasAccepted",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Input\\TIPC\\Enabled",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\InputPersonalization\\RestrictImplicitInkCollection",
        "0 (0x0)",
        "1 (0x1)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\InputPersonalization\\RestrictImplicitTextCollection",
        "0 (0x0)",
        "1 (0x1)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\InputPersonalization\\TrainedDataStore\\HarvestContacts",
        "1 (0x1)",
        "0 (0x0)"
      ),
      registryValue(
        "HKCU\\Software\\Microsoft\\Personalization\\Settings\\AcceptedPrivacyPolicy",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "telemetry.language-list",
    changes: [
      registryValue(
        "HKCU\\Control Panel\\International\\User Profile\\HttpAcceptLanguageOptOut",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.location",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\LocationAndSensors\\DisableLocation = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
      change(
        "satisfied",
        "Service lfsvc: start Disabled, stop now",
        "Disabled, stopped",
        "Disabled, stopped"
      ),
    ],
  },
  {
    id: "telemetry.privacy-prompts",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\OOBE\\DisablePrivacyExperience",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "telemetry.services",
    changes: [
      change(
        "satisfied",
        "Service DiagTrack: start Disabled, stop now",
        "Disabled, stopped",
        "Disabled, stopped"
      ),
      change(
        "pending",
        "Service dmwappushservice: start Disabled, stop now",
        "Manual, stopped",
        "Disabled, stopped"
      ),
      change(
        "satisfied",
        "Service WerSvc: start Manual",
        "Manual, stopped",
        "Manual"
      ),
    ],
  },
  {
    id: "telemetry.tasks",
    changes: [
      change(
        "notApplicable",
        "Task \\Microsoft\\Windows\\Application Experience\\Microsoft Compatibility Appraiser: disabled",
        null,
        null,
        "Task not found"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Application Experience\\Microsoft Compatibility Appraiser Exp: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "notApplicable",
        "Task \\Microsoft\\Windows\\Application Experience\\ProgramDataUpdater: disabled",
        null,
        null,
        "Task not found"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Application Experience\\StartupAppTask: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Application Experience\\MareBackup: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Application Experience\\PcaPatchDbTask: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Customer Experience Improvement Program\\Consolidator: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Customer Experience Improvement Program\\UsbCeip: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "notApplicable",
        "Task \\Microsoft\\Windows\\Customer Experience Improvement Program\\KernelCeipTask: disabled",
        null,
        null,
        "Task not found"
      ),
      change(
        "satisfied",
        "Task \\Microsoft\\Windows\\DiskDiagnostic\\Microsoft-Windows-DiskDiagnosticDataCollector: disabled",
        "disabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Autochk\\Proxy: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Maps\\MapsToastTask: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "satisfied",
        "Task \\Microsoft\\Windows\\Maps\\MapsUpdateTask: disabled",
        "disabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Feedback\\Siuf\\DmClient: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Feedback\\Siuf\\DmClientOnScenarioDownload: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\PI\\Sqm-Tasks: disabled",
        "enabled",
        "disabled"
      ),
      change(
        "pending",
        "Task \\Microsoft\\Windows\\Power Efficiency Diagnostics\\AnalyzeSystem: disabled",
        "enabled",
        "disabled"
      ),
    ],
  },
  {
    id: "update.active-hours",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\SetActiveHours",
        "(absent)",
        "1 (0x1)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\ActiveHoursStart",
        "(absent)",
        "10 (0xA)"
      ),
      registryValue(
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\ActiveHoursEnd",
        "(absent)",
        "4 (0x4)"
      ),
    ],
  },
  {
    id: "update.no-auto-restart",
    changes: [
      change(
        "pending",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU\\NoAutoRebootWithLoggedOnUsers = 1 (0x1)",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "update.no-auto-sign-in",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System\\DisableAutomaticRestartSignOn",
        "(absent)",
        "1 (0x1)"
      ),
    ],
  },
  {
    id: "update.no-peer-sharing",
    changes: [
      change(
        "satisfied",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization\\DODownloadMode = 0 (0x0)",
        "0 (0x0)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "update.no-peer-sharing-setting",
    changes: [
      change(
        "unknown",
        "HKU\\S-1-5-20\\Software\\Microsoft\\Windows\\CurrentVersion\\DeliveryOptimization\\Settings\\DownloadMode = 0 (0x0)",
        null,
        null,
        "Needs admin to read"
      ),
    ],
  },
  {
    id: "update.not-early",
    changes: [
      registryValue(
        "HKLM\\SOFTWARE\\Microsoft\\WindowsUpdate\\UX\\Settings\\IsContinuousInnovationOptedIn",
        "1 (0x1)",
        "0 (0x0)"
      ),
    ],
  },
  {
    id: "valorant.fullscreen",
    changes: [
      change(
        "satisfied",
        "FullscreenMode=0 in Config\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0"
      ),
      change(
        "satisfied",
        "LastConfirmedFullscreenMode=0 in Config\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0"
      ),
      change(
        "satisfied",
        "PreferredFullscreenMode=0 in Config\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0"
      ),
      change(
        "satisfied",
        "FullscreenMode=0 in *\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0",
        "2 files"
      ),
      change(
        "satisfied",
        "LastConfirmedFullscreenMode=0 in *\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0",
        "2 files"
      ),
      change(
        "satisfied",
        "PreferredFullscreenMode=0 in *\\WindowsClient\\GameUserSettings.ini",
        "0",
        "0",
        "2 files"
      ),
    ],
  },
  {
    id: "valorant.vsync-off",
    changes: [
      change(
        "satisfied",
        "bUseVSync=False in Config\\WindowsClient\\GameUserSettings.ini",
        "False",
        "False"
      ),
      change(
        "satisfied",
        "bUseVSync=False in *\\WindowsClient\\GameUserSettings.ini",
        "False",
        "False",
        "2 files"
      ),
    ],
  },
]

/** Refuse catalog drift before the mock can present an incomplete or misleading preview. */
export function buildTweakFixtures(
  previews: readonly TweakPreview[]
): TweakDetails[] {
  const byId = new Map<string, TweakPreview>()
  for (const preview of previews) {
    if (byId.has(preview.id))
      throw new Error(`Duplicate authored catalog preview: ${preview.id}`)
    byId.set(preview.id, preview)
  }
  const catalogIds = new Set(catalogTweaks.map((tweak) => tweak.id))
  const missing = catalogTweaks
    .filter((tweak) => !byId.has(tweak.id))
    .map((tweak) => tweak.id)
  const extra = [...byId.keys()].filter((id) => !catalogIds.has(id))
  if (missing.length > 0 || extra.length > 0)
    throw new Error(
      `Catalog preview coverage mismatch; missing: [${missing.join(", ")}]; extra: [${extra.join(", ")}]`
    )

  return catalogTweaks.map((metadata) => {
    const preview = byId.get(metadata.id)
    if (!preview)
      throw new Error(`Missing authored catalog preview: ${metadata.id}`)
    const state = deriveState(preview.changes)
    return {
      ...metadata,
      ...state,
      stateReason: preview.stateReason ?? state.stateReason,
      changes: preview.changes,
    }
  })
}
