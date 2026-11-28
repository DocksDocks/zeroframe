namespace Zeroframe.Core.Catalog;

/// <summary>
/// Processor power settings Zeroframe reads or guards, by GUID. Each GUID was read with <c>powercfg /qh</c> on Windows 11
/// 26H2 and matches its Microsoft Learn page under windows-hardware/customize/power-settings where the page gives one.
/// </summary>
public static class PowerSettings
{
    /// <summary>Processor power management (SUB_PROCESSOR).</summary>
    public static readonly Guid ProcessorSubgroup = new("54533251-82be-4824-96c1-47b60b740d00");

    /// <summary>IDLEDISABLE: 1 stops every core entering an idle state.</summary>
    public static readonly Guid IdleDisable = new("5d76a2ca-e8c0-402f-a133-2158492d58ad");

    /// <summary>IDLESTATEMAX, IDLEPROMOTE, IDLEDEMOTE, IDLECHECK and IDLESCALING: how Windows picks idle states.</summary>
    public static readonly Guid[] IdleTuning =
    [
        new("9943e905-9a30-4ec1-9b99-44dd3b76f7a2"),
        new("7b224883-b3cc-4d79-819f-8374152cbe7c"),
        new("4b92d758-5a24-4851-a470-815d78aee119"),
        new("c4581c31-89ab-4597-8e2b-9c9cab440e6b"),
        new("6c2993b0-8f48-481f-bcc6-00dd2742aa06"),
    ];

    /// <summary>PERFBOOSTMODE: 0 is Disabled on every platform type (Learn's table); 2 is Aggressive or Enabled.</summary>
    public static readonly Guid BoostMode = new("be337238-0d82-4146-a960-4f3749d470c7");

    /// <summary>PROCTHROTTLEMAX (MaxPerformance): maximum processor state, 0-100 %.</summary>
    public static readonly Guid MaxState = new("bc5038f7-23e0-4960-96da-33abaf5935ec");

    /// <summary>
    /// PROCTHROTTLEMAX and its PROCTHROTTLEMAX1 and PROCTHROTTLEMAX2 for processor power efficiency classes 1 and 2, which
    /// Learn's MaxPerformance page lists as MaxPerformance1 and /qh lists even on a CPU that isn't hybrid. On a hybrid CPU
    /// they are its faster cores: a core with a higher efficiency class has more performance and less efficiency (Learn's
    /// PROCESSOR_RELATIONSHIP). The index is the class.
    /// </summary>
    public static readonly Guid[] MaxStates = [MaxState, new("bc5038f7-23e0-4960-96da-33abaf5935ed"), new("bc5038f7-23e0-4960-96da-33abaf5935ee")];

    /// <summary>PROCTHROTTLEMIN (MinPerformance): minimum processor state, 0-100 %.</summary>
    public static readonly Guid MinState = new("893dee8e-2bef-41e0-89c6-b55d0929964c");

    /// <summary>PROCFREQMAX (MaxFrequency): a cap in MHz. Learn lists 100-64000; High performance and Balanced ship 0.</summary>
    public static readonly Guid MaxFrequency = new("75b0ae3f-bce0-45a7-8c89-c9611c25e100");

    /// <summary>PROCFREQMAX and its PROCFREQMAX1 and PROCFREQMAX2 for efficiency classes 1 and 2 (Learn: MaxFrequency1), by class.</summary>
    public static readonly Guid[] MaxFrequencies = [MaxFrequency, new("75b0ae3f-bce0-45a7-8c89-c9611c25e101"), new("75b0ae3f-bce0-45a7-8c89-c9611c25e102")];

    /// <summary>PERFEPP (PerfEnergyPreference): 0 programs the CPPC energy performance preference to favour performance.</summary>
    public static readonly Guid EnergyPreference = new("36687f9e-e3a5-4dbf-b1dc-15eb381c6863");

    /// <summary>CPMINCORES: core parking minimum cores, %.</summary>
    public static readonly Guid CoreParkingMinCores = new("0cc5b647-c1df-4637-891a-dec35c318583");

    /// <summary>
    /// The user's timeouts, in seconds (0 is never), by subgroup: VIDEOIDLE (turn off display after) and VIDEODIM (dim
    /// display after) in SUB_VIDEO, STANDBYIDLE (sleep after) and HIBERNATEIDLE (hibernate after) in SUB_SLEEP.
    /// </summary>
    public static readonly (Guid Subgroup, Guid Setting)[] Timeouts =
    [
        (new("7516b95f-f776-4464-8c53-06167f40cc99"), new("3c0bc021-c8a8-4e07-a973-6b14cbcb2b7e")),
        (new("7516b95f-f776-4464-8c53-06167f40cc99"), new("17aaa29b-8b43-4b94-aafe-35f64daaf1ee")),
        (new("238c9fa8-0aad-41ed-83f4-97be242c8f20"), new("29f6c1db-86da-48c5-9fdb-f2b67b1f44da")),
        (new("238c9fa8-0aad-41ed-83f4-97be242c8f20"), new("9d7815a6-7ee4-497e-8888-515a05f02364")),
    ];

    /// <summary>
    /// The subgroup of every setting the catalog or the scanner reads or writes, as <c>powercfg /qh</c> lists them. Windows
    /// answers a setting read under another subgroup with error 2, as it does a setting the PC lacks, which the handler
    /// reports as not applicable: so the catalog validator checks each pair here, and the scanner's tests its fixes.
    /// </summary>
    public static readonly IReadOnlyDictionary<Guid, Guid> Subgroups = new Dictionary<Guid, Guid>
    {
        [CoreParkingMinCores] = ProcessorSubgroup,
        [IdleDisable] = ProcessorSubgroup,
        [BoostMode] = ProcessorSubgroup,
        [MaxState] = ProcessorSubgroup,
        [MaxStates[1]] = ProcessorSubgroup,
        [MaxStates[2]] = ProcessorSubgroup,
        [MinState] = ProcessorSubgroup,
        [MaxFrequency] = ProcessorSubgroup,
        [MaxFrequencies[1]] = ProcessorSubgroup,
        [MaxFrequencies[2]] = ProcessorSubgroup,
        [EnergyPreference] = ProcessorSubgroup,
        // PCI Express: Link State Power Management (ASPM).
        [new("ee12f906-d277-404b-b6da-e5fa1a576df5")] = new("501a4d13-42af-4429-9fd1-a8218c268e20"),
        // USB settings: USB selective suspend setting.
        [new("48e6b7a6-50f5-4782-a5d4-53bb8f07e226")] = new("2a737441-1930-4402-8d77-b2bebba308a3"),
        // Hard disk: Turn off hard disk after.
        [new("6738e2c4-e8a5-4a42-b16a-e040e769756e")] = new("0012ee47-9041-4b5d-9b77-535fba8b1442"),
        // Wireless Adapter Settings: Power Saving Mode.
        [new("12bbebe6-58d6-4636-95bb-3217ef867c1a")] = new("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1"),
    };

    /// <summary>Why a power setting operation names the wrong subgroup or a setting the table lacks, or null when it's listed.</summary>
    public static string? SubgroupProblem(Guid subgroup, Guid setting) =>
        !Subgroups.TryGetValue(setting, out var listed) ? $"power setting {setting} isn't in PowerSettings.Subgroups (read it with powercfg /qh)"
        : listed != subgroup ? $"power setting {setting} is in subgroup {listed}, not {subgroup}"
        : null;
}
