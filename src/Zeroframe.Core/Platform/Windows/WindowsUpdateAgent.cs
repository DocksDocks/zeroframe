using System.Collections.Concurrent;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Microsoft.CSharp.RuntimeBinder;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The Windows Update Agent through its scripting COM objects, for driver updates from Windows Update itself. Every object
/// is made and used on one MTA thread of the agent's own. A call that doesn't return in time is left there: the caller is
/// told nothing changed, and every later call refuses until it returns, so a hung search or download is never followed by
/// an install. It installs exactly the one update it is given, never takes a licence for the user, never overrides
/// Windows Update's own checks, never shows Windows Update's own dialogs and never restarts Windows.
/// </summary>
public sealed class WindowsUpdateAgent : IWindowsUpdate
{
    internal const string FromService = "Zeroframe installs drivers only when you run it, never from its service.";
    internal const string StillBusy = "Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.";
    internal const string DidntAnswer = "Windows Update didn't answer in {0} minutes; nothing was changed. Try again later.";
    internal const string RestartFirst = "Restart Windows first: an earlier update is waiting for it.";
    internal const string InstallingElse = "Windows Update is installing something else. Run setup again once it's done.";
    internal const string NoLongerOffered = "Windows Update no longer offers that driver. Run setup again.";
    internal const string AsksForLicence = "Windows Update asks for a licence to be accepted for that driver, which Zeroframe never does for you.";

    private const string ClientApplication = "Zeroframe";
    private const int WindowsUpdateServer = 2; // ServerSelection.ssWindowsUpdate: never a company's server or another service
    private const int DriverUpdate = 2;        // UpdateType.utDriver
    private const int Succeeded = 2;           // OperationResultCode.orcSucceeded
    private const int SucceededWithErrors = 3; // OperationResultCode.orcSucceededWithErrors

    // OR joins only whole groups, and Microsoft doesn't say which group optional drivers are in, so both are searched.
    private const string Criteria =
        "(IsInstalled=0 and IsHidden=0 and Type='Driver' and BrowseOnly=1) or (IsInstalled=0 and IsHidden=0 and Type='Driver' and BrowseOnly=0)";

    private static readonly TimeSpan SearchTimeout = TimeSpan.FromMinutes(5);
    private static readonly TimeSpan DownloadTimeout = TimeSpan.FromMinutes(10);
    private static readonly TimeSpan SearchKept = TimeSpan.FromMinutes(10);

    /// <summary>
    /// The process's one agent, made on its first call. Every platform context shares it, so a call left hanging holds back
    /// the next one from any of them.
    /// </summary>
    public static IWindowsUpdate Shared { get; } = new OnFirstUse();

    private readonly BlockingCollection<Action> _work = new();
    private readonly Lock _gate = new();
    private Thread? _worker;
    private bool _busy;

    // Made and used only on the worker thread.
    private dynamic? _session;
    private Dictionary<(Guid, int), dynamic> _updates = new();
    private IReadOnlyList<DriverOffer>? _offers;
    private DateTime _searchedAt;

    private WindowsUpdateAgent()
    {
    }

    public bool RunsAsSystem => IsSystem();

    public string? CantInstallNow() => Run<string?>("check whether it can install", SearchTimeout, () =>
    {
        dynamic system = Create("Microsoft.Update.SystemInfo");
        dynamic installer = Session().CreateUpdateInstaller();
        if ((bool)system.RebootRequired || (bool)installer.RebootRequiredBeforeInstallation)
            return RestartFirst;
        return (bool)installer.IsBusy ? InstallingElse : null;
    });

    public IReadOnlyList<DriverOffer> SearchDrivers() => Run("search for drivers", SearchTimeout, () =>
    {
        if (_offers is { } kept && DateTime.UtcNow - _searchedAt < SearchKept)
            return kept;
        var updates = new Dictionary<(Guid, int), dynamic>();
        var offers = new List<DriverOffer>();
        foreach (var update in Search(Criteria))
        {
            DriverOffer offer = Offer(update);
            updates[Key(offer.UpdateId, offer.Revision)] = update;
            offers.Add(offer);
        }
        (_updates, _offers, _searchedAt) = (updates, offers, DateTime.UtcNow);
        return offers;
    });

