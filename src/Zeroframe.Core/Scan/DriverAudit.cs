using System.Text.RegularExpressions;

namespace Zeroframe.Core.Scan;

/// <summary>Where a driver came from.</summary>
public enum DriverOrigin
{
    /// <summary>Ships with Windows (inbox INF, or Microsoft's own file).</summary>
    Windows,
    /// <summary>A third-party driver package (oemNN.inf), from Windows Update or a vendor installer.</summary>
    Package,
    /// <summary>A program created the service itself, with no driver package.</summary>
    App,
    /// <summary>Its driver package is gone but the service entry stayed.</summary>
    Leftover,
}

/// <param name="Why">For a leftover: what is missing.</param>
/// <param name="Known">A documented problem with this driver.</param>
public sealed record AuditedDriver(DriverInfo Driver, DriverOrigin Origin, string? Why, KnownDriver? Known);

/// <param name="Driver">The filter's driver; null when its service entry is missing.</param>
public sealed record AuditedFilter(DeviceFilter Filter, AuditedDriver? Driver);

/// <param name="Drivers">Drivers that didn't come with Windows, by name.</param>
/// <param name="InputFilters">Filters from outside Windows on mouse, keyboard, HID and USB devices.</param>
public sealed record DriverReport(IReadOnlyList<AuditedDriver> Drivers, IReadOnlyList<AuditedFilter> InputFilters);

/// <param name="Component">The installed component it belongs to; null when Windows lists none with its ID.</param>
public sealed record AuditedBinding(NetworkBinding Binding, NetworkComponent? Component);

/// <summary>Why Memory integrity may keep a driver from loading.</summary>
public enum BlockerKind
{
    /// <summary>A known security hole: Memory integrity turns on Windows' vulnerable driver blocklist, which is for drivers like it.</summary>
    KnownHole,
    /// <summary>A filter from outside Windows on a mouse, keyboard or USB device: only Windows Security can tell whether it's compatible.</summary>
    InputFilter,
}

/// <summary>A driver on this PC that Memory integrity may keep from loading, which stops the app or device that uses it.</summary>
/// <param name="File">The driver's file name, e.g. "WinRing0x64.sys".</param>
/// <param name="What">What it is, or for a filter the devices it sits on, e.g. "every keyboard".</param>
public sealed record MemoryIntegrityBlocker(string File, string What, BlockerKind Kind);

/// <param name="Adapter">The adapter carrying internet traffic; null when nothing routes there.</param>
/// <param name="Bindings">Its filters, protocols and clients from outside Windows, in the adapter's order.</param>
public sealed record NetworkReport(AdapterBindings? Adapter, IReadOnlyList<AuditedBinding> Bindings);

/// <summary>
/// Lists the kernel drivers and filters that didn't come with Windows. A driver's origin comes from its
/// service's Owners value (the INF packages that installed it), so no file needs a slow signature check
/// unless a program installed the service directly and the file doesn't name Microsoft.
/// </summary>
public static partial class DriverAudit
{
    public static DriverReport Run(IScanSources sources)
    {
        var drivers = sources.Drivers();
        var unplaced = drivers.Where(d => FileDecides(d) && d.FileExists && !MicrosoftInWindowsFolder(d)).Select(d => d.File).ToList();
        var signed = unplaced.Count > 0 ? sources.WindowsSigned(unplaced) : new HashSet<string>();
        var audited = drivers.Select(d => Classify(d, signed)).OfType<AuditedDriver>().ToList();
        var byName = audited.ToDictionary(a => a.Driver.Name, StringComparer.OrdinalIgnoreCase);
        var known = drivers.Select(d => d.Name).ToHashSet(StringComparer.OrdinalIgnoreCase);

        var filters = sources.InputFilters()
            .Where(f => byName.ContainsKey(f.Service) || !known.Contains(f.Service))
            .Select(f => new AuditedFilter(f, byName.GetValueOrDefault(f.Service)))
            .ToList();
        return new DriverReport(audited.OrderBy(a => a.Driver.Name, StringComparer.OrdinalIgnoreCase).ToList(), filters);
    }

    /// <summary>The tweak that turns Memory integrity on.</summary>
    public const string MemoryIntegrityTweak = "security.memory-integrity";

