using System.Globalization;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Games.Valorant;

public sealed record ValorantAccount(string Folder, string Id, string Region, DateTime LastPlayed)
{
    public string ShortName => $"{Id[..8]}-{Region}";
}

/// <summary>
/// Reads VALORANT's settings. WindowsClient\GameUserSettings.ini (display) stays on this PC, so catalog
/// tweaks write it. Windows\RiotUserSettings.ini follows the Riot account and is replaced at sign-in,
/// so it is only checked. That file lists only settings changed from the game's defaults: choosing
/// the default in game removes the key.
/// </summary>
public static partial class ValorantSettings
{
    public const string ConfigRoot = @"%LOCALAPPDATA%\VALORANT\Saved\Config";
    private const string DisplayFile = @"WindowsClient\GameUserSettings.ini";
    private const string SyncedFile = @"Windows\RiotUserSettings.ini";
    private const string DisplaySection = "/Script/ShooterGame.ShooterGameUserSettings";
    private const string General = "Video > General";
    private const string Graphics = "Video > Graphics quality";

    [GeneratedRegex(@"^(?<id>[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12})-(?<region>[a-z0-9]+)$", RegexOptions.IgnoreCase)]
    private static partial Regex AccountFolder();

    /// <summary>
    /// Account folders (one per Riot account), the account that signed in last first. RiotLocalMachine.ini says which that
    /// is, so it is read only when there are several to order: one that can't be read then throws, since which account
    /// signed in last is unknown.
    /// </summary>
    public static IReadOnlyList<ValorantAccount> Accounts(string root)
    {
        if (!Directory.Exists(root))
            return [];
        var accounts = Directory.EnumerateDirectories(root)
            .Select(folder => (Folder: folder, Match: AccountFolder().Match(Path.GetFileName(folder))))
            .Where(x => x.Match.Success)
            .Select(x => new ValorantAccount(x.Folder, x.Match.Groups["id"].Value, x.Match.Groups["region"].Value, LastWrite(x.Folder)))
            .ToList();
        if (accounts.Count < 2)
            return accounts;
        var lastUser = Load(Path.Combine(root, @"WindowsClient\RiotLocalMachine.ini"))?.Get("UserInfo", "LastKnownUser");
        return accounts
            .OrderByDescending(a => string.Equals(a.Id, lastUser, StringComparison.OrdinalIgnoreCase))
            .ThenByDescending(a => a.LastPlayed)
            .ToList();
    }

    /// <summary>The account's settings against the competitive ones, each where its <see cref="SettingCheck.AppliesWhen"/> holds.</summary>
    /// <param name="facts">This PC's facts (<see cref="Platform.PlatformContext.Facts"/>).</param>
    /// <param name="cpuThreads">Logical processors; Riot's multithreaded rendering needs at least 8.</param>
    public static IReadOnlyList<SettingCheck> Check(ValorantAccount account, IReadOnlySet<string> facts, int cpuThreads) =>
        Check(account, facts, cpuThreads, allowUnreadableFiles: false);

    internal static IReadOnlyList<SettingCheck> CheckRecorded(ValorantAccount account, IReadOnlySet<string> facts, int cpuThreads) =>
        Check(account, facts, cpuThreads, allowUnreadableFiles: true);

