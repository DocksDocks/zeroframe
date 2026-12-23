using System.Text;
using System.Text.Json;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ChangeLogWriterTests
{
    private const int FileLimit = 1_048_576;
    private const int RecordLimit = 4_096;
    private static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
    private static readonly DateTimeOffset Now = new(2026, 11, 15, 18, 9, 35, TimeSpan.Zero);

    [Fact]
    public void ChangeLog_construction_does_not_create_the_data_folder_or_files()
    {
        using var folder = new ChangeLogTestFolder();

        _ = folder.Writer(clock: new FakeClock(Now));

        Assert.False(Directory.Exists(folder.DataDirectory));
        Assert.Empty(Directory.EnumerateFileSystemEntries(folder.Root));
    }

    [UnelevatedChangeLogFact]
    public void ChangeLog_production_refuses_actual_unelevated_execution_despite_a_fake_elevated_platform()
    {
        Assert.False(Environment.IsPrivilegedProcess);
        Assert.True(new FakePlatform().Context.IsElevated);
        var productionLogs = Path.Combine(SecureDirectory.DefaultDataDirectory, "logs");
        var fallbackLogs = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Zeroframe", "logs");
        var paths = new[] { productionLogs, fallbackLogs }.SelectMany(directory => new[]
        {
            directory, Path.Combine(directory, "changes.jsonl"), Path.Combine(directory, "changes.jsonl.1"), Path.Combine(directory, ".changes-lock"),
        }).ToArray();
        var existed = paths.Select(path => File.Exists(path) || Directory.Exists(path)).ToArray();
        var log = JsonChangeLog.Create(ChangeProcess.Cli, clock: new FakeClock(Now));

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed()));

        Assert.Equal(existed, paths.Select(path => File.Exists(path) || Directory.Exists(path)));
    }

    [Fact]
    public void ChangeLog_writes_one_compact_versioned_UTF8_line_with_only_the_reviewed_fields()
    {
        using var folder = new ChangeLogTestFolder();
        IChangeLog log = folder.Writer(ChangeProcess.App, new FakeClock(Now));
        var value = Completed() with { Duration = TimeSpan.FromTicks(125_000), RunId = "session-1" };

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(in value));

        var bytes = File.ReadAllBytes(folder.Current);
        Assert.False(bytes.AsSpan().StartsWith(new byte[] { 0xef, 0xbb, 0xbf }));
        Assert.Equal((byte)'\n', bytes[^1]);
        Assert.Equal(1, bytes.Count(value => value == (byte)'\n'));
        Assert.DoesNotContain((byte)'\r', bytes);
        var json = ReadRecords(folder.Current).Single();
        Assert.Equal(new[]
        {
            "batchId", "batchKind", "durationMs", "errorCode", "event", "message", "process", "runId", "runKind", "schemaVersion", "status", "time", "tweakId",
        }, json.EnumerateObject().Select(property => property.Name).Order(StringComparer.Ordinal));
        Assert.Equal(1, json.GetProperty("schemaVersion").GetInt32());
        Assert.Equal(Now, json.GetProperty("time").GetDateTimeOffset());
        Assert.Equal(TimeSpan.Zero, json.GetProperty("time").GetDateTimeOffset().Offset);
        Assert.Equal("app", json.GetProperty("process").GetString());
        Assert.Equal("batch-0", json.GetProperty("batchId").GetString());
        Assert.Equal("tweaks", json.GetProperty("batchKind").GetString());
        Assert.Equal("apply", json.GetProperty("runKind").GetString());
        Assert.Equal("tweak", json.GetProperty("event").GetString());
        Assert.Equal("succeeded", json.GetProperty("status").GetString());
        Assert.Equal("tweak-0", json.GetProperty("tweakId").GetString());
        Assert.Equal("The change completed.", json.GetProperty("message").GetString());
        Assert.Equal(JsonValueKind.Null, json.GetProperty("errorCode").ValueKind);
        Assert.Equal(12.5, json.GetProperty("durationMs").GetDouble());
        Assert.Equal("session-1", json.GetProperty("runId").GetString());
        Assert.DoesNotContain("\n ", Utf8.GetString(bytes), StringComparison.Ordinal);
    }

    [Fact]
    public void ChangeLog_nullable_correlation_and_duration_are_null_not_invented_values()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now));
        var value = new ChangeEvent(null, null, ChangeRunKind.SessionStart, ChangeEventKind.SessionStarted,
            ChangeOutcome.Succeeded, null, new ChangeDiagnostic(ChangeMessage.Completed), null);

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(value));

        var json = ReadRecords(folder.Current).Single();
        foreach (var name in new[] { "batchId", "batchKind", "tweakId", "errorCode", "durationMs", "runId" })
            Assert.Equal(JsonValueKind.Null, json.GetProperty(name).ValueKind);
    }

    [Fact]
    public void ChangeLog_process_labels_have_stable_wire_names()
    {
        (ChangeProcess Process, string Expected)[] cases =
        [
            (ChangeProcess.Cli, "cli"),
            (ChangeProcess.App, "app"),
            (ChangeProcess.Service, "service"),
        ];
        using var folder = new ChangeLogTestFolder();
        foreach (var (process, _) in cases)
            Assert.Equal(ChangeWriteStatus.Written, folder.Writer(process).TryWrite(Completed()));

        Assert.Equal(cases.Select(c => c.Expected), ReadRecords(folder.Current).Select(r => r.GetProperty("process").GetString()));
    }

    [Fact]
    public void ChangeLog_run_kinds_have_stable_wire_names()
    {
        (ChangeRunKind Kind, string Expected)[] cases =
        [
            (ChangeRunKind.Setup, "setup"),
            (ChangeRunKind.Apply, "apply"),
            (ChangeRunKind.Revert, "revert"),
            (ChangeRunKind.ScanFix, "scanFix"),
            (ChangeRunKind.SessionStart, "sessionStart"),
            (ChangeRunKind.SessionEnd, "sessionEnd"),
            (ChangeRunKind.Probe, "probe"),
            (ChangeRunKind.DriftRestore, "driftRestore"),
        ];
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        foreach (var (kind, _) in cases)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed() with { RunKind = kind }));

        Assert.Equal(cases.Select(c => c.Expected), ReadRecords(folder.Current).Select(r => r.GetProperty("runKind").GetString()));
    }

    [Fact]
    public void ChangeLog_event_kinds_have_stable_wire_names()
    {
        (ChangeEventKind Kind, string Expected)[] cases =
        [
            (ChangeEventKind.Apply, "apply"),
            (ChangeEventKind.Tweak, "tweak"),
            (ChangeEventKind.Revert, "revert"),
            (ChangeEventKind.RestorePoint, "restorePoint"),
            (ChangeEventKind.EngineException, "engineException"),
            (ChangeEventKind.SessionStarted, "sessionStarted"),
            (ChangeEventKind.SessionEnded, "sessionEnded"),
            (ChangeEventKind.SessionRecovered, "sessionRecovered"),
            (ChangeEventKind.SessionInterrupted, "sessionInterrupted"),
            (ChangeEventKind.Drift, "drift"),
        ];
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        foreach (var (kind, _) in cases)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed() with { Event = kind }));

        Assert.Equal(cases.Select(c => c.Expected), ReadRecords(folder.Current).Select(r => r.GetProperty("event").GetString()));
    }

    [Fact]
    public void ChangeLog_statuses_have_stable_wire_names()
    {
        (ChangeOutcome Status, string Expected)[] cases =
        [
            (ChangeOutcome.Succeeded, "succeeded"),
            (ChangeOutcome.Skipped, "skipped"),
            (ChangeOutcome.Failed, "failed"),
            (ChangeOutcome.Partial, "partial"),
            (ChangeOutcome.Aborted, "aborted"),
            (ChangeOutcome.Kept, "kept"),
            (ChangeOutcome.Cancelled, "cancelled"),
            (ChangeOutcome.Adopted, "adopted"),
            (ChangeOutcome.Interrupted, "interrupted"),
        ];
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        foreach (var (status, _) in cases)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed() with { Status = status }));

        Assert.Equal(cases.Select(c => c.Expected), ReadRecords(folder.Current).Select(r => r.GetProperty("status").GetString()));
    }

    [Fact]
    public void ChangeLog_batch_kinds_have_stable_wire_names()
    {
        (BatchKind Kind, string Expected)[] cases =
        [
            (BatchKind.Tweaks, "tweaks"),
            (BatchKind.Session, "session"),
            (BatchKind.Probe, "probe"),
        ];
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        foreach (var (kind, _) in cases)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed() with { BatchKind = kind }));

        Assert.Equal(cases.Select(c => c.Expected), ReadRecords(folder.Current).Select(r => r.GetProperty("batchKind").GetString()));
    }

    [Fact]
    public void ChangeLog_failure_diagnostics_are_fixed_text_and_a_numeric_code_not_a_raw_message_channel()
    {
        using var folder = new ChangeLogTestFolder();
        var value = Completed() with
        {
            Status = ChangeOutcome.Failed,
            Diagnostic = new ChangeDiagnostic(ChangeMessage.TweakFailed, unchecked((int)0x80070005)),
        };

        Assert.Equal(ChangeWriteStatus.Written, folder.Writer().TryWrite(value));

        var json = ReadRecords(folder.Current).Single();
        Assert.False(string.IsNullOrWhiteSpace(json.GetProperty("message").GetString()));
        Assert.Equal(unchecked((int)0x80070005), json.GetProperty("errorCode").GetInt32());
        Assert.All(typeof(ChangeDiagnostic).GetConstructors().SelectMany(constructor => constructor.GetParameters()), parameter =>
            Assert.True(parameter.ParameterType == typeof(ChangeMessage) || parameter.ParameterType == typeof(int?)));
        Assert.All(typeof(ChangeDiagnostic).GetProperties(), property =>
            Assert.True(property.PropertyType == typeof(ChangeMessage) || property.PropertyType == typeof(int?)));
    }

    [Fact]
    public void ChangeLog_quotes_newlines_and_non_ASCII_identifiers_round_trip_without_creating_extra_lines()
    {
        using var folder = new ChangeLogTestFolder();
        var value = Completed() with { TweakId = "tweak-é-漢-\"quoted\"\nnext\\segment" };

        Assert.Equal(ChangeWriteStatus.Written, folder.Writer().TryWrite(value));

        Assert.Equal(value.TweakId, ReadRecords(folder.Current).Single().GetProperty("tweakId").GetString());
        Assert.Single(File.ReadAllLines(folder.Current, Utf8));
    }

    [Theory]
    [InlineData(-1)]
    [InlineData(0)]
    [InlineData(1)]
    public void ChangeLog_rotation_compares_the_complete_encoded_line_including_LF_with_the_byte_cap(int allowance)
    {
        var first = Completed("batch-0") with { TweakId = "tweak-é-漢-\"quoted\"" };
        var second = first with { BatchId = "batch-1" };
        var line = EncodedLine(first);
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: 2 * line.Length + allowance);

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(first));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(second));

        if (allowance < 0)
        {
            Assert.Equal(new[] { "batch-0" }, BatchIds(folder.Previous));
            Assert.Equal(new[] { "batch-1" }, BatchIds(folder.Current));
            Assert.Equal(line.Length, new FileInfo(folder.Current).Length);
        }
        else
        {
            Assert.False(File.Exists(folder.Previous));
            Assert.Equal(new[] { "batch-0", "batch-1" }, BatchIds(folder.Current));
            Assert.Equal(2 * line.Length, new FileInfo(folder.Current).Length);
        }
    }

    [Fact]
    public void ChangeLog_default_cap_is_one_MiB_and_exact_equality_fits_before_the_next_record_rotates()
    {
        var line = EncodedLine(Completed());
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.LogDirectory);
        File.WriteAllBytes(folder.Current, RepeatedLines(line, FileLimit - line.Length));
        var log = folder.Writer(clock: new FakeClock(Now));

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed()));
        Assert.Equal(FileLimit, new FileInfo(folder.Current).Length);
        Assert.False(File.Exists(folder.Previous));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-1")));

        Assert.Equal(FileLimit, new FileInfo(folder.Previous).Length);
        Assert.Equal(line.Length, new FileInfo(folder.Current).Length);
        Assert.All(ReadRecords(folder.Previous), json => Assert.Equal(1, json.GetProperty("schemaVersion").GetInt32()));
        Assert.Equal(new[] { "batch-1" }, BatchIds(folder.Current));
    }

    [Fact]
    public void ChangeLog_retains_only_the_current_and_immediately_previous_generation()
    {
        var lineLength = EncodedLine(Completed()).Length;
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: 2 * lineLength);

        for (var index = 0; index < 7; index++)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed($"batch-{index}")));

        Assert.Equal(new[] { "batch-4", "batch-5" }, BatchIds(folder.Previous));
        Assert.Equal(new[] { "batch-6" }, BatchIds(folder.Current));
        Assert.Equal(new[] { ".changes-lock", "changes.jsonl", "changes.jsonl.1" },
            Directory.GetFiles(folder.LogDirectory).Select(Path.GetFileName).Order(StringComparer.Ordinal));
        Assert.InRange(new FileInfo(folder.Current).Length, 1, 2 * lineLength);
        Assert.InRange(new FileInfo(folder.Previous).Length, 1, 2 * lineLength);
    }

    [Fact]
    public void ChangeLog_independent_instances_reopen_the_current_generation_after_another_instance_rotates()
    {
        var lineLength = EncodedLine(Completed()).Length;
        using var folder = new ChangeLogTestFolder();
        var first = folder.Writer(clock: new FakeClock(Now), maxFileBytes: 2 * lineLength);
        var second = folder.Writer(clock: new FakeClock(Now), maxFileBytes: 2 * lineLength);

        Assert.Equal(ChangeWriteStatus.Written, first.TryWrite(Completed("batch-0")));
        Assert.Equal(ChangeWriteStatus.Written, first.TryWrite(Completed("batch-1")));
        Assert.Equal(ChangeWriteStatus.Written, second.TryWrite(Completed("batch-2")));
        Assert.Equal(ChangeWriteStatus.Written, first.TryWrite(Completed("batch-3")));
        Assert.Equal(new[] { "batch-0", "batch-1" }, BatchIds(folder.Previous));
        Assert.Equal(new[] { "batch-2", "batch-3" }, BatchIds(folder.Current));
        Assert.Equal(ChangeWriteStatus.Written, second.TryWrite(Completed("batch-4")));
        Assert.Equal(new[] { "batch-2", "batch-3" }, BatchIds(folder.Previous));
        Assert.Equal(new[] { "batch-4" }, BatchIds(folder.Current));
    }

    [Theory]
    [InlineData("{}")]
    [InlineData("{\"schemaVersion\":1")]
    [InlineData("{}\n{\"message\":\"unfinished")]
    public void ChangeLog_incomplete_current_tail_is_refused_without_newline_insertion_truncation_or_repair(string tail)
    {
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.LogDirectory);
        var before = Utf8.GetBytes(tail);
        File.WriteAllBytes(folder.Current, before);
        var warnings = new List<ChangeWriteStatus>();
        var log = folder.Writer(unavailable: warnings.Add);

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed()));

        Assert.Equal(before, File.ReadAllBytes(folder.Current));
        Assert.False(File.Exists(folder.Previous));
        Assert.Equal(new[] { ChangeWriteStatus.Unavailable }, warnings);
    }

    [Fact]
    public void ChangeLog_an_incomplete_archive_is_not_destroyed_to_make_rotation_succeed()
    {
        var line = EncodedLine(Completed());
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.LogDirectory);
        File.WriteAllBytes(folder.Current, line);
        var damaged = Utf8.GetBytes("{\"schemaVersion\":1");
        File.WriteAllBytes(folder.Previous, damaged);
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: line.Length);

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("batch-1")));

        Assert.Equal(line, File.ReadAllBytes(folder.Current));
        Assert.Equal(damaged, File.ReadAllBytes(folder.Previous));
    }

    [Fact]
    public void ChangeLog_missing_current_with_an_intact_archive_recovers_without_overwriting_the_archive()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-0")));
        File.Move(folder.Current, folder.Previous);
        var archived = File.ReadAllBytes(folder.Previous);

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-1")));

        Assert.Equal(archived, File.ReadAllBytes(folder.Previous));
        Assert.Equal(new[] { "batch-1" }, BatchIds(folder.Current));
        Assert.True(File.Exists(folder.Sidecar));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_an_existing_oversized_generation_is_refused_not_truncated_or_rotated(bool archive)
    {
        var line = EncodedLine(Completed());
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.LogDirectory);
        File.WriteAllBytes(folder.Current, line);
        var oversized = RepeatedLines(line, line.Length + 1);
        var path = archive ? folder.Previous : folder.Current;
        File.WriteAllBytes(path, oversized);
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: line.Length);

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("batch-1")));

        Assert.Equal(oversized, File.ReadAllBytes(path));
        if (archive)
            Assert.Equal(line, File.ReadAllBytes(folder.Current));
        else
            Assert.False(File.Exists(folder.Previous));
    }

    [Fact]
    public void ChangeLog_a_record_over_the_encoded_record_limit_is_rejected_without_partial_JSON_or_disk_creation()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        var value = Completed() with { BatchId = new string('"', RecordLimit) };

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(value));

        Assert.False(Directory.Exists(folder.DataDirectory));
    }

    [Fact]
    public void ChangeLog_a_record_larger_than_the_file_cap_cannot_create_an_oversized_current_or_archive()
    {
        var line = EncodedLine(Completed());
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: line.Length - 1);

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed()));

        Assert.False(File.Exists(folder.Current));
        Assert.False(File.Exists(folder.Previous));
    }

    [Fact]
    public void ChangeLog_invalid_enum_values_and_negative_durations_are_not_written_as_misleading_records()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer();
        var valid = Completed();
        ChangeEvent[] invalid =
        [
            valid with { BatchKind = (BatchKind)int.MaxValue },
            valid with { RunKind = (ChangeRunKind)int.MaxValue },
            valid with { Event = (ChangeEventKind)int.MaxValue },
            valid with { Status = (ChangeOutcome)int.MaxValue },
            valid with { Diagnostic = new ChangeDiagnostic((ChangeMessage)int.MaxValue) },
            valid with { Duration = TimeSpan.FromTicks(-1) },
        ];

        foreach (var value in invalid)
            Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(value));

        Assert.False(File.Exists(folder.Current));
        Assert.False(File.Exists(folder.Previous));
    }

    [Fact]
    public void ChangeLog_zero_contention_deadline_times_out_without_mutation_and_a_later_call_can_retry()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(lockTimeout: TimeSpan.Zero);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-0")));
        var before = File.ReadAllBytes(folder.Current);
        using (File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            Assert.Equal(ChangeWriteStatus.TimedOut, log.TryWrite(Completed("batch-1")));
            Assert.Equal(before, File.ReadAllBytes(folder.Current));
        }

        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-2")));
        Assert.Equal(new[] { "batch-0", "batch-2" }, BatchIds(folder.Current));
    }

    [Fact]
    public async Task ChangeLog_a_default_contention_wait_is_bounded_even_when_the_injected_UTC_clock_does_not_advance()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed()));
        using var held = File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        var attempt = Task.Run(() => log.TryWrite(Completed("blocked")));
        try
        {
            Assert.Equal(ChangeWriteStatus.TimedOut, await attempt.WaitAsync(TimeSpan.FromSeconds(5)));
            Assert.Equal(new[] { "batch-0" }, BatchIds(folder.Current));
        }
        finally
        {
            // A deadline regression must not leave a writer running against a disposed test directory.
            held.Dispose();
            await attempt.WaitAsync(TimeSpan.FromSeconds(5));
        }
    }

    [Fact]
    public void PinDirectory_allows_an_exclusive_child_writer_but_prevents_renaming_the_empty_directory()
    {
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.LogDirectory);
        var moved = Path.Combine(folder.DataDirectory, "moved");
        using (SecureFile.PinDirectory(folder.LogDirectory, SecureFile.DirectoryTrust.PathOnly))
        {
            using (var writer = new FileStream(folder.Current, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                writer.Write("exclusive child output"u8);
            Assert.Equal("exclusive child output", File.ReadAllText(folder.Current));
            File.Delete(folder.Current);
            Assert.Empty(Directory.EnumerateFileSystemEntries(folder.LogDirectory));

            Assert.Throws<IOException>(() => Directory.Move(folder.LogDirectory, moved));
        }

        Directory.Move(folder.LogDirectory, moved);
        Directory.Move(moved, folder.LogDirectory);
    }

    [Fact]
    public void ChangeLog_current_open_failure_is_unavailable_not_sidecar_contention_and_releases_the_sidecar()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(lockTimeout: TimeSpan.Zero);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed()));
        var before = File.ReadAllBytes(folder.Current);
        using (File.Open(folder.Current, FileMode.Open, FileAccess.Read, FileShare.Read))
            Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("batch-1")));

        Assert.Equal(before, File.ReadAllBytes(folder.Current));
        using (File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-2")));
    }

    [Fact]
    public void ChangeLog_archive_delete_failure_does_not_fall_back_to_truncating_the_current()
    {
        var line = EncodedLine(Completed());
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(clock: new FakeClock(Now), maxFileBytes: line.Length);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-0")));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-1")));
        var current = File.ReadAllBytes(folder.Current);
        var previous = File.ReadAllBytes(folder.Previous);
        using (File.Open(folder.Previous, FileMode.Open, FileAccess.Read, FileShare.Read))
            Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("batch-2")));

        Assert.Equal(current, File.ReadAllBytes(folder.Current));
        Assert.Equal(previous, File.ReadAllBytes(folder.Previous));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("batch-3")));
        Assert.Equal(new[] { "batch-1" }, BatchIds(folder.Previous));
        Assert.Equal(new[] { "batch-3" }, BatchIds(folder.Current));
    }

    [Fact]
    public async Task ChangeLog_first_create_races_between_independent_instances_preserve_every_complete_record()
    {
        const int writers = 4;
        const int recordsPerWriter = 8;
        using var folder = new ChangeLogTestFolder();
        using var start = new Barrier(writers + 1);
        var logs = Enumerable.Range(0, writers).Select(_ => folder.Writer(lockTimeout: TimeSpan.FromSeconds(5))).ToArray();
        // Dedicated threads: under the full suite the thread pool can be too busy to start pool tasks before the
        // barrier's time-out, and the test is about the writers' race, not about the pool.
        var attempts = logs.Select((log, writer) => Task.Factory.StartNew(() =>
        {
            Assert.True(start.SignalAndWait(TimeSpan.FromSeconds(10)));
            for (var index = 0; index < recordsPerWriter; index++)
                Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed($"writer-{writer}-{index}")));
        }, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default)).ToArray();
        Assert.True(start.SignalAndWait(TimeSpan.FromSeconds(10)));

        await Task.WhenAll(attempts).WaitAsync(TimeSpan.FromSeconds(15));

        var expected = Enumerable.Range(0, writers).SelectMany(writer => Enumerable.Range(0, recordsPerWriter).Select(index => $"writer-{writer}-{index}"));
        Assert.Equal(expected.Order(StringComparer.Ordinal), BatchIds(folder.Current).Order(StringComparer.Ordinal));
        Assert.False(File.Exists(folder.Previous));
        Assert.True(File.Exists(folder.Sidecar));
    }

    [Fact]
    public async Task ChangeLog_failure_callback_runs_once_after_both_sidecar_and_instance_locks_are_released()
    {
        using var folder = new ChangeLogTestFolder();
        Assert.Equal(ChangeWriteStatus.Written, folder.Writer().TryWrite(Completed("seed")));
        using var blockedCurrent = File.Open(folder.Current, FileMode.Open, FileAccess.Read, FileShare.Read);
        JsonChangeLog? log = null;
        Task<ChangeWriteStatus>? reentry = null;
        var warnings = new List<ChangeWriteStatus>();
        Exception? sidecarFailure = null;
        var reentryFinishedInsideCallback = false;
        log = folder.Writer(unavailable: status =>
        {
            warnings.Add(status);
            blockedCurrent.Dispose();
            sidecarFailure = Record.Exception(() => File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None).Dispose());
            reentry = Task.Run(() => log!.TryWrite(Completed("callback")));
            reentryFinishedInsideCallback = reentry.Wait(TimeSpan.FromSeconds(5));
        });

        Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("blocked")));

        Assert.NotNull(reentry);
        Assert.Equal(ChangeWriteStatus.Written, await reentry.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(reentryFinishedInsideCallback);
        Assert.Null(sidecarFailure);
        Assert.Equal(new[] { ChangeWriteStatus.Unavailable }, warnings);
        Assert.Equal(new[] { "seed", "callback" }, BatchIds(folder.Current));
    }

    [Fact]
    public void ChangeLog_a_throwing_failure_callback_cannot_replace_the_returned_failure_or_modify_the_file()
    {
        using var folder = new ChangeLogTestFolder();
        var log = folder.Writer(unavailable: _ => throw new InvalidOperationException("private detail from an observer"));
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed()));
        var before = File.ReadAllBytes(folder.Current);
        using (File.Open(folder.Current, FileMode.Open, FileAccess.Read, FileShare.Read))
            Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("blocked")));

        Assert.Equal(before, File.ReadAllBytes(folder.Current));
    }

    internal static ChangeEvent Completed(string batchId = "batch-0") => new(batchId, BatchKind.Tweaks, ChangeRunKind.Apply,
        ChangeEventKind.Tweak, ChangeOutcome.Succeeded, "tweak-0", new ChangeDiagnostic(ChangeMessage.Completed), TimeSpan.Zero);

    private static byte[] EncodedLine(ChangeEvent value)
    {
        using var folder = new ChangeLogTestFolder();
        Assert.Equal(ChangeWriteStatus.Written, folder.Writer(clock: new FakeClock(Now)).TryWrite(value));
        return File.ReadAllBytes(folder.Current);
    }

    private static byte[] RepeatedLines(byte[] line, int byteLength)
    {
        Assert.True(byteLength >= line.Length);
        var bytes = new byte[byteLength];
        var count = byteLength / line.Length;
        for (var index = 0; index < count; index++)
            line.CopyTo(bytes, index * line.Length);
        if (byteLength % line.Length != 0)
        {
            // Padding before the final LF keeps every seeded record valid without an oversized test record.
            bytes.AsSpan(count * line.Length - 1).Fill((byte)' ');
            bytes[^1] = (byte)'\n';
        }
        return bytes;
    }

    internal static JsonElement[] ReadRecords(string path) => File.ReadAllLines(path, Utf8).Select(line =>
    {
        using var document = JsonDocument.Parse(line);
        return document.RootElement.Clone();
    }).ToArray();

    private static string?[] BatchIds(string path) => ReadRecords(path).Select(json => json.GetProperty("batchId").GetString()).ToArray();
}