    /// <summary>
    /// Installed drivers Memory integrity may keep from loading. While it runs, Windows enforces its vulnerable driver
    /// blocklist and won't load a driver with a vulnerability; Windows Security names incompatible ones after the restart.
    /// Drivers with a known hole come first, then filters from outside Windows on input and USB devices.
    /// </summary>
    public static IReadOnlyList<MemoryIntegrityBlocker> MemoryIntegrityBlockers(IScanSources sources)
    {
        var report = Run(sources);
        // Installed is enough: a driver that isn't loaded now loads when its app or device starts.
        var holes = report.Drivers
            .Where(d => d.Known?.Problem == DriverProblem.Vulnerable && d.Driver.FileExists)
            .Select(d => new MemoryIntegrityBlocker(Path.GetFileName(d.Driver.File), d.Known!.What, BlockerKind.KnownHole));
        var filters = report.InputFilters
            .Where(f => f.Driver is { Driver.FileExists: true } && f.Driver.Known?.Problem != DriverProblem.Vulnerable)
            .GroupBy(f => f.Driver!.Driver.File, StringComparer.OrdinalIgnoreCase)
            .Select(g => new MemoryIntegrityBlocker(Path.GetFileName(g.Key),
                string.Join(", ", g.Select(f => f.Filter.Device).Distinct(StringComparer.OrdinalIgnoreCase)), BlockerKind.InputFilter));
        return [.. holes, .. filters];
    }

    /// <summary>
    /// What from outside Windows is bound to the adapter carrying internet traffic: those see the game's packets, unlike
    /// ones bound only to another adapter (a virtual machine's, say).
    /// </summary>
    public static NetworkReport Network(IScanSources sources)
    {
        if (sources.InternetAdapterBindings() is not { } adapter)
            return new NetworkReport(null, []);
        var components = sources.NetworkComponents()
            .GroupBy(c => c.Id, StringComparer.OrdinalIgnoreCase)
            .ToDictionary(g => g.Key, g => g.First(), StringComparer.OrdinalIgnoreCase);
        // A component with no INF is one of Windows' own (ms_l1vhlwf); one Windows doesn't list at all can't be placed.
        var bindings = adapter.Bindings
            .Select(b => new AuditedBinding(b, components.GetValueOrDefault(b.ComponentId)))
            .Where(b => b.Component is null || b.Component.Inf is { } inf && OemInf().IsMatch(inf))
            .ToList();
        return new NetworkReport(adapter, bindings);
    }

    /// <summary>Null for a driver that ships with Windows, or one whose origin can't be told (no package, no file).</summary>
    internal static AuditedDriver? Classify(DriverInfo d, IReadOnlySet<string> windowsSigned)
    {
        var thirdParty = d.Owners.Any(o => !IsInbox(o.Inf));
        if (!thirdParty && d.Owners.Any(o => o.Installed))
            return null;
        // Without a file, a missing Windows component and a removed app's driver look the same.
        if (FileDecides(d) && (d.FileExists ? MicrosoftInWindowsFolder(d) || windowsSigned.Contains(d.File) : !thirdParty))
            return null;

        var known = KnownDrivers.Find(d);
        if (d.Owners.Count == 0)
            return new AuditedDriver(d, DriverOrigin.App, null, known);
        // A driver still loaded isn't left behind, whatever happened to its package: deleting it would break a device.
        if (d.Owners.All(o => !o.Installed))
        {
            return d.Running
                ? new AuditedDriver(d, DriverOrigin.Package, "its driver package was removed, but it's still loaded", known)
                : new AuditedDriver(d, DriverOrigin.Leftover, "its driver package was removed", known);
        }
        if (!d.FileExists && !d.Running)
            return new AuditedDriver(d, DriverOrigin.Leftover, "its file is gone", known);
        return new AuditedDriver(d, DriverOrigin.Package, null, known);
    }

    /// <summary>
    /// The owners don't settle where the driver came from, so its file does: no installed package names it, or a
    /// third-party package was installed over a Windows driver (AMD's amdgpio2 lists oem17.inf and amdgpio2.inf).
    /// </summary>
    private static bool FileDecides(DriverInfo d)
    {
        var windowsInf = d.Owners.Any(o => IsInbox(o.Inf) && o.Installed);
        return d.Owners.Any(o => !IsInbox(o.Inf)) ? windowsInf : !windowsInf;
    }

    // Published third-party INFs are renamed oemNN.inf; the driver store keeps each package in x.inf_<arch>_<hash>.
    // Any other INF name is one Windows ships.
    private static bool IsInbox(string inf) => !OemInf().IsMatch(inf) && !DriverStoreFolder().IsMatch(inf);

    // A version resource can claim any company, so the claim is only trusted for files in the Windows folder,
    // where installing needs admin anyway. Checking every signature would cost about 150 ms for each of ~170 drivers.
    private static bool MicrosoftInWindowsFolder(DriverInfo d) =>
        d.Company?.StartsWith("Microsoft", StringComparison.OrdinalIgnoreCase) == true
        && d.File.StartsWith(WindowsFolder, StringComparison.OrdinalIgnoreCase);

    private static readonly string WindowsFolder = Environment.GetFolderPath(Environment.SpecialFolder.Windows).TrimEnd('\\') + "\\";

    [GeneratedRegex(@"^oem\d+\.inf$", RegexOptions.IgnoreCase)]
    private static partial Regex OemInf();

    [GeneratedRegex(@"\.inf_[a-z0-9]+_[0-9a-f]{16}$", RegexOptions.IgnoreCase)]
    private static partial Regex DriverStoreFolder();
}
