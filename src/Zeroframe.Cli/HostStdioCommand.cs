using System.Collections.Concurrent;
using System.Text;
using Zeroframe.Host;
using Zeroframe.Host.Contract;

namespace Zeroframe.Cli;

/// <summary>
/// Runs <see cref="RpcDispatcher"/> as a newline-delimited JSON (NDJSON) host over stdin/stdout for the desktop app.
/// Standard output is reserved exclusively for compact UTF-8 JSON lines; <see cref="Console.Out"/> is redirected to
/// standard error before services initialize so stray console writes can never corrupt the wire stream.
/// </summary>
internal static class HostStdioCommand
{
    /// <summary>Defensive upper bound per incoming NDJSON line (16 MiB); large catalog/history payloads stay well under this.</summary>
    internal const int DefaultMaxLineBytes = 16 * 1024 * 1024;

    private static readonly TimeSpan DefaultReadOnlyShutdownGrace = TimeSpan.FromSeconds(2);
    private static readonly UTF8Encoding StrictUtf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
    private static readonly UTF8Encoding WriteUtf8 = new(encoderShouldEmitUTF8Identifier: false);

    private const string OversizedLineErrorJson =
        """{"id":"","error":{"code":"invalidParams","message":"The request exceeds the maximum line length."}}""";

    private const string InvalidUtf8ErrorJson =
        """{"id":"","error":{"code":"invalidParams","message":"The request isn't valid UTF-8."}}""";

    internal static int Run(CommandLine line)
    {
        line.Allow("stdio");
        line.ExpectPositional(0, "host --stdio");
        if (!line.Has("stdio"))
            throw new UsageException("Usage: zeroframe host --stdio");

        using var input = Console.OpenStandardInput();
        using var output = Console.OpenStandardOutput();
        return RunRedirectingConsole(
            input,
            output,
            static () => HostServices.Create(
                changeLogUnavailable: static _ => Console.Error.WriteLine("Zeroframe host: change log unavailable; undo history is separate.")));
    }

    internal static int RunRedirectingConsole(
        Stream input,
        Stream output,
        Func<HostServices> servicesFactory,
        TextWriter? error = null,
        int maxLineBytes = DefaultMaxLineBytes,
        TimeSpan? readOnlyShutdownGrace = null)
    {
        var err = error ?? Console.Error;
        var previousOut = Console.Out;
        Console.SetOut(err);
        try
        {
            var services = servicesFactory();
            return RunAsync(input, output, services, maxLineBytes: maxLineBytes, error: err, readOnlyShutdownGrace: readOnlyShutdownGrace)
                .GetAwaiter()
                .GetResult();
        }
        finally
        {
            Console.SetOut(previousOut);
        }
    }

