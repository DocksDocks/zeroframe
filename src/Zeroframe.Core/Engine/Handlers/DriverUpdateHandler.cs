using System.Security;
using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Engine.Handlers;

/// <summary>A driver package as a device ran it.</summary>
/// <param name="PublishedName">Its INF in %windir%\INF, e.g. oem14.inf.</param>
/// <param name="PackageId">Its driver store folder, which stays the same where oem numbers don't.</param>
public sealed record DriverPackage(string PublishedName, string PackageId, string OriginalInf, string? Version, DateOnly? Date, string? Provider);

/// <summary>The one update Windows Update offered, which Zeroframe installs.</summary>
public sealed record OfferRecord(string UpdateId, int Revision, string Title, string HardwareId, string? Provider, DateOnly? Date);

/// <summary>Where a driver install got its package.</summary>
public enum DriverSource
{
    WindowsUpdate,
    /// <summary>The entry's pinned package from Microsoft's Update Catalog, installed with pnputil: Windows Update offered nothing newer.</summary>
    Catalog,
}

/// <summary>The Update Catalog package a driver install downloaded, as its pin names it.</summary>
/// <param name="Folder">Zeroframe's folder for the download and its files, which the install empties, and undo after a crash.</param>
/// <param name="Manifest">Every file in the folder, the cab too, as hashed right after expanding it; pnputil gets the package only while it matches.</param>
public sealed record CatalogRecord(string Url, string Sha256, string Inf, string Version, string Folder, PackageManifest? Manifest = null);

/// <param name="Verified">
/// Passed the install checks of the build that recorded it. New Windows Update installs also require the applicable
/// catalog's pinned Microsoft publisher and root. Undo preserves the recorded decision, not a fresh trust attestation.
/// </param>
/// <param name="Problem">The device's problem code right after the install; 14 while it waits for a restart.</param>
public sealed record InstalledDriver(DriverPackage Package, bool Verified, uint? Problem);

/// <param name="Previous">The package the device ran before, which undo puts back.</param>
/// <param name="StoreBefore">Package ids of every third party's package before the install: one that came after is the install's.</param>
/// <param name="Offer">Windows Update's update; null for a package from the Update Catalog.</param>
/// <param name="ExportInf">Drivers undo takes back only: Zeroframe's copy of <paramref name="Previous"/>, in case Windows drops it from the store.</param>
/// <param name="Installed">What the install put on the device; null in an entry saved before the install, and after one that waits for a restart.</param>
/// <param name="AwaitingRestart">The install finished, and the device switches to the driver at the next restart.</param>
/// <param name="Catalog">With <see cref="DriverSource.Catalog"/> only: the package, which undo checks against the entry's pins.</param>
/// <param name="NotInstalled">
/// The install ended without putting its package on the device, and none waits for a restart: whatever the device runs,
/// it isn't the install's. Without it or <see cref="Installed"/> and <see cref="AwaitingRestart"/>, the entry was saved
/// before the install, and a run that stopped there may have left one waiting.
/// </param>
/// <param name="InstallerRunning">pnputil outlasted Zeroframe's wait, which left it to finish: undo waits for it to end.</param>
/// <param name="Undone">
/// An undo removed the install's package but couldn't finish: the package id the device ran then, empty without a driver.
/// While the device still runs it, the next undo goes on from there.
/// </param>
/// <param name="KeptOnUndo">Undo left this security fix installed, as <see cref="DriverUndo.Keep"/> says.</param>
/// <param name="ExportManifest">
/// Every file of <paramref name="ExportInf"/>'s copy as hashed when it was made: pnputil gets the copy only while it holds
/// exactly these. Null in entries from builds before it, whose copy undo never uses.
/// </param>
public sealed record DriverUpdateSnapshot(string InstanceId, DriverPackage Previous, IReadOnlyList<string> StoreBefore, OfferRecord? Offer,
    string? ExportInf, DateTimeOffset At, InstalledDriver? Installed = null, bool AwaitingRestart = false,
    DriverSource Source = DriverSource.WindowsUpdate, CatalogRecord? Catalog = null, bool NotInstalled = false, bool InstallerRunning = false,
    string? Undone = null, bool KeptOnUndo = false, PackageManifest? ExportManifest = null);

