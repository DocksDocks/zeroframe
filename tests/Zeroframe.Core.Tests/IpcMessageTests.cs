using System.Buffers.Binary;
using System.Text;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Ipc;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Tests;

public sealed class IpcMessageTests
{
    private static readonly DateTimeOffset At = new(2026, 10, 30, 18, 0, 0, TimeSpan.Zero);

    public static TheoryData<ClientMessage> ClientMessages() =>
    [
        new ClientMessage.Hello(IpcProtocol.Version, ClientKind.Tray, "0.4.0"),
        new ClientMessage.GetStatus(),
        new ClientMessage.TrayStepReport("20261030-180000-ab12", "monitor", TrayOutcome.LeftAsIs, "You changed the layout."),
        new ClientMessage.TrayStepReport("20261030-180000-ab12", "monitor", TrayOutcome.Applied),
        new ClientMessage.Bye(),
    ];

    public static TheoryData<ServiceMessage> ServiceMessages() =>
    [
        new ServiceMessage.Welcome(IpcProtocol.Version, "0.4.0", ConsoleTray: true),
        new ServiceMessage.Status(
            new SessionInfo("20261030-180000-ab12", At, SessionPhase.Active, ["VALORANT-Win64-Shipping.exe"],
                [new StepInfo("tailscale", SessionStepState.Active), new StepInfo("update-pause", SessionStepState.Skipped, "Off until a test passes.")]),
            new DriftInfo(At.AddHours(-6), At, 2, 1), new UpdatePauseInfo(false, UpdatePauseTestResult.Inconclusive)),
        new ServiceMessage.Status(null, new DriftInfo(null, null, 0, 0), new UpdatePauseInfo(false, null)),
        new ServiceMessage.SessionStarted("20261030-180000-ab12", [new TrayActionInfo("monitor", "DELA103")]),
        new ServiceMessage.SessionChanged("20261030-180000-ab12", new StepInfo("parsec-display", SessionStepState.Failed, "Access denied")),
        new ServiceMessage.SessionEnding("20261030-180000-ab12"),
        new ServiceMessage.SessionEnded("20261030-180000-ab12", SessionEndReason.GameExited),
        new ServiceMessage.PolicyChanged(),
        new ServiceMessage.DriftFound(At, [new DriftItem("telemetry.diagnostic-data", DriftAction.Reapplied)],
            [new DriftItem("apps.copilot", DriftAction.Reported, "Zeroframe only shows this change.")]),
        new ServiceMessage.ServiceStopping(StopReason.Upgrade),
        new ServiceMessage.Error(IpcProtocol.Errors.Protocol, "Restart the tray."),
    ];

    private static T RoundTrip<T>(T message, JsonTypeInfo<T> type) where T : class
    {
        using var stream = new MemoryStream();
        FrameCodec.WriteAsync(stream, message, type).AsTask().GetAwaiter().GetResult();
        stream.Position = 0;
        var read = FrameCodec.ReadAsync(stream, type).AsTask().GetAwaiter().GetResult();
        Assert.Null(FrameCodec.ReadAsync(stream, type).AsTask().GetAwaiter().GetResult());
        return read!;
    }

    [Theory]
    [MemberData(nameof(ClientMessages))]
    public void Every_client_message_round_trips(ClientMessage message)
    {
        var read = RoundTrip(message, IpcJson.Default.ClientMessage);

        Assert.Equal(Json(message, IpcJson.Default.ClientMessage), Json(read, IpcJson.Default.ClientMessage));
        Assert.Equal(message.GetType(), read.GetType());
    }

    [Theory]
    [MemberData(nameof(ServiceMessages))]
    public void Every_service_message_round_trips(ServiceMessage message)
    {
        var read = RoundTrip(message, IpcJson.Default.ServiceMessage);

        Assert.Equal(Json(message, IpcJson.Default.ServiceMessage), Json(read, IpcJson.Default.ServiceMessage));
        Assert.Equal(message.GetType(), read.GetType());
    }

    [Fact]
    public void Every_message_kind_is_tested()
    {
        static IEnumerable<Type> Kinds<T>() => typeof(T).GetCustomAttributes(typeof(JsonDerivedTypeAttribute), false)
            .Cast<JsonDerivedTypeAttribute>().Select(a => a.DerivedType);

        Assert.Equal(Kinds<ClientMessage>().ToHashSet(), ClientMessages().Cast<object[]>().Select(m => m[0].GetType()).ToHashSet());
        Assert.Equal(Kinds<ServiceMessage>().ToHashSet(), ServiceMessages().Cast<object[]>().Select(m => m[0].GetType()).ToHashSet());
    }

    [Fact]
    public void The_wire_names_types_members_and_enums_in_camel_case()
    {
        Assert.Equal("""{"type":"trayStepReport","sessionId":"s","actionId":"monitor","outcome":"leftAsIs","detail":null}""",
            Json<ClientMessage>(new ClientMessage.TrayStepReport("s", "monitor", TrayOutcome.LeftAsIs), IpcJson.Default.ClientMessage));
        Assert.Equal("""{"type":"serviceStopping","reason":"uninstall"}""",
            Json<ServiceMessage>(new ServiceMessage.ServiceStopping(StopReason.Uninstall), IpcJson.Default.ServiceMessage));
    }

