<#
.SYNOPSIS
    Benchmarks Zeroframe Release publish size and CLI startup latency across single-file packaging options.

.DESCRIPTION
    Benchmark harness that builds Zeroframe.App.exe (Rust + Rune) once in Release mode and benchmarks
    self-contained Zeroframe.Cli single-file variants into isolated folders under %TEMP%\zeroframe-bench-<guid>
    (or a new/empty -OutputRoot), verifies bundled CoreCLR and notices, measures uncompressed and ZIP sizes,
    and times read-only "zeroframe.exe status" and "zeroframe.exe plan" runs.

.PARAMETER IncludeReadyToRun
    Also benchmark PublishReadyToRun=true (non-composite, PublishReadyToRunComposite=false) variants with and
    without single-file compression.

.PARAMETER OutputRoot
    Optional new or empty directory (not a drive root or reparse point) for benchmark outputs. Defaults to a fresh
    folder in %TEMP% that is cleaned up on exit.
#>
[CmdletBinding()]
param(
    [switch]$IncludeReadyToRun,
    [string]$OutputRoot
)

$ErrorActionPreference = 'Stop'
$env:DO_NOT_TRACK = '1'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'tools.ps1')
. (Join-Path $PSScriptRoot 'publish-output.ps1')

$dotnetExe = Find-Dotnet
$cargoExe = Find-Cargo
Initialize-RustEnv

$sdkVersion = $null
$gitSha = $null
$prevErrorPref = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    $global:LASTEXITCODE = $null
    $sdkLines = @(& $dotnetExe --version 2>$null | ForEach-Object { ([string]$_).Trim() } | Where-Object { $_ })
    if ($LASTEXITCODE -eq 0 -and $sdkLines.Count -gt 0) {
        $sdkVersion = $sdkLines[$sdkLines.Count - 1]
    }
}
catch {
    $sdkVersion = $null
}
try {
    $ErrorActionPreference = 'Continue'
    $global:LASTEXITCODE = $null
    $gitLines = @(& git -C $root rev-parse HEAD 2>$null | ForEach-Object { ([string]$_).Trim() } | Where-Object { $_ })
    if ($LASTEXITCODE -eq 0 -and $gitLines.Count -gt 0) {
        $gitSha = $gitLines[$gitLines.Count - 1]
    }
}
catch {
    $gitSha = $null
}
finally {
    $ErrorActionPreference = $prevErrorPref
}

function Test-BenchBundledCoreClr([string]$PublishedDir, [string]$ScratchDir) {
    Assert-PublishDirectory $ScratchDir
    if (Get-PublishItem $ScratchDir) {
        Remove-OwnedPublishStage $ScratchDir
    }
    $emptyRuntime = Join-Path $ScratchDir 'empty-dotnet'
    $traceFile = Join-Path $ScratchDir 'host-trace.txt'
    $child = [Diagnostics.Process]::new()
    try {
        $null = [IO.Directory]::CreateDirectory($emptyRuntime)
        $child.StartInfo.FileName = Join-Path $PublishedDir 'zeroframe.exe'
        $child.StartInfo.Arguments = 'status'
        $child.StartInfo.WorkingDirectory = $PublishedDir
        $child.StartInfo.UseShellExecute = $false
        $child.StartInfo.RedirectStandardOutput = $true
        $child.StartInfo.RedirectStandardError = $true
        $child.StartInfo.EnvironmentVariables['DOTNET_ROOT'] = $emptyRuntime
        $child.StartInfo.EnvironmentVariables['DOTNET_ROOT_X64'] = $emptyRuntime
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACE'] = '1'
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACEFILE'] = $traceFile
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACE_VERBOSITY'] = '4'

        [void]$child.Start()
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(90000)) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
            throw "Timed out verifying bundled CoreCLR for $PublishedDir."
        }
        $outText = $stdout.GetAwaiter().GetResult()
        $null = $stderr.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0 -or $outText -notmatch '(?m)^[ \t]*Catalog:[ \t]+[1-9][0-9]* tweaks[ \t]*\r?$') {
            throw "Bundled CLI status check failed (exit code $($child.ExitCode)) in $PublishedDir."
        }
        if (-not (Test-Path -LiteralPath $traceFile -PathType Leaf)) {
            throw "Bundled CLI did not produce a .NET host trace in $PublishedDir."
        }
        $choices = @(Get-Content -LiteralPath $traceFile -Encoding UTF8 | Where-Object { $_ -like 'CoreCLR path = *' })
        if ($choices.Count -ne 1 -or $choices[0] -cne "CoreCLR path = '', CoreCLR dir = ''") {
            throw "Published CLI did not prove statically linked CoreCLR: $($choices -join '; ')."
        }
    }
    finally {
        $child.Dispose()
        if (Test-Path -LiteralPath $ScratchDir -PathType Container) {
            try {
                Remove-OwnedPublishStage $ScratchDir
            }
            catch {
                Write-Warning "Could not clean trace scratch at ${ScratchDir}: $($_.Exception.Message)"
            }
        }
    }
}

