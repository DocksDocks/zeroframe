#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Checks what "Zeroframe.exe revert --all" puts back.

.DESCRIPTION
    Reads the state Zeroframe's changes touch, runs "Zeroframe.exe revert --all" (which says what it undoes and asks
    first unless -Yes is passed), reads the same state again and lists every difference with the tweaks that touch it.
    The script itself only reads; run it in an admin terminal.

    What to read comes from "Zeroframe.exe operations": the catalog's changes and the ones the undo history holds.
    It reads each registry value they name outside the Default user's profile (with Settings' page visibility, the
    DirectX user settings and each service's start type), every power plan and its settings (powercfg /list and /qh),
    installed and provisioned app packages and their Deprovisioned markers, scheduled tasks and optional features.
    The report ends with the kinds of change it can't read, and their tweaks.

    Take a snapshot with -SnapshotOnly before Zeroframe changes anything, and pass it as -Baseline later: the report
    then also lists whatever still differs from the PC as it was.

    Sources:
    https://learn.microsoft.com/dotnet/api/microsoft.win32.registrykey.getvalue
    https://learn.microsoft.com/windows-hardware/design/device-experiences/powercfg-command-line-options
    https://learn.microsoft.com/windows/win32/cimwin32prov/win32-optionalfeature
    powercfg /qh isn't on that page: it is /query with the hidden settings too, and takes the same arguments.

.PARAMETER Zeroframe
    Zeroframe.exe to use. Default: publish\Zeroframe\Zeroframe.exe, else target\debug\Zeroframe.exe.

.PARAMETER OutDir
    Where the snapshots and report.txt go. Default: a new folder in %TEMP%.

.PARAMETER SnapshotOnly
    Only save snapshot.json; nothing is undone.

.PARAMETER Baseline
    A snapshot.json from before Zeroframe changed anything, to compare the end state with.

.PARAMETER Yes
    Passes --yes to "Zeroframe.exe revert --all" so undo runs without interactive prompts (for CI).

.PARAMETER FailOnDiff
    Throws (exits non-zero) after writing report.txt if revert exits non-zero, any Incomplete observation exists,
    or any residual difference from -Baseline remains.

.EXAMPLE
    .\scripts\undo-check.ps1

.EXAMPLE
    .\scripts\undo-check.ps1 -SnapshotOnly -OutDir C:\zeroframe-baseline
    Zeroframe.exe setup --yes --no-restore-point
    .\scripts\undo-check.ps1 -Baseline C:\zeroframe-baseline\snapshot.json -Yes -FailOnDiff
#>
[CmdletBinding()]
param(
    [string]$Zeroframe,
    [string]$OutDir,
    [switch]$SnapshotOnly,
    [string]$Baseline,
    [switch]$Yes,
    [switch]$FailOnDiff
)

$ErrorActionPreference = 'Stop'

if ($SnapshotOnly -and $FailOnDiff) {
    throw '-FailOnDiff cannot be used with -SnapshotOnly.'
}

# A supplied baseline is a precondition, not an optional report input after undo has already run.
# Reject missing, malformed and different-computer baselines even before resolving the executable.
$baselineValues = $null
if ($PSBoundParameters.ContainsKey('Baseline')) {
    if ($SnapshotOnly -or [string]::IsNullOrWhiteSpace($Baseline)) {
        throw '-Baseline requires a snapshot file and cannot be used with -SnapshotOnly.'
    }
    $Baseline = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Baseline))
    $baselineJson = Get-Content -LiteralPath $Baseline -Raw -Encoding UTF8
    if (-not $baselineJson -or -not $baselineJson.TrimStart().StartsWith('{', [StringComparison]::Ordinal)) {
        throw 'The baseline is not a JSON snapshot object.'
    }
    $baselineSnapshot = ConvertFrom-Json -InputObject $baselineJson
    if ($baselineSnapshot -isnot [pscustomobject] -or
        $baselineSnapshot.computer -isnot [string] -or
        [string]::IsNullOrWhiteSpace($baselineSnapshot.computer) -or
        $baselineSnapshot.computer -ne $env:COMPUTERNAME -or
        ($baselineSnapshot.taken -isnot [datetime] -and
         ($baselineSnapshot.taken -isnot [string] -or [string]::IsNullOrWhiteSpace($baselineSnapshot.taken))) -or
        $baselineSnapshot.values -isnot [array] -or $baselineSnapshot.values.Count -eq 0) {
        throw 'The baseline is not a nonempty snapshot from this Windows PC.'
    }
    $baselineValues = @{}
    foreach ($entry in $baselineSnapshot.values) {
        if ($entry.key -isnot [string] -or [string]::IsNullOrWhiteSpace($entry.key) -or
            $entry.value -isnot [string] -or $baselineValues.ContainsKey($entry.key)) {
            throw 'The baseline contains an invalid or duplicate snapshot entry.'
        }
        $baselineValues[$entry.key] = $entry.value
    }
}

