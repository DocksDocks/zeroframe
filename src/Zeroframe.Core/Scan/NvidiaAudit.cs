using System.Buffers;
using System.Diagnostics;
using System.Globalization;
using System.Text;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Scan;

/// <summary>A supported game and the executable to which the driver applies a profile.</summary>
/// <param name="Id">The id of the game module, e.g. "valorant".</param>
/// <param name="Name">The name of the game, e.g. "VALORANT".</param>
/// <param name="Program">The file name of the executable that the game session of the module names, e.g. "VALORANT-Win64-Shipping.exe".</param>
public sealed record NvidiaGameProgram(string Id, string Name, string Program);

/// <summary>A value that someone set in a profile, as the report shows it.</summary>
/// <param name="Id">The setting ID.</param>
/// <param name="Setting">
/// The name of the setting, e.g. "Vertical Sync". For a setting that Zeroframe does not name: the name that the driver gives
/// and the ID, or the ID alone.
/// </param>
/// <param name="Value">The value as text, e.g. "Off", "256 MB" or "0x00000005".</param>
public sealed record NvidiaUserValue(uint Id, string Setting, string Value);

/// <summary>A profile and the values that someone set in it.</summary>
/// <param name="Candidate">The database does not establish that the driver applies the profile to the game (<see cref="NvidiaLookup.Candidate"/>).</param>
/// <param name="Values">The user values, in the order of the driver.</param>
public sealed record NvidiaProfileValues(string Name, bool Candidate, IReadOnlyList<NvidiaUserValue> Values);

/// <summary>The value of one setting that the driver applies to a game, and the profile that supplies the value.</summary>
/// <param name="Value">The value as text.</param>
/// <param name="Source">The game's profile, the selected global profile, the base profile, or the driver default.</param>
/// <param name="Profile">The name of the profile; null for the driver default.</param>
/// <param name="UserValue">Someone set the value; false for the value that NVIDIA ships and for the driver default.</param>
public sealed record NvidiaEffectiveValue(string Value, NvidiaSettingSource Source, string? Profile, bool UserValue);

/// <summary>What a Zeroframe tweak can do on this PC for a key setting.</summary>
public enum NvidiaTweakState
{
    /// <summary>The tweak makes its change when it runs.</summary>
    Pending,
    /// <summary>The tweak counts the current value as done.</summary>
    Done,
    /// <summary>The tweak cannot run on this PC.</summary>
    CannotRun,
}

/// <summary>A Zeroframe tweak that sets a key setting for a game, and its state on this PC.</summary>
/// <param name="Sets">The value that the tweak sets, as text, e.g. "Prefer maximum performance".</param>
/// <param name="Step">
/// For a pending tweak, what to do first, e.g. "Close VALORANT-Win64-Shipping.exe before applying."; null when nothing is
/// necessary.
/// </param>
/// <param name="Reason">For a tweak that cannot run here, why; null for the other states.</param>
public sealed record NvidiaTweakLine(Tweak Tweak, string Sets, NvidiaTweakState State, string? Step, string? Reason)
{
    /// <summary>The state as the report says it.</summary>
    public string StateText => State switch
    {
        NvidiaTweakState.Pending => "pending",
        NvidiaTweakState.Done => "counts the current value as done",
        _ => "cannot run here",
    };
}

/// <summary>A setting that matters in a competitive game, as the driver applies it to one game.</summary>
/// <param name="Id">The setting ID.</param>
/// <param name="Setting">The name of the setting, e.g. "Vertical Sync".</param>
/// <param name="Effective">
/// The value that the driver applies to the game. Null when the database gives no profile for the game
/// (<see cref="NvidiaLookup.Ambiguous"/>), and when no profile in the game's chain stores the setting and the driver
/// does not know the setting.
/// </param>
/// <param name="Links">The NVIDIA Control Panel help, then NVIDIA's guidance on the setting.</param>
/// <param name="Tweaks">Each Zeroframe tweak that sets the setting for the game's executable.</param>
public sealed record NvidiaKeySetting(uint Id, string Setting, NvidiaEffectiveValue? Effective, IReadOnlyList<Source> Links,
    IReadOnlyList<NvidiaTweakLine> Tweaks);

/// <summary>A supported game: the profile that the driver applies to it, and its key settings.</summary>
/// <param name="Lookup">What the database says about the profile of the executable.</param>
/// <param name="Profile">
/// The user values of the established or candidate profile. Null when no profile lists the executable (the global profile
/// applies), and when the database gives no profile.
/// </param>
/// <param name="KeySettings">The settings that matter in a competitive game, always in the same order.</param>
public sealed record NvidiaGame(NvidiaGameProgram Game, NvidiaLookup Lookup, NvidiaProfileValues? Profile, IReadOnlyList<NvidiaKeySetting> KeySettings);

