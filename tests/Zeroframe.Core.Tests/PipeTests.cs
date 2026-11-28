using System.Diagnostics;
using System.IO.Pipes;
using System.Reflection;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text.Json.Serialization;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Ipc;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class PipeSecurityTests
{
    private static Dictionary<string, (PipeAccessRights Rights, AccessControlType Type)> Rules(PipeSecurity security) =>
        security.GetAccessRules(includeExplicit: true, includeInherited: false, typeof(SecurityIdentifier)).Cast<PipeAccessRule>()
            .ToDictionary(r => r.IdentityReference.Value, r => (r.PipeAccessRights, r.AccessControlType));

    [Fact]
    public void The_service_owns_the_pipe_users_read_and_write_and_the_network_is_denied()
    {
        var security = PipeSecurityFactory.Create();

        Assert.Equal("S-1-5-18", security.GetOwner(typeof(SecurityIdentifier))!.Value);
        var rules = Rules(security);
        Assert.Equal(["S-1-5-18", "S-1-5-2", "S-1-5-32-544", "S-1-5-4"], rules.Keys.Order(StringComparer.Ordinal));
        Assert.Equal((PipeAccessRights.FullControl, AccessControlType.Allow), rules["S-1-5-18"]);
        Assert.Equal(AccessControlType.Deny, rules["S-1-5-2"].Type);
        foreach (var user in new[] { "S-1-5-32-544", "S-1-5-4" })
        {
            Assert.Equal(AccessControlType.Allow, rules[user].Type);
            // Synchronize is added to every allow rule; nothing past read and write, and never another instance.
            Assert.Equal(PipeAccessRights.ReadWrite, rules[user].Rights & ~PipeAccessRights.Synchronize);
            Assert.Equal(0, (int)(rules[user].Rights & PipeAccessRights.CreateNewInstance));
        }
    }

    [Fact]
    public void A_test_owner_gets_full_control_beside_the_service()
    {
        var me = new SecurityIdentifier("S-1-5-21-1000-1000-1000-1001");

        var rules = Rules(PipeSecurityFactory.Create(me));

        Assert.Equal((PipeAccessRights.FullControl, AccessControlType.Allow), rules[me.Value]);
        Assert.Equal(5, rules.Count);
    }

    [Fact]
    public void A_client_trusts_only_a_pipe_the_service_owns()
    {
        var policy = new PipeClientPolicy();

        Assert.True(policy.IsTrusted(new SecurityIdentifier("S-1-5-18")));
        Assert.False(policy.IsTrusted(new SecurityIdentifier("S-1-5-21-1000-1000-1000-1001")));
        Assert.False(policy.IsTrusted(new SecurityIdentifier("S-1-5-32-544")));
        Assert.False(policy.IsTrusted(actualOwner: null));
    }
}

public sealed class PipeServerPolicyTests
{
    private const string User = FakeConsoleUser.UserSid;
    private readonly FakeConsoleUser _console = new();
    private readonly PipeServerPolicy _policy;

    public PipeServerPolicyTests() => _policy = new PipeServerPolicy(_console);

    private static PipeClient Client(uint session = 1, string sid = User, bool admin = false) => new(session, sid, admin, 4321);

    [Fact]
    public void The_console_users_tray_is_admitted_once()
    {
        Assert.Equal(new Admission.Admitted(ConsoleTray: true), _policy.Admit(Client(), ClientKind.Tray));

        var second = Assert.IsType<Admission.Refused>(_policy.Admit(Client(), ClientKind.Tray));
        Assert.Equal(IpcProtocol.Errors.Busy, second.Code);

        _policy.Release(Client(), ClientKind.Tray);
        Assert.IsType<Admission.Admitted>(_policy.Admit(Client(sid: User.ToLowerInvariant()), ClientKind.Tray));
    }

    [Theory]
    [InlineData(2u, User)]
    [InlineData(1u, "S-1-5-21-2-2-2-1002")]
    public void A_tray_in_another_session_or_as_another_user_is_denied(uint session, string sid)
    {
        var refused = Assert.IsType<Admission.Refused>(_policy.Admit(Client(session, sid), ClientKind.Tray));

        Assert.Equal(IpcProtocol.Errors.Denied, refused.Code);
    }

    [Fact]
    public void The_app_is_admitted_only_elevated_in_the_console_session()
    {
        Assert.IsType<Admission.Refused>(_policy.Admit(Client(admin: false), ClientKind.App));
        Assert.IsType<Admission.Refused>(_policy.Admit(Client(session: 2, admin: true), ClientKind.App));

        Assert.Equal(new Admission.Admitted(ConsoleTray: false), _policy.Admit(Client(admin: true), ClientKind.App));
        // Beside the user's tray, but not a second app.
        Assert.IsType<Admission.Admitted>(_policy.Admit(Client(), ClientKind.Tray));
        Assert.Equal(IpcProtocol.Errors.Busy, Assert.IsType<Admission.Refused>(_policy.Admit(Client(admin: true), ClientKind.App)).Code);
    }

