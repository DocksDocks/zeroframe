using System.Globalization;
using System.Security.AccessControl;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>An in-memory Windows. Each adapter keeps plain state that tests seed, inspect and dump.</summary>
internal sealed class FakePlatform
{
    public FakeRegistry Registry { get; } = new();
    public FakeServices Services { get; } = new();
    public FakeTasks Tasks { get; } = new();
    public FakeAppx Appx { get; } = new();
    public FakeFeatures Features { get; } = new();
    public FakePower Power { get; } = new();
    public FakeNetAdapters NetAdapters { get; } = new();
    public FakeDevicePower DevicePower { get; } = new();
    public FakeRestorePoints RestorePoints { get; } = new();
    public FakePointer Pointer { get; } = new();
    public FakeQos Qos { get; } = new();
    public FakeMemoryAgent MemoryAgent { get; } = new();
    public FakeIniFiles Ini { get; } = new();
    public FakeProcesses Processes { get; } = new();
    public FakeNvidia Nvidia { get; } = new();
    public FakePciDevices PciDevices { get; } = new();
    public FakeDisplays Displays { get; } = new();
    public FakeFirewall Firewall { get; } = new();
    public FakeDefender Defender { get; } = new();
    public FakeOneDriveSetup OneDrive { get; }
    public FakeShell Shell { get; } = new();
    public FakeDeviceDrivers Drivers { get; } = new();
    public FakeWindowsUpdate WindowsUpdate { get; }
    public FakeDriverCatalog DriverCatalog { get; }
    public FakeManagement Management { get; } = new();
    public FakeDeviceControl DeviceControl { get; } = new();
    public FakeRegistryBackups Backups { get; } = new();

    public FakePlatform()
    {
        OneDrive = new FakeOneDriveSetup(Registry);
        WindowsUpdate = new FakeWindowsUpdate(Drivers);
        DriverCatalog = new FakeDriverCatalog(Drivers);
    }

    public HashSet<string> Facts { get; } = new(StringComparer.Ordinal)
    {
        Catalog.Facts.GpuNvidia, Catalog.Facts.CpuAmd, Catalog.Facts.NicRealtek,
        Catalog.Facts.Desktop, Catalog.Facts.EditionPro, ValorantModule.Instance.Detection.Fact,
    };

    public PlatformContext Context => new(
        IsElevated: true, Facts, Registry, Services, Tasks, Appx, Features, Power,
        NetAdapters, DevicePower, RestorePoints, Pointer, Qos, MemoryAgent, Ini, Processes, Nvidia, PciDevices, Displays, Firewall,
        Defender, OneDrive, Shell, Drivers, WindowsUpdate, DriverCatalog, Management, DeviceControl, Backups);

    /// <summary>
    /// A clean Windows install as far as the catalog can tell: every service, task, app, feature,
    /// adapter property and power setting it touches exists in the opposite state, and no policy is set.
    /// </summary>
    public static FakePlatform FreshInstall(TweakCatalog catalog)
    {
        var fake = new FakePlatform();
        foreach (var key in new[] { "SOFTWARE", @"SOFTWARE\Policies\Microsoft", @"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer",
                     AppxRemoveHandler.DeprovisionedRoot, @"SYSTEM\CurrentControlSet\Control" })
            fake.Registry.CreateKey(RegHive.HKLM, key);
        fake.Registry.CreateKey(RegHive.HKCU, DirectXGlobalSettingHandler.KeyPath);
        fake.Registry.Set(RegHive.HKCU, DirectXGlobalSettingHandler.KeyPath, DirectXGlobalSettingHandler.ValueName, RegValue.String("VRROptimizeEnable=0;"));
        // Windows 11's own visual effects mask, read on this PC: binary, with settings past the four bytes flag ops reach. New
        // accounts start from the same.
        foreach (var hive in new[] { RegHive.HKCU, RegHive.DefaultUser })
            fake.Registry.Set(hive, @"Control Panel\Desktop", "UserPreferencesMask", RegValue.Binary(Convert.FromHexString("9E1E078012000000")));

        fake.Power.AddScheme(PowerSchemes.Balanced);
        fake.Power.AddScheme(PowerSchemes.HighPerformance);
        fake.Power.Active = PowerSchemes.Balanced;
        fake.DevicePower.Enabled["USB\\ROOT_HUB30\\1"] = true;
        fake.DevicePower.Enabled["PCI\\VEN_10EC&DEV_8168\\1"] = true;
        // A GPU whose driver never set MSI, next to devices the MSI tweak must leave alone.
        fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.LineBased | PciInterruptSupport.Msi);
        fake.PciDevices.Add("HD Audio", 0x0403, PciInterruptSupport.LineBased | PciInterruptSupport.Msi, msiSupported: 0, keys: MsiKeys.Properties);
        fake.PciDevices.Add("NVMe", 0x0108, PciInterruptSupport.Msi | PciInterruptSupport.MsiX);
        fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi, msiSupported: 1, keys: MsiKeys.Properties);

        // With the changes for new accounts, so applying the catalog for them too has their old values to put back.
        foreach (var op in catalog.Tweaks.SelectMany(t => t.Operations.Concat(NewUsers.Replay(t, fake.Registry))).Where(op => Guardrails.Check(op) is null))
        {
            switch (op)
            {
                case ServiceOp s:
                    fake.Services.State[s.Name] = new ServiceState(ServiceStart.Automatic, Running: true);
                    break;
                case ScheduledTaskOp t:
                    fake.Tasks.Enabled[t.Path] = !t.Enabled;
                    break;
                case AppxRemoveOp a:
                    fake.Appx.Installed.Add(FakeAppx.Package(a.Name));
                    break;
                case OptionalFeatureOp f:
                    fake.Features.State[f.Name] = f.Enabled ? FeatureState.Disabled : FeatureState.Enabled;
                    break;
                case PowerSettingOp p:
                    foreach (var scheme in new[] { PowerSchemes.Balanced, PowerSchemes.HighPerformance })
                    {
                        fake.Power.Write(scheme, p.Subgroup, p.Setting, ac: true, (p.Ac ?? p.Dc ?? 0) + 1);
                        fake.Power.Write(scheme, p.Subgroup, p.Setting, ac: false, (p.Dc ?? p.Ac ?? 0) + 1);
                    }
                    break;
                case HibernationOp h:
                    fake.Power.Hibernation = !h.Enabled;
                    break;
                case FirewallRuleOp f:
                    // Windows' own rule allowing the service out, which the block rule must leave as it is.
                    fake.Firewall.Rules[$"Windows-{f.Service}"] = new FirewallRule($"Windows-{f.Service}", f.Service, f.Service, Outbound: true, Block: false, Enabled: true);
                    break;
                case DefenderExclusionOp:
                    // VALORANT where the Riot Client puts it, next to an exclusion of the user's that must stay.
                    fake.Registry.Set(RegHive.HKCU, DefenderExclusionHandler.ValorantUninstallKey, "InstallLocation", RegValue.String("C:/Riot Games/VALORANT/live"));
                    fake.Defender.Paths.Add(@"D:\Builds");
                    break;
                case OneDriveUninstallOp:
                    fake.OneDrive.Install();
                    break;
                case RegistryOp { Hive: RegHive.DefaultUser, Delete: true } r:
                    // An entry new accounts would get, which the tweak removes from the Default user's profile.
                    fake.Registry.Set(r.Hive, r.Path, r.Name, RegValue.String("from Windows"));
                    break;
                case NetAdapterPropertyOp n:
                    fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet", n.Keyword, "1", ["0", "1"]));
                    break;
                case RegistryFlagsOp r when fake.Registry.Get(r.Hive, r.Path, r.Name) is null:
                    var seeded = (r.Clear | 0x2) & ~r.Set;
                    fake.Registry.Set(r.Hive, r.Path, r.Name, RegValue.String(seeded.ToString(CultureInfo.InvariantCulture)));
                    break;
                case IniOp i:
                    // One account folder with another value, one where the key is missing.
                    fake.Ini.Set(i.Path.Replace("*", "account1", StringComparison.Ordinal), i.Section, i.Key, "other-" + i.Value);
                    fake.Ini.AddFile(i.Path.Replace("*", "account2", StringComparison.Ordinal));
                    break;
                case NvidiaSettingOp { App: { } app } n:
                    if (!fake.Nvidia.Profiles.Any(p => p.Apps.Contains(app)))
                        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile(app) { Apps = { app } });
                    var (setting, target) = NvidiaSettings.Resolve(n);
                    // A program tweak that asks for the driver default needs an existing override to be pending.
                    if (target == setting.Default)
                        fake.Nvidia.Global.User[setting.Id] = setting.Values.First(v => v.Value != target && !n.AlsoDone.Contains(v.Name)).Value;
                    break;
                case DisplayRefreshOp when fake.Displays.Screens.Count == 0:
                    // A 240 Hz monitor left at 60 Hz, one already at its top rate, and a virtual display the tweak leaves alone.
                    fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 120, 144, 239, 240]);
                    fake.Displays.Add("DELL AW2518HF", 1920, 1080, 240, [60, 144, 240]);
                    fake.Displays.Add("ParsecVDA", 1920, 1080, 60, [30, 60, 240], virtualDisplay: true);
                    break;
                case DriverUpdateOp d when DriverUpdates.Find(d.Driver) is { Undo: DriverUndo.RollBack } driver:
                    // The device on its maker's older package, and Windows Update offering the listed one. A driver that stays on
                    // undo has no device here, so it doesn't apply: undo couldn't put its old package back.
                    var inf = driver.InfNames[0];
                    var old = fake.Drivers.AddPackage(null, $"{inf}_amd64_old", inf, driver.HardwareId, driver.ClassName, driver.ClassGuid,
                        driver.Providers[0], "1.0.0.0", new(2022, 1, 19));
                    fake.Drivers.AddDevice($@"{driver.HardwareId}&SUBSYS_00000000&REV_00\1", old.Store.PublishedName);
                    fake.WindowsUpdate.AddOffer($"{inf}_amd64_new", inf, driver.HardwareId, driver.ClassName, driver.ClassGuid,
                        driver.Providers[0], driver.MinVersion, new(2025, 7, 14));
                    break;
            }
        }
        return fake;
    }

    /// <summary>
    /// Every piece of state, one line each, sorted, for before/after comparisons. Zeroframe's own files, such as the registry
    /// backups, aren't the PC's settings, so they aren't in it.
    /// </summary>
    public string Dump() => string.Join(Environment.NewLine, new[]
        {
            Registry.Dump(), Services.Dump(), Tasks.Dump(), Appx.Dump(), Features.Dump(), Power.Dump(),
            NetAdapters.Dump(), DevicePower.Dump(), Pointer.Dump(), Qos.Dump(), MemoryAgent.Dump(), Ini.Dump(), Nvidia.Dump(),
            PciDevices.Dump(), Displays.Dump(), Firewall.Dump(), Defender.Dump(), Drivers.Dump(), DriverCatalog.Dump(), DeviceControl.Dump(),
        }
        .SelectMany(lines => lines)
        .Order(StringComparer.Ordinal));
}

