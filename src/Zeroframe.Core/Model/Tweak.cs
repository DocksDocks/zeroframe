using System.Collections.Frozen;
using System.Reflection;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Zeroframe.Core.Model;

/// <summary>Id prefixes reserved for tweaks generated outside the core catalog (scanner fixes and game session actions).</summary>
public static class TweakPrefixes
{
    public const string Scan = "scan.";
    public const string Session = "session.";
}

public enum Evidence { Measured, Recommended, Situational, Harmful }

public enum Tier { Safe, Moderate, Expert }

public enum VanguardStatus { Safe, Required, Risk, Unknown }

public enum TweakScope { Machine, User, Session }

public sealed record Source(string Label, string Url);

public sealed record Tweak
{
    public required string Id { get; init; }
    public required string Category { get; init; }
    public required string Title { get; init; }
    public required string Description { get; init; }
    public required Evidence Evidence { get; init; }
    public required Tier Tier { get; init; }
    public VanguardStatus Vanguard { get; init; } = VanguardStatus.Safe;
    public TweakScope Scope { get; init; } = TweakScope.Machine;
    public bool RequiresReboot { get; init; }
    public required string[] Profiles { get; init; }
    public string[] AppliesWhen { get; init; } = [];
    public string[] DependsOn { get; init; } = [];
    /// <summary>A Moderate tweak that takes away a feature: setup asks once whether to keep it, and the answer is saved
    /// in the selection (included means remove, excluded means keep).</summary>
    public bool AskInSetup { get; init; }
    /// <summary>What applying it takes away, e.g. "Win+Shift+S screenshots"; set exactly when <see cref="AskInSetup"/> is.</summary>
    public string? Loses { get; init; }
    /// <summary>Zeroframe suggests removing the feature, so setup's switch for it starts on. Only with <see cref="AskInSetup"/>,
    /// and not an answer: setup leaves the tweak out until the user gives one.</summary>
    public bool SuggestRemove { get; init; }
    public required string EvidenceNote { get; init; }
    public required string UndoNote { get; init; }
    public Source[] Sources { get; init; } = [];
    public required Operation[] Operations { get; init; }
}

[JsonPolymorphic(TypeDiscriminatorPropertyName = "kind")]
[JsonDerivedType(typeof(RegistryOp), "registry")]
[JsonDerivedType(typeof(ServiceOp), "service")]
[JsonDerivedType(typeof(ScheduledTaskOp), "scheduledTask")]
[JsonDerivedType(typeof(AppxRemoveOp), "appxRemove")]
[JsonDerivedType(typeof(OptionalFeatureOp), "optionalFeature")]
[JsonDerivedType(typeof(PowerPlanOp), "powerPlan")]
[JsonDerivedType(typeof(PowerSettingOp), "powerSetting")]
[JsonDerivedType(typeof(PowerActiveOp), "powerActive")]
[JsonDerivedType(typeof(NetAdapterPropertyOp), "netAdapterProperty")]
[JsonDerivedType(typeof(DevicePowerOp), "devicePower")]
[JsonDerivedType(typeof(SettingsPageVisibilityOp), "settingsPageVisibility")]
[JsonDerivedType(typeof(RegistryFlagsOp), "registryFlags")]
[JsonDerivedType(typeof(DirectXGlobalSettingOp), "directxGlobalSetting")]
[JsonDerivedType(typeof(PointerOp), "pointer")]
[JsonDerivedType(typeof(QosPolicyOp), "qosPolicy")]
[JsonDerivedType(typeof(MemoryAgentOp), "memoryAgent")]
[JsonDerivedType(typeof(IniOp), "ini")]
[JsonDerivedType(typeof(NvidiaSettingOp), "nvidiaSetting")]
[JsonDerivedType(typeof(MsiModeOp), "msiMode")]
[JsonDerivedType(typeof(DisplayRefreshOp), "displayRefresh")]
[JsonDerivedType(typeof(HibernationOp), "hibernation")]
[JsonDerivedType(typeof(FirewallRuleOp), "firewallRule")]
[JsonDerivedType(typeof(DefenderExclusionOp), "defenderExclusion")]
[JsonDerivedType(typeof(OneDriveUninstallOp), "oneDriveUninstall")]
[JsonDerivedType(typeof(DriverUpdateOp), "driverUpdate")]
[JsonDerivedType(typeof(ServiceStopOp), "serviceStop")]
[JsonDerivedType(typeof(PnpDeviceOp), "pnpDevice")]
[JsonDerivedType(typeof(UpdatePauseOp), "updatePause")]
public abstract record Operation
{
    private static readonly FrozenDictionary<Type, string> KindMap =
        typeof(Operation).GetCustomAttributes<JsonDerivedTypeAttribute>()
            .Where(a => a.TypeDiscriminator is string)
            .ToFrozenDictionary(a => a.DerivedType, a => (string)a.TypeDiscriminator!);

