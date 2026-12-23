<#
.SYNOPSIS
    Benchmarks pure-Rust Zeroframe.exe Release profiles (release vs ci-release) for build time, size, and CLI latency.

.DESCRIPTION
    Builds Zeroframe.exe under Cargo's release and ci-release profiles, copies each binary into an isolated folder
    under %TEMP%\zeroframe-bench-<guid> (or a new/empty -OutputRoot), verifies its embedded requireAdministrator
    manifest, measures binary size (MB), and times read-only "Zeroframe.exe status" and "Zeroframe.exe plan" runs.

.PARAMETER OutputRoot
    Optional new or empty directory (not a drive root or reparse point) for benchmark outputs. Defaults to a fresh
    folder in %TEMP% that is cleaned up on exit.
#>
[CmdletBinding()]
param(
    [string]$OutputRoot
)

$ErrorActionPreference = 'Stop'
$env:DO_NOT_TRACK = '1'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'tools.ps1')
. (Join-Path $PSScriptRoot 'publish-output.ps1')

$cargoExe = Find-Cargo
Initialize-RustEnv

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
$isElevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

function Measure-CliInvocation([string]$ExePath, [string]$Arguments) {
    $child = [Diagnostics.Process]::new()
    try {
        $child.StartInfo.FileName = $ExePath
        $child.StartInfo.Arguments = $Arguments
        $child.StartInfo.WorkingDirectory = [IO.Path]::GetDirectoryName($ExePath)
        $child.StartInfo.UseShellExecute = $false
        $child.StartInfo.RedirectStandardOutput = $true
        $child.StartInfo.RedirectStandardError = $true
        $child.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
        $child.StartInfo.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
        if (-not $isElevated) {
            $child.StartInfo.EnvironmentVariables['__COMPAT_LAYER'] = 'RunAsInvoker'
        }

        $sw = [Diagnostics.Stopwatch]::StartNew()
        [void]$child.Start()
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(90000)) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
            throw "Timed out running 'Zeroframe.exe $Arguments' at $ExePath."
        }
        $sw.Stop()
        $null = $stdout.GetAwaiter().GetResult()
        $errText = $stderr.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) {
            throw "'Zeroframe.exe $Arguments' failed with exit code $($child.ExitCode): $errText"
        }
        return [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
    }
    finally {
        $child.Dispose()
    }
}

function Get-PercentileStats([double[]]$Samples) {
    $sorted = @($Samples | Sort-Object)
    $count = $sorted.Count
    if ($count -eq 0) {
        return [ordered]@{ Median = 0.0; P95 = 0.0 }
    }
    if (($count % 2) -eq 1) {
        $median = $sorted[[int][Math]::Floor($count / 2)]
    }
    else {
        $median = ($sorted[($count / 2) - 1] + $sorted[$count / 2]) / 2.0
    }
    $p95Idx = [int][Math]::Ceiling(0.95 * $count) - 1
    if ($p95Idx -lt 0) { $p95Idx = 0 }
    if ($p95Idx -ge $count) { $p95Idx = $count - 1 }
    return [ordered]@{
        Median = [Math]::Round($median, 1)
        P95    = [Math]::Round($sorted[$p95Idx], 1)
    }
}

$profiles = @(
    [ordered]@{
        Name       = 'release'
        ProfileDir = 'release'
        CargoArgs  = @('build', '--locked', '--release', '-p', 'zeroframe-app', '--bin', 'Zeroframe')
    },
    [ordered]@{
        Name       = 'ci-release'
        ProfileDir = 'ci-release'
        CargoArgs  = @('build', '--locked', '--profile', 'ci-release', '-p', 'zeroframe-app', '--bin', 'Zeroframe')
    }
)