    [Fact]
    public void Nobody_is_admitted_while_no_session_is_at_the_console()
    {
        _console.Console = null;

        Assert.IsType<Admission.Refused>(_policy.Admit(Client(), ClientKind.Tray));
        Assert.IsType<Admission.Refused>(_policy.Admit(Client(admin: true), ClientKind.App));
    }
}

public sealed class PipeDispatcherTests
{
    private static readonly ServiceMessage.Status Idle = new(null, new DriftInfo(null, null, 0, 0), new UpdatePauseInfo(false, null));
    private readonly FakeTrayReports _tray = new();
    private readonly PipeDispatcher _dispatcher;

    public PipeDispatcherTests() => _dispatcher = new PipeDispatcher(new PipeServerPolicy(new FakeConsoleUser()), new FixedStatus(Idle), _tray);

    private static PipeClient Client(bool admin = false) => new(1, FakeConsoleUser.UserSid, admin, 4321);

    private static ClientMessage.Hello Hello(ClientKind kind = ClientKind.Tray, int protocol = IpcProtocol.Version) => new(protocol, kind, "0.4.0");

    [Fact]
    public void The_service_answers_exactly_hello_status_tray_reports_and_bye()
    {
        var names = PipeDispatcher.Handlers.Keys.Select(t => typeof(ClientMessage).GetCustomAttributes<JsonDerivedTypeAttribute>()
            .Single(a => a.DerivedType == t).TypeDiscriminator).Order();

        Assert.Equal(["bye", "getStatus", "hello", "trayStepReport"], names);
    }

    [Fact]
    public void Nothing_the_dispatcher_depends_on_can_change_the_system()
    {
        var parameters = typeof(PipeDispatcher).GetConstructors().Single().GetParameters().Select(p => p.ParameterType);
        Assert.Equal([typeof(PipeServerPolicy), typeof(IPipeStatusSource), typeof(ITrayReportSink), typeof(Action<string>)], parameters);
        Assert.Equal([typeof(IConsoleUser)], typeof(PipeServerPolicy).GetConstructors().Single().GetParameters().Select(p => p.ParameterType));
        // One read, and the tray's report of its own display; the console's session and user are only read.
        Assert.Equal(["Status"], typeof(IPipeStatusSource).GetMethods().Select(m => m.Name));
        Assert.Equal(["Report"], typeof(ITrayReportSink).GetMethods().Select(m => m.Name));
        Assert.All(typeof(IConsoleUser).GetMethods(), m => Assert.NotEqual(typeof(void), m.ReturnType));
    }

    [Fact]
    public void Hello_gets_welcome_and_status_then_bye_frees_the_place()
    {
        using var connection = _dispatcher.Connect(Client());

        var answers = connection.Handle(Hello());

        Assert.Equal(new ServiceMessage.Welcome(IpcProtocol.Version, Assert.IsType<ServiceMessage.Welcome>(answers[0]).ServiceVersion, true), answers[0]);
        Assert.Same(Idle, answers[1]);
        Assert.Equal([Idle], connection.Handle(new ClientMessage.GetStatus()));
        Assert.Empty(connection.Handle(new ClientMessage.Bye()));
        Assert.True(connection.Closed);

        using var next = _dispatcher.Connect(Client());
        Assert.IsType<ServiceMessage.Welcome>(next.Handle(Hello())[0]);
    }

    [Fact]
    public void Anything_before_hello_or_a_second_hello_ends_the_connection()
    {
        using var early = _dispatcher.Connect(Client());
        Assert.Equal(IpcProtocol.Errors.BadMessage, Assert.IsType<ServiceMessage.Error>(Assert.Single(early.Handle(new ClientMessage.GetStatus()))).Code);
        Assert.True(early.Closed);
        Assert.Empty(early.Handle(Hello()));

        using var twice = _dispatcher.Connect(Client());
        twice.Handle(Hello());
        Assert.Equal(IpcProtocol.Errors.BadMessage, Assert.IsType<ServiceMessage.Error>(Assert.Single(twice.Handle(Hello()))).Code);
        Assert.True(twice.Closed);
    }

    [Fact]
    public void Another_protocol_gets_a_protocol_error()
    {
        using var connection = _dispatcher.Connect(Client());

        var error = Assert.IsType<ServiceMessage.Error>(Assert.Single(connection.Handle(Hello(protocol: IpcProtocol.Version + 1))));

        Assert.Equal(IpcProtocol.Errors.Protocol, error.Code);
        Assert.True(connection.Closed);
    }

