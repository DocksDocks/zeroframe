# Shared by gates.ps1, land.ps1, publish.ps1 and the verify skill's scripts (.agents/skills/verify/scripts, through JobLauncher.ps1):
# finds dotnet, cargo and rustc, prepares the local Rust GNU toolchain environment when needed, and runs a native command as one named step.

function Find-Dotnet {
    $path = Get-Command dotnet -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $path) { $path = Join-Path $env:ProgramFiles 'dotnet\dotnet.exe' }
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw 'The .NET SDK is missing: install the .NET 10 SDK from https://dotnet.microsoft.com/download.' }
    $path
}

function Find-Cargo {
    $path = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $path -and $env:USERPROFILE) { $path = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw 'Cargo is missing: install Rust via rustup (see rust-toolchain.toml): https://rustup.rs/'
    }
    $path
}

function Find-Rustc {
    $path = Get-Command rustc -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $path -and $env:USERPROFILE) { $path = Join-Path $env:USERPROFILE '.cargo\bin\rustc.exe' }
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw 'rustc is missing: install Rust via rustup (see rust-toolchain.toml): https://rustup.rs/'
    }
    $path
}

function Get-RustHostTarget {
    $rustcExe = Find-Rustc
    $prevPref = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = $null
        $lines = @(& $rustcExe -vV 2>$null)
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to query rustc host target (exit code $LASTEXITCODE)."
        }
    }
    finally {
        $ErrorActionPreference = $prevPref
    }
    foreach ($line in $lines) {
        if ($line -match '^host:\s*(.+)$') {
            return $Matches[1].Trim()
        }
    }
    throw 'Could not determine host target triple from rustc -vV.'
}

function Initialize-RustEnv {
    $hostTarget = Get-RustHostTarget
    if ($hostTarget -cne 'x86_64-pc-windows-gnu') {
        return
    }

    $rustcExe = Find-Rustc
    $sysroot = $null
    $proc = [Diagnostics.Process]::new()
    try {
        $proc.StartInfo.FileName = $rustcExe
        $proc.StartInfo.Arguments = '--print sysroot'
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
        $null = $stderrTask.GetAwaiter().GetResult()
        if ($proc.ExitCode -eq 0 -and $stdoutText) {
            $sysrootLines = @($stdoutText -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
            if ($sysrootLines.Count -gt 0) {
                $sysroot = $sysrootLines[0]
            }
        }
    }
    finally {
        $proc.Dispose()
    }

    if ($sysroot) {
        $selfContainedGcc = Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe'
        if (Test-Path -LiteralPath $selfContainedGcc -PathType Leaf) {
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $selfContainedGcc
        }
    }

    $dlltool = Get-Command dlltool.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
    if (-not $dlltool -and $env:LOCALAPPDATA) {
        $winlibsBin = Join-Path $env:LOCALAPPDATA 'toolchains\winlibs-ucrt64\mingw64\bin'
        if (Test-Path -LiteralPath $winlibsBin -PathType Container) {
            $pathEntries = @($env:PATH -split ';' | Where-Object { $_ })
            $alreadyPresent = $false
            foreach ($entry in $pathEntries) {
                if ($entry.TrimEnd('\') -ieq $winlibsBin.TrimEnd('\')) {
                    $alreadyPresent = $true
                    break
                }
            }
            if (-not $alreadyPresent) {
                $env:PATH = if ($env:PATH) { "$env:PATH;$winlibsBin" } else { $winlibsBin }
            }
        }
    }
}

# The repository's git folder, shared by every worktree: gates.ps1 records passed trees there and land.ps1 reads them.
function Get-GatesFolder([string]$Root) {
    $common = & git -C $Root rev-parse --git-common-dir
    if ($LASTEXITCODE -ne 0) { throw "$Root isn't a git checkout." }
    if (-not [IO.Path]::IsPathRooted($common)) { $common = Join-Path $Root $common }
    Join-Path ([IO.Path]::GetFullPath($common)) 'zeroframe-gates'
}

# Runs a native command; throws "<Title> failed" with an optional hint when it exits non-zero.
function Invoke-Step([string]$Title, [scriptblock]$Command, [string]$Hint = '') {
    Write-Host "== $Title"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    # Cargo and git write progress to stderr. When the caller redirects this script's output, Windows PowerShell turns
    # those lines into errors, which Stop would end the script on; the exit code is the test.
    $ErrorActionPreference = 'Continue'
    # If a native program cannot be started, there is no exit code. Do not reuse the last step's success.
    $global:LASTEXITCODE = $null
    & $Command
    $code = $global:LASTEXITCODE
    $script:StepTimes += , ('{0,-26} {1,6:N1} s' -f $Title, $watch.Elapsed.TotalSeconds)
    if ($null -eq $code) {
        throw "$Title did not start a native command.$(if ($Hint) { " $Hint" })"
    }
    if ($code -ne 0) {
        throw "$Title failed (exit code $code).$(if ($Hint) { " $Hint" })"
    }
}

# Idle priority for this process and, since Windows hands it on, every process it starts: builds and tests yield to
# whatever else runs, such as a game. Build servers left from an earlier build run at their own priority, so callers
# also pass --disable-build-servers.
function Set-LowPriority {
    [Diagnostics.Process]::GetCurrentProcess().PriorityClass = [Diagnostics.ProcessPriorityClass]::Idle
}