    private static IReadOnlyList<SettingCheck> Check(ValorantAccount account, IReadOnlySet<string> facts, int cpuThreads, bool allowUnreadableFiles)
    {
        // The game updates the shared display file while it runs and copies it to the account's folder on exit.
        var display = LoadSettings(Path.Combine(Path.GetDirectoryName(account.Folder)!, DisplayFile), allowUnreadableFiles,
            fallback: Path.Combine(account.Folder, DisplayFile));
        var synced = LoadSettings(Path.Combine(account.Folder, SyncedFile), allowUnreadableFiles);
        string? Display(string key) => display?.Get(DisplaySection, key);
        string? Synced(string type, string name) => synced?.Get("Settings", $"EAres{type}SettingName::{name}");

        var checks = new List<SettingCheck>
        {
            // Unreal Engine's EWindowMode. Choosing Windowed added FullscreenMode=2; it was absent in fullscreen.
            Levels("Display mode", Display("FullscreenMode"), ["Fullscreen", "Windowed fullscreen", "Windowed"], best: 0, General,
                "valorant.fullscreen", defaultLevel: 0),
            Toggle("VSync", Display("bUseVSync"), wantOn: false, Graphics, tweak: "valorant.vsync-off"),
            Display("ResolutionSizeX") is { } width && Display("ResolutionSizeY") is { } height
                ? new SettingCheck("Resolution", CheckStatus.Info, $"{width}x{height}", "your monitor's native resolution", General)
                : new SettingCheck("Resolution", CheckStatus.Unknown, "not in file", "your monitor's native resolution", General),
            FpsLimit(Synced("Bool", "LimitFramerateAlways"), Synced("Float", "MaxFramerateAlways")),
            // Only NVIDIA cards have Reflex.
            Levels("NVIDIA Reflex", Synced("Int", "NvidiaReflexLowLatencySetting"), ["Off", "On", "On + Boost"], best: 2, Graphics)
                with { AppliesWhen = [Facts.GpuNvidia] },
        };
        foreach (var name in new[] { "Material", "Texture", "Detail", "UI" })
            checks.Add(Levels($"{name} quality", Synced("Int", $"{name}Quality"), ["Low", "Medium", "High"], best: 0, Graphics));
        checks.Add(Levels("Bloom", Synced("Int", "BloomQuality"), ["Off", "On"], best: 0, Graphics));
        checks.Add(Toggle("Distortion", Synced("Bool", "DisableDistortion"), wantOn: false, Graphics, storedInverted: true));
        checks.Add(Toggle("Cast shadows", Synced("Bool", "ShadowsEnabled"), wantOn: false, Graphics));
        checks.Add(AntiAliasing(Synced("Int", "AntiAliasing")));

        // Defaults below were confirmed in game: turning the setting on added the key.
        checks.Add(Toggle("Improve clarity", Synced("Bool", "ImproveClarity"), wantOn: false, Graphics, defaultOn: false));
        checks.Add(Toggle("Experimental sharpening", Synced("Bool", "AdaptiveSharpenEnabled"), wantOn: false, Graphics, defaultOn: false));
        // Turning it off added "False" on an 8-thread PC; the default with fewer threads hasn't been seen.
        checks.Add(Toggle("Multithreaded rendering", Synced("Bool", "MultithreadedRenderingEnabled"), wantOn: cpuThreads >= 8, Graphics,
            defaultOn: cpuThreads >= 8 ? true : null) with
        {
            Note = cpuThreads >= 8
                ? "Riot recommends it with 8+ CPU threads; tests disagree on whether it helps 1% lows."
                : $"Riot's minimum for it is 8 CPU threads; this PC has {cpuThreads}.",
        });
        // Confirmed in game: Moderate wrote 1 and Maximum wrote 2, so Minimum is the default (absent).
        checks.Add(Levels("Network buffering", Synced("Int", "NetworkSmoothing"), ["Minimum", "Moderate", "Maximum"], best: 0, "General",
            defaultLevel: 0) with
        {
            Note = "Raise it only if the network stats show packet loss.",
        });
        // Riot's path from 2021 (General > Other). Turning it off wrote False; the default hasn't been seen.
        checks.Add(Toggle("Instability indicators", Synced("Bool", "EnableInstabilityIndicators"), wantOn: true, "General > Other") with
        {
            Note = "Icons that tell network, client and server problems apart during a match.",
        });
        checks.Add(NetworkStats(Synced("Int", "PlayerPerfShowNetworkRtt"), Synced("Int", "PlayerPerfShowPacketLossPercentage")));
        return [.. checks.Where(c => Facts.Holds(c.AppliesWhen, facts))];
    }

    /// <param name="defaultLevel">The game's default, when known: the file leaves the key out at the default.</param>
    private static SettingCheck Levels(string setting, string? raw, string[] names, int best, string where,
        string? tweak = null, int? defaultLevel = null)
    {
        int level;
        var suffix = "";
        if (raw is null && defaultLevel is { } byDefault)
        {
            level = byDefault;
            suffix = " (default)";
        }
        else if (raw is null)
        {
            return new(setting, CheckStatus.Unknown, "game default", names[best], where, tweak);
        }
        else if (!int.TryParse(raw, NumberStyles.Integer, CultureInfo.InvariantCulture, out level))
        {
            return new(setting, CheckStatus.Unknown, raw, names[best], where, tweak);
        }
        var recognized = level >= 0 && level < names.Length;
        var current = (recognized ? names[level] : $"level {level}") + suffix;
        return new(setting, level == best ? CheckStatus.Good : CheckStatus.Change, current, names[best], where, tweak)
        {
            HasRecognizedValue = raw is not null && recognized,
        };
    }

    /// <param name="storedInverted">The file stores "disable" (DisableDistortion=True means off).</param>
    /// <param name="defaultOn">The game's default, when known: the file leaves the key out at the default.</param>
    private static SettingCheck Toggle(string setting, string? raw, bool wantOn, string where,
        bool storedInverted = false, string? tweak = null, bool? defaultOn = null)
    {
        var wanted = wantOn ? "On" : "Off";
        bool on;
        var suffix = "";
        if (raw is null && defaultOn is { } byDefault)
        {
            on = byDefault;
            suffix = " (default)";
        }
        else if (bool.TryParse(raw, out var stored))
        {
            on = stored != storedInverted;
        }
        else
        {
            return new(setting, CheckStatus.Unknown, raw ?? "game default", wanted, where, tweak);
        }
        return new(setting, on == wantOn ? CheckStatus.Good : CheckStatus.Change, (on ? "On" : "Off") + suffix, wanted, where, tweak)
        {
            HasRecognizedValue = raw is not null,
        };
    }