    public void Download(string updateId, int revision)
    {
        var key = Key(updateId, revision);
        Run("download it", DownloadTimeout, () =>
        {
            var update = Find(key);
            dynamic downloader = Session().CreateUpdateDownloader();
            downloader.ClientApplicationID = ClientApplication;
            downloader.Updates = One(update);
            dynamic result = downloader.Download();
            int code = result.ResultCode;
            if (code != Succeeded || !(bool)update.IsDownloaded)
            {
                int hr = ErrorCode(result);
                throw WindowsUpdateErrors.Describe(hr, "download it");
            }
            return true;
        });
    }

    public DriverInstallResult Install(string updateId, int revision)
    {
        var key = Key(updateId, revision);
        // Found again, if need be, under the search's time limit: installing has none.
        Run("find it", SearchTimeout, () =>
        {
            Find(key);
            return true;
        });
        return Run("install it", null, () =>
        {
            try
            {
                var update = _updates.TryGetValue(key, out var found) ? found : throw new WindowsUpdateUnavailableException(NoLongerOffered);
                if (!(bool)update.EulaAccepted)
                    throw new WindowsUpdateUnavailableException(AsksForLicence);
                dynamic installer = Session().CreateUpdateInstaller();
                installer.ClientApplicationID = ClientApplication;
                // Windows Update never stops to ask for a disc or a folder of files.
                installer.AllowSourcePrompts = false;
                installer.Updates = One(update);
                dynamic result = installer.Install();
                int code = result.ResultCode;
                int own = result.GetUpdateResult(0).ResultCode;
                int hr = ErrorCode(result);
                bool restart = result.RebootRequired;
                return new DriverInstallResult(code == Succeeded || (code == SucceededWithErrors && own == Succeeded), own, hr, restart);
            }
            finally
            {
                // The PC changed, or may have: the next caller searches again.
                _updates = new();
                _offers = null;
            }
        });
    }

