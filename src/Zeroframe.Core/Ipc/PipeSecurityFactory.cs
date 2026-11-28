using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;

namespace Zeroframe.Core.Ipc;

/// <summary>
/// Zeroframe's pipe and who may open it (design §4). The service owns it as LocalSystem, which has full control; the
/// Administrators group and interactive users may read and write but not create another instance, so a user can't stand
/// up a pipe of the same name; and every network logon is denied, since .NET never sets PIPE_REJECT_REMOTE_CLIENTS.
/// The pipe is made with NamedPipeServerStreamAcl.Create without PipeOptions.CurrentUserOnly, which would ignore this ACL:
/// https://learn.microsoft.com/en-us/dotnet/api/system.io.pipes.namedpipeserverstreamacl.create?view=net-10.0
/// ReadWrite (0x2019B) has no CreateNewInstance:
/// https://learn.microsoft.com/en-us/dotnet/api/system.io.pipes.pipeaccessrights?view=net-10.0
/// </summary>
public static class PipeSecurityFactory
{
    /// <summary>The pipe's name, <c>\\.\pipe\Zeroframe.Service</c>; it never changes, the protocol version does.</summary>
    public const string PipeName = "Zeroframe.Service";

    /// <summary>One tray and one app per user, and a few users at once.</summary>
    public const int MaxInstances = 8;

    public static SecurityIdentifier LocalSystem { get; } = new(WellKnownSidType.LocalSystemSid, null);

    /// <param name="owner">LocalSystem in the service; a test, which can't make a pipe LocalSystem owns, passes its own account.</param>
    public static PipeSecurity Create(SecurityIdentifier? owner = null)
    {
        owner ??= LocalSystem;
        var security = new PipeSecurity();
        security.SetOwner(owner);
        security.AddAccessRule(new PipeAccessRule(LocalSystem, PipeAccessRights.FullControl, AccessControlType.Allow));
        if (owner != LocalSystem)
            security.AddAccessRule(new PipeAccessRule(owner, PipeAccessRights.FullControl, AccessControlType.Allow));
        security.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null),
            PipeAccessRights.ReadWrite, AccessControlType.Allow));
        security.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.InteractiveSid, null),
            PipeAccessRights.ReadWrite, AccessControlType.Allow));
        security.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null),
            PipeAccessRights.FullControl, AccessControlType.Deny));
        return security;
    }

    /// <summary>
    /// One listening instance. The first is made with FirstPipeInstance, so the call fails when someone else holds the name;
    /// the service makes the next listening instance before it lets a finished one go, so the name is never free
    /// (https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew).
    /// </summary>
    public static NamedPipeServerStream CreateServer(string name, PipeSecurity security, bool first) =>
        NamedPipeServerStreamAcl.Create(name, PipeDirection.InOut, MaxInstances, PipeTransmissionMode.Byte,
            PipeOptions.Asynchronous | (first ? PipeOptions.FirstPipeInstance : PipeOptions.None), 0, 0, security);
}

/// <summary>
/// What the tray and the app check before they trust the pipe: its owner is LocalSystem, which only Zeroframe's service can
/// be among the programs that make this pipe; a standard user's program can't make a pipe LocalSystem owns. On a mismatch
/// they disconnect and back off, and never fall back to an unchecked server.
/// </summary>
/// <param name="owner">The owner to expect: LocalSystem, or a test's own account.</param>
public sealed class PipeClientPolicy(SecurityIdentifier? owner = null)
{
    public SecurityIdentifier Owner { get; } = owner ?? PipeSecurityFactory.LocalSystem;

    /// <summary>The connected pipe's owner is <see cref="Owner"/>.</summary>
    public bool IsTrusted(PipeStream pipe) => IsTrusted(pipe.GetAccessControl().GetOwner(typeof(SecurityIdentifier)) as SecurityIdentifier);

    public bool IsTrusted(SecurityIdentifier? actualOwner) => actualOwner is not null && actualOwner == Owner;

    /// <summary>A client end that lets the service read who it is, and nothing more: it can't act as the user.</summary>
    public static NamedPipeClientStream CreateClient(string name = PipeSecurityFactory.PipeName) =>
        new(".", name, PipeDirection.InOut, PipeOptions.Asynchronous, TokenImpersonationLevel.Identification);
}