/// <summary>An unmanaged PC unless a test says otherwise; every call is counted.</summary>
internal sealed class FakeManagement : IManagement
{
    /// <summary>Enrolled in an MDM such as Intune.</summary>
    public bool Mdm { get; set; }
    /// <summary>Joined to Microsoft Entra.</summary>
    public bool Entra { get; set; }
    /// <summary>Joined to an Active Directory domain.</summary>
    public bool Domain { get; set; }
    /// <summary>Thrown by every call, as by an API that fails.</summary>
    public Exception? Failure { get; set; }
    public int Calls { get; private set; }

    public bool EnrolledInMdm() => Answer(Mdm);

    public bool JoinedToEntra() => Answer(Entra);

    public bool JoinedToDomain() => Answer(Domain);

    private bool Answer(bool value)
    {
        Calls++;
        return Failure is { } failure ? throw failure : value;
    }
}

/// <summary>
/// The registry backups' folders, in memory: each with the descriptor the Windows adapter makes it with, and the files written
/// into it. Like the adapter, a folder that exists is never written again, the file gets its name only once it is written
/// whole, a folder without it holds no backup, and removal deletes only the named file and what a died write of it left.
/// </summary>
internal sealed class FakeRegistryBackups : IRegistryBackups
{
    /// <summary>Where the folders would be on Windows.</summary>
    public const string Root = @"C:\ProgramData\Zeroframe\backups";

    private const string PartialSuffix = Platform.Windows.WindowsRegistryBackups.PartialSuffix;

    /// <param name="Security">The descriptor the folder was made with.</param>
    /// <param name="Files">By name: the bytes written.</param>
    public sealed record Folder(RawSecurityDescriptor Security, Dictionary<string, byte[]> Files);

    public Dictionary<string, Folder> Folders { get; } = new(StringComparer.Ordinal);

    /// <summary>Writing fails with this partway, as on a full disk: after the folder and part of the file were made.</summary>
    public Exception? Failure { get; set; }

    /// <summary>Replacing a file fails with this, as on a full disk: the file stays as it was.</summary>
    public Exception? ReplaceFailure { get; set; }

    public static string PathOf(string batchId) => System.IO.Path.Combine(Root, batchId);

    public string Write(string batchId, string fileName, byte[] content)
    {
        if (Folders.ContainsKey(batchId))
            throw new IOException($"{PathOf(batchId)} exists already.");
        var security = new RawSecurityDescriptor(Platform.Windows.WindowsRegistryBackups.Security().GetSecurityDescriptorBinaryForm(), 0);
        var files = new Dictionary<string, byte[]>(StringComparer.OrdinalIgnoreCase) { [fileName + PartialSuffix] = content[..(content.Length / 2)] };
        Folders[batchId] = new Folder(security, files);
        if (Failure is { } failure)
        {
            Folders.Remove(batchId);
            throw failure;
        }
        files.Remove(fileName + PartialSuffix);
        files[fileName] = content;
        return PathOf(batchId);
    }

    public string? Find(string batchId, string fileName) =>
        Folders.TryGetValue(batchId, out var folder) && folder.Files.ContainsKey(fileName) ? PathOf(batchId) : null;

    public byte[]? Read(string batchId, string fileName) =>
        Folders.TryGetValue(batchId, out var folder) && folder.Files.TryGetValue(fileName, out var content) ? content : null;

    public void Replace(string batchId, string fileName, byte[] content)
    {
        if (!Folders.TryGetValue(batchId, out var folder) || !folder.Files.ContainsKey(fileName))
            throw new IOException($@"{PathOf(batchId)}\{fileName} isn't a backup Zeroframe wrote.");
        if (ReplaceFailure is { } failure)
            throw failure;
        folder.Files[fileName] = content;
    }