/// <summary>An NVIDIA service that this account can see.</summary>
/// <param name="Name">The service name, e.g. "NVDisplay.ContainerLocalSystem".</param>
/// <param name="DisplayName">The name that Services shows, e.g. "NVIDIA Display Container LS".</param>
/// <param name="Start">The start type as text, e.g. "Automatic (delayed start)", or "start type unreadable".</param>
public sealed record NvidiaService(string Name, string DisplayName, string Start);

/// <summary>What NVIDIA's text ties to stutter in a shader cache value.</summary>
public enum NvidiaCacheFault
{
    /// <summary>Shader Cache is Off.</summary>
    Off,
    /// <summary>The size limit of the cache is 0.</summary>
    NoSize,
    /// <summary>The size limit of the cache is above 0 and below the driver default.</summary>
    SmallSize,
}

/// <summary>A shader cache value that someone set in a profile.</summary>
/// <param name="Id">Shader Cache (PS_SHADERDISKCACHE) or its size limit (PS_SHADERDISKCACHE_MAX_SIZE).</param>
/// <param name="Value">The user value.</param>
/// <param name="Default">The driver default; null when the driver does not know the setting.</param>
/// <param name="Fault">What NVIDIA's text ties to stutter; null for a value without a problem.</param>
public sealed record NvidiaCacheValue(uint Id, NvidiaTypedValue Value, NvidiaTypedValue? Default, NvidiaCacheFault? Fault)
{
    /// <summary>The name of the setting, e.g. "Shader Cache".</summary>
    public string Setting => NvidiaAudit.SettingName(Id);

    /// <summary>The user value as text, e.g. "Off" or "256 MB".</summary>
    public string ValueText => NvidiaAudit.Show(Id, Value);

    /// <summary>The driver default as text, e.g. "On" or "16 GB"; null when the driver does not know the setting.</summary>
    public string? DefaultText => Default is null ? null : NvidiaAudit.Show(Id, Default);

    /// <summary>
    /// A size limit above 0 that has no driver default to compare with, because the driver does not know the setting:
    /// nothing shows whether the limit is below the default. It has no fault, but that does not make it a size without a problem.
    /// Unlimited, the largest value, is below no default, so it is not one of them.
    /// </summary>
    public bool Uncompared => Id == NvidiaAudit.CacheSizeId && Value is NvidiaTypedValue.Dword { Value: > 0 and var size }
        && size != NvidiaAudit.CacheSizeUnlimited && Default is not NvidiaTypedValue.Dword;

    /// <summary>Why the value can cause stutter, in Zeroframe's words; null for a value without a problem.</summary>
    public string? Why => Fault switch
    {
        NvidiaCacheFault.Off => "Shader Cache is off. When the driver uses this value, it compiles the shaders of a game again each time that the "
            + "game runs. The NVIDIA Control Panel help says that shader compilation often causes stutter.",
        NvidiaCacheFault.NoSize => "The size limit of the shader cache is 0, which NVIDIA Profile Inspector shows as Off. When the driver uses this "
            + "value, the cache cannot keep compiled shaders, and the driver compiles them again each time that a game runs. The NVIDIA Control "
            + "Panel help says that shader compilation often causes stutter.",
        NvidiaCacheFault.SmallSize => "The size limit of the shader cache is below the driver default. This is a risk only when the cache is full: "
            + "then the driver can remove shaders that a game still uses, and the game can stutter, as the NVIDIA Control Panel help says.",
        _ => null,
    };
}

/// <summary>Where a driver profile is in the chain of the supported games.</summary>
public enum NvidiaProfileRole
{
    /// <summary>The selected global profile: the base profile, unless someone selected a global preset.</summary>
    Global,
    /// <summary>The base profile under a selected global preset.</summary>
    Base,
    /// <summary>The established profile of one or more supported games.</summary>
    Game,
}

/// <summary>The shader cache values that someone set in one driver profile that the supported games use.</summary>
/// <param name="FindingId">
/// The id of the scan finding: "nvidia-shader-cache-global", "nvidia-shader-cache-base", or "nvidia-shader-cache-" and the
/// ids of <paramref name="Games"/> joined with "-", e.g. "nvidia-shader-cache-r6-lol".
/// </param>
/// <param name="Profile">The name of the profile.</param>
/// <param name="Games">
/// The supported games whose established profile it is, in the order of <see cref="GameModules.All"/>; empty for a global
/// profile.
/// </param>
/// <param name="Values">The shader cache user values, in the order of the driver.</param>
public sealed record NvidiaCacheProfile(string FindingId, NvidiaProfileRole Role, string Profile, IReadOnlyList<NvidiaGameProgram> Games,
    IReadOnlyList<NvidiaCacheValue> Values)
{
    /// <summary>The values that NVIDIA's text ties to stutter.</summary>
    public IReadOnlyList<NvidiaCacheValue> Problems => [.. Values.Where(v => v.Fault is not null)];

    /// <summary>
    /// For the profile of a game, that NVIDIA does not document whether the driver reads a per-game value
    /// (<see cref="NvidiaAudit.PerGameStatement"/>); null for a global profile.
    /// </summary>
    public string? Statement => Role == NvidiaProfileRole.Game ? NvidiaAudit.PerGameStatement : null;
}

