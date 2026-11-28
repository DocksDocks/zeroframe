using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Tests;

public class GuardrailTests
{
    public static TheoryData<Operation> Forbidden => new()
    {
        new ServiceOp { Name = "vgk", Start = ServiceStart.Disabled },
        new ServiceOp { Name = "wuauserv", Start = ServiceStart.Manual },
        new ServiceOp { Name = "edgeupdate", Start = ServiceStart.Disabled },
        new ScheduledTaskOp { Path = @"\Microsoft\Windows\WindowsUpdate\Scheduled Start", Enabled = false },
        new AppxRemoveOp { Name = "Microsoft.DesktopAppInstaller" },
        new RegistryOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Services\vgc", Name = "Start", Value = JsonSerializer.SerializeToElement(4) },
        new RegistryOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", Name = "FeatureSettingsOverride", Value = JsonSerializer.SerializeToElement(3) },
        new RegistryOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Control\CI\Policy", Name = "anything", Value = JsonSerializer.SerializeToElement(0) },
        new RegistryFlagsOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Control\Session Manager\kernel", Name = "MitigationOptions", Set = 1 },
        // Windows' own rule, a name the cmdlets would read as a wildcard, every service, and Windows Update.
        new FirewallRuleOp { Name = "Microsoft-Windows-Unified-Telemetry-Client", DisplayName = "x", Service = "DiagTrack" },
        new FirewallRuleOp { Name = "Zeroframe-*", DisplayName = "x", Service = "DiagTrack" },
        new FirewallRuleOp { Name = "Zeroframe-Block-All", DisplayName = "x", Service = "Any" },
        new FirewallRuleOp { Name = "Zeroframe-Block-Updates", DisplayName = "x", Service = "wuauserv" },
        // A game the handler can't find an install folder for.
        new DefenderExclusionOp { Game = (ExcludedGame)7 },
        // A driver that isn't on Zeroframe's list, and process names that are a path, a wildcard or a file.
        new DriverUpdateOp { Driver = "nvidia-gpu" },
        new DriverUpdateOp { Driver = DriverUpdates.AmdPsp, RequiresClosed = [@"C:\Riot Games\VALORANT"] },
        new DriverUpdateOp { Driver = DriverUpdates.AmdPsp, RequiresClosed = ["VALORANT*"] },
        new DriverUpdateOp { Driver = DriverUpdates.AmdPsp, RequiresClosed = ["VALORANT.exe"] },
        new DriverUpdateOp { Driver = DriverUpdates.AmdPsp, RequiresClosed = [" "] },
        // A game session stops only Tailscale and Parsec: never Windows Update, Vanguard, the WebView2 updater or another service.
        new ServiceStopOp { Name = "wuauserv" },
        new ServiceStopOp { Name = "vgc" },
        new ServiceStopOp { Name = "edgeupdate" },
        new ServiceStopOp { Name = "Spooler" },
        new ServiceStopOp { Name = "Tailscale*" },
        // Only Parsec's virtual display, in the Display class: never another display, the TPM or an ACPI device.
        new PnpDeviceOp { HardwareId = @"ROOT\DISPLAY", ClassGuid = new("4d36e968-e325-11ce-bfc1-08002be10318") },
        new PnpDeviceOp { HardwareId = @"ACPI\MSFT0101", ClassGuid = DriverUpdates.SecurityDevices },
        new PnpDeviceOp { HardwareId = @"Root\Parsec\VDA", ClassGuid = DriverUpdates.SecurityDevices },
        new PnpDeviceOp { HardwareId = @"Root\Parsec\VDA", ClassGuid = new("4d36e97d-e325-11ce-bfc1-08002be10318") },
        new PnpDeviceOp { HardwareId = @"ACPI\PNP0A08", ClassGuid = new("4d36e968-e325-11ce-bfc1-08002be10318") },
        // CPU idle states off, on AC or only on DC, or retuned; boost off; the processor's state or frequency capped. In any
        // subgroup the operation names, since the setting's GUID is what Windows reads.
        Power(PowerSettings.IdleDisable, 1),
        Power(PowerSettings.IdleDisable, 0, dc: 1),
        Power(PowerSettings.IdleDisable, 1, subgroup: Guid.Empty),
        Power(PowerSettings.IdleTuning[0], 0),
        Power(PowerSettings.IdleTuning[1], 60),
        Power(PowerSettings.IdleTuning[2], 40),
        Power(PowerSettings.IdleTuning[3], 50000),
        Power(PowerSettings.IdleTuning[4], 0),
        Power(PowerSettings.BoostMode, 0),
        Power(PowerSettings.BoostMode, 2, dc: 0),
        Power(PowerSettings.MaxState, 99),
        Power(PowerSettings.MaxState, 100, dc: 50),
        Power(PowerSettings.MaxFrequency, 3000),
        // The same caps on a hybrid CPU's efficiency classes 1 and 2 (powercfg /qh: PROCTHROTTLEMAX1/2, PROCFREQMAX1/2).
        Power(new("bc5038f7-23e0-4960-96da-33abaf5935ed"), 50),
        Power(new("bc5038f7-23e0-4960-96da-33abaf5935ee"), 100, dc: 50),
        Power(new("75b0ae3f-bce0-45a7-8c89-c9611c25e101"), 2000),
        Power(new("75b0ae3f-bce0-45a7-8c89-c9611c25e102"), 0, dc: 2000),
    };

