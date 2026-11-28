using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Games.Valorant;

/// <summary>VALORANT, Riot Games' shooter, the first game module.</summary>
public sealed class ValorantModule : IGameModule
{
    private const string GameId = "valorant";

    /// <summary>Vanguard's service: Riot installs it with the game, which doesn't start without it.</summary>
    private const string VanguardService = @"SYSTEM\CurrentControlSet\Services\vgc";

    public static ValorantModule Instance { get; } = new();

    private ValorantModule() { }

    public string Id => GameId;

    public string Name => "VALORANT";

    /// <summary>Installed while Vanguard's service is registered.</summary>
    public GameDetection Detection { get; } = new(GameId, registry => registry.KeyExists(RegHive.HKLM, VanguardService));

    /// <summary>The game, the stub that starts it, and the Riot Client's two processes.</summary>
    public IReadOnlyList<string> Processes { get; } = ["VALORANT-Win64-Shipping", "VALORANT", "Riot Client", "RiotClientServices"];

    /// <summary>
    /// The account settings <see cref="ValorantSettings"/> reads, the checklist rows of <see cref="ValorantChecklist"/> and the
    /// report of <see cref="ValorantReport"/>.
    /// </summary>
    public GameSettings Settings { get; } =
        new(GameId, ValorantSettings.ConfigRoot, new ValorantChecklist(GameId), new ValorantReport(GameId));

    /// <summary>
    /// The game's own process opens a session; Riot's launcher and Vanguard's processes never do. The power plan, Tailscale
    /// and Parsec's service are on until the user switches them.
    /// </summary>
    public GameSession Session { get; } = new("VALORANT-Win64-Shipping.exe")
    {
        NeverOpen = ["RiotClientServices.exe", "VALORANT.exe", "vgc.exe", "vgtray.exe"],
        DefaultActions = [SessionCatalog.PowerPlan, SessionCatalog.Tailscale, SessionCatalog.ParsecService],
    };
}
