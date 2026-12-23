#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Checks undo-check.ps1 baseline validation without running Zeroframe or changing Windows.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$undo = Join-Path $PSScriptRoot 'undo-check.ps1'
$temp = Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-undo-preflight-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($temp)
$stub = Join-Path $temp 'stub.ps1'
$baseline = Join-Path $temp 'baseline.json'
$missing = Join-Path $temp 'missing.json'
$marker = Join-Path $temp 'operations.txt'
$oldMarker = $env:ZEROFRAME_UNDO_TEST_MARKER
$oldEncoding = [Console]::OutputEncoding
$utf8NoBom = [Text.UTF8Encoding]::new($false)
try {
    $env:ZEROFRAME_UNDO_TEST_MARKER = $marker
    $stubText = @'
# Deliberately stop after recording the first command; this script can never perform an undo.
[IO.File]::WriteAllText($env:ZEROFRAME_UNDO_TEST_MARKER, ($args -join ' '), [Text.UTF8Encoding]::new($false))
exit 41
'@
    [IO.File]::WriteAllText($stub, $stubText, $utf8NoBom)

    function Check-Baseline([string]$Label, [hashtable]$Options, [string]$ExpectedError, [bool]$ShouldInvoke) {
        if (Test-Path -LiteralPath $marker) { Remove-Item -LiteralPath $marker }
        $caught = $null
        try { & $undo -Zeroframe $stub -OutDir $temp @Options } catch { $caught = $_ }
        if (-not $caught -or $caught.Exception.Message -notlike $ExpectedError) {
            throw "${Label}: wrong error: $caught"
        }
        $invoked = Test-Path -LiteralPath $marker
        if ($invoked -ne $ShouldInvoke) { throw "${Label}: unexpectedly reached or missed the CLI boundary." }
        if ($invoked -and (Get-Content -LiteralPath $marker -Raw).Trim() -ne 'operations') {
            throw "${Label}: expected only the read-only operations command."
        }
    }

    Check-Baseline 'missing' @{ Baseline = $missing } '*missing.json*' $false
    [IO.File]::WriteAllText($baseline, '{ invalid }', $utf8NoBom)
    Check-Baseline 'malformed' @{ Baseline = $baseline } '*' $false
    [IO.File]::WriteAllText($baseline, '[]', $utf8NoBom)
    Check-Baseline 'array' @{ Baseline = $baseline } '*JSON snapshot object*' $false

    $row = @{ key = 'registry:HKCU\Software\Fixture\Name'; value = '(absent)' }
    $snapshot = @{ computer = $env:COMPUTERNAME + '-other'; taken = '2026-11-24T18:25:00.0000000-03:00'; values = @($row) }
    function Write-Fixture {
        [IO.File]::WriteAllText($baseline, (ConvertTo-Json -Depth 3 -InputObject $snapshot), $utf8NoBom)
    }
    Write-Fixture
    Check-Baseline 'other computer' @{ Baseline = $baseline } '*snapshot from this Windows PC*' $false
    $snapshot.computer = $env:COMPUTERNAME
    $snapshot.values = @()
    Write-Fixture
    Check-Baseline 'no entries' @{ Baseline = $baseline } '*nonempty snapshot*' $false
    $snapshot.values = @($row, $row)
    Write-Fixture
    Check-Baseline 'duplicate entries' @{ Baseline = $baseline } '*invalid or duplicate snapshot entry*' $false
    $snapshot.values = @(@{ key = $row.key; value = $null })
    Write-Fixture
    Check-Baseline 'invalid value' @{ Baseline = $baseline } '*invalid or duplicate snapshot entry*' $false
    $snapshot.values = @($row)
    Write-Fixture
    Check-Baseline 'conflicting options' @{ Baseline = $baseline; SnapshotOnly = $true } '*cannot be used with -SnapshotOnly*' $false
    Check-Baseline 'conflicting fail-on-diff' @{ SnapshotOnly = $true; FailOnDiff = $true } '*-FailOnDiff cannot be used with -SnapshotOnly*' $false
    Check-Baseline 'valid' @{ Baseline = $baseline } '*operations failed (exit code 41)*' $true
    Check-Baseline 'valid with yes and fail-on-diff' @{ Baseline = $baseline; Yes = $true; FailOnDiff = $true } '*operations failed (exit code 41)*' $true
    Check-Baseline 'plain undo' @{} '*operations failed (exit code 41)*' $true
    Write-Host 'Undo baseline preflight: twelve cases passed; the real CLI was not started.'
}
finally {
    $env:ZEROFRAME_UNDO_TEST_MARKER = $oldMarker
    [Console]::OutputEncoding = $oldEncoding
    foreach ($path in $stub, $baseline, $marker) {
        if (Test-Path -LiteralPath $path -PathType Leaf) { Remove-Item -LiteralPath $path }
    }
    [IO.Directory]::Delete($temp)
}

# The CLI stand-in intentionally exits 41; do not let the workflow shell forward its status.
exit 0