    public void Remove(string batchId, string fileName)
    {
        if (!Folders.TryGetValue(batchId, out var folder))
            return;
        folder.Files.Remove(fileName);
        folder.Files.Remove(fileName + PartialSuffix);
        if (folder.Files.Count == 0)
            Folders.Remove(batchId);
    }

    /// <summary>The file Zeroframe wrote for the batch, as text.</summary>
    public string Text(string batchId) => System.Text.Encoding.Unicode.GetString(Folders[batchId].Files[RegistryBackup.FileName].AsSpan(2));
}

internal sealed class FakeRegistry : IRegistry
{
    private readonly HashSet<string> _keys = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, RegValue> _values = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Keys, by path in any hive, that reading throws for, as one whose ACL denies this user does.</summary>
    public HashSet<string> Unreadable { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Keys, by path in any hive, that deleting throws for, as one whose ACL denies deletion.</summary>
    public HashSet<string> Undeletable { get; } = new(StringComparer.OrdinalIgnoreCase);

    public bool KeyExists(RegHive hive, string path) => _keys.Contains(Readable(hive, path));

    public IReadOnlyList<string> SubKeyNames(RegHive hive, string path)
    {
        var prefix = Readable(hive, path) + @"\";
        return [.. _keys.Where(k => k.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) && !k.AsSpan(prefix.Length).Contains('\\'))
            .Select(k => k[prefix.Length..])];
    }

    public RegValue? Get(RegHive hive, string path, string name) => _values.GetValueOrDefault($"{Readable(hive, path)}|{name}");

    private string Readable(RegHive hive, string path) =>
        Unreadable.Contains(path) ? throw new System.Security.SecurityException("Requested registry access is not allowed.") : Key(hive, path);

    public void Set(RegHive hive, string path, string name, RegValue value)
    {
        if (hive == RegHive.DefaultUser && FailDefaultUserWrites is { } failure)
            throw new IOException(failure);
        CreateKey(hive, path);
        _values[ValueKey(hive, path, name)] = value;
    }

    /// <summary>Writing to the Default user's hive fails with this message, as when it can't be loaded once a run started.</summary>
    public string? FailDefaultUserWrites { get; set; }

    public void Delete(RegHive hive, string path, string name) => _values.Remove(ValueKey(hive, path, name));

    public void CreateKey(RegHive hive, string path)
    {
        for (var current = path; current.Length > 0; current = Parent(current))
            _keys.Add(Key(hive, current));
    }