/// <summary>What <c>zeroframe nvidia</c> shows. The read that it comes from changed nothing.</summary>
/// <param name="DriverVersion">The driver version, e.g. "610.88"; null when the driver does not give it.</param>
/// <param name="Gsync">The G-SYNC state that the driver reports for the fastest display: "on", "not reported as on" or "unknown".</param>
/// <param name="Services">The NVIDIA services that this account can see, by display name.</param>
/// <param name="Global">The selected global profile.</param>
/// <param name="Base">The base profile under a selected global preset; null when the base profile is the selected global profile.</param>
/// <param name="Games">Each supported game, in the order of <see cref="GameModules.All"/>.</param>
/// <param name="Others">The other profiles that hold user values, in the order of the driver.</param>
/// <param name="Problems">The driver profiles with shader cache problems (<see cref="NvidiaAudit.Problems"/>).</param>
public sealed record NvidiaReport(string? DriverVersion, string Gsync, IReadOnlyList<NvidiaService> Services, NvidiaProfileValues Global,
    NvidiaProfileValues? Base, IReadOnlyList<NvidiaGame> Games, IReadOnlyList<NvidiaProfileValues> Others, IReadOnlyList<NvidiaCacheProfile> Problems);

/// <summary>
/// The NVIDIA driver settings that change latency, frame times and what a player sees, from one snapshot of the driver
/// settings database, and the shader cache values that NVIDIA's text ties to stutter. The CLI, the checklist and the
/// scanner read the driver through this class. It changes nothing. It gives no verdict on a key setting: it shows the value,
/// the profile that supplies it, NVIDIA's links, and the Zeroframe tweaks that set it.
/// </summary>
public static class NvidiaAudit
{
    /// <summary>The statement that the shader cache problem of a game profile carries.</summary>
    public const string PerGameStatement = "NVIDIA does not document whether the driver reads a per-game shader cache value.";

    private const string FindingPrefix = "nvidia-shader-cache-";

    /// <summary>NVIDIA's reference for each mode of the key settings and for the shader cache.</summary>
    public static Source ControlPanelHelp { get; } = new("NVIDIA Control Panel help: Manage 3D settings",
        "https://www.nvidia.com/content/Control-Panel-Help/vLatest/en-us/mergedProjects/nv3d/Manage_3D_Settings_(reference).htm");

    private static readonly Source LatencyGuide = new("NVIDIA: System latency optimization guide",
        "https://www.nvidia.com/en-us/geforce/guides/system-latency-optimization-guide/");
    private static readonly Source LowLatencyLaunch = new("NVIDIA: Gamescom 2019 Game Ready driver (Low Latency Mode at its launch)",
        "https://www.nvidia.com/en-gb/geforce/news/gamescom-2019-game-ready-driver");
    private static readonly Source UltraLowLatency = new("NVIDIA: Game Ready driver 551.23 (Ultra Low Latency Mode in DirectX 12 games)",
        "https://www.nvidia.com/en-us/geforce/news/geforce-rtx-4070-ti-super-rtx-video-hdr-game-ready-driver/");
    private static readonly Source PreferMaximum = new("NVIDIA: Reflex low latency platform (Prefer Maximum Performance)",
        "https://www.nvidia.com/en-us/geforce/news/reflex-low-latency-platform/#prefer-maximum-performance");
    private static readonly Source PowerIssue = new("NVIDIA: 610.88 release notes (open issue 6007998)",
        "https://us.download.nvidia.com/Windows/610.88/610.88-win11-win10-release-notes.pdf");
    private static readonly Source FrameRateLimit = new("NVIDIA: CES 2020 Game Ready driver (Max Frame Rate)",
        "https://www.nvidia.com/en-us/geforce/news/nvidia-geforce-ces-2020-game-ready-driver/#frame-rate-limiter");

    private static readonly NvidiaSetting Vsync = NvidiaSettings.Find("VSYNCMODE")!;
    private static readonly NvidiaSetting PreRenderLimit = NvidiaSettings.Find("PRERENDERLIMIT")!;
    private static readonly NvidiaSetting PowerMode = NvidiaSettings.Find("PREFERRED_PSTATE")!;
    private static readonly NvidiaSetting Cache = NvidiaSettings.Find("PS_SHADERDISKCACHE")!;
    private static readonly NvidiaSetting CacheSize = NvidiaSettings.Find("PS_SHADERDISKCACHE_MAX_SIZE")!;
    private static readonly uint CacheOff = Cache.Parse("OFF")!.Value;

