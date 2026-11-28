<#
.SYNOPSIS
    Merges a locally checked branch into main and optionally pushes and rebuilds.

.DESCRIPTION
    Run it in the main checkout, on main, with nothing uncommitted. The branch must already contain main (merge main into
    it first), and scripts\gates.ps1 must have passed on the branch's exact tree, which gates.ps1 records. Then it merges
    with --no-ff and the message file, checks that main ends on exactly that tree, and pushes main. GitHub Actions is
    manual and isn't started or watched by this script. Last, it rebuilds the Release app unless Zeroframe.App.exe is running, so the app started next
    is the merged one.

.PARAMETER Branch
    The local branch to merge.

.PARAMETER MessageFile
    The merge commit's message: an imperative subject, a body that says why, and any trailer.

.PARAMETER NoPush
    Merge locally only; nothing leaves this PC.

.PARAMETER NoWatch
    Accepted for compatibility. The script no longer waits for CI.

.PARAMETER NoRebuild
    Leave the Release app as it is.

.PARAMETER LowPriority
    Runs the rebuild at Idle CPU priority and without build servers.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\land.ps1 -Branch power/timeouts -MessageFile C:\temp\merge.txt
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$Branch,
    [Parameter(Mandatory)] [string]$MessageFile,
    [switch]$NoPush,
    [switch]$NoWatch, # Legacy: CI is always manual.
    [switch]$NoRebuild,
    [switch]$LowPriority
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'tools.ps1')
$root = Split-Path -Parent $PSScriptRoot
$StepTimes = @()
if ($LowPriority) { Set-LowPriority }
$MessageFile = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($MessageFile))
if (-not (Test-Path -LiteralPath $MessageFile -PathType Leaf)) { throw "No message file at $MessageFile." }

# Output of a git command that must succeed.
function Read-Git {
    $ErrorActionPreference = 'Continue'
    $out = & git -C $root @args
    if ($LASTEXITCODE -ne 0) { throw "git $($args -join ' ') failed (exit code $LASTEXITCODE)." }
    $out
}

$on = Read-Git rev-parse --abbrev-ref HEAD
if ($on -ne 'main') { throw "Run land.ps1 in the main checkout, on main; $root is on $on." }
if (Read-Git status --porcelain) { throw "The main checkout has uncommitted changes; commit or move them first." }
& git -C $root show-ref --verify --quiet "refs/heads/$Branch"
if ($LASTEXITCODE -ne 0) { throw "There's no local branch $Branch." }
& git -C $root merge-base --is-ancestor main $Branch
if ($LASTEXITCODE -ne 0) { throw "$Branch doesn't contain main yet: merge main into it, run scripts\gates.ps1 on that merge, then land it." }
if ((Read-Git rev-parse main) -eq (Read-Git rev-parse $Branch)) { throw "$Branch has nothing main doesn't have." }

$tree = Read-Git rev-parse "$Branch^{tree}"
$record = Join-Path (Get-GatesFolder $root) $tree
if (-not (Test-Path -LiteralPath $record)) {
    throw "scripts\gates.ps1 hasn't passed on $Branch's tree $tree. Run it in that branch's checkout with nothing uncommitted."
}

Invoke-Step "Merge $Branch" { & git -C $root merge --no-ff -F $MessageFile $Branch }
if ((Read-Git rev-parse 'HEAD^{tree}') -ne $tree) {
    throw "After the merge, main's tree isn't the one gates.ps1 passed, so nothing was pushed. Look at the merge before undoing it with git reset --keep HEAD~1."
}
$commit = Read-Git rev-parse HEAD
Write-Host "main is now $commit, tree $tree."

if (-not $NoPush) {
    Invoke-Step 'Push main' { & git -C $root push origin main }
}

if (-not $NoRebuild) {
    $exe = Join-Path $root 'src\Zeroframe.App\bin\Release\net10.0-windows\win-x64\Zeroframe.App.exe'
    $running = $false
    if (Test-Path -LiteralPath $exe) {
        # A running exe can't be opened without sharing; this opens only the file, never the process.
        try { [IO.File]::Open($exe, 'Open', 'Read', 'None').Dispose() } catch [IO.IOException] { $running = $true }
    }
    if ($running) {
        Write-Host 'Zeroframe.App.exe is running, so the Release app wasn''t rebuilt. Once it''s closed, scripts\gates.ps1 in this checkout builds it.'
    }
    else {
        $env:DO_NOT_TRACK = '1'
        $bun = Find-Bun
        $dotnet = Find-Dotnet
        # @() around the if: PowerShell unrolls a one-item array an if returns, and @servers would then splat a string's characters.
        $servers = @(if ($LowPriority) { '--disable-build-servers' })
        try {
            Invoke-Step 'Install UI packages' { & $bun install --cwd (Join-Path $root 'ui') --frozen-lockfile --ignore-scripts }
            # --cwd goes after run: "bun --cwd <folder> run build" lists the scripts and builds nothing.
            Invoke-Step 'Build UI' { & $bun run --cwd (Join-Path $root 'ui') build }
            Invoke-Step 'Build (Release)' { & $dotnet build (Join-Path $root 'Zeroframe.slnx') -c Release -warnaserror -nologo @servers }
        }
        finally {
            & $dotnet build-server shutdown *> $null
        }
        Write-Host "Rebuilt $exe."
    }
}

Write-Host ''
$StepTimes | ForEach-Object { Write-Host "  $_" }
Write-Host "Landed $Branch as $commit."
