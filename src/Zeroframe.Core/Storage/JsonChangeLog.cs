using System.Buffers;
using System.Diagnostics;
using System.Text.Json;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Engine;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Storage;

/// <summary>
/// Private, best-effort diagnostics shared by the CLI and App. A stable exclusive sidecar serializes append and rotation;
/// the journal remains the undo truth. An incomplete tail is refused, not repaired. Normal flush is not power-fail atomic.
/// </summary>
public sealed class JsonChangeLog : IChangeLog
{
    private const int MaximumFileBytes = 1024 * 1024;
    private const int MaximumRecordBytes = 4 * 1024;
    private const int SchemaVersion = 1;
    private static readonly TimeSpan DefaultLockTimeout = TimeSpan.FromMilliseconds(250);
    private static readonly TimeSpan ContentionRetryDelay = TimeSpan.FromMilliseconds(5);
    private static readonly JsonEncodedText[] ProcessNames = Encode(["cli", "app", "service"]);
    private static readonly JsonEncodedText[] BatchNames = Encode(["tweaks", "session", "probe"]);
    private static readonly JsonEncodedText[] RunNames = Encode(["setup", "apply", "revert", "scanFix", "sessionStart", "sessionEnd", "probe", "driftRestore"]);
    private static readonly JsonEncodedText[] EventNames = Encode(
    [
        "apply", "tweak", "revert", "restorePoint", "engineException", "sessionStarted", "sessionEnded",
        "sessionRecovered", "sessionInterrupted", "drift",
    ]);
    private static readonly JsonEncodedText[] StatusNames = Encode(["succeeded", "skipped", "failed", "partial", "aborted", "kept", "cancelled", "adopted", "interrupted"]);
    private static readonly JsonEncodedText[] Messages = Encode(
    [
        "The change completed.",
        "The tweak failed.",
        "The tweak was skipped.",
        "The tweak completed, but some new-account changes were not made; see History for details.",
        "The restore point was created.",
        "The restore point could not be created.",
        "A restore point was not requested.",
        "The apply stopped because the required restore point could not be created.",
        "Some tweaks failed.",
        "Some changes still need undo; see History for details.",
        "Changes were intentionally kept; see History for details.",
        "Undo completed; some changes were intentionally kept. See History for details.",
        "The change could not be recorded; state may be partial.",
        "The game session started.",
        "The game session was adopted without reapplying changes.",
        "The game session closed.",
        "The game session closed; some session changes still need undo. See History.",
        "The game session closed; changes were intentionally kept. See History.",
        "The game session closed; undo completed with some changes intentionally kept. See History.",
        "The game session was interrupted; any remaining changes will be checked at the next start.",
        "The pause-test undo could not be completed.",
        "The recorded change was reapplied.",
        "The recorded change could not be reapplied; see History.",
        "The current setting was intentionally kept.",
        "The recorded change was not reapplied.",
    ]);
    private readonly Lock _sync = new();
    private LogPaths? _paths;
    private readonly ChangeProcess _process;
    private readonly TimeProvider _clock;
    private readonly bool _secure;
    private readonly bool _production;
    private readonly int _maxFileBytes;
    private readonly TimeSpan _lockTimeout;
    private readonly Action<ChangeWriteStatus>? _unavailable;
    private RecordBuffer? _buffer;
    private Utf8JsonWriter? _json;

    private JsonChangeLog(string? dataDirectory, ChangeProcess process, TimeProvider? clock, bool secure, bool production,
        int maxFileBytes, TimeSpan lockTimeout, Action<ChangeWriteStatus>? unavailable)
    {
        if (maxFileBytes <= 0)
            throw new ArgumentOutOfRangeException(nameof(maxFileBytes));
        if (lockTimeout < TimeSpan.Zero)
            throw new ArgumentOutOfRangeException(nameof(lockTimeout));
        _paths = dataDirectory is null ? null : new LogPaths(dataDirectory);
        _process = process;
        _clock = clock ?? TimeProvider.System;
        _secure = secure;
        _production = production;
        _maxFileBytes = maxFileBytes;
        _lockTimeout = lockTimeout;
        _unavailable = unavailable;
    }

