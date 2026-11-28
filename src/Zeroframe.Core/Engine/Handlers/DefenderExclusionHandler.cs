using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Path">The folder, as Zeroframe adds it.</param>
/// <param name="Existed">Defender excluded the folder already, so undo leaves the exclusion.</param>
public sealed record DefenderExclusionSnapshot(string Path, bool Existed);

/// <summary>
/// Excludes the "Riot Games" folder VALORANT is installed in from Microsoft Defender Antivirus's scheduled, on-demand and
/// real-time scans. Other exclusions, real-time protection and every other Defender setting stay as they are. Game policy:
/// an exclusion lowers Defender's coverage, so this handler, its operation and <see cref="ExcludedGame"/> stay in core
/// beside <see cref="Guardrails.DefenderExclusionProblem"/>, and no game module adds one.
/// </summary>
public sealed class DefenderExclusionHandler(PlatformContext platform) : OperationHandler<DefenderExclusionOp, DefenderExclusionSnapshot>(platform)
{
    /// <summary>
    /// The Riot Client's entry for VALORANT's live patchline under the Uninstall key (Settings > Apps > Installed apps),
    /// written for the account that installed the game.
    /// </summary>
    internal const string ValorantUninstallKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\Riot Game valorant.live";

    /// <summary>TPExclusions = 1 here means tamper protection guards exclusions: only the organization's Intune or Configuration Manager changes them.</summary>
    internal const string DefenderFeaturesKey = @"SOFTWARE\Microsoft\Windows Defender\Features";

    public override string Describe(DefenderExclusionOp op) => $"Defender exclusion: the {Guardrails.RiotGamesFolder} folder VALORANT is in";

    public override OpEvaluation Evaluate(DefenderExclusionOp op)
    {
        if (Platform.Registry.Get(RegHive.HKLM, DefenderFeaturesKey, "TPExclusions")?.ToNative() is 1u)
            return OpEvaluation.NotApplicable("Your organization manages Defender's exclusions");
        var (folder, why) = Resolve();
        if (folder is null)
            return OpEvaluation.NotApplicable(why!);
        var excluded = Listed(folder) is not null;
        return OpEvaluation.Of(excluded, excluded ? folder : "not excluded", folder);
    }

    public override DefenderExclusionSnapshot Capture(DefenderExclusionOp op)
    {
        var folder = Required();
        return new(folder, Listed(folder) is not null);
    }

    public override void Apply(DefenderExclusionOp op)
    {
        var folder = Required();
        if (Listed(folder) is not null)
            return;
        Platform.Defender.AddPath(folder);
        // Organization policy can keep local exclusions out (DisableLocalAdminMerge) without the cmdlet failing.
        if (Listed(folder) is null)
            throw new InvalidOperationException($"Defender didn't keep the exclusion for {folder}.");
    }

    // Only the exclusion Zeroframe added: one the user had before stays. Removed as Defender lists it, in case its letter
    // case or a trailing backslash differs.
    public override void Restore(DefenderExclusionOp op, DefenderExclusionSnapshot snapshot)
    {
        if (!snapshot.Existed && Listed(snapshot.Path) is { } listed)
            Platform.Defender.RemovePath(listed);
    }

    private string? Listed(string folder) =>
        Platform.Defender.GetPaths().FirstOrDefault(p => p.TrimEnd('\\').Equals(folder, StringComparison.OrdinalIgnoreCase));

    private string Required()
    {
        var (folder, why) = Resolve();
        return folder ?? throw new InvalidOperationException(why);
    }

    /// <summary>The "Riot Games" folder VALORANT is installed in, or null and why there's none to exclude.</summary>
    private (string? Folder, string? Why) Resolve()
    {
        // The Riot Client writes forward slashes: "D:/Riot Games/VALORANT/live".
        if (Platform.Registry.Get(RegHive.HKCU, ValorantUninstallKey, "InstallLocation")?.ToNative() is not string location
            || location.Trim().Replace('/', '\\').TrimEnd('\\') is not { Length: > 0 } install)
            return (null, "VALORANT isn't installed for this account");
        var parts = install.Split('\\');
        var at = Array.FindLastIndex(parts, p => p.Equals(Guardrails.RiotGamesFolder, StringComparison.OrdinalIgnoreCase));
        if (at < 1)
            return (null, $"VALORANT is in {install}, not in a {Guardrails.RiotGamesFolder} folder");
        var folder = string.Join('\\', parts[..(at + 1)]);
        return Guardrails.DefenderExclusionProblem(folder, install) is { } problem ? (null, problem) : (folder, null);
    }
}
