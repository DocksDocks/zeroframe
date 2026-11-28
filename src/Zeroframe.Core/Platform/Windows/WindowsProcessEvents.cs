using System.Management;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Game starts and stops from the kernel's process traces (Win32_ProcessStartTrace, Win32_ProcessStopTrace in root\cimv2):
/// extrinsic events WMI delivers as they come, with no polling and no handle to the process, unlike an
/// __InstanceCreationEvent on Win32_Process. Two asynchronous watchers (Start, EventArrived, Stopped); the traces need
/// admin or SYSTEM, which Zeroframe's service is. Snapshots walk Toolhelp (<see cref="WindowsProcesses"/>).
/// https://learn.microsoft.com/en-us/previous-versions/windows/desktop/krnlprov/win32-processstarttrace
/// https://learn.microsoft.com/en-us/dotnet/api/system.management.managementeventwatcher?view=net-10.0-pp
/// </summary>
public sealed class WindowsProcessEvents : IProcessEvents, IDisposable
{
    private readonly Lock _sync = new();
    // The pair armed now; written under _sync, read by the watchers' Stopped from WMI's threads.
    private TracePair? _armed;

    public event Action<ProcessEvent>? Started;
    public event Action<ProcessEvent>? Stopped;
    public event Action<Exception>? Faulted;

    /// <summary>
    /// The start and stop watchers armed together. In async mode ManagementEventWatcher.Stop only cancels the call, and WMI
    /// raises Stopped later from the sink's SetStatus, with WBEM_E_CALL_CANCELLED (IWbemServices::CancelAsyncCall doesn't say
    /// when): so a Stopped is a fault only when it isn't a cancel, comes from the pair armed now, and is the pair's first.
    /// </summary>
    internal sealed class TracePair
    {
        private int _faulted;

        public ManagementEventWatcher? Starts { get; set; }
        public ManagementEventWatcher? Stops { get; set; }

        /// <summary>A Stopped with this status is the fault to raise for the pair, while <paramref name="armed"/> is the pair armed.</summary>
        internal bool Fault(ManagementStatus status, TracePair? armed) =>
            status is not (ManagementStatus.CallCanceled or ManagementStatus.OperationCanceled)
            && ReferenceEquals(armed, this) && Interlocked.Exchange(ref _faulted, 1) == 0;

        public void Stop()
        {
            foreach (var watcher in new[] { Starts, Stops }.OfType<ManagementEventWatcher>())
            {
                watcher.Stop();
                watcher.Dispose();
            }
        }
    }

    public void Watch(IReadOnlyList<string> exes)
    {
        lock (_sync)
        {
            StopWatchers();
            var scope = new ManagementScope(@"\\.\root\cimv2");
            var pair = new TracePair();
            Volatile.Write(ref _armed, pair);
            try
            {
                pair.Starts = Arm(scope, ProcessEventQuery.Start(exes), e => Started?.Invoke(e), pair);
                pair.Stops = Arm(scope, ProcessEventQuery.Stop(exes), e => Stopped?.Invoke(e), pair);
            }
            catch
            {
                // Both or neither: a start trace without its stop trace would open sessions nothing closes.
                StopWatchers();
                throw;
            }
        }
    }

    public void Unwatch()
    {
        lock (_sync)
            StopWatchers();
    }

    /// <summary>Disarms the pair first, so the Stopped its stop causes, however late, is never taken as a fault.</summary>
    private void StopWatchers() => Interlocked.Exchange(ref _armed, null)?.Stop();

    public IReadOnlyList<RunningProcess> Snapshot(IReadOnlySet<string> exes)
    {
        var wanted = new HashSet<string>(exes, StringComparer.OrdinalIgnoreCase);
        return WindowsProcesses.Walk(wanted.Contains);
    }

    public void Dispose() => Unwatch();

    private ManagementEventWatcher Arm(ManagementScope scope, string query, Action<ProcessEvent> raise, TracePair pair)
    {
        var watcher = new ManagementEventWatcher(scope, new WqlEventQuery(query));
        watcher.EventArrived += (_, args) =>
        {
            if (Read(args.NewEvent) is { } e)
                raise(e);
        };
        watcher.Stopped += (_, args) =>
        {
            if (pair.Fault(args.Status, Volatile.Read(ref _armed)))
                Faulted?.Invoke(new InvalidOperationException($"The process trace stopped: {args.Status}."));
        };
        try
        {
            watcher.Start();
        }
        catch (ManagementException e) when (e.ErrorCode == ManagementStatus.AccessDenied)
        {
            watcher.Dispose();
            throw new UnauthorizedAccessException(e.Message, e);
        }
        return watcher;
    }

    /// <summary>
    /// The event's fields; TIME_CREATED counts 100-nanosecond intervals since 1601 in UTC (a FILETIME). Null for an event
    /// missing one.
    /// </summary>
    private static ProcessEvent? Read(ManagementBaseObject e) =>
        e["ProcessName"] is string name && e["ProcessID"] is uint pid && e["SessionID"] is uint session && e["TIME_CREATED"] is ulong created
            ? new ProcessEvent(name, pid, session, DateTimeOffset.FromFileTime((long)created).ToUniversalTime())
            : null;
}
