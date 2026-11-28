# File moves and manifest handling for publish.ps1. Never descend into a reparse point, and never move an
# existing file unless the previous publish listed it. Retain the backup if a rollback itself fails.
$PublishManifest = '.zeroframe-publish'

function Invoke-PublishStep([string]$Title, [scriptblock]$Command) {
    Write-Host "== $Title"
    # Bun writes each script line and bun check's result to stderr. When the caller redirects this script's output,
    # Windows PowerShell turns those lines into errors, which Stop would end the script on; the exit code is the test.
    $ErrorActionPreference = 'Continue'
    # If a native program cannot be started, there is no exit code. Do not reuse the last step's success.
    $global:LASTEXITCODE = $null
    & $Command
    if ($null -eq $global:LASTEXITCODE) {
        throw "$Title did not start a native command."
    }
    if ($global:LASTEXITCODE -ne 0) {
        throw "$Title failed (exit code $global:LASTEXITCODE)."
    }
}

function Get-PublishItem([string]$Path) {
    try {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    }
    catch [System.Management.Automation.ItemNotFoundException] {
        return
    }
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Publish won't follow the reparse point $Path."
    }
    $item
}

function Assert-PublishDirectory([string]$Path) {
    $parent = [IO.Path]::GetDirectoryName($Path)
    if ($parent) { Assert-PublishDirectory $parent }
    $item = Get-PublishItem $Path
    if ($item -and -not $item.PSIsContainer) {
        throw "$Path is a file. Pick a directory for -Output."
    }
}

function Get-PublishRelativePath([string]$Relative) {
    # Legacy manifests contain Windows separators. Canonicalize before testing case-insensitive ownership.
    $parts = $Relative.Split([char[]]@('/', '\'))
    foreach ($part in $parts) {
        if (-not $part -or $part -match '[<>:"|?*\x00-\x1f]|[ .]$' -or
            $part -match '^(CON|PRN|AUX|NUL|COM[1-9\u00B9\u00B2\u00B3]|LPT[1-9\u00B9\u00B2\u00B3])(?:\.|$)' -or $part -ieq $PublishManifest) {
            throw "Invalid publish manifest path: '$Relative'."
        }
    }
    return $parts -join [IO.Path]::DirectorySeparatorChar
}

function Get-PublishFile([string]$Root, [string]$Relative) {
    $path = Join-Path $Root $Relative
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($path))
    $item = Get-PublishItem $path
    if ($item -and $item.PSIsContainer) {
        throw "Expected a publish file at $path, but found a directory. Pick a new folder for -Output."
    }
    $item
}

function Copy-PublishNotices([string]$Repository, [string]$Staging) {
    foreach ($name in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        $source = Get-PublishFile $Repository $name
        if (-not $source -or $source.Length -eq 0) {
            throw "Missing or empty publish notice: $name."
        }
        $null = Get-PublishFile $Staging $name
        [IO.File]::Copy($source.FullName, (Join-Path $Staging $name), $false)
    }
}

function Get-PreviousPublish([string]$Output) {
    Assert-PublishDirectory $Output
    $manifest = Get-PublishFile $Output $PublishManifest
    if (-not $manifest) {
        if ((Get-PublishItem $Output) -and (Get-ChildItem -LiteralPath $Output -Force | Select-Object -First 1)) {
            throw "$Output isn't empty and has no list of an earlier publish's files. Pick an empty or new folder for -Output."
        }
        return
    }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($line in Get-Content -LiteralPath $manifest.FullName) {
        if (-not $line) { continue }
        $relative = Get-PublishRelativePath $line
        if (-not $seen.Add($relative)) {
            throw "The previous publish lists '$line' more than once."
        }
        $null = Get-PublishFile $Output $relative
        $relative
    }
}

function Get-StagedPublishFiles([string]$Root, [string]$Relative = '') {
    $dir = if ($Relative) { Join-Path $Root $Relative } else { $Root }
    $null = Get-PublishItem $dir
    foreach ($child in Get-ChildItem -LiteralPath $dir -Force) {
        $item = Get-PublishItem $child.FullName
        $path = if ($Relative) { Join-Path $Relative $item.Name } else { $item.Name }
        $path = Get-PublishRelativePath $path
        if ($item.PSIsContainer) {
            Get-StagedPublishFiles $Root $path
        }
        else {
            $path
        }
    }
}

function New-PublishDirectories([string]$Path, [Collections.Generic.List[string]]$Created) {
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($Path))
    $item = Get-PublishItem $Path
    if ($item) {
        if (-not $item.PSIsContainer) { throw "$Path is a file." }
        return
    }
    New-PublishDirectories ([IO.Path]::GetDirectoryName($Path)) $Created
    $null = [IO.Directory]::CreateDirectory($Path)
    $Created.Add($Path)
}

function Move-PublishFile([string]$Source, [string]$Target) {
    # File.Move without an overwrite option protects a path that appeared after preflight.
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($Source))
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($Target))
    $null = Get-PublishItem $Source
    $null = Get-PublishItem $Target
    [IO.File]::Move($Source, $Target)
}

