using System.Text.Json;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Catalog;

/// <summary>
/// Installed app packages the catalog has no tweak for, which the Apps screen offers too. Each is a tweak of its own, made
/// from its id: the prefix and the package name, e.g. "apps.package.SpotifyAB.SpotifyMusic". So the saved selection,
/// setup, History and profile files take a pick like a catalog app, removed the same way (every user, the OS image and the
/// Deprovisioned marker) and undone the same way. Never a default: only picking one includes it.
/// </summary>
public static class AppPackages
{
    public const string Prefix = "apps.package.";

    private static readonly Source RemoveSource = new("Microsoft: Remove-AppxPackage",
        "https://learn.microsoft.com/powershell/module/appx/remove-appxpackage");

    private static readonly Source KeepRemovedSource = new("Microsoft: Keep removed apps from returning during an update",
        "https://learn.microsoft.com/windows/application-management/remove-provisioned-apps-during-update");

    public static string Id(string package) => Prefix + package;

    /// <summary>
    /// Compares tweak ids: a package's id without case, as Windows compares package names, so a pick saved in another casing
    /// is the same pick; any other id exactly. Picks are saved under Windows' own name (<see cref="ListedName"/>), but an
    /// older version saved them as typed.
    /// </summary>
    public static IEqualityComparer<string> IdComparer { get; } = new PackageIdComparer();

    private sealed class PackageIdComparer : IEqualityComparer<string>
    {
        public bool Equals(string? x, string? y) =>
            x is not null && y is not null && IsPackageId(x) && IsPackageId(y)
                ? string.Equals(x, y, StringComparison.OrdinalIgnoreCase)
                : string.Equals(x, y, StringComparison.Ordinal);

        public int GetHashCode(string id) =>
            IsPackageId(id) ? StringComparer.OrdinalIgnoreCase.GetHashCode(id) : StringComparer.Ordinal.GetHashCode(id);

        private static bool IsPackageId(string id) => id.StartsWith(Prefix, StringComparison.Ordinal);
    }

    /// <summary>The package an id names, or null when it isn't a package id or the rest isn't a package name.</summary>
    public static string? Package(string id) =>
        id.StartsWith(Prefix, StringComparison.Ordinal) && IsPackageName(id[Prefix.Length..]) ? id[Prefix.Length..] : null;

    /// <summary>
    /// The rules for a package name: 3 to 50 ASCII letters, digits, dots and dashes, not ending with a dot
    /// (https://learn.microsoft.com/uwp/schemas/appxpackage/appxmanifestschema/element-identity).
    /// </summary>
    public static bool IsPackageName(string name) =>
        name.Length is >= 3 and <= 50 && name.All(c => char.IsAsciiLetterOrDigit(c) || c is '.' or '-') && !name.EndsWith('.');

    /// <summary>
    /// The tweak that removes the package an id names; null when the id names none, the package is on the keep list, or a
    /// catalog tweak removes it (that tweak is the one to pick). Its title names the app as Win11Debloat does, else by the
    /// package name: <see cref="Named"/> gives it Windows' name.
    /// </summary>
    public static Tweak? Tweak(TweakCatalog catalog, string id)
    {
        if (Package(id) is not { } package || Guardrails.KeepReason(package) is not null || catalog.Removes(package))
            return null;
        var known = KnownApps.Find(package);
        return new Tweak
        {
            Id = id,
            Category = "apps",
            Title = $"Remove {known?.Name ?? package}",
            Description = package,
            Evidence = known?.Rating switch
            {
                AppRating.Safe => Evidence.Recommended,
                AppRating.Unsafe => Evidence.Harmful,
                _ => Evidence.Situational,
            },
            Tier = known?.Rating == AppRating.Unsafe ? Tier.Expert : Tier.Moderate,
            Profiles = [],
            EvidenceNote = known?.Rating switch
            {
                AppRating.Safe => "Win11Debloat rates it safe to remove.",
                AppRating.Optional => "Win11Debloat rates it optional to remove.",
                AppRating.Unsafe => "Win11Debloat rates it unsafe to remove.",
                _ => "Win11Debloat doesn't rate it. Find out what it does before removing it.",
            },
            UndoNote = "Re-registers the app if its files remain; otherwise reinstall it.",
            Sources = known is null ? [RemoveSource, KeepRemovedSource] : [KnownApps.Source, RemoveSource, KeepRemovedSource],
            Operations = [new AppxRemoveOp { Name = package }],
        };
    }

    /// <summary>
    /// The tweak titled with Windows' name for its app, when it removes a package the catalog doesn't have and Win11Debloat
    /// doesn't name it; otherwise the tweak as it is.
    /// </summary>
    public static Tweak Named(Tweak tweak, string? displayName) =>
        !string.IsNullOrWhiteSpace(displayName) && Package(tweak.Id) is { } package && KnownApps.Find(package) is null
            ? tweak with { Title = $"Remove {displayName.Trim()}" }
            : tweak;

    /// <summary>Windows' name for the app a journaled removal took away, which its undo snapshot keeps; null when it has none.</summary>
    public static string? RemovedName(JournalEntry entry)
    {
        if (entry.Operation is not AppxRemoveOp || entry.Snapshot is null)
            return null;
        try
        {
            return entry.Snapshot.Deserialize<AppxSnapshot>(ZeroframeJson.Options)?.Installed
                .Select(p => p.DisplayName).FirstOrDefault(name => !string.IsNullOrWhiteSpace(name));
        }
        catch (JsonException)
        {
            return null;
        }
    }

    /// <summary>Why Zeroframe never removes an installed package, or null when it may: kept, a framework, or part of Windows.</summary>
    public static string? Lock(AppxPackage package) =>
        Guardrails.KeepReason(package.Name)
        ?? (package.Framework ? "Other apps run on it" : package.SystemSigned || package.NonRemovable ? "Part of Windows" : null);

    /// <summary>
    /// Why Zeroframe never removes the package an id names, as a sentence, when the keep list keeps it; null otherwise. Such an
    /// id is no tweak, but a saved selection, a profile file or a typed id can still name one, as earlier versions saved a
    /// pick of Microsoft Edge: the note or the refusal says why, where another id this version lacks is just unknown.
    /// </summary>
    public static string? Kept(string id) =>
        Package(id) is { } package && Guardrails.KeepReason(package) is { } reason ? Refusal(package, reason) : null;

    private static string Refusal(string package, string reason) => $"Zeroframe doesn't remove {package}. {reason}.";

    /// <summary>
    /// Why a package can't be picked for removal on this PC, as a sentence; null when it can. Windows must list it, installed
    /// or in the OS image, and not as one Zeroframe keeps.
    /// </summary>
    public static string? Unpickable(IAppx appx, string package)
    {
        if (Kept(Id(package)) is { } kept)
            return kept;
        var installed = appx.GetInstalled(package);
        if (installed.Select(Lock).FirstOrDefault(reason => reason is not null) is { } locked)
            return Refusal(package, locked);
        return installed.Count == 0 && appx.GetProvisioned(package) is not { Count: > 0 } ? $"Windows doesn't list {package} on this PC." : null;
    }

    /// <summary>
    /// The package's name as Windows lists it, installed or in the OS image, whatever casing <paramref name="package"/> has;
    /// null when Windows lists none. The Apps screen names a package so, and a pick is saved so.
    /// </summary>
    public static string? ListedName(IAppx appx, string package) =>
        appx.GetInstalled(package).Select(p => p.Name).FirstOrDefault() ?? appx.GetProvisioned(package)?.Select(p => p.DisplayName).FirstOrDefault();
}