    private static PowerSettingOp Power(Guid setting, uint ac, uint? dc = null, Guid? subgroup = null) => new()
    {
        Scheme = new("381b4222-f694-41f0-9685-ff5bb260df2e"), Subgroup = subgroup ?? PowerSettings.ProcessorSubgroup, Setting = setting,
        Label = "Test", Ac = ac, Dc = dc,
    };

    public static TheoryData<Operation> Allowed => new()
    {
        new ScheduledTaskOp { Path = @"\Microsoft\Windows\WindowsUpdate\Scheduled Start", Enabled = true },
        new RegistryOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", Name = "FeatureSettingsOverride", Delete = true },
        new AppxRemoveOp { Name = "Microsoft.GamingApp" },
        new AppxRemoveOp { Name = "Microsoft.OneDriveSync" },
        new ServiceOp { Name = "DiagTrack", Start = ServiceStart.Disabled },
        new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" },
        new DefenderExclusionOp { Game = ExcludedGame.Valorant },
        new DriverUpdateOp { Driver = DriverUpdates.AmdPsp, RequiresClosed = ["VALORANT-Win64-Shipping", "Riot Client"] },
        new ServiceStopOp { Name = "Tailscale" },
        new ServiceStopOp { Name = "parsec" },
        new PnpDeviceOp { HardwareId = @"ROOT\PARSEC\VDA", ClassGuid = new("4d36e968-e325-11ce-bfc1-08002be10318") },
        // What the catalog and the scanner's fixes write: idle states on, boost on, no cap.
        Power(PowerSettings.IdleDisable, 0, dc: 0),
        Power(PowerSettings.BoostMode, 2, dc: 2),
        Power(PowerSettings.MaxState, 100, dc: 100),
        Power(PowerSettings.MaxFrequency, 0),
        Power(new("bc5038f7-23e0-4960-96da-33abaf5935ed"), 100, dc: 100),
        Power(new("75b0ae3f-bce0-45a7-8c89-c9611c25e101"), 0, dc: 0),
        Power(PowerSettings.MinState, 100),
        Power(Guid.Empty, 1),
    };

    [Theory]
    [MemberData(nameof(Forbidden))]
    public void Forbidden_operations_are_blocked(Operation op) => Assert.NotNull(Guardrails.Check(op));

    [Theory]
    [MemberData(nameof(Allowed))]
    public void Allowed_operations_pass(Operation op) => Assert.Null(Guardrails.Check(op));