    internal static async Task<int> RunAsync(
        Stream input,
        Stream output,
        HostServices services,
        Action<string>? readTiming = null,
        int maxLineBytes = DefaultMaxLineBytes,
        TextWriter? error = null,
        TimeSpan? readOnlyShutdownGrace = null)
    {
        ArgumentOutOfRangeException.ThrowIfLessThanOrEqual(maxLineBytes, 0);

        using var writeGate = new SemaphoreSlim(1, 1);
        using var readOnlyCts = new CancellationTokenSource();
        using var pendingApplyFinished = new ThreadLocal<PendingApplyFinish?>();
        var outputClosed = 0;

        byte[] EncodeLine(string json)
        {
            var count = WriteUtf8.GetByteCount(json);
            var bytes = new byte[count + 1];
            WriteUtf8.GetBytes(json, 0, json.Length, bytes, 0);
            bytes[count] = (byte)'\n';
            return bytes;
        }

        async Task WriteLineAsync(string json)
        {
            if (Volatile.Read(ref outputClosed) != 0)
                return;
            var bytes = EncodeLine(json);
            var entered = false;
            try
            {
                await writeGate.WaitAsync().ConfigureAwait(false);
                entered = true;
                if (Volatile.Read(ref outputClosed) != 0)
                    return;
                await output.WriteAsync(bytes).ConfigureAwait(false);
                await output.FlushAsync().ConfigureAwait(false);
            }
            catch (Exception e) when (e is IOException or ObjectDisposedException)
            {
                Interlocked.Exchange(ref outputClosed, 1);
            }
            finally
            {
                if (entered)
                {
                    try
                    {
                        writeGate.Release();
                    }
                    catch (ObjectDisposedException)
                    {
                    }
                }
            }
        }

        void WriteLineSync(string json)
        {
            if (Volatile.Read(ref outputClosed) != 0)
                return;
            var bytes = EncodeLine(json);
            var entered = false;
            try
            {
                writeGate.Wait();
                entered = true;
                if (Volatile.Read(ref outputClosed) != 0)
                    return;
                output.Write(bytes, 0, bytes.Length);
                output.Flush();
            }
            catch (Exception e) when (e is IOException or ObjectDisposedException)
            {
                Interlocked.Exchange(ref outputClosed, 1);
            }
            finally
            {
                if (entered)
                {
                    try
                    {
                        writeGate.Release();
                    }
                    catch (ObjectDisposedException)
                    {
                    }
                }
            }
        }

        var changes = new StdioChangeWatch();
        var currentRequest = new AsyncLocal<InFlightRequest?>();
        var inFlight = new ConcurrentDictionary<InFlightRequest, byte>();

        var observer = new RpcObserver
        {
            OnRequestStart = info =>
            {
                if (currentRequest.Value is { } req)
                    req.Classify(info.Mutates);
                changes.Started(info);
            },
            OnRequestEnd = (info, result, _) =>
            {
                if (info.Mutates)
                    changes.Answered(result is ApplyStarted started ? started.BatchId : null);
            },
            OnEvent = (_, payload) =>
            {
                if (pendingApplyFinished.Value is { } stale)
                {
                    pendingApplyFinished.Value = null;
                    stale.CompleteIfUnpublished();
                }
                if (payload is ApplyFinished finished)
                {
                    var pending = new PendingApplyFinish(finished.BatchId, changes);
                    pendingApplyFinished.Value = pending;
                    pending.ArmFallback();
                }
            },
        };

        var events = new StdioEvents(WriteLineSync, () =>
        {
            var pending = pendingApplyFinished.Value;
            pendingApplyFinished.Value = null;
            return pending;
        });

        var dispatcher = new RpcDispatcher(services, events, readTiming, observer);

        void DispatchReply(string replyJson)
        {
            var req = new InFlightRequest();
            inFlight.TryAdd(req, 0);
            req.Task = Task.Run(async () =>
            {
                try
                {
                    await WriteLineAsync(replyJson).ConfigureAwait(false);
                }
                finally
                {
                    inFlight.TryRemove(req, out _);
                }
            });
        }

        void DispatchOversizedError()
        {
            try
            {
                error?.WriteLine($"Zeroframe host: discarded request line exceeding {maxLineBytes} bytes.");
            }
            catch (Exception e) when (e is IOException or ObjectDisposedException)
            {
            }
            DispatchReply(OversizedLineErrorJson);
        }

        void DispatchLine(byte[] rawLine)
        {
            string text;
            try
            {
                text = StrictUtf8.GetString(rawLine);
            }
            catch (DecoderFallbackException)
            {
                DispatchReply(InvalidUtf8ErrorJson);
                return;
            }

            var req = new InFlightRequest();
            inFlight.TryAdd(req, 0);
            req.Task = Task.Run(async () =>
            {
                currentRequest.Value = req;
                try
                {
                    var reply = await dispatcher.HandleAsync(text, readOnlyCts.Token).ConfigureAwait(false);
                    await WriteLineAsync(reply).ConfigureAwait(false);
                }
                finally
                {
                    currentRequest.Value = null;
                    inFlight.TryRemove(req, out _);
                }
            });
        }

        // Read UTF-8 NDJSON lines with a strict byte cap so an unbounded line can never exhaust memory.
        var chunk = new byte[8192];
        using var line = new MemoryStream();
        var discarding = false;
        var bufferLimit = (long)maxLineBytes + 1;

        while (true)
        {
            int read;
            try
            {
                read = await input.ReadAsync(chunk).ConfigureAwait(false);
            }
            catch (Exception e) when (e is IOException or ObjectDisposedException)
            {
                break;
            }
            if (read == 0)
                break;

            var offset = 0;
            while (offset < read)
            {
                var nl = Array.IndexOf(chunk, (byte)'\n', offset, read - offset);
                if (nl >= 0)
                {
                    var segLen = nl - offset;
                    if (!discarding)
                    {
                        if (line.Length + segLen > bufferLimit)
                        {
                            discarding = true;
                            line.SetLength(0);
                        }
                        else
                        {
                            if (segLen > 0)
                                line.Write(chunk, offset, segLen);
                            if (line.Length > 0 && line.GetBuffer()[line.Length - 1] == (byte)'\r')
                                line.SetLength(line.Length - 1);
                            if (line.Length > maxLineBytes)
                            {
                                discarding = true;
                                line.SetLength(0);
                            }
                        }
                    }

                    if (discarding)
                    {
                        discarding = false;
                        line.SetLength(0);
                        DispatchOversizedError();
                    }
                    else if (line.Length > 0)
                    {
                        var bytes = line.ToArray();
                        line.SetLength(0);
                        DispatchLine(bytes);
                    }
                    offset = nl + 1;
                }
                else
                {
                    var segLen = read - offset;
                    if (!discarding)
                    {
                        if (line.Length + segLen > bufferLimit)
                        {
                            discarding = true;
                            line.SetLength(0);
                        }
                        else
                        {
                            line.Write(chunk, offset, segLen);
                        }
                    }
                    offset = read;
                }
            }
        }

        if (discarding)
        {
            DispatchOversizedError();
        }
        else if (line.Length > 0)
        {
            if (line.GetBuffer()[line.Length - 1] == (byte)'\r')
                line.SetLength(line.Length - 1);
            if (line.Length > maxLineBytes)
                DispatchOversizedError();
            else if (line.Length > 0)
                DispatchLine(line.ToArray());
        }

        // Stdin hit EOF: cancel in-flight read-only RPCs, then wait for all mutating RPCs and active background apply runs.
        await readOnlyCts.CancelAsync().ConfigureAwait(false);

        while (true)
        {
            var waitTasks = new List<Task>();
            foreach (var req in inFlight.Keys)
            {
                var kind = req.Kind;
                if (kind == RequestKind.Mutating)
                    waitTasks.Add(req.Task);
                else if (kind == RequestKind.Pending)
                    waitTasks.Add(Task.WhenAny(req.Task, req.BecameReadOnly));
            }
            if (changes.Busy)
                waitTasks.Add(changes.WaitForIdleAsync());

            if (waitTasks.Count == 0)
                break;

            await Task.WhenAll(waitTasks).ConfigureAwait(false);
        }

        // Briefly wait for cancelled read-only tasks so stdout isn't closed mid-write.
        var remainingReadOnly = inFlight.Keys.Select(r => r.Task).ToArray();
        if (remainingReadOnly.Length > 0)
        {
            try
            {
                await Task.WhenAll(remainingReadOnly)
                    .WaitAsync(readOnlyShutdownGrace ?? DefaultReadOnlyShutdownGrace)
                    .ConfigureAwait(false);
            }
            catch (TimeoutException)
            {
            }
        }

        Interlocked.Exchange(ref outputClosed, 1);
        return 0;
    }

