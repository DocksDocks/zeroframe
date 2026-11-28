using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Ipc;

/// <summary>What the service tells a client about itself: read only.</summary>
public interface IPipeStatusSource
{
    ServiceMessage.Status Status();
}

/// <summary>Where the console tray's report of its own display goes (the game session coordinator, which stores it).</summary>
public interface ITrayReportSink
{
    void Report(TrayStepReport report);
}

/// <summary>
/// The service's answers to clients. Its handlers are exactly hello, getStatus, trayStepReport and bye, and it depends only on
/// the client policy, a read-only status and the tray's report sink: nothing a client sends can change the system (design
/// §4, "deliberately absent"). A test holds the table and the constructor to that.
/// </summary>
public sealed class PipeDispatcher(PipeServerPolicy policy, IPipeStatusSource status, ITrayReportSink tray, Action<string>? log = null)
{
    internal static readonly IReadOnlyDictionary<Type, Func<PipeConnection, ClientMessage, IReadOnlyList<ServiceMessage>>> Handlers =
        new Dictionary<Type, Func<PipeConnection, ClientMessage, IReadOnlyList<ServiceMessage>>>
        {
            [typeof(ClientMessage.Hello)] = (c, m) => c.Hello((ClientMessage.Hello)m),
            [typeof(ClientMessage.GetStatus)] = (c, _) => c.Ready ? [c.Dispatcher.Status()] : c.Close(Before()),
            [typeof(ClientMessage.TrayStepReport)] = (c, m) => c.TrayReport((ClientMessage.TrayStepReport)m),
            [typeof(ClientMessage.Bye)] = (c, _) => c.Close(null),
        };

    /// <summary>A connection whose first message hasn't come yet.</summary>
    public PipeConnection Connect(PipeClient client) => new(this, client);

    internal PipeServerPolicy Policy => policy;

    internal ServiceMessage.Status Status() => status.Status();

    internal void Tray(TrayStepReport report) => tray.Report(report);

    internal void Log(string line) => log?.Invoke(line);

    private static ServiceMessage.Error Before() => new(IpcProtocol.Errors.BadMessage, "Say hello first.");
}

/// <summary>One client's connection: hello first, then status questions and, from the console's tray, its reports.</summary>
public sealed class PipeConnection : IDisposable
{
    private ClientKind? _kind;
    private bool _consoleTray;

    internal PipeConnection(PipeDispatcher dispatcher, PipeClient client)
    {
        Dispatcher = dispatcher;
        Client = client;
    }

    internal PipeDispatcher Dispatcher { get; }

    public PipeClient Client { get; }

    /// <summary>Hello was accepted.</summary>
    public bool Ready => _kind is not null;

    /// <summary>The connection is over: the client said bye, or broke the protocol or a rule. The last answer says why.</summary>
    public bool Closed { get; private set; }

    /// <summary>The answers to one message, in order.</summary>
    public IReadOnlyList<ServiceMessage> Handle(ClientMessage message)
    {
        if (Closed)
            return [];
        if (!PipeDispatcher.Handlers.TryGetValue(message.GetType(), out var handler))
            return Close(new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, "Not a message clients send."));
        return handler(this, message);
    }

    /// <summary>A frame the protocol doesn't allow: the answer, and the connection is over.</summary>
    public IReadOnlyList<ServiceMessage> Refuse(FrameException problem) =>
        Close(new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, problem.Message));

    internal IReadOnlyList<ServiceMessage> Hello(ClientMessage.Hello hello)
    {
        if (Ready)
            return Close(new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, "Hello was said already."));
        if (IpcProtocol.Check(hello) is { } mismatch)
            return Close(mismatch);
        switch (Dispatcher.Policy.Admit(Client, hello.Client))
        {
            case Admission.Admitted admitted:
                _kind = hello.Client;
                _consoleTray = admitted.ConsoleTray;
                Dispatcher.Log($"Pipe: {hello.Client} {hello.Version} of {Client.Sid} (pid {Client.ProcessId}) connected.");
                return [new ServiceMessage.Welcome(IpcProtocol.Version, ServiceVersion, _consoleTray), Dispatcher.Status()];
            case Admission.Refused refused:
                Dispatcher.Log($"Pipe: refused {hello.Client} of {Client.Sid} in session {Client.SessionId} (pid {Client.ProcessId}): {refused.Message}");
                return Close(new ServiceMessage.Error(refused.Code, refused.Message));
            default:
                throw new InvalidOperationException("Unknown admission.");
        }
    }

    internal IReadOnlyList<ServiceMessage> TrayReport(ClientMessage.TrayStepReport report)
    {
        if (!Ready)
            return Close(new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, "Say hello first."));
        if (!_consoleTray)
            return [new ServiceMessage.Error(IpcProtocol.Errors.Denied, "Only the console's tray reports a session's steps.")];
        // Only the tray's own actions (the monitor): a report about one the service runs would show the user a state it isn't in.
        if (SessionCatalog.Default.Action(report.ActionId) is not { Runs: SessionActionRunner.Tray })
            return Close(new ServiceMessage.Error(IpcProtocol.Errors.BadMessage, $"\"{report.ActionId}\" isn't an action the tray runs."));
        Dispatcher.Tray(new TrayStepReport(report.SessionId, report.ActionId, report.Outcome, report.Detail));
        return [];
    }

    internal IReadOnlyList<ServiceMessage> Close(ServiceMessage? last)
    {
        Closed = true;
        Release();
        return last is null ? [] : [last];
    }

    public void Dispose()
    {
        Closed = true;
        Release();
    }

    private void Release()
    {
        if (_kind is { } kind)
            Dispatcher.Policy.Release(Client, kind);
        _kind = null;
    }

    private static string ServiceVersion => typeof(PipeConnection).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";
}
