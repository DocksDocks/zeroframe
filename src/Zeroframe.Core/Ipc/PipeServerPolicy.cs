using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Ipc;

/// <summary>Who is on the other end of a pipe connection, as Windows says: read from the pipe, never from the client's words.</summary>
/// <param name="SessionId">The client's Windows session (GetNamedPipeClientSessionId).</param>
/// <param name="Sid">The client's user, from its token while the service identifies it.</param>
/// <param name="IsAdministrator">Its token has the Administrators group enabled: an elevated app.</param>
/// <param name="ProcessId">For the log only (GetNamedPipeClientProcessId); a process id can be reused.</param>
public sealed record PipeClient(uint SessionId, string Sid, bool IsAdministrator, uint ProcessId);

public abstract record Admission
{
    /// <param name="ConsoleTray">The console user's tray, which makes a session's tray actions.</param>
    public sealed record Admitted(bool ConsoleTray) : Admission;

    /// <param name="Code">One of <see cref="IpcProtocol.Errors"/>.</param>
    public sealed record Refused(string Code, string Message) : Admission;
}

/// <summary>
/// Which clients the service talks to (design §4, critique L10): a tray only from the console's session and as the user
/// signed in there; the app only elevated (an administrator) in the console's session; and at most one tray and one app per
/// user, so a program can't hold every pipe instance.
/// </summary>
public sealed class PipeServerPolicy(IConsoleUser console)
{
    /// <summary>How long a client has to say hello before the service closes the connection.</summary>
    public static readonly TimeSpan HelloTimeout = TimeSpan.FromSeconds(5);

    private readonly Lock _sync = new();
    private readonly HashSet<(string Sid, ClientKind Kind)> _connected = new(new SlotComparer());

    public Admission Admit(PipeClient client, ClientKind kind)
    {
        if (console.ConsoleSessionId() is not { } session || client.SessionId != session)
            return new Admission.Refused(IpcProtocol.Errors.Denied, "Only the console's session may connect.");
        switch (kind)
        {
            case ClientKind.Tray when !string.Equals(console.UserSid(session), client.Sid, StringComparison.OrdinalIgnoreCase):
                return new Admission.Refused(IpcProtocol.Errors.Denied, "The tray runs as someone other than the console's user.");
            case ClientKind.App when !client.IsAdministrator:
                return new Admission.Refused(IpcProtocol.Errors.Denied, "Zeroframe's app connects only when it runs as administrator.");
        }
        lock (_sync)
        {
            if (!_connected.Add((client.Sid, kind)))
                return new Admission.Refused(IpcProtocol.Errors.Busy, $"Another {kind.ToString().ToLowerInvariant()} of this user is connected.");
        }
        return new Admission.Admitted(kind == ClientKind.Tray);
    }

    /// <summary>The connection of an admitted client ended: its place is free.</summary>
    public void Release(PipeClient client, ClientKind kind)
    {
        lock (_sync)
            _connected.Remove((client.Sid, kind));
    }

    private sealed class SlotComparer : IEqualityComparer<(string Sid, ClientKind Kind)>
    {
        public bool Equals((string Sid, ClientKind Kind) x, (string Sid, ClientKind Kind) y) =>
            x.Kind == y.Kind && string.Equals(x.Sid, y.Sid, StringComparison.OrdinalIgnoreCase);

        public int GetHashCode((string Sid, ClientKind Kind) slot) => HashCode.Combine(StringComparer.OrdinalIgnoreCase.GetHashCode(slot.Sid), slot.Kind);
    }
}
