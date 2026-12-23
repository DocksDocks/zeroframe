<#
.SYNOPSIS
    Runs the checks CI runs, in the same order, and stops at the first one that fails.

.DESCRIPTION
    Pure-Rust gates: formatting check, clippy with warnings as errors, embedded Rust notices check, workspace tests,
    and Zeroframe.exe builds (Debug and/or Release). CI's check steps run this script, so a pass here is a pass there,
    except for what only CI's elevated, clean runner shows.

    A full run (Configuration=Both, no -Package or -Filter) on a checkout with nothing uncommitted records the commit's
    tree in the repository's git folder; scripts\land.ps1 merges only a tree recorded that way.

.PARAMETER Configuration
    Debug, Release or Both (the default). Controls which Zeroframe.exe binary configurations are built.

.PARAMETER Package
    Optional Cargo workspace package name to test instead of the whole workspace, e.g. "zeroframe-core".

.PARAMETER Filter
    Optional cargo test name filter, for a quick loop, e.g. "engine".

.PARAMETER LowPriority
    Runs everything at Idle CPU priority, for when someone is playing on this PC.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gates.ps1 -Configuration Debug -Package zeroframe-core -Filter engine
#>
[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release', 'Both')]
    [string]$Configuration = 'Both',
    [string]$Package,
    [string]$Filter,
    [switch]$LowPriority
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'tools.ps1')
$root = Split-Path -Parent $PSScriptRoot
$full = ($Configuration -eq 'Both') -and -not $Package -and -not $Filter
$onCi = $env:GITHUB_ACTIONS -eq 'true'
$StepTimes = @()
$total = [Diagnostics.Stopwatch]::StartNew()

# Suppress telemetry and automatic update network checks during local/CI test runs.
$env:DO_NOT_TRACK = '1'
if ($LowPriority) {
    Set-LowPriority
}

$cargoExe = Find-Cargo
Initialize-RustEnv
$noticesScript = Join-Path $PSScriptRoot 'update-rust-notices.ps1'
$psExe = Join-Path $PSHOME 'powershell.exe'
if (-not (Test-Path -LiteralPath $psExe -PathType Leaf)) { $psExe = 'powershell.exe' }

Push-Location $root
try {
    Invoke-Step 'Check Rust formatting' { & $cargoExe fmt --all -- --check } `
        'Run "cargo fmt --all" from the repository root to format Rust sources.'
    Invoke-Step 'Lint Rust (clippy)' { & $cargoExe clippy --locked --workspace --all-targets -- -D warnings }
    Invoke-Step 'Check Rust notices' { & $psExe -NoProfile -ExecutionPolicy Bypass -File $noticesScript -Check } `
        'Run "powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1" to update assets\licenses\RUST_NOTICES.txt.'

    $testArgs = @('test', '--locked')
    if ($Package) {
        $testArgs += @('-p', $Package)
    }
    else {
        $testArgs += '--workspace'
    }
    if ($Filter) {
        $testArgs += $Filter
    }
    $testTitle = if ($Package) { "Test Rust ($Package)" } else { 'Test Rust workspace' }
    Invoke-Step $testTitle { & $cargoExe @testArgs }

    if ($Configuration -eq 'Debug' -or $Configuration -eq 'Both') {
        Invoke-Step 'Build Zeroframe (Debug)' { & $cargoExe build --locked -p zeroframe-app --bin Zeroframe }
    }
    if ($Configuration -eq 'Release' -or $Configuration -eq 'Both') {
        Invoke-Step 'Build Zeroframe (Release)' { & $cargoExe build --locked --release -p zeroframe-app --bin Zeroframe }
    }
}
finally {
    Pop-Location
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
