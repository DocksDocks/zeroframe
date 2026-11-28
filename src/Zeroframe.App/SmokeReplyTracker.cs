#if DEBUG
using System.Text;
using System.Text.Json;

namespace Zeroframe.App;

/// <summary>
/// Smoke-only barrier: a host answer remains pending until the page has processed its reply. The report also lists the
/// titles of the guarded rows in the apps.list replies the page acknowledged: what the host sent and the page decoded,
/// not what the screen drew.
/// </summary>
internal sealed class SmokeReplyTracker(TimeProvider? time = null)
{
    private const string AppsList = "apps.list";

    private readonly HashSet<string> _unprocessed = new(StringComparer.Ordinal);
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Dictionary<string, RequestTiming> _requests = new(StringComparer.Ordinal);
    /// <summary>The guarded rows' titles of each apps.list reply the page hasn't acknowledged yet, by reply id.</summary>
    private readonly Dictionary<string, string[]> _guarded = new(StringComparer.Ordinal);
    /// <summary>The guarded rows' titles of every apps.list reply the page acknowledged.</summary>
    private readonly SortedSet<string> _protected = new(StringComparer.Ordinal);
    private TaskCompletionSource? _drained;

    public int Unanswered { get; private set; }
    public int Unprocessed => _unprocessed.Count;
    public Task Drained => _drained?.Task ?? Task.CompletedTask;

    public void RequestStarted(JsonElement request)
    {
        if (Unanswered == 0 && Unprocessed == 0)
            _drained = new(TaskCreationOptions.RunContinuationsAsynchronously);
        Unanswered++;
        if (Id(request) is { Length: > 0 } id)
            _requests.TryAdd(id, new(id, Method(request), _time.GetUtcNow()));
    }

    public bool Answered(JsonElement request, JsonElement reply)
    {
        Unanswered--;
        if (Id(request) is { } requestId && _requests.TryGetValue(requestId, out var timing))
            timing.AnsweredAt = _time.GetUtcNow();
        var id = Id(reply);
        var tracked = id is { Length: > 0 } && _unprocessed.Add(id);
        if (tracked && Method(request) == AppsList && GuardedTitles(reply) is { } titles)
            _guarded[id!] = titles;
        CompleteIfDrained();
        return tracked;
    }

    public bool Acknowledge(JsonElement acknowledgement)
    {
        if (Id(acknowledgement) is not { Length: > 0 } id || !_unprocessed.Remove(id))
            return false;
        if (_requests.TryGetValue(id, out var timing))
            timing.Processed = true;
        if (_guarded.Remove(id, out var titles))
            _protected.UnionWith(titles);
        CompleteIfDrained();
        return true;
    }

    public void AppendReport(StringBuilder report)
    {
        report.AppendLine($"Requests (host duration excludes page processing): {(_requests.Count == 0 ? "none" : "")}");
        var now = _time.GetUtcNow();
        foreach (var request in _requests.Values)
        {
            var elapsed = (request.AnsweredAt ?? now) - request.Started;
            var status = request.AnsweredAt is null ? "waiting for host" : request.Processed ? "processed" : "waiting for page";
            report.AppendLine($"  id={request.Id} method={request.Method} host={elapsed.TotalMilliseconds:F0}ms status={status}");
        }
        report.AppendLine($"Protected apps: {(_protected.Count == 0 ? "none" : string.Join(", ", _protected))}");
    }

    private void CompleteIfDrained()
    {
        if (Unanswered == 0 && Unprocessed == 0)
            _drained?.TrySetResult();
    }

    private static string? Id(JsonElement message) =>
        message.ValueKind == JsonValueKind.Object && message.TryGetProperty("id", out var id) && id.ValueKind == JsonValueKind.String
            ? id.GetString()
            : null;

    private static string Method(JsonElement request) =>
        request.ValueKind == JsonValueKind.Object && request.TryGetProperty("method", out var value) && value.ValueKind == JsonValueKind.String
            ? value.GetString() ?? "(no method)"
            : "(no method)";

    /// <summary>The titles of a successful apps.list reply's guarded rows; null for an error reply.</summary>
    private static string[]? GuardedTitles(JsonElement reply) =>
        reply.TryGetProperty("result", out var rows) && rows.ValueKind == JsonValueKind.Array
            ? [.. rows.EnumerateArray()
                .Where(row => row.ValueKind == JsonValueKind.Object && row.TryGetProperty("guarded", out var guarded) && guarded.ValueKind == JsonValueKind.True)
                .Select(row => row.TryGetProperty("title", out var title) && title.ValueKind == JsonValueKind.String ? title.GetString() : null)
                .OfType<string>()]
            : null;

    private sealed class RequestTiming(string id, string method, DateTimeOffset started)
    {
        public string Id { get; } = id;
        public string Method { get; } = method;
        public DateTimeOffset Started { get; } = started;
        public DateTimeOffset? AnsweredAt { get; set; }
        public bool Processed { get; set; }
    }
}
#endif