    [JsonIgnore]
    public string Kind => KindMap.TryGetValue(GetType(), out var kind) ? kind : GetType().Name;
}

/// <summary>
/// Marker: the operation downloads and installs software. Only a run with ApplyOptions.AllowInstalls makes it, after the
/// user confirmed the installs; Zeroframe's service and DriftGuard only evaluate it.
/// </summary>
public interface IInstallOperation;

/// <summary>
/// <see cref="DefaultUser"/> is the Default user's profile (NTUSER.DAT in C:\Users\Default), which Windows copies for each
/// new account; Zeroframe loads it while it reads or changes it. Other people's profiles are never loaded.
/// </summary>
public enum RegHive { HKLM, HKCU, HKU, DefaultUser }

public enum RegKind { Dword, Qword, String, ExpandString, MultiString, Binary }

/// <summary>Sets a registry value, or removes it when <see cref="Delete"/> is true.</summary>
public sealed record RegistryOp : Operation
{
    [JsonConverter(typeof(JsonStringEnumConverter<RegHive>))]
    public required RegHive Hive { get; init; }
    public required string Path { get; init; }
    /// <summary>Empty string addresses the key's default value.</summary>
    public required string Name { get; init; }
    public RegKind Type { get; init; } = RegKind.Dword;
    public JsonElement? Value { get; init; }
    public bool Delete { get; init; }
}

public enum ServiceStart { Automatic, AutomaticDelayed, Manual, Disabled }

public sealed record ServiceOp : Operation
{
    public required string Name { get; init; }
    public required ServiceStart Start { get; init; }
    public bool Stop { get; init; }
}

/// <summary>
/// Stops a service for a game session, and starts it again at the session's end when it was running. Never changes its
/// start type, so a restart of Windows brings it back as it was. Only game sessions use it, and only on the services
/// Guardrails allows (Tailscale and Parsec).
/// </summary>
public sealed record ServiceStopOp : Operation
{
    public required string Name { get; init; }
}

/// <summary>
/// Turns off, for a game session, every present device of <see cref="ClassGuid"/> that lists <see cref="HardwareId"/>, and
/// turns them on again at the session's end. Never across a restart of Windows. Only game sessions use it, and only on the
/// device Guardrails allows (Parsec's virtual display).
/// </summary>
public sealed record PnpDeviceOp : Operation
{
    /// <summary>A hardware ID the device lists, e.g. <c>Root\Parsec\VDA</c>.</summary>
    public required string HardwareId { get; init; }
    /// <summary>The device's setup class, e.g. Display (4d36e968-e325-11ce-bfc1-08002be10318).</summary>
    public required Guid ClassGuid { get; init; }
}

/// <summary>
/// Pauses Windows Update for a game session through the documented Group Policy start dates (Policy CSP
/// PauseQualityUpdatesStartTime and PauseFeatureUpdatesStartTime: today's date, so Windows pauses for at most 35 days), and
/// removes them at the session's end. Only game sessions and the pause test use it; never a deferral, never a block.
/// </summary>
public sealed record UpdatePauseOp : Operation
{
    public bool Quality { get; init; } = true;
    public bool Feature { get; init; } = true;
}

public sealed record ScheduledTaskOp : Operation
{
    /// <summary>Full task path, e.g. <c>\Microsoft\Windows\Autochk\Proxy</c>.</summary>
    public required string Path { get; init; }
    public bool Enabled { get; init; }
}

/// <summary>
/// Removes an app package for all users and from the OS image, and marks its family
/// deprovisioned so feature updates don't reinstall it.
/// </summary>
public sealed record AppxRemoveOp : Operation
{
    public required string Name { get; init; }
}

/// <summary>
/// Uninstalls the signed-in user's OneDrive app with the OneDriveSetup.exe Windows ships (/uninstall), and drops a OneDrive
/// setup still waiting for their next sign-in. A per-machine install (/allusers) is left alone.
/// </summary>
public sealed record OneDriveUninstallOp : Operation;

public sealed record OptionalFeatureOp : Operation
{
    public required string Name { get; init; }
    public bool Enabled { get; init; }
}

/// <summary>Ensures a power scheme with a fixed GUID exists, duplicated from <see cref="BaseScheme"/>.</summary>
public sealed record PowerPlanOp : Operation
{
    public required Guid Scheme { get; init; }
    public required Guid BaseScheme { get; init; }
    public required string Name { get; init; }
    /// <summary>
    /// The new plan takes the screen, dim, sleep and hibernate timeouts of the plan active when it's made, instead of its
    /// base's; false in journals written before it existed.
    /// </summary>
    public bool KeepTimeouts { get; init; }
}

