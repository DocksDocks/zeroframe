using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Games;

/// <summary>
/// A game Zeroframe supports. Its code and data live in its own folder under <c>Games</c>, and <see cref="GameModules.All"/>
/// lists it; nothing else in Zeroframe names the game. A part the game lacks is null or empty.
/// </summary>
public interface IGameModule
{
    /// <summary>
    /// Lowercase words with dashes (<see cref="GameModules.IsId"/>): the game's part of its tweak, checklist and session ids,
    /// its CLI verb, and never a core name of those namespaces (<see cref="GameModules.Refusals(IReadOnlyList{IGameModule}, IReadOnlySet{string})"/>).
    /// </summary>
    string Id { get; }

    /// <summary>The game's name as its maker writes it.</summary>
    string Name { get; }

    /// <summary>How Zeroframe tells the game is installed; null when it can't.</summary>
    GameDetection? Detection { get; }

    /// <summary>
    /// The game's processes and its launcher's, which must be closed before Zeroframe changes the display or a driver; empty
    /// for none.
    /// </summary>
    IReadOnlyList<string> Processes { get; }

    /// <summary>The game's settings files, which Zeroframe reads; null when it reads none.</summary>
    GameSettings? Settings { get; }

    /// <summary>The game session its start opens; null when it opens none.</summary>
    GameSession? Session { get; }
}

/// <summary>
/// What opens a game session (<see cref="Sessions.SessionCatalog"/>), and the session's actions on for the game until the user
/// switches them; the others start off. Its key is the game's id.
/// </summary>
/// <param name="exe">The game's process image name, whose start opens a session.</param>
public sealed class GameSession(string exe)
{
    public string Exe { get; } = exe;

    /// <summary>
    /// The game's launcher and anti-cheat processes: a session never opens on them, so no game's <see cref="Exe"/> is one.
    /// </summary>
    public IReadOnlyList<string> NeverOpen { get; init; } = [];

    /// <summary>The ids of the session actions on for this game until the user switches them.</summary>
    public IReadOnlyList<string> DefaultActions { get; init; } = [];
}

/// <summary>How Zeroframe tells a game is installed, and the fact that says so.</summary>
public sealed class GameDetection(string gameId, Func<IRegistry, bool> isInstalled)
{
    /// <summary>
    /// <c>app.&lt;id&gt;</c>: the platform's facts hold it while the game is installed, and the game's Setup tweaks name it in
    /// <c>appliesWhen</c>.
    /// </summary>
    public string Fact { get; } = $"app.{gameId}";

    /// <summary>Whether the game is installed, read from the registry alone.</summary>
    public bool IsInstalled(IRegistry registry) => isInstalled(registry);
}

/// <summary>
/// A game's settings files: where they are, the fact that says they were read, the rows they give the checklist and what
/// <c>zeroframe &lt;id&gt;</c> reports of them.
/// </summary>
/// <param name="root">
/// The folder that holds them in an account's profile, with the environment variables that locate the profile, such as
/// <c>%LOCALAPPDATA%</c>.
/// </param>
public sealed class GameSettings(string gameId, string root, IGameChecklist checklist, IGameReport report)
{
    /// <summary>
    /// <c>game.&lt;id&gt;.settings</c>: a checklist build holds it once it read an account's settings in this account's
    /// profile, and the rows that compare with them name it in <c>appliesWhen</c>. Never a platform fact: the settings files
    /// outlive the game.
    /// </summary>
    public string Fact { get; } = $"game.{gameId}.settings";

    /// <summary>The settings folder, environment variables unexpanded (<see cref="GameModules.SettingsFolders"/> expands them).</summary>
    public string Root { get; } = root;

    /// <summary>The rows the settings give the checklist.</summary>
    public IGameChecklist Checklist { get; } = checklist;

    /// <summary>What <c>zeroframe &lt;id&gt;</c> and its capture read of the settings.</summary>
    public IGameReport Report { get; } = report;
}

/// <summary>A game and the folder of its settings (<see cref="GameSettings.Root"/>) in the profile of the account Zeroframe runs as.</summary>
public sealed record GameSettingsFolder(IGameModule Game, string Root);

/// <summary>
/// What <c>zeroframe &lt;id&gt;</c> says of a game's settings, and what its <c>capture</c> saves for <c>diff</c>
/// (<see cref="GameCapture.Diff"/>).
/// </summary>
public interface IGameReport
{
    /// <summary>
    /// One account's settings in <paramref name="root"/> against the competitive ones, and how to change them;
    /// <see cref="NoSettings"/> alone when the folder holds none.
    /// </summary>
    /// <param name="account">The start of the account's id; null for the account that played last.</param>
    /// <param name="facts">This PC's facts: which advice and which of Setup's tweaks apply.</param>
    /// <param name="otherAccount">
    /// The account Zeroframe runs as when it isn't the signed-in user's: <paramref name="root"/> is in that account's profile
    /// then, so every line that reads it says whose it is, and Setup, which leaves user tweaks out then, isn't offered.
    /// </param>
    /// <exception cref="UnknownAccountException">No account's id starts with <paramref name="account"/>.</exception>
    IReadOnlyList<string> Lines(string root, string? account, IReadOnlySet<string> facts, TweakCatalog catalog, OtherAccount? otherAccount);

    /// <summary>What <paramref name="command"/> says when this account's profile holds none of the game's settings.</summary>
    string NoSettings(OtherAccount? otherAccount, string command);

    /// <summary>The line after a capture: how to change the settings that <paramref name="diff"/>, the command, then lists.</summary>
    string AfterCapture(string diff);

    /// <summary>Every key of every settings file in <paramref name="root"/>.</summary>
    GameCapture Capture(string root);
}

/// <summary>A report asked for an account the settings folder doesn't hold; the message names the ones it does.</summary>
public sealed class UnknownAccountException(string message) : Exception(message);
