<#
.SYNOPSIS
    Runs the checks CI runs, in the same order, and stops at the first one that fails.

.DESCRIPTION
    UI (Rust + Rune): formatting check, clippy with warnings as errors, workspace tests, and zeroframe-app builds
    (Debug and/or Release). .NET: Debug and Release builds with warnings as errors, then the tests. CI's check steps
    run this script, so a pass here is a pass there, except for what only CI's elevated, clean runner shows.

    A full run (no -Ui, -Dotnet, -Configuration or -Filter) on a checkout with nothing uncommitted records the commit's
    tree in the repository's git folder; scripts\land.ps1 merges only a tree recorded that way. The .NET build servers
    are stopped at the end, so nothing stays in memory.

.PARAMETER Ui
    Only the Rust + Rune UI checks and builds.

.PARAMETER Dotnet
    Only the .NET builds and tests.

.PARAMETER Configuration
    Debug, Release or Both (the default). The .NET tests run on the Debug build, or on Release when only Release is built.

.PARAMETER Filter
    A dotnet test --filter expression, for a quick loop, e.g. "FullyQualifiedName~Engine".

.PARAMETER LowPriority
    Runs everything at Idle CPU priority and without .NET build servers, for when someone is playing on this PC.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1 -Dotnet -Configuration Debug -Filter "FullyQualifiedName~Engine"
#>
[CmdletBinding()]
param(
    [switch]$Ui,
    [switch]$Dotnet,
    [ValidateSet('Debug', 'Release', 'Both')]
    [string]$Configuration = 'Both',
    [string]$Filter,
    [switch]$LowPriority
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'tools.ps1')
$root = Split-Path -Parent $PSScriptRoot
$runUi = $Ui -or -not $Dotnet
$runDotnet = $Dotnet -or -not $Ui
$full = $runUi -and $runDotnet -and $Configuration -eq 'Both' -and -not $Filter
$onCi = $env:GITHUB_ACTIONS -eq 'true'
$StepTimes = @()
$total = [Diagnostics.Stopwatch]::StartNew()

# Suppress telemetry and automatic update network checks during local/CI test runs.
$env:DO_NOT_TRACK = '1'
$servers = @()
if ($LowPriority) {
    Set-LowPriority
    $servers = @('--disable-build-servers')
}

try {
    if ($runUi) {
        $cargoExe = Find-Cargo
        Initialize-RustEnv
        Push-Location $root
        try {
            Invoke-Step 'Check Rust formatting' { & $cargoExe fmt --all -- --check } `
                'Run "cargo fmt --all" from the repository root to format Rust sources.'
            Invoke-Step 'Lint Rust (clippy)' { & $cargoExe clippy --locked --workspace --all-targets -- -D warnings }
            Invoke-Step 'Test Rust workspace' { & $cargoExe test --locked --workspace }
            if ($Configuration -eq 'Debug' -or $Configuration -eq 'Both') {
                Invoke-Step 'Build Rust UI (Debug)' { & $cargoExe build --locked -p zeroframe-app --bin zeroframe-app }
            }
            if ($Configuration -eq 'Release' -or $Configuration -eq 'Both') {
                Invoke-Step 'Build Rust UI (Release)' { & $cargoExe build --locked --release -p zeroframe-app --bin zeroframe-app }
            }
        }
        finally {
            Pop-Location
        }
    }

    if ($runDotnet) {
        # Not $dotnet: PowerShell names ignore case, so that would be the -Dotnet switch.
        $dotnetExe = Find-Dotnet
        $solution = Join-Path $root 'Zeroframe.slnx'
        # @() around the if: PowerShell unrolls a one-item array an if returns, and [0] of the string is its first letter.
        $configurations = @(if ($Configuration -eq 'Both') { 'Debug', 'Release' } else { $Configuration })
        foreach ($c in $configurations) {
            Invoke-Step "Build ($c)" { & $dotnetExe build $solution -c $c -warnaserror -nologo @servers }
        }
        $test = @('test', $solution, '-c', $configurations[0], '--no-build', '-nologo')
        if ($Filter) { $test += @('--filter', $Filter) }
        Invoke-Step "Test ($($configurations[0]))" { & $dotnetExe @test }
    }
}
finally {
    if ($runDotnet -and -not $onCi) {
        & (Find-Dotnet) build-server shutdown *> $null
    }
}

Write-Host ''
$StepTimes | ForEach-Object { Write-Host "  $_" }
Write-Host ('All checks passed in {0:N0} s.' -f $total.Elapsed.TotalSeconds)

if ($full -and -not $onCi) {
    $uncommitted = & git -C $root status --porcelain
    if ($uncommitted) {
        Write-Host 'Not recorded for land.ps1: this checkout has uncommitted changes, so the checks didn''t run on a commit.'
    }
    else {
        $tree = & git -C $root rev-parse 'HEAD^{tree}'
        $commit = & git -C $root rev-parse HEAD
        $folder = Get-GatesFolder $root
        New-Item -ItemType Directory -Force $folder | Out-Null
        [IO.File]::WriteAllText((Join-Path $folder $tree), "$commit $([DateTime]::Now.ToString('s'))`n", [Text.UTF8Encoding]::new($false))
        Write-Host "Recorded tree $tree (commit $commit) for land.ps1."
    }
}
