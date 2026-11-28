<#
.SYNOPSIS
    Starts the UI's browser preview (the Vite dev server) under a base path of its own and supervises it until it is
    told to stop, or stops it, or says whether port 5173 is closed.

.DESCRIPTION
    Without a switch it is the supervisor: run it as a background command. It refuses when port 5173 already answers
    on 127.0.0.1 or a supervisor already runs in this worktree. It makes a new instance id, starts
    "bun run --cwd ui dev --host 127.0.0.1 --base /verify-<id>/" inside a kill-on-close job, and prints
    "ui preview: ready http://127.0.0.1:5173/verify-<id>/?mock=1" once that URL answers 200 with a page that loads
    /verify-<id>/@vite/client (at most 30 s). Only the Vite of this launch serves that path, so the server that answers
    is this one; Vite's strictPort makes a Vite that can't bind 127.0.0.1:5173 exit, and Bun with it. The supervisor
    then waits for -Stop, for the server to end, or for -Minutes, ends every process of the job, checks that port 5173
    closed, acknowledges the stop, removes its log and prints "ui preview: stopped". It exits 1 when the job's processes
    did not all end. A supervisor that dies takes the server with it: Windows closes its job handle.

    The supervisor holds the named event "Local\Zeroframe-verify-ui-<hash of this worktree's git folder>" while it
    runs; -Stop sets it. The supervisor writes its instance id to ui-preview.instance in the verify folder of this
    worktree's git folder, a file it creates itself, and acknowledges a stop through the event "<that name>-closed-<id>",
    which it sets once its job is closed and the port closed, before it lets go of the first event. -Stop reads the id
    and waits on that instance's event, so an acknowledgement never comes from another supervisor. Port and page
    checks run in this process and start no program; nothing reads the log while the server runs.

.PARAMETER Stop
    Tells this worktree's supervisor to stop the server and waits up to 15 s for its acknowledgement: "ui preview: stop
    sent", then "ui preview: the supervisor closed its job", or a line saying no acknowledgement came and exit 1.
    "ui preview: none running in this worktree" and exit 1 when no supervisor runs.

.PARAMETER Check
    "ui preview: port 5173 closed", or "ui preview: port 5173 open" and exit 1.

.PARAMETER Minutes
    How long the supervisor keeps the server at most; 30 by default.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/ui-preview.ps1
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/ui-preview.ps1 -Stop
#>
[CmdletBinding()]
param(
    [switch]$Stop,
    [switch]$Check,
    [ValidateRange(1, 1440)]
    [int]$Minutes = 30
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')
Assert-NotElevated 'ui preview'

$port = 5173
$hostAddress = '127.0.0.1'
$ackSeconds = 15

# True when something accepts a connection on 127.0.0.1:5173.
function Test-PortAnswers {
    $client = New-Object Net.Sockets.TcpClient([Net.Sockets.AddressFamily]::InterNetwork)
    try {
        $attempt = $client.BeginConnect([Net.IPAddress]::Parse($hostAddress), $port, $null, $null)
        if ($attempt.AsyncWaitHandle.WaitOne(2000)) {
            try {
                $client.EndConnect($attempt)
                return $true
            }
            catch [Net.Sockets.SocketException] {
                # Refused: nothing listens there.
            }
        }
    }
    finally {
        $client.Close()
    }
    $false
}

$root = Get-RepoRoot
$sha = [Security.Cryptography.SHA256]::Create()
$digest = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes((Get-GitFolder $root).ToLowerInvariant()))
$sha.Dispose()
# Held by the supervisor while it runs; -Stop sets it.
$signalName = 'Local\Zeroframe-verify-ui-' + (-join ($digest[0..7] | ForEach-Object { $_.ToString('x2') }))
$instanceFile = Join-Path (Get-VerifyFolder $root) 'ui-preview.instance'
# Set by one supervisor instance once every process of its job ended and port 5173 no longer answers.
function Get-AckName([string]$Instance) { "$signalName-closed-$Instance" }

if ($Check) {
    if (Test-PortAnswers) {
        Write-Host "ui preview: port $port open"
        exit 1
    }
    Write-Host "ui preview: port $port closed"
    exit 0
}

if ($Stop) {
    $signal = $null
    if (-not [Threading.EventWaitHandle]::TryOpenExisting($signalName, [ref]$signal)) {
        Write-Host 'ui preview: none running in this worktree'
        exit 1
    }
    # While this handle holds the supervisor's event, no other supervisor can start here. Find-InstanceId retries for
    # 2 s: right after it takes its event the supervisor may not have written its instance file yet, and a file that
    # goes away reads as empty.
    try {
        $answer = Wait-StopAcknowledgement $instanceFile ${function:Get-AckName} {
            [void]$signal.Set()
            Write-Host 'ui preview: stop sent'
        } 2000 ($ackSeconds * 1000)
    }
    finally {
        $signal.Dispose()
    }
    switch ($answer) {
        'acknowledged' {
            Write-Host 'ui preview: the supervisor closed its job'
            exit 0
        }
        'no-instance' {
            Write-Host "ui preview: the supervisor in this worktree wrote no current instance id to $instanceFile"
            exit 1
        }
        default {
            Write-Host "ui preview: no acknowledgement within $ackSeconds s that the supervisor closed its job and port $port closed"
            exit 1
        }
    }
}

