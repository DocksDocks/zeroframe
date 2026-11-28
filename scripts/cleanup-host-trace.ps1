# Only for the disposable hosted Release GUI check, never called by the app.
function Remove-HostedGuiTrace(
    [string]$Scratch,
    [int]$Attempts = 8,
    [int]$DelayMilliseconds = 250
) {
    $trace = Join-Path $Scratch 'host-trace.txt'
    for ($attempt = 1; [IO.File]::Exists($trace); $attempt++) {
        try {
            [IO.File]::Delete($trace)
            break
        }
        catch {
            $cause = $_.Exception
            while ($cause.InnerException) { $cause = $cause.InnerException }
            # Win32 ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
            if ($cause -isnot [IO.IOException] -or ($cause.HResult -band 0xffff) -notin 32, 33) { throw }
            if ($attempt -ge $Attempts) {
                Write-Warning 'The GUI host trace is still locked. The disposable runner will discard it; it is outside the package.'
                return
            }
            Start-Sleep -Milliseconds $DelayMilliseconds
        }
    }
    $emptyRuntime = Join-Path $Scratch 'empty-dotnet'
    if ([IO.Directory]::Exists($emptyRuntime)) { [IO.Directory]::Delete($emptyRuntime) }
    if ([IO.Directory]::Exists($Scratch)) { [IO.Directory]::Delete($Scratch) }
}
