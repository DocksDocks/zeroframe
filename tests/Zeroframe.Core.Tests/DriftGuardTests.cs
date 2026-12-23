using System.Reflection;
using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;
using static Zeroframe.Core.Tests.RegistryAssert;

namespace Zeroframe.Core.Tests;

internal static class RegistryAssert
{
    /// <summary>The value is the DWORD <paramref name="expected"/> (RegValue holds a JsonElement, which records don't compare by value).</summary>
    public static void AssertDword(uint expected, RegValue? actual)
    {
        Assert.NotNull(actual);
        Assert.True(actual.SameAs(RegValue.Dword(expected)), $"{actual.Display()} is not {expected}");
    }
}

public sealed class DriftRoutingTests
{
    private static IEnumerable<Type> OperationKinds() =>
        typeof(Operation).GetCustomAttributes<JsonDerivedTypeAttribute>().Select(a => a.DerivedType);

    [Fact]
    public void Every_operation_kind_has_a_route()
    {
        foreach (var kind in OperationKinds())
        {
            var op = (Operation)RuntimeHelpers.GetUninitializedObject(kind);
            var exception = Record.Exception(() => DriftRouting.Route(op));
            Assert.True(exception is null, $"{kind.Name} has no DriftGuard route");
        }
    }

    [Fact]
    public void Only_documented_machine_kinds_and_user_policies_are_made_again()
    {
        var made = OperationKinds()
            .Select(k => (Operation)RuntimeHelpers.GetUninitializedObject(k))
            .Where(op => op is not RegistryOp and not RegistryFlagsOp && DriftRouting.Route(op) == DriftRoute.Reapply)
            .Select(op => op.GetType().Name)
            .Order(StringComparer.Ordinal);

        Assert.Equal(["PowerPlanOp", "PowerSettingOp", "ScheduledTaskOp", "ServiceOp", "SettingsPageVisibilityOp"], made);
    }

