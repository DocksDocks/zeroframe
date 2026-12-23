using System.Buffers;
using System.Collections.Frozen;
using System.Text;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Model;
using Zeroframe.Host.Contract;

namespace Zeroframe.Host;

/// <summary>A failure the UI shows as is: <see cref="Exception.Message"/> is one sentence for the user.</summary>
/// <param name="code">notFound, invalidParams, selection, busy, sessionOpen (waits for a game session to end), needsAdmin, storage,
/// restart, notImplemented or internal.</param>
public sealed class RpcException(string code, string message) : Exception(message)
{
    public string Code { get; } = code;
}

/// <summary>Pushes an event to the page. The window marshals it to its UI thread; events of one run keep their order.</summary>
public interface IHostEvents
{
    void Publish(string json);
}

/// <summary>Optional typed lifecycle callbacks for observing requests and events without re-parsing JSON.</summary>
public sealed class RpcObserver
{
    /// <summary>Called after a request is parsed and validated, before its handler runs.</summary>
    public Action<RpcMethodInfo>? OnRequestStart { get; init; }

    /// <summary>Called when a started request finishes, with its typed result (null on void or error) and whether it succeeded.</summary>
    public Action<RpcMethodInfo, object?, bool>? OnRequestEnd { get; init; }

    /// <summary>Called when an event is published, with its event name and typed payload, before JSON serialization.</summary>
    public Action<string, object>? OnEvent { get; init; }
}

/// <summary>
/// Answers the UI's requests: {id, method, params} in, {id, result} or {id, error: {code, message}} out. Never throws:
/// a malformed request gets an error reply too. Safe to call from any thread, with requests in flight at once.
/// </summary>
public sealed class RpcDispatcher
{
    internal static readonly JsonSerializerOptions Json = new(ZeroframeJson.Options) { WriteIndented = false };

    private static readonly FrozenDictionary<string, RpcMethodInfo> MethodsByName =
        RpcContract.Methods.ToFrozenDictionary(m => m.Name, StringComparer.Ordinal);
    private static readonly FrozenDictionary<string, RpcEventInfo> EventsByName =
        RpcContract.Events.ToFrozenDictionary(e => e.Name, StringComparer.Ordinal);

    private readonly Dictionary<string, Func<JsonElement, CancellationToken, Task<object?>>> _handlers;
    private readonly RpcObserver? _observer;

    public RpcDispatcher(HostServices services, IHostEvents events, Action<string>? readTiming = null, RpcObserver? observer = null)
    {
        _observer = observer;
        var methods = new HostMethods(services, (name, payload) =>
        {
            _observer?.OnEvent?.Invoke(name, payload);
            events.Publish(Event(name, payload));
        }, readTiming);
        _handlers = methods.Handlers();
    }

    internal IReadOnlyCollection<string> MethodNames => _handlers.Keys;

    public Task<string> HandleAsync(string requestJson) => HandleAsync(requestJson, CancellationToken.None);

    public async Task<string> HandleAsync(string requestJson, CancellationToken cancellationToken)
    {
        var id = "";
        RpcMethodInfo? startedInfo = null;
        object? result = null;
        var succeeded = false;
        try
        {
            RpcMethodInfo info;
            Func<JsonElement, CancellationToken, Task<object?>> handler;
            JsonElement parameters;
            using (var request = Parse(requestJson))
            {
                var root = request.RootElement;
                if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("id", out var idElement) || idElement.ValueKind != JsonValueKind.String)
                    throw new RpcException("invalidParams", "The request has no id.");
                id = idElement.GetString()!;
                if (!root.TryGetProperty("method", out var methodElement) || methodElement.ValueKind != JsonValueKind.String)
                    throw new RpcException("invalidParams", "The request has no method.");
                var method = methodElement.GetString()!;
                if (!_handlers.TryGetValue(method, out var foundHandler))
                    throw new RpcException("notFound", $"Zeroframe has no method \"{method}\".");
                handler = foundHandler;
                parameters = root.TryGetProperty("params", out var p) ? p.Clone() : default;
                info = MethodsByName[method];
            }

            // Mutations must never be cancelled mid-flight; only read-only methods observe the cancellation token.
            var effectiveCt = info.Mutates ? CancellationToken.None : cancellationToken;
            effectiveCt.ThrowIfCancellationRequested();

            _observer?.OnRequestStart?.Invoke(info);
            startedInfo = info;
            var value = await handler(parameters, effectiveCt);
            var reply = Reply(id, writer =>
            {
                writer.WritePropertyName("result");
                if (info.Result is null)
                    writer.WriteNullValue();
                else
                    JsonSerializer.Serialize(writer, value, info.Result, Json);
            });
            result = value;
            succeeded = true;
            return reply;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            var error = ErrorOf(e);
            return Reply(id, writer =>
            {
                writer.WriteStartObject("error");
                writer.WriteString("code", error.Code);
                writer.WriteString("message", error.Message);
                writer.WriteEndObject();
            });
        }
        finally
        {
            if (startedInfo is not null)
                _observer?.OnRequestEnd?.Invoke(startedInfo, result, succeeded);
        }
    }

    /// <summary>The error a reply carries for a failure.</summary>
    internal static ChangeError ErrorOf(Exception e) => e switch
    {
        RpcException r => new(r.Code, r.Message),
        SqliteException => new("storage", $"Can't read or save Zeroframe's data: {e.Message} Try again."),
        _ => new("internal", e.Message),
    };

    /// <summary>Only the request itself is invalidParams when it isn't JSON: a stored value that isn't is the handler's to report.</summary>
    private static JsonDocument Parse(string requestJson)
    {
        try
        {
            return JsonDocument.Parse(requestJson);
        }
        catch (JsonException)
        {
            throw new RpcException("invalidParams", "The request isn't valid JSON.");
        }
    }

    /// <summary>Reads a method's params; null or absent params count as {}, so a record whose fields all have defaults works without any.</summary>
    internal static T Params<T>(JsonElement element)
    {
        try
        {
            var value = element.ValueKind is JsonValueKind.Undefined or JsonValueKind.Null
                ? JsonSerializer.Deserialize<T>("{}", Json)
                : element.Deserialize<T>(Json);
            return value ?? throw new RpcException("invalidParams", "The request has no params.");
        }
        catch (JsonException e)
        {
            throw new RpcException("invalidParams", $"The request's params don't fit: {e.Message}");
        }
    }

    internal static string Event(string name, object payload)
    {
        var info = EventsByName[name];
        return Write(writer =>
        {
            writer.WriteStartObject();
            writer.WriteString("event", name);
            writer.WritePropertyName("payload");
            JsonSerializer.Serialize(writer, payload, info.Payload, Json);
            writer.WriteEndObject();
        });
    }

    private static string Reply(string id, Action<Utf8JsonWriter> body) => Write(writer =>
    {
        writer.WriteStartObject();
        writer.WriteString("id", id);
        body(writer);
        writer.WriteEndObject();
    });

    private static string Write(Action<Utf8JsonWriter> write)
    {
        var buffer = new ArrayBufferWriter<byte>();
        using (var writer = new Utf8JsonWriter(buffer))
            write(writer);
        return Encoding.UTF8.GetString(buffer.WrittenSpan);
    }
}
