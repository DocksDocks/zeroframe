# Runs the Debug CLI's "nvidia", which only reads the NVIDIA driver settings, inside a kill-on-close job for at most
# 120 s, and checks its output: exit code 0, the line "Reading the NVIDIA driver settings (nothing changes)...", and a
# line that starts "NVIDIA driver " or the line "No NVIDIA driver answered on this PC.". With -ExpectDriver, the
# "NVIDIA driver " line must be there, and the script prints the heading lines that it found (the driver line,
# "Global profile" and each "Game"). Prints "nvidia report: ok", or the failed check and exits 1, also when the job's
# processes did not all end. It searches the whole log after the job is closed, then removes the log, and fails when the
# log is still there.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-report.ps1 [-ExpectDriver]

param(
    # This PC has an NVIDIA driver: the report without a driver line is a failure.
    [switch]$ExpectDriver
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')
Assert-NotElevated 'nvidia report'

$root = Get-RepoRoot
$cli = Join-Path $root 'src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe'
if (-not (Test-Path -LiteralPath $cli -PathType Leaf)) {
    Write-Host "nvidia report: no Debug CLI at $cli; build it first (B1)"
    exit 1
}

$log = New-VerifyPath $root 'nvidia-report' '.log'
$failure = $null
$headings = @()
$job = $null
try {
    $job = Start-JobProcess $cli @('nvidia') $root $log
    $ended = Wait-JobProcess $job 120000
    if ($ended) { $code = $job.ExitCode() }
    # Nothing reads the log until the job is closed and it no longer changes.
    Stop-JobProcess $job
    if (-not $job.Ended) {
        $failure = "the job's processes did not all end"
    }
    elseif (-not $ended) {
        $failure = 'the CLI ran longer than 120 s'
    }
    elseif ($code -ne 0) {
        $failure = "the CLI exited with code $code"
    }
    else {
        # The whole log, not only the last 64 KB that Read-LogText gives: the driver line and the headings come first.
        $reading = Select-String -LiteralPath $log -Encoding UTF8 -CaseSensitive -Pattern '^Reading the NVIDIA driver settings \(nothing changes\)\.\.\.$'
        $driver = Select-String -LiteralPath $log -Encoding UTF8 -CaseSensitive -Pattern '^NVIDIA driver '
        $noDriver = Select-String -LiteralPath $log -Encoding UTF8 -CaseSensitive -Pattern '^No NVIDIA driver answered on this PC\.$'
        if (-not $reading) {
            $failure = 'the output has no line "Reading the NVIDIA driver settings (nothing changes)..."'
        }
        elseif ($ExpectDriver -and -not $driver) {
            $failure = 'no line starts "NVIDIA driver "' + $(if ($noDriver) { '; the CLI says: No NVIDIA driver answered on this PC.' } else { '' })
        }
        elseif (-not $driver -and -not $noDriver) {
            $failure = 'the output has no line that starts "NVIDIA driver " and no line "No NVIDIA driver answered on this PC."'
        }
        elseif ($ExpectDriver) {
            $headings = @(Select-String -LiteralPath $log -Encoding UTF8 -CaseSensitive -Pattern '^(NVIDIA driver |Global profile|Game: )' |
                ForEach-Object { $_.Line })
        }
    }
    if ($failure) { Write-LogTail $log }
}
finally {
    Stop-JobProcess $job
    Remove-VerifyFile $log
}

# A log that this run wrote and could not remove fails it; Remove-VerifyFile printed why.
$kept = @(@($log) | Where-Object { Test-Path -LiteralPath $_ })
if ($failure) { Write-Host "nvidia report: $failure" }
foreach ($path in $kept) { Write-Host "nvidia report: could not remove $path" }
if ($failure -or $kept.Count -gt 0) { exit 1 }
foreach ($heading in $headings) { Write-Host $heading }
Write-Host 'nvidia report: ok'
