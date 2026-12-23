# Runs the Debug CLI's "checklist --html <file>", which only reads the PC, inside a kill-on-close job for at most 120 s,
# and checks the page it writes: exit code 0, "<!doctype html>" as the first line and the "Zeroframe checklist" title.
# Prints "checklist html: ok", or the failed check and exits 1, also when the job's processes did not all end. It
# removes the page, a new file that the CLI wrote first and left (as when the job ended it before the save), the run's
# own folder that holds them, and the log, and fails when one of them is still there.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/checklist-html.ps1

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')

function Invoke-ChecklistHtml([string]$Root, [string]$Cli) {
    if (-not (Test-Path -LiteralPath $Cli -PathType Leaf)) {
        Write-Host "checklist html: no Debug CLI at $Cli; build it first (B1)"
        return 1
    }

    # In a folder of this run's own, where the CLI also writes its new file first.
    $folder = New-VerifyFolder $Root 'checklist'
    $page = Join-Path $folder 'checklist.html'
    $log = New-VerifyPath $Root 'checklist' '.log'
    $failure = $null
    $job = $null
    try {
        $job = Start-JobProcess $Cli @('checklist', '--html', $page) $Root $log
        $ended = Wait-JobProcess $job 120000
        if ($ended) { $code = $job.ExitCode() }
        # Nothing reads the page or the log until the job is closed and they no longer change.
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
        elseif (-not (Test-Path -LiteralPath $page -PathType Leaf)) {
            $failure = "the CLI wrote no page at $page"
        }
        else {
            # The head of the page holds both lines checked.
            $lines = @((Read-LogText $page -Head) -split "`r?`n")
            if ($lines[0] -cne '<!doctype html>') {
                $failure = "the page's first line is not <!doctype html>: $(if ($lines[0]) { $lines[0] } else { '(empty page)' })"
            }
            elseif (-not ($lines -ccontains '<title>Zeroframe checklist</title>')) {
                $failure = 'the page has no <title>Zeroframe checklist</title> line'
            }
        }
        if ($failure) { Write-LogTail $log }
    }
    finally {
        Stop-JobProcess $job
        Remove-VerifyFile $page
        Remove-VerifyFile $log
        Remove-VerifyFolder $folder
    }

    # A file that this run wrote and could not remove fails it, also a new file that the CLI wrote first and left;
    # Remove-VerifyFile and Remove-VerifyFolder printed why.
    $staged = @()
    $listError = $null
    try {
        $staged = @(Get-VerifyStagedFile $folder)
    }
    catch {
        $listError = "could not list ${folder}: $($_.Exception.GetBaseException().Message.Trim())"
    }
    $kept = @(@($page, $log) + $staged + @($folder) | Where-Object { $_ -and (Test-Path -LiteralPath $_) })
    if ($failure) { Write-Host "checklist html: $(ConvertTo-PrintableText $failure)" }
    if ($listError) { Write-Host "checklist html: $(ConvertTo-PrintableText $listError)" }
    foreach ($path in $kept) { Write-Host "checklist html: could not remove $(ConvertTo-PrintableText $path)" }
    if ($failure -or $listError -or $kept.Count -gt 0) { return 1 }
    Write-Host 'checklist html: ok'
    return 0
}

if ($MyInvocation.InvocationName -ne '.') {
    Assert-NotElevated 'checklist html'
    $root = Get-RepoRoot
    $cli = Join-Path $root 'src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe'
    exit (Invoke-ChecklistHtml $root $cli)
}
