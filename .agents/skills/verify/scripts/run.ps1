# Runs one program inside a kill-on-close job for at most -Seconds, then ends the job, which ends the program and
# whatever it left running, prints the end of its output (at most 64 KB) and exits with its exit code. On a time-out it
# prints "run: timed out after <s> s" and exits 124. When the job's processes did not all end, it prints
# "run: processes did not end" and exits 125, whatever the program's code. Run it from the repository root; the program
# runs in the current folder.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/run.ps1 -Seconds <s> -- <program> [arguments]
#
# <program> is dotnet, cargo, rustc (found as scripts\tools.ps1 finds them, including local GNU linker setup when
# needed), a path, or an .exe on PATH.
# No param block: Windows PowerShell's -File reads "--" as a parameter name, so this script reads $args itself.

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')
Assert-NotElevated 'run'

$argv = @($args)
$seconds = 0
if ($argv.Count -lt 4 -or $argv[0] -ne '-Seconds' -or -not [int]::TryParse($argv[1], [ref]$seconds) -or $seconds -le 0 -or
    $argv[2] -ne '--') {
    Write-Host 'Usage: run.ps1 -Seconds <s> -- <program> [arguments]'
    exit 2
}
$name = $argv[3]
$arguments = @($argv | Select-Object -Skip 4)

$folder = (Get-Location).ProviderPath
$program = switch ($name) {
    'dotnet' { Find-Dotnet }
    'cargo' { Initialize-RustEnv; Find-Cargo }
    'rustc' { Initialize-RustEnv; Find-Rustc }
    default {
        if ($name -match '[\\/]') {
            [IO.Path]::GetFullPath((Join-Path $folder $name))
        }
        else {
            Get-Command $name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
        }
    }
}
if (-not $program -or -not (Test-Path -LiteralPath $program -PathType Leaf)) {
    Write-Host "run: no program $name"
    exit 1
}

$log = New-VerifyPath (Get-RepoRoot) 'run' '.log'
$job = $null
try {
    $job = Start-JobProcess $program $arguments $folder $log
    if (Wait-JobProcess $job ($seconds * 1000)) {
        $code = $job.ExitCode()
    }
    else {
        Write-Host "run: timed out after $seconds s"
        $code = 124
    }
    # The log stops growing only once the job is closed.
    Stop-JobProcess $job
    Write-LogTail $log
    if (-not $job.Ended) {
        Write-Host 'run: processes did not end'
        $code = 125
    }
}
finally {
    Stop-JobProcess $job
    Remove-VerifyFile $log
}
exit $code