$root = Split-Path -Parent $PSScriptRoot
if ($Zeroframe) {
    $Zeroframe = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Zeroframe))
}
else {
    $Zeroframe = @(
        (Join-Path $root 'publish\Zeroframe\Zeroframe.exe'),
        (Join-Path $root 'target\debug\Zeroframe.exe')
    ) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (-not $Zeroframe) {
        throw 'No Zeroframe.exe: run scripts\publish.ps1 or build target\debug\Zeroframe.exe, or pass -Zeroframe <path>.'
    }
    $Zeroframe = [IO.Path]::GetFullPath($Zeroframe)
}
if ($OutDir) {
    $OutDir = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir))
}
else {
    $OutDir = [IO.Path]::GetFullPath((Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-undo-check-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))))
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# Kinds whose state this script reads; the report names the others.
$covered = 'registry', 'registryFlags', 'settingsPageVisibility', 'directxGlobalSetting', 'service', 'scheduledTask',
    'appxRemove', 'optionalFeature', 'powerPlan', 'powerSetting', 'powerActive'

# Whether this script reads what the change touches. The Default user's profile is loaded only while Zeroframe uses
# it, so its values are reported as not read rather than read as missing.
function Test-Read($Op) { $covered -contains $Op.kind -and $Op.hive -ne 'DefaultUser' }
# The fixed values two handlers merge into (SettingsPageVisibility, DirectXUserGlobalSettings).
$settingsPages = 'HKLM', 'SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer', 'SettingsPageVisibility'
$directX = 'HKCU', 'Software\Microsoft\DirectX\UserGpuPreferences', 'DirectXUserGlobalSettings'
$deprovisioned = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned'
. (Join-Path $PSScriptRoot 'undo-check-comparison.ps1')

# Launch Zeroframe.exe via [Diagnostics.Process] so PowerShell reliably blocks on a windows_subsystem = "windows"
# binary and captures its true ExitCode and UTF-8 output. Falls back to PowerShell invocation only for .ps1 test stubs.
function Invoke-ZeroframeCapture([string]$Arguments) {
    if ($Zeroframe -like '*.ps1') {
        $prevPref = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $global:LASTEXITCODE = $null
            $parts = @($Arguments -split '\s+' | Where-Object { $_ })
            $lines = @(& $Zeroframe @parts)
            return [ordered]@{
                ExitCode = $LASTEXITCODE
                StdOut   = ($lines -join "`n")
                StdErr   = ''
            }
        }
        finally {
            $ErrorActionPreference = $prevPref
        }
    }

    $proc = [Diagnostics.Process]::new()
    try {
        $proc.StartInfo.FileName = $Zeroframe
        $proc.StartInfo.Arguments = $Arguments
        $proc.StartInfo.UseShellExecute = $false
        $proc.StartInfo.RedirectStandardOutput = $true
        $proc.StartInfo.RedirectStandardError = $true
        $proc.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
        $proc.StartInfo.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
        [void]$proc.Start()
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        $proc.WaitForExit()
        return [ordered]@{
            ExitCode = $proc.ExitCode
            StdOut   = $stdoutTask.GetAwaiter().GetResult()
            StdErr   = $stderrTask.GetAwaiter().GetResult()
        }
    }
    finally {
        $proc.Dispose()
    }
}