    [Fact]
    public void Listed_drivers_are_pci_security_or_network_devices_never_the_tpm_or_storage()
    {
        Assert.NotEmpty(DriverUpdates.All);
        Assert.All(DriverUpdates.All, d =>
        {
            // A bare PCI device ID: the TPM (ACPI\MSFT0101), which shares the PSP's class, can't be one.
            Assert.Matches(@"^PCI\\VEN_[0-9A-F]{4}&DEV_[0-9A-F]{4}\z", d.HardwareId);
            Assert.Contains(d.ClassGuid, new[] { DriverUpdates.SecurityDevices, DriverUpdates.Net });
            // Only a security fix stays on undo, and it says why.
            Assert.Equal(d.Undo == DriverUndo.Keep, d.KeepReason is not null);
            Assert.NotEmpty(d.Providers);
            Assert.NotEmpty(d.InfNames);
            Assert.True(Version.TryParse(d.MinVersion, out _), d.MinVersion);
            Assert.Null(Guardrails.Check(new DriverUpdateOp { Driver = d.Id }));
            Assert.Null(DriverUpdates.CatalogProblem(d));
        });
        Assert.Equal(DriverUpdates.All.Count, DriverUpdates.All.Select(d => d.Id).Distinct().Count());
    }

    [Fact]
    public void A_driver_entry_names_one_bare_pci_device_of_a_security_or_network_class()
    {
        var psp = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        Assert.Null(DriverUpdates.DeviceProblem(psp));
        // The TPM's ACPI ID, a device ID with more after it or a trailing line break, or another class isn't one.
        foreach (var wrong in new[] { psp with { HardwareId = @"ACPI\MSFT0101" }, psp with { HardwareId = psp.HardwareId + "&SUBSYS_14861022" },
                     psp with { HardwareId = psp.HardwareId + "\n" }, psp with { ClassGuid = Guid.Empty } })
            Assert.NotNull(DriverUpdates.DeviceProblem(wrong));
    }

    [Fact]
    public void Every_driver_that_stays_on_undo_names_the_flaw_it_fixes()
    {
        // Undo keeps only a security fix, so its entry names the flaw: a CVE id and an https link to the vendor's bulletin.
        var kept = DriverUpdates.All.Where(d => d.Undo == DriverUndo.Keep).ToList();
        Assert.NotEmpty(kept);
        Assert.All(kept, d => Assert.Null(DriverUpdates.InstallProblem(d)));
        var psp = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        var fix = new SecurityFix("CVE-2021-26333", "https://www.amd.com/en/resources/product-security/bulletin/amd-sb-1009.html");
        Assert.Equal(fix, psp.Fixes);
        // A CVE id without its year and four-digit number, one with a trailing line break, or a link that isn't https, names nothing.
        foreach (var wrong in new[] { fix with { Cve = "CVE-2021-263" }, fix with { Cve = "2021-26333" }, fix with { Cve = "CVE-2021-26333\n" },
                     fix with { Bulletin = "http://www.amd.com/en/x.html" }, fix with { Bulletin = "amd-sb-1009.html" } })
            Assert.NotNull(DriverUpdates.InstallProblem(psp with { Fixes = wrong }));
    }

    [Fact]
    public void Pinned_catalog_packages_show_their_size_and_come_only_from_the_catalog_host()
    {
        var pinned = DriverUpdates.All.Where(d => d.Catalog.Count > 0).ToList();
        Assert.Equal([DriverUpdates.AmdPsp, "realtek-lan"], pinned.Select(d => d.Id));
        // The size the lists show is the cab's, as the Catalog shows it.
        Assert.All(pinned, d => Assert.Equal($"about {d.Catalog[^1].Bytes / 1024} KB", d.Download));
        Assert.All(pinned.SelectMany(d => d.Catalog), pin => Assert.StartsWith($"https://{DriverUpdates.CatalogHost}/", pin.Url));
    }

