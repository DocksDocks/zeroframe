using Zeroframe.Core.Games;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Checklist;

/// <summary>
/// The rows a game's settings give the checklist (<see cref="GameSettings.Checklist"/>): one per setting in the game's own
/// section, and rows of core sections that compare a PC setting with the game's. <see cref="ChecklistBuilder"/> shows each
/// where its entry's <c>appliesWhen</c> holds; a written entry names the game's settings fact.
/// </summary>
public interface IGameChecklist
{
    /// <summary>
    /// The id of every row it can give: <c>&lt;game id&gt;.&lt;setting&gt;</c> (<see cref="ChecklistBuilder.SettingId"/>) for
    /// its settings, and its rows in core sections, whose text is written in the game's <c>&lt;id&gt;.checklist.json</c>.
    /// </summary>
    IReadOnlyCollection<string> Ids { get; }

    /// <summary>
    /// The rows for the settings of the account that played last in <paramref name="root"/>; null when none can be read.
    /// </summary>
    GameRows? Read(string root, GameReadings readings);
}

/// <summary>What a game's rows read beside its settings files: the PC's facts and devices, and the checklist's sources.</summary>
public sealed record GameReadings(PlatformContext Platform, IChecklistSources Sources)
{
    /// <summary>
    /// The NVIDIA driver settings, read at most once for the build that made these readings, and only when a row needs them;
    /// null without an NVIDIA driver. The core rows and the game rows of one build share this read.
    /// </summary>
    public Lazy<NvidiaSnapshot?> Nvidia { get; } =
        new(() => Platform.Nvidia.IsAvailable() ? NvidiaAudit.Read(Platform.Nvidia, customized: false) : null);
}

/// <summary>A game's rows for the settings of one account.</summary>
/// <param name="Account">How the report names the account (<see cref="ChecklistGame.Account"/>).</param>
/// <param name="Settings">The rows of the game's own section, in the order the game checks its settings.</param>
/// <param name="Checks">The checks of its rows in core sections, by id.</param>
public sealed record GameRows(string Account, IReadOnlyList<GameSettingRow> Settings, IReadOnlyDictionary<string, Func<ChecklistFinding?>> Checks);

/// <summary>A setting read from the game's files whose value the game's advice judges: good, or to change.</summary>
/// <param name="Evidence">The sentence of local evidence the advice needs on this PC, shown in the row's note; null when it needs none.</param>
public sealed record GameSettingRow(SettingCheck Check, string? Evidence = null);