    /// <summary>The ID of the size limit of the shader cache (PS_SHADERDISKCACHE_MAX_SIZE).</summary>
    internal static uint CacheSizeId => CacheSize.Id;

    /// <summary>The size limit Unlimited (MAX), the largest value of the setting: it is below no driver default.</summary>
    internal static readonly uint CacheSizeUnlimited = CacheSize.Parse("MAX")!.Value;

    // The settings that Zeroframe reads but never writes. They are not on NvidiaSettings.All, which Guardrails.Check accepts
    // for writes. IDs, value names, defaults and labels come from NvApiDriverSettings.h, unless a comment names another source.

    // The header calls FRL_FPS "Frame Rate Limiter". The NVIDIA Control Panel calls it Max Frame Rate.
    private static readonly NvidiaSetting MaxFrameRate = new("FRL_FPS", 0x10835002, "Max Frame Rate", Default: 0,
        [new("DISABLED", 0, "Off")], Max: 0x3FF);

    // The header does not have it. NVIDIA Profile Inspector lists it in Reference.xml (github.com/Orbmu2k/nvidiaProfileInspector
    // at 2994194).
    private static readonly NvidiaSetting Silk = new("SILK", 0x00987251, "SILK Smoothness", Default: 0,
        [new("OFF", 4, "Off"), new("LOW", 0, "Low"), new("MEDIUM", 1, "Medium"), new("HIGH", 2, "High"), new("ULTRA", 3, "Ultra")]);

    /// <summary>The settings that the report shows by name, by ID.</summary>
    private static readonly Dictionary<uint, NvidiaSetting> Named = NameSettings();

    /// <summary>The unit of a setting that takes a number, for a value without a name.</summary>
    private static readonly Dictionary<uint, string> Units = new()
    {
        // In MB, as NvidiaSettings says.
        [CacheSize.Id] = "MB",
        [MaxFrameRate.Id] = "FPS",
    };

    /// <summary>A setting that matters in a competitive game, and NVIDIA's guidance on it after the Control Panel help.</summary>
    private sealed record Key(NvidiaSetting Setting, Source[] Guidance);

    /// <summary>
    /// The settings that matter in a competitive game: low latency, steady frame times, and enemies that stay easy to see.
    /// The report copies no NVIDIA text: it links to it.
    /// </summary>
    private static readonly Key[] Keys =
    [
        new(Vsync, [LatencyGuide]),
        new(PreRenderLimit, [LowLatencyLaunch, UltraLowLatency]),
        new(PowerMode, [PreferMaximum, PowerIssue]),
        new(MaxFrameRate, [FrameRateLimit]),
        new(Silk, []),
        new(Cache, []),
        new(CacheSize, []),
    ];

    /// <summary>
    /// Each supported game with the executable that its game session names, in the order of <see cref="GameModules.All"/>.
    /// A module without a game session names no executable, so the driver lookup has no program for it.
    /// </summary>
    public static IReadOnlyList<NvidiaGameProgram> Games { get; } =
    [
        .. GameModules.All.Select(m => m.Session is { } session ? new NvidiaGameProgram(m.Id, m.Name, session.Exe) : null).OfType<NvidiaGameProgram>(),
    ];

    /// <summary>A profile in the chain of a program, and the source that its values have.</summary>
    private readonly record struct Link(NvidiaSnapshotProfile Profile, NvidiaSettingSource Source);

    /// <summary>
    /// Reads the driver settings database in one session and changes nothing: the lookup of each program of <see cref="Games"/>,
    /// the driver default of each key setting, and, when <paramref name="customized"/> is true, each profile that someone changed.
    /// </summary>
    public static NvidiaSnapshot Read(INvidiaProfiles nvidia, bool customized) =>
        nvidia.Snapshot([.. Games.Select(g => g.Program)], [.. Keys.Select(k => k.Setting.Id)], customized);

    /// <summary>What <c>zeroframe nvidia</c> shows.</summary>
    /// <param name="snapshot">A snapshot from <see cref="Read"/>, with the customized profiles for <see cref="NvidiaReport.Others"/>.</param>
    /// <param name="facts">The facts of this PC: the G-SYNC facts, and the facts that the conditions of the tweaks test.</param>
    /// <param name="services">The installed services that this account can see (<see cref="IScanSources.Services"/>).</param>
    /// <param name="tweaks">The tweak catalog.</param>
    /// <param name="evaluate">The state of the operation of a tweak on this PC. The CLI gets it from the engine.</param>
    public static NvidiaReport Report(NvidiaSnapshot snapshot, IReadOnlySet<string> facts, IReadOnlyList<ServiceInfo> services,
        IReadOnlyList<Tweak> tweaks, Func<NvidiaSettingOp, OpEvaluation> evaluate)
    {
        List<NvidiaGame> games = [.. Games.Select(game => Game(snapshot, game, facts, tweaks, evaluate))];
        var shown = new HashSet<string>(StringComparer.Ordinal) { snapshot.Global.Name, snapshot.Base.Name };
        shown.UnionWith(games.Select(g => g.Profile?.Name).OfType<string>());
        List<NvidiaProfileValues> others =
            [.. snapshot.Customized.Where(p => !shown.Contains(p.Name) && p.Settings.Any(s => s.UserValue)).Select(p => Values(p, candidate: false))];
        return new NvidiaReport(snapshot.DriverVersion, Gsync(facts), NvidiaServices(services), Values(snapshot.Global, candidate: false),
            UnderPreset(snapshot) ? Values(snapshot.Base, candidate: false) : null, games, others, Problems(snapshot));
    }