function Invoke-ZeroframeRevert([switch]$AssumeYes) {
    $revertArgs = if ($AssumeYes) { 'revert --all --yes' } else { 'revert --all' }
    if ($Zeroframe -like '*.ps1') {
        $prevPref = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $global:LASTEXITCODE = $null
            $parts = @($revertArgs -split '\s+' | Where-Object { $_ })
            & $Zeroframe @parts
            return $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $prevPref
        }
    }

    $proc = [Diagnostics.Process]::new()
    try {
        $proc.StartInfo.FileName = $Zeroframe
        $proc.StartInfo.Arguments = $revertArgs
        $proc.StartInfo.UseShellExecute = $false
        if ($AssumeYes) {
            # Non-interactive CI mode: pipe stdout/stderr cleanly and echo them to the log.
            $proc.StartInfo.RedirectStandardOutput = $true
            $proc.StartInfo.RedirectStandardError = $true
            $proc.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
            $proc.StartInfo.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
            [void]$proc.Start()
            $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
            $stderrTask = $proc.StandardError.ReadToEndAsync()
            $proc.WaitForExit()
            $outText = $stdoutTask.GetAwaiter().GetResult()
            $errText = $stderrTask.GetAwaiter().GetResult()
            if ($outText) { Write-Host $outText.TrimEnd() }
            if ($errText) { Write-Host $errText.TrimEnd() }
            return $proc.ExitCode
        }
        else {
            # Interactive mode: leave console handles unredirected so the confirmation prompt works in this terminal,
            # while WaitForExit() reliably waits on the windows_subsystem = "windows" executable.
            [void]$proc.Start()
            $proc.WaitForExit()
            return $proc.ExitCode
        }
    }
    finally {
        $proc.Dispose()
    }
}

function Open-RegistryKey([string]$Hive, [string]$Path) {
    $name = switch ($Hive) {
        'HKLM' { 'LocalMachine' }
        'HKCU' { 'CurrentUser' }
        'HKU' { 'Users' }
        default { throw "Unknown hive $Hive." }
    }
    # The 64-bit view, as Zeroframe's WindowsRegistry reads it.
    $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]$name, [Microsoft.Win32.RegistryView]::Registry64)
    try { $base.OpenSubKey($Path) } finally { $base.Close() }
}

function Get-Reason($ErrorRecord) {
    $e = if ($ErrorRecord.Exception.InnerException) { $ErrorRecord.Exception.InnerException } else { $ErrorRecord.Exception }
    "(can't read: $($e.Message.Trim()))"
}

