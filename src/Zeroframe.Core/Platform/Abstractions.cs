using System.Collections.Immutable;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Platform;

// Adapters between the engine and Windows. Real implementations live in Platform/Windows;
// the test project supplies in-memory fakes. Adapters report state and perform single
// mutations; snapshot and undo logic belongs to the operation handlers.

public interface IRegistry
{
    bool KeyExists(RegHive hive, string path);
    /// <summary>The names of the key's direct subkeys; empty when the key doesn't exist.</summary>
    IReadOnlyList<string> SubKeyNames(RegHive hive, string path);
    RegValue? Get(RegHive hive, string path, string name);
    void Set(RegHive hive, string path, string name, RegValue value);
    void Delete(RegHive hive, string path, string name);
    void CreateKey(RegHive hive, string path);
    /// <summary>Deletes the key when it has no values and no subkeys. Returns true when deleted.</summary>
    bool DeleteKeyIfEmpty(RegHive hive, string path);
    /// <summary>
    /// Keeps a hive Zeroframe loads itself (<see cref="RegHive.DefaultUser"/>) loaded from its first use until the returned
    /// object is disposed, so a run of changes loads it once. Loads nothing by itself; nothing to hold for the other hives.
    /// </summary>
    IDisposable Hold(RegHive hive);
}

public sealed record ServiceState(ServiceStart? Start, bool Running);

/// <summary>Registry paths and value names where Windows stores service configuration.</summary>
internal static class ServiceRegistry
{
    /// <summary>The value holding a service's start type, under <see cref="Key"/>; 2 is automatic.</summary>
    internal const string StartValue = "Start";

    /// <summary>1 makes an automatic start delayed; ChangeServiceConfig2 writes it for an automatic start type.</summary>
    internal const string DelayedValue = "DelayedAutostart";

    /// <summary>Where Windows keeps a service's configuration.</summary>
    internal static string Key(string name) => $@"SYSTEM\CurrentControlSet\Services\{name}";
}

/// <summary>Pure path rules for Zeroframe's admin-only driver export and Update Catalog folder.</summary>
internal static class DriverExportPaths
{
    /// <summary>Where Zeroframe keeps exported driver copies and Update Catalog downloads.</summary>
    internal static string ExportRoot { get; } =
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "Zeroframe", "drivers");

    /// <summary>The folder directly under <see cref="ExportRoot"/> that holds an exported driver copy.</summary>
    internal static string ExportFolder(string exportedInf) =>
        Path.Combine(ExportRoot, Path.GetRelativePath(ExportRoot, ExportedInf(exportedInf)).Split(Path.DirectorySeparatorChar)[0]);

    /// <summary>An INF in a folder under <see cref="ExportRoot"/>, the only kind Zeroframe adds to the store.</summary>
    internal static string ExportedInf(string path)
    {
        var full = UnderExportRoot(path);
        return full.EndsWith(".inf", StringComparison.OrdinalIgnoreCase) && Path.GetDirectoryName(full)!.Length > ExportRoot.Length
            ? full
            : throw new ArgumentException($"{path} isn't one of Zeroframe's copies of a driver.", nameof(path));
    }

    /// <summary>A full path under <see cref="ExportRoot"/>, without wildcards or alternate data streams.</summary>
    internal static string UnderExportRoot(string path)
    {
        var full = Path.IsPathFullyQualified(path) ? Path.GetFullPath(path) : "";
        return full.StartsWith(ExportRoot + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase)
            && full.IndexOfAny(['*', '?']) < 0 && full.IndexOf(':', 2) < 0
            ? full
            : throw new ArgumentException($"{path} isn't in Zeroframe's folder for copies of drivers.", nameof(path));
    }
}

public interface IServices
{
    /// <summary>Null when the service is not installed. <see cref="ServiceState.Start"/> is null for boot/system drivers.</summary>
    ServiceState? Get(string name);
    void SetStart(string name, ServiceStart start);
    /// <summary>Stops the service and every service that depends on it.</summary>
    void Stop(string name);
    void Start(string name);
    /// <summary>Running services that depend on this one, which <see cref="Stop"/> also stops.</summary>
    IReadOnlyList<string> RunningDependents(string name);
}

public interface IScheduledTasks
{
    /// <summary>Null when the task does not exist.</summary>
    bool? GetEnabled(string path);
    void SetEnabled(string path, bool enabled);
}

/// <param name="DisplayName">What Windows calls the app, in the user's language; null when it doesn't say. Undo snapshots keep
/// it, so History can name an app that is gone.</param>
/// <param name="Framework">A framework package, which other packages run on.</param>
/// <param name="SystemSigned">Signed with the certificate that signs Windows itself (PackageSignatureKind.System).</param>
public sealed record AppxPackage(string Name, string FullName, string FamilyName, string? InstallLocation, bool NonRemovable,
    string? DisplayName = null, bool Framework = false, bool SystemSigned = false);

public sealed record ProvisionedAppx(string DisplayName, string PackageName);

public interface IAppx
{
    /// <summary>Packages installed for any user (all users when elevated, otherwise the current user).</summary>
    IReadOnlyList<AppxPackage> GetInstalled(string name);
    /// <summary>Provisioned copies in the OS image; null when that can't be read without elevation.</summary>
    IReadOnlyList<ProvisionedAppx>? GetProvisioned(string name);
    /// <summary>Every main and framework package <see cref="GetInstalled"/> can see.</summary>
    IReadOnlyList<AppxPackage> ListInstalled();
    /// <summary>Every provisioned copy in the OS image; null when that can't be read without elevation.</summary>
    IReadOnlyList<ProvisionedAppx>? ListProvisioned();
    void Remove(AppxPackage package);
    void RemoveProvisioned(ProvisionedAppx package);
    /// <summary>Re-registers a removed package from its install folder. Returns false when the folder is gone.</summary>
    bool Register(string installLocation);
}

/// <summary>
/// The OneDrive setup program Windows ships: OneDriveSetup.exe in System32, or in SysWOW64 on 64-bit Windows 10. Only
/// administrators can change it, unlike the copy a per-user OneDrive keeps in the user's own folder.
/// </summary>
public interface IOneDriveSetup
{
    /// <summary>Windows' copy, or null when Windows has none.</summary>
    string? Find();
    /// <summary>Runs Windows' copy with /uninstall, which uninstalls the signed-in user's OneDrive, and waits for it to finish.</summary>
    void Uninstall();
    /// <summary>Has Windows' copy run with /thfirstsetup at the user's next sign-in (HKCU RunOnce), which sets OneDrive up for them.</summary>
    void InstallAtNextSignIn();
}

