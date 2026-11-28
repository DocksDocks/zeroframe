using System.Diagnostics;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>Appx packages through the Appx/DISM PowerShell cmdlets. The package list is read once and cached.</summary>
public sealed class WindowsAppx(bool elevated, Action<string>? readTiming = null) : IAppx
{
    private sealed record Inventory(AppxPackage[] Installed, ProvisionedAppx[]? Provisioned);

    private Inventory? _inventory;

    public IReadOnlyList<AppxPackage> GetInstalled(string name) =>
        Load().Installed.Where(p => p.Name.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();

    public IReadOnlyList<ProvisionedAppx>? GetProvisioned(string name) =>
        Load().Provisioned?.Where(p => p.DisplayName.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();

    public IReadOnlyList<AppxPackage> ListInstalled() => Load().Installed;

    public IReadOnlyList<ProvisionedAppx>? ListProvisioned() => Load().Provisioned;

    public void Remove(AppxPackage package)
    {
        PowerShellRunner.Run($"Remove-AppxPackage -Package {PowerShellRunner.Quote(package.FullName)} -AllUsers");
        _inventory = null;
    }

    public void RemoveProvisioned(ProvisionedAppx package)
    {
        PowerShellRunner.Run($"Remove-AppxProvisionedPackage -Online -PackageName {PowerShellRunner.Quote(package.PackageName)} | Out-Null");
        _inventory = null;
    }

    public bool Register(string installLocation)
    {
        var manifest = Path.Combine(installLocation, "AppxManifest.xml");
        if (!File.Exists(manifest))
            return false;
        PowerShellRunner.Run($"Add-AppxPackage -Register {PowerShellRunner.Quote(manifest)} -DisableDevelopmentMode");
        _inventory = null;
        return true;
    }

    private Inventory Load()
    {
        if (_inventory is not null)
            return _inventory;

        var allUsers = elevated ? "-AllUsers" : "";
        var provisioned = elevated
            ? "@(Get-AppxProvisionedPackage -Online | ForEach-Object { @{ displayName = $_.DisplayName; packageName = $_.PackageName } })"
            : "$null";
        // Display names come from WinRT's PackageManager (Package.DisplayName names any package from Windows 10 2004 on);
        // FindPackages() sees every user's packages but needs admin. They are only for showing, so a failure leaves them out.
        // https://learn.microsoft.com/uwp/api/windows.management.deployment.packagemanager.findpackages
        var findPackages = elevated ? "$manager.FindPackages()" : "$manager.FindPackagesForUser('')";
        var script = $$"""
            $names = @{}
            try {
              $null = [Windows.Management.Deployment.PackageManager, Windows.Management.Deployment, ContentType = WindowsRuntime]
              $manager = New-Object Windows.Management.Deployment.PackageManager
              foreach ($package in {{findPackages}}) {
                try { if ($package.DisplayName) { $names[$package.Id.FullName] = $package.DisplayName } } catch { }
              }
            } catch { }
            $installed = @(Get-AppxPackage {{allUsers}} | ForEach-Object {
              @{ name = $_.Name; fullName = $_.PackageFullName; familyName = $_.PackageFamilyName;
                 installLocation = $_.InstallLocation; nonRemovable = [bool]$_.NonRemovable;
                 displayName = $names[$_.PackageFullName]; framework = [bool]$_.IsFramework; systemSigned = $_.SignatureKind -eq 'System' }
            })
            ConvertTo-Json -Depth 4 -Compress -InputObject @{ installed = $installed; provisioned = {{provisioned}} }
            """;
        if (readTiming is null)
            return _inventory = ReadInventory(script);

        var start = Stopwatch.GetTimestamp();
        Trace("start", start);
        try
        {
            return _inventory = ReadInventory(script);
        }
        finally
        {
            Trace("end", start);
        }
    }

    private static Inventory ReadInventory(string script) =>
        PowerShellRunner.RunJson<Inventory>(script, TimeSpan.FromMinutes(2));

    private void Trace(string stage, long since)
    {
        try
        {
            // The child batches installed and provisioned reads; log only the fixed stage name and wall time.
            readTiming?.Invoke(FormattableString.Invariant($"Core read Appx inventory: command-{stage} ({Stopwatch.GetElapsedTime(since).TotalMilliseconds:F0} ms)"));
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // Diagnostics do not change inventory results.
        }
    }
}
