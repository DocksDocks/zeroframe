using System.Text;
using System.Text.Json;
using System.Threading.Channels;
using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;
using Zeroframe.Host;
using Zeroframe.Host.Contract;

namespace Zeroframe.Core.Tests;

public class HostStdioTests : HostTestBase
{
    private sealed class FakeSystemReader(Action? onRead = null) : ISystemReader
    {
        public OsInfo Os()
        {
            onRead?.Invoke();
            return new("Windows 11 Pro", "26H2", "26300.9711");
        }

        public IReadOnlyList<GpuInfo> Gpus() => [new("NVIDIA GeForce RTX 4070", "32.0.16.1088", FakeChecklistSources.Gpu)];

        public bool? MemoryIntegrityRunning() => true;
    }

    /// <summary>In-memory async duplex byte pipe so tests can feed lines incrementally and read replies before EOF.</summary>
    private sealed class PipeStream : Stream
    {
        private readonly Channel<byte[]> _channel = Channel.CreateUnbounded<byte[]>(new UnboundedChannelOptions
        {
            SingleReader = false,
            SingleWriter = false,
        });
        private byte[]? _current;
        private int _offset;

        public void Complete() => _channel.Writer.TryComplete();

        public void WriteUtf8(string text)
        {
            var bytes = Encoding.UTF8.GetBytes(text);
            Write(bytes, 0, bytes.Length);
        }

        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }

        public override void Flush() { }
        public override Task FlushAsync(CancellationToken cancellationToken) => Task.CompletedTask;

