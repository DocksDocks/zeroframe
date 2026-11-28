using System.Text.Json;
using Zeroframe.Host.Contract;

namespace Zeroframe.App;

/// <summary>
/// The changes under way, so the window isn't closed in the middle of one: change requests the dispatcher hasn't
/// answered yet, and apply runs from their ApplyStarted reply to their apply.finished event. UI thread only.
/// </summary>
internal sealed class ChangeWatch
{
    /// <summary>The methods that change the PC; the apply methods go on in the background after they reply.</summary>
    private static readonly HashSet<string> ChangeMethods =
        new(["plan.apply", "setup.apply", "scan.fix", "history.revert", "history.revertAll"], StringComparer.Ordinal);

    private readonly HashSet<string> _runs = new(StringComparer.Ordinal);
    /// <summary>Runs whose apply.finished arrived before their reply: both reach the UI thread in no set order.</summary>
    private readonly HashSet<string> _finished = new(StringComparer.Ordinal);
    private int _requests;

    public bool Busy => _requests > 0 || _runs.Count > 0;

    /// <summary>True for a change request; its reply then goes to <see cref="Answered"/>.</summary>
    public bool Started(string requestJson)
    {
        using var request = JsonDocument.Parse(requestJson);
        var root = request.RootElement;
        if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("method", out var method)
            || method.ValueKind != JsonValueKind.String || method.GetString() is not { } name || !ChangeMethods.Contains(name))
            return false;
        _requests++;
        return true;
    }

    public void Answered(string replyJson)
    {
        _requests--;
        using var reply = JsonDocument.Parse(replyJson);
        if (BatchId(reply.RootElement, "result") is { } batchId && !_finished.Remove(batchId))
            _runs.Add(batchId);
    }

    /// <summary>Notes an event the dispatcher published; apply.finished ends its run.</summary>
    public void Published(string eventJson)
    {
        using var message = JsonDocument.Parse(eventJson);
        var root = message.RootElement;
        if (root.GetProperty("event").GetString() == RpcContract.ApplyFinishedEvent
            && BatchId(root, "payload") is { } batchId && !_runs.Remove(batchId))
            _finished.Add(batchId);
    }

    /// <summary>The batchId in a reply's result or an event's payload; null when there is none.</summary>
    private static string? BatchId(JsonElement message, string property) =>
        message.TryGetProperty(property, out var body) && body.ValueKind == JsonValueKind.Object
        && body.TryGetProperty("batchId", out var batchId) && batchId.ValueKind == JsonValueKind.String
            ? batchId.GetString()
            : null;
}
