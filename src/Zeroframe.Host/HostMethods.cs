using System.Diagnostics;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;

namespace Zeroframe.Host;

/// <summary>
/// The RPC methods. Core isn't built for concurrent use, so everything that reads or changes the PC runs one at a time on
/// the thread pool. Changes also take the change lane: a second one while the first runs gets "busy". Reads of the
/// database alone, and system info (its own sources), don't wait for a run: SQLite takes concurrent connections. Nor does
/// changes.status, which reports the run.
/// </summary>
internal sealed partial class HostMethods
{
    /// <summary>The name the app's runs take the change lease under.</summary>
    private const string LeaseHolder = "app";

    private readonly HostServices _services;
    private readonly Action<string, object> _publish;
    private readonly Action<string>? _readTiming;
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

    public HostMethods(HostServices services, Action<string, object> publish, Action<string>? readTiming)
    {
        _services = services;
        _publish = publish;
        _readTiming = readTiming;
    }

    private TweakCatalog Catalog => _services.Catalog;

    public Dictionary<string, Func<JsonElement, CancellationToken, Task<object?>>> Handlers() => new(StringComparer.Ordinal)
    {
        ["system.getInfo"] = (_, ct) => Boxed(Task.Run(ReadSystemInfo, ct)),
        ["system.restart"] = (_, _) => RestartWindows(),
        ["tweaks.list"] = (p, ct) => Boxed(ListTweaks(RpcDispatcher.Params<TweaksListParams>(p), ct)),
        ["tweaks.get"] = (p, ct) => Boxed(GetTweak(RpcDispatcher.Params<IdParams>(p), ct)),
        ["tweaks.select"] = (p, _) => Boxed(SelectTweak(RpcDispatcher.Params<IdParams>(p))),
        ["plan.preview"] = (p, ct) => Boxed(PreviewPlan(RpcDispatcher.Params<TweakIdsParams>(p), ct)),
        ["plan.apply"] = (p, _) => Boxed(ApplyPlan(RpcDispatcher.Params<PlanApplyParams>(p))),
        ["setup.preview"] = (_, ct) => Boxed(PreviewSetup(ct)),
        ["setup.answer"] = (p, _) => Boxed(AnswerSetup(RpcDispatcher.Params<SetupAnswerParams>(p))),
        ["setup.apply"] = (p, _) => Boxed(ApplySetup(RpcDispatcher.Params<SetupApplyParams>(p))),
        ["history.list"] = (_, ct) => Boxed(Task.Run(ListHistory, ct)),
        ["history.revert"] = (p, _) => Boxed(RevertBatch(RpcDispatcher.Params<RevertParams>(p))),
        ["history.revertAll"] = (p, _) => Boxed(RevertAll(RpcDispatcher.Params<RevertAllParams>(p))),
        ["scan.run"] = (_, ct) => Boxed(Run(RunScan, "scan.run", ct)),
        ["scan.fix"] = (p, _) => Boxed(FixFindings(RpcDispatcher.Params<ScanFixParams>(p))),
        ["changes.status"] = (_, _) => Task.FromResult<object?>(Status()),
        ["apps.list"] = (_, ct) => Boxed(ListApps(ct)),
        ["apps.setSelected"] = (p, _) => Boxed(SelectApp(RpcDispatcher.Params<SetSelectedParams>(p))),
        ["games.list"] = (_, _) => Task.FromResult<object?>(Array.Empty<GameProfile>()),
        ["games.setAction"] = (_, _) => throw new RpcException("notImplemented", "Game sessions come in a later version of Zeroframe."),
        ["checklist.list"] = (_, ct) => Boxed(ListChecklist(ct)),
        ["checklist.setDone"] = (p, _) => Boxed(MarkChecklist(RpcDispatcher.Params<SetDoneParams>(p))),
    };

    private static async Task<object?> Boxed<T>(Task<T> task) => await task;

    /// <summary>Runs Core work on the thread pool, one piece at a time.</summary>
    private async Task<T> Run<T>(Func<T> work, string? timingName = null, CancellationToken cancellationToken = default)
    {
        var trace = timingName is not null && _readTiming is not null;
        var queued = trace ? Stopwatch.GetTimestamp() : 0;
        if (trace)
            ReadTiming(timingName!, "queued", queued);
        await _core.WaitAsync(cancellationToken);
        try
        {
            if (!trace)
                return await Task.Run(work, cancellationToken);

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
            }, cancellationToken);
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
            _readTiming?.Invoke(FormattableString.Invariant($"Core read {operation}: {stage} ({Stopwatch.GetElapsedTime(since).TotalMilliseconds:F0} ms)"));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // A diagnostic sink cannot change the RPC result or hold the Core lane after a failure.
        }
    }

    private T InventoryStage<T>(string name, Func<T> work)
    {
        if (_readTiming is null)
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
        if (!_services.Elevated)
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
                        var opened = _services.Database();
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

    private TweakEngine ReadEngine() => new(_services.Platform(), ReadJournal(), time: _services.Time, catalog: Catalog);

    /// <summary>An engine for a change: it leaves the user's own settings out while the app runs as another account.</summary>
    private TweakEngine ChangeEngine(PlatformContext platform, IJournalStore journal) =>
        new(platform, journal, time: _services.Time, catalog: Catalog, changeLog: _services.ChangeLog) { OtherAccount = _services.OtherAccount };

    /// <summary>The tweak an id names; an app package Zeroframe keeps isn't found either, and the message says why.</summary>
    private Tweak Find(string id) =>
        Catalog.Find(id) ?? throw new RpcException("notFound", AppPackages.Kept(id) ?? $"Zeroframe has no tweak \"{id}\".");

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
