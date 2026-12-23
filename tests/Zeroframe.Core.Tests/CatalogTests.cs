using System.Reflection;
using System.Text.Json.Serialization;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class CatalogTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    [Fact]
    public void Embedded_catalog_passes_validation()
    {
        Assert.Empty(Catalog.Validate());
        Assert.NotEmpty(Catalog.Tweaks);
    }

    [Theory]
    [MemberData(nameof(ChecklistTests.OverclockTerms), MemberType = typeof(ChecklistTests))]
    public void No_tweak_overclocks(string term)
    {
        Assert.Empty(Catalog.Tweaks
            .Where(t => new[] { t.Title, t.Description, t.EvidenceNote, t.UndoNote }.Any(text => ChecklistTests.Mentions(text, term)))
            .Select(t => t.Id));
    }

    [Fact]
    public void Every_operation_kind_has_a_handler()
    {
        var handlers = HandlerSet.CreateDefault(new FakePlatform().Context);
        var kinds = typeof(Operation).GetCustomAttributes<JsonDerivedTypeAttribute>().Select(a => a.DerivedType).ToList();

        Assert.NotEmpty(kinds);
        Assert.All(kinds, kind => Assert.True(handlers.Handles(kind), $"No handler for {kind.Name}"));
    }

    [Fact]
    public void No_two_tweaks_write_one_registry_value_differently()
    {
        var conflicts = Catalog.Tweaks
            .SelectMany(t => t.Operations.OfType<RegistryOp>().Select(op => (Tweak: t.Id, Op: op)))
            .GroupBy(x => RegistryHandler.FullPath(x.Op.Hive, x.Op.Path, x.Op.Name), StringComparer.OrdinalIgnoreCase)
            .Where(g => g.Select(x => x.Op.Delete ? "(delete)" : RegistryHandler.Target(x.Op).Display()).Distinct().Count() > 1)
            .Select(g => $"{g.Key}: {string.Join(", ", g.Select(x => x.Tweak))}")
            .ToList();

        Assert.Empty(conflicts);
    }

    [Fact]
    public void Validator_reports_broken_entries()
    {
        var broken = new Tweak
        {
            Id = "telemetry.Bad_Id", Category = "network", Title = "t", Description = "one two three four five six seven",
            Evidence = Evidence.Harmful, Tier = Tier.Safe, Profiles = ["nope"], AppliesWhen = ["gpu.voodoo"],
            DependsOn = ["telemetry.missing"], AskInSetup = true, EvidenceNote = "", UndoNote = "u",
            Operations =
            [
                new RegistryOp { Hive = RegHive.HKCU, Path = @"HKEY_CURRENT_USER\Software", Name = "x", Value = System.Text.Json.JsonSerializer.SerializeToElement(1) },
                new ServiceOp { Name = "vgc", Start = ServiceStart.Disabled },
            ],
        };

        var errors = new TweakCatalog([broken]).Validate();

        Assert.Contains(errors, e => e.Contains("id must look like"));
        Assert.Contains(errors, e => e.Contains("must start with its category"));
        Assert.Contains(errors, e => e.Contains("unknown profile"));
        Assert.Contains(errors, e => e.Contains("unknown condition"));
        Assert.Contains(errors, e => e.Contains("depends on unknown tweak"));
        Assert.Contains(errors, e => e.Contains("can't be Safe tier"));
        Assert.Contains(errors, e => e.Contains("needs sources"));
        Assert.Contains(errors, e => e.Contains("evidenceNote and undoNote"));
        Assert.Contains(errors, e => e.Contains("must not include the hive"));
        Assert.Contains(errors, e => e.Contains("per-user changes need scope"));
        Assert.Contains(errors, e => e.Contains("Vanguard"));
        Assert.Contains(errors, e => e.Contains("only Moderate tweaks can askInSetup"));
        Assert.Contains(errors, e => e.Contains("askInSetup and loses go together"));
        Assert.Contains(errors, e => e.Contains("title must be 3-5 words"));
        Assert.Contains(errors, e => e.Contains("description must be at most 6 words"));

        // A driver install is a tweak of its own in "drivers" that restarts as its list entry says, and setup never makes one
        // that undo takes back by default.
        var driver = RealtekDriver;
        Assert.Contains("fix a published security flaw", Assert.Single(new TweakCatalog([driver]).Validate()));
        string[] DriverErrors(Tweak t) => [.. new TweakCatalog([t]).Validate()];
        Assert.Contains(DriverErrors(driver with { Operations = [.. driver.Operations, new ServiceOp { Name = "SysMain", Start = ServiceStart.Disabled }] }),
            e => e.Contains("a driverUpdate tweak has no other operation"));
        Assert.Contains(DriverErrors(driver with { Id = "network.realtek-lan", Category = "network" }),
            e => e.Contains("driverUpdate tweaks need category \"drivers\" and scope \"machine\""));
        Assert.Contains(DriverErrors(driver with { RequiresReboot = true }), e => e.Contains("requiresReboot must be false"));
        Assert.Contains(DriverErrors(driver with { Tier = Tier.Safe }), e => e.Contains("setup never installs an optional driver by default"));
        Assert.Contains(DriverErrors(driver with { Operations = [new DriverUpdateOp { Driver = "nvidia-gpu" }] }), e => e.Contains("isn't on Zeroframe's list"));
    }

    /// <summary>A tweak installing the driver of the list's Realtek entry, which released versions installed and which names no flaw.</summary>
    private static readonly Tweak RealtekDriver = new()
    {
        Id = "drivers.realtek-lan", Category = "drivers", Title = "Realtek Ethernet driver update", Description = "Newer optional driver",
        Evidence = Evidence.Situational, Tier = Tier.Moderate, Profiles = ["competitive"], EvidenceNote = "e", UndoNote = "u",
        Sources = [new Source("Microsoft", "https://learn.microsoft.com/")], Operations = [new DriverUpdateOp { Driver = "realtek-lan" }],
    };

    [Fact]
    public void A_driver_tweak_must_name_the_security_flaw_its_driver_fixes()
    {
        const string bulletin = "https://www.amd.com/en/resources/product-security/bulletin/amd-sb-1009.html";
        // The Realtek entry stays on the list only so undo finds what an earlier version installed.
        Assert.Contains("fix a published security flaw", Assert.Single(new TweakCatalog([RealtekDriver]).Validate()));
        // The PSP fix names CVE-2021-26333 and AMD's bulletin, and its sources link that bulletin.
        var psp = Catalog.Find("drivers.amd-psp")!;
        Assert.Empty(new TweakCatalog([psp]).Validate());
        var unlinked = psp with { Sources = [.. psp.Sources.Where(s => s.Url != bulletin)] };
        Assert.Contains(new TweakCatalog([unlinked]).Validate(), e => e.Contains("sources must link"));
    }

    [Fact]
    public void Released_driver_entries_stay_listed()
    {
        // Undo looks journal entries up by these ids.
        Assert.All(new[] { DriverUpdates.AmdPsp, "realtek-lan" }, id => Assert.NotNull(DriverUpdates.Find(id)));
        Assert.Equal(DriverUndo.Keep, DriverUpdates.Find(DriverUpdates.AmdPsp)!.Undo);
        // Undo checks a journal entry's Update Catalog package against these, so they are never edited: a later version
        // gets a pin after them.
        Assert.Equal(["5AC17715A3298CB41976C3D05FB6D543EA63FA99C5E08844E664998C8EED822D"],
            DriverUpdates.Find(DriverUpdates.AmdPsp)!.Catalog.Take(1).Select(p => p.Sha256));
        Assert.Equal(["E6CB34F14FF3365036F2AD2E1D26BB03A986A00D41C868D3A78853230E7DBD6F"],
            DriverUpdates.Find("realtek-lan")!.Catalog.Take(1).Select(p => p.Sha256));
        // Released versions installed the Realtek driver for its fixes; it names no flaw, so no tweak may install it again.
        Assert.Null(DriverUpdates.Find("realtek-lan")!.Fixes);
    }

    [Fact]
    public void Titles_fit_a_row_and_app_rows_may_be_just_the_name()
    {
        var app = Catalog.Find("apps.clipchamp")!;

        Assert.Empty(new TweakCatalog([app with { Title = "Clipchamp" }]).Validate());
        Assert.Contains(new TweakCatalog([app with { Title = "Remove the Clipchamp video editor app" }]).Validate(), e => e.Contains("title must be 1-5 words"));
        // A row that also changes settings isn't an app row.
        var onedrive = Catalog.Find("apps.onedrive")!;
        Assert.Contains(new TweakCatalog([onedrive with { Title = "OneDrive" }]).Validate(), e => e.Contains("title must be 3-5 words"));
    }

    [Fact]
    public void A_tweak_changes_only_policies_or_only_preferences()
    {
        var policy = Catalog.Find("gamebar.capture-policy")!;
        var preference = Catalog.Find("gamebar.capture-off")!;
        var mixed = preference with { Operations = [.. preference.Operations, .. policy.Operations] };

        Assert.Empty(new TweakCatalog([policy, preference]).Validate());
        Assert.Contains(new TweakCatalog([mixed]).Validate(), e => e.Contains("must all be policies"));
        // A per-user policy is still a policy: it goes with another policy, not with a per-user preference.
        var userPolicy = Catalog.Find("ads.suggestions-policy")!;
        var otherUserPolicy = Catalog.Find("ai.copilot-user")!;
        Assert.Empty(new TweakCatalog([userPolicy with { Operations = [.. userPolicy.Operations, .. otherUserPolicy.Operations] }]).Validate());
        Assert.Contains(new TweakCatalog([userPolicy with { Operations = [.. userPolicy.Operations, .. preference.Operations] }]).Validate(),
            e => e.Contains("must all be policies"));
    }

    [Fact]
    public void No_tweak_mixes_machine_and_per_user_operations()
    {
        // Zeroframe's service makes the machine's changes and the user's own process the per-user ones (M4), so the four
        // tweaks that mixed them were split: each id kept the machine's part.
        foreach (var (machine, user) in new[]
                 {
                     ("ai.click-to-do", "ai.click-to-do-user"), ("ai.copilot", "ai.copilot-user"),
                     ("ads.consumer-features", "ads.consumer-features-user"), ("ads.search-web", "ads.search-web-user"),
                 })
        {
            Assert.Equal(TweakScope.Machine, Catalog.Find(machine)!.Scope);
            Assert.All(Catalog.Find(machine)!.Operations, op => Assert.Equal(RegHive.HKLM, Assert.IsType<RegistryOp>(op).Hive));
            Assert.Equal(TweakScope.User, Catalog.Find(user)!.Scope);
            Assert.Equal(RegHive.HKCU, Assert.IsType<RegistryOp>(Assert.Single(Catalog.Find(user)!.Operations)).Hive);
        }
        var copilot = Catalog.Find("ai.copilot-user")!;
        var mixed = copilot with { Operations = [.. copilot.Operations, .. Catalog.Find("ai.copilot")!.Operations] };

        Assert.Contains(new TweakCatalog([mixed]).Validate(), e => e.Contains("a user tweak makes only per-user changes"));
        // A machine tweak with a per-user change was refused already.
        Assert.Contains(new TweakCatalog([mixed with { Scope = TweakScope.Machine }]).Validate(), e => e.Contains("per-user changes need scope"));
    }

    [Fact]
    public void A_power_setting_names_the_subgroup_powercfg_lists_it_in()
    {
        // Windows reads a setting under another subgroup as missing (error 2), so a typo would read as not applicable.
        var plan = LegacyPowerTweaks.Plan;
        var epp = plan.Operations.OfType<PowerSettingOp>().Single(o => o.Setting == PowerSettings.EnergyPreference);
        var usb = plan.Operations.OfType<PowerSettingOp>().Single(o => o.Label == "USB selective suspend");
        Tweak With(PowerSettingOp op) => plan with { Operations = [.. plan.Operations, op] };

        Assert.Empty(new TweakCatalog([plan]).Validate());
        Assert.Contains(new TweakCatalog([With(epp with { Subgroup = usb.Subgroup })]).Validate(),
            e => e.Contains($"is in subgroup {PowerSettings.ProcessorSubgroup}, not {usb.Subgroup}"));
        Assert.Contains(new TweakCatalog([With(epp with { Setting = Guid.NewGuid() })]).Validate(), e => e.Contains("isn't in PowerSettings.Subgroups"));
    }

    [Fact]
    public void A_power_setting_sets_ac_dc_or_both()
    {
        // A side left out isn't written, so an operation with neither would change nothing and always read as applied.
        var plan = LegacyPowerTweaks.Plan;
        var epp = plan.Operations.OfType<PowerSettingOp>().Single(o => o.Setting == PowerSettings.EnergyPreference);
        Tweak With(PowerSettingOp op) => plan with { Operations = [.. plan.Operations.Select(o => o == epp ? op : o)] };

        Assert.Empty(new TweakCatalog([With(epp with { Ac = null, Dc = 0 })]).Validate());
        Assert.Empty(new TweakCatalog([With(epp with { Dc = 0 })]).Validate());
        Assert.Contains(new TweakCatalog([With(epp with { Ac = null })]).Validate(), e => e.Contains("needs an AC or DC value"));
    }

    [Fact]
    public void Changes_for_new_accounts_are_the_machines()
    {
        var change = new RegistryOp { Hive = RegHive.DefaultUser, Path = @"Software\Microsoft\Windows\CurrentVersion\Run", Name = "OneDriveSetup", Delete = true };
        var machine = Catalog.Find("apps.onedrive-new-users")! with { Operations = [change] };

        Assert.Empty(new TweakCatalog([machine]).Validate());
        Assert.Contains(new TweakCatalog([machine with { Scope = TweakScope.User }]).Validate(), e => e.Contains("Default user changes need scope \"machine\""));
    }

    [Fact]
    public void A_catalog_tweak_that_removes_Edge_fails_validation()
    {
        var edge = Catalog.Find("apps.clipchamp")! with { Operations = [new AppxRemoveOp { Name = "Microsoft.MicrosoftEdge.Stable" }] };

        Assert.Contains(new TweakCatalog([edge]).Validate(), e => e.Contains("App Microsoft.MicrosoftEdge.Stable is on the keep list."));
    }

    [Fact]
    public void No_catalog_change_blocks_installs_or_uninstalls_through_Edge_Update()
    {
        // Install, InstallDefault and Uninstall{channel}: Edge Update's policies that keep Edge or WebView2 off the PC, or take Edge off.
        var installs = Catalog.Tweaks
            .SelectMany(t => t.Operations.Select(op => (t.Id, Op: op)))
            .Where(x => x.Op switch
            {
                RegistryOp r => IsEdgeUpdateInstallPolicy(r.Path, r.Name),
                RegistryFlagsOp f => IsEdgeUpdateInstallPolicy(f.Path, f.Name),
                _ => false,
            })
            .Select(x => x.Id);

        Assert.Empty(installs);
    }

    private static bool IsEdgeUpdateInstallPolicy(string path, string name) =>
        path.Equals(@"SOFTWARE\Policies\Microsoft\EdgeUpdate", StringComparison.OrdinalIgnoreCase)
        && (name.StartsWith("Install", StringComparison.OrdinalIgnoreCase) || name.StartsWith("Uninstall", StringComparison.OrdinalIgnoreCase));

    [Fact]
    public void Explorer_restarts_for_the_catalogs_settings_it_reads_only_at_start()
    {
        var atStart = Catalog.Tweaks.Where(t => t.Operations.Any(ExplorerRestart.ReadAtStart)).Select(t => t.Id).Order(StringComparer.Ordinal);

        Assert.Equal(["ads.start-recommended", "shell.classic-context-menu", "shell.file-extensions", "shell.hidden-files", "shell.hide-gallery", "shell.taskbar-left"], atStart);
        // The policy counts in either hive, as winutil sets it in HKLM.
        Assert.True(ExplorerRestart.ReadAtStart(new RegistryOp
        {
            Hive = RegHive.HKLM, Path = @"SOFTWARE\Policies\Microsoft\Windows\Explorer", Name = "HideRecommendedSection",
            Value = System.Text.Json.JsonSerializer.SerializeToElement(1),
        }));
    }

    [Fact]
    public void Setup_asks_only_about_features_it_names()
    {
        var snipping = Catalog.Find("apps.snipping-tool")!;
        var unasked = Catalog.Find("apps.camera")! with { AskInSetup = false };

        Assert.True(snipping.AskInSetup);
        Assert.Equal("Win+Shift+S screenshots", snipping.Loses);
        Assert.Contains(new TweakCatalog([unasked]).Validate(), e => e.Contains("askInSetup and loses go together"));
        Assert.All(Catalog.Tweaks.Where(t => t.AskInSetup), t => Assert.Equal(Tier.Moderate, t.Tier));
    }

    [Fact]
    public void Setup_suggests_removing_only_features_it_asks_about()
    {
        var unasked = Catalog.Find("telemetry.diagnostic-data")! with { SuggestRemove = true };

        Assert.Contains(new TweakCatalog([unasked]).Validate(), e => e.Contains("only askInSetup tweaks can suggestRemove"));
        // Suggestions for first runs, not saved answers or proof that a feature is unused.
        Assert.Equal(
            ["ads.start-recommended", "apps.m365-companions", "apps.outlook", "apps.phone-link", "apps.xbox-components",
                "services.print-spooler-off", "telemetry.cloud-search", "telemetry.find-my-device", "telemetry.location"],
            Catalog.Tweaks.Where(t => t.SuggestRemove).Select(t => t.Id).Order(StringComparer.Ordinal));
    }

    [Fact]
    public void Mouse_acceleration_off_is_on_by_default_in_both_profiles()
    {
        var tweak = Catalog.Find("input.mouse-acceleration-off");

        Assert.NotNull(tweak);
        Assert.Equal(Tier.Safe, tweak.Tier);
        Assert.Equal(new[] { "debloat", "competitive" }, tweak.Profiles);
    }

    [Fact]
    public void Store_and_WebView2_are_never_removed()
    {
        Assert.NotNull(Guardrails.Check(new AppxRemoveOp { Name = "Microsoft.WindowsStore" }));
        Assert.NotNull(Guardrails.Check(new AppxRemoveOp { Name = "Microsoft.Win32WebViewHost" }));
        Assert.DoesNotContain(Catalog.Tweaks.SelectMany(t => t.Operations).OfType<RegistryOp>(),
            op => op.Path.Contains("EdgeUpdate", StringComparison.OrdinalIgnoreCase) && op.Name.Contains("F3017226", StringComparison.OrdinalIgnoreCase));
    }

    private const string ModuleFile = ".tweaks.json";

    /// <summary>Each game module's installed fact, and the module.</summary>
    private static readonly Dictionary<string, IGameModule> GameFacts =
        GameModules.All.Where(m => m.Detection is not null).ToDictionary(m => m.Detection!.Fact);

    /// <summary>Every module's processes, each once ignoring case, as <see cref="GameModules.Processes"/> lists them.</summary>
    private static string[] GameProcesses => [.. GameModules.All.SelectMany(m => m.Processes).Distinct(StringComparer.OrdinalIgnoreCase)];

    [Fact]
    public void A_tweak_that_needs_a_game_comes_from_that_games_module_file()
    {
        var files = TweakCatalog.ReadEmbedded();

        Assert.Contains(files, f => f.File == "Zeroframe.Catalog.valorant.tweaks.json");
        Assert.DoesNotContain(files, f => f.File == "Zeroframe.Catalog.valorant.json");
        Assert.All(files, f =>
        {
            string[] module = f.File.EndsWith(ModuleFile, StringComparison.Ordinal)
                ? [f.File[TweakCatalog.ResourcePrefix.Length..^ModuleFile.Length]]
                : [];
            Assert.All(f.Tweaks, t => Assert.Equal(module, t.AppliesWhen.Where(GameFacts.ContainsKey).Select(fact => GameFacts[fact].Id)));
        });
    }

    [Fact]
    public void Validation_refuses_a_game_tweak_outside_its_module_file_and_one_inside_that_doesnt_need_the_game()
    {
        var gated = Catalog.Find("valorant.vsync-off")!;
        var ungated = Catalog.Find("network.eee-off")!;

        var problems = TweakCatalog.FileProblems(
        [
            ("Zeroframe.Catalog.network.json", [gated, ungated]),
            ("Zeroframe.Catalog.valorant.tweaks.json", [gated, ungated]),
            ("Zeroframe.Catalog.unknown-game.tweaks.json", [ungated]),
        ], GameModules.All);

        Assert.Equal(
        [
            "valorant.vsync-off: it needs app.valorant, so it belongs in valorant.tweaks.json",
            "network.eee-off: a tweak in valorant.tweaks.json needs app.valorant",
            "Zeroframe.Catalog.unknown-game.tweaks.json: no game module has the id unknown-game",
        ], problems);
    }

    [Fact]
    public void VALORANTs_CPU_priority_needs_VALORANT() =>
        Assert.Contains(ValorantModule.Instance.Detection.Fact, Catalog.Find("graphics.valorant-priority")!.AppliesWhen);

    private static IEnumerable<string[]> Waits(IEnumerable<Tweak> tweaks) => tweaks.SelectMany(t => t.Operations)
        .Select(op => op switch { DisplayRefreshOp d => d.RequiresClosed, DriverUpdateOp u => u.RequiresClosed, _ => null })
        .OfType<string[]>();

    [Fact]
    public void Core_display_and_driver_changes_wait_for_every_game_that_only_the_modules_name()
    {
        var core = TweakCatalog.ReadEmbedded().Where(f => !f.File.EndsWith(ModuleFile, StringComparison.Ordinal)).SelectMany(f => f.Tweaks).ToList();
        var loaded = Catalog.Tweaks.Where(t => core.Any(c => c.Id == t.Id)).ToList();

        Assert.NotEmpty(Waits(core));
        Assert.All(Waits(core), names => Assert.Empty(names.Intersect(GameProcesses, StringComparer.OrdinalIgnoreCase)));
        Assert.All(Waits(loaded), names => Assert.All(GameProcesses, process => Assert.Contains(process, names)));
        Assert.Equal(GameProcesses, Waits([Catalog.Find("graphics.highest-refresh-rate")!]).Single());
        Assert.Equal(GameProcesses, Waits([Catalog.Find("drivers.amd-psp")!]).Single());
    }

    [Theory]
    [InlineData("RainbowSix")]
    [InlineData("League of Legends")]
    public void Display_and_driver_changes_wait_while_a_session_only_game_runs(string process)
    {
        var fake = new FakePlatform();
        fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 240]);
        fake.Processes.Running.Add(process);
        var refresh = Assert.IsType<DisplayRefreshOp>(Assert.Single(Catalog.Find("graphics.highest-refresh-rate")!.Operations));
        var driver = Assert.IsType<DriverUpdateOp>(Assert.Single(Catalog.Find("drivers.amd-psp")!.Operations));

        Assert.Equal($"Close {process} before applying.", new DisplayRefreshHandler(fake.Context).Evaluate(refresh).Note);
        Assert.Contains(process, driver.RequiresClosed);
    }

    [Theory]
    [InlineData("power")]
    [InlineData("scan")]
    [InlineData("session")]
    public void A_game_module_cant_take_a_core_category(string id) =>
        Assert.Equal([$"{id}: a core name, never a game module's id"],
            TweakCatalog.ModuleRefusals([ValorantModule.Instance, new GameModuleTests.ExampleGame(id)]));

    [Fact]
    public void VALORANT_keeps_its_own_category() => Assert.Empty(TweakCatalog.ModuleRefusals(GameModules.All));

    [Fact]
    public void A_game_modules_category_passes_the_id_rule()
    {
        var tweak = Catalog.Find("network.eee-off")! with { Id = "example-game.some-tweak", Category = "example-game" };

        Assert.Empty(new TweakCatalog([tweak]).Validate());
    }
}