    /// <summary>Construction performs no file I/O. Unelevated writes never use a per-user fallback.</summary>
    public static JsonChangeLog Create(ChangeProcess process, TimeProvider? clock = null, Action<ChangeWriteStatus>? unavailable = null) =>
        new(null, process, clock, secure: true, production: true,
            MaximumFileBytes, DefaultLockTimeout, unavailable);

    /// <summary>Only test assemblies can select an isolated root or omit ACL enforcement; identity and exclusion remain mandatory.</summary>
    internal static JsonChangeLog CreateForTests(string dataDirectory, ChangeProcess process, TimeProvider? clock = null,
        bool secure = false, int maxFileBytes = MaximumFileBytes, TimeSpan? lockTimeout = null, Action<ChangeWriteStatus>? unavailable = null) =>
        new(dataDirectory, process, clock, secure, production: false, maxFileBytes, lockTimeout ?? DefaultLockTimeout, unavailable);

    public ChangeWriteStatus TryWrite(in ChangeEvent value) => TryWrite(value, out _);

    /// <summary>
    /// <see cref="TryWrite(in ChangeEvent)"/>, with the exception that stopped the write, if one did: tests tell another
    /// program's handle on a log file from a fault by it.
    /// </summary>
    internal ChangeWriteStatus TryWrite(in ChangeEvent value, out Exception? failure)
    {
        var status = ChangeWriteStatus.Unavailable;
        failure = null;
        try
        {
            // This is the actual process privilege, independent of a caller's injected platform or evaluation flags.
            if (!_production || Environment.IsPrivilegedProcess)
            {
                lock (_sync)
                    status = Serialize(value) ? WriteSerialized() : ChangeWriteStatus.Unavailable;
            }
        }
        catch (SecureFile.UnsafePathException exception)
        {
            status = ChangeWriteStatus.UnsafePath;
            failure = exception;
        }
        catch (Exception exception) when (Ordinary(exception))
        {
            status = ChangeWriteStatus.Unavailable;
            failure = exception;
        }
        if (status != ChangeWriteStatus.Written && _unavailable is not null)
        {
            // Notifications may reenter this writer, another writer or the host. No storage or local lock is held here.
            try
            {
                _unavailable(status);
            }
            catch (Exception exception) when (Ordinary(exception))
            {
                // Diagnostics must not replace a mutation's original result or exception.
            }
        }
        return status;
    }

    private bool Serialize(in ChangeEvent value)
    {
        if (!Defined((int)_process, ProcessNames.Length)
            || (value.BatchKind is { } batchKind && !Defined((int)batchKind, BatchNames.Length))
            || !Defined((int)value.RunKind, RunNames.Length)
            || !Defined((int)value.Event, EventNames.Length)
            || !Defined((int)value.Status, StatusNames.Length)
            || !Defined((int)value.Diagnostic.Message, Messages.Length)
            || value.Duration is { Ticks: < 0 })
            return false;
        _buffer ??= new RecordBuffer();
        _json ??= new Utf8JsonWriter(_buffer);
        _buffer.Reset();
        _json.Reset(_buffer);
        _json.WriteStartObject();
        _json.WriteNumber(Fields.SchemaVersion, SchemaVersion);
        _json.WriteString(Fields.Time, _clock.GetUtcNow().UtcDateTime);
        _json.WriteString(Fields.Process, ProcessNames[(int)_process]);
        _json.WriteString(Fields.BatchId, value.BatchId);
        if (value.BatchKind is { } kind)
            _json.WriteString(Fields.BatchKind, BatchNames[(int)kind]);
        else
            _json.WriteNull(Fields.BatchKind);
        _json.WriteString(Fields.RunKind, RunNames[(int)value.RunKind]);
        _json.WriteString(Fields.Event, EventNames[(int)value.Event]);
        _json.WriteString(Fields.Status, StatusNames[(int)value.Status]);
        _json.WriteString(Fields.TweakId, value.TweakId);
        _json.WriteString(Fields.Message, Messages[(int)value.Diagnostic.Message]);
        if (value.Diagnostic.ErrorCode is { } code)
            _json.WriteNumber(Fields.ErrorCode, code);
        else
            _json.WriteNull(Fields.ErrorCode);
        if (value.Duration is { } duration)
            _json.WriteNumber(Fields.DurationMs, duration.TotalMilliseconds);
        else
            _json.WriteNull(Fields.DurationMs);
        _json.WriteString(Fields.RunId, value.RunId);
        _json.WriteEndObject();
        _json.Flush();
        _buffer.EndLine();
        return _buffer.Written.Length <= _maxFileBytes;
    }