    private enum RequestKind
    {
        Pending = 0,
        ReadOnly = 1,
        Mutating = 2,
    }

    private sealed class InFlightRequest
    {
        private readonly TaskCompletionSource _becameReadOnly = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private int _kind = (int)RequestKind.Pending;

        public Task Task { get; set; } = Task.CompletedTask;

        public RequestKind Kind => (RequestKind)Volatile.Read(ref _kind);

        public Task BecameReadOnly => _becameReadOnly.Task;

        public void Classify(bool mutates)
        {
            Volatile.Write(ref _kind, (int)(mutates ? RequestKind.Mutating : RequestKind.ReadOnly));
            if (!mutates)
                _becameReadOnly.TrySetResult();
        }
    }

    /// <summary>
    /// Thread-safe counterpart to ChangeWatch: tracks in-flight mutating RPCs and background apply runs from their
    /// ApplyStarted reply through the flushed apply.finished event.
    /// </summary>
    private sealed class StdioChangeWatch
    {
        private readonly Lock _gate = new();
        private readonly HashSet<string> _runs = new(StringComparer.Ordinal);
        private readonly HashSet<string> _finished = new(StringComparer.Ordinal);
        private int _requests;
        private TaskCompletionSource _idle = CompletedIdle();

        public bool Busy
        {
            get
            {
                lock (_gate)
                    return _requests > 0 || _runs.Count > 0;
            }
        }

