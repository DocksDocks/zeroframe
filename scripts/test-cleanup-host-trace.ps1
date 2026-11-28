[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'cleanup-host-trace.ps1')
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-trace-fixture-' + [Guid]::NewGuid().ToString('N'))
$emptyRuntime = Join-Path $scratch 'empty-dotnet'
$trace = Join-Path $scratch 'host-trace.txt'
[void][IO.Directory]::CreateDirectory($emptyRuntime)
try {
    # A real Windows share violation: no delete sharing until the fixture releases this handle.
    $held = [IO.File]::Open($trace, [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, [IO.FileShare]::Read)
    try {
        $warnings = @(Remove-HostedGuiTrace -Scratch $scratch -Attempts 2 -DelayMilliseconds 1 3>&1)
        if (-not [IO.File]::Exists($trace) -or $warnings.Count -ne 1 -or
            $warnings[0].Message -notlike '*outside the package*') {
            throw 'A locked test trace must be left outside the package with a warning.'
        }
    }
    finally {
        $held.Dispose()
    }
    Remove-HostedGuiTrace -Scratch $scratch
    if ([IO.Directory]::Exists($scratch)) { throw 'An unlocked trace directory must be removed.' }

    # A missing scratch directory (e.g. an earlier setup failure) needs no cleanup.
    Remove-HostedGuiTrace -Scratch $scratch
    Write-Host 'Hosted GUI trace cleanup: lock, release, and absent cases passed.'
}
finally {
    if ([IO.File]::Exists($trace)) { [IO.File]::Delete($trace) }
    if ([IO.Directory]::Exists($emptyRuntime)) { [IO.Directory]::Delete($emptyRuntime) }
    if ([IO.Directory]::Exists($scratch)) { [IO.Directory]::Delete($scratch) }
}