function Install-PublishFile([string]$Source, [string]$Target) {
    # A move from the sibling staging tree on NTFS can retain the staging ACL. Create the
    # candidate in its destination directory, inheriting permissions there, then rename it
    # to the final path without overwriting. The stage keeps its validated original.
    $folder = [IO.Path]::GetDirectoryName($Target)
    Assert-PublishDirectory $folder
    $null = Get-PublishFile ([IO.Path]::GetDirectoryName($Source)) ([IO.Path]::GetFileName($Source))
    $temp = Join-Path $folder ('.zeroframe-file-' + [Guid]::NewGuid().ToString('N'))
    $madeTemp = $false
    try {
        $destination = [IO.File]::Open($temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $madeTemp = $true
        try {
            $sourceFile = [IO.File]::OpenRead($Source)
            try { $sourceFile.CopyTo($destination) }
            finally { $sourceFile.Dispose() }
        }
        finally { $destination.Dispose() }
        Move-PublishFile $temp $Target
        $madeTemp = $false
    }
    finally {
        if ($madeTemp) {
            try {
                Assert-PublishDirectory $folder
                $null = Get-PublishItem $temp
                [IO.File]::Delete($temp)
            }
            catch { Write-Warning "Could not clean temporary candidate at ${temp}: $($_.Exception.Message)" }
        }
    }
}

function Complete-StagedPublish([string]$Output, [string]$Staging, [string]$Backup, [ref]$KeepBackup) {
    $old = @(Get-PreviousPublish $Output)
    $new = @(Get-StagedPublishFiles $Staging | Sort-Object)
    $owned = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($path in $old) { $null = $owned.Add($path) }
    foreach ($path in $new) {
        if ((Get-PublishFile $Output $path) -and -not $owned.Contains($path)) {
            throw "The new publish would overwrite your file '$path'. Move it or pick a new folder for -Output."
        }
    }
    # List the new files before touching the old output. Keep the same relative-path format and UTF-8.
    [IO.File]::WriteAllLines((Join-Path $Staging $PublishManifest), [string[]]$new, [Text.UTF8Encoding]::new($true))

    $saved = [Collections.Generic.List[string]]::new()
    $installed = [Collections.Generic.List[string]]::new()
    $hashes = @{}
    $created = [Collections.Generic.List[string]]::new()
    $backupDirs = [Collections.Generic.List[string]]::new()
    try {
        New-PublishDirectories $Output $created
        foreach ($path in @($PublishManifest) + $old) {
            $from = Get-PublishFile $Output $path
            if ($from) {
                $to = Join-Path $Backup $path
                New-PublishDirectories ([IO.Path]::GetDirectoryName($to)) $backupDirs
                Move-PublishFile $from.FullName $to
                $saved.Add($path)
            }
        }
        foreach ($path in $new + @($PublishManifest)) {
            $to = Join-Path $Output $path
            New-PublishDirectories ([IO.Path]::GetDirectoryName($to)) $created
            $from = Join-Path $Staging $path
            $hashes[$path] = (Get-FileHash -LiteralPath $from).Hash
            Install-PublishFile $from $to
            $installed.Add($path)
        }
    }
    catch {
        $original = $_
        $errors = [Collections.Generic.List[string]]::new()
        # Move files back, never overwrite a path, and continue to restore the other files after a rollback error.
        for ($i = $installed.Count - 1; $i -ge 0; $i--) {
            $path = $installed[$i]
            try {
                $file = Get-PublishFile $Output $path
                if (-not $file -or (Get-FileHash -LiteralPath $file.FullName).Hash -ne $hashes[$path]) {
                    throw "The output changed during publish; left '$path' untouched."
                }
                [IO.File]::Delete($file.FullName)
            }
            catch { $errors.Add($_.Exception.Message) }
        }
        for ($i = $saved.Count - 1; $i -ge 0; $i--) {
            $path = $saved[$i]
            try { Move-PublishFile (Join-Path $Backup $path) (Join-Path $Output $path) }
            catch { $errors.Add($_.Exception.Message) }
        }
        if ($errors.Count) {
            $KeepBackup.Value = $true
            throw "Publish failed: $($original.Exception.Message) Rollback was incomplete; recover the previous files from $Backup. $($errors -join ' ')"
        }
        for ($i = $created.Count - 1; $i -ge 0; $i--) {
            try { Remove-EmptyPublishDirectory $created[$i] }
            catch { Write-Warning $_.Exception.Message }
        }
        throw $original
    }
    $new
}

function Remove-EmptyPublishDirectory([string]$Path) {
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($Path))
    $item = Get-PublishItem $Path
    if ($item -and $item.PSIsContainer -and -not (Get-ChildItem -LiteralPath $Path -Force | Select-Object -First 1)) {
        [IO.Directory]::Delete($Path)
    }
}

function Remove-OwnedPublishStage([string]$Path) {
    Assert-PublishDirectory ([IO.Path]::GetDirectoryName($Path))
    $item = Get-PublishItem $Path
    if (-not $item) { return }
    if (-not $item.PSIsContainer) { throw "Expected an owned staging directory at $Path." }
    foreach ($child in Get-ChildItem -LiteralPath $Path -Force) {
        $item = Get-PublishItem $child.FullName
        if ($item.PSIsContainer) { Remove-OwnedPublishStage $item.FullName }
        else { [IO.File]::Delete($item.FullName) }
    }
    [IO.Directory]::Delete($Path)
}