public enum FeatureState { Enabled, Disabled, Absent, Unknown }

public interface IOptionalFeatures
{
    FeatureState Get(string name);
    void Set(string name, bool enabled);
}

public interface IPower
{
    bool SchemeExists(Guid scheme);
    /// <param name="description">The copy's description; null keeps the one it copied.</param>
    void DuplicateScheme(Guid source, Guid destination, string name, string? description);
    /// <summary>The scheme's own description; null when the scheme does not exist.</summary>
    string? ReadDescription(Guid scheme);
    void DeleteScheme(Guid scheme);
    Guid GetActive();
    void SetActive(Guid scheme);
    /// <summary>Null when the scheme does not exist.</summary>
    /// <exception cref="PowerSettingMissingException">The scheme exists but this PC doesn't have the setting.</exception>
    uint? Read(Guid scheme, Guid subgroup, Guid setting, bool ac);
    void Write(Guid scheme, Guid subgroup, Guid setting, bool ac, uint value);
    /// <summary>The hibernation file exists; without it Windows can't hibernate, use hybrid sleep or Fast startup. Works without admin.</summary>
    bool HibernationEnabled();
    /// <summary>Turns hibernation on, which creates the hibernation file, or off, which deletes it. Needs admin.</summary>
    void SetHibernation(bool enabled);
}

/// <summary>
/// A power plan that exists doesn't have this setting: Windows lists only the settings the PC's drivers and edition
/// register (PowerReadACValueIndex returns ERROR_FILE_NOT_FOUND).
/// </summary>
public sealed class PowerSettingMissingException(Guid subgroup, Guid setting)
    : Exception($"This PC doesn't have power setting {setting} (subgroup {subgroup}).");

/// <param name="Default">The driver's default value, when the driver declares one.</param>
/// <param name="DriverKey">
/// The adapter's driver key under HKLM\SYSTEM\CurrentControlSet\Control\Class (DEVPKEY_Device_Driver, e.g.
/// <c>{4d36e972-e325-11ce-bfc1-08002be10318}\0001</c>), which holds the keyword's value; null when Windows doesn't say.
/// </param>
public sealed record NetAdapterProperty(string Adapter, string Keyword, string? Value, IReadOnlyList<string> ValidValues, string? Default = null,
    string? DriverKey = null);

public interface INetAdapters
{
    /// <summary>The keyword on every physical adapter that exposes it.</summary>
    IReadOnlyList<NetAdapterProperty> Get(string keyword);
    void Set(string adapter, string keyword, string value);
    /// <summary>Forgets what was read: a driver install or rollback changes the adapter's keywords.</summary>
    void Refresh();
}

public sealed record DevicePowerEntry(string InstanceName, bool Enabled);

public interface IDevicePower
{
    /// <summary>Devices that expose "Allow the computer to turn off this device to save power".</summary>
    IReadOnlyList<DevicePowerEntry> List();
    void Set(string instanceName, bool enabled);
}

/// <summary>A present device of one setup class.</summary>
/// <param name="InstanceId">Device instance ID, e.g. ROOT\DISPLAY\0000.</param>
/// <param name="Problem">Device Manager's problem code (CM_PROB_*), null when the device works.</param>
public sealed record DeviceNodeState(string InstanceId, uint? Problem)
{
    /// <summary>Device Manager's Code 22, CM_PROB_DISABLED: turned off, by Device Manager or by Zeroframe for a game.</summary>
    public const uint DisabledProblem = 22;

    public bool Disabled => Problem == DisabledProblem;
}

/// <summary>Turns devices off and on again for a game session, through the configuration manager (cfgmgr32).</summary>
public interface IDeviceControl
{
    /// <summary>
    /// The present devices of the setup class <paramref name="classGuid"/> that list <paramref name="hardwareId"/> among their
    /// hardware IDs (compared without case). Works without admin.
    /// </summary>
    IReadOnlyList<DeviceNodeState> Find(string hardwareId, Guid classGuid);
    /// <summary>
    /// Disables the device until it is enabled again or Windows restarts: never across a restart (no CM_DISABLE_PERSIST), so
    /// a crash during the game leaves nothing behind once the PC restarts. Needs admin.
    /// </summary>
    void Disable(string instanceId);
    /// <summary>Enables a disabled device. Needs admin.</summary>
    void Enable(string instanceId);
}

/// <summary>Interrupt types a PCI device's hardware supports (DevProp_PciDevice_InterruptType_* in pciprop.h).</summary>
[Flags]
public enum PciInterruptSupport : uint { None = 0, LineBased = 1, Msi = 2, MsiX = 4 }

/// <summary>How much of the MSI settings path exists under a device's hardware key (its Device Parameters key).</summary>
public enum MsiKeys { None, HardwareKey, InterruptManagement, Properties }

/// <summary>A present PCI device and its message-signaled interrupt (MSI) setting.</summary>
/// <param name="InstanceId">Device instance ID, e.g. PCI\VEN_10DE&amp;DEV_22BC&amp;SUBSYS_51361462&amp;REV_A1\4&amp;00000000&amp;0&amp;0001.</param>
/// <param name="ClassCode">PCI base class and subclass, e.g. 0x0403 for an HD Audio controller; null when the device doesn't report them.</param>
/// <param name="Supports">What the hardware supports; None when the device doesn't say (bridges don't).</param>
/// <param name="Driver">The driver's INF and version, e.g. "hdaudbus.inf 10.0.26100.9711"; null without a driver.</param>
/// <param name="MsiSupported">The MSISupported value the driver's INF (or someone) wrote; null when absent.</param>
/// <param name="Messages">How many message-signaled interrupts the device holds now.</param>
/// <param name="Lines">The line-based interrupts (IRQ numbers) the device holds now.</param>
/// <param name="Problem">Device Manager's problem code (10 = it couldn't start); null when the device works.</param>
public sealed record PciDevice(
    string InstanceId,
    string Name,
    ushort? ClassCode,
    PciInterruptSupport Supports,
    string? Driver,
    uint? MsiSupported,
    MsiKeys Keys,
    int Messages,
    uint[] Lines,
    uint? Problem);

