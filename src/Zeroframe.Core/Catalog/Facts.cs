using Zeroframe.Core.Games;

namespace Zeroframe.Core.Catalog;

/// <summary>
/// Hardware and system facts that a tweak's <c>appliesWhen</c> conditions can test, and each game module's installed fact
/// (<see cref="GameDetection.Fact"/>). A condition is a fact name, optionally prefixed with "!" to negate it; all
/// conditions must hold.
/// </summary>
public static class Facts
{
    public const string GpuNvidia = "gpu.nvidia";
    public const string GpuAmd = "gpu.amd";
    public const string GpuIntel = "gpu.intel";
    /// <summary>G-SYNC is on for the screen games run on, and the monitor offers it (NVAPI's VRR requested and possible).</summary>
    public const string NvidiaGsync = "nvidia.gsync";
    /// <summary>
    /// The NVIDIA driver can't say whether G-SYNC is on for that screen: no NVAPI, a driver older than R525 (no VRR
    /// call), no real screen, or the VRR call failed. A screen NVAPI can't map to a display of its own counts as no G-SYNC:
    /// no NVIDIA GPU drives it.
    /// </summary>
    public const string NvidiaGsyncUnknown = "nvidia.gsync-unknown";
    public const string CpuAmd = "cpu.amd";
    public const string CpuIntel = "cpu.intel";
    public const string NicRealtek = "nic.realtek";
    public const string NicIntel = "nic.intel";
    public const string Laptop = "form.laptop";
    public const string Desktop = "form.desktop";
    public const string EditionHome = "edition.home";
    public const string EditionPro = "edition.pro";
    public const string EditionEnterprise = "edition.enterprise";
    /// <summary>
    /// A printer is installed, or connected for the signed-in account, other than ones that print to a file or nowhere
    /// (Microsoft Print to PDF, the XPS Document Writer).
    /// </summary>
    public const string PrinterInstalled = "printer.installed";

    public static IReadOnlySet<string> Known { get; } = new HashSet<string>(
    [
        GpuNvidia, GpuAmd, GpuIntel, NvidiaGsync, CpuAmd, CpuIntel, NicRealtek, NicIntel,
        Laptop, Desktop, EditionHome, EditionPro, EditionEnterprise,
        PrinterInstalled, NvidiaGsyncUnknown,
        .. GameModules.All.Select(m => m.Detection?.Fact).OfType<string>(),
    ], StringComparer.Ordinal);

    public static bool IsKnownCondition(string condition) => Known.Contains(condition.TrimStart('!'));

    public static bool Holds(IEnumerable<string> conditions, IReadOnlySet<string> facts) =>
        conditions.All(c => c.StartsWith('!') ? !facts.Contains(c[1..]) : facts.Contains(c));
}
