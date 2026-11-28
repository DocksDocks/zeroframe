using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Tests;

/// <summary>INF text written for these tests, shaped like the pinned packages' INFs and Microsoft's syntax rules.</summary>
public sealed class InfFileTests
{
    // As Realtek's: a lower-case [version], a version with a leading zero, an empty undecorated models section, and an ID
    // with a comment after it.
    private const string Realtek = """
        [version]
        Signature   = "$Windows NT$"
        Class       = Net
        Provider    = %Realtek%
        CatalogFile = rt640x64.cat
        DriverVer   = 10/03/2025,10.079.50.1003 ; the release

        [Manufacturer]
        %Realtek%  = Realtek, NTx86.10.0, NTamd64.10.0

        [Realtek]

        [Realtek.NTx86.10.0]

        [Realtek.NTamd64.10.0]
        %RTL8168.DeviceDesc%  = RTL8168.ndi, PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16 ;Giga-Byte Technology
        %RTL8125.DeviceDesc%  = RTL8125.ndi, PCI\VEN_10EC&DEV_8125

        [Strings]
        Realtek = "Realtek"
        RTL8168.DeviceDesc = "Realtek PCIe GbE Family Controller; for tests"
        """;

    [Fact]
    public void DriverVer_reads_with_its_section_and_without_the_comment()
    {
        Assert.Equal([new InfDriverVer("version", "10.079.50.1003")], InfFile.DriverVersions(Realtek));
        Assert.Equal(new Version(10, 79, 50, 1003), Version.Parse(InfFile.DriverVersions(Realtek)[0].Version!));
    }

    [Fact]
    public void Device_ids_come_from_the_models_sections_the_manufacturer_names()
    {
        Assert.Equal([@"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16", @"PCI\VEN_10EC&DEV_8125"], InfFile.DeviceIds(Realtek));
        // A models section no manufacturer names lists nothing Windows would match.
        Assert.Empty(InfFile.DeviceIds("[Models]\n%D% = Install, PCI\\VEN_10EC&DEV_8168\n"));
    }

    [Fact]
    public void Install_sections_continued_lines_and_merged_sections_count()
    {
        const string psp = """
            [Version]
            DriverVer = 06/04/2026,5.46.0.0
            [Manufacturer]
            %Mfg% = AMDMfg, NTamd64, NTamd64.10.0...16299
            [AMDMfg.NTamd64.10.0...16299]
            %Psp% = AMDPSP_Device, \
                PCI\VEN_1022&DEV_1486
            [AMDPSP_Device.NT]
            DriverVer = 06/04/2026,5.47.0.0
            [AMDMfg.NTamd64.10.0...16299]
            %Other% = Other_Device, PCI\VEN_1022&DEV_15E2
            [Strings]
            Mfg = "Advanced Micro Devices Inc."
            """;

        Assert.Equal([new InfDriverVer("Version", "5.46.0.0"), new InfDriverVer("AMDPSP_Device.NT", "5.47.0.0")], InfFile.DriverVersions(psp));
        Assert.Equal([@"PCI\VEN_1022&DEV_1486", @"PCI\VEN_1022&DEV_15E2"], InfFile.DeviceIds(psp));
    }

    [Fact]
    public void A_semicolon_in_a_quoted_string_or_a_string_token_isnt_a_comment()
    {
        var (key, values) = InfFile.Entry("%Dev;ice% = \"Install;Section\", PCI\\VEN_10EC&DEV_8168");

        Assert.Equal("%Dev;ice%", key);
        Assert.Equal(["Install;Section", @"PCI\VEN_10EC&DEV_8168"], values);
        Assert.Equal(["%Dev;ice% = \"Install;Section\", PCI\\VEN_10EC&DEV_8168"], InfFile.Sections("[Models]\n%Dev;ice% = \"Install;Section\", PCI\\VEN_10EC&DEV_8168 ; note\n")["models"]);
    }

    [Fact]
    public void A_DriverVer_without_a_version_reads_as_none()
    {
        Assert.Equal([new InfDriverVer("Version", null)], InfFile.DriverVersions("[Version]\nDriverVer = 06/04/2026\n"));
        Assert.Empty(InfFile.DriverVersions("[Version]\n; DriverVer = 06/04/2026,5.46.0.0\n"));
    }
}
