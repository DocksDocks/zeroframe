<#
.SYNOPSIS
    Generates or verifies assets\licenses\RUST_NOTICES.txt from Cargo's locked runtime dependency graph.

.DESCRIPTION
    Runs `cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc`, walks the normal
    runtime dependency graph rooted at workspace member `zeroframe-app` (excluding workspace members and dev/build-only
    dependencies), enforces the fail-closed SPDX allowlist and crate license_file containment checks, and produces a
    deterministic, sorted, deduplicated consolidated notice file (UTF-8 without BOM, LF line endings).

.PARAMETER Check
    Generates the notices text in memory and compares exact UTF-8 bytes against -Output without modifying the file.
    Exits non-zero with an error message if the file is missing or out of date.

.PARAMETER Output
    Destination path for the consolidated notice file.
    Default: <repoRoot>\assets\licenses\RUST_NOTICES.txt.

.PARAMETER ManifestPath
    Optional path to Cargo.toml. Default: <repoRoot>\Cargo.toml.

.PARAMETER TargetTriple
    Cargo --filter-platform target triple. Default: x86_64-pc-windows-msvc.

.PARAMETER MetadataJson
    Optional pre-captured `cargo metadata --format-version 1` JSON string (for testing without invoking Cargo).

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-rust-notices.ps1 -Check
#>
[CmdletBinding()]
param(
    [switch]$Check,
    [string]$Output,
    [string]$ManifestPath,
    [string]$TargetTriple = 'x86_64-pc-windows-msvc',
    [string]$MetadataJson
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

if (-not $Output) {
    $Output = Join-Path $root 'assets\licenses\RUST_NOTICES.txt'
}
$Output = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output))
if ($Output.TrimEnd('\', '/') -eq [IO.Path]::GetPathRoot($Output).TrimEnd('\', '/')) {
    throw 'A drive root is not a valid -Output file path.'
}

if (-not $ManifestPath) {
    $ManifestPath = Join-Path $root 'Cargo.toml'
}
else {
    $ManifestPath = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ManifestPath))
}

. (Join-Path $PSScriptRoot 'tools.ps1')

function Get-SafeItem([string]$Path) {
    try {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    }
    catch [System.Management.Automation.ItemNotFoundException] {
        return $null
    }
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing to follow reparse point: $Path."
    }
    return $item
}

function Assert-SafeDirectoryChain([string]$Path) {
    $parent = [IO.Path]::GetDirectoryName($Path)
    if ($parent) {
        Assert-SafeDirectoryChain $parent
    }
    $item = Get-SafeItem $Path
    if ($item -and -not $item.PSIsContainer) {
        throw "Expected a directory at $Path, but found a file."
    }
}

