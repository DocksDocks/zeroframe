using System.ComponentModel;
using System.Diagnostics;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;
using ChecklistReportDto = Zeroframe.Host.Contract.ChecklistReport;
using ScanFindingDto = Zeroframe.Host.Contract.ScanFinding;

namespace Zeroframe.Host;

/// <summary>
/// The RPC methods. Core isn't built for concurrent use, so everything that reads or changes the PC runs one at a time on
/// the thread pool. Changes also take the change lane: a second one while the first runs gets "busy". Reads of the
/// database alone, and system info (its own sources), don't wait for a run: SQLite takes concurrent connections. Nor does
/// changes.status, which reports the run.
/// </summary>
internal sealed class HostMethods(HostServices services, Action<string, object> publish, Action<string>? readTiming)
{
    /// <summary>How long an evaluation of the catalog is reused (it takes seconds) before reads evaluate again.</summary>
    private static readonly TimeSpan ReportsFresh = TimeSpan.FromSeconds(30);

    // SMBIOS text a board maker left unfilled.
    private static readonly HashSet<string> Placeholders = new(StringComparer.OrdinalIgnoreCase)
    {
        "To Be Filled By O.E.M.", "Default string", "System manufacturer", "System Product Name", "O.E.M.", "Not Applicable",
    };

    private readonly SemaphoreSlim _core = new(1, 1);
    private readonly Lock _gate = new();
    private readonly Lock _databaseGate = new();
    private ZeroframeDatabase? _database;
    private Task<Evaluation>? _reports;
    private bool _changing;
    private IReadOnlySet<string> _checklistIds = new HashSet<string>();
    // The last run and the last undo, for changes.status.
    private readonly Lock _statusGate = new();
    private RunRecord? _run;
    private UndoStatus? _undo;

    private TweakCatalog Catalog => services.Catalog;

    public Dictionary<string, Func<JsonElement, Task<object?>>> Handlers() => new(StringComparer.Ordinal)
    {
        ["system.getInfo"] = _ => Boxed(Task.Run(ReadSystemInfo)),
        ["system.restart"] = _ => RestartWindows(),
        ["tweaks.list"] = p => Boxed(ListTweaks(RpcDispatcher.Params<TweaksListParams>(p))),
        ["tweaks.get"] = p => Boxed(GetTweak(RpcDispatcher.Params<IdParams>(p))),
        ["tweaks.select"] = p => Boxed(SelectTweak(RpcDispatcher.Params<IdParams>(p))),
        ["plan.preview"] = p => Boxed(PreviewPlan(RpcDispatcher.Params<TweakIdsParams>(p))),
        ["plan.apply"] = p => Boxed(ApplyPlan(RpcDispatcher.Params<PlanApplyParams>(p))),
        ["setup.preview"] = _ => Boxed(PreviewSetup()),
        ["setup.answer"] = p => Boxed(AnswerSetup(RpcDispatcher.Params<SetupAnswerParams>(p))),
        ["setup.apply"] = p => Boxed(ApplySetup(RpcDispatcher.Params<SetupApplyParams>(p))),
        ["history.list"] = _ => Boxed(Task.Run(ListHistory)),
        ["history.revert"] = p => Boxed(RevertBatch(RpcDispatcher.Params<RevertParams>(p))),
        ["history.revertAll"] = p => Boxed(RevertAll(RpcDispatcher.Params<RevertAllParams>(p))),
        ["scan.run"] = _ => Boxed(Run(RunScan, "scan.run")),
        ["scan.fix"] = p => Boxed(FixFindings(RpcDispatcher.Params<ScanFixParams>(p))),
        ["changes.status"] = _ => Task.FromResult<object?>(Status()),
        ["apps.list"] = _ => Boxed(ListApps()),
        ["apps.setSelected"] = p => Boxed(SelectApp(RpcDispatcher.Params<SetSelectedParams>(p))),
        ["games.list"] = _ => Task.FromResult<object?>(Array.Empty<GameProfile>()),
        ["games.setAction"] = _ => throw new RpcException("notImplemented", "Game sessions come in a later version of Zeroframe."),
        ["checklist.list"] = _ => Boxed(ListChecklist()),
        ["checklist.setDone"] = p => Boxed(MarkChecklist(RpcDispatcher.Params<SetDoneParams>(p))),
    };

    private static async Task<object?> Boxed<T>(Task<T> task) => await task;

    /// <summary>Runs Core work on the thread pool, one piece at a time.</summary>
    private async Task<T> Run<T>(Func<T> work, string? timingName = null)
    {
        var trace = timingName is not null && readTiming is not null;
        var queued = trace ? Stopwatch.GetTimestamp() : 0;
        if (trace)
            ReadTiming(timingName!, "queued", queued);
        await _core.WaitAsync();
        try
        {
            if (!trace)
                return await Task.Run(work);

            var acquired = Stopwatch.GetTimestamp();
            ReadTiming(timingName!, "acquired", queued);
            return await Task.Run(() =>
            {
                var started = Stopwatch.GetTimestamp();
                ReadTiming(timingName!, "worker-start", acquired);
                try
                {
                    return work();
                }
                finally
                {
                    ReadTiming(timingName!, "worker-end", started);
                }
            });
        }
        finally
        {
            _core.Release();
        }
    }

    private void ReadTiming(string operation, string stage, long since)
    {
        // The call sites use fixed names only: no request data, inventory, paths or errors enter the smoke trace.
        try
        {
            readTiming?.Invoke(FormattableString.Invariant($"Core read {operation}: {stage} ({Stopwatch.GetElapsedTime(since).TotalMilliseconds:F0} ms)"));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // A diagnostic sink cannot change the RPC result or hold the Core lane after a failure.
        }
    }

    private T InventoryStage<T>(string name, Func<T> work)
    {
        if (readTiming is null)
            return work();
        var start = Stopwatch.GetTimestamp();
        ReadTiming("inventory", name + "-start", start);
        try
        {
            return work();
        }
        finally
        {
            ReadTiming("inventory", name + "-end", start);
        }
    }

    private void RequireAdmin()
    {
        if (!services.Elevated)
            throw new RpcException("needsAdmin", "This needs Zeroframe running as administrator.");
    }

