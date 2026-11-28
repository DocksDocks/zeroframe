using Zeroframe.Core.Model;

namespace Zeroframe.Core.Engine;

/// <summary>
/// Zeroframe runs elevated as another account than the user signed in to its session. On a PC whose user isn't an
/// administrator, UAC asks for an administrator's name and password, and the elevated app or CLI then runs as that
/// administrator: HKEY_CURRENT_USER and %LOCALAPPDATA% are theirs, not the signed-in user's. An engine with an
/// <see cref="TweakEngine.OtherAccount"/> therefore leaves user tweaks out (<see cref="LeavesOut(TweakReport)"/>), and the undo of an app's
/// removal, and makes the machine's changes as usual. Undo leaves per-user changes to the account that made them whoever runs
/// it (<see cref="TweakEngine.Revert(JournalBatch, RevertOptions, Action{string}?)"/>). Making them for the signed-in user
/// instead would take a channel that carries commands to a process of theirs, which Zeroframe's pipe never does (M4 design
/// §4), and writing their profile by its path would be guessing.
/// </summary>
/// <param name="RunsAs">The account Zeroframe runs as, as Windows names it ("PC\admin").</param>
/// <param name="SignedIn">The account signed in to Zeroframe's session.</param>
public sealed record OtherAccount(string RunsAs, string SignedIn)
{
    /// <summary>Why a per-user change is left out.</summary>
    public string Message => $"Zeroframe runs as {RunsAs}, not {SignedIn}: your own settings would change in the wrong account.";

    /// <summary>
    /// Why a user tweak is left out when its copies for new accounts were asked for (<see cref="ApplyOptions.NewUsers"/>): they
    /// go with it, since History and DriftGuard count a tweak as made once its own changes are.
    /// </summary>
    public string WithNewAccounts => $"{Message} Its copies for new accounts are left out with it.";

    /// <summary>
    /// Why the undo of an app's removal is left out: Windows registers an app again only for the account that asks
    /// (Add-AppxPackage -Register), so it would come back for this one.
    /// </summary>
    public string AppMessage => $"Zeroframe runs as {RunsAs}, not {SignedIn}: the app would come back for {RunsAs} only.";

    /// <summary>The tweak changes the signed-in user's own settings, so a run as another account leaves it out.</summary>
    public static bool LeavesOut(Tweak tweak) => tweak.Scope == TweakScope.User;

    /// <summary>The tweak changes the signed-in user's own settings, so it is left out; one that doesn't apply here is just that.</summary>
    public static bool LeavesOut(TweakReport report) => LeavesOut(report.Tweak) && report.State != TweakState.NotApplicable;

    /// <summary>What the app's overview and the CLI say once.</summary>
    public string Notice =>
        $"Zeroframe runs as {RunsAs}, not {SignedIn}, so your own settings are left out: they would change in {RunsAs}'s profile. Machine settings apply as usual.";

    /// <summary>
    /// Whose profile a game's settings are read from: "PC\admin, the account Zeroframe runs as, not of PC\player".
    /// </summary>
    public string Profile => $"{RunsAs}, the account Zeroframe runs as, not of {SignedIn}";

    /// <summary>The line that heads what Zeroframe reads of <paramref name="game"/>'s settings in <see cref="Profile"/>.</summary>
    public string GameSettingsHeading(string game) => $"These are the {game} settings of {Profile}.";

    /// <summary>How the signed-in user gets <paramref name="command"/> to read their own profile.</summary>
    public string AsSignedIn(string command) => $"For {SignedIn}'s, run {command} in a terminal that isn't elevated, as {SignedIn}.";

    /// <summary>
    /// The other account when the process's SID isn't that of its session's user; null when they're the same, or when Windows
    /// doesn't say who is signed in.
    /// </summary>
    public static OtherAccount? Find(string processSid, string processName, string? sessionSid, string? sessionName) =>
        sessionSid is null || string.Equals(processSid, sessionSid, StringComparison.OrdinalIgnoreCase)
            ? null
            : new OtherAccount(processName, sessionName ?? sessionSid);
}
