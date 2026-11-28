using System.Text.RegularExpressions;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Catalog;

/// <summary>What undo does with a driver Zeroframe installed.</summary>
public enum DriverUndo
{
    /// <summary>It stays: a security fix, whose old driver has the flaw. Undo says so.</summary>
    Keep,
    /// <summary>It comes off (pnputil /delete-driver /uninstall) and the device goes back to the package it had.</summary>
    RollBack,
}

public enum DriverRestart
{
    /// <summary>The device switches to the new driver only after a restart of Windows.</summary>
    Required,
    /// <summary>Only when Windows Update or pnputil reports that a restart is needed.</summary>
    IfWindowsAsks,
}

/// <summary>
/// A driver package in Microsoft's Update Catalog, pinned to its exact bytes: what Zeroframe installs with pnputil when
/// Windows Update offers the device nothing and neither an organization nor Windows Update for Business policies manage
/// the PC.
/// </summary>
/// <param name="Url">https on <see cref="DriverUpdates.CatalogHost"/>, the Catalog's download link for the update.</param>
/// <param name="Bytes">The cab's exact size.</param>
/// <param name="Sha256">The cab's SHA-256 in upper-case hex.</param>
/// <param name="Inf">The INF in the cab that pnputil installs, one of the entry's INF names.</param>
/// <param name="Version">The INF's DriverVer version, as <see cref="System.Version"/> reads it (10.079.50.1003 is 10.79.50.1003).</param>
/// <param name="Files">Every file in the cab, by name: it expands to exactly these, with no folders.</param>
public sealed record CatalogPackage(string Url, long Bytes, string Sha256, string Inf, string Version, IReadOnlyList<string> Files);

/// <summary>A published security flaw a driver fixes.</summary>
/// <param name="Cve">Its CVE id, e.g. CVE-2021-26333.</param>
/// <param name="Bulletin">An https link to the vendor's security bulletin naming the flaw and the fixed version, which the tweak's sources link too.</param>
public sealed record SecurityFix(string Cve, string Bulletin);

/// <summary>A driver Zeroframe may install from Windows Update, or Microsoft's Update Catalog where it pins one, for one device.</summary>
/// <param name="Name">For display, e.g. "AMD PSP driver".</param>
/// <param name="HardwareId">PCI\VEN_xxxx&amp;DEV_xxxx; a device matches when it lists this ID among its hardware or compatible IDs.</param>
/// <param name="ClassName">The setup class the device's driver must have, as its INF names it.</param>
/// <param name="Providers">The INF's Provider directive (DEVPKEY_Device_DriverProvider, IWindowsDriverUpdate.DriverProvider), compared after <see cref="DriverUpdates.Normalize"/>.</param>
/// <param name="InfNames">The INF names a package Zeroframe installs may have in the store.</param>
/// <param name="MinVersion">The driver counts as in place from this version on.</param>
/// <param name="FloorNote">Why an older driver needs replacing; null when it is only older.</param>
/// <param name="Expected">
/// The version the entry's check found to install, and where: the Update Catalog pin where Windows Update offered that PC
/// nothing. Shown, never compared.
/// </param>
/// <param name="Download">Its size in the Microsoft Update Catalog, for display.</param>
/// <param name="KeepReason">With <see cref="DriverUndo.Keep"/> only: why it stays, finishing "stays installed: ...".</param>
/// <param name="Recheck">Tweak ids a change of this driver may reset, e.g. adapter properties the new INF sets again.</param>
public sealed record AllowedDriver(string Id, string Name, string Publisher, string HardwareId, string ClassName, Guid ClassGuid,
    IReadOnlyList<string> Providers, IReadOnlyList<string> InfNames, string MinVersion, string? FloorNote, string Expected,
    string Download, DriverUndo Undo, string? KeepReason, DriverRestart Restart, IReadOnlyList<string> Recheck)
{
    /// <summary>
    /// The Update Catalog packages Zeroframe installs when Windows Update offers the device nothing newer on a PC nothing
    /// manages, oldest first: it installs the last. Released pins are never removed or edited, as undo checks a journal
    /// entry's package against them; a later version gets a new pin. Empty: Windows Update only.
    /// </summary>
    public IReadOnlyList<CatalogPackage> Catalog { get; init; } = [];

    /// <summary>
    /// The published flaw the driver fixes, which is the only reason setup installs a driver. Null on an entry a released
    /// version installed for another reason, kept only so undo finds it: no tweak may install it (<see cref="DriverUpdates.InstallProblem"/>).
    /// </summary>
    public SecurityFix? Fixes { get; init; }
}

/// <summary>
/// The drivers Zeroframe installs, each a fix of a published security flaw (<see cref="AllowedDriver.Fixes"/>) for one
/// device, from Windows Update or the exact Update Catalog package it pins: a security device or a network adapter on PCI,
/// never storage, firmware, the TPM or the BIOS. Released entries are never removed, even one no tweak may install any more:
/// undo looks journal entries up here.
/// </summary>
public static partial class DriverUpdates
{
    public const string AmdPsp = "amd-psp";

