using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public abstract class ChangeLogProcessTestBase
{
    protected const int FileLimit = 1_048_576;
    private const string TweakId = "tweak-é-漢-\"quoted\"\nnext\\segment";
    protected static readonly DateTimeOffset Now = new(2026, 11, 15, 18, 9, 35, TimeSpan.Zero);
    protected static readonly TimeSpan Deadline = TimeSpan.FromSeconds(20);
    protected static readonly TimeSpan ContentionDeadline = TimeSpan.FromSeconds(5);
    private static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
    protected static readonly int CachedEncodedLineSize = ComputeEncodedLineSize();

    internal static JsonChangeLog Writer(ChangeLogTestFolder folder, int maxFileBytes = FileLimit, TimeSpan? lockTimeout = null) =>
        folder.Writer(ChangeProcess.Cli, new FakeClock(Now), maxFileBytes: maxFileBytes, lockTimeout: lockTimeout);

    protected static ChangeEvent Record(string batchId) => new(batchId, BatchKind.Tweaks, ChangeRunKind.Apply, ChangeEventKind.Tweak,
        ChangeOutcome.Succeeded, TweakId, new ChangeDiagnostic(ChangeMessage.Completed), TimeSpan.Zero);

    /// <summary>A write, with what stopped it if something did.</summary>
    protected static (ChangeWriteStatus Status, Exception? Failure) Write(JsonChangeLog log, string batchId)
    {
        var status = log.TryWrite(Record(batchId), out var failure);
        return (status, failure);
    }

    /// <summary>
    /// Whether another program's handle refused a write: the writer timed out on the sidecar, or opening a log file met a
    /// sharing violation. The writer opens each file before it changes any, so a write refused either way wrote nothing and
    /// runs again safely.
    /// </summary>
    protected static bool Refused((ChangeWriteStatus Status, Exception? Failure) write) =>
        write.Status == ChangeWriteStatus.TimedOut || (write.Status == ChangeWriteStatus.Unavailable && Eventually.Refused(write.Failure));

    protected static IEnumerable<string> Ids(string prefix, int count) =>
        Enumerable.Range(0, count).Select(index => prefix + "-" + index.ToString("D3", CultureInfo.InvariantCulture));

    private static int ComputeEncodedLineSize()
    {
        using var folder = new ChangeLogTestFolder();
        Assert.Equal(ChangeWriteStatus.Written, Writer(folder).TryWrite(Record("parent-000")));
        Assert.Equal(new[] { "parent-000" }, ReadGeneration(folder.Current));
        return checked((int)new FileInfo(folder.Current).Length);
    }

    internal static async Task RunArmedWriters(JsonChangeLog log, ChangeLogProcessFixture helper,
        IEnumerable<ChangeEvent> parentRecords, int count)
    {
        var go = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var parentArmed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var parent = Task.Run(async () =>
        {
            parentArmed.SetResult();
            await go.Task;
            foreach (var value in parentRecords)
                Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(value));
        });
        try
        {
            await parentArmed.Task.WaitAsync(Deadline);
            await helper.BeginWritesAsync();
            go.SetResult();
            await Task.WhenAll(parent, helper.FinishWritesAsync(count)).WaitAsync(Deadline);
        }
        finally
        {
            go.TrySetResult();
            await parent.WaitAsync(Deadline);
        }
    }

    protected static string[] ReadGeneration(string path, int limit = FileLimit)
    {
        var bytes = File.ReadAllBytes(path);
        Assert.InRange(bytes.Length, 1, limit);
        Assert.False(bytes.AsSpan().StartsWith(new byte[] { 0xef, 0xbb, 0xbf }));
        Assert.Equal((byte)'\n', bytes[^1]);
        Assert.DoesNotContain((byte)'\r', bytes);
        var lines = Utf8.GetString(bytes).Split('\n');
        Assert.Equal("", lines[^1]);
        return lines[..^1].Select(line =>
        {
            Assert.NotEmpty(line);
            using var document = JsonDocument.Parse(line);
            var json = document.RootElement;
            Assert.Equal(new[]
            {
                "batchId", "batchKind", "durationMs", "errorCode", "event", "message", "process", "runId", "runKind", "schemaVersion", "status", "time", "tweakId",
            }, json.EnumerateObject().Select(property => property.Name).Order(StringComparer.Ordinal));
            var id = json.GetProperty("batchId").GetString();
            Assert.NotNull(id);
            Assert.True(id.StartsWith("parent-", StringComparison.Ordinal) || id.StartsWith("helper-", StringComparison.Ordinal));
            Assert.Equal(id.StartsWith("helper-", StringComparison.Ordinal) ? "app" : "cli", json.GetProperty("process").GetString());
            Assert.Equal(1, json.GetProperty("schemaVersion").GetInt32());
            Assert.Equal(Now, json.GetProperty("time").GetDateTimeOffset());
            Assert.Equal(TimeSpan.Zero, json.GetProperty("time").GetDateTimeOffset().Offset);
            Assert.Equal("tweaks", json.GetProperty("batchKind").GetString());
            Assert.Equal("apply", json.GetProperty("runKind").GetString());
            Assert.Equal("tweak", json.GetProperty("event").GetString());
            Assert.Equal("succeeded", json.GetProperty("status").GetString());
            Assert.Equal(TweakId, json.GetProperty("tweakId").GetString());
            Assert.Equal("The change completed.", json.GetProperty("message").GetString());
            Assert.Equal(JsonValueKind.Null, json.GetProperty("errorCode").ValueKind);
            Assert.Equal(JsonValueKind.Null, json.GetProperty("runId").ValueKind);
            Assert.Equal(0, json.GetProperty("durationMs").GetDouble());
            return id;
        }).ToArray();
    }

    internal static void AssertLeaves(ChangeLogTestFolder folder, bool rotated) =>
        Assert.Equal((rotated ? folder.Leaves : new[] { folder.Current, folder.Sidecar }).Order(StringComparer.Ordinal),
            Directory.EnumerateFiles(folder.LogDirectory).Order(StringComparer.Ordinal));

    protected static void AssertSharingViolation(Action attempt)
    {
        var error = Assert.Throws<IOException>(attempt);
        Assert.Equal(32, error.HResult & 0xffff);
    }

    protected static FileIdentity Identity(string path)
    {
        using var stream = File.Open(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        if (!GetFileInformationByHandle(stream.SafeFileHandle, out var information))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return new FileIdentity(information.Volume, information.IndexHigh, information.IndexLow);
    }

    protected readonly record struct FileIdentity(uint Volume, uint High, uint Low);

    [StructLayout(LayoutKind.Sequential)]
    private struct FileInformation
    {
        public uint Attributes;
        public uint CreationTimeLow;
        public uint CreationTimeHigh;
        public uint LastAccessTimeLow;
        public uint LastAccessTimeHigh;
        public uint LastWriteTimeLow;
        public uint LastWriteTimeHigh;
        public uint Volume;
        public uint SizeHigh;
        public uint SizeLow;
        public uint Links;
        public uint IndexHigh;
        public uint IndexLow;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandle(SafeFileHandle file, out FileInformation information);
}

public sealed class ChangeLogProcessTests : ChangeLogProcessTestBase
{

    [Fact]
    public async Task ChangeLog_independent_parent_and_helper_writers_preserve_every_complete_record()
    {
        const int count = 32;
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, lockTimeout: ContentionDeadline);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-seed")));
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now);

        await helper.ArmWritesAsync("helper", count);
        await RunArmedWriters(log, helper, Ids("parent", count).Select(Record), count);

        var expected = new[] { "parent-seed" }.Concat(Ids("parent", count)).Concat(Ids("helper", count));
        Assert.Equal(expected.Order(StringComparer.Ordinal), ReadGeneration(folder.Current).Order(StringComparer.Ordinal));
        Assert.False(File.Exists(folder.Previous));
        AssertLeaves(folder, rotated: false);
    }

    [Fact]
    public async Task ChangeLog_first_creation_race_between_parent_and_helper_keeps_both_writers_records()
    {
        const int count = 16;
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, lockTimeout: ContentionDeadline);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now);
        await helper.ArmWritesAsync("helper", count);
        Assert.False(Directory.Exists(folder.DataDirectory));
        Assert.Empty(Directory.EnumerateFileSystemEntries(folder.Root));

        await RunArmedWriters(log, helper, Ids("parent", count).Select(Record), count);

        var expected = Ids("parent", count).Concat(Ids("helper", count));
        Assert.Equal(expected.Order(StringComparer.Ordinal), ReadGeneration(folder.Current).Order(StringComparer.Ordinal));
        Assert.False(File.Exists(folder.Previous));
        AssertLeaves(folder, rotated: false);
    }

    [Fact]
    public void ChangeLog_a_write_refused_while_another_program_holds_the_current_log_runs_again_and_writes_once()
    {
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, lockTimeout: TimeSpan.Zero);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        var calls = 0;

        var write = Eventually.WhileHeld(() =>
        {
            calls++;
            // A program holds the current log through the first write only, sharing everything as a scanner does.
            using var scanner = calls == 1 ? new FileStream(folder.Current, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete) : null;
            return Write(log, "parent-001");
        }, Refused);

        Assert.Equal((ChangeWriteStatus.Written, 2), (write.Status, calls));
        Assert.Equal(new[] { "parent-000", "parent-001" }, ReadGeneration(folder.Current));
        AssertLeaves(folder, rotated: false);
    }
}

