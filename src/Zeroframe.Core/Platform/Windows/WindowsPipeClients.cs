using System.ComponentModel;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Ipc;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Who connected to the service's end of a pipe, read from Windows after the client's first message (its token is there
/// once it has written): its session from GetNamedPipeClientSessionId, its process id for the log from
/// GetNamedPipeClientProcessId, and its user and groups from its token while the service identifies it. Clients connect at
/// Identification level, so the service can read the token but never act as the user. Nothing about the client's process is
/// opened.
/// https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientsessionid
/// https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientprocessid
/// https://learn.microsoft.com/en-us/dotnet/api/system.io.pipes.namedpipeserverstream.runasclient?view=net-10.0
/// https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-openthreadtoken
/// </summary>
public static class WindowsPipeClients
{
    /// <exception cref="Win32Exception">Windows can't say who the client is; the service refuses it.</exception>
    public static PipeClient Identify(NamedPipeServerStream pipe)
    {
        if (!NativeMethods.GetNamedPipeClientSessionId(pipe.SafePipeHandle, out var session))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't read the pipe client's session.");
        if (!NativeMethods.GetNamedPipeClientProcessId(pipe.SafePipeHandle, out var processId))
            processId = 0;

        SafeAccessTokenHandle? token = null;
        var error = 0;
        // Only the token is opened while identifying: the impersonating thread reads nothing else.
        pipe.RunAsClient(() =>
        {
            if (!NativeMethods.OpenThreadToken(NativeMethods.GetCurrentThread(), NativeMethods.TokenQueryDuplicate, openAsSelf: true, out token))
                error = Marshal.GetLastPInvokeError();
        });
        // Without a token the impersonation failed, and the service would read its own account instead: refused.
        if (token is null || token.IsInvalid)
        {
            token?.Dispose();
            throw new Win32Exception(error, "Can't identify the pipe client.");
        }
        using (token)
        using (var identity = new WindowsIdentity(token.DangerousGetHandle()))
        {
            var sid = identity.User?.Value ?? throw new Win32Exception(0, "The pipe client's token names no user.");
            return new PipeClient(session, sid, new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator), processId);
        }
    }
}