/// <summary>
/// One setting of a power plan, on AC, DC or both. A side left null is neither written nor captured, so undo can't overwrite
/// a change made there since; the catalog validator refuses an operation with neither.
/// </summary>
public sealed record PowerSettingOp : Operation
{
    public required Guid Scheme { get; init; }
    public required Guid Subgroup { get; init; }
    public required Guid Setting { get; init; }
    public required string Label { get; init; }
    public uint? Ac { get; init; }
    public uint? Dc { get; init; }
}

public sealed record PowerActiveOp : Operation
{
    public required Guid Scheme { get; init; }
}

/// <summary>
/// Hibernation on or off (powercfg /hibernate). Off deletes the hibernation file, so Hibernate, hybrid sleep and Fast
/// startup go with it.
/// </summary>
public sealed record HibernationOp : Operation
{
    public bool Enabled { get; init; }
}

/// <summary>Sets an advanced property on every physical adapter that exposes <see cref="Keyword"/>.</summary>
public sealed record NetAdapterPropertyOp : Operation
{
    /// <summary>Only this adapter (by name); null means every physical adapter.</summary>
    public string? Adapter { get; init; }
    public required string Keyword { get; init; }
    public required string Value { get; init; }
}

/// <summary>Clears "Allow the computer to turn off this device to save power" on every device.</summary>
public sealed record DevicePowerOp : Operation;

/// <summary>
/// Sets MSISupported=1 on every PCI device that supports message-signaled interrupts, whose driver never set the
/// value, and that Guardrails.MsiProblem allows. Takes effect when each device next starts.
/// </summary>
public sealed record MsiModeOp : Operation;

/// <summary>
/// Sets every monitor on the desktop to the highest refresh rate its driver lists at the monitor's current resolution,
/// saved to the signed-in user's profile. Only the rate changes; virtual displays are left alone.
/// </summary>
public sealed record DisplayRefreshOp : Operation
{
    /// <summary>Process names (without .exe) that must be closed: Windows tells every running program the display mode changed, a game in fullscreen too.</summary>
    public string[] RequiresClosed { get; init; } = [];
}

/// <summary>Merges a token into the Settings app's <c>SettingsPageVisibility</c> "hide:" list.</summary>
public sealed record SettingsPageVisibilityOp : Operation
{
    public required string Token { get; init; }
}

/// <summary>
/// Clears and sets bits in a numeric registry value (REG_DWORD, REG_SZ holding a number, or the first
/// four bytes of a REG_BINARY value, bit n being bit n % 8 of byte n / 8), leaving every other bit as the user had it.
/// </summary>
public sealed record RegistryFlagsOp : Operation
{
    [JsonConverter(typeof(JsonStringEnumConverter<RegHive>))]
    public required RegHive Hive { get; init; }
    public required string Path { get; init; }
    public required string Name { get; init; }
    public uint Clear { get; init; }
    public uint Set { get; init; }
    /// <summary>When the value is absent, create it as a DWORD starting from 0 (and delete it on undo).</summary>
    public bool CreateWhenMissing { get; init; }
}

/// <summary>Sets one <c>Name=Value;</c> token in the per-user <c>DirectXUserGlobalSettings</c> string.</summary>
public sealed record DirectXGlobalSettingOp : Operation
{
    public required string Name { get; init; }
    public required string Value { get; init; }
}

/// <summary>Pointer settings through SystemParametersInfo, so they apply without signing out.</summary>
public sealed record PointerOp : Operation
{
    /// <summary>"Enhance pointer precision" (mouse acceleration).</summary>
    public bool? Acceleration { get; init; }
    /// <summary>Pointer speed 1–20; 10 is the 1:1 default (6th notch of 11).</summary>
    public uint? Speed { get; init; }
}

public enum QosProtocol { Tcp, Udp, Both }

/// <summary>A local QoS policy (New-NetQosPolicy) that marks an app's traffic with a DSCP value.</summary>
public sealed record QosPolicyOp : Operation
{
    public required string Name { get; init; }
    /// <summary>Executable file name, e.g. <c>VALORANT-Win64-Shipping.exe</c>.</summary>
    public required string AppPath { get; init; }
    public QosProtocol Protocol { get; init; } = QosProtocol.Udp;
    public required uint Dscp { get; init; }
}

