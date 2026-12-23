using System.Diagnostics;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>Appx packages through the Appx/DISM PowerShell cmdlets. The package list is read once and cached.</summary>
public sealed class WindowsAppx(bool elevated, Action<string>? readTiming = null) : IAppx
{
    private sealed record InventoryData(AppxPackage[] Installed, ProvisionedAppx[]? Provisioned);

    private sealed class Inventory
    {
        public List<AppxPackage> Installed { get; }
        public Dictionary<string, List<AppxPackage>> InstalledByName { get; }
        public List<ProvisionedAppx>? Provisioned { get; }
        public Dictionary<string, List<ProvisionedAppx>>? ProvisionedByName { get; }

        public Inventory(InventoryData data)
        {
            Installed = [.. data.Installed];
            InstalledByName = new Dictionary<string, List<AppxPackage>>(StringComparer.OrdinalIgnoreCase);
            foreach (var package in Installed)
                AddToIndex(InstalledByName, package.Name, package);

            if (data.Provisioned is not null)
            {
                Provisioned = [.. data.Provisioned];
                ProvisionedByName = new Dictionary<string, List<ProvisionedAppx>>(StringComparer.OrdinalIgnoreCase);
                foreach (var package in Provisioned)
                    AddToIndex(ProvisionedByName, package.DisplayName, package);
            }
        }

        public void RemoveInstalled(string fullName)
        {
            for (var i = Installed.Count - 1; i >= 0; i--)
            {
                if (!Installed[i].FullName.Equals(fullName, StringComparison.OrdinalIgnoreCase))
                    continue;
                var removed = Installed[i];
                Installed.RemoveAt(i);
                if (InstalledByName.TryGetValue(removed.Name, out var list))
                {
                    list.RemoveAll(p => p.FullName.Equals(fullName, StringComparison.OrdinalIgnoreCase));
                    if (list.Count == 0)
                        InstalledByName.Remove(removed.Name);
                }
            }
        }

        public void RemoveProvisioned(string packageName)
        {
            if (Provisioned is null || ProvisionedByName is null)
                return;
            for (var i = Provisioned.Count - 1; i >= 0; i--)
            {
                if (!Provisioned[i].PackageName.Equals(packageName, StringComparison.OrdinalIgnoreCase))
                    continue;
                var removed = Provisioned[i];
                Provisioned.RemoveAt(i);
                if (ProvisionedByName.TryGetValue(removed.DisplayName, out var list))
                {
                    list.RemoveAll(p => p.PackageName.Equals(packageName, StringComparison.OrdinalIgnoreCase));
                    if (list.Count == 0)
                        ProvisionedByName.Remove(removed.DisplayName);
                }
            }
        }

        private static void AddToIndex<T>(Dictionary<string, List<T>> index, string key, T item)
        {
            if (!index.TryGetValue(key, out var list))
                index[key] = list = [];
            list.Add(item);
        }
    }

    private Inventory? _inventory;

    public IReadOnlyList<AppxPackage> GetInstalled(string name) =>
        Load().InstalledByName.TryGetValue(name, out var list) ? list.ToArray() : [];

    public IReadOnlyList<ProvisionedAppx>? GetProvisioned(string name) =>
        Load().ProvisionedByName is { } map ? (map.TryGetValue(name, out var list) ? list.ToArray() : []) : null;

    public IReadOnlyList<AppxPackage> ListInstalled() => Load().Installed.ToArray();

    public IReadOnlyList<ProvisionedAppx>? ListProvisioned() => Load().Provisioned?.ToArray();

    public void Remove(AppxPackage package)
    {
        try
        {
            PowerShellRunner.Run($"Remove-AppxPackage -Package {PowerShellRunner.Quote(package.FullName)} -AllUsers");
            _inventory?.RemoveInstalled(package.FullName);
        }
        catch
        {
            _inventory = null;
            throw;
        }
    }

    public void RemoveProvisioned(ProvisionedAppx package)
    {
        try
        {
            PowerShellRunner.Run($"Remove-AppxProvisionedPackage -Online -PackageName {PowerShellRunner.Quote(package.PackageName)} | Out-Null");
            _inventory?.RemoveProvisioned(package.PackageName);
        }
        catch
        {
            _inventory = null;
            throw;
        }
    }

    public bool Register(string installLocation)
    {
        var manifest = Path.Combine(installLocation, "AppxManifest.xml");
        if (!File.Exists(manifest))
            return false;
        try
        {
            PowerShellRunner.Run($"Add-AppxPackage -Register {PowerShellRunner.Quote(manifest)} -DisableDevelopmentMode");
        }
        finally
        {
            _inventory = null;
        }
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
        new(PowerShellRunner.RunJson<InventoryData>(script, TimeSpan.FromMinutes(2)));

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