        public override void Write(byte[] buffer, int offset, int count)
        {
            if (count == 0)
                return;
            var copy = new byte[count];
            Buffer.BlockCopy(buffer, offset, copy, 0, count);
            if (!_channel.Writer.TryWrite(copy))
                throw new IOException("Pipe is closed.");
        }

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (buffer.Length == 0)
                return ValueTask.CompletedTask;
            if (!_channel.Writer.TryWrite(buffer.ToArray()))
                throw new IOException("Pipe is closed.");
            return ValueTask.CompletedTask;
        }

        public override int Read(byte[] buffer, int offset, int count) =>
            ReadAsync(buffer.AsMemory(offset, count)).AsTask().GetAwaiter().GetResult();

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            while (_current is null || _offset >= _current.Length)
            {
                if (!await _channel.Reader.WaitToReadAsync(cancellationToken).ConfigureAwait(false))
                    return 0;
                if (_channel.Reader.TryRead(out var next))
                {
                    _current = next;
                    _offset = 0;
                }
            }

            var take = Math.Min(buffer.Length, _current.Length - _offset);
            _current.AsSpan(_offset, take).CopyTo(buffer.Span);
            _offset += take;
            return take;
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
    }

    private sealed class StdioFixture : IDisposable
    {
        public FakePlatform Platform { get; }
        public TempDatabase? Data { get; }
        public TempFolder Valorant { get; } = new();
        public Action? PlatformCreating { get; set; }
        public Action<FakeScanSources>? Scan { get; set; }
        public Action? SystemReading { get; set; }
        public HostServices Services { get; }

        public StdioFixture(bool elevated = true)
        {
            Platform = FakePlatform.FreshInstall(Catalog);
            Data = elevated ? new TempDatabase() : null;
            Services = new HostServices
            {
                Platform = () =>
                {
                    PlatformCreating?.Invoke();
                    return Platform.Context;
                },
                Backups = Platform.Backups,
                Facts = Platform.Facts,
                Registry = Platform.Registry,
                Processes = Platform.Processes,
                Catalog = Catalog,
                Checklist = ChecklistCatalog.LoadEmbedded(),
                System = new FakeSystemReader(() => SystemReading?.Invoke()),
                ScanSources = () =>
                {
                    var sources = new FakeScanSources();
                    Scan?.Invoke(sources);
                    return sources;
                },
                ChecklistSources = static () => new FakeChecklistSources(),
                GameSettingsFolders = [new(ValorantModule.Instance, Valorant.Root)],
                Elevated = elevated,
                Database = () => Data!.Database,
                Restart = static () => { },
            };
        }

        public void Dispose()
        {
            Data?.Dispose();
            Valorant.Dispose();
        }
    }

    private static async Task<string?> ReadLineAsync(PipeStream pipe, TimeSpan timeout)
    {
        using var ms = new MemoryStream();
        var buf = new byte[1];
        using var cts = new CancellationTokenSource(timeout);
        while (true)
        {
            var n = await pipe.ReadAsync(buf, cts.Token);
            if (n == 0)
                return ms.Length == 0 ? null : Encoding.UTF8.GetString(ms.ToArray());
            if (buf[0] == (byte)'\n')
                return Encoding.UTF8.GetString(ms.ToArray());
            ms.WriteByte(buf[0]);
        }
    }

    private static List<JsonElement> ParseLines(MemoryStream output)
    {
        var text = Encoding.UTF8.GetString(output.ToArray());
        var result = new List<JsonElement>();
        foreach (var raw in text.Split('\n', StringSplitOptions.RemoveEmptyEntries))
        {
            Assert.DoesNotContain('\r', raw);
            result.Add(JsonDocument.Parse(raw).RootElement.Clone());
        }
        return result;
    }

    [Fact]
    public void Host_verb_is_registered_and_help_mentions_stdio()
    {
        Assert.Contains("host", Commands.Verbs.Keys);
        var line = CommandLine.Parse(["host", "--stdio"]);
        Assert.Equal("host", line.Verb);
        Assert.True(line.Has("stdio"));
        Assert.Empty(line.Positional);

        var (code, output, error) = CliConsole.Run((outWriter, errWriter) =>
            Commands.Run(CommandLine.Parse(["help"]), session: null, outWriter, errWriter));
        Assert.Equal((0, ""), (code, error));
        Assert.Contains("host --stdio", output, StringComparison.Ordinal);
    }

    public static TheoryData<string[]> InvalidHostArgs =>
    [
        ["host"],
        ["host", "--stdio", "extra"],
        ["host", "--unknown"],
        ["host", "--yes"],
        ["host", "--stdio=true"],
    ];

    [Theory]
    [MemberData(nameof(InvalidHostArgs))]
    public void Host_rejects_missing_stdio_extra_args_and_unknown_options_with_exit_2_on_stderr_only(string[] args)
    {
        var err = new StringWriter();
        var code = Program.Run(args, err);

        Assert.Equal(2, code);
        Assert.NotEmpty(err.ToString());
        Assert.Contains("See \"zeroframe help\".", err.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Console_writes_are_redirected_to_stderr_so_stdout_stays_pure_ndjson()
    {
        using var fixture = new StdioFixture(elevated: false);
        fixture.SystemReading = static () => Console.WriteLine("STRAY_HANDLER_LEAK");

        var stdin = new PipeStream();
        var stdout = new PipeStream();
        using var error = new StringWriter();

        var hostTask = Task.Run(() => HostStdioCommand.RunRedirectingConsole(
            stdin,
            stdout,
            () =>
            {
                Console.WriteLine("STRAY_INIT_LEAK");
                return fixture.Services;
            },
            error));

        stdin.WriteUtf8("""{"id":"1","method":"system.getInfo"}""" + "\n");
        var replyLine = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
        Assert.NotNull(replyLine);
        stdin.Complete();

        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
        var stderr = error.ToString();
        Assert.Contains("STRAY_INIT_LEAK", stderr, StringComparison.Ordinal);
        Assert.Contains("STRAY_HANDLER_LEAK", stderr, StringComparison.Ordinal);

        Assert.DoesNotContain("STRAY_", replyLine, StringComparison.Ordinal);
        var reply = JsonDocument.Parse(replyLine).RootElement;
        Assert.Equal("1", reply.GetProperty("id").GetString());
        Assert.Equal("Windows 11 Pro", reply.GetProperty("result").GetProperty("os").GetProperty("caption").GetString());
    }

    [Fact]
    public async Task Fast_reads_complete_concurrently_while_a_slow_request_is_blocked()
    {
        using var fixture = new StdioFixture(elevated: false);
        using var releaseScan = new ManualResetEventSlim();
        var scanEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        fixture.Scan = _ =>
        {
            scanEntered.TrySetResult();
            if (!releaseScan.Wait(TimeSpan.FromSeconds(30)))
                throw new TimeoutException("Scan was not released.");
        };

        var stdin = new PipeStream();
        var stdout = new PipeStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, stdout, fixture.Services);

        stdin.WriteUtf8("""{"id":"slow","method":"scan.run"}""" + "\n");
        await scanEntered.Task.WaitAsync(TimeSpan.FromSeconds(10));

        // While scan.run is blocked on the Core lane, changes.status and system.getInfo must still reply immediately.
        stdin.WriteUtf8("""{"id":"fast1","method":"changes.status"}""" + "\n");
        stdin.WriteUtf8("""{"id":"fast2","method":"system.getInfo"}""" + "\n");

        var fastReplies = new Dictionary<string, JsonElement>(StringComparer.Ordinal);
        for (var i = 0; i < 2; i++)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
            Assert.NotNull(line);
            var msg = JsonDocument.Parse(line).RootElement.Clone();
            fastReplies[msg.GetProperty("id").GetString()!] = msg;
        }

        Assert.True(fastReplies.ContainsKey("fast1"));
        Assert.True(fastReplies.ContainsKey("fast2"));
        Assert.False(fastReplies["fast1"].TryGetProperty("error", out _));
        Assert.False(fastReplies["fast2"].TryGetProperty("error", out _));

        releaseScan.Set();
        stdin.Complete();

        var slowLine = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
        Assert.NotNull(slowLine);
        var slowMsg = JsonDocument.Parse(slowLine).RootElement.Clone();
        Assert.Equal("slow", slowMsg.GetProperty("id").GetString());
        Assert.False(slowMsg.TryGetProperty("error", out _));

        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
    }

    [Fact]
    public async Task Payloads_larger_than_64KiB_round_trip_cleanly()
    {
        using var fixture = new StdioFixture(elevated: false);
        // Request line > 96 KiB (well over FrameCodec's 64 KiB cap).
        var hugeId = new string('x', 96 * 1024);
        var req1 = JsonSerializer.Serialize(new { id = "big-req", method = "tweaks.get", @params = new { id = hugeId } });
        Assert.True(Encoding.UTF8.GetByteCount(req1) > 64 * 1024);
        // Also request apps.list to exercise large outbound replies.
        var req2 = """{"id":"list-apps","method":"apps.list"}""";

        var stdin = new PipeStream();
        var stdout = new PipeStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, stdout, fixture.Services);

        stdin.WriteUtf8(req1 + "\n" + req2 + "\n");

        var replies = new Dictionary<string, JsonElement>(StringComparer.Ordinal);
        for (var i = 0; i < 2; i++)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
            Assert.NotNull(line);
            var msg = JsonDocument.Parse(line).RootElement.Clone();
            replies[msg.GetProperty("id").GetString()!] = msg;
        }

        stdin.Complete();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.Equal(2, replies.Count);
        Assert.Equal("notFound", replies["big-req"].GetProperty("error").GetProperty("code").GetString());
        Assert.Equal(JsonValueKind.Array, replies["list-apps"].GetProperty("result").ValueKind);
    }

    [Fact]
    public async Task Oversized_line_is_discarded_with_invalidParams_and_subsequent_requests_succeed()
    {
        Assert.Equal(16 * 1024 * 1024, HostStdioCommand.DefaultMaxLineBytes);

        using var fixture = new StdioFixture(elevated: false);
        var oversized = new string('a', 4096);
        var valid = """{"id":"after","method":"changes.status"}""";
        var stdin = new PipeStream();
        var stdout = new PipeStream();
        using var error = new StringWriter();

        var hostTask = HostStdioCommand.RunAsync(stdin, stdout, fixture.Services, maxLineBytes: 1024, error: error);
        stdin.WriteUtf8(oversized + "\n" + valid + "\n");

        var replies = new List<JsonElement>();
        for (var i = 0; i < 2; i++)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
            Assert.NotNull(line);
            replies.Add(JsonDocument.Parse(line).RootElement.Clone());
        }

        stdin.Complete();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.Contains("discarded request line exceeding 1024 bytes", error.ToString(), StringComparison.Ordinal);
        Assert.Equal(2, replies.Count);
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == ""
            && r.GetProperty("error").GetProperty("code").GetString() == "invalidParams");
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == "after"
            && r.TryGetProperty("result", out _));
    }

    [Fact]
    public async Task Default_16MiB_cap_discards_streaming_oversized_line_without_buffering_it()
    {
        using var fixture = new StdioFixture(elevated: false);
        var allowEof = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var input = new OversizedThenValidStream(17 * 1024 * 1024, """{"id":"ok","method":"changes.status"}""" + "\n", allowEof.Task);
        var stdout = new PipeStream();
        using var error = new StringWriter();

        var hostTask = HostStdioCommand.RunAsync(input, stdout, fixture.Services, error: error);

        var replies = new List<JsonElement>();
        for (var i = 0; i < 2; i++)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
            Assert.NotNull(line);
            replies.Add(JsonDocument.Parse(line).RootElement.Clone());
        }

        allowEof.TrySetResult();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.Equal(2, replies.Count);
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == ""
            && r.GetProperty("error").GetProperty("code").GetString() == "invalidParams");
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == "ok"
            && r.TryGetProperty("result", out _));
    }

    [Fact]
    public async Task Malformed_json_invalid_utf8_and_crlf_lines_are_handled_cleanly()
    {
        using var fixture = new StdioFixture(elevated: false);
        var stdin = new PipeStream();
        var stdout = new PipeStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, stdout, fixture.Services);

        stdin.WriteUtf8("{not json\n");
        stdin.WriteUtf8("""{"id":"bad-method","method":5}""" + "\n");
        stdin.Write([0xFF, 0xFE, (byte)'\n'], 0, 3);
        stdin.WriteUtf8("\r\n");
        stdin.WriteUtf8("""{"id":"crlf","method":"games.list"}""" + "\r\n");

        var replies = new List<JsonElement>();
        for (var i = 0; i < 4; i++)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(10));
            Assert.NotNull(line);
            replies.Add(JsonDocument.Parse(line).RootElement.Clone());
        }

        stdin.Complete();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(10)));
        Assert.Equal(4, replies.Count);
        Assert.Equal(2, replies.Count(r => r.GetProperty("id").GetString() == ""
            && r.GetProperty("error").GetProperty("code").GetString() == "invalidParams"));
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == "bad-method"
            && r.GetProperty("error").GetProperty("code").GetString() == "invalidParams");
        Assert.Contains(replies, r => r.GetProperty("id").GetString() == "crlf"
            && r.TryGetProperty("result", out var res) && res.ValueKind == JsonValueKind.Array);
    }

    [Fact]
    public async Task Stdin_eof_cancels_inflight_read_only_requests_and_exits_promptly()
    {
        using var fixture = new StdioFixture(elevated: false);
        using var releaseScan = new ManualResetEventSlim();
        var scanEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        fixture.Scan = _ =>
        {
            scanEntered.TrySetResult();
            releaseScan.Wait(TimeSpan.FromSeconds(30));
        };

        var stdin = new PipeStream();
        using var output = new MemoryStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, output, fixture.Services, readOnlyShutdownGrace: TimeSpan.FromMilliseconds(150));

        stdin.WriteUtf8("""{"id":"slow-read","method":"scan.run"}""" + "\n");
        await scanEntered.Task.WaitAsync(TimeSpan.FromSeconds(10));

        // Closing stdin must NOT hang waiting indefinitely for a blocked read-only scan.
        stdin.Complete();
        try
        {
            Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(5)));
        }
        finally
        {
            releaseScan.Set();
        }
    }

    [Fact]
    public async Task Stdin_eof_waits_for_inflight_apply_and_background_run_to_finish()
    {
        using var fixture = new StdioFixture(elevated: true);
        var tweak = Catalog.Tweaks.First(t => t.Tier == Tier.Moderate && t.DependsOn.Length == 0 && t.Category != "apps"
            && new TweakEngine(fixture.Platform.Context, new SqliteJournalStore(fixture.Data!.Database)).Evaluate(t).State == TweakState.NotApplied);

        var applyEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var releaseApply = new ManualResetEventSlim();
        fixture.PlatformCreating = () =>
        {
            applyEntered.TrySetResult();
            if (!releaseApply.Wait(TimeSpan.FromSeconds(30)))
                throw new TimeoutException("Apply was not released.");
        };

        var stdin = new PipeStream();
        using var output = new MemoryStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, output, fixture.Services);

        var request = JsonSerializer.Serialize(new
        {
            id = "apply1",
            method = "plan.apply",
            @params = new { tweakIds = new[] { tweak.Id }, skipRestorePoint = true },
        });
        stdin.WriteUtf8(request + "\n");
        // Close stdin IMMEDIATELY — before the background apply even gets past the gate!
        stdin.Complete();

        await applyEntered.Task.WaitAsync(TimeSpan.FromSeconds(10));
        // Host must still be running while the background apply is in flight.
        Assert.False(hostTask.IsCompleted);

        releaseApply.Set();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(30)));

        var messages = ParseLines(output);
        var reply = Assert.Single(messages, m => m.TryGetProperty("id", out var id) && id.GetString() == "apply1");
        var batchId = reply.GetProperty("result").GetProperty("batchId").GetString()!;

        var finished = Assert.Single(messages, m => m.TryGetProperty("event", out var ev) && ev.GetString() == RpcContract.ApplyFinishedEvent);
        Assert.Equal(batchId, finished.GetProperty("payload").GetProperty("batchId").GetString());
        Assert.True(finished.GetProperty("payload").GetProperty("journaled").GetBoolean());

        // Confirm the tweak was actually applied before RunAsync returned.
        var state = new TweakEngine(fixture.Platform.Context, new SqliteJournalStore(fixture.Data!.Database)).Evaluate(tweak).State;
        Assert.Equal(TweakState.Applied, state);
    }

    [Fact]
    public async Task Stdin_eof_waits_for_inflight_revert_mutation_to_finish()
    {
        using var fixture = new StdioFixture(elevated: true);
        var tweak = Catalog.Tweaks.First(t => t.Tier == Tier.Moderate && t.DependsOn.Length == 0 && t.Category != "apps"
            && new TweakEngine(fixture.Platform.Context, new SqliteJournalStore(fixture.Data!.Database)).Evaluate(t).State == TweakState.NotApplied);

        var store = new SqliteJournalStore(fixture.Data!.Database);
        var batchId = new TweakEngine(fixture.Platform.Context, store)
            .Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var lastEntry = store.Load(batchId)!.Entries.Max(e => e.Seq);

        var revertEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var releaseRevert = new ManualResetEventSlim();
        fixture.PlatformCreating = () =>
        {
            revertEntered.TrySetResult();
            if (!releaseRevert.Wait(TimeSpan.FromSeconds(30)))
                throw new TimeoutException("Revert was not released.");
        };

        var stdin = new PipeStream();
        using var output = new MemoryStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, output, fixture.Services);

        var request = JsonSerializer.Serialize(new
        {
            id = "rev1",
            method = "history.revert",
            @params = new { batchId, lastEntry },
        });
        stdin.WriteUtf8(request + "\n");
        stdin.Complete();

        await revertEntered.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.False(hostTask.IsCompleted);

        releaseRevert.Set();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(30)));

        var messages = ParseLines(output);
        var reply = Assert.Single(messages, m => m.TryGetProperty("id", out var id) && id.GetString() == "rev1");
        Assert.True(reply.GetProperty("result").GetProperty("restored").GetInt32() > 0);
        Assert.Single(messages, m => m.TryGetProperty("event", out var ev) && ev.GetString() == RpcContract.UndoFinishedEvent);
    }

    [Fact]
    public async Task Concurrent_replies_and_pushed_events_never_interleave_mid_line()
    {
        using var fixture = new StdioFixture(elevated: true);
        var engine = new TweakEngine(fixture.Platform.Context, new SqliteJournalStore(fixture.Data!.Database));
        var tweaks = Catalog.Tweaks
            .Where(t => t.Tier == Tier.Safe && t.DependsOn.Length == 0 && t.Category != "apps"
                && engine.Evaluate(t).State == TweakState.NotApplied)
            .Take(5)
            .Select(t => t.Id)
            .ToArray();
        Assert.True(tweaks.Length >= 3);

        var stdin = new PipeStream();
        var stdout = new PipeStream();
        var hostTask = HostStdioCommand.RunAsync(stdin, stdout, fixture.Services);

        stdin.WriteUtf8(JsonSerializer.Serialize(new
        {
            id = "apply",
            method = "plan.apply",
            @params = new { tweakIds = tweaks, skipRestorePoint = true },
        }) + "\n");

        // Interleave 40 concurrent fast requests while the apply emits progress events.
        for (var i = 0; i < 40; i++)
            stdin.WriteUtf8($$"""{"id":"q{{i}}","method":"changes.status"}""" + "\n");

        // Read until all 40 fast replies, the apply reply, and apply.finished have arrived.
        var messages = new List<JsonElement>();
        var fastSeen = 0;
        var applySeen = false;
        var finishedSeen = false;
        while (fastSeen < 40 || !applySeen || !finishedSeen)
        {
            var line = await ReadLineAsync(stdout, TimeSpan.FromSeconds(30));
            Assert.NotNull(line);
            Assert.DoesNotContain('\r', line);
            var msg = JsonDocument.Parse(line).RootElement.Clone();
            messages.Add(msg);
            if (msg.TryGetProperty("id", out var idProp))
            {
                var id = idProp.GetString();
                if (id == "apply")
                    applySeen = true;
                else if (id is not null && id.StartsWith('q'))
                    fastSeen++;
            }
            else if (msg.TryGetProperty("event", out var ev) && ev.GetString() == RpcContract.ApplyFinishedEvent)
            {
                finishedSeen = true;
            }
        }

        stdin.Complete();
        Assert.Equal(0, await hostTask.WaitAsync(TimeSpan.FromSeconds(30)));

        Assert.True(messages.Count(m => m.TryGetProperty("event", out var ev) && ev.GetString() == RpcContract.ApplyProgressEvent) >= tweaks.Length);
        for (var i = 0; i < 40; i++)
        {
            var expectedId = $"q{i}";
            Assert.Contains(messages, m => m.TryGetProperty("id", out var id) && id.GetString() == expectedId
                && m.TryGetProperty("result", out _));
        }
    }

    /// <summary>Streams <paramref name="oversizedBytes"/> of 'x' + '\n' followed by <paramref name="tail"/> without allocating the oversized payload.</summary>
    private sealed class OversizedThenValidStream(int oversizedBytes, string tail, Task allowEof) : Stream
    {
        private readonly byte[] _tail = Encoding.UTF8.GetBytes(tail);
        private int _remaining = oversizedBytes;
        private bool _sentNewline;
        private int _tailOffset;

        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
        public override void Flush() { }

        public override int Read(byte[] buffer, int offset, int count) =>
            ReadAsync(buffer.AsMemory(offset, count)).AsTask().GetAwaiter().GetResult();

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (_remaining > 0)
            {
                var take = Math.Min(buffer.Length, _remaining);
                buffer.Span[..take].Fill((byte)'x');
                _remaining -= take;
                return take;
            }
            if (!_sentNewline)
            {
                _sentNewline = true;
                buffer.Span[0] = (byte)'\n';
                return 1;
            }
            if (_tailOffset < _tail.Length)
            {
                var take = Math.Min(buffer.Length, _tail.Length - _tailOffset);
                _tail.AsSpan(_tailOffset, take).CopyTo(buffer.Span);
                _tailOffset += take;
                return take;
            }
            await allowEof.WaitAsync(cancellationToken).ConfigureAwait(false);
            return 0;
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