public sealed class ChangeLogProcessRotationTests : ChangeLogProcessTestBase
{
    [Fact]
    public async Task ChangeLog_alternating_process_rotation_reopens_the_current_generation_on_every_call()
    {
        var limit = 2 * CachedEncodedLineSize;
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, limit);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now, limit);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        await helper.WriteAsync("helper-000");
        var sidecar = Identity(folder.Sidecar);
        Assert.Equal(new[] { "parent-000", "helper-000" }, ReadGeneration(folder.Current, limit));
        Assert.False(File.Exists(folder.Previous));

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-001")));
        await helper.WriteAsync("helper-001");
        Assert.Equal(new[] { "parent-000", "helper-000" }, ReadGeneration(folder.Previous, limit));
        Assert.Equal(new[] { "parent-001", "helper-001" }, ReadGeneration(folder.Current, limit));
        Assert.Equal(sidecar, Identity(folder.Sidecar));

        await helper.WriteAsync("helper-002");
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-002")));
        Assert.Equal(new[] { "parent-001", "helper-001" }, ReadGeneration(folder.Previous, limit));
        Assert.Equal(new[] { "helper-002", "parent-002" }, ReadGeneration(folder.Current, limit));
        Assert.Equal(sidecar, Identity(folder.Sidecar));

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-003")));
        await helper.WriteAsync("helper-003");
        Assert.Equal(new[] { "helper-002", "parent-002" }, ReadGeneration(folder.Previous, limit));
        Assert.Equal(new[] { "parent-003", "helper-003" }, ReadGeneration(folder.Current, limit));
        Assert.Equal(sidecar, Identity(folder.Sidecar));
        AssertLeaves(folder, rotated: true);
    }

    [Fact]
    public async Task ChangeLog_simultaneous_rotation_and_append_retain_the_exact_previous_and_current_generations()
    {
        var limit = 2 * CachedEncodedLineSize;
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, limit, ContentionDeadline);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now, limit);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        await helper.WriteAsync("helper-000");
        var previous = new[] { "parent-000", "helper-000" };
        var sidecar = Identity(folder.Sidecar);

        for (var generation = 1; generation <= 4; generation++)
        {
            // Use equal-width IDs throughout so the file cap admits exactly two complete records.
            var parentId = "parent-" + generation.ToString("D3", CultureInfo.InvariantCulture);
            var helperId = "helper-" + generation.ToString("D3", CultureInfo.InvariantCulture);
            await helper.ArmRecordAsync(helperId);
            await RunArmedWriters(log, helper, [Record(parentId)], 1);

            Assert.Equal(previous, ReadGeneration(folder.Previous, limit));
            var current = ReadGeneration(folder.Current, limit);
            Assert.Equal(new[] { parentId, helperId }.Order(StringComparer.Ordinal), current.Order(StringComparer.Ordinal));
            Assert.Equal(sidecar, Identity(folder.Sidecar));
            AssertLeaves(folder, rotated: true);
            previous = current;
        }
    }

    [Fact]
    public async Task ChangeLog_stable_sidecar_excludes_the_other_process_before_and_after_rotation()
    {
        var limit = 2 * CachedEncodedLineSize;
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, limit, TimeSpan.Zero);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now, limit);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        await helper.WriteAsync("helper-000");
        var sidecar = Identity(folder.Sidecar);

        await helper.HoldAsync();
        AssertSharingViolation(() => File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None).Dispose());
        AssertSharingViolation(() => File.Delete(folder.Sidecar));
        Assert.Equal(ChangeWriteStatus.TimedOut, log.TryWrite(Record("parent-001")));
        Assert.Equal(new[] { "parent-000", "helper-000" }, ReadGeneration(folder.Current, limit));
        Assert.False(File.Exists(folder.Previous));
        await helper.UnlockAsync();

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-001")));
        await helper.WriteAsync("helper-001");
        Assert.Equal(sidecar, Identity(folder.Sidecar));
        await helper.HoldAsync();
        Assert.Equal(ChangeWriteStatus.TimedOut, log.TryWrite(Record("parent-002")));
        Assert.Equal(new[] { "parent-000", "helper-000" }, ReadGeneration(folder.Previous, limit));
        Assert.Equal(new[] { "parent-001", "helper-001" }, ReadGeneration(folder.Current, limit));
        await helper.UnlockAsync();

        await helper.WriteAsync("helper-002");
        Assert.Equal(sidecar, Identity(folder.Sidecar));
        Assert.Equal(new[] { "parent-001", "helper-001" }, ReadGeneration(folder.Previous, limit));
        Assert.Equal(new[] { "helper-002" }, ReadGeneration(folder.Current, limit));
        AssertLeaves(folder, rotated: true);
    }
}

