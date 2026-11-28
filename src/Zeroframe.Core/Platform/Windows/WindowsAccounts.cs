using System.Diagnostics;
using System.Security.Principal;
using Zeroframe.Core.Engine;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Whether this process runs as another account than the user signed in to its session: its token's user against the
/// session's, from Remote Desktop Services (<see cref="WindowsConsoleUser.UserSid"/>). Only this process and its session are
/// read.
/// </summary>
public static class WindowsAccounts
{
    public static OtherAccount? OtherAccount()
    {
        using var identity = WindowsIdentity.GetCurrent();
        if (identity.User is not { } user)
            return null;
        using var self = Process.GetCurrentProcess();
        var session = (uint)self.SessionId;
        return Find(user.Value, identity.Name, () => new WindowsConsoleUser().UserSid(session), Name);
    }

    /// <summary>
    /// The other account, from the session user's SID (<paramref name="sessionSid"/>) and how Windows names it. Looking either
    /// up can fail, with a broken trust to the PC's domain say (IdentityReference.Translate's SystemException): that counts as
    /// Windows not saying who is signed in, as before Zeroframe compared the two, so the app and the CLI still start.
    /// </summary>
    internal static OtherAccount? Find(string processSid, string processName, Func<string?> sessionSid, Func<string, string> name)
    {
        string? signedIn;
        try
        {
            signedIn = sessionSid();
        }
        catch (SystemException e) when (e is not OutOfMemoryException)
        {
            return null;
        }
        return Engine.OtherAccount.Find(processSid, processName, signedIn, signedIn is null ? null : name(signedIn));
    }

    /// <summary>The account's name as Windows writes it ("PC\name"); its SID when Windows can't name it.</summary>
    private static string Name(string sid)
    {
        try
        {
            return new SecurityIdentifier(sid).Translate(typeof(NTAccount)).Value;
        }
        catch (SystemException e) when (e is not OutOfMemoryException)
        {
            return sid;
        }
    }
}
