<#
.SYNOPSIS
    Publishes Zeroframe into one folder that runs on a PC without .NET.

.DESCRIPTION
    Builds the UI, then publishes Zeroframe.App.exe (the window) and zeroframe.exe (the command line) for win-x64,
    self-contained and as single files, into publish\Zeroframe. The window loads the UI from the "ui" folder next to
    it. WPF's native libraries and WebView2Loader.dll stay beside Zeroframe.App.exe instead of being extracted to
    %TEMP% at start (see Zeroframe.App.csproj). Ends by running "zeroframe.exe status", which changes nothing.

    Sources:
    https://learn.microsoft.com/dotnet/core/deploying/single-file/overview
    https://learn.microsoft.com/dotnet/core/tools/dotnet-publish
    https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution#files-to-ship-with-the-app

.PARAMETER Output
    The folder to publish into: a new or empty one, or one this script published to. A publish lists the files it
    wrote in .zeroframe-publish, and the next one replaces only those; files you added, such as a profile.json, stay.
    A failed build or validation leaves the previous publish in place. A relative path is from the current location.
    Default: publish\Zeroframe in the repository.

.PARAMETER VerifyBundledRuntime
    Opt in to the strict CI check that the Release CLI used the statically linked CoreCLR. This depends on the .NET 10
    host trace format and does not certify a clean .NET-free machine or Release GUI startup.

.PARAMETER SkipUiBuild
    Skips installing UI packages and building the UI, reusing an existing ui\dist\index.html instead. Fails if
    ui\dist\index.html does not exist.

.PARAMETER NoCompress
    Disables compression of assemblies embedded inside the single-file executables
    (by default publish.ps1 passes -p:EnableCompressionInSingleFile=true).
#>
[CmdletBinding()]
param(
    [string]$Output,
    [switch]$VerifyBundledRuntime,
    [switch]$SkipUiBuild,
    [switch]$NoCompress
)

$ErrorActionPreference = 'Stop'
# Bun sends crash reports on Windows unless this is set.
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

$dotnetExe = Find-Dotnet
$ui = Join-Path $root 'ui'
$bunExe = $null
if ($SkipUiBuild) {
    $uiIndex = Join-Path $ui 'dist\index.html'
    if (-not (Test-Path -LiteralPath $uiIndex -PathType Leaf)) {
        throw "SkipUiBuild was specified, but $uiIndex does not exist. Build the UI first (for example, 'bun run --cwd ui build') or omit -SkipUiBuild."
    }
}
else {
    $bunExe = Find-Bun
}

# Exercise the actual Release CLI, not dotnet or a build-tree apphost. The overrides and trace belong only to this child.
function Test-PublishedCli([string]$Published, [string]$Scratch) {
    $emptyRuntime = Join-Path $scratch 'empty-dotnet'
    $trace = Join-Path $scratch 'host-trace.txt'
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
        $output = $stdout.GetAwaiter().GetResult()
        $errors = $stderr.GetAwaiter().GetResult()
        if ($output) { Write-Host $output.TrimEnd() }
        if ($errors) { Write-Host $errors.TrimEnd() }
        if ($child.ExitCode -ne 0 -or $output -notmatch '(?m)^[ \t]*Catalog:[ \t]+[1-9][0-9]* tweaks[ \t]*\r?$') {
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
        if (Test-Path -LiteralPath $scratch -PathType Container) { [IO.Directory]::Delete($scratch) }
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
        if (-not (Test-Path (Join-Path $ui 'node_modules'))) {
            Invoke-PublishStep 'Installing the UI packages' { & $bunExe install --cwd $ui --frozen-lockfile --ignore-scripts }
        }
        # Release builds copy ui\dist into the "ui" folder; Zeroframe.App.csproj stops when it's missing. --cwd goes after
        # run: "bun --cwd <folder> run build" lists the scripts and builds nothing.
        Invoke-PublishStep 'Building the UI' { & $bunExe run --cwd $ui build }
    }

    # DebugType=embedded keeps the symbols inside the assemblies, so no .pdb files sit next to the exes; nor do the
    # packages' XML API docs. Single-file compression is enabled by default unless -NoCompress is passed.
    $publish = @('-c', 'Release', '-r', 'win-x64', '--self-contained', '-p:DebugType=embedded', '-p:PublishDocumentationFiles=false',
        '-o', $staging, '--nologo')
    if (-not $NoCompress) {
        $publish += '-p:EnableCompressionInSingleFile=true'
    }
    Invoke-PublishStep 'Publishing Zeroframe.App.exe' { & $dotnetExe publish (Join-Path $root 'src\Zeroframe.App\Zeroframe.App.csproj') @publish }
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

    foreach ($file in 'Zeroframe.App.exe', 'zeroframe.exe', 'WebView2Loader.dll', 'ui\index.html', 'ui\THIRD_PARTY_LICENSES.md',
        'licenses\INVENTORY.txt', 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt') {
        if (-not (Get-PublishFile $staging $file)) {
            throw "The publish has no $file."
        }
    }
    $uiLicensesText = [IO.File]::ReadAllText((Join-Path $staging 'ui\THIRD_PARTY_LICENSES.md'), [Text.UTF8Encoding]::new($false))
    if (-not $uiLicensesText.Contains('lucide-react') -or -not $uiLicensesText.Contains('Feather')) {
        throw 'ui\THIRD_PARTY_LICENSES.md is missing required lucide-react / Feather attribution.'
    }
    # Zeroframe's own assemblies belong inside the exes.
    $loose = @(Get-ChildItem -LiteralPath $staging -Filter 'Zeroframe*.dll')
    if ($loose.Count -gt 0) {
        throw "Not bundled into one file: $($loose.Name -join ', ')."
    }

    $null = @(Get-StagedPublishFiles $staging)
    if ($VerifyBundledRuntime) {
        Test-PublishedCli $staging (Join-Path $stageRoot 'cli-check')
    }
    else {
        Invoke-PublishStep 'Starting zeroframe.exe status' { & (Join-Path $staging 'zeroframe.exe') status }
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

$megabytes = [Math]::Round(($written | ForEach-Object { (Get-Item -LiteralPath (Join-Path $Output $_)).Length } | Measure-Object -Sum).Sum / 1MB)
Write-Host ''
Write-Host "Published $($written.Count) files ($megabytes MB) to $Output"
Get-ChildItem -LiteralPath $Output | ForEach-Object {
    if ($_.PSIsContainer) { "  $($_.Name)\" } else { '  {0,-34} {1,6:N1} MB' -f $_.Name, ($_.Length / 1MB) }
}
Write-Host 'Zeroframe.App.exe asks for admin rights when it starts; zeroframe.exe runs from any terminal.'
