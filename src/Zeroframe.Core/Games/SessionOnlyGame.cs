namespace Zeroframe.Core.Games;

/// <summary>
/// A game that only opens a game session: Zeroframe doesn't detect it, read its settings or change anything of it, and
/// its session's actions start off. Its process is still one the core display and driver changes wait for.
/// </summary>
/// <param name="exe">The game's process image name, whose start opens a session.</param>
public sealed class SessionOnlyGame(string id, string name, string exe) : IGameModule
{
    public string Id => id;

    public string Name => name;

    public GameDetection? Detection => null;

    /// <summary>The game's process by name without ".exe", as a process snapshot lists it.</summary>
    public IReadOnlyList<string> Processes { get; } = [Path.GetFileNameWithoutExtension(exe)];

    public GameSettings? Settings => null;

    public GameSession Session { get; } = new(exe);
}
