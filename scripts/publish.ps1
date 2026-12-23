<#
.SYNOPSIS
    Publishes Zeroframe into one folder that runs on a PC without .NET.

.DESCRIPTION
    Builds Zeroframe.App.exe (the native Rust + Rune window) and publishes zeroframe.exe (the self-contained .NET
    single-file CLI/host) for win-x64 into publish\Zeroframe alongside all required license and third-party notice
    files. Ends by running "zeroframe.exe status", which changes nothing.

    Sources:
    https://learn.microsoft.com/dotnet/core/deploying/single-file/overview
    https://learn.microsoft.com/dotnet/core/tools/dotnet-publish

.PARAMETER Output
    The folder to publish into: a new or empty one, or one this script published to. A publish lists the files it
    wrote in .zeroframe-publish, and the next one replaces only those; files you added, such as a profile.json, stay.
    A failed build or validation leaves the previous publish in place. A relative path is from the current location.
    Default: publish\Zeroframe in the repository.

.PARAMETER VerifyBundledRuntime
    Opt in to the strict CI check that the Release CLI used the statically linked CoreCLR. This depends on the .NET 10
    host trace format and does not certify a clean .NET-free machine or Release GUI startup.

.PARAMETER SkipUiBuild
    Skips building Zeroframe.App.exe with Cargo, reusing an existing target\release\zeroframe-app.exe (or
    target\ci-release\zeroframe-app.exe when -Fast is also set). Fails if that binary does not exist.

.PARAMETER NoCompress
    Disables compression of assemblies embedded inside the single-file CLI executable
    (by default publish.ps1 passes -p:EnableCompressionInSingleFile=true).

.PARAMETER Fast
    Builds zeroframe-app.exe with Cargo's ci-release profile (LTO off, 32 codegen units) instead of release.

.PARAMETER Zip
    Optional destination path for a portable ZIP archive of the published files with forward-slash relative entry names
    matching zeroframe-update's archive validator.
#>
[CmdletBinding()]
param(
    [string]$Output,
    [switch]$VerifyBundledRuntime,
    [switch]$SkipUiBuild,
    [switch]$NoCompress,
    [switch]$Fast,
    [string]$Zip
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

if ($Zip) {
    $Zip = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Zip))
    if ($Zip.TrimEnd('\', '/') -eq [IO.Path]::GetPathRoot($Zip).TrimEnd('\', '/')) {
        throw 'A drive root is not a ZIP destination.'
    }
}

. (Join-Path $PSScriptRoot 'tools.ps1')
. (Join-Path $PSScriptRoot 'publish-output.ps1')

$dotnetExe = Find-Dotnet
$cargoExe = Find-Cargo
Initialize-RustEnv

$cargoProfileDir = if ($Fast) { 'ci-release' } else { 'release' }
$builtAppExe = Join-Path $root ("target\$cargoProfileDir\zeroframe-app.exe")
if ($SkipUiBuild) {
    $existingBuiltApp = Get-PublishItem $builtAppExe
    if (-not $existingBuiltApp -or $existingBuiltApp.PSIsContainer -or $existingBuiltApp.Length -eq 0) {
        $hintCmd = if ($Fast) {
            'cargo build --locked --profile ci-release -p zeroframe-app --bin zeroframe-app'
        }
        else {
            'cargo build --locked --release -p zeroframe-app --bin zeroframe-app'
        }
        throw "SkipUiBuild was specified, but $builtAppExe does not exist. Build it first (for example, '$hintCmd') or omit -SkipUiBuild."
    }
}

