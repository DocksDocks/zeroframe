using System.Text;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

/// <summary>
/// Reads installed metadata and synthetic INFs in isolated temporary folders. Nothing here stages or installs drivers,
/// runs pnputil or Windows Update, or downloads. The AMD PSP's live checks run only on a PC that has that device.
/// </summary>
public sealed class WindowsDeviceDriversTests
{
    private const string Psp = @"PCI\VEN_1022&DEV_1486";
    private static readonly Guid SecurityDevices = new("d94ee5d8-d189-4994-83d2-f68d7d41b0e6");

    private readonly WindowsDeviceDrivers _drivers = new();

    [Fact]
    public void A_present_PCI_device_is_found_by_its_vendor_and_device_ID()
    {
        // The PCI bus driver lists PCI\VEN_v&DEV_d for every device, as a hardware ID or, since Windows 10, a compatible one.
        var devices = DevNodes.PresentDevices("PCI").Select(_drivers.Get).OfType<DriverDevice>().ToList();
        if (devices.Count == 0)
            return; // a virtual machine without a PCI bus

        Assert.All(devices, device =>
        {
            var id = Assert.Single(device.HardwareIds.Concat(device.CompatibleIds).Where(IsVendorAndDevice).Distinct(StringComparer.OrdinalIgnoreCase));
            Assert.Contains(_drivers.Find(id), found => found.InstanceId.Equals(device.InstanceId, StringComparison.OrdinalIgnoreCase));
        });

        static bool IsVendorAndDevice(string id) => id.Length == 21 && id.StartsWith(@"PCI\VEN_", StringComparison.OrdinalIgnoreCase)
            && id[12] == '&' && id.AsSpan(13, 4).Equals("DEV_", StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Device_drivers_read_as_Windows_reports_them()
    {
        Assert.Empty(_drivers.Find(@"PCI\VEN_FFFF&DEV_FFFF"));
        Assert.Null(_drivers.Get(@"PCI\VEN_FFFF&DEV_FFFF\0"));
        Assert.Null(_drivers.Package("zeroframe-no-such-driver.inf"));
        Assert.Throws<ArgumentException>(() => _drivers.Package(@"C:\Windows\INF\machine.inf"));
        // Windows' own INFs are in the store too, each in a FileRepository folder named after it.
        var inbox = _drivers.Package("machine.inf");
        Assert.NotNull(inbox);
        Assert.StartsWith("machine.inf_", inbox.PackageId, StringComparison.OrdinalIgnoreCase);
        var store = _drivers.Store();
        Assert.All(store, p =>
        {
            Assert.Matches(@"^oem\d+\.inf$", p.PublishedName);
            Assert.StartsWith(p.OriginalInf + "_", p.PackageId, StringComparison.OrdinalIgnoreCase);
            Assert.EndsWith($@"\DriverStore\FileRepository\{p.PackageId}\{p.OriginalInf}", p.StoreInf, StringComparison.OrdinalIgnoreCase);
        });

        var psp = _drivers.Find(Psp);
        if (psp.Count == 0)
            return;
        var device = Assert.Single(psp);
        Assert.Contains(device.HardwareIds, id => id.StartsWith(Psp + "&", StringComparison.OrdinalIgnoreCase));
        // Windows' placeholder (machine.inf, class System) until AMD's driver is on it.
        if (device.PublishedInf?.StartsWith("oem", StringComparison.OrdinalIgnoreCase) != true)
            return;
        Assert.Equal(("SecurityDevices", SecurityDevices, "Advanced Micro Devices Inc."), (device.ClassName, device.ClassGuid, device.Provider));
        Assert.True(Version.TryParse(device.Version, out _), device.Version);
        Assert.NotNull(device.Date);
        var package = _drivers.Package(device.PublishedInf);
        Assert.NotNull(package);
        Assert.StartsWith("amdpsp.inf_amd64_", package.PackageId, StringComparison.OrdinalIgnoreCase);
        Assert.Equal("amdpsp.inf", package.OriginalInf, ignoreCase: true);
        Assert.Contains(store, p => p.PackageId == package.PackageId);
        // Verify only the applicable declared catalog, not any other CAT shipped beside it.
        var catalog = new WindowsDriverCatalog();
        var cat = _drivers.CatalogFile(package);
        Assert.NotNull(cat);
        Assert.Equal(new FileSigner(DriverUpdates.Signer, DriverUpdates.MicrosoftRoot), catalog.Signer(cat));
        Assert.Null(catalog.Signer(package.StoreInf));
        var again = _drivers.Get(device.InstanceId);
        Assert.NotNull(again);
        Assert.Equal((device.PublishedInf, device.Version, device.Problem), (again.PublishedInf, again.Version, again.Problem));
    }

    [Fact]
    public void Native_catalog_lookup_uses_the_undecorated_declaration_not_the_INF_basename()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile = declared-package.cat");
        folder.Write("package/driver.cat", "An unrelated catalog is not a fallback.");

        Assert.Equal(Path.Combine(folder.Root, "package", "declared-package.cat"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Native_catalog_lookup_prefers_amd64_over_undecorated_in_either_order(bool nativeFirst)
    {
        using var folder = new TempFolder();
        const string generic = "CatalogFile = generic.cat";
        const string native = "CatalogFile.ntamd64 = native.cat";
        var inf = WriteInf(folder, nativeFirst ? $"{native}\n{generic}" : $"{generic}\n{native}");

        Assert.Equal(Path.Combine(folder.Root, "package", "native.cat"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Fact]
    public void Native_catalog_lookup_accepts_an_nt_only_declaration()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile.nt = windows-nt.cat");

        Assert.Equal(Path.Combine(folder.Root, "package", "windows-nt.cat"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Fact]
    public void Native_catalog_lookup_ignores_foreign_architecture_declarations()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, """
            CatalogFile.ntx86 = foreign-x86.cat
            CatalogFile.ntarm64 = foreign-arm64.cat
            CatalogFile = generic.cat
            CatalogFile.ntia64 = foreign-ia64.cat
            CatalogFile.ntarm = foreign-arm.cat
            """);

        Assert.Equal(Path.Combine(folder.Root, "package", "generic.cat"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Fact]
    public void Native_catalog_lookup_honors_case_quotes_and_comments()
    {
        using var folder = new TempFolder();
        var inf = folder.Write("package/driver.inf", """
            [vErSiOn]
            sIgNaTuRe = "$Windows NT$"
            Class = System
            ClassGuid = {4d36e97d-e325-11ce-bfc1-08002be10318}
            Provider = "Zeroframe synthetic test"
            DriverVer = 01/01/2026,1.0.0.0
            ; CatalogFile.ntamd64 = commented-out.cat
            cAtAlOgFiLe.NtAmD64 = "MiXeD; Catalog.CaT" ; CatalogFile = not-a-declaration.cat
            """, Encoding.Unicode);

        Assert.Equal(Path.Combine(folder.Root, "package", "MiXeD; Catalog.CaT"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Fact]
    public void Native_catalog_lookup_merges_repeated_version_sections()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, """
            CatalogFile = generic.cat
            [Unrelated]
            CatalogFile.ntamd64 = wrong-section.cat
            [vErSiOn]
            CatalogFile.ntamd64 = native.cat
            """);

        Assert.Equal(Path.Combine(folder.Root, "package", "native.cat"), WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Theory]
    [InlineData("")]
    [InlineData("CatalogFile.ntx86 = foreign-x86.cat\nCatalogFile.ntarm64 = foreign-arm64.cat")]
    [InlineData("[Unrelated]\nCatalogFile = wrong-section.cat")]
    public void Native_catalog_lookup_returns_none_without_an_applicable_declaration(string entries)
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, entries);
        folder.Write("package/driver.cat", "A matching basename is not a declaration.");
        folder.Write("package/extra.cat", "An extra catalog is not a declaration.");

        Assert.Null(WindowsDeviceDrivers.NativeCatalogFile(inf));
    }

    [Fact]
    public void Native_catalog_lookup_does_not_fall_back_when_the_selected_catalog_is_missing()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, """
            CatalogFile = generic.cat
            CatalogFile.ntamd64 = missing-native.cat
            CatalogFile.ntx86 = foreign.cat
            """);
        folder.Write("package/generic.cat", "An existing generic catalog cannot replace the native declaration.");
        folder.Write("package/foreign.cat", "An existing foreign catalog cannot replace the native declaration.");
        var selected = Path.Combine(folder.Root, "package", "missing-native.cat");

        Assert.Equal(selected, WindowsDeviceDrivers.NativeCatalogFile(inf));
        Assert.False(File.Exists(selected));
    }

    [Theory]
    [InlineData("driver.cat")]
    [InlineData("MiXeD.CAT")]
    [InlineData("driver package; signed.cat")]
    public void Catalog_path_keeps_a_plain_CAT_filename_beside_the_INF(string catalogName)
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "");

        Assert.Equal(Path.Combine(folder.Root, "package", catalogName), WindowsDeviceDrivers.CatalogPath(inf, catalogName));
    }

    // Validate the native result separately: SetupAPI's normalization of malformed declarations is not the safety contract.
    [Theory]
    [InlineData("")]
    [InlineData(" ")]
    [InlineData(".")]
    [InlineData("..")]
    [InlineData("driver.inf")]
    [InlineData("../driver.cat")]
    [InlineData(@"..\driver.cat")]
    [InlineData("subfolder/driver.cat")]
    [InlineData(@"subfolder\driver.cat")]
    [InlineData("/driver.cat")]
    [InlineData(@"\driver.cat")]
    [InlineData(@"C:\driver.cat")]
    [InlineData("C:driver.cat")]
    [InlineData(@"\\server\share\driver.cat")]
    [InlineData(@"\\?\C:\driver.cat")]
    [InlineData("driver.cat:stream")]
    [InlineData("driver.cat::$DATA")]
    [InlineData("driver*.cat")]
    [InlineData("driver?.cat")]
    [InlineData("driv<er.cat")]
    [InlineData("driv>er.cat")]
    [InlineData("driv|er.cat")]
    [InlineData("driv\"er.cat")]
    [InlineData("driv\0er.cat")]
    [InlineData("driv\ner.cat")]
    [InlineData("driver.cat.")]
    [InlineData("driver.cat ")]
    [InlineData("driver.cat\t")]
    [InlineData("CON.cat")]
    [InlineData("NUL.cat")]
    [InlineData("COM1.cat")]
    [InlineData("LPT9.cat")]
    public void Catalog_path_rejects_non_plain_CAT_filenames(string catalogName)
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "");

        Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.CatalogPath(inf, catalogName));
    }

    [Theory]
    [InlineData("driver.inf")]
    [InlineData(@".\driver.inf")]
    [InlineData("C:driver.inf")]
    [InlineData(@"\package\driver.inf")]
    [InlineData(@"\\server\share\driver.inf")]
    [InlineData(@"\\?\C:\package\driver.inf")]
    [InlineData(@"\\.\C:\package\driver.inf")]
    [InlineData(@"C:\package\driver.inf:stream")]
    [InlineData(@"C:\package\driver*.inf")]
    [InlineData(@"C:\package\driver?.inf")]
    [InlineData(@"C:\package\driver.cat")]
    [InlineData(@"C:\package\driver.inf.")]
    [InlineData(@"C:\package\driver.inf ")]
    public void Catalog_path_rejects_nonlocal_relative_or_unsafe_INF_paths(string inf)
    {
        Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.CatalogPath(inf, "driver.cat"));
    }

    [Theory]
    [InlineData(@"C:\package.\driver.inf")]
    [InlineData(@"C:\package \driver.inf")]
    [InlineData("C:/package./driver.inf")]
    [InlineData("C:/package /driver.inf")]
    [InlineData(@"C:\package\.\driver.inf")]
    [InlineData(@"C:\package\..\other\driver.inf")]
    public void Catalog_path_rejects_raw_directory_aliases_before_normalization(string inf)
    {
        Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.CatalogPath(inf, "driver.cat"));
    }

    [Fact]
    public void Catalog_path_rejects_a_sibling_directory_with_the_package_directory_prefix()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "");
        var outside = folder.Write("package-escape/outside.cat", "Outside the exact package directory.");
        var escape = Path.GetRelativePath(Path.GetDirectoryName(inf)!, outside);

        Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.CatalogPath(inf, escape));
        Assert.Equal("Outside the exact package directory.", File.ReadAllText(outside));
    }

    [Fact]
    public void Catalog_file_refuses_a_fabricated_store_package()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile = local.cat");
        var package = new StorePackage("zeroframe-catalog-fixture.inf", "driver.inf_amd64_fixture", "driver.inf", inf);
        IDeviceDrivers drivers = _drivers;

        Assert.Throws<ArgumentException>(() => drivers.CatalogFile(package));
    }

    [Fact]
    public void Catalog_file_rechecks_every_supplied_store_identity_component()
    {
        using var folder = new TempFolder();
        var local = WriteInf(folder, "CatalogFile = local.cat");
        var package = Assert.IsType<StorePackage>(_drivers.Package("machine.inf"));
        StorePackage[] forged =
        [
            package with { PublishedName = "zeroframe-catalog-fixture.inf" },
            package with { PackageId = package.PackageId + "-forged" },
            package with { OriginalInf = "forged.inf" },
            package with { StoreInf = local },
        ];

        Assert.All(forged, candidate => Assert.Throws<ArgumentException>(() => _drivers.CatalogFile(candidate)));
    }

    [MachineFact]
    public void Native_catalog_lookup_refuses_a_redirected_INF_file()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile = declared.cat");
        var link = Path.Combine(folder.Root, "package", "redirected.inf");
        File.CreateSymbolicLink(link, inf);
        try
        {
            Assert.Throws<IOException>(() => WindowsDeviceDrivers.NativeCatalogFile(link));
        }
        finally
        {
            File.Delete(link);
        }
    }

    [MachineFact]
    public void Native_catalog_lookup_refuses_a_redirected_package_directory()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile = declared.cat");
        var link = Path.Combine(folder.Root, "redirected-package");
        Directory.CreateSymbolicLink(link, Path.GetDirectoryName(inf)!);
        try
        {
            Assert.Throws<IOException>(() => WindowsDeviceDrivers.NativeCatalogFile(Path.Combine(link, "driver.inf")));
        }
        finally
        {
            Directory.Delete(link);
        }
    }

    [MachineFact]
    public void Native_catalog_lookup_refuses_a_redirected_catalog_file()
    {
        using var folder = new TempFolder();
        var inf = WriteInf(folder, "CatalogFile = declared.cat");
        var outside = folder.Write("outside/catalog.cat", "A catalog outside the package.");
        var link = Path.Combine(folder.Root, "package", "declared.cat");
        File.CreateSymbolicLink(link, outside);
        try
        {
            Assert.Throws<IOException>(() => WindowsDeviceDrivers.NativeCatalogFile(inf));
        }
        finally
        {
            File.Delete(link);
        }
    }

    private static string WriteInf(TempFolder folder, string entries) =>
        folder.Write("package/driver.inf", """
            [Version]
            Signature = "$Windows NT$"
            Class = System
            ClassGuid = {4d36e97d-e325-11ce-bfc1-08002be10318}
            Provider = "Zeroframe synthetic test"
            DriverVer = 01/01/2026,1.0.0.0
            """ + "\n" + entries + "\n", Encoding.Unicode);

    [Fact]
    public void Windows_answers_whether_an_organization_manages_the_PC()
    {
        // Reads only, and without admin. Each PC answers its own way, so only that each answers: one that throws would
        // keep every PC off the Update Catalog.
        var management = new WindowsManagement();

        _ = management.EnrolledInMdm();
        _ = management.JoinedToEntra();
        _ = management.JoinedToDomain();
    }
}