    public static TheoryData<string> NotCatalogLinks => new()
    {
        "http://catalog.s.download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com.example.com/d/x.cab",
        "https://examplecatalog.s.download.windowsupdate.com/d/x.cab",
        "https://example.catalog.s.download.windowsupdate.com/d/x.cab",
        "https://example.com/catalog.s.download.windowsupdate.com/x.cab",
        "https://catalog.s.download.windowsupdate.com@example.com/d/x.cab",
        "https://user@catalog.s.download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com:8443/d/x.cab",
        "https://download.windowsupdate.com/d/x.cab",
        "https://catalog.s.download.windowsupdate.com/d/x.cab?redirect=https://example.com/x.cab",
        "https://catalog.s.download.windowsupdate.com/d/x.cab#x",
        "https://catalog.s.download.windowsupdate.com/d/x.exe",
        "ftp://catalog.s.download.windowsupdate.com/d/x.cab",
        "//catalog.s.download.windowsupdate.com/d/x.cab",
        @"\\catalog.s.download.windowsupdate.com\d\x.cab",
        "",
    };

    [Theory]
    [MemberData(nameof(NotCatalogLinks))]
    public void Only_https_links_on_the_catalog_host_are_catalog_links(string url) => Assert.False(DriverUpdates.IsCatalogUrl(url));

    [Fact]
    public void A_catalog_link_may_differ_only_in_the_host_name_s_case() =>
        Assert.True(DriverUpdates.IsCatalogUrl("https://CATALOG.s.download.windowsupdate.com:443/d/msdownload/update/driver/drvs/2026/08/x.cab"));

    public static TheoryData<string, Func<CatalogPackage, CatalogPackage>> BrokenPins => new()
    {
        { "isn't an https link", p => p with { Url = p.Url.Replace("https:", "http:", StringComparison.Ordinal) } },
        { "isn't an https link", p => p with { Url = "https://example.com/x.cab" } },
        { "has no size", p => p with { Bytes = 0 } },
        { "SHA-256", p => p with { Sha256 = p.Sha256[..63] } },
        { "SHA-256", p => p with { Sha256 = p.Sha256.ToLowerInvariant() } },
        { "SHA-256", p => p with { Sha256 = p.Sha256 + "\n" } },
        { "plain file name", p => p with { Files = [.. p.Files, @"..\amdpsp.sys"] } },
        { "plain file name", p => p with { Files = [.. p.Files, "sub/amdpsp.sys"] } },
        { "plain file name", p => p with { Files = [.. p.Files, "*.sys"] } },
        { "plain file name", p => p with { Files = [] } },
        { "twice", p => p with { Files = [.. p.Files, "AMDPSP.SYS"] } },
        { "no catalog", p => p with { Files = [.. p.Files.Where(f => !f.EndsWith(".cat", StringComparison.Ordinal))] } },
        { "INF names", p => p with { Inf = "other.inf", Files = [.. p.Files, "other.inf"] } },
        { "INF names", p => p with { Files = [.. p.Files.Where(f => f != p.Inf)] } },
        { "isn't 5.17.0.0 or newer", p => p with { Version = "4.13.0.0" } },
        { "isn't 5.17.0.0 or newer", p => p with { Version = "06/04/2026" } },
    };

    [Theory]
    [MemberData(nameof(BrokenPins))]
    public void A_pin_that_could_reach_another_file_or_driver_is_refused(string problem, Func<CatalogPackage, CatalogPackage> breakIt)
    {
        var psp = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        var broken = psp with { Catalog = [breakIt(psp.Catalog[0])] };
        Assert.Contains(problem, DriverUpdates.CatalogProblem(broken));
    }

    [Fact]
    public void A_later_pin_must_be_a_newer_version()
    {
        var psp = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        Assert.Contains("isn't newer than the pin before it", DriverUpdates.CatalogProblem(psp with { Catalog = [psp.Catalog[0], psp.Catalog[0]] }));
        Assert.Null(DriverUpdates.CatalogProblem(psp with { Catalog = [psp.Catalog[0] with { Version = "5.17.0.0" }, psp.Catalog[0]] }));
    }