    private ZeroframeDatabase Database
    {
        get
        {
            RequireAdmin();
            // Kept once open, but a failed open is tried again, e.g. after the user moved a folder it refused. Not a Lazy:
            // it keeps the failure, or in PublicationOnly mode can open (and migrate) twice at once.
            lock (_databaseGate)
            {
                try
                {
                    if (_database is null)
                    {
                        var opened = services.Database();
                        // The first read already opens it (the Overview's list loads the selection): from then on, the service's
                        // DriftGuard knows whose profile older batches' per-user changes are in (critique M10).
                        new SqliteJournalStore(opened).AdoptCurrentUser();
                        _database = opened;
                    }
                    return _database;
                }
                catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException or SqliteException)
                {
                    throw new RpcException("storage", $"Can't open Zeroframe's data: {e.Message}");
                }
            }
        }
    }

    private SettingsStore Settings => new(Database);

    /// <summary>The saved selection, in this version's terms; null when none is saved.</summary>
    private Selection? SavedSelection() =>
        Stored<Selection>(SettingsStore.SelectionKey, "Your saved selection") is { } saved ? SelectionEditor.Upgrade(saved) : null;

    /// <summary>
    /// Saves the selection, as every method that changes it does: without the ids this version has no tweak for, such as an
    /// earlier version's pick of Microsoft Edge (<see cref="SelectionEditor.Clean"/>).
    /// </summary>
    private void SaveSelection(Selection selection) => Settings.Set(SettingsStore.SelectionKey, SelectionEditor.Clean(selection, Catalog));

    private string[] ChecklistMarks() => Stored<string[]>(SettingsStore.ChecklistKey, "Your checklist marks") ?? [];

    private T? Stored<T>(string key, string what)
    {
        try
        {
            return Settings.Get<T>(key);
        }
        catch (JsonException)
        {
            throw new RpcException("storage", $"{what} can't be read here: another Zeroframe version may have written it.");
        }
    }

    private static RpcException Busy() => new("busy", "Zeroframe is still making other changes. Try again when they finish.");

    /// <summary>The name the app's runs take the change lease under.</summary>
    private const string LeaseHolder = "app";

    /// <summary>
    /// Takes the change lease another Zeroframe (the CLI, the service) may hold: "busy" while it does, "sessionOpen" when the
    /// change waits for a game session to end.
    /// </summary>
    private static LeaseHold Hold(Func<LeaseHold> take)
    {
        try
        {
            return take();
        }
        catch (ChangeRefusedException e)
        {
            throw new RpcException(e.SessionOpen ? "sessionOpen" : "busy", e.Message);
        }
    }

    /// <summary>Takes the change lane, or fails with "busy" while another change runs.</summary>
    private void BeginChange()
    {
        lock (_gate)
        {
            if (_changing)
                throw Busy();
            _changing = true;
        }
    }

    /// <summary>Fails with "busy" while a change runs, instead of waiting the whole run for the lane.</summary>
    private void RequireIdle()
    {
        lock (_gate)
        {
            if (_changing)
                throw Busy();
        }
    }

    private void EndChange()
    {
        lock (_gate)
        {
            _reports = null;
            _changing = false;
        }
    }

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
    private Task<Evaluation> Evaluated()
    {
        lock (_gate)
        {
            var usable = _reports?.Status switch
            {
                null or TaskStatus.Faulted or TaskStatus.Canceled => false,
                TaskStatus.RanToCompletion => _changing || services.Time.GetElapsedTime(_reports!.Result.Started) < ReportsFresh,
                _ => true, // In-flight reads still share the same work, even after a long wait.
            };
            if (!usable)
            {
                _reports = Run(() =>
                {
                    var started = services.Time.GetTimestamp();
                    // One platform, so the packages are listed once.
                    var platform = InventoryStage("platform", services.Platform);
                    var engine = InventoryStage("journal", () => new TweakEngine(platform, ReadJournal(), time: services.Time));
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
            return _reports!;
        }
    }

    private async Task<IReadOnlyDictionary<string, TweakReport>> Reports() => (await Evaluated()).Reports;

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

    private TweakEngine ReadEngine() => new(services.Platform(), ReadJournal(), time: services.Time);

    private async Task<IReadOnlyList<TweakSummary>> ListTweaks(TweaksListParams p)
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
        });
        var reports = await Reports();
        return Catalog.Tweaks
            .Where(t => p.Profile == ProfileId.Expert
                ? t.Tier == Tier.Expert
                : t.Tier != Tier.Expert && t.Profiles.Contains(p.Profile == ProfileId.Debloat ? "debloat" : "competitive"))
            .Select(t => Summary(reports[t.Id], leftOut.Contains(t.Id)))
            .ToList();
    }

    /// <summary>The tweaks the selection leaves out: its excludes, and the defaults that need one of them.</summary>
    private HashSet<string> LeftOut(Selection selection) =>
        selection.Exclude.Concat(SelectionResolver.Resolve(Catalog, selection).LeftOut.SelectMany(l => l.Tweaks).Select(t => t.Id))
            .ToHashSet(StringComparer.Ordinal);

    private async Task<TweakDetails> GetTweak(IdParams p)
    {
        var tweak = Find(p.Id);
        var reports = await Reports();
        // An app package the evaluation didn't list, such as one removed since or one Zeroframe keeps, is read now.
        var r = reports.GetValueOrDefault(tweak.Id) ?? await Run(() => ReadEngine().Evaluate(tweak));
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
        var kind = JsonSerializer.SerializeToElement(op.Operation, ZeroframeJson.Options).GetProperty("kind").GetString()!;
        return new TweakChange(kind, op.Description, e.Status, known ? e.Current : null, known ? e.Target : null, e.Note);
    }

    /// <summary>The tweak an id names; an app package Zeroframe keeps isn't found either, and the message says why.</summary>
    private Tweak Find(string id) =>
        Catalog.Find(id) ?? throw new RpcException("notFound", AppPackages.Kept(id) ?? $"Zeroframe has no tweak \"{id}\".");

    // ---- Plans and applying

    private ResolvedSelection Resolve(Selection selection)
    {
        var resolved = SelectionResolver.Resolve(Catalog, selection);
        return resolved.Errors.Count == 0 ? resolved : throw new RpcException("selection", string.Join(" ", resolved.Errors));
    }

    /// <summary>The serializer doesn't check list elements for null, and an empty list must not be read as "all".</summary>
    private static void RequireIds(IReadOnlyList<string> ids, string none)
    {
        if (ids.Count == 0)
            throw new RpcException("invalidParams", none);
        if (ids.Any(string.IsNullOrEmpty))
            throw new RpcException("invalidParams", "The request has an empty id.");
    }

    private ResolvedSelection ResolvePicks(IReadOnlyList<string> ids)
    {
        RequireIds(ids, "Pick at least one tweak.");
        foreach (var id in ids)
            Find(id);
        return Resolve(new Selection { Profiles = [], Include = [.. ids.Distinct(StringComparer.Ordinal)] });
    }

    private static PlanItem Item(Tweak t, PackagePreview? package) => new(t.Id, t.Title, t.Category, t.RequiresReboot, package);

    /// <summary>
    /// What each pending driver install puts on the PC, by tweak id: from Zeroframe's list and the evaluation, never Windows
    /// Update, with the games running now that must close first.
    /// </summary>
    private async Task<IReadOnlyDictionary<string, PackagePreview>> Packages(IEnumerable<TweakReport> reports)
    {
        var installs = reports.Where(r => r.HasWork && Installs.Any(r.Tweak)).ToList();
        if (installs.Count == 0)
            return new Dictionary<string, PackagePreview>();
        return await Run<IReadOnlyDictionary<string, PackagePreview>>(() =>
        {
            var processes = services.Platform().Processes;
            return installs.Select(r => (r.Tweak.Id, Package: Installs.Preview(r, Catalog, processes)))
                .Where(i => i.Package is not null)
                .ToDictionary(i => i.Id, i => i.Package!, StringComparer.Ordinal);
        });
    }

    private async Task<PlanPreview> PreviewPlan(TweakIdsParams p)
    {
        var resolved = ResolvePicks(p.TweakIds);
        // Windows' names for the other app packages come with the evaluation, and so do the drivers the devices run now, so
        // only a plan with one of them waits for it.
        var reports = resolved.Tweaks.Any(t => AppPackages.Package(t.Id) is not null || Installs.Any(t)) ? await Reports() : null;
        var packages = await Packages(resolved.Tweaks.Select(t => reports?.GetValueOrDefault(t.Id)).OfType<TweakReport>());
        var items = resolved.Tweaks.Select(t => Item(reports?.GetValueOrDefault(t.Id)?.Tweak ?? t, packages.GetValueOrDefault(t.Id))).ToList();
        // As setup's preview does: only a plan that turns Memory integrity on, rather than finding it on, reads the drivers.
        var integrity = resolved.Tweaks.FirstOrDefault(t => t.Id == DriverAudit.MemoryIntegrityTweak);
        var (blockers, blockerWarning) = integrity is null
            ? ([], null)
            : await Run(() => ReadEngine().Evaluate(integrity).HasWork ? MemoryIntegrityBlockers() : ([], null));
        return new PlanPreview(items, resolved.Tweaks.Any(t => t.RequiresReboot), resolved.AddedDependencies,
            blockerWarning is null ? [] : [blockerWarning], blockers);
    }

    private async Task<ApplyStarted> ApplyPlan(PlanApplyParams p)
    {
        RequireAdmin();
        var resolved = ResolvePicks(p.TweakIds);
        BeginChange();
        LeaseHold? hold = null;
        Selection? previous;
        SelectionEdit? edit;
        try
        {
            // Before the selection is saved: a refused run changes nothing.
            hold = await Run(() => Hold(() => LeaseHold.Apply(Database, LeaseHolder, resolved.Tweaks, services.Time)));
            // What the run applies joins the saved selection, as setup --include does: otherwise setup would list it as left
            // over. That includes dependencies the selection left out, which would otherwise make it refuse the picks, and,
            // as selecting an app does (ChooseIds), the tweaks that leaving one of them out left out.
            // The batch keeps what joined, so undoing the whole run takes it back out. App picks joined already: the Apps
            // screen saves one when it's ticked, before its run, so the batch keeps those too.
            (previous, edit) = await Run(() =>
            {
                var saved = SavedSelection();
                var current = saved ?? new Selection();
                var ids = AppPackages.IdComparer;
                var chosen = SelectionResolver.Resolve(Catalog, current).Tweaks.Select(t => t.Id).ToHashSet(ids);
                var added = resolved.Tweaks.Select(t => t.Id).Where(id => !chosen.Contains(id)).ToList();
                added.AddRange(SelectionEditor.Back(current, added));
                var updated = SelectionEditor.Modify(current, Catalog, added, []);
                Resolve(updated);
                SaveSelection(updated);
                var apps = p.TweakIds.Where(id => current.Include.Contains(id, ids) && Find(id).Category == "apps");
                string[] included = [.. added.Except(current.Include, ids).Union(apps, ids)];
                string[] unexcluded = [.. added.Intersect(current.Exclude, ids)];
                var joined = included.Length + unexcluded.Length == 0 ? null : new SelectionEdit(included, unexcluded);
                return (saved, joined);
            });
        }
        catch
        {
            hold?.Dispose();
            EndChange();
            throw;
        }
        // A run the restore point stopped changed nothing, so neither does it change what setup applies.
        return StartApply(hold, resolved.Tweaks, new RunRequest("plan.apply", p.Items, TweakIds: p.TweakIds), p.SkipRestorePoint, allowInstalls: true, edit,
            aborted: () =>
        {
            if (previous is null)
                Settings.Remove(SettingsStore.SelectionKey);
            else
                SaveSelection(previous);
        });
    }

    private async Task<ApplyStarted> ApplySetup(SetupApplyParams p)
    {
        RequireAdmin();
        BeginChange();
        IReadOnlyList<Tweak> tweaks;
        LeaseHold hold;
        try
        {
            // The scan runs now, as scan.fix does, so its fixes are made for what the PC has now. They join the same
            // batch: one restore point, one undo.
            (tweaks, hold) = await Run<(IReadOnlyList<Tweak>, LeaseHold)>(() =>
            {
                var selection = SavedSelection() ?? new Selection();
                var resolved = Resolve(selection);
                IReadOnlyList<Tweak> all = [.. resolved.Tweaks, .. SelectionResolver.SetupFixes(Catalog, selection, resolved, ScanFixes(services.Platform()))];
                return (all, Hold(() => LeaseHold.Apply(Database, LeaseHolder, all, services.Time)));
            });
        }
        catch
        {
            EndChange();
            throw;
        }
        return StartApply(hold, tweaks, new RunRequest("setup.apply", p.Items), p.SkipRestorePoint, allowInstalls: true, newUsers: p.NewUsers);
    }

    /// <summary>What started a run, which changes.status hands back.</summary>
    /// <param name="Items">The page's rows for the run; null lists the tweaks it applies.</param>
    /// <param name="TweakIds">plan.apply's picks.</param>
    /// <param name="FindingIds">scan.fix's findings.</param>
    private sealed record RunRequest(string Method, IReadOnlyList<PlanItem>? Items, IReadOnlyList<string>? TweakIds = null,
        IReadOnlyList<string>? FindingIds = null);

    /// <summary>A run's start and the events it sent so far. Read and written under <see cref="_statusGate"/>.</summary>
    private sealed class RunRecord(RunStatus start)
    {
        public bool RestorePoint { get; set; }

        public List<ApplyProgress> Progress { get; } = [];

        public ApplyFinished? Finished { get; set; }

        public RunStatus Status() => start with { RestorePoint = RestorePoint, Progress = [.. Progress], Finished = Finished };
    }

    /// <summary>The last run and undo, answered at once: never behind the change lane, which the run it reports holds.</summary>
    private ChangeStatus Status()
    {
        lock (_statusGate)
            return new ChangeStatus(_run?.Status(), _undo);
    }

    /// <summary>
    /// Starts the run and returns its id at once; progress and the end arrive as events, and changes.status reports them
    /// from now on. Needs the change lane and the change lease, which it ends and releases.
    /// </summary>
    /// <param name="allowInstalls">
    /// The user confirmed a plan or setup that lists the driver installs, so they may run (<see cref="ApplyOptions.AllowInstalls"/>).
    /// </param>
    /// <param name="selection">What the run added to the saved selection, kept with its batch.</param>
    /// <param name="aborted">Runs in the change lane when the restore point stopped the run before anything changed.</param>
    /// <param name="newUsers">Also make user tweaks' registry changes for accounts created later.</param>
    private ApplyStarted StartApply(LeaseHold hold, IReadOnlyList<Tweak> tweaks, RunRequest request, bool skipRestorePoint, bool allowInstalls,
        SelectionEdit? selection = null, Action? aborted = null, bool newUsers = false)
    {
        var batchId = TweakEngine.NewBatchId(services.Time);
        // Before the reply, so a read right after it finds the run. The last undo goes, as the page that starts a run puts it
        // away: a page that loads again would take it as this run's.
        var run = new RunRecord(new RunStatus(request.Method, batchId, request.TweakIds ?? [], request.FindingIds ?? [], newUsers, skipRestorePoint,
            request.Items ?? [.. tweaks.Select(t => Item(t, null))], false, [], null));
        lock (_statusGate)
        {
            _run = run;
            _undo = null;
        }
        _ = Task.Run(async () =>
        {
            ApplyFinished finished;
            try
            {
                var (result, explorer) = await Run(() =>
                {
                    var platform = services.Platform();
                    var engine = ChangeEngine(platform, hold.Journal(new SqliteJournalStore(Database)));
                    var applied = engine.Apply(tweaks, new ApplyOptions
                    {
                        BatchId = batchId,
                        RunKind = request.Method switch
                        {
                            "plan.apply" => ChangeRunKind.Apply,
                            "setup.apply" => ChangeRunKind.Setup,
                            "scan.fix" => ChangeRunKind.ScanFix,
                            _ => throw new InvalidOperationException("Unknown apply run kind."),
                        },
                        CreateRestorePoint = !skipRestorePoint,
                        Selection = selection,
                        Progress = new Reporter(step => Publish(step, hold, run)),
                        NewUsers = newUsers,
                        AllowInstalls = allowInstalls,
                    });
                    if (applied.Aborted)
                        aborted?.Invoke();
                    // Still in the run, so no other change starts while Explorer comes back.
                    return (applied, applied.RestartExplorer ? ExplorerRestart.Run(platform) : null);
                });
                // When every change was rolled back, or kept on purpose by the rollback, there is nothing to undo.
                finished = new ApplyFinished(batchId, result.Tweaks.Any(t => t.Changed > t.Kept.Count), result.RestorePointError, result.RebootNeeded, null, explorer,
                    [.. result.Recheck.Select(id => Catalog.Find(id)?.Title ?? id)]);
            }
            catch (Exception e)
            {
                // Out of memory too: nothing awaits this task, and the app goes on, so the run must still end for the page.
                finished = new ApplyFinished(batchId, Journaled(batchId), null, false, e.Message, null, []);
            }
            finally
            {
                // Also when the run dies: a hold left behind renews the lease, and every other Zeroframe change, for good.
                hold.Dispose();
                EndChange();
            }
            lock (_statusGate)
                run.Finished = finished;
            publish(RpcContract.ApplyFinishedEvent, finished);
        });
        return new ApplyStarted(batchId);
    }

    /// <summary>The batch holds changes History lists, so there is something to undo.</summary>
    private bool Journaled(string batchId)
    {
        try
        {
            return new SqliteJournalStore(Database).List().Any(b => b.Id == batchId && b.Entries > 0);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return false;
        }
    }

    /// <param name="hold">Names what a game session holds of a skipped tweak.</param>
    /// <param name="run">Keeps each event for changes.status before it goes out, so a page may find an event in the status and
    /// then get it too, in either order.</param>
    private void Publish(ApplyStep step, LeaseHold hold, RunRecord run)
    {
        switch (step)
        {
            case RestorePointStep r:
                lock (_statusGate)
                    run.RestorePoint = true;
                publish(RpcContract.ApplyRestorePointEvent, new ApplyRestorePoint(r.BatchId));
                break;
            case TweakStep s:
                var t = s with { Message = hold.Explain(s.TweakId, s.Message) };
                var message = t.Status switch
                {
                    TweakStepStatus.Failed when t.Changed > 0 =>
                        $"{t.Message} {(t.Changed == 1 ? "1 change" : $"{t.Changed} changes")} couldn't be undone; undo the batch in History to retry.",
                    // A message on a finished tweak says what it didn't make for new accounts.
                    TweakStepStatus.Done when t.RebootNeeded =>
                        t.Message is null ? "Takes effect after a restart." : $"Takes effect after a restart. {t.Message}",
                    _ => t.Message,
                };
                var progress = new ApplyProgress(t.BatchId, t.Index, t.Total, t.TweakId, t.Status, message);
                lock (_statusGate)
                    run.Progress.Add(progress);
                publish(RpcContract.ApplyProgressEvent, progress);
                break;
        }
    }

    /// <summary>Reports on the applying thread, so events keep their order.</summary>
    private sealed class Reporter(Action<ApplyStep> report) : IProgress<ApplyStep>
    {
        public void Report(ApplyStep value) => report(value);
    }

    // ---- Setup

    /// <summary>The saved selection, or the default when there is none or the database needs admin, with a warning saying so.</summary>
    private (Selection Selection, string? Warning) LoadSelection()
    {
        if (!services.Elevated)
            return (new Selection(), "Showing the default selection: run Zeroframe as administrator to use yours.");
        return (SavedSelection() ?? new Selection(), null);
    }

    private async Task<SetupPreview> PreviewSetup()
    {
        var (selection, warning) = await Task.Run(LoadSelection);
        var resolved = Resolve(selection);
        var reports = await Reports();
        var (fixes, unlisted) = await Run(() =>
        {
            var platform = services.Platform();
            var engine = new TweakEngine(platform, ReadOnlyJournal.Instance, time: services.Time);
            return (SelectionResolver.SetupFixes(Catalog, selection, resolved, ScanFixes(platform)).Select(engine.Evaluate).ToList(),
                // Picked app packages the evaluation didn't list, such as one removed since.
                resolved.Tweaks.Where(t => !reports.ContainsKey(t.Id)).ToDictionary(t => t.Id, engine.Evaluate, StringComparer.Ordinal));
        });
        var chosen = resolved.Tweaks.Select(t => reports.GetValueOrDefault(t.Id) ?? unlisted[t.Id]).ToList();
        var pending = chosen.Where(r => r.HasWork).Concat(fixes.Where(r => r.HasWork)).ToList();
        var (blockers, blockerWarning) = pending.Any(r => r.Tweak.Id == DriverAudit.MemoryIntegrityTweak)
            ? await Run(MemoryIntegrityBlockers)
            : ([], null);
        var packages = await Packages(pending);
        // Without admin the saved selection can't be read, so what it answers isn't known; nor could an answer be saved.
        // A feature this PC doesn't have isn't worth a question.
        var choices = !services.Elevated ? [] : SelectionResolver.Unanswered(Catalog, selection)
            .Select(t => reports[t.Id])
            .Where(r => r.State != TweakState.NotApplicable)
            .Select(r => new SetupChoice(r.Tweak.Id, r.Tweak.Title, r.Tweak.Category, r.Tweak.Loses!, r.State, r.Tweak.SuggestRemove))
            .ToList();
        return new SetupPreview(
            pending.Select(r => Item(r.Tweak, packages.GetValueOrDefault(r.Tweak.Id))).ToList(),
            pending.Any(r => r.Tweak.RequiresReboot),
            resolved.AddedDependencies,
            pending.Sum(r => r.Pending.Count()),
            chosen.Count(r => r.State == TweakState.Applied),
            chosen.Count(r => r.State == TweakState.NotApplicable),
            chosen.Where(r => r.State == TweakState.Unknown).Select(r => new UnknownTweak(r.Tweak.Id, r.Tweak.Title, r.StateReason)).ToList(),
            [.. resolved.Warnings, .. resolved.LeftOut.Select(left => LeftOutWarning(left, reports)), .. blockerWarning is null ? Array.Empty<string>() : [blockerWarning], .. warning is null ? Array.Empty<string>() : [warning]],
            choices,
            blockers);
    }

    /// <summary>The drivers Memory integrity may keep from loading; when they can't be read, a warning saying so instead.</summary>
    private (IReadOnlyList<MemoryIntegrityBlocker> Blockers, string? Warning) MemoryIntegrityBlockers()
    {
        try
        {
            return (DriverAudit.MemoryIntegrityBlockers(services.ScanSources()), null);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return ([], $"Couldn't check which drivers Memory integrity may block: {e.Message}");
        }
    }

    /// <summary>
    /// Defaults the selection leaves out, by title, and the screen that brings them back: Apps for an app, else Optimize.
    /// Optimize locks a tweak that's applied, but offers to add it to setup (tweaks.select). One it can do neither with,
    /// such as one it can't read, leaves a default that needs it to apply, which brings it along as a dependency. Worded
    /// like the UI's LeftOutNotice: "bring them back" could read as reinstalling a removed app.
    /// </summary>
    private static string LeftOutWarning(LeftOutDefaults left, IReadOnlyDictionary<string, TweakReport> reports)
    {
        // What Optimize lets the user switch on: no apps, and only tweaks with changes left.
        bool Switchable(Tweak t) => t.Category != "apps" && reports[t.Id].State is TweakState.NotApplied or TweakState.Partial;
        var step = left.Need.Category == "apps" ? $"select {left.Need.Title} on the Apps screen"
            : Switchable(left.Need) ? $"apply {left.Need.Title} from Optimize"
            : reports[left.Need.Id].State == TweakState.Applied ? $"add {left.Need.Title} to setup from Optimize"
            : left.Tweaks.FirstOrDefault(Switchable) is { } dependent ? $"apply {dependent.Title} from Optimize"
            : null;
        return step is null ? left.Reason : $"{left.Reason} To have setup apply {left.All}, {step}.";
    }

    /// <summary>The scan's automatic fixes; findings that need the user's hands stay on the Overview.</summary>
    private IReadOnlyList<Tweak> ScanFixes(PlatformContext platform) => new Scanner(platform, services.ScanSources()).Run().Fixes;

    private async Task<SelectionChange> AnswerSetup(SetupAnswerParams p)
    {
        RequireAdmin();
        RequireIds([.. p.Remove, .. p.Keep], "Answer at least one choice.");
        foreach (var id in p.Remove.Concat(p.Keep))
        {
            if (!Find(id).AskInSetup)
                throw new RpcException("invalidParams", $"{Find(id).Title} isn't one of setup's choices.");
        }
        if (p.Remove.Intersect(p.Keep, StringComparer.Ordinal).FirstOrDefault() is { } both)
            throw new RpcException("invalidParams", $"{Find(both).Title} can't be both kept and removed.");
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited.
            RequireIdle();
            return Choose([.. p.Remove.Distinct(StringComparer.Ordinal)], [.. p.Keep.Distinct(StringComparer.Ordinal)]);
        });
    }

    // ---- History

    private IReadOnlyList<HistoryBatch> ListHistory()
    {
        var store = new SqliteJournalStore(Database);
        return ListHistory(store, Catalog, ChangeEngine(services.Platform(), store));
    }

    internal static IReadOnlyList<HistoryBatch> ListHistory(IJournalStore store, TweakCatalog catalog, TweakEngine engine)
    {
        var batches = new List<HistoryBatch>();
        foreach (var summary in store.List())
        {
            JournalBatch? batch;
            try
            {
                batch = store.Load(summary.Id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                batch = null;
            }
            // A readable batch's display and confirmation token describe exactly the same loaded entries, even when
            // another writer changed it after List. Failed entries count; apply's own rolled-back entries do not.
            var entries = batch?.Entries.Where(e => e.Status != EntryStatus.RolledBack).ToList();
            var changes = entries?.Count ?? summary.Entries;
            if (changes == 0)
                continue;
            var active = entries?.Count(e => e.NeedsUndo) ?? summary.Active;
            var failed = entries?.Count(e => e.Status is EntryStatus.Failed or EntryStatus.RevertFailed) ?? summary.Failed;
            var status = active == 0 ? HistoryStatus.Reverted : active == changes ? HistoryStatus.Applied : HistoryStatus.Partial;
            var tweaks = (entries ?? [])
                .GroupBy(e => e.TweakId, StringComparer.Ordinal)
                .Select(g => new HistoryTweak(g.Key,
                    catalog.Find(g.Key) is { } tweak ? Title(tweak, g) : g.First().Description,
                    g.Count(),
                    g.Count(e => e.NeedsUndo),
                    g.Count(e => e.Status == EntryStatus.RevertFailed),
                    g.Any(DriverUpdateHandler.StaysOnUndo),
                    g.Count(DriverUpdateHandler.KeptOnUndo),
                    engine.DependentUndoIds(batch!, new HashSet<string>([g.Key], StringComparer.Ordinal))))
                .ToList();
            batches.Add(new HistoryBatch(batch?.Id ?? summary.Id, batch?.CreatedAt ?? summary.CreatedAt,
                (batch is null ? summary.RestorePoint : batch.RestorePoint) is not null, status,
                changes, active, failed, batch is not null, tweaks, batch is null ? null : LastEntry(batch), engine.BackupFolder(summary.Id)));
        }
        return batches;
    }

    private static int LastEntry(JournalBatch batch) => batch.Entries.Count == 0 ? -1 : batch.Entries.Max(e => e.Seq);

    private static RpcException HistoryChanged() =>
        new("historyChanged", "The undo history changed after confirmation. Refresh History and try again.");

    private static void RequireExtent(JournalBatch batch, int lastEntry)
    {
        if (LastEntry(batch) != lastEntry)
            throw HistoryChanged();
    }

    private static void RequireBatchExtent(string batchId, int? lastEntry)
    {
        if (string.IsNullOrWhiteSpace(batchId) || lastEntry < -1)
            throw new RpcException("invalidParams", "Undo needs a batch id and a valid confirmed history extent.");
    }

    private static JournalBatch ConfirmedBatch(SqliteJournalStore store, string batchId, int lastEntry)
    {
        var batch = Load(store, batchId) ?? throw new RpcException("notFound", $"Zeroframe has no batch \"{batchId}\".");
        if (TweakEngine.RevertRefusal(batch) is { } refusal)
            throw new RpcException("invalidParams", refusal);
        RequireExtent(batch, lastEntry);
        return batch;
    }

    private IReadOnlyList<RevertDependent> Dependents(JournalBatch batch, IReadOnlyList<string> ids) =>
        [.. ids.Select(id => new RevertDependent(id,
            Catalog.Find(id) is { } tweak ? Title(tweak, batch.Entries)
                : batch.Entries.First(e => e.TweakId == id).Description))];

    /// <summary>A tweak's title in History: one that removed another app package names it as Windows did, which the undo snapshots keep.</summary>
    private static string Title(Tweak tweak, IEnumerable<JournalEntry> entries) =>
        AppPackages.Named(tweak, entries.Where(e => e.TweakId == tweak.Id).Select(AppPackages.RemovedName).FirstOrDefault(n => n is not null)).Title;

    private Task<RevertSummary> RevertBatch(RevertParams p)
    {
        RequireBatchExtent(p.BatchId, p.LastEntry);
        if (p.TweakIds is not null)
            RequireIds(p.TweakIds, "Pick at least one tweak to undo.");
        return RunUndo(p.BatchId, p.TweakIds, () =>
        {
            var store = new SqliteJournalStore(Database);
            var batch = ConfirmedBatch(store, p.BatchId, p.LastEntry);
            var only = p.TweakIds?.ToHashSet(StringComparer.Ordinal);
            var platform = services.Platform();
            var engine = ChangeEngine(platform, store);
            var expanded = only is null ? null : new HashSet<string>(only, StringComparer.Ordinal);
            expanded?.UnionWith(engine.DependentUndoIds(batch, only));
            using var hold = Hold(() => LeaseHold.Revert(Database, LeaseHolder,
                batch.Entries.Where(e => e.NeedsUndo && (expanded is null || expanded.Contains(e.TweakId))), services.Time));
            // A concurrent apply may have appended entries before acquisition. Never restore beyond the confirmed
            // scope or continue under the old resource set; ordinary undo of existing entries may safely shrink it.
            batch = ConfirmedBatch(store, p.BatchId, p.LastEntry);
            var undoneBefore = Undone(batch);
            var result = ChangeEngine(platform, hold.Journal(store)).Revert(batch, new RevertOptions { TweakIds = only });
            // Undoing a tweak by name, or a batch of that one tweak, says the user doesn't want it: setup leaves it out rather than
            // make the change again. Undoing a run of several tweaks only rolls that run back, with what it added to the selection.
            // A tweak whose change stays for another account to undo is still in effect, so its place in the selection stays too.
            var elsewhere = Elsewhere(result);
            IReadOnlyCollection<string> undone = only ?? [.. batch.Entries.Where(e => e.Status != EntryStatus.RolledBack).Select(e => e.TweakId).Distinct()];
            var leftOut = only is not null || undone.Count == 1 ? LeaveOut([.. undone.Where(id => !elsewhere.Contains(id))], batch) : [];
            if (only is null)
                TakeBack(store, batch, undoneBefore, elsewhere);
            return new RevertSummary(result.Restored, [.. result.Errors.Select(hold.ExplainUndo)], leftOut,
                result.RestartExplorer ? ExplorerRestart.Run(platform) : null, result.Kept, [.. result.OtherAccounts.Select(c => c.Text)], result.RebootNeeded,
                Dependents(batch, result.SucceededDependents), Dependents(batch, result.FailedDependents));
        });
    }

    /// <summary>
    /// Takes what an undone run added to the saved selection back out, so setup doesn't make its changes again: defaults
    /// stay defaults, and setup asks about its choices again. A tweak picked since that needs one the run took out of
    /// the excludes keeps it out of them. A selection this version can't read stays as it is, so the undo still finishes.
    /// </summary>
    /// <param name="undone">Tweaks of the batch an earlier undo took out of effect, which stay as they are: undoing one alone
    /// left it out already, and it may have been picked again since, by a later run or after a retried undo. So do the
    /// tweaks a later run still has in effect: picking one this run had brought back changed nothing in the selection, so
    /// only this run's edit holds it.</param>
    /// <param name="elsewhere">Tweaks this undo left in effect for another account or because a newer batch touches their settings (<see cref="Elsewhere"/>), which
    /// stay too.</param>
    private void TakeBack(SqliteJournalStore store, JournalBatch batch, IReadOnlySet<string> undone, IReadOnlySet<string> elsewhere)
    {
        if (batch.Selection is not { } recorded)
            return;
        var kept = AppliedSince(store, batch.Id);
        kept.UnionWith(undone);
        kept.UnionWith(elsewhere);
        var edit = new SelectionEdit([.. recorded.Included.Except(kept)], [.. recorded.Unexcluded.Except(kept)]);
        Selection? saved;
        try
        {
            saved = SavedSelection();
        }
        catch (RpcException e) when (e.Code == "storage")
        {
            return;
        }
        if (saved is null)
            return;
        // A run from before a split made the new tweak's change under the old one, so it goes back out with the old one,
        // unless it's picked on its own.
        var split = SelectionEditor.SplitOff(Catalog, edit.Unexcluded, batch.Entries).Where(id => !saved.Include.Contains(id) && !kept.Contains(id));
        edit = edit with { Unexcluded = [.. edit.Unexcluded, .. split] };
        var updated = SelectionEditor.TakeBack(saved, edit);
        if (SelectionResolver.Resolve(Catalog, updated).Errors.Count > 0)
            updated = SelectionEditor.TakeBack(saved, edit with { Unexcluded = [] });
        SaveSelection(updated);
    }

    /// <summary>Tweaks with changes still in effect from runs after the batch; batches that can't be read are skipped.</summary>
    private static HashSet<string> AppliedSince(SqliteJournalStore store, string batchId)
    {
        var later = store.List().TakeWhile(b => b.Id != batchId).Select(b => b.Id).ToHashSet(StringComparer.Ordinal);
        return store.InEffect().Where(t => t.Batches.Any(later.Contains)).Select(t => t.TweakId).ToHashSet(StringComparer.Ordinal);
    }

    /// <summary>Tweaks still in effect due to a different account or possible overlap with newer journal entries.</summary>
    private static HashSet<string> Elsewhere(RevertResult result) =>
        result.OtherAccounts.Select(c => c.TweakId).Concat(result.BlockedByNewerBatches).ToHashSet(StringComparer.Ordinal);

    /// <summary>The batch's tweaks whose every change was undone already; read before the next undo changes that.</summary>
    private static HashSet<string> Undone(JournalBatch batch) =>
        batch.Entries.Where(e => e.Status != EntryStatus.RolledBack)
            .GroupBy(e => e.TweakId, StringComparer.Ordinal)
            .Where(g => g.All(e => e.Status == EntryStatus.Reverted))
            .Select(g => g.Key)
            .ToHashSet(StringComparer.Ordinal);

    /// <summary>Leaves undone tweaks out of setup, with the selected tweaks that need them; those of them setup chose until now.</summary>
    /// <param name="batch">The batch they were undone from, which names the app packages they removed.</param>
    private List<LeftOutTweak> LeaveOut(IReadOnlyCollection<string> ids, JournalBatch batch)
    {
        // Undoing a tweak from before a split undid the new tweak's change with it.
        ids = [.. ids, .. SelectionEditor.SplitOff(Catalog, ids, batch.Entries)];
        var saved = SavedSelection() ?? new Selection();
        var chosen = Chosen(saved);
        var drop = ids.Where(chosen.Contains).ToList();
        // One that leaving another out left out already is out on purpose now, so picking that other again leaves it out.
        var recorded = ids.Where(id => !chosen.Contains(id) && saved.BackWith.ContainsKey(id)).ToList();
        if (drop.Count + recorded.Count == 0)
            return [];
        // Selecting an app again, or applying a tweak again, brings back what leaving it out left out (Back), so those need
        // no step of their own. An undone tweak does, even one that needs another undone with it.
        var leftOut = ChooseIds([], [.. drop, .. recorded]).LeftOut;
        return [.. drop.Concat(leftOut.Keys).Select(id => Catalog.Find(id)!)
            .Select(t => new LeftOutTweak(t.Id, Title(t, batch.Entries), t.Category, leftOut.TryGetValue(t.Id, out var needs) ? needs[0] : null))];
    }

    /// <summary>An engine for a change: it leaves the user's own settings out while the app runs as another account.</summary>
    private TweakEngine ChangeEngine(PlatformContext platform, IJournalStore journal) =>
        new(platform, journal, time: services.Time, changeLog: services.ChangeLog) { OtherAccount = services.OtherAccount };

    /// <summary>Preflights the entire current active set under one global lease before restoring any snapshot.</summary>
    private Task<RevertSummary> RevertAll(RevertAllParams p)
    {
        if (p.Batches is null)
            throw new RpcException("invalidParams", "Undo everything needs the confirmed history batches.");
        var confirmed = new Dictionary<string, int?>(StringComparer.Ordinal);
        foreach (var extent in p.Batches)
        {
            if (extent is null)
                throw new RpcException("invalidParams", "Undo everything has an invalid batch extent.");
            RequireBatchExtent(extent.BatchId, extent.LastEntry);
            if (!confirmed.TryAdd(extent.BatchId, extent.LastEntry))
                throw new RpcException("invalidParams", "Undo everything must not repeat a batch id.");
        }
        return RunUndo(null, null, () =>
        {
            using var hold = Hold(() => LeaseHold.RevertAll(Database, LeaseHolder, services.Time));
            var store = new SqliteJournalStore(Database);
            var batches = new List<JournalBatch>();
            var errors = new List<string>();
            foreach (var summary in store.List().Where(b => b.Active > 0))
            {
                if (!confirmed.TryGetValue(summary.Id, out var extent))
                    throw HistoryChanged();
                JournalBatch? batch;
                try
                {
                    batch = Load(store, summary.Id);
                }
                catch (RpcException e) when (e.Code == "storage")
                {
                    if (extent is not null)
                        throw HistoryChanged();
                    errors.Add(e.Message);
                    continue;
                }
                // A confirmed batch may now be absent or fully undone, but nothing newly active may join this undo.
                if (batch is null || !batch.Entries.Any(e => e.NeedsUndo))
                    continue;
                if (extent is null)
                    throw HistoryChanged();
                RequireExtent(batch, extent.Value);
                if (TweakEngine.RevertRefusal(batch) is { } refusal)
                    throw new RpcException("invalidParams", refusal);
                batches.Add(batch);
            }
            var options = new RevertOptions { RunId = Guid.NewGuid().ToString("N") };
            var platform = services.Platform();
            var engine = ChangeEngine(platform, hold.Journal(store));
            var restored = 0;
            var kept = new List<string>();
            var otherAccounts = new List<string>();
            var restartExplorer = false;
            var restartWindows = false;
            // List already orders newest first. Restore only these prevalidated loaded snapshots.
            foreach (var batch in batches)
            {
                var undoneBefore = Undone(batch);
                var result = engine.Revert(batch, options);
                TakeBack(store, batch, undoneBefore, Elsewhere(result));
                restored += result.Restored;
                errors.AddRange(result.Errors);
                kept.AddRange(result.Kept);
                otherAccounts.AddRange(result.OtherAccounts.Select(c => c.Text));
                restartExplorer |= result.RestartExplorer;
                restartWindows |= result.RebootNeeded;
            }
            return new RevertSummary(restored, errors, [], restartExplorer ? ExplorerRestart.Run(platform) : null,
                kept, otherAccounts, restartWindows, [], []);
        });
    }

    private static JournalBatch? Load(SqliteJournalStore store, string id)
    {
        try
        {
            return store.Load(id);
        }
        catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
        {
            throw new RpcException("storage", $"Batch {id} can't be read here: another Zeroframe version may have written it.");
        }
    }

    /// <summary>
    /// An undo, which finishes before it replies. changes.status reports it from when it starts until the next one, and
    /// undo.finished says how it ended, for a page that loaded again meanwhile and so waits for no reply.
    /// </summary>
    /// <param name="batchId">The batch it undoes; null for every batch.</param>
    /// <param name="tweakIds">Only these tweaks of the batch; null for all of them.</param>
    private async Task<RevertSummary> RunUndo(string? batchId, IReadOnlyList<string>? tweakIds, Func<RevertSummary> work)
    {
        RequireAdmin();
        BeginChange();
        var undo = new UndoStatus(batchId, tweakIds, true, null, null);
        lock (_statusGate)
            _undo = undo;
        try
        {
            var summary = await Run(work);
            undo = undo with { Running = false, Summary = summary };
            return summary;
        }
        catch (Exception e)
        {
            // Out of memory too: the app goes on after it (App.OnDispatcherUnhandledException), so the undo must still end.
            undo = undo with { Running = false, Error = RpcDispatcher.ErrorOf(e) };
            throw;
        }
        finally
        {
            EndChange();
            lock (_statusGate)
                _undo = undo;
            publish(RpcContract.UndoFinishedEvent, undo);
        }
    }

    // ---- Scan

    private ScanReport RunScan()
    {
        var result = new Scanner(services.Platform(), services.ScanSources()).Run();
        return new ScanReport(result.Findings.Select(f => new ScanFindingDto(f.Id, f.Title, f.Severity, f.Current, f.Expected, f.Explanation,
            f.Instructions, f.Sources, f.Fix is not null, f.Fix?.RequiresReboot == true, f.Fix?.Description)).ToList(), result.Skipped);
    }

    private async Task<ApplyStarted> FixFindings(ScanFixParams p)
    {
        RequireAdmin();
        RequireIds(p.FindingIds, "Pick at least one finding.");
        BeginChange();
        IReadOnlyList<Tweak> fixes;
        LeaseHold hold;
        try
        {
            // Scan again: the fixes are made for what the PC has now.
            (fixes, hold) = await Run<(IReadOnlyList<Tweak>, LeaseHold)>(() =>
            {
                var findings = new Scanner(services.Platform(), services.ScanSources()).Run().Findings;
                List<Tweak> chosen = [.. p.FindingIds.Distinct(StringComparer.OrdinalIgnoreCase).Select(id =>
                    findings.FirstOrDefault(f => f.Id.Equals(id, StringComparison.OrdinalIgnoreCase)) switch
                    {
                        null => throw new RpcException("notFound", $"\"{id}\" isn't found on this PC any more. Scan again."),
                        { Fix: null } f => throw new RpcException("invalidParams", $"{f.Title} has no automatic fix: follow its steps."),
                        var f => f.Fix,
                    })];
                return (chosen, Hold(() => LeaseHold.Apply(Database, LeaseHolder, chosen, services.Time)));
            });
        }
        catch
        {
            EndChange();
            throw;
        }
        return StartApply(hold, fixes, new RunRequest("scan.fix", p.Items, FindingIds: p.FindingIds), p.SkipRestorePoint, allowInstalls: false);
    }

    // ---- Apps

    private async Task<IReadOnlyList<AppEntry>> ListApps()
    {
        var (selection, _) = await Task.Run(LoadSelection);
        // An older version saved a package pick as typed, so the row for Windows' casing of it matches it without case.
        var chosen = SelectionResolver.Resolve(Catalog, selection).Tweaks.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);
        var (reports, others, _) = await Evaluated();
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
        var names = await Task.Run(() => RemovedNames(goneIds));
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

    private async Task<SelectionChange> SelectApp(SetSelectedParams p)
    {
        RequireAdmin();
        var tweak = Find(p.TweakId);
        if (tweak.Category != "apps")
            throw new RpcException("invalidParams", $"{tweak.Title} isn't an app.");
        // Only a package Windows lists can be picked, and not one Zeroframe keeps; a pick of one that is gone can still go.
        var id = tweak.Id;
        if (p.Selected && AppPackages.Package(tweak.Id) is { } package)
        {
            var others = (await Evaluated()).Apps;
            var app = others?.FirstOrDefault(o => o.Name.Equals(package, StringComparison.OrdinalIgnoreCase))
                ?? throw new RpcException("notFound", $"Windows doesn't list {package} on this PC. Check the Apps screen again.");
            if (app.Kept is { } kept)
                throw new RpcException("invalidParams", $"Zeroframe doesn't remove {package}. {kept}.");
            // Saved under Windows' own name, as the Apps screen names it.
            id = AppPackages.Id(app.Name);
        }
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited, and plan.apply saves the selection too.
            RequireIdle();
            return p.Selected ? Choose([id], []) : Choose([], [id]);
        });
    }

    /// <summary>
    /// Puts a tweak the selection leaves out back in, changing nothing on the PC: Optimize offers it for an applied tweak,
    /// whose switch is locked. What it needs joins it, as applying it would, and so do the tweaks leaving it out left out.
    /// </summary>
    private async Task<SelectionChange> SelectTweak(IdParams p)
    {
        RequireAdmin();
        var tweak = Find(p.Id);
        if (tweak.Category == "apps")
            throw new RpcException("invalidParams", $"{tweak.Title} is an app: select it on the Apps screen.");
        var picks = ResolvePicks([tweak.Id]);
        RequireIdle();
        return await Run(() =>
        {
            // Checked again: a run may have started while this waited.
            RequireIdle();
            var before = Chosen(SavedSelection() ?? new Selection());
            List<string> added = [.. picks.Tweaks.Select(t => t.Id).Where(id => !before.Contains(id))];
            if (added.Count == 0)
                return new SelectionChange([], []);
            ChooseIds(added, []);
            var after = Chosen(SavedSelection()!);
            return new SelectionChange([], Titles(Catalog.Tweaks.Select(t => t.Id).Where(id => id != tweak.Id && after.Contains(id) && !before.Contains(id))));
        });
    }

    private HashSet<string> Chosen(Selection selection) =>
        SelectionResolver.Resolve(Catalog, selection).Tweaks.Select(t => t.Id).ToHashSet(AppPackages.IdComparer);

    /// <summary>
    /// Saves picks in the selection. Leaving a tweak out leaves out the selected tweaks that need it; picking it brings back
    /// the ones that leaving it out had left out. Runs in the core lane.
    /// </summary>
    private SelectionChange Choose(IReadOnlyCollection<string> include, IReadOnlyCollection<string> exclude)
    {
        var (leftOut, back) = ChooseIds(include, exclude);
        return new SelectionChange(Titles(leftOut.Keys), Titles(back));
    }

    /// <summary>
    /// Choose, by id: the selected tweaks left out with the excludes, each with those of them it needs, which the selection
    /// keeps (<see cref="Selection.BackWith"/>), and those back with the includes.
    /// </summary>
    private (OrderedDictionary<string, string[]> LeftOut, IReadOnlyList<string> Back) ChooseIds(IReadOnlyCollection<string> include,
        IReadOnlyCollection<string> exclude)
    {
        var saved = SavedSelection() ?? new Selection();
        var leftOut = new OrderedDictionary<string, string[]>(StringComparer.Ordinal);
        if (exclude.Count > 0)
        {
            var resolved = Resolve(saved);
            foreach (var need in exclude)
            {
                foreach (var dependent in SelectionEditor.Dependents(resolved, need).Except(exclude))
                    leftOut[dependent] = leftOut.TryGetValue(dependent, out var needs) ? [.. needs, need] : [need];
            }
        }
        var back = SelectionEditor.Back(saved, include);
        var updated = SelectionEditor.Modify(saved, Catalog, [.. include, .. back], exclude, leftOut: leftOut);
        Resolve(updated);
        SaveSelection(updated);
        return (leftOut, back);
    }

    private List<string> Titles(IEnumerable<string> ids) => ids.Select(id => Catalog.Find(id)!.Title).ToList();

    // ---- Checklist

    private async Task<ChecklistReportDto> ListChecklist()
    {
        // The marks are optional: when they can't be read, the checklist still shows, without marking.
        var marks = await Task.Run<string[]?>(() =>
        {
            if (!services.Elevated)
                return null;
            try
            {
                return ChecklistMarks();
            }
            catch (Exception e) when (e is RpcException { Code: "storage" } or SqliteException)
            {
                return null;
            }
        });
        return await Run(() =>
        {
            // As another account, Setup leaves the user's own settings out, and the game settings here aren't the player's.
            var report = new ChecklistBuilder(services.Platform(), services.ChecklistSources(), services.Checklist, services.GameSettingsFolders, services.Time)
                { OtherAccount = services.OtherAccount }
                .Build((marks ?? []).ToHashSet(StringComparer.Ordinal));
            _checklistIds = report.Items.Select(i => i.Id).ToHashSet(StringComparer.Ordinal);
            return new ChecklistReportDto(report.Items, report.Games, report.Taken, report.Counts, marks is not null, report.PortHistory);
        }, "checklist.list");
    }

    private async Task<object?> MarkChecklist(SetDoneParams p)
    {
        RequireAdmin();
        RequireIdle();
        return await Run<object?>(() =>
        {
            RequireIdle();
            var done = ChecklistMarks().ToHashSet(StringComparer.Ordinal);
            // Like the CLI: mark only what the checklist shows (VALORANT ids depend on the game's files), but a saved mark can
            // always go.
            if (p.Done && !_checklistIds.Contains(p.Id))
                throw new RpcException("notFound", $"The checklist has no item \"{p.Id}\". Check again and retry.");
            if (p.Done ? !done.Add(p.Id) : !done.Remove(p.Id))
                return null;
            Settings.Set(SettingsStore.ChecklistKey, done.Order(StringComparer.Ordinal).ToArray());
            return null;
        });
    }

    // ---- System

    /// <summary>
    /// Restarts Windows, for changes that take effect after a restart. Refused while a change runs: ending the session then
    /// would cut it off between journal writes (the window holds a restart off then, too). Holds the change lane while
    /// Windows takes the request, so no run starts meanwhile.
    /// </summary>
    private async Task<object?> RestartWindows()
    {
        RequireAdmin();
        BeginChange();
        try
        {
            await Task.Run(services.Restart);
            return null;
        }
        catch (Win32Exception e)
        {
            throw new RpcException("restart", $"Windows didn't restart: {e.Message} {WindowsRestart.Advice(e)}");
        }
        finally
        {
            EndChange();
        }
    }

    /// <summary>Each part on its own: a part Windows won't give is null or empty, and the rest still shows.</summary>
    private SystemInfo ReadSystemInfo()
    {
        var platform = services.Platform();
        var sources = services.ChecklistSources();
        var os = Read(() =>
        {
            var o = services.System.Os();
            return new OsSummary(o.Caption, o.DisplayVersion, o.Build);
        }) ?? new OsSummary("Windows", null, null);
        var cpu = Read(() =>
        {
            var p = sources.Processor();
            return new CpuSummary(p.Name.Trim(), p.Cores, p.LogicalProcessors);
        });
        // NVIDIA's own version ("610.88") rather than Windows' ("32.0.16.1088").
        var nvidiaDriver = Read(() => sources.NvidiaDriver()?.Version);
        var gpus = Read(() => services.System.Gpus()
            .Select(g => new GpuSummary(g.Name,
                g.InstanceId.Contains("VEN_10DE", StringComparison.OrdinalIgnoreCase) && nvidiaDriver is not null ? nvidiaDriver : g.Driver))
            .ToList()) ?? [];
        var ramBytes = ReadValue<ulong>(() => sources.Memory().Aggregate(0UL, (sum, m) => sum + m.Bytes));
        var board = Read(() => Board(sources.Firmware()));
        var displays = Read(() => sources.Displays()
            .Select(d => new DisplaySummary(d.Name, d.Width, d.Height, d.RefreshHz, d.Primary, d.Virtual))
            .ToList()) ?? [];

        var vanguard = new VanguardReadiness(
            ReadValue<bool>(() => sources.TpmVersion() == 2),
            // Absent on a legacy BIOS boot, where Secure Boot can't be on.
            ReadValue<bool>(() => platform.Registry.Get(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled")?.ToNative() is 1u),
            ReadValue(services.System.MemoryIntegrityRunning),
            // Game policy (Vanguard), not game support: reads the VALORANT module's installed fact.
            platform.Facts.Contains(ValorantModule.Instance.Detection.Fact));
        return new SystemInfo(os, cpu, gpus, ramBytes is > 0 ? (int)Math.Round(ramBytes.Value / (double)(1UL << 30)) : null,
            board, displays, vanguard, services.Elevated, services.OtherAccount?.Notice);
    }

    /// <summary>The board's maker and model, without SMBIOS placeholders; null when the model isn't given.</summary>
    internal static BoardSummary? Board(FirmwareInfo f)
    {
        static string? Given(string? text) => text?.Trim() is { Length: > 0 } t && !Placeholders.Contains(t) ? t : null;
        if (Given(f.BoardProduct) is not { } product)
            return null;
        // "Gigabyte Technology Co., Ltd." reads better as "Gigabyte".
        var maker = Given(f.BoardMaker)?.Split([' ', ','], StringSplitOptions.RemoveEmptyEntries).FirstOrDefault();
        return new BoardSummary(maker is null ? product : $"{maker} {product}", f.BiosVersion?.Trim());
    }

    private static T? Read<T>(Func<T?> read) where T : class
    {
        try
        {
            return read();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    private static T? ReadValue<T>(Func<T?> read) where T : struct
    {
        try
        {
            return read();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    /// <summary>
    /// Reading tweaks writes no journal. It reads the database's when that opens, so a report can say what no change in it made
    /// (<see cref="TweakEngine.MadeElsewhere"/>); when it won't, the tweaks still read, without that.
    /// </summary>
    private sealed class ReadOnlyJournal(IJournalStore? store = null) : IJournalStore
    {
        public static readonly ReadOnlyJournal Instance = new();

        public void CreateBatch(JournalBatch batch) => throw new InvalidOperationException("This engine only reads state.");

        public void SaveEntry(string batchId, JournalEntry entry) => throw new InvalidOperationException("This engine only reads state.");

        public JournalBatch? Load(string id) => store?.Load(id);

        public IReadOnlyList<BatchSummary> List() => store?.List() ?? [];

        public bool CanRead => store is not null;
    }

    /// <summary>The journal to read tweaks with: the database's, or none when it won't open.</summary>
    private ReadOnlyJournal ReadJournal()
    {
        try
        {
            return new ReadOnlyJournal(new SqliteJournalStore(Database));
        }
        catch (Exception e) when (e is RpcException or SqliteException)
        {
            return ReadOnlyJournal.Instance;
        }
    }
}
