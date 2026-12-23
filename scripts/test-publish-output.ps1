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
    $oldManifest = "Zeroframe.App.exe`r`nlicenses\old.txt`r`n"
    Write-Example $output $PublishManifest $oldManifest
    Write-Example $output 'Zeroframe.App.exe' 'working app'
    Write-Example $output 'licenses/old.txt' 'old generated notice'
    Write-Example $output 'profile.json' 'user settings'
    Write-Example $staging 'Zeroframe.App.exe' 'new app'
    Write-Example $staging 'licenses/new.txt' 'new generated notice'
    # Stage the repository texts byte-for-byte and track them as generated files.
    $repo = Split-Path -Parent $PSScriptRoot
    Copy-PublishNotices $repo $staging
    foreach ($notice in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        $expected = (Get-FileHash -LiteralPath (Join-Path $repo $notice)).Hash
        $actual = (Get-FileHash -LiteralPath (Join-Path $staging $notice)).Hash
        if ($actual -ne $expected) { throw "The staged notice differs from the repository: $notice." }
    }

    # The old destination remains intact while staged output is checked, including on collision.
    Write-Example $staging 'profile.json' 'must not overwrite'
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'would overwrite your file'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'Zeroframe.App.exe' 'working app'
    Assert-Content $output 'profile.json' 'user settings'
    [IO.File]::Delete((Join-Path $staging 'profile.json'))

    # Throw after one replacement was installed; verify the old manifest and all original files are back.
    $originalInstall = ${function:Install-PublishFile}
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Source -eq (Join-Path $staging 'licenses/new.txt') -and $Target -eq (Join-Path $output 'licenses/new.txt')) {
            throw 'injected install move failure'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'injected install move failure'
    Assert-Content $output $PublishManifest $oldManifest
    Assert-Content $output 'Zeroframe.App.exe' 'working app'
    Assert-Content $output 'licenses/old.txt' 'old generated notice'
    Assert-Content $output 'profile.json' 'user settings'
    Assert-Content $staging 'Zeroframe.App.exe' 'new app'
    if (Test-Path -LiteralPath (Join-Path $output 'licenses/new.txt')) { throw 'Rollback left a new generated asset behind.' }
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
    Assert-Content $output 'Zeroframe.App.exe' 'new app'
    Assert-Content $output 'licenses/new.txt' 'new generated notice'
    Assert-Content $output 'profile.json' 'user settings'
    if (Test-Path -LiteralPath (Join-Path $output 'licenses/old.txt')) { throw 'Obsolete generated asset survived.' }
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
    Write-Example $output $PublishManifest 'Zeroframe.App.exe'
    Write-Example $output 'Zeroframe.App.exe' 'previous good copy'
    Write-Example $staging 'Zeroframe.App.exe' 'candidate'
    Write-Example $staging 'extra.bin' 'second candidate'
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $output 'extra.bin')) {
            Write-Example $output 'Zeroframe.App.exe' 'external edit'
            throw 'injected concurrent edit'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $output $staging $backup ([ref]$keepBackup) } 'Rollback was incomplete'
    Assert-Content $output 'Zeroframe.App.exe' 'external edit'
    Assert-Content $backup 'Zeroframe.App.exe' 'previous good copy'
    if (-not $keepBackup) { throw 'The recovery directory should not be cleaned up.' }
    Set-Item -LiteralPath Function:Install-PublishFile -Value $originalInstall

    # An executable that could not launch must not inherit the success of the prior command.
    $global:LASTEXITCODE = 0
    Assert-Fails { Invoke-PublishStep 'Starting executable' { } } 'did not start a native command'

    # --- Copy-PublishDependencyNotices (.NET) synthetic fixture tests ---
    function New-DependencyFixture([string]$BaseDir) {
        $nuget = Join-Path $BaseDir 'nuget'
        $assetsDir = Join-Path $BaseDir 'assets-json'
        $null = [IO.Directory]::CreateDirectory($nuget)
        $null = [IO.Directory]::CreateDirectory($assetsDir)

        # Runtime packs (including an unreferenced AspNetCore pack that must be excluded).
        Write-Example $nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\LICENSE.TXT' 'netcore-mit-license'
        Write-Example $nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\THIRD-PARTY-NOTICES.TXT' 'netcore-runtime-tpn'
        Write-Example $nuget 'microsoft.aspnetcore.app.runtime.win-x64\10.0.14\LICENSE.TXT' 'aspnetcore-should-not-ship'

        # Shipped NuGet packages.
        $sqliteNuspec = '<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata><id>Microsoft.Data.Sqlite.Core</id><version>10.0.16</version><authors>Microsoft</authors><license type="expression">MIT</license><copyright>&#169; Microsoft Corporation. All rights reserved.</copyright></metadata></package>'
        Write-Example $nuget 'microsoft.data.sqlite.core\10.0.16\microsoft.data.sqlite.core.nuspec' $sqliteNuspec

        $pclNuspec = '<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata><id>SQLitePCLRaw.core</id><version>2.1.14</version><authors>Eric Sink</authors><license type="expression">Apache-2.0</license><copyright>Copyright 2014-2024 SourceGear, LLC</copyright></metadata></package>'
        Write-Example $nuget 'sqlitepclraw.core\2.1.14\sqlitepclraw.core.nuspec' $pclNuspec

        $sharedTpn = "shared-dotnet-third-party-notices-body`n"
        $mgmtNuspec = '<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata><id>System.Management</id><version>10.0.16</version><authors>Microsoft</authors><license type="expression">MIT</license><copyright>&#169; Microsoft Corporation. All rights reserved.</copyright></metadata></package>'
        Write-Example $nuget 'system.management\10.0.16\system.management.nuspec' $mgmtNuspec
        Write-Example $nuget 'system.management\10.0.16\THIRD-PARTY-NOTICES.TXT' $sharedTpn

        $codeDomNuspec = '<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata><id>System.CodeDom</id><version>10.0.16</version><authors>Microsoft</authors><license type="expression">MIT</license><copyright>&#169; Microsoft Corporation. All rights reserved.</copyright></metadata></package>'
        Write-Example $nuget 'system.codedom\10.0.16\system.codedom.nuspec' $codeDomNuspec
        Write-Example $nuget 'system.codedom\10.0.16\THIRD-PARTY-NOTICES.TXT' $sharedTpn

        $customNuspec = '<package><metadata><id>Contoso.Custom</id><version>1.0.0</version><authors>Contoso</authors><license type="file">LICENSE.txt</license><copyright>Copyright Contoso</copyright></metadata></package>'
        Write-Example $nuget 'contoso.custom\1.0.0\contoso.custom.nuspec' $customNuspec
        Write-Example $nuget 'contoso.custom\1.0.0\LICENSE.txt' 'contoso-license'
        Write-Example $nuget 'contoso.custom\1.0.0\NOTICE.txt' 'contoso-notice'
        Write-Example $nuget 'contoso.custom\1.0.0\THIRD-PARTY-NOTICES.TXT' 'contoso-distinct-tpn'

        # Build-only package that must be excluded.
        Write-Example $nuget 'microsoft.net.illink.tasks\10.0.14\README.txt' 'build-only'

        $nugetJson = ($nuget + '\').Replace('\', '\\')
        $cliAssetsJson = @"
{
  "packageFolders": {
    "$nugetJson": {}
  },
  "project": {
    "frameworks": {
      "net10.0-windows": {
        "frameworkReferences": {
          "Microsoft.NETCore.App": { "privateAssets": "all" }
        },
        "downloadDependencies": [
          { "name": "Microsoft.AspNetCore.App.Runtime.win-x64", "version": "[10.0.14, 10.0.14]" },
          { "name": "Microsoft.NETCore.App.Runtime.win-x64", "version": "[10.0.14, 10.0.14]" }
        ]
      }
    }
  },
  "libraries": {
    "Microsoft.Data.Sqlite.Core/10.0.16": { "type": "package", "path": "microsoft.data.sqlite.core/10.0.16" },
    "SQLitePCLRaw.core/2.1.14": { "type": "package", "path": "sqlitepclraw.core/2.1.14" },
    "System.Management/10.0.16": { "type": "package", "path": "system.management/10.0.16" },
    "System.CodeDom/10.0.16": { "type": "package", "path": "system.codedom/10.0.16" },
    "Contoso.Custom/1.0.0": { "type": "package", "path": "contoso.custom/1.0.0" },
    "Microsoft.NET.ILLink.Tasks/10.0.14": { "type": "package", "path": "microsoft.net.illink.tasks/10.0.14" },
    "Zeroframe.Core/1.0.0": { "type": "project" }
  },
  "targets": {
    "net10.0-windows/win-x64": {
      "Microsoft.Data.Sqlite.Core/10.0.16": { "type": "package", "runtime": { "lib/net8.0/Microsoft.Data.Sqlite.dll": {} } },
      "SQLitePCLRaw.core/2.1.14": { "type": "package", "runtime": { "lib/netstandard2.0/SQLitePCLRaw.core.dll": {} } },
      "System.Management/10.0.16": { "type": "package", "runtime": { "runtimes/win/lib/net10.0/System.Management.dll": {} } },
      "System.CodeDom/10.0.16": { "type": "package", "runtime": { "lib/net10.0/System.CodeDom.dll": {} } },
      "Contoso.Custom/1.0.0": { "type": "package", "runtime": { "lib/net10.0/Contoso.Custom.dll": {} } },
      "Microsoft.NET.ILLink.Tasks/10.0.14": { "type": "package", "build": { "build/Microsoft.NET.ILLink.Tasks.props": {} } },
      "Zeroframe.Core/1.0.0": { "type": "project", "runtime": { "bin/placeholder/Zeroframe.Core.dll": {} } }
    }
  }
}
"@
        $cliAssetsPath = Join-Path $assetsDir 'cli.assets.json'
        [IO.File]::WriteAllText($cliAssetsPath, $cliAssetsJson, [Text.UTF8Encoding]::new($false))

        return [ordered]@{
            Nuget = $nuget
            CliAssets = $cliAssetsPath
        }
    }

    function New-RustMetadataFixture([string]$BaseDir) {
        $crates = Join-Path $BaseDir 'crates'
        $null = [IO.Directory]::CreateDirectory($crates)

        Write-Example $crates 'zeroframe-app\Cargo.toml' '[package]'
        Write-Example $crates 'serde-1.0.0\Cargo.toml' '[package]'
        Write-Example $crates 'serde-1.0.0\LICENSE-MIT' 'serde-mit-license'
        Write-Example $crates 'serde-1.0.0\LICENSE-APACHE' 'serde-apache-license'
        Write-Example $crates 'custom-crate-0.2.0\Cargo.toml' '[package]'
        Write-Example $crates 'custom-crate-0.2.0\legal\CUSTOM-LICENSE.txt' 'custom-crate-license-body'
        Write-Example $crates 'rune-0.0.1\Cargo.toml' '[package]'
        Write-Example $crates 'dev-only-1.0.0\Cargo.toml' '[package]'
        Write-Example $crates 'build-only-1.0.0\Cargo.toml' '[package]'

        $appManifest = (Join-Path $crates 'zeroframe-app\Cargo.toml').Replace('\', '\\')
        $serdeManifest = (Join-Path $crates 'serde-1.0.0\Cargo.toml').Replace('\', '\\')
        $customManifest = (Join-Path $crates 'custom-crate-0.2.0\Cargo.toml').Replace('\', '\\')
        $runeManifest = (Join-Path $crates 'rune-0.0.1\Cargo.toml').Replace('\', '\\')
        $devManifest = (Join-Path $crates 'dev-only-1.0.0\Cargo.toml').Replace('\', '\\')
        $buildManifest = (Join-Path $crates 'build-only-1.0.0\Cargo.toml').Replace('\', '\\')

        $json = @"
{
  "packages": [
    {
      "id": "path+file:///repo/zeroframe-app#0.1.0",
      "name": "zeroframe-app",
      "version": "0.1.0",
      "manifest_path": "$appManifest",
      "license": "MIT",
      "license_file": null,
      "repository": "https://github.com/DocksDocks/zeroframe",
      "source": null
    },
    {
      "id": "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0",
      "name": "serde",
      "version": "1.0.0",
      "manifest_path": "$serdeManifest",
      "license": "MIT OR Apache-2.0",
      "license_file": null,
      "repository": "https://github.com/serde-rs/serde",
      "source": "registry+https://github.com/rust-lang/crates.io-index"
    },
    {
      "id": "registry+https://github.com/rust-lang/crates.io-index#custom-crate@0.2.0",
      "name": "custom-crate",
      "version": "0.2.0",
      "manifest_path": "$customManifest",
      "license": null,
      "license_file": "legal/CUSTOM-LICENSE.txt",
      "repository": null,
      "source": "registry+https://github.com/rust-lang/crates.io-index"
    },
    {
      "id": "git+https://github.com/example/rune#rune@0.0.1",
      "name": "rune",
      "version": "0.0.1",
      "manifest_path": "$runeManifest",
      "license": "MIT",
      "license_file": null,
      "repository": "https://github.com/example/rune",
      "source": "git+https://github.com/example/rune"
    },
    {
      "id": "registry+https://github.com/rust-lang/crates.io-index#dev-only@1.0.0",
      "name": "dev-only",
      "version": "1.0.0",
      "manifest_path": "$devManifest",
      "license": null,
      "license_file": null,
      "repository": null,
      "source": "registry+https://github.com/rust-lang/crates.io-index"
    },
    {
      "id": "registry+https://github.com/rust-lang/crates.io-index#build-only@1.0.0",
      "name": "build-only",
      "version": "1.0.0",
      "manifest_path": "$buildManifest",
      "license": null,
      "license_file": null,
      "repository": null,
      "source": "registry+https://github.com/rust-lang/crates.io-index"
    }
  ],
  "workspace_members": [
    "path+file:///repo/zeroframe-app#0.1.0"
  ],
  "resolve": {
    "nodes": [
      {
        "id": "path+file:///repo/zeroframe-app#0.1.0",
        "deps": [
          { "name": "serde", "pkg": "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] },
          { "name": "rune", "pkg": "git+https://github.com/example/rune#rune@0.0.1", "dep_kinds": [ { "kind": null, "target": null } ] },
          { "name": "dev_only", "pkg": "registry+https://github.com/rust-lang/crates.io-index#dev-only@1.0.0", "dep_kinds": [ { "kind": "dev", "target": null } ] },
          { "name": "build_only", "pkg": "registry+https://github.com/rust-lang/crates.io-index#build-only@1.0.0", "dep_kinds": [ { "kind": "build", "target": null } ] }
        ]
      },
      {
        "id": "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0",
        "deps": [
          { "name": "custom_crate", "pkg": "registry+https://github.com/rust-lang/crates.io-index#custom-crate@0.2.0", "dep_kinds": [ { "kind": null, "target": null } ] }
        ]
      },
      {
        "id": "registry+https://github.com/rust-lang/crates.io-index#custom-crate@0.2.0",
        "deps": []
      },
      {
        "id": "git+https://github.com/example/rune#rune@0.0.1",
        "deps": []
      },
      {
        "id": "registry+https://github.com/rust-lang/crates.io-index#dev-only@1.0.0",
        "deps": []
      },
      {
        "id": "registry+https://github.com/rust-lang/crates.io-index#build-only@1.0.0",
        "deps": []
      }
    ]
  }
}
"@
        return [ordered]@{
            Crates = $crates
            MetadataJson = $json
        }
    }

    $depRoot = Join-Path $root 'dep-notices'
    $fx = New-DependencyFixture $depRoot
    $rustFx = New-RustMetadataFixture $depRoot
    $depStage = Join-Path $depRoot 'stage'
    $depOut = Join-Path $depRoot 'out'
    $depBackup = Join-Path $depRoot 'backup'
    $depKeepBackup = $false
    Write-Example $depStage 'Zeroframe.App.exe' 'staged rust app'
    Write-Example $depStage 'zeroframe.exe' 'staged cli'
    Copy-PublishNotices $repo $depStage

    Copy-PublishDependencyNotices -Root $depRoot -Staging $depStage `
        -AssetsFiles @($fx.CliAssets) `
        -LicenseAssets (Join-Path $repo 'assets\licenses') `
        -SdkVersion '10.0.200' -GitSha 'deadbeef1234'

    Copy-PublishRustNotices -Root $depRoot -Staging $depStage `
        -GitSha 'deadbeef1234' -MetadataJson $rustFx.MetadataJson

    # Verify byte-for-byte copying of dotnet & Rust notices.
    $byteChecks = @(
        @{ Src = (Join-Path $repo 'assets\licenses\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt'); Dst = 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt' },
        @{ Src = (Join-Path $repo 'assets\licenses\MIT-Microsoft.txt'); Dst = 'licenses\dotnet\MIT-Microsoft.txt' },
        @{ Src = (Join-Path $repo 'assets\licenses\Apache-2.0.txt'); Dst = 'licenses\dotnet\Apache-2.0.txt' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\LICENSE.TXT'); Dst = 'licenses\dotnet\Microsoft.NETCore.App.Runtime.win-x64-10.0.14-LICENSE.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\Microsoft.NETCore.App.Runtime.win-x64-10.0.14-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'system.management\10.0.16\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\dotnet-packages-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'contoso.custom\1.0.0\LICENSE.txt'); Dst = 'licenses\dotnet\Contoso.Custom-1.0.0-LICENSE.txt' },
        @{ Src = (Join-Path $fx.Nuget 'contoso.custom\1.0.0\NOTICE.txt'); Dst = 'licenses\dotnet\Contoso.Custom-1.0.0-NOTICE.txt' },
        @{ Src = (Join-Path $fx.Nuget 'contoso.custom\1.0.0\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\Contoso.Custom-1.0.0-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $rustFx.Crates 'serde-1.0.0\LICENSE-MIT'); Dst = 'licenses\rust\serde-1.0.0\LICENSE-MIT' },
        @{ Src = (Join-Path $rustFx.Crates 'serde-1.0.0\LICENSE-APACHE'); Dst = 'licenses\rust\serde-1.0.0\LICENSE-APACHE' },
        @{ Src = (Join-Path $rustFx.Crates 'custom-crate-0.2.0\legal\CUSTOM-LICENSE.txt'); Dst = 'licenses\rust\custom-crate-0.2.0\CUSTOM-LICENSE.txt' }
    )
    foreach ($chk in $byteChecks) {
        $dstPath = Join-Path $depStage $chk.Dst
        if (-not (Test-Path -LiteralPath $dstPath -PathType Leaf)) {
            throw "Expected staged dependency notice missing: $($chk.Dst)."
        }
        $srcHash = (Get-FileHash -LiteralPath $chk.Src -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash -LiteralPath $dstPath -Algorithm SHA256).Hash
        if ($srcHash -ne $dstHash) {
            throw "Staged notice byte mismatch at $($chk.Dst)."
        }
    }

    # Verify SPDX_MANIFEST.txt records SPDX-only crates (UTF-8 no-BOM, LF).
    $spdxPath = Join-Path $depStage 'licenses\rust\SPDX_MANIFEST.txt'
    $spdxBytes = [IO.File]::ReadAllBytes($spdxPath)
    if ($spdxBytes.Length -ge 3 -and $spdxBytes[0] -eq 0xEF -and $spdxBytes[1] -eq 0xBB -and $spdxBytes[2] -eq 0xBF) {
        throw 'licenses\rust\SPDX_MANIFEST.txt should be UTF-8 without BOM.'
    }
    $spdxText = [IO.File]::ReadAllText($spdxPath, [Text.UTF8Encoding]::new($false))
    if ($spdxText.Contains("`r")) { throw 'licenses\rust\SPDX_MANIFEST.txt should use LF line endings.' }
    if (-not $spdxText.Contains('- rune 0.0.1 | license: MIT | source: https://github.com/example/rune')) {
        throw "licenses\rust\SPDX_MANIFEST.txt missing SPDX-only crate rune."
    }
    if ($spdxText.Contains('serde 1.0.0') -or $spdxText.Contains('dev-only') -or $spdxText.Contains('build-only')) {
        throw 'licenses\rust\SPDX_MANIFEST.txt should only list runtime SPDX-only crates.'
    }

    # Verify excluded packs/packages and deduplicated THIRD-PARTY-NOTICES.TXT were NOT copied per-package.
    foreach ($mustNotExist in @(
        'licenses\dotnet\Microsoft.AspNetCore.App.Runtime.win-x64-10.0.14-LICENSE.TXT',
        'licenses\dotnet\System.Management-10.0.16-THIRD-PARTY-NOTICES.TXT',
        'licenses\dotnet\System.CodeDom-10.0.16-THIRD-PARTY-NOTICES.TXT'
    )) {
        if (Test-Path -LiteralPath (Join-Path $depStage $mustNotExist)) {
            throw "Unexpected staged notice exists: $mustNotExist."
        }
    }

    # Verify INVENTORY.txt contents (UTF-8 no-BOM, LF line endings) include both .NET and Rust sections.
    $invPath = Join-Path $depStage 'licenses\INVENTORY.txt'
    $invBytes = [IO.File]::ReadAllBytes($invPath)
    if ($invBytes.Length -ge 3 -and $invBytes[0] -eq 0xEF -and $invBytes[1] -eq 0xBB -and $invBytes[2] -eq 0xBF) {
        throw 'licenses\INVENTORY.txt should be UTF-8 without BOM.'
    }
    $invText = [IO.File]::ReadAllText($invPath, [Text.UTF8Encoding]::new($false))
    if ($invText.Contains("`r")) { throw 'licenses\INVENTORY.txt should use LF line endings.' }
    foreach ($expectedToken in @(
        'Git SHA: deadbeef1234',
        '.NET SDK: 10.0.200',
        'Microsoft.NETCore.App.Runtime.win-x64 10.0.14',
        'Microsoft.Data.Sqlite.Core 10.0.16',
        'SQLitePCLRaw.core 2.1.14',
        'Copyright 2014-2024 SourceGear, LLC',
        'System.Management 10.0.16',
        'System.CodeDom 10.0.16',
        'licenses/dotnet/dotnet-packages-THIRD-PARTY-NOTICES.TXT',
        'Contoso.Custom 1.0.0',
        'licenses/dotnet/Contoso.Custom-1.0.0-THIRD-PARTY-NOTICES.TXT',
        '[Rust Crates]',
        '- serde 1.0.0 | license: MIT OR Apache-2.0 | source: https://github.com/serde-rs/serde | files: licenses/rust/serde-1.0.0/LICENSE-APACHE, licenses/rust/serde-1.0.0/LICENSE-MIT',
        '- custom-crate 0.2.0 | license: file:legal/CUSTOM-LICENSE.txt | source: registry+https://github.com/rust-lang/crates.io-index | files: licenses/rust/custom-crate-0.2.0/CUSTOM-LICENSE.txt',
        '- rune 0.0.1 | license: MIT | source: https://github.com/example/rune | files: licenses/rust/SPDX_MANIFEST.txt'
    )) {
        if (-not $invText.Contains($expectedToken)) {
            throw "licenses\INVENTORY.txt is missing expected entry: $expectedToken"
        }
    }
    foreach ($excludedToken in @('Microsoft.AspNetCore.App.Runtime.win-x64', 'Microsoft.NET.ILLink.Tasks', 'Zeroframe.Core', 'dev-only', 'build-only', 'zeroframe-app')) {
        if ($invText.Contains($excludedToken)) {
            throw "licenses\INVENTORY.txt should not include: $excludedToken"
        }
    }

    # Verify standalone Copy-PublishRustNotices creates licenses\INVENTORY.txt header when absent.
    $rustOnlyStage = Join-Path $root 'rust-only-stage'
    $null = [IO.Directory]::CreateDirectory($rustOnlyStage)
    Copy-PublishRustNotices -Root $depRoot -Staging $rustOnlyStage -GitSha 'cafebabe9999' -MetadataJson $rustFx.MetadataJson
    $rustOnlyInv = [IO.File]::ReadAllText((Join-Path $rustOnlyStage 'licenses\INVENTORY.txt'), [Text.UTF8Encoding]::new($false))
    if (-not $rustOnlyInv.Contains('Git SHA: cafebabe9999') -or -not $rustOnlyInv.Contains('[Rust Crates]')) {
        throw 'Standalone Copy-PublishRustNotices did not create licenses\INVENTORY.txt header.'
    }

    # Verify manifest ownership and clean rollback of nested licenses\rust\ paths via Complete-StagedPublish.
    Write-Example $depOut $PublishManifest "Zeroframe.App.exe`r`n"
    Write-Example $depOut 'Zeroframe.App.exe' 'old app'
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $depOut 'licenses\rust\SPDX_MANIFEST.txt')) {
            throw 'injected nested rust licenses failure'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $depOut $depStage $depBackup ([ref]$depKeepBackup) } 'injected nested rust licenses failure'
    Assert-Content $depOut 'Zeroframe.App.exe' 'old app'
    if (Test-Path -LiteralPath (Join-Path $depOut 'licenses')) {
        throw 'Rollback left nested licenses directory behind.'
    }
    Set-Item -LiteralPath Function:Install-PublishFile -Value $originalInstall
    [IO.File]::Delete((Join-Path $depStage $PublishManifest))

    $depWritten = @(Complete-StagedPublish $depOut $depStage $depBackup ([ref]$depKeepBackup))
    foreach ($ownedPath in @(
        'licenses\INVENTORY.txt',
        'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt',
        'licenses\dotnet\dotnet-packages-THIRD-PARTY-NOTICES.TXT',
        'licenses\rust\SPDX_MANIFEST.txt',
        'licenses\rust\serde-1.0.0\LICENSE-MIT',
        'licenses\rust\custom-crate-0.2.0\CUSTOM-LICENSE.txt'
    )) {
        if ($ownedPath -cnotin $depWritten) {
            throw "Published manifest did not take ownership of nested path: $ownedPath."
        }
        if (-not (Test-Path -LiteralPath (Join-Path $depOut $ownedPath) -PathType Leaf)) {
            throw "Published nested file missing at output: $ownedPath."
        }
    }

    # Verify New-PublishZip writes forward-slash relative paths and excludes .zeroframe-publish.
    $testZip = Join-Path $root 'Zeroframe-win-x64.zip'
    New-PublishZip $depOut $depWritten $testZip
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zipRead = [IO.Compression.ZipFile]::OpenRead($testZip)
    try {
        $entryNames = @($zipRead.Entries | ForEach-Object { $_.FullName })
        if ($entryNames.Count -ne $depWritten.Count) {
            throw "ZIP entry count mismatch: expected $($depWritten.Count), got $($entryNames.Count)."
        }
        foreach ($en in $entryNames) {
            if ($en.Contains('\')) { throw "ZIP entry contains backslash: $en" }
            if ($en -ieq $PublishManifest) { throw 'ZIP should not include .zeroframe-publish.' }
        }
        foreach ($reqEntry in 'Zeroframe.App.exe', 'zeroframe.exe', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'licenses/INVENTORY.txt', 'licenses/rust/SPDX_MANIFEST.txt') {
            if ($reqEntry -cnotin $entryNames) { throw "ZIP missing expected entry: $reqEntry" }
        }
    }
    finally {
        $zipRead.Dispose()
    }

    # Fail-closed: Rust crate lacking BOTH license and license_file.
    $noLicRoot = Join-Path $root 'fail-rust-no-license'
    Write-Example $noLicRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $noLicRoot 'crates\unlicensed-1.0.0\Cargo.toml' '[package]'
    $nlApp = (Join-Path $noLicRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
    $nlBad = (Join-Path $noLicRoot 'crates\unlicensed-1.0.0\Cargo.toml').Replace('\', '\\')
    $noLicMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$nlApp", "license": "MIT", "license_file": null },
    { "id": "bad#1.0.0", "name": "unlicensed", "version": "1.0.0", "manifest_path": "$nlBad", "license": null, "license_file": null }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "unlicensed", "pkg": "bad#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "bad#1.0.0", "deps": [] }
    ]
  }
}
"@
    $noLicStage = Join-Path $noLicRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($noLicStage)
    Assert-Fails {
        Copy-PublishRustNotices -Root $noLicRoot -Staging $noLicStage -MetadataJson $noLicMeta
    } 'lacks both a license SPDX expression and a license_file'

    # Fail-closed: Rust crate declaring missing license_file.
    $missFileRoot = Join-Path $root 'fail-rust-missing-file'
    Write-Example $missFileRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $missFileRoot 'crates\missing-lic-1.0.0\Cargo.toml' '[package]'
    $mfApp = (Join-Path $missFileRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
    $mfBad = (Join-Path $missFileRoot 'crates\missing-lic-1.0.0\Cargo.toml').Replace('\', '\\')
    $missFileMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$mfApp", "license": "MIT", "license_file": null },
    { "id": "bad#1.0.0", "name": "missing-lic", "version": "1.0.0", "manifest_path": "$mfBad", "license": null, "license_file": "NO_SUCH_LICENSE.txt" }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "missing_lic", "pkg": "bad#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "bad#1.0.0", "deps": [] }
    ]
  }
}
"@
    $missFileStage = Join-Path $missFileRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($missFileStage)
    Assert-Fails {
        Copy-PublishRustNotices -Root $missFileRoot -Staging $missFileStage -MetadataJson $missFileMeta
    } 'is missing or not a file'

    # Fail-closed: Rust crate license_file with .. traversal is rejected even when target exists outside manifestDir.
    $rustTravRoot = Join-Path $root 'fail-rust-license-traversal'
    Write-Example $rustTravRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $rustTravRoot 'crates\evil-crate-1.0.0\Cargo.toml' '[package]'
    Write-Example $rustTravRoot 'crates\secret-outside.txt' 'outside crate dir'
    $rtApp = (Join-Path $rustTravRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
    $rtBad = (Join-Path $rustTravRoot 'crates\evil-crate-1.0.0\Cargo.toml').Replace('\', '\\')
    $rustTravMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$rtApp", "license": "MIT", "license_file": null },
    { "id": "evil#1.0.0", "name": "evil-crate", "version": "1.0.0", "manifest_path": "$rtBad", "license": null, "license_file": "../secret-outside.txt" }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "evil_crate", "pkg": "evil#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "evil#1.0.0", "deps": [] }
    ]
  }
}
"@
    $rustTravStage = Join-Path $rustTravRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($rustTravStage)
    Assert-Fails {
        Copy-PublishRustNotices -Root $rustTravRoot -Staging $rustTravStage -MetadataJson $rustTravMeta
    } 'Invalid publish manifest path'

    # Fail-closed: Rust crate license_file with a rooted path is rejected even when the file exists.
    $outsideAbs = (Join-Path $rustTravRoot 'crates\secret-outside.txt').Replace('\', '\\')
    $rustRootedMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$rtApp", "license": "MIT", "license_file": null },
    { "id": "evil#1.0.0", "name": "evil-crate", "version": "1.0.0", "manifest_path": "$rtBad", "license": null, "license_file": "$outsideAbs" }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "evil_crate", "pkg": "evil#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "evil#1.0.0", "deps": [] }
    ]
  }
}
"@
    $rustRootedStage = Join-Path $rustTravRoot 'stage-rooted'
    $null = [IO.Directory]::CreateDirectory($rustRootedStage)
    Assert-Fails {
        Copy-PublishRustNotices -Root $rustTravRoot -Staging $rustRootedStage -MetadataJson $rustRootedMeta
    } 'declares rooted license_file'

    # Fail-closed: Rust crate license_file traversing an intermediate reparse point inside manifestDir is rejected.
    $rpLicRoot = Join-Path $root 'fail-rust-license-sub-reparse'
    $rpLicOutside = Join-Path $rpLicRoot 'outside-legal'
    $rpLicCrate = Join-Path $rpLicRoot 'crates\linked-sub-1.0.0'
    $rpLicSubLink = Join-Path $rpLicCrate 'legal'
    Write-Example $rpLicRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $rpLicCrate 'Cargo.toml' '[package]'
    Write-Example $rpLicOutside 'LICENSE.txt' 'outside legal target'
    try {
        $kind = if ([IO.Path]::DirectorySeparatorChar -eq '\') { 'Junction' } else { 'SymbolicLink' }
        $null = New-Item -ItemType $kind -Path $rpLicSubLink -Target $rpLicOutside
        $rplApp = (Join-Path $rpLicRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
        $rplCrate = (Join-Path $rpLicCrate 'Cargo.toml').Replace('\', '\\')
        $rpLicMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$rplApp", "license": "MIT", "license_file": null },
    { "id": "sub#1.0.0", "name": "linked-sub", "version": "1.0.0", "manifest_path": "$rplCrate", "license": null, "license_file": "legal/LICENSE.txt" }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "linked_sub", "pkg": "sub#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "sub#1.0.0", "deps": [] }
    ]
  }
}
"@
        $rpLicStage = Join-Path $rpLicRoot 'stage'
        $null = [IO.Directory]::CreateDirectory($rpLicStage)
        Assert-Fails {
            Copy-PublishRustNotices -Root $rpLicRoot -Staging $rpLicStage -MetadataJson $rpLicMeta
        } "won't follow the reparse point"
    }
    finally {
        if (Test-Path -LiteralPath $rpLicSubLink) { [IO.Directory]::Delete($rpLicSubLink) }
    }

    # Fail-closed: Rust crate with disallowed copyleft or unknown SPDX expression is rejected.
    $gplRustRoot = Join-Path $root 'fail-rust-gpl'
    Write-Example $gplRustRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $gplRustRoot 'crates\copyleft-1.0.0\Cargo.toml' '[package]'
    Write-Example $gplRustRoot 'crates\copyleft-1.0.0\LICENSE' 'gpl-text'
    $grApp = (Join-Path $gplRustRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
    $grBad = (Join-Path $gplRustRoot 'crates\copyleft-1.0.0\Cargo.toml').Replace('\', '\\')
    foreach ($badSpdx in 'GPL-3.0-only', 'MIT AND LGPL-2.1-only', 'Proprietary-1.0') {
        $grMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$grApp", "license": "MIT", "license_file": null },
    { "id": "bad#1.0.0", "name": "copyleft", "version": "1.0.0", "manifest_path": "$grBad", "license": "$badSpdx", "license_file": null }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "copyleft", "pkg": "bad#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "bad#1.0.0", "deps": [] }
    ]
  }
}
"@
        $grStage = Join-Path $gplRustRoot ('stage-' + ($badSpdx -replace '[^A-Za-z0-9]', '-'))
        $null = [IO.Directory]::CreateDirectory($grStage)
        Assert-Fails {
            Copy-PublishRustNotices -Root $gplRustRoot -Staging $grStage -MetadataJson $grMeta
        } 'disallowed or unsupported SPDX license token'
    }

    # Deduplication by resolved full path (not bare filename): both legal/LICENSE and root LICENSE are staged.
    $sameNameRoot = Join-Path $root 'rust-same-basename-licenses'
    Write-Example $sameNameRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $sameNameRoot 'crates\dual-1.0.0\Cargo.toml' '[package]'
    Write-Example $sameNameRoot 'crates\dual-1.0.0\LICENSE' 'root-license-body'
    Write-Example $sameNameRoot 'crates\dual-1.0.0\legal\LICENSE' 'nested-license-body'
    $snApp = (Join-Path $sameNameRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
    $snDual = (Join-Path $sameNameRoot 'crates\dual-1.0.0\Cargo.toml').Replace('\', '\\')
    $sameNameMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$snApp", "license": "MIT", "license_file": null },
    { "id": "dual#1.0.0", "name": "dual", "version": "1.0.0", "manifest_path": "$snDual", "license": "MIT AND OFL-1.1", "license_file": "legal/LICENSE" }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "dual", "pkg": "dual#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "dual#1.0.0", "deps": [] }
    ]
  }
}
"@
    $sameNameStage = Join-Path $sameNameRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($sameNameStage)
    Copy-PublishRustNotices -Root $sameNameRoot -Staging $sameNameStage -MetadataJson $sameNameMeta
    Assert-Content $sameNameStage 'licenses\rust\dual-1.0.0\LICENSE' 'root-license-body'
    Assert-Content $sameNameStage 'licenses\rust\dual-1.0.0\legal\LICENSE' 'nested-license-body'

    # Fail-closed: Rust crate manifest directory is a reparse point (junction).
    $rpRoot = Join-Path $root 'fail-rust-reparse'
    $rpTarget = Join-Path $rpRoot 'real-crate'
    $rpLink = Join-Path $rpRoot 'crates\linked-crate-1.0.0'
    Write-Example $rpRoot 'crates\zeroframe-app\Cargo.toml' '[package]'
    Write-Example $rpTarget 'Cargo.toml' '[package]'
    Write-Example $rpTarget 'LICENSE' 'reparse-license'
    try {
        $kind = if ([IO.Path]::DirectorySeparatorChar -eq '\') { 'Junction' } else { 'SymbolicLink' }
        $null = New-Item -ItemType $kind -Path $rpLink -Target $rpTarget
        $rpApp = (Join-Path $rpRoot 'crates\zeroframe-app\Cargo.toml').Replace('\', '\\')
        $rpLinkedManifest = (Join-Path $rpLink 'Cargo.toml').Replace('\', '\\')
        $rpMeta = @"
{
  "packages": [
    { "id": "app#0.1.0", "name": "zeroframe-app", "version": "0.1.0", "manifest_path": "$rpApp", "license": "MIT", "license_file": null },
    { "id": "linked#1.0.0", "name": "linked-crate", "version": "1.0.0", "manifest_path": "$rpLinkedManifest", "license": "MIT", "license_file": null }
  ],
  "workspace_members": [ "app#0.1.0" ],
  "resolve": {
    "nodes": [
      { "id": "app#0.1.0", "deps": [ { "name": "linked_crate", "pkg": "linked#1.0.0", "dep_kinds": [ { "kind": null, "target": null } ] } ] },
      { "id": "linked#1.0.0", "deps": [] }
    ]
  }
}
"@
        $rpStage = Join-Path $rpRoot 'stage'
        $null = [IO.Directory]::CreateDirectory($rpStage)
        Assert-Fails {
            Copy-PublishRustNotices -Root $rpRoot -Staging $rpStage -MetadataJson $rpMeta
        } "won't follow the reparse point"
    }
    finally {
        if (Test-Path -LiteralPath $rpLink) { [IO.Directory]::Delete($rpLink) }
    }

    # Fail-closed: shipped NuGet package with unmapped SPDX expression (GPL-3.0-only) and no license file.
    $gplRoot = Join-Path $root 'fail-gpl'
    $gplFx = New-DependencyFixture $gplRoot
    $gplNuspec = '<package><metadata><id>Example.Gpl</id><version>1.0.0</version><authors>Someone</authors><license type="expression">GPL-3.0-only</license><copyright>Copyright Someone</copyright></metadata></package>'
    Write-Example $gplFx.Nuget 'example.gpl\1.0.0\example.gpl.nuspec' $gplNuspec
    $gplNugetJson = ($gplFx.Nuget + '\').Replace('\', '\\')
    $gplAssets = Join-Path $gplRoot 'gpl.assets.json'
    [IO.File]::WriteAllText($gplAssets, @"
{
  "packageFolders": { "$gplNugetJson": {} },
  "project": { "frameworks": { "net10.0-windows": { "frameworkReferences": {}, "downloadDependencies": [] } } },
  "libraries": { "Example.Gpl/1.0.0": { "type": "package", "path": "example.gpl/1.0.0" } },
  "targets": { "net10.0-windows/win-x64": { "Example.Gpl/1.0.0": { "type": "package", "runtime": { "lib/net10.0/Example.Gpl.dll": {} } } } }
}
"@, [Text.UTF8Encoding]::new($false))
    $gplStage = Join-Path $gplRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($gplStage)
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $gplRoot -Staging $gplStage `
            -AssetsFiles @($gplAssets) -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'no supported SPDX license expression'

    # Fail-closed: non-Microsoft MIT package with no on-disk LICENSE file.
    $nonMsRoot = Join-Path $root 'fail-nonms-mit'
    $nonMsFx = New-DependencyFixture $nonMsRoot
    $nonMsNuspec = '<package><metadata><id>ThirdParty.Mit</id><version>2.0.0</version><authors>Jane Doe</authors><license type="expression">MIT</license><copyright>Copyright Jane Doe</copyright></metadata></package>'
    Write-Example $nonMsFx.Nuget 'thirdparty.mit\2.0.0\thirdparty.mit.nuspec' $nonMsNuspec
    $nonMsNugetJson = ($nonMsFx.Nuget + '\').Replace('\', '\\')
    $nonMsAssets = Join-Path $nonMsRoot 'nonms.assets.json'
    [IO.File]::WriteAllText($nonMsAssets, @"
{
  "packageFolders": { "$nonMsNugetJson": {} },
  "project": { "frameworks": { "net10.0-windows": { "frameworkReferences": {}, "downloadDependencies": [] } } },
  "libraries": { "ThirdParty.Mit/2.0.0": { "type": "package", "path": "thirdparty.mit/2.0.0" } },
  "targets": { "net10.0-windows/win-x64": { "ThirdParty.Mit/2.0.0": { "type": "package", "runtime": { "lib/net10.0/ThirdParty.Mit.dll": {} } } } }
}
"@, [Text.UTF8Encoding]::new($false))
    $nonMsStage = Join-Path $nonMsRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($nonMsStage)
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $nonMsRoot -Staging $nonMsStage `
            -AssetsFiles @($nonMsAssets) -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'not copyrighted by Microsoft'

    # Fail-closed: MIT package with Microsoft in Authors but non-Microsoft Copyright (and no on-disk LICENSE).
    $msAuthRoot = Join-Path $root 'fail-ms-authors-only'
    $msAuthFx = New-DependencyFixture $msAuthRoot
    $msAuthNuspec = '<package><metadata><id>Community.Mit</id><version>1.0.0</version><authors>Microsoft, Community</authors><license type="expression">MIT</license><copyright>Copyright Contoso Contributors</copyright></metadata></package>'
    Write-Example $msAuthFx.Nuget 'community.mit\1.0.0\community.mit.nuspec' $msAuthNuspec
    $msAuthNugetJson = ($msAuthFx.Nuget + '\').Replace('\', '\\')
    $msAuthAssets = Join-Path $msAuthRoot 'msauth.assets.json'
    [IO.File]::WriteAllText($msAuthAssets, @"
{
  "packageFolders": { "$msAuthNugetJson": {} },
  "project": { "frameworks": { "net10.0-windows": { "frameworkReferences": {}, "downloadDependencies": [] } } },
  "libraries": { "Community.Mit/1.0.0": { "type": "package", "path": "community.mit/1.0.0" } },
  "targets": { "net10.0-windows/win-x64": { "Community.Mit/1.0.0": { "type": "package", "runtime": { "lib/net10.0/Community.Mit.dll": {} } } } }
}
"@, [Text.UTF8Encoding]::new($false))
    $msAuthStage = Join-Path $msAuthRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($msAuthStage)
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $msAuthRoot -Staging $msAuthStage `
            -AssetsFiles @($msAuthAssets) -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'not copyrighted by Microsoft'

    # Payload asset selection: buildTransitive-only and contentFiles(copyToOutput=false) excluded;
    # resource and contentFiles(copyToOutput=true) included; duplicate THIRD-PARTY-NOTICES* in one package deduplicated.
    $payloadRoot = Join-Path $root 'payload-selection'
    $payloadFx = New-DependencyFixture $payloadRoot
    Write-Example $payloadFx.Nuget 'build.transitive.only\1.0.0\README.txt' 'build-transitive-only'
    $resNuspec = '<package><metadata><id>Example.Satellite</id><version>1.0.0</version><authors>Example</authors><license type="file">LICENSE.txt</license><copyright>Copyright Example</copyright></metadata></package>'
    Write-Example $payloadFx.Nuget 'example.satellite\1.0.0\example.satellite.nuspec' $resNuspec
    Write-Example $payloadFx.Nuget 'example.satellite\1.0.0\LICENSE.txt' 'satellite-license'
    $cfTrueNuspec = '<package><metadata><id>Example.ContentShipped</id><version>1.0.0</version><authors>Example</authors><license type="file">LICENSE.txt</license><copyright>Copyright Example</copyright></metadata></package>'
    Write-Example $payloadFx.Nuget 'example.contentshipped\1.0.0\example.contentshipped.nuspec' $cfTrueNuspec
    Write-Example $payloadFx.Nuget 'example.contentshipped\1.0.0\LICENSE.txt' 'content-shipped-license'
    $dupTpnBody = "same-package-duplicate-tpn`n"
    Write-Example $payloadFx.Nuget 'example.contentshipped\1.0.0\THIRD-PARTY-NOTICES.TXT' $dupTpnBody
    Write-Example $payloadFx.Nuget 'example.contentshipped\1.0.0\THIRD-PARTY-NOTICES-COPY.TXT' $dupTpnBody
    Write-Example $payloadFx.Nuget 'example.contentcompile\1.0.0\README.txt' 'compile-only-content'
    $payloadNugetJson = ($payloadFx.Nuget + '\').Replace('\', '\\')
    $payloadAssets = Join-Path $payloadRoot 'payload.assets.json'
    [IO.File]::WriteAllText($payloadAssets, @"
{
  "packageFolders": { "$payloadNugetJson": {} },
  "project": { "frameworks": { "net10.0-windows": { "frameworkReferences": {}, "downloadDependencies": [] } } },
  "libraries": {
    "Build.Transitive.Only/1.0.0": { "type": "package", "path": "build.transitive.only/1.0.0" },
    "Example.Satellite/1.0.0": { "type": "package", "path": "example.satellite/1.0.0" },
    "Example.ContentShipped/1.0.0": { "type": "package", "path": "example.contentshipped/1.0.0" },
    "Example.ContentCompile/1.0.0": { "type": "package", "path": "example.contentcompile/1.0.0" }
  },
  "targets": {
    "net10.0-windows/win-x64": {
      "Build.Transitive.Only/1.0.0": { "type": "package", "buildTransitive": { "buildTransitive/Build.Transitive.Only.targets": {} } },
      "Example.Satellite/1.0.0": { "type": "package", "resource": { "lib/net10.0/fr/Example.Satellite.resources.dll": { "locale": "fr" } } },
      "Example.ContentShipped/1.0.0": { "type": "package", "contentFiles": { "contentFiles/any/any/data.json": { "buildAction": "Content", "copyToOutput": true } } },
      "Example.ContentCompile/1.0.0": { "type": "package", "contentFiles": { "contentFiles/cs/any/Helper.cs": { "buildAction": "Compile", "copyToOutput": false } } }
    }
  }
}
"@, [Text.UTF8Encoding]::new($false))
    $payloadStage = Join-Path $payloadRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($payloadStage)
    Copy-PublishDependencyNotices -Root $payloadRoot -Staging $payloadStage `
        -AssetsFiles @($payloadAssets) -LicenseAssets (Join-Path $repo 'assets\licenses')
    $payloadInv = [IO.File]::ReadAllText((Join-Path $payloadStage 'licenses\INVENTORY.txt'), [Text.UTF8Encoding]::new($false))
    if ($payloadInv.Contains('Build.Transitive.Only')) {
        throw 'buildTransitive-only package should be excluded from INVENTORY.txt.'
    }
    if ($payloadInv.Contains('Example.ContentCompile')) {
        throw 'contentFiles package with copyToOutput=false should be excluded from INVENTORY.txt.'
    }
    if (-not $payloadInv.Contains('Example.Satellite 1.0.0')) {
        throw 'resource satellite package should be included in INVENTORY.txt.'
    }
    $cfLine = @($payloadInv -split "`n" | Where-Object { $_ -like '- Example.ContentShipped 1.0.0*' })
    if ($cfLine.Count -ne 1) {
        throw 'contentFiles package with copyToOutput=true should appear once in INVENTORY.txt.'
    }
    $tpnMatches = [regex]::Matches($cfLine[0], 'THIRD-PARTY-NOTICES')
    if ($tpnMatches.Count -ne 1) {
        throw "Duplicate THIRD-PARTY-NOTICES* in one package should produce a single inventory reference, got: $($cfLine[0])"
    }
    if (Test-Path -LiteralPath (Join-Path $payloadStage 'licenses\dotnet\dotnet-packages-THIRD-PARTY-NOTICES.TXT')) {
        throw 'Single-package duplicate THIRD-PARTY-NOTICES* should not be promoted to shared dotnet-packages notice.'
    }
    $stagedContentTpn = @(Get-ChildItem -LiteralPath (Join-Path $payloadStage 'licenses\dotnet') -Filter 'Example.ContentShipped-1.0.0-THIRD-PARTY-NOTICES*' -File)
    if ($stagedContentTpn.Count -ne 1) {
        throw "Expected exactly one staged THIRD-PARTY-NOTICES* file for Example.ContentShipped, got $($stagedContentTpn.Count)."
    }

    # Fail-closed: .. traversal in library.path is rejected.
    $travRoot = Join-Path $root 'fail-traversal'
    $travFx = New-DependencyFixture $travRoot
    $travNugetJson = ($travFx.Nuget + '\').Replace('\', '\\')
    $travAssets = Join-Path $travRoot 'trav.assets.json'
    [IO.File]::WriteAllText($travAssets, @"
{
  "packageFolders": { "$travNugetJson": {} },
  "project": { "frameworks": { "net10.0-windows": { "frameworkReferences": {}, "downloadDependencies": [] } } },
  "libraries": { "Evil.Pkg/1.0.0": { "type": "package", "path": "../outside/1.0.0" } },
  "targets": { "net10.0-windows/win-x64": { "Evil.Pkg/1.0.0": { "type": "package", "runtime": { "lib/net10.0/Evil.Pkg.dll": {} } } } }
}
"@, [Text.UTF8Encoding]::new($false))
    $travStage = Join-Path $travRoot 'stage'
    $null = [IO.Directory]::CreateDirectory($travStage)
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $travRoot -Staging $travStage `
            -AssetsFiles @($travAssets) -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'Invalid publish manifest path'

    Write-Host 'Publish output safety tests passed.'
}
finally {
    Remove-OwnedPublishStage $root
}