    private static bool IsSystem()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return identity.IsSystem;
    }

    /// <summary>
    /// Refuses from SYSTEM, as Zeroframe's service runs: drivers come only when someone runs Zeroframe. Each adapter that
    /// installs, downloads or removes one checks for itself, whatever its caller checked.
    /// </summary>
    internal static void RefuseSystem()
    {
        if (IsSystem())
            throw new InvalidOperationException(FromService);
    }

    /// <summary>
    /// Runs a call on the worker thread and waits for it, at most <paramref name="timeout"/>. One call at a time: while one
    /// runs, including one the caller stopped waiting for, every other call refuses.
    /// </summary>
    /// <param name="action">What the call does, finishing "Windows Update couldn't …" when it fails.</param>
    private T Run<T>(string action, TimeSpan? timeout, Func<T> call)
    {
        RefuseSystem();
        var done = new TaskCompletionSource<T>(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (_gate)
        {
            if (_busy)
                throw new WindowsUpdateUnavailableException(StillBusy);
            _busy = true;
            Start();
            _work.Add(() =>
            {
                T result = default!;
                Exception? failure = null;
                try
                {
                    result = call();
                }
                catch (Exception e) when (e is COMException or UnauthorizedAccessException)
                {
                    failure = WindowsUpdateErrors.Describe(e.HResult, action, e);
                }
                catch (Exception e)
                {
                    failure = e;
                }
                // Free before the caller wakes, so its next call doesn't find the agent busy.
                lock (_gate)
                    _busy = false;
                if (failure is null)
                    done.SetResult(result);
                else
                    done.SetException(failure);
            });
        }
        var waited = timeout is { } limit ? done.Task.WaitAsync(limit) : done.Task;
        try
        {
            return waited.GetAwaiter().GetResult();
        }
        catch (TimeoutException) when (waited != done.Task)
        {
            // It may have finished just then; otherwise it is left to finish on the worker.
            if (done.Task.IsCompleted)
                return done.Task.GetAwaiter().GetResult();
            throw new WindowsUpdateUnavailableException(string.Format(CultureInfo.InvariantCulture, DidntAnswer, timeout!.Value.TotalMinutes));
        }
    }

    /// <summary>Starts the worker the first time; it lives as long as the process, which COM objects left mid-call need.</summary>
    private void Start()
    {
        if (_worker is not null)
            return;
        _worker = new Thread(() =>
        {
            foreach (var work in _work.GetConsumingEnumerable())
                work();
        })
        {
            IsBackground = true,
            Name = "Zeroframe Windows Update",
        };
        _worker.SetApartmentState(ApartmentState.MTA);
        _worker.Start();
    }

    private dynamic Session()
    {
        if (_session is null)
        {
            dynamic session = Create("Microsoft.Update.Session");
            // Windows Update's log names the caller.
            session.ClientApplicationID = ClientApplication;
            _session = session;
        }
        return _session;
    }

    private static dynamic Create(string progId) => Activator.CreateInstance(Type.GetTypeFromProgID(progId, throwOnError: true)!)!;

    /// <summary>Searches Windows Update itself, online.</summary>
    private List<dynamic> Search(string criteria)
    {
        dynamic searcher = Session().CreateUpdateSearcher();
        searcher.ClientApplicationID = ClientApplication;
        searcher.ServerSelection = WindowsUpdateServer;
        searcher.Online = true;
        dynamic result = searcher.Search(criteria);
        int code = result.ResultCode;
        if (code != Succeeded)
            throw new InvalidOperationException($"Windows Update's search for drivers ended with result {code}.");
        dynamic found = result.Updates;
        var updates = new List<dynamic>();
        for (var i = 0; i < (int)found.Count; i++)
            updates.Add(found.Item(i));
        return updates;
    }

    /// <summary>The update from the last search, or found again by its identity.</summary>
    private dynamic Find((Guid Id, int Revision) key)
    {
        if (_updates.TryGetValue(key, out var update))
            return update;
        var found = Search(string.Create(CultureInfo.InvariantCulture, $"UpdateID='{key.Id:D}' and RevisionNumber={key.Revision}"));
        if (found.Count != 1 || (int)found[0].Type != DriverUpdate)
            throw new WindowsUpdateUnavailableException(NoLongerOffered);
        return _updates[key] = found[0];
    }

    /// <summary>An update's identity; anything that couldn't come from a search is refused, since it goes into search criteria.</summary>
    private static (Guid, int) Key(string updateId, int revision) =>
        Guid.TryParse(updateId, out var id) && revision >= 0
            ? (id, revision)
            : throw new ArgumentException($"\"{updateId}\" revision {revision} isn't a Windows Update identity.", nameof(updateId));

    private static DriverOffer Offer(dynamic update)
    {
        dynamic identity = update.Identity;
        return new DriverOffer(
            (string)identity.UpdateID,
            (int)identity.RevisionNumber,
            (string)update.Title,
            Optional(() => update.DriverHardwareID) as string,
            Optional(() => update.DriverClass) as string,
            Optional(() => update.DriverProvider) as string,
            Optional(() => update.DriverVerDate) is DateTime date ? DateOnly.FromDateTime(date) : null,
            Optional(() => update.BrowseOnly) is true,
            (bool)update.EulaAccepted,
            (bool)update.InstallationBehavior.CanRequestUserInput,
            (int)update.BundledUpdates.Count > 0,
            (bool)update.IsDownloaded,
            Optional(() => update.MaxDownloadSize) is decimal size ? size : null);
    }

    /// <summary>
    /// A member the update's IDispatch might not expose (IWindowsDriverUpdate's, IUpdate3's); null when it doesn't, so an
    /// offer without it matches nothing.
    /// </summary>
    private static object? Optional(Func<object?> read)
    {
        try
        {
            return read();
        }
        catch (RuntimeBinderException)
        {
            return null;
        }
    }

    /// <summary>A collection of just this update.</summary>
    private static object One(object update)
    {
        dynamic updates = Create("Microsoft.Update.UpdateColl");
        updates.Add(update);
        return updates;
    }

    /// <summary>The one update's error code when it has one, otherwise the whole operation's.</summary>
    private static int ErrorCode(object result)
    {
        dynamic operation = result;
        int own = operation.GetUpdateResult(0).HResult;
        return own != 0 ? own : (int)operation.HResult;
    }

    /// <summary>Makes the agent on the first call, so a platform context that never asks Windows Update anything makes none.</summary>
    private sealed class OnFirstUse : IWindowsUpdate
    {
        private readonly Lazy<WindowsUpdateAgent> _agent = new(() => new WindowsUpdateAgent());

        public bool RunsAsSystem => IsSystem();
        public string? CantInstallNow() => _agent.Value.CantInstallNow();
        public IReadOnlyList<DriverOffer> SearchDrivers() => _agent.Value.SearchDrivers();
        public void Download(string updateId, int revision) => _agent.Value.Download(updateId, revision);
        public DriverInstallResult Install(string updateId, int revision) => _agent.Value.Install(updateId, revision);
    }
}
