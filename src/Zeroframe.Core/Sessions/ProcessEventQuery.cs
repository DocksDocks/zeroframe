using System.Text;

namespace Zeroframe.Core.Sessions;

/// <summary>
/// The WQL queries for the kernel's process start and stop traces (Win32_ProcessStartTrace, Win32_ProcessStopTrace) of the
/// games' image names. A name longer than <see cref="SessionCatalog.MatchLength"/> characters is matched on its first ones with
/// LIKE, since a trace's ProcessName may be cut short; the session confirms the full name in a process snapshot.
/// https://learn.microsoft.com/en-us/windows/win32/wmisdk/like-operator
/// </summary>
public static class ProcessEventQuery
{
    public const string StartClass = "Win32_ProcessStartTrace";
    public const string StopClass = "Win32_ProcessStopTrace";

    public static string Start(IEnumerable<string> exes) => Build(StartClass, exes);

    public static string Stop(IEnumerable<string> exes) => Build(StopClass, exes);

    private static string Build(string traceClass, IEnumerable<string> exes)
    {
        var conditions = exes.Select(exe => $"ProcessName LIKE '{Pattern(exe)}'").ToList();
        if (conditions.Count == 0)
            throw new ArgumentException("A process trace needs at least one image name.", nameof(exes));
        return $"SELECT * FROM {traceClass} WHERE {string.Join(" OR ", conditions)}";
    }

    /// <summary>
    /// The LIKE pattern of one image name, as a WQL string's contents: LIKE's own characters (<c>[</c>, <c>%</c>, <c>_</c>) taken
    /// literally by putting each in brackets, as Microsoft's LIKE page does for <c>_</c>, then a <c>%</c> after a name cut to
    /// <see cref="SessionCatalog.MatchLength"/>; then the string escapes Zeroframe's other WQL queries use (Wmi.Escape): a
    /// backslash before <c>\</c> and <c>'</c>.
    /// </summary>
    internal static string Pattern(string exe)
    {
        var prefix = SessionCatalog.MatchPrefix(exe);
        var pattern = new StringBuilder();
        foreach (var c in prefix)
        {
            switch (c)
            {
                case '[' or '%' or '_':
                    pattern.Append('[').Append(c).Append(']');
                    break;
                case '\\' or '\'':
                    pattern.Append('\\').Append(c);
                    break;
                default:
                    pattern.Append(c);
                    break;
            }
        }
        if (prefix.Length < exe.Length)
            pattern.Append('%');
        return pattern.ToString();
    }
}
