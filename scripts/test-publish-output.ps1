# Filesystem-only regression tests for publish-output.ps1. No build, driver or administration needed.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'publish-output.ps1')

function Write-Example([string]$Folder, [string]$File, [string]$Value) {
    $path = Join-Path $Folder $File
    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $Value, [Text.UTF8Encoding]::new($false))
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

$repo = Split-Path -Parent $PSScriptRoot
$root = Join-Path ([IO.Path]::GetTempPath()) ('zeroframe-publish-test-' + [Guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($root)
try {
    # --- Atomic staging, swap, user-file preservation, and obsolete asset cleanup ---
    $output = Join-Path $root 'published'
    $staging = Join-Path $root 'new'
    $backup = Join-Path $root 'previous'
    $keepBackup = $false
    $oldManifest = "Zeroframe.App.exe`r`nlicenses\old.txt`r`n"
    Write-Example $output $PublishManifest $oldManifest
    Write-Example $output 'Zeroframe.App.exe' 'old legacy app'
    Write-Example $output 'licenses/old.txt' 'old generated notice'
    Write-Example $output 'profile.json' 'user settings'
    Write-Example $staging 'Zeroframe.exe' 'new single portable binary'

    # The old destination remains intact while staged output is checked, including on collision.
    Write-Example $staging 'profile.json' 'must not overwrite'
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'would overwrite your file'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'Zeroframe.App.exe' 'old legacy app'
    Assert-Content $output 'profile.json' 'user settings'
    [IO.File]::Delete((Join-Path $staging 'profile.json'))

    # Throw after installing Zeroframe.exe (when writing manifest); verify the old manifest and all original files return.
    $originalInstall = ${function:Install-PublishFile}
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $output $PublishManifest)) {
            throw 'injected install move failure'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'injected install move failure'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'Zeroframe.App.exe' 'old legacy app'
    Assert-Content $output 'licenses/old.txt' 'old generated notice'
    Assert-Content $output 'profile.json' 'user settings'
    Assert-Content $staging 'Zeroframe.exe' 'new single portable binary'
    if (Test-Path -LiteralPath (Join-Path $output 'Zeroframe.exe')) { throw 'Rollback left new Zeroframe.exe behind.' }
    Set-Item -LiteralPath Function:Install-PublishFile -Value $originalInstall
    # The first attempt built its new manifest. A fresh publish starts with a new stage.
    [IO.File]::Delete((Join-Path $staging $PublishManifest))

    $new = @(Complete-StagedPublish $output $staging $backup ([ref]$keepBackup))
    if ($new.Count -ne 1 -or $new[0] -cne 'Zeroframe.exe') {
        throw "The new manifest should list only Zeroframe.exe, got: $($new -join ', ')."
    }
    Assert-Content $output 'Zeroframe.exe' 'new single portable binary'
    Assert-Content $output 'profile.json' 'user settings'
    if (Test-Path -LiteralPath (Join-Path $output 'Zeroframe.App.exe')) { throw 'Obsolete legacy app survived.' }
    if (Test-Path -LiteralPath (Join-Path $output 'licenses/old.txt')) { throw 'Obsolete generated asset survived.' }
    if ((Get-Content -LiteralPath (Join-Path $output $PublishManifest)) -match 'profile.json') {
        throw 'The new publish took ownership of a user file.'
    }

    # Replacing a legacy lowercase zeroframe.exe with Zeroframe.exe succeeds and rolls back cleanly on failure.
    $caseOut = Join-Path $root 'legacy-case'
    $caseStage = Join-Path $root 'legacy-case-new'
    $caseBackup = Join-Path $root 'legacy-case-prev'
    $caseKeep = $false
    Write-Example $caseOut $PublishManifest "Zeroframe.App.exe`r`nzeroframe.exe`r`n"
    Write-Example $caseOut 'Zeroframe.App.exe' 'old app'
    Write-Example $caseOut 'zeroframe.exe' 'old cli'
    Write-Example $caseStage 'Zeroframe.exe' 'unified binary'
    $caseNew = @(Complete-StagedPublish $caseOut $caseStage $caseBackup ([ref]$caseKeep))
    if ($caseNew.Count -ne 1 -or $caseNew[0] -cne 'Zeroframe.exe') { throw 'Case upgrade manifest mismatch.' }
    Assert-Content $caseOut 'Zeroframe.exe' 'unified binary'
    if (Test-Path -LiteralPath (Join-Path $caseOut 'Zeroframe.App.exe')) { throw 'Legacy app survived case upgrade.' }

    # --- Manifest path validation and reparse-point refusal ---
    Write-Example $root 'unrelated.txt' 'outside output'
    Write-Example $output $PublishManifest '../unrelated.txt'
    Assert-Fails { Get-PreviousPublish $output } 'Invalid publish manifest path'
    Assert-Content $root 'unrelated.txt' 'outside output'
    Assert-Fails { Get-PreviousPublish $root } "isn't empty and has no list"

    Write-Example $output $PublishManifest "Zeroframe.exe`nZeroframe.exe`n"
    Assert-Fails { Get-PreviousPublish $output } 'more than once'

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

    # --- Concurrent edit protection during rollback ---
    $output = Join-Path $root 'concurrent'
    $staging = Join-Path $root 'concurrent-new'
    $backup = Join-Path $root 'concurrent-previous'
    $keepBackup = $false
    Write-Example $output $PublishManifest 'Zeroframe.exe'
    Write-Example $output 'Zeroframe.exe' 'previous good copy'
    Write-Example $staging 'Zeroframe.exe' 'candidate'
    Write-Example $staging 'extra.bin' 'second candidate'
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $output 'extra.bin')) {
            Write-Example $output 'Zeroframe.exe' 'external edit'
            throw 'injected concurrent edit'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'Rollback was incomplete'
    Assert-Content $output 'Zeroframe.exe' 'external edit'
    Assert-Content $backup 'Zeroframe.exe' 'previous good copy'
    if (-not $keepBackup) { throw 'The recovery directory should not be cleaned up.' }
    Set-Item -LiteralPath Function:Install-PublishFile -Value $originalInstall

    # --- Invoke-PublishStep native command check ---
    $global:LASTEXITCODE = 0
    Assert-Fails { Invoke-PublishStep 'Starting executable' { } } 'did not start a native command'

    # --- Assert-EmbeddedAdminManifest checks (real Win32 RT_MANIFEST + PE32+/AMD64 + XML) ---
    function New-TestPe([string]$OutputExe, [string]$Platform, [string]$ManifestPath, [string]$DecoyText = '') {
        $provider = New-Object Microsoft.CSharp.CSharpCodeProvider
        try {
            $params = New-Object System.CodeDom.Compiler.CompilerParameters
            $params.GenerateExecutable = $true
            $params.GenerateInMemory = $false
            $params.OutputAssembly = $OutputExe
            $opts = "/platform:$Platform"
            if ($ManifestPath) {
                $opts += " /win32manifest:`"$ManifestPath`""
            }
            else {
                $opts += ' /nowin32manifest'
            }
            $params.CompilerOptions = $opts
            $escapedDecoy = $DecoyText -replace '\\', '\\' -replace '"', '\"'
            $source = "public static class Program { public static readonly string Decoy = `"$escapedDecoy`"; public static void Main() { System.Console.WriteLine(Decoy); } }"
            $result = $provider.CompileAssemblyFromSource($params, $source)
            if ($result.Errors.HasErrors) {
                $msgs = @($result.Errors | ForEach-Object { $_.ToString() }) -join '; '
                throw "Failed to compile test PE ${OutputExe}: $msgs"
            }
        }
        finally {
            $provider.Dispose()
        }
    }

    $manifestDir = Join-Path $root 'manifest-check'
    $null = [IO.Directory]::CreateDirectory($manifestDir)
    $releaseManifestPath = Join-Path $repo 'crates\zeroframe-app\manifests\app.manifest'
    $debugManifestPath = Join-Path $repo 'crates\zeroframe-app\manifests\app.debug.manifest'
    $releaseManifestXml = [IO.File]::ReadAllText($releaseManifestPath, [Text.UTF8Encoding]::new($false))
    $decoyString = '<requestedExecutionLevel level="requireAdministrator" uiAccess="false" />'

    # 1. Genuine x64 PE32+ with real Release RT_MANIFEST (requireAdministrator, uiAccess=false) passes.
    $validExe = Join-Path $manifestDir 'valid-admin-x64.exe'
    New-TestPe $validExe 'x64' $releaseManifestPath
    Assert-EmbeddedAdminManifest $validExe

    # 2. Genuine x64 PE32+ with Debug RT_MANIFEST (asInvoker) fails.
    $debugExe = Join-Path $manifestDir 'debug-invoker-x64.exe'
    New-TestPe $debugExe 'x64' $debugManifestPath
    Assert-Fails { Assert-EmbeddedAdminManifest $debugExe } "level='asInvoker'"

    # 3. Genuine x64 PE32+ with XML comment decoy inside RT_MANIFEST and raw string decoy in .rdata fails.
    $commentDecoyManifest = Join-Path $manifestDir 'comment-decoy.manifest'
    $commentDecoyXml = @'
<?xml version="1.0" encoding="utf-8"?>
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v2">
    <security>
      <requestedPrivileges xmlns="urn:schemas-microsoft-com:asm.v3">
        <!-- <requestedExecutionLevel level="requireAdministrator" uiAccess="false" /> -->
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
'@
    [IO.File]::WriteAllText($commentDecoyManifest, $commentDecoyXml, [Text.UTF8Encoding]::new($false))
    $commentDecoyExe = Join-Path $manifestDir 'comment-decoy-x64.exe'
    New-TestPe $commentDecoyExe 'x64' $commentDecoyManifest $decoyString
    Assert-Fails { Assert-EmbeddedAdminManifest $commentDecoyExe } "level='asInvoker'"

    # 4. Genuine x64 PE32+ with uiAccess="true" fails.
    $uiAccessManifest = Join-Path $manifestDir 'uiaccess-true.manifest'
    $uiAccessXml = $releaseManifestXml -replace 'uiAccess="false"', 'uiAccess="true"'
    [IO.File]::WriteAllText($uiAccessManifest, $uiAccessXml, [Text.UTF8Encoding]::new($false))
    $uiAccessExe = Join-Path $manifestDir 'uiaccess-true-x64.exe'
    New-TestPe $uiAccessExe 'x64' $uiAccessManifest
    Assert-Fails { Assert-EmbeddedAdminManifest $uiAccessExe } "uiAccess='true'"

    # 5. Genuine x64 PE32+ without RT_MANIFEST (even with raw string decoy in .rdata) fails.
    $noManifestExe = Join-Path $manifestDir 'nomanifest-decoy-x64.exe'
    New-TestPe $noManifestExe 'x64' '' $decoyString
    Assert-Fails { Assert-EmbeddedAdminManifest $noManifestExe } 'RT_MANIFEST'

    # 6. Genuine 32-bit x86 PE with Release manifest fails AMD64 check.
    $x86Exe = Join-Path $manifestDir 'admin-x86.exe'
    New-TestPe $x86Exe 'x86' $releaseManifestPath
    Assert-Fails { Assert-EmbeddedAdminManifest $x86Exe } 'not an x64 (AMD64) PE binary'

    # 7. Synthetic MZ + filler + raw manifest XML decoy (not a real PE) fails.
    $pePadding = [byte[]](0x4D, 0x5A, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00)
    $filler = [byte[]]::new(64)
    $rawDecoyExe = Join-Path $manifestDir 'raw-decoy.exe'
    [IO.File]::WriteAllBytes($rawDecoyExe, ($pePadding + $filler + [Text.UTF8Encoding]::new($false).GetBytes($releaseManifestXml)))
    Assert-Fails { Assert-EmbeddedAdminManifest $rawDecoyExe } 'not a valid Windows PE executable'

    # 8. Non-PE text file containing manifest XML fails.
    $notPeExe = Join-Path $manifestDir 'notpe.exe'
    [IO.File]::WriteAllText($notPeExe, ('NOT_PE_HEADER ' + $releaseManifestXml), [Text.UTF8Encoding]::new($false))
    Assert-Fails { Assert-EmbeddedAdminManifest $notPeExe } 'not a Windows PE executable'

    # 9. Missing file fails.
    Assert-Fails { Assert-EmbeddedAdminManifest (Join-Path $manifestDir 'missing.exe') } 'missing or empty'

    # 10. Reparse-point directory refuses to follow junction.
    $manifestLink = Join-Path $root 'manifest-junction'
    try {
        $kind = if ([IO.Path]::DirectorySeparatorChar -eq '\') { 'Junction' } else { 'SymbolicLink' }
        $null = New-Item -ItemType $kind -Path $manifestLink -Target $manifestDir
        Assert-Fails { Assert-EmbeddedAdminManifest (Join-Path $manifestLink 'valid-admin-x64.exe') } "won't follow the reparse point"
    }
    finally {
        if (Test-Path -LiteralPath $manifestLink) { [IO.Directory]::Delete($manifestLink) }
    }

    # 11. DTD in manifest XML is prohibited.
    $dtdBytes = [Text.UTF8Encoding]::new($false).GetBytes('<?xml version="1.0"?><!DOCTYPE assembly><assembly xmlns="urn:schemas-microsoft-com:asm.v1"/>')
    Assert-Fails { Assert-AdminManifestXml $dtdBytes 'dtd.exe' } 'DTD'

    # 12. Real built Zeroframe.exe checks when present on disk.
    $realDebugExe = Join-Path $repo 'target\debug\Zeroframe.exe'
    if (Test-Path -LiteralPath $realDebugExe -PathType Leaf) {
        Assert-Fails { Assert-EmbeddedAdminManifest $realDebugExe } "level='asInvoker'"
    }
    $realReleaseExe = Join-Path $repo 'target\release\Zeroframe.exe'
    if (Test-Path -LiteralPath $realReleaseExe -PathType Leaf) {
        Assert-EmbeddedAdminManifest $realReleaseExe
    }

    Write-Host 'Publish output safety tests passed.'
}
finally {
    Remove-OwnedPublishStage $root
}
