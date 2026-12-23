using System.Globalization;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Checklist;

/// <summary>Optional fast path for reading a single adapter's *SpeedDuplex property without enumerating every adapter via PowerShell.</summary>
internal interface ISpeedDuplexReader
{
    NetAdapterProperty? SpeedDuplex(string adapter);
}

/// <summary>
/// Checks supported settings against local evidence. An unavailable or inconclusive read omits only its dependent
/// rows. Nothing here changes the PC.
/// </summary>
/// <param name="games">
/// The games whose settings the checklist reads, each with its settings folder in the %LOCALAPPDATA% of the account this
/// process runs as (<see cref="GameModules.SettingsFolders"/>); their sections come in this order.
/// </param>
public sealed partial class ChecklistBuilder(
    PlatformContext platform,
    IChecklistSources sources,
    ChecklistCatalog catalog,
    IReadOnlyList<GameSettingsFolder> games,
    TimeProvider? clock = null)
{
    private const string NvidiaAppKey = "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp";
    private const string SessionManager = @"SYSTEM\CurrentControlSet\Control\Session Manager";

    // Power Options > PCI Express > Link State Power Management.
    private static readonly Guid PciExpressSubgroup = new("501a4d13-42af-4429-9fd1-a8218c268e20");
    private static readonly Guid LinkStatePower = new("ee12f906-d277-404b-b6da-e5fa1a576df5");

    // NDIS_PHYSICAL_MEDIUM values for the physical adapter on Windows' default route.
    private const uint Ethernet = 14;
    private const uint NativeWifi = 9;
    private const uint WirelessLan = 1;

    // 4266 (UDP) and 4231 (TCP): no port left for a new connection. 4227 (TCP): the only free ports were recently used.
    private static readonly int[] PortExhaustionEventIds = [4227, 4231, 4266];

    private readonly TimeProvider _clock = clock ?? TimeProvider.System;

    /// <summary>What rows' <see cref="ChecklistEntry.AppliesWhen"/> test in this build: the platform's facts and the settings facts of the games read.</summary>
    private IReadOnlySet<string> _facts = platform.Facts;

    /// <summary>What the rows of this build read beside the facts, such as the one read of the NVIDIA driver settings.</summary>
    private GameReadings _readings = new(platform, sources);

    /// <summary>
    /// Set when Zeroframe runs as another account than the signed-in user's (<see cref="Engine.OtherAccount"/>). Setup
    /// leaves that user's own settings out then, and the game settings in this account's profile are the other account's,
    /// so no row reads them: nothing here locates the signed-in player's profile without guessing.
    /// </summary>
    public OtherAccount? OtherAccount { get; init; }

    /// <summary>The settings that can be checked now.</summary>
    /// <param name="done">Ids the user ticked.</param>
    public ChecklistReport Build(IReadOnlySet<string> done)
    {
        // One read of the NVIDIA driver settings for this build, which the shader cache row and the game rows share.
        _readings = new GameReadings(platform, sources);
        var read = ReadGames(_readings);
        _facts = read.Count == 0
            ? platform.Facts
            : new HashSet<string>([.. platform.Facts, .. read.Select(g => g.Fact)], StringComparer.Ordinal);
        var rules = Rules();
        foreach (var (id, check) in read.SelectMany(g => g.Rows.Checks))
            rules.Add(id, check);
        var items = new List<ChecklistItem>();
        var named = new List<ChecklistGame>();
        var modules = games.Select(g => g.Game).ToList();
        foreach (var section in ChecklistCatalog.Sections(modules))
        {
            if (modules.Any(m => m.Id == section))
            {
                if (read.FirstOrDefault(g => g.Game.Id == section) is { } game && AddGameRows(game, items, done))
                    named.Add(new ChecklistGame(game.Game.Id, game.Game.Name, game.Rows.Account));
                continue;
            }
            foreach (var entry in catalog.Entries)
            {
                if (entry.Section == section && Applies(entry) && rules.TryGetValue(entry.Id, out var check) && Read(check) is { } finding)
                    items.Add(Item(entry, finding, done));
            }
        }
        var portHistory = Read(ReadPortHistory);
        return new ChecklistReport(items, named, _clock.GetLocalNow(), portHistory);
    }

    /// <summary>The row's facts hold in this build; a row that states none never shows.</summary>
    private bool Applies(ChecklistEntry entry) => entry.AppliesWhen is { } conditions && Facts.Holds(conditions, _facts);

    /// <summary>The ids that have a check: the core rules' and each game's (<see cref="IGameChecklist.Ids"/>).</summary>
    public IReadOnlyCollection<string> CheckedIds =>
        [.. Rules().Keys, .. games.SelectMany(g => g.Game.Settings?.Checklist.Ids ?? [])];

    private Dictionary<string, Func<ChecklistFinding?>> Rules() => new(StringComparer.Ordinal)
    {
        ["bios.version"] = BiosVersion,
        ["bios.cstates"] = CStates,
        ["bios.cppc"] = Cppc,
        ["bios.csm"] = Csm,
        ["bios.ftpm"] = Tpm,
        ["bios.secure-boot"] = SecureBoot,
        ["bios.iommu"] = Iommu,
        ["bios.svm"] = Svm,
        ["bios.aspm"] = Aspm,
        ["bios.smt"] = Smt,
        ["bios.app-center"] = FirmwareApp,
        ["monitor.refresh"] = Refresh,
        ["nvidia.overlay"] = Overlay,
        ["nvidia.gsync"] = GSync,
        ["nvidia.scaling"] = Scaling,
        ["nvidia.shader-cache"] = ShaderCache,
        ["network.wired"] = Wired,
        ["network.link-speed"] = LinkSpeed,
        ["network.link-errors"] = LinkErrors,
    };

    /// <summary>A reading, or null when it fails: the rows that depend on it are left out, the others stay.</summary>
    internal static T? Read<T>(Func<T?> read) where T : class
    {
        try
        {
            return read();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    private ChecklistItem Item(ChecklistEntry entry, ChecklistFinding finding, IReadOnlySet<string> done)
    {
        // Setup's step and badge only where it would set the tweak; elsewhere the entry's own steps are the way.
        var tweak = entry.Tweak is { } id && SetupApplies(id) ? id : null;
        IReadOnlyList<string> steps = tweak is null ? entry.Steps : [SetupStep(tweak), .. entry.Steps];
        IReadOnlyList<Source> links = finding.Sources is { Count: > 0 } found ? [.. entry.Sources, .. found] : entry.Sources;
        return new(entry.Id, entry.Section, entry.Title, finding.Status, finding.Detected, finding.Note, done.Contains(entry.Id),
            entry.Optional, entry.Why, steps, links, tweak);
    }

    /// <summary>The embedded BIOS releases that fixed published security flaws, per board and revision line.</summary>
    private static readonly Lazy<FirmwareFixes> SecurityFixes = new(FirmwareFixes.LoadEmbedded);

    /// <summary>The embedded catalog, for the titles rows show in place of tweak ids and for where each tweak applies.</summary>
    private static readonly Lazy<TweakCatalog> Tweaks = new(TweakCatalog.LoadEmbedded);

    private static string TitleOf(string tweak) => Tweaks.Value.Find(tweak)?.Title ?? tweak;

    /// <summary>
    /// Setup would set the tweak here: it is in the catalog, and the engine makes it on this PC as this account
    /// (<see cref="TweakEngine.Makes"/>): not a user tweak while Zeroframe runs as another account.
    /// </summary>
    private bool SetupApplies(string tweak) => Tweaks.Value.Find(tweak) is { } found && TweakEngine.Makes(found, platform.Facts, OtherAccount);

    private static string SetupStep(string tweak) => $"Zeroframe's setup can set this with its \"{TitleOf(tweak)}\" tweak; the check confirms it.";

    /// <summary>
    /// The note's ending on a row the check finds unset: Setup's way where the tweak applies, since the selection may leave
    /// it out and applying it alone is the other way; <paramref name="byHand"/> elsewhere.
    /// </summary>
    private string SetupOr(string tweak, string byHand) =>
        SetupApplies(tweak) ? $"Run Zeroframe's setup to set it, or apply \"{TitleOf(tweak)}\" on its own." : byHand;

    private static ChecklistFinding Ok(string? detected, string? note = null) => new(ChecklistStatus.Ok, detected, note);

    private static ChecklistFinding Action(string? detected, string? note = null) => new(ChecklistStatus.Action, detected, note);

    // BIOS

    private ChecklistFinding? BiosVersion()
    {
        var firmware = sources.Firmware();
        if (firmware.BiosVersion is not { } version || SecurityFixes.Value.Find(firmware) is not { } match)
            return null;

        var (board, line) = match;
        var current = (firmware.BiosDate is { } date ? $"{version} from {Day(date)}" : version) + $", rev {line.Revisions}";
        var support = new Source($"{board.Product} rev {line.Revisions}: BIOS files and release notes", line.SupportPage);
        var missing = FirmwareFixes.Missing(line, version);
        return missing.Count > 0
            ? Action($"{current}, needs {missing[^1].Version} or newer",
                $"{version} predates the fixes for {AndList(missing.Select(f => $"{f.Flaw} {f.Cve} ({f.Version})"))}. "
                + $"Get the newest BIOS for rev {line.Revisions} from the PC maker's page: {line.SupportPage}")
                with { Sources = [support, .. missing.Select(f => f.Source)] }
            : Ok(current, "It has every fix Zeroframe knows of for this BIOS line.") with { Sources = [support] };
    }

    private ChecklistFinding? CStates()
    {
        var cpus = sources.ProcessorPower();
        // A low count doesn't establish that the firmware disabled deep idle states.
        return cpus.Count > 0 && cpus.Min(c => c.IdleStates) is >= 2 and var states
            ? Ok($"On: {states} idle states", "Minimum reported across the logical CPUs Windows logged.")
            : null;
    }

    private ChecklistFinding? Cppc()
    {
        var cpus = sources.ProcessorPower();
        // Event 55 describes the active performance interface, not the firmware's Preferred Cores switch.
        return cpus.Count > 0 && cpus.All(c => c.Cppc) ? Ok("Windows reports ACPI CPPC") : null;
    }

    private const string ConvertFirst = "Convert Windows' disk to GPT first if it uses MBR (see the steps), or Windows won't start after switching to UEFI.";

    private ChecklistFinding? Csm() => sources.BootFirmware() switch
    {
        BootFirmware.Bios =>
            Action("Legacy BIOS boot", $"Windows isn't booting in UEFI mode, which Secure Boot requires. {ConvertFirst}"),
        BootFirmware.Uefi when SecureBootState() == 1 => Ok("UEFI with Secure Boot"),
        _ => null,
    };

    private ChecklistFinding? Tpm() => sources.TpmVersion() switch
    {
        2 => Ok("TPM 2.0"),
        1 => Action("TPM 1", "Windows reports a TPM 1.2 device. Check whether your PC supports TPM 2.0 before changing firmware settings."),
        _ => null,
    };

    private ChecklistFinding? SecureBoot() => SecureBootState() switch
    {
        1 => Ok("On"),
        0 => Action("Off", "Check your PC maker's Secure Boot instructions before changing firmware settings."),
        _ when sources.BootFirmware() == BootFirmware.Bios =>
            Action("Not available: legacy BIOS boot", $"Secure Boot requires UEFI. {ConvertFirst}"),
        _ => null,
    };

    private uint? SecureBootState() =>
        platform.Registry.Get(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled") is { Kind: RegKind.Dword } value
            ? (uint)value.ToNative() : null;

    // AMD's IVRS and Intel's DMAR describe the IOMMU; a PC has the one its CPU's maker defines.
    private static readonly string[] IommuTables = ["IVRS", "DMAR"];

    private ChecklistFinding? Iommu()
    {
        var tables = sources.AcpiTables();
        return IommuTables.FirstOrDefault(tables.Contains) is { } signature
            ? Ok($"{signature} table present", "The table describes IOMMU hardware; it does not confirm that Windows is using it.")
            : null;
    }

    private ChecklistFinding? Svm()
    {
        var cpu = sources.Processor();
        if (cpu.VirtualMachine || cpu.LogicalProcessors <= 0 || string.IsNullOrWhiteSpace(cpu.Name))
            return null;
        if (cpu.HypervisorPresent)
            return Ok("On: Windows' hypervisor runs");
        return cpu.VirtualizationEnabled switch
        {
            true => Ok("On"),
            false when cpu.VirtualizationSupported == true =>
                Action("Off", "Windows reports firmware virtualization is disabled. Follow the PC maker's instructions for Intel VT-x or AMD-V (SVM)."),
            _ => null,
        };
    }

    private ChecklistFinding? Aspm()
    {
        // FADT IAPC_BOOT_ARCH (offset 109), bit 4: the firmware tells Windows not to control ASPM.
        if (sources.AcpiTable("FACP") is { Length: > 110 } fadt && (fadt[109] & 0x10) != 0)
            return null;
        const string fix = "Change it by hand in the active power plan only if you prefer responsiveness to power savings.";
        return platform.Power.Read(platform.Power.GetActive(), PciExpressSubgroup, LinkStatePower, ac: true) switch
        {
            0 => Ok("Off in the active power plan"),
            1 => Action("Moderate power savings", fix),
            2 => Action("Maximum power savings", fix),
            _ => null,
        };
    }

    private ChecklistFinding? Smt() => sources.Processor() switch
    {
        { VirtualMachine: false, Cores: > 0 } cpu when cpu.LogicalProcessors > cpu.Cores =>
            Ok($"SMT on: {cpu.Cores} cores, {cpu.LogicalProcessors} threads"),
        _ => null,
    };

    // Anti-theft and recovery software use WPBT too, and nothing on the PC identifies the program the table supplies now:
    // wpbbin.exe may be left from an earlier boot. Without the block there is no reading to base advice on.
    private ChecklistFinding? FirmwareApp() =>
        sources.AcpiTables().Contains("WPBT")
        && platform.Registry.Get(RegHive.HKLM, SessionManager, "DisableWpbtExecution")?.ToNative() is 1u
            ? Ok("WPBT present; blocked by Windows")
            : null;

    // Monitor

    // Only the primary desktop is checked; that doesn't establish which display the game uses.
    private ChecklistDisplay? DesktopDisplay() => sources.DesktopDisplay();

    private ChecklistFinding? Refresh()
    {
        if (DesktopDisplay() is not { } display || sources.DisplayRefresh(display.Device) is not { CurrentHz: >= 2 } rates
            || rates.MaxHz < rates.CurrentHz)
            return null;
        return rates.CurrentHz == rates.MaxHz
            ? Ok($"{display.Label}: {rates.CurrentHz} Hz, highest comparable driver mode")
            : Action($"{display.Label}: {rates.CurrentHz} Hz of {rates.MaxHz} Hz");
    }

    // NVIDIA

    private ChecklistFinding? Overlay() =>
        platform.Processes.IsRunning("NVIDIA Overlay")
        && sources.Programs().Any(p => p.Key.Equals(NvidiaAppKey, StringComparison.OrdinalIgnoreCase))
            ? Action("Overlay running", "Turn it off in the NVIDIA App if you don't use it.")
            : null;

    private ChecklistFinding? GSync()
    {
        // Without VRR possible or requested, NVIDIA reports nothing about G-SYNC on this link to check.
        if (DesktopDisplay() is not { } display || sources.NvidiaDisplay(display.Device) is not { } nvidia
            || !nvidia.VrrPossible && !nvidia.VrrRequested)
            return null;
        if (!nvidia.VrrRequested)
            return Ok($"{display.Label}: G-SYNC not requested");
        return nvidia.VrrPossible
            ? Ok($"{display.Label}: G-SYNC requested; VRR available")
            : Action($"{display.Label}: G-SYNC requested, VRR unavailable on this link",
                "Check the display and connection for G-SYNC support. If you prefer fixed refresh, turn the request off.");
    }

    private ChecklistFinding? Scaling()
    {
        if (DesktopDisplay() is not { Width: > 0, Height: > 0, NativeWidth: > 0, NativeHeight: > 0 } display
            || sources.NvidiaDisplay(display.Device) is null)
            return null;
        var preferred = $"{display.NativeWidth}x{display.NativeHeight}";
        return display.Width == display.NativeWidth && display.Height == display.NativeHeight
            ? Ok($"{display.Label}: desktop matches preferred {preferred}")
            : Action($"{display.Label}: {display.Width}x{display.Height}, preferred {preferred}",
                "Windows is using a different desktop mode than the display's preferred mode. Change only if the current resolution isn't intentional.");
    }

    /// <summary>
    /// The shader cache values that someone set in the profiles that the supported games use: the selected global profile,
    /// the base profile under a global preset, and the established profile of each game (<see cref="NvidiaAudit.ShaderCache"/>).
    /// No row without such a user value: then NVIDIA's values apply. The value line shows each of these values, and the note
    /// names exactly the values to change, each with its profile, so that the steps change no value without a problem. A
    /// size limit that the driver gives no default for is not compared, so the row is not Ok then: the note asks to check
    /// that limit against the needs of the games and names no change for it.
    /// </summary>
    private ChecklistFinding? ShaderCache()
    {
        if (_readings.Nvidia.Value is not { } snapshot)
            return null;
        var stored = NvidiaAudit.ShaderCache(snapshot);
        if (stored.Count == 0)
            return null;
        var detected = string.Join("; ", stored.Select(p => $"{CacheProfile(p, capital: true)}: {string.Join(", ", p.Values.Select(CacheValue))}"));
        var problems = stored.Where(p => p.Problems.Count > 0).ToList();
        var uncompared = stored.SelectMany(p => p.Values.Where(v => v.Uncompared).Select(v => (Profile: p, Value: v))).ToList();
        if (problems.Count == 0 && uncompared.Count == 0)
            return Ok(detected, "None of these values turns the shader cache off or limits its size below the driver default.");
        var why = problems.SelectMany(p => p.Problems).Select(v => v.Why).Distinct();
        // For the profile of a game, the note also says that NVIDIA does not document whether the driver reads a per-game value.
        var statements = problems.Select(p => p.Statement).Distinct();
        var change = problems.Count == 0 ? null
            : $"Change only these values: {string.Join("; ", problems.SelectMany(p => p.Problems.Select(v => CacheValueIn(p, v))))}.";
        var check = uncompared.Count == 0 ? null
            : $"The driver gives no default for {uncompared[0].Value.Setting}, so the check cannot tell if a size limit is below the default. "
                + "Check each size limit without a driver default against the needs of the games that you play: "
                + $"{string.Join("; ", uncompared.Select(u => CacheValueIn(u.Profile, u.Value)))}.";
        return Action(detected, Sentences([.. why, .. statements, change, check]));
    }

    /// <summary>
    /// The profile, e.g. profile "Valorant" of VALORANT, with a capital letter first at the start of a line. The name comes
    /// from the driver: a control character in it shows as its code (<see cref="NvidiaAudit.Printable"/>).
    /// </summary>
    private static string CacheProfile(NvidiaCacheProfile profile, bool capital)
    {
        var name = NvidiaAudit.Printable(profile.Profile);
        var text = profile.Role switch
        {
            NvidiaProfileRole.Global => $"global profile \"{name}\"",
            NvidiaProfileRole.Base => $"base profile \"{name}\" under the global preset",
            _ => $"profile \"{name}\" of {AndList(profile.Games.Select(g => g.Name))}",
        };
        return capital ? char.ToUpperInvariant(text[0]) + text[1..] : text;
    }

    private static string CacheValue(NvidiaCacheValue value) => $"{value.Setting} = {value.ValueText}"
        + (value.DefaultText is { } fallback ? $" (driver default: {fallback})" : value.Uncompared ? " (no driver default)" : "");

    /// <summary>A value in its profile, as the note names it, e.g. Shader Cache = Off in the profile "Valorant" of VALORANT.</summary>
    private static string CacheValueIn(NvidiaCacheProfile profile, NvidiaCacheValue value) =>
        $"{value.Setting} = {value.ValueText} in the {CacheProfile(profile, capital: false)}";

    // Games

    /// <summary>A game whose settings this build read: its rows, and the settings fact that holds for them.</summary>
    private sealed record GameRead(IGameModule Game, string Fact, GameRows Rows);

    /// <summary>
    /// The rows of each game whose settings can be read in this account's profile; none when they aren't the signed-in
    /// player's (<see cref="OtherAccount"/>).
    /// </summary>
    private List<GameRead> ReadGames(GameReadings readings)
    {
        var read = new List<GameRead>();
        if (OtherAccount is not null)
            return read;
        foreach (var (game, root) in games)
        {
            if (game.Settings is { } settings && Read(() => settings.Checklist.Read(root, readings)) is { } rows)
                read.Add(new(game, settings.Fact, rows));
        }
        return read;
    }

    /// <summary>Adds the rows of the game's own section that apply here; true when there is one.</summary>
    private bool AddGameRows(GameRead game, List<ChecklistItem> items, IReadOnlySet<string> done)
    {
        var before = items.Count;
        foreach (var (check, evidence) in game.Rows.Settings)
        {
            var id = SettingId(game.Game.Id, check.Setting);
            var entry = catalog.Find(id) is { } written ? written with { Tweak = written.Tweak ?? check.Tweak } : Entry(game, id, check);
            if (!Applies(entry))
                continue;
            var byHand = $"Set it to {check.Recommended}.";
            var finding = check.Status == CheckStatus.Change
                ? Action(check.Current, Sentences(entry.Tweak is { } tweak ? SetupOr(tweak, byHand) : byHand, evidence, check.Note))
                : Ok(check.Current, Sentences(evidence, check.Note));
            items.Add(Item(entry, finding, done));
        }
        return items.Count > before;
    }

    /// <summary>
    /// The text for a game setting the checklist files don't describe; <see cref="Item"/> adds Setup's step. It applies where
    /// the game's settings were read and the setting's own facts hold.
    /// </summary>
    private static ChecklistEntry Entry(GameRead game, string id, SettingCheck check)
    {
        string[] steps = check.Where.Length > 0 && check.Recommended.Length > 0
            ? [$"In {game.Game.Name}: Settings > {check.Where} > {check.Setting} > {check.Recommended}."]
            : [];
        return new ChecklistEntry(id, game.Game.Id, check.Setting, check.Note ?? "", steps, [], Tweak: check.Tweak,
            AppliesWhen: [game.Fact, .. check.AppliesWhen]);
    }

    /// <summary>The id of a game setting's row: "valorant" and "NVIDIA Reflex" → "valorant.nvidia-reflex".</summary>
    internal static string SettingId(string game, string setting) => $"{game}.{Slug(setting)}";

    [GeneratedRegex("[^a-z0-9]+")]
    private static partial Regex NotSlug();

    /// <summary>"NVIDIA Reflex" → "nvidia-reflex".</summary>
    internal static string Slug(string setting) => NotSlug().Replace(setting.ToLowerInvariant(), "-").Trim('-');

    // Network

    private ChecklistFinding? Wired()
    {
        if (sources.DefaultRoute() is not { Hardware: true, Connected: true } link)
            return null;
        return link.Medium switch
        {
            Ethernet => Ok($"Wired: {Adapter(link)}"),
            NativeWifi or WirelessLan => Action($"Wi-Fi: {Adapter(link)}", "Try Ethernet if your PC has a port and a wired connection is available."),
            _ => null,
        };
    }

    private NetworkLink? EthernetLink() =>
        sources.DefaultRoute() is { Hardware: true, Connected: true, Medium: Ethernet } link ? link : null;

    private ChecklistFinding? LinkSpeed()
    {
        if (EthernetLink() is not { ReceiveBitsPerSecond: > 0, TransmitBitsPerSecond: > 0 } link
            || link.Duplex is not (LinkDuplex.Half or LinkDuplex.Full))
            return null;
        var speed = Math.Min(link.ReceiveBitsPerSecond, link.TransmitBitsPerSecond);
        var detected = $"{Speed(speed)}, {(link.Duplex == LinkDuplex.Full ? "full duplex" : "half duplex")}";
        // The negotiated duplex is independent of the vendor's optional advanced property.
        if (link.Duplex == LinkDuplex.Half)
            return Action(detected, "Check this PC's Ethernet cable and adapter settings.");

        var speedDuplex = sources is ISpeedDuplexReader reader
            ? reader.SpeedDuplex(link.Name)
            : platform.NetAdapters.Get("*SpeedDuplex")
                .FirstOrDefault(p => p.Adapter.Equals(link.Name, StringComparison.OrdinalIgnoreCase));
        if (speedDuplex is { Value: { } forced } && forced != "0"
            && speedDuplex.ValidValues.Contains(forced) && speedDuplex.ValidValues.Contains("0"))
            return Action(detected, "Speed & Duplex is forced on this adapter. Set it back to Auto Negotiation: Zeroframe's scan fix does.");
        return Ok(detected);
    }

    private ChecklistFinding? LinkErrors()
    {
        // Cumulative errors do not show whether a link has a current problem.
        if (EthernetLink()?.Counters is not { ReceiveErrors: 0, SendErrors: 0 } counters)
            return null;
        var packets = counters.Received + counters.Sent;
        return packets > 0
            ? Ok($"0 adapter errors; {packets.ToString("N0", CultureInfo.InvariantCulture)} successful packets")
            : null;
    }

    private PortHistory ReadPortHistory()
    {
        var month = TimeSpan.FromDays(30);
        var week = TimeSpan.FromDays(7);
        var events = sources.SystemEvents("Tcpip", PortExhaustionEventIds, month);
        var now = _clock.GetUtcNow();
        var recentCount = 0;
        var monthCount = 0;
        DateTimeOffset? latest = null;
        foreach (var entry in events)
        {
            var age = now - entry.Time;
            if (age < TimeSpan.Zero || age > month)
                continue;
            monthCount++;
            if (age <= week)
                recentCount++;
            if (latest is null || entry.Time > latest.Value)
                latest = entry.Time;
        }
        return new(recentCount, monthCount, latest?.ToUniversalTime());
    }

    private static string Adapter(NetworkLink link) => link.Description.Length > 0 ? link.Description : link.Name;

    // Shared

    private static string Day(DateOnly date) => date.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);

    private static string Speed(ulong bitsPerSecond) => bitsPerSecond >= 1_000_000_000
        ? $"{(bitsPerSecond / 1e9).ToString("0.#", CultureInfo.InvariantCulture)} Gbps"
        : $"{bitsPerSecond / 1_000_000} Mbps";

    /// <summary>"a", "a and b", "a, b and c".</summary>
    private static string AndList(IEnumerable<string> parts) => parts.ToList() switch
    {
        [var one] => one,
        var list => string.Join(", ", list.Take(list.Count - 1)) + " and " + list[^1],
    };

    private static string? Sentences(params string?[] parts) =>
        parts.Where(p => !string.IsNullOrEmpty(p)).ToList() is { Count: > 0 } list ? string.Join(" ", list) : null;
}