# Exercise the actual Release CLI, not dotnet or a build-tree apphost. The overrides and trace belong only to this child.
function Test-PublishedCli([string]$Published, [string]$Scratch) {
    $emptyRuntime = Join-Path $Scratch 'empty-dotnet'
    $trace = Join-Path $Scratch 'host-trace.txt'
    $child = [Diagnostics.Process]::new()
    try {
        [void][IO.Directory]::CreateDirectory($emptyRuntime)
        $child.StartInfo.FileName = Join-Path $Published 'zeroframe.exe'
        $child.StartInfo.Arguments = 'status'
        $child.StartInfo.WorkingDirectory = $Published
        $child.StartInfo.UseShellExecute = $false
        $child.StartInfo.RedirectStandardOutput = $true
        $child.StartInfo.RedirectStandardError = $true
        $child.StartInfo.EnvironmentVariables['DOTNET_ROOT'] = $emptyRuntime
        $child.StartInfo.EnvironmentVariables['DOTNET_ROOT_X64'] = $emptyRuntime
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACE'] = '1'
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACEFILE'] = $trace
        $child.StartInfo.EnvironmentVariables['DOTNET_HOST_TRACE_VERBOSITY'] = '4'

        Write-Host '== Checking zeroframe.exe status with the bundled runtime'
        [void]$child.Start()
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(90000)) {
            $child.Kill()
            [void]$child.WaitForExit(5000)
            throw 'The published CLI did not finish status within 90 seconds.'
        }
        $cliOut = $stdout.GetAwaiter().GetResult()
        $cliErr = $stderr.GetAwaiter().GetResult()
        if ($cliOut) { Write-Host $cliOut.TrimEnd() }
        if ($cliErr) { Write-Host $cliErr.TrimEnd() }
        if ($child.ExitCode -ne 0 -or $cliOut -notmatch '(?m)^[ \t]*Catalog:[ \t]+[1-9][0-9]* tweaks[ \t]*\r?$') {
            throw "The published CLI did not report its managed catalog (exit code $($child.ExitCode))."
        }

        # Hostpolicy logs the CoreCLR choice immediately before creating it. An empty path and directory
        # are only usable by the static resolver: the standalone resolver requires a fully qualified DLL.
        # Pair that line with successful managed status; an empty probe or a file-presence test alone proves nothing.
        # https://github.com/dotnet/runtime/blob/v10.0.0/src/native/corehost/hostpolicy/hostpolicy.cpp
        # https://github.com/dotnet/runtime/blob/v10.0.0/src/native/corehost/hostpolicy/standalone/coreclr_resolver.cpp
        # https://github.com/dotnet/runtime/blob/v10.0.0/src/native/corehost/hostpolicy/static/coreclr_resolver.cpp
        if (-not (Test-Path -LiteralPath $trace -PathType Leaf)) {
            throw 'The published CLI did not produce a .NET host trace.'
        }
        $choices = @(Get-Content -LiteralPath $trace -Encoding UTF8 | Where-Object { $_ -like 'CoreCLR path = *' })
        if ($choices.Count -ne 1 -or $choices[0] -cne "CoreCLR path = '', CoreCLR dir = ''") {
            throw "The published CLI did not prove use of its statically linked CoreCLR: $($choices -join '; ')."
        }
        Write-Host "Bundled CLI runtime verified: $($choices[0]); managed status passed with child-only .NET roots empty."
    }
    finally {
        $child.Dispose()
        if (Test-Path -LiteralPath $trace -PathType Leaf) { Remove-Item -LiteralPath $trace }
        if (Test-Path -LiteralPath $emptyRuntime -PathType Container) { [IO.Directory]::Delete($emptyRuntime) }
        if (Test-Path -LiteralPath $Scratch -PathType Container) { [IO.Directory]::Delete($Scratch) }
    }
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

    if (-not $SkipUiBuild) {
        $cargoArgs = if ($Fast) {
            @('build', '--locked', '--profile', 'ci-release', '-p', 'zeroframe-app', '--bin', 'zeroframe-app')
        }
        else {
            @('build', '--locked', '--release', '-p', 'zeroframe-app', '--bin', 'zeroframe-app')
        }
        Push-Location $root
        try {
            Invoke-PublishStep "Building Zeroframe.App.exe ($cargoProfileDir)" { & $cargoExe @cargoArgs }
        }
        finally {
            Pop-Location
        }
    }

    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($builtAppExe))
    $appSource = Get-PublishItem $builtAppExe
    if (-not $appSource -or $appSource.PSIsContainer -or $appSource.Length -eq 0) {
        throw "Built zeroframe-app executable is missing or empty at $builtAppExe."
    }
    $null = Get-PublishFile $staging 'Zeroframe.App.exe'
    [IO.File]::Copy($appSource.FullName, (Join-Path $staging 'Zeroframe.App.exe'), $false)

    # DebugType=embedded keeps the symbols inside the assemblies, so no .pdb files sit next to the exe; nor do the
    # packages' XML API docs. Single-file compression is enabled by default unless -NoCompress is passed.
    $publish = @('-c', 'Release', '-r', 'win-x64', '--self-contained', '-p:DebugType=embedded', '-p:PublishDocumentationFiles=false',
        '-o', $staging, '--nologo')
    if (-not $NoCompress) {
        $publish += '-p:EnableCompressionInSingleFile=true'
    }
    Invoke-PublishStep 'Publishing zeroframe.exe' { & $dotnetExe publish (Join-Path $root 'src\Zeroframe.Cli\Zeroframe.Cli.csproj') @publish }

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

    Copy-PublishNotices $root $staging
    Copy-PublishDependencyNotices -Root $root -Staging $staging -SdkVersion $sdkVersion -GitSha $gitSha
    Copy-PublishRustNotices -Root $root -Staging $staging -CargoExe $cargoExe -GitSha $gitSha

    foreach ($file in 'Zeroframe.App.exe', 'zeroframe.exe', 'LICENSE', 'THIRD_PARTY_NOTICES.md',
        'licenses\INVENTORY.txt', 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt', 'licenses\rust\SPDX_MANIFEST.txt') {
        $stagedItem = Get-PublishFile $staging $file
        if (-not $stagedItem -or $stagedItem.Length -eq 0) {
            throw "The publish has no $file."
        }
    }
    $rustLicensesDir = Get-PublishItem (Join-Path $staging 'licenses\rust')
    if (-not $rustLicensesDir -or -not $rustLicensesDir.PSIsContainer) {
        throw 'The publish has no licenses\rust\ directory.'
    }

    # Zeroframe's own assemblies belong inside zeroframe.exe; legacy WebView2 / ui\ artifacts must not ship.
    $loose = @(Get-ChildItem -LiteralPath $staging -Filter 'Zeroframe*.dll')
    if ($loose.Count -gt 0) {
        throw "Not bundled into one file: $($loose.Name -join ', ')."
    }
    if (Get-PublishItem (Join-Path $staging 'WebView2Loader.dll')) {
        throw 'Unexpected legacy WebView2Loader.dll found in publish output.'
    }
    if (Get-PublishItem (Join-Path $staging 'ui')) {
        throw 'Unexpected legacy ui\ directory found in publish output.'
    }

    $null = @(Get-StagedPublishFiles $staging)
    if ($VerifyBundledRuntime) {
        Test-PublishedCli $staging (Join-Path $stageRoot 'cli-check')
    }
    else {
        Invoke-PublishStep 'Starting zeroframe.exe status' { & (Join-Path $staging 'zeroframe.exe') status }
    }
    $written = @(Complete-StagedPublish $Output $staging $backup ([ref]$keepBackup))

    if ($Zip) {
        Write-Host "== Creating ZIP archive $Zip"
        New-PublishZip $Output $written $Zip
    }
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

$megabytes = [Math]::Round(($written | ForEach-Object { (Get-Item -LiteralPath (Join-Path $Output $_)).Length } | Measure-Object -Sum).Sum / 1MB)
Write-Host ''
Write-Host "Published $($written.Count) files ($megabytes MB) to $Output"
Get-ChildItem -LiteralPath $Output | ForEach-Object {
    if ($_.PSIsContainer) { "  $($_.Name)\" } else { '  {0,-34} {1,6:N1} MB' -f $_.Name, ($_.Length / 1MB) }
}
if ($Zip) {
    $zipMb = (Get-Item -LiteralPath $Zip).Length / 1MB
    $zipHash = (Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash
    Write-Host ('Created ZIP archive: {0} ({1:N1} MB)' -f $Zip, $zipMb)
    Write-Host ('  SHA-256: {0}' -f $zipHash)
}
Write-Host 'Zeroframe.App.exe asks for admin rights when it starts; zeroframe.exe runs from any terminal.'
