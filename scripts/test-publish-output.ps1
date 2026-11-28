# Filesystem-only regression tests for publish-output.ps1. No build, driver or administration needed.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'publish-output.ps1')

function Write-Example([string]$Folder, [string]$File, [string]$Value) {
    $path = Join-Path $Folder $File
    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $Value)
}

function Assert-Content([string]$Folder, [string]$File, [string]$Expected) {
    $path = Join-Path $Folder $File
    if ([IO.File]::ReadAllText($path) -cne $Expected) { throw "Unexpected content at $path." }
}

function Assert-Fails([scriptblock]$Action, [string]$Message) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -like "*$Message*") { return }
        throw
    }
    throw "Expected failure containing '$Message'."
}

$root = Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-publish-test-' + [Guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($root)
try {
    $output = Join-Path $root 'published'
    $staging = Join-Path $root 'new'
    $backup = Join-Path $root 'previous'
    $keepBackup = $false
    $oldManifest = "app.exe`r`nui\old.js`r`n"
    Write-Example $output $PublishManifest $oldManifest
    Write-Example $output 'app.exe' 'working app'
    Write-Example $output 'ui/old.js' 'old generated asset'
    Write-Example $output 'ui/profile.json' 'user settings'
    Write-Example $staging 'app.exe' 'new app'
    Write-Example $staging 'ui/new.js' 'new generated asset'
    # Stage the repository texts byte-for-byte and track them as generated files.
    $repo = Split-Path -Parent $PSScriptRoot
    Copy-PublishNotices $repo $staging
    foreach ($notice in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        $expected = (Get-FileHash -LiteralPath (Join-Path $repo $notice)).Hash
        $actual = (Get-FileHash -LiteralPath (Join-Path $staging $notice)).Hash
        if ($actual -ne $expected) { throw "The staged notice differs from the repository: $notice." }
    }

    # The old destination remains intact while staged output is checked, including on collision.
    Write-Example $staging 'ui/profile.json' 'must not overwrite'
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'would overwrite your file'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'app.exe' 'working app'
    Assert-Content $output 'ui/profile.json' 'user settings'
    [IO.File]::Delete((Join-Path $staging 'ui/profile.json'))

    # Throw after one replacement was installed; verify the old manifest and all original files are back.
    $originalInstall = ${function:Install-PublishFile}
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Source -eq (Join-Path $staging 'ui/new.js') -and $Target -eq (Join-Path $output 'ui/new.js')) {
            throw 'injected install move failure'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'injected install move failure'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'app.exe' 'working app'
    Assert-Content $output 'ui/old.js' 'old generated asset'
    Assert-Content $output 'ui/profile.json' 'user settings'
    Assert-Content $staging 'app.exe' 'new app'
    if (Test-Path -LiteralPath (Join-Path $output 'ui/new.js')) { throw 'Rollback left a new generated asset behind.' }
    Set-Item -LiteralPath Function:Install-PublishFile -Value $originalInstall
    # The first attempt built its new manifest. A fresh publish starts with a new stage.
    [IO.File]::Delete((Join-Path $staging $PublishManifest))

    $new = @(Complete-StagedPublish $output $staging $backup ([ref]$keepBackup))
    if ($new.Count -ne 4) { throw 'The new manifest should list exactly the generated files.' }
    foreach ($notice in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        if ($notice -cnotin $new) { throw "The publish did not take ownership of $notice." }
        $expected = (Get-FileHash -LiteralPath (Join-Path $repo $notice)).Hash
        $actual = (Get-FileHash -LiteralPath (Join-Path $output $notice)).Hash
        if ($actual -ne $expected) { throw "The published notice differs from the repository: $notice." }
    }
    Assert-Content $output 'app.exe' 'new app'
    Assert-Content $output 'ui/new.js' 'new generated asset'
    Assert-Content $output 'ui/profile.json' 'user settings'
    if (Test-Path -LiteralPath (Join-Path $output 'ui/old.js')) { throw 'Obsolete generated asset survived.' }
    if ((Get-Content -LiteralPath (Join-Path $output $PublishManifest)) -match 'profile.json') {
        throw 'The new publish took ownership of a user file.'
    }

    $missing = Join-Path $root 'missing-notice'
    $null = [IO.Directory]::CreateDirectory($missing)
    Assert-Fails { Copy-PublishNotices $missing $staging } 'Missing or empty publish notice'

    # A legacy entry cannot escape the output or traverse a link, even if it names a real file.
    Write-Example $root 'unrelated.txt' 'outside output'
    Write-Example $output $PublishManifest '../unrelated.txt'
    Assert-Fails { Get-PreviousPublish $output } 'Invalid publish manifest path'
    Assert-Content $root 'unrelated.txt' 'outside output'
    Assert-Fails { Get-PreviousPublish $root } "isn't empty and has no list"

    $outside = Join-Path $root 'outside'
    $link = Join-Path $output 'linked'
    Write-Example $outside 'another.exe' 'outside link'
    try {
        $kind = if ([IO.Path]::DirectorySeparatorChar -eq '\') { 'Junction' } else { 'SymbolicLink' }
        $null = New-Item -ItemType $kind -Path $link -Target $outside
        Write-Example $output $PublishManifest 'linked/another.exe'
        Assert-Fails { Get-PreviousPublish $output } "won't follow the reparse point"
        Assert-Content $outside 'another.exe' 'outside link'
    }
    finally {
        if (Test-Path -LiteralPath $link) { [IO.Directory]::Delete($link) }
    }

    # An output changed by someone else between moves must not be discarded by rollback.
    $output = Join-Path $root 'concurrent'
    $staging = Join-Path $root 'concurrent-new'
    $backup = Join-Path $root 'concurrent-previous'
    $keepBackup = $false
    Write-Example $output $PublishManifest 'app.exe'
    Write-Example $output 'app.exe' 'previous good copy'
    Write-Example $staging 'app.exe' 'candidate'
    Write-Example $staging 'extra.dll' 'second candidate'
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $output 'extra.dll')) {
            Write-Example $output 'app.exe' 'external edit'
            throw 'injected concurrent edit'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'Rollback was incomplete'
    Assert-Content $output 'app.exe' 'external edit'
    Assert-Content $backup 'app.exe' 'previous good copy'
    if (-not $keepBackup) { throw 'The recovery directory should not be cleaned up.' }

    # An executable that could not launch must not inherit the success of the prior command.
    $global:LASTEXITCODE = 0
    Assert-Fails { Invoke-PublishStep 'Starting executable' { } } 'did not start a native command'

    Write-Host 'Publish output safety tests passed.'
}
finally {
    Remove-OwnedPublishStage $root
}
