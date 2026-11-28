using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;

namespace Zeroframe.Core.Games.Valorant;

/// <summary>
/// <c>zeroframe valorant</c>: one account's settings against the competitive ones, and how to change them; its capture
/// saves the config folder's .ini files.
/// </summary>
internal sealed class ValorantReport(string gameId) : IGameReport
{
    private readonly string _command = $"zeroframe {gameId}";

    public IReadOnlyList<string> Lines(string root, string? account, IReadOnlySet<string> facts, TweakCatalog catalog, OtherAccount? otherAccount)
    {
        var accounts = ValorantSettings.Accounts(root);
        if (accounts.Count == 0)
            return [NoSettings(otherAccount, _command)];
        var shown = account is null ? accounts[0]
            : accounts.FirstOrDefault(a => a.Id.StartsWith(account, StringComparison.OrdinalIgnoreCase))
                ?? throw new UnknownAccountException(NoAccount(account, accounts, otherAccount));
        var checks = ValorantSettings.Check(shown, facts, Environment.ProcessorCount);

        var lines = new List<string>();
        if (otherAccount is { } other)
            lines.Add(other.GameSettingsHeading("VALORANT"));
        lines.Add($"VALORANT settings, account {shown.ShortName} (last saved {shown.LastPlayed:yyyy-MM-dd HH:mm})");
        var others = accounts.Where(a => a != shown).Select(a => a.ShortName).ToList();
        if (others.Count > 0)
            lines.Add($"Other accounts: {string.Join(", ", others)}. Settings are per account; see one with --account <id>.");
        lines.Add("");
        foreach (var c in checks)
        {
            var mark = c.Status switch { CheckStatus.Good => "ok", CheckStatus.Change => "!", CheckStatus.Info => "i", _ => "?" };
            var advice = c.Status switch
            {
                CheckStatus.Change or CheckStatus.Unknown => $"; set {c.Recommended} in {c.Where}",
                CheckStatus.Info when c.Recommended.Length > 0 => $" (best: {c.Recommended})",
                _ => "",
            };
            lines.Add($"  {mark,-3}{c.Setting,-25}{c.Current}{advice}");
            if (c.Note is not null)
                lines.Add($"     {c.Note}");
        }

        lines.Add("");
        lines.AddRange(Advice(checks, catalog, facts, otherAccount));
        return lines;
    }

    public string NoSettings(OtherAccount? otherAccount, string command) => otherAccount is { } other
        ? $"No VALORANT settings in the profile of {other.Profile}. {other.AsSignedIn(command)}"
        : "No VALORANT settings found. Start VALORANT and sign in once.";

    /// <summary>VALORANT saves a setting as soon as it changes in the menu, so a capture works while the game runs.</summary>
    public string AfterCapture(string diff) => $"Now change settings in VALORANT (it saves them right away) and run: {diff}";

    /// <summary>Every settings file but the crash reporter's.</summary>
    public GameCapture Capture(string root) => GameCapture.OfIniFiles(root, "CrashReportClient");

    private string NoAccount(string wanted, IReadOnlyList<ValorantAccount> accounts, OtherAccount? otherAccount)
    {
        var names = string.Join(", ", accounts.Select(a => a.ShortName));
        return otherAccount is { } other
            ? $"No account \"{wanted}\" in the VALORANT settings of {other.Profile}. Accounts there: {names}. {other.AsSignedIn(_command)}"
            : $"No account \"{wanted}\". Accounts: {names}.";
    }

    /// <summary>
    /// The report's closing lines: how to change what the report flags. Setup is named only for a tweak the engine makes here
    /// (<see cref="TweakEngine.Makes"/>): the game's tweaks need Vanguard's service, and they are user tweaks, which a run as
    /// another account leaves out.
    /// </summary>
    internal static IReadOnlyList<string> Advice(IReadOnlyList<SettingCheck> checks, TweakCatalog catalog, IReadOnlySet<string> facts,
        OtherAccount? otherAccount)
    {
        var changed = checks.Where(c => c.Status == CheckStatus.Change).ToList();
        bool BySetup(SettingCheck c, OtherAccount? runsAs) =>
            c.Tweak is { } id && catalog.Find(id) is { } tweak && TweakEngine.Makes(tweak, facts, runsAs);
        var lines = new List<string>();
        if (changed.Any(c => BySetup(c, otherAccount)))
            lines.Add("Zeroframe sets display mode and VSync: close VALORANT and the Riot Client, then run zeroframe setup as admin.");
        var byHand = changed.Where(c => c.Tweak is not null && !BySetup(c, otherAccount)).ToList();
        if (byHand.Count > 0)
        {
            // The account is the reason only when Setup would set them as the signed-in user.
            lines.Add(otherAccount is { } other && byHand.All(c => BySetup(c, runsAs: null))
                ? $"Zeroframe's setup leaves these out while it runs as {other.RunsAs}, so change them in game:"
                : "Zeroframe's setup doesn't set these on this PC, so change them in game:");
            lines.AddRange(byHand.Select(c => $"  In VALORANT: Settings > {c.Where} > {c.Setting} > {c.Recommended}."));
        }
        if (changed.Any(c => c.Tweak is null))
            lines.Add("! settings follow your Riot account, so change them in game: Zeroframe only reads that file.");
        if (checks.Any(c => c.Status == CheckStatus.Unknown))
            lines.Add("? settings aren't in the file, so the game uses its default; check them in game.");
        return lines;
    }
}