internal sealed class UnelevatedChangeLogFactAttribute : FactAttribute
{
    public UnelevatedChangeLogFactAttribute()
    {
        if (Environment.IsPrivilegedProcess)
            Skip = "Production privilege refusal requires the ordinary unelevated test process; never drops or elevates a process token.";
    }
}

internal sealed class ChangeLogTestFolder : IDisposable
{
    private readonly TempFolder _folder = new();

    public ChangeLogTestFolder()
    {
        DataDirectory = Path.Combine(Root, "data");
        LogDirectory = Path.Combine(DataDirectory, "logs");
        Current = Track(Path.Combine(LogDirectory, "changes.jsonl"));
        Previous = Track(Path.Combine(LogDirectory, "changes.jsonl.1"));
        Sidecar = Track(Path.Combine(LogDirectory, ".changes-lock"));
    }

    public string Root => _folder.Root;
    public string DataDirectory { get; }
    public string LogDirectory { get; }
    public string Current { get; }
    public string Previous { get; }
    public string Sidecar { get; }
    public string[] Leaves => [Current, Previous, Sidecar];

    public string Track(string path) => _folder.Track(Path.GetRelativePath(Root, path));

    public JsonChangeLog Writer(ChangeProcess process = ChangeProcess.App, TimeProvider? clock = null, bool secure = false,
        int maxFileBytes = 1_048_576, TimeSpan? lockTimeout = null, Action<ChangeWriteStatus>? unavailable = null) =>
        JsonChangeLog.CreateForTests(DataDirectory, process, clock, secure, maxFileBytes, lockTimeout, unavailable);

    public void Dispose() => _folder.Dispose();
}