    private ChangeWriteStatus WriteSerialized()
    {
        // Pin the existing parent before any create or move-aside: an ancestor alias must never redirect a write.
        var paths = _paths ??= new LogPaths(SecureDirectory.DefaultDataDirectory);
        using var parent = SecureFile.PinDirectory(paths.ParentDirectory, SecureFile.DirectoryTrust.PathOnly);
        using var data = PinOwnedDirectory(paths.DataDirectory, privateLogs: false);
        using var logs = PinOwnedDirectory(paths.LogDirectory, privateLogs: true);
        using var sidecar = AcquireSidecar(paths.Sidecar);
        if (sidecar is null)
            return ChangeWriteStatus.TimedOut;
        FileStream? previous = null;
        FileStream? current = null;
        try
        {
            previous = SecureFile.OpenExisting(paths.Previous, _secure);
            current = SecureFile.OpenExisting(paths.Current, _secure);
            RequireComplete(previous);
            RequireComplete(current);
            current ??= SecureFile.CreateNew(paths.Current, _secure, out _);
            var line = _buffer!.Written;
            if (current.Length > _maxFileBytes - line.Length)
            {
                if (previous is not null)
                {
                    SecureFile.Delete(previous.SafeFileHandle);
                    previous.Dispose();
                    previous = null;
                }
                SecureFile.Rename(current.SafeFileHandle, paths.Previous);
                current.Dispose();
                current = null;
                current = SecureFile.CreateNew(paths.Current, _secure, out _);
            }
            current.Position = current.Length;
            current.Write(line);
            current.Flush();
            return ChangeWriteStatus.Written;
        }
        finally
        {
            try
            {
                current?.Dispose();
            }
            finally
            {
                previous?.Dispose();
            }
        }
    }

    private SafeFileHandle PinOwnedDirectory(string path, bool privateLogs)
    {
        var trust = !_secure ? SecureFile.DirectoryTrust.PathOnly
            : privateLogs ? SecureFile.DirectoryTrust.Private : SecureFile.DirectoryTrust.Data;
        try
        {
            return SecureFile.PinDirectory(path, trust);
        }
        catch (SecureFile.UnsafePathException) when (_secure)
        {
            // Existing unsafe owned directories follow SecureDirectory's move-aside policy, never relocking in place.
        }
        catch (IOException exception) when ((exception.HResult & 0xffff) is ErrorFileNotFound or ErrorPathNotFound
            || (_secure && (exception.HResult & 0xffff) == ErrorAccessDenied))
        {
        }
        if (!_secure)
            Directory.CreateDirectory(path);
        else if (privateLogs)
            SecureDirectory.Ensure(path, SecureDirectory.PackageSecurity(), SecureFile.IsProtected, elevated: true);
        else
            SecureDirectory.Ensure(path);
        return SecureFile.PinDirectory(path, trust);
    }

    private FileStream? AcquireSidecar(string path)
    {
        var started = Stopwatch.GetTimestamp();
        while (true)
        {
            var sidecar = SecureFile.TryAcquire(path, _secure);
            if (sidecar is not null)
                return sidecar;
            var remaining = _lockTimeout - Stopwatch.GetElapsedTime(started);
            if (remaining <= TimeSpan.Zero)
                return null;
            Thread.Sleep(remaining < ContentionRetryDelay ? remaining : ContentionRetryDelay);
        }
    }