/// <param name="Written">
/// When the MessageSignaledInterruptProperties key was last written. A driver's INF writes it when the driver is installed;
/// Windows doesn't touch it when the device starts.
/// </param>
/// <param name="Installed">
/// When the device was last installed (DEVPKEY_Device_InstallDate): each driver update or reinstall moves it, Windows
/// servicing an inbox driver doesn't. Null when Windows doesn't say.
/// </param>
public sealed record MsiSetting(uint Value, DateTimeOffset Written, DateTimeOffset? Installed);

/// <summary>
/// PCI devices and their MSI setting. Windows keeps an unplugged device's settings until the device is uninstalled,
/// so the single-device calls also reach a device that is unplugged.
/// </summary>
public interface IPciDevices
{
    /// <summary>Present PCI devices. Works without admin.</summary>
    IReadOnlyList<PciDevice> List();
    /// <summary>A present or unplugged device's MSISupported; null when absent or the device isn't installed.</summary>
    MsiSetting? GetMsiSupported(string instanceId);
    /// <summary>How many of a present or unplugged device's MSI keys exist; None when the device isn't installed.</summary>
    MsiKeys GetMsiKeys(string instanceId);
    /// <summary>
    /// Sets MSISupported, creating its keys under the device's hardware key, or deletes it when <paramref name="value"/>
    /// is null. Takes effect when the device next starts.
    /// </summary>
    void SetMsiSupported(string instanceId, uint? value);
    /// <summary>
    /// Deletes the empty MSI keys deeper than <paramref name="keep"/>, deepest first. Never the hardware key itself; nothing
    /// when the device isn't installed.
    /// </summary>
    void DeleteEmptyKeys(string instanceId, MsiKeys keep);
}

/// <summary>A present device and the driver it runs, as the configuration manager reports them.</summary>
/// <param name="ClassName">The setup class the driver's INF names, e.g. "SecurityDevices" or "Net"; null without a driver.</param>
/// <param name="PublishedInf">The driver's INF in %windir%\INF, e.g. oem16.inf, or an inbox name such as machine.inf.</param>
/// <param name="Provider">The Provider directive of the driver's INF, e.g. "Advanced Micro Devices Inc.".</param>
/// <param name="Date">The INF's DriverVer date.</param>
/// <param name="Problem">Device Manager's problem code when it has one (14 = it works after a restart); null otherwise.</param>
public sealed record DriverDevice(string InstanceId, IReadOnlyList<string> HardwareIds, IReadOnlyList<string> CompatibleIds,
    string? ClassName, Guid? ClassGuid, string? PublishedInf, string? Provider, string? Version, DateOnly? Date, uint? Problem);

/// <summary>A driver package in Windows' driver store.</summary>
/// <param name="PublishedName">Its INF in %windir%\INF: oemNN.inf for a third party's package, or an inbox name.</param>
/// <param name="PackageId">Its FileRepository folder, e.g. rt640x64.inf_amd64_4cc278647c4b6dfa; stable where oem numbers aren't.</param>
/// <param name="OriginalInf">The INF's own name in the package, e.g. rt640x64.inf.</param>
/// <param name="StoreInf">The full path of the store's copy of the INF.</param>
public sealed record StorePackage(string PublishedName, string PackageId, string OriginalInf, string StoreInf);

/// <summary>
/// Device drivers and the driver store. Reads use cfgmgr32 and setupapi and work without admin; changes go through
/// pnputil, never with /force or /reboot, and callers read the device and the store again after each one.
/// </summary>
public interface IDeviceDrivers
{
    /// <summary>The present PCI devices that list a vendor and device ID, PCI\VEN_xxxx&amp;DEV_xxxx, among their hardware or compatible IDs.</summary>
    IReadOnlyList<DriverDevice> Find(string device);
    /// <summary>Null when the device isn't present.</summary>
    DriverDevice? Get(string instanceId);
    /// <summary>
    /// Reads the device every half second until <paramref name="settled"/> holds, at most for <paramref name="limit"/>, and
    /// returns the last read (null when it isn't present): Windows moves a device to a new driver a moment after the
    /// install or removal returns.
    /// </summary>
    DriverDevice? WaitFor(string instanceId, Func<DriverDevice?, bool> settled, TimeSpan limit);
    /// <summary>
    /// When Windows last started, from its uptime (time asleep included): an install that waits for a restart finishes
    /// then, and not before.
    /// </summary>
    DateTimeOffset StartedAt { get; }
    /// <summary>The package of an INF in %windir%\INF (oemNN.inf or an inbox name); null when the store doesn't have it.</summary>
    StorePackage? Package(string inf);
    /// <summary>
    /// The native-platform catalog declared by an installed package's INF, beside its re-resolved store copy; null when
    /// none applies. Refuses an identity that no longer matches the store, unsafe paths and redirection. Reads work
    /// without admin and neither install a package nor verify its signature.
    /// </summary>
    string? CatalogFile(StorePackage package);
    /// <summary>Every third party's package: each oemNN.inf in %windir%\INF the store has.</summary>
    IReadOnlyList<StorePackage> Store();
    /// <summary>
    /// Copies an oemNN.inf package out of the store into a new folder of Zeroframe's (pnputil /export-driver), and
    /// returns the copy of its INF there with every file of the copy, hashed while held. Needs admin.
    /// </summary>
    ExportedDriver Export(string publishedName);
    /// <summary>
    /// Adds a copy <see cref="Export"/> made to the store (pnputil /add-driver), only while its folder holds exactly the
    /// manifest's files, held so they can't change while pnputil reads them; returns pnputil's exit code. Needs admin.
    /// </summary>
    int Stage(string exportedInf, PackageManifest manifest);
    /// <summary>
    /// Adds a copy, or an expanded Update Catalog package, to the store and installs it on the devices it matches unless
    /// they run a better driver (pnputil /add-driver /install), held and checked against the manifest as <see cref="Stage"/>
    /// does; returns pnputil's exit code, 259 when no device took it. Needs admin.
    /// </summary>
    int StageAndInstall(string exportedInf, PackageManifest manifest);
    /// <summary>
    /// Removes an oemNN.inf package from the devices using it and from the store (pnputil /delete-driver /uninstall);
    /// Windows moves those devices to the next best driver. Returns pnputil's exit code, 3010 when that takes a restart.
    /// Needs admin.
    /// </summary>
    int Delete(string publishedName);
    /// <summary>
    /// Deletes the folder of a copy <see cref="Export"/> made, entry by entry through a handle to each and never through a
    /// link; nothing outside Zeroframe's folder for them.
    /// </summary>
    void RemoveExport(string exportedInf);
}

