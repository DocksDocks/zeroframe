using System.Buffers.Binary;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;

namespace Zeroframe.Core.Ipc;

/// <summary>A frame or message the protocol doesn't allow; the connection is closed (after an error message, by the service).</summary>
public sealed class FrameException(string message, Exception? inner = null) : IOException(message, inner);

/// <summary>
/// One message per frame: a 4-byte little-endian length of 1 to <see cref="MaxFrame"/> bytes, then that many bytes of UTF-8
/// JSON (design §4). Every text in a message is at most <see cref="IpcProtocol.MaxText"/> characters and every list at most
/// <see cref="IpcProtocol.MaxItems"/> items, checked before the message is read, and before one is sent.
/// </summary>
public static class FrameCodec
{
    public const int MaxFrame = 64 * 1024;

    /// <summary>Writes one message as one frame.</summary>
    /// <exception cref="FrameException">The message breaks a limit; nothing was written.</exception>
    public static async ValueTask WriteAsync<T>(Stream stream, T message, JsonTypeInfo<T> type, CancellationToken cancellation = default)
    {
        var frame = Encode(message, type);
        await stream.WriteAsync(frame, cancellation).ConfigureAwait(false);
        await stream.FlushAsync(cancellation).ConfigureAwait(false);
    }

    /// <summary>Reads one frame's message; null when the other side closed the connection between two frames.</summary>
    /// <exception cref="FrameException">A bad length, a frame cut short, or a message the protocol doesn't allow.</exception>
    public static async ValueTask<T?> ReadAsync<T>(Stream stream, JsonTypeInfo<T> type, CancellationToken cancellation = default)
        where T : class
    {
        var header = new byte[4];
        var read = await stream.ReadAtLeastAsync(header, header.Length, throwOnEndOfStream: false, cancellation).ConfigureAwait(false);
        if (read == 0)
            return null;
        if (read < header.Length)
            throw new FrameException("The connection closed in the middle of a frame's length.");
        var length = BinaryPrimitives.ReadUInt32LittleEndian(header);
        if (length is 0 or > MaxFrame)
            throw new FrameException($"A frame of {length} bytes; the protocol allows 1 to {MaxFrame}.");
        var body = new byte[length];
        try
        {
            await stream.ReadExactlyAsync(body, cancellation).ConfigureAwait(false);
        }
        catch (EndOfStreamException e)
        {
            throw new FrameException("The connection closed in the middle of a frame.", e);
        }
        return Decode(body, type);
    }

    internal static byte[] Encode<T>(T message, JsonTypeInfo<T> type)
    {
        var json = JsonSerializer.SerializeToUtf8Bytes(message, type);
        if (json.Length > MaxFrame)
            throw new FrameException($"A message of {json.Length} bytes; the protocol allows {MaxFrame}.");
        CheckLimits(json);
        var frame = new byte[4 + json.Length];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)json.Length);
        json.CopyTo(frame, 4);
        return frame;
    }

    internal static T Decode<T>(ReadOnlySpan<byte> json, JsonTypeInfo<T> type) where T : class
    {
        CheckLimits(json);
        try
        {
            return JsonSerializer.Deserialize(json, type) ?? throw new FrameException("A frame holds null, not a message.");
        }
        catch (Exception e) when (e is JsonException or NotSupportedException)
        {
            // An unknown "type", an unknown member, a missing value or a wrong kind of value.
            throw new FrameException("A message the protocol doesn't allow: " + e.Message, e);
        }
    }

    /// <summary>Every text is short and every list is small, whatever member holds it; and the JSON is well formed UTF-8.</summary>
    private static void CheckLimits(ReadOnlySpan<byte> json)
    {
        // JsonDocument takes invalid UTF-8 inside a string or a name, and reading it as text then throws
        // InvalidOperationException, not a JsonException: checked up front, so a bad frame is always a FrameException.
        // https://learn.microsoft.com/en-us/dotnet/api/system.text.unicode.utf8.isvalid
        if (!System.Text.Unicode.Utf8.IsValid(json))
            throw new FrameException("A frame that isn't UTF-8.");
        JsonDocument document;
        try
        {
            document = JsonDocument.Parse(json.ToArray(), new JsonDocumentOptions { MaxDepth = IpcJson.MaxDepth });
        }
        catch (JsonException e)
        {
            throw new FrameException("A frame that isn't JSON: " + e.Message, e);
        }
        using (document)
            Check(document.RootElement);
    }

    private static void Check(JsonElement element)
    {
        switch (element.ValueKind)
        {
            case JsonValueKind.String:
                Text(element.GetString()!);
                break;
            case JsonValueKind.Array:
                if (element.GetArrayLength() > IpcProtocol.MaxItems)
                    throw new FrameException($"A list of {element.GetArrayLength()} items; the protocol allows {IpcProtocol.MaxItems}.");
                foreach (var item in element.EnumerateArray())
                    Check(item);
                break;
            case JsonValueKind.Object:
                foreach (var property in element.EnumerateObject())
                {
                    Text(property.Name);
                    Check(property.Value);
                }
                break;
        }
    }

    private static void Text(string text)
    {
        if (text.Length > IpcProtocol.MaxText)
            throw new FrameException($"A text of {text.Length} characters; the protocol allows {IpcProtocol.MaxText}.");
    }
}