        public void Started(RpcMethodInfo info)
        {
            if (!info.Mutates)
                return;
            lock (_gate)
            {
                if (_requests == 0 && _runs.Count == 0)
                    _idle = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                _requests++;
            }
        }

        public void Answered(string? batchId)
        {
            TaskCompletionSource? toComplete = null;
            lock (_gate)
            {
                _requests--;
                if (batchId is not null && !_finished.Remove(batchId))
                    _runs.Add(batchId);
                if (_requests == 0 && _runs.Count == 0)
                    toComplete = _idle;
            }
            toComplete?.TrySetResult();
        }

        public void Finished(string batchId)
        {
            TaskCompletionSource? toComplete = null;
            lock (_gate)
            {
                if (!_runs.Remove(batchId))
                    _finished.Add(batchId);
                if (_requests == 0 && _runs.Count == 0)
                    toComplete = _idle;
            }
            toComplete?.TrySetResult();
        }

        public Task WaitForIdleAsync()
        {
            lock (_gate)
                return _idle.Task;
        }

        private static TaskCompletionSource CompletedIdle()
        {
            var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            tcs.SetResult();
            return tcs;
        }
    }

    private sealed class PendingApplyFinish(string batchId, StdioChangeWatch changes)
    {
        private const int AwaitingPublish = 0;
        private const int Publishing = 1;
        private const int Completed = 2;

        private int _state = AwaitingPublish;
        private Timer? _fallbackTimer;

        public string BatchId { get; } = batchId;

        public void ArmFallback()
        {
            // If JSON serialization throws between RpcObserver.OnEvent and StdioEvents.Publish,
            // Publish is never entered on this thread; this fallback ensures changes.Finished is
            // never dropped and shutdown cannot deadlock.
            var timer = new Timer(
                static state => ((PendingApplyFinish)state!).CompleteIfUnpublished(),
                this,
                TimeSpan.FromMilliseconds(500),
                Timeout.InfiniteTimeSpan);
            if (Interlocked.CompareExchange(ref _fallbackTimer, timer, null) is not null)
                timer.Dispose();
            else if (Volatile.Read(ref _state) != AwaitingPublish)
                DisposeTimer();
        }

        public bool TryClaimPublish()
        {
            var claimed = Interlocked.CompareExchange(ref _state, Publishing, AwaitingPublish) == AwaitingPublish;
            DisposeTimer();
            return claimed;
        }

        public void CompletePublished()
        {
            if (Interlocked.Exchange(ref _state, Completed) != Completed)
                changes.Finished(BatchId);
        }

        public void CompleteIfUnpublished()
        {
            if (Interlocked.CompareExchange(ref _state, Completed, AwaitingPublish) == AwaitingPublish)
            {
                DisposeTimer();
                changes.Finished(BatchId);
            }
        }

        private void DisposeTimer() => Interlocked.Exchange(ref _fallbackTimer, null)?.Dispose();
    }

    private sealed class StdioEvents(Action<string> writeLine, Func<PendingApplyFinish?> takePending) : IHostEvents
    {
        public void Publish(string json)
        {
            PendingApplyFinish? pending = null;
            var claimed = false;
            try
            {
                pending = takePending();
                claimed = pending is not null && pending.TryClaimPublish();
                writeLine(json);
            }
            finally
            {
                if (claimed)
                    pending!.CompletePublished();
            }
        }
    }
}