    private void RequireComplete(FileStream? file)
    {
        if (file is null)
            return;
        var length = file.Length;
        if (length > _maxFileBytes)
            throw new IOException("An existing diagnostic generation exceeds its byte limit.");
        if (length != 0)
        {
            file.Position = length - 1;
            if (file.ReadByte() != '\n')
                throw new IOException("A diagnostic generation has an incomplete final line.");
        }
    }

    private static JsonEncodedText[] Encode(ReadOnlySpan<string> values)
    {
        var encoded = new JsonEncodedText[values.Length];
        for (var index = 0; index < values.Length; index++)
            encoded[index] = JsonEncodedText.Encode(values[index]);
        return encoded;
    }

    private static bool Defined(int value, int count) => (uint)value < (uint)count;

    private static bool Ordinary(Exception exception) => exception is not OutOfMemoryException and not StackOverflowException and not AccessViolationException;

    private sealed class LogPaths
    {
        internal LogPaths(string dataDirectory)
        {
            DataDirectory = Path.TrimEndingDirectorySeparator(Path.GetFullPath(dataDirectory));
            ParentDirectory = Path.GetDirectoryName(DataDirectory)
                ?? throw new ArgumentException("The data directory must have a parent.", nameof(dataDirectory));
            LogDirectory = Path.Combine(DataDirectory, "logs");
            Current = Path.Combine(LogDirectory, "changes.jsonl");
            Previous = Current + ".1";
            Sidecar = Path.Combine(LogDirectory, ".changes-lock");
        }

        internal string DataDirectory { get; }
        internal string ParentDirectory { get; }
        internal string LogDirectory { get; }
        internal string Current { get; }
        internal string Previous { get; }
        internal string Sidecar { get; }
    }

    /// <summary>One reusable, strictly bounded UTF-8 record including its LF. Overflow never reaches the filesystem.</summary>
    private sealed class RecordBuffer : IBufferWriter<byte>
    {
        private readonly byte[] _bytes = new byte[MaximumRecordBytes];
        private int _length;
        internal ReadOnlySpan<byte> Written => _bytes.AsSpan(0, _length);
        internal void Reset() => _length = 0;
        internal void EndLine()
        {
            Require(1);
            _bytes[_length++] = (byte)'\n';
        }
        public void Advance(int count)
        {
            if (count < 0)
                throw new ArgumentOutOfRangeException(nameof(count));
            Require(count);
            _length += count;
        }
        public Memory<byte> GetMemory(int sizeHint = 0)
        {
            Require(Math.Max(sizeHint, 1));
            return _bytes.AsMemory(_length);
        }
        public Span<byte> GetSpan(int sizeHint = 0)
        {
            Require(Math.Max(sizeHint, 1));
            return _bytes.AsSpan(_length);
        }
        private void Require(int count)
        {
            if (count > _bytes.Length - _length)
                throw new InvalidOperationException("The encoded diagnostic record exceeds its byte limit.");
        }
    }

    private static class Fields
    {
        internal static readonly JsonEncodedText SchemaVersion = JsonEncodedText.Encode("schemaVersion");
        internal static readonly JsonEncodedText Time = JsonEncodedText.Encode("time");
        internal static readonly JsonEncodedText Process = JsonEncodedText.Encode("process");
        internal static readonly JsonEncodedText BatchId = JsonEncodedText.Encode("batchId");
        internal static readonly JsonEncodedText BatchKind = JsonEncodedText.Encode("batchKind");
        internal static readonly JsonEncodedText RunKind = JsonEncodedText.Encode("runKind");
        internal static readonly JsonEncodedText Event = JsonEncodedText.Encode("event");
        internal static readonly JsonEncodedText Status = JsonEncodedText.Encode("status");
        internal static readonly JsonEncodedText TweakId = JsonEncodedText.Encode("tweakId");
        internal static readonly JsonEncodedText Message = JsonEncodedText.Encode("message");
        internal static readonly JsonEncodedText ErrorCode = JsonEncodedText.Encode("errorCode");
        internal static readonly JsonEncodedText DurationMs = JsonEncodedText.Encode("durationMs");
        internal static readonly JsonEncodedText RunId = JsonEncodedText.Encode("runId");
    }
}