/// <summary>A driver update Windows Update offers this PC, as its search reports it.</summary>
/// <param name="Title">For display only: Windows Update's wording changes.</param>
/// <param name="HardwareId">The hardware or compatible ID the update's INF matches; null when Windows Update doesn't say.</param>
/// <param name="DriverClass">The setup class, as a name or a GUID; which one Windows Update reports isn't documented.</param>
/// <param name="BrowseOnly">An optional update, which Windows only installs when someone picks it.</param>
/// <param name="EulaAccepted">False when it asks for a licence to be accepted, which Zeroframe never does.</param>
/// <param name="NeedsInput">Installing it can ask the user questions.</param>
/// <param name="Bundled">It bundles other updates.</param>
/// <param name="MaxDownloadBytes">For the log only: Microsoft doesn't state its unit.</param>
public sealed record DriverOffer(string UpdateId, int Revision, string Title, string? HardwareId, string? DriverClass,
    string? Provider, DateOnly? Date, bool BrowseOnly, bool EulaAccepted, bool NeedsInput, bool Bundled, bool Downloaded,
    decimal? MaxDownloadBytes);

/// <param name="ResultCode">The one update's OperationResultCode: 2 succeeded, 3 with errors, 4 failed, 5 aborted.</param>
/// <param name="HResult">The update's error code when it has one, otherwise the install's; 0 without either.</param>
public sealed record DriverInstallResult(bool Succeeded, int ResultCode, int HResult, bool RebootRequired);

/// <summary>Windows Update can't be used now (offline, a policy, busy, a restart pending, a call that timed out); nothing changed.</summary>
public sealed class WindowsUpdateUnavailableException(string message, int hresult = 0) : Exception(message)
{
    /// <summary>Windows Update's error code; 0 when the reason is Zeroframe's own.</summary>
    public int Code { get; } = hresult;
}

/// <summary>
/// The Windows Update Agent, for driver updates from Windows Update only. Never used from SYSTEM; never accepts a licence
/// for the user. Reasons it can't be used now come as <see cref="WindowsUpdateUnavailableException"/>.
/// </summary>
public interface IWindowsUpdate
{
    /// <summary>Zeroframe runs as SYSTEM, as its service does; every other member refuses then.</summary>
    bool RunsAsSystem { get; }
    /// <summary>
    /// Why Windows Update can't install now: a restart it waits for (ISystemInformation.RebootRequired,
    /// IUpdateInstaller.RebootRequiredBeforeInstallation) or another install (IUpdateInstaller.IsBusy); null when it can.
    /// </summary>
    string? CantInstallNow();
    /// <summary>
    /// The driver updates Windows Update offers this PC, searched online on Windows Update itself and never on a company's
    /// server. One search serves every caller for 10 minutes or until an install; gives up after 5 minutes.
    /// </summary>
    IReadOnlyList<DriverOffer> SearchDrivers();
    /// <summary>Downloads one offer's files; gives up after 10 minutes.</summary>
    void Download(string updateId, int revision);
    /// <summary>Installs one offer and waits for it, without a time limit: stopping a driver install halfway is worse.</summary>
    DriverInstallResult Install(string updateId, int revision);
}

/// <summary>What a download wrote: its size and SHA-256 (upper-case hex), counted as the bytes arrived.</summary>
public sealed record DownloadedFile(long Bytes, string Sha256);

/// <summary>A file in one of Zeroframe's folders for a driver package, as Zeroframe hashed it.</summary>
/// <param name="Path">Relative to the folder directly under Zeroframe's folder for drivers, e.g. files\amdpsp.sys.</param>
/// <param name="Sha256">Upper-case hex.</param>
public sealed record PackageFile(string Path, long Bytes, string Sha256);

/// <summary>
/// Every file in such a folder when Zeroframe made it, hashed while nothing could change them: pnputil gets the folder only
/// while it still holds exactly these.
/// </summary>
public sealed record PackageManifest(IReadOnlyList<PackageFile> Files);

/// <summary>A folder of a driver package no longer holds exactly the files Zeroframe hashed when it made it, so pnputil doesn't get it.</summary>
public sealed class PackageChangedException(string message) : IOException(message);

/// <summary>A copy of a driver package <see cref="IDeviceDrivers.Export"/> made: its INF, and every file in its folder.</summary>
public sealed record ExportedDriver(string Inf, PackageManifest Manifest);

/// <summary>What <see cref="IDriverCatalog.Expand"/> unpacked, relative to its folder, and every file in the cab's folder.</summary>
public sealed record ExpandedPackage(IReadOnlyList<string> Entries, PackageManifest Manifest);

/// <summary>Who signed a file, as WinVerifyTrust verified it.</summary>
/// <param name="Name">The signing certificate's subject name (CN).</param>
/// <param name="Root">The SHA-1 thumbprint of the root the signature chains to, upper-case hex.</param>
public sealed record FileSigner(string Name, string Root);

/// <summary>Microsoft's Update Catalog can't be reached now, or didn't answer with the file; nothing usable was saved.</summary>
public sealed class DriverCatalogUnavailableException(string message, Exception? inner = null) : Exception(message, inner);

/// <summary>
/// Driver packages from Microsoft's Update Catalog, kept in Zeroframe's folder for drivers, which is locked to
/// administrators: downloads from its one host only, Authenticode checks and cab expansion. Nothing here installs a
/// driver, and the caller checks each result against the package Zeroframe pins.
/// </summary>
public interface IDriverCatalog
{
    /// <summary>Makes a new, empty folder for one package under Zeroframe's folder for drivers, and returns it. Needs admin.</summary>
    string NewFolder(string name);
    /// <summary>
    /// Downloads an https link on the Catalog's host to a new file in one of <see cref="NewFolder"/>'s folders: no
    /// redirect, no other host, and no byte past <paramref name="maxBytes"/>, which refuses the file. Gives up after 5
    /// minutes. A network or server failure comes as <see cref="DriverCatalogUnavailableException"/>.
    /// </summary>
    DownloadedFile Download(string url, long maxBytes, string path);
    /// <summary>Who signed the file, from WinVerifyTrust without the network; null when its signature isn't valid.</summary>
    FileSigner? Signer(string path);
    /// <summary>
    /// Expands every file in the cab (expand.exe -F:*) into a new folder of Zeroframe's beside it, and returns everything
    /// in that folder after it, relative to it, a folder ending in a separator, with every file in the cab's folder, the
    /// cab too, hashed while held.
    /// </summary>
    ExpandedPackage Expand(string cab, string folder);
    /// <summary>A file from an expanded package, as text: its byte order mark says the encoding, UTF-8 without one.</summary>
    string ReadText(string path);
    /// <summary>
    /// Deletes one of <see cref="NewFolder"/>'s folders and everything in it, whatever a failed step left there, entry by
    /// entry through a handle to each and never through a link; one already gone is skipped.
    /// </summary>
    void Remove(string folder);
}

