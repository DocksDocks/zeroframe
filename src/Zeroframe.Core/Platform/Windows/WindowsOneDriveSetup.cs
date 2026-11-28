using System.Diagnostics;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Windows' OneDriveSetup.exe, in System32, or in SysWOW64 on 64-bit Windows 10, the folders Microsoft's VDI guide runs it
/// from.
/// </summary>
public sealed class WindowsOneDriveSetup(IRegistry registry) : IOneDriveSetup
{
    private const string RunOnceKey = @"Software\Microsoft\Windows\CurrentVersion\RunOnce";

    public string? Find() =>
        new[] { Environment.SystemDirectory, Environment.GetFolderPath(Environment.SpecialFolder.SystemX86) }
            .Where(folder => folder.Length > 0)
            .Select(folder => Path.Combine(folder, "OneDriveSetup.exe"))
            .FirstOrDefault(File.Exists);

    public void Uninstall()
    {
        var start = new ProcessStartInfo(Require()) { UseShellExecute = false, CreateNoWindow = true };
        start.ArgumentList.Add("/uninstall");
        using var process = Process.Start(start) ?? throw new InvalidOperationException("Couldn't start OneDrive's uninstaller.");
        // Its exit code isn't documented; the handler checks that OneDrive is gone.
        if (!process.WaitForExit(TimeSpan.FromMinutes(5)))
            throw new TimeoutException("OneDrive's uninstaller didn't finish in 5 minutes.");
    }

    // Microsoft's Sysprep article: RunOnce OneDriveSetup = "...\OneDriveSetup.exe /thfirstsetup". RunOnce runs it once at
    // the next sign-in, as the user, and deletes the entry first.
    public void InstallAtNextSignIn()
    {
        var setup = Require();
        registry.Set(RegHive.HKCU, RunOnceKey, "OneDriveSetup", RegValue.String($"{(setup.Contains(' ') ? $"\"{setup}\"" : setup)} /thfirstsetup"));
    }

    private string Require() => Find() ?? throw new FileNotFoundException("Windows has no OneDriveSetup.exe.");
}
