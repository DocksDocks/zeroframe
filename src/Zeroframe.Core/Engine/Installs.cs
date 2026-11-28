using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

/// <summary>What a pending driver install puts on the PC, as the question before a run lists it.</summary>
/// <param name="Name">The driver, e.g. "AMD PSP driver".</param>
/// <param name="Signer">Who signed the drivers these devices run now; the new package's signature isn't read here.</param>
/// <param name="Source">
/// Where the run takes it from: Windows Update, or when it offers nothing newer the Update Catalog package the list pins.
/// </param>
/// <param name="Current">The device's driver now, with its provider, e.g. "4.13.0.0 (Advanced Micro Devices Inc.)".</param>
/// <param name="Target">E.g. "5.17.0.0 or newer": from there the driver counts as in place.</param>
/// <param name="Expected">
/// The version Zeroframe's list was checked with, and where it came from; the run takes what Windows Update offers then,
/// or the pin.
/// </param>
/// <param name="Download">Its size in the Microsoft Update Catalog, which a pinned package's exact size matches.</param>
/// <param name="Restart">The device switches to the new driver at the next restart of Windows.</param>
/// <param name="MayRestart">A restart only if Windows Update or pnputil asks for one.</param>
/// <param name="StaysOnUndo">A security fix, which undo leaves installed (<see cref="DriverUndo.Keep"/>).</param>
/// <param name="UndoNote">What undo does with it, as a sentence.</param>
/// <param name="Disruption">What stops working while it installs, without a full stop; null when nothing does.</param>
/// <param name="CloseFirst">Games running now that must close first, as installing restarts the device.</param>
/// <param name="Recheck">Titles of the tweaks a new driver may reset, which Zeroframe checks again after it.</param>
public sealed record PackagePreview(string Name, string Publisher, string Signer, string Source, string Current, string Target,
    string Expected, string Download, string Licence, bool Restart, bool MayRestart, bool StaysOnUndo, string UndoNote,
    string? Disruption, IReadOnlyList<string> CloseFirst, IReadOnlyList<string> Recheck);

/// <summary>The installs a run would make, for the CLI and the app to list before the user confirms them.</summary>
public static class Installs
{
    public const string Licence = "No licence to accept: Zeroframe skips any update that asks for one.";

    /// <summary>
    /// The source of a driver whose list entry pins an Update Catalog package. Whether something manages the PC's updates is
    /// read only when the install runs, so the condition is named here.
    /// </summary>
    public const string WindowsUpdateOrCatalog =
        "Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC";

    /// <summary>The source of a driver from Windows Update only.</summary>
    public const string WindowsUpdateOnly = "Windows Update (optional driver)";

    /// <summary>The tweak downloads and installs software (<see cref="IInstallOperation"/>).</summary>
    public static bool Any(Tweak tweak) => tweak.Operations.Any(op => op is IInstallOperation);

    /// <summary>
    /// What the report's pending driver install puts on the PC, from Zeroframe's list and the evaluation; null when it
    /// installs nothing. Never asks Windows Update or the Update Catalog: which one the driver comes from is known only
    /// when the install runs.
    /// </summary>
    public static PackagePreview? Preview(TweakReport report, TweakCatalog catalog, IProcesses processes)
    {
        if (report.Pending.FirstOrDefault(o => o.Operation is DriverUpdateOp) is not { Operation: DriverUpdateOp op } pending
            || DriverUpdates.Find(op.Driver) is not { } driver)
            return null;
        var keep = driver.Undo == DriverUndo.Keep;
        return new PackagePreview(driver.Name, driver.Publisher, DriverUpdates.Signer, driver.Catalog.Count > 0 ? WindowsUpdateOrCatalog : WindowsUpdateOnly,
            pending.Evaluation.Current, pending.Evaluation.Target, driver.Expected, driver.Download, Licence,
            Restart: driver.Restart == DriverRestart.Required,
            MayRestart: driver.Restart == DriverRestart.IfWindowsAsks,
            StaysOnUndo: keep,
            UndoNote: keep ? $"Stays installed on undo: {driver.KeepReason}." : "Undo takes it off and puts back the driver it replaced.",
            Disruption: driver.ClassGuid == DriverUpdates.Net ? "The network drops for a few seconds" : null,
            // By name only, as the handler checks them.
            CloseFirst: [.. op.RequiresClosed.Where(processes.IsRunning)],
            Recheck: [.. driver.Recheck.Select(id => catalog.Find(id)?.Title).OfType<string>()]);
    }

    /// <summary>The install as one line, as the CLI lists it before asking.</summary>
    public static string Line(PackagePreview p) => string.Join(" ", new[]
    {
        $"{p.Name} ({p.Publisher}): {p.Current} now -> {p.Target}, expected {p.Expected}, {p.Download} from {p.Source}.",
        p.Restart ? "Needs a restart." : p.MayRestart ? "May need a restart." : null,
        p.Disruption is { } stops ? stops + "." : null,
        p.StaysOnUndo ? "Stays installed on undo." : "Undo takes it off.",
    }.OfType<string>());
}