/// <summary>
/// Whether an organization manages this PC, as Windows answers: MDM enrollment, Microsoft Entra join and domain join.
/// Reads only, and works without admin; a call that fails throws, and callers treat that as managed.
/// </summary>
public interface IManagement
{
    /// <summary>The PC is enrolled in an MDM such as Intune (IsDeviceRegisteredWithManagement).</summary>
    bool EnrolledInMdm();
    /// <summary>The PC itself is joined to Microsoft Entra (NetGetAadJoinInformation's DSREG_DEVICE_JOIN), not only a work account a user added.</summary>
    bool JoinedToEntra();
    /// <summary>The PC is joined to an Active Directory domain (NetGetJoinInformation's NetSetupDomainName), not a workgroup.</summary>
    bool JoinedToDomain();
}

public interface IRestorePoints
{
    void Create(string description);
}

/// <summary>
/// The folders of the registry backups (<see cref="Engine.RegistryBackup"/>): one per batch of the user's own tweaks, in
/// Zeroframe's data folder, only administrators can open. Zeroframe writes and deletes them; it never imports them.
/// </summary>
public interface IRegistryBackups
{
    /// <summary>
    /// Makes the batch's folder, locked to SYSTEM and Administrators from the moment it exists, writes the file into it, and
    /// returns the folder. Fails when the folder exists already: one someone made first is never used. The file gets its name
    /// only once all of it is written and flushed; a write that fails leaves neither it nor an empty folder. Needs admin.
    /// </summary>
    string Write(string batchId, string fileName, byte[] content);
    /// <summary>The batch's folder while the named file is in it; null otherwise, also for a folder without it.</summary>
    string? Find(string batchId, string fileName);
    /// <summary>The named file's bytes; null when it isn't there, or is a link, which is never followed. Needs admin.</summary>
    byte[]? Read(string batchId, string fileName);
    /// <summary>
    /// Replaces the named file in the batch's folder with <paramref name="content"/>: written beside it under another name,
    /// flushed, then renamed over it, so the file is either as it was or wholly the new one. Fails when the file isn't there
    /// or either is a link; a failure leaves the file as it was. Needs admin.
    /// </summary>
    void Replace(string batchId, string fileName, byte[] content);
    /// <summary>
    /// Deletes the named file Zeroframe wrote, and what a write of it that died left, then the folder when nothing else is
    /// left in it; nothing when the folder is gone already.
    /// </summary>
    void Remove(string batchId, string fileName);
}

/// <param name="Mouse">Threshold 1, threshold 2 and acceleration level, as SPI_GETMOUSE returns them.</param>
public sealed record PointerState(int[] Mouse, uint Speed);

public interface IPointer
{
    PointerState Get();
    /// <summary>Applies live and saves to the user profile.</summary>
    void Set(PointerState state);
}

public sealed record QosPolicy(string Name, string AppPath, QosProtocol Protocol, uint Dscp);

public interface IQosPolicies
{
    QosPolicy? Get(string name);
    void Create(QosPolicy policy);
    void Remove(string name);
}

/// <param name="Name">The rule's unique name, not the one the firewall console shows.</param>
/// <param name="Service">The service whose traffic the rule matches; "Any" for every program and service.</param>
/// <param name="Profile">The network profiles it is on, as the cmdlets print them: "Any", or e.g. "Domain, Private".</param>
/// <param name="OtherConditions">
/// It also matches on addresses, protocols, ports, programs, interfaces or authentication, which <see cref="IFirewallRules.Create"/>
/// can't set. A journal written before the last three fields reads the defaults, which is how undo recreated a rule then.
/// </param>
public sealed record FirewallRule(string Name, string DisplayName, string Service, bool Outbound, bool Block, bool Enabled,
    string Profile = "Any", string Description = FirewallRule.ZeroframeDescription, bool OtherConditions = false)
{
    public const string ZeroframeDescription = "Added by Zeroframe.";
}

/// <summary>Rules in Windows Firewall's local store, each by its exact name.</summary>
public interface IFirewallRules
{
    /// <summary>Null when the local store has no rule of that name. Works without admin.</summary>
    FirewallRule? Get(string name);
    /// <summary>Adds the rule to the local store, on its profiles and with its description; it takes effect at once.</summary>
    void Create(FirewallRule rule);
    /// <summary>Deletes the rule of exactly that name from the local store.</summary>
    void Remove(string name);
}

/// <summary>Microsoft Defender Antivirus's file and folder exclusions (MSFT_MpPreference's ExclusionPath).</summary>
public interface IDefenderExclusions
{
    /// <summary>
    /// Every path exclusion as Defender lists it. Throws <see cref="UnauthorizedAccessException"/> without admin, since
    /// Defender shows exclusions only to admins, and <see cref="InvalidOperationException"/> when it hides them from admins too.
    /// </summary>
    IReadOnlyList<string> GetPaths();
    /// <summary>Adds one path exclusion; the others stay. Needs admin.</summary>
    void AddPath(string path);
    /// <summary>Removes exactly this path exclusion; the others stay. Needs admin.</summary>
    void RemovePath(string path);
}

public interface IMemoryAgent
{
    /// <summary>Reading needs admin.</summary>
    bool GetMemoryCompression();
    void SetMemoryCompression(bool enabled);
    /// <summary>
    /// Bytes of compressed memory in RAM now: the working set of the Memory Compression process, which holds the
    /// compressed pages. Null when that process doesn't run. Works without admin.
    /// </summary>
    ulong? CompressedBytes();
}

public interface IIniFiles
{
    /// <summary>Existing files matching a pattern with environment variables and "*" folder segments.</summary>
    IReadOnlyList<string> Find(string pattern);
    /// <summary>Null when the key is absent.</summary>
    string? Get(string path, string section, string key);
    /// <summary>Sets the key, or removes it when <paramref name="value"/> is null. Everything else in the file stays as it was.</summary>
    void Set(string path, string section, string key, string? value);
}