    public bool DeleteKeyIfEmpty(RegHive hive, string path)
    {
        var key = Key(hive, path);
        if (!_keys.Contains(key))
            return true;
        if (Undeletable.Contains(path))
            throw new UnauthorizedAccessException($"Access to the registry key {path} is denied.");
        if (_keys.Any(k => k.StartsWith(key + @"\", StringComparison.OrdinalIgnoreCase)) ||
            _values.Keys.Any(v => v.StartsWith(key + "|", StringComparison.OrdinalIgnoreCase)))
            return false;
        _keys.Remove(key);
        return true;
    }

    /// <summary>Holds on the Default user's hive not yet released; Windows unloads the hive when the last one goes.</summary>
    public int DefaultUserHolds { get; private set; }

    /// <summary>The Default user's hive can't be loaded, as without admin.</summary>
    public bool DefaultUserLocked { get; set; }

    /// <summary>The Default user's hive can't be loaded although elevated: policy took SeBackupPrivilege from administrators.</summary>
    public bool DefaultUserPrivilegeRemoved { get; set; }

    public IDisposable Hold(RegHive hive)
    {
        if (hive != RegHive.DefaultUser)
            return new Released(() => { });
        DefaultUserHolds++;
        return new Released(() => DefaultUserHolds--);
    }

    private sealed class Released(Action release) : IDisposable
    {
        private Action? _release = release;

        public void Dispose()
        {
            _release?.Invoke();
            _release = null;
        }
    }

    public IEnumerable<string> Dump() =>
        _keys.Select(k => "key " + k).Concat(_values.Select(v => $"value {v.Key} = {v.Value.Kind} {v.Value.Display()}"));

    private string Key(RegHive hive, string path) =>
        hive != RegHive.DefaultUser ? $@"{hive}\{path}"
        : DefaultUserLocked ? throw new UnauthorizedAccessException("Loading the Default user's profile needs admin.")
        : DefaultUserPrivilegeRemoved ? throw new System.Security.AccessControl.PrivilegeNotHeldException("SeBackupPrivilege")
        : $@"{hive}\{path}";

    private string ValueKey(RegHive hive, string path, string name) => $"{Key(hive, path)}|{name}";

    private static string Parent(string path) => path.LastIndexOf('\\') is var i and >= 0 ? path[..i] : "";
}

internal sealed class FakeServices : IServices
{
    public Dictionary<string, ServiceState> State { get; } = new(StringComparer.OrdinalIgnoreCase);

    public int SetStartCalls { get; private set; }

    public ServiceState? Get(string name) => State.GetValueOrDefault(name);

    public void SetStart(string name, ServiceStart start)
    {
        SetStartCalls++;
        State[name] = Require(name) with { Start = start };
    }

    /// <summary>Service → services that depend on it.</summary>
    public Dictionary<string, string[]> Dependents { get; } = new(StringComparer.OrdinalIgnoreCase);

    // Like Windows, stopping a service stops its dependents too.
    public void Stop(string name)
    {
        foreach (var dependent in RunningDependents(name))
            State[dependent] = State[dependent] with { Running = false };
        State[name] = Require(name) with { Running = false };
    }

    public IReadOnlyList<string> RunningDependents(string name) =>
        Dependents.GetValueOrDefault(name, []).Where(d => State.GetValueOrDefault(d)?.Running == true).ToList();

    public void Start(string name)
    {
        var state = Require(name);
        if (state.Start == ServiceStart.Disabled)
            throw new InvalidOperationException($"{name} is disabled.");
        State[name] = state with { Running = true };
        Started?.Invoke(name);
    }

    /// <summary>Runs after a service started, as when its start takes a while.</summary>
    public Action<string>? Started { get; set; }

    public IEnumerable<string> Dump() => State.Select(s => $"service {s.Key} {s.Value.Start} running={s.Value.Running}");

    private ServiceState Require(string name) =>
        State.GetValueOrDefault(name) ?? throw new InvalidOperationException($"Service {name} is not installed.");
}

internal sealed class FakeTasks : IScheduledTasks
{
    public Dictionary<string, bool> Enabled { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Disabling this task fails, to test rollback.</summary>
    public string? FailToDisable { get; set; }

    public bool? GetEnabled(string path) => Enabled.TryGetValue(path, out var enabled) ? enabled : null;

    public void SetEnabled(string path, bool enabled)
    {
        if (!enabled && string.Equals(path, FailToDisable, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException($"Task Scheduler refused to disable {path}.");
        if (!Enabled.ContainsKey(path))
            throw new InvalidOperationException($"Task {path} not found.");
        Enabled[path] = enabled;
    }

    public IEnumerable<string> Dump() => Enabled.Select(t => $"task {t.Key} enabled={t.Value}");
}

internal sealed class FakeAppx : IAppx
{
    private readonly List<AppxPackage> _removed = [];

    public List<AppxPackage> Installed { get; } = [];

    public List<ProvisionedAppx> Provisioned { get; } = [];

    /// <summary>Windows deleted the removed packages' files, so they can't be registered again.</summary>
    public bool FilesDeleted { get; set; }

    public static AppxPackage Package(string name, bool nonRemovable = false, string? displayName = null, bool framework = false,
        bool systemSigned = false) => new(
        name,
        $"{name}_1.0.0.0_x64__8wekyb3d8bbwe",
        $"{name}_8wekyb3d8bbwe",
        $@"C:\Program Files\WindowsApps\{name}_1.0.0.0_x64__8wekyb3d8bbwe",
        nonRemovable,
        displayName,
        framework,
        systemSigned);

    public static ProvisionedAppx Provisioning(string name) => new(name, $"{name}_1.0.0.0_neutral_~_8wekyb3d8bbwe");

    public IReadOnlyList<AppxPackage> GetInstalled(string name) =>
        Installed.Where(p => p.Name.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();

    public IReadOnlyList<ProvisionedAppx>? GetProvisioned(string name) =>
        Provisioned.Where(p => p.DisplayName.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();

    public IReadOnlyList<AppxPackage> ListInstalled() => [.. Installed];

    public IReadOnlyList<ProvisionedAppx>? ListProvisioned() => [.. Provisioned];

    public void Remove(AppxPackage package)
    {
        if (!Installed.Remove(package))
            throw new InvalidOperationException($"{package.FullName} is not installed.");
        _removed.Add(package);
    }

    public void RemoveProvisioned(ProvisionedAppx package) => Provisioned.Remove(package);

    public bool Register(string installLocation)
    {
        var package = _removed.FindLast(p => p.InstallLocation == installLocation);
        if (package is null || FilesDeleted)
            return false;
        _removed.Remove(package);
        Installed.Add(package);
        return true;
    }

    public IEnumerable<string> Dump() =>
        Installed.Select(p => $"appx {p.FullName}").Concat(Provisioned.Select(p => $"provisioned {p.PackageName}"));
}

internal sealed class FakeFeatures : IOptionalFeatures
{
    public Dictionary<string, FeatureState> State { get; } = new(StringComparer.OrdinalIgnoreCase);

    public FeatureState Get(string name) => State.GetValueOrDefault(name, FeatureState.Absent);

    public void Set(string name, bool enabled)
    {
        if (!State.ContainsKey(name))
            throw new InvalidOperationException($"Feature {name} is not present.");
        State[name] = enabled ? FeatureState.Enabled : FeatureState.Disabled;
    }

    public IEnumerable<string> Dump() => State.Select(f => $"feature {f.Key} {f.Value}");
}

internal sealed class FakePower : IPower
{
    private readonly Dictionary<Guid, Dictionary<(Guid Subgroup, Guid Setting, bool Ac), uint>> _schemes = [];
    private readonly Dictionary<Guid, string> _names = [];
    private readonly Dictionary<Guid, string> _descriptions = [];

    public Guid Active { get; set; }

    /// <summary>
    /// The processor values every inbox plan has (read with powercfg /qh from High performance and Balanced on Windows 11
    /// 26H2), so a rule reading them doesn't see 0 where Windows has a value: boost Aggressive, maximum state 100 %, no
    /// frequency cap, idle states on; maximum state 100 % and no frequency cap for efficiency classes 1 and 2 too.
    /// </summary>
    public static readonly (Guid Setting, uint Value)[] InboxProcessor =
    [
        (PowerSettings.BoostMode, 2), (PowerSettings.MaxState, 100), (PowerSettings.MaxFrequency, 0), (PowerSettings.IdleDisable, 0),
        (PowerSettings.MaxStates[1], 100), (PowerSettings.MaxStates[2], 100), (PowerSettings.MaxFrequencies[1], 0), (PowerSettings.MaxFrequencies[2], 0),
    ];

    public void AddScheme(Guid scheme)
    {
        _schemes[scheme] = [];
        foreach (var (setting, value) in InboxProcessor)
            foreach (var ac in new[] { true, false })
                _schemes[scheme][(PowerSettings.ProcessorSubgroup, setting, ac)] = value;
    }

    public bool SchemeExists(Guid scheme) => _schemes.ContainsKey(scheme);

    /// <summary>A copy keeps its source's description unless it is given one, as powercfg /duplicatescheme and /changename do.</summary>
    public void DuplicateScheme(Guid source, Guid destination, string name, string? description)
    {
        if (!_schemes.TryGetValue(source, out var values) || _schemes.ContainsKey(destination))
            throw new InvalidOperationException("Can't duplicate the power scheme.");
        _schemes[destination] = new(values);
        _names[destination] = name;
        _descriptions[destination] = description ?? _descriptions.GetValueOrDefault(source, "");
    }

    public string? ReadDescription(Guid scheme) => SchemeExists(scheme) ? _descriptions.GetValueOrDefault(scheme, "") : null;

    /// <summary>Changes a plan's description, as powercfg /changename does.</summary>
    public void SetDescription(Guid scheme, string description) =>
        _descriptions[scheme] = SchemeExists(scheme) ? description : throw new InvalidOperationException($"No scheme {scheme}.");

    public void DeleteScheme(Guid scheme)
    {
        if (scheme == Active)
            throw new InvalidOperationException("Windows refuses to delete the active scheme.");
        _schemes.Remove(scheme);
        _names.Remove(scheme);
        _descriptions.Remove(scheme);
    }

    public Guid GetActive() => Active;

    public void SetActive(Guid scheme) =>
        Active = SchemeExists(scheme) ? scheme : throw new InvalidOperationException($"No scheme {scheme}.");

    /// <summary>Settings this PC doesn't have: reading one in a plan that exists throws, as Windows' error 2 does.</summary>
    public HashSet<(Guid Subgroup, Guid Setting)> Missing { get; } = [];

    public uint? Read(Guid scheme, Guid subgroup, Guid setting, bool ac) =>
        !_schemes.TryGetValue(scheme, out var values) ? null
        : Missing.Contains((subgroup, setting)) ? throw new PowerSettingMissingException(subgroup, setting)
        : values.GetValueOrDefault((subgroup, setting, ac));

    public void Write(Guid scheme, Guid subgroup, Guid setting, bool ac, uint value)
    {
        if (!_schemes.TryGetValue(scheme, out var values))
            throw new InvalidOperationException($"No scheme {scheme}.");
        values[(subgroup, setting, ac)] = value;
    }

    /// <summary>Windows' default: the hibernation file exists.</summary>
    public bool Hibernation { get; set; } = true;

    public int HibernationCalls { get; private set; }

    public bool HibernationEnabled() => Hibernation;

    public void SetHibernation(bool enabled)
    {
        HibernationCalls++;
        Hibernation = enabled;
    }

    public IEnumerable<string> Dump() =>
        _schemes.SelectMany(s => s.Value.Select(v => $"power {s.Key} {v.Key.Subgroup} {v.Key.Setting} ac={v.Key.Ac} = {v.Value}")
                .Append($"power scheme {s.Key} {_names.GetValueOrDefault(s.Key)}: {_descriptions.GetValueOrDefault(s.Key)}"))
            .Append($"power active {Active}")
            .Append($"power hibernation={Hibernation}");
}

internal sealed class FakeNetAdapters : INetAdapters
{
    public List<NetAdapterProperty> Properties { get; } = [];

    public IReadOnlyList<NetAdapterProperty> Get(string keyword) =>
        Properties.Where(p => p.Keyword.Equals(keyword, StringComparison.OrdinalIgnoreCase)).ToList();

    public void Set(string adapter, string keyword, string value)
    {
        var index = Properties.FindIndex(p => p.Adapter == adapter && p.Keyword.Equals(keyword, StringComparison.OrdinalIgnoreCase));
        if (index < 0)
            throw new InvalidOperationException($"{adapter} has no property {keyword}.");
        Properties[index] = Properties[index] with { Value = value };
    }

    /// <summary>How many times what was read was forgotten; the fake reads its properties fresh every time.</summary>
    public int Refreshes { get; private set; }

    public void Refresh() => Refreshes++;

    public IEnumerable<string> Dump() => Properties.Select(p => $"nic {p.Adapter} {p.Keyword} = {p.Value}");
}

internal sealed class FakeDevicePower : IDevicePower
{
    public Dictionary<string, bool> Enabled { get; } = new(StringComparer.OrdinalIgnoreCase);

    public IReadOnlyList<DevicePowerEntry> List() => Enabled.Select(d => new DevicePowerEntry(d.Key, d.Value)).ToList();

    public void Set(string instanceName, bool enabled) => Enabled[instanceName] = enabled;

    public IEnumerable<string> Dump() => Enabled.Select(d => $"device {d.Key} power-off={d.Value}");
}

/// <summary>
/// PCI devices whose MSI keys and value change like the registry's: setting the value creates its keys, deleting it
/// leaves them, and either stamps the key's last write time. Unplugged devices keep their settings, as Windows keeps them
/// until a device is uninstalled. Installing a driver moves the device's install date.
/// </summary>
internal sealed class FakePciDevices : IPciDevices
{
    /// <summary>When the devices were installed, and the drivers of devices added with their MSI keys wrote them.</summary>
    public static readonly DateTimeOffset DriversInstalled = DateTimeOffset.UtcNow.AddDays(-30);

    private readonly Dictionary<string, DateTimeOffset> _written = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, DateTimeOffset> _installed = new(StringComparer.OrdinalIgnoreCase);

    public List<PciDevice> Devices { get; } = [];

    /// <summary>Devices whose MSI keys Windows refuses to change.</summary>
    public HashSet<string> Locked { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Devices for which Windows doesn't report an install date.</summary>
    public HashSet<string> NoInstallDate { get; } = new(StringComparer.OrdinalIgnoreCase);

    public List<PciDevice> Unplugged { get; } = [];

    /// <summary>Devices whose MessageSignaledInterruptProperties key also holds another value (MessageNumberLimit).</summary>
    public HashSet<string> OtherValues { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Devices whose Interrupt Management key also holds other subkeys (Affinity Policy, which Windows adds).</summary>
    public HashSet<string> OtherSubKeys { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Adds a device on a line-based interrupt, or on MSI when <paramref name="msiSupported"/> is 1.</summary>
    public PciDevice Add(string name, ushort? classCode, PciInterruptSupport supports, uint? msiSupported = null,
        MsiKeys keys = MsiKeys.HardwareKey, string? driver = "driver.inf 1.0", uint? problem = null)
    {
        var device = new PciDevice($@"PCI\VEN_{name.Replace(' ', '_')}\1", name, classCode, supports, driver, msiSupported, keys,
            Messages: msiSupported == 1 ? 1 : 0, Lines: msiSupported == 1 ? [] : [(uint)(16 + Devices.Count)], problem);
        Devices.Add(device);
        if (keys == MsiKeys.Properties)
            _written[device.InstanceId] = DriversInstalled;
        return device;
    }

    /// <summary>Installs another driver at <paramref name="at"/>; its INF writes MSISupported then when it sets one.</summary>
    public void InstallDriver(string instanceId, string driver, DateTimeOffset at, uint? msiSupported = null)
    {
        Update(instanceId, d => d with { Driver = driver, MsiSupported = msiSupported ?? d.MsiSupported, Keys = msiSupported is null ? d.Keys : MsiKeys.Properties });
        _installed[instanceId] = at;
        if (msiSupported is not null)
            _written[instanceId] = at;
    }

    /// <summary>Uninstalls the device, which deletes its settings, and installs it again with the same driver.</summary>
    public void Reinstall(string instanceId, DateTimeOffset at)
    {
        Update(instanceId, d => d with { MsiSupported = null, Keys = MsiKeys.HardwareKey });
        _installed[instanceId] = at;
        _written.Remove(instanceId);
    }

    /// <summary>Writes the MSI key without changing the value, as a late write or a Windows upgrade copying settings may.</summary>
    public void Rewrite(string instanceId, DateTimeOffset at) => _written[instanceId] = at;

    public PciDevice Get(string instanceId) => Find(instanceId) is (var list, var i) ? list[i] : throw new InvalidOperationException($"No device {instanceId}.");

    public void Unplug(string instanceId)
    {
        Unplugged.Add(Get(instanceId));
        Devices.RemoveAll(d => d.InstanceId.Equals(instanceId, StringComparison.OrdinalIgnoreCase));
    }

    public void PlugIn(string instanceId)
    {
        Devices.Add(Get(instanceId));
        Unplugged.RemoveAll(d => d.InstanceId.Equals(instanceId, StringComparison.OrdinalIgnoreCase));
    }

    public IReadOnlyList<PciDevice> List() => Devices.ToList();

    public MsiSetting? GetMsiSupported(string instanceId) =>
        Find(instanceId) is (var list, var i) && list[i].MsiSupported is { } value
            ? new MsiSetting(value, _written.GetValueOrDefault(instanceId, DriversInstalled),
                NoInstallDate.Contains(instanceId) ? null : _installed.GetValueOrDefault(instanceId, DriversInstalled))
            : null;

    public MsiKeys GetMsiKeys(string instanceId) => Find(instanceId) is (var list, var i) ? list[i].Keys : MsiKeys.None;

    /// <summary>Runs first on each change of a device's MSI setting, e.g. to have Windows refuse the next one.</summary>
    public Action<string>? Setting { get; set; }

    public void SetMsiSupported(string instanceId, uint? value)
    {
        Setting?.Invoke(instanceId);
        RefuseLocked(instanceId);
        Update(instanceId, d => d with { MsiSupported = value, Keys = value is null ? d.Keys : MsiKeys.Properties });
        if (Get(instanceId).Keys == MsiKeys.Properties)
            _written[instanceId] = DateTimeOffset.UtcNow;
    }

    /// <summary>Runs first on each deletion of a device's empty MSI keys, e.g. to have Windows refuse it.</summary>
    public Action<string>? Pruning { get; set; }

    public void DeleteEmptyKeys(string instanceId, MsiKeys keep)
    {
        if (Find(instanceId) is null)
            return;
        Pruning?.Invoke(instanceId);
        RefuseLocked(instanceId);
        Update(instanceId, device => WithoutEmptyKeys(instanceId, device, keep));
    }

    private void RefuseLocked(string instanceId)
    {
        if (Locked.Contains(instanceId))
            throw new UnauthorizedAccessException($"Windows refused to change {instanceId}'s settings.");
    }

    private PciDevice WithoutEmptyKeys(string instanceId, PciDevice device, MsiKeys keep)
    {
        if (device.Keys == MsiKeys.Properties && keep < MsiKeys.Properties && device.MsiSupported is null && !OtherValues.Contains(instanceId))
            device = device with { Keys = MsiKeys.InterruptManagement };
        if (device.Keys == MsiKeys.InterruptManagement && keep < MsiKeys.InterruptManagement && !OtherSubKeys.Contains(instanceId))
            device = device with { Keys = MsiKeys.HardwareKey };
        return device;
    }

    public IEnumerable<string> Dump() =>
        Devices.Select(d => Line(d, "")).Concat(Unplugged.Select(d => Line(d, " unplugged")));

    private static string Line(PciDevice d, string state) =>
        $"pci {d.InstanceId}{state} class={d.ClassCode:X4} driver={d.Driver} msi={d.MsiSupported?.ToString(CultureInfo.InvariantCulture) ?? "absent"} keys={d.Keys}";

    private void Update(string instanceId, Func<PciDevice, PciDevice> change)
    {
        var (list, i) = Find(instanceId) ?? throw new InvalidOperationException($"Device {instanceId} isn't installed.");
        list[i] = change(list[i]);
    }

    private (List<PciDevice> List, int Index)? Find(string instanceId)
    {
        foreach (var list in new[] { Devices, Unplugged })
        {
            var i = list.FindIndex(d => d.InstanceId.Equals(instanceId, StringComparison.OrdinalIgnoreCase));
            if (i >= 0)
                return (list, i);
        }
        return null;
    }
}

/// <summary>Monitors on the desktop. Like Windows, a rate change keeps the mode and only accepts a rate the monitor lists.</summary>
internal sealed class FakeDisplays : IDisplays
{
    public List<ActiveDisplay> Screens { get; } = [];

    /// <summary>Adds a monitor as the next GDI screen, with a device path made from its name.</summary>
    public ActiveDisplay Add(string name, uint width, uint height, uint hz, uint[] rates, bool virtualDisplay = false)
    {
        var display = new ActiveDisplay($@"\\?\DISPLAY#{name.Replace(' ', '_')}#1", $@"\\.\DISPLAY{Screens.Count + 1}", name, virtualDisplay,
            width, height, hz, rates);
        Screens.Add(display);
        return display;
    }

    public ActiveDisplay Get(string id) => Screens.Single(d => d.Id == id);

    public IReadOnlyList<ActiveDisplay> List() => Screens.ToList();

    public void SetRefreshRate(ActiveDisplay display, uint hz)
    {
        var i = Screens.FindIndex(d => d.Id.Equals(display.Id, StringComparison.OrdinalIgnoreCase)
            && d.Device.Equals(display.Device, StringComparison.OrdinalIgnoreCase));
        if (i < 0)
            throw new InvalidOperationException($"{display.Name} isn't on the desktop.");
        if (!Screens[i].Rates.Contains(hz))
            throw new InvalidOperationException($"{display.Name} doesn't offer {hz} Hz at {Screens[i].Width}x{Screens[i].Height}.");
        Screens[i] = Screens[i] with { Hz = hz };
    }

    public IEnumerable<string> Dump() => Screens.Select(d => $"display {d.Id} {d.Device} {d.Width}x{d.Height} {d.Hz} Hz");
}

internal sealed class FakeRestorePoints : IRestorePoints
{
    public List<string> Created { get; } = [];

    public string? Failure { get; set; }

    /// <summary>Runs first, e.g. to hold an apply run open.</summary>
    public Action? Creating { get; set; }

    public void Create(string description)
    {
        Creating?.Invoke();
        if (Failure is not null)
            throw new InvalidOperationException(Failure);
        Created.Add(description);
    }
}

internal sealed class FakePointer : IPointer
{
    public PointerState State { get; set; } = new([6, 10, 1], 6);

    public PointerState Get() => State with { Mouse = [.. State.Mouse] };

    public void Set(PointerState state) => State = state with { Mouse = [.. state.Mouse] };

    public IEnumerable<string> Dump() => [$"pointer mouse={string.Join(",", State.Mouse)} speed={State.Speed}"];
}

internal sealed class FakeQos : IQosPolicies
{
    public Dictionary<string, QosPolicy> Policies { get; } = new(StringComparer.OrdinalIgnoreCase);

    public QosPolicy? Get(string name) => Policies.GetValueOrDefault(name);

    public void Create(QosPolicy policy)
    {
        if (!Policies.TryAdd(policy.Name, policy))
            throw new InvalidOperationException($"Policy {policy.Name} exists.");
    }

    public void Remove(string name) => Policies.Remove(name);

    public IEnumerable<string> Dump() => Policies.Values.Select(p => $"qos {p}");
}

/// <summary>Windows Firewall's local store, where like in Windows a name belongs to one rule.</summary>
internal sealed class FakeFirewall : IFirewallRules
{
    public Dictionary<string, FirewallRule> Rules { get; } = new(StringComparer.OrdinalIgnoreCase);

    public FirewallRule? Get(string name) => Rules.GetValueOrDefault(name);

    public void Create(FirewallRule rule)
    {
        if (!Rules.TryAdd(rule.Name, rule))
            throw new InvalidOperationException($"A rule named {rule.Name} exists.");
    }

    public void Remove(string name) => Rules.Remove(name);

    public IEnumerable<string> Dump() => Rules.Values.Select(r => $"firewall {r}");
}

/// <summary>Defender's path exclusions, kept as given, like Get-MpPreference lists them.</summary>
internal sealed class FakeDefender : IDefenderExclusions
{
    public List<string> Paths { get; } = [];
    /// <summary>False drops added paths, as organization policy that keeps local exclusions out does.</summary>
    public bool Keeps { get; set; } = true;
    public bool Admin { get; set; } = true;

    public IReadOnlyList<string> GetPaths() =>
        Admin ? [.. Paths] : throw new UnauthorizedAccessException("Defender shows its exclusions only to admins.");

    public void AddPath(string path)
    {
        if (Keeps && !Paths.Contains(path, StringComparer.OrdinalIgnoreCase))
            Paths.Add(path);
    }

    public void RemovePath(string path) => Paths.RemoveAll(p => p.Equals(path, StringComparison.OrdinalIgnoreCase));

    public IEnumerable<string> Dump() => Paths.Select(p => $"defender exclusion {p}");
}

/// <summary>
/// Windows' OneDriveSetup.exe. OneDrive, once installed for the signed-in user, is its Uninstall entry and the Run entry
/// that starts it, both in the fake registry.
/// </summary>
internal sealed class FakeOneDriveSetup(FakeRegistry registry) : IOneDriveSetup
{
    public const string UninstallKey = OneDriveHandler.UninstallRoot + @"\OneDriveSetup.exe";
    private const string OneDriveExe = @"C:\Users\u\AppData\Local\Microsoft\OneDrive\OneDrive.exe";

    /// <summary>False when Windows has no OneDriveSetup.exe.</summary>
    public bool Present { get; set; } = true;

    public int Uninstalls { get; private set; }

    /// <summary>OneDrive as its setup leaves it for the user.</summary>
    public void Install()
    {
        registry.Set(RegHive.HKCU, UninstallKey, "DisplayName", RegValue.String(OneDriveHandler.DisplayName));
        registry.Set(RegHive.HKCU, UninstallKey, "UninstallString", RegValue.String(@"C:\Users\u\AppData\Local\Microsoft\OneDrive\25.1\OneDriveSetup.exe /uninstall"));
        registry.Set(RegHive.HKCU, OneDriveHandler.RunKey, "OneDrive", RegValue.String($"\"{OneDriveExe}\" /background"));
    }

    public string? Find() => Present ? @"C:\Windows\System32\OneDriveSetup.exe" : null;

    public void Uninstall()
    {
        Uninstalls++;
        foreach (var name in new[] { "DisplayName", "UninstallString" })
            registry.Delete(RegHive.HKCU, UninstallKey, name);
        registry.DeleteKeyIfEmpty(RegHive.HKCU, UninstallKey);
        registry.Delete(RegHive.HKCU, OneDriveHandler.RunKey, "OneDrive");
    }

    // Windows runs it at the next sign-in; the fake signs in at once.
    public void InstallAtNextSignIn()
    {
        if (!Present)
            throw new FileNotFoundException("Windows has no OneDriveSetup.exe.");
        Install();
    }
}

internal sealed class FakeMemoryAgent : IMemoryAgent
{
    public bool Compression { get; set; } = true;

    public bool GetMemoryCompression() => Compression;

    public void SetMemoryCompression(bool enabled) => Compression = enabled;

    /// <summary>The Memory Compression process' working set; null while it doesn't run. Tweaks only read it, so Dump leaves it out.</summary>
    public ulong? Compressed { get; set; }

    public ulong? CompressedBytes() => Compressed;

    public IEnumerable<string> Dump() => [$"memory compression={Compression}"];
}

internal sealed class FakeIniFiles : IIniFiles
{
    /// <summary>File path → "section|key" → value.</summary>
    public Dictionary<string, Dictionary<string, string>> Files { get; } = new(StringComparer.OrdinalIgnoreCase);

    public void AddFile(string path) => Files.TryAdd(path, new(StringComparer.OrdinalIgnoreCase));

    // Patterns stay unexpanded here: tests key files by the pattern with "*" filled in.
    public IReadOnlyList<string> Find(string pattern)
    {
        var regex = new Regex("^" + Regex.Escape(pattern).Replace(@"\*", @"[^\\]+", StringComparison.Ordinal) + "$", RegexOptions.IgnoreCase);
        return Files.Keys.Where(f => regex.IsMatch(f)).Order(StringComparer.OrdinalIgnoreCase).ToList();
    }

    public string? Get(string path, string section, string key) => Require(path).GetValueOrDefault($"{section}|{key}");

    public void Set(string path, string section, string key, string? value)
    {
        AddFile(path);
        if (value is null)
            Files[path].Remove($"{section}|{key}");
        else
            Files[path][$"{section}|{key}"] = value;
    }

    public IEnumerable<string> Dump() =>
        Files.SelectMany(f => f.Value.Select(v => $"ini {f.Key} {v.Key} = {v.Value}").Append($"ini file {f.Key}"));

    private Dictionary<string, string> Require(string path) =>
        Files.GetValueOrDefault(path) ?? throw new FileNotFoundException("No such file.", path);
}

internal sealed class FakeProcesses : IProcesses
{
    public HashSet<string> Running { get; } = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Thrown instead of an answer, as when Windows cannot list the running programs.</summary>
    public Exception? Failure { get; set; }

    public bool IsRunning(string name) => Failure is { } failure ? throw failure : Running.Contains(name);
}

/// <summary>The user's Explorer, which comes back at once unless told otherwise.</summary>
internal sealed class FakeShell : IShell
{
    public ShellRestart Outcome { get; set; } = ShellRestart.Restarted;

    /// <summary>Thrown instead, as when Windows won't end Explorer.</summary>
    public string? Failure { get; set; }

    /// <summary>How many times Explorer was asked to restart.</summary>
    public int Restarts { get; private set; }

    public ShellRestart RestartExplorer()
    {
        Restarts++;
        return Failure is null ? Outcome : throw new InvalidOperationException(Failure);
    }
}

/// <summary>
/// Profiles hold NVIDIA's shipped values and user values. A program takes what its profile lacks from the selected global
/// profile, then from the base profile, as <see cref="NvidiaAudit.EffectiveValue"/> reads a snapshot.
/// </summary>
internal sealed class FakeNvidia : INvidiaProfiles
{
    internal sealed class FakeProfile(string name, bool predefined = false)
    {
        public string Name { get; } = name;
        public bool Predefined { get; } = predefined;
        public bool ApplicationPredefined { get; set; }
        public HashSet<string> PredefinedApplications { get; } = new(StringComparer.OrdinalIgnoreCase);
        /// <summary>Each program of <see cref="Apps"/> has a condition, which a snapshot shows as a find file.</summary>
        public bool Qualified { get; set; }
        public bool IsSelectedGlobal { get; set; }
        /// <summary>Programs that the profile lists by their name alone.</summary>
        public HashSet<string> Apps { get; } = new(StringComparer.OrdinalIgnoreCase);
        /// <summary>Programs with each field, listed after <see cref="Apps"/>; a name can occur more than once.</summary>
        public List<NvidiaProgram> Programs { get; } = [];
        public Dictionary<uint, uint> Shipped { get; } = [];
        public Dictionary<uint, uint> User { get; } = [];
        /// <summary>NVIDIA's values of the other setting types. DWORD values go in <see cref="Shipped"/>.</summary>
        public Dictionary<uint, NvidiaTypedValue> ShippedTyped { get; } = [];
        /// <summary>User values of the other setting types. DWORD values go in <see cref="User"/>.</summary>
        public Dictionary<uint, NvidiaTypedValue> UserTyped { get; } = [];

        /// <summary>The programs as the driver lists them: <see cref="Apps"/>, then <see cref="Programs"/>.</summary>
        public IReadOnlyList<NvidiaProgram> Listed() =>
        [
            .. Apps.Select(app => new NvidiaProgram(app, Predefined: ApplicationPredefined || PredefinedApplications.Contains(app),
                FindFile: Qualified ? "condition.dat" : "")),
            .. Programs,
        ];

        /// <summary>How many settings the driver counts for the profile (<see cref="NvidiaProfile.Settings"/>), without their values.</summary>
        public int SettingCount() => SettingIds().Count();

        /// <summary>The settings as the driver lists them, in ID order.</summary>
        public IReadOnlyList<NvidiaStoredSetting> Stored() =>
        [
            .. SettingIds().Order().Select(id =>
            {
                var user = Value(User, UserTyped, id);
                var shipped = Value(Shipped, ShippedTyped, id);
                return new NvidiaStoredSetting(id, NvidiaSettings.All.FirstOrDefault(s => s.Id == id)?.Label ?? "", (user ?? shipped)!,
                    UserValue: user is not null, shipped);
            }),
        ];

        /// <summary>The ID of each setting that the profile stores, NVIDIA's or the user's, once.</summary>
        private IEnumerable<uint> SettingIds() => Shipped.Keys.Concat(User.Keys).Concat(ShippedTyped.Keys).Concat(UserTyped.Keys).Distinct();

        // UpdateApp writes and removes DWORD values in User, so a DWORD value goes in Shipped or User, and the typed
        // dictionaries hold the other types.
        private static NvidiaTypedValue? Value(Dictionary<uint, uint> dwords, Dictionary<uint, NvidiaTypedValue> others, uint id)
        {
            var dword = dwords.TryGetValue(id, out var number);
            if (others.TryGetValue(id, out var other))
                return dword || other is NvidiaTypedValue.Dword
                    ? throw new InvalidOperationException($"Give the DWORD value of setting 0x{id:X8} in Shipped or User only.")
                    : other;
            return dword ? new NvidiaTypedValue.Dword(number) : null;
        }
    }

    public bool Available { get; set; } = true;

    /// <summary>The version that a snapshot gives; null for a driver that does not give it.</summary>
    public string? DriverVersion { get; set; } = "610.88";

    /// <summary>
    /// The default of the driver for each setting that it knows, at the defaults of NVIDIA's header: Zeroframe's list and Max Frame
    /// Rate (FRL_FPS), as driver 610.88 gives them. That driver does not know SILK Smoothness.
    /// </summary>
    public Dictionary<uint, NvidiaTypedValue> Defaults { get; } =
        NvidiaSettings.All.Select(s => (s.Id, s.Default)).Append((Id: 0x10835002u, Default: 0u))
            .ToDictionary(s => s.Id, NvidiaTypedValue (s) => new NvidiaTypedValue.Dword(s.Default));

    public List<FakeProfile> Profiles { get; } = [new("Base Profile", predefined: true)];

    public FakeProfile Global => Profiles[0];

    /// <summary>
    /// Runs when a writing session (<see cref="UpdateApp"/>) starts, before it reads the profile: another tool that saves
    /// after an earlier read, such as Capture's.
    /// </summary>
    public Action? SessionOpening { get; set; }

    /// <summary>Runs in a writing session after its check and the caller's step, right before it writes.</summary>
    public Action? Writing { get; set; }

    /// <summary>Runs when <see cref="ReadApp"/> starts, with the program: a test throws from it to make the read fail.</summary>
    public Action<string>? ReadingApp { get; set; }

    public bool IsAvailable() => Available;

    public NvidiaAppSetting ReadApp(string app, uint setting)
    {
        ReadingApp?.Invoke(app);
        return new(Dedicated(app).Target, Effective(app, setting));
    }

    public void UpdateApp(string app, uint setting, NvidiaAppTarget target, uint? expected, uint? value, bool restoring, Action beforeWrite)
    {
        SessionOpening?.Invoke();
        var (p, current) = Dedicated(app);
        if (!NvidiaAppSafety.NeedsWrite(app, new(current, Effective(app, setting)), target, expected, value, restoring))
            return;
        try
        {
            beforeWrite();
        }
        catch (InvalidOperationException error)
        {
            throw new NvidiaProfileRefusedException(error.Message);
        }
        Writing?.Invoke();
        if (value is { } number)
            p.User[setting] = number;
        else
            p.User.Remove(setting);
    }

    /// <summary>How many snapshots the fake gave: each is one read of the whole settings database.</summary>
    public int Snapshots { get; private set; }

    public NvidiaSnapshot Snapshot(IReadOnlyCollection<string> programs, IReadOnlyCollection<uint> settings, bool customized)
    {
        Snapshots++;
        if (!Available)
            throw new InvalidOperationException("No NVIDIA driver.");
        var read = Profiles.ToDictionary(p => p, p => new NvidiaSnapshotProfile(p.Name, p.Predefined, p.Listed(), p.Stored()));
        var baseProfile = read[Global];
        var global = Profiles.FirstOrDefault(p => p.IsSelectedGlobal) is { } preset ? read[preset] : baseProfile;
        var lookups = programs.Select(program =>
        {
            var found = Profiles.SelectMany(p => read[p].Programs.Where(entry => NvidiaProfileRead.Binds(entry, program))
                .Select(entry => (Profile: p, Binding: new NvidiaBinding(p.Name, entry)))).ToList();
            // As Dedicated: the driver's lookup of the bare name gives the one profile that lists the file name.
            var listing = found.Select(f => f.Profile).Distinct().ToList();
            return NvidiaProfileRead.Lookup(program, [.. found.Select(f => f.Binding)],
                binding => read[found.First(f => ReferenceEquals(f.Binding, binding)).Profile],
                () => listing is [var only] ? read[only] : null);
        }).ToList();
        var defaults = settings.Distinct().Where(Defaults.ContainsKey).ToDictionary(id => id, id => Defaults[id]);
        IReadOnlyList<NvidiaSnapshotProfile> changed = customized ? [.. Profiles.Select(p => read[p]).Where(NvidiaProfileRead.IsCustomized)] : [];
        return new NvidiaSnapshot(DriverVersion, baseProfile, global, lookups, defaults, changed);
    }

    private (FakeProfile Profile, NvidiaAppTarget Target) Dedicated(string app)
    {
        if (!Available)
            throw NvidiaAppSafety.Refuse(app, "no NVIDIA driver");
        var options = Profiles.Where(p => p.Listed().Any(entry => NvidiaProfileRead.Binds(entry, app))).ToArray();
        if (options.Length == 0)
            throw NvidiaAppSafety.Refuse(app, "no dedicated existing profile was found");
        if (options.Length != 1)
            throw NvidiaAppSafety.Refuse(app, "the driver returned an ambiguous executable");
        var p = options[0];
        if (p == Global || p.IsSelectedGlobal)
            throw NvidiaAppSafety.Refuse(app, "the executable is bound to a global profile");
        var listed = p.Listed();
        if (!listed.Any(entry => entry.Name.Equals(app, StringComparison.OrdinalIgnoreCase))
            || Profiles.Count(x => x.Name.Equals(p.Name, StringComparison.OrdinalIgnoreCase)) != 1)
            throw NvidiaAppSafety.Refuse(app, "the executable binding is not an unqualified, dedicated program");

        var profile = new NvidiaProfile(p.Name, p.Predefined, p.SettingCount(), listed.Count);
        var bindings = listed.Select(entry => new NvidiaAppSafety.Binding(entry.Name,
            entry.Simple && entry.Name.Equals(Path.GetFileName(entry.Name), StringComparison.Ordinal), entry.Predefined)).ToArray();
        var others = Profiles.Where(x => x != p).SelectMany(x => x.Listed())
            .Select(entry => Path.GetFileName(entry.Name)!).ToHashSet(StringComparer.OrdinalIgnoreCase);
        return (p, NvidiaAppSafety.Certify(app, profile, bindings, others));
    }

    public IEnumerable<string> Dump() => Profiles.SelectMany(p =>
        p.Shipped.Select(s => $"nvidia {p.Name} shipped {s.Key:X8} = {s.Value}")
            .Concat(p.User.Select(s => $"nvidia {p.Name} user {s.Key:X8} = {s.Value}"))
            .Concat(p.ShippedTyped.Select(s => $"nvidia {p.Name} shipped {s.Key:X8} = {s.Value}"))
            .Concat(p.UserTyped.Select(s => $"nvidia {p.Name} user {s.Key:X8} = {s.Value}"))
            .Append($"nvidia profile {p.Name} apps={string.Join(",", p.Apps.Order(StringComparer.OrdinalIgnoreCase))}")
            .Concat(p.Programs.Select(program => $"nvidia profile {p.Name} program {program}")));

    /// <summary>The value that the driver applies to the program, as the audit reads it from a snapshot.</summary>
    private NvidiaSettingValue? Effective(string app, uint setting) =>
        NvidiaAudit.EffectiveValue(Snapshot([app], [setting], customized: false), app, setting);
}
