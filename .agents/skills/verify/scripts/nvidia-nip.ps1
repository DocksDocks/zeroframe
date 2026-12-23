# Runs the Debug CLI's "nvidia --nip <file>", which only reads the NVIDIA driver settings and writes the file, inside a
# kill-on-close job for at most 120 s, and checks the result: exit code 0, and either a file whose root ArrayOfProfile
# holds at least one Profile with a ProfileName, or no file and, as the last line of the output that is not empty, the
# line "There is nothing to save, so Zeroframe did not write <file>." for this run's file, with or without its two-space
# indent. With -ExpectProfile <name>, the file must be there and hold the Profile with that ProfileName and at least one
# ProfileSetting. Prints "nvidia nip: ok", or the failed check and exits 1, also when the job's processes did not all
# end. It searches the whole log after the job is closed, then removes the file, a new file that the CLI wrote first and
# left (as when the job ended it before the save), the run's own folder that holds them, and the log, and fails when one
# of them is still there. A failed check prints text from the file, such as profile names, with each control and format
# character as its code.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/verify/scripts/nvidia-nip.ps1 [-ExpectProfile <name>]

param(
    # A profile of this PC that holds a user value: the file must hold it, with its settings.
    [string]$ExpectProfile
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'JobLauncher.ps1')

function Invoke-NvidiaNip([string]$Root, [string]$Cli, [string]$ExpectProfile) {
    if (-not (Test-Path -LiteralPath $Cli -PathType Leaf)) {
        Write-Host "nvidia nip: no Debug CLI at $Cli; build it first (B1)"
        return 1
    }

    # In a folder of this run's own, where the CLI also writes its new file first: a new name that no file has, so the CLI
    # needs no --yes.
    $folder = New-VerifyFolder $Root 'nvidia-nip'
    $nip = Join-Path $folder 'nvidia.nip'
    $log = New-VerifyPath $Root 'nvidia-nip' '.log'
    $failure = $null
    $nothing = $null
    $job = $null
    try {
        $job = Start-JobProcess $Cli @('nvidia', '--nip', $nip) $Root $log
        $ended = Wait-JobProcess $job 120000
        if ($ended) { $code = $job.ExitCode() }
        # Nothing reads the file or the log until the job is closed and they no longer change.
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
        elseif (-not (Test-Path -LiteralPath $nip -PathType Leaf)) {
            # The CLI's own line ends its output: a profile name or a value in the report can hold the same words, even the name
            # of this run's new file, but no line of the report comes after the CLI's line. The whole log, not only the last 64
            # KB that Read-LogText gives.
            $expectedPath = ConvertTo-PrintableText $nip
            $nothingLine = "There is nothing to save, so Zeroframe did not write $expectedPath."
            $last = $null
            foreach ($line in [IO.File]::ReadLines($log, [Text.Encoding]::UTF8)) {
                if ($line) { $last = $line }
            }
            if ($last -cmatch ('^(  )?' + [regex]::Escape($nothingLine) + '$')) {
                $nothing = $last.Trim()
            }
            else {
                $failure = "the CLI wrote no file at $nip, and the last line of its output is not ""$nothingLine"""
            }
            if ($nothing -and $ExpectProfile) {
                $failure = "the CLI saved no file, so it holds no profile ""$ExpectProfile""; it says: $nothing"
            }
        }
        else {
            # The CLI writes the file; the reader still refuses a DTD and every external resource.
            $settings = New-Object Xml.XmlReaderSettings
            $settings.DtdProcessing = [Xml.DtdProcessing]::Prohibit
            $settings.XmlResolver = $null
            $document = New-Object Xml.XmlDocument
            $reader = [Xml.XmlReader]::Create($nip, $settings)
            try {
                $document.Load($reader)
            }
            catch [Xml.XmlException] {
                $failure = "the file is not XML: $($_.Exception.Message)"
            }
            finally {
                $reader.Dispose()
            }
            if (-not $failure) {
                $rootElement = $document.DocumentElement
                $named = @($rootElement.SelectNodes('Profile') | Where-Object { $_.SelectSingleNode('ProfileName').InnerText })
                if ($rootElement.Name -cne 'ArrayOfProfile') {
                    $failure = "the file's root element is $($rootElement.Name), not ArrayOfProfile"
                }
                elseif ($named.Count -eq 0) {
                    $failure = 'the file holds no Profile with a ProfileName'
                }
                elseif ($ExpectProfile) {
                    $expected = @($named | Where-Object { $_.SelectSingleNode('ProfileName').InnerText -ceq $ExpectProfile })
                    if ($expected.Count -eq 0) {
                        $failure = "the file holds no Profile with the ProfileName ""$ExpectProfile""; it holds: " +
                            (($named | ForEach-Object { $_.SelectSingleNode('ProfileName').InnerText }) -join ', ')
                    }
                    elseif ($expected[0].SelectNodes('Settings/ProfileSetting').Count -eq 0) {
                        $failure = "the Profile ""$ExpectProfile"" in the file holds no ProfileSetting"
                    }
                }
            }
        }
        if ($failure) { Write-LogTail $log }
    }
    finally {
        Stop-JobProcess $job
        Remove-VerifyFile $nip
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
    $kept = @(@($nip, $log) + $staged + @($folder) | Where-Object { $_ -and (Test-Path -LiteralPath $_) })
    # A failed check can hold text from the file, such as the profile names that it holds.
    if ($failure) { Write-Host "nvidia nip: $(ConvertTo-PrintableText $failure)" }
    if ($listError) { Write-Host "nvidia nip: $(ConvertTo-PrintableText $listError)" }
    foreach ($path in $kept) { Write-Host "nvidia nip: could not remove $(ConvertTo-PrintableText $path)" }
    if ($failure -or $listError -or $kept.Count -gt 0) { return 1 }
    if ($nothing) { Write-Host $nothing }
    Write-Host 'nvidia nip: ok'
    return 0
}

if ($MyInvocation.InvocationName -ne '.') {
    Assert-NotElevated 'nvidia nip'
    $root = Get-RepoRoot
    $cli = Join-Path $root 'src\Zeroframe.Cli\bin\Debug\net10.0-windows\zeroframe.exe'
    exit (Invoke-NvidiaNip $root $cli $ExpectProfile)
}