    [Theory]
    [InlineData(RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\DataCollection", DriftRoute.Reapply)]
    [InlineData(RegHive.HKCU, @"Software\Policies\Microsoft\Windows\WindowsCopilot", DriftRoute.ReapplyUserPolicy)]
    [InlineData(RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer", DriftRoute.ReapplyUserPolicy)]
    [InlineData(RegHive.HKCU, @"software\policies", DriftRoute.ReapplyUserPolicy)]
    [InlineData(RegHive.HKCU, @"Software\PoliciesAndMore\Thing", DriftRoute.UserPreference)]
    [InlineData(RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", DriftRoute.UserPreference)]
    [InlineData(RegHive.DefaultUser, @"Software\Policies\Microsoft\Windows\WindowsCopilot", DriftRoute.NotChecked)]
    [InlineData(RegHive.HKU, @"S-1-5-20\Software\Microsoft\Windows\CurrentVersion\DeliveryOptimization\Settings", DriftRoute.Report)]
    public void Registry_values_route_by_hive_and_policy_tree(RegHive hive, string path, DriftRoute route)
    {
        Assert.Equal(route, DriftRouting.Route(new RegistryOp { Hive = hive, Path = path, Name = "X", Value = default }));
        Assert.Equal(route, DriftRouting.Route(new RegistryFlagsOp { Hive = hive, Path = path, Name = "X", Set = 1 }));
    }

    [Fact]
    public void An_install_is_only_reported()
    {
        Assert.Equal(DriftRoute.Report, DriftRouting.Route(new DriverUpdateOp { Driver = "amd-psp" }));
    }
}

public sealed class UserHiveRegistryTests
{
    private const string Sid = FakeConsoleUser.UserSid;

    [Fact]
    public void The_users_hkcu_is_their_profile_under_hkey_users()
    {
        var inner = new FakeRegistry();
        var hive = new UserHiveRegistry(inner, Sid);
        Assert.False(hive.IsLoaded);
        inner.CreateKey(RegHive.HKU, Sid);

        hive.Set(RegHive.HKCU, @"Software\Policies\Test", "Value", RegValue.Dword(1));
        hive.Set(RegHive.HKLM, @"SOFTWARE\Test", "Value", RegValue.Dword(2));

        Assert.True(hive.IsLoaded);
        AssertDword(1, inner.Get(RegHive.HKU, $@"{Sid}\Software\Policies\Test", "Value"));
        Assert.Null(inner.Get(RegHive.HKCU, @"Software\Policies\Test", "Value"));
        AssertDword(2, inner.Get(RegHive.HKLM, @"SOFTWARE\Test", "Value"));
        Assert.Equal(["Test"], hive.SubKeyNames(RegHive.HKCU, @"Software\Policies"));

        hive.Delete(RegHive.HKCU, @"Software\Policies\Test", "Value");
        Assert.True(hive.DeleteKeyIfEmpty(RegHive.HKCU, @"Software\Policies\Test"));
        Assert.False(hive.KeyExists(RegHive.HKCU, @"Software\Policies\Test"));
        Assert.False(hive.DeleteKeyIfEmpty(RegHive.HKCU, ""));
        Assert.True(inner.KeyExists(RegHive.HKU, Sid));
    }
}

public sealed class DriftGuardTests : IDisposable
{
    /// <summary>
    /// The catalog with the power plan tweaks released versions applied. DriftGuard still checks their journals, and they are the
    /// only tweaks with powerPlan, powerSetting and powerActive changes.
    /// </summary>
    private static readonly TweakCatalog Catalog = LegacyPowerTweaks.With(TweakCatalog.LoadEmbedded());
    private const string Sid = FakeConsoleUser.UserSid;
    private const string DataCollection = @"SOFTWARE\Policies\Microsoft\Windows\DataCollection";
    private const int FailureCode = unchecked((int)0x80070005);
    private const string PrivateDetail = "DO_NOT_LOG_ACCOUNT C:\\Users\\DO_NOT_LOG\\secret.ini token=DO_NOT_LOG_TOKEN\nexternal stdout: HRESULT=0xDEADBEEF";
    private const string PrivateFound = "DO_NOT_LOG_VALUE private@example.invalid";
    private const string CopilotPolicy = @"Software\Policies\Microsoft\Windows\WindowsCopilot";

    private readonly TempDatabase _db = new();
    private readonly FakeClock _clock = new();
    private readonly FakePlatform _fake = FakePlatform.FreshInstall(Catalog);
    private readonly SqliteJournalStore _journal;
    private readonly SqliteDriftStore _drift;
    private readonly ChangeLease _lease;
    private readonly TweakEngine _engine;
    private readonly RecordingChangeLog _changes = new();

    public DriftGuardTests()
    {
        _journal = new SqliteJournalStore(_db.Database);
        _drift = new SqliteDriftStore(_db.Database);
        _lease = new ChangeLease(_db.Database, _clock);
        // The app as the console user, whose profile the fake's HKCU is.
        _engine = new TweakEngine(_fake.Context, _journal, time: _clock) { ProfileSid = Sid };
    }

    public void Dispose() => _db.Dispose();

    private DriftGuard Guard(EngineGate? gate = null, Func<PlatformContext, HandlerSet>? handlers = null,
        IChangeLog? changeLog = null, IDriftStore? store = null) =>
        new(Catalog, _fake.Context, _journal, store ?? _drift, _lease, gate, _clock, handlers: handlers, changeLog: changeLog ?? _changes);

    private DriftRun App(DriftGuard? guard = null) => (guard ?? Guard()).Run(DriftTrigger.Manual, DriftScope.App(Sid));

    private DriftRun Service(string? console = Sid, DriftGuard? guard = null) => (guard ?? Guard()).Run(DriftTrigger.Timer, DriftScope.Service(console));

    private string Apply(params string[] ids) => Apply(new ApplyOptions { CreateRestorePoint = false, UserSid = Sid }, ids);

    private string Apply(ApplyOptions options, params string[] ids)
    {
        var result = _engine.Apply([.. ids.Select(id => Catalog.Find(id)!)], options);
        Assert.All(result.Tweaks, t => Assert.Null(t.Error));
        return result.BatchId!;
    }

    private JournalBatch Batch(string id) => _journal.Load(id)!;

    private RegValue? Machine(string name) => _fake.Registry.Get(RegHive.HKLM, DataCollection, name);

    /// <summary>Puts back what was there before the change, as Windows Update or another tool would.</summary>
    private void Undo(JournalEntry entry)
    {
        var handler = HandlerSet.CreateDefault(_fake.Context, _clock).For(entry.Operation);
        if (handler is IRecordingHandler recording)
            recording.Restore(entry.Operation, entry.Snapshot, default);
        else
            handler.Restore(entry.Operation, entry.Snapshot);
    }

    private static void AssertChange(ChangeEvent change, DriftFinding finding, ChangeOutcome outcome, ChangeMessage message, int? errorCode = null)
    {
        Assert.Equal((finding.BatchId, BatchKind.Tweaks, ChangeRunKind.DriftRestore, ChangeEventKind.Drift, finding.TweakId),
            (change.BatchId, change.BatchKind, change.RunKind, change.Event, change.TweakId));
        Assert.Equal(outcome, change.Status);
        Assert.Equal(new ChangeDiagnostic(message, errorCode), change.Diagnostic);
        Assert.Null(change.RunId);
    }

    [Fact]
    public void ChangeLog_a_changed_back_machine_policy_is_made_again_and_undo_still_restores_the_original()
    {
        var id = Apply("telemetry.diagnostic-data");
        var before = Batch(id);
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        var run = Service();

        Assert.Equal(DriftRunOutcome.Done, run.Outcome);
        var finding = Assert.Single(run.Findings);
        Assert.Equal((DriftAction.Reapplied, "telemetry.diagnostic-data", "3 (0x3)"), (finding.Action, finding.TweakId, finding.Found));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Succeeded, ChangeMessage.DriftReapplied);
        AssertDword(0, Machine("AllowTelemetry"));
        // No new batch, and the entry keeps the snapshot of what was there before Zeroframe.
        Assert.Single(_journal.List());
        Assert.Equal(before.Entries.Select(e => (e.Status, e.Snapshot?.ToJsonString())), Batch(id).Entries.Select(e => (e.Status, e.Snapshot?.ToJsonString())));
        Assert.Equal(DriftAction.Reapplied, Assert.Single(_drift.Recent()).Action);
        Assert.Null(_lease.Current());

        _engine.Revert(Batch(id));
        Assert.Null(Machine("AllowTelemetry"));
        Assert.Null(Machine("DoNotShowFeedbackNotifications"));
    }

    [Fact]
    public void ChangeLog_nothing_changed_back_finds_nothing_and_stays_quiet()
    {
        Apply("telemetry.diagnostic-data", "ai.copilot-user");

        Assert.Empty(App().Findings);
        Assert.Empty(_drift.Recent());
        Assert.Empty(_changes.Values);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void The_whole_catalog_changed_back_is_made_again_where_it_may_be_and_undo_restores_every_value(bool inService)
    {
        var before = _fake.Dump();
        var id = Apply(new ApplyOptions { AllowInstalls = true, UserSid = Sid }, [.. Catalog.Tweaks.Select(t => t.Id)]);
        var routes = new[] { DriftRoute.Reapply, DriftRoute.ReapplyUserPolicy };
        var made = Batch(id).Entries.Where(e => e.Status == EntryStatus.Applied && routes.Contains(DriftRouting.Route(e.Operation))).ToList();
        Assert.Contains(made, e => DriftRouting.Route(e.Operation) == DriftRoute.ReapplyUserPolicy);
        if (inService)
        {
            // The service reads the user's profile under HKEY_USERS; the fake keeps that apart from HKCU, so the user's policies
            // are left out of this variant (UserPolicyTests covers them).
            made.RemoveAll(e => DriftRouting.Route(e.Operation) == DriftRoute.ReapplyUserPolicy);
        }
        foreach (var entry in Enumerable.Reverse(made))
            Undo(entry);
        var handlers = HandlerSet.CreateDefault(_fake.Context, _clock);
        var drifted = made.Where(e => handlers.For(e.Operation).Evaluate(e.Operation).Status == OpStatus.Pending).ToList();
        Assert.NotEmpty(drifted);

        var run = inService ? Service(console: null) : App();

        Assert.Equal(DriftRunOutcome.Done, run.Outcome);
        foreach (var entry in drifted)
        {
            var reboot = Catalog.Find(entry.TweakId)!.RequiresReboot;
            var finding = Assert.Single(run.Findings, f => f.Seq == entry.Seq);
            Assert.True(finding.Action == (reboot ? DriftAction.Reported : DriftAction.Reapplied), $"{entry.Description}: {finding.Action}");
            Assert.Equal(reboot ? OpStatus.Pending : OpStatus.Satisfied, handlers.For(entry.Operation).Evaluate(entry.Operation).Status);
        }
        // Nothing else was changed back, so nothing else is made again.
        var others = run.Findings.Where(f => drifted.All(d => d.Seq != f.Seq)).ToList();
        // Only reported: the active plan, which taking the plan away above switched to Balanced, and the Default user's profile.
        Assert.All(others, f => Assert.True(f.Action is DriftAction.Reported or DriftAction.NotChecked, $"{f.TweakId}: {f.Action}"));
        Assert.Contains(others, f => f is { TweakId: LegacyPowerTweaks.AlwaysId, Action: DriftAction.Reported });

        var reverted = _engine.Revert(Batch(id));
        Assert.True(reverted.Errors.Count == 0, string.Join(Environment.NewLine, reverted.Errors));
        Assert.Equal(before, _fake.Dump());
    }

    [Fact]
    public void ChangeLog_an_undone_tweak_is_never_touched_or_logged()
    {
        var id = Apply("telemetry.diagnostic-data");
        _engine.Revert(Batch(id));
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        Assert.Empty(Service().Findings);
        AssertDword(3, Machine("AllowTelemetry"));
        Assert.Empty(_changes.Values);
    }

    [Fact]
    public void ChangeLog_a_tweak_the_user_stopped_keeping_is_only_reported()
    {
        Apply("telemetry.diagnostic-data");
        _drift.Hold("telemetry.diagnostic-data", HoldReason.User, _clock.GetUtcNow());
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        var finding = Assert.Single(Service().Findings);
        Assert.Equal(DriftAction.KeptByUser, finding.Action);
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Kept, ChangeMessage.DriftKept);
        AssertDword(3, Machine("AllowTelemetry"));
    }

    [Fact]
    public void ChangeLog_changed_back_again_within_a_week_is_contested_and_no_longer_kept()
    {
        Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        Assert.Equal(DriftAction.Reapplied, Assert.Single(Service().Findings).Action);

        _clock.Advance(TimeSpan.FromDays(6));
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var contested = Assert.Single(Service().Findings);
        Assert.Equal(DriftAction.Contested, contested.Action);
        Assert.Equal(2, _changes.Values.Count);
        AssertChange(_changes.Values[1], contested, ChangeOutcome.Kept, ChangeMessage.DriftKept);
        AssertDword(3, Machine("AllowTelemetry"));
        Assert.Equal(HoldReason.Contested, Assert.Single(_drift.Holds()).Reason);
        var since = _clock.GetUtcNow();

        // Held from now on, also once the week is over: the same finding again is one row, counted.
        _clock.Advance(TimeSpan.FromDays(30));
        Assert.Equal(DriftAction.Contested, Assert.Single(Service().Findings).Action);
        AssertDword(3, Machine("AllowTelemetry"));
        Assert.Equal(2, _drift.Recent().First().Count);
        // Since when Zeroframe stopped keeping it, not the last run that found it.
        Assert.Equal(since, Assert.Single(_drift.Holds()).Since);
        Assert.Equal(3, _changes.Values.Count);
        AssertChange(_changes.Values[2], contested, ChangeOutcome.Kept, ChangeMessage.DriftKept);
    }

    [Fact]
    public void Changed_back_after_more_than_a_week_is_made_again()
    {
        Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        Service();

        _clock.Advance(TimeSpan.FromDays(8));
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        Assert.Equal(DriftAction.Reapplied, Assert.Single(Service().Findings).Action);
        Assert.Empty(_drift.Holds());
    }

    [Fact]
    public void ChangeLog_a_removed_app_that_came_back_is_only_reported()
    {
        var id = Apply("apps.copilot");
        var entry = Assert.Single(Batch(id).Entries);
        Undo(entry);
        var dump = _fake.Dump();

        var finding = Assert.Single(App().Findings);

        Assert.Equal((DriftAction.Reported, DriftGuard.OnlyShown), (finding.Action, finding.Detail));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Equal(dump, _fake.Dump());
    }

    [Fact]
    public void ChangeLog_an_install_is_never_made_again()
    {
        var install = new RefusingInstallHandler();
        var batch = Journaled("drivers.amd-psp", 0, new DriverUpdateOp { Driver = "amd-psp" });

        var run = Service(guard: Guard(handlers: _ => new HandlerSet([install])));

        var finding = Assert.Single(run.Findings);
        Assert.Equal((batch, DriftAction.Reported), (finding.BatchId, finding.Action));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Equal(1, install.Evaluated);
    }

    [Fact]
    public void ChangeLog_a_tweak_that_takes_a_restart_is_only_reported()
    {
        var id = Apply("graphics.mpo-off");
        Undo(Assert.Single(Batch(id).Entries));

        var finding = Assert.Single(Service().Findings);

        Assert.Equal((DriftAction.Reported, DriftGuard.TakesRestart), (finding.Action, finding.Detail));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Null(_fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows\Dwm", "OverlayTestMode"));
    }

    [Fact]
    public void ChangeLog_a_change_this_version_makes_differently_is_only_reported()
    {
        // An older catalog's telemetry level, journaled as it ran.
        Journaled("telemetry.diagnostic-data", 0, new RegistryOp
        {
            Hive = RegHive.HKLM, Path = DataCollection, Name = "AllowTelemetry", Value = System.Text.Json.JsonSerializer.SerializeToElement(1),
        });

        var finding = Assert.Single(Service().Findings);

        Assert.Equal((DriftAction.Reported, DriftGuard.ChangedInThisVersion), (finding.Action, finding.Detail));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Null(Machine("AllowTelemetry"));
    }

    [Fact]
    public void ChangeLog_a_scan_fix_is_only_reported()
    {
        var fix = Catalog.Find("telemetry.diagnostic-data")! with { Id = "scan.test-fix" };
        _engine.Apply([fix], new ApplyOptions { CreateRestorePoint = false, UserSid = Sid });
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        var finding = Assert.Single(Service().Findings);

        Assert.Equal((DriftAction.Reported, DriftGuard.ScanFix), (finding.Action, finding.Detail));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
    }

    [Fact]
    public void An_applied_nvidia_replaces_fix_reports_drift_when_swapped_or_reverted()
    {
        const string game = "Game-Win64-Shipping.exe";
        const uint shaderCache = 0x00198FFF;
        var original = new FakeNvidia.FakeProfile("Game") { Apps = { game }, User = { [shaderCache] = 0 } };
        _fake.Nvidia.Profiles.Add(original);
        var op = new NvidiaSettingOp
        {
            App = game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(_fake.Nvidia.ReadApp(game, shaderCache).Target, "OFF"),
        };
        var fix = new Tweak
        {
            Id = "scan.nvidia-shader-cache-game", Category = "scan", Title = "Shader Cache back to On", Description = "Sets the NVIDIA default",
            Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = [], EvidenceNote = "A test fix.", UndoNote = "Puts back the old value.",
            Operations = [op],
        };
        var applied = _engine.Apply([fix], new ApplyOptions { CreateRestorePoint = false, UserSid = Sid });
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal(1u, original.User[shaderCache]);

        // Same certified profile still holding On: no drift.
        Assert.Empty(Service().Findings);

        // Swapped to a different profile that also holds On: reported drift.
        original.Apps.Clear();
        var other = new FakeNvidia.FakeProfile("Different profile") { Apps = { game }, User = { [shaderCache] = 1 } };
        _fake.Nvidia.Profiles.Add(other);
        var swapped = Assert.Single(Service().Findings);
        Assert.Equal((DriftAction.Reported, fix.Id), (swapped.Action, swapped.TweakId));
        Assert.Contains("not the profile that the scan certified", swapped.Detail);

        // Back on the certified profile, but reverted to Off: reported drift.
        _fake.Nvidia.Profiles.Remove(other);
        original.Apps.Add(game);
        original.User[shaderCache] = 0;
        var reverted = Assert.Single(Service().Findings);
        Assert.Equal((DriftAction.Reported, fix.Id, "Off", DriftGuard.OnlyShown), (reverted.Action, reverted.TweakId, reverted.Found, reverted.Detail));
    }

    [Fact]
    public void A_newer_fix_of_one_power_setting_side_leaves_the_older_change_of_the_other_side_kept()
    {
        var plan = LegacyPowerTweaks.Scheme;
        var sub = PowerSettings.ProcessorSubgroup;
        uint? Read(bool ac) => _fake.Power.Read(plan, sub, PowerSettings.MaxState, ac);
        // The plan sets the maximum state on AC; another tool capped it on DC, and the scan's fix of that sets only DC.
        Apply(LegacyPowerTweaks.PlanId, LegacyPowerTweaks.AlwaysId);
        _fake.Power.Write(plan, sub, PowerSettings.MaxState, ac: false, 50);
        var fix = new Zeroframe.Core.Scan.Scanner(_fake.Context, new FakeScanSources()).Run().Findings.Single(f => f.Id == "max-state-capped").Fix!;
        var op = Assert.IsType<PowerSettingOp>(Assert.Single(fix.Operations));
        Assert.Equal(((uint?)null, (uint?)100), (op.Ac, op.Dc));
        _clock.Advance(TimeSpan.FromMinutes(1));
        _engine.Apply([fix], new ApplyOptions { CreateRestorePoint = false, UserSid = Sid });
        // DriftGuard reads the newest batch first: the fix's.
        Assert.Equal(fix.Id, Assert.Single(Batch(_journal.List()[0].Id).Entries).TweakId);
        _fake.Power.Write(plan, sub, PowerSettings.MaxState, ac: true, 80);

        var finding = Assert.Single(Service().Findings);

        Assert.Equal((DriftAction.Reapplied, LegacyPowerTweaks.PlanId, "AC 80"), (finding.Action, finding.TweakId, finding.Found));
        Assert.Equal((100u, 100u), (Read(ac: true), Read(ac: false)));
    }

    [Fact]
    public void An_older_change_of_both_sides_is_checked_only_on_the_side_no_newer_change_sets()
    {
        var balanced = Zeroframe.Core.Engine.Handlers.PowerSchemes.Balanced;
        var sub = PowerSettings.ProcessorSubgroup;
        var both = new PowerSettingOp
        {
            Scheme = balanced, Subgroup = sub, Setting = PowerSettings.MaxState, Label = "Maximum processor state (%)", Ac = 100, Dc = 100,
        };
        Tweak Fix(string id, PowerSettingOp op) => Catalog.Find("telemetry.diagnostic-data")! with { Id = id, Operations = [op] };
        var options = new ApplyOptions { CreateRestorePoint = false, UserSid = Sid };
        // Another tool capped both sides. A fix of an older version set both sides back; a newer one sets only DC.
        foreach (var ac in new[] { true, false })
            _fake.Power.Write(balanced, sub, PowerSettings.MaxState, ac, 50);
        _engine.Apply([Fix("scan.older", both)], options);
        _fake.Power.Write(balanced, sub, PowerSettings.MaxState, ac: false, 50);
        _clock.Advance(TimeSpan.FromMinutes(1));
        _engine.Apply([Fix("scan.newer", both with { Ac = null })], options);
        _fake.Power.Write(balanced, sub, PowerSettings.MaxState, ac: true, 80);
        _fake.Power.Write(balanced, sub, PowerSettings.MaxState, ac: false, 70);

        var findings = Service().Findings;

        // Each side once, by the newest change that sets it.
        Assert.Equal(new[] { ("scan.newer", "DC 70"), ("scan.older", "AC 80") }, findings.Select(f => (f.TweakId, f.Found)));
        Assert.All(findings, f => Assert.Equal((DriftAction.Reported, DriftGuard.ScanFix), (f.Action, f.Detail)));
    }

    [Fact]
    public void ChangeLog_the_default_users_profile_is_never_read()
    {
        Apply(new ApplyOptions { CreateRestorePoint = false, UserSid = Sid, NewUsers = true }, "ai.copilot-user");
        _fake.Registry.DefaultUserLocked = true;

        var finding = Assert.Single(App().Findings);

        Assert.Equal((DriftAction.NotChecked, "-"), (finding.Action, finding.Found));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Equal(0, _fake.Registry.DefaultUserHolds);
    }

    [Fact]
    public void A_users_own_setting_is_reported_by_the_app_and_not_read_by_the_service()
    {
        var id = Apply("ai.copilot-button");
        Undo(Assert.Single(Batch(id).Entries));

        Assert.Empty(Service().Findings);
        var finding = Assert.Single(App().Findings);
        Assert.Equal((DriftAction.Reported, DriftGuard.UserPreference), (finding.Action, finding.Detail));
        Assert.Null(_fake.Registry.Get(RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "ShowCopilotButton"));
    }

    [Fact]
    public void The_service_makes_the_console_users_policy_again_in_their_profile()
    {
        Apply("ai.copilot-user");
        // The user's profile as the service sees it, loaded, without the policy.
        _fake.Registry.CreateKey(RegHive.HKU, Sid);

        var run = Service();

        Assert.Equal(DriftAction.Reapplied, Assert.Single(run.Findings).Action);
        Assert.Equal([Sid], run.PolicyChanged);
        AssertDword(1, _fake.Registry.Get(RegHive.HKU, $@"{Sid}\{CopilotPolicy}", "TurnOffWindowsCopilot"));
    }

    [Fact]
    public void A_change_Explorer_reads_only_at_its_start_says_so_when_made_again()
    {
        var id = Apply("ads.start-recommended");
        Undo(Assert.Single(Batch(id).Entries));

        var run = App();

        var finding = Assert.Single(run.Findings);
        Assert.Equal((DriftAction.Reapplied, DriftGuard.ExplorerAtStart), (finding.Action, finding.Detail));
        Assert.True(run.RestartExplorer);
        Assert.Equal(DriftGuard.ExplorerAtStart, Assert.Single(_drift.Recent()).Detail);
        AssertDword(1, _fake.Registry.Get(RegHive.HKCU, @"Software\Policies\Microsoft\Windows\Explorer", "HideRecommendedSection"));

        // A change Explorer reads as it goes needs nothing more.
        Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        run = App();
        Assert.Null(Assert.Single(run.Findings).Detail);
        Assert.False(run.RestartExplorer);
    }

    [Fact]
    public void Another_users_policy_or_a_profile_not_loaded_is_left_alone()
    {
        Apply("ai.copilot-user");

        // Not loaded: nobody is signed in with it.
        Assert.Empty(Service().Findings);
        _fake.Registry.CreateKey(RegHive.HKU, "S-1-5-21-2-2-2-1002");
        _fake.Registry.CreateKey(RegHive.HKU, Sid);
        var run = Service(console: "S-1-5-21-2-2-2-1002");
        Assert.Empty(run.Findings);
        Assert.Empty(run.PolicyChanged);
        Assert.Empty(Service(console: null).Findings);
        Assert.Null(_fake.Registry.Get(RegHive.HKU, $@"{Sid}\{CopilotPolicy}", "TurnOffWindowsCopilot"));
    }

    [Fact]
    public void Another_users_newer_batch_of_the_same_policy_doesnt_hide_the_console_users_own()
    {
        var mine = Apply("ai.copilot-user");
        // Another account of this PC applies the same tweak later, in its own profile.
        Undo(Assert.Single(Batch(mine).Entries));
        _clock.Advance(TimeSpan.FromMinutes(1));
        Apply(new ApplyOptions { CreateRestorePoint = false, UserSid = "S-1-5-21-2-2-2-1002" }, "ai.copilot-user");
        _fake.Registry.CreateKey(RegHive.HKU, Sid);

        var run = Service();

        var finding = Assert.Single(run.Findings);
        Assert.Equal((DriftAction.Reapplied, mine), (finding.Action, finding.BatchId));
        AssertDword(1, _fake.Registry.Get(RegHive.HKU, $@"{Sid}\{CopilotPolicy}", "TurnOffWindowsCopilot"));
    }

    [Fact]
    public void A_batch_from_before_sids_is_reported_until_its_account_is_linked()
    {
        var id = Apply("ai.copilot-user");
        Unlink(id);
        Undo(Assert.Single(Batch(id).Entries));

        Assert.Empty(Service().Findings);
        var unlinked = Assert.Single(App().Findings);
        Assert.Equal((DriftAction.Reported, DriftGuard.NotLinked), (unlinked.Action, unlinked.Detail));
        Assert.Null(_fake.Registry.Get(RegHive.HKCU, CopilotPolicy, "TurnOffWindowsCopilot"));

        Assert.Equal(1, _journal.AdoptUser(Environment.UserName.ToUpperInvariant(), Sid));
        Assert.Equal(0, _journal.AdoptUser(Environment.UserName, Sid));

        var run = App();
        Assert.Equal(DriftAction.Reapplied, Assert.Single(run.Findings).Action);
        Assert.Equal([Sid], run.PolicyChanged);
        AssertDword(1, _fake.Registry.Get(RegHive.HKCU, CopilotPolicy, "TurnOffWindowsCopilot"));
    }

    [Fact]
    public void Adopting_links_only_that_users_batches()
    {
        var mine = Apply("telemetry.diagnostic-data");
        var theirs = Apply("ai.copilot-user");
        Unlink(mine);
        Unlink(theirs, user: "someone-else");

        Assert.Equal(1, _journal.AdoptUser(Environment.UserName, "S-1-5-21-9"));

        Assert.Equal("S-1-5-21-9", Batch(mine).UserSid);
        Assert.Null(Batch(theirs).UserSid);
    }

    [Fact]
    public void ChangeLog_a_busy_lease_skips_the_run_without_logging()
    {
        Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        using var held = Assert.IsType<LeaseResult.Acquired>(_lease.TryAcquire(new LeaseRequest("app", LeasePurpose.Apply, []))).Owner;

        var run = Service();

        Assert.Equal(DriftRunOutcome.Busy, run.Outcome);
        AssertDword(3, Machine("AllowTelemetry"));
        Assert.Equal(held.Holder, _lease.Current()!.Holder);
        Assert.Empty(_changes.Values);
    }

    [Fact]
    public void ChangeLog_an_open_game_session_defers_the_run_without_logging()
    {
        Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        TestSessions.Open(_db.Database, "s1", "service|TAILSCALE");

        Assert.Equal(DriftRunOutcome.SessionOpen, Service().Outcome);
        AssertDword(3, Machine("AllowTelemetry"));
        Assert.Empty(_changes.Values);
    }

    [Fact]
    public void ChangeLog_a_change_undone_while_the_run_looked_is_not_made_again_or_logged()
    {
        var id = Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var guard = Guard();
        // An undo that didn't wait for the lease (an older CLI) took the tweak back after DriftGuard read it.
        guard.BeforeReapply = (_, _) => _engine.Revert(Batch(id));

        var run = Service(guard: guard);

        Assert.Empty(run.Findings);
        Assert.Null(Machine("AllowTelemetry"));
        Assert.All(Batch(id).Entries, e => Assert.Equal(EntryStatus.Reverted, e.Status));
        Assert.Empty(_changes.Values);
        Assert.Null(_lease.Current());
    }

    [Fact]
    public void ChangeLog_a_game_starting_stops_the_run_after_logging_only_the_change_under_way()
    {
        var id = Apply("ai.recall");
        var policies = Batch(id).Entries.Where(e => e.Operation is RegistryOp).ToList();
        Assert.Equal(3, policies.Count);
        foreach (var entry in policies)
            Undo(entry);
        var gate = new EngineGate();
        var guard = Guard(gate);
        guard.BeforeReapply = (_, _) => gate.Preempt();

        var run = Service(guard: guard);

        Assert.Equal(DriftRunOutcome.Cancelled, run.Outcome);
        Assert.Equal(DriftAction.Reapplied, Assert.Single(run.Findings).Action);
        AssertChange(Assert.Single(_changes.Values), Assert.Single(run.Findings), ChangeOutcome.Succeeded, ChangeMessage.DriftReapplied);
        Assert.Null(_lease.Current());
        // The gate is free again for the session.
        using (gate.Enter())
        {
        }
        Assert.Equal(2, Guard().Run(DriftTrigger.Timer, DriftScope.Service(Sid)).Reapplied.Count());
        Assert.Equal(3, _changes.Values.Count);
    }

    [Fact]
    public void ChangeLog_cancellation_before_the_first_entry_keeps_state_and_logging_quiet_and_releases_ownership()
    {
        var id = Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var before = _fake.Dump();
        var entries = Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())).ToArray();
        var gate = new EngineGate();
        using var cancellation = new CancellationTokenSource();
        cancellation.Cancel();

        var run = Guard(gate).Run(DriftTrigger.Manual, DriftScope.App(Sid), cancellation.Token);

        Assert.Equal(DriftRunOutcome.Cancelled, run.Outcome);
        Assert.Empty(run.Findings);
        Assert.Empty(run.PolicyChanged);
        Assert.Empty(_changes.Values);
        Assert.Empty(_drift.Recent());
        Assert.Equal(before, _fake.Dump());
        Assert.Equal(entries, Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())));
        Assert.Null(_lease.Current());
        using (gate.Enter())
        {
        }
    }

    [Fact]
    public void ChangeLog_a_failed_reapply_keeps_private_display_details_but_logs_only_the_failure_category_and_original_hresult()
    {
        var id = Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var before = _fake.Dump();
        var entries = Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())).ToArray();
        var failure = new PrivateFailureException();
        var handler = new RegistryHandlerProbe(HandlerSet.CreateDefault(_fake.Context, _clock).For(Batch(id).Entries[0].Operation))
        {
            ApplyFailure = failure,
            Found = PrivateFound,
        };
        var gate = new EngineGate();

        var run = Service(guard: Guard(gate, _ => new HandlerSet([handler])));

        Assert.Equal(DriftRunOutcome.Done, run.Outcome);
        var finding = Assert.Single(run.Findings);
        Assert.Equal((DriftAction.Failed, PrivateFound, failure.Message), (finding.Action, finding.Found, finding.Detail));
        Assert.Equal(failure.Message, Assert.Single(_drift.Recent()).Detail);
        var change = Assert.Single(_changes.Values);
        AssertChange(change, finding, ChangeOutcome.Failed, ChangeMessage.DriftFailed, failure.HResult);
        var diagnostic = JsonSerializer.Serialize(change);
        Assert.DoesNotContain("DO_NOT_LOG", diagnostic, StringComparison.Ordinal);
        Assert.DoesNotContain("private@example.invalid", diagnostic, StringComparison.Ordinal);
        Assert.DoesNotContain("DEADBEEF", diagnostic, StringComparison.Ordinal);
        Assert.Equal(before, _fake.Dump());
        Assert.Equal(entries, Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())));
        Assert.Single(_journal.List());
        Assert.Null(_lease.Current());
        using (gate.Enter())
        {
        }
        // A failed reapply must not mark the entry undone or replace its original undo snapshot.
        Assert.Empty(_engine.Revert(Batch(id)).Errors);
        Assert.Null(Machine("AllowTelemetry"));
    }

    [Fact]
    public void ChangeLog_a_reapply_declined_by_a_nonreplayable_handler_logs_the_actual_reported_finding_not_success()
    {
        var id = Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var before = _fake.Dump();
        var handler = new NonReplayableRegistryHandler(HandlerSet.CreateDefault(_fake.Context, _clock).For(Batch(id).Entries[0].Operation));

        var run = Service(guard: Guard(handlers: _ => new HandlerSet([handler])));

        var finding = Assert.Single(run.Findings);
        Assert.Equal((DriftAction.Reported, DriftGuard.OnlyShown), (finding.Action, finding.Detail));
        AssertChange(Assert.Single(_changes.Values), finding, ChangeOutcome.Skipped, ChangeMessage.DriftSkipped);
        Assert.Equal(before, _fake.Dump());
        Assert.Equal(DriftAction.Reported, Assert.Single(_drift.Recent()).Action);
        Assert.Null(_lease.Current());
    }

    [Theory]
    [InlineData(ChangeWriteStatus.Unavailable, false)]
    [InlineData(ChangeWriteStatus.UnsafePath, false)]
    [InlineData(ChangeWriteStatus.TimedOut, false)]
    [InlineData(ChangeWriteStatus.Written, true)]
    public void ChangeLog_sink_failure_is_suppressed_for_one_check_only_without_changing_findings_state_or_ownership(
        ChangeWriteStatus writeStatus, bool throws)
    {
        var id = Apply("ai.recall");
        var entries = Batch(id).Entries.Where(entry => entry.Operation is RegistryOp).ToArray();
        Assert.Equal(3, entries.Length);
        var journalBefore = Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())).ToArray();
        foreach (var entry in entries)
            Undo(entry);
        var sink = new RecordingChangeLog { Status = writeStatus, Failure = throws ? new PrivateFailureException() : null };
        var gate = new EngineGate();
        var guard = Guard(gate, changeLog: sink);

        var first = Service(guard: guard);

        Assert.Equal(DriftRunOutcome.Done, first.Outcome);
        Assert.Equal(3, first.Findings.Count);
        Assert.All(first.Findings, finding => Assert.Equal(DriftAction.Reapplied, finding.Action));
        Assert.All(entries, entry => Assert.Equal(OpStatus.Satisfied, HandlerSet.CreateDefault(_fake.Context, _clock).For(entry.Operation).Evaluate(entry.Operation).Status));
        Assert.Equal(3, _drift.Recent().Count);
        Assert.All(_drift.Recent(), finding => Assert.Equal(DriftAction.Reapplied, finding.Action));
        Assert.Single(sink.Values);
        Assert.Equal(journalBefore, Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())));
        var after = _fake.Dump();
        Assert.Null(_lease.Current());
        using (gate.Enter())
        {
        }

        // The same guard may try the sink again on its next Check, not once per object lifetime.
        _clock.Advance(TimeSpan.FromDays(8));
        foreach (var entry in entries)
            Undo(entry);
        sink.Status = ChangeWriteStatus.Written;
        sink.Failure = null;
        var second = Service(guard: guard);

        Assert.Equal(first.Outcome, second.Outcome);
        Assert.Equal(first.Findings, second.Findings);
        Assert.Equal(first.PolicyChanged, second.PolicyChanged);
        Assert.Equal(first.RestartExplorer, second.RestartExplorer);
        Assert.Equal(after, _fake.Dump());
        Assert.Equal(4, sink.Values.Count);
        for (var index = 0; index < second.Findings.Count; index++)
            AssertChange(sink.Values[index + 1], second.Findings[index], ChangeOutcome.Succeeded, ChangeMessage.DriftReapplied);
        Assert.Equal(journalBefore, Batch(id).Entries.Select(entry => (entry.Status, entry.Snapshot?.ToJsonString())));
        Assert.Single(_journal.List());
        Assert.Null(_lease.Current());
        using (gate.Enter())
        {
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_a_completed_reapply_is_logged_before_finding_persistence_failure_without_masking_the_original_exception(bool sinkThrows)
    {
        var id = Apply("telemetry.diagnostic-data");
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));
        var failure = new PrivateFailureException();
        var gate = new EngineGate();
        RegValue? valueAtLog = null;
        int? persistedAtLog = null;
        var sink = new RecordingChangeLog
        {
            Failure = sinkThrows ? new IOException("sink unavailable") : null,
            Observe = _ =>
            {
                valueAtLog = Machine("AllowTelemetry");
                persistedAtLog = _drift.Recent().Count;
            },
        };
        var guard = Guard(gate, changeLog: sink, store: new FailingRecordStore(_drift, failure));

        var thrown = Assert.Throws<PrivateFailureException>(() => Service(guard: guard));

        Assert.Same(failure, thrown);
        var change = Assert.Single(sink.Values);
        Assert.Equal((id, "telemetry.diagnostic-data", ChangeEventKind.Drift, ChangeRunKind.DriftRestore, ChangeOutcome.Succeeded),
            (change.BatchId, change.TweakId, change.Event, change.RunKind, change.Status));
        Assert.Equal(new ChangeDiagnostic(ChangeMessage.DriftReapplied), change.Diagnostic);
        AssertDword(0, valueAtLog);
        Assert.Equal(0, persistedAtLog);
        AssertDword(0, Machine("AllowTelemetry"));
        Assert.Empty(_drift.Recent());
        Assert.All(Batch(id).Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        Assert.Single(_journal.List());
        Assert.Null(_lease.Current());
        using (gate.Enter())
        {
        }
        Assert.Empty(_engine.Revert(Batch(id)).Errors);
        Assert.Null(Machine("AllowTelemetry"));
    }

    [Fact]
    public void Old_findings_are_pruned_at_a_run()
    {
        _drift.Record(new DriftFinding(DriftTrigger.Boot, "t", "b", 0, 0, "1", DriftAction.Reported), _clock.GetUtcNow().AddDays(-91));

        Service();

        Assert.Empty(_drift.Recent());
    }

    /// <summary>A batch holding one change as an older Zeroframe journaled it, in effect.</summary>
    private string Journaled(string tweakId, int opIndex, Operation op)
    {
        var batch = new JournalBatch
        {
            Id = TweakEngine.NewBatchId(_clock), CreatedAt = _clock.GetUtcNow(), Machine = "PC", User = Environment.UserName, UserSid = Sid,
        };
        batch.Entries.Add(new JournalEntry
        {
            Seq = 0, TweakId = tweakId, OpIndex = opIndex, Description = "older", Operation = op, At = _clock.GetUtcNow(),
            Status = EntryStatus.Applied, Snapshot = new JsonObject(),
        });
        _journal.CreateBatch(batch);
        return batch.Id;
    }

    /// <summary>As an older Zeroframe wrote the batch: no SID, only the account's name.</summary>
    private void Unlink(string id, string? user = null)
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "UPDATE batch SET user_sid = NULL, user_name = $user WHERE id = $id;";
        command.Parameters.AddWithValue("$id", id);
        command.Parameters.AddWithValue("$user", user ?? Environment.UserName);
        command.ExecuteNonQuery();
    }

    private sealed class RecordingChangeLog : IChangeLog
    {
        public List<ChangeEvent> Values { get; } = [];
        public ChangeWriteStatus Status { get; set; } = ChangeWriteStatus.Written;
        public Exception? Failure { get; set; }
        public Action<ChangeEvent>? Observe { get; init; }

        public ChangeWriteStatus TryWrite(in ChangeEvent value)
        {
            Values.Add(value);
            Observe?.Invoke(value);
            if (Failure is { } failure)
                throw failure;
            return Status;
        }
    }

    private sealed class PrivateFailureException : Exception
    {
        public PrivateFailureException() : base(PrivateDetail) => HResult = FailureCode;
    }

    private class RegistryHandlerProbe(IOperationHandler inner) : IOperationHandler
    {
        public Exception? ApplyFailure { get; init; }
        public string? Found { get; init; }
        public Type OperationType => typeof(RegistryOp);
        public string Describe(Operation op) => inner.Describe(op);
        public OpEvaluation Evaluate(Operation op)
        {
            var evaluation = inner.Evaluate(op);
            return Found is { } found && evaluation.Status == OpStatus.Pending ? evaluation with { Current = found } : evaluation;
        }
        public JsonNode? Capture(Operation op) => throw new InvalidOperationException("DriftGuard must keep the journaled snapshot.");
        public void Apply(Operation op)
        {
            if (ApplyFailure is { } failure)
                throw failure;
            inner.Apply(op);
        }
        public void Restore(Operation op, JsonNode? snapshot) => throw new InvalidOperationException("DriftGuard must not undo a change.");
    }

    private sealed class NonReplayableRegistryHandler(IOperationHandler inner) : RegistryHandlerProbe(inner), IRecordingHandler
    {
        AppliedChange IRecordingHandler.Apply(Operation op, JsonNode? captured) => throw new InvalidOperationException("DriftGuard must not invoke a nonreplayable recording handler.");
        RestoreOutcome IRecordingHandler.Restore(Operation op, JsonNode? snapshot, RestoreCheckpoint checkpoint) => throw new InvalidOperationException("DriftGuard must not undo a change.");
    }

    private sealed class FailingRecordStore(IDriftStore inner, Exception failure) : IDriftStore
    {
        public IReadOnlyList<DriftEvent> Recent(int count = 50) => inner.Recent(count);
        public IReadOnlyList<DriftHold> Holds() => inner.Holds();
        public void Record(DriftFinding finding, DateTimeOffset at) => throw failure;
        public int Prune(DateTimeOffset before) => inner.Prune(before);
        public void Hold(string tweakId, HoldReason reason, DateTimeOffset since) => inner.Hold(tweakId, reason, since);
        public void Release(string tweakId) => inner.Release(tweakId);
        public bool ReappliedSince(string batchId, int seq, DateTimeOffset since) => inner.ReappliedSince(batchId, seq, since);
    }

    /// <summary>A driver install that has drifted and fails the test if anything but Evaluate is called.</summary>
    private sealed class RefusingInstallHandler : IOperationHandler, IRecordingHandler
    {
        public int Evaluated { get; private set; }

        public Type OperationType => typeof(DriverUpdateOp);

        public string Describe(Operation op) => "install";

        public OpEvaluation Evaluate(Operation op)
        {
            Evaluated++;
            return OpEvaluation.Of(false, "old driver", "new driver");
        }

        public JsonNode? Capture(Operation op) => throw new InvalidOperationException("DriftGuard captured an install.");

        public void Apply(Operation op) => throw new InvalidOperationException("DriftGuard made an install.");

        AppliedChange IRecordingHandler.Apply(Operation op, JsonNode? captured) => throw new InvalidOperationException("DriftGuard made an install.");

        public void Restore(Operation op, JsonNode? snapshot) => throw new InvalidOperationException("DriftGuard undid an install.");

        RestoreOutcome IRecordingHandler.Restore(Operation op, JsonNode? snapshot, RestoreCheckpoint checkpoint) => throw new InvalidOperationException("DriftGuard undid an install.");
    }
}

