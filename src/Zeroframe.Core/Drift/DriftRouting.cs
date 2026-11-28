using Zeroframe.Core.Model;

namespace Zeroframe.Core.Drift;

/// <summary>What DriftGuard does with a change of an operation's kind that it finds changed back.</summary>
public enum DriftRoute
{
    /// <summary>A machine setting with a documented, plain handler (policies, services, tasks, power): made again.</summary>
    Reapply,
    /// <summary>
    /// A policy value in the user's own profile, which the user can only read: made again in that profile (the service writes
    /// it through <c>HKEY_USERS\&lt;sid&gt;</c>), then the user's tray tells Windows the policy changed.
    /// </summary>
    ReapplyUserPolicy,
    /// <summary>
    /// The user's own preference (a value in their profile, the mouse, a game's .ini, the refresh rate), which they change in
    /// Settings on purpose: only reported, and only by the app, which runs as the user; the service doesn't read them.
    /// </summary>
    UserPreference,
    /// <summary>
    /// Only reported: removing apps, installs, kinds that run PowerShell or a vendor's API, and per-device or per-driver
    /// settings. The app's Fix makes them again where the user can see it.
    /// </summary>
    Report,
    /// <summary>Not read at all: the Default user's profile, which only Zeroframe loads, and only for a change the user makes.</summary>
    NotChecked,
}

/// <summary>
/// The route of every operation kind (design §3.2). A new kind gets one here; a test requires one for each
/// <see cref="System.Text.Json.Serialization.JsonDerivedTypeAttribute"/> of <see cref="Operation"/>.
/// </summary>
public static class DriftRouting
{
    // Where Windows reads the user's policies: Group Policy's two per-user trees, which a standard user can only read.
    private static readonly string[] UserPolicyRoots = [@"Software\Policies", @"Software\Microsoft\Windows\CurrentVersion\Policies"];

    public static DriftRoute Route(Operation op) => op switch
    {
        // An install is never made again by itself (ApplyOptions.AllowInstalls), whatever its kind.
        IInstallOperation => DriftRoute.Report,
        RegistryOp r => Registry(r.Hive, r.Path),
        RegistryFlagsOp f => Registry(f.Hive, f.Path),
        ServiceOp or ScheduledTaskOp or SettingsPageVisibilityOp or PowerPlanOp or PowerSettingOp => DriftRoute.Reapply,
        PointerOp or IniOp or DisplayRefreshOp or DirectXGlobalSettingOp => DriftRoute.UserPreference,
        // PowerShell or a vendor's API, unproven under the service's account (critique M9), or a choice of the user's too:
        // the active plan is also what the user picks in Settings.
        AppxRemoveOp or OptionalFeatureOp or OneDriveUninstallOp or DefenderExclusionOp or MemoryAgentOp or NvidiaSettingOp
            or NetAdapterPropertyOp or FirewallRuleOp or QosPolicyOp or HibernationOp or PowerActiveOp => DriftRoute.Report,
        // Per device and its driver: a driver update brings its own settings, which the app shows.
        DevicePowerOp or MsiModeOp => DriftRoute.Report,
        // A game session's or the pause test's kinds, which are never in the user's batches; if one were, it is only shown.
        ServiceStopOp or PnpDeviceOp or UpdatePauseOp => DriftRoute.Report,
        _ => throw new ArgumentOutOfRangeException(nameof(op), $"No DriftGuard route for {op.GetType().Name}."),
    };

    private static DriftRoute Registry(RegHive hive, string path) => hive switch
    {
        RegHive.HKLM => DriftRoute.Reapply,
        RegHive.HKCU => IsUserPolicy(path) ? DriftRoute.ReapplyUserPolicy : DriftRoute.UserPreference,
        RegHive.DefaultUser => DriftRoute.NotChecked,
        // Another account's profile by SID (Network Service's for Delivery Optimization): only shown, as the design lists HKLM.
        _ => DriftRoute.Report,
    };

    /// <summary>The path is in one of the user's policy trees, or is one.</summary>
    internal static bool IsUserPolicy(string path) => UserPolicyRoots.Any(root =>
        path.Equals(root, StringComparison.OrdinalIgnoreCase)
        || (path.StartsWith(root, StringComparison.OrdinalIgnoreCase) && path.Length > root.Length && path[root.Length] == '\\'));
}