    [Fact]
    public void Apps_the_keep_list_shows_are_never_removed() =>
        Assert.All(Guardrails.KeptApps.SelectMany(k => k.Packages), p => Assert.NotNull(Guardrails.Check(new AppxRemoveOp { Name = p })));

    [Theory]
    [InlineData("Microsoft.MicrosoftEdge")]
    [InlineData("Microsoft.MicrosoftEdge.Stable")]
    [InlineData("microsoft.microsoftedge.stable")]
    [InlineData("MICROSOFT.MICROSOFTEDGE.BETA")]
    [InlineData("Microsoft.MicrosoftEdge.Dev")]
    [InlineData("Microsoft.MicrosoftEdge.Canary")]
    public void Edge_is_never_removed_in_any_channel_or_casing(string package) =>
        Assert.Equal($"App {package} is on the keep list.", Guardrails.Check(new AppxRemoveOp { Name = package }));

    [Fact]
    public void Edge_is_a_kept_app_with_the_reason_its_uninstall_policy_gives()
    {
        const string reason = "Widgets and web apps need it";

        Assert.Equal(reason, Guardrails.KeepReason("Microsoft.MicrosoftEdge.Stable"));
        Assert.Equal(reason, Guardrails.KeepReason("microsoft.microsoftedge.beta"));
        Assert.Equal("Microsoft Edge", Guardrails.KeptAppFor("Microsoft.MicrosoftEdge.Stable")?.Title);
        // After the runtime Zeroframe's window needs, which Edge's isn't.
        var titles = Guardrails.KeptApps.Select(k => k.Title).ToList();
        Assert.Equal(titles.IndexOf("WebView2 Runtime") + 1, titles.IndexOf("Microsoft Edge"));
        Assert.Equal(["Microsoft.MicrosoftEdge"], Guardrails.KeptAppFor("Microsoft.MicrosoftEdge")?.Packages ?? []);
    }

    /// <summary>
    /// Edge Update's uninstall policy for each channel (Stable, Beta, Canary, Dev), in each hive and casing, as a write, a
    /// delete and a bit edit: undo writes a deleted value back, so clearing an administrator's 1 or 2 would uninstall Edge too.
    /// </summary>
    public static TheoryData<Operation> EdgeUninstallPolicy()
    {
        var data = new TheoryData<Operation>();
        foreach (var channel in new[] { "56EB18F8-B008-4CBD-B6D2-8C97FE7E9062", "2CD8A007-E189-409D-A2C8-9AF4EF3C72AA",
                     "65C35B14-6C1D-4122-AC46-7148CC9D6497", "0d50bfec-cd6a-4f9a-964c-c7416e3acb10" })
        {
            foreach (var hive in Enum.GetValues<RegHive>())
            {
                var path = hive == RegHive.HKCU ? @"software\policies\microsoft\edgeupdate" : @"SOFTWARE\Policies\Microsoft\EdgeUpdate";
                var name = $"Uninstall{{{channel}}}";
                data.Add(new RegistryOp { Hive = hive, Path = path, Name = name, Value = JsonSerializer.SerializeToElement(1) });
                data.Add(new RegistryOp { Hive = hive, Path = path, Name = name.ToUpperInvariant(), Delete = true });
                data.Add(new RegistryFlagsOp { Hive = hive, Path = path, Name = name, Set = 1 });
            }
        }
        return data;
    }

    [Theory]
    [MemberData(nameof(EdgeUninstallPolicy))]
    public void Edge_Updates_uninstall_policy_is_never_set_or_cleared(Operation op) =>
        Assert.Equal("Microsoft Edge stays installed: Zeroframe never sets or clears Edge Update's uninstall policy.", Guardrails.Check(op));

