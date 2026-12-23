# Runs the Debug desktop app's smoke run (target\debug\zeroframe-app.exe --smoke), as CI's "Debug UI smoke" step does,
# inside a kill-on-close job, so the app and its child zeroframe.exe host process end with the job. The app hydrates
# against Debug zeroframe.exe host --stdio, exercises read-only RPC endpoints, cycles through every route, and writes
# smoke.log next to app.log (crates/zeroframe-app/src/smoke.rs). An unelevated Debug app refuses every change. Prints
# "app smoke: passed" when the app exits 0 within 180 s and a smoke.log written by this run ends "Result: 0 (passed)";
# otherwise the reason, smoke.log, and exit 1, also when the job's processes did not all end.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/app-smoke.ps1

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')
Assert-NotElevated 'app smoke'

$root = Get-RepoRoot
$app = Join-Path $root 'target\debug\zeroframe-app.exe'
if (-not (Test-Path -LiteralPath $app -PathType Leaf)) {
    Write-Host "app smoke: no Debug app at $app; build it first (B2)"
    exit 1
}
$cli = Join-Path $root 'src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe'
if (-not (Test-Path -LiteralPath $cli -PathType Leaf)) {
    Write-Host "app smoke: no Debug CLI at $cli; build it first (B1)"
    exit 1
}

$smokeLog = Join-Path $env:LOCALAPPDATA 'Zeroframe\logs\smoke.log'
$log = New-VerifyPath $root 'app-smoke' '.log'
$started = [DateTime]::UtcNow
$failure = $null
$job = $null
try {
    $job = Start-JobProcess $app @('--smoke') $root $log
    $ended = Wait-JobProcess $job 180000
    if ($ended) { $code = $job.ExitCode() }
    # Ends the app's child host process too; smoke.log is read only after that.
    Stop-JobProcess $job
    if (-not $job.Ended) {
        $failure = "the job's processes did not all end"
    }
    elseif (-not $ended) {
        $failure = 'the app ran longer than 180 s'
    }
    elseif ($code -ne 0) {
        $failure = "the app exited with code $code"
    }
    elseif (-not (($smokeItem = Get-Item -LiteralPath $smokeLog -ErrorAction SilentlyContinue) -is [IO.FileInfo])) {
        # One look at the file: a smoke.log that is not there, or goes away before this check, is missing.
        $failure = "no smoke.log at $smokeLog"
    }
    elseif ($smokeItem.LastWriteTimeUtc -lt $started) {
        $failure = "$smokeLog is older than this run"
    }
    elseif (@((Read-LogText $smokeLog).TrimEnd() -split "`r?`n")[-1] -cne 'Result: 0 (passed)') {
        $failure = "$smokeLog does not end with Result: 0 (passed)"
    }
}
finally {
    Stop-JobProcess $job
    Remove-VerifyFile $log
}

if ($failure) {
    if (Test-Path -LiteralPath $smokeLog) {
        Write-Host "== $smokeLog"
        Write-LogTail $smokeLog
    }
    Write-Host "app smoke: $failure"
    exit 1
}
Write-Host 'app smoke: passed'