    [Fact]
    public void Only_the_console_tray_reports_a_step()
    {
        var report = new ClientMessage.TrayStepReport("s1", "monitor", TrayOutcome.Applied);
        using var app = _dispatcher.Connect(Client(admin: true));
        app.Handle(Hello(ClientKind.App));
        using var tray = _dispatcher.Connect(Client());
        tray.Handle(Hello());

        Assert.Equal(IpcProtocol.Errors.Denied, Assert.IsType<ServiceMessage.Error>(Assert.Single(app.Handle(report))).Code);
        Assert.Empty(tray.Handle(report));

        Assert.Equal([new TrayStepReport("s1", "monitor", TrayOutcome.Applied)], _tray.Reports);
    }

    [Theory]
    [InlineData(SessionCatalog.ParsecDisplay)]
    [InlineData(SessionCatalog.Tailscale)]
    [InlineData("no-such-action")]
    public void The_tray_reports_only_its_own_actions(string actionId)
    {
        using var tray = _dispatcher.Connect(Client());
        tray.Handle(Hello());

        var answer = tray.Handle(new ClientMessage.TrayStepReport("s1", actionId, TrayOutcome.Restored));

        Assert.Equal(IpcProtocol.Errors.BadMessage, Assert.IsType<ServiceMessage.Error>(Assert.Single(answer)).Code);
        Assert.True(tray.Closed);
        Assert.Empty(_tray.Reports);
    }

    [Fact]
    public void A_refused_client_gets_the_reason_and_holds_no_place()
    {
        using var app = _dispatcher.Connect(Client(admin: false));

        Assert.Equal(IpcProtocol.Errors.Denied, Assert.IsType<ServiceMessage.Error>(Assert.Single(app.Handle(Hello(ClientKind.App)))).Code);
        Assert.True(app.Closed);
    }

    internal sealed class FixedStatus(ServiceMessage.Status status) : IPipeStatusSource
    {
        public ServiceMessage.Status Status() => status;
    }

    internal sealed class FakeTrayReports : ITrayReportSink
    {
        public List<TrayStepReport> Reports { get; } = [];

        public void Report(TrayStepReport report) => Reports.Add(report);
    }
}

/// <summary>The server's loop on a stream in memory: what a client sends is read from a buffer, and what the service answers is kept.</summary>
public sealed class PipeServerTests
{
    private static readonly ServiceMessage.Status Idle = new(null, new DriftInfo(null, null, 0, 0), new UpdatePauseInfo(false, null));

    private static ClientMessage.Hello Hello() => new(IpcProtocol.Version, ClientKind.Tray, "0.4.0");

    private static async Task<List<ServiceMessage>> Serve(PipeDispatcher dispatcher, params ClientMessage[] messages)
    {
        var input = new MemoryStream();
        foreach (var message in messages)
            await FrameCodec.WriteAsync(input, message, IpcJson.Default.ClientMessage);
        input.Position = 0;
        using var stream = new Duplex(input);

        await PipeServer.ServeAsync(stream, () => new PipeClient(1, FakeConsoleUser.UserSid, false, 4321), dispatcher, CancellationToken.None);

        stream.Output.Position = 0;
        var answers = new List<ServiceMessage>();
        while (await FrameCodec.ReadAsync(stream.Output, IpcJson.Default.ServiceMessage) is { } answer)
            answers.Add(answer);
        return answers;
    }

    [Fact]
    public async Task A_failure_admitting_a_client_answers_and_closes_without_faulting_the_server()
    {
        // NTAccount.Translate can throw a SystemException, not only IdentityNotMappedException.
        var dispatcher = new PipeDispatcher(new PipeServerPolicy(new FailingConsoleUser()), new PipeDispatcherTests.FixedStatus(Idle),
            new PipeDispatcherTests.FakeTrayReports());

        var answers = await Serve(dispatcher, Hello(), new ClientMessage.GetStatus());

        Assert.Equal(IpcProtocol.Errors.Denied, Assert.IsType<ServiceMessage.Error>(Assert.Single(answers)).Code);
    }

    [Fact]
    public async Task A_failure_answering_a_message_answers_and_closes_without_faulting_the_server()
    {
        var status = new FailingStatus();
        var dispatcher = new PipeDispatcher(new PipeServerPolicy(new FakeConsoleUser()), status, new PipeDispatcherTests.FakeTrayReports());

        var answers = await Serve(dispatcher, Hello(), new ClientMessage.GetStatus(), new ClientMessage.GetStatus());

        Assert.Equal(3, answers.Count);
        Assert.IsType<ServiceMessage.Welcome>(answers[0]);
        Assert.Equal(IpcProtocol.Errors.Denied, Assert.IsType<ServiceMessage.Error>(answers[2]).Code);
        // The client's place is free again.
        status.Fail = false;
        using var next = dispatcher.Connect(new PipeClient(1, FakeConsoleUser.UserSid, false, 4321));
        Assert.IsType<ServiceMessage.Welcome>(next.Handle(Hello())[0]);
    }