public sealed class DriftScheduleTests : IDisposable
{
    private static readonly DateTimeOffset Started = new(2026, 10, 30, 8, 1, 0, TimeSpan.Zero);
    private readonly TempDatabase _db = new();
    private readonly SettingsStore _settings;
    private readonly FakeBootInfo _boot = new();

    public DriftScheduleTests() => _settings = new SettingsStore(_db.Database);

    public void Dispose() => _db.Dispose();

    [Fact]
    public void The_first_run_is_two_minutes_after_the_start_then_every_six_hours()
    {
        var schedule = new DriftSchedule(_settings, _boot, Started);

        Assert.Null(schedule.Due(Started.AddMinutes(1), sessionOpen: false, null));
        Assert.Equal(DriftTrigger.Boot, schedule.Due(Started.AddMinutes(2), sessionOpen: false, null));
        schedule.Ran(Started.AddMinutes(2), DriftRunOutcome.Done);

        Assert.Equal(_boot.Build, _settings.Get<OsBuild>(DriftSchedule.LastBuildKey));
        Assert.Null(schedule.Due(Started.AddHours(6), sessionOpen: false, null));
        Assert.Equal(DriftTrigger.Timer, schedule.Due(Started.AddHours(6).AddMinutes(2), sessionOpen: false, null));
    }

