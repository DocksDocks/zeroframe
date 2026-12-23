<#
.SYNOPSIS
    Publishes Zeroframe as a single portable Zeroframe.exe.

.DESCRIPTION
    Verifies assets\licenses\RUST_NOTICES.txt against Cargo's locked dependency graph, builds the native Rust
    Zeroframe.exe binary (desktop UI + CLI + embedded third-party notices), verifies its embedded requireAdministrator
    manifest, runs read-only "Zeroframe.exe status" and "Zeroframe.exe licenses" smoke checks on the staged binary,
    and atomically swaps Zeroframe.exe into publish\Zeroframe (or -Output).

.PARAMETER Output
    The folder to publish into: a new or empty one, or one this script published to. A publish lists the files it
    wrote in .zeroframe-publish, and the next one replaces only those; files you added, such as a profile.json, stay.
    A failed build or validation leaves the previous publish in place. A relative path is from the current location.
    Default: publish\Zeroframe in the repository.

.PARAMETER Fast
    Builds Zeroframe.exe with Cargo's ci-release profile (LTO off, 32 codegen units) instead of release.

.PARAMETER SkipBuild
    Skips building Zeroframe.exe with Cargo, reusing an existing target\release\Zeroframe.exe (or
    target\ci-release\Zeroframe.exe when -Fast is also set). Fails if that binary does not exist.
#>
[CmdletBinding()]
param(
    [string]$Output,
    [switch]$Fast,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$env:DO_NOT_TRACK = '1'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Output) {
    $Output = Join-Path $root 'publish\Zeroframe'
}
# From the PowerShell location: Windows PowerShell doesn't move [Environment]::CurrentDirectory, which GetFullPath uses,
# when cd changes folder.
$Output = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output))
if ($Output.TrimEnd('\', '/') -eq [IO.Path]::GetPathRoot($Output).TrimEnd('\', '/')) {
    throw 'A drive root is not a publish folder.'
}
$Output = $Output.TrimEnd('\', '/')

. (Join-Path $PSScriptRoot 'tools.ps1')
. (Join-Path $PSScriptRoot 'publish-output.ps1')

$cargoExe = Find-Cargo
Initialize-RustEnv

$noticesScript = Join-Path $PSScriptRoot 'update-rust-notices.ps1'
$psExe = Join-Path $PSHOME 'powershell.exe'
if (-not (Test-Path -LiteralPath $psExe -PathType Leaf)) { $psExe = 'powershell.exe' }

$cargoProfileDir = if ($Fast) { 'ci-release' } else { 'release' }
$builtExe = Join-Path $root ("target\$cargoProfileDir\Zeroframe.exe")
if ($SkipBuild) {
    $existingBuilt = Get-PublishItem $builtExe
    if (-not $existingBuilt -or $existingBuilt.PSIsContainer -or $existingBuilt.Length -eq 0) {
        $hintCmd = if ($Fast) {
            'cargo build --locked --profile ci-release -p zeroframe-app --bin Zeroframe'
        }
        else {
            'cargo build --locked --release -p zeroframe-app --bin Zeroframe'
        }
        throw "SkipBuild was specified, but $builtExe does not exist. Build it first (for example, '$hintCmd') or omit -SkipBuild."
    }
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
$isElevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

# Runs a read-only CLI command on the staged Release exe via [Diagnostics.Process] so PowerShell blocks cleanly
# on windows_subsystem = "windows" and captures UTF-8 stdout/stderr. Sets child-only __COMPAT_LAYER=RunAsInvoker
# when the caller is unelevated so requireAdministrator does not trigger a UAC prompt during read-only smoke checks.
function Invoke-StagedCli([string]$ExePath, [string]$Arguments) {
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
        [void]$child.Start()
        $stdoutTask = $child.StandardOutput.ReadToEndAsync()
        $stderrTask = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(90000)) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
            throw "Staged 'Zeroframe.exe $Arguments' did not finish within 90 seconds."
        }
        return [ordered]@{
            ExitCode = $child.ExitCode
            StdOut   = $stdoutTask.GetAwaiter().GetResult()
            StdErr   = $stderrTask.GetAwaiter().GetResult()
        }
    }
    finally {
        $child.Dispose()
    }
}

Invoke-PublishStep 'Checking embedded Rust notices' {
    & $psExe -NoProfile -ExecutionPolicy Bypass -File $noticesScript -Check
}

