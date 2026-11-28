using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The console's session and its user, from Remote Desktop Services' session calls: WTSGetActiveConsoleSessionId,
/// WTSQuerySessionInformationW (user and domain, turned into a SID) and WTSEnumerateSessionsW. Only sessions are listed,
/// never processes, and no user token is taken (WTSQueryUserToken would need SeTcbPrivilege).
/// https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-wtsgetactiveconsolesessionid
/// https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/nf-wtsapi32-wtsquerysessioninformationw
/// https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/nf-wtsapi32-wtsenumeratesessionsw
/// </summary>
public sealed class WindowsConsoleUser : IConsoleUser
{
    public uint? ConsoleSessionId() => NativeMethods.WTSGetActiveConsoleSessionId() is var id && id != NativeMethods.NoConsoleSession ? id : null;

    public string? UserSid(uint sessionId)
    {
        if (Query(sessionId, NativeMethods.WtsUserName) is not { Length: > 0 } user)
            return null;
        var domain = Query(sessionId, NativeMethods.WtsDomainName);
        try
        {
            var account = string.IsNullOrEmpty(domain) ? new NTAccount(user) : new NTAccount(domain, user);
            return ((SecurityIdentifier)account.Translate(typeof(SecurityIdentifier))).Value;
        }
        catch (IdentityNotMappedException)
        {
            return null;
        }
    }

    public unsafe IReadOnlyList<uint> SignedInSessions()
    {
        if (!NativeMethods.WTSEnumerateSessions(NativeMethods.WtsCurrentServer, 0, 1, out var buffer, out var count))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), "Can't list the sessions signed in to Windows.");
        try
        {
            var sessions = new ReadOnlySpan<NativeMethods.WtsSessionInfo>((void*)buffer, (int)count);
            var signedIn = new List<uint>();
            foreach (var session in sessions)
            {
                if (session.SessionId != 0 && session.State != NativeMethods.WtsListen
                    && SignedIn(session.SessionId, session.State, Query(session.SessionId, NativeMethods.WtsUserName)))
                    signedIn.Add(session.SessionId);
            }
            return signedIn;
        }
        finally
        {
            NativeMethods.WTSFreeMemory(buffer);
        }
    }

    /// <summary>
    /// A user is in the session, whatever its connection: WTSDisconnected is a user "signed in but not actively connected"
    /// (switched away from, or at the lock screen), whose games still run. Session 0, where services run, and a listener never
    /// count; a session at the sign-in screen has no user name.
    /// https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/ne-wtsapi32-wts_connectstate_class
    /// </summary>
    internal static bool SignedIn(uint sessionId, int state, string? user) =>
        sessionId != 0 && state != NativeMethods.WtsListen && !string.IsNullOrEmpty(user);

    /// <summary>A string the session has; null when Windows doesn't say.</summary>
    private static string? Query(uint sessionId, int infoClass)
    {
        if (!NativeMethods.WTSQuerySessionInformation(NativeMethods.WtsCurrentServer, sessionId, infoClass, out var buffer, out _))
            return null;
        try
        {
            return Marshal.PtrToStringUni(buffer);
        }
        finally
        {
            NativeMethods.WTSFreeMemory(buffer);
        }
    }
}