function Measure-CliInvocation([string]$PublishedDir, [string]$Arguments) {
    $child = [Diagnostics.Process]::new()
    try {
        $child.StartInfo.FileName = Join-Path $PublishedDir 'zeroframe.exe'
        $child.StartInfo.Arguments = $Arguments
        $child.StartInfo.WorkingDirectory = $PublishedDir
        $child.StartInfo.UseShellExecute = $false
        $child.StartInfo.RedirectStandardOutput = $true
        $child.StartInfo.RedirectStandardError = $true

        $sw = [Diagnostics.Stopwatch]::StartNew()
        [void]$child.Start()
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(90000)) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
            throw "Timed out running 'zeroframe.exe $Arguments' in $PublishedDir."
        }
        $sw.Stop()
        $null = $stdout.GetAwaiter().GetResult()
        $errText = $stderr.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) {
            throw "'zeroframe.exe $Arguments' failed with exit code $($child.ExitCode): $errText"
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
        P95 = [Math]::Round($sorted[$p95Idx], 1)
    }
}

$variants = [Collections.Generic.List[object]]::new()
$variants.Add([ordered]@{
    Name = 'Baseline'
    Slug = 'baseline'
    Compress = $false
    ReadyToRun = $false
})
$variants.Add([ordered]@{
    Name = 'Compressed'
    Slug = 'compressed'
    Compress = $true
    ReadyToRun = $false
})
if ($IncludeReadyToRun) {
    $variants.Add([ordered]@{
        Name = 'R2R (non-composite)'
        Slug = 'r2r'
        Compress = $false
        ReadyToRun = $true
    })
    $variants.Add([ordered]@{
        Name = 'Compressed + R2R'
        Slug = 'compressed-r2r'
        Compress = $true
        ReadyToRun = $true
    })
}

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

    # Warm the Release builds once before timing variants so Variant 1 isn't skewed by a cold Release compile.
    Push-Location $root
    try {
        Invoke-PublishStep 'Warming Release build (zeroframe-app)' {
            & $cargoExe build --locked --release -p zeroframe-app --bin zeroframe-app
        }
    }
    finally {
        Pop-Location
    }
    $builtAppExe = Join-Path $root 'target\release\zeroframe-app.exe'
    $appSource = Get-PublishItem $builtAppExe
    if (-not $appSource -or $appSource.PSIsContainer -or $appSource.Length -eq 0) {
        throw "Built zeroframe-app executable is missing or empty at $builtAppExe."
    }

    $warmArgs = @('-c', 'Release', '-r', 'win-x64', '--self-contained', '-p:DebugType=embedded', '-p:PublishDocumentationFiles=false', '--nologo')
    Invoke-PublishStep 'Warming Release build (Zeroframe.Cli)' {
        & $dotnetExe build (Join-Path $root 'src\Zeroframe.Cli\Zeroframe.Cli.csproj') @warmArgs
    }

    foreach ($v in $variants) {
        Write-Host "== Benchmarking variant: $($v.Name)"
        $variantDir = Join-Path $OutputRoot $v.Slug
        $zipPath = Join-Path $OutputRoot ($v.Slug + '.zip')
        $scratchDir = Join-Path $OutputRoot ($v.Slug + '-trace')
        if (Get-PublishItem $variantDir) { throw "Benchmark variant folder already exists: $variantDir." }
        if (Get-PublishItem $zipPath) { throw "Benchmark ZIP path already exists: $zipPath." }
        if (Get-PublishItem $scratchDir) { throw "Benchmark trace folder already exists: $scratchDir." }
        $null = [IO.Directory]::CreateDirectory($variantDir)

        $publishArgs = @(
            '-c', 'Release',
            '-r', 'win-x64',
            '--self-contained',
            '-p:DebugType=embedded',
            '-p:PublishDocumentationFiles=false',
            "-p:EnableCompressionInSingleFile=$(if ($v.Compress) { 'true' } else { 'false' })",
            "-p:PublishReadyToRun=$(if ($v.ReadyToRun) { 'true' } else { 'false' })",
            '-o', $variantDir,
            '--nologo'
        )
        if ($v.ReadyToRun) {
            $publishArgs += '-p:PublishReadyToRunComposite=false'
        }

        $pubWatch = [Diagnostics.Stopwatch]::StartNew()
        [IO.File]::Copy($appSource.FullName, (Join-Path $variantDir 'Zeroframe.App.exe'), $false)
        Invoke-PublishStep "Publishing zeroframe.exe ($($v.Name))" {
            & $dotnetExe publish (Join-Path $root 'src\Zeroframe.Cli\Zeroframe.Cli.csproj') @publishArgs
        }
        $pubWatch.Stop()

        Copy-PublishNotices $root $variantDir
        Copy-PublishDependencyNotices -Root $root -Staging $variantDir -SdkVersion $sdkVersion -GitSha $gitSha
        Copy-PublishRustNotices -Root $root -Staging $variantDir -CargoExe $cargoExe -GitSha $gitSha

        foreach ($reqFile in 'Zeroframe.App.exe', 'zeroframe.exe', 'LICENSE', 'THIRD_PARTY_NOTICES.md',
            'licenses\INVENTORY.txt', 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt', 'licenses\rust\SPDX_MANIFEST.txt') {
            if (-not (Get-PublishFile $variantDir $reqFile)) {
                throw "Variant '$($v.Name)' is missing required file: $reqFile."
            }
        }
        $loose = @(Get-ChildItem -LiteralPath $variantDir -Filter 'Zeroframe*.dll')
        if ($loose.Count -gt 0) {
            throw "Variant '$($v.Name)' emitted loose Zeroframe assemblies: $($loose.Name -join ', ')."
        }
        if (Get-PublishItem (Join-Path $variantDir 'WebView2Loader.dll')) {
            throw "Variant '$($v.Name)' emitted legacy WebView2Loader.dll."
        }
        if (Get-PublishItem (Join-Path $variantDir 'ui')) {
            throw "Variant '$($v.Name)' emitted legacy ui\ directory."
        }

        # Measure status BEFORE CoreCLR host-trace probe so its first run is cold on the new binary.
        # plan runs immediately after status, so its first run hits a warmed OS file cache and is labeled 'first'.
        $statusCold = Measure-CliInvocation $variantDir 'status'
        $statusWarm = [Collections.Generic.List[double]]::new()
        for ($i = 0; $i -lt 5; $i++) {
            $statusWarm.Add((Measure-CliInvocation $variantDir 'status'))
        }
        $statusStats = Get-PercentileStats $statusWarm.ToArray()

        $planFirst = Measure-CliInvocation $variantDir 'plan'
        $planWarm = [Collections.Generic.List[double]]::new()
        for ($i = 0; $i -lt 3; $i++) {
            $planWarm.Add((Measure-CliInvocation $variantDir 'plan'))
        }
        $planStats = Get-PercentileStats $planWarm.ToArray()

        Test-BenchBundledCoreClr $variantDir $scratchDir

        if (Get-PublishItem $zipPath) {
            throw "Benchmark ZIP path appeared unexpectedly: $zipPath."
        }
        $variantFiles = @(Get-StagedPublishFiles $variantDir | Sort-Object)
        New-PublishZip $variantDir $variantFiles $zipPath

        $appBytes = (Get-Item -LiteralPath (Join-Path $variantDir 'Zeroframe.App.exe')).Length
        $cliBytes = (Get-Item -LiteralPath (Join-Path $variantDir 'zeroframe.exe')).Length
        $folderBytes = (Get-ChildItem -LiteralPath $variantDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
        $zipBytes = (Get-Item -LiteralPath $zipPath).Length

        $results.Add([ordered]@{
            Variant = $v.Name
            PublishSec = [Math]::Round($pubWatch.Elapsed.TotalSeconds, 1)
            AppMb = [Math]::Round($appBytes / 1MB, 2)
            CliMb = [Math]::Round($cliBytes / 1MB, 2)
            FolderMb = [Math]::Round($folderBytes / 1MB, 2)
            ZipMb = [Math]::Round($zipBytes / 1MB, 2)
            StatusColdMs = $statusCold
            StatusMedMs = $statusStats.Median
            StatusP95Ms = $statusStats.P95
            PlanFirstMs = $planFirst
            PlanMedMs = $planStats.Median
            PlanP95Ms = $planStats.P95
        })
    }

    Write-Host ''
    Write-Host '## Publish Benchmark Summary'
    Write-Host ''
    Write-Host '| Variant | Publish (s) | App (MB) | CLI (MB) | Folder (MB) | ZIP (MB) | status cold / med / p95 (ms) | plan first / med / p95 (ms) |'
    Write-Host '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |'
    foreach ($r in $results) {
        $statusCell = '{0:N1} / {1:N1} / {2:N1}' -f $r.StatusColdMs, $r.StatusMedMs, $r.StatusP95Ms
        $planCell = '{0:N1} / {1:N1} / {2:N1}' -f $r.PlanFirstMs, $r.PlanMedMs, $r.PlanP95Ms
        Write-Host ('| {0} | {1:N1} | {2:N2} | {3:N2} | {4:N2} | {5:N2} | {6} | {7} |' -f `
            $r.Variant, $r.PublishSec, $r.AppMb, $r.CliMb, $r.FolderMb, $r.ZipMb, $statusCell, $planCell)
    }
    Write-Host ''
    Write-Host 'Notes: Release builds were warmed once before timing variants (Publish reflects per-variant CLI publish/bundling).'
    Write-Host '       status cold is the first run on the newly published binary; plan first runs after status (OS file cache warm).'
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
