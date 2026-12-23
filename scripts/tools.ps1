# Shared by gates.ps1, land.ps1, publish.ps1 and the verify skill's scripts (.agents/skills/verify/scripts, through JobLauncher.ps1):
# finds dotnet and bun, and runs a native command as one named step.

function Find-Dotnet {
    $path = Get-Command dotnet -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $path) { $path = Join-Path $env:ProgramFiles 'dotnet\dotnet.exe' }
    if (-not (Test-Path $path)) { throw 'The .NET SDK is missing: install the .NET 10 SDK from https://dotnet.microsoft.com/download.' }
    $path
}

function Find-Bun {
    $path = Get-Command bun -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $path) { $path = Join-Path $env:USERPROFILE '.bun\bin\bun.exe' }
    if (-not (Test-Path $path)) {
        $version = $null
        if ($PSScriptRoot) {
            $versionFile = Join-Path (Split-Path -Parent $PSScriptRoot) 'ui\.bun-version'
            if (Test-Path -LiteralPath $versionFile -PathType Leaf) {
                $version = ([IO.File]::ReadAllText($versionFile)).Trim()
            }
        }
        if ($version) {
            throw "Install Bun $version (the version in ui/.bun-version): https://bun.com/docs/installation"
        }
        throw 'Install Bun (the version in ui/.bun-version): https://bun.com/docs/installation'
    }
    $path
}

# The repository's git folder, shared by every worktree: gates.ps1 records passed trees there and land.ps1 reads them.
function Get-GatesFolder([string]$Root) {
    $common = & git -C $Root rev-parse --git-common-dir
    if ($LASTEXITCODE -ne 0) { throw "$Root isn't a git checkout." }
    if (-not [IO.Path]::IsPathRooted($common)) { $common = Join-Path $Root $common }
    Join-Path ([IO.Path]::GetFullPath($common)) 'zeroframe-gates'
}

# Runs a native command; throws "<Title> failed" with an optional hint when it exits non-zero.
function Invoke-Step([string]$Title, [scriptblock]$Command, [string]$Hint = '') {
    Write-Host "== $Title"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    # Bun and git write progress to stderr. When the caller redirects this script's output, Windows PowerShell turns
    # those lines into errors, which Stop would end the script on; the exit code is the test.
    $ErrorActionPreference = 'Continue'
    & $Command
    $code = $LASTEXITCODE
    $script:StepTimes += , ('{0,-26} {1,6:N1} s' -f $Title, $watch.Elapsed.TotalSeconds)
    if ($code -ne 0) {
        throw "$Title failed (exit code $code).$(if ($Hint) { " $Hint" })"
    }
}

# Idle priority for this process and, since Windows hands it on, every process it starts: builds and tests yield to
# whatever else runs, such as a game. Build servers left from an earlier build run at their own priority, so callers
# also pass --disable-build-servers.
function Set-LowPriority {
    [Diagnostics.Process]::GetCurrentProcess().PriorityClass = [Diagnostics.ProcessPriorityClass]::Idle
}
