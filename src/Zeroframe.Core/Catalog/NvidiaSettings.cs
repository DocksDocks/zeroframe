using System.Globalization;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Catalog;

/// <param name="Name">The value's name in NVIDIA's header, without the setting prefix.</param>
/// <param name="Label">What the NVIDIA Control Panel calls it.</param>
public sealed record NvidiaValue(string Name, uint Value, string Label);

/// <param name="Default">The driver's value when no profile sets one.</param>
/// <param name="Max">Settings that take a number accept 0..Max as well as the named values.</param>
public sealed record NvidiaSetting(string Name, uint Id, string Label, uint Default, NvidiaValue[] Values, uint? Max = null)
{
    public string Show(uint value) =>
        Values.FirstOrDefault(v => v.Value == value)?.Label
        ?? (Max is null ? $"0x{value:X8}" : value.ToString(CultureInfo.InvariantCulture));

    /// <summary>Null when the text is neither a value name nor a number the setting takes.</summary>
    public uint? Parse(string value) =>
        Values.FirstOrDefault(v => v.Name.Equals(value, StringComparison.Ordinal))?.Value
        ?? (Max is { } max && uint.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var number) && number <= max ? number : null);
}

/// <summary>
/// The NVIDIA driver settings the catalog uses, and those earlier versions wrote: undo looks a journal entry's setting
/// up here, so none is ever removed. IDs, value names and defaults come from NvApiDriverSettings.h in NVIDIA's nvapi
/// headers (github.com/NVIDIA/nvapi); setting labels are the header's own strings.
/// Never add a setting that changes what a player can see, such as LOD bias: Riot has said players using NVIDIA
/// settings to see through smokes can be banned.
/// </summary>
public static class NvidiaSettings
{
    public static IReadOnlyList<NvidiaSetting> All { get; } =
    [
        new("PREFERRED_PSTATE", 0x1057EB71, "Power management mode", Default: 5,
        [
            new("ADAPTIVE", 0, "Adaptive"),
            new("PREFER_MAX", 1, "Prefer maximum performance"),
            new("DRIVER_CONTROLLED", 2, "Driver controlled"),
            new("PREFER_CONSISTENT_PERFORMANCE", 3, "Prefer consistent performance"),
            new("PREFER_MIN", 4, "Prefer minimum power"),
            new("OPTIMAL_POWER", 5, "Optimal power"),
        ]),
        // The NVIDIA app's Low Latency Mode "On" is 1; "Ultra" needs settings the public header doesn't have.
        new("PRERENDERLIMIT", 0x007BA09E, "Maximum pre-rendered frames", Default: 0,
        [
            new("APP_CONTROLLED", 0, "Use the 3D application setting"),
        ], Max: 0xFF),
        // Only the modes NVIDIA's Control Panel help names, VIRTUAL being its Fast; the header's FLIPINTERVAL values have no named option there.
        new("VSYNCMODE", 0x00A879CF, "Vertical Sync", Default: 0x60925292,
        [
            new("PASSIVE", 0x60925292, "Use the application setting"),
            new("FORCEOFF", 0x08416747, "Off"),
            new("FORCEON", 0x47814940, "On"),
            new("VIRTUAL", 0x18888888, "Fast"),
        ]),
        new("QUALITY_ENHANCEMENTS", 0x00CE2691, "Texture filtering - Quality", Default: 0,
        [
            new("HIGHQUALITY", 0xFFFFFFF6, "High quality"),
            new("QUALITY", 0, "Quality"),
            new("PERFORMANCE", 0x0A, "Performance"),
            new("HIGHPERFORMANCE", 0x14, "High performance"),
        ]),
        new("ANSEL_ENABLE", 0x1075D972, "Enable Ansel", Default: 1,
        [
            new("OFF", 0, "Off"),
            new("ON", 1, "On"),
        ]),
        new("OGL_THREAD_CONTROL", 0x20C1221E, "Threaded optimization", Default: 0,
        [
            new("DEFAULT", 0, "Auto"),
            new("ENABLE", 1, "On"),
            new("DISABLE", 2, "Off"),
        ]),
        // In MB; Profile Inspector lists 0x4000 as 16 GB.
        new("PS_SHADERDISKCACHE_MAX_SIZE", 0x00AC8497, "Shader disk cache maximum size", Default: 0x4000,
        [
            new("DEFAULT", 0x4000, "16 GB"),
            new("MAX", 0xFFFFFFFF, "Unlimited"),
        ]),
        // NvidiaAudit finds a user value of Off, and the fix of zeroframe scan sets it back to On in the profile of one game
        // (NvidiaSettingOp.Replaces). No catalog tweak sets it.
        new("PS_SHADERDISKCACHE", 0x00198FFF, "Shader Cache", Default: 1,
        [
            new("OFF", 0, "Off"),
            new("ON", 1, "On"),
        ]),
    ];

    public static NvidiaSetting? Find(string name) => All.FirstOrDefault(s => s.Name.Equals(name, StringComparison.Ordinal));

    /// <summary>Why the operation names no known setting and value, or null when it does.</summary>
    public static string? Problem(NvidiaSettingOp op) =>
        Find(op.Setting) is not { } setting ? $"NVIDIA setting {op.Setting} isn't on Zeroframe's list."
        : setting.Parse(op.Value) is null ? $"{op.Value} isn't a value of NVIDIA setting {op.Setting}."
        : op.AlsoDone.FirstOrDefault(v => setting.Parse(v) is null) is { } other ? $"{other} isn't a value of NVIDIA setting {op.Setting}."
        : op.App is not null && !IsExeName(op.App) ? $"{op.App}: NVIDIA program profiles are matched by an .exe file name."
        : op.Replaces is { } replaced ? ReplacedProblem(op, setting, replaced)
        : null;

    /// <summary>
    /// Why the value that a scanner fix replaces is not one that a scan can see: a user value of the setting, other than the
    /// value that the fix sets, in a program profile with the identity that the driver certifies.
    /// </summary>
    private static string? ReplacedProblem(NvidiaSettingOp op, NvidiaSetting setting, NvidiaReplacedValue replaced) =>
        op.App is null ? $"NVIDIA setting {op.Setting}: only a value in a program profile can be replaced."
        : setting.Parse(replaced.Value) is not { } value ? $"{replaced.Value} is not a value of NVIDIA setting {op.Setting}."
        : value == setting.Parse(op.Value) ? $"NVIDIA setting {op.Setting}: the operation replaces {replaced.Value} with the same value."
        : replaced.Target is not { Version: NvidiaAppSafety.BindingIdentityVersion }
            || string.IsNullOrWhiteSpace(replaced.Target.Profile) || string.IsNullOrWhiteSpace(replaced.Target.Bindings)
            ? $"{op.App}: the NVIDIA profile in which a value is replaced has no verified identity."
        : null;

    public static (NvidiaSetting Setting, uint Value) Resolve(NvidiaSettingOp op)
    {
        if (Problem(op) is { } problem)
            throw new InvalidOperationException(problem);
        var setting = Find(op.Setting)!;
        return (setting, setting.Parse(op.Value)!.Value);
    }

    private static bool IsExeName(string app) =>
        app.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) && app.Length > 4 && app.IndexOfAny(['\\', '/', ':']) < 0;
}