public interface IProcesses
{
    /// <summary>Whether a process with this image name (without .exe) is running. Never opens a handle to it.</summary>
    bool IsRunning(string name);
}

/// <param name="Predefined">NVIDIA ships the profile with the driver.</param>
/// <param name="Settings">How many settings the profile stores, NVIDIA's and the user's.</param>
/// <param name="Programs">How many programs the profile lists.</param>
public sealed record NvidiaProfile(string Name, bool Predefined, int Settings, int Programs);

/// <summary>Where a profile's value for a setting comes from (NVDRS_SETTING_LOCATION).</summary>
public enum NvidiaSettingSource { Profile, Global, Base, Default }

/// <param name="UserValue">Someone set the value; false when it is the one NVIDIA ships.</param>
public sealed record NvidiaSettingValue(uint Value, NvidiaSettingSource Source, bool UserValue);

public sealed record NvidiaAppSetting(NvidiaAppTarget Target, NvidiaSettingValue? Effective)
{
    public uint? UserValue => Effective is { Source: NvidiaSettingSource.Profile, UserValue: true } setting ? setting.Value : null;
}

/// <summary>The requested profile or setting was not safe to change; no settings were saved.</summary>
public sealed class NvidiaProfileRefusedException(string message) : InvalidOperationException(message);

/// <summary>A value of a driver setting, typed as its NVDRS_SETTING_TYPE says. The cases that hold bytes compare them by content.</summary>
public abstract record NvidiaTypedValue
{
    private NvidiaTypedValue()
    {
    }

    /// <summary>NVDRS_DWORD_TYPE: a 32-bit number. Nearly every setting has this type.</summary>
    public sealed record Dword(uint Value) : NvidiaTypedValue;

    /// <summary>NVDRS_BINARY_TYPE: at most 4096 bytes.</summary>
    public sealed record Binary(ImmutableArray<byte> Data) : NvidiaTypedValue
    {
        public bool Equals(Binary? other) => other is not null && Data.AsSpan().SequenceEqual(other.Data.AsSpan());

        public override int GetHashCode() => ContentHash(Data);

        public override string ToString() => $"Binary {{ {Convert.ToHexString(Data.AsSpan())} }}";
    }

    /// <summary>
    /// NVDRS_STRING_TYPE as text in the system ANSI code page, which is how NVIDIA Profile Inspector reads it. The text
    /// encodes back to the bytes that the driver stores.
    /// </summary>
    public sealed record AnsiText(string Text) : NvidiaTypedValue;

    /// <summary>
    /// NVDRS_STRING_TYPE bytes that do not decode, in the system ANSI code page, to text that encodes back to the same
    /// bytes. Only the bytes keep such a value.
    /// </summary>
    public sealed record AnsiBytes(ImmutableArray<byte> Data) : NvidiaTypedValue
    {
        public bool Equals(AnsiBytes? other) => other is not null && Data.AsSpan().SequenceEqual(other.Data.AsSpan());

        public override int GetHashCode() => ContentHash(Data);

        public override string ToString() => $"AnsiBytes {{ {Convert.ToHexString(Data.AsSpan())} }}";
    }

    /// <summary>NVDRS_WSTRING_TYPE: UTF-16 text.</summary>
    public sealed record WideText(string Text) : NvidiaTypedValue;

    /// <summary>NVDRS_QWORD_TYPE: a 64-bit number.</summary>
    public sealed record Qword(ulong Value) : NvidiaTypedValue;

    /// <summary>NVDRS_FLOAT_TYPE: a 32-bit floating-point number.</summary>
    public sealed record Float(float Value) : NvidiaTypedValue;

    private static int ContentHash(ImmutableArray<byte> data)
    {
        var hash = new HashCode();
        hash.AddBytes(data.AsSpan());
        return hash.ToHashCode();
    }
}

/// <summary>A setting that a profile stores itself (NVDRS_CURRENT_PROFILE_LOCATION), as NvAPI_DRS_EnumSettings lists it.</summary>
/// <param name="Id">The setting ID, e.g. 0x00A879CF for Vertical Sync.</param>
/// <param name="Name">The name that the driver gives the setting; empty when the driver gives none, as for most settings.</param>
/// <param name="Value">The value that the profile applies: the user's value when <paramref name="UserValue"/> is true, else NVIDIA's.</param>
/// <param name="UserValue">Someone set the value; false when it is the value that NVIDIA ships.</param>
/// <param name="Shipped">NVIDIA's value for the setting on this profile; null when NVIDIA ships none.</param>
public sealed record NvidiaStoredSetting(uint Id, string Name, NvidiaTypedValue Value, bool UserValue, NvidiaTypedValue? Shipped);

/// <summary>A program that a profile lists (NVDRS_APPLICATION_V4): the driver applies the profile to that program.</summary>
/// <param name="Name">The executable: a file name such as "VALORANT-Win64-Shipping.exe", or a path.</param>
/// <param name="Predefined">NVIDIA ships the program on the profile; false when someone added it.</param>
/// <param name="FriendlyName">A label for the program. It does not change which program the driver finds.</param>
/// <param name="FindFile">Files that must be in the folder of the program, separated by ':'; empty for none.</param>
/// <param name="Launcher">The launcher that starts the program; empty for none.</param>
/// <param name="CommandLine">The command line that the program must have; empty for none.</param>
/// <param name="Metro">The program is a Windows 8 style app (isMetro).</param>
/// <param name="MatchesCommandLine">The driver finds the program by its command line (isCommandLine).</param>
public sealed record NvidiaProgram(string Name, bool Predefined = false, string FriendlyName = "", string FindFile = "",
    string Launcher = "", string CommandLine = "", bool Metro = false, bool MatchesCommandLine = false)
{
    /// <summary>
    /// The driver finds the program by its name alone: no find file, launcher, command line or flag. A snapshot does not
    /// keep the 30 reserved flag bits; nvapi.h says that they are 0.
    /// </summary>
    public bool Simple => FindFile.Length == 0 && Launcher.Length == 0 && CommandLine.Length == 0 && !Metro && !MatchesCommandLine;
}

/// <summary>A program entry and the profile that lists it.</summary>
public sealed record NvidiaBinding(string ProfileName, NvidiaProgram Program);

