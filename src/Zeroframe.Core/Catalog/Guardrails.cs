using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Catalog;

/// <param name="Packages">Package family names; empty for software that isn't an app package (WebView2).</param>
public sealed record KeptApp(string Title, IReadOnlyList<string> Packages, string Reason);

/// <summary>
/// Changes Zeroframe never makes, whatever the catalog or a profile file says. They break
/// Windows Update, Defender, the Xbox app or VALORANT's anti-cheat (Vanguard), turn off CPU
/// security mitigations, or take Microsoft Edge off the PC. The catalog validator and the engine both check every operation.
/// The guards for games come first, as game policy.
/// </summary>
public static class Guardrails
{
    // Game policy: what keeps a game's anti-cheat working, and the one Defender exclusion Zeroframe makes for a game.
    // VALORANT's Vanguard is the only anti-cheat Zeroframe knows. These guards stay here in core, never in a game module
    // (Games/<Game>/): a module adds a game's support, and only a reviewed core change widens or drops a guard.

    /// <summary>Vanguard's services, VALORANT's anti-cheat: Zeroframe never stops, disables, edits or firewalls them.</summary>
    private static readonly string[] AntiCheatServices = ["vgc", "vgk"];

    /// <summary>The only folder name Zeroframe excludes from Defender's scans.</summary>
    internal const string RiotGamesFolder = "Riot Games";

    // Wildcards and environment variables, which Defender expands, a contextual exclusion's "\:{", and what no path holds.
    private static readonly char[] NotInExclusions = ['*', '?', '%', ':', '/', '"', '<', '>', '|'];

