using System.Globalization;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Games.Valorant;

/// <summary>
/// VALORANT's checklist rows: the settings of the account that played last that the checklist judges, and NVIDIA's V-Sync
/// and render queue beside the game's V-Sync and Reflex.
/// </summary>
internal sealed class ValorantChecklist(string gameId) : IGameChecklist
{
    private const string DriverVsyncId = "nvidia.vsync";
    private const string LowLatencyId = "nvidia.low-latency";

    /// <summary>
    /// The program whose NVIDIA driver profile holds VALORANT's driver settings: the executable of the game session, which
    /// <see cref="NvidiaAudit.Read"/> looks up.
    /// </summary>
    private const string GameExe = "VALORANT-Win64-Shipping.exe";

    // Riot's minimum for multithreaded rendering. Decimal GB: the dedicated memory DXGI reports can be a little under a
    // card's nominal size.
    private const string Multithreaded = "Multithreaded rendering";
    private const int MultithreadedThreads = 8;
    private const ulong MultithreadedRam = 8_000_000_000;
    private const ulong MultithreadedVideoMemory = 2_000_000_000;
    private const ulong Gib = 1UL << 30;
    private const ulong Mib = 1UL << 20;

    /// <summary>The settings the checklist shows; <c>zeroframe valorant</c> reports every one.</summary>
    private static readonly string[] ChecklistSettings =
    [
        "Display mode", "VSync", "NVIDIA Reflex", "Material quality", "Texture quality", "Detail quality", "UI quality", "Bloom",
        "Distortion", "Cast shadows", "Anti-aliasing", "Improve clarity", "Experimental sharpening", Multithreaded, "Network buffering",
    ];

    private static readonly NvidiaSetting VsyncMode = NvidiaSettings.Find("VSYNCMODE")!;
    private static readonly uint VsyncPassive = VsyncMode.Parse("PASSIVE")!.Value;
    private static readonly uint VsyncForceOff = VsyncMode.Parse("FORCEOFF")!.Value;
    private static readonly NvidiaSetting PreRenderLimit = NvidiaSettings.Find("PRERENDERLIMIT")!;

    public IReadOnlyCollection<string> Ids { get; } =
        [.. ChecklistSettings.Select(setting => ChecklistBuilder.SettingId(gameId, setting)), DriverVsyncId, LowLatencyId];

    /// <summary>
    /// The rows for the account that played last. Several accounts whose order can't be read leave which one plays unknown:
    /// then no account's settings are read.
    /// </summary>
    public GameRows? Read(string root, GameReadings readings)
    {
        if (ChecklistBuilder.Read(() => ValorantSettings.Accounts(root)) is not { Count: > 0 } accounts)
            return null;
        var account = accounts[0];
        // The thread count only changes the multithreaded-rendering check, which shows only with Riot's whole minimum.
        var threads = ChecklistBuilder.Read(readings.Sources.Processor)?.LogicalProcessors ?? 0;
        if (ChecklistBuilder.Read(() => ValorantSettings.CheckRecorded(account, readings.Platform.Facts, threads)) is not { } checks)
            return null;
        var recorded = checks.Where(IsRecorded).ToList();
        // Both driver rows read one snapshot of the driver settings, and only when a row needs a driver value.
        var driver = new Lazy<NvidiaSnapshot?>(() => DriverSettings(readings.Platform));
        return new GameRows(account.ShortName, SettingRows(recorded, readings.Sources), new Dictionary<string, Func<ChecklistFinding?>>
        {
            [DriverVsyncId] = () => DriverVsync(recorded, driver),
            [LowLatencyId] = () => LowLatency(recorded, driver),
        });
    }

    /// <summary>A value read from the file that the game report judges; an informational result is not a task.</summary>
    private static bool IsRecorded(SettingCheck check) =>
        check.HasRecognizedValue && check.Status is CheckStatus.Good or CheckStatus.Change;

    private static SettingCheck? Recorded(IReadOnlyList<SettingCheck> recorded, string setting) =>
        recorded.FirstOrDefault(check => check.Setting == setting);

    private static List<GameSettingRow> SettingRows(IReadOnlyList<SettingCheck> recorded, IChecklistSources sources)
    {
        var rows = new List<GameSettingRow>();
        foreach (var check in recorded.Where(c => ChecklistSettings.Contains(c.Setting)))
        {
            if (check.Setting != Multithreaded)
                rows.Add(new(check));
            // Without Riot's minimum on this PC, the recommendation has no local evidence.
            else if (MultithreadedMinimum(sources) is { } minimum)
                rows.Add(new(check, minimum));
        }
        return rows;
    }

