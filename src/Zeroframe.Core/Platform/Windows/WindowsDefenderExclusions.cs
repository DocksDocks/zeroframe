namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Defender's path exclusions through the Defender cmdlets. Add-MpPreference and Remove-MpPreference change only the
/// paths they're given; Set-MpPreference would replace the whole list, so it's never used.
/// </summary>
public sealed class WindowsDefenderExclusions(bool elevated) : IDefenderExclusions
{
    // What Get-MpPreference lists in place of the exclusions when the caller does not have permission to see them.
    private const string HiddenMarker = "N/A";

    private IReadOnlyList<string>? _paths;

    public IReadOnlyList<string> GetPaths()
    {
        if (_paths is not null)
            return _paths;
        if (!elevated)
            throw new UnauthorizedAccessException("Defender shows its exclusions only to admins.");
        var paths = PowerShellRunner.RunJson<string[]>(
            "ConvertTo-Json -Compress -InputObject @((Get-MpPreference).ExclusionPath | Where-Object { $_ })");
        // HideExclusionsFromLocalAdmins (Defender CSP) hides them from admins too.
        if (paths.Any(p => p.StartsWith(HiddenMarker, StringComparison.Ordinal)))
            throw new InvalidOperationException("Defender hides its exclusions on this PC.");
        return _paths = paths;
    }

    public void AddPath(string path)
    {
        try
        {
            PowerShellRunner.Run($"Add-MpPreference -ExclusionPath {PowerShellRunner.Quote(path)}");
        }
        finally
        {
            _paths = null;
        }
    }

    public void RemovePath(string path)
    {
        try
        {
            PowerShellRunner.Run($"Remove-MpPreference -ExclusionPath {PowerShellRunner.Quote(path)}");
        }
        finally
        {
            _paths = null;
        }
    }
}