    /// <summary>The only host Zeroframe downloads a driver from: where the Update Catalog's download links point.</summary>
    public const string CatalogHost = "catalog.s.download.windowsupdate.com";

    /// <summary>The SecurityDevices setup class, which the TPM shares with the PSP: entries name PCI devices only.</summary>
    public static readonly Guid SecurityDevices = new("d94ee5d8-d189-4994-83d2-f68d7d41b0e6");

    public static readonly Guid Net = new("4d36e972-e325-11ce-bfc1-08002be10318");

    /// <summary>
    /// The exact publisher required for pinned cabs/CATs and newly verified Windows Update packages' applicable CATs.
    /// </summary>
    public const string Signer = "Microsoft Windows Hardware Compatibility Publisher";

    /// <summary>
    /// The thumbprint of Microsoft Root Certificate Authority 2010, which <see cref="Signer"/>'s certificates chain to through
    /// Microsoft Windows Third Party Component CA 2012. Both install sources require this exact root, compared
    /// case-insensitively, through offline WinVerifyTrust.
    /// </summary>
    public const string MicrosoftRoot = "3B1EFD3A66EA28B16697394703A72CA340A05BD5";

    // Package sizes and hashes refer to the exact pinned Microsoft Update Catalog downloads.
    public static IReadOnlyList<AllowedDriver> All { get; } =
    [
        new(AmdPsp, "AMD PSP driver", "AMD", @"PCI\VEN_1022&DEV_1486", "SecurityDevices", SecurityDevices,
            ["Advanced Micro Devices Inc."], ["amdpsp.inf"], "5.17.0.0", "Versions before 5.17.0.0 have CVE-2021-26333.",
            "5.46.0.0 (Update Catalog, checked 2026-10-29)", "about 338 KB", DriverUndo.Keep, "it fixes CVE-2021-26333",
            DriverRestart.Required, [])
        {
            Fixes = new("CVE-2021-26333", "https://www.amd.com/en/resources/product-security/bulletin/amd-sb-1009.html"),
            Catalog =
            [
                new($"https://{CatalogHost}/d/msdownload/update/driver/drvs/2026/08/1d96362b-41fb-4e1e-b903-1858d88fd26e_37966601d1760f34d3429e5aab117a396bf99c6b.cab",
                    346961, "5AC17715A3298CB41976C3D05FB6D543EA63FA99C5E08844E664998C8EED822D", "amdpsp.inf", "5.46.0.0",
                    ["amdpsp.cat", "amdpsp.inf", "amdpsp.sys", "amdtee_api32.dll", "amdtee_api64.dll"]),
            ],
        },
        // Shipped in 3290a9d for its fixes, but it names no published flaw: no tweak may install it (InstallProblem). It stays,
        // with its pin, so undo takes back the driver an earlier version installed.
        new("realtek-lan", "Realtek Ethernet driver", "Realtek", @"PCI\VEN_10EC&DEV_8168", "Net", Net,
            ["Realtek"], ["rt640x64.inf"], "10.79.50.1003", null,
            "10.79.50.1003 (Update Catalog, checked 2026-10-29)", "about 584 KB", DriverUndo.RollBack, null,
            DriverRestart.IfWindowsAsks,
            ["network.realtek-green-ethernet-off", "network.eee-off", "network.interrupt-moderation-off", "power.device-power-saving"])
        {
            Catalog =
            [
                new($"https://{CatalogHost}/d/msdownload/update/driver/drvs/2026/01/16270d4d-ca9d-4fb6-a0f4-e4354f3f98bb_63e362b5d90631a42779ff2986cd9e92eb2dc96f.cab",
                    598115, "E6CB34F14FF3365036F2AD2E1D26BB03A986A00D41C868D3A78853230E7DBD6F", "rt640x64.inf", "10.79.50.1003",
                    ["rt640x64.cat", "rt640x64.inf", "rt640x64.sys"]),
            ],
        },
    ];

    public static AllowedDriver? Find(string id) => All.FirstOrDefault(d => d.Id.Equals(id, StringComparison.Ordinal));

    /// <summary>Lower-case letters and digits only: "Advanced Micro Devices, Inc." and "Advanced Micro Devices Inc." are one provider.</summary>
    public static string Normalize(string provider) => new([.. provider.Where(char.IsAsciiLetterOrDigit).Select(char.ToLowerInvariant)]);

    /// <summary>The provider is one the entry lists.</summary>
    public static bool Lists(AllowedDriver driver, string? provider) =>
        provider is not null && driver.Providers.Any(p => Normalize(p) == Normalize(provider));

    /// <summary>A hardware ID of the entry's device: the device ID itself, or it followed by "&amp;SUBSYS..." or "&amp;REV...".</summary>
    public static bool Covers(AllowedDriver driver, string hardwareId) =>
        hardwareId.Equals(driver.HardwareId, StringComparison.OrdinalIgnoreCase)
        || hardwareId.StartsWith(driver.HardwareId + "&", StringComparison.OrdinalIgnoreCase);

