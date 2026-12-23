using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;
using ScanFindingDto = Zeroframe.Host.Contract.ScanFinding;

namespace Zeroframe.Host;

internal sealed partial class HostMethods
{
    /// <summary>How long an evaluation of the catalog is reused (it takes seconds) before reads evaluate again.</summary>
    private static readonly TimeSpan ReportsFresh = TimeSpan.FromSeconds(30);

    // ---- Reading tweaks

    /// <param name="Reports">Every catalog tweak's, and those of the tweaks that remove the other app packages Zeroframe may remove.</param>
    /// <param name="Apps">The app packages Windows listed that neither the catalog nor the keep list's apps name; null when it
    /// didn't list them.</param>
    /// <param name="Started">Monotonic timestamp at the start of observation, not when it queued for Core.</param>
    private sealed record Evaluation(IReadOnlyDictionary<string, TweakReport> Reports, IReadOnlyList<OtherApp>? Apps, long Started);

    /// <summary>An app package Windows lists, by name.</summary>
    /// <param name="DisplayName">Windows' name for it; null when it gives none.</param>
    /// <param name="Installed">Installed for a user; otherwise only in the OS image.</param>
    /// <param name="Kept">Why Zeroframe never removes it; null when it may, with the tweak <see cref="AppPackages.Id"/> names.</param>
    private sealed record OtherApp(string Name, string? DisplayName, bool Installed, string? Kept);

    /// <summary>
    /// Every tweak evaluated, with the app packages Windows listed on the way, shared by concurrent reads; while a change runs,
    /// the last evaluation is reused.
    /// </summary>
    private Task<Evaluation> Evaluated(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        Task<Evaluation> task;
        lock (_gate)
        {
            var usable = _reports?.Status switch
            {
                null or TaskStatus.Faulted or TaskStatus.Canceled => false,
                TaskStatus.RanToCompletion => _changing || _services.Time.GetElapsedTime(_reports!.Result.Started) < ReportsFresh,
                _ => true, // In-flight reads still share the same work, even after a long wait.
            };
            if (!usable)
            {
                _reports = Run(() =>
                {
                    var started = _services.Time.GetTimestamp();
                    // One platform, so the packages are listed once.
                    var platform = InventoryStage("platform", _services.Platform);
                    var engine = InventoryStage("journal", () => new TweakEngine(platform, ReadJournal(), time: _services.Time, catalog: Catalog));
                    // Catalog evaluation can already do the cold Appx read. WindowsAppx fills both lists in one command.
                    var reports = InventoryStage("catalog", () => Catalog.Tweaks.ToDictionary(t => t.Id, engine.Evaluate, StringComparer.Ordinal));
                    var apps = InventoryStage("appx-discovery", () => OtherApps(platform));
                    return InventoryStage("extra-packages", () =>
                    {
                        foreach (var app in apps?.Where(a => a.Kept is null) ?? [])
                        {
                            var tweak = AppPackages.Named(Catalog.Find(AppPackages.Id(app.Name))!, app.DisplayName);
                            reports[tweak.Id] = engine.Evaluate(tweak);
                        }
                        return new Evaluation(reports, apps, started);
                    });
                }, "inventory");
            }
            task = _reports!;
        }
        return cancellationToken.CanBeCanceled ? task.WaitAsync(cancellationToken) : task;
    }

    /// <summary>The cached evaluation's reports if already completed and still fresh; null otherwise.</summary>
    private IReadOnlyDictionary<string, TweakReport>? FreshReports()
    {
        lock (_gate)
        {
            return _reports is { Status: TaskStatus.RanToCompletion } task
                && (_changing || _services.Time.GetElapsedTime(task.Result.Started) < ReportsFresh)
                ? task.Result.Reports
                : null;
        }
    }

    private async Task<IReadOnlyDictionary<string, TweakReport>> Reports(CancellationToken cancellationToken = default) =>
        (await Evaluated(cancellationToken)).Reports;