    /// <summary>A Deprovisioned marker keeps a removed package, Edge's among them, from coming back at a feature update.</summary>
    public static TheoryData<Operation> DeprovisionedMarkers()
    {
        const string root = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";
        const string edge = root + @"\Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe";
        return new TheoryData<Operation>
        {
            new RegistryOp { Hive = RegHive.HKLM, Path = edge, Name = "", Value = JsonSerializer.SerializeToElement(1) },
            new RegistryOp { Hive = RegHive.HKLM, Path = edge.ToLowerInvariant(), Name = "", Delete = true },
            new RegistryOp { Hive = RegHive.HKLM, Path = root, Name = "anything", Value = JsonSerializer.SerializeToElement(1) },
            new RegistryFlagsOp { Hive = RegHive.HKLM, Path = edge, Name = "x", Set = 1 },
        };
    }

    [Theory]
    [MemberData(nameof(DeprovisionedMarkers))]
    public void No_registry_change_makes_or_clears_the_marker_that_keeps_Edge_from_returning(Operation op) =>
        Assert.NotNull(Guardrails.Check(op));

    /// <summary>
    /// Guarded keys spelled with a doubled, leading or trailing backslash, which Windows opens as the key itself: Edge
    /// Update's uninstall policy, a Deprovisioned marker, a protected service's key and a value Zeroframe only deletes, as
    /// writes, deletes and bit edits (the catalog's own path check covers only <see cref="RegistryOp"/>).
    /// </summary>
    public static TheoryData<Operation> GuardedKeysSpelledOtherwise()
    {
        const string uninstall = "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}";
        var one = JsonSerializer.SerializeToElement(1);
        return new TheoryData<Operation>
        {
            new RegistryFlagsOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Policies\Microsoft\\EdgeUpdate", Name = uninstall, Set = 1 },
            new RegistryFlagsOp { Hive = RegHive.HKCU, Path = @"SOFTWARE\Policies\Microsoft\EdgeUpdate\", Name = uninstall, Set = 1 },
            new RegistryOp { Hive = RegHive.HKLM, Path = @"\SOFTWARE\Policies\Microsoft\EdgeUpdate", Name = uninstall, Delete = true },
            new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Policies\Microsoft\EdgeUpdate\\", Name = uninstall, Value = one },
            new RegistryFlagsOp
            {
                Hive = RegHive.HKLM, Path = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\\AppxAllUserStore\Deprovisioned\Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe",
                Name = "x", Set = 1,
            },
            new RegistryOp { Hive = RegHive.HKLM, Path = @"\SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned", Name = "", Value = one },
            new RegistryOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Services\\vgc", Name = "Start", Value = JsonSerializer.SerializeToElement(4) },
            new RegistryFlagsOp { Hive = RegHive.HKLM, Path = @"SYSTEM\CurrentControlSet\Control\Session Manager\kernel\", Name = "MitigationOptions", Set = 1 },
        };
    }

    [Theory]
    [MemberData(nameof(GuardedKeysSpelledOtherwise))]
    public void Edge_and_other_guarded_keys_are_refused_however_their_path_is_spelled(Operation op)
    {
        Assert.NotNull(Guardrails.Check(op));
        Assert.NotNull(Guardrails.CheckUndo(op));
    }

    [Theory]
    [InlineData(null)]
    [InlineData(0x0106)] // SATA AHCI
    [InlineData(0x0108)] // NVMe
    [InlineData(0x0600)] // host bridge
    [InlineData(0x0601)] // ISA/LPC bridge
    [InlineData(0x0604)] // PCIe root and switch ports
    [InlineData(0x0806)] // IOMMU
    [InlineData(0x1080)] // AMD platform security processor (fTPM)
    [InlineData(0x0C05)] // SMBus
    [InlineData(0x1300)]
    public void Msi_is_never_switched_on_storage_bridges_or_security_devices(int? classCode) =>
        Assert.NotNull(Guardrails.MsiProblem((ushort?)classCode));

    [Theory]
    [InlineData(0x0300)]
    [InlineData(0x0302)]
    [InlineData(0x0200)]
    [InlineData(0x0280)]
    [InlineData(0x0401)]
    [InlineData(0x0403)]
    [InlineData(0x0C03)]
    public void Msi_may_be_switched_on_display_network_audio_and_usb_controllers(int classCode) =>
        Assert.Null(Guardrails.MsiProblem((ushort)classCode));
}