/// <summary>
/// Installs a driver on Zeroframe's list (<see cref="DriverUpdates"/>) for its one device: the one update Windows Update
/// offers for it, never one that asks to accept a licence, or when Windows Update offers nothing newer, the entry's pinned
/// Update Catalog package, checked file by file before pnputil adds it. Evaluating reads only the device and the registry;
/// Capture searches and downloads, so a skip journals nothing. New Windows Update installs also check their installed
/// package's applicable catalog through offline signature verification. The journal records what the install put on the
/// device: undo preserves a recorded verified security fix, and otherwise removes the new package with pnputil, never
/// forced, once the old one is in the driver store, from Zeroframe's copy if Windows dropped it.
/// </summary>
public sealed class DriverUpdateHandler(PlatformContext platform)
    : OperationHandler<DriverUpdateOp, DriverUpdateSnapshot>(platform), IRecordingHandler
{
    /// <summary>CM_PROB_NEED_RESTART: the device works with its new driver after a restart.</summary>
    private const uint NeedsRestart = 14;
    // pnputil's ERROR_SUCCESS_REBOOT_REQUIRED, and ERROR_NO_MORE_ITEMS: no device took the driver, as it runs a better one.
    private const int RestartRequired = 3010;
    private const int NoDeviceTookIt = 259;

    // An Update Catalog package's place in its folder.
    private const string CabName = "package.cab";
    private const string FilesFolder = "files";

    internal const string WindowsUpdatePolicies = @"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
    /// <summary>
    /// The Update policies an MDM such as Intune set, as Windows applies them (Policy CSP Update). Any signed-in user can
    /// add or delete values here (INTERACTIVE has full control), so a value may only make Zeroframe refuse, and a missing
    /// one proves nothing. Never PolicyManager\default\Update: that holds the CSP's defaults on every PC, such as drivers
    /// from WSUS and the server "CorpWSUS".
    /// </summary>
    internal const string MdmUpdatePolicies = @"SOFTWARE\Microsoft\PolicyManager\current\device\Update";
    /// <summary>
    /// The update source per class of update that Windows Update resolved from Group Policy and MDM: 0 Windows Update, 1
    /// WSUS. Only administrators and SYSTEM can change it.
    /// </summary>
    internal const string UpdatePolicyState = @"SOFTWARE\Microsoft\WindowsUpdate\UpdatePolicy\PolicyState";
    private const string OptionalUpdates = "Settings > Windows Update > Advanced options > Optional updates";

    /// <summary>How long Windows gets to move the device to its new driver; less when the install says a restart does it.</summary>
    private static readonly TimeSpan SettleTime = TimeSpan.FromSeconds(60);
    private static readonly TimeSpan SettleBeforeRestart = TimeSpan.FromSeconds(10);

    public override string Describe(DriverUpdateOp op) =>
        DriverUpdates.Find(op.Driver) is { } driver
            ? $"Install {driver.Name} {driver.MinVersion} or newer from {(driver.Catalog.Count > 0 ? "Windows Update or Microsoft's Update Catalog" : "Windows Update")}"
                + (driver.Undo == DriverUndo.Keep ? " (stays installed on undo)" : "")
            : $"Install driver {op.Driver} from Windows Update";

    // The device and the registry only: this runs on every refresh, so it never asks Windows Update.
    public override OpEvaluation Evaluate(DriverUpdateOp op)
    {
        var driver = Entry(op);
        var (device, absent) = Device(driver);
        if (device is null)
            return OpEvaluation.NotApplicable(absent!);
        // Such as a PSP on Windows' placeholder, machine.inf (class System).
        if (SameClass(driver, device) == false)
            return OpEvaluation.NotApplicable($"Blocked: the device runs a {device.ClassName ?? "different"} driver");
        var target = $"{driver.MinVersion} or newer";
        var version = Parse(device.Version);
        var listed = DriverUpdates.Lists(driver, device.Provider);
        if (listed && AtFloor(driver, version))
            return OpEvaluation.Of(true, device.Version!, target, Notes(
                device.Problem == NeedsRestart ? "Restart Windows to finish installing it." : null,
                driver.Undo == DriverUndo.Keep ? $"Stays installed on undo: {driver.KeepReason}." : null));
        if (device.Problem == NeedsRestart)
            return OpEvaluation.Unknown("Restart Windows to finish installing its driver");
        if (listed && version is null)
            return OpEvaluation.Unknown("Windows doesn't report the driver's version");
        if (Blocker() is { } blocked)
            return OpEvaluation.NotApplicable(blocked);
        return OpEvaluation.Of(false, $"{device.Version ?? "no driver"} ({device.Provider ?? "no provider"})", target, Notes(
            listed ? driver.FloorNote : null,
            Running(op) is { } running ? $"Close {running} before applying." : null));
    }

    public override DriverUpdateSnapshot Capture(DriverUpdateOp op)
    {
        // Each refusal here comes before the engine journals anything.
        var driver = Entry(op);
        if (!Platform.IsElevated)
            throw new UnauthorizedAccessException("Installing a driver needs admin.");
        if (Platform.WindowsUpdate.RunsAsSystem)
            throw new InvalidOperationException(WindowsUpdateAgent.FromService);
        var (device, absent) = Device(driver);
        if (device is null)
            throw new InvalidOperationException(absent + ".");
        RequireClosed(op, "installing");
        if (Blocker() is { } blocked)
            throw new OperationSkippedException(blocked + ".");
        // A failed install rolls back, a security fix too, so the old package must be there to go back to.
        if (PackageOf(device) is not { } previous)
            throw new OperationSkippedException("The current driver's package isn't in Windows' driver store, so undo couldn't put it back. Zeroframe leaves it.");
        // Windows Update first; only when it offers nothing newer, the pinned Update Catalog package.
        var offer = Choose(driver, device);
        var catalog = offer is null ? Fetch(driver, device) : null;
        ExportedDriver? export = null;
        try
        {
            if (offer is { Downloaded: false })
                Unavailable(() => Platform.WindowsUpdate.Download(offer.UpdateId, offer.Revision));
            // An inbox package never leaves the store, so only a third party's needs a copy.
            if (driver.Undo == DriverUndo.RollBack && IsOem(previous.PublishedName))
            {
                try
                {
                    export = Platform.Drivers.Export(previous.PublishedName);
                }
                catch (Exception e) when (e is not OutOfMemoryException)
                {
                    throw new InvalidOperationException($"Couldn't save a copy of the current driver, so nothing was installed: {e.Message}", e);
                }
            }
            return new DriverUpdateSnapshot(device.InstanceId, Package(previous, device), [.. Platform.Drivers.Store().Select(p => p.PackageId)],
                offer is null ? null : new OfferRecord(offer.UpdateId, offer.Revision, offer.Title, offer.HardwareId!, offer.Provider, offer.Date),
                export?.Inf, DateTimeOffset.UtcNow, Source: catalog is null ? DriverSource.WindowsUpdate : DriverSource.Catalog, Catalog: catalog,
                ExportManifest: export?.Manifest);
        }
        // Nothing is journaled, so nothing would ever delete these folders later.
        catch (Exception) when (catalog is not null || export is not null)
        {
            if (catalog is not null)
                RemoveDownload(catalog.Folder);
            if (export is not null)
                RemoveExport(export.Inf);
            throw;
        }
    }

    /// <summary>
    /// Projects the recorded decision that an active security fix (<see cref="DriverUndo.Keep"/>) stays installed, without
    /// re-reading its catalog. Undo checks current trust only for an unrecorded install left by a crash or restart.
    /// </summary>
    public static bool StaysOnUndo(JournalEntry entry) =>
        entry.NeedsUndo && IsKeep(entry) && SnapshotOf(entry)?.Installed?.Verified == true;

    /// <summary>Undo left the entry's security fix installed on purpose: the entry is undone, but the driver stays.</summary>
    public static bool KeptOnUndo(JournalEntry entry) =>
        entry.Status == EntryStatus.Reverted && IsKeep(entry) && SnapshotOf(entry)?.KeptOnUndo == true;

    private static bool IsKeep(JournalEntry entry) => entry.Operation is DriverUpdateOp op && DriverUpdates.Find(op.Driver)?.Undo == DriverUndo.Keep;

    private static DriverUpdateSnapshot? SnapshotOf(JournalEntry entry)
    {
        try
        {
            return entry.Snapshot.Deserialize<DriverUpdateSnapshot>(ZeroframeJson.Options);
        }
        catch (JsonException)
        {
            return null;
        }
    }

    public override void Apply(DriverUpdateOp op) => throw new InvalidOperationException(NeedsSnapshot);

    public override void Restore(DriverUpdateOp op, DriverUpdateSnapshot snapshot) => throw new InvalidOperationException(NeedsSnapshot);

    private const string NeedsSnapshot = "A driver install needs its snapshot: the engine makes and undoes it as a recording handler.";

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured)
    {
        var op = (DriverUpdateOp)operation;
        var driver = Entry(op);
        var s = Read(captured);
        // A game started during the search or the download; nothing is installed yet.
        RequireClosed(op, "installing");
        if (s.Catalog is { } catalog)
            return InstallFromCatalog(driver, s, catalog);
        DriverInstallResult result;
        try
        {
            result = Platform.WindowsUpdate.Install(s.Offer!.UpdateId, s.Offer.Revision);
        }
        // Refused before installing, as Capture's checks would have: busy since, or no longer offered.
        catch (WindowsUpdateUnavailableException e) when (Platform.Drivers.Get(s.InstanceId) is { } device && OnPackage(device, s.Previous.PackageId))
        {
            throw new OperationSkippedException(e.Message);
        }
        return Settle(driver, s, result.RebootRequired, result.Succeeded ? null : WindowsUpdateErrors.Describe(result.HResult));
    }

    /// <summary>
    /// Adds the checked package to the store and installs it on the device (pnputil /add-driver /install), then deletes the
    /// download and its files. When no device takes it (259), the package comes back out of the store: on the device's old
    /// driver, the install is a skip, as when Windows Update offers nothing; on another, a failure that installed nothing.
    /// </summary>
    private AppliedChange InstallFromCatalog(AllowedDriver driver, DriverUpdateSnapshot s, CatalogRecord catalog)
    {
        // Capture's own record of the last pin; the folder too is checked again before pnputil gets a path in it, and pnputil
        // gets the files only while they are the ones Capture hashed.
        var (pin, manifest) = PinOf(driver, catalog) is { } pinned && pinned == driver.Catalog[^1] && IsCatalogFolder(catalog.Folder)
            && catalog.Manifest is { } files && MatchesPin(files, pinned)
            ? (pinned, files)
            : throw new InvalidOperationException(NotPinned);
        int code;
        var running = false;
        try
        {
            code = Platform.Drivers.StageAndInstall(Path.Combine(catalog.Folder, FilesFolder, pin.Inf), manifest);
        }
        // Left to finish: it still reads the files and may yet move the device, so undo waits for it and deletes them then.
        catch (TimeoutException e)
        {
            running = true;
            throw new RecordedFailureException(e.Message, Write(s with { InstallerRunning = true }));
        }
        finally
        {
            // pnputil copied the package into the store.
            if (!running)
                RemoveDownload(catalog.Folder);
        }
        if (code == NoDeviceTookIt)
        {
            var device = Platform.Drivers.Get(s.InstanceId);
            RemoveStaged(s, pin, device);
            if (device is not null && OnPackage(device, s.Previous.PackageId))
                throw new OperationSkippedException(
                    $"Windows Update doesn't offer a newer {driver.Name} for this PC, and Windows ranks the driver it has above the Update Catalog's; nothing was installed.");
            // Windows moved the device meanwhile, such as Windows Update's own install: never the install's, so undo leaves it.
            throw new RecordedFailureException(device is null
                    ? "The device went away while pnputil installed its driver; nothing was installed."
                    : $"Windows moved the device to another driver ({device.Version}) while pnputil ran; nothing was installed.",
                Write(s with { NotInstalled = true }));
        }
        return Settle(driver, s, code == RestartRequired, failure: null);
    }

    /// <summary>
    /// Waits for the device to move to the new driver and checks it is the listed one; a restart may finish it.
    /// <paramref name="failure"/> is the install's own error, null when it reports success.
    /// </summary>
    private AppliedChange Settle(AllowedDriver driver, DriverUpdateSnapshot s, bool rebootRequired, Exception? failure)
    {
        var device = Platform.Drivers.WaitFor(s.InstanceId, d => d is null || d.Problem == NeedsRestart || !OnPackage(d, s.Previous.PackageId),
            rebootRequired ? SettleBeforeRestart : SettleTime);
        if (device is null)
            throw new InvalidOperationException($"The device went away while {Installer(s)} installed its driver. Undo once it's back.");
        if (OnPackage(device, s.Previous.PackageId))
        {
            var waits = rebootRequired || device.Problem == NeedsRestart;
            if (failure is null && waits)
                return new AppliedChange(Write(s with { AwaitingRestart = true }), RestartNeeded: true);
            // A failure that still waits for a restart may yet land then, so the entry stays as one saved before the install.
            if (failure is not null && waits)
                throw failure;
            // A reason Windows Update can't be used now, such as an automatic update that started during the download.
            if (failure is WindowsUpdateUnavailableException)
                throw new OperationSkippedException(failure.Message);
            // Ended with the device on its driver. A package the install left in the store unused was never on the device,
            // so it stays.
            var unchanged = Write(s with { NotInstalled = true });
            throw new RecordedFailureException(failure?.Message ?? $"{Installer(s)} finished, but the device kept its driver; nothing changed.", unchanged);
        }
        Refresh(driver);
        if (PackageOf(device) is not { } now)
            throw new InvalidOperationException(NoDriver);
        // Someone else's package, which Windows ranked best: never journaled as the install's, so undo never removes it.
        if (Before(s, now))
            throw new RecordedFailureException($"The device moved to {now.OriginalInf}, a package that was there before, not {Whose(s)} new one.",
                Write(s with { NotInstalled = true }));
        var installed = new InstalledDriver(Package(now, device), Verified: false, device.Problem);
        // The engine journals what was installed, then rolls back: undo takes an unverified driver off, a security fix too.
        if (Unverified(driver, s, now, device) is { } why)
            throw new RecordedFailureException(why, Write(s with { Installed = installed }));
        return new AppliedChange(Write(s with { Installed = installed with { Verified = true } }), rebootRequired || device.Problem == NeedsRestart);
    }

    // Also the rollback of a failed install, so it does nothing where nothing changed.
    RestoreOutcome IRecordingHandler.Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
    {
        var op = (DriverUpdateOp)operation;
        var driver = Entry(op);
        var s = Read(snapshot);
        // A journal can't point undo at another package or folder: only one of the entry's pins, in a folder of Zeroframe's.
        if (s.Catalog is { } catalog && (PinOf(driver, catalog) is null || !IsCatalogFolder(catalog.Folder)))
            throw new InvalidOperationException(NotPinned);
        // Nor at another copy than Zeroframe's of the driver from before, with its INF among the files it recorded.
        if (s.ExportInf is { } export && (!IsCopyOf(export, s.Previous) || s.ExportManifest is { } files && !Lists(files, export)))
            throw new InvalidOperationException(NotTheEntrys);
        if (Platform.WindowsUpdate.RunsAsSystem)
            throw new InvalidOperationException("Undo this from the Zeroframe app.");
        // By name only, as games are: any pnputil may be the one the install left running.
        if (s.InstallerRunning && Platform.Processes.IsRunning("pnputil"))
            throw new InvalidOperationException("pnputil is still installing the driver. Undo this again once it has finished.");
        // What a run that stopped before the install's end left of the download.
        if (s.Catalog is { } left)
            RemoveDownload(left.Folder);
        var device = Platform.Drivers.Get(s.InstanceId) ?? throw new InvalidOperationException("The device isn't connected; undo again once it is.");
        // Nor at another device: only the entry's, as the one such device here, since pnputil /uninstall takes a package off
        // every device on it.
        if (!device.HardwareIds.Any(id => DriverUpdates.Covers(driver, id)))
            throw new InvalidOperationException(NotTheEntrys);
        var (only, problem) = Device(driver);
        if (only is null || !Same(only.InstanceId, device.InstanceId))
            throw new InvalidOperationException(problem is null ? NotTheEntrys : $"{problem}; nothing was undone.");
        // Nothing was installed, or an earlier undo finished. But an install that waits for a restart lands then, with
        // nothing left to undo it, so undo waits for that restart too: one that reported it, or one a run that stopped
        // mid-way may have left, which put a package in the store.
        if (OnPackage(device, s.Previous.PackageId))
        {
            if (Platform.Drivers.StartedAt <= s.At && (s.AwaitingRestart || s.Installed is null && !s.NotInstalled && Added(driver, s).Any()))
                throw new InvalidOperationException("Windows finishes installing the new driver when it restarts. Restart Windows, then undo this again.");
            RemoveExport(s);
            return new RestoreOutcome();
        }
        // An earlier undo removed the install's package, and the device didn't come back to the old driver. Only while it
        // runs what it ran then: a driver installed since stays.
        if (s.Undone is { } after && Same(PackageOf(device)?.PackageId ?? "", after))
            return Finish(op, driver, s, s.Previous.PackageId, code: 0);
        if (PackageOf(device) is not { } current)
            throw new InvalidOperationException(NoDriver);
        bool verified;
        // Never a package that was in the store before the install, whatever the entry says: that one is someone else's.
        if (s.Installed is { } installed && Same(current.PackageId, installed.Package.PackageId) && !Before(s, current))
            verified = installed.Verified;
        // Saved before the install, by a run that stopped there or whose device switches at a restart: the install's
        // package is one that wasn't in the store before.
        else if (s.Installed is null && !s.NotInstalled && Ours(driver, s, current, device))
            verified = Unverified(driver, s, current, device) is null;
        else
        {
            // Nothing will go back to the old driver now, so its copy goes.
            RemoveExport(s);
            return new RestoreOutcome(Kept: $"It runs another driver now ({device.Version}); Zeroframe leaves it.");
        }
        if (driver.Undo == DriverUndo.Keep && verified)
            // One still waiting for a restart runs the flawed driver until then.
            return new RestoreOutcome(RestartNeeded: device.Problem == NeedsRestart, Kept: $"{driver.Name} {device.Version} stays installed: {driver.KeepReason}.",
                Snapshot: Write(s with { KeptOnUndo = true }));
        if (!verified && s.Installed is null && s.Source == DriverSource.WindowsUpdate)
        {
            // Keep this rejection even if rollback fails or the process stops: a retry must not grant Keep on fresh trust.
            s = s with { Installed = new InstalledDriver(Package(current, device), Verified: false, device.Problem) };
            checkpoint.Save(Write(s) ?? throw new JsonException("The driver update snapshot serialized to null."));
        }
        return RollBack(op, driver, s, current);
    }

    private RestoreOutcome RollBack(DriverUpdateOp op, AllowedDriver driver, DriverUpdateSnapshot s, StorePackage current)
    {
        RequireClosed(op, "undoing");
        // Windows may have dropped the old package, which the device needs to go back to: Zeroframe's copy puts it back.
        var target = s.Previous.PackageId;
        if (!InStore(s.Previous))
        {
            if (s.ExportInf is null)
                throw new InvalidOperationException(
                    $"The driver from before ({s.Previous.Version}) is gone from Windows' driver store and Zeroframe has no copy; nothing was undone. The new driver stays.");
            // A copy from a build that didn't record its files: a hash taken now would prove nothing about what was saved.
            if (s.ExportManifest is not { } manifest)
                throw new InvalidOperationException(
                    $"The driver from before ({s.Previous.Version}) is gone from Windows' driver store, and Zeroframe's copy of it has no record of its files, so Zeroframe doesn't reinstall it; nothing was undone. The new driver stays.");
            var before = Platform.Drivers.Store().Select(p => p.PublishedName).ToHashSet(StringComparer.OrdinalIgnoreCase);
            try
            {
                Platform.Drivers.Stage(s.ExportInf, manifest);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                throw new InvalidOperationException(
                    $"The driver from before ({s.Previous.Version}) is gone from Windows' driver store, and Zeroframe's copy of it couldn't go back ({e.Message.TrimEnd('.')}); nothing was undone. The new driver stays.", e);
            }
            target = Platform.Drivers.Store()
                .FirstOrDefault(p => !before.Contains(p.PublishedName) && p.OriginalInf.Equals(s.Previous.OriginalInf, StringComparison.OrdinalIgnoreCase))?.PackageId
                ?? throw new InvalidOperationException($"Windows didn't take back Zeroframe's copy of the driver from before ({s.Previous.Version}); nothing was undone.");
        }
        // Never an inbox package: pnputil gets only oemNN.inf names.
        var code = Platform.Drivers.Delete(current.PublishedName);
        return Finish(op, driver, s, target, code);
    }

    /// <summary>Waits for the device to run the old driver again, installing Zeroframe's copy once if Windows picked another.</summary>
    /// <param name="target">The old package, or its copy staged again.</param>
    private RestoreOutcome Finish(DriverUpdateOp op, AllowedDriver driver, DriverUpdateSnapshot s, string target, int code)
    {
        bool Back(DriverDevice? d) => d is not null && (OnPackage(d, target) || OnPackage(d, s.Previous.PackageId)) && d.Version == s.Previous.Version;
        var byHand = $"In Device Manager: the device > Update driver > Browse my computer > Let me pick > {s.Previous.Version}.";
        string Removed(DriverDevice? d) => $"Removed {Whose(s)} driver, but the device now runs {d?.Version ?? "no driver"} rather than {s.Previous.Version}";
        DriverDevice? device;
        try
        {
            device = Platform.Drivers.WaitFor(s.InstanceId, Back, SettleTime);
            if (!Back(device) && s.ExportInf is not null)
            {
                // A copy from a build that didn't record its files is never reinstalled.
                if (s.ExportManifest is not { } manifest)
                    throw Unfinished(s, $"{Removed(device)}, and Zeroframe's copy of the driver from before has no record of its files, so Zeroframe doesn't reinstall it. {byHand}");
                RequireClosed(op, "undoing");
                Platform.Drivers.StageAndInstall(s.ExportInf, manifest);
                device = Platform.Drivers.WaitFor(s.InstanceId, Back, SettleTime);
            }
        }
        catch (RecordedFailureException)
        {
            throw;
        }
        // Another try would find the same files, such as a .PNF pnputil left beside the INF the first time.
        catch (PackageChangedException e)
        {
            throw Unfinished(s, $"{Removed(Platform.Drivers.Get(s.InstanceId))}, and Zeroframe's copy of the driver from before changed since Zeroframe made it, " +
                $"so it can't be used again ({e.Message.TrimEnd('.')}). {byHand}");
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            throw Unfinished(s, e.Message);
        }
        Refresh(driver);
        // The entry stays to undo, and a retry comes back here.
        if (!Back(device))
            throw Unfinished(s, $"{Removed(device)}. Undo again to retry, or in Device Manager: the device > Update driver > Browse my computer > Let me pick > {s.Previous.Version}.");
        RemoveExport(s);
        return new RestoreOutcome(RestartNeeded: code == RestartRequired || device!.Problem == NeedsRestart);
    }

    /// <summary>A failure once undo removed the install's package, recording what the device runs then for the retry.</summary>
    private RecordedFailureException Unfinished(DriverUpdateSnapshot s, string message) =>
        new(message, Write(s with { Undone = Platform.Drivers.Get(s.InstanceId) is { } device ? PackageOf(device)?.PackageId ?? "" : "" }));

    /// <summary>
    /// The one update to install for the device; null when Windows Update offers nothing newer for it, or a skip saying
    /// why none it offers is one Zeroframe installs. The Update Catalog's package stands in only for an offer Zeroframe
    /// checked is no newer, or for none at all: never for one it can't read, or one that asks for a licence.
    /// </summary>
    private DriverOffer? Choose(AllowedDriver driver, DriverDevice device)
    {
        if (Unavailable(Platform.WindowsUpdate.CantInstallNow) is { } busy)
            throw new OperationSkippedException(busy);
        var offers = Unavailable(Platform.WindowsUpdate.SearchDrivers);
        var ids = device.HardwareIds.Concat(device.CompatibleIds).ToHashSet(StringComparer.OrdinalIgnoreCase);
        // Any that may be the device's: one naming none of its IDs is another device's.
        var forDevice = offers.Where(o => o.HardwareId is not { } id || ids.Contains(id)).ToList();
        if (forDevice.FirstOrDefault(o => !o.EulaAccepted) is { } licensed)
            throw new OperationSkippedException(
                $"Windows Update's \"{licensed.Title}\" asks you to accept a licence, which Zeroframe never does for you. Install it yourself from {OptionalUpdates} if you want it.");
        foreach (var offer in forDevice)
        {
            if (Unclear(driver, offer) is { } why)
                throw new OperationSkippedException($"Windows Update offers \"{offer.Title}\", which {why}, so Zeroframe installs neither it nor the Update Catalog's {driver.Name}.");
        }
        var listed = forDevice.Where(o => DriverUpdates.Lists(driver, o.Provider)).ToList();
        if (forDevice.Count > 0 && listed.Count == 0)
            throw new OperationSkippedException($"Windows Update's driver is from {forDevice[0].Provider ?? "a provider it doesn't name"}, which Zeroframe doesn't install.");
        var newer = listed.Where(o => device.Date is not { } current || o.Date > current).ToList();
        if (newer.Count == 0)
            return null;
        var newest = newer.Max(o => o.Date);
        var picked = newer.Where(o => o.Date == newest).OrderByDescending(o => o.Revision).ToList();
        if (picked.Select(o => o.UpdateId).Distinct(StringComparer.OrdinalIgnoreCase).Count() > 1)
            throw new OperationSkippedException($"Windows Update offers two {driver.Name} updates; Zeroframe installs only one it can name.");
        if (picked[0].NeedsInput || picked[0].Bundled)
            throw new OperationSkippedException("It would ask questions while installing, so Zeroframe leaves it to Windows Update.");
        return picked[0];
    }

    /// <summary>Why Zeroframe can't tell whether an offer that may be the device's is the entry's driver; null when it can.</summary>
    private static string? Unclear(AllowedDriver driver, DriverOffer offer) =>
        offer.HardwareId is not { } id ? "doesn't name the device it's for"
        : !DriverUpdates.Covers(driver, id) ? $"names this device only as {id}"
        : offer.DriverClass is null ? "doesn't name its driver's class"
        : !ClassMatches(driver, offer.DriverClass) ? $"is a {offer.DriverClass} driver for this device, not a {driver.ClassName} one"
        : offer.Date is null ? "doesn't date its driver"
        : null;

    /// <summary>The package was in the driver store before the install, so it isn't the install's.</summary>
    private static bool Before(DriverUpdateSnapshot s, StorePackage package) => s.StoreBefore.Contains(package.PackageId, StringComparer.OrdinalIgnoreCase);

    /// <summary>Why the new package, one that wasn't in the store before, isn't the listed driver, as a sentence; null when it is.</summary>
    private string? Unverified(AllowedDriver driver, DriverUpdateSnapshot s, StorePackage now, DriverDevice device) =>
        !driver.InfNames.Contains(now.OriginalInf, StringComparer.OrdinalIgnoreCase)
            ? $"{Installer(s)} installed {now.OriginalInf}, not {string.Join(" or ", driver.InfNames)}."
        : !DriverUpdates.Lists(driver, device.Provider)
            ? $"{Installer(s)} installed a driver from {device.Provider ?? "a provider it doesn't name"}, not {driver.Publisher}."
        : SameClass(driver, device) != true
            ? $"{Installer(s)} installed a {device.ClassName ?? "classless"} driver, not a {driver.ClassName} one."
        // Before the restart, Windows may still report the old version; Evaluate checks it after.
        : device.Problem != NeedsRestart && !AtFloor(driver, Parse(device.Version))
            ? $"{Installer(s)} installed {driver.Name} {device.Version ?? "of no version"}, below {driver.MinVersion}."
        : s.Source == DriverSource.WindowsUpdate ? UnverifiedWindowsUpdateCatalog(now) : null;

    private string? UnverifiedWindowsUpdateCatalog(StorePackage package)
    {
        try
        {
            var catalog = Platform.Drivers.CatalogFile(package);
            if (catalog is null)
                return "Windows Update installed a driver without an applicable catalog declaration.";
            return ByMicrosoft(Platform.DriverCatalog.Signer(catalog))
                ? null
                : "Windows Update installed a driver whose catalog signature does not match the required Microsoft publisher and root.";
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // A lookup/trust failure is recorded as unverified before rollback, never left for recovery to grant Keep.
            return $"Windows Update installed a driver whose catalog could not be verified: {e.Message.TrimEnd('.')}.";
        }
    }

    private static string Installer(DriverUpdateSnapshot s) => s.Source == DriverSource.Catalog ? "pnputil" : "Windows Update";

    private static string Whose(DriverUpdateSnapshot s) => s.Source == DriverSource.Catalog ? "the Update Catalog's" : "Windows Update's";

    /// <summary>
    /// Downloads the entry's last Update Catalog pin into a new folder of Zeroframe's and checks it, each step before the
    /// next reads it: the size and SHA-256, Microsoft's signature on the cab, that it expands to exactly the pinned files,
    /// Microsoft's signature on its catalog, the INF's version, and that the INF lists this device. A refusal deletes
    /// what was downloaded and fails with nothing installed; no pin, a PC an organization or Windows Update for Business
    /// manages (<see cref="Manager"/>), no Catalog to reach, or another device here the INF lists is a skip.
    /// </summary>
    private CatalogRecord Fetch(AllowedDriver driver, DriverDevice device)
    {
        var nothing = $"Windows Update doesn't offer a newer {driver.Name} for this PC";
        if (driver.Catalog is not [.., var pin])
            throw new OperationSkippedException(nothing + ".");
        // There Windows Update offering nothing may be the decision: a driver an administrator hasn't approved yet.
        if (Manager() is { } managed)
            throw new OperationSkippedException($"{nothing}, and {managed}");
        var catalog = Platform.DriverCatalog;
        var folder = catalog.NewFolder(Path.GetFileNameWithoutExtension(pin.Inf));
        var cab = Path.Combine(folder, CabName);
        var files = Path.Combine(folder, FilesFolder);
        PackageManifest? manifest = null;
        Exception Refused(string why) =>
            new InvalidOperationException($"Microsoft's Update Catalog package for the {driver.Name} isn't the one Zeroframe pins ({why}), so nothing was installed.");
        try
        {
            DownloadedFile downloaded;
            try
            {
                downloaded = catalog.Download(pin.Url, pin.Bytes, cab);
            }
            catch (DriverCatalogUnavailableException e)
            {
                throw new OperationSkippedException($"{nothing}, and Zeroframe couldn't download it from Microsoft's Update Catalog: {e.Message}");
            }
            if (downloaded.Bytes != pin.Bytes)
                throw Refused($"the download is {downloaded.Bytes} bytes, not {pin.Bytes}");
            if (!downloaded.Sha256.Equals(pin.Sha256, StringComparison.OrdinalIgnoreCase))
                throw Refused("its SHA-256 differs");
            if (!ByMicrosoft(catalog.Signer(cab)))
                throw Refused($"the cab isn't signed by the {DriverUpdates.Signer}");
            var package = catalog.Expand(cab, files);
            var expanded = package.Entries;
            if (expanded.Count != pin.Files.Count || !expanded.All(e => pin.Files.Contains(e, StringComparer.OrdinalIgnoreCase)))
                throw Refused($"the cab holds {string.Join(", ", expanded.Order(StringComparer.OrdinalIgnoreCase))}, not exactly {string.Join(", ", pin.Files)}");
            // The hashes pnputil's read is checked against later, taken from the files themselves right after expanding.
            if (!MatchesPin(package.Manifest, pin))
                throw Refused("its folder doesn't hold exactly the cab and its files");
            manifest = package.Manifest;
            foreach (var cat in pin.Files.Where(f => f.EndsWith(".cat", StringComparison.OrdinalIgnoreCase)))
            {
                if (!ByMicrosoft(catalog.Signer(Path.Combine(files, cat))))
                    throw Refused($"{cat} isn't signed by the {DriverUpdates.Signer}");
            }
            var inf = catalog.ReadText(Path.Combine(files, pin.Inf));
            // The [Version] section's, and any an install section sets, which takes precedence there.
            var versions = InfFile.DriverVersions(inf);
            if (!versions.Any(v => v.Section.Equals("Version", StringComparison.OrdinalIgnoreCase)) || versions.Any(v => !SameVersion(v.Version, pin.Version)))
                throw Refused($"{pin.Inf}'s DriverVer is {(versions.Count == 0 ? "missing" : string.Join(", ", versions.Select(v => v.Version ?? "empty").Distinct()))}, not {pin.Version}");
            // Never an ID that covers more than the entry's device, such as its class's.
            var ids = device.HardwareIds.Concat(device.CompatibleIds).Where(id => DriverUpdates.Covers(driver, id)).ToHashSet(StringComparer.OrdinalIgnoreCase);
            var listed = InfFile.DeviceIds(inf);
            if (!listed.Any(ids.Contains))
                throw Refused($"{pin.Inf} doesn't list this device ({device.HardwareIds.FirstOrDefault() ?? device.InstanceId})");
            // pnputil /add-driver /install puts the package on every device it matches, and undo would take it off them all.
            if (OtherDevice(listed, device) is { } other)
                throw new OperationSkippedException(
                    $"{nothing}, and the Update Catalog's package would also go onto {other}; Zeroframe installs it only on a PC where it lists no other device.");
            return new CatalogRecord(pin.Url, pin.Sha256, pin.Inf, pin.Version, folder, manifest);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            RemoveDownload(folder);
            throw;
        }
    }

    /// <summary>
    /// A present device other than this one that the INF lists, by its hardware ID; null when there is none. An ID without a
    /// PCI vendor and device can't be looked up, so it counts as one.
    /// </summary>
    private string? OtherDevice(IReadOnlyList<string> listed, DriverDevice device)
    {
        var ids = listed.ToHashSet(StringComparer.OrdinalIgnoreCase);
        if (ids.FirstOrDefault(id => PciDevice(id) is null) is { } unknown)
            return $"any device matching {unknown}";
        foreach (var pci in ids.Select(PciDevice).Distinct(StringComparer.OrdinalIgnoreCase))
        {
            if (Platform.Drivers.Find(pci!).FirstOrDefault(d => !Same(d.InstanceId, device.InstanceId) && d.HardwareIds.Concat(d.CompatibleIds).Any(ids.Contains)) is { } other)
                return other.HardwareIds.FirstOrDefault() ?? other.InstanceId;
        }
        return null;
    }

    /// <summary>The PCI vendor and device an ID starts with, e.g. PCI\VEN_10EC&amp;DEV_8168; null for any other ID.</summary>
    private static string? PciDevice(string id) =>
        id.Split('&') is [var vendor, var model, ..] && vendor.StartsWith(@"PCI\VEN_", StringComparison.OrdinalIgnoreCase) && model.StartsWith("DEV_", StringComparison.OrdinalIgnoreCase)
            ? $"{vendor}&{model}"
            : null;

    /// <summary>The entry's pin the record names: its link, hash, INF and version. Null when it names none.</summary>
    private static CatalogPackage? PinOf(AllowedDriver driver, CatalogRecord record) =>
        driver.Catalog.FirstOrDefault(p => p.Url == record.Url && p.Sha256 == record.Sha256 && p.Inf == record.Inf && p.Version == record.Version);

    /// <summary>
    /// The package's folder held exactly the pinned cab, by its size and SHA-256, and the pinned files in its files folder:
    /// what pnputil may read from it.
    /// </summary>
    private static bool MatchesPin(PackageManifest manifest, CatalogPackage pin)
    {
        var expected = pin.Files.Where(f => !f.EndsWith(Path.DirectorySeparatorChar)).Select(f => Path.Combine(FilesFolder, f)).Append(CabName).ToList();
        return manifest.Files.Count == expected.Count
            && manifest.Files.Select(f => f.Path).Distinct(StringComparer.OrdinalIgnoreCase).Count() == expected.Count
            && manifest.Files.All(f => expected.Contains(f.Path, StringComparer.OrdinalIgnoreCase))
            && manifest.Files.Single(f => f.Path.Equals(CabName, StringComparison.OrdinalIgnoreCase)) is var cab
            && cab.Bytes == pin.Bytes && cab.Sha256.Equals(pin.Sha256, StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>The manifest of a copy lists its INF, at its place in the copy's folder.</summary>
    private static bool Lists(PackageManifest manifest, string exportedInf) =>
        Path.GetRelativePath(WindowsDeviceDrivers.ExportFolder(exportedInf), exportedInf) is var inf
        && manifest.Files.Any(f => f.Path.Equals(inf, StringComparison.OrdinalIgnoreCase));

    /// <summary>A folder directly in Zeroframe's folder for drivers, of the name <see cref="IDriverCatalog.NewFolder"/> gives.</summary>
    private static bool IsCatalogFolder(string folder) =>
        Path.IsPathFullyQualified(folder)
        && Path.GetDirectoryName(Path.GetFullPath(folder)) is { } parent
        && parent.Equals(WindowsDeviceDrivers.ExportRoot, StringComparison.OrdinalIgnoreCase)
        && Path.GetFileName(folder).Contains("-catalog-", StringComparison.Ordinal);

    private const string NotPinned = "The journal entry names an Update Catalog package or folder Zeroframe doesn't pin; nothing was done.";

    private const string NotTheEntrys = "The journal entry names a device or driver package this tweak doesn't change; nothing was done.";

    /// <summary>The INF of a copy <see cref="IDeviceDrivers.Export"/> made of the package: in a folder named for it, with its name.</summary>
    private static bool IsCopyOf(string exportedInf, DriverPackage package)
    {
        try
        {
            return Path.GetFileName(exportedInf).Equals(package.OriginalInf, StringComparison.OrdinalIgnoreCase)
                && Path.GetFileName(WindowsDeviceDrivers.ExportFolder(exportedInf)).EndsWith("-" + package.PackageId, StringComparison.OrdinalIgnoreCase);
        }
        catch (ArgumentException)
        {
            // Not under Zeroframe's folder for copies.
            return false;
        }
    }

    private static bool ByMicrosoft(FileSigner? signer) =>
        signer is not null && signer.Name == DriverUpdates.Signer && signer.Root.Equals(DriverUpdates.MicrosoftRoot, StringComparison.OrdinalIgnoreCase);

    private static bool SameVersion(string? text, string pinned) => Parse(text) is { } version && version == Version.Parse(pinned);

    /// <summary>
    /// Deletes the package's folder with the download and whatever a failed step left in it. A delete that fails leaves it
    /// in Zeroframe's locked folder for the next undo to try again, and never fails the install.
    /// </summary>
    private void RemoveDownload(string folder)
    {
        try
        {
            Platform.DriverCatalog.Remove(folder);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException)
        {
            // Left as it is: see above.
        }
    }

    /// <summary>
    /// Takes the package pnputil added but no device took back out of the store, so the skip leaves nothing changed. Never
    /// the one the device runs: no device took the install's.
    /// </summary>
    private void RemoveStaged(DriverUpdateSnapshot s, CatalogPackage pin, DriverDevice? device)
    {
        var running = device is null ? null : PackageOf(device)?.PackageId;
        foreach (var added in Platform.Drivers.Store()
                     .Where(p => !s.StoreBefore.Contains(p.PackageId, StringComparer.OrdinalIgnoreCase) && p.OriginalInf.Equals(pin.Inf, StringComparison.OrdinalIgnoreCase)
                         && (running is null || !Same(p.PackageId, running))))
        {
            try
            {
                Platform.Drivers.Delete(added.PublishedName);
            }
            // Never on the device, so nothing waits for a restart: the rollback has nothing to undo.
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                throw new RecordedFailureException(
                    $"No device took the Update Catalog's driver, and Zeroframe couldn't take {added.PublishedName} back out of the driver store ({e.Message.TrimEnd('.')}). "
                    + $"Remove it with: pnputil /delete-driver {added.PublishedName}", Write(s with { NotInstalled = true }));
            }
        }
    }

    /// <summary>Packages of a listed INF that weren't in the store before the install, such as one waiting for a restart.</summary>
    private IEnumerable<StorePackage> Added(AllowedDriver driver, DriverUpdateSnapshot s) =>
        Platform.Drivers.Store().Where(p => !Before(s, p) && driver.InfNames.Contains(p.OriginalInf, StringComparer.OrdinalIgnoreCase));

    /// <summary>A package the install added after the snapshot, of the listed INF, provider and class.</summary>
    private static bool Ours(AllowedDriver driver, DriverUpdateSnapshot s, StorePackage current, DriverDevice device) =>
        !Before(s, current)
        && driver.InfNames.Contains(current.OriginalInf, StringComparer.OrdinalIgnoreCase)
        && DriverUpdates.Lists(driver, device.Provider)
        && SameClass(driver, device) == true;

    private static AllowedDriver Entry(DriverUpdateOp op) =>
        DriverUpdates.Find(op.Driver) ?? throw new InvalidOperationException(DriverUpdates.Problem(op));

    /// <summary>The entry's one device; null with the reason when there is none, or more than one.</summary>
    private (DriverDevice? Device, string? Problem) Device(AllowedDriver driver)
    {
        var devices = Platform.Drivers.Find(driver.HardwareId);
        // pnputil /uninstall would take the driver off every device on its package.
        return devices.Count switch
        {
            0 => (null, $"This PC has no device for the {driver.Name}"),
            1 => (devices[0], null),
            var n => (null, $"Found {n} such devices; Zeroframe updates this driver only on a PC with one"),
        };
    }

    /// <summary>Null while the device has no driver; the GUID decides when Windows reports it, otherwise the class name.</summary>
    private static bool? SameClass(AllowedDriver driver, DriverDevice device) =>
        device.ClassGuid is { } guid ? guid == driver.ClassGuid
        : device.ClassName is { } name ? name.Equals(driver.ClassName, StringComparison.OrdinalIgnoreCase)
        : null;

    // Microsoft doesn't say whether Windows Update reports the class's name or its GUID, so either matches.
    private static bool ClassMatches(AllowedDriver driver, string? driverClass) =>
        driverClass is not null
        && (driverClass.Equals(driver.ClassName, StringComparison.OrdinalIgnoreCase) || Guid.TryParse(driverClass, out var guid) && guid == driver.ClassGuid);

    /// <summary>
    /// Why Windows Update isn't Zeroframe's to use here, without a full stop; null when nothing local stands in the way. Its
    /// search never asks a company server, and Microsoft doesn't say whether a program's search leaves out drivers a policy
    /// excludes, so these stop the Update Catalog too. Group Policy and MDM each count: Microsoft names no winner between
    /// them for Update policies.
    /// </summary>
    private string? Blocker()
    {
        try
        {
            if (Platform.Services.Get("wuauserv")?.Start == ServiceStart.Disabled)
                return "Windows Update's service is turned off; Zeroframe doesn't turn it on";
            // An MDM's server is a URL; not set, Windows asks Microsoft Update.
            if (Platform.Registry.Get(RegHive.HKLM, WindowsUpdatePolicies + @"\AU", "UseWUServer")?.ToNative() is 1u
                || MdmSays("UpdateServiceUrl", v => v is string url ? url.Length > 0 : null))
                return "An administrator points Windows Update at a company server; Zeroframe doesn't go around it";
            // Group Policy's name, and the one Windows Autopatch's troubleshooting lists; the CSP allows 0 and 1 only.
            if (Platform.Registry.Get(RegHive.HKLM, WindowsUpdatePolicies, "ExcludeWUDriversInQualityUpdate")?.ToNative() is 1u
                || Platform.Registry.Get(RegHive.HKLM, WindowsUpdatePolicies, "ExcludeWUDriversFromQualityUpdates")?.ToNative() is 1u
                || MdmSays("ExcludeWUDriversInQualityUpdate", v => v is uint n ? n != 0 : null))
                return "A policy keeps drivers out of Windows Update here";
            // A source per class of update: drivers come from Windows Update only at 0, and from the company's server (WSUS) by
            // default. Group Policy's values count only behind its gate; the resolved state already weighs both sources.
            if ((Platform.Registry.Get(RegHive.HKLM, WindowsUpdatePolicies + @"\AU", "UseUpdateClassPolicySource")?.ToNative() is 1u
                    && Platform.Registry.Get(RegHive.HKLM, WindowsUpdatePolicies, "SetPolicyDrivenUpdateSourceForDriverUpdates")?.ToNative() is not 0u)
                || Platform.Registry.Get(RegHive.HKLM, UpdatePolicyState, "SetPolicyDrivenUpdateSourceForDriverUpdates")?.ToNative() is 1u)
                return "An administrator gets drivers from a company server; Zeroframe doesn't go around it";
            return null;
        }
        // A skip either way, not a failure: Capture and the engine's own check before it don't catch this.
        catch (Exception e) when (e is SecurityException or UnauthorizedAccessException or IOException)
        {
            return "Zeroframe can't read this PC's Windows Update policies, so it doesn't install drivers here";
        }
    }

    private const string FromWindowsUpdate = "Install it from Windows Update once it's offered there";

    /// <summary>
    /// Why the Update Catalog's package would go around whoever manages this PC's updates, as the rest of a sentence from
    /// "and"; null when nothing does. Windows Update stays open there, as it installs only what an administrator approved.
    /// Anyone signed in can delete the registry's MDM values, so Windows' own answers about MDM enrollment, Microsoft
    /// Entra join and domain join are asked too, and an answer that fails counts as managed.
    /// </summary>
    private string? Manager()
    {
        const string organization = "an organization manages this PC, so Zeroframe doesn't install it from Microsoft's Update Catalog. "
            + FromWindowsUpdate + ", or ask whoever manages this PC.";
        try
        {
            // Values there mean an MDM such as Intune or Windows Autopatch set Update policies, and they stay after it stops.
            if (Platform.Registry.KeyExists(RegHive.HKLM, MdmUpdatePolicies))
                return organization;
            // Windows Update for Business: deferrals, or a source chosen per class of update (0 Windows Update, 1 WSUS).
            uint? State(string name) => Platform.Registry.Get(RegHive.HKLM, UpdatePolicyState, name)?.ToNative() as uint?;
            if (State("IsDeferralIsActive") is 1u || State("IsWUfBDualScanActive") is 1u || State("UseUpdateClassPolicySource") is 1u
                || new[] { "Feature", "Quality", "Driver", "Other" }.Any(c => State($"SetPolicyDrivenUpdateSourceFor{c}Updates") is 0u or 1u))
                return "Windows Update for Business policies on this PC hold back updates or choose where they come from, so Zeroframe doesn't "
                    + $"install it from Microsoft's Update Catalog. {FromWindowsUpdate}.";
            // A domain's Group Policy can hold drivers back in ways Windows doesn't record here, so a domain PC counts too.
            if (Platform.Management.EnrolledInMdm() || Platform.Management.JoinedToEntra() || Platform.Management.JoinedToDomain())
                return organization;
            return null;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return $"Zeroframe can't tell whether an organization manages this PC, so it doesn't install it from Microsoft's Update Catalog. {FromWindowsUpdate}.";
        }
    }

    /// <summary>
    /// The MDM sets the policy, as <paramref name="means"/> reads its value; null from it, a value of a type the CSP doesn't
    /// give, counts as set. Microsoft documents where these values are but not their names, so a policy an MDM provided
    /// (<c>{policy}_ProviderSet</c>) without a value Zeroframe can read counts as set too.
    /// </summary>
    private bool MdmSays(string policy, Func<object, bool?> means) =>
        Platform.Registry.Get(RegHive.HKLM, MdmUpdatePolicies, policy) is { } value
            ? means(value.ToNative()) ?? true
            : Platform.Registry.Get(RegHive.HKLM, MdmUpdatePolicies, policy + "_ProviderSet") is not null;

    private string? Running(DriverUpdateOp op) => op.RequiresClosed.FirstOrDefault(Platform.Processes.IsRunning);

    // By name only: Zeroframe never opens a game's process.
    private void RequireClosed(DriverUpdateOp op, string doing)
    {
        if (Running(op) is { } running)
            throw new InvalidOperationException($"Close {running} first: {doing} the driver restarts the device.");
    }

    /// <summary>Runs a Windows Update call; a reason it can't be used now becomes a skip.</summary>
    private static T Unavailable<T>(Func<T> call)
    {
        try
        {
            return call();
        }
        catch (WindowsUpdateUnavailableException e)
        {
            throw new OperationSkippedException(e.Message);
        }
    }

    private static void Unavailable(Action call) => Unavailable(() =>
    {
        call();
        return true;
    });

    private StorePackage? PackageOf(DriverDevice device) => device.PublishedInf is { } inf ? Platform.Drivers.Package(inf) : null;

    private bool OnPackage(DriverDevice device, string packageId) => PackageOf(device) is { } package && Same(package.PackageId, packageId);

    /// <summary>The package is in the driver store: a third party's by its package id, as oem numbers change when one is staged again.</summary>
    private bool InStore(DriverPackage package) =>
        IsOem(package.PublishedName)
            ? Platform.Drivers.Store().Any(p => Same(p.PackageId, package.PackageId))
            : Platform.Drivers.Package(package.PublishedName) is { } inbox && Same(inbox.PackageId, package.PackageId);

    /// <summary>
    /// Deletes Zeroframe's copy of the driver from before once nothing needs it. A delete that fails, such as while another
    /// program has the folder open, leaves it in Zeroframe's locked folder and never fails the undo it ends.
    /// </summary>
    private void RemoveExport(DriverUpdateSnapshot s)
    {
        if (s.ExportInf is { } export)
            RemoveExport(export);
    }

    private void RemoveExport(string export)
    {
        try
        {
            Platform.Drivers.RemoveExport(export);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException)
        {
            // Left as it is: see above.
        }
    }

    /// <summary>A new network driver brings its own adapter settings, which the network tweaks read again.</summary>
    private void Refresh(AllowedDriver driver)
    {
        if (driver.ClassGuid == DriverUpdates.Net)
            Platform.NetAdapters.Refresh();
    }

    private const string NoDriver = "The device has no driver now. Pick one in Device Manager: the device > Update driver.";

    private static DriverPackage Package(StorePackage package, DriverDevice device) =>
        new(package.PublishedName, package.PackageId, package.OriginalInf, device.Version, device.Date, device.Provider);

    private static bool IsOem(string publishedName) =>
        publishedName.StartsWith("oem", StringComparison.OrdinalIgnoreCase) && publishedName.EndsWith(".inf", StringComparison.OrdinalIgnoreCase);

    private static bool Same(string a, string b) => a.Equals(b, StringComparison.OrdinalIgnoreCase);

    private static Version? Parse(string? version) => Version.TryParse(version, out var parsed) ? parsed : null;

    private static bool AtFloor(AllowedDriver driver, Version? version) => version is { } v && v >= Version.Parse(driver.MinVersion);

    private static string? Notes(params string?[] notes) =>
        notes.OfType<string>().ToList() is { Count: > 0 } some ? string.Join(" ", some) : null;

    private static DriverUpdateSnapshot Read(JsonNode? snapshot)
    {
        var s = snapshot.Deserialize<DriverUpdateSnapshot>(ZeroframeJson.Options)
            ?? throw new InvalidOperationException("The journal entry for this driver install has no snapshot.");
        // Windows Update's offer or the Catalog's package, never both or neither.
        return (s.Source, s.Offer, s.Catalog) is (DriverSource.WindowsUpdate, not null, null) or (DriverSource.Catalog, null, not null)
            ? s
            : throw new InvalidOperationException("The journal entry for this driver install doesn't say where its driver came from; nothing was done.");
    }

    private static JsonNode? Write(DriverUpdateSnapshot snapshot) => JsonSerializer.SerializeToNode(snapshot, ZeroframeJson.Options);
}