    /// <summary>
    /// The app packages Windows lists, installed for any user Zeroframe can see or in the OS image, that the catalog doesn't
    /// remove and that aren't the keep list's apps; null when Windows didn't list them.
    /// </summary>
    private List<OtherApp>? OtherApps(PlatformContext platform)
    {
        IReadOnlyList<AppxPackage> installed;
        IReadOnlyList<ProvisionedAppx>? provisioned;
        try
        {
            installed = platform.Appx.ListInstalled();
            provisioned = platform.Appx.ListProvisioned();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
        var byName = installed.ToLookup(p => p.Name, StringComparer.OrdinalIgnoreCase);
        // Windows checks package names when it installs one, so a name that breaks the rules isn't a package to list.
        return [.. installed.Select(p => p.Name).Concat(provisioned?.Select(p => p.DisplayName) ?? [])
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .Where(name => AppPackages.IsPackageName(name) && !Catalog.Removes(name) && Guardrails.KeptAppFor(name) is null)
            .Select(name => new OtherApp(name,
                byName[name].Select(p => p.DisplayName).FirstOrDefault(n => !string.IsNullOrWhiteSpace(n)),
                byName[name].Any(),
                Guardrails.KeepReason(name) ?? byName[name].Select(AppPackages.Lock).FirstOrDefault(reason => reason is not null)))];
    }

    private async Task<IReadOnlyList<TweakSummary>> ListTweaks(TweaksListParams p, CancellationToken cancellationToken)
    {
        // What setup leaves out is optional: when the saved selection can't be read, the tweaks still show, none of them left out.
        var leftOut = await Task.Run<HashSet<string>>(() =>
        {
            try
            {
                return LeftOut(LoadSelection().Selection);
            }
            catch (Exception e) when (e is RpcException { Code: "storage" } or SqliteException)
            {
                return [];
            }
        }, cancellationToken);
        var reports = await Reports(cancellationToken);
        return Catalog.Tweaks
            .Where(t => p.Profile == ProfileId.Expert
                ? t.Tier == Tier.Expert
                : t.Tier != Tier.Expert && t.Profiles.Contains(p.Profile == ProfileId.Debloat ? "debloat" : "competitive"))
            .Select(t => Summary(reports[t.Id], leftOut.Contains(t.Id)))
            .ToList();
    }

    private async Task<TweakDetails> GetTweak(IdParams p, CancellationToken cancellationToken)
    {
        var tweak = Find(p.Id);
        var reports = await Reports(cancellationToken);
        // An app package the evaluation didn't list, such as one removed since or one Zeroframe keeps, is read now.
        var r = reports.GetValueOrDefault(tweak.Id) ?? await Run(() => ReadEngine().Evaluate(tweak), cancellationToken: cancellationToken);
        var t = r.Tweak;
        return new TweakDetails(t.Id, t.Category, t.Title, t.Description, t.Evidence, t.Tier, t.Vanguard, t.Scope, t.RequiresReboot,
            r.State, r.StateReason, t.Profiles, r.Ops.Select(Describe).ToList(), t.EvidenceNote, t.UndoNote, t.Sources, t.DependsOn);
    }

    private static TweakSummary Summary(TweakReport r, bool leftOut)
    {
        var t = r.Tweak;
        return new TweakSummary(t.Id, t.Category, t.Title, t.Description, t.Evidence, t.Tier, t.Vanguard, t.Scope, t.RequiresReboot,
            r.State, r.StateReason, t.Profiles, leftOut);
    }

    private static TweakChange Describe(OpReport op)
    {
        var e = op.Evaluation;
        var known = e.Status is OpStatus.Pending or OpStatus.Satisfied;
        return new TweakChange(op.Operation.Kind, op.Description, e.Status, known ? e.Current : null, known ? e.Target : null, e.Note);
    }

    /// <summary>
    /// What each pending driver install puts on the PC, by tweak id: from Zeroframe's list and the evaluation, never Windows
    /// Update, with the games running now that must close first.
    /// </summary>
    private Task<IReadOnlyDictionary<string, PackagePreview>> Packages(IEnumerable<TweakReport> reports, CancellationToken cancellationToken = default)
    {
        var installs = reports.Where(r => r.HasWork && Installs.Any(r.Tweak)).ToList();
        if (installs.Count == 0)
            return Task.FromResult<IReadOnlyDictionary<string, PackagePreview>>(new Dictionary<string, PackagePreview>());
        return Task.Run<IReadOnlyDictionary<string, PackagePreview>>(() =>
        {
            var processes = _services.Processes;
            return installs.Select(r => (r.Tweak.Id, Package: Installs.Preview(r, Catalog, processes)))
                .Where(i => i.Package is not null)
                .ToDictionary(i => i.Id, i => i.Package!, StringComparer.Ordinal);
        }, cancellationToken);
    }

    // ---- Scan

    /// <summary>The scan's automatic fixes; findings that need the user's hands stay on the Overview.</summary>
    private IReadOnlyList<Tweak> ScanFixes(PlatformContext platform) => new Scanner(platform, _services.ScanSources()).RunFixes();

    private ScanReport RunScan()
    {
        var result = new Scanner(_services.Platform(), _services.ScanSources()).Run();
        return new ScanReport(result.Findings.Select(f => new ScanFindingDto(f.Id, f.Title, f.Severity, f.Current, f.Expected, f.Explanation,
            f.Instructions, f.Sources, f.Fix is not null, f.Fix?.RequiresReboot == true, f.Fix?.Description)).ToList(), result.Skipped);
    }

    // ---- Apps

    private async Task<IReadOnlyList<AppEntry>> ListApps(CancellationToken cancellationToken)
    {
        var (selection, _) = await Task.Run(LoadSelection, cancellationToken);
        // An older version saved a package pick as typed, so the row for Windows' casing of it matches it without case.
        var chosen = SelectionResolver.Resolve(Catalog, selection).Tweaks.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);
        var (reports, others, _) = await Evaluated(cancellationToken);
        var apps = Catalog.Tweaks.Where(t => t.Category == "apps").Select(t => new AppEntry(t.Id, t.Title, t.Description,
            t.Operations.OfType<AppxRemoveOp>().Select(o => o.Name).ToList(), t.Tier, reports[t.Id].State, false, null, chosen.Contains(t.Id),
            null, false));
        // The other packages Windows lists, then those picked that it no longer lists: removed, so nothing is left to remove.
        AppEntry Package(Tweak t, string? description, TweakState? state)
        {
            var package = AppPackages.Package(t.Id)!;
            return new(t.Id, t.Title, description ?? package, [package], t.Tier, state, false, null, chosen.Contains(t.Id),
                KnownApps.Find(package)?.Rating, true);
        }
        var listed = (others ?? []).Where(o => o.Kept is null).Select(o =>
        {
            var r = reports[AppPackages.Id(o.Name)];
            return Package(r.Tweak, o.Installed ? null : "Only in the Windows image", r.State);
        }).OrderBy(a => a.Title, StringComparer.OrdinalIgnoreCase);
        var goneIds = selection.Include.Where(id => chosen.Contains(id) && AppPackages.Package(id) is { } package
            && !(others ?? []).Any(o => o.Name.Equals(package, StringComparison.OrdinalIgnoreCase))).Distinct(AppPackages.IdComparer).ToList();
        var names = await Task.Run(() => RemovedNames(goneIds), cancellationToken);
        var gone = goneIds.Select(id => Package(AppPackages.Named(Catalog.Find(id)!, names.GetValueOrDefault(id)), null,
            others is null ? TweakState.Unknown : TweakState.Applied));
        var kept = Guardrails.KeptApps.Select(k => new AppEntry(null, k.Title, "On the keep list", k.Packages, null, null, true, k.Reason, false,
            null, false));
        var locked = (others ?? []).Where(o => o.Kept is not null)
            .Select(o => new AppEntry(null, o.DisplayName ?? KnownApps.Find(o.Name)?.Name ?? o.Name, o.Name, [o.Name], null, null, true, o.Kept,
                false, null, true))
            .OrderBy(a => a.Title, StringComparer.OrdinalIgnoreCase);
        return [.. apps, .. listed, .. gone, .. kept, .. locked];
    }

    /// <summary>
    /// Windows' names for the apps removed app package tweaks took away, from the undo snapshots of their changes still in
    /// effect; those it can't read go without.
    /// </summary>
    private Dictionary<string, string?> RemovedNames(List<string> ids)
    {
        if (ids.Count == 0)
            return [];
        try
        {
            // An older version journaled a package pick under its id as typed.
            return new SqliteJournalStore(Database).InEffect().Where(t => ids.Contains(t.TweakId, AppPackages.IdComparer))
                .DistinctBy(t => t.TweakId, AppPackages.IdComparer)
                .ToDictionary(t => t.TweakId, t => t.Entries.Select(AppPackages.RemovedName).FirstOrDefault(n => n is not null), AppPackages.IdComparer);
        }
        catch (Exception e) when (e is RpcException { Code: "storage" } or SqliteException)
        {
            return [];
        }
    }
}