public sealed class ChangeLogProcessContentionTests : ChangeLogProcessTestBase
{
    [Fact]
    public async Task ChangeLog_owned_helper_death_releases_its_held_sidecar_without_replacing_it()
    {
        using var folder = new ChangeLogTestFolder();
        var log = Writer(folder, lockTimeout: TimeSpan.Zero);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        await helper.WriteAsync("helper-000");
        var sidecar = Identity(folder.Sidecar);
        var before = File.ReadAllBytes(folder.Current);
        await helper.HoldAsync();
        Assert.Equal(ChangeWriteStatus.TimedOut, log.TryWrite(Record("parent-001")));
        Assert.Equal(before, File.ReadAllBytes(folder.Current));

        await helper.CrashAsync();

        // Another program may hold a file the crashed helper left for a moment; the write runs again only while it reports so.
        Assert.Equal(ChangeWriteStatus.Written, Eventually.WhileHeld(() => Write(log, "parent-002"), Refused).Status);
        Assert.Equal(sidecar, Identity(folder.Sidecar));
        Assert.Equal(new[] { "parent-000", "helper-000", "parent-002" }, ReadGeneration(folder.Current));
        AssertLeaves(folder, rotated: false);
    }

    [Fact]
    public async Task ChangeLog_default_contention_wait_is_bounded_while_the_other_process_keeps_its_lock()
    {
        using var folder = new ChangeLogTestFolder();
        // The frozen UTC clock must not prevent the production-default contention deadline from expiring.
        var log = Writer(folder);
        await using var helper = await ChangeLogProcessFixture.StartAsync(folder, Now);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-000")));
        var before = File.ReadAllBytes(folder.Current);
        await helper.HoldAsync();
        var attempt = Task.Run(() => log.TryWrite(Record("parent-001")));
        try
        {
            Assert.Equal(ChangeWriteStatus.TimedOut, await attempt.WaitAsync(ContentionDeadline));
            AssertSharingViolation(() => File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None).Dispose());
            Assert.Equal(before, File.ReadAllBytes(folder.Current));
            Assert.False(File.Exists(folder.Previous));
        }
        finally
        {
            await helper.UnlockAsync();
            // Drain even a regressed wait before exact file cleanup disposes this fixture's directory.
            await attempt.WaitAsync(Deadline);
        }

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Record("parent-002")));
        await helper.WriteAsync("helper-000");
        Assert.Equal(new[] { "parent-000", "parent-002", "helper-000" }, ReadGeneration(folder.Current));
        AssertLeaves(folder, rotated: false);
    }
}

