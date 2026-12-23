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

    # --- Copy-PublishDependencyNotices synthetic fixture tests ---
    function New-DependencyFixture([string]$BaseDir) {
        $nuget = Join-Path $BaseDir 'nuget'
        $nm = Join-Path $BaseDir 'ui\node_modules'
        $assetsDir = Join-Path $BaseDir 'assets-json'
        $null = [IO.Directory]::CreateDirectory($nuget)
        $null = [IO.Directory]::CreateDirectory($nm)
        $null = [IO.Directory]::CreateDirectory($assetsDir)

        # Runtime packs (including an unreferenced AspNetCore pack that must be excluded).
        Write-Example $nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\LICENSE.TXT' 'netcore-mit-license'
        Write-Example $nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\THIRD-PARTY-NOTICES.TXT' 'netcore-runtime-tpn'
        Write-Example $nuget 'microsoft.windowsdesktop.app.runtime.win-x64\10.0.14\LICENSE' 'wpf-mit-license'
        Write-Example $nuget 'microsoft.aspnetcore.app.runtime.win-x64\10.0.14\LICENSE.TXT' 'aspnetcore-should-not-ship'

        # Shipped NuGet packages.
        $wvNuspec = '<package xmlns="http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"><metadata><id>Microsoft.Web.WebView2</id><version>1.0.4402.50</version><authors>Microsoft</authors><license type="file">LICENSE.txt</license><copyright>&#169; Microsoft Corporation. All rights reserved.</copyright></metadata></package>'
        Write-Example $nuget 'microsoft.web.webview2\1.0.4402.50\microsoft.web.webview2.nuspec' $wvNuspec
        Write-Example $nuget 'microsoft.web.webview2\1.0.4402.50\LICENSE.txt' 'webview2-sdk-license'
        Write-Example $nuget 'microsoft.web.webview2\1.0.4402.50\NOTICE.txt' 'webview2-sdk-notice'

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
        Write-Example $nuget 'contoso.custom\1.0.0\THIRD-PARTY-NOTICES.TXT' 'contoso-distinct-tpn'

        # Build-only package that must be excluded.
        Write-Example $nuget 'microsoft.net.illink.tasks\10.0.14\README.txt' 'build-only'

        $nugetJson = ($nuget + '\').Replace('\', '\\')
        $appAssetsJson = @"
{
  "packageFolders": {
    "$nugetJson": {}
  },
  "project": {
    "frameworks": {
      "net10.0-windows": {
        "frameworkReferences": {
          "Microsoft.NETCore.App": { "privateAssets": "all" },
          "Microsoft.WindowsDesktop.App.WPF": { "privateAssets": "none" }
        },
        "downloadDependencies": [
          { "name": "Microsoft.AspNetCore.App.Runtime.win-x64", "version": "[10.0.14, 10.0.14]" },
          { "name": "Microsoft.NETCore.App.Runtime.win-x64", "version": "[10.0.14, 10.0.14]" },
          { "name": "Microsoft.WindowsDesktop.App.Runtime.win-x64", "version": "[10.0.14, 10.0.14]" }
        ]
      }
    }
  },
  "libraries": {
    "Microsoft.Web.WebView2/1.0.4402.50": { "type": "package", "path": "microsoft.web.webview2/1.0.4402.50" },
    "Microsoft.Data.Sqlite.Core/10.0.16": { "type": "package", "path": "microsoft.data.sqlite.core/10.0.16" },
    "SQLitePCLRaw.core/2.1.14": { "type": "package", "path": "sqlitepclraw.core/2.1.14" },
    "System.Management/10.0.16": { "type": "package", "path": "system.management/10.0.16" },
    "Microsoft.NET.ILLink.Tasks/10.0.14": { "type": "package", "path": "microsoft.net.illink.tasks/10.0.14" },
    "Zeroframe.Core/1.0.0": { "type": "project" }
  },
  "targets": {
    "net10.0-windows/win-x64": {
      "Microsoft.Web.WebView2/1.0.4402.50": { "type": "package", "native": { "runtimes/win-x64/native/WebView2Loader.dll": {} }, "build": { "build/Microsoft.Web.WebView2.targets": {} } },
      "Microsoft.Data.Sqlite.Core/10.0.16": { "type": "package", "runtime": { "lib/net8.0/Microsoft.Data.Sqlite.dll": {} } },
      "SQLitePCLRaw.core/2.1.14": { "type": "package", "runtime": { "lib/netstandard2.0/SQLitePCLRaw.core.dll": {} } },
      "System.Management/10.0.16": { "type": "package", "runtime": { "runtimes/win/lib/net10.0/System.Management.dll": {} } },
      "Microsoft.NET.ILLink.Tasks/10.0.14": { "type": "package", "build": { "build/Microsoft.NET.ILLink.Tasks.props": {} } },
      "Zeroframe.Core/1.0.0": { "type": "project", "runtime": { "bin/placeholder/Zeroframe.Core.dll": {} } }
    }
  }
}
"@
        $cliAssetsJson = @"
{
  "packageFolders": {
    "$nugetJson": {}
  },
  "project": {
    "frameworks": {
      "net10.0-windows7.0": {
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
    "System.CodeDom/10.0.16": { "type": "package", "path": "system.codedom/10.0.16" },
    "Contoso.Custom/1.0.0": { "type": "package", "path": "contoso.custom/1.0.0" }
  },
  "targets": {
    "net10.0-windows7.0/win-x64": {
      "System.CodeDom/10.0.16": { "type": "package", "runtime": { "lib/net10.0/System.CodeDom.dll": {} } },
      "Contoso.Custom/1.0.0": { "type": "package", "runtime": { "lib/net10.0/Contoso.Custom.dll": {} } }
    }
  }
}
"@
        $appAssetsPath = Join-Path $assetsDir 'app.assets.json'
        $cliAssetsPath = Join-Path $assetsDir 'cli.assets.json'
        [IO.File]::WriteAllText($appAssetsPath, $appAssetsJson, [Text.UTF8Encoding]::new($false))
        [IO.File]::WriteAllText($cliAssetsPath, $cliAssetsJson, [Text.UTF8Encoding]::new($false))

        # UI node_modules fixture for the 6 required supplemental notice packages.
        $uiFixtures = @(
            @{ Dir = '@fontsource-variable\geist';          Ver = '5.3.1';  File = 'LICENSE';                Body = 'geist-ofl-1.1-text' },
            @{ Dir = '@fontsource-variable\source-serif-4'; Ver = '5.3.2';  File = 'LICENSE';                Body = 'source-serif-4-ofl-1.1-text' },
            @{ Dir = 'effect';                              Ver = '4.2.1';  File = 'THIRD_PARTY_NOTICES.md'; Body = 'effect-third-party-notices' },
            @{ Dir = 'tailwindcss';                         Ver = '4.3.5';  File = 'LICENSE';                Body = 'tailwindcss-mit-license' },
            @{ Dir = 'tw-animate-css';                      Ver = '1.5.0';  File = 'LICENSE';                Body = 'tw-animate-css-mit-license' },
            @{ Dir = 'shadcn';                              Ver = '4.24.1'; File = 'LICENSE.md';             Body = 'shadcn-mit-license' }
        )
        foreach ($uf in $uiFixtures) {
            Write-Example $nm "$($uf.Dir)\package.json" "{`"version`": `"$($uf.Ver)`"}"
            Write-Example $nm "$($uf.Dir)\$($uf.File)" $uf.Body
        }

        return [ordered]@{
            Nuget = $nuget
            NodeModules = $nm
            AppAssets = $appAssetsPath
            CliAssets = $cliAssetsPath
        }
    }

    $depRoot = Join-Path $root 'dep-notices'
    $fx = New-DependencyFixture $depRoot
    $depStage = Join-Path $depRoot 'stage'
    $depOut = Join-Path $depRoot 'out'
    $depBackup = Join-Path $depRoot 'backup'
    $depKeepBackup = $false
    Write-Example $depStage 'app.exe' 'staged app'
    Write-Example $depStage 'ui\assets\geist-latin.woff2' 'font-bytes-geist'
    Write-Example $depStage 'ui\assets\source-serif-4-latin.woff2' 'font-bytes-serif'

    Copy-PublishDependencyNotices -Root $depRoot -Staging $depStage `
        -AssetsFiles @($fx.AppAssets, $fx.CliAssets) `
        -UiNodeModules $fx.NodeModules `
        -LicenseAssets (Join-Path $repo 'assets\licenses') `
        -SdkVersion '10.0.200' -GitSha 'deadbeef1234'

    # Verify byte-for-byte copying of dotnet & UI notices.
    $byteChecks = @(
        @{ Src = (Join-Path $repo 'assets\licenses\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt'); Dst = 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt' },
        @{ Src = (Join-Path $repo 'assets\licenses\MIT-Microsoft.txt'); Dst = 'licenses\dotnet\MIT-Microsoft.txt' },
        @{ Src = (Join-Path $repo 'assets\licenses\Apache-2.0.txt'); Dst = 'licenses\dotnet\Apache-2.0.txt' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\LICENSE.TXT'); Dst = 'licenses\dotnet\Microsoft.NETCore.App.Runtime.win-x64-10.0.14-LICENSE.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.netcore.app.runtime.win-x64\10.0.14\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\Microsoft.NETCore.App.Runtime.win-x64-10.0.14-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.windowsdesktop.app.runtime.win-x64\10.0.14\LICENSE'); Dst = 'licenses\dotnet\Microsoft.WindowsDesktop.App.Runtime.win-x64-10.0.14-LICENSE' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.web.webview2\1.0.4402.50\LICENSE.txt'); Dst = 'licenses\dotnet\Microsoft.Web.WebView2-1.0.4402.50-LICENSE.txt' },
        @{ Src = (Join-Path $fx.Nuget 'microsoft.web.webview2\1.0.4402.50\NOTICE.txt'); Dst = 'licenses\dotnet\Microsoft.Web.WebView2-1.0.4402.50-NOTICE.txt' },
        @{ Src = (Join-Path $fx.Nuget 'system.management\10.0.16\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\dotnet-packages-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $fx.Nuget 'contoso.custom\1.0.0\LICENSE.txt'); Dst = 'licenses\dotnet\Contoso.Custom-1.0.0-LICENSE.txt' },
        @{ Src = (Join-Path $fx.Nuget 'contoso.custom\1.0.0\THIRD-PARTY-NOTICES.TXT'); Dst = 'licenses\dotnet\Contoso.Custom-1.0.0-THIRD-PARTY-NOTICES.TXT' },
        @{ Src = (Join-Path $fx.NodeModules '@fontsource-variable\geist\LICENSE'); Dst = 'licenses\ui\@fontsource-variable-geist-5.3.1-OFL-1.1.txt' },
        @{ Src = (Join-Path $fx.NodeModules '@fontsource-variable\source-serif-4\LICENSE'); Dst = 'licenses\ui\@fontsource-variable-source-serif-4-5.3.2-OFL-1.1.txt' },
        @{ Src = (Join-Path $fx.NodeModules 'effect\THIRD_PARTY_NOTICES.md'); Dst = 'licenses\ui\effect-4.2.1-THIRD_PARTY_NOTICES.md' },
        @{ Src = (Join-Path $fx.NodeModules 'tailwindcss\LICENSE'); Dst = 'licenses\ui\tailwindcss-4.3.5-LICENSE.txt' },
        @{ Src = (Join-Path $fx.NodeModules 'tw-animate-css\LICENSE'); Dst = 'licenses\ui\tw-animate-css-1.5.0-LICENSE.txt' },
        @{ Src = (Join-Path $fx.NodeModules 'shadcn\LICENSE.md'); Dst = 'licenses\ui\shadcn-4.24.1-LICENSE.md' }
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

    # Verify INVENTORY.txt contents (UTF-8 no-BOM, LF line endings).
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
        'ui/THIRD_PARTY_LICENSES.md',
        'Microsoft.NETCore.App.Runtime.win-x64 10.0.14',
        'Microsoft.WindowsDesktop.App.Runtime.win-x64 10.0.14',
        'Microsoft.Web.WebView2 1.0.4402.50',
        'Microsoft.Data.Sqlite.Core 10.0.16',
        'SQLitePCLRaw.core 2.1.14',
        'Copyright 2014-2024 SourceGear, LLC',
        'System.Management 10.0.16',
        'System.CodeDom 10.0.16',
        'licenses/dotnet/dotnet-packages-THIRD-PARTY-NOTICES.TXT',
        'Contoso.Custom 1.0.0',
        'licenses/dotnet/Contoso.Custom-1.0.0-THIRD-PARTY-NOTICES.TXT',
        '@fontsource-variable/geist 5.3.1',
        'shadcn 4.24.1'
    )) {
        if (-not $invText.Contains($expectedToken)) {
            throw "licenses\INVENTORY.txt is missing expected entry: $expectedToken"
        }
    }
    foreach ($excludedToken in @('Microsoft.AspNetCore.App.Runtime.win-x64', 'Microsoft.NET.ILLink.Tasks', 'Zeroframe.Core')) {
        if ($invText.Contains($excludedToken)) {
            throw "licenses\INVENTORY.txt should not include: $excludedToken"
        }
    }

    # Verify manifest ownership and clean rollback of nested licenses\ paths via Complete-StagedPublish.
    Write-Example $depOut $PublishManifest "app.exe`r`n"
    Write-Example $depOut 'app.exe' 'old app'
    function Install-PublishFile([string]$Source, [string]$Target) {
        if ($Target -eq (Join-Path $depOut 'licenses\ui\shadcn-4.24.1-LICENSE.md')) {
            throw 'injected nested licenses failure'
        }
        & $originalInstall $Source $Target
    }
    Assert-Fails { Complete-StagedPublish $depOut $depStage $depBackup ([ref]$depKeepBackup) } 'injected nested licenses failure'
    Assert-Content $depOut 'app.exe' 'old app'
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
        'licenses\ui\@fontsource-variable-geist-5.3.1-OFL-1.1.txt'
    )) {
        if ($ownedPath -cnotin $depWritten) {
            throw "Published manifest did not take ownership of nested path: $ownedPath."
        }
        if (-not (Test-Path -LiteralPath (Join-Path $depOut $ownedPath) -PathType Leaf)) {
            throw "Published nested file missing at output: $ownedPath."
        }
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
            -AssetsFiles @($gplAssets) -UiNodeModules $gplFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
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
            -AssetsFiles @($nonMsAssets) -UiNodeModules $nonMsFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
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
            -AssetsFiles @($msAuthAssets) -UiNodeModules $msAuthFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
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
        -AssetsFiles @($payloadAssets) -UiNodeModules $payloadFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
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
            -AssetsFiles @($travAssets) -UiNodeModules $travFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'Invalid publish manifest path'

    # Fail-closed: unrecognized woff2 font in ui\assets\ and nested ttf font under ui\fonts\.
    $fontRoot = Join-Path $root 'fail-font'
    $fontFx = New-DependencyFixture $fontRoot
    $fontStage = Join-Path $fontRoot 'stage'
    Write-Example $fontStage 'ui\assets\unknown-font.woff2' 'mystery-font-bytes'
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $fontRoot -Staging $fontStage `
            -AssetsFiles @($fontFx.AppAssets) -UiNodeModules $fontFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'Unrecognized bundled font asset'

    $fontNestedStage = Join-Path $fontRoot 'stage-nested'
    Write-Example $fontNestedStage 'ui\fonts\custom.ttf' 'mystery-ttf-bytes'
    Assert-Fails {
        Copy-PublishDependencyNotices -Root $fontRoot -Staging $fontNestedStage `
            -AssetsFiles @($fontFx.AppAssets) -UiNodeModules $fontFx.NodeModules -LicenseAssets (Join-Path $repo 'assets\licenses')
    } 'Unrecognized bundled font asset'

    Write-Host 'Publish output safety tests passed.'
}
finally {
    Remove-OwnedPublishStage $root
}