    [Theory]
    [InlineData("""{"type":"applyTweaks","ids":["telemetry.diagnostic-data"]}""")]
    [InlineData("""{"type":"getStatus","path":"C:\\Windows"}""")]
    [InlineData("""{"protocol":1,"client":"tray","version":"1","type":"hello"}""")]
    [InlineData("""{"type":"hello","protocol":1,"client":"tray"}""")]
    [InlineData("""{"type":"hello","protocol":1,"client":0,"version":"1"}""")]
    [InlineData("""{"type":"hello","protocol":"1","client":"tray","version":"1"}""")]
    [InlineData("""{"type":"hello","protocol":1,"client":"service","version":"1"}""")]
    [InlineData("""{"type":"hello","protocol":1,"client":"tray","version":null}""")]
    [InlineData("""{"protocol":1}""")]
    [InlineData("""null""")]
    [InlineData("""[]""")]
    [InlineData("""{"type":"bye""")]
    public void A_message_the_protocol_doesnt_allow_is_refused(string json)
    {
        Assert.Throws<FrameException>(() => FrameCodec.Decode(Encoding.UTF8.GetBytes(json), IpcJson.Default.ClientMessage));
    }

    [Theory]
    [InlineData("""{"type":"bye","x":"#"}""")]
    [InlineData("""{"type":"bye","#":1}""")]
    public void Invalid_utf8_in_a_text_or_a_name_is_refused(string json)
    {
        // JsonDocument takes these bytes; only turning them into a string finds them, as InvalidOperationException.
        var bytes = Encoding.UTF8.GetBytes(json);
        var at = Array.IndexOf(bytes, (byte)'#');
        byte[] body = [.. bytes[..at], 0xFF, 0xFE, .. bytes[(at + 1)..]];

        Assert.Throws<FrameException>(() => FrameCodec.Decode(body, IpcJson.Default.ClientMessage));
    }

    [Fact]
    public void An_over_long_text_or_list_is_refused_both_ways()
    {
        var detail = new string('x', IpcProtocol.MaxText + 1);
        var report = $$"""{"type":"trayStepReport","sessionId":"s","actionId":"monitor","outcome":"failed","detail":"{{detail}}"}""";
        Assert.Throws<FrameException>(() => FrameCodec.Decode(Encoding.UTF8.GetBytes(report), IpcJson.Default.ClientMessage));

        var items = Enumerable.Repeat(new DriftItem("t", DriftAction.Reported), IpcProtocol.MaxItems + 1).ToList();
        Assert.Throws<FrameException>(() => FrameCodec.Encode<ServiceMessage>(new ServiceMessage.DriftFound(At, [], items), IpcJson.Default.ServiceMessage));
        Assert.Throws<FrameException>(() => FrameCodec.Encode<ClientMessage>(new ClientMessage.TrayStepReport("s", "monitor", TrayOutcome.Failed, detail),
            IpcJson.Default.ClientMessage));

        // At the limits it passes.
        FrameCodec.Encode<ServiceMessage>(new ServiceMessage.DriftFound(At, [], [.. items.Skip(1)]), IpcJson.Default.ServiceMessage);
    }

    [Fact]
    public void A_nested_too_deep_message_is_refused()
    {
        var json = """{"type":"getStatus","a":""" + string.Concat(Enumerable.Repeat("[", 20)) + string.Concat(Enumerable.Repeat("]", 20)) + "}";
        Assert.Throws<FrameException>(() => FrameCodec.Decode(Encoding.UTF8.GetBytes(json), IpcJson.Default.ClientMessage));
    }

    [Theory]
    [InlineData(0u)]
    [InlineData(FrameCodec.MaxFrame + 1u)]
    [InlineData(uint.MaxValue)]
    public async Task A_frame_length_out_of_range_is_refused(uint length)
    {
        using var stream = new MemoryStream(Frame(length, []));

        await Assert.ThrowsAsync<FrameException>(() => FrameCodec.ReadAsync(stream, IpcJson.Default.ClientMessage).AsTask());
    }

    [Fact]
    public async Task A_frame_cut_short_is_refused()
    {
        var body = Encoding.UTF8.GetBytes("""{"type":"bye"}""");
        using var cut = new MemoryStream(Frame((uint)body.Length, body[..^1]));
        using var header = new MemoryStream([1, 0]);

        await Assert.ThrowsAsync<FrameException>(() => FrameCodec.ReadAsync(cut, IpcJson.Default.ClientMessage).AsTask());
        await Assert.ThrowsAsync<FrameException>(() => FrameCodec.ReadAsync(header, IpcJson.Default.ClientMessage).AsTask());
    }

    [Fact]
    public async Task A_frame_of_the_largest_length_is_read()
    {
        var json = """{"type":"bye"}""";
        var body = Encoding.UTF8.GetBytes(json + new string(' ', FrameCodec.MaxFrame - json.Length));
        using var stream = new MemoryStream(Frame((uint)body.Length, body));

        Assert.IsType<ClientMessage.Bye>(await FrameCodec.ReadAsync(stream, IpcJson.Default.ClientMessage));
    }

    [Fact]
    public void A_hello_of_another_protocol_gets_a_protocol_error()
    {
        Assert.Null(IpcProtocol.Check(new ClientMessage.Hello(IpcProtocol.Version, ClientKind.App, "0.4.0")));

        var error = IpcProtocol.Check(new ClientMessage.Hello(IpcProtocol.Version + 1, ClientKind.Tray, "0.5.0"));

        Assert.Equal(IpcProtocol.Errors.Protocol, error?.Code);
        Assert.IsType<ServiceMessage.Error>(RoundTrip<ServiceMessage>(error!, IpcJson.Default.ServiceMessage));
    }

    private static string Json<T>(T message, JsonTypeInfo<T> type) => Encoding.UTF8.GetString(FrameCodec.Encode(message, type).AsSpan(4));

    private static byte[] Frame(uint length, byte[] body)
    {
        var frame = new byte[4 + body.Length];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, length);
        body.CopyTo(frame, 4);
        return frame;
    }
}