function Read-RegistryValue([string]$Hive, [string]$Path, [string]$Name) {
    try { $key = Open-RegistryKey $Hive $Path } catch { return Get-Reason $_ }
    if (-not $key) { return '(absent)' }
    try {
        if ($key.GetValueNames() -notcontains $Name) { return '(absent)' }
        $kind = $key.GetValueKind($Name)
        $data = $key.GetValue($Name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        switch ($kind) {
            'DWord' { return 'dword 0x{0:X8}' -f [BitConverter]::ToUInt32([BitConverter]::GetBytes([int]$data), 0) }
            'QWord' { return 'qword 0x{0:X16}' -f [BitConverter]::ToUInt64([BitConverter]::GetBytes([long]$data), 0) }
            'Binary' { return 'binary ' + (@($data | ForEach-Object { $_.ToString('X2') }) -join ' ') }
            'MultiString' { return 'multiString ' + (ConvertTo-Json -Compress -InputObject @($data)) }
            default { return "$("$kind".ToLowerInvariant()) $data" }
        }
    }
    finally { $key.Close() }
}

function Add-RegistryValue($Values, [string]$Hive, [string]$Path, [string]$Name) {
    $Values["key:$Hive\$Path"] = try {
        if ($key = Open-RegistryKey $Hive $Path) { $key.Close(); 'present' } else { '(absent)' }
    }
    catch { Get-Reason $_ }
    $Values["registry:$Hive\$Path\$(if ($Name) { $Name } else { '(default)' })"] = Read-RegistryValue $Hive $Path $Name
}

# Start and DelayedAutostart, read as Zeroframe's WindowsServices reads them.
function Read-ServiceStart([string]$Name) {
    $path = "SYSTEM\CurrentControlSet\Services\$Name"
    $start = Read-RegistryValue 'HKLM' $path 'Start'
    if (Test-Unreadable $start) { return $start }
    switch ($start) {
        'dword 0x00000002' {
            $delayed = Read-RegistryValue 'HKLM' $path 'DelayedAutostart'
            if (Test-Unreadable $delayed) { $delayed }
            elseif ($delayed -eq 'dword 0x00000001') { 'automatic (delayed)' }
            else { 'automatic' }
        }
        'dword 0x00000003' { 'manual' }
        'dword 0x00000004' { 'disabled' }
        default { "start $start" }
    }
}

# Task Scheduler's scripting object, as Zeroframe's WindowsScheduledTasks uses it.
$tasks = New-Object -ComObject Schedule.Service
$tasks.Connect()

function Read-ScheduledTask([string]$Path) {
    $split = $Path.LastIndexOf('\')
    $folder = if ($split -le 0) { '\' } else { $Path.Substring(0, $split) }
    try {
        if ($tasks.GetFolder($folder).GetTask($Path.Substring($split + 1)).Enabled) { 'enabled' } else { 'disabled' }
    }
    catch {
        $e = if ($_.Exception.InnerException) { $_.Exception.InnerException } else { $_.Exception }
        # The file or the folder isn't there (0x80070002, 0x80070003).
        if ($e.HResult -in -2147024894, -2147024893) { '(absent)' } else { Get-Reason $_ }
    }
}

function Get-Snapshot($Rows) {
    $values = @{}
    $features = $null
    foreach ($row in $Rows) {
        $op = $row.operation
        if (-not (Test-Read $op)) { continue }
        switch ($op.kind) {
            { $_ -in 'registry', 'registryFlags' } { Add-RegistryValue $values $op.hive $op.path $op.name }
            'settingsPageVisibility' { Add-RegistryValue $values @settingsPages }
            'directxGlobalSetting' { Add-RegistryValue $values @directX }
            'service' { $values["service:$($op.name)"] = Read-ServiceStart $op.name }
            'scheduledTask' { $values["task:$($op.path)"] = Read-ScheduledTask $op.path }
            'optionalFeature' {
                if ($null -eq $features) {
                    $features = @{}
                    Get-CimInstance -ClassName Win32_OptionalFeature | ForEach-Object { $features[$_.Name] = $_.InstallState }
                }
                $values["feature:$($op.name)"] = switch ($features[$op.name]) {
                    1 { 'enabled' }
                    2 { 'disabled' }
                    $null { '(absent)' }
                    default { "install state $_" }
                }
            }
        }
    }

    Write-Host '  app packages...'
    Get-AppxPackage -AllUsers | ForEach-Object { $values["appx:$($_.Name)"] = 'installed' }
    Get-AppxProvisionedPackage -Online | ForEach-Object { $values["provisioned:$($_.DisplayName)"] = 'provisioned' }
    $key = Open-RegistryKey 'HKLM' $deprovisioned
    if ($key) {
        try { $key.GetSubKeyNames() | ForEach-Object { $values["deprovisioned:$_"] = 'present' } } finally { $key.Close() }
    }

    Write-Host '  power plans...'
    $schemes = @(powercfg /list)
    if ($LASTEXITCODE -ne 0) { throw "powercfg /list failed (exit code $LASTEXITCODE); cannot audit the power inventory." }
    foreach ($line in $schemes) {
        if ($line -notmatch "($undoComparisonGuidPattern)\s+\((.*)\)(\s*\*)?\s*$") { continue }
        $scheme = $Matches[1].ToLowerInvariant()
        $values["power-plan:$scheme"] = $Matches[2]
        if ($Matches[3]) { $values['power-active'] = $scheme }
        # powercfg /qh nests settings in subgroups by indent: the scheme at 0, a subgroup at 2, a setting at 4.
        $sub = ''
        $setting = ''
        $settings = @(powercfg /qh $scheme)
        if ($LASTEXITCODE -ne 0) { throw "powercfg /qh failed for $scheme (exit code $LASTEXITCODE); cannot audit that power plan." }
        foreach ($entry in $settings) {
            $indent = $entry.Length - $entry.TrimStart().Length
            if ($entry -match $undoComparisonGuidPattern) {
                if ($indent -eq 0) { continue }
                if ($indent -le 2) { $sub = $Matches[0].ToLowerInvariant(); $setting = '' } else { $setting = $Matches[0].ToLowerInvariant() }
            }
            elseif ($entry -match '^\s*(.+?):\s*(0x[0-9a-fA-F]+)\s*$') {
                $values["power:$scheme\$sub\$setting\$($Matches[1].Trim())"] = $Matches[2]
            }
        }
    }
    if (-not $values.ContainsKey('power-active')) {
        throw 'The active Windows power plan was not detected; cannot audit the power inventory.'
    }
    $values
}

function Save-Snapshot($Values, [string]$Path) {
    $entries = @($Values.GetEnumerator() | Sort-Object Key | ForEach-Object { [pscustomobject]@{ key = $_.Key; value = $_.Value } })
    $snapshot = [pscustomobject]@{ taken = (Get-Date).ToString('o'); computer = $env:COMPUTERNAME; values = $entries }
    $jsonText = (ConvertTo-Json -Depth 3 -InputObject $snapshot) -replace "`r`n", "`n"
    [IO.File]::WriteAllText($Path, ($jsonText + "`n"), [Text.UTF8Encoding]::new($false))
}

# The tweaks behind each key: exact, or by a power setting's scheme\subgroup\setting.
function Get-Owners($Rows) {
    $owners = @{}
    foreach ($row in $Rows) {
        $op = $row.operation
        $keys = switch ($op.kind) {
            { $_ -in 'registry', 'registryFlags' } { "registry:$($op.hive)\$($op.path)\$(if ($op.name) { $op.name } else { '(default)' })"; "key:$($op.hive)\$($op.path)" }
            'settingsPageVisibility' { "registry:$($settingsPages -join '\')"; "key:$($settingsPages[0])\$($settingsPages[1])" }
            'directxGlobalSetting' { "registry:$($directX -join '\')"; "key:$($directX[0])\$($directX[1])" }
            'service' { "service:$($op.name)" }
            'scheduledTask' { "task:$($op.path)" }
            'optionalFeature' { "feature:$($op.name)" }
            'appxRemove' { "appx:$($op.name)"; "provisioned:$($op.name)"; "deprovisioned:$($op.name)_" }
            'powerPlan' { "power-plan:$($op.scheme)"; "power:$($op.scheme)" }
            'powerSetting' { "power:$($op.scheme)\$($op.subgroup)\$($op.setting)" }
            'powerActive' { 'power-active' }
        }
        foreach ($key in @($keys | Where-Object { $_ })) {
            if (-not $owners.ContainsKey($key)) { $owners[$key] = New-Object System.Collections.Generic.List[string] }
            if (-not $owners[$key].Contains($row.tweak)) { $owners[$key].Add($row.tweak) }
        }
    }
    $owners
}

function Format-Differences($Differences, [string]$Was, [string]$Now) {
    foreach ($d in $Differences) {
        '  ' + $d.Key + $(if ($d.Tweaks) { "  [$($d.Tweaks)]" } else { '' })
        "      ${Was}: $($d.Was)"
        "      ${Now}: $($d.Now)"
    }
}

# Zeroframe writes UTF-8. Skip when output is redirected or no console is attached, and restore on exit.
$previousOutputEncoding = $null
$changedOutputEncoding = $false
try {
    if (-not [Console]::IsOutputRedirected) {
        $previousOutputEncoding = [Console]::OutputEncoding
        [Console]::OutputEncoding = [Text.Encoding]::UTF8
        $changedOutputEncoding = $true
    }
}
catch [System.IO.IOException] {
    # Output is redirected or no console handle is attached; keep current encoding.
}

try {
    Write-Host "Using $Zeroframe"
    Write-Host 'Reading what Zeroframe changes...'
    $opsResult = Invoke-ZeroframeCapture 'operations'
    if ($opsResult.StdErr) { Write-Host $opsResult.StdErr.TrimEnd() }
    if ($opsResult.ExitCode -ne 0) { throw "Zeroframe operations failed (exit code $($opsResult.ExitCode))." }
    # Windows PowerShell's ConvertFrom-Json returns a JSON array as one object, not through the pipeline.
    $rows = ConvertFrom-Json -InputObject $opsResult.StdOut
    $owners = Get-Owners $rows

    Write-Host 'Taking the first snapshot...'
    $before = Get-Snapshot $rows
    if ($SnapshotOnly) {
        $path = Join-Path $OutDir 'snapshot.json'
        Save-Snapshot $before $path
        Write-Host "Saved $($before.Count) values to $path. Pass it as -Baseline after Zeroframe made its changes."
        return
    }
    Save-Snapshot $before (Join-Path $OutDir 'before.json')

    Write-Host ''
    $revertCode = Invoke-ZeroframeRevert -AssumeYes:$Yes
    Write-Host ''

    Write-Host 'Taking the second snapshot...'
    $after = Get-Snapshot $rows
    Save-Snapshot $after (Join-Path $OutDir 'after.json')

    $comparison = @(Compare-Snapshot $before $after $owners)
    $changed = @($comparison | Where-Object { -not $_.Incomplete })
    $undoGaps = @($comparison | Where-Object { $_.Incomplete })
    $report = New-Object System.Collections.Generic.List[string]
    $report.Add("Zeroframe undo check on $env:COMPUTERNAME, $(Get-Date -Format 'yyyy-MM-dd HH:mm')")
    $report.Add("Zeroframe revert --all ended with exit code $revertCode$(if ($revertCode -eq 3) { ': some undos failed, and Zeroframe listed them above' }).")
    $report.Add("Read $($after.Count) values.")
    $report.Add('')
    if ($changed.Count -eq 0) {
        $report.Add('No differences were found among comparable observations before and after undo.')
    }
    else {
        $report.Add("Changed by the undo ($($changed.Count)):")
        Format-Differences $changed 'before' 'after' | ForEach-Object { $report.Add($_) }
    }

    if ($undoGaps.Count -gt 0) {
        $report.Add("Could not compare before and after undo ($($undoGaps.Count)):")
        Format-Differences $undoGaps 'before' 'after' | ForEach-Object { $report.Add($_) }
    }

    $baselineLeft = @()
    $baselineGaps = @()
    if ($null -ne $baselineValues) {
        $baselineComparison = @(Compare-Snapshot $baselineValues $after $owners)
        $baselineLeft = @($baselineComparison | Where-Object { -not $_.Incomplete })
        $baselineGaps = @($baselineComparison | Where-Object { $_.Incomplete })
        $report.Add('')
        if ($baselineGaps.Count -gt 0) {
            $report.Add("Baseline comparison incomplete ($($baselineGaps.Count) observations could not be compared):")
            Format-Differences $baselineGaps 'baseline' 'now' | ForEach-Object { $report.Add($_) }
        }
        if ($baselineLeft.Count -eq 0 -and $baselineGaps.Count -eq 0) {
            $report.Add("Everything read matches the baseline from $($baselineSnapshot.taken).")
        }
        elseif ($baselineLeft.Count -gt 0) {
            $report.Add("Still different from the baseline from $($baselineSnapshot.taken) ($($baselineLeft.Count)):")
            Format-Differences $baselineLeft 'baseline' 'now' | ForEach-Object { $report.Add($_) }
        }
    }

    $unread = @($rows | Where-Object { -not (Test-Read $_.operation) } |
        Group-Object { if ($_.operation.hive -eq 'DefaultUser') { "$($_.operation.kind) (Default user)" } else { $_.operation.kind } } |
        Sort-Object Name)
    if ($unread.Count -gt 0) {
        $report.Add('')
        $report.Add('Not read, so not checked here:')
        foreach ($group in $unread) {
            $report.Add("  $($group.Name): $(@($group.Group | ForEach-Object { $_.tweak } | Select-Object -Unique) -join ', ')")
        }
    }

    $reportPath = Join-Path $OutDir 'report.txt'
    [IO.File]::WriteAllText($reportPath, (($report -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))
    $report | ForEach-Object { Write-Host $_ }
    Write-Host ''
    Write-Host "Saved the report and both snapshots in $OutDir"

    if ($FailOnDiff) {
        $failures = New-Object System.Collections.Generic.List[string]
        if ($revertCode -ne 0) {
            $failures.Add("revert --all exited with code $revertCode.")
        }
        if ($undoGaps.Count -gt 0) {
            $failures.Add("$($undoGaps.Count) observation(s) could not be compared before and after undo.")
        }
        if ($baselineGaps.Count -gt 0) {
            $failures.Add("$($baselineGaps.Count) baseline observation(s) could not be compared.")
        }
        if ($baselineLeft.Count -gt 0) {
            $failures.Add("$($baselineLeft.Count) difference(s) still remain compared to baseline.")
        }
        if ($failures.Count -gt 0) {
            throw ("Undo check failed (-FailOnDiff): " + ($failures -join ' '))
        }
    }
}
finally {
    if ($changedOutputEncoding -and $null -ne $previousOutputEncoding) {
        try {
            [Console]::OutputEncoding = $previousOutputEncoding
        }
        catch [System.IO.IOException] {
            # Ignore console handle errors during cleanup.
        }
    }
}
