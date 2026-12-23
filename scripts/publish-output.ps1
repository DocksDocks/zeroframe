# File moves and manifest handling for publish.ps1. Never descend into a reparse point, and never move an
# existing file unless the previous publish listed it. Retain the backup if a rollback itself fails.
$PublishManifest = '.zeroframe-publish'

function Invoke-PublishStep([string]$Title, [scriptblock]$Command) {
    Write-Host "== $Title"
    # Cargo and git write progress to stderr. When the caller redirects this script's output,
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

function ConvertFrom-ExactNuGetVersion([string]$Spec) {
    if (-not $Spec) { throw 'Empty NuGet version specification.' }
    $trimmed = $Spec.Trim()
    if ($trimmed -match '^\[([^\],]+),\s*([^\],]+)\]$') {
        $low = $Matches[1].Trim()
        $high = $Matches[2].Trim()
        if (-not $low -or $low -cne $high) {
            throw "Expected an exact NuGet version range, got '$Spec'."
        }
        return $low
    }
    if ($trimmed -match '^\[([^\],]+)\]$') {
        $exact = $Matches[1].Trim()
        if (-not $exact) { throw "Empty NuGet version specification: '$Spec'." }
        return $exact
    }
    if ($trimmed -notmatch '[\[\]\(\),]') {
        return $trimmed
    }
    throw "Unsupported NuGet version specification: '$Spec'."
}

function Test-HasShippedNuGetAssetMap($AssetMap, [switch]$CheckRuntimeTargetType, [switch]$RequireCopyToOutput) {
    if ($null -eq $AssetMap) { return $false }
    foreach ($prop in $AssetMap.PSObject.Properties) {
        $name = $prop.Name
        if (-not $name -or $name -eq '_._' -or $name -like '*/_._') { continue }
        if ($CheckRuntimeTargetType -and $prop.Value -and $prop.Value.PSObject.Properties['assetType']) {
            if ($prop.Value.assetType -ieq 'none') { continue }
        }
        if ($RequireCopyToOutput) {
            if (-not $prop.Value -or -not $prop.Value.PSObject.Properties['copyToOutput'] -or
                -not ($prop.Value.copyToOutput -is [bool] -and $prop.Value.copyToOutput)) {
                continue
            }
        }
        return $true
    }
    return $false
}

function Resolve-NuGetPackageDirectory([string[]]$PackageFolders, [string]$Id, [string]$Version, [string]$LibraryPath) {
    $candidates = [Collections.Generic.List[string]]::new()
    if ($LibraryPath) {
        $candidates.Add((Get-PublishRelativePath $LibraryPath))
    }
    $idLower = $Id.ToLowerInvariant()
    $verLower = $Version.ToLowerInvariant()
    $candidates.Add((Get-PublishRelativePath (Join-Path $idLower $verLower)))
    if ($verLower -cne $Version) {
        $candidates.Add((Get-PublishRelativePath (Join-Path $idLower $Version)))
    }
    if ($idLower -cne $Id) {
        $candidates.Add((Get-PublishRelativePath (Join-Path $Id $Version)))
    }
    foreach ($folder in $PackageFolders) {
        $folderNorm = [IO.Path]::GetFullPath($folder).TrimEnd('\', '/')
        $folderPrefix = $folderNorm + [IO.Path]::DirectorySeparatorChar
        foreach ($rel in $candidates) {
            $full = [IO.Path]::GetFullPath((Join-Path $folderNorm $rel))
            if (-not $full.StartsWith($folderPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                throw "NuGet package path '$rel' resolves outside package folder '$folderNorm'."
            }
            # Check intermediate components inside the package folder before inspecting $full so reparse points fail closed.
            $parent = [IO.Path]::GetDirectoryName($full)
            while ($parent) {
                $parentNorm = [IO.Path]::GetFullPath($parent).TrimEnd('\', '/')
                if (-not $parentNorm.StartsWith($folderPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                    break
                }
                $null = Get-PublishItem $parentNorm
                $parent = [IO.Path]::GetDirectoryName($parentNorm)
            }
            $item = Get-PublishItem $full
            if ($item -and $item.PSIsContainer) {
                return $item.FullName
            }
        }
    }
    throw "NuGet package folder not found for $Id $Version in packageFolders: $($PackageFolders -join '; ')."
}

function Read-NuspecMetadata([string]$PackageDir) {
    $result = [ordered]@{
        LicenseType = ''
        LicenseValue = ''
        Copyright = ''
    }
    $nuspec = Get-ChildItem -LiteralPath $PackageDir -Filter '*.nuspec' -File | Sort-Object Name | Select-Object -First 1
    if (-not $nuspec) { return $result }
    $null = Get-PublishItem $nuspec.FullName
    [xml]$doc = [IO.File]::ReadAllText($nuspec.FullName, [Text.UTF8Encoding]::new($false))
    $licNode = $doc.SelectSingleNode('/*[local-name()="package"]/*[local-name()="metadata"]/*[local-name()="license"]')
    if ($licNode) {
        $result.LicenseType = $licNode.GetAttribute('type')
        $result.LicenseValue = $licNode.InnerText.Trim()
    }
    $copyNode = $doc.SelectSingleNode('/*[local-name()="package"]/*[local-name()="metadata"]/*[local-name()="copyright"]')
    if ($copyNode) {
        $result.Copyright = $copyNode.InnerText.Trim()
    }
    return $result
}

function Copy-StagedNoticeFile([string]$SourcePath, [string]$Staging, [string]$RelativeTarget, [switch]$AllowSymlink) {
    if ($AllowSymlink) {
        if (-not (Test-Path -LiteralPath $SourcePath -PathType Leaf)) {
            throw "Missing notice source file: $SourcePath."
        }
        $sourceInfo = Get-Item -LiteralPath $SourcePath -Force
        $stream = [IO.File]::OpenRead($sourceInfo.FullName)
        try { $sourceLength = $stream.Length }
        finally { $stream.Dispose() }
    }
    else {
        $sourceInfo = Get-PublishItem $SourcePath
        if (-not $sourceInfo -or $sourceInfo.PSIsContainer) {
            throw "Missing notice source file: $SourcePath."
        }
        $sourceLength = $sourceInfo.Length
    }
    if ($sourceLength -eq 0) {
        throw "Empty notice source file: $SourcePath."
    }
    $canonical = Get-PublishRelativePath $RelativeTarget
    $targetPath = Join-Path $Staging $canonical
    $created = [Collections.Generic.List[string]]::new()
    New-PublishDirectories ([IO.Path]::GetDirectoryName($targetPath)) $created
    if (Get-PublishFile $Staging $canonical) {
        throw "Duplicate staged notice target: '$canonical'."
    }
    [IO.File]::Copy($sourceInfo.FullName, $targetPath, $false)
    return ($canonical -replace '\\', '/')
}

function Copy-PublishDependencyNotices {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Root,
        [Parameter(Mandatory)][string]$Staging,
        [string[]]$AssetsFiles,
        [string]$LicenseAssets,
        [string]$SdkVersion,
        [string]$GitSha
    )

    if (-not $AssetsFiles -or $AssetsFiles.Count -eq 0) {
        $AssetsFiles = @(
            (Join-Path $Root 'src\Zeroframe.Cli\obj\project.assets.json')
        )
    }
    if (-not $LicenseAssets) {
        $LicenseAssets = Join-Path $Root 'assets\licenses'
    }

    $frameworkPackMap = @{
        'Microsoft.NETCore.App'            = 'Microsoft.NETCore.App.Runtime.win-x64'
        'Microsoft.WindowsDesktop.App.WPF' = 'Microsoft.WindowsDesktop.App.Runtime.win-x64'
        'Microsoft.WindowsDesktop.App'     = 'Microsoft.WindowsDesktop.App.Runtime.win-x64'
    }

    $packageFolders = [Collections.Generic.List[string]]::new()
    $seenFolders = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $runtimePacks = @{}
    $nugetPackages = @{}

    foreach ($assetsPath in $AssetsFiles) {
        if (-not (Test-Path -LiteralPath $assetsPath -PathType Leaf)) {
            throw "Missing project.assets.json: $assetsPath."
        }
        $assets = [IO.File]::ReadAllText($assetsPath, [Text.UTF8Encoding]::new($false)) | ConvertFrom-Json

        if ($assets.packageFolders) {
            foreach ($pf in $assets.packageFolders.PSObject.Properties) {
                if ($pf.Name -and $seenFolders.Add($pf.Name)) {
                    $packageFolders.Add($pf.Name)
                }
            }
        }

        if ($assets.project -and $assets.project.frameworks) {
            foreach ($fwProp in $assets.project.frameworks.PSObject.Properties) {
                $fw = $fwProp.Value
                $downloadMap = @{}
                if ($fw.downloadDependencies) {
                    foreach ($dep in $fw.downloadDependencies) {
                        if ($dep.name) {
                            $downloadMap[$dep.name.ToLowerInvariant()] = $dep
                        }
                    }
                }
                if ($fw.frameworkReferences) {
                    foreach ($refProp in $fw.frameworkReferences.PSObject.Properties) {
                        $refName = $refProp.Name
                        if (-not $frameworkPackMap.ContainsKey($refName)) {
                            throw "Unmapped frameworkReference '$refName' in $assetsPath."
                        }
                        $packName = $frameworkPackMap[$refName]
                        $packKeyLookup = $packName.ToLowerInvariant()
                        if (-not $downloadMap.ContainsKey($packKeyLookup)) {
                            throw "Missing downloadDependency '$packName' for frameworkReference '$refName' in $assetsPath."
                        }
                        $depEntry = $downloadMap[$packKeyLookup]
                        $packVer = ConvertFrom-ExactNuGetVersion $depEntry.version
                        $packKey = "$packName/$packVer".ToLowerInvariant()
                        if (-not $runtimePacks.ContainsKey($packKey)) {
                            $runtimePacks[$packKey] = [ordered]@{
                                Id = $packName
                                Version = $packVer
                            }
                        }
                    }
                }
            }
        }

        $librariesByKey = @{}
        if ($assets.libraries) {
            foreach ($libProp in $assets.libraries.PSObject.Properties) {
                $librariesByKey[$libProp.Name.ToLowerInvariant()] = $libProp.Value
            }
        }

        $foundWinX64Target = $false
        if ($assets.targets) {
            foreach ($targetProp in $assets.targets.PSObject.Properties) {
                if ($targetProp.Name -notlike '*/win-x64') { continue }
                $foundWinX64Target = $true
                foreach ($pkgProp in $targetProp.Value.PSObject.Properties) {
                    $pkgKeyRaw = $pkgProp.Name
                    $pkgTarget = $pkgProp.Value
                    $pkgKeyLower = $pkgKeyRaw.ToLowerInvariant()
                    $lib = $librariesByKey[$pkgKeyLower]
                    if (($lib -and $lib.type -ieq 'project') -or ($pkgTarget.type -ieq 'project')) {
                        continue
                    }
                    $hasPayload = (Test-HasShippedNuGetAssetMap $pkgTarget.runtime) -or
                        (Test-HasShippedNuGetAssetMap $pkgTarget.native) -or
                        (Test-HasShippedNuGetAssetMap $pkgTarget.runtimeTargets -CheckRuntimeTargetType) -or
                        (Test-HasShippedNuGetAssetMap $pkgTarget.resource) -or
                        (Test-HasShippedNuGetAssetMap $pkgTarget.contentFiles -RequireCopyToOutput)
                    if (-not $hasPayload) { continue }

                    $slash = $pkgKeyRaw.IndexOf('/')
                    if ($slash -le 0 -or $slash -ge ($pkgKeyRaw.Length - 1)) {
                        throw "Unexpected package key '$pkgKeyRaw' in $assetsPath."
                    }
                    $pkgId = $pkgKeyRaw.Substring(0, $slash)
                    $pkgVer = $pkgKeyRaw.Substring($slash + 1)
                    if (-not $nugetPackages.ContainsKey($pkgKeyLower)) {
                        $libPath = if ($lib -and $lib.PSObject.Properties['path']) { $lib.path } else { '' }
                        $nugetPackages[$pkgKeyLower] = [ordered]@{
                            Id = $pkgId
                            Version = $pkgVer
                            LibraryPath = $libPath
                        }
                    }
                }
            }
        }
        if (-not $foundWinX64Target) {
            throw "No win-x64 target found in $assetsPath."
        }
    }

    if ($packageFolders.Count -eq 0) {
        throw 'No NuGet packageFolders found in project.assets.json.'
    }

    $termsRel = Copy-StagedNoticeFile (Join-Path $LicenseAssets 'DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt') $Staging 'licenses\dotnet\DOTNET_WINDOWS_DISTRIBUTION_TERMS.txt'

    # Stage runtime pack notices.
    $runtimeInventory = [Collections.Generic.List[object]]::new()
    foreach ($pack in ($runtimePacks.Values | Sort-Object { $_.Id }, { $_.Version })) {
        $packDir = Resolve-NuGetPackageDirectory $packageFolders.ToArray() $pack.Id $pack.Version ''
        $noticeFiles = @(Get-ChildItem -LiteralPath $packDir -File | Where-Object {
            $_.Name -match '^(LICENSE|NOTICE|THIRD-PARTY-NOTICES)'
        } | Sort-Object Name)
        if ($noticeFiles.Count -eq 0) {
            throw "Runtime pack $($pack.Id) $($pack.Version) has no LICENSE, NOTICE, or THIRD-PARTY-NOTICES files in $packDir."
        }
        $stagedFiles = [Collections.Generic.List[string]]::new()
        $seenStaged = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($file in $noticeFiles) {
            $destRel = "licenses\dotnet\$($pack.Id)-$($pack.Version)-$($file.Name)"
            $copiedRel = Copy-StagedNoticeFile $file.FullName $Staging $destRel
            if ($seenStaged.Add($copiedRel)) { $stagedFiles.Add($copiedRel) }
        }
        if ($seenStaged.Add($termsRel)) { $stagedFiles.Add($termsRel) }
        $runtimeInventory.Add([ordered]@{
            Id = $pack.Id
            Version = $pack.Version
            Files = @($stagedFiles)
        })
    }

    # First pass over shipped NuGet packages: inspect folders, nuspec metadata, and THIRD-PARTY-NOTICES hashes.
    # Count each hash at most once per package so duplicate notice files inside one package don't duplicate entries.
    $pkgEntries = [Collections.Generic.List[object]]::new()
    $tpnHashCounts = @{}
    foreach ($pkg in ($nugetPackages.Values | Sort-Object { $_.Id }, { $_.Version })) {
        $pkgDir = Resolve-NuGetPackageDirectory $packageFolders.ToArray() $pkg.Id $pkg.Version $pkg.LibraryPath
        $meta = Read-NuspecMetadata $pkgDir
        $topFiles = @(Get-ChildItem -LiteralPath $pkgDir -File | Sort-Object Name)
        $licenseFiles = @($topFiles | Where-Object { $_.Name -match '^LICENSE' })
        $noticeFiles = @($topFiles | Where-Object { $_.Name -match '^NOTICE' })
        $tpnFiles = @()
        $pkgTpnHashes = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($tpn in ($topFiles | Where-Object { $_.Name -match '^THIRD-PARTY-NOTICES' })) {
            $null = Get-PublishItem $tpn.FullName
            $hash = (Get-FileHash -LiteralPath $tpn.FullName -Algorithm SHA256).Hash
            if (-not $pkgTpnHashes.Add($hash)) { continue }
            if (-not $tpnHashCounts.ContainsKey($hash)) { $tpnHashCounts[$hash] = 0 }
            $tpnHashCounts[$hash]++
            $tpnFiles += [ordered]@{
                File = $tpn
                Hash = $hash
            }
        }
        $pkgEntries.Add([ordered]@{
            Id = $pkg.Id
            Version = $pkg.Version
            Dir = $pkgDir
            Meta = $meta
            LicenseFiles = $licenseFiles
            NoticeFiles = $noticeFiles
            TpnFiles = $tpnFiles
        })
    }

    # Stage NuGet package licenses and notices, deduplicating identical THIRD-PARTY-NOTICES files by SHA-256.
    $sharedStaged = @{}
    $dedupTpnByHash = @{}
    $dedupTpnCount = 0
    $nugetInventory = [Collections.Generic.List[object]]::new()

    foreach ($entry in $pkgEntries) {
        $stagedFiles = [Collections.Generic.List[string]]::new()
        $seenStaged = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        $licenseLabel = ''

        if ($entry.LicenseFiles.Count -gt 0) {
            foreach ($lf in $entry.LicenseFiles) {
                $destRel = "licenses\dotnet\$($entry.Id)-$($entry.Version)-$($lf.Name)"
                $copiedRel = Copy-StagedNoticeFile $lf.FullName $Staging $destRel
                if ($seenStaged.Add($copiedRel)) { $stagedFiles.Add($copiedRel) }
            }
            if ($entry.Meta.LicenseType -ieq 'file' -and $entry.Meta.LicenseValue) {
                $licenseLabel = "file:$($entry.Meta.LicenseValue)"
            }
            elseif ($entry.Meta.LicenseType -ieq 'expression' -and $entry.Meta.LicenseValue) {
                $licenseLabel = $entry.Meta.LicenseValue
            }
            else {
                $licenseLabel = 'package-license-file'
            }
        }
        else {
            $licType = $entry.Meta.LicenseType
            $licVal = $entry.Meta.LicenseValue
            if ($licType -ieq 'expression' -and $licVal -ceq 'MIT') {
                $isMicrosoft = $entry.Meta.Copyright -match 'Microsoft'
                if (-not $isMicrosoft) {
                    throw "Shipped NuGet package $($entry.Id) $($entry.Version) declares MIT expression without an on-disk LICENSE file and is not copyrighted by Microsoft."
                }
                if (-not $sharedStaged.ContainsKey('MIT-Microsoft.txt')) {
                    $sharedStaged['MIT-Microsoft.txt'] = Copy-StagedNoticeFile (Join-Path $LicenseAssets 'MIT-Microsoft.txt') $Staging 'licenses\dotnet\MIT-Microsoft.txt'
                }
                if ($seenStaged.Add($sharedStaged['MIT-Microsoft.txt'])) { $stagedFiles.Add($sharedStaged['MIT-Microsoft.txt']) }
                $licenseLabel = 'MIT'
            }
            elseif ($licType -ieq 'expression' -and $licVal -ceq 'Apache-2.0') {
                if (-not $sharedStaged.ContainsKey('Apache-2.0.txt')) {
                    $sharedStaged['Apache-2.0.txt'] = Copy-StagedNoticeFile (Join-Path $LicenseAssets 'Apache-2.0.txt') $Staging 'licenses\dotnet\Apache-2.0.txt'
                }
                if ($seenStaged.Add($sharedStaged['Apache-2.0.txt'])) { $stagedFiles.Add($sharedStaged['Apache-2.0.txt']) }
                $licenseLabel = 'Apache-2.0'
            }
            else {
                throw "Shipped NuGet package $($entry.Id) $($entry.Version) has no on-disk LICENSE file and no supported SPDX license expression (found type='$licType', value='$licVal')."
            }
        }

        foreach ($nf in $entry.NoticeFiles) {
            $destRel = "licenses\dotnet\$($entry.Id)-$($entry.Version)-$($nf.Name)"
            $copiedRel = Copy-StagedNoticeFile $nf.FullName $Staging $destRel
            if ($seenStaged.Add($copiedRel)) { $stagedFiles.Add($copiedRel) }
        }

        foreach ($tpn in $entry.TpnFiles) {
            if ($tpnHashCounts[$tpn.Hash] -gt 1) {
                if (-not $dedupTpnByHash.ContainsKey($tpn.Hash)) {
                    $dedupName = if ($dedupTpnCount -eq 0) {
                        'dotnet-packages-THIRD-PARTY-NOTICES.TXT'
                    }
                    else {
                        "dotnet-packages-THIRD-PARTY-NOTICES-$($tpn.Hash.Substring(0, 8).ToLowerInvariant()).TXT"
                    }
                    $dedupTpnCount++
                    $dedupTpnByHash[$tpn.Hash] = Copy-StagedNoticeFile $tpn.File.FullName $Staging "licenses\dotnet\$dedupName"
                }
                if ($seenStaged.Add($dedupTpnByHash[$tpn.Hash])) { $stagedFiles.Add($dedupTpnByHash[$tpn.Hash]) }
            }
            else {
                $destRel = "licenses\dotnet\$($entry.Id)-$($entry.Version)-$($tpn.File.Name)"
                $copiedRel = Copy-StagedNoticeFile $tpn.File.FullName $Staging $destRel
                if ($seenStaged.Add($copiedRel)) { $stagedFiles.Add($copiedRel) }
            }
        }

        $nugetInventory.Add([ordered]@{
            Id = $entry.Id
            Version = $entry.Version
            License = $licenseLabel
            Copyright = if ($entry.Meta.Copyright) { $entry.Meta.Copyright } else { 'unknown' }
            Files = @($stagedFiles)
        })
    }

    # Write licenses/INVENTORY.txt (UTF-8 no-BOM, LF line endings).
    $resolvedGitSha = if ($GitSha -and $GitSha.Trim()) { $GitSha.Trim() } else { 'unknown' }
    $resolvedSdk = if ($SdkVersion -and $SdkVersion.Trim()) { $SdkVersion.Trim() } else { 'unknown' }

    $lines = [Collections.Generic.List[string]]::new()
    $lines.Add('Zeroframe Release Dependency Notice Inventory')
    $lines.Add("Git SHA: $resolvedGitSha")
    $lines.Add(".NET SDK: $resolvedSdk")
    $lines.Add("Windows .NET Distribution Terms: $termsRel")
    $lines.Add('')
    $lines.Add('[Runtime Packs]')
    foreach ($rp in $runtimeInventory) {
        $lines.Add("- $($rp.Id) $($rp.Version) | files: $($rp.Files -join ', ')")
    }
    $lines.Add('')
    $lines.Add('[NuGet Packages]')
    foreach ($np in $nugetInventory) {
        $lines.Add("- $($np.Id) $($np.Version) | license: $($np.License) | copyright: $($np.Copyright) | files: $($np.Files -join ', ')")
    }

    $inventoryRel = Get-PublishRelativePath 'licenses\INVENTORY.txt'
    $inventoryPath = Join-Path $Staging $inventoryRel
    $createdInv = [Collections.Generic.List[string]]::new()
    New-PublishDirectories ([IO.Path]::GetDirectoryName($inventoryPath)) $createdInv
    if (Get-PublishFile $Staging $inventoryRel) {
        throw "Duplicate staged notice target: '$inventoryRel'."
    }
    $inventoryText = ($lines -join "`n") + "`n"
    [IO.File]::WriteAllText($inventoryPath, $inventoryText, [Text.UTF8Encoding]::new($false))
}

function Get-JsonField($Object, [string]$Name) {
    if ($null -eq $Object) { return $null }
    if ($Object -is [Collections.Generic.IDictionary[string, object]]) {
        $val = $null
        if ($Object.TryGetValue($Name, [ref]$val)) { return $val }
        return $null
    }
    if ($Object -is [Collections.IDictionary]) {
        if ($Object.Contains($Name)) { return $Object[$Name] }
        return $null
    }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -ne $prop) { return $prop.Value }
    return $null
}

function ConvertFrom-LargeJson([string]$JsonText) {
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        Add-Type -AssemblyName System.Web.Extensions
        $serializer = [System.Web.Script.Serialization.JavaScriptSerializer]::new()
        $serializer.MaxJsonLength = [int]::MaxValue
        return $serializer.DeserializeObject($JsonText)
    }
    return ($JsonText | ConvertFrom-Json)
}

function Assert-AllowedRustSpdxExpression([string]$CrateName, [string]$Version, [string]$Expression) {
    $allowedLicenses = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($tok in @(
        'MIT', 'MIT-0', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'Zlib',
        'Unlicense', 'CC0-1.0', '0BSD', 'MPL-2.0', 'Unicode-3.0', 'Unicode-DFS-2016',
        'BSL-1.0', 'ZPL-2.1', 'NCSA', 'OFL-1.1'
    )) {
        $null = $allowedLicenses.Add($tok)
    }
    $allowedExceptions = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $null = $allowedExceptions.Add('LLVM-exception')

    $tokens = [Collections.Generic.List[string]]::new()
    foreach ($m in [regex]::Matches($Expression, '\(|\)|/|\s+|[^\s()/]+')) {
        $val = $m.Value
        if ([string]::IsNullOrWhiteSpace($val)) { continue }
        $tokens.Add($val)
    }
    if ($tokens.Count -eq 0) {
        throw "Rust crate $CrateName $Version declares an empty SPDX license expression."
    }

    $depth = 0
    $expectOperand = $true
    $expectException = $false
    $licenseCount = 0

    foreach ($tok in $tokens) {
        if ($tok -ceq '(') {
            if (-not $expectOperand -or $expectException) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $depth++
            continue
        }
        if ($tok -ceq ')') {
            if ($expectOperand -or $depth -le 0) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $depth--
            continue
        }
        if ($tok -ceq 'OR' -or $tok -ceq 'AND' -or $tok -ceq '/') {
            if ($expectOperand) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $expectOperand = $true
            $expectException = $false
            continue
        }
        if ($tok -ceq 'WITH') {
            if ($expectOperand) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $expectOperand = $true
            $expectException = $true
            continue
        }

        if (-not $expectOperand -or $tok -notmatch '^[A-Za-z0-9.\-+]+$') {
            throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
        }
        if ($expectException) {
            if (-not $allowedExceptions.Contains($tok)) {
                throw "Rust crate $CrateName $Version declares disallowed or unsupported SPDX license exception '$tok' in expression '$Expression'."
            }
            $expectOperand = $false
            $expectException = $false
            continue
        }
        if (-not $allowedLicenses.Contains($tok)) {
            throw "Rust crate $CrateName $Version declares disallowed or unsupported SPDX license token '$tok' in expression '$Expression'."
        }
        $licenseCount++
        $expectOperand = $false
    }

    if ($depth -ne 0 -or $expectOperand -or $licenseCount -eq 0) {
        throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
    }
}

function Copy-PublishRustNotices {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Root,
        [Parameter(Mandatory)][string]$Staging,
        [string]$CargoExe,
        [string]$GitSha,
        [string]$TargetTriple,
        [string]$MetadataJson
    )

    if (-not $MetadataJson) {
        if (-not $CargoExe) {
            if (Get-Command Find-Cargo -CommandType Function -ErrorAction SilentlyContinue) {
                $CargoExe = Find-Cargo
            }
            else {
                $CargoExe = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
                if (-not $CargoExe -and $env:USERPROFILE) { $CargoExe = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }
                if (-not $CargoExe -or -not (Test-Path -LiteralPath $CargoExe -PathType Leaf)) {
                    throw 'Cargo is missing: install Rust via rustup (see rust-toolchain.toml): https://rustup.rs/'
                }
            }
        }
        if (-not $TargetTriple) {
            if (Get-Command Get-RustHostTarget -CommandType Function -ErrorAction SilentlyContinue) {
                $TargetTriple = Get-RustHostTarget
            }
            else {
                $rustcPath = Get-Command rustc -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
                if (-not $rustcPath -and $env:USERPROFILE) { $rustcPath = Join-Path $env:USERPROFILE '.cargo\bin\rustc.exe' }
                if ($rustcPath -and (Test-Path -LiteralPath $rustcPath -PathType Leaf)) {
                    $prevPref = $ErrorActionPreference
                    try {
                        $ErrorActionPreference = 'Continue'
                        $global:LASTEXITCODE = $null
                        $vv = @(& $rustcPath -vV 2>$null)
                        if ($LASTEXITCODE -eq 0) {
                            foreach ($line in $vv) {
                                if ($line -match '^host:\s*(.+)$') {
                                    $TargetTriple = $Matches[1].Trim()
                                    break
                                }
                            }
                        }
                    }
                    finally {
                        $ErrorActionPreference = $prevPref
                    }
                }
                if (-not $TargetTriple) {
                    $TargetTriple = 'x86_64-pc-windows-msvc'
                }
            }
        }

        $manifestPath = Join-Path $Root 'Cargo.toml'
        if (-not (Get-PublishItem $manifestPath)) {
            throw "Missing Cargo workspace manifest: $manifestPath."
        }
        $quotedManifest = '"' + ($manifestPath -replace '"', '\"') + '"'
        $proc = [Diagnostics.Process]::new()
        try {
            $proc.StartInfo.FileName = $CargoExe
            $proc.StartInfo.Arguments = "metadata --manifest-path $quotedManifest --locked --format-version 1 --filter-platform $TargetTriple"
            $proc.StartInfo.UseShellExecute = $false
            $proc.StartInfo.RedirectStandardOutput = $true
            $proc.StartInfo.RedirectStandardError = $true
            $proc.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
            $proc.StartInfo.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
            [void]$proc.Start()
            $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
            $stderrTask = $proc.StandardError.ReadToEndAsync()
            $proc.WaitForExit()
            $MetadataJson = $stdoutTask.GetAwaiter().GetResult()
            $stderrText = $stderrTask.GetAwaiter().GetResult()
            if ($proc.ExitCode -ne 0) {
                $detail = if ($stderrText -and $stderrText.Trim()) { " $($stderrText.Trim())" } else { '' }
                throw "cargo metadata failed (exit code $($proc.ExitCode)).$detail"
            }
        }
        finally {
            $proc.Dispose()
        }
    }

    $meta = ConvertFrom-LargeJson $MetadataJson
    $metaPackages = Get-JsonField $meta 'packages'
    $metaResolve = Get-JsonField $meta 'resolve'
    $metaNodes = Get-JsonField $metaResolve 'nodes'
    if (-not $meta -or -not $metaPackages -or -not $metaResolve -or -not $metaNodes) {
        throw 'Invalid cargo metadata output: missing packages or resolve.nodes.'
    }

    $packagesById = @{}
    foreach ($pkg in @($metaPackages)) {
        $pkgId = Get-JsonField $pkg 'id'
        if ($pkgId) {
            $packagesById[$pkgId] = $pkg
        }
    }

    $workspaceIds = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $appPkgId = $null
    foreach ($memberId in @(Get-JsonField $meta 'workspace_members')) {
        if (-not $memberId) { continue }
        $null = $workspaceIds.Add($memberId)
        $memberPkg = $packagesById[$memberId]
        if ($memberPkg -and (Get-JsonField $memberPkg 'name') -ceq 'zeroframe-app') {
            $appPkgId = $memberId
        }
    }
    if (-not $appPkgId) {
        throw 'Could not locate workspace member zeroframe-app in cargo metadata.'
    }

    $nodesById = @{}
    foreach ($node in @($metaNodes)) {
        $nodeId = Get-JsonField $node 'id'
        if ($nodeId) {
            $nodesById[$nodeId] = $node
        }
    }
    if (-not $nodesById.ContainsKey($appPkgId)) {
        throw "Resolve node for zeroframe-app ($appPkgId) not found in cargo metadata."
    }

    # Walk normal (runtime) dependencies starting from zeroframe-app, excluding dev-only and build-only deps.
    $visited = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $queue = [Collections.Generic.Queue[string]]::new()
    $null = $visited.Add($appPkgId)
    $queue.Enqueue($appPkgId)

    while ($queue.Count -gt 0) {
        $currentId = $queue.Dequeue()
        $node = $nodesById[$currentId]
        if (-not $node) { continue }
        foreach ($dep in @(Get-JsonField $node 'deps')) {
            $depPkg = Get-JsonField $dep 'pkg'
            if (-not $dep -or -not $depPkg) { continue }
            $isNormal = $false
            foreach ($dk in @(Get-JsonField $dep 'dep_kinds')) {
                if ($null -eq (Get-JsonField $dk 'kind')) {
                    $isNormal = $true
                    break
                }
            }
            if ($isNormal -and $visited.Add($depPkg)) {
                $queue.Enqueue($depPkg)
            }
        }
    }

    $externalPackages = @(
        $visited |
        Where-Object { -not $workspaceIds.Contains($_) } |
        ForEach-Object {
            if (-not $packagesById.ContainsKey($_)) {
                throw "Resolved Rust package '$_' missing from cargo metadata packages list."
            }
            $packagesById[$_]
        } |
        Sort-Object { Get-JsonField $_ 'name' }, { Get-JsonField $_ 'version' }, { Get-JsonField $_ 'id' }
    )
    if ($externalPackages.Count -eq 0) {
        throw 'No external Rust crates resolved for zeroframe-app.'
    }

    $rustDirCreated = [Collections.Generic.List[string]]::new()
    New-PublishDirectories (Join-Path $Staging 'licenses\rust') $rustDirCreated

    $seenCrateDirs = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $spdxOnlyEntries = [Collections.Generic.List[string]]::new()
    $rustInventory = [Collections.Generic.List[object]]::new()

    foreach ($pkg in $externalPackages) {
        $pkgId = [string](Get-JsonField $pkg 'id')
        $pkgName = [string](Get-JsonField $pkg 'name')
        $pkgVersion = [string](Get-JsonField $pkg 'version')
        $rawSpdx = Get-JsonField $pkg 'license'
        $spdx = if ($null -ne $rawSpdx -and ([string]$rawSpdx).Trim()) { ([string]$rawSpdx).Trim() } else { '' }
        $rawLicFile = Get-JsonField $pkg 'license_file'
        $licFileRel = if ($null -ne $rawLicFile -and ([string]$rawLicFile).Trim()) { ([string]$rawLicFile).Trim() } else { '' }

        if (-not $spdx -and -not $licFileRel) {
            throw "Rust crate $pkgName $pkgVersion lacks both a license SPDX expression and a license_file."
        }
        if ($spdx) {
            Assert-AllowedRustSpdxExpression $pkgName $pkgVersion $spdx
        }

        $rawManifestPath = Get-JsonField $pkg 'manifest_path'
        $manifestPath = if ($null -ne $rawManifestPath -and ([string]$rawManifestPath).Trim()) { ([string]$rawManifestPath).Trim() } else { '' }
        if (-not $manifestPath) {
            throw "Rust crate $pkgName $pkgVersion has no manifest_path in cargo metadata."
        }
        $manifestDir = [IO.Path]::GetDirectoryName($manifestPath)
        $dirItem = Get-PublishItem $manifestDir
        if (-not $dirItem -or -not $dirItem.PSIsContainer) {
            throw "Rust crate $pkgName $pkgVersion manifest directory is missing or not a folder: $manifestDir."
        }
        $manifestItem = Get-PublishItem $manifestPath
        if (-not $manifestItem -or $manifestItem.PSIsContainer) {
            throw "Rust crate $pkgName $pkgVersion manifest file is missing or not a file: $manifestPath."
        }

        $crateDirBase = "$pkgName-$pkgVersion"
        $crateDirName = $crateDirBase
        if (-not $seenCrateDirs.Add($crateDirName)) {
            $sha = [Security.Cryptography.SHA256]::Create()
            try {
                $hashBytes = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($pkgId))
                $suffix = ([BitConverter]::ToString($hashBytes) -replace '-', '').Substring(0, 8).ToLowerInvariant()
            }
            finally {
                $sha.Dispose()
            }
            $crateDirName = "$crateDirBase-$suffix"
            if (-not $seenCrateDirs.Add($crateDirName)) {
                throw "Duplicate Rust crate staging folder: '$crateDirName'."
            }
        }

        $stagedFiles = [Collections.Generic.List[string]]::new()
        $copiedPaths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)

        $diskNoticeFiles = @(
            Get-ChildItem -LiteralPath $manifestDir -File |
            Where-Object { $_.Name -match '^(LICENSE|COPYING|UNLICENSE|NOTICE)' } |
            Sort-Object Name
        )

        if ($licFileRel) {
            if ([IO.Path]::IsPathRooted($licFileRel)) {
                throw "Rust crate $pkgName $pkgVersion declares rooted license_file '$licFileRel'."
            }
            $licRelCanonical = Get-PublishRelativePath $licFileRel
            $manifestDirNorm = [IO.Path]::GetFullPath($manifestDir).TrimEnd('\', '/')
            $manifestDirPrefix = $manifestDirNorm + [IO.Path]::DirectorySeparatorChar
            $licFull = [IO.Path]::GetFullPath((Join-Path $manifestDirNorm $licRelCanonical))
            if (-not $licFull.StartsWith($manifestDirPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                throw "Rust crate $pkgName $pkgVersion license_file '$licFileRel' resolves outside manifest directory '$manifestDirNorm'."
            }
            # Check every intermediate component inside manifestDir for reparse points before inspecting the file.
            $walkParent = [IO.Path]::GetDirectoryName($licFull)
            while ($walkParent) {
                $walkNorm = [IO.Path]::GetFullPath($walkParent).TrimEnd('\', '/')
                if (-not $walkNorm.StartsWith($manifestDirPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                    break
                }
                $null = Get-PublishItem $walkNorm
                $walkParent = [IO.Path]::GetDirectoryName($walkNorm)
            }
            $licItem = Get-PublishItem $licFull
            if (-not $licItem -or $licItem.PSIsContainer) {
                throw "Rust crate $pkgName $pkgVersion declares license_file '$licFileRel' which is missing or not a file at $licFull."
            }
            $licResolvedFull = [IO.Path]::GetFullPath($licItem.FullName)
            $licFileName = [IO.Path]::GetFileName($licResolvedFull)
            $collidesWithDistinctRootNotice = $false
            foreach ($nf in $diskNoticeFiles) {
                if ($nf.Name -ieq $licFileName -and ([IO.Path]::GetFullPath($nf.FullName) -ine $licResolvedFull)) {
                    $collidesWithDistinctRootNotice = $true
                    break
                }
            }
            $destRel = if ($collidesWithDistinctRootNotice) {
                "licenses\rust\$crateDirName\$licRelCanonical"
            }
            else {
                "licenses\rust\$crateDirName\$licFileName"
            }
            $copiedRel = Copy-StagedNoticeFile $licResolvedFull $Staging $destRel
            $stagedFiles.Add($copiedRel)
            $null = $copiedPaths.Add($licResolvedFull)
        }

        foreach ($nf in $diskNoticeFiles) {
            $nfItem = Get-PublishItem $nf.FullName
            if (-not $nfItem -or $nfItem.PSIsContainer) { continue }
            $nfResolvedFull = [IO.Path]::GetFullPath($nfItem.FullName)
            if ($copiedPaths.Contains($nfResolvedFull)) { continue }
            $destRel = "licenses\rust\$crateDirName\$($nfItem.Name)"
            $copiedRel = Copy-StagedNoticeFile $nfResolvedFull $Staging $destRel
            $stagedFiles.Add($copiedRel)
            $null = $copiedPaths.Add($nfResolvedFull)
        }

        $rawRepo = Get-JsonField $pkg 'repository'
        $rawSource = Get-JsonField $pkg 'source'
        $sourceLabel = if ($null -ne $rawRepo -and ([string]$rawRepo).Trim()) {
            ([string]$rawRepo).Trim()
        }
        elseif ($null -ne $rawSource -and ([string]$rawSource).Trim()) {
            ([string]$rawSource).Trim()
        }
        else {
            'unknown'
        }

        $licenseLabel = if ($spdx -and $licFileRel) {
            "$spdx (file:$licFileRel)"
        }
        elseif ($spdx) {
            $spdx
        }
        else {
            "file:$licFileRel"
        }

        if ($stagedFiles.Count -eq 0) {
            $spdxOnlyEntries.Add("- $pkgName $pkgVersion | license: $licenseLabel | source: $sourceLabel")
            $stagedFiles.Add('licenses/rust/SPDX_MANIFEST.txt')
        }

        $rustInventory.Add([ordered]@{
            Name = $pkgName
            Version = $pkgVersion
            License = $licenseLabel
            Source = $sourceLabel
            Files = @($stagedFiles)
        })
    }

    $spdxManifestRel = Get-PublishRelativePath 'licenses\rust\SPDX_MANIFEST.txt'
    $spdxManifestPath = Join-Path $Staging $spdxManifestRel
    if (Get-PublishFile $Staging $spdxManifestRel) {
        throw "Duplicate staged notice target: '$spdxManifestRel'."
    }
    $spdxLines = [Collections.Generic.List[string]]::new()
    $spdxLines.Add('Zeroframe Rust Crates Without On-Disk License Files (SPDX Expressions)')
    $spdxLines.Add('')
    if ($spdxOnlyEntries.Count -eq 0) {
        $spdxLines.Add('(none)')
    }
    else {
        foreach ($entryLine in $spdxOnlyEntries) {
            $spdxLines.Add($entryLine)
        }
    }
    [IO.File]::WriteAllText($spdxManifestPath, (($spdxLines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))

    # Append [Rust Crates] to licenses/INVENTORY.txt, or create it with a header if not yet present.
    $inventoryRel = Get-PublishRelativePath 'licenses\INVENTORY.txt'
    $inventoryPath = Join-Path $Staging $inventoryRel
    $existingInv = Get-PublishFile $Staging $inventoryRel
    $rustSection = [Collections.Generic.List[string]]::new()
    $rustSection.Add('[Rust Crates]')
    foreach ($rc in $rustInventory) {
        $rustSection.Add("- $($rc.Name) $($rc.Version) | license: $($rc.License) | source: $($rc.Source) | files: $($rc.Files -join ', ')")
    }

    if ($existingInv) {
        $existingText = [IO.File]::ReadAllText($existingInv.FullName, [Text.UTF8Encoding]::new($false))
        $normalized = ($existingText -replace "`r`n", "`n").TrimEnd("`n")
        $combined = $normalized + "`n`n" + ($rustSection -join "`n") + "`n"
        [IO.File]::WriteAllText($inventoryPath, $combined, [Text.UTF8Encoding]::new($false))
    }
    else {
        $resolvedGitSha = if ($GitSha -and $GitSha.Trim()) { $GitSha.Trim() } else { 'unknown' }
        $headerLines = [Collections.Generic.List[string]]::new()
        $headerLines.Add('Zeroframe Release Dependency Notice Inventory')
        $headerLines.Add("Git SHA: $resolvedGitSha")
        $headerLines.Add('')
        foreach ($line in $rustSection) {
            $headerLines.Add($line)
        }
        $createdInv = [Collections.Generic.List[string]]::new()
        New-PublishDirectories ([IO.Path]::GetDirectoryName($inventoryPath)) $createdInv
        [IO.File]::WriteAllText($inventoryPath, (($headerLines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))
    }
}

function New-PublishZip([string]$SourceDir, [string[]]$RelativeFiles, [string]$DestinationZip) {
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem

    $zipFull = [IO.Path]::GetFullPath($DestinationZip)
    if ($zipFull.TrimEnd('\', '/') -eq [IO.Path]::GetPathRoot($zipFull).TrimEnd('\', '/')) {
        throw 'A drive root is not a ZIP destination.'
    }
    $zipParent = [IO.Path]::GetDirectoryName($zipFull)
    Assert-PublishDirectory $zipParent
    $null = [IO.Directory]::CreateDirectory($zipParent)

    $existingZip = Get-PublishItem $zipFull
    if ($existingZip -and $existingZip.PSIsContainer) {
        throw "ZIP destination is a directory: $zipFull."
    }

    $sortedFiles = @(
        $RelativeFiles |
        Where-Object { $_ -and $_ -ine $PublishManifest } |
        ForEach-Object { Get-PublishRelativePath $_ } |
        Sort-Object -Unique
    )
    if ($sortedFiles.Count -eq 0) {
        throw 'Cannot create a publish ZIP with no files.'
    }
    if ($sortedFiles.Count -gt 500) {
        throw "Publish ZIP has $($sortedFiles.Count) entries, exceeding zeroframe-update's limit of 500."
    }

    $tempZip = Join-Path $zipParent ('.zeroframe-zip-' + [Guid]::NewGuid().ToString('N') + '.tmp')
    $madeTemp = $false
    try {
        $archive = [IO.Compression.ZipFile]::Open($tempZip, [IO.Compression.ZipArchiveMode]::Create)
        $madeTemp = $true
        try {
            foreach ($rel in $sortedFiles) {
                $srcItem = Get-PublishFile $SourceDir $rel
                if (-not $srcItem) {
                    throw "Missing file for publish ZIP: '$rel'."
                }
                $entryName = $rel -replace '\\', '/'
                $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $archive,
                    $srcItem.FullName,
                    $entryName,
                    [IO.Compression.CompressionLevel]::Optimal
                )
            }
        }
        finally {
            $archive.Dispose()
        }

        $existingZip = Get-PublishItem $zipFull
        if ($existingZip) {
            if ($existingZip.PSIsContainer) { throw "ZIP destination is a directory: $zipFull." }
            [IO.File]::Delete($zipFull)
        }
        Move-PublishFile $tempZip $zipFull
        $madeTemp = $false
    }
    finally {
        if ($madeTemp -and (Test-Path -LiteralPath $tempZip)) {
            try { [IO.File]::Delete($tempZip) }
            catch { Write-Warning "Could not clean temporary ZIP at ${tempZip}: $($_.Exception.Message)" }
        }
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