    [Fact]
    public void A_new_monthly_revision_tags_the_first_run_until_one_finishes()
    {
        _settings.Set(DriftSchedule.LastBuildKey, _boot.Build with { Ubr = _boot.Build.Ubr - 1 });
        var schedule = new DriftSchedule(_settings, _boot, Started);
        var at = Started.AddMinutes(2);

        Assert.Equal(DriftTrigger.WindowsUpdate, schedule.Due(at, sessionOpen: false, null));
        schedule.Ran(at, DriftRunOutcome.Busy);
        Assert.Null(schedule.Due(at.AddMinutes(4), sessionOpen: false, null));
        Assert.Equal(DriftTrigger.WindowsUpdate, schedule.Due(at.AddMinutes(5), sessionOpen: false, null));
        schedule.Ran(at.AddMinutes(5), DriftRunOutcome.Done);

        Assert.Equal(DriftTrigger.Boot, new DriftSchedule(_settings, _boot, Started).Due(at, sessionOpen: false, null));
    }

    [Fact]
    public void Never_during_a_session_or_within_five_minutes_of_its_end()
    {
        var schedule = new DriftSchedule(_settings, _boot, Started);
        var at = Started.AddHours(1);

        Assert.Null(schedule.Due(at, sessionOpen: true, null));
        Assert.Null(schedule.Due(at, sessionOpen: false, at.AddMinutes(-4)));
        Assert.Equal(DriftTrigger.Boot, schedule.Due(at, sessionOpen: false, at.AddMinutes(-5)));
    }
}
