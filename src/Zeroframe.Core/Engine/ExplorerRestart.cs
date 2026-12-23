using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

/// <param name="Restarted">Explorer is back and shows the changes.</param>
/// <param name="Message">What the user sees: that Explorer restarted, or what to do to see the changes.</param>
public sealed record ExplorerRestartResult(bool Restarted, string Message);

/// <summary>
/// Settings Explorer reads only when it starts, and restarting it after a run that changed them. Zeroframe ends the user's
/// Explorer and Windows starts it again, as Win11Debloat does after its changes (Invoke-RestartExplorer.ps1 at d2cb97a,
/// L28-L30). It never starts explorer.exe itself, as winutil does (Invoke-WinUtilExplorerUpdate.ps1 at a94bf5d, L37-L38):
/// started by an elevated program, the desktop would run as administrator.
/// </summary>
public static class ExplorerRestart
{
    private const string Advanced = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    private const string ExplorerPolicies = @"Software\Policies\Microsoft\Windows\Explorer";
    // The key whose empty InprocServer32 brings back the classic context menu (shell.classic-context-menu).
    private const string ClassicMenu = @"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}";
    // The key whose System.IsPinnedToNameSpaceTree unpins Gallery from Explorer's navigation pane (shell.hide-gallery).
    private const string Gallery = @"Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}";
    private const string Winlogon = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";

    // winutil restarts Explorer after changing each of these (config/tweaks.json at a94bf5d: HideFileExt L1400-L1426,
    // Hidden L1428-L1455, TaskbarAl L1819-L1845, HideRecommendedSection L1757-L1799, the classic context menu
    // L1139-L1154). It changes others in the same keys without a restart, so the rule names values, not keys.
    private static readonly HashSet<string> AdvancedAtStart = new(StringComparer.OrdinalIgnoreCase) { "HideFileExt", "Hidden", "TaskbarAl" };

    private const string SignOut = "Sign out and back in to see the Explorer changes.";

    /// <summary>
    /// The change is to a value Explorer reads only when it starts. Not one in the Default user's profile: an account
    /// created later starts its own Explorer.
    /// </summary>
    public static bool ReadAtStart(Operation op) => op switch
    {
        RegistryOp { Hive: RegHive.HKCU } r when Same(r.Path, Advanced) => AdvancedAtStart.Contains(r.Name),
        RegistryOp { Hive: RegHive.HKCU or RegHive.HKLM } r when Same(r.Path, ExplorerPolicies) => Same(r.Name, "HideRecommendedSection"),
        RegistryOp { Hive: RegHive.HKCU } r => Under(r.Path, ClassicMenu) || Under(r.Path, Gallery),
        _ => false,
    };

    /// <summary>A run that made these changes ends with Explorer restarted, unless Windows needs a restart, which shows them too.</summary>
    public static bool Needed(IEnumerable<Operation> changes, bool rebootNeeded) => !rebootNeeded && changes.Any(ReadAtStart);

    /// <summary>Restarts the signed-in user's Explorer so it reads its settings again. Never throws: the run's changes are made either way.</summary>
    public static ExplorerRestartResult Run(PlatformContext platform)
    {
        try
        {
            // Windows starts the shell again only with AutoRestartShell on: 1, the default (Microsoft's registry
            // reference). Off, the user would be left without a desktop until they sign in again.
            if (platform.Registry.Get(RegHive.HKLM, Winlogon, "AutoRestartShell") is { } value && !(value.Kind == RegKind.Dword && value.ToNative() is 1u))
                return new(false, SignOut);
            return platform.Shell.RestartExplorer() switch
            {
                ShellRestart.Restarted => new(true, "Explorer restarted to show the changes."),
                ShellRestart.NotBack => new(false, "Explorer didn't start again. Sign out with Ctrl+Alt+Delete, then sign back in."),
                _ => new(false, SignOut),
            };
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return new(false, $"Explorer wasn't restarted: {e.Message.TrimEnd('.')}. {SignOut}");
        }
    }

    private static bool Same(string a, string b) => string.Equals(a, b, StringComparison.OrdinalIgnoreCase);

    private static bool Under(string path, string key) =>
        Same(path, key) || path.StartsWith(key + @"\", StringComparison.OrdinalIgnoreCase);
}