/// <summary>Owns only its explicitly started helper; no process discovery or PID reuse assumptions are needed.</summary>
internal sealed class ChangeLogProcessFixture : IAsyncDisposable
{
    private static readonly TimeSpan Deadline = TimeSpan.FromSeconds(20);
    private readonly Process _process;
    private readonly Task<string> _errors;
    private bool _crashed;
    private bool _disposed;

    private ChangeLogProcessFixture(Process process, Task<string> errors)
    {
        _process = process;
        _errors = errors;
    }

    public static async Task<ChangeLogProcessFixture> StartAsync(ChangeLogTestFolder folder, DateTimeOffset now, int maxFileBytes = 1_048_576)
    {
        var start = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "ChangeLogProbe", "Zeroframe.ChangeLogProbe.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        start.ArgumentList.Add(folder.Root);
        start.ArgumentList.Add(now.ToUniversalTime().ToString("O", CultureInfo.InvariantCulture));
        start.ArgumentList.Add(maxFileBytes.ToString(CultureInfo.InvariantCulture));
        start.ArgumentList.Add("5000");
        var child = new Process { StartInfo = start };
        var started = false;
        Task<string>? errors = null;
        try
        {
            if (!(started = child.Start()))
                throw new IOException("The owned change-log probe did not start.");
            errors = child.StandardError.ReadToEndAsync();
            var fixture = new ChangeLogProcessFixture(child, errors);
            await fixture.ExpectAsync("ready");
            return fixture;
        }
        catch
        {
            try
            {
                if (started)
                {
                    if (!child.HasExited)
                        child.Kill(entireProcessTree: false);
                    await child.WaitForExitAsync().WaitAsync(Deadline);
                    if (errors is not null)
                        await errors.WaitAsync(Deadline);
                }
            }
            finally
            {
                child.Dispose();
            }
            throw;
        }
    }