    /// <summary>
    /// The shader cache values that someone set in the profiles that the supported games use: the selected global profile,
    /// the base profile under a preset, then each established game profile, in that order. A candidate profile is not one of
    /// them. The checklist shows these values; <see cref="Problems"/> keeps the profiles with a fault.
    /// </summary>
    public static IReadOnlyList<NvidiaCacheProfile> ShaderCache(NvidiaSnapshot snapshot)
    {
        var found = new List<NvidiaCacheProfile>();
        Add(NvidiaProfileRole.Global, snapshot.Global, "global", []);
        if (UnderPreset(snapshot))
            Add(NvidiaProfileRole.Base, snapshot.Base, "base", []);
        // One finding for each profile, also when more than one game uses it.
        var used = new List<(NvidiaSnapshotProfile Profile, List<NvidiaGameProgram> Games)>();
        foreach (var game in Games)
        {
            if (Lookup(snapshot, game.Program) is not NvidiaLookup.Established { Profile: var profile } || IsGlobal(snapshot, profile))
                continue;
            var index = used.FindIndex(u => u.Profile.Name == profile.Name);
            if (index < 0)
                used.Add((profile, [game]));
            else
                used[index].Games.Add(game);
        }
        foreach (var (profile, games) in used)
            Add(NvidiaProfileRole.Game, profile, string.Join("-", games.Select(g => g.Id)), games);
        return found;

        void Add(NvidiaProfileRole role, NvidiaSnapshotProfile profile, string name, IReadOnlyList<NvidiaGameProgram> games)
        {
            List<NvidiaCacheValue> values =
                [.. profile.Settings.Where(s => s.UserValue && (s.Id == Cache.Id || s.Id == CacheSize.Id)).Select(s => CacheValue(snapshot, s))];
            if (values.Count > 0)
                found.Add(new NvidiaCacheProfile(FindingPrefix + name, role, profile.Name, games, values));
        }
    }

    /// <summary>
    /// The driver profiles that the supported games use and that hold a shader cache value that NVIDIA's text ties to
    /// stutter: one scan finding for each profile, with all its problems. The values come from user values only.
    /// </summary>
    public static IReadOnlyList<NvidiaCacheProfile> Problems(NvidiaSnapshot snapshot) => [.. ShaderCache(snapshot).Where(p => p.Problems.Count > 0)];

    /// <summary>
    /// The value of one DWORD setting that the driver applies to <paramref name="program"/>, for a reader that acts on it, such
    /// as a checklist row: from the established profile of the program, then the selected global profile, then the base
    /// profile. Null when no profile in that chain stores the setting, and when the database does not establish the profile
    /// of the program (a candidate, or no profile).
    /// </summary>
    /// <param name="program">A program that <paramref name="snapshot"/> looked up.</param>
    public static NvidiaSettingValue? EffectiveValue(NvidiaSnapshot snapshot, string program, uint setting)
    {
        var lookup = Lookup(snapshot, program);
        if (lookup is NvidiaLookup.Candidate || Chain(snapshot, lookup) is not { } chain || Stored(chain, setting) is not { } found)
            return null;
        return found.Setting.Value is NvidiaTypedValue.Dword dword
            ? new NvidiaSettingValue(dword.Value, found.Link.Source, found.Setting.UserValue)
            : throw new InvalidOperationException($"NVIDIA setting 0x{setting:X8} does not hold a DWORD value.");
    }

    /// <summary>The name of a setting as the report shows it, e.g. "Vertical Sync", or the ID for a setting without a name.</summary>
    internal static string SettingName(uint id) => Named.TryGetValue(id, out var setting) ? setting.Label : $"0x{id:X8}";

    /// <summary>A value as the report shows it: the name of the value, a number with its unit, or hexadecimal.</summary>
    internal static string Show(uint id, NvidiaTypedValue value) => value switch
    {
        NvidiaTypedValue.Dword dword => Show(id, dword.Value),
        NvidiaTypedValue.Qword qword => $"0x{qword.Value:X16}",
        NvidiaTypedValue.Float number => number.Value.ToString(CultureInfo.InvariantCulture),
        NvidiaTypedValue.AnsiText text => Quote(text.Text),
        NvidiaTypedValue.WideText text => Quote(text.Text),
        NvidiaTypedValue.Binary binary => "bytes " + Convert.ToHexString(binary.Data.AsSpan()),
        NvidiaTypedValue.AnsiBytes bytes => "bytes " + Convert.ToHexString(bytes.Data.AsSpan()),
        _ => throw new UnreachableException($"No text for the NVIDIA value {value}."),
    };