    /// <summary>
    /// The sentence establishing Riot's minimum for multithreaded rendering here: 8 logical processors, 8 GB of RAM and 2 GB
    /// of video memory on every graphics adapter, since nothing here says which one the game renders on. Null when a reading
    /// is missing or below it.
    /// </summary>
    private static string? MultithreadedMinimum(IChecklistSources sources)
    {
        if (ChecklistBuilder.Read(sources.Processor) is not { LogicalProcessors: >= MultithreadedThreads } cpu
            || ChecklistBuilder.Read(sources.Memory) is not { Count: > 0 } modules
            || ChecklistBuilder.Read(sources.GraphicsAdapters) is not { Count: > 0 } adapters)
            return null;
        var ram = modules.Aggregate(0UL, (sum, module) => sum + module.Bytes);
        var video = adapters.Min(a => a.DedicatedBytes);
        if (ram < MultithreadedRam || video < MultithreadedVideoMemory)
            return null;
        var videoMemory = adapters.Count == 1
            ? $"{Size(video)} of dedicated video memory"
            : $"at least {Size(video)} of dedicated video memory on every graphics adapter";
        return $"This PC meets Riot's minimum for it: {cpu.LogicalProcessors} logical processors, {Size(ram)} of RAM and {videoMemory}.";
    }

    private static ChecklistFinding? DriverVsync(IReadOnlyList<SettingCheck> recorded, Lazy<NvidiaSnapshot?> driver)
    {
        if (NvidiaValue(driver, VsyncMode.Id) is not { } vsync)
            return null;
        if (vsync == VsyncForceOff)
            return Ok("Off (driver override)");
        // A forced-on mode can be intentional; the checked desktop display is not necessarily the game's display.
        if (vsync != VsyncPassive || Recorded(recorded, "VSync") is not { } game)
            return null;
        return game.Status == CheckStatus.Good
            ? Ok("Use 3D app setting, and VALORANT's V-Sync is off")
            : Action("Use 3D app setting, but VALORANT's V-Sync is on",
                "Turn off V-Sync in VALORANT if you prefer less latency to tear prevention.");
    }

    private static ChecklistFinding? LowLatency(IReadOnlyList<SettingCheck> recorded, Lazy<NvidiaSnapshot?> driver)
    {
        if (Recorded(recorded, "NVIDIA Reflex") is not { } reflex)
            return null;
        if (reflex.Current is "On" or "On + Boost")
            return Ok($"Reflex {reflex.Current} in VALORANT", "When active in the game, Reflex takes priority over driver Low Latency Mode.");
        // PRERENDERLIMIT reads a queue limit, not the driver's undocumented Ultra setting.
        return NvidiaValue(driver, PreRenderLimit.Id) switch
        {
            0 => Action("Reflex Off, app-controlled driver queue", "Turn on Reflex in VALORANT."),
            1 => Ok("Reflex Off, driver queue limit: 1 frame"),
            _ => null,
        };
    }

    /// <summary>
    /// The value of a driver setting for VALORANT: from the profile of the game, then the selected global profile, then the
    /// base profile (<see cref="NvidiaAudit.EffectiveValue"/>). Null without an NVIDIA driver, when no profile in that chain
    /// stores the setting, and when the driver settings do not establish the profile of the game.
    /// </summary>
    private static uint? NvidiaValue(Lazy<NvidiaSnapshot?> driver, uint setting) =>
        driver.Value is { } snapshot ? NvidiaAudit.EffectiveValue(snapshot, GameExe, setting)?.Value : null;

    /// <summary>One read of the driver settings, which changes nothing; null without an NVIDIA driver.</summary>
    private static NvidiaSnapshot? DriverSettings(PlatformContext platform) =>
        platform.Nvidia.IsAvailable() ? NvidiaAudit.Read(platform.Nvidia, customized: false) : null;

    private static ChecklistFinding Ok(string detected, string? note = null) => new(ChecklistStatus.Ok, detected, note);

    private static ChecklistFinding Action(string detected, string? note = null) => new(ChecklistStatus.Action, detected, note);

    private static string Size(ulong bytes) => bytes >= Gib
        ? $"{(bytes / (double)Gib).ToString("0.#", CultureInfo.InvariantCulture)} GB"
        : $"{bytes / Mib} MB";
}