$cleanupRoot = $false
if (-not $OutputRoot) {
    $OutputRoot = Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-bench-' + [Guid]::NewGuid().ToString('N'))
    $cleanupRoot = $true
}
else {
    $OutputRoot = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputRoot))
    if ($OutputRoot.TrimEnd('\', '/') -eq [IO.Path]::GetPathRoot($OutputRoot).TrimEnd('\', '/')) {
        throw 'A drive root is not a benchmark output folder.'
    }
    $OutputRoot = $OutputRoot.TrimEnd('\', '/')
    Assert-PublishDirectory $OutputRoot
    if ((Get-PublishItem $OutputRoot) -and (Get-ChildItem -LiteralPath $OutputRoot -Force | Select-Object -First 1)) {
        throw "$OutputRoot isn't empty. Pick a new or empty folder for -OutputRoot."
    }
}
Assert-PublishDirectory $OutputRoot

$results = [Collections.Generic.List[object]]::new()
try {
    $null = [IO.Directory]::CreateDirectory($OutputRoot)

    foreach ($p in $profiles) {
        Write-Host "== Benchmarking profile: $($p.Name)"
        $variantDir = Join-Path $OutputRoot $p.ProfileDir
        if (Get-PublishItem $variantDir) { throw "Benchmark folder already exists: $variantDir." }
        $null = [IO.Directory]::CreateDirectory($variantDir)

        $buildWatch = [Diagnostics.Stopwatch]::StartNew()
        Push-Location $root
        try {
            $argsToRun = $p.CargoArgs
            Invoke-PublishStep "Building Zeroframe.exe ($($p.Name))" { & $cargoExe @argsToRun }
        }
        finally {
            Pop-Location
        }
        $buildWatch.Stop()

        $builtExe = Join-Path $root ("target\$($p.ProfileDir)\Zeroframe.exe")
        $exeSource = Get-PublishItem $builtExe
        if (-not $exeSource -or $exeSource.PSIsContainer -or $exeSource.Length -eq 0) {
            throw "Built Zeroframe.exe is missing or empty at $builtExe."
        }

        $benchExe = Join-Path $variantDir 'Zeroframe.exe'
        [IO.File]::Copy($exeSource.FullName, $benchExe, $false)
        Assert-EmbeddedAdminManifest $benchExe

        $statusCold = Measure-CliInvocation $benchExe 'status'
        $statusWarm = [Collections.Generic.List[double]]::new()
        for ($i = 0; $i -lt 5; $i++) {
            $statusWarm.Add((Measure-CliInvocation $benchExe 'status'))
        }
        $statusStats = Get-PercentileStats $statusWarm.ToArray()

        $planFirst = Measure-CliInvocation $benchExe 'plan'
        $planWarm = [Collections.Generic.List[double]]::new()
        for ($i = 0; $i -lt 3; $i++) {
            $planWarm.Add((Measure-CliInvocation $benchExe 'plan'))
        }
        $planStats = Get-PercentileStats $planWarm.ToArray()

        $exeBytes = (Get-Item -LiteralPath $benchExe).Length
        $results.Add([ordered]@{
            Profile      = $p.Name
            BuildSec     = [Math]::Round($buildWatch.Elapsed.TotalSeconds, 1)
            ExeMb        = [Math]::Round($exeBytes / 1MB, 2)
            StatusColdMs = $statusCold
            StatusMedMs  = $statusStats.Median
            StatusP95Ms  = $statusStats.P95
            PlanFirstMs  = $planFirst
            PlanMedMs    = $planStats.Median
            PlanP95Ms    = $planStats.P95
        })
    }

    Write-Host ''
    Write-Host '## Pure-Rust Publish Benchmark Summary'
    Write-Host ''
    Write-Host '| Profile | Build (s) | Zeroframe.exe (MB) | status cold / med / p95 (ms) | plan first / med / p95 (ms) |'
    Write-Host '| --- | ---: | ---: | ---: | ---: |'
    foreach ($r in $results) {
        $statusCell = '{0:N1} / {1:N1} / {2:N1}' -f $r.StatusColdMs, $r.StatusMedMs, $r.StatusP95Ms
        $planCell = '{0:N1} / {1:N1} / {2:N1}' -f $r.PlanFirstMs, $r.PlanMedMs, $r.PlanP95Ms
        Write-Host ('| {0} | {1:N1} | {2:N2} | {3} | {4} |' -f `
            $r.Profile, $r.BuildSec, $r.ExeMb, $statusCell, $planCell)
    }
    Write-Host ''
    Write-Host 'Notes: status cold is the first run on the freshly copied binary; plan first runs after status (OS file cache warm).'
}
finally {
    if ($cleanupRoot -and (Test-Path -LiteralPath $OutputRoot -PathType Container)) {
        try {
            Remove-OwnedPublishStage $OutputRoot
        }
        catch {
            Write-Warning "Could not clean benchmark output at ${OutputRoot}: $($_.Exception.Message)"
        }
    }
}