    private static string Show(uint id, uint value)
    {
        if (!Named.TryGetValue(id, out var setting))
            return $"0x{value:X8}";
        return setting.Values.FirstOrDefault(v => v.Value == value)?.Label
            ?? (Units.TryGetValue(id, out var unit) ? $"{value.ToString(CultureInfo.InvariantCulture)} {unit}" : setting.Show(value));
    }

    private static string Quote(string text) => $"\"{Printable(text)}\"";

    /// <summary>
    /// Text from the driver or from Windows, such as a profile, program or service name or a text value, as one line of a
    /// report can hold it: each control character, line or paragraph separator and format character (such as a direction
    /// mark or a supplementary tag character) becomes \uXXXX or \UXXXXXXXX, and each unpaired surrogate becomes \uXXXX. So
    /// the text cannot end the line, add a line, or send the terminal a command.
    /// </summary>
    public static string Printable(string text)
    {
        if (IsPrintable(text))
            return text;
        var printable = new StringBuilder(text.Length + 16);
        var remaining = text.AsSpan();
        while (!remaining.IsEmpty)
        {
            if (Rune.DecodeFromUtf16(remaining, out var rune, out var consumed) == OperationStatus.Done)
            {
                if (Escaped(rune))
                {
                    if (rune.Value <= 0xFFFF)
                        printable.Append(CultureInfo.InvariantCulture, $"\\u{rune.Value:X4}");
                    else
                        printable.Append(CultureInfo.InvariantCulture, $"\\U{rune.Value:X8}");
                }
                else
                    printable.Append(remaining[..consumed]);
                remaining = remaining[consumed..];
            }
            else
            {
                printable.Append(CultureInfo.InvariantCulture, $"\\u{(int)remaining[0]:X4}");
                remaining = remaining[1..];
            }
        }
        return printable.ToString();
    }

    /// <summary>
    /// Whether <paramref name="text"/> is already one line of printable text: no escaped scalar value
    /// (<see cref="Escaped(Rune)"/>) and no unpaired surrogate.
    /// </summary>
    public static bool IsPrintable(string text)
    {
        var remaining = text.AsSpan();
        while (!remaining.IsEmpty)
        {
            if (Rune.DecodeFromUtf16(remaining, out var rune, out var consumed) != OperationStatus.Done || Escaped(rune))
                return false;
            remaining = remaining[consumed..];
        }
        return true;
    }

    /// <summary>
    /// A scalar value that <see cref="Printable"/> writes as its code: a control character, a line or paragraph separator,
    /// or a format character.
    /// </summary>
    public static bool Escaped(Rune rune) => Rune.GetUnicodeCategory(rune) is UnicodeCategory.Control or UnicodeCategory.Format
        or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator;

    /// <summary>
    /// A BMP character that <see cref="Printable"/> writes as its code: a control character, a line or paragraph separator,
    /// or a format character. The CLI's <c>PrintableWriter</c> escapes control characters (including CR, LF, and TAB) via
    /// <see cref="Escaped(Rune)"/> and emits line breaks only through its <c>WriteLine</c> methods.
    /// </summary>
    public static bool Escaped(char c) => char.GetUnicodeCategory(c) is UnicodeCategory.Control or UnicodeCategory.Format
        or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator;

    private static Dictionary<uint, NvidiaSetting> NameSettings()
    {
        NvidiaSetting[] named =
        [
            .. NvidiaSettings.All.Where(s => s.Id != Vsync.Id),
            // The other VSYNCMODE values of the header. The NVIDIA Control Panel help gives them no option of their own.
            Vsync with
            {
                Values =
                [
                    .. Vsync.Values,
                    new("FLIPINTERVAL2", 0x32610244, "Flip interval 2"),
                    new("FLIPINTERVAL3", 0x71271021, "Flip interval 3"),
                    new("FLIPINTERVAL4", 0x13245256, "Flip interval 4"),
                ],
            },
            MaxFrameRate,
            Silk,
            // Settings that change what a player sees. The report names them and does not judge them.
            new("LODBIASADJUST", 0x00738E8F, "Texture filtering - LOD Bias", Default: 0, []),
            new("AUTO_LODBIASADJUST", 0x00638E8F, "Texture filtering - Driver Controlled LOD Bias", Default: 1,
                [new("OFF", 0, "Off"), new("ON", 1, "On")]),
            // The setting says "no negative LOD bias", so the header's ON (1) clamps a negative LOD bias and OFF (0) allows it,
            // the NVIDIA Control Panel's Clamp and Allow.
            new("PS_TEXFILTER_NO_NEG_LODBIAS", 0x0019BB68, "Texture filtering - Negative LOD bias", Default: 0,
                [new("OFF", 0, "Allow"), new("ON", 1, "Clamp")]),
        ];
        return named.ToDictionary(s => s.Id);
    }