    /// <summary>
    /// Why Zeroframe won't exclude <paramref name="folder"/> from Microsoft Defender Antivirus scans, or null when it may:
    /// only a folder named "Riot Games" on a drive that holds the game's detected <paramref name="install"/>, never a drive
    /// root or a network path, and nothing Defender reads as a wildcard, an environment variable or a contextual exclusion.
    /// The operation can't name a process, an extension or real-time protection at all.
    /// </summary>
    public static string? DefenderExclusionProblem(string folder, string install)
    {
        var parts = folder.Split('\\');
        return folder.Length < 4 || !char.IsAsciiLetter(folder[0]) || folder[1] != ':' || folder[2] != '\\'
                || folder.IndexOfAny(NotInExclusions, 2) >= 0 || folder.Any(char.IsControl)
                || parts.Skip(1).Any(p => p.Trim().Length == 0 || p is "." or "..")
                ? $"{folder} isn't a plain folder on a drive."
            : !parts[^1].Equals(RiotGamesFolder, StringComparison.OrdinalIgnoreCase) ? $"{folder} isn't a {RiotGamesFolder} folder."
            : !install.Equals(folder, StringComparison.OrdinalIgnoreCase) && !install.StartsWith(folder + @"\", StringComparison.OrdinalIgnoreCase)
                ? $"The game isn't installed in {folder}."
            : null;
    }

    // Windows, security and the apps Zeroframe keeps.

    private static readonly HashSet<string> GuardedServices = new(
    [
        .. AntiCheatServices,
        "wuauserv", "UsoSvc", "WaaSMedicSvc", "BITS",         // Windows Update
        "WinDefend", "SecurityHealthService", "wscsvc", "mpssvc", "BFE",
        "CryptSvc", "TrustedInstaller", "AppXSvc", "ClipSVC", "StateRepository",
        "RpcSs", "DcomLaunch", "EventLog", "Winmgmt", "Schedule", "gpsvc", "Power",
        "edgeupdate", "edgeupdatem",                          // also updates the WebView2 runtime
    ], StringComparer.OrdinalIgnoreCase);

    /// <summary>
    /// The only services a game session stops, and starts again after: Tailscale's VPN and Parsec's host service, which
    /// the user doesn't need while playing. Their start type is never changed.
    /// </summary>
    private static readonly HashSet<string> SessionServices = new(StringComparer.OrdinalIgnoreCase) { "Tailscale", "Parsec" };

    private static readonly string[] GuardedTaskFolders =
    [
        @"\Microsoft\Windows\WindowsUpdate\",
        @"\Microsoft\Windows\UpdateOrchestrator\",
        @"\Microsoft\Windows\WaaSMedic\",
        @"\Microsoft\Windows\Windows Defender\",
        @"\Microsoft\Windows\TPM\",
    ];

    // Store stays: it is the way back for every removed app. WebView2 hosts Zeroframe's own UI.
    private static readonly string[] GuardedAppPrefixes =
    [
        "Microsoft.WindowsStore", "Microsoft.StorePurchaseApp", "Microsoft.XboxGameCallableUI",
        "Microsoft.Win32WebViewHost", "Microsoft.DesktopAppInstaller", "Microsoft.Winget.Source",
        // Microsoft Edge: every channel's package (Stable, Beta, Dev, Canary) and its own components. Widgets and web apps
        // that depend on it stop working without it (Edge Update policies, Uninstall).
        // https://learn.microsoft.com/deployedge/microsoft-edge-update-policies
        "Microsoft.MicrosoftEdge",
        "Microsoft.WindowsTerminal", "Microsoft.SecHealthUI", "Microsoft.GetHelp",
        "Microsoft.VCLibs", "Microsoft.UI.Xaml", "Microsoft.NET.Native",
        // The Windows App SDK runtime: its Framework, Singleton and Main packages (the 1.0 Main is
        // MicrosoftCorporationII.WindowsAppRuntime.Main.1.0), and the DDLM ones unpackaged apps start it through.
        // https://learn.microsoft.com/windows/apps/windows-app-sdk/check-windows-app-sdk-versions
        // https://learn.microsoft.com/windows/apps/windows-app-sdk/deployment-architecture
        "Microsoft.WindowsAppRuntime", "MicrosoftCorporationII.WinAppRuntime", "MicrosoftCorporationII.WindowsAppRuntime",
        "Microsoft.WinAppRuntime.DDLM",
        "MicrosoftWindows.Client.AIX", "MicrosoftWindows.Client.CoreAI", "Microsoft.AAD.BrokerPlugin",
        "Microsoft.AccountsControl", "Microsoft.Windows.ShellExperienceHost", "Microsoft.Windows.StartMenuExperienceHost",
        "MicrosoftWindows.Client.Core", "MicrosoftWindows.Client.CBS", "Microsoft.Windows.SecHealthUI",
        // Local Experience Packs: Windows' display languages as app packages (Store-signed, so nothing else locks them).
        // https://learn.microsoft.com/windows-hardware/manufacture/desktop/languages-overview
        LanguagePacks,
    ];

    private const string LanguagePacks = "Microsoft.LanguageExperiencePack";

    /// <summary>The kept apps people look for on an apps screen, with why each stays; the guard above covers more.</summary>
    public static IReadOnlyList<KeptApp> KeptApps { get; } =
    [
        new("Microsoft Store", ["Microsoft.WindowsStore"], "Removed apps come back through it"),
        new("WebView2 Runtime", [], "Zeroframe's window runs on it"),
        new("Microsoft Edge", ["Microsoft.MicrosoftEdge"], "Widgets and web apps need it"),
        new("App Installer", ["Microsoft.DesktopAppInstaller"], "Provides winget"),
        new("Windows Security", ["Microsoft.SecHealthUI"], "Security settings live here"),
    ];

    /// <summary>Why the keep list keeps a package, or null when it doesn't: a kept app's reason when it is one.</summary>
    public static string? KeepReason(string package) =>
        !GuardedAppPrefixes.Any(p => package.StartsWith(p, StringComparison.OrdinalIgnoreCase)) ? null
        : KeptAppFor(package)?.Reason
        ?? (package.StartsWith(LanguagePacks, StringComparison.OrdinalIgnoreCase) ? "Windows' display language" : "On Zeroframe's keep list");

    /// <summary>The kept app a package belongs to, or null.</summary>
    public static KeptApp? KeptAppFor(string package) =>
        KeptApps.FirstOrDefault(k => k.Packages.Any(p => package.StartsWith(p, StringComparison.OrdinalIgnoreCase)));

    /// <summary>(path, value name or "*" for any value) pairs that only ever get deleted, never written.</summary>
    private static readonly (string Path, string Name)[] DeleteOnlyValues =
    [
        (@"SYSTEM\CurrentControlSet\Control\Session Manager\kernel", "MitigationOptions"),
        (@"SYSTEM\CurrentControlSet\Control\Session Manager\kernel", "MitigationAuditOptions"),
        (@"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", "FeatureSettingsOverride"),
        (@"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", "FeatureSettingsOverrideMask"),
        (@"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "NoAutoUpdate"),
        (@"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "DisableWindowsUpdateAccess"),
        (@"SYSTEM\CurrentControlSet\Control\CI\Policy", "*"),
        (@"SYSTEM\CurrentControlSet\Control\SecureBoot", "*"),
        (@"SYSTEM\CurrentControlSet\Services\TPM", "*"),
    ];

    /// <summary>The Deprovisioned markers key that keeps removed apps from coming back at a feature update.</summary>
    internal const string AppxDeprovisionedRoot = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";

    /// <summary>
    /// Edge Update's policies, at the one path Microsoft documents: HKLM\SOFTWARE\Policies is shared between 32- and 64-bit
    /// programs, so the 32-bit Edge Update reads it too.
    /// https://learn.microsoft.com/deployedge/microsoft-edge-update-policies
    /// https://learn.microsoft.com/windows/win32/winprog64/shared-registry-keys
    /// </summary>
    private const string EdgeUpdatePolicies = @"SOFTWARE\Policies\Microsoft\EdgeUpdate";

    /// <summary>Edge Update's uninstall policy for each channel: 1 uninstalls Edge, 2 deletes its data too, 3 blocks the uninstall.</summary>
    private static readonly string[] EdgeUninstallPolicies =
    [
        "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}", // Stable
        "Uninstall{2CD8A007-E189-409D-A2C8-9AF4EF3C72AA}", // Beta
        "Uninstall{65C35B14-6C1D-4122-AC46-7148CC9D6497}", // Canary
        "Uninstall{0D50BFEC-CD6A-4F9A-964C-C7416E3ACB10}", // Dev
    ];

    /// <summary>Returns why the operation is forbidden, or null when it is allowed.</summary>
    public static string? Check(Operation op) => op switch
    {
        ServiceOp s when GuardedServices.Contains(s.Name) =>
            $"Service {s.Name} is required by Windows Update, security, Xbox or Vanguard.",
        ServiceStopOp s when GuardedServices.Contains(s.Name) =>
            $"Service {s.Name} is required by Windows Update, security, Xbox or Vanguard.",
        ServiceStopOp s when !SessionServices.Contains(s.Name) =>
            $"Service {s.Name}: a game session stops only {string.Join(" and ", SessionServices.Order(StringComparer.Ordinal))}.",
        PnpDeviceOp d => SessionDeviceProblem(d),
        ScheduledTaskOp t when !t.Enabled && GuardedTaskFolders.Any(f => t.Path.StartsWith(f, StringComparison.OrdinalIgnoreCase)) =>
            $"Task {t.Path} belongs to Windows Update or security.",
        AppxRemoveOp a when GuardedAppPrefixes.Any(p => a.Name.StartsWith(p, StringComparison.OrdinalIgnoreCase)) =>
            $"App {a.Name} is on the keep list.",
        RegistryOp r => CheckRegistry(r.Hive, r.Path, r.Name, r.Delete),
        RegistryFlagsOp f => CheckRegistry(f.Hive, f.Path, f.Name, delete: false),
        IniOp i when !IsUserIniFile(i.Path) =>
            $"{i.Path}: Zeroframe only edits .ini files in the user's app data.",
        NvidiaSettingOp n => NvidiaSettings.Problem(n),
        FirewallRuleOp f => FirewallRuleProblem(f),
        PowerSettingOp p => PowerSettingProblem(p),
        DefenderExclusionOp d when !Enum.IsDefined(d.Game) => $"Defender exclusion: {d.Game} isn't a game Zeroframe knows.",
        DriverUpdateOp d => DriverUpdates.Problem(d),
        _ => null,
    };

    /// <summary>
    /// Why undoing a journaled operation is forbidden, or null when it is allowed: <see cref="Check"/>, except that an app's
    /// removal may always be undone. Its undo only registers the app again from the files it left and deletes the marker it
    /// made, so it puts back a package the keep list gained since, such as Microsoft Edge, which earlier versions removed.
    /// The keep list would protect nothing there: a tampered journal could name any other package. Every other kind is
    /// checked as apply checks it, so undo never writes Edge Update's uninstall policy back.
    /// </summary>
    public static string? CheckUndo(Operation op) => op is AppxRemoveOp ? null : Check(op);

    /// <summary>The Display setup class (Learn: System-defined device setup classes available to vendors).</summary>
    internal static readonly Guid DisplayClass = new("4d36e968-e325-11ce-bfc1-08002be10318");

    /// <summary>
    /// The only devices a game session turns off: Parsec's virtual display, by the hardware ID its driver lists, in the
    /// Display class.
    /// </summary>
    private static readonly (string HardwareId, Guid ClassGuid)[] SessionDevices = [(@"Root\Parsec\VDA", DisplayClass)];

    /// <summary>
    /// Classes no device of which is ever turned off, should the list above grow: the TPM's (SecurityDevices), system
    /// devices (buses, bridges, ACPI), firmware, processors and storage controllers and disks.
    /// </summary>
    private static readonly Guid[] NeverOffClasses =
    [
        DriverUpdates.SecurityDevices,
        new("4d36e97d-e325-11ce-bfc1-08002be10318"), // System
        new("f2e7dd72-6468-4e36-b6f1-6488f42c1b52"), // Firmware
        new("50127dc3-0f36-415e-a6cc-4cb3be910b65"), // Processor
        new("4d36e97b-e325-11ce-bfc1-08002be10318"), // SCSIAdapter (SCSI, RAID and NVMe controllers)
        new("4d36e96a-e325-11ce-bfc1-08002be10318"), // HDC
        new("4d36e967-e325-11ce-bfc1-08002be10318"), // DiskDrive
    ];

    private static string? SessionDeviceProblem(PnpDeviceOp d) =>
        NeverOffClasses.Contains(d.ClassGuid) ? $"Device class {d.ClassGuid:B} holds security, system, firmware or storage devices, which Zeroframe never turns off."
        : !SessionDevices.Any(s => s.HardwareId.Equals(d.HardwareId, StringComparison.OrdinalIgnoreCase) && s.ClassGuid == d.ClassGuid)
            ? $"Device {d.HardwareId}: a game session turns off only Parsec's virtual display."
        : null;

    /// <summary>
    /// Why Zeroframe never switches a PCI device to message-signaled interrupts, or null when it may. Only display, network,
    /// audio and USB controllers can be switched: a storage controller whose driver mishandles MSI stops Windows from
    /// booting, and bridges, the IOMMU and the platform security processor (which holds the fTPM) are never touched.
    /// </summary>
    /// <param name="classCode">PCI base class and subclass, e.g. 0x0403.</param>
    public static string? MsiProblem(ushort? classCode) => classCode switch
    {
        null => "It doesn't report its PCI class.",
        >= 0x0200 and <= 0x03FF or 0x0401 or 0x0403 or 0x0C03 => null,
        >= 0x0100 and <= 0x01FF => "A storage controller: if its driver can't handle MSI, Windows can't boot.",
        _ => $"PCI class {classCode.Value:X4} isn't a display, network, audio or USB controller.",
    };

    /// <summary>
    /// Why Zeroframe won't switch a display to <paramref name="hz"/>, or null when it may. Only the rate ever changes
    /// (<see cref="IDisplays.SetRefreshRate"/> keeps the resolution, colour depth, scan type and orientation), and only to
    /// one the driver lists for the display's current mode.
    /// </summary>
    public static string? RefreshRateProblem(ActiveDisplay display, uint hz) =>
        hz <= 1 ? "0 and 1 Hz stand for the hardware's default rate, not a rate to set."
        : display.Virtual ? $"{display.Name} is a virtual display."
        : !display.Rates.Contains(hz) ? $"{display.Name} doesn't offer {hz} Hz at {display.Width}x{display.Height}."
        : null;

    /// <summary>
    /// Why Zeroframe won't add a firewall rule, or null when it may. Only its own rules, named "Zeroframe-" and letters,
    /// digits and dashes: the firewall cmdlets read * and ? in a name as wildcards, which would reach other rules. Never one
    /// for every service ("Any") or for a service Windows Update, security or Vanguard needs.
    /// </summary>
    private static string? FirewallRuleProblem(FirewallRuleOp f) =>
        !f.Name.StartsWith("Zeroframe-", StringComparison.Ordinal) || !f.Name.All(c => char.IsAsciiLetterOrDigit(c) || c == '-')
            ? $"Firewall rule {f.Name}: Zeroframe only adds and removes its own rules, named Zeroframe-…"
        : f.Service.Length == 0 || f.Service.Equals("Any", StringComparison.OrdinalIgnoreCase)
            || !f.Service.All(c => char.IsAsciiLetterOrDigit(c) || c is '_' or '-' or '.')
            ? $"Firewall rule {f.Name}: \"{f.Service}\" isn't the name of one service."
        : GuardedServices.Contains(f.Service) ? $"Service {f.Service} is required by Windows Update, security, Xbox or Vanguard."
        : null;

    /// <summary>
    /// Why Zeroframe won't write a power setting, or null when it may. CPU idle states stay on and Windows picks them (idle
    /// cores give the busy ones boost headroom), and nothing turns boost off or caps the processor's state or frequency, in
    /// any plan, on AC or DC, for any efficiency class. Matched by setting GUID, whatever subgroup the operation names. Undo checks the journaled
    /// operation, not its snapshot, so undoing a fix still puts back what another tool had set.
    /// </summary>
    private static string? PowerSettingProblem(PowerSettingOp p)
    {
        uint[] values = [.. new[] { p.Ac, p.Dc }.OfType<uint>()];
        return p.Setting == PowerSettings.IdleDisable && values.Any(v => v != 0)
                ? $"{p.Label}: Zeroframe keeps CPU idle states on; idle cores let the busy ones boost."
            : PowerSettings.IdleTuning.Contains(p.Setting) ? $"{p.Label}: Zeroframe leaves how Windows picks CPU idle states alone."
            : p.Setting == PowerSettings.BoostMode && values.Any(v => v == 0) ? $"{p.Label}: Zeroframe never turns processor boost off."
            : PowerSettings.MaxStates.Contains(p.Setting) && values.Any(v => v < 100) ? $"{p.Label}: Zeroframe never caps the processor state."
            : PowerSettings.MaxFrequencies.Contains(p.Setting) && values.Any(v => v != 0) ? $"{p.Label}: Zeroframe never caps the processor frequency."
            : null;
    }

    private static bool IsUserIniFile(string path) =>
        (path.StartsWith(@"%LOCALAPPDATA%\", StringComparison.OrdinalIgnoreCase) || path.StartsWith(@"%APPDATA%\", StringComparison.OrdinalIgnoreCase))
        && path.EndsWith(".ini", StringComparison.OrdinalIgnoreCase)
        && path.Count(c => c == '%') == 2
        && !path.Contains('/')
        && !path.Split('\\').Any(part => part is "." or "..");

    private static string? CheckRegistry(RegHive hive, string keyPath, string valueName, bool delete)
    {
        // WindowsRegistry opens keys through .NET's RegistryKey, which reads a doubled backslash as one and drops a trailing
        // one: a path spelled so, or with a leading one, would get past the comparisons below to the key they guard. So
        // every key is named in the one spelling they compare against, as the catalog's validator requires of registry ops.
        if (keyPath.StartsWith('\\') || keyPath.EndsWith('\\') || keyPath.Contains(@"\\", StringComparison.Ordinal))
            return $@"Registry path ""{keyPath}"" has a leading, trailing or doubled backslash.";
        if (hive == RegHive.HKLM)
        {
            var serviceName = ServiceNameFromPath(keyPath);
            if (serviceName is not null && GuardedServices.Contains(serviceName))
                return $"Registry key of protected service {serviceName}.";
        }
        // Set, or cleared so that undo writes an administrator's 1 or 2 back, it uninstalls Edge. In any hive, write or delete.
        if (keyPath.Equals(EdgeUpdatePolicies, StringComparison.OrdinalIgnoreCase)
            && EdgeUninstallPolicies.Contains(valueName, StringComparer.OrdinalIgnoreCase))
            return "Microsoft Edge stays installed: Zeroframe never sets or clears Edge Update's uninstall policy.";
        // A marker keeps a removed app, Edge's package among them, from coming back at a feature update. Only an app's
        // removal makes one (AppxRemoveHandler, through IRegistry, which this doesn't see), and only its undo deletes it.
        if (keyPath.Equals(AppxDeprovisionedRoot, StringComparison.OrdinalIgnoreCase)
            || keyPath.StartsWith(AppxDeprovisionedRoot + @"\", StringComparison.OrdinalIgnoreCase))
            return $"{keyPath}: only removing an app makes the marker that keeps it from coming back, and only undoing that clears it.";
        if (delete)
            return null;
        foreach (var (path, name) in DeleteOnlyValues)
        {
            if (keyPath.Equals(path, StringComparison.OrdinalIgnoreCase) &&
                (name == "*" || valueName.Equals(name, StringComparison.OrdinalIgnoreCase)))
                return $@"{path}\{valueName} lowers security or blocks updates; Zeroframe only removes it.";
        }
        return null;
    }

    private static string? ServiceNameFromPath(string path)
    {
        const string prefix = @"SYSTEM\CurrentControlSet\Services\";
        if (!path.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            return null;
        var rest = path[prefix.Length..];
        var end = rest.IndexOf('\\');
        return end < 0 ? rest : rest[..end];
    }
}