# A sibling staging directory keeps the final moves on the same volume as the output. The lock
# serializes this script for one output. Close a running copy of Zeroframe before republishing.
$parent = [IO.Path]::GetDirectoryName($Output)
Assert-PublishDirectory $parent
$null = [IO.Directory]::CreateDirectory($parent)
$lockPath = Join-Path $parent ('.' + [IO.Path]::GetFileName($Output) + '.zeroframe-publish.lock')
$lock = [IO.File]::Open($lockPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
$stageRoot = $null
$keepBackup = $false
try {
    $null = @(Get-PreviousPublish $Output)
    $stageName = Join-Path $parent ('.zeroframe-stage-' + [Guid]::NewGuid().ToString('N'))
    if (Get-PublishItem $stageName) { throw "Staging path already exists: $stageName." }
    $null = [IO.Directory]::CreateDirectory($stageName)
    $stageRoot = $stageName
    $staging = Join-Path $stageRoot 'new'
    $backup = Join-Path $stageRoot 'previous'
    $null = [IO.Directory]::CreateDirectory($staging)
    $null = [IO.Directory]::CreateDirectory($backup)

    if (-not $SkipBuild) {
        $cargoArgs = if ($Fast) {
            @('build', '--locked', '--profile', 'ci-release', '-p', 'zeroframe-app', '--bin', 'Zeroframe')
        }
        else {
            @('build', '--locked', '--release', '-p', 'zeroframe-app', '--bin', 'Zeroframe')
        }
        Push-Location $root
        try {
            Invoke-PublishStep "Building Zeroframe.exe ($cargoProfileDir)" { & $cargoExe @cargoArgs }
        }
        finally {
            Pop-Location
        }
    }

    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($builtExe))
    $exeSource = Get-PublishItem $builtExe
    if (-not $exeSource -or $exeSource.PSIsContainer -or $exeSource.Length -eq 0) {
        throw "Built Zeroframe executable is missing or empty at $builtExe."
    }

    $stagedExe = Join-Path $staging 'Zeroframe.exe'
    $null = Get-PublishFile $staging 'Zeroframe.exe'
    [IO.File]::Copy($exeSource.FullName, $stagedExe, $false)

    Write-Host '== Verifying embedded requireAdministrator manifest'
    Assert-EmbeddedAdminManifest $stagedExe

    Write-Host '== Checking staged Zeroframe.exe status'
    $statusResult = Invoke-StagedCli $stagedExe 'status'
    if ($statusResult.StdOut) { Write-Host $statusResult.StdOut.TrimEnd() }
    if ($statusResult.StdErr) { Write-Host $statusResult.StdErr.TrimEnd() }
    if ($statusResult.ExitCode -ne 0 -or $statusResult.StdOut -notmatch '(?m)^[ \t]*Catalog:[ \t]+[1-9][0-9]* tweaks[ \t]*\r?$') {
        throw "Staged Zeroframe.exe status did not report its catalog (exit code $($statusResult.ExitCode))."
    }

    Write-Host '== Checking staged Zeroframe.exe licenses'
    $licensesResult = Invoke-StagedCli $stagedExe 'licenses'
    if ($licensesResult.StdErr) { Write-Host $licensesResult.StdErr.TrimEnd() }
    if ($licensesResult.ExitCode -ne 0 -or [string]::IsNullOrWhiteSpace($licensesResult.StdOut)) {
        throw "Staged Zeroframe.exe licenses failed or produced empty output (exit code $($licensesResult.ExitCode))."
    }
    Write-Host ("Embedded notices verified ({0:N0} chars)." -f $licensesResult.StdOut.Length)

    $stagedFiles = @(Get-StagedPublishFiles $staging)
    if ($stagedFiles.Count -ne 1 -or $stagedFiles[0] -cne 'Zeroframe.exe') {
        throw "Expected only Zeroframe.exe in staged output, found: $($stagedFiles -join ', ')."
    }

    $written = @(Complete-StagedPublish $Output $staging $backup ([ref]$keepBackup))
}
finally {
    try {
        if ($stageRoot -and -not $keepBackup) { Remove-OwnedPublishStage $stageRoot }
    }
    catch { Write-Warning "Could not clean publish staging at ${stageRoot}: $($_.Exception.Message)" }
    finally {
        $lock.Dispose()
        try { [IO.File]::Delete($lockPath) }
        catch { Write-Warning "Could not remove publish lock at ${lockPath}: $($_.Exception.Message)" }
    }
}

$publishedExe = Join-Path $Output 'Zeroframe.exe'
$exeBytes = (Get-Item -LiteralPath $publishedExe).Length
$exeMb = $exeBytes / 1MB
$exeHash = (Get-FileHash -LiteralPath $publishedExe -Algorithm SHA256).Hash
Write-Host ''
Write-Host ('Published {0} ({1:N2} MB)' -f $publishedExe, $exeMb)
Write-Host ('  SHA-256: {0}' -f $exeHash)
Write-Host 'Zeroframe.exe requests admin rights when launched; run from an elevated terminal for CLI commands.'