    private static NvidiaGame Game(NvidiaSnapshot snapshot, NvidiaGameProgram game, IReadOnlySet<string> facts, IReadOnlyList<Tweak> tweaks,
        Func<NvidiaSettingOp, OpEvaluation> evaluate)
    {
        var lookup = Lookup(snapshot, game.Program);
        var chain = Chain(snapshot, lookup);
        List<NvidiaKeySetting> keys =
        [
            .. Keys.Select(key => new NvidiaKeySetting(key.Setting.Id, SettingName(key.Setting.Id),
                chain is null ? null : Effective(snapshot, chain, key.Setting.Id), [ControlPanelHelp, .. key.Guidance],
                TweakLines(key.Setting.Id, game.Program, facts, tweaks, evaluate))),
        ];
        var profile = OwnProfile(lookup) is { } own ? Values(own, candidate: lookup is NvidiaLookup.Candidate) : null;
        return new NvidiaGame(game, lookup, profile, keys);
    }

    /// <summary>
    /// The value in the first profile of the chain that stores the setting, NVIDIA's value or a user value; else the
    /// driver default. A setting that the driver does not know has no default.
    /// </summary>
    private static NvidiaEffectiveValue? Effective(NvidiaSnapshot snapshot, IReadOnlyList<Link> chain, uint id)
    {
        if (Stored(chain, id) is { } found)
            return new NvidiaEffectiveValue(Show(id, found.Setting.Value), found.Link.Source, found.Link.Profile.Name, found.Setting.UserValue);
        return snapshot.Defaults.TryGetValue(id, out var fallback)
            ? new NvidiaEffectiveValue(Show(id, fallback), NvidiaSettingSource.Default, Profile: null, UserValue: false)
            : null;
    }

    /// <summary>
    /// The profiles whose values the driver applies to a program, first to last: the profile of the program, the selected
    /// global profile, then the base profile under a preset. The chain of a candidate starts at the candidate. Null when the
    /// database gives no profile (<see cref="NvidiaLookup.Ambiguous"/>).
    /// </summary>
    private static List<Link>? Chain(NvidiaSnapshot snapshot, NvidiaLookup lookup)
    {
        if (lookup is NvidiaLookup.Ambiguous)
            return null;
        var chain = new List<Link>();
        // The lookup can give a global profile itself, whose values then come in the place of the global profile.
        if (OwnProfile(lookup) is { } own && !IsGlobal(snapshot, own))
            chain.Add(new Link(own, NvidiaSettingSource.Profile));
        chain.Add(new Link(snapshot.Global, NvidiaSettingSource.Global));
        if (UnderPreset(snapshot))
            chain.Add(new Link(snapshot.Base, NvidiaSettingSource.Base));
        return chain;
    }

    private static NvidiaSnapshotProfile? OwnProfile(NvidiaLookup lookup) => lookup switch
    {
        NvidiaLookup.Established established => established.Profile,
        NvidiaLookup.Candidate candidate => candidate.Profile,
        _ => null,
    };

    private static (NvidiaStoredSetting Setting, Link Link)? Stored(IReadOnlyList<Link> chain, uint id)
    {
        foreach (var link in chain)
        {
            if (link.Profile.Settings.FirstOrDefault(s => s.Id == id) is { } stored)
                return (stored, link);
        }
        return null;
    }

    private static NvidiaLookup Lookup(NvidiaSnapshot snapshot, string program) =>
        snapshot.Lookups.FirstOrDefault(l => l.Program.Equals(program, StringComparison.OrdinalIgnoreCase))
            ?? throw new ArgumentException($"The NVIDIA snapshot did not look up {program}.", nameof(program));

    /// <summary>Someone selected a global preset, so the base profile is not the selected global profile.</summary>
    private static bool UnderPreset(NvidiaSnapshot snapshot) => snapshot.Global.Name != snapshot.Base.Name;

    private static bool IsGlobal(NvidiaSnapshot snapshot, NvidiaSnapshotProfile profile) =>
        profile.Name == snapshot.Global.Name || profile.Name == snapshot.Base.Name;

    private static NvidiaProfileValues Values(NvidiaSnapshotProfile profile, bool candidate) =>
        new(profile.Name, candidate, [.. profile.Settings.Where(s => s.UserValue).Select(UserValue)]);

    private static NvidiaUserValue UserValue(NvidiaStoredSetting stored) =>
        new(stored.Id, Named.ContainsKey(stored.Id) || stored.Name.Length == 0 ? SettingName(stored.Id) : $"{stored.Name} (0x{stored.Id:X8})",
            Show(stored.Id, stored.Value));

