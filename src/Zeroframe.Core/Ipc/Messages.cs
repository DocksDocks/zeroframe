using System.Text.Json.Serialization;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Ipc;

/// <summary>
/// The messages on Zeroframe's pipe between its service and the tray or the app (design §4). No client message can change
/// the system: the service only stores a tray's report of its own display and answers with status. A change to any message
/// bumps <see cref="IpcProtocol.Version"/>.
/// </summary>
public static class IpcProtocol
{
    /// <summary>The service supports exactly the version it shipped with: the service, the tray and the app install together.</summary>
    public const int Version = 1;

    /// <summary>The longest text a message may hold (a detail, a note, a version).</summary>
    public const int MaxText = 512;

    /// <summary>The most items a list in a message may hold.</summary>
    public const int MaxItems = 500;

    /// <summary>Why the service ends a connection, in <see cref="ServiceMessage.Error.Code"/>.</summary>
    public static class Errors
    {
        /// <summary>The client speaks another protocol version: one of the two was updated without the other.</summary>
        public const string Protocol = "protocol";
        /// <summary>A frame or message the protocol doesn't allow.</summary>
        public const string BadMessage = "badMessage";
        /// <summary>The client may not connect: wrong session, wrong user, not an administrator.</summary>
        public const string Denied = "denied";
        /// <summary>That kind of client is already connected for this user, or every pipe instance is in use.</summary>
        public const string Busy = "busy";
        /// <summary>No hello in time.</summary>
        public const string Timeout = "timeout";
    }

    /// <summary>The service's answer to a hello from another protocol version; null when the versions match.</summary>
    public static ServiceMessage.Error? Check(ClientMessage.Hello hello) => hello.Protocol == Version
        ? null
        : new ServiceMessage.Error(Errors.Protocol, $"The service speaks protocol {Version}, the client {hello.Protocol}: restart it after the update.");
}

public enum ClientKind { Tray, App }

/// <summary>Why the service stops: the tray exits on an upgrade or an uninstall, so its files can be replaced (critique M12).</summary>
public enum StopReason { Stop, Upgrade, Uninstall }

/// <summary>What a client sends the service.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "type")]
[JsonDerivedType(typeof(ClientMessage.Hello), "hello")]
[JsonDerivedType(typeof(ClientMessage.GetStatus), "getStatus")]
[JsonDerivedType(typeof(ClientMessage.TrayStepReport), "trayStepReport")]
[JsonDerivedType(typeof(ClientMessage.Bye), "bye")]
public abstract record ClientMessage
{
    /// <summary>The first message of every connection; the service checks the client and answers welcome and status.</summary>
    public sealed record Hello(int Protocol, ClientKind Client, string Version) : ClientMessage;

    public sealed record GetStatus : ClientMessage;

    /// <summary>The tray's outcome of one of its actions (the monitor), for the open session; accepted only from the console's tray.</summary>
    public sealed record TrayStepReport(string SessionId, string ActionId, TrayOutcome Outcome, string? Detail = null) : ClientMessage;

    public sealed record Bye : ClientMessage;
}

/// <summary>What the service sends a client.</summary>
[JsonPolymorphic(TypeDiscriminatorPropertyName = "type")]
[JsonDerivedType(typeof(ServiceMessage.Welcome), "welcome")]
[JsonDerivedType(typeof(ServiceMessage.Status), "status")]
[JsonDerivedType(typeof(ServiceMessage.SessionStarted), "sessionStarted")]
[JsonDerivedType(typeof(ServiceMessage.SessionChanged), "sessionChanged")]
[JsonDerivedType(typeof(ServiceMessage.SessionEnding), "sessionEnding")]
[JsonDerivedType(typeof(ServiceMessage.SessionEnded), "sessionEnded")]
[JsonDerivedType(typeof(ServiceMessage.PolicyChanged), "policyChanged")]
[JsonDerivedType(typeof(ServiceMessage.DriftFound), "driftFound")]
[JsonDerivedType(typeof(ServiceMessage.ServiceStopping), "serviceStopping")]
[JsonDerivedType(typeof(ServiceMessage.Error), "error")]
public abstract record ServiceMessage
{
    /// <param name="ConsoleTray">The client is the console user's tray, which makes the session's tray actions.</param>
    public sealed record Welcome(int Protocol, string ServiceVersion, bool ConsoleTray) : ServiceMessage;

    /// <param name="Session">The open game session; null when none is.</param>
    public sealed record Status(SessionInfo? Session, DriftInfo DriftGuard, UpdatePauseInfo UpdatePause) : ServiceMessage;

    /// <summary>A session started: the console's tray makes these actions now.</summary>
    public sealed record SessionStarted(string SessionId, IReadOnlyList<TrayActionInfo> TrayActions) : ServiceMessage;

    public sealed record SessionChanged(string SessionId, StepInfo Step) : ServiceMessage;

    /// <summary>The session is about to be undone: the tray puts its changes back and reports within 5 s.</summary>
    public sealed record SessionEnding(string SessionId) : ServiceMessage;

    public sealed record SessionEnded(string SessionId, SessionEndReason Reason) : ServiceMessage;

    /// <summary>DriftGuard made the user's policies again: the tray tells Windows (WM_SETTINGCHANGE "Policy").</summary>
    public sealed record PolicyChanged : ServiceMessage;

    public sealed record DriftFound(DateTimeOffset At, IReadOnlyList<DriftItem> Reapplied, IReadOnlyList<DriftItem> Reported) : ServiceMessage;

    public sealed record ServiceStopping(StopReason Reason) : ServiceMessage;

    /// <param name="Code">One of <see cref="IpcProtocol.Errors"/>.</param>
    public sealed record Error(string Code, string Message) : ServiceMessage;
}

public sealed record SessionInfo(string Id, DateTimeOffset StartedAt, SessionPhase Phase, IReadOnlyList<string> Games, IReadOnlyList<StepInfo> Steps);

/// <param name="ActionId">A session action id (SessionCatalog), e.g. <c>tailscale</c> or <c>parsec-display</c>.</param>
public sealed record StepInfo(string ActionId, SessionStepState State, string? Note = null);

public sealed record TrayActionInfo(string ActionId, string? Match = null);

/// <param name="LastRun">When DriftGuard last finished a run; null before its first.</param>
public sealed record DriftInfo(DateTimeOffset? LastRun, DateTimeOffset? NextRun, int Reapplied, int Reported);

/// <param name="On">The user switched the pause on for game sessions (only after a test that passed).</param>
/// <param name="TestResult">The last test's result on this PC; null before the first.</param>
public sealed record UpdatePauseInfo(bool On, UpdatePauseTestResult? TestResult);

public sealed record DriftItem(string TweakId, DriftAction Action, string? Detail = null);