/// <summary>A profile with all that a snapshot read from it.</summary>
/// <param name="Predefined">NVIDIA ships the profile with the driver; false for a profile that someone created.</param>
/// <param name="Programs">The programs that the profile lists, in the order of the driver.</param>
/// <param name="Settings">The settings that the profile stores itself, NVIDIA's and the user's, in the order of the driver.</param>
public sealed record NvidiaSnapshotProfile(string Name, bool Predefined, IReadOnlyList<NvidiaProgram> Programs,
    IReadOnlyList<NvidiaStoredSetting> Settings);

/// <summary>
/// The profile that the driver applies to one program, as far as the database establishes it. NVIDIA promises the result
/// of its lookup only for a full path, and the path of a game is not known, so the program entries of all profiles decide.
/// </summary>
/// <param name="Program">The file name of the executable, as asked, e.g. "VALORANT-Win64-Shipping.exe".</param>
/// <param name="Bindings">Each program entry, in each profile, whose file name (the last part of a path) is the program's.</param>
public abstract record NvidiaLookup(string Program, IReadOnlyList<NvidiaBinding> Bindings)
{
    /// <summary>No profile lists the program, so the selected global profile applies, and then the base profile.</summary>
    public sealed record Unlisted(string Program) : NvidiaLookup(Program, []);

    /// <summary>
    /// Only one entry, in one profile, has the file name of the program, and that entry lists the bare name without a
    /// condition. NvApi.ScanBindings asks for the same before a write.
    /// </summary>
    public sealed record Established(string Program, IReadOnlyList<NvidiaBinding> Bindings, NvidiaSnapshotProfile Profile)
        : NvidiaLookup(Program, Bindings);

    /// <summary>
    /// The entries do not establish a profile: there are more than one, or the one entry has a path or a condition. The
    /// lookup of the bare name in the driver gives this profile, which can be different for the real path of the game.
    /// </summary>
    public sealed record Candidate(string Program, IReadOnlyList<NvidiaBinding> Bindings, NvidiaSnapshotProfile Profile)
        : NvidiaLookup(Program, Bindings);

    /// <summary>The entries do not establish a profile, and the lookup of the bare name in the driver gives no profile.</summary>
    public sealed record Ambiguous(string Program, IReadOnlyList<NvidiaBinding> Bindings) : NvidiaLookup(Program, Bindings);
}

/// <summary>What one session read from the driver settings database. The read changed nothing.</summary>
/// <param name="DriverVersion">The driver version, e.g. "610.88"; null when the driver does not give it.</param>
/// <param name="Base">The base profile, which each program starts from.</param>
/// <param name="Global">
/// The selected global profile, whose values a program takes before those of the base profile. It is the base profile
/// itself, unless someone selected a global preset.
/// </param>
/// <param name="Lookups">The profile that applies to each asked program, in the asked order.</param>
/// <param name="Defaults">
/// The default of the driver for each asked setting that the driver knows (NvAPI_DRS_EnumAvailableSettingValues). The
/// driver does not know an asked setting that is not here.
/// </param>
/// <param name="Customized">
/// When asked, each profile that someone changed (<see cref="NvidiaProfileRead.IsCustomized"/>), in the order of the
/// driver; empty when not asked.
/// </param>
public sealed record NvidiaSnapshot(string? DriverVersion, NvidiaSnapshotProfile Base, NvidiaSnapshotProfile Global,
    IReadOnlyList<NvidiaLookup> Lookups, IReadOnlyDictionary<uint, NvidiaTypedValue> Defaults, IReadOnlyList<NvidiaSnapshotProfile> Customized);

/// <summary>The NVIDIA driver's settings database. Per-application mutations are checked and saved in one session.</summary>
public interface INvidiaProfiles
{
    /// <summary>False when there is no NVIDIA driver to ask.</summary>
    bool IsAvailable();
    /// <summary>Reads a dedicated, unambiguous application profile or explains why no write may be attempted.</summary>
    NvidiaAppSetting ReadApp(string app, uint setting);
    /// <summary>Changes only the captured local override, when the binding and prior value still match.</summary>
    void UpdateApp(string app, uint setting, NvidiaAppTarget target, uint? expected, uint? value, bool restoring, Action beforeWrite);
    /// <summary>
    /// Reads the database in one session and changes nothing: the driver version, the base and the selected global
    /// profile, the profile that applies to each program (the file name of an executable), the default of the driver for
    /// each setting ID, and, when <paramref name="customized"/> is true, each profile that someone changed.
    /// </summary>
    NvidiaSnapshot Snapshot(IReadOnlyCollection<string> programs, IReadOnlyCollection<uint> settings, bool customized);
}

/// <summary>The snapshot rules that each <see cref="INvidiaProfiles"/> implementation uses.</summary>
public static class NvidiaProfileRead
{
    /// <summary>Someone changed the profile: they created it, set a value on it, or added a program to it.</summary>
    public static bool IsCustomized(NvidiaSnapshotProfile profile) =>
        !profile.Predefined || profile.Settings.Any(s => s.UserValue) || profile.Programs.Any(p => !p.Predefined);