    /// <summary>Why Zeroframe won't make the operation, or null when it may.</summary>
    public static string? Problem(DriverUpdateOp op) =>
        Find(op.Driver) is not { } driver ? $"Driver update {op.Driver} isn't on Zeroframe's list."
        : DeviceProblem(driver) is { } device ? device
        : op.RequiresClosed.FirstOrDefault(name => !IsProcessName(name)) is { } bad
            ? $"\"{bad}\" isn't a process name: no path, wildcard or .exe."
        : CatalogProblem(driver);

    /// <summary>Why the entry's device isn't one Zeroframe updates, or null when it is: a bare PCI device ID of the SecurityDevices or Net class.</summary>
    public static string? DeviceProblem(AllowedDriver driver) =>
        !PciDevice().IsMatch(driver.HardwareId) || (driver.ClassGuid != SecurityDevices && driver.ClassGuid != Net)
            ? "Zeroframe updates only the security and network drivers it lists, never storage, firmware, the TPM or the BIOS."
            : null;

    /// <summary>
    /// Why no tweak may install the entry's driver, or null when one may: Zeroframe installs only a driver whose entry names
    /// the published security flaw it fixes, by its CVE id and an https link to the vendor's bulletin.
    /// </summary>
    public static string? InstallProblem(AllowedDriver driver) =>
        driver.Fixes is { } fix && CveId().IsMatch(fix.Cve) && IsHttpsLink(fix.Bulletin) ? null
        : $"Zeroframe installs only drivers that fix a published security flaw: driver {driver.Id}'s entry names no CVE and security bulletin.";

    /// <summary>Why the entry's Update Catalog pins can't be installed from, or null when they can.</summary>
    public static string? CatalogProblem(AllowedDriver driver)
    {
        Version? last = null;
        foreach (var pin in driver.Catalog)
        {
            var version = Version.TryParse(pin.Version, out var parsed) ? parsed : null;
            var problem = !IsCatalogUrl(pin.Url) ? $"{pin.Url} isn't an https link on {CatalogHost}"
                : pin.Bytes <= 0 ? "it has no size"
                : !Sha256().IsMatch(pin.Sha256) ? "its SHA-256 isn't 64 upper-case hex digits"
                : pin.Files.Count == 0 || pin.Files.Any(f => !IsFileName(f)) ? "it lists a file that isn't a plain file name"
                : pin.Files.Distinct(StringComparer.OrdinalIgnoreCase).Count() != pin.Files.Count ? "it lists a file twice"
                : !pin.Files.Any(f => f.EndsWith(".cat", StringComparison.OrdinalIgnoreCase)) ? "it has no catalog (.cat) file"
                : !driver.InfNames.Contains(pin.Inf, StringComparer.OrdinalIgnoreCase) || !pin.Files.Contains(pin.Inf, StringComparer.OrdinalIgnoreCase)
                    ? $"{pin.Inf} isn't one of the entry's INF names in the cab"
                : version is null || version < Version.Parse(driver.MinVersion)
                    ? $"its version {pin.Version} isn't {driver.MinVersion} or newer"
                : last is not null && version <= last ? "it isn't newer than the pin before it"
                : null;
            if (problem is not null)
                return $"Driver {driver.Id}'s Update Catalog package can't be installed: {problem}.";
            last = version;
        }
        return null;
    }

    /// <summary>
    /// An https link to <see cref="CatalogHost"/> on its default port, with no user name, query or fragment: the only kind
    /// Zeroframe downloads a driver from.
    /// </summary>
    public static bool IsCatalogUrl(string url) =>
        Uri.TryCreate(url, UriKind.Absolute, out var uri)
        && uri.Scheme == Uri.UriSchemeHttps
        && uri.Host.Equals(CatalogHost, StringComparison.OrdinalIgnoreCase)
        && uri.IsDefaultPort
        && uri.UserInfo.Length == 0
        && uri.Query.Length == 0
        && uri.Fragment.Length == 0
        && uri.AbsolutePath.EndsWith(".cab", StringComparison.OrdinalIgnoreCase);

    /// <summary>An absolute https link.</summary>
    private static bool IsHttpsLink(string url) => Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps;

    /// <summary>A file name alone: no folder, wildcard or stream.</summary>
    private static bool IsFileName(string name) =>
        name.Length > 0 && Path.GetFileName(name) == name && name.IndexOfAny(['*', '?', ':', '/', '\\']) < 0 && name.Trim('.').Length > 0;

    /// <summary>A process name as <c>IProcesses.IsRunning</c> takes it.</summary>
    private static bool IsProcessName(string name) =>
        name.Trim().Length > 0 && name.IndexOfAny(['\\', '/', ':', '*', '?']) < 0 && !name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase);

    // \z, not $: $ also matches before a final newline.
    [GeneratedRegex(@"^PCI\\VEN_[0-9A-F]{4}&DEV_[0-9A-F]{4}\z")]
    private static partial Regex PciDevice();

    [GeneratedRegex(@"^[0-9A-F]{64}\z")]
    private static partial Regex Sha256();

    [GeneratedRegex(@"^CVE-[0-9]{4}-[0-9]{4,}\z")]
    private static partial Regex CveId();
}
