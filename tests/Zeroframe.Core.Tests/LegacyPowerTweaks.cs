using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The power plan tweaks that released versions applied (<c>power.plan</c> and <c>power.plan-always</c>), as power.json had
/// them. The catalog no longer has them, but their journals still undo through the powerPlan, powerSetting and powerActive
/// handlers, so tests of those handlers and of such journals build them here.
/// </summary>
internal static class LegacyPowerTweaks
{
    public const string PlanId = "power.plan";
    public const string AlwaysId = "power.plan-always";

    /// <summary>The Zeroframe plan's fixed GUID.</summary>
    public static readonly Guid Scheme = new("56728049-b47c-47c3-9afb-a2fcb3bffa3a");

    private static PowerSettingOp Setting(string subgroup, string setting, string label, uint ac) =>
        new() { Scheme = Scheme, Subgroup = new(subgroup), Setting = new(setting), Label = label, Ac = ac };

    public static Tweak Plan { get; } = new()
    {
        Id = PlanId, Category = "power", Title = "Zeroframe power plan", Description = "No parking, no link sleep",
        Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = ["competitive"], AppliesWhen = ["form.desktop"],
        EvidenceNote = "A copy of High performance with core parking and PCIe link power saving off.",
        UndoNote = "Switches back to the plan that was active before if this one is active, then deletes the plan if Zeroframe created it.",
        Sources = [new("Microsoft: powercfg command-line options", "https://learn.microsoft.com/en-us/windows-hardware/design/device-experiences/powercfg-command-line-options")],
        Operations =
        [
            new PowerPlanOp { Scheme = Scheme, BaseScheme = PowerSchemes.HighPerformance, Name = "Zeroframe", KeepTimeouts = true },
            Setting("54533251-82be-4824-96c1-47b60b740d00", "0cc5b647-c1df-4637-891a-dec35c318583", "Core parking minimum cores (%)", 100),
            Setting("54533251-82be-4824-96c1-47b60b740d00", "5d76a2ca-e8c0-402f-a133-2158492d58ad", "Processor idle disable (keep 0)", 0),
            Setting("501a4d13-42af-4429-9fd1-a8218c268e20", "ee12f906-d277-404b-b6da-e5fa1a576df5", "PCI Express link state power management", 0),
            Setting("2a737441-1930-4402-8d77-b2bebba308a3", "48e6b7a6-50f5-4782-a5d4-53bb8f07e226", "USB selective suspend", 0),
            Setting("0012ee47-9041-4b5d-9b77-535fba8b1442", "6738e2c4-e8a5-4a42-b16a-e040e769756e", "Turn off hard disk after (s)", 0),
            Setting("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1", "12bbebe6-58d6-4636-95bb-3217ef867c1a", "Wireless adapter power saving", 0),
            Setting("54533251-82be-4824-96c1-47b60b740d00", "893dee8e-2bef-41e0-89c6-b55d0929964c", "Minimum processor state (%)", 100),
            Setting("54533251-82be-4824-96c1-47b60b740d00", "bc5038f7-23e0-4960-96da-33abaf5935ec", "Maximum processor state (%)", 100),
            Setting("54533251-82be-4824-96c1-47b60b740d00", "36687f9e-e3a5-4dbf-b1dc-15eb381c6863", "Processor energy performance preference (%)", 0),
            Setting("54533251-82be-4824-96c1-47b60b740d00", "be337238-0d82-4146-a960-4f3749d470c7", "Processor performance boost mode", 2),
        ],
    };

    public static Tweak Always { get; } = new()
    {
        Id = AlwaysId, Category = "power", Title = "Zeroframe plan always on", Description = "Active, so its settings apply",
        Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = ["competitive"], AppliesWhen = ["form.desktop"], DependsOn = [PlanId],
        EvidenceNote = "Windows uses only the active plan, so the Zeroframe plan does nothing until it's active.",
        UndoNote = "Switches back to the plan that was active before, unless you picked another one since.",
        Sources = [new("Microsoft: Power policy settings", "https://learn.microsoft.com/en-us/windows/win32/power/power-policy-settings")],
        Operations = [new PowerActiveOp { Scheme = Scheme }],
    };

    /// <summary><paramref name="catalog"/> with both tweaks added, for code that looks tweaks up by id.</summary>
    public static TweakCatalog With(TweakCatalog catalog) => new([.. catalog.Tweaks, Plan, Always]);
}