# 1. Vite's strictPort would fail on a taken port anyway; refusing first names the cause.
if (Test-PortAnswers) {
    Write-Host "ui preview: port $port already answers; stop that server first"
    exit 1
}

# 2. One supervisor per worktree: its event exists while it runs.
$createdNew = $false
$signal = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset, $signalName, [ref]$createdNew)
if (-not $createdNew) {
    $signal.Dispose()
    Write-Host 'ui preview: a supervisor already runs in this worktree; ui-preview.ps1 -Stop ends it'
    exit 1
}

# This launch's identity: the acknowledgement event, the instance file and the base path the server answers under.
$instance = [guid]::NewGuid().ToString('N')
$closed = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset, (Get-AckName $instance))
$base = "/verify-$instance/"
$page = "http://${hostAddress}:$port$base"
$marker = "$base@vite/client"
$log = $null
$job = $null
$failure = $null
$stopEarly = $false
$ready = $false
$portOpen = $false
$ended = $false
try {
    # This supervisor owns the event, so a file left by one that died is stale; the new one it creates itself.
    Remove-VerifyFile $instanceFile
    $file = [IO.File]::Open($instanceFile, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::Read)
    try {
        $bytes = [Text.Encoding]::ASCII.GetBytes($instance)
        $file.Write($bytes, 0, $bytes.Length)
    }
    finally {
        $file.Dispose()
    }

    $log = New-VerifyPath $root 'ui-preview' '.log'
    try {
        # 3. The server, inside its job, on 127.0.0.1 only and under this launch's base path.
        $job = Start-JobProcess (Find-Bun) @('run', '--cwd', 'ui', 'dev', '--host', $hostAddress, '--base', $base) $root $log

        # 4. Ready when this launch's URL answers with a page that loads this launch's Vite client. Each probe ends
        #    with the 30 s budget and gives up at once on a stop or when the server ends; after every probe, one that
        #    found the page too, a stop or an ended server wins.
        $readiness = [Diagnostics.Stopwatch]::StartNew()
        while (-not ($ready -or $failure -or $stopEarly)) {
            $served = Test-PageServes $page $marker $readiness 30000 $signal $job
            $state = $job.WaitWith($signal, 0)
            if ($state -eq -1 -and $served) {
                $ready = $true
            }
            elseif ($state -eq -1 -and $readiness.ElapsedMilliseconds -ge 30000) {
                $failure = "this launch's dev server did not answer at $page within 30 s"
            }
            elseif ($state -eq -1) {
                # Between tries; returns at once when the server ends or a stop comes.
                $state = $job.WaitWith($signal, 500)
            }
            if ($state -eq 0) {
                $failure = "the dev server ended with code $($job.ExitCode()) before it was ready"
            }
            elseif ($state -eq 1) {
                $stopEarly = $true
                Write-Host 'ui preview: stop received before the server was ready'
            }
        }

        if ($ready) {
            Write-Host "ui preview: ready ${page}?mock=1"
            switch ($job.WaitWith($signal, $Minutes * 60000)) {
                0 { $failure = "the dev server ended by itself with code $($job.ExitCode())" }
                1 { Write-Host 'ui preview: stop received' }
                default { Write-Host "ui preview: stopping after $Minutes minutes" }
            }
        }
        # The log is read only once the job is closed and it no longer grows.
        Stop-JobProcess $job
        if ($failure) { Write-LogTail $log -Tail 30 }
    }
    finally {
        Stop-JobProcess $job
        Remove-VerifyFile $log
    }

    $portOpen = Test-PortAnswers
    $ended = $job.Ended
    # The acknowledgement a waiting -Stop reads: every process of the job ended and the port is free.
    if ($ended -and -not $portOpen) { [void]$closed.Set() }
}
finally {
    # The event goes last, after the acknowledgement, so no other supervisor starts before this one is done.
    $closed.Dispose()
    Remove-VerifyFile $instanceFile
    $signal.Dispose()
}

if ($failure) {
    Write-Host "ui preview: $failure"
}
if (-not $ended) {
    Write-Host "ui preview: the job's processes did not all end"
}
if ($portOpen) {
    Write-Host "ui preview: port $port still answers after the stop"
}
if ($failure -or -not $ended -or $portOpen) {
    exit 1
}
Write-Host 'ui preview: stopped'