    // Confirmed in game: 0 None, 1 MSAA 2x (the default: choosing it removed the key), 2 MSAA 4x, 4 FXAA.
    private static SettingCheck AntiAliasing(string? raw)
    {
        const string recommended = "None or MSAA 2x";
        const string cost = "PC Gamer measured MSAA 2x at -19% FPS and 4x at -29%.";
        return raw switch
        {
            null => new("Anti-aliasing", CheckStatus.Good, "MSAA 2x (default)", recommended, Graphics),
            "0" => new("Anti-aliasing", CheckStatus.Good, "None", recommended, Graphics) { HasRecognizedValue = true },
            "1" => new("Anti-aliasing", CheckStatus.Good, "MSAA 2x", recommended, Graphics) { HasRecognizedValue = true },
            "2" => new("Anti-aliasing", CheckStatus.Change, "MSAA 4x", recommended, Graphics, Note: cost) { HasRecognizedValue = true },
            "4" => new("Anti-aliasing", CheckStatus.Info, "FXAA", recommended, Graphics) { HasRecognizedValue = true },
            _ => new("Anti-aliasing", CheckStatus.Info, $"setting {raw}", recommended, Graphics,
                Note: "Zeroframe doesn't know which mode this number is yet; check in game. " + cost),
        };
    }

    // Key names seen in files on a PC that showed them. 1 and 3 were seen while shown (which one means text or
    // graph isn't confirmed, so either counts as shown); the default (key absent) hasn't been seen, so it stays unknown.
    private static SettingCheck NetworkStats(string? rtt, string? loss)
    {
        const string setting = "Network stats";
        const string recommended = "Network RTT and Packet Loss shown";
        const string where = "Video > Stats";
        static bool? Shown(string? raw) =>
            int.TryParse(raw, NumberStyles.Integer, CultureInfo.InvariantCulture, out var mode) ? mode != 0 : null;
        var stats = new[] { (Name: "Network RTT", Shown: Shown(rtt)), (Name: "Packet Loss", Shown: Shown(loss)) };
        var hidden = stats.Where(s => s.Shown == false).Select(s => s.Name).ToList();
        if (hidden.Count > 0)
            return new(setting, CheckStatus.Change, $"{string.Join(" and ", hidden)} hidden", recommended, where);
        if (stats.All(s => s.Shown == true))
            return new(setting, CheckStatus.Good, recommended, recommended, where);
        // Say what the file does show rather than calling a half-set pair the default.
        var shown = stats.Where(s => s.Shown == true).Select(s => s.Name).ToList();
        var missing = stats.Where(s => s.Shown is null).Select(s => s.Name);
        return new(setting, CheckStatus.Unknown,
            shown.Count == 0 ? "game default" : $"{string.Join(" and ", shown)} shown, {string.Join(" and ", missing)} not in the file",
            recommended, where);
    }

    private static SettingCheck FpsLimit(string? limited, string? max)
    {
        const string recommended = "Off with Reflex on, or a cap your PC holds in fights";
        if (!bool.TryParse(limited, out var on))
            return new("FPS limit", CheckStatus.Unknown, "game default", recommended, General);
        var cap = double.TryParse(max, NumberStyles.Float, CultureInfo.InvariantCulture, out var fps) ? fps.ToString("0.##", CultureInfo.InvariantCulture) : "?";
        return new("FPS limit", CheckStatus.Info, on ? $"capped at {cap}" : "off", recommended, General);
    }

    private static DateTime LastWrite(string folder)
    {
        var times = new[] { DisplayFile, SyncedFile }
            .Select(f => Path.Combine(folder, f))
            .Where(File.Exists)
            .Select(File.GetLastWriteTime)
            .ToList();
        return times.Count > 0 ? times.Max() : Directory.GetLastWriteTime(folder);
    }

    private static IniDocument? LoadSettings(string path, bool allowUnreadableFiles, string? fallback = null)
    {
        if (!allowUnreadableFiles)
            return Load(path) ?? (fallback is null ? null : Load(fallback));

        try
        {
            // An unreadable shared file is not evidence that the older account copy is current.
            return LoadIfPresent(path) ?? (fallback is null ? null : LoadIfPresent(fallback));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or InvalidDataException)
        {
            return null;
        }
    }

    private static IniDocument? LoadIfPresent(string path)
    {
        try
        {
            return IniDocument.Load(path);
        }
        catch (Exception e) when (e is FileNotFoundException or DirectoryNotFoundException)
        {
            return null;
        }
    }

    private static IniDocument? Load(string path) => File.Exists(path) ? IniDocument.Load(path) : null;
}