/// <summary>
/// A Windows Firewall rule of Zeroframe's own, in the local store, that blocks a service's outbound traffic on every
/// network profile. Other rules and the firewall's own settings are never changed.
/// </summary>
public sealed record FirewallRuleOp : Operation
{
    /// <summary>The rule's unique name (New-NetFirewallRule -Name), e.g. <c>Zeroframe-Block-DiagTrack</c>.</summary>
    public required string Name { get; init; }
    /// <summary>The name Windows Defender Firewall's console shows.</summary>
    public required string DisplayName { get; init; }
    /// <summary>The service's short name, e.g. <c>DiagTrack</c>.</summary>
    public required string Service { get; init; }
}

/// <summary>
/// Games whose install folder Zeroframe can exclude from Microsoft Defender Antivirus scans. Game policy: an exclusion lowers
/// Defender's coverage, so a game joins only through a reviewed core change (Guardrails' game policy), never from its module.
/// The JSON value names the game in catalogs and journals.
/// </summary>
public enum ExcludedGame { Valorant }

/// <summary>
/// A Microsoft Defender Antivirus folder exclusion for the "Riot Games" folder that holds <see cref="Game"/>'s detected
/// install. Only that folder: never a process, an extension, real-time protection or another Defender setting.
/// </summary>
public sealed record DefenderExclusionOp : Operation
{
    public required ExcludedGame Game { get; init; }
}

/// <summary>Memory Manager agent features (Enable/Disable-MMAgent).</summary>
public sealed record MemoryAgentOp : Operation
{
    public required bool MemoryCompression { get; init; }
}

/// <summary>
/// Sets one key in every existing .ini file matching <see cref="Path"/>, which may use environment
/// variables and "*" for one folder level (a game keeps one config folder per account).
/// </summary>
public sealed record IniOp : Operation
{
    public required string Path { get; init; }
    public required string Section { get; init; }
    public required string Key { get; init; }
    public required string Value { get; init; }
    /// <summary>Process names (without .exe) that must be closed: games rewrite their config when they exit.</summary>
    public string[] RequiresClosed { get; init; } = [];
}

/// <summary>
/// One setting in the NVIDIA driver's profile database (what the NVIDIA Control Panel's 3D settings edit),
/// for one program's profile or, when <see cref="App"/> is null, the global profile.
/// </summary>
public sealed record NvidiaSettingOp : Operation
{
    /// <summary>Executable file name, e.g. <c>VALORANT-Win64-Shipping.exe</c>; null for the global profile.</summary>
    public string? App { get; init; }
    /// <summary>A setting from <c>Catalog.NvidiaSettings</c>, by its NVIDIA header name, e.g. <c>PREFERRED_PSTATE</c>.</summary>
    public required string Setting { get; init; }
    /// <summary>One of the setting's value names, or a number for settings that take one.</summary>
    public required string Value { get; init; }
    /// <summary>Other value names that count as done and stay as they are, e.g. V-Sync Off where the target only stops it being forced on.</summary>
    public string[] AlsoDone { get; init; } = [];
    /// <summary>
    /// For a scanner fix: the profile and its user value that the scan saw. The operation changes the value only while the
    /// driver certifies that same profile for <see cref="App"/> and the profile still holds that user value itself, and it is
    /// journaled inside the session that writes. Null for a catalog tweak, which sets its value over the value that it finds.
    /// </summary>
    public NvidiaReplacedValue? Replaces { get; init; }
}

/// <summary>Observable identity of the scoped application bindings. NVAPI doesn't expose a persistent profile ID.</summary>
public sealed record NvidiaAppTarget(string Profile, bool ProfilePredefined, string Bindings = "", int Version = 0);

/// <summary>A user value that a scan saw in a program profile, which the driver certified for that program.</summary>
/// <param name="Target">The whole identity of the profile as the driver certified it: its name, its predefined flag and its programs.</param>
/// <param name="Value">The name of the user value that the profile holds itself, e.g. <c>OFF</c>.</param>
public sealed record NvidiaReplacedValue(NvidiaAppTarget Target, string Value);

/// <summary>
/// Installs the driver an entry of <c>Catalog.DriverUpdates</c> names, for that one device: from Windows Update, or the
/// Update Catalog package the entry pins when Windows Update offers nothing newer. What may be installed, the pin's link,
/// hash and INF too, lives in the entry, never here, so a profile file or a journal can't widen it.
/// </summary>
public sealed record DriverUpdateOp : Operation, IInstallOperation
{
    /// <summary>An id from <c>Catalog.DriverUpdates</c>, e.g. <c>amd-psp</c>.</summary>
    public required string Driver { get; init; }
    /// <summary>Process names (without .exe) that must be closed, checked by name only: installing restarts the device.</summary>
    public string[] RequiresClosed { get; init; } = [];
}
