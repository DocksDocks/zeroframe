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

/// <summary>
/// Answers the UI's requests: {id, method, params} in, {id, result} or {id, error: {code, message}} out. Never throws:
/// a malformed request gets an error reply too. Safe to call from any thread, with requests in flight at once.
/// </summary>
public sealed class RpcDispatcher
{
    internal static readonly JsonSerializerOptions Json = new(ZeroframeJson.Options) { WriteIndented = false };

    private readonly Dictionary<string, Func<JsonElement, Task<object?>>> _handlers;

    public RpcDispatcher(HostServices services, IHostEvents events, Action<string>? readTiming = null)
    {
        var methods = new HostMethods(services, (name, payload) => events.Publish(Event(name, payload)), readTiming);
        _handlers = methods.Handlers();
    }

    internal IReadOnlyCollection<string> MethodNames => _handlers.Keys;

    public async Task<string> HandleAsync(string requestJson)
    {
        var id = "";
        try
        {
            using var request = Parse(requestJson);
            var root = request.RootElement;
            if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("id", out var idElement) || idElement.ValueKind != JsonValueKind.String)
                throw new RpcException("invalidParams", "The request has no id.");
            id = idElement.GetString()!;
            if (!root.TryGetProperty("method", out var methodElement) || methodElement.ValueKind != JsonValueKind.String)
                throw new RpcException("invalidParams", "The request has no method.");
            var method = methodElement.GetString()!;
            if (!_handlers.TryGetValue(method, out var handler))
                throw new RpcException("notFound", $"Zeroframe has no method \"{method}\".");
            var parameters = root.TryGetProperty("params", out var p) ? p.Clone() : default;
            var info = RpcContract.Methods.First(x => x.Name == method);
            var result = await handler(parameters);
            return Reply(id, writer =>
            {
                writer.WritePropertyName("result");
                if (info.Result is null)
                    writer.WriteNullValue();
                else
                    JsonSerializer.Serialize(writer, result, info.Result, Json);
            });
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
        var info = RpcContract.Events.First(e => e.Name == name);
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
        using var stream = new MemoryStream();
        using (var writer = new Utf8JsonWriter(stream))
            write(writer);
        return Encoding.UTF8.GetString(stream.ToArray());
    }
}