    public async Task WriteAsync(string batchId)
    {
        await SendAsync("write " + batchId);
        await ExpectAsync("written 1");
    }

    public async Task ArmWritesAsync(string prefix, int count)
    {
        await SendAsync("prepare " + prefix + " " + count.ToString(CultureInfo.InvariantCulture));
        await ExpectAsync("armed");
    }

    public async Task ArmRecordAsync(string batchId)
    {
        await SendAsync("prepare-one " + batchId);
        await ExpectAsync("armed");
    }

    public Task BeginWritesAsync() => SendAsync("go");
    public Task FinishWritesAsync(int count) => ExpectAsync("written " + count.ToString(CultureInfo.InvariantCulture));

    public async Task HoldAsync()
    {
        await SendAsync("hold");
        await ExpectAsync("held");
    }

    public async Task UnlockAsync()
    {
        await SendAsync("unlock");
        await ExpectAsync("unlocked");
    }

    public async Task CrashAsync()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _crashed = true;
        if (!_process.HasExited)
            _process.Kill(entireProcessTree: false);
        await _process.WaitForExitAsync().WaitAsync(Deadline);
        await _errors.WaitAsync(Deadline);
    }

    private async Task SendAsync(string command)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        await _process.StandardInput.WriteLineAsync(command).WaitAsync(Deadline);
        await _process.StandardInput.FlushAsync().WaitAsync(Deadline);
    }

    private async Task ExpectAsync(string expected)
    {
        var reply = await _process.StandardOutput.ReadLineAsync().WaitAsync(Deadline);
        if (reply == expected)
            return;
        if (reply is null)
        {
            await _process.WaitForExitAsync().WaitAsync(Deadline);
            throw new IOException($"The owned change-log probe exited before '{expected}': {await _errors.WaitAsync(Deadline)}");
        }
        throw new IOException($"Expected '{expected}' from the owned change-log probe, received '{reply}'.");
    }

    public async ValueTask DisposeAsync()
    {
        if (_disposed)
            return;
        try
        {
            if (!_process.HasExited)
            {
                try
                {
                    await SendAsync("release");
                    await _process.WaitForExitAsync().WaitAsync(Deadline);
                }
                catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException)
                {
                    if (!_process.HasExited)
                        _process.Kill(entireProcessTree: false);
                    await _process.WaitForExitAsync().WaitAsync(Deadline);
                }
            }
            var errors = await _errors.WaitAsync(Deadline);
            if (!_crashed && _process.ExitCode != 0)
                throw new IOException($"The owned change-log probe failed: {errors}");
        }
        finally
        {
            _disposed = true;
            try
            {
                if (!_process.HasExited)
                {
                    _process.Kill(entireProcessTree: false);
                    await _process.WaitForExitAsync().WaitAsync(Deadline);
                }
            }
            finally
            {
                _process.Dispose();
            }
        }
    }
}
