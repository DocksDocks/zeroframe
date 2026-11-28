using System.ComponentModel;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class DriverUpdateTests : IDisposable
{
    // This PC's PSP and network adapter, read on 2026-10-29.
    private const string Psp = @"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00\4&1fde7688&0&0141";
    private const string Nic = @"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16\1";
    private const string Amd = "Advanced Micro Devices Inc.";
    private const string PspKept =
        "Install AMD PSP driver 5.17.0.0 or newer from Windows Update or Microsoft's Update Catalog (stays installed on undo): AMD PSP driver 5.46.0.0 "
        + "stays installed: it fixes CVE-2021-26333.";
    private static readonly ApplyOptions Confirmed = new() { AllowInstalls = true };

    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();
    private static readonly Tweak PspFix = Catalog.Find("drivers.amd-psp")!;
    private static readonly Tweak GreenEthernet = Catalog.Find("network.realtek-green-ethernet-off")!;

    /// <summary>
    /// The tweak released versions installed the Realtek driver with, as drivers.json had it: journals name it, and undo of
    /// such an install still runs from the entry on Zeroframe's list, although the catalog no longer offers the tweak.
    /// </summary>
    internal static readonly Tweak ReleasedRealtekLan = new()
    {
        Id = "drivers.realtek-lan", Category = "drivers", Title = "Realtek Ethernet driver update", Description = "Newer driver, Windows Update or Catalog",
        Evidence = Evidence.Situational, Tier = Tier.Moderate, Profiles = ["competitive"], AppliesWhen = ["nic.realtek"],
        EvidenceNote = "Zeroframe installs Realtek's newer driver for the RTL8168 from Windows Update, as an optional update. Where Windows Update "
            + "doesn't offer it, Zeroframe installs Realtek's 10.79.50.1003 package from Microsoft's Update Catalog, the exact copy on its list, once "
            + "its size, SHA-256 and Microsoft signature match. Realtek publishes no latency data for it, so take it for its fixes. The network drops "
            + "for a few seconds while it installs, and Green Ethernet off is checked again after.",
        UndoNote = "Removes the new driver package (pnputil, never forced) and the adapter goes back to the driver it had. Zeroframe saves a copy "
            + "of that driver first and checks Windows still has it before removing anything. The network drops for a few seconds.",
        Sources =
        [
            new("Microsoft: PnPUtil command syntax", "https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/pnputil-command-syntax"),
            new("Microsoft: Automatic and optional driver distribution rules",
                "https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/understanding-windows-update-automatic-and-optional-rules-for-driver-distribution"),
        ],
        Operations = [new DriverUpdateOp { Driver = "realtek-lan", RequiresClosed = ["VALORANT-Win64-Shipping", "VALORANT", "Riot Client", "RiotClientServices"] }],
    };

    private readonly TempDatabase _db = new();
    private readonly SqliteJournalStore _journal;

    public DriverUpdateTests() => _journal = new SqliteJournalStore(_db.Database);

    public void Dispose() => _db.Dispose();

    [Fact]
    public void Evaluating_never_calls_Windows_Update()
    {
        var fake = ThisPc();
        var engine = Engine(fake);

        Assert.Equal(TweakState.NotApplied, engine.Evaluate(PspFix).State);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(ReleasedRealtekLan).State);
        foreach (var tweak in Catalog.Tweaks)
            engine.Evaluate(tweak);

        Assert.Equal((0, 0, 0), (fake.WindowsUpdate.Searches, fake.WindowsUpdate.Downloads, fake.WindowsUpdate.Installs));
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Equal(0, fake.Management.Calls);
    }

    [Fact]
    public void A_driver_below_the_floor_is_pending_and_names_the_floor()
    {
        var engine = Engine(ThisPc());

        var evaluation = Evaluation(engine, PspFix);

        Assert.Equal(OpStatus.Pending, evaluation.Status);
        Assert.Equal("4.13.0.0 (Advanced Micro Devices Inc.)", evaluation.Current);
        Assert.Equal("5.17.0.0 or newer", evaluation.Target);
        Assert.Equal("Versions before 5.17.0.0 have CVE-2021-26333.", evaluation.Note);
        Assert.Equal("Install AMD PSP driver 5.17.0.0 or newer from Windows Update or Microsoft's Update Catalog (stays installed on undo)",
            engine.Describe(PspFix.Operations[0]));
        Assert.Equal("Install Realtek Ethernet driver 10.79.50.1003 or newer from Windows Update or Microsoft's Update Catalog", engine.Describe(ReleasedRealtekLan.Operations[0]));
    }

    [Theory]
    [InlineData(Amd, "5.17.0.0", OpStatus.Satisfied)]
    [InlineData("Advanced Micro Devices, Inc.", "5.46.0.0", OpStatus.Satisfied)]
    [InlineData(Amd, "5.16.0.0", OpStatus.Pending)]
    // Windows' own driver for the device is never the fix, whatever its version.
    [InlineData("Microsoft", "10.0.26100.1", OpStatus.Pending)]
    public void Only_a_listed_providers_driver_at_the_floor_is_in_place(string provider, string version, OpStatus status)
    {
        var fake = ThisPc();
        fake.Drivers.AddPackage("oem18.inf", "amdpsp.inf_amd64_other", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices",
            DriverUpdates.SecurityDevices, provider, version, new(2026, 1, 1));
        fake.Drivers.Install(Psp, "oem18.inf");

        var evaluation = Evaluation(Engine(fake), PspFix);

        Assert.Equal(status, evaluation.Status);
        if (status == OpStatus.Satisfied)
            Assert.Equal((version, "Stays installed on undo: it fixes CVE-2021-26333."), (evaluation.Current, evaluation.Note));
        else
            Assert.Equal($"{version} ({provider})", evaluation.Current);
    }

    [Fact]
    public void No_device_two_devices_or_another_class_doesnt_apply()
    {
        var none = ThisPc();
        none.Drivers.Devices.Remove(Psp);
        // pnputil /uninstall would take the driver off both.
        var two = ThisPc();
        two.Drivers.AddDevice(@"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16\2", "oem14.inf");
        // Windows' placeholder for a PSP without AMD's driver.
        var placeholder = ThisPc();
        placeholder.Drivers.AddPackage("machine.inf", "machine.inf_amd64_inbox", "machine.inf", @"PCI\VEN_1022&DEV_1486", "System",
            new Guid("4d36e97d-e325-11ce-bfc1-08002be10318"), "Microsoft", "10.0.26100.1", new(2006, 6, 21));
        placeholder.Drivers.Install(Psp, "machine.inf");

        var reports = new[] { Engine(none).Evaluate(PspFix), Engine(two).Evaluate(ReleasedRealtekLan), Engine(placeholder).Evaluate(PspFix) };

        Assert.All(reports, r => Assert.Equal(TweakState.NotApplicable, r.State));
        Assert.Equal(
            [
                "This PC has no device for the AMD PSP driver",
                "Found 2 such devices; Zeroframe updates this driver only on a PC with one",
                "Blocked: the device runs a System driver",
            ],
            reports.Select(r => r.StateReason));
    }

    [Fact]
    public void A_device_waiting_for_a_restart_reads_as_unknown()
    {
        var fake = ThisPc();
        fake.Drivers.Devices[Psp] = fake.Drivers.Devices[Psp] with { Problem = 14 };
        var engine = Engine(fake);

        var report = engine.Evaluate(PspFix);

        Assert.Equal((TweakState.Unknown, "Restart Windows to finish installing its driver"), (report.State, report.StateReason));
        Assert.Null(engine.Apply([PspFix], Confirmed).BatchId);
        // On the fix already, it is in place, and the restart finishes it.
        fake.Drivers.AddPackage("oem18.inf", "amdpsp.inf_amd64_new", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices",
            DriverUpdates.SecurityDevices, Amd, "5.46.0.0", new(2026, 3, 2));
        fake.Drivers.Install(Psp, "oem18.inf");
        var evaluation = Evaluation(engine, PspFix);
        Assert.Equal((OpStatus.Satisfied, "Restart Windows to finish installing it. Stays installed on undo: it fixes CVE-2021-26333."),
            (evaluation.Status, evaluation.Note));
        Assert.Equal(0, fake.WindowsUpdate.Searches);
    }

    [Theory]
    [InlineData("service", "Windows Update's service is turned off; Zeroframe doesn't turn it on")]
    [InlineData("server", "An administrator points Windows Update at a company server; Zeroframe doesn't go around it")]
    [InlineData("policy", "A policy keeps drivers out of Windows Update here")]
    [InlineData("policy's other name", "A policy keeps drivers out of Windows Update here")]
    [InlineData("driver source", "An administrator gets drivers from a company server; Zeroframe doesn't go around it")]
    [InlineData("driver source set", "An administrator gets drivers from a company server; Zeroframe doesn't go around it")]
    // The same policies set through an MDM such as Intune, and the source Windows Update resolved from both.
    [InlineData("mdm server", "An administrator points Windows Update at a company server; Zeroframe doesn't go around it")]
    [InlineData("mdm server of another type", "An administrator points Windows Update at a company server; Zeroframe doesn't go around it")]
    [InlineData("mdm policy", "A policy keeps drivers out of Windows Update here")]
    [InlineData("mdm policy of another value", "A policy keeps drivers out of Windows Update here")]
    [InlineData("mdm policy without a value", "A policy keeps drivers out of Windows Update here")]
    [InlineData("resolved driver source", "An administrator gets drivers from a company server; Zeroframe doesn't go around it")]
    // Either source blocks, whichever Windows applies.
    [InlineData("group policy allows, mdm excludes", "A policy keeps drivers out of Windows Update here")]
    [InlineData("group policy without a server, mdm server", "An administrator points Windows Update at a company server; Zeroframe doesn't go around it")]
    [InlineData("mdm ignores group policy", "A policy keeps drivers out of Windows Update here")]
    [InlineData("unreadable", "Zeroframe can't read this PC's Windows Update policies, so it doesn't install drivers here")]
    public void A_disabled_service_a_company_server_or_a_driver_policy_doesnt_apply(string blocker, string reason)
    {
        var fake = ThisPc();
        // Nor does the Update Catalog's package, which would come next.
        fake.WindowsUpdate.Offers.Clear();
        const string policies = DriverUpdateHandler.WindowsUpdatePolicies;
        const string mdm = DriverUpdateHandler.MdmUpdatePolicies;
        switch (blocker)
        {
            case "mdm server":
                fake.Registry.Set(RegHive.HKLM, mdm, "UpdateServiceUrl", RegValue.String("https://wsus.example:8530"));
                break;
            case "mdm server of another type":
                fake.Registry.Set(RegHive.HKLM, mdm, "UpdateServiceUrl", RegValue.Dword(1));
                break;
            case "mdm policy":
                fake.Registry.Set(RegHive.HKLM, mdm, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(1));
                break;
            case "mdm policy of another value":
                fake.Registry.Set(RegHive.HKLM, mdm, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(2));
                break;
            // Microsoft doesn't name the values there; this one is how Windows marks a policy a provider set.
            case "mdm policy without a value":
                fake.Registry.Set(RegHive.HKLM, mdm, "ExcludeWUDriversInQualityUpdate_ProviderSet", RegValue.Dword(1));
                break;
            case "resolved driver source":
                fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.UpdatePolicyState, "SetPolicyDrivenUpdateSourceForDriverUpdates", RegValue.Dword(1));
                break;
            case "group policy allows, mdm excludes":
                fake.Registry.Set(RegHive.HKLM, policies, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(0));
                fake.Registry.Set(RegHive.HKLM, mdm, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(1));
                break;
            case "group policy without a server, mdm server":
                fake.Registry.Set(RegHive.HKLM, policies + @"\AU", "UseWUServer", RegValue.Dword(0));
                fake.Registry.Set(RegHive.HKLM, mdm, "UpdateServiceUrl", RegValue.String("https://wsus.example:8530"));
                break;
            // Windows then ignores Group Policy for Windows Update, which Zeroframe doesn't: a policy from either still blocks.
            case "mdm ignores group policy":
                fake.Registry.Set(RegHive.HKLM, mdm, "IgnoreWindowsUpdateGroupPolicies", RegValue.Dword(1));
                fake.Registry.Set(RegHive.HKLM, policies, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(1));
                break;
            case "unreadable":
                fake.Registry.Unreadable.Add(mdm);
                break;
            case "service":
                fake.Services.State["wuauserv"] = new ServiceState(ServiceStart.Disabled, Running: false);
                break;
            case "server":
                fake.Registry.Set(RegHive.HKLM, policies + @"\AU", "UseWUServer", RegValue.Dword(1));
                break;
            case "policy":
                fake.Registry.Set(RegHive.HKLM, policies, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(1));
                break;
            // The name Windows Autopatch's troubleshooting page gives the value.
            case "policy's other name":
                fake.Registry.Set(RegHive.HKLM, policies, "ExcludeWUDriversFromQualityUpdates", RegValue.Dword(1));
                break;
            // Drivers from the company's server by default once the source is set per class of update.
            case "driver source":
                fake.Registry.Set(RegHive.HKLM, policies + @"\AU", "UseUpdateClassPolicySource", RegValue.Dword(1));
                break;
            default:
                fake.Registry.Set(RegHive.HKLM, policies + @"\AU", "UseUpdateClassPolicySource", RegValue.Dword(1));
                fake.Registry.Set(RegHive.HKLM, policies, "SetPolicyDrivenUpdateSourceForDriverUpdates", RegValue.Dword(1));
                break;
        }
        var engine = Engine(fake);

        var report = engine.Evaluate(ReleasedRealtekLan);

        Assert.Equal((TweakState.NotApplicable, reason), (report.State, report.StateReason));
        Assert.Null(engine.Apply([ReleasedRealtekLan], Confirmed).BatchId);
        Assert.Equal(0, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
    }

    [Fact]
    public void A_policy_that_takes_drivers_from_Windows_Update_doesnt_block()
    {
        var fake = ThisPc();
        fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.WindowsUpdatePolicies + @"\AU", "UseUpdateClassPolicySource", RegValue.Dword(1));
        fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.WindowsUpdatePolicies, "SetPolicyDrivenUpdateSourceForDriverUpdates", RegValue.Dword(0));

        Assert.Equal(TweakState.NotApplied, Engine(fake).Evaluate(ReleasedRealtekLan).State);
    }

    [Theory]
    [InlineData("mdm allows drivers")]
    [InlineData("mdm without a server")]
    [InlineData("unconfigured resolved state")]
    [InlineData("resolved Windows Update")]
    [InlineData("csp defaults")]
    public void Policies_that_leave_drivers_on_Windows_Update_dont_block(string policy)
    {
        var fake = ThisPc();
        var registry = fake.Registry;
        const string state = DriverUpdateHandler.UpdatePolicyState;
        switch (policy)
        {
            case "mdm allows drivers":
                registry.Set(RegHive.HKLM, DriverUpdateHandler.MdmUpdatePolicies, "ExcludeWUDriversInQualityUpdate", RegValue.Dword(0));
                registry.Set(RegHive.HKLM, DriverUpdateHandler.MdmUpdatePolicies, "ExcludeWUDriversInQualityUpdate_ProviderSet", RegValue.Dword(1));
                break;
            case "mdm without a server":
                registry.Set(RegHive.HKLM, DriverUpdateHandler.MdmUpdatePolicies, "UpdateServiceUrl", RegValue.String(""));
                break;
            // What a PC no policy sets reads there, as on the one these tests were written on.
            case "unconfigured resolved state":
                registry.Set(RegHive.HKLM, state, "UseUpdateClassPolicySource", RegValue.Dword(0));
                foreach (var source in new[] { "Feature", "Quality", "Driver", "Other" })
                    registry.Set(RegHive.HKLM, state, $"SetPolicyDrivenUpdateSourceFor{source}Updates", RegValue.Dword(uint.MaxValue));
                break;
            case "resolved Windows Update":
                registry.Set(RegHive.HKLM, state, "SetPolicyDrivenUpdateSourceForDriverUpdates", RegValue.Dword(0));
                break;
            // The Policy CSP's own defaults, which every PC holds: drivers from WSUS, at a server named "CorpWSUS".
            default:
                registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\PolicyManager\default\Update\SetPolicyDrivenUpdateSourceForDriverUpdates", "value", RegValue.Dword(1));
                registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\PolicyManager\default\Update\UpdateServiceUrl", "value", RegValue.String("CorpWSUS"));
                registry.Set(RegHive.HKLM, @"SOFTWARE\Microsoft\PolicyManager\default\Update\ExcludeWUDriversInQualityUpdate", "value", RegValue.Dword(1));
                break;
        }

        Assert.Equal(TweakState.NotApplied, Engine(fake).Evaluate(ReleasedRealtekLan).State);
    }

    [Fact]
    public void Installs_are_skipped_unless_the_run_allows_them()
    {
        var fake = ThisPc();

        var result = Engine(fake).Apply([PspFix], new ApplyOptions());

        var skipped = Assert.Single(result.Tweaks);
        Assert.Equal(("Installs run only when you apply from Zeroframe's app or the CLI and confirm them.", (string?)null),
            (skipped.Skipped, skipped.Error));
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(0, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
    }

    [Fact]
    public void Installing_from_the_service_account_is_refused()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.RunsAsSystem = true;

        var result = Engine(fake).Apply([PspFix], Confirmed);

        var refused = Assert.Single(result.Tweaks);
        Assert.Equal(("Zeroframe installs drivers only when you run it, never from its service.", (string?)null), (refused.Error, refused.Skipped));
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(0, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
    }

    [Fact]
    public void A_running_game_refuses_before_anything_is_journaled()
    {
        var fake = ThisPc();
        // By name, as a snapshot of the process list sees it: Zeroframe never opens a game's process.
        fake.Processes.Running.Add("Riot Client");
        var engine = Engine(fake);

        Assert.Equal("Close Riot Client before applying.", Evaluation(engine, ReleasedRealtekLan).Note);
        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal("Close Riot Client first: installing the driver restarts the device.", Assert.Single(result.Tweaks).Error);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(0, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
    }

    [Theory]
    [InlineData("offline", "Can't reach Windows Update. Connect to the internet and run setup again.")]
    [InlineData("busy", "Windows Update is installing something else. Run setup again once it's done.")]
    [InlineData("restart", "Restart Windows first: an earlier update is waiting for it.")]
    public void Offline_busy_or_waiting_for_a_restart_skips_and_the_rest_still_apply(string state, string reason)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offline = state == "offline";
        fake.WindowsUpdate.Busy = state == "busy";
        fake.WindowsUpdate.RestartPending = state == "restart";
        var steps = new Steps();

        var result = Engine(fake).Apply([ReleasedRealtekLan, Other], Confirmed with { Progress = steps });

        var skipped = result.Tweaks.Single(t => t.TweakId == ReleasedRealtekLan.Id);
        Assert.Equal((reason, (string?)null, 0), (skipped.Skipped, skipped.Error, skipped.Changed));
        Assert.Equal(reason, steps.Single(s => s.TweakId == ReleasedRealtekLan.Id && s.Status == TweakStepStatus.Skipped).Message);
        Assert.Null(result.Tweaks.Single(t => t.TweakId == Other.Id).Error);
        Assert.Equal([Other.Id], _journal.Load(result.BatchId!)!.Entries.Select(e => e.TweakId));
        // No copy of the old driver either: that comes after Windows Update answered.
        Assert.Empty(fake.Drivers.Calls);
        Assert.Equal(0, fake.WindowsUpdate.Installs);
    }

    [Fact]
    public void An_update_that_asks_for_a_licence_is_skipped_never_accepted()
    {
        var fake = ThisPc();
        ChangeOffer(fake, 0, o => o with { EulaAccepted = false, Title = "Advanced Micro Devices, Inc. - SecurityDevices - 5.46.0.0" });

        var result = Engine(fake).Apply([PspFix], Confirmed);

        Assert.Equal(
            "Windows Update's \"Advanced Micro Devices, Inc. - SecurityDevices - 5.46.0.0\" asks you to accept a licence, which Zeroframe never does "
            + "for you. Install it yourself from Settings > Windows Update > Advanced options > Optional updates if you want it.",
            Assert.Single(result.Tweaks).Skipped);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((1, 0, 0), (fake.WindowsUpdate.Searches, fake.WindowsUpdate.Downloads, fake.WindowsUpdate.Installs));
    }

    [Fact]
    public void The_Windows_Update_adapter_never_accepts_a_licence_or_forces()
    {
        // Read as source: a test never makes the adapter, which could reach Windows Update. IDispatch matches names
        // without case, so neither does this.
        var src = Path.Combine(HostTests.RepoRoot(), "src");
        var agent = File.ReadAllText(Path.Combine(src, "Zeroframe.Core", "Platform", "Windows", "WindowsUpdateAgent.cs"));
        foreach (var member in new[] { "AcceptEula", "IsForced", "Commit", "RunWizard" })
            Assert.DoesNotContain(member, agent, StringComparison.OrdinalIgnoreCase);
        Assert.Contains("AllowSourcePrompts = false", agent, StringComparison.Ordinal);
        // Nothing else makes Windows Update's objects.
        Assert.Equal(["WindowsUpdateAgent.cs"], Directory.EnumerateFiles(src, "*.cs", SearchOption.AllDirectories)
            .Where(f => File.ReadAllText(f).Contains("Microsoft.Update.", StringComparison.OrdinalIgnoreCase))
            .Select(f => Path.GetFileName(f)));
    }

    [Fact]
    public void Every_driver_adapter_refuses_SYSTEM_before_it_changes_anything()
    {
        // Read as source: a test never runs as SYSTEM, and never starts pnputil, expand, a download or Windows Update. Each
        // adapter checks for itself, whatever the handler checked.
        var windows = Path.Combine(HostTests.RepoRoot(), "src", "Zeroframe.Core", "Platform", "Windows");
        foreach (var (file, method, change) in new[]
                 {
                     ("WindowsDeviceDrivers.cs", "private static int Pnputil(", "Process.Start("),
                     ("WindowsDriverCatalog.cs", "public DownloadedFile Download(", "client.Send("),
                     ("WindowsDriverCatalog.cs", "public ExpandedPackage Expand(", "SecureDirectory.CreateNew("),
                     ("WindowsUpdateAgent.cs", "private T Run<T>(", "_work.Add("),
                 })
        {
            var source = File.ReadAllText(Path.Combine(windows, file));
            var start = source.IndexOf(method, StringComparison.Ordinal);
            Assert.True(start >= 0, $"{file} has no {method}");
            var body = source[start..];
            Assert.InRange(body.IndexOf("RefuseSystem();", StringComparison.Ordinal), 0, body.IndexOf(change, StringComparison.Ordinal));
        }
    }

    [Theory]
    [InlineData("provider", "Windows Update's driver is from Microsoft, which Zeroframe doesn't install.")]
    [InlineData("bundle", "It would ask questions while installing, so Zeroframe leaves it to Windows Update.")]
    [InlineData("input", "It would ask questions while installing, so Zeroframe leaves it to Windows Update.")]
    public void Offers_from_other_providers_bundles_or_needing_input_are_refused_without_the_Catalog(string rule, string reason)
    {
        var fake = ThisPc();
        Func<DriverOffer, DriverOffer> change = rule switch
        {
            "provider" => o => o with { Provider = "Microsoft" },
            "bundle" => o => o with { Bundled = true },
            _ => o => o with { NeedsInput = true },
        };
        ChangeOffer(fake, 0, change);

        var result = Engine(fake).Apply([PspFix], Confirmed);

        Assert.Equal(reason, Assert.Single(result.Tweaks).Skipped);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((0, 0), (fake.WindowsUpdate.Downloads, fake.WindowsUpdate.Installs));
        // Windows Update offers the device a driver, just not one Zeroframe installs.
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
    }

    [Fact]
    public void Windows_Update_s_offer_installs_with_nothing_from_the_Catalog()
    {
        var fake = ThisPc();

        var result = Engine(fake).Apply([PspFix, ReleasedRealtekLan], Confirmed);

        Assert.All(result.Tweaks, t => Assert.Null(t.Error ?? t.Skipped));
        Assert.Equal(2, fake.WindowsUpdate.Installs);
        string[] subjects =
        [
            fake.Drivers.CatalogFiles["amdpsp.inf_amd64_new"]!,
            fake.Drivers.CatalogFiles["rt640x64.inf_amd64_new"]!,
        ];
        Assert.Equal(subjects, fake.DriverCatalog.SignerFiles);
        Assert.Equal(subjects.Select(path => "signer " + Path.GetFileName(path)), fake.DriverCatalog.Calls);
        Assert.Equal(["amdpsp.inf_amd64_new", "rt640x64.inf_amd64_new"], fake.Drivers.CatalogFileCalls.Select(p => p.PackageId));
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/add-driver");
        Assert.All(_journal.Load(result.BatchId!)!.Entries, e => Assert.Equal(DriverSource.WindowsUpdate, Snapshot(e).Source));
    }

    [Theory]
    // Windows Update's offer names the PSP but asks for a licence, though Zeroframe can't date it.
    [InlineData("licence", "Windows Update's \"Advanced Micro Devices Inc. - SecurityDevices - 5.46.0.0\" asks you to accept a licence, which Zeroframe "
        + "never does for you. Install it yourself from Settings > Windows Update > Advanced options > Optional updates if you want it.")]
    [InlineData("class", "which is a System driver for this device, not a SecurityDevices one")]
    [InlineData("no class", "which doesn't name its driver's class")]
    [InlineData("no date", "which doesn't date its driver")]
    [InlineData("no device", "which doesn't name the device it's for")]
    [InlineData("class-wide id", @"which names this device only as PCI\CC_1080")]
    public void An_offer_Zeroframe_can_t_check_is_refused_without_the_Catalog(string rule, string reason)
    {
        var fake = ThisPc();
        fake.Drivers.Devices[Psp] = fake.Drivers.Devices[Psp] with { CompatibleIds = [@"PCI\VEN_1022&DEV_1486", @"PCI\CC_1080"] };
        ChangeOffer(fake, 0, rule switch
        {
            "licence" => o => o with { EulaAccepted = false, Date = null },
            "class" => o => o with { DriverClass = "System" },
            "no class" => o => o with { DriverClass = null },
            "no date" => o => o with { Date = null },
            "no device" => o => o with { HardwareId = null },
            _ => o => o with { HardwareId = @"PCI\CC_1080" },
        });

        var result = Engine(fake).Apply([PspFix], Confirmed);

        var skipped = Assert.Single(result.Tweaks).Skipped;
        if (rule == "licence")
            Assert.Equal(reason, skipped);
        else
            Assert.Equal($"Windows Update offers \"Advanced Micro Devices Inc. - SecurityDevices - 5.46.0.0\", {reason}, so Zeroframe installs neither it "
                + "nor the Update Catalog's AMD PSP driver.", skipped);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((0, 0), (fake.WindowsUpdate.Downloads, fake.WindowsUpdate.Installs));
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.Drivers.Calls);
    }

    [Theory]
    [InlineData("none")]
    // Another AMD device's driver, or one no newer than the device's.
    [InlineData("device")]
    [InlineData("older")]
    public void When_Windows_Update_offers_nothing_newer_the_pinned_Catalog_package_installs(string rule)
    {
        var fake = ThisPc();
        if (rule == "none")
            fake.WindowsUpdate.Offers.RemoveAt(0);
        else
            ChangeOffer(fake, 0, rule switch
            {
                "device" => o => o with { HardwareId = @"PCI\VEN_1022&DEV_1487" },
                _ => o => o with { Date = new DateOnly(2019, 5, 1) },
            });
        var pin = DriverUpdates.Find(DriverUpdates.AmdPsp)!.Catalog[^1];
        var engine = Engine(fake);

        var result = engine.Apply([PspFix], Confirmed);

        var applied = Assert.Single(result.Tweaks);
        Assert.Equal(((string?)null, (string?)null, 1), (applied.Error, applied.Skipped, applied.Changed));
        Assert.Equal((0, 0), (fake.WindowsUpdate.Downloads, fake.WindowsUpdate.Installs));
        // Each check before the next step reads the file, and the download gone once pnputil has it.
        var cab = Path.Combine(WindowsDeviceDrivers.ExportRoot, "1-catalog-amdpsp", "package.cab");
        Assert.Equal(["folder amdpsp", "download " + pin.Url, "signer package.cab", "expand package.cab", "signer amdpsp.cat", "read amdpsp.inf", "remove"],
            fake.DriverCatalog.Calls);
        Assert.Equal([["/add-driver", Path.Combine(Path.GetDirectoryName(cab)!, "files", "amdpsp.inf"), "/install"]], fake.Drivers.Calls);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Empty(fake.Drivers.Exports);
        var saved = Snapshot(Assert.Single(_journal.Load(result.BatchId!)!.Entries));
        Assert.Equal((DriverSource.Catalog, (OfferRecord?)null), (saved.Source, saved.Offer));
        Assert.Equal(new CatalogRecord(pin.Url, pin.Sha256, "amdpsp.inf", "5.46.0.0", Path.GetDirectoryName(cab)!), saved.Catalog! with { Manifest = null });
        // What pnputil was checked against: the pinned cab, and each pinned file in files\, as hashed right after expanding.
        Assert.Equal(["package.cab", .. pin.Files.Select(f => @"files\" + f)], saved.Catalog.Manifest!.Files.Select(f => f.Path));
        Assert.Equal((pin.Bytes, pin.Sha256), (saved.Catalog.Manifest.Files[0].Bytes, saved.Catalog.Manifest.Files[0].Sha256));
        Assert.True(saved.Installed?.Verified);
        Assert.Equal(("5.46.0.0", "amdpsp.inf_amd64_catalog"), (fake.Drivers.Devices[Psp].Version, saved.Installed!.Package.PackageId));
        Assert.Equal(TweakState.Applied, engine.Evaluate(PspFix).State);
    }

    private const string Organization = "Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and an organization manages this PC, "
        + "so Zeroframe doesn't install it from Microsoft's Update Catalog. Install it from Windows Update once it's offered there, or ask whoever manages this PC.";

    private const string UpdatePolicies = "Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and Windows Update for Business policies "
        + "on this PC hold back updates or choose where they come from, so Zeroframe doesn't install it from Microsoft's Update Catalog. Install it from "
        + "Windows Update once it's offered there.";

    [Theory]
    [InlineData("mdm policies", Organization)]
    [InlineData("deferral", UpdatePolicies)]
    [InlineData("dual scan", UpdatePolicies)]
    [InlineData("class source", UpdatePolicies)]
    [InlineData("quality from Windows Update", UpdatePolicies)]
    [InlineData("quality from WSUS", UpdatePolicies)]
    // Windows' own answers, which hold when someone signed in deleted the registry's MDM values.
    [InlineData("enrolled", Organization)]
    [InlineData("joined", Organization)]
    [InlineData("domain", Organization)]
    [InlineData("unknown", "Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and Zeroframe can't tell whether an organization "
        + "manages this PC, so it doesn't install it from Microsoft's Update Catalog. Install it from Windows Update once it's offered there.")]
    public void A_managed_PC_gets_no_Update_Catalog_package(string signal, string reason)
    {
        var fake = ThisPc();
        // An administrator hasn't approved the driver, so Windows Update offers nothing.
        fake.WindowsUpdate.Offers.Clear();
        const string state = DriverUpdateHandler.UpdatePolicyState;
        switch (signal)
        {
            case "mdm policies":
                fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.MdmUpdatePolicies, "SetActiveHours", RegValue.Dword(1));
                break;
            case "deferral":
                fake.Registry.Set(RegHive.HKLM, state, "IsDeferralIsActive", RegValue.Dword(1));
                break;
            case "dual scan":
                fake.Registry.Set(RegHive.HKLM, state, "IsWUfBDualScanActive", RegValue.Dword(1));
                break;
            case "class source":
                fake.Registry.Set(RegHive.HKLM, state, "UseUpdateClassPolicySource", RegValue.Dword(1));
                break;
            case "quality from Windows Update":
                fake.Registry.Set(RegHive.HKLM, state, "SetPolicyDrivenUpdateSourceForQualityUpdates", RegValue.Dword(0));
                break;
            case "quality from WSUS":
                fake.Registry.Set(RegHive.HKLM, state, "SetPolicyDrivenUpdateSourceForQualityUpdates", RegValue.Dword(1));
                break;
            case "enrolled":
                fake.Management.Mdm = true;
                break;
            case "joined":
                fake.Management.Entra = true;
                break;
            case "domain":
                fake.Management.Domain = true;
                break;
            default:
                fake.Management.Failure = new DllNotFoundException("mdmregistration.dll");
                break;
        }
        var before = fake.Dump();
        var engine = Engine(fake);
        // Evaluating can't ask Windows Update, so the install is still listed.
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(ReleasedRealtekLan).State);

        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal(reason, Assert.Single(result.Tweaks).Skipped);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(1, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_managed_PC_still_installs_what_Windows_Update_offers()
    {
        var fake = ThisPc();
        fake.Management.Mdm = true;
        fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.MdmUpdatePolicies, "SetActiveHours", RegValue.Dword(1));

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Null(Assert.Single(result.Tweaks).Error);
        Assert.Equal(1, fake.WindowsUpdate.Installs);
        Assert.Equal(0, fake.Management.Calls);
    }

    [Fact]
    public void Zeroframe_s_own_update_tweaks_leave_the_Update_Catalog_open()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        // update.no-auto-restart and update.active-hours, and what an unconfigured PC's resolved state reads.
        const string au = DriverUpdateHandler.WindowsUpdatePolicies + @"\AU";
        fake.Registry.Set(RegHive.HKLM, au, "NoAutoRebootWithLoggedOnUsers", RegValue.Dword(1));
        foreach (var (name, value) in new[] { ("SetActiveHours", 1u), ("ActiveHoursStart", 8u), ("ActiveHoursEnd", 2u) })
            fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.WindowsUpdatePolicies, name, RegValue.Dword(value));
        foreach (var name in new[] { "IsDeferralIsActive", "IsWUfBDualScanActive", "UseUpdateClassPolicySource" })
            fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.UpdatePolicyState, name, RegValue.Dword(0));
        foreach (var source in new[] { "Feature", "Quality", "Driver", "Other" })
            fake.Registry.Set(RegHive.HKLM, DriverUpdateHandler.UpdatePolicyState, $"SetPolicyDrivenUpdateSourceFor{source}Updates", RegValue.Dword(uint.MaxValue));

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal(((string?)null, (string?)null), (Assert.Single(result.Tweaks).Error, result.Tweaks[0].Skipped));
        Assert.Equal("download " + DriverUpdates.Find("realtek-lan")!.Catalog[^1].Url, fake.DriverCatalog.Calls[1]);
        Assert.Equal(3, fake.Management.Calls);
    }

    [Theory]
    [InlineData("size")]
    [InlineData("hash")]
    [InlineData("unsigned cab")]
    [InlineData("another signer")]
    [InlineData("another root")]
    [InlineData("extra file")]
    [InlineData("missing file")]
    [InlineData("folder")]
    [InlineData("unsigned catalog")]
    [InlineData("DriverVer")]
    [InlineData("no DriverVer")]
    [InlineData("install section's DriverVer")]
    [InlineData("other device")]
    [InlineData("class-wide id")]
    public void A_Catalog_package_that_isn_t_the_pinned_one_is_refused_with_nothing_installed(string tampered)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var cab = fake.DriverCatalog.Cab("realtek-lan");
        var inf = cab.Files["rt640x64.inf"];
        var other = new FileSigner("Contoso", DriverUpdates.MicrosoftRoot);
        var before = fake.Dump();
        var (expected, changed) = tampered switch
        {
            "size" => ("the download is 598114 bytes, not 598115", cab with { Bytes = cab.Bytes - 1 }),
            "hash" => ("its SHA-256 differs", cab with { Sha256 = new string('0', 64) }),
            "unsigned cab" => ("the cab isn't signed by the Microsoft Windows Hardware Compatibility Publisher", cab with { Signer = null }),
            "another signer" => ("the cab isn't signed by the Microsoft Windows Hardware Compatibility Publisher", cab with { Signer = other }),
            "another root" => ("the cab isn't signed by the Microsoft Windows Hardware Compatibility Publisher",
                cab with { Signer = FakeDriverCatalog.Microsoft with { Root = "8F43288AD272F3103B6FB1428485EA3014C0BCFE" } }),
            "extra file" => ("the cab holds rt640x64.cat, rt640x64.inf, rt640x64.sys, setup.exe, not exactly rt640x64.cat, rt640x64.inf, rt640x64.sys",
                cab with { Files = new(cab.Files) { ["setup.exe"] = "" } }),
            "missing file" => ("the cab holds rt640x64.cat, rt640x64.inf, not exactly rt640x64.cat, rt640x64.inf, rt640x64.sys",
                cab with { Files = new(cab.Files.Where(f => f.Key != "rt640x64.sys")) }),
            "folder" => (@"the cab holds rt640x64.cat, rt640x64.inf, rt640x64.sys, x64\, not exactly",
                cab with { Files = new(cab.Files) { [@"x64\"] = "" } }),
            "unsigned catalog" => ("rt640x64.cat isn't signed by the Microsoft Windows Hardware Compatibility Publisher",
                cab with { Signers = new() { ["rt640x64.cat"] = null } }),
            "DriverVer" => ("rt640x64.inf's DriverVer is 10.079.50.1002, not 10.79.50.1003",
                WithInf(cab, inf.Replace("10.079.50.1003", "10.079.50.1002", StringComparison.Ordinal))),
            "no DriverVer" => ("rt640x64.inf's DriverVer is missing, not 10.79.50.1003",
                WithInf(cab, inf.Replace("DriverVer", "; DriverVer", StringComparison.Ordinal))),
            "install section's DriverVer" => ("rt640x64.inf's DriverVer is 10.079.50.1003, 10.80.0.0, not 10.79.50.1003",
                WithInf(cab, inf + "\n[Device_Install.NT]\nDriverVer = 10/03/2025,10.80.0.0\n")),
            "other device" => (@"rt640x64.inf doesn't list this device (PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16)",
                WithInf(cab, inf.Replace(@"PCI\VEN_10EC&DEV_8168", @"PCI\VEN_10EC&DEV_8125", StringComparison.Ordinal))),
            _ => (@"rt640x64.inf doesn't list this device", WithInf(cab, inf.Replace(@"PCI\VEN_10EC&DEV_8168", @"PCI\VEN_10EC", StringComparison.Ordinal))),
        };
        fake.DriverCatalog.Cabs[DriverUpdates.Find("realtek-lan")!.Catalog[^1].Url] = changed;
        // The fake device's compatible ID is its vendor and device; a class-wide one is what Windows adds after them.
        fake.Drivers.Devices[Nic] = fake.Drivers.Devices[Nic] with { CompatibleIds = [@"PCI\VEN_10EC&DEV_8168", @"PCI\VEN_10EC"] };

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        var refused = Assert.Single(result.Tweaks);
        Assert.StartsWith("Microsoft's Update Catalog package for the Realtek Ethernet driver isn't the one Zeroframe pins (", refused.Error, StringComparison.Ordinal);
        Assert.Contains(expected, refused.Error, StringComparison.Ordinal);
        Assert.EndsWith("), so nothing was installed.", refused.Error, StringComparison.Ordinal);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        // Nothing reached pnputil, no copy of the old driver was made, and the download and its files are gone.
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Equal(before, fake.Dump());
        // The size and the hash come before anything else reads the file.
        if (tampered is "size" or "hash")
            Assert.Equal(["folder rt640x64", "download " + DriverUpdates.Find("realtek-lan")!.Catalog[^1].Url, "remove"], fake.DriverCatalog.Calls);
    }

    [Fact]
    public void A_cab_that_fails_to_expand_leaves_none_of_its_files()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        // expand wrote some files before it failed, so the folder holds files no step listed.
        fake.DriverCatalog.ExpandFails = true;
        var before = fake.Dump();

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal("expand couldn't unpack the driver's cab (1); nothing was installed.", Assert.Single(result.Tweaks).Error);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal("remove", fake.DriverCatalog.Calls[^1]);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Empty(fake.Drivers.Manifests);
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData("windows update")]
    [InlineData("catalog")]
    public void A_copy_of_the_old_driver_made_before_a_failure_goes_with_it(string source)
    {
        var fake = ThisPc();
        if (source == "catalog")
            fake.WindowsUpdate.Offers.Clear();
        // Nothing is journaled when Capture fails, so nothing else would ever delete the copy.
        fake.Drivers.AfterExport = () => fake.Drivers.StoreFails = true;
        var before = fake.Dump();

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal(@"Access to the path 'C:\Windows\INF' is denied.", Assert.Single(result.Tweaks).Error);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Single(fake.Drivers.Calls, c => c[0] == "/export-driver");
        Assert.Empty(fake.Drivers.Exports);
        Assert.Empty(fake.Drivers.Manifests);
        Assert.Empty(fake.DriverCatalog.Present);
        fake.Drivers.StoreFails = false;
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData("card")]
    [InlineData("unreadable id")]
    public void A_Catalog_package_that_lists_another_device_here_is_skipped(string other)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        // An RTL8125 card beside the onboard RTL8168, on its own driver: pnputil /add-driver /install would move it too.
        fake.Drivers.AddPackage("oem20.inf", "rt25cx21x64.inf_amd64_card", "rt25cx21x64.inf", @"PCI\VEN_10EC&DEV_8125", "Net", DriverUpdates.Net,
            "Realtek", "10.50.511.2021", new(2021, 5, 11));
        fake.Drivers.AddDevice(@"PCI\VEN_10EC&DEV_8125&SUBSYS_86771043&REV_05\1", "oem20.inf");
        var (id, onto) = other == "card"
            ? (@"PCI\VEN_10EC&DEV_8125", @"PCI\VEN_10EC&DEV_8125&SUBSYS_86771043&REV_05")
            // Not a vendor and device Zeroframe can look up, so it could be any device.
            : (@"PCI\CC_0200", @"any device matching PCI\CC_0200");
        var cab = fake.DriverCatalog.Cab("realtek-lan");
        fake.DriverCatalog.Cabs[DriverUpdates.Find("realtek-lan")!.Catalog[^1].Url] =
            WithInf(cab, cab.Files["rt640x64.inf"] + $"\n[Models.NTamd64.10.0]\n%Device.Desc% = Device_Install, {id}\n");
        var before = fake.Dump();

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal($"Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and the Update Catalog's package would also go onto {onto}; "
            + "Zeroframe installs it only on a PC where it lists no other device.", Assert.Single(result.Tweaks).Skipped);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_Catalog_download_that_can_t_reach_the_Catalog_is_skipped()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        fake.DriverCatalog.Offline = true;

        var result = Engine(fake).Apply([ReleasedRealtekLan, Other], Confirmed);

        Assert.Equal("Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and Zeroframe couldn't download it from Microsoft's Update Catalog: "
            + "Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.", result.Tweaks.Single(t => t.TweakId == ReleasedRealtekLan.Id).Skipped);
        Assert.Equal([Other.Id], _journal.Load(result.BatchId!)!.Entries.Select(e => e.TweakId));
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.DriverCatalog.Present);
    }

    [Fact]
    public void A_Catalog_driver_no_device_takes_comes_back_out_and_reads_as_nothing_newer()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        // pnputil 259: the device runs a better driver, and the package stays staged.
        fake.Drivers.HasBetterDriver = true;
        var before = fake.Dump();
        var steps = new Steps();

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed with { Progress = steps });

        var skipped = Assert.Single(result.Tweaks);
        const string reason = "Windows Update doesn't offer a newer Realtek Ethernet driver for this PC, and Windows ranks the driver it has above the Update "
            + "Catalog's; nothing was installed.";
        Assert.Equal((reason, (string?)null, 0, false), (skipped.Skipped, skipped.Error, skipped.Changed, skipped.RebootNeeded));
        Assert.Equal(reason, steps.Single(s => s.Status == TweakStepStatus.Skipped).Message);
        Assert.Equal(EntryStatus.RolledBack, Assert.Single(_journal.Load(result.BatchId!)!.Entries).Status);
        Assert.Equal(["/add-driver", "/delete-driver"], fake.Drivers.Calls.Skip(1).Select(c => c[0]));
        Assert.Equal(["/delete-driver", "oem18.inf", "/uninstall"], fake.Drivers.Calls[^1]);
        // The staged package, the copy of the old driver and the download are all gone.
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_Catalog_driver_no_device_takes_that_won_t_come_back_out_says_how_and_asks_for_no_restart()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        fake.Drivers.HasBetterDriver = true;
        // pnputil staged it as oem18.inf, and won't delete it.
        fake.Drivers.DeleteFails = "oem18.inf";
        var engine = Engine(fake);

        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        var failed = Assert.Single(result.Tweaks);
        Assert.Equal("No device took the Update Catalog's driver, and Zeroframe couldn't take oem18.inf back out of the driver store (pnputil /delete-driver "
            + "failed (5)). Remove it with: pnputil /delete-driver oem18.inf", failed.Error);
        Assert.Equal((0, false), (failed.Changed, failed.RebootNeeded));
        Assert.DoesNotContain(failed.Kept, k => k.Contains("restart", StringComparison.OrdinalIgnoreCase));
        // The device never left its driver, so nothing waits for a restart and nothing is left to undo.
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.RolledBack, true), (entry.Status, Snapshot(entry).NotInstalled));
        Assert.Empty(fake.Drivers.Exports);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void A_Catalog_driver_no_device_takes_comes_back_out_whatever_the_device_runs_then(bool gone)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        fake.Drivers.HasBetterDriver = true;
        // As pnputil starts, Windows Update's automatic install moves the adapter onto a package of the same INF, or it goes away.
        fake.Drivers.WhileInstalling = () =>
        {
            if (gone)
            {
                fake.Drivers.Devices.Remove(Nic);
                return;
            }
            fake.Drivers.AddPackage("oem18.inf", "rt640x64.inf_amd64_auto", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
                "Realtek", "10.81.1.2026", new(2026, 8, 1));
            fake.Drivers.Install(Nic, "oem18.inf");
        };
        var engine = Engine(fake);

        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal(gone
            ? "The device went away while pnputil installed its driver; nothing was installed."
            : "Windows moved the device to another driver (10.81.1.2026) while pnputil ran; nothing was installed.", Assert.Single(result.Tweaks).Error);
        // Only the Update Catalog's package comes back out: Windows Update's stays on the device.
        Assert.Equal(["/delete-driver", gone ? "oem18.inf" : "oem19.inf", "/uninstall"], Assert.Single(fake.Drivers.Calls, c => c[0] == "/delete-driver"));
        Assert.DoesNotContain("store|rt640x64.inf_amd64_catalog", fake.Drivers.Dump());
        Assert.Empty(fake.DriverCatalog.Present);
        if (gone)
            fake.Drivers.AddDevice(Nic, "oem14.inf");
        engine.Revert(_journal.Load(result.BatchId!)!);
        Assert.Single(fake.Drivers.Calls, c => c[0] == "/delete-driver");
        Assert.Equal(gone ? "10.56.119.2022" : "10.81.1.2026", fake.Drivers.Devices[Nic].Version);
        Assert.DoesNotContain(_journal.Load(result.BatchId!)!.Entries, e => e.NeedsUndo);
    }

    [Fact]
    public void A_Catalog_install_pnputil_finishes_at_a_restart_says_so()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        fake.Drivers.InstallsAtRestart = true;
        var engine = Engine(fake);

        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.True(Assert.Single(applied.Tweaks).RebootNeeded);
        Assert.True(applied.RebootNeeded);
        var entry = Assert.Single(_journal.Load(applied.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.Applied, true, (InstalledDriver?)null), (entry.Status, Snapshot(entry).AwaitingRestart, Snapshot(entry).Installed));
        Assert.Empty(fake.DriverCatalog.Present);
        fake.Drivers.Restart();
        Assert.Equal(TweakState.Applied, engine.Evaluate(ReleasedRealtekLan).State);
        // Undone from what the device runs after the restart.
        Assert.Equal(1, engine.Revert(_journal.Load(applied.BatchId!)!).Restored);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void Undo_waits_for_a_Catalog_install_pnputil_hasn_t_finished()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        fake.Drivers.TimesOut = true;
        // It runs on after Zeroframe stops waiting for it.
        fake.Processes.Running.Add("pnputil");
        var engine = Engine(fake);

        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal("pnputil /add-driver is still running after 5 minutes; Zeroframe left it to finish. Try again once it has.", Assert.Single(result.Tweaks).Error);
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.RevertFailed, true), (entry.Status, Snapshot(entry).InstallerRunning));
        // pnputil still reads the download, and the copy of the old driver stays for undo.
        Assert.NotEmpty(fake.DriverCatalog.Present);
        Assert.Contains(fake.Drivers.Exports.Keys, k => k.Contains("rt640x64.inf_amd64_old", StringComparison.Ordinal));
        Assert.Equal("pnputil is still installing the driver. Undo this again once it has finished.",
            Assert.Single(engine.Revert(_journal.Load(result.BatchId!)!).Errors).Split(": ", 2)[1]);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");

        // It finishes, moving the device to the new driver, which undo then takes back.
        fake.Processes.Running.Remove("pnputil");
        fake.Drivers.FinishInstalls();
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
        var reverted = engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Empty(fake.DriverCatalog.Present);
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void Undo_takes_a_Catalog_Realtek_driver_back_and_keeps_a_Catalog_PSP_fix()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var engine = Engine(fake);
        var applied = engine.Apply([PspFix, ReleasedRealtekLan], Confirmed);
        Assert.Equal(("5.46.0.0", "10.79.50.1003"), (fake.Drivers.Devices[Psp].Version, fake.Drivers.Devices[Nic].Version));

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal(1, reverted.Restored);
        Assert.Equal([PspKept], reverted.Kept);
        Assert.Equal(("5.46.0.0", "10.56.119.2022"), (fake.Drivers.Devices[Psp].Version, fake.Drivers.Devices[Nic].Version));
        Assert.Equal(["/delete-driver", "oem19.inf", "/uninstall"], fake.Drivers.Calls[^1]);
        // Only the PSP fix stays, and nothing of the downloads or the copy of the old Realtek driver.
        Assert.Equal(["amdpsp.inf_amd64_catalog", "amdpsp.inf_amd64_old", "nvhda.inf_amd64_other", "rt640x64.inf_amd64_old"],
            fake.Drivers.Store().Select(p => p.PackageId).Order(StringComparer.Ordinal));
        Assert.Empty(fake.Drivers.Exports);
        Assert.Empty(fake.DriverCatalog.Present);
    }

    [Fact]
    public void A_crash_mid_Catalog_install_is_undone_from_what_the_device_runs()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var engine = Engine(fake);
        var handler = (IOperationHandler)new DriverUpdateHandler(fake.Context);
        var batch = new JournalBatch { Id = "20261030-120000-0001", CreatedAt = DateTimeOffset.UtcNow, Machine = "PC", User = "me" };
        _journal.CreateBatch(batch);
        var op = ReleasedRealtekLan.Operations[0];
        var entry = new JournalEntry
        {
            Seq = 0, TweakId = ReleasedRealtekLan.Id, OpIndex = 0, Description = handler.Describe(op), Operation = op,
            Snapshot = handler.Capture(op), At = DateTimeOffset.UtcNow, Status = EntryStatus.Pending,
        };
        batch.Entries.Add(entry);
        _journal.SaveEntry(batch.Id, entry);
        // pnputil installed it, and the run stopped before deleting the download.
        var catalog = Snapshot(entry).Catalog!;
        fake.Drivers.StageAndInstall(Path.Combine(catalog.Folder, "files", "rt640x64.inf"), catalog.Manifest!);
        Assert.NotEmpty(fake.DriverCatalog.Present);

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal(1, reverted.Restored);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Equal(["/delete-driver", "oem18.inf", "/uninstall"], fake.Drivers.Calls[^1]);
        Assert.Empty(fake.DriverCatalog.Present);
    }

    [Theory]
    [InlineData("url")]
    [InlineData("folder")]
    [InlineData("no manifest")]
    [InlineData("a file short")]
    [InlineData("another cab")]
    public void Installing_refuses_a_snapshot_naming_another_Catalog_package_or_folder_before_pnputil(string tampered)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var handler = new DriverUpdateHandler(fake.Context);
        var op = ReleasedRealtekLan.Operations[0];
        var captured = ((IOperationHandler)handler).Capture(op).Deserialize<DriverUpdateSnapshot>(ZeroframeJson.Options)!;
        var catalog = captured.Catalog!;
        // Another of Zeroframe's own folders: its copy of a driver.
        // Or a record of the folder's files that isn't exactly the pinned cab and its files.
        var files = catalog.Manifest!.Files;
        captured = captured with
        {
            Catalog = tampered switch
            {
                "url" => catalog with { Url = $"https://{DriverUpdates.CatalogHost}/d/msdownload/update/driver/drvs/2026/01/other.cab" },
                "folder" => catalog with { Folder = WindowsDeviceDrivers.ExportFolder(captured.ExportInf!) },
                "no manifest" => catalog with { Manifest = null },
                "a file short" => catalog with { Manifest = new([.. files.SkipLast(1)]) },
                _ => catalog with { Manifest = new([files[0] with { Sha256 = new string('0', 64) }, .. files.Skip(1)]) },
            },
        };
        var calls = fake.Drivers.Calls.Count;

        var refused = Assert.Throws<InvalidOperationException>(() =>
            ((IRecordingHandler)handler).Apply(op, JsonSerializer.SerializeToNode(captured, ZeroframeJson.Options)));

        Assert.Equal("The journal entry names an Update Catalog package or folder Zeroframe doesn't pin; nothing was done.", refused.Message);
        Assert.Equal(calls, fake.Drivers.Calls.Count);
    }

    [Fact]
    public void A_driver_op_from_a_profile_carries_no_package_of_its_own()
    {
        // A profile or a journal holds the op as JSON: a link, hash or INF added to it is never read.
        var op = (DriverUpdateOp)JsonSerializer.Deserialize<Operation>(
            """{ "kind": "driverUpdate", "driver": "realtek-lan", "url": "https://example.com/rt640x64.cab", "sha256": "00", "inf": "other.inf" }""",
            ZeroframeJson.Options)!;
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();

        var result = Engine(fake).Apply([ReleasedRealtekLan with { Operations = [op] }], Confirmed);

        Assert.Null(Assert.Single(result.Tweaks).Error);
        Assert.Equal("download " + DriverUpdates.Find("realtek-lan")!.Catalog[^1].Url, fake.DriverCatalog.Calls[1]);
        Assert.Equal("rt640x64.inf", Snapshot(Assert.Single(_journal.Load(result.BatchId!)!.Entries)).Catalog!.Inf);
    }

    [Theory]
    [InlineData("url")]
    [InlineData("hash")]
    [InlineData("inf")]
    [InlineData("folder")]
    [InlineData("both")]
    public void A_journal_entry_naming_another_Catalog_package_or_folder_is_refused(string tampered)
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var saved = Snapshot(entry);
        var catalog = saved.Catalog!;
        saved = tampered switch
        {
            "url" => saved with { Catalog = catalog with { Url = $"https://{DriverUpdates.CatalogHost}/d/msdownload/update/driver/drvs/2026/01/other.cab" } },
            "hash" => saved with { Catalog = catalog with { Sha256 = new string('A', 64) } },
            "inf" => saved with { Catalog = catalog with { Inf = "rt640x64x.inf" } },
            "folder" => saved with { Catalog = catalog with { Folder = WindowsDeviceDrivers.ExportRoot } },
            _ => saved with { Offer = new OfferRecord("id", 1, "t", @"PCI\VEN_10EC&DEV_8168", "Realtek", null) },
        };
        entry.Snapshot = JsonSerializer.SerializeToNode(saved, ZeroframeJson.Options);
        _journal.SaveEntry(batch.Id, entry);
        var calls = fake.Drivers.Calls.Count;

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Equal(0, reverted.Restored);
        Assert.EndsWith("nothing was done.", Assert.Single(reverted.Errors), StringComparison.Ordinal);
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(batch.Id)!.Entries).Status);
        Assert.Equal(calls, fake.Drivers.Calls.Count);
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void Two_different_offers_of_the_same_date_are_refused()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.AddOffer("amdpsp.inf_amd64_other", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices", DriverUpdates.SecurityDevices,
            Amd, "5.46.0.1", new(2026, 3, 2));

        var result = Engine(fake).Apply([PspFix], Confirmed);

        Assert.Equal("Windows Update offers two AMD PSP driver updates; Zeroframe installs only one it can name.", Assert.Single(result.Tweaks).Skipped);
        Assert.Equal(0, fake.WindowsUpdate.Installs);
    }

    [Fact]
    public void A_download_that_times_out_never_installs()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.HangDownload = true;
        var engine = Engine(fake);

        var first = engine.Apply([PspFix], Confirmed);
        // The hung download holds every later call back, so nothing is installed after it.
        var second = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal("Windows Update didn't answer in 10 minutes; nothing was changed. Try again later.", Assert.Single(first.Tweaks).Skipped);
        Assert.Equal("Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.", Assert.Single(second.Tweaks).Skipped);
        Assert.Empty(_journal.Load(first.BatchId!)!.Entries);
        Assert.Empty(_journal.Load(second.BatchId!)!.Entries);
        Assert.Equal(0, fake.WindowsUpdate.Installs);
    }

    [Fact]
    public void The_journal_holds_the_offer_before_installing_and_the_package_after()
    {
        var fake = ThisPc();
        // Windows Update may name the class by its GUID.
        ChangeOffer(fake, 0, o => o with { DriverClass = DriverUpdates.SecurityDevices.ToString("B") });
        var offer = fake.WindowsUpdate.Offers[0].Offer;
        var batchId = TweakEngine.NewBatchId(TimeProvider.System);
        JournalEntry? during = null;
        fake.WindowsUpdate.OnInstall = _ => during = Assert.Single(_journal.Load(batchId)!.Entries);
        var engine = Engine(fake);

        var result = engine.Apply([PspFix], Confirmed with { BatchId = batchId });

        Assert.Null(Assert.Single(result.Tweaks).Error);
        var saved = Snapshot(during!);
        Assert.Equal(EntryStatus.Pending, during!.Status);
        Assert.Null(saved.Installed);
        Assert.Equal((offer.UpdateId, offer.Revision), (saved.Offer!.UpdateId, saved.Offer.Revision));
        Assert.Equal((DriverSource.WindowsUpdate, (CatalogRecord?)null), (saved.Source, saved.Catalog));
        Assert.Equal(new DriverPackage("oem16.inf", "amdpsp.inf_amd64_old", "amdpsp.inf", "4.13.0.0", new DateOnly(2020, 3, 6), Amd), saved.Previous);
        Assert.Equal(["amdpsp.inf_amd64_old", "nvhda.inf_amd64_other", "rt640x64.inf_amd64_old"], saved.StoreBefore.Order(StringComparer.Ordinal));
        Assert.Null(saved.ExportInf);

        var entry = Assert.Single(_journal.Load(batchId)!.Entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        var installed = Snapshot(entry).Installed;
        Assert.NotNull(installed);
        Assert.True(installed.Verified);
        Assert.Equal(("oem18.inf", "amdpsp.inf_amd64_new", "5.46.0.0"), (installed.Package.PublishedName, installed.Package.PackageId, installed.Package.Version));
        Assert.Equal(TweakState.Applied, engine.Evaluate(PspFix).State);
    }

    [Fact]
    public void A_failed_install_that_changed_the_device_rolls_back_and_keeps_its_record()
    {
        var fake = ThisPc();
        // Windows Update's package isn't the INF Zeroframe installs; a security fix that can't be verified comes off too.
        var offered = fake.WindowsUpdate.Offers[0];
        fake.WindowsUpdate.Offers[0] = offered with { Package = offered.Package with { Store = offered.Package.Store with { OriginalInf = "amdpspx.inf" } } };
        var before = fake.Dump();

        var result = Engine(fake).Apply([PspFix], Confirmed);

        var failed = Assert.Single(result.Tweaks);
        Assert.Equal(("Windows Update installed amdpspx.inf, not amdpsp.inf.", 0), (failed.Error, failed.Changed));
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.RolledBack, entry.Status);
        var installed = Snapshot(entry).Installed;
        Assert.NotNull(installed);
        Assert.False(installed.Verified);
        Assert.Equal("amdpsp.inf_amd64_new", installed.Package.PackageId);
        Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls);
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void Windows_Update_accepts_only_the_pinned_publisher_with_a_case_insensitive_root(bool keep)
    {
        var fake = ThisPc();
        var tweak = keep ? PspFix : ReleasedRealtekLan;
        var offered = fake.WindowsUpdate.Offers[keep ? 0 : 1].Package;
        var catalog = SetCatalogTrust(fake, offered.Store.PackageId, "valid");
        fake.Drivers.CatalogSigners[catalog] = new FileSigner(DriverUpdates.Signer, DriverUpdates.MicrosoftRoot.ToLowerInvariant());

        var applied = Engine(fake).Apply([tweak], Confirmed);

        Assert.Equal(((string?)null, (string?)null, 1), (Assert.Single(applied.Tweaks).Error, applied.Tweaks[0].Skipped, applied.Tweaks[0].Changed));
        var entry = Assert.Single(_journal.Load(applied.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        Assert.True(Snapshot(entry).Installed!.Verified);
        Assert.Equal(offered.Store.PackageId, Assert.Single(fake.Drivers.CatalogFileCalls).PackageId);
        Assert.Equal([catalog], fake.DriverCatalog.SignerFiles);
        Assert.Equal(["signer selected-native.cat"], fake.DriverCatalog.Calls);
    }

    [Theory]
    [InlineData(true, "publisher")]
    [InlineData(false, "publisher")]
    [InlineData(true, "publisher case")]
    [InlineData(false, "publisher case")]
    [InlineData(true, "root")]
    [InlineData(false, "root")]
    [InlineData(true, "unsigned")]
    [InlineData(false, "unsigned")]
    [InlineData(true, "missing declaration")]
    [InlineData(false, "missing declaration")]
    [InlineData(true, "missing file")]
    [InlineData(false, "missing file")]
    [InlineData(true, "lookup io")]
    [InlineData(false, "lookup io")]
    [InlineData(true, "lookup access")]
    [InlineData(false, "lookup access")]
    [InlineData(true, "lookup native")]
    [InlineData(false, "lookup native")]
    [InlineData(true, "lookup path")]
    [InlineData(false, "lookup path")]
    [InlineData(true, "signer io")]
    [InlineData(false, "signer io")]
    [InlineData(true, "signer access")]
    [InlineData(false, "signer access")]
    [InlineData(true, "signer native")]
    [InlineData(false, "signer native")]
    public void Windows_Update_catalog_failures_are_recorded_unverified_before_rollback(bool keep, string failure)
    {
        var fake = ThisPc();
        var tweak = keep ? PspFix : ReleasedRealtekLan;
        var packageId = fake.WindowsUpdate.Offers[keep ? 0 : 1].Package.Store.PackageId;
        var catalog = SetCatalogTrust(fake, packageId, failure);
        var before = fake.Dump();
        var batchId = TweakEngine.NewBatchId(TimeProvider.System);
        JournalEntry? beforeDelete = null;
        fake.Drivers.BeforeDelete = _ => beforeDelete = Assert.Single(_journal.Load(batchId)!.Entries);

        var result = Engine(fake).Apply([tweak], Confirmed with { BatchId = batchId });

        var failed = Assert.Single(result.Tweaks);
        Assert.NotNull(failed.Error);
        Assert.Contains("catalog", failed.Error, StringComparison.OrdinalIgnoreCase);
        Assert.Null(failed.Skipped);
        Assert.Equal(0, failed.Changed);
        Assert.Empty(failed.Kept);
        Assert.NotNull(beforeDelete);
        var recorded = Snapshot(beforeDelete).Installed;
        Assert.NotNull(recorded);
        Assert.False(recorded.Verified);
        Assert.Equal(packageId, recorded.Package.PackageId);
        var entry = Assert.Single(_journal.Load(batchId)!.Entries);
        Assert.Equal(EntryStatus.RolledBack, entry.Status);
        Assert.False(Snapshot(entry).Installed!.Verified);
        Assert.Equal(packageId, Assert.Single(fake.Drivers.CatalogFileCalls).PackageId);
        Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls.Where(call => call[0] == "/delete-driver"));
        Assert.Equal(before, fake.Dump());
        // Existing signed generic/extra catalogs cannot rescue the selected declaration, and no package is fetched.
        if (failure == "missing declaration" || failure.StartsWith("lookup ", StringComparison.Ordinal))
        {
            Assert.Empty(fake.DriverCatalog.SignerFiles);
            Assert.Empty(fake.DriverCatalog.Calls);
        }
        else
        {
            Assert.Equal([catalog], fake.DriverCatalog.SignerFiles);
            Assert.Equal(["signer selected-native.cat"], fake.DriverCatalog.Calls);
        }
    }

    [Theory]
    [InlineData(false, true, "valid")]
    [InlineData(false, false, "valid")]
    [InlineData(true, true, "valid")]
    [InlineData(true, false, "valid")]
    [InlineData(false, true, "publisher")]
    [InlineData(false, false, "publisher")]
    [InlineData(true, true, "publisher")]
    [InlineData(true, false, "publisher")]
    [InlineData(false, true, "signer io")]
    [InlineData(false, false, "signer io")]
    [InlineData(true, true, "signer io")]
    [InlineData(true, false, "signer io")]
    [InlineData(false, true, "lookup io")]
    [InlineData(false, false, "lookup io")]
    [InlineData(true, true, "lookup io")]
    [InlineData(true, false, "lookup io")]
    public void Unrecorded_Windows_Update_recovery_checks_trust_without_changing_package_ownership(bool restart, bool keep, string trust)
    {
        var fake = ThisPc();
        var tweak = keep ? PspFix : ReleasedRealtekLan;
        var instance = keep ? Psp : Nic;
        var oldVersion = fake.Drivers.Devices[instance].Version;
        var packageId = fake.WindowsUpdate.Offers[keep ? 0 : 1].Package.Store.PackageId;
        var engine = Engine(fake);
        string batchId;
        if (restart)
        {
            fake.WindowsUpdate.SwitchesAtRestart = true;
            var applied = engine.Apply([tweak], Confirmed);
            Assert.Null(Assert.Single(applied.Tweaks).Error);
            batchId = applied.BatchId!;
            Assert.True(Snapshot(Assert.Single(_journal.Load(batchId)!.Entries)).AwaitingRestart);
            Assert.Empty(fake.Drivers.CatalogFileCalls);
            Assert.Empty(fake.DriverCatalog.Calls);
            fake.WindowsUpdate.Restart();
        }
        else
            batchId = Stopped(fake, tweak).Id;
        Assert.Null(Snapshot(Assert.Single(_journal.Load(batchId)!.Entries)).Installed);
        var catalog = SetCatalogTrust(fake, packageId, trust);
        fake.Drivers.Calls.Clear();

        var reverted = engine.Revert(_journal.Load(batchId)!);

        Assert.Empty(reverted.Errors);
        var stays = keep && trust == "valid";
        Assert.Equal(stays ? 0 : 1, reverted.Restored);
        if (stays)
        {
            Assert.Equal([PspKept], reverted.Kept);
            Assert.Empty(fake.Drivers.Calls);
            Assert.Equal(packageId, fake.Drivers.Package(fake.Drivers.Devices[instance].PublishedInf!)!.PackageId);
        }
        else
        {
            Assert.Empty(reverted.Kept);
            Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls);
            Assert.Equal(oldVersion, fake.Drivers.Devices[instance].Version);
            Assert.DoesNotContain(fake.Drivers.Store(), p => p.PackageId == packageId);
        }
        Assert.Equal(packageId, Assert.Single(fake.Drivers.CatalogFileCalls).PackageId);
        Assert.Equal(trust == "lookup io" ? Array.Empty<string>() : [catalog], fake.DriverCatalog.SignerFiles);
        Assert.Equal(trust == "lookup io" ? Array.Empty<string>() : ["signer selected-native.cat"], fake.DriverCatalog.Calls);
    }

    [Fact]
    public void Unrecorded_PSP_recovery_records_rejected_trust_before_rollback_and_does_not_recheck_on_retry()
    {
        var fake = ThisPc();
        var packageId = fake.WindowsUpdate.Offers[0].Package.Store.PackageId;
        var batch = _journal.Load(Stopped(fake, PspFix).Id)!;
        Assert.Null(Snapshot(Assert.Single(batch.Entries)).Installed);
        var catalog = SetCatalogTrust(fake, packageId, "signer io");
        fake.Drivers.DeleteFails = "oem18.inf";
        fake.Drivers.Calls.Clear();
        JournalEntry? beforeDelete = null;
        fake.Drivers.BeforeDelete = _ => beforeDelete = Assert.Single(_journal.Load(batch.Id)!.Entries);

        var failed = Engine(fake).Revert(batch);

        Assert.Contains("pnputil /delete-driver failed (5).", Assert.Single(failed.Errors), StringComparison.Ordinal);
        Assert.Equal(0, failed.Restored);
        Assert.Empty(failed.Kept);
        Assert.NotNull(beforeDelete);
        var rejected = Snapshot(beforeDelete).Installed;
        Assert.NotNull(rejected);
        Assert.False(rejected.Verified);
        Assert.Equal(("oem18.inf", packageId), (rejected.Package.PublishedName, rejected.Package.PackageId));
        var retryBatch = _journal.Load(batch.Id)!;
        var retryEntry = Assert.Single(retryBatch.Entries);
        Assert.Equal(EntryStatus.RevertFailed, retryEntry.Status);
        Assert.Equal(rejected, Snapshot(retryEntry).Installed);
        Assert.Equal("oem18.inf", fake.Drivers.Devices[Psp].PublishedInf);
        Assert.Equal(packageId, Assert.Single(fake.Drivers.CatalogFileCalls).PackageId);
        Assert.Equal([catalog], fake.DriverCatalog.SignerFiles);

        SetCatalogTrust(fake, packageId, "valid");
        fake.Drivers.DeleteFails = null;
        fake.Drivers.BeforeDelete = null;
        fake.Drivers.Calls.Clear();
        fake.Drivers.CatalogFileCalls.Clear();
        fake.DriverCatalog.Calls.Clear();
        fake.DriverCatalog.SignerFiles.Clear();

        var retried = Engine(fake).Revert(retryBatch);

        Assert.Empty(retried.Errors);
        Assert.Equal(1, retried.Restored);
        Assert.Empty(retried.Kept);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.DriverCatalog.SignerFiles);
        Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls);
        Assert.Equal("oem16.inf", fake.Drivers.Devices[Psp].PublishedInf);
        Assert.DoesNotContain(fake.Drivers.Store(), p => p.PackageId == packageId);
        var revertedEntry = Assert.Single(_journal.Load(batch.Id)!.Entries);
        Assert.Equal(EntryStatus.Reverted, revertedEntry.Status);
        Assert.False(DriverUpdateHandler.KeptOnUndo(revertedEntry));
    }

    [Fact]
    public void Unrecorded_PSP_recovery_refuses_rollback_if_the_checkpoint_cannot_be_saved()
    {
        var fake = ThisPc();
        var packageId = fake.WindowsUpdate.Offers[0].Package.Store.PackageId;
        var batch = _journal.Load(Stopped(fake, PspFix).Id)!;
        var catalog = SetCatalogTrust(fake, packageId, "signer io");
        fake.Drivers.Calls.Clear();
        var before = fake.Dump();
        // Refuse the changed snapshot, not the write reporting an undo failure with the unchanged snapshot.
        using (var connection = _db.Database.Open())
        using (var command = connection.CreateCommand())
        {
            command.CommandText = """
                CREATE TRIGGER refuse_recovery_checkpoint BEFORE UPDATE OF snapshot ON journal_entry
                WHEN NEW.snapshot IS NOT OLD.snapshot
                BEGIN SELECT RAISE(ABORT, 'test refuses the recovery checkpoint'); END;
                """;
            command.ExecuteNonQuery();
        }

        var refused = Engine(fake).Revert(batch);

        Assert.Contains("test refuses the recovery checkpoint", Assert.Single(refused.Errors), StringComparison.Ordinal);
        Assert.Equal(0, refused.Restored);
        Assert.Empty(refused.Kept);
        Assert.Equal(packageId, Assert.Single(fake.Drivers.CatalogFileCalls).PackageId);
        Assert.Equal([catalog], fake.DriverCatalog.SignerFiles);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Equal(before, fake.Dump());
        var entry = Assert.Single(_journal.Load(batch.Id)!.Entries);
        Assert.Equal(EntryStatus.RevertFailed, entry.Status);
        Assert.Null(Snapshot(entry).Installed);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Recorded_PSP_Keep_decisions_are_not_revalidated_on_undo(bool legacy)
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([PspFix], Confirmed);
        Assert.Null(Assert.Single(applied.Tweaks).Error);
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var saved = Snapshot(entry);
        Assert.True(saved.Installed!.Verified);
        if (legacy)
        {
            // A historical snapshot has no later optional fields and no signature-provenance migration.
            entry.Snapshot = JsonSerializer.SerializeToNode(new
            {
                saved.InstanceId, saved.Previous, saved.StoreBefore, saved.Offer, saved.ExportInf, saved.At, saved.Installed,
            }, ZeroframeJson.Options);
            _journal.SaveEntry(batch.Id, entry);
            Assert.True(Snapshot(Assert.Single(_journal.Load(batch.Id)!.Entries)).Installed!.Verified);
        }
        SetCatalogTrust(fake, saved.Installed.Package.PackageId, "signer io");
        fake.Drivers.CatalogFileFailures[saved.Installed.Package.PackageId] = new IOException("The old trust cache is unavailable.");
        fake.Drivers.CatalogFileCalls.Clear();
        fake.DriverCatalog.Calls.Clear();
        fake.DriverCatalog.SignerFiles.Clear();
        Assert.True(DriverUpdateHandler.StaysOnUndo(entry));

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal(0, reverted.Restored);
        Assert.Equal([PspKept], reverted.Kept);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.DriverCatalog.SignerFiles);
        Assert.Equal("5.46.0.0", fake.Drivers.Devices[Psp].Version);
        Assert.True(DriverUpdateHandler.KeptOnUndo(Assert.Single(_journal.Load(batch.Id)!.Entries)));
    }

    [Theory]
    [InlineData("valid")]
    [InlineData("signer io")]
    public void Recorded_unverified_PSP_is_not_upgraded_or_rechecked_on_undo(string trust)
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([PspFix], Confirmed);
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var saved = Snapshot(entry);
        entry.Snapshot = JsonSerializer.SerializeToNode(saved with { Installed = saved.Installed! with { Verified = false } }, ZeroframeJson.Options);
        _journal.SaveEntry(batch.Id, entry);
        SetCatalogTrust(fake, saved.Installed!.Package.PackageId, trust);
        fake.Drivers.CatalogFileCalls.Clear();
        fake.DriverCatalog.Calls.Clear();
        fake.DriverCatalog.SignerFiles.Clear();
        Assert.False(DriverUpdateHandler.StaysOnUndo(entry));

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Kept);
        Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.DriverCatalog.SignerFiles);
        Assert.Equal("4.13.0.0", fake.Drivers.Devices[Psp].Version);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void Failed_catalog_verification_remains_unverified_when_rollback_needs_a_retry(bool keep)
    {
        var fake = ThisPc();
        var tweak = keep ? PspFix : ReleasedRealtekLan;
        var packageId = fake.WindowsUpdate.Offers[keep ? 0 : 1].Package.Store.PackageId;
        SetCatalogTrust(fake, packageId, "publisher");
        fake.Drivers.DeleteFails = "oem18.inf";
        var engine = Engine(fake);

        var applied = engine.Apply([tweak], Confirmed);

        Assert.NotNull(Assert.Single(applied.Tweaks).Error);
        Assert.Equal(1, applied.Tweaks[0].Changed);
        Assert.Empty(applied.Tweaks[0].Kept);
        var entry = Assert.Single(_journal.Load(applied.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.RevertFailed, entry.Status);
        Assert.False(Snapshot(entry).Installed!.Verified);
        Assert.False(DriverUpdateHandler.StaysOnUndo(entry));
        fake.Drivers.DeleteFails = null;
        SetCatalogTrust(fake, packageId, "valid");
        fake.Drivers.CatalogFileCalls.Clear();
        fake.DriverCatalog.Calls.Clear();
        fake.DriverCatalog.SignerFiles.Clear();

        var retried = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Empty(retried.Errors);
        Assert.Empty(retried.Kept);
        Assert.Equal(1, retried.Restored);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.DriverCatalog.SignerFiles);
        Assert.DoesNotContain(fake.Drivers.Store(), p => p.PackageId == packageId);
    }

    [Theory]
    [InlineData("realtek")]
    [InlineData("psp")]
    public void An_install_that_lands_on_a_package_from_before_never_removes_it(string which)
    {
        var fake = ThisPc();
        string instance, inf, version;
        Tweak tweak;
        if (which == "psp")
        {
            // An earlier run's fix, rolled back by hand in Device Manager, which leaves its package staged: the Update
            // Catalog's cab is that same package, so pnputil puts the device back on it.
            (tweak, instance, inf, version) = (PspFix, Psp, "amdpsp.inf", "5.46.0.0");
            fake.WindowsUpdate.Offers.Clear();
            fake.Drivers.AddPackage("oem19.inf", "amdpsp.inf_amd64_catalog", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices",
                DriverUpdates.SecurityDevices, Amd, version, new(2026, 6, 4));
        }
        else
        {
            // A Realtek package the user had staged, which Windows ranks above Windows Update's.
            (tweak, instance, inf, version) = (ReleasedRealtekLan, Nic, "rt640x64.inf", "10.79.50.1003");
            fake.Drivers.AddPackage("oem19.inf", "rt640x64.inf_amd64_staged", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
                "Realtek", version, new(2025, 7, 14));
            fake.WindowsUpdate.OnInstall = _ => fake.Drivers.Install(Nic, "oem19.inf");
        }

        var result = Engine(fake).Apply([tweak], Confirmed);

        var failed = Assert.Single(result.Tweaks);
        Assert.StartsWith($"The device moved to {inf}, a package that was there before, not ", failed.Error, StringComparison.Ordinal);
        Assert.EndsWith($"It runs another driver now ({version}); Zeroframe leaves it.", Assert.Single(failed.Kept), StringComparison.Ordinal);
        // The package from before stays, and so does the device on it.
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.True(fake.Drivers.Packages.ContainsKey("oem19.inf"));
        Assert.Equal(("oem19.inf", version), (fake.Drivers.Devices[instance].PublishedInf, fake.Drivers.Devices[instance].Version));
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.Reverted, entry.Status);
        Assert.Null(Snapshot(entry).Installed);
    }

    [Fact]
    public void Undo_never_removes_a_package_the_entry_says_was_there_before()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        // As an entry another version wrote, or one changed since, could say.
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var saved = Snapshot(entry);
        entry.Snapshot = JsonSerializer.SerializeToNode(saved with { StoreBefore = [.. saved.StoreBefore, saved.Installed!.Package.PackageId] }, ZeroframeJson.Options);
        _journal.SaveEntry(batch.Id, entry);

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Equal(0, reverted.Restored);
        Assert.EndsWith("It runs another driver now (10.79.50.1003); Zeroframe leaves it.", Assert.Single(reverted.Kept), StringComparison.Ordinal);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
    }

    [Theory]
    [InlineData("device")]
    [InlineData("copy")]
    [InlineData("manifest")]
    [InlineData("second adapter")]
    public void Undo_refuses_an_entry_that_names_another_device_or_copy(string tampered)
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var saved = Snapshot(entry);
        var changed = saved;
        var error = "The journal entry names a device or driver package this tweak doesn't change; nothing was done.";
        if (tampered == "device")
        {
            // The PSP, as though the install had put it on its own package.
            changed = saved with
            {
                InstanceId = Psp, StoreBefore = [.. saved.StoreBefore.Where(p => p != "amdpsp.inf_amd64_old")],
                Installed = saved.Installed! with
                {
                    Package = saved.Installed.Package with { PublishedName = "oem16.inf", PackageId = "amdpsp.inf_amd64_old", OriginalInf = "amdpsp.inf" },
                },
            };
        }
        else if (tampered == "copy")
        {
            // A copy of another package where the old driver's should be, once Windows dropped the old one.
            fake.Drivers.Packages.Remove("oem14.inf");
            changed = saved with { ExportInf = Path.Combine(WindowsDeviceDrivers.ExportRoot, "9-nvhda.inf_amd64_other", "nvhda.inf") };
        }
        else if (tampered == "manifest")
        {
            // The copy's record of its files names another INF than the one it points pnputil at.
            fake.Drivers.Packages.Remove("oem14.inf");
            changed = saved with { ExportManifest = new([FakeDeviceDrivers.FileOf("nvhda.inf", "other")]) };
        }
        else
        {
            // Not tampered: a second RTL8168 since, which pnputil /uninstall would take the package off too.
            fake.Drivers.AddDevice(@"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16\2", "oem18.inf");
            error = "Found 2 such devices; Zeroframe updates this driver only on a PC with one; nothing was undone.";
        }
        entry.Snapshot = JsonSerializer.SerializeToNode(changed, ZeroframeJson.Options);
        _journal.SaveEntry(batch.Id, entry);
        var calls = fake.Drivers.Calls.Count;

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.EndsWith(error, Assert.Single(reverted.Errors), StringComparison.Ordinal);
        Assert.Equal(calls, fake.Drivers.Calls.Count);
    }

    [Fact]
    public void A_failed_install_that_changed_nothing_leaves_nothing_to_undo()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.FailInstall = true;
        var before = fake.Dump();

        var result = Engine(fake).Apply([PspFix], Confirmed);

        Assert.Equal("Windows Update couldn't install it (0x8024200B).", Assert.Single(result.Tweaks).Error);
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.RolledBack, entry.Status);
        Assert.Null(Snapshot(entry).Installed);
        Assert.Empty(fake.Drivers.Calls);
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    // WU_E_INSTALL_NOT_ALLOWED: an automatic update started during the download.
    [InlineData("result", "Windows Update is busy or waiting for a restart. Run setup again later.")]
    [InlineData("refusal", "Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.")]
    public void Windows_Update_busy_at_the_install_skips_it(string how, string reason)
    {
        var fake = ThisPc();
        if (how == "result")
            (fake.WindowsUpdate.FailInstall, fake.WindowsUpdate.InstallError) = (true, unchecked((int)0x80240016));
        else
            fake.WindowsUpdate.BusyAtInstall = true;
        var before = fake.Dump();

        var result = Engine(fake).Apply([PspFix], Confirmed);

        var skipped = Assert.Single(result.Tweaks);
        Assert.Equal((reason, (string?)null, 0), (skipped.Skipped, skipped.Error, skipped.Changed));
        Assert.Equal(EntryStatus.RolledBack, Assert.Single(_journal.Load(result.BatchId!)!.Entries).Status);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void The_PSP_fix_stays_installed_on_undo_and_says_so()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([PspFix], Confirmed);

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(0, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal([PspKept], reverted.Kept);
        Assert.Equal(EntryStatus.Reverted, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Equal("5.46.0.0", fake.Drivers.Devices[Psp].Version);
        Assert.Empty(fake.Drivers.Calls);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void Undo_that_keeps_a_fix_still_waiting_for_a_restart_asks_for_it(bool waiting)
    {
        var fake = ThisPc();
        // Windows switches the PSP to the new driver at the next restart (CM_PROB_NEED_RESTART), or did already.
        fake.WindowsUpdate.OnInstall = _ => fake.Drivers.Devices[Psp] = fake.Drivers.Devices[Psp] with { Problem = waiting ? 14 : null };
        var engine = Engine(fake);
        var applied = engine.Apply([PspFix], Confirmed);

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal([PspKept], reverted.Kept);
        Assert.Equal(waiting, reverted.RebootNeeded);
    }

    [Fact]
    public void Only_a_checked_security_fix_still_in_effect_stays_on_undo()
    {
        var fake = ThisPc();
        var applied = Engine(fake).Apply([PspFix, ReleasedRealtekLan], Confirmed);
        var entries = _journal.Load(applied.BatchId!)!.Entries;
        var psp = entries.Single(e => e.TweakId == PspFix.Id);
        var saved = Snapshot(psp);

        Assert.Equal([true, false], entries.OrderBy(e => e.TweakId, StringComparer.Ordinal).Select(DriverUpdateHandler.StaysOnUndo));
        // Undo takes off one that failed its checks, and checks one that waits for a restart or a stopped run left.
        foreach (var unchecked_ in new[] { saved with { Installed = saved.Installed! with { Verified = false } }, saved with { Installed = null, AwaitingRestart = true } })
        {
            psp.Snapshot = JsonSerializer.SerializeToNode(unchecked_, ZeroframeJson.Options);
            Assert.False(DriverUpdateHandler.StaysOnUndo(psp));
        }
        psp.Snapshot = JsonSerializer.SerializeToNode(saved, ZeroframeJson.Options);
        psp.Status = EntryStatus.Reverted;
        Assert.False(DriverUpdateHandler.StaysOnUndo(psp));
    }

    [Fact]
    public void An_earlier_Realtek_install_undoes_while_the_catalog_lacks_its_tweak()
    {
        // This version installs only security fixes; the Realtek driver's entry stays on the list for undo.
        Assert.Null(Catalog.Find(ReleasedRealtekLan.Id));
        var fake = ThisPc();
        // As a released version installed it.
        var applied = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);

        // This version undoes it from the journal entry, which names the driver's entry on Zeroframe's list.
        var reverted = Engine(fake).Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Equal(["/delete-driver", "oem18.inf", "/uninstall"], fake.Drivers.Calls[^1]);
        Assert.DoesNotContain("/force", fake.Drivers.Calls.SelectMany(call => call));
    }

    [Fact]
    public void Realtek_undo_deletes_the_new_package_without_force()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var before = fake.Dump();
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
        var export = Assert.Single(fake.Drivers.Exports.Keys);

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal((1, false), (reverted.Restored, reverted.RebootNeeded));
        Assert.Empty(reverted.Errors);
        Assert.Empty(reverted.Kept);
        Assert.Equal([["/export-driver", "oem14.inf", WindowsDeviceDrivers.ExportFolder(export)], ["/delete-driver", "oem18.inf", "/uninstall"]],
            fake.Drivers.Calls);
        // Back on the old package and 10.56.119.2022, Windows Update's package gone, and Zeroframe's copy too.
        Assert.Equal(before, fake.Dump());
        // The adapters' settings were read again after the install and after the undo.
        Assert.Equal(2, fake.NetAdapters.Refreshes);
    }

    [Theory]
    [InlineData("undo")]
    [InlineData("kept")]
    [InlineData("rollback")]
    public void A_copy_that_won_t_delete_never_fails_an_undo_that_finished(string how)
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        // Windows Update's package lists another chip, so the device keeps its driver and the rollback has nothing to undo.
        if (how == "rollback")
        {
            var offers = fake.WindowsUpdate.Offers;
            offers[1] = offers[1] with { Package = offers[1].Package with { HardwareId = @"PCI\VEN_10EC&DEV_8125" } };
        }
        // Another program has the copy's folder open.
        fake.Drivers.RemoveExportFails = how == "rollback";
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        if (how == "rollback")
        {
            var failed = Assert.Single(applied.Tweaks);
            Assert.Equal(("Windows Update finished, but the device kept its driver; nothing changed.", 0), (failed.Error, failed.Changed));
            Assert.Equal(EntryStatus.RolledBack, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
            return;
        }
        if (how == "kept")
        {
            fake.Drivers.AddPackage("oem19.inf", "rt640x64.inf_amd64_newer", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
                "Realtek", "10.80.1.1", new(2026, 5, 1));
            fake.Drivers.Install(Nic, "oem19.inf");
        }
        fake.Drivers.RemoveExportFails = true;

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal(how == "undo" ? 1 : 0, reverted.Restored);
        Assert.Equal(EntryStatus.Reverted, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Equal(how == "undo" ? "10.56.119.2022" : "10.80.1.1", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void Undo_restages_the_old_package_from_its_copy()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        var export = Assert.Single(fake.Drivers.Exports.Keys);
        // Windows dropped the old package from its store.
        fake.Drivers.Packages.Remove("oem14.inf");

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal([["/add-driver", export], ["/delete-driver", "oem18.inf", "/uninstall"]], fake.Drivers.Calls.Skip(1));
        var device = fake.Drivers.Devices[Nic];
        Assert.Equal(("oem19.inf", "10.56.119.2022"), (device.PublishedInf, device.Version));
        Assert.Equal("rt640x64.inf_amd64_old", fake.Drivers.Package("oem19.inf")?.PackageId);
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void Undo_refuses_when_the_old_package_and_its_copy_are_gone()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        fake.Drivers.Packages.Remove("oem14.inf");
        fake.Drivers.Exports.Clear();

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(0, reverted.Restored);
        Assert.EndsWith("nothing was undone. The new driver stays.", Assert.Single(reverted.Errors), StringComparison.Ordinal);
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void Undo_leaves_a_driver_installed_since()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        // The user installed Realtek's own newer driver since.
        fake.Drivers.AddPackage("oem19.inf", "rt640x64.inf_amd64_newer", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Realtek", "10.80.1.1", new(2026, 5, 1));
        fake.Drivers.Install(Nic, "oem19.inf");

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(0, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal(
            ["Install Realtek Ethernet driver 10.79.50.1003 or newer from Windows Update or Microsoft's Update Catalog: It runs another driver now (10.80.1.1); Zeroframe leaves it."],
            reverted.Kept);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.Equal("10.80.1.1", fake.Drivers.Devices[Nic].Version);
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void Undo_resumes_after_the_device_didnt_come_back()
    {
        var fake = ThisPc();
        // Windows' own Realtek driver, which Windows picks once the new package is gone.
        fake.Drivers.AddPackage("rtcx21x64.inf", "rtcx21x64.inf_amd64_inbox", "rtcx21x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Microsoft", "10.0.26100.1", new(2006, 6, 21));
        var engine = Engine(fake);
        var before = fake.Dump();
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        var export = Assert.Single(fake.Drivers.Exports.Keys);
        fake.Drivers.PickInsteadAfterDelete = "rtcx21x64.inf";

        var first = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(
            "Install Realtek Ethernet driver 10.79.50.1003 or newer from Windows Update or Microsoft's Update Catalog: Removed Windows Update's driver, but the device now runs "
            + "10.0.26100.1 rather than 10.56.119.2022. Undo again to retry, or in Device Manager: the device > Update driver > Browse my computer > "
            + "Let me pick > 10.56.119.2022.",
            Assert.Single(first.Errors));
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Equal([["/delete-driver", "oem18.inf", "/uninstall"], ["/add-driver", export, "/install"]], fake.Drivers.Calls.Skip(1));

        // Windows lets the device take the old driver now: the retry installs Zeroframe's copy and needs no delete.
        fake.Drivers.PickInsteadAfterDelete = null;
        var retry = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(1, retry.Restored);
        Assert.Empty(retry.Errors);
        Assert.Equal(["/add-driver", export, "/install"], fake.Drivers.Calls[^1]);
        Assert.Single(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.Equal(EntryStatus.Reverted, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Equal(before, fake.Dump());
    }

    private const string ByHand = "In Device Manager: the device > Update driver > Browse my computer > Let me pick > 10.56.119.2022.";

    [Theory]
    [InlineData("rollback")]
    [InlineData("finish")]
    public void Undo_never_gives_pnputil_a_copy_that_changed_since_Zeroframe_made_it(string where)
    {
        var fake = ThisPc();
        fake.Drivers.AddPackage("rtcx21x64.inf", "rtcx21x64.inf_amd64_inbox", "rtcx21x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Microsoft", "10.0.26100.1", new(2006, 6, 21));
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        var export = Assert.Single(fake.Drivers.Exports.Keys);
        // Windows dropped the old package, so undo needs the copy first; or the device took Windows' own driver after the delete.
        if (where == "rollback")
            fake.Drivers.Packages.Remove("oem14.inf");
        else
            fake.Drivers.PickInsteadAfterDelete = "rtcx21x64.inf";
        // Swapped for another package's INF, or changed by pnputil's own first read of it.
        fake.Drivers.Tamper(export);
        var calls = fake.Drivers.Calls.Count;

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        var changed = $"{export} changed after Zeroframe checked it, so Zeroframe doesn't give it to pnputil";
        Assert.EndsWith(where == "rollback"
                ? $"Zeroframe's copy of it couldn't go back ({changed}); nothing was undone. The new driver stays."
                : $"Removed Windows Update's driver, but the device now runs 10.0.26100.1 rather than 10.56.119.2022, and Zeroframe's copy of the driver "
                    + $"from before changed since Zeroframe made it, so it can't be used again ({changed}). {ByHand}",
            Assert.Single(reverted.Errors), StringComparison.Ordinal);
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.DoesNotContain(fake.Drivers.Calls.Skip(calls), call => call[0] == "/add-driver");
        Assert.Equal(where == "rollback" ? "10.79.50.1003" : "10.0.26100.1", fake.Drivers.Devices[Nic].Version);
    }

    [Theory]
    [InlineData("still staged")]
    [InlineData("gone")]
    [InlineData("didn't come back")]
    public void A_copy_from_a_build_that_recorded_no_files_is_never_reinstalled(string how)
    {
        var fake = ThisPc();
        fake.Drivers.AddPackage("rtcx21x64.inf", "rtcx21x64.inf_amd64_inbox", "rtcx21x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Microsoft", "10.0.26100.1", new(2006, 6, 21));
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        // The entry as an earlier build saved it: no exportManifest at all.
        var batch = _journal.Load(applied.BatchId!)!;
        var entry = Assert.Single(batch.Entries);
        var old = JsonSerializer.SerializeToNode(Snapshot(entry), ZeroframeJson.Options)!.AsObject();
        Assert.True(old.Remove("exportManifest"));
        entry.Snapshot = old;
        _journal.SaveEntry(batch.Id, entry);
        if (how == "gone")
            fake.Drivers.Packages.Remove("oem14.inf");
        if (how == "didn't come back")
            fake.Drivers.PickInsteadAfterDelete = "rtcx21x64.inf";
        var calls = fake.Drivers.Calls.Count;

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        Assert.DoesNotContain(fake.Drivers.Calls.Skip(calls), call => call[0] == "/add-driver");
        if (how == "still staged")
        {
            // Windows moves the device back to the old package, still in its store: the copy isn't needed.
            Assert.Equal((1, 0), (reverted.Restored, reverted.Errors.Count));
            Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
            return;
        }
        Assert.EndsWith(how == "gone"
                ? "The driver from before (10.56.119.2022) is gone from Windows' driver store, and Zeroframe's copy of it has no record of its files, so Zeroframe "
                    + "doesn't reinstall it; nothing was undone. The new driver stays."
                : "Removed Windows Update's driver, but the device now runs 10.0.26100.1 rather than 10.56.119.2022, and Zeroframe's copy of the driver from "
                    + $"before has no record of its files, so Zeroframe doesn't reinstall it. {ByHand}",
            Assert.Single(reverted.Errors), StringComparison.Ordinal);
        Assert.Equal(how == "gone" ? 0 : 1, fake.Drivers.Calls.Skip(calls).Count(call => call[0] == "/delete-driver"));
    }

    [Fact]
    public void A_Catalog_package_that_changed_after_Capture_never_reaches_pnputil()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.Offers.Clear();
        var handler = new DriverUpdateHandler(fake.Context);
        var op = ReleasedRealtekLan.Operations[0];
        var captured = ((IOperationHandler)handler).Capture(op);
        var catalog = captured.Deserialize<DriverUpdateSnapshot>(ZeroframeJson.Options)!.Catalog!;
        var inf = Path.Combine(catalog.Folder, "files", "rt640x64.inf");
        // Between the engine's steps, another package's INF where the checked one was.
        fake.Drivers.Tamper(inf);
        var calls = fake.Drivers.Calls.Count;

        var refused = Assert.Throws<PackageChangedException>(() => ((IRecordingHandler)handler).Apply(op, captured));

        Assert.Equal($"{inf} changed after Zeroframe checked it, so Zeroframe doesn't give it to pnputil.", refused.Message);
        Assert.Equal(calls, fake.Drivers.Calls.Count);
        Assert.Empty(fake.DriverCatalog.Present);
    }

    [Fact]
    public void A_crash_mid_install_is_undone_from_what_the_device_runs()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var batch = Stopped(fake, PspFix, ReleasedRealtekLan);

        var reverted = engine.Revert(_journal.Load(batch.Id)!);

        // The Realtek package came after the snapshot, so it is Windows Update's and comes off; the PSP fix checks out and stays.
        Assert.Empty(reverted.Errors);
        Assert.Equal(1, reverted.Restored);
        Assert.Equal([PspKept], reverted.Kept);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Equal("5.46.0.0", fake.Drivers.Devices[Psp].Version);
        Assert.Equal(["/delete-driver", "oem19.inf", "/uninstall"], fake.Drivers.Calls[^1]);
    }

    [Fact]
    public void Undo_of_a_stopped_run_resumes_after_the_device_didnt_come_back()
    {
        var fake = ThisPc();
        fake.Drivers.AddPackage("rtcx21x64.inf", "rtcx21x64.inf_amd64_inbox", "rtcx21x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Microsoft", "10.0.26100.1", new(2006, 6, 21));
        var engine = Engine(fake);
        var batch = Stopped(fake, ReleasedRealtekLan);
        var export = Assert.Single(fake.Drivers.Exports.Keys);
        fake.Drivers.PickInsteadAfterDelete = "rtcx21x64.inf";
        Assert.EndsWith("rather than 10.56.119.2022. Undo again to retry, or in Device Manager: the device > Update driver > Browse my computer > Let me pick > 10.56.119.2022.",
            Assert.Single(engine.Revert(_journal.Load(batch.Id)!).Errors), StringComparison.Ordinal);

        // The entry doesn't say what was installed, but the first undo recorded that it removed it.
        fake.Drivers.PickInsteadAfterDelete = null;
        var retry = engine.Revert(_journal.Load(batch.Id)!);

        Assert.Equal((1, 0), (retry.Restored, retry.Kept.Count));
        Assert.Empty(retry.Errors);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Equal(["/add-driver", export, "/install"], fake.Drivers.Calls[^1]);
        Assert.Single(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void Undo_leaves_a_driver_installed_since_once_the_install_s_package_is_gone()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        // Since then Windows Update installed a newer Realtek driver, and Disk Cleanup removed Zeroframe's unused package.
        fake.Drivers.AddPackage("oem19.inf", "rt640x64.inf_amd64_newer", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Realtek", "10.81.0.0", new(2026, 5, 1));
        fake.Drivers.Install(Nic, "oem19.inf");
        fake.Drivers.Packages.Remove("oem18.inf");
        var calls = fake.Drivers.Calls.Count;

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Empty(reverted.Errors);
        Assert.EndsWith("It runs another driver now (10.81.0.0); Zeroframe leaves it.", Assert.Single(reverted.Kept), StringComparison.Ordinal);
        Assert.Equal(EntryStatus.Reverted, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Equal(calls, fake.Drivers.Calls.Count);
        Assert.Equal("10.81.0.0", fake.Drivers.Devices[Nic].Version);
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void A_restart_Windows_Update_asks_for_reaches_the_results()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.RebootRequired = true;
        var engine = Engine(fake);

        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);

        // The tweak doesn't ask for a restart; Windows Update did.
        Assert.True(Assert.Single(applied.Tweaks).RebootNeeded);
        Assert.True(applied.RebootNeeded);
        fake.Drivers.DeleteNeedsRestart = true;
        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);
        Assert.Equal((1, true), (reverted.Restored, reverted.RebootNeeded));

        // A device that switches at the restart: in place once Windows started again, and undone from what it runs then.
        var later = ThisPc();
        later.WindowsUpdate.SwitchesAtRestart = true;
        var laterEngine = Engine(later);
        var waiting = laterEngine.Apply([ReleasedRealtekLan], Confirmed);
        Assert.True(waiting.RebootNeeded);
        var entry = Assert.Single(_journal.Load(waiting.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        Assert.Equal((true, (InstalledDriver?)null), (Snapshot(entry).AwaitingRestart, Snapshot(entry).Installed));
        later.WindowsUpdate.Restart();
        Assert.Equal(TweakState.Applied, laterEngine.Evaluate(ReleasedRealtekLan).State);
        Assert.Equal(1, laterEngine.Revert(_journal.Load(waiting.BatchId!)!).Restored);
        Assert.Equal("10.56.119.2022", later.Drivers.Devices[Nic].Version);
    }

    private const string RestartFirst = "Windows finishes installing the new driver when it restarts. Restart Windows, then undo this again.";

    [Theory]
    [InlineData("windows-update")]
    [InlineData("catalog")]
    public void Undo_waits_for_the_restart_an_install_finishes_at(string source)
    {
        var fake = ThisPc();
        if (source == "catalog")
        {
            fake.WindowsUpdate.Offers.Clear();
            fake.Drivers.InstallsAtRestart = true;
        }
        else
            fake.WindowsUpdate.SwitchesAtRestart = true;
        var engine = Engine(fake);
        var applied = engine.Apply([ReleasedRealtekLan], Confirmed);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);

        // The device runs its old driver until the restart, which would then move it to the new one with nothing to undo.
        var early = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(0, early.Restored);
        Assert.EndsWith(RestartFirst, Assert.Single(early.Errors), StringComparison.Ordinal);
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(applied.BatchId!)!.Entries).Status);
        Assert.Single(fake.Drivers.Exports);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");

        if (source == "catalog")
            fake.Drivers.Restart();
        else
            fake.WindowsUpdate.Restart();
        Assert.Equal("10.79.50.1003", fake.Drivers.Devices[Nic].Version);
        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
        Assert.Empty(fake.Drivers.Exports);
    }

    [Fact]
    public void Undo_after_a_run_stopped_mid_install_waits_for_the_restart()
    {
        var fake = ThisPc();
        fake.WindowsUpdate.SwitchesAtRestart = true;
        var engine = Engine(fake);
        // Never told that the install waits for a restart.
        var batch = Stopped(fake, ReleasedRealtekLan);

        var early = engine.Revert(_journal.Load(batch.Id)!);

        Assert.EndsWith(RestartFirst, Assert.Single(early.Errors), StringComparison.Ordinal);
        Assert.DoesNotContain(fake.Drivers.Calls, call => call[0] == "/delete-driver");
        fake.WindowsUpdate.Restart();
        var reverted = engine.Revert(_journal.Load(batch.Id)!);
        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void An_install_the_device_never_took_rolls_back_without_a_restart()
    {
        var fake = ThisPc();
        // Windows Update's package lists another Realtek chip, so the device stays on its driver, and the package stays staged.
        var offers = fake.WindowsUpdate.Offers;
        offers[1] = offers[1] with { Package = offers[1].Package with { HardwareId = @"PCI\VEN_10EC&DEV_8125" } };

        var result = Engine(fake).Apply([ReleasedRealtekLan], Confirmed);

        Assert.Equal("Windows Update finished, but the device kept its driver; nothing changed.", Assert.Single(result.Tweaks).Error);
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.RolledBack, true), (entry.Status, Snapshot(entry).NotInstalled));
        Assert.Empty(fake.Drivers.Exports);
        Assert.Equal("10.56.119.2022", fake.Drivers.Devices[Nic].Version);
    }

    [Fact]
    public void A_driver_install_rechecks_the_tweaks_after_it_in_the_same_run()
    {
        var fake = ThisPc();
        // Green Ethernet is off before the run, so it has nothing to do until the new driver turns it back on, as a new INF's
        // defaults do.
        PowerSaving(fake, "0");
        fake.WindowsUpdate.OnInstall = _ => fake.NetAdapters.Set("Ethernet", "EnableGreenEthernet", "1");
        var engine = Engine(fake);
        Assert.Equal(TweakState.Applied, engine.Evaluate(GreenEthernet).State);

        // In catalog order: drivers.json sorts before network.json.
        var applied = engine.Apply([ReleasedRealtekLan, GreenEthernet], Confirmed);

        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal(1, applied.Tweaks.Single(t => t.TweakId == GreenEthernet.Id).Changed);
        Assert.Equal("0", fake.NetAdapters.Get("EnableGreenEthernet").Single().Value);
        // Made again in this run, so it isn't listed to check.
        Assert.Empty(applied.Recheck);

        var reverted = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal(2, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.All(_journal.Load(applied.BatchId!)!.Entries, e => Assert.Equal(EntryStatus.Reverted, e.Status));
        Assert.Equal(("oem14.inf", "10.56.119.2022"), (fake.Drivers.Devices[Nic].PublishedInf, fake.Drivers.Devices[Nic].Version));
        // Green Ethernet goes back to what the new driver left, the value it changed.
        Assert.Equal("1", fake.NetAdapters.Get("EnableGreenEthernet").Single().Value);
    }

    [Fact]
    public void A_run_lists_tweaks_a_driver_change_reset_from_earlier_batches()
    {
        var reset = ThisPc();
        var untouched = ThisPc();
        // The new driver turns Green Ethernet back on, as a new INF's defaults do.
        reset.WindowsUpdate.OnInstall = _ => reset.NetAdapters.Set("Ethernet", "EnableGreenEthernet", "1");
        ApplyOptions earlier = new();

        var results = new[] { reset, untouched }.Select(fake =>
        {
            PowerSaving(fake, "1");
            var engine = Engine(fake);
            Assert.Null(Assert.Single(engine.Apply([GreenEthernet], earlier).Tweaks).Error);
            return engine.Apply([ReleasedRealtekLan], Confirmed);
        }).ToList();

        Assert.Equal(["network.realtek-green-ethernet-off"], results[0].Recheck);
        Assert.Empty(results[1].Recheck);
    }

    [Fact]
    public void A_driver_install_skipped_after_journaling_lists_nothing_to_check()
    {
        var fake = ThisPc();
        PowerSaving(fake, "1");
        var engine = Engine(fake);
        Assert.Null(Assert.Single(engine.Apply([GreenEthernet], new ApplyOptions()).Tweaks).Error);
        // Turned back on by hand since, not by a driver.
        fake.NetAdapters.Set("Ethernet", "EnableGreenEthernet", "1");
        // Windows Update offers nothing, and pnputil finds the device on a better driver than the Catalog's (259).
        fake.WindowsUpdate.Offers.Clear();
        fake.Drivers.HasBetterDriver = true;

        var result = engine.Apply([ReleasedRealtekLan], Confirmed);

        Assert.NotNull(Assert.Single(result.Tweaks).Skipped);
        Assert.Equal(EntryStatus.RolledBack, Assert.Single(_journal.Load(result.BatchId!)!.Entries).Status);
        Assert.Empty(result.Recheck);
    }

    [Fact]
    public void A_pending_install_previews_what_it_puts_on_the_PC()
    {
        var fake = ThisPc();
        fake.Processes.Running.Add("VALORANT-Win64-Shipping");
        var engine = Engine(fake);

        var psp = Installs.Preview(engine.Evaluate(PspFix), Catalog, fake.Processes)!;
        var lan = Installs.Preview(engine.Evaluate(ReleasedRealtekLan), Catalog, fake.Processes)!;

        Assert.Equivalent(new PackagePreview("AMD PSP driver", "AMD", "Microsoft Windows Hardware Compatibility Publisher",
            "Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC", "4.13.0.0 (Advanced Micro Devices Inc.)",
            "5.17.0.0 or newer", "5.46.0.0 (Update Catalog, checked 2026-10-29)",
            "about 338 KB", "No licence to accept: Zeroframe skips any update that asks for one.", Restart: true, MayRestart: false,
            StaysOnUndo: true, "Stays installed on undo: it fixes CVE-2021-26333.", null, ["VALORANT-Win64-Shipping"], []), psp, strict: true);
        Assert.Equal((false, true, false, "Undo takes it off and puts back the driver it replaced.", "The network drops for a few seconds"),
            (lan.Restart, lan.MayRestart, lan.StaysOnUndo, lan.UndoNote, lan.Disruption));
        Assert.Equal(["Green Ethernet off", "Energy-Efficient Ethernet off", "Interrupt moderation off", "Device power saving off"], lan.Recheck);
        Assert.Equal("AMD PSP driver (AMD): 4.13.0.0 (Advanced Micro Devices Inc.) now -> 5.17.0.0 or newer, expected 5.46.0.0 (Update Catalog, "
            + "checked 2026-10-29), about 338 KB from Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC. Needs a restart. "
            + "Stays installed on undo.", Installs.Line(psp));
        Assert.Equal("Realtek Ethernet driver (Realtek): 10.56.119.2022 (Realtek) now -> 10.79.50.1003 or newer, expected 10.79.50.1003 (Update Catalog, "
            + "checked 2026-10-29), about 584 KB from Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer it and no organization or update policy manages this PC. May need a restart. "
            + "The network drops for a few seconds. Undo takes it off.", Installs.Line(lan));
        // The CLI lists them before its question, which accepts them.
        Assert.Equal(
            [
                "Driver installs (the question below accepts them):",
                "  " + Installs.Line(psp),
                "  " + Installs.Line(lan),
                "  No licence to accept: Zeroframe skips any update that asks for one.",
                "  Close VALORANT-Win64-Shipping before applying: installing a driver restarts the device.",
                "  Checked again after the new driver, which can reset them: Green Ethernet off, Energy-Efficient Ethernet off, "
                    + "Interrupt moderation off, Device power saving off.",
            ],
            Cli.Commands.InstallLines([psp, lan], asking: true));
        Assert.Equal("Driver installs:", Cli.Commands.InstallLines([psp], asking: false)[0]);
        Assert.Empty(Cli.Commands.InstallLines([], asking: true));
        Assert.Equal(0, fake.WindowsUpdate.Searches);
        Assert.Empty(fake.DriverCatalog.Calls);
        Assert.Empty(fake.Drivers.CatalogFileCalls);
    }

    [Fact]
    public void Only_a_pending_install_has_a_preview()
    {
        var fake = ThisPc();
        var engine = Engine(fake);
        engine.Apply([PspFix], Confirmed);

        // In place now, and a tweak that installs nothing.
        Assert.Equal(TweakState.Applied, engine.Evaluate(PspFix).State);
        Assert.Null(Installs.Preview(engine.Evaluate(PspFix), Catalog, fake.Processes));
        Assert.Null(Installs.Preview(engine.Evaluate(GreenEthernet), Catalog, fake.Processes));
        Assert.False(Installs.Any(GreenEthernet));
        Assert.True(Installs.Any(PspFix));
    }

    [Fact]
    public void Windows_Update_errors_read_as_sentences()
    {
        const string offline = "Can't reach Windows Update. Connect to the internet and run setup again.";
        const string policy = "A policy keeps this PC off Windows Update.";
        const string busy = "Windows Update is busy or waiting for a restart. Run setup again later.";
        // Windows Update can't be used now: the install is skipped, and the code kept.
        foreach (var (code, reason) in new (uint, string)[]
                 {
                     (0x8024001F, offline), (0x8024402C, offline),
                     (0x8024002F, policy), (0x80240025, policy), (0x8024002E, policy),
                     (0x80240016, busy), (0x80240009, busy), (0x8024001B, busy),
                     (0x80070422, "The Windows Update service is disabled."),
                 })
        {
            var hr = unchecked((int)code);
            Assert.Equal(reason, WindowsUpdateErrors.Unavailable(hr));
            var skip = Assert.IsType<WindowsUpdateUnavailableException>(WindowsUpdateErrors.Describe(hr));
            Assert.Equal((reason, hr), (skip.Message, skip.Code));
        }

        // Anything else fails.
        foreach (var code in new[] { 0x80240044, 0x80070005 })
        {
            Assert.Null(WindowsUpdateErrors.Unavailable(unchecked((int)code)));
            Assert.Equal("Windows Update refused to install it: that needs admin.",
                Assert.IsType<UnauthorizedAccessException>(WindowsUpdateErrors.Describe(unchecked((int)code))).Message);
        }
        Assert.Null(WindowsUpdateErrors.Unavailable(unchecked((int)0x8024200D)));
        Assert.Equal("Windows Update needs another download for it. Run setup again.",
            Assert.IsType<InvalidOperationException>(WindowsUpdateErrors.Describe(unchecked((int)0x8024200D))).Message);
        Assert.Equal("Windows Update couldn't download it (0x80246008).",
            Assert.IsType<InvalidOperationException>(WindowsUpdateErrors.Describe(unchecked((int)0x80246008), "download it")).Message);
        Assert.Equal("Windows Update couldn't install it.", Assert.IsType<InvalidOperationException>(WindowsUpdateErrors.Describe(0)).Message);
    }

    [Fact]
    public void Pnputil_arguments_never_force_or_reboot()
    {
        var folder = Path.Combine(WindowsDeviceDrivers.ExportRoot, "20261029-120000-rt640x64.inf_amd64_4cc278647c4b6dfa");
        var inf = Path.Combine(folder, "rt640x64.inf");

        Assert.Equal(["/delete-driver", "oem18.inf", "/uninstall"], WindowsDeviceDrivers.DeleteArguments("oem18.inf"));
        Assert.Equal(["/export-driver", "oem14.inf", folder], WindowsDeviceDrivers.ExportArguments("oem14.inf", folder));
        Assert.Equal(["/add-driver", inf], WindowsDeviceDrivers.StageArguments(inf));
        Assert.Equal(["/add-driver", inf, "/install"], WindowsDeviceDrivers.InstallArguments(inf));
        Assert.Equal(folder, WindowsDeviceDrivers.ExportFolder(inf));
        // Only a third party's package by its published name: never an inbox INF, a path, a wildcard or a flag.
        foreach (var name in new[] { "machine.inf", "oem18.inf /force", "/force", "/reboot", "*", "oem*.inf", @"C:\Windows\INF\oem18.inf", "oem.inf", "oem123456.inf", "oem18.inf.bak", "" })
        {
            Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.DeleteArguments(name));
            Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.ExportArguments(name, folder));
        }
        // Only Zeroframe's own copies, each in a folder of its own under Zeroframe's locked one.
        foreach (var path in new[]
                 {
                     @"C:\Windows\INF\oem14.inf", "rt640x64.inf", "/force", @"\\server\share\drivers\x\rt640x64.inf",
                     Path.Combine(WindowsDeviceDrivers.ExportRoot, "rt640x64.inf"),
                     Path.Combine(WindowsDeviceDrivers.ExportRoot, @"..\rt640x64\rt640x64.inf"),
                     WindowsDeviceDrivers.ExportRoot + @"-other\x\rt640x64.inf",
                     Path.Combine(folder, "*.inf"), Path.Combine(folder, "rt640x64.sys"), inf + ":stream.inf",
                 })
        {
            Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.StageArguments(path));
            Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.InstallArguments(path));
            Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.ExportFolder(path));
        }
        Assert.Throws<ArgumentException>(() => WindowsDeviceDrivers.ExportArguments("oem14.inf", @"C:\Temp\export"));
    }

    [Fact]
    public void Pnputil_gets_a_package_only_held_and_matching_what_Zeroframe_hashed()
    {
        // Read as source: a test never starts pnputil. DriverFoldersTests runs the holds and checks themselves.
        var adapter = File.ReadAllText(Path.Combine(HostTests.RepoRoot(), "src", "Zeroframe.Core", "Platform", "Windows", "WindowsDeviceDrivers.cs"));
        foreach (var method in new[] { "public int Stage(string exportedInf, PackageManifest manifest)", "public int StageAndInstall(string exportedInf, PackageManifest manifest)" })
        {
            var start = adapter.IndexOf(method, StringComparison.Ordinal);
            Assert.True(start >= 0, method);
            var body = adapter[start..adapter.IndexOf("\n    }", start, StringComparison.Ordinal)];
            Assert.Contains("return Pnputil(arguments, Held(exportedInf, manifest), ", body, StringComparison.Ordinal);
        }
        var held = adapter[adapter.IndexOf("private static HeldFolder Held(", StringComparison.Ordinal)..];
        Assert.InRange(held.IndexOf("held.Require(manifest);", StringComparison.Ordinal), 0, held.IndexOf("return held;", StringComparison.Ordinal));
        // The holds outlast Zeroframe's wait for pnputil: they go when it exits.
        var pnputil = adapter[adapter.IndexOf("private static int Pnputil(", StringComparison.Ordinal)..];
        Assert.Contains("using (package)", pnputil[..pnputil.IndexOf("throw new TimeoutException", StringComparison.Ordinal)], StringComparison.Ordinal);
    }

    /// <summary>
    /// This PC: the PSP on AMD's 2020 driver and the RTL8168 on Realtek's 2022 one, with an NVIDIA package between them in the
    /// store, so Windows Update's next package is oem18.inf. Windows Update offers AMD's and Realtek's newer drivers.
    /// </summary>
    private static FakePlatform ThisPc()
    {
        var fake = new FakePlatform();
        var drivers = fake.Drivers;
        drivers.AddPackage("oem14.inf", "rt640x64.inf_amd64_old", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Realtek", "10.56.119.2022", new(2022, 1, 19));
        drivers.AddPackage("oem16.inf", "amdpsp.inf_amd64_old", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices", DriverUpdates.SecurityDevices,
            Amd, "4.13.0.0", new(2020, 3, 6));
        drivers.AddPackage("oem17.inf", "nvhda.inf_amd64_other", "nvhda.inf", @"HDAUDIO\FUNC_01&VEN_10DE", "MEDIA", Guid.Empty,
            "NVIDIA Corporation", "1.4.5.6", new(2025, 9, 1));
        drivers.AddDevice(Psp, "oem16.inf");
        drivers.AddDevice(Nic, "oem14.inf");
        fake.WindowsUpdate.AddOffer("amdpsp.inf_amd64_new", "amdpsp.inf", @"PCI\VEN_1022&DEV_1486", "SecurityDevices", DriverUpdates.SecurityDevices,
            Amd, "5.46.0.0", new(2026, 3, 2));
        fake.WindowsUpdate.AddOffer("rt640x64.inf_amd64_new", "rt640x64.inf", @"PCI\VEN_10EC&DEV_8168", "Net", DriverUpdates.Net,
            "Realtek", "10.79.50.1003", new(2025, 7, 14));
        return fake;
    }

    private TweakEngine Engine(FakePlatform fake) => new(fake.Context, _journal);

    /// <summary>
    /// A batch as a run that stopped during each tweak's install leaves it: saved before installing, never told what was
    /// installed. Windows Update installs each one.
    /// </summary>
    private JournalBatch Stopped(FakePlatform fake, params Tweak[] tweaks)
    {
        var handler = (IOperationHandler)new DriverUpdateHandler(fake.Context);
        var batch = new JournalBatch { Id = "20261029-120000-0001", CreatedAt = DateTimeOffset.UtcNow, Machine = "PC", User = "me" };
        _journal.CreateBatch(batch);
        foreach (var tweak in tweaks)
        {
            var op = tweak.Operations[0];
            var entry = new JournalEntry
            {
                Seq = batch.Entries.Count, TweakId = tweak.Id, OpIndex = 0, Description = handler.Describe(op), Operation = op,
                Snapshot = handler.Capture(op), At = DateTimeOffset.UtcNow, Status = EntryStatus.Pending,
            };
            batch.Entries.Add(entry);
            _journal.SaveEntry(batch.Id, entry);
            var offer = Snapshot(entry).Offer!;
            fake.WindowsUpdate.Install(offer.UpdateId, offer.Revision);
        }
        return batch;
    }

    private static OpEvaluation Evaluation(TweakEngine engine, Tweak tweak) => Assert.Single(engine.Evaluate(tweak).Ops).Evaluation;

    private static DriverUpdateSnapshot Snapshot(JournalEntry entry) => entry.Snapshot.Deserialize<DriverUpdateSnapshot>(ZeroframeJson.Options)!;

    /// <summary>Explicit installed-file metadata; signed extra CATs deliberately cannot rescue the selected one.</summary>
    private static string SetCatalogTrust(FakePlatform fake, string packageId, string trust)
    {
        var directory = Path.GetDirectoryName(fake.Drivers.CatalogFiles[packageId]!)!;
        var selected = Path.Combine(directory, "selected-native.cat");
        fake.Drivers.CatalogFiles[packageId] = selected;
        fake.Drivers.CatalogSigners[selected] = FakeDriverCatalog.Microsoft;
        fake.Drivers.CatalogSigners[Path.Combine(directory, "tempting-extra.cat")] = FakeDriverCatalog.Microsoft;
        fake.Drivers.CatalogFileFailures.Remove(packageId);
        fake.Drivers.CatalogSignerFailures.Remove(selected);
        switch (trust)
        {
            case "valid":
                break;
            case "publisher":
                fake.Drivers.CatalogSigners[selected] = new FileSigner("Another publisher", DriverUpdates.MicrosoftRoot);
                break;
            case "publisher case":
                fake.Drivers.CatalogSigners[selected] = new FileSigner(DriverUpdates.Signer.ToLowerInvariant(), DriverUpdates.MicrosoftRoot);
                break;
            case "root":
                fake.Drivers.CatalogSigners[selected] = new FileSigner(DriverUpdates.Signer, new string('0', DriverUpdates.MicrosoftRoot.Length));
                break;
            case "unsigned":
                fake.Drivers.CatalogSigners[selected] = null;
                break;
            case "missing declaration":
                fake.Drivers.CatalogFiles[packageId] = null;
                break;
            case "missing file":
                fake.Drivers.CatalogSigners.Remove(selected);
                break;
            case "lookup io":
                fake.Drivers.CatalogFileFailures[packageId] = new IOException("The installed INF cannot be read.");
                break;
            case "lookup access":
                fake.Drivers.CatalogFileFailures[packageId] = new UnauthorizedAccessException("The installed INF is inaccessible.");
                break;
            case "lookup native":
                fake.Drivers.CatalogFileFailures[packageId] = new Win32Exception(13, "Native catalog information is invalid.");
                break;
            case "lookup path":
                fake.Drivers.CatalogFileFailures[packageId] = new ArgumentException("The native catalog path is unsafe.");
                break;
            case "signer io":
                fake.Drivers.CatalogSignerFailures[selected] = new IOException("The selected installed CAT cannot be read.");
                break;
            case "signer access":
                fake.Drivers.CatalogSignerFailures[selected] = new UnauthorizedAccessException("The selected installed CAT is inaccessible.");
                break;
            case "signer native":
                fake.Drivers.CatalogSignerFailures[selected] = new Win32Exception(5, "Offline trust information is inaccessible.");
                break;
            default:
                throw new ArgumentException("Unknown catalog trust fixture.", nameof(trust));
        }
        return selected;
    }

    /// <summary>The cab with another text for its INF.</summary>
    private static FakeCab WithInf(FakeCab cab, string inf) =>
        cab with { Files = new(cab.Files, StringComparer.OrdinalIgnoreCase) { [cab.Package.Store.OriginalInf] = inf } };

    private static void ChangeOffer(FakePlatform fake, int index, Func<DriverOffer, DriverOffer> change)
    {
        var offers = fake.WindowsUpdate.Offers;
        offers[index] = offers[index] with { Offer = change(offers[index].Offer) };
    }

    /// <summary>The RTL8168's three power-saving keywords, which Green Ethernet off sets to 0.</summary>
    private static void PowerSaving(FakePlatform fake, string value)
    {
        foreach (var keyword in new[] { "EnableGreenEthernet", "PowerSavingMode", "AdvancedEEE" })
            fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet", keyword, value, ["0", "1"]));
    }

    private static readonly Tweak Other = new()
    {
        Id = "test.other", Category = "test", Title = "t", Description = "d", Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = [],
        EvidenceNote = "e", UndoNote = "u",
        Operations = [new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) }],
    };

    private sealed class Steps : List<TweakStep>, IProgress<ApplyStep>
    {
        public void Report(ApplyStep value)
        {
            if (value is TweakStep step)
                Add(step);
        }
    }
}
