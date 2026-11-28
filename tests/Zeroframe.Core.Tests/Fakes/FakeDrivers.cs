using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>A package in the fake driver store, with what a device on it reports: its INF's directives.</summary>
/// <param name="HardwareId">The ID its INF matches, e.g. PCI\VEN_10EC&amp;DEV_8168.</param>
internal sealed record FakeDriverPackage(StorePackage Store, string HardwareId, string ClassName, Guid ClassGuid, string Provider,
    string Version, DateOnly Date);

/// <summary>
/// Devices and the driver store. pnputil's calls are logged as the arguments Windows' would get, from the same builders,
/// and change the store and the devices as pnputil documents: deleting a package moves its devices to the best package left
/// for them, the newest date and then the highest version, as Windows ranks drivers that match equally.
/// </summary>
internal sealed class FakeDeviceDrivers : IDeviceDrivers
{
    private int _exports;

    /// <summary>Present devices by instance ID.</summary>
    public Dictionary<string, DriverDevice> Devices { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Packages by published name: oemNN.inf, or an inbox name such as machine.inf.</summary>
    public Dictionary<string, FakeDriverPackage> Packages { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Explicit catalog locations by stable package ID; an absent or null entry has no applicable catalog.</summary>
    public Dictionary<string, string?> CatalogFiles { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Catalog lookup failures by package ID, independent of whether its declaration is present.</summary>
    public Dictionary<string, Exception> CatalogFileFailures { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Explicit signature results for store CAT paths; unregistered paths are missing, never implicitly trusted.</summary>
    public Dictionary<string, FileSigner?> CatalogSigners { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Offline signature-read failures for explicitly selected store CAT paths.</summary>
    public Dictionary<string, Exception> CatalogSignerFailures { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Catalog lookups, separate from pnputil's mutation calls.</summary>
    public List<StorePackage> CatalogFileCalls { get; } = [];

    /// <summary>Zeroframe's copies by the path of their INF.</summary>
    public Dictionary<string, FakeDriverPackage> Exports { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Every pnputil call's arguments, in order.</summary>
    public List<string[]> Calls { get; } = [];

    /// <summary>Deleting a package takes a restart to finish (pnputil's 3010).</summary>
    public bool DeleteNeedsRestart { get; set; }

    /// <summary>Deleting a package also drops this one from the store.</summary>
    public string? LoseOnDelete { get; set; }

    /// <summary>
    /// While set, Windows keeps devices on this package: a delete moves them here rather than to the best one, and
    /// /add-driver /install finds them on a better driver (259).
    /// </summary>
    public string? PickInsteadAfterDelete { get; set; }

    /// <summary>Adds a package to the store under <paramref name="publishedName"/>, or the next oemNN.inf when null.</summary>
    public FakeDriverPackage AddPackage(string? publishedName, string packageId, string originalInf, string hardwareId, string className,
        Guid classGuid, string provider, string version, DateOnly date)
    {
        publishedName ??= NextOem();
        var store = new StorePackage(publishedName, packageId, originalInf, StoreInf(packageId, originalInf));
        return Packages[publishedName] = new FakeDriverPackage(store, hardwareId, className, classGuid, provider, version, date);
    }

    internal static string StoreInf(string packageId, string originalInf) =>
        Path.Combine(@"C:\Windows\System32\DriverStore\FileRepository", packageId, originalInf);

    /// <summary>
    /// Adds a present device on a package. Its hardware ID is its instance ID without the instance; its compatible ID is the
    /// vendor and device part of that.
    /// </summary>
    public DriverDevice AddDevice(string instanceId, string publishedName, uint? problem = null)
    {
        var hardwareId = instanceId[..instanceId.LastIndexOf('\\')];
        var device = new DriverDevice(instanceId, [hardwareId], [string.Join('&', hardwareId.Split('&').Take(2))],
            null, null, null, null, null, null, problem);
        return Devices[instanceId] = On(device, Package(publishedName, "add the device"));
    }

    /// <summary>Moves a device onto a package, as installing it does.</summary>
    public void Install(string instanceId, string publishedName) =>
        Devices[instanceId] = On(Devices[instanceId], Package(publishedName, "install it"));

    public IReadOnlyList<DriverDevice> Find(string device) =>
        Devices.Values.Where(d => d.HardwareIds.Concat(d.CompatibleIds).Contains(device, StringComparer.OrdinalIgnoreCase)).ToList();

    public DriverDevice? Get(string instanceId) => Devices.GetValueOrDefault(instanceId);

    // A device here changes the moment pnputil or Windows Update returns, so waiting longer reads nothing new.
    public DriverDevice? WaitFor(string instanceId, Func<DriverDevice?, bool> settled, TimeSpan limit) => Get(instanceId);

    /// <summary>A day before the test began, until <see cref="Restart"/> or Windows Update's restart.</summary>
    public DateTimeOffset StartedAt { get; set; } = DateTimeOffset.UtcNow.AddDays(-1);

    public StorePackage? Package(string inf) => Packages.GetValueOrDefault(inf)?.Store;

    public string? CatalogFile(StorePackage package)
    {
        ArgumentNullException.ThrowIfNull(package);
        var actual = Package(package.PublishedName);
        if (actual is null
            || !actual.PublishedName.Equals(package.PublishedName, StringComparison.OrdinalIgnoreCase)
            || !actual.PackageId.Equals(package.PackageId, StringComparison.OrdinalIgnoreCase)
            || !actual.OriginalInf.Equals(package.OriginalInf, StringComparison.OrdinalIgnoreCase)
            || !actual.StoreInf.Equals(package.StoreInf, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The package no longer matches Windows' driver store.", nameof(package));
        CatalogFileCalls.Add(actual);
        if (CatalogFileFailures.TryGetValue(actual.PackageId, out var failure))
            throw failure;
        if (CatalogFiles.GetValueOrDefault(actual.PackageId) is not { } catalog)
            return null;
        var expected = WindowsDeviceDrivers.CatalogPath(actual.StoreInf, Path.GetFileName(catalog));
        return catalog.Equals(expected, StringComparison.OrdinalIgnoreCase)
            ? expected
            : throw new ArgumentException("The catalog must be beside its INF in the exact package directory.", nameof(package));
    }

    public IReadOnlyList<StorePackage> Store() =>
        StoreFails ? throw new IOException("Access to the path 'C:\\Windows\\INF' is denied.")
            : Packages.Values.Select(p => p.Store).Where(p => p.PublishedName.StartsWith("oem", StringComparison.OrdinalIgnoreCase)).ToList();

    /// <summary>Listing the driver store fails, as when Windows' INF folder can't be read.</summary>
    public bool StoreFails { get; set; }

    /// <summary>What each of Zeroframe's package folders holds now, by the folder directly under its folder for drivers.</summary>
    public Dictionary<string, PackageManifest> Manifests { get; } = new(StringComparer.OrdinalIgnoreCase);

    public ExportedDriver Export(string publishedName)
    {
        var package = Package(publishedName, "export it");
        var folder = Path.Combine(WindowsDeviceDrivers.ExportRoot, $"{++_exports}-{package.Store.PackageId}");
        Calls.Add(WindowsDeviceDrivers.ExportArguments(publishedName, folder));
        var inf = Path.Combine(folder, package.Store.OriginalInf);
        Exports[inf] = package;
        // The copy's one file: its INF, whose text here is the package's ID.
        var manifest = new PackageManifest([FileOf(package.Store.OriginalInf, package.Store.PackageId)]);
        Manifests[folder] = manifest;
        AfterExport?.Invoke();
        return new ExportedDriver(inf, manifest);
    }

    /// <summary>Runs once a copy is made, e.g. to fail what the install does next.</summary>
    public Action? AfterExport { get; set; }

    /// <summary>A file of a package folder whose text is <paramref name="text"/>, as the real adapter hashes it.</summary>
    internal static PackageFile FileOf(string path, string text) =>
        new(path, Encoding.UTF8.GetByteCount(text), Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(text))));

    /// <summary>Someone, or pnputil's first read, changed a package folder: its INF is no longer what Zeroframe hashed.</summary>
    public void Tamper(string inf)
    {
        var folder = WindowsDeviceDrivers.ExportFolder(inf);
        var name = Path.GetRelativePath(folder, inf);
        Manifests[folder] = new([.. Manifests[folder].Files.Select(f => f.Path.Equals(name, StringComparison.OrdinalIgnoreCase) ? FileOf(name, "swapped") : f)]);
    }

    public int Stage(string exportedInf, PackageManifest manifest)
    {
        Held(exportedInf, manifest);
        Calls.Add(WindowsDeviceDrivers.StageArguments(exportedInf));
        Restage(exportedInf);
        return 0;
    }

    public int StageAndInstall(string exportedInf, PackageManifest manifest)
    {
        Held(exportedInf, manifest);
        Calls.Add(WindowsDeviceDrivers.InstallArguments(exportedInf));
        WhileInstalling?.Invoke();
        var package = Restage(exportedInf);
        if (TimesOut)
        {
            _running.Add(package.Store.PublishedName);
            throw new TimeoutException("pnputil /add-driver is still running after 5 minutes; Zeroframe left it to finish. Try again once it has.");
        }
        var matching = Devices.Values.Where(d => Matches(d, package)).ToList();
        // Staged either way, as pnputil documents for /add-driver.
        if (PickInsteadAfterDelete is not null || HasBetterDriver || matching.Count == 0)
            return 259;
        if (InstallsAtRestart)
        {
            _atRestart.Add(package.Store.PublishedName);
            return 3010;
        }
        foreach (var device in matching)
            Install(device.InstanceId, package.Store.PublishedName);
        return 0;
    }

    /// <summary>/add-driver /install finds the devices on a better driver: it stages the package and returns 259.</summary>
    public bool HasBetterDriver { get; set; }

    /// <summary>Runs as /add-driver /install starts, e.g. Windows Update's own install moving a device first.</summary>
    public Action? WhileInstalling { get; set; }

    /// <summary>/add-driver /install stages the package and returns 3010; the devices move to it at <see cref="Restart"/>.</summary>
    public bool InstallsAtRestart { get; set; }

    private readonly List<string> _atRestart = [];

    /// <summary>
    /// /add-driver /install outlasts Zeroframe's wait for it: the package is staged, and the devices move to it at
    /// <see cref="FinishInstalls"/>.
    /// </summary>
    public bool TimesOut { get; set; }

    private readonly List<string> _running = [];

    /// <summary>Windows starts again: devices move to the packages pnputil staged for them.</summary>
    public void Restart()
    {
        MoveTo(_atRestart);
        StartedAt = DateTimeOffset.UtcNow;
    }

    /// <summary>The pnputil runs Zeroframe stopped waiting for finish, moving their devices.</summary>
    public void FinishInstalls() => MoveTo(_running);

    private void MoveTo(List<string> packages)
    {
        foreach (var published in packages.Where(Packages.ContainsKey))
        {
            foreach (var device in Devices.Values.Where(d => Matches(d, Packages[published])).ToList())
                Install(device.InstanceId, published);
        }
        packages.Clear();
    }

    /// <summary>pnputil /delete-driver fails for this package and leaves it in the store.</summary>
    public string? DeleteFails { get; set; }

    /// <summary>Observes the persisted install snapshot immediately before rollback attempts to remove its package.</summary>
    public Action<string>? BeforeDelete { get; set; }

    public int Delete(string publishedName)
    {
        Calls.Add(WindowsDeviceDrivers.DeleteArguments(publishedName));
        BeforeDelete?.Invoke(publishedName);
        if (publishedName.Equals(DeleteFails, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("pnputil /delete-driver failed (5).");
        if (!Packages.Remove(publishedName))
            throw new InvalidOperationException("pnputil /delete-driver failed (2).");
        if (LoseOnDelete is { } lost)
            Packages.Remove(lost);
        foreach (var device in Devices.Values.Where(d => publishedName.Equals(d.PublishedInf, StringComparison.OrdinalIgnoreCase)).ToList())
        {
            var next = PickInsteadAfterDelete is { } pick && Packages.TryGetValue(pick, out var picked)
                ? picked
                : Packages.Values.Where(p => Matches(device, p)).OrderByDescending(p => p.Date).ThenByDescending(p => Version.Parse(p.Version)).FirstOrDefault();
            Devices[device.InstanceId] = next is null
                ? device with { ClassName = null, ClassGuid = null, PublishedInf = null, Provider = null, Version = null, Date = null }
                : On(device, next);
        }
        return DeleteNeedsRestart ? 3010 : 0;
    }

    /// <summary>Deleting a copy fails, as when another program has its folder open, and leaves it.</summary>
    public bool RemoveExportFails { get; set; }

    public void RemoveExport(string exportedInf)
    {
        var folder = WindowsDeviceDrivers.ExportFolder(exportedInf);
        if (RemoveExportFails)
            throw new IOException($"The process cannot access the file '{folder}' because it is being used by another process.");
        foreach (var copy in Exports.Keys.Where(k => k.StartsWith(folder + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase)).ToList())
            Exports.Remove(copy);
        Manifests.Remove(folder);
    }

    /// <summary>
    /// Refuses as the real adapter does before pnputil starts, with its messages: the folder must hold exactly the manifest's
    /// files.
    /// </summary>
    private void Held(string inf, PackageManifest manifest)
    {
        var folder = WindowsDeviceDrivers.ExportFolder(inf);
        var held = new HeldFolder(folder);
        foreach (var file in Manifests.GetValueOrDefault(folder)?.Files ?? [])
            held.Add(file);
        held.Require(manifest);
    }

    public IEnumerable<string> Dump() =>
        Devices.Values.Select(d => $"driver|{d.InstanceId}|{(d.PublishedInf is { } inf ? Packages.GetValueOrDefault(inf)?.Store.PackageId : null)}|{d.Version}")
            .Concat(Packages.Values.Select(p => $"store|{p.Store.PackageId}"))
            .Concat(Exports.Keys.Select(e => $"export|{e}"));

    /// <summary>Puts a copy back in the store under the next oem number with its package ID; a package still there stays.</summary>
    private FakeDriverPackage Restage(string exportedInf)
    {
        var copy = Exports.GetValueOrDefault(exportedInf) ?? throw new FileNotFoundException("Zeroframe has no such copy of a driver.", exportedInf);
        if (Packages.Values.FirstOrDefault(p => p.Store.PackageId.Equals(copy.Store.PackageId, StringComparison.OrdinalIgnoreCase)) is { } present)
            return present;
        var name = NextOem();
        return Packages[name] = copy with { Store = copy.Store with { PublishedName = name } };
    }

    private FakeDriverPackage Package(string publishedName, string action) =>
        Packages.GetValueOrDefault(publishedName) ?? throw new InvalidOperationException($"Can't {action}: the store has no {publishedName}.");

    /// <summary>The package's INF matches one of the device's hardware or compatible IDs.</summary>
    internal static bool Matches(DriverDevice device, FakeDriverPackage package) =>
        device.HardwareIds.Concat(device.CompatibleIds).Contains(package.HardwareId, StringComparer.OrdinalIgnoreCase);

    private static DriverDevice On(DriverDevice device, FakeDriverPackage package) => device with
    {
        ClassName = package.ClassName,
        ClassGuid = package.ClassGuid,
        PublishedInf = package.Store.PublishedName,
        Provider = package.Provider,
        Version = package.Version,
        Date = package.Date,
    };

    private string NextOem() =>
        "oem" + (Packages.Keys
            .Where(k => k.StartsWith("oem", StringComparison.OrdinalIgnoreCase) && k.EndsWith(".inf", StringComparison.OrdinalIgnoreCase))
            .Select(k => int.TryParse(k[3..^4], NumberStyles.None, CultureInfo.InvariantCulture, out var n) ? n : 0)
            .DefaultIfEmpty(0)
            .Max() + 1).ToString(CultureInfo.InvariantCulture) + ".inf";
}

/// <summary>A cab the fake Update Catalog serves: what downloading it writes, its signatures, and what it expands to.</summary>
/// <param name="Files">Each file it expands to, by its path in the cab, with its text (empty for a binary); a folder ends in a separator.</param>
/// <param name="Signers">Who signed each expanded file that has a signature.</param>
/// <param name="Package">What pnputil adds to the store from its INF.</param>
internal sealed record FakeCab(long Bytes, string Sha256, FileSigner? Signer, Dictionary<string, string> Files, Dictionary<string, FileSigner?> Signers,
    FakeDriverPackage Package);

/// <summary>
/// Microsoft's Update Catalog and Zeroframe's folder for its packages. It serves each pinned package as the real cab is:
/// Microsoft's signature on the cab and its catalog, and an INF with the pinned version that lists the entry's device.
/// Expanding a cab makes its INF one pnputil can add, and every file and folder made stays listed until it is removed.
/// </summary>
internal sealed class FakeDriverCatalog : IDriverCatalog
{
    /// <summary>Microsoft's signature, as WinVerifyTrust reports it for the pinned cabs.</summary>
    public static readonly FileSigner Microsoft = new(DriverUpdates.Signer, DriverUpdates.MicrosoftRoot);

    private readonly FakeDeviceDrivers _drivers;
    private readonly Dictionary<string, FakeCab> _downloads = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, (FakeCab Cab, string Name)> _expanded = new(StringComparer.OrdinalIgnoreCase);
    private int _folders;

    public FakeDriverCatalog(FakeDeviceDrivers drivers)
    {
        _drivers = drivers;
        // The pinned INFs' DriverVer lines.
        Serve(DriverUpdates.Find(DriverUpdates.AmdPsp)!, new DateOnly(2026, 6, 4), "5.46.0.0");
        Serve(DriverUpdates.Find("realtek-lan")!, new DateOnly(2025, 10, 3), "10.079.50.1003");
    }

    /// <summary>The cabs by their links.</summary>
    public Dictionary<string, FakeCab> Cabs { get; } = new(StringComparer.Ordinal);

    /// <summary>Every call, in order, with the file or link it was for.</summary>
    public List<string> Calls { get; } = [];

    /// <summary>Full signer subjects, so two store packages with identically named catalogs remain distinguishable.</summary>
    public List<string> SignerFiles { get; } = [];

    /// <summary>The files and folders in Zeroframe's folder for drivers that this made.</summary>
    public SortedSet<string> Present { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Downloads can't reach the Catalog.</summary>
    public bool Offline { get; set; }

    /// <summary>The cab of the entry's last pin, as <see cref="Cabs"/> serves it.</summary>
    public FakeCab Cab(string driver) => Cabs[DriverUpdates.Find(driver)!.Catalog[^1].Url];

    /// <summary>Serves the entry's last pin: its size and hash, Microsoft's signatures, and an INF of this date and version.</summary>
    public FakeCab Serve(AllowedDriver driver, DateOnly date, string infVersion)
    {
        var pin = driver.Catalog[^1];
        var files = pin.Files.ToDictionary(f => f, f => f.Equals(pin.Inf, StringComparison.OrdinalIgnoreCase) ? Inf(driver, pin, date, infVersion) : "",
            StringComparer.OrdinalIgnoreCase);
        var signers = pin.Files.Where(f => f.EndsWith(".cat", StringComparison.OrdinalIgnoreCase))
            .ToDictionary(f => f, _ => (FileSigner?)Microsoft, StringComparer.OrdinalIgnoreCase);
        var package = new FakeDriverPackage(new StorePackage("", $"{pin.Inf}_amd64_catalog", pin.Inf, ""), driver.HardwareId, driver.ClassName,
            driver.ClassGuid, driver.Providers[0], pin.Version, date);
        return Cabs[pin.Url] = new FakeCab(pin.Bytes, pin.Sha256, Microsoft, files, signers, package);
    }

    public string NewFolder(string name)
    {
        Calls.Add("folder " + name);
        var folder = Path.Combine(WindowsDeviceDrivers.ExportRoot, $"{++_folders}-catalog-{name}");
        Present.Add(folder);
        return folder;
    }

    public DownloadedFile Download(string url, long maxBytes, string path)
    {
        Calls.Add("download " + url);
        // Refuses a link off the Catalog's host as the real one does, before any request.
        _ = WindowsDriverCatalog.CatalogUri(url);
        var file = WindowsDeviceDrivers.UnderExportRoot(path);
        if (Offline)
            throw new DriverCatalogUnavailableException("Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.");
        if (!Cabs.TryGetValue(url, out var cab))
            throw new DriverCatalogUnavailableException("Microsoft's Update Catalog answered 404 for the download. Try again later.");
        if (cab.Bytes > maxBytes)
            throw new InvalidOperationException($"The download is larger than the {maxBytes} bytes Zeroframe expects; it stopped reading, and nothing was installed.");
        Present.Add(file);
        _downloads[file] = cab;
        return new DownloadedFile(cab.Bytes, cab.Sha256);
    }

    public FileSigner? Signer(string path)
    {
        Calls.Add("signer " + Path.GetFileName(path));
        SignerFiles.Add(path);
        if (_downloads.TryGetValue(path, out var cab))
            return cab.Signer;
        if (_expanded.TryGetValue(path, out var file))
            return file.Cab.Signers.GetValueOrDefault(file.Name);
        if (_drivers.CatalogSignerFailures.TryGetValue(path, out var failure))
            throw failure;
        return _drivers.CatalogSigners.TryGetValue(path, out var signer)
            ? signer
            : throw new FileNotFoundException("Zeroframe has no such file.", path);
    }

    public ExpandedPackage Expand(string cab, string folder)
    {
        Calls.Add("expand " + Path.GetFileName(cab));
        var arguments = WindowsDriverCatalog.ExpandArguments(cab, folder);
        var served = _downloads.GetValueOrDefault(arguments[0]) ?? throw new FileNotFoundException("Zeroframe has no such cab.", cab);
        Present.Add(arguments[2]);
        foreach (var name in served.Files.Keys)
        {
            var full = Path.Combine(arguments[2], name);
            Present.Add(full.TrimEnd(Path.DirectorySeparatorChar));
            _expanded[full] = (served, name);
            if (name.Equals(served.Package.Store.OriginalInf, StringComparison.OrdinalIgnoreCase))
                _drivers.Exports[full] = served.Package;
        }
        if (ExpandFails)
            throw new InvalidOperationException("expand couldn't unpack the driver's cab (1); nothing was installed.");
        // The cab as served, and each file by its text, as the real adapter hashes them right after expanding.
        var package = Path.GetDirectoryName(arguments[0])!;
        var manifest = new PackageManifest([
            new PackageFile(Path.GetRelativePath(package, arguments[0]), served.Bytes, served.Sha256),
            .. served.Files.Where(f => !f.Key.EndsWith(Path.DirectorySeparatorChar))
                .Select(f => FakeDeviceDrivers.FileOf(Path.GetRelativePath(package, Path.Combine(arguments[2], f.Key)), f.Value)),
        ]);
        _drivers.Manifests[package] = manifest;
        return new ExpandedPackage([.. served.Files.Keys], manifest);
    }

    public string ReadText(string path)
    {
        Calls.Add("read " + Path.GetFileName(path));
        return _expanded.TryGetValue(WindowsDeviceDrivers.UnderExportRoot(path), out var file)
            ? file.Cab.Files[file.Name]
            : throw new FileNotFoundException("Zeroframe has no such file.", path);
    }

    /// <summary>expand writes the cab's files, then fails, as when it runs out of disk.</summary>
    public bool ExpandFails { get; set; }

    /// <summary>Refuses as the real adapter does: only a package's folder of <see cref="NewFolder"/>'s, with all it holds.</summary>
    public void Remove(string folder)
    {
        Calls.Add("remove");
        var full = WindowsDeviceDrivers.UnderExportRoot(folder);
        if (!Path.GetDirectoryName(full)!.Equals(WindowsDeviceDrivers.ExportRoot, StringComparison.OrdinalIgnoreCase)
            || !Path.GetFileName(full).Contains("-catalog-", StringComparison.Ordinal))
            throw new ArgumentException($"{folder} isn't a folder of Zeroframe's for an Update Catalog package.", nameof(folder));
        bool In(string path) => path.Equals(full, StringComparison.OrdinalIgnoreCase) || path.StartsWith(full + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
        Present.RemoveWhere(In);
        foreach (var file in _downloads.Keys.Concat(_expanded.Keys).Concat(_drivers.Exports.Keys).Where(In).ToList())
        {
            _downloads.Remove(file);
            _expanded.Remove(file);
            _drivers.Exports.Remove(file);
        }
        _drivers.Manifests.Remove(full);
    }

    public IEnumerable<string> Dump() => Present.Select(p => $"catalog|{p}");

    /// <summary>An INF shaped like the pinned one: its version in [Version], its device in a decorated models section.</summary>
    private static string Inf(AllowedDriver driver, CatalogPackage pin, DateOnly date, string version) => $"""
        ; Written for Zeroframe's tests.
        [Version]
        Signature   = "$WINDOWS NT$"
        Class       = {driver.ClassName}
        ClassGuid   = {driver.ClassGuid:B}
        Provider    = %Provider%
        CatalogFile = {pin.Files.First(f => f.EndsWith(".cat", StringComparison.OrdinalIgnoreCase))}
        DriverVer   = {date.ToString("MM/dd/yyyy", CultureInfo.InvariantCulture)},{version}

        [Manufacturer]
        %Provider% = Models, NTamd64.10.0

        [Models.NTamd64.10.0]
        %Device.Desc% = Device_Install, {driver.HardwareId}

        [Strings]
        Provider    = "{driver.Providers[0]}"
        Device.Desc = "{driver.Name}"
        """;
}

/// <summary>An update Windows Update offers, and the package installing it puts in the store: tests can make them differ.</summary>
internal sealed record FakeDriverOffer(DriverOffer Offer, FakeDriverPackage Package);

/// <summary>
/// Windows Update for drivers. Installing an offer adds its package to the driver store under the next oem number and moves
/// the devices it matches onto it. A call that hangs never returns, as the agent's would, so every later call reports it busy.
/// </summary>
internal sealed class FakeWindowsUpdate(FakeDeviceDrivers drivers) : IWindowsUpdate
{
    private const int NoConnection = unchecked((int)0x8024001F);     // WU_E_NO_CONNECTION
    private const int InstallerFailure = unchecked((int)0x8024200B); // WU_E_UH_INSTALLERFAILURE
    private bool _hung;
    // Packages installs put in the store whose devices haven't moved to them yet.
    private readonly List<string> _staged = [];

    /// <summary>What a search finds.</summary>
    public List<FakeDriverOffer> Offers { get; } = [];

    public bool RunsAsSystem { get; set; }
    /// <summary>Searches and downloads can't reach Windows Update.</summary>
    public bool Offline { get; set; }
    /// <summary>Windows Update is installing something else.</summary>
    public bool Busy { get; set; }
    /// <summary>An earlier update waits for a restart.</summary>
    public bool RestartPending { get; set; }
    /// <summary>The search never returns.</summary>
    public bool HangSearch { get; set; }
    /// <summary>The download never returns.</summary>
    public bool HangDownload { get; set; }
    /// <summary>The installer fails without changing anything (OperationResultCode 4), with <see cref="InstallError"/>.</summary>
    public bool FailInstall { get; set; }
    /// <summary>The failed install's error code: WU_E_UH_INSTALLERFAILURE unless a test sets another.</summary>
    public int InstallError { get; set; } = InstallerFailure;
    /// <summary>Something else holds the agent when the install starts, so it refuses before installing anything.</summary>
    public bool BusyAtInstall { get; set; }
    /// <summary>The install reports that it needs a restart.</summary>
    public bool RebootRequired { get; set; }
    /// <summary>The install stages its package and reports a restart; the devices move to it at <see cref="Restart"/>.</summary>
    public bool SwitchesAtRestart { get; set; }
    /// <summary>Runs after an install moved the devices, e.g. to reset an adapter keyword as a new driver would.</summary>
    public Action<DriverOffer>? OnInstall { get; set; }

    public int Searches { get; private set; }
    public int Downloads { get; private set; }
    public int Installs { get; private set; }

    /// <summary>Offers a package. Windows Update reports the package's own directives unless <paramref name="change"/> says otherwise.</summary>
    public DriverOffer AddOffer(string packageId, string originalInf, string hardwareId, string className, Guid classGuid, string provider,
        string version, DateOnly date, Func<DriverOffer, DriverOffer>? change = null)
    {
        var package = new FakeDriverPackage(new StorePackage("", packageId, originalInf, ""), hardwareId, className, classGuid, provider, version, date);
        // This synthetic offer explicitly declares a native CAT. Lookup itself never guesses a filename or signer.
        var catalog = WindowsDeviceDrivers.CatalogPath(FakeDeviceDrivers.StoreInf(packageId, originalInf), "wu-native.cat");
        drivers.CatalogFiles.TryAdd(packageId, catalog);
        drivers.CatalogSigners.TryAdd(catalog, FakeDriverCatalog.Microsoft);
        var id = new Guid(Offers.Count + 1, 0, 0, new byte[8]).ToString();
        var offer = new DriverOffer(id, 1, $"{provider} - {className} - {version}", hardwareId, className, provider, date,
            BrowseOnly: false, EulaAccepted: true, NeedsInput: false, Bundled: false, Downloaded: false, MaxDownloadBytes: null);
        offer = change?.Invoke(offer) ?? offer;
        Offers.Add(new FakeDriverOffer(offer, package));
        return offer;
    }

    public string? CantInstallNow()
    {
        Ready();
        return RestartPending ? WindowsUpdateAgent.RestartFirst : Busy ? WindowsUpdateAgent.InstallingElse : null;
    }

    public IReadOnlyList<DriverOffer> SearchDrivers()
    {
        Searches++;
        Reachable(HangSearch, 5);
        return Offers.Select(o => o.Offer).ToList();
    }

    public void Download(string updateId, int revision)
    {
        Downloads++;
        Reachable(HangDownload, 10);
        var index = Offers.FindIndex(o => Is(o.Offer, updateId, revision));
        if (index < 0)
            throw new WindowsUpdateUnavailableException(WindowsUpdateAgent.NoLongerOffered);
        Offers[index] = Offers[index] with { Offer = Offers[index].Offer with { Downloaded = true } };
    }

    public DriverInstallResult Install(string updateId, int revision)
    {
        Installs++;
        Ready();
        if (BusyAtInstall)
            throw new WindowsUpdateUnavailableException(WindowsUpdateAgent.StillBusy);
        var offer = Offers.FirstOrDefault(o => Is(o.Offer, updateId, revision))
            ?? throw new WindowsUpdateUnavailableException(WindowsUpdateAgent.NoLongerOffered);
        if (!offer.Offer.EulaAccepted)
            throw new WindowsUpdateUnavailableException(WindowsUpdateAgent.AsksForLicence);
        if (FailInstall)
            return new DriverInstallResult(false, 4, InstallError, false);
        var p = offer.Package;
        var added = drivers.AddPackage(null, p.Store.PackageId, p.Store.OriginalInf, p.HardwareId, p.ClassName, p.ClassGuid, p.Provider, p.Version, p.Date);
        _staged.Add(added.Store.PublishedName);
        if (!SwitchesAtRestart)
            MoveStaged();
        // Installed, so Windows Update no longer offers it.
        Offers.Remove(offer);
        OnInstall?.Invoke(offer.Offer);
        return new DriverInstallResult(true, 2, 0, RebootRequired || SwitchesAtRestart);
    }

    /// <summary>Windows starts again: devices move to the packages installs staged for them.</summary>
    public void Restart()
    {
        MoveStaged();
        drivers.StartedAt = DateTimeOffset.UtcNow;
    }

    private void MoveStaged()
    {
        foreach (var published in _staged.Where(drivers.Packages.ContainsKey))
        {
            var package = drivers.Packages[published];
            foreach (var device in drivers.Devices.Values.Where(d => FakeDeviceDrivers.Matches(d, package)).ToList())
                drivers.Install(device.InstanceId, published);
        }
        _staged.Clear();
    }

    private static bool Is(DriverOffer offer, string updateId, int revision) =>
        offer.UpdateId.Equals(updateId, StringComparison.OrdinalIgnoreCase) && offer.Revision == revision;

    /// <summary>Refuses as the agent does: from SYSTEM, and while an earlier call hangs.</summary>
    private void Ready()
    {
        if (RunsAsSystem)
            throw new InvalidOperationException(WindowsUpdateAgent.FromService);
        if (_hung)
            throw new WindowsUpdateUnavailableException(WindowsUpdateAgent.StillBusy);
    }

    private void Reachable(bool hangs, int minutes)
    {
        Ready();
        if (Offline)
            throw WindowsUpdateErrors.Describe(NoConnection);
        if (!hangs)
            return;
        _hung = true;
        throw new WindowsUpdateUnavailableException(string.Format(CultureInfo.InvariantCulture, WindowsUpdateAgent.DidntAnswer, minutes));
    }
}
