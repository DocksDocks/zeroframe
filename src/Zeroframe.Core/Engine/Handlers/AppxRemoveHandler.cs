using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Installed">Packages that were installed for any user.</param>
/// <param name="Provisioned">Copies that were in the OS image. These can't be restored offline.</param>
/// <param name="DeprovisionedKeys">Deprovisioned marker keys that were absent before and got created.</param>
public sealed record AppxSnapshot(AppxPackage[] Installed, ProvisionedAppx[] Provisioned, string[] DeprovisionedKeys);

/// <summary>Each Deprovisioned marker the change makes is a registry write of its own (<see cref="IReportsRegistryWrites"/>), named by its key.</summary>
public sealed class AppxRemoveHandler(PlatformContext platform) : OperationHandler<AppxRemoveOp, AppxSnapshot>(platform), IReportsRegistryWrites
{
    internal const string DeprovisionedRoot = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";

    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    public override string Describe(AppxRemoveOp op) => $"Remove app {op.Name} for all users";

    public override OpEvaluation Evaluate(AppxRemoveOp op)
    {
        var installed = Platform.Appx.GetInstalled(op.Name);
        if (installed.Any(p => p.NonRemovable))
            return OpEvaluation.NotApplicable("System package; Windows blocks removal");

        var provisioned = Platform.Appx.GetProvisioned(op.Name);
        var parts = new List<string>();
        if (installed.Count > 0)
            parts.Add("installed");
        if (provisioned is { Count: > 0 })
            parts.Add("provisioned");

        var note = provisioned is null ? "Provisioned copies are only visible as admin" : null;
        return OpEvaluation.Of(parts.Count == 0, parts.Count == 0 ? "not installed" : string.Join(" + ", parts), "removed", note);
    }

    public override AppxSnapshot Capture(AppxRemoveOp op)
    {
        var installed = Platform.Appx.GetInstalled(op.Name).ToArray();
        var provisioned = Platform.Appx.GetProvisioned(op.Name)?.ToArray() ?? [];
        var missingMarkers = Families(installed, provisioned)
            .Select(MarkerKey)
            .Where(key => !Platform.Registry.KeyExists(RegHive.HKLM, key))
            .ToArray();
        return new AppxSnapshot(installed, provisioned, missingMarkers);
    }

    public override void Apply(AppxRemoveOp op)
    {
        var installed = Platform.Appx.GetInstalled(op.Name);
        var provisioned = Platform.Appx.GetProvisioned(op.Name) ?? [];

        // Mark first, so a feature update that runs mid-removal can't bring the package back.
        foreach (var family in Families(installed, provisioned))
        {
            Platform.Registry.CreateKey(RegHive.HKLM, MarkerKey(family));
            _writes?.Wrote(MarkerKey(family));
        }
        foreach (var package in provisioned)
            Platform.Appx.RemoveProvisioned(package);
        foreach (var package in installed)
            Platform.Appx.Remove(package);
    }

    public override void Restore(AppxRemoveOp op, AppxSnapshot snapshot)
    {
        foreach (var key in snapshot.DeprovisionedKeys)
        {
            if (Platform.Registry.DeleteKeyIfEmpty(RegHive.HKLM, key))
                _writes?.Undid(key);
            // Deleted, or left to what else it holds: the keys the marker came with are done with.
            _writes?.Undid(RegistryWrites.KeysOf(key));
        }

        var installed = Platform.Appx.GetInstalled(op.Name);
        var present = installed.Select(p => p.FullName).ToHashSet(StringComparer.OrdinalIgnoreCase);
        // A reinstall from the Store brings a newer version of the same family: the app is back either way.
        var families = installed.Select(p => p.FamilyName).ToHashSet(StringComparer.OrdinalIgnoreCase);
        var gone = new List<string>();
        foreach (var package in snapshot.Installed.Where(p => !present.Contains(p.FullName) && !families.Contains(p.FamilyName)))
        {
            // Windows deletes a removed package's files soon after; then only the Store can bring it back.
            if (package.InstallLocation is not { } location || !Platform.Appx.Register(location))
                gone.Add(package.Name);
        }
        if (gone.Count > 0)
            throw new InvalidOperationException(
                $"Windows already deleted the files of {string.Join(", ", gone.Distinct(StringComparer.OrdinalIgnoreCase))}. Reinstall it from the Microsoft Store.");
    }

    internal static string MarkerKey(string family) => $@"{DeprovisionedRoot}\{family}";

    /// <summary>The Deprovisioned marker keys applying the op makes sure of: one per family of the package installed or provisioned now.</summary>
    internal static IEnumerable<string> MarkerKeys(IAppx appx, string name) =>
        Families(appx.GetInstalled(name), appx.GetProvisioned(name) ?? []).Select(MarkerKey);

    /// <summary>Package family name from a full name: Name_Version_Arch_ResourceId_PublisherId → Name_PublisherId.</summary>
    internal static string FamilyFromFullName(string fullName)
    {
        var parts = fullName.Split('_');
        return parts.Length >= 5 ? $"{parts[0]}_{parts[^1]}" : fullName;
    }

    private static IEnumerable<string> Families(IEnumerable<AppxPackage> installed, IEnumerable<ProvisionedAppx> provisioned) =>
        installed.Select(p => p.FamilyName)
            .Concat(provisioned.Select(p => FamilyFromFullName(p.PackageName)))
            .Distinct(StringComparer.OrdinalIgnoreCase);
}
