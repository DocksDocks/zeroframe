using Zeroframe.Core.Model;

namespace Zeroframe.Core.Scan;

public enum DriverProblem
{
    /// <summary>
    /// Riot lists it as not meeting Vanguard's security requirements. Game policy: a game's anti-cheat requirements stay in
    /// core, beside Guardrails' game policy, never in a game module.
    /// </summary>
    BlocksVanguard,
    /// <summary>Any program can use it to reach hardware or kernel memory, in every version.</summary>
    Vulnerable,
    /// <summary>Vulnerable up to a fixed release that the file version can't tell apart, so it's only reported.</summary>
    VulnerableInOldVersions,
}

/// <param name="Files">Driver file names it ships as.</param>
/// <param name="Fix">What to do. "{service}" and "{file}" are filled in from the driver found.</param>
/// <param name="FixedIn">File version from which the problem is gone; null when every version has it.</param>
public sealed record KnownDriver(string[] Files, string What, DriverProblem Problem, string Issue, string Fix, Source[] Sources, Version? FixedIn = null)
{
    public bool AppliesTo(DriverInfo driver) =>
        FixedIn is null || !System.Version.TryParse(driver.Version, out var version) || version < FixedIn;

    public string FixFor(DriverInfo driver) => Fix.Replace("{service}", driver.Name).Replace("{file}", driver.File);
}

/// <summary>Drivers with a documented problem, matched by file name.</summary>
public static class KnownDrivers
{
    private static readonly Source RiotOem = new("Riot: VAN: Incompatible OEM Driver", "https://support.riotgames.com/riot/performance/van-incompatible-oem-driver");
    private static readonly Source GigabyteAdvisory = new("GIGABYTE: Control Center kernel driver advisory (Sep 2026)", "https://www.gigabyte.com/security/security-advisory/2454");
    private static readonly Source WinRing0News = new("Neowin: Windows flags WinRing0 in monitoring and fan control apps", "https://www.neowin.net/news/windows-1110-is-flagging-winring0-on-your-pc-monitoring-fan-control-apps-heres-why/");
    private static readonly Source WinRing0FanControl = new("Fan Control: Defender flags WinRing0 (HackTool:Win32/Winring0)", "https://github.com/Rem0o/FanControl.Releases/discussions/3017");
    private static readonly Source RtCoreAnyUser = new("CVE-2019-16098: RTCore64.sys in MSI Afterburner 4.6.2", "https://www.cve.org/CVERecord?id=CVE-2019-16098");
    private static readonly Source RtCoreAclBypass = new("CVE-2024-3745: RTCore64.sys in MSI Afterburner 4.6.6 beta 3", "https://www.cve.org/CVERecord?id=CVE-2024-3745");

    private const string RiotIssue = "Riot lists it as not meeting Vanguard's security requirements (VAN: Incompatible OEM driver).";

    private const string LeftoverRemoval = " If no app needs it any more, remove it in an admin terminal: sc.exe delete {service}, restart, then delete {file}.";

    public static IReadOnlyList<KnownDriver> All { get; } =
    [
        new(["iastorvd.sys"], "Intel VMD / Rapid Storage Technology storage driver", DriverProblem.BlocksVanguard, RiotIssue,
            "Install Intel's current RST/VMD driver (linked in Riot's article), then restart.", [RiotOem]),
        new(["secnvme.sys", "solidnvm.sys"], "third-party NVMe storage driver", DriverProblem.BlocksVanguard, RiotIssue,
            "Device Manager > Storage controllers > the NVMe controller > Properties > Driver > Update driver > Browse my computer > "
            + "Let me pick: choose NVM Express Controller, then restart. Provider should then read Microsoft Corporation.", [RiotOem]),
        new(["asstahci64.sys"], "third-party SATA AHCI driver", DriverProblem.BlocksVanguard, RiotIssue,
            "Device Manager > IDE ATA/ATAPI controllers > the SATA controller > Properties > Driver > Update driver > Browse my computer > "
            + "Let me pick: choose Standard SATA AHCI Controller, then restart. Provider should then read Microsoft Corporation.", [RiotOem]),
        new(["mtkwl6ex.sys"], "MediaTek RZ616 Wi-Fi 6E driver before 3.5", DriverProblem.BlocksVanguard,
            "Riot says Vanguard needs version 3.5 or later; older ones may also make the PC unstable.",
            "Settings > Windows Update > Advanced options > Optional updates: install the newest Wi-Fi driver, then restart.", [RiotOem], new Version(3, 5)),
        // Windows' own vulnerable driver blocklist (System32\CodeIntegrity\driversipolicy.p7b on build 26300) has a file name
        // rule for WinRing0.sys, so Memory integrity can keep it from loading.
        new(["WinRing0x64.sys", "WinRing0.sys"], "WinRing0 hardware access driver (fan control and monitoring apps)", DriverProblem.Vulnerable,
            "Lets any program read and write hardware and kernel memory; Microsoft Defender flags it as HackTool:Win32/Winring0.",
            "Update the app that installed it to a version without WinRing0, or uninstall it." + LeftoverRemoval, [WinRing0News, WinRing0FanControl]),
        // Riot's article doesn't name it, so it isn't one Vanguard rejects. Opening it needed admin in 4.6.5 (CVE-2024-1443 and
        // CVE-2024-1460 are admin-only), until 4.6.6 beta 3 let standard users in again; its file version doesn't tell the
        // releases apart. The winget id is the one winget show lists for MSI Afterburner (read 2026-10-29).
        new(["RTCore64.sys", "RTCore32.sys"], "RTCore hardware access driver (MSI Afterburner)", DriverProblem.Vulnerable,
            "Lets programs read and write kernel memory, I/O ports and CPU registers; in some Afterburner versions any signed-in user could (CVE-2019-16098, CVE-2024-3745).",
            "Uninstall MSI Afterburner if you don't use it (in a terminal: winget uninstall --id Guru3D.Afterburner --exact), or keep it on its newest release."
                + LeftoverRemoval, [RtCoreAnyUser, RtCoreAclBypass]),
        new(["gdrv3.sys", "GVCIDrv64.sys"], "GIGABYTE Control Center hardware driver", DriverProblem.VulnerableInOldVersions,
            "GIGABYTE's September 2026 advisory: in Control Center 26.03.31.01 and earlier, any signed-in user can use it to map physical memory and take over the PC.",
            "Update GIGABYTE Control Center to 26.08.28.01 or later (GBT_VGA 26.08.24.01 for graphics card tools)." + LeftoverRemoval, [GigabyteAdvisory]),
    ];

    public static KnownDriver? Find(DriverInfo driver)
    {
        var file = Path.GetFileName(driver.File);
        return All.FirstOrDefault(k => k.Files.Contains(file, StringComparer.OrdinalIgnoreCase) && k.AppliesTo(driver));
    }
}