    private sealed class FailingConsoleUser : IConsoleUser
    {
        public uint? ConsoleSessionId() => 1;

        public string? UserSid(uint sessionId) => throw new SystemException("The trust relationship failed.");

        public IReadOnlyList<uint> SignedInSessions() => [1];
    }

    /// <summary>Answers hello's status, then fails while <see cref="Fail"/>.</summary>
    private sealed class FailingStatus : IPipeStatusSource
    {
        private int _calls;

        public bool Fail { get; set; } = true;

        public ServiceMessage.Status Status() => ++_calls > 1 && Fail ? throw new InvalidOperationException("The database is locked.") : Idle;
    }

    /// <summary>Reads from one buffer and writes to another.</summary>
    private sealed class Duplex(MemoryStream input) : Stream
    {
        public MemoryStream Output { get; } = new();
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
        public override void Flush() { }
        public override int Read(byte[] buffer, int offset, int count) => input.Read(buffer, offset, count);
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => Output.Write(buffer, offset, count);
    }
}

/// <summary>
/// One real named pipe, with a random name, on this PC: a test can't make a pipe LocalSystem owns, so the owner is the test's
/// own account. It reads who the client is through Windows, as the service will, and makes nothing else.
/// </summary>
public sealed class PipeLoopbackTests
{
    [Fact]
    public async Task A_tray_says_hello_through_a_real_pipe_and_is_identified_by_windows()
    {
        using var me = WindowsIdentity.GetCurrent();
        var sid = me.User!;
        var session = (uint)Process.GetCurrentProcess().SessionId;
        var console = new FakeConsoleUser { Console = session };
        console.Users[session] = sid.Value;
        var dispatcher = new PipeDispatcher(new PipeServerPolicy(console), new PipeDispatcherTests.FixedStatus(
            new ServiceMessage.Status(null, new DriftInfo(null, null, 0, 0), new UpdatePauseInfo(false, null))), new PipeDispatcherTests.FakeTrayReports());
        var name = $"Zeroframe.Test.{Guid.NewGuid():N}";
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(30));

        await using var server = PipeSecurityFactory.CreateServer(name, PipeSecurityFactory.Create(sid), first: true);
        await using var client = PipeClientPolicy.CreateClient(name);
        var connected = server.WaitForConnectionAsync(timeout.Token);
        await client.ConnectAsync(timeout.Token);
        await connected;

        Assert.True(new PipeClientPolicy(sid).IsTrusted(client));
        Assert.False(new PipeClientPolicy().IsTrusted(client));
        var rules = server.GetAccessControl().GetAccessRules(true, false, typeof(SecurityIdentifier)).Cast<PipeAccessRule>();
        Assert.Contains(rules, r => r.IdentityReference.Value == "S-1-5-2" && r.AccessControlType == AccessControlType.Deny);

        PipeClient? identified = null;
        var serving = PipeServer.ServeAsync(server, () => identified = WindowsPipeClients.Identify(server), dispatcher, timeout.Token);
        await FrameCodec.WriteAsync<ClientMessage>(client, new ClientMessage.Hello(IpcProtocol.Version, ClientKind.Tray, "test"),
            IpcJson.Default.ClientMessage, timeout.Token);

        var welcome = Assert.IsType<ServiceMessage.Welcome>(await FrameCodec.ReadAsync(client, IpcJson.Default.ServiceMessage, timeout.Token));
        Assert.True(welcome.ConsoleTray);
        Assert.IsType<ServiceMessage.Status>(await FrameCodec.ReadAsync(client, IpcJson.Default.ServiceMessage, timeout.Token));
        Assert.Equal(new PipeClient(session, sid.Value, new WindowsPrincipal(me).IsInRole(WindowsBuiltInRole.Administrator), (uint)Environment.ProcessId),
            identified);

        // A frame the protocol doesn't allow ends the connection with the reason.
        await client.WriteAsync(new byte[] { 0, 0, 0, 0 }, timeout.Token);
        var error = Assert.IsType<ServiceMessage.Error>(await FrameCodec.ReadAsync(client, IpcJson.Default.ServiceMessage, timeout.Token));
        Assert.Equal(IpcProtocol.Errors.BadMessage, error.Code);
        await serving;
    }
}
