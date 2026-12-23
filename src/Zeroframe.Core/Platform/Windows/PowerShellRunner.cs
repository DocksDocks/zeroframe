using System.Diagnostics;
using System.Text;
using System.Text.Json;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Runs Windows PowerShell 5.1 for the few things that only have a cmdlet interface (Appx,
/// NetAdapter, DISM features). Scripts return JSON; output is never parsed as localized text.
/// </summary>
internal static class PowerShellRunner
{
    private static readonly string Executable =
        Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0\powershell.exe");

    // PowerShell ends a single-quoted string at any of these, not only the ASCII one.
    private static readonly char[] SingleQuotes = ['\'', '‘', '’', '‚', '‛'];

    private const string AccessDeniedMarker = "ZF-ACCESS-DENIED ";

    /// <summary>Quotes a value as a PowerShell single-quoted string literal (each quote character doubled).</summary>
    public static string Quote(string value) =>
        "'" + string.Concat(value.Select(c => SingleQuotes.Contains(c) ? new string(c, 2) : c.ToString())) + "'";

    internal static ProcessStartInfo CreateStartInfo(string script, Action<IDictionary<string, string?>>? seedEnvironment = null)
    {
        // Errors are written as plain text; without the try/catch PowerShell emits CLIXML on stderr.
        // Warnings and information would land on stdout and break the JSON. Access denied is marked
        // from the error category, because the message itself is in the display language.
        var wrapped = $$"""
            $ErrorActionPreference = 'Stop'
            $ProgressPreference = 'SilentlyContinue'
            $WarningPreference = 'SilentlyContinue'
            $InformationPreference = 'SilentlyContinue'
            [Console]::OutputEncoding = [Text.Encoding]::UTF8
            try {
            {{script}}
            } catch {
              $message = $_.Exception.Message
              if ($_.CategoryInfo.Category -eq 'PermissionDenied' -or $_.Exception.HResult -eq -2147024891) { $message = '{{AccessDeniedMarker}}' + $message }
              [Console]::Error.WriteLine($message)
              exit 1
            }
            """;
        var start = new ProcessStartInfo(Executable)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };
        seedEnvironment?.Invoke(start.Environment);
        // Started from a PowerShell 7 window, Zeroframe inherits a PSModulePath that lists PowerShell 7's modules first, which
        // Windows PowerShell finds but can't load (Get-AuthenticodeSignature then fails). Without the variable Windows
        // PowerShell builds its own default (about_PSModulePath).
        start.Environment.Remove("PSModulePath");
        foreach (var arg in new[] { "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand" })
            start.ArgumentList.Add(arg);
        start.ArgumentList.Add(Convert.ToBase64String(Encoding.Unicode.GetBytes(wrapped)));
        return start;
    }

    internal static string Run(string script, TimeSpan? timeout = null, Action<IDictionary<string, string?>>? seedEnvironment = null)
    {
        var start = CreateStartInfo(script, seedEnvironment);

        using var process = Process.Start(start) ?? throw new InvalidOperationException("Couldn't start PowerShell.");
        var stdout = process.StandardOutput.ReadToEndAsync();
        var stderr = process.StandardError.ReadToEndAsync();
        if (!process.WaitForExit(timeout ?? TimeSpan.FromMinutes(5)))
        {
            process.Kill(entireProcessTree: true);
            throw new TimeoutException("PowerShell timed out.");
        }
        process.WaitForExit();
        if (process.ExitCode != 0)
        {
            var message = stderr.Result.Trim();
            if (message.StartsWith(AccessDeniedMarker, StringComparison.Ordinal))
                throw new UnauthorizedAccessException(message[AccessDeniedMarker.Length..]);
            // Fallback for errors raised without a category: "Access is denied" from Win32 and cmdlets, "Access denied" from CIM.
            if (message.Contains("Access is denied", StringComparison.OrdinalIgnoreCase) || message.Contains("Access denied", StringComparison.OrdinalIgnoreCase)
                || message.Contains("0x80070005", StringComparison.Ordinal))
                throw new UnauthorizedAccessException(message);
            throw new InvalidOperationException(message.Length > 0 ? message : $"PowerShell exited with {process.ExitCode}.");
        }
        return stdout.Result;
    }

    public static T RunJson<T>(string script, TimeSpan? timeout = null)
    {
        var json = Run(script, timeout).Trim();
        return JsonSerializer.Deserialize<T>(json.Length == 0 ? "null" : json, ZeroframeJson.Options)
            ?? throw new InvalidOperationException("PowerShell returned no data.");
    }
}
