# File moves, manifest verification, and atomic staging for publish.ps1. Never descend into a reparse point,
# and never move an existing file unless the previous publish listed it. Retain the backup if a rollback itself fails.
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

if (-not ('ZeroframePublish.PeManifestReader' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

namespace ZeroframePublish
{
    public static class PeManifestReader
    {
        private const uint LOAD_LIBRARY_AS_DATAFILE = 0x00000002u;
        private const uint LOAD_LIBRARY_AS_IMAGE_RESOURCE = 0x00000020u;
        private const int RT_MANIFEST = 24;
        private const int CREATEPROCESS_MANIFEST_RESOURCE_ID = 1;
        private const uint MAX_MANIFEST_BYTES = 1048576u;

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern IntPtr LoadLibraryExW(string lpLibFileName, IntPtr hFile, uint dwFlags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool FreeLibrary(IntPtr hLibModule);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr FindResourceW(IntPtr hModule, IntPtr lpName, IntPtr lpType);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr LoadResource(IntPtr hModule, IntPtr hResInfo);

        [DllImport("kernel32.dll")]
        private static extern IntPtr LockResource(IntPtr hResData);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern uint SizeofResource(IntPtr hModule, IntPtr hResInfo);

        public static byte[] ReadManifest(string exePath)
        {
            IntPtr hModule = LoadLibraryExW(exePath, IntPtr.Zero, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE);
            if (hModule == IntPtr.Zero)
            {
                int err = Marshal.GetLastWin32Error();
                throw new Win32Exception(err, string.Format("LoadLibraryExW failed for '{0}' (Win32 error {1}).", exePath, err));
            }
            try
            {
                IntPtr hRes = FindResourceW(hModule, new IntPtr(CREATEPROCESS_MANIFEST_RESOURCE_ID), new IntPtr(RT_MANIFEST));
                if (hRes == IntPtr.Zero)
                {
                    int err = Marshal.GetLastWin32Error();
                    throw new InvalidOperationException(string.Format("Embedded RT_MANIFEST (type 24, ID 1) resource not found in '{0}' (Win32 error {1}).", exePath, err));
                }
                uint size = SizeofResource(hModule, hRes);
                if (size == 0u || size > MAX_MANIFEST_BYTES)
                {
                    throw new InvalidOperationException(string.Format("Embedded RT_MANIFEST resource in '{0}' has invalid size ({1} bytes).", exePath, size));
                }
                IntPtr hData = LoadResource(hModule, hRes);
                if (hData == IntPtr.Zero)
                {
                    int err = Marshal.GetLastWin32Error();
                    throw new Win32Exception(err, string.Format("LoadResource failed for '{0}' (Win32 error {1}).", exePath, err));
                }
                IntPtr ptr = LockResource(hData);
                if (ptr == IntPtr.Zero)
                {
                    throw new InvalidOperationException(string.Format("LockResource returned null for '{0}'.", exePath));
                }
                byte[] buffer = new byte[size];
                Marshal.Copy(ptr, buffer, 0, (int)size);
                return buffer;
            }
            finally
            {
                FreeLibrary(hModule);
            }
        }
    }
}
'@
}

function Assert-AdminManifestXml([byte[]]$ManifestBytes, [string]$ExePath) {
    if (-not $ManifestBytes -or $ManifestBytes.Length -eq 0) {
        throw "Embedded RT_MANIFEST resource is empty in $ExePath."
    }
    $settings = [System.Xml.XmlReaderSettings]::new()
    $settings.DtdProcessing = [System.Xml.DtdProcessing]::Prohibit
    $settings.XmlResolver = $null
    $doc = [System.Xml.XmlDocument]::new()
    $doc.XmlResolver = $null

    $ms = [IO.MemoryStream]::new($ManifestBytes, $false)
    try {
        $reader = [System.Xml.XmlReader]::Create($ms, $settings)
        try {
            $doc.Load($reader)
        }
        finally {
            $reader.Dispose()
        }
    }
    finally {
        $ms.Dispose()
    }

    $ns = [System.Xml.XmlNamespaceManager]::new($doc.NameTable)
    $ns.AddNamespace('v1', 'urn:schemas-microsoft-com:asm.v1')
    $xpath = '/v1:assembly' +
        '/*[local-name()="trustInfo" and (namespace-uri()="urn:schemas-microsoft-com:asm.v2" or namespace-uri()="urn:schemas-microsoft-com:asm.v3")]' +
        '/*[local-name()="security" and (namespace-uri()="urn:schemas-microsoft-com:asm.v2" or namespace-uri()="urn:schemas-microsoft-com:asm.v3")]' +
        '/*[local-name()="requestedPrivileges" and (namespace-uri()="urn:schemas-microsoft-com:asm.v2" or namespace-uri()="urn:schemas-microsoft-com:asm.v3")]' +
        '/*[local-name()="requestedExecutionLevel" and (namespace-uri()="urn:schemas-microsoft-com:asm.v2" or namespace-uri()="urn:schemas-microsoft-com:asm.v3")]'
    $nodes = $doc.SelectNodes($xpath, $ns)
    if (-not $nodes -or $nodes.Count -ne 1) {
        throw "Embedded requireAdministrator manifest not found in $ExePath (expected exactly one requestedExecutionLevel element)."
    }

    $level = $nodes[0].GetAttribute('level')
    if ($level -cne 'requireAdministrator') {
        throw "Embedded manifest in $ExePath declares requestedExecutionLevel level='$level', expected 'requireAdministrator'."
    }
    $uiAccess = $nodes[0].GetAttribute('uiAccess')
    if ($uiAccess -cne 'false') {
        throw "Embedded manifest in $ExePath declares requestedExecutionLevel uiAccess='$uiAccess', expected 'false'."
    }
}

function Assert-EmbeddedAdminManifest([string]$ExePath) {
    $dir = [IO.Path]::GetDirectoryName($ExePath)
    if ($dir) { Assert-PublishDirectory $dir }
    $item = Get-PublishItem $ExePath
    if (-not $item -or $item.PSIsContainer -or $item.Length -lt 64) {
        throw "Executable is missing or empty: $ExePath."
    }

    # Verify MZ header, PE signature, AMD64 machine (0x8664), and PE32+ optional header magic (0x020B).
    $stream = [IO.FileStream]::new($item.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $dos = New-Object byte[] 64
        $readDos = $stream.Read($dos, 0, 64)
        if ($readDos -lt 64 -or $dos[0] -ne 0x4D -or $dos[1] -ne 0x5A) {
            throw "File is not a Windows PE executable (missing MZ header): $ExePath."
        }
        $peOffset = [BitConverter]::ToUInt32($dos, 60)
        if ($peOffset -lt 64 -or ([long]$peOffset + 26) -gt $stream.Length) {
            throw "File is not a valid Windows PE executable (invalid PE header offset): $ExePath."
        }
        [void]$stream.Seek([long]$peOffset, [IO.SeekOrigin]::Begin)
        $peHdr = New-Object byte[] 26
        $readPe = $stream.Read($peHdr, 0, 26)
        if ($readPe -lt 26 -or $peHdr[0] -ne 0x50 -or $peHdr[1] -ne 0x45 -or $peHdr[2] -ne 0x00 -or $peHdr[3] -ne 0x00) {
            throw "File is not a Windows PE executable (missing PE signature): $ExePath."
        }
        $machine = [BitConverter]::ToUInt16($peHdr, 4)
        if ($machine -ne 0x8664) {
            throw ("Executable is not an x64 (AMD64) PE binary (machine 0x{0:X4}): {1}." -f $machine, $ExePath)
        }
        $optSize = [BitConverter]::ToUInt16($peHdr, 20)
        $optMagic = [BitConverter]::ToUInt16($peHdr, 24)
        if ($optSize -lt 2 -or $optMagic -ne 0x020B) {
            throw ("Executable is not a PE32+ (64-bit) binary (optional header magic 0x{0:X4}): {1}." -f $optMagic, $ExePath)
        }
    }
    finally {
        $stream.Dispose()
    }

    $manifestBytes = [ZeroframePublish.PeManifestReader]::ReadManifest($item.FullName)
    Assert-AdminManifestXml $manifestBytes $ExePath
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
