using System.Text.RegularExpressions;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Games;

/// <summary>The registry of game modules: a new game adds its module's line to <see cref="All"/>.</summary>
public static partial class GameModules
{
    /// <summary>VALORANT, then two games Zeroframe supports only with game sessions.</summary>
    public static IReadOnlyList<IGameModule> All { get; } =
    [
        ValorantModule.Instance,
        new SessionOnlyGame("r6", "Rainbow Six Siege", "RainbowSix.exe"),
        new SessionOnlyGame("lol", "League of Legends", "League of Legends.exe"),
    ];

    /// <summary>The facts of the games installed here (<see cref="GameDetection.Fact"/>), in registry order.</summary>
    public static IReadOnlyList<string> InstalledFacts(IRegistry registry) =>
        [.. All.Select(m => m.Detection).OfType<GameDetection>().Where(d => d.IsInstalled(registry)).Select(d => d.Fact)];

    /// <summary>
    /// Every module's <see cref="IGameModule.Processes"/>, in registry order: what the core display and driver changes wait
    /// for, since a display mode change reaches a running game and a driver install restarts a device under it.
    /// </summary>
    public static IReadOnlyList<string> Processes =>
        [.. All.SelectMany(m => m.Processes).Distinct(StringComparer.OrdinalIgnoreCase)];

    /// <summary>
    /// Each module that reads settings, in registry order, with its settings folder in the profile of the account this
    /// process runs as.
    /// </summary>
    public static IReadOnlyList<GameSettingsFolder> SettingsFolders() =>
    [
        .. All.Select(m => m.Settings is { } settings ? new GameSettingsFolder(m, Environment.ExpandEnvironmentVariables(settings.Root)) : null)
            .OfType<GameSettingsFolder>(),
    ];

    /// <summary>Whether <paramref name="id"/> is lowercase words of letters and digits joined by single dashes.</summary>
    public static bool IsId(string id) => IdPattern().IsMatch(id);

    /// <summary>
    /// Why <paramref name="modules"/> can't share a namespace whose core names are <paramref name="reserved"/>: an id that
    /// isn't <see cref="IsId"/>, a core name, or two modules with one id. The namespace's owner passes its own core names
    /// only, never names the modules contribute, and refuses to run on any refusal. Empty when there is none.
    /// </summary>
    public static IReadOnlyList<string> Refusals(IReadOnlyList<IGameModule> modules, IReadOnlySet<string> reserved) =>
        Refusals([.. modules.Select(m => m.Id)], reserved);

    /// <summary>
    /// Why games with <paramref name="ids"/> can't share a namespace whose core names are <paramref name="reserved"/>, for a
    /// namespace that keeps only its games' ids (<see cref="Refusals(IReadOnlyList{IGameModule}, IReadOnlySet{string})"/>).
    /// </summary>
    public static IReadOnlyList<string> Refusals(IReadOnlyList<string> ids, IReadOnlySet<string> reserved)
    {
        var refusals = new List<string>();
        foreach (var id in ids)
        {
            if (!IsId(id))
                refusals.Add($"{id}: a game module's id is lowercase words with dashes");
            if (reserved.Contains(id))
                refusals.Add($"{id}: a core name, never a game module's id");
        }
        foreach (var id in ids.GroupBy(id => id, StringComparer.Ordinal).Where(g => g.Count() > 1).Select(g => g.Key))
            refusals.Add($"{id}: two game modules have this id");
        return refusals;
    }

    [GeneratedRegex("^[a-z0-9]+(-[a-z0-9]+)*$")]
    private static partial Regex IdPattern();
}