    /// <summary>The entry can apply to the program: its file name, the last part of a path, is the name of the program.</summary>
    internal static bool Binds(NvidiaProgram entry, string program)
    {
        var name = entry.Name.AsSpan();
        return name[(name.LastIndexOfAny('/', '\\') + 1)..].Equals(program, StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>
    /// Finds the profile from the bindings of the program, which <see cref="Binds"/> selected. One binding, of the bare
    /// name and without a condition, establishes its profile, as NvApi.ScanBindings reasons; otherwise the lookup of the
    /// bare name in the driver (<paramref name="bareLookup"/>, null for no profile) gives a candidate.
    /// </summary>
    /// <param name="profileOf">The profile that lists a binding.</param>
    internal static NvidiaLookup Lookup(string program, IReadOnlyList<NvidiaBinding> bindings,
        Func<NvidiaBinding, NvidiaSnapshotProfile> profileOf, Func<NvidiaSnapshotProfile?> bareLookup)
    {
        if (bindings.Count == 0)
            return new NvidiaLookup.Unlisted(program);
        if (bindings is [var only] && only.Program.Name.Equals(program, StringComparison.OrdinalIgnoreCase) && only.Program.Simple)
            return new NvidiaLookup.Established(program, bindings, profileOf(only));
        return bareLookup() is { } candidate
            ? new NvidiaLookup.Candidate(program, bindings, candidate)
            : new NvidiaLookup.Ambiguous(program, bindings);
    }
}

internal static class NvidiaAppSafety
{
    internal const int BindingIdentityVersion = 1;
    internal const string ValorantGame = "VALORANT-Win64-Shipping.exe";
    internal const string ValorantStub = "VALORANT.exe";

    // Riot lists both executables in the VALORANT installation:
    // https://support.riotgames.com/en-us/riot/security/configure-your-firewall/
    internal static IReadOnlyList<string> AllowedBindings(string app) =>
        app.Equals(ValorantGame, StringComparison.OrdinalIgnoreCase) ? [ValorantGame, ValorantStub] : [app];

    internal readonly record struct Binding(string Name, bool Simple, bool Predefined);

    internal static NvidiaAppTarget Certify(string app, NvidiaProfile profile, IReadOnlyList<Binding> bindings, IReadOnlySet<string> foreignNames)
    {
        var allowed = AllowedBindings(app);
        if (bindings.Count != profile.Programs)
            throw Refuse(app, "the driver reported an incomplete application list");
        if (!bindings.Any(b => b.Name.Equals(app, StringComparison.OrdinalIgnoreCase)))
            throw Refuse(app, "the requested executable could not be verified in the profile");
        if (bindings.Any(b => !b.Simple))
            throw Refuse(app, "an executable binding is qualified or conditional");
        if (bindings.Any(b => !allowed.Contains(b.Name, StringComparer.OrdinalIgnoreCase)))
            throw Refuse(app, "the profile is shared with another program");
        if (bindings.Select(b => b.Name).Distinct(StringComparer.OrdinalIgnoreCase).Count() != bindings.Count
            || bindings.Any(b => foreignNames.Contains(b.Name)))
            throw Refuse(app, "more than one binding could match an executable in this profile");

        // The final target carries every affected executable and the app/profile predefined flags, not just a name.
        var signature = string.Join("|", bindings.OrderBy(b => b.Name, StringComparer.OrdinalIgnoreCase)
            .Select(b => $"{b.Name.ToUpperInvariant()}:{(b.Predefined ? '1' : '0')}"));
        return new NvidiaAppTarget(profile.Name, profile.Predefined, signature, BindingIdentityVersion);
    }

    internal static NvidiaProfileRefusedException Refuse(string app, string reason) =>
        new($"NVIDIA profile for {app}: {reason}. Review Program Settings in NVIDIA Control Panel and try again.");

    internal static bool NeedsWrite(string app, NvidiaAppSetting current, NvidiaAppTarget target, uint? expected, uint? value, bool restoring)
    {
        if (current.Target != target)
            throw Refuse(app, $"the binding no longer matches the recorded profile \"{NvidiaAudit.Printable(target.Profile)}\"");
        if (restoring && current.UserValue == value)
            return false;
        if (current.UserValue != expected)
            throw Refuse(app, "the saved override no longer matches the recorded value");
        return current.UserValue != value;
    }
}

/// <summary>A monitor on the desktop and its desktop mode, as EnumDisplaySettings reports it.</summary>
/// <param name="Id">
/// The monitor's device path (DISPLAYCONFIG_TARGET_DEVICE_NAME), which names the monitor and the port it is on and stays
/// the same across restarts; the GDI name when the driver gives none.
/// </param>
/// <param name="Device">Windows' GDI name for the screen, e.g. \\.\DISPLAY1, which another monitor can get after a restart.</param>
/// <param name="Name">The monitor's own name from its EDID, e.g. "Contoso 27Q".</param>
/// <param name="Virtual">An indirect or software display (Parsec, Miracast, a USB adapter).</param>
/// <param name="Hz">The refresh rate in whole hertz (239.76 Hz reads 239); 0 or 1 means the hardware's default rate.</param>
/// <param name="Rates">The rates the driver lists at this resolution, colour depth and scan type, in whole hertz, lowest first.</param>
public sealed record ActiveDisplay(string Id, string Device, string Name, bool Virtual, uint Width, uint Height, uint Hz, IReadOnlyList<uint> Rates);

public interface IDisplays
{
    /// <summary>The monitors on the desktop. Works without admin.</summary>
    IReadOnlyList<ActiveDisplay> List();
    /// <summary>
    /// Switches the screen to another rate its driver lists for the current mode and saves it to the signed-in user's
    /// profile. Refuses if the selected display or its mode changed. The resolution, colour depth, scan type, position
    /// and orientation stay. Needs the user's desktop.
    /// </summary>
    void SetRefreshRate(ActiveDisplay display, uint hz);
}

/// <summary>What became of restarting Explorer.</summary>
public enum ShellRestart
{
    /// <summary>A new Explorer drew its desktop window.</summary>
    Restarted,
    /// <summary>Nothing was ended: the shell isn't Windows' explorer.exe running as this user, or there is none.</summary>
    NoExplorer,
    /// <summary>Explorer was ended, and no new one drew its desktop window in time.</summary>
    NotBack,
}

/// <summary>The shell the signed-in user sees: Explorer, which draws the desktop and the taskbar.</summary>
public interface IShell
{
    /// <summary>
    /// Ends the user's Explorer, the process that owns the shell's desktop window, and waits for Windows to start it
    /// again as the user. Never starts explorer.exe itself: from Zeroframe it would run as administrator.
    /// </summary>
    ShellRestart RestartExplorer();
}

/// <summary>Everything the engine can see and change on the machine.</summary>
public sealed record PlatformContext(
    bool IsElevated,
    IReadOnlySet<string> Facts,
    IRegistry Registry,
    IServices Services,
    IScheduledTasks Tasks,
    IAppx Appx,
    IOptionalFeatures Features,
    IPower Power,
    INetAdapters NetAdapters,
    IDevicePower DevicePower,
    IRestorePoints RestorePoints,
    IPointer Pointer,
    IQosPolicies Qos,
    IMemoryAgent MemoryAgent,
    IIniFiles Ini,
    IProcesses Processes,
    INvidiaProfiles Nvidia,
    IPciDevices PciDevices,
    IDisplays Displays,
    IFirewallRules Firewall,
    IDefenderExclusions Defender,
    IOneDriveSetup OneDrive,
    IShell Shell,
    IDeviceDrivers Drivers,
    IWindowsUpdate WindowsUpdate,
    IDriverCatalog DriverCatalog,
    IManagement Management,
    IDeviceControl DeviceControl,
    IRegistryBackups Backups);