function Resolve-SafeRelativePath([string]$Relative, [string]$Context) {
    if (-not $Relative) {
        throw "Empty relative path ($Context)."
    }
    if ([IO.Path]::IsPathRooted($Relative)) {
        throw "Rooted path '$Relative' is not allowed ($Context)."
    }
    $parts = $Relative.Split([char[]]@('/', '\'))
    foreach ($part in $parts) {
        if (-not $part) {
            throw "Invalid relative path '$Relative' ($Context): empty path segment."
        }
        if ($part -eq '.' -or $part -eq '..') {
            throw "Invalid relative path '$Relative' ($Context): dot segments are not allowed."
        }
        if ($part -match '[<>:"|?*\x00-\x1f]|[ .]$' -or
            $part -match '^(CON|PRN|AUX|NUL|COM[1-9\u00B9\u00B2\u00B3]|LPT[1-9\u00B9\u00B2\u00B3])(?:\.|$)') {
            throw "Invalid relative path '$Relative' ($Context)."
        }
    }
    return ($parts -join [IO.Path]::DirectorySeparatorChar)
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

# Explicit reviewed-crate allowlist for external runtime crates that declare license_file without an SPDX
# license expression. Key: "<name>|<version>" (exact ordinal match). Value: lowercase 64-char SHA-256 hex digest
# of the raw license_file bytes. Empty by default: adding a crate here requires human license review.
$ReviewedLicenseFileCrates = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)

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
    $lastWasLicense = $false
    $licenseCount = 0

    foreach ($tok in $tokens) {
        if ($tok -ceq '(') {
            if (-not $expectOperand -or $expectException) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $depth++
            $lastWasLicense = $false
            continue
        }
        if ($tok -ceq ')') {
            if ($expectOperand -or $depth -le 0) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $depth--
            $lastWasLicense = $false
            continue
        }
        if ($tok -ceq 'OR' -or $tok -ceq 'AND' -or $tok -ceq '/') {
            if ($expectOperand) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $expectOperand = $true
            $expectException = $false
            $lastWasLicense = $false
            continue
        }
        if ($tok -ceq 'WITH') {
            if ($expectOperand -or -not $lastWasLicense) {
                throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
            }
            $expectOperand = $true
            $expectException = $true
            $lastWasLicense = $false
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
            $lastWasLicense = $false
            continue
        }
        if (-not $allowedLicenses.Contains($tok)) {
            throw "Rust crate $CrateName $Version declares disallowed or unsupported SPDX license token '$tok' in expression '$Expression'."
        }
        $licenseCount++
        $expectOperand = $false
        $lastWasLicense = $true
    }

    if ($depth -ne 0 -or $expectOperand -or $licenseCount -eq 0) {
        throw "Rust crate $CrateName $Version declares malformed SPDX license expression '$Expression'."
    }
}

function Read-NormalizedNoticeText([string]$FilePath) {
    $bytes = [IO.File]::ReadAllBytes($FilePath)
    if ($bytes.Length -eq 0) {
        throw "Empty notice source file: $FilePath."
    }
    $strictUtf8 = [Text.UTF8Encoding]::new($false, $true)
    try {
        $text = $strictUtf8.GetString($bytes)
    }
    catch [Text.DecoderFallbackException] {
        $text = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    }
    if ($text.Length -gt 0 -and $text[0] -eq [char]0xFEFF) {
        $text = $text.Substring(1)
    }
    $normalized = ($text -replace "`r`n", "`n" -replace "`r", "`n").TrimEnd("`n")
    if ([string]::IsNullOrWhiteSpace($normalized)) {
        throw "Notice source file contains only whitespace: $FilePath."
    }
    return $normalized
}

function Get-BytesSha256Hex([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $hashBytes = $sha.ComputeHash($Bytes)
        return ([BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()
    }
    finally {
        $sha.Dispose()
    }
}

function Get-Sha256Hex([string]$Text) {
    $utf8NoBom = [Text.UTF8Encoding]::new($false)
    return Get-BytesSha256Hex ($utf8NoBom.GetBytes($Text))
}

function Invoke-CargoMetadataJson([string]$CargoManifest, [string]$PlatformTriple) {
    $cargoExe = Find-Cargo
    Initialize-RustEnv

    $manifestItem = Get-SafeItem $CargoManifest
    if (-not $manifestItem -or $manifestItem.PSIsContainer) {
        throw "Missing Cargo workspace manifest: $CargoManifest."
    }

    $quotedManifest = '"' + ($CargoManifest -replace '"', '\"') + '"'
    $proc = [Diagnostics.Process]::new()
    try {
        $proc.StartInfo.FileName = $cargoExe
        $proc.StartInfo.Arguments = "metadata --manifest-path $quotedManifest --locked --format-version 1 --filter-platform $PlatformTriple"
        $proc.StartInfo.UseShellExecute = $false
        $proc.StartInfo.RedirectStandardOutput = $true
        $proc.StartInfo.RedirectStandardError = $true
        $proc.StartInfo.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
        $proc.StartInfo.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
        [void]$proc.Start()
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        $proc.WaitForExit()
        $stdoutText = $stdoutTask.GetAwaiter().GetResult()
        $stderrText = $stderrTask.GetAwaiter().GetResult()
        if ($proc.ExitCode -ne 0) {
            $detail = if ($stderrText -and $stderrText.Trim()) { " $($stderrText.Trim())" } else { '' }
            throw "cargo metadata failed (exit code $($proc.ExitCode)).$detail"
        }
        return $stdoutText
    }
    finally {
        $proc.Dispose()
    }
}

if (-not $MetadataJson) {
    $MetadataJson = Invoke-CargoMetadataJson -CargoManifest $ManifestPath -PlatformTriple $TargetTriple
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

$externalPackages = [Collections.Generic.List[object]]::new()
foreach ($pkgId in $visited) {
    if ($workspaceIds.Contains($pkgId)) { continue }
    if (-not $packagesById.ContainsKey($pkgId)) {
        throw "Resolved Rust package '$pkgId' missing from cargo metadata packages list."
    }
    $externalPackages.Add($packagesById[$pkgId])
}
if ($externalPackages.Count -eq 0) {
    throw 'No external Rust crates resolved for zeroframe-app.'
}

# Deterministic ordinal sort by (name, version, id).
$externalPackages.Sort([System.Comparison[object]]{
    param($a, $b)
    $cmp = [string]::CompareOrdinal([string](Get-JsonField $a 'name'), [string](Get-JsonField $b 'name'))
    if ($cmp -ne 0) { return $cmp }
    $cmp = [string]::CompareOrdinal([string](Get-JsonField $a 'version'), [string](Get-JsonField $b 'version'))
    if ($cmp -ne 0) { return $cmp }
    return [string]::CompareOrdinal([string](Get-JsonField $a 'id'), [string](Get-JsonField $b 'id'))
})

$blocksByHash = @{}
$licenseBlocks = [Collections.Generic.List[object]]::new()
$inventoryLines = [Collections.Generic.List[string]]::new()

foreach ($pkg in $externalPackages) {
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
    $pkgManifestPath = if ($null -ne $rawManifestPath -and ([string]$rawManifestPath).Trim()) { ([string]$rawManifestPath).Trim() } else { '' }
    if (-not $pkgManifestPath) {
        throw "Rust crate $pkgName $pkgVersion has no manifest_path in cargo metadata."
    }
    $manifestDir = [IO.Path]::GetDirectoryName($pkgManifestPath)
    $dirItem = Get-SafeItem $manifestDir
    if (-not $dirItem -or -not $dirItem.PSIsContainer) {
        throw "Rust crate $pkgName $pkgVersion manifest directory is missing or not a folder: $manifestDir."
    }
    $manifestItem = Get-SafeItem $pkgManifestPath
    if (-not $manifestItem -or $manifestItem.PSIsContainer) {
        throw "Rust crate $pkgName $pkgVersion manifest file is missing or not a file: $pkgManifestPath."
    }

    $manifestDirNorm = [IO.Path]::GetFullPath($manifestDir).TrimEnd('\', '/')
    $manifestDirPrefix = $manifestDirNorm + [IO.Path]::DirectorySeparatorChar

    $noticeCandidates = [Collections.Generic.List[object]]::new()
    $seenFilePaths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)

    $licFileDisplay = ''
    if ($licFileRel) {
        $licRelCanonical = Resolve-SafeRelativePath $licFileRel "Rust crate $pkgName $pkgVersion license_file"
        $licFileDisplay = $licRelCanonical -replace '\\', '/'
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
            $null = Get-SafeItem $walkNorm
            $walkParent = [IO.Path]::GetDirectoryName($walkNorm)
        }
        $licItem = Get-SafeItem $licFull
        if (-not $licItem -or $licItem.PSIsContainer) {
            throw "Rust crate $pkgName $pkgVersion declares license_file '$licFileRel' which is missing or not a file at $licFull."
        }
        $licResolvedFull = [IO.Path]::GetFullPath($licItem.FullName)
        if (-not $spdx) {
            $licRawBytes = [IO.File]::ReadAllBytes($licResolvedFull)
            if ($licRawBytes.Length -eq 0) {
                throw "Rust crate $pkgName $pkgVersion declares empty license_file '$licFileDisplay' without an SPDX license expression."
            }
            $licFileSha256 = Get-BytesSha256Hex $licRawBytes
            $allowKey = "$pkgName|$pkgVersion"
            $expectedAllowHash = $null
            if (-not $ReviewedLicenseFileCrates.TryGetValue($allowKey, [ref]$expectedAllowHash) -or
                [string]::IsNullOrWhiteSpace($expectedAllowHash) -or
                $licFileSha256 -cne $expectedAllowHash.ToLowerInvariant()) {
                throw "Rust crate $pkgName $pkgVersion declares license_file '$licFileDisplay' without an SPDX license expression (sha256:$licFileSha256) and is not in `$ReviewedLicenseFileCrates."
            }
        }
        if ($seenFilePaths.Add($licResolvedFull)) {
            $noticeCandidates.Add([ordered]@{
                FullPath = $licResolvedFull
                Relative = $licFileDisplay
            })
        }
    }

    $diskNoticeList = [Collections.Generic.List[object]]::new()
    foreach ($child in @(Get-ChildItem -LiteralPath $manifestDir -File)) {
        if ($child.Name -match '^(LICENSE|COPYING|UNLICENSE|NOTICE)') {
            $diskNoticeList.Add($child)
        }
    }
    $diskNoticeList.Sort([System.Comparison[object]]{
        param($a, $b)
        return [string]::CompareOrdinal($a.Name, $b.Name)
    })

    foreach ($nf in $diskNoticeList) {
        $nfItem = Get-SafeItem $nf.FullName
        if (-not $nfItem -or $nfItem.PSIsContainer) { continue }
        $nfResolvedFull = [IO.Path]::GetFullPath($nfItem.FullName)
        if ($seenFilePaths.Add($nfResolvedFull)) {
            $noticeCandidates.Add([ordered]@{
                FullPath = $nfResolvedFull
                Relative = $nfItem.Name
            })
        }
    }

    $crateBlockRefs = [Collections.Generic.List[string]]::new()
    $crateBlockRefSet = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)

    foreach ($cand in $noticeCandidates) {
        $normalizedText = Read-NormalizedNoticeText $cand.FullPath
        $hash = Get-Sha256Hex $normalizedText
        if ($blocksByHash.ContainsKey($hash)) {
            $block = $blocksByHash[$hash]
        }
        else {
            $blockIndex = $licenseBlocks.Count + 1
            $blockId = 'L{0:D3}' -f $blockIndex
            $block = [ordered]@{
                Id = $blockId
                Hash = $hash
                Text = $normalizedText
                Refs = [Collections.Generic.List[string]]::new()
            }
            $blocksByHash[$hash] = $block
            $licenseBlocks.Add($block)
        }

        $crateRefLabel = "$pkgName $pkgVersion ($($cand.Relative))"
        $block.Refs.Add($crateRefLabel)
        if ($crateBlockRefSet.Add($block.Id)) {
            $crateBlockRefs.Add($block.Id)
        }
    }

    $licenseLabel = if ($spdx -and $licFileDisplay) {
        "$spdx; file:$licFileDisplay"
    }
    elseif ($spdx) {
        $spdx
    }
    else {
        "file:$licFileDisplay"
    }

    $refSuffix = if ($crateBlockRefs.Count -gt 0) {
        '[' + ($crateBlockRefs -join ', ') + ']'
    }
    else {
        '[SPDX-only]'
    }

    $inventoryLines.Add("$pkgName $pkgVersion ($licenseLabel) $refSuffix")
}

$outLines = [Collections.Generic.List[string]]::new()
$outLines.Add('Zeroframe - Third-Party Rust Crate Notices')
$outLines.Add('==========================================')
$outLines.Add('')
$outLines.Add('This file lists the external runtime Rust crates compiled into Zeroframe.exe')
$outLines.Add("(resolved from workspace member zeroframe-app for target $TargetTriple,")
$outLines.Add('excluding workspace members and dev/build-only dependencies), followed by the')
$outLines.Add('deduplicated texts of their license and notice files.')
$outLines.Add('')
$outLines.Add('Generated by: scripts/update-rust-notices.ps1')
$outLines.Add("Runtime crates: $($externalPackages.Count)")
$outLines.Add("Unique license/notice texts: $($licenseBlocks.Count)")
$outLines.Add('')
$outLines.Add('[Crate Inventory]')
foreach ($line in $inventoryLines) {
    $outLines.Add($line)
}
$outLines.Add('')
$outLines.Add('[License Texts]')

$separator = '=' * 80
foreach ($block in $licenseBlocks) {
    $outLines.Add('')
    $outLines.Add($separator)
    $outLines.Add("[$($block.Id)] sha256:$($block.Hash.Substring(0, 16))")
    $outLines.Add("Crates: $($block.Refs -join ', ')")
    $outLines.Add($separator)
    $outLines.Add('')
    $outLines.Add($block.Text)
}

$generatedText = ($outLines -join "`n") + "`n"
$utf8NoBom = [Text.UTF8Encoding]::new($false)
$expectedBytes = $utf8NoBom.GetBytes($generatedText)

$outputParent = [IO.Path]::GetDirectoryName($Output)
if ($outputParent) {
    Assert-SafeDirectoryChain $outputParent
}
$existingOutput = Get-SafeItem $Output
if ($existingOutput -and $existingOutput.PSIsContainer) {
    throw "Output path is a directory, expected a file: $Output."
}

if ($Check) {
    if (-not $existingOutput) {
        throw "Rust notices file is missing: $Output. Run scripts\update-rust-notices.ps1 to generate it."
    }
    $actualBytes = [IO.File]::ReadAllBytes($Output)
    $same = ($actualBytes.Length -eq $expectedBytes.Length)
    if ($same) {
        for ($i = 0; $i -lt $actualBytes.Length; $i++) {
            if ($actualBytes[$i] -ne $expectedBytes[$i]) {
                $same = $false
                break
            }
        }
    }
    if (-not $same) {
        $hint = ''
        $actualText = $utf8NoBom.GetString($actualBytes)
        $actualNormalized = ($actualText.TrimStart([char]0xFEFF) -replace "`r`n", "`n" -replace "`r", "`n")
        if ($actualNormalized -ceq $generatedText) {
            $hint = ' (content matches after LF/BOM normalization, but raw UTF-8/LF bytes differ)'
        }
        throw "Rust notices file is stale: $Output (expected $($expectedBytes.Length) bytes, found $($actualBytes.Length) bytes)$hint. Run scripts\update-rust-notices.ps1 to update it."
    }
    Write-Host "OK: $Output is up to date ($($externalPackages.Count) runtime crates, $($licenseBlocks.Count) unique license texts, $($expectedBytes.Length) bytes)."
    return
}

if ($outputParent -and -not (Test-Path -LiteralPath $outputParent -PathType Container)) {
    $null = [IO.Directory]::CreateDirectory($outputParent)
}
[IO.File]::WriteAllText($Output, $generatedText, $utf8NoBom)
Write-Host "Wrote $Output ($($externalPackages.Count) runtime crates, $($licenseBlocks.Count) unique license texts, $($expectedBytes.Length) bytes)."