    private static NvidiaCacheValue CacheValue(NvidiaSnapshot snapshot, NvidiaStoredSetting stored)
    {
        var fallback = snapshot.Defaults.GetValueOrDefault(stored.Id);
        return new NvidiaCacheValue(stored.Id, stored.Value, fallback, Fault(stored.Id, stored.Value, fallback));
    }

    /// <summary>
    /// Shader Cache Off, a size limit of 0, or a size limit below the driver default. A size limit has no default to compare
    /// with when the driver does not know the setting.
    /// </summary>
    private static NvidiaCacheFault? Fault(uint id, NvidiaTypedValue value, NvidiaTypedValue? fallback)
    {
        if (value is not NvidiaTypedValue.Dword { Value: var number })
            return null;
        if (id == Cache.Id)
            return number == CacheOff ? NvidiaCacheFault.Off : null;
        if (number == 0)
            return NvidiaCacheFault.NoSize;
        return fallback is NvidiaTypedValue.Dword { Value: var limit } && number < limit ? NvidiaCacheFault.SmallSize : null;
    }

    /// <summary>
    /// Each catalog tweak whose NVIDIA operation names the program and the setting, with its state here. A tweak is pending
    /// only when the engine makes it on this PC and <paramref name="evaluate"/> finds the change still to make.
    /// </summary>
    private static List<NvidiaTweakLine> TweakLines(uint id, string program, IReadOnlySet<string> facts, IReadOnlyList<Tweak> tweaks,
        Func<NvidiaSettingOp, OpEvaluation> evaluate) =>
    [
        .. tweaks.SelectMany(tweak => tweak.Operations.OfType<NvidiaSettingOp>()
            .Where(op => program.Equals(op.App, StringComparison.OrdinalIgnoreCase) && NvidiaSettings.Find(op.Setting)?.Id == id)
            .Select(op => TweakLine(tweak, op, facts, evaluate))),
    ];

    private static NvidiaTweakLine TweakLine(Tweak tweak, NvidiaSettingOp op, IReadOnlySet<string> facts, Func<NvidiaSettingOp, OpEvaluation> evaluate)
    {
        var (setting, value) = NvidiaSettings.Resolve(op);
        var sets = Show(setting.Id, value);
        // An NVIDIA tweak is a machine tweak, which a run as another account also makes.
        if (!TweakEngine.Makes(tweak, facts, otherAccount: null))
            return new NvidiaTweakLine(tweak, sets, NvidiaTweakState.CannotRun, Step: null, Unmet(tweak, facts));
        var evaluation = evaluate(op);
        return evaluation.Status switch
        {
            OpStatus.Pending => new NvidiaTweakLine(tweak, sets, NvidiaTweakState.Pending, evaluation.Note, Reason: null),
            OpStatus.Satisfied => new NvidiaTweakLine(tweak, sets, NvidiaTweakState.Done, Step: null, Reason: null),
            _ => new NvidiaTweakLine(tweak, sets, NvidiaTweakState.CannotRun, Step: null, evaluation.Note),
        };
    }

    /// <summary>Why the engine does not make the tweak here: the conditions of the tweak that the facts of this PC do not meet.</summary>
    private static string Unmet(Tweak tweak, IReadOnlySet<string> facts)
    {
        var unmet = tweak.AppliesWhen.Where(condition => !Facts.Holds([condition], facts)).ToList();
        return unmet.Count == 1
            ? $"This PC does not meet its condition {unmet[0]}."
            : $"This PC does not meet its conditions {string.Join(", ", unmet)}.";
    }

    /// <summary>
    /// The G-SYNC state of the fastest display that is not virtual, which the facts describe. When the fact does not hold,
    /// that does not establish that G-SYNC is off: the fact is also false when NVAPI cannot map that display.
    /// </summary>
    private static string Gsync(IReadOnlySet<string> facts) =>
        facts.Contains(Facts.NvidiaGsyncUnknown) ? "unknown" : facts.Contains(Facts.NvidiaGsync) ? "on" : "not reported as on";

    /// <summary>The services whose display name starts with "NVIDIA", by display name, each with its start type.</summary>
    private static List<NvidiaService> NvidiaServices(IReadOnlyList<ServiceInfo> services) =>
    [
        .. services.Where(s => s.DisplayName.StartsWith("NVIDIA", StringComparison.OrdinalIgnoreCase))
            .OrderBy(s => s.DisplayName, StringComparer.OrdinalIgnoreCase)
            .Select(s => new NvidiaService(s.Name, s.DisplayName, StartType(s.Start))),
    ];

    private static string StartType(ServiceStart? start) => start switch
    {
        ServiceStart.Automatic => "Automatic",
        ServiceStart.AutomaticDelayed => "Automatic (delayed start)",
        ServiceStart.Manual => "Manual",
        ServiceStart.Disabled => "Disabled",
        _ => "start type unreadable",
    };
}
