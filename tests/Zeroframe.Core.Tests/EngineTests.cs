using System.ComponentModel;
using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class EngineTests : IDisposable
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    /// <summary>The fake's facts: a desktop, on which every selected catalog tweak the tests use applies.</summary>
    private static readonly IReadOnlySet<string> DesktopFacts = new FakePlatform().Facts;

    private readonly TempDatabase _db = new();
    private readonly SqliteJournalStore _journal;

    public EngineTests() => _journal = new SqliteJournalStore(_db.Database);

    public void Dispose() => _db.Dispose();

    [Theory]
    [InlineData(1u, FeatureState.Enabled)]
    [InlineData(2u, FeatureState.Disabled)]
    [InlineData(3u, FeatureState.Absent)]
    [InlineData(4u, FeatureState.Unknown)]
    [InlineData(0u, FeatureState.Unknown)]
    [InlineData(null, FeatureState.Unknown)]
    public void Optional_feature_provider_distinguishes_absent_from_unknown(uint? installState, FeatureState expected) =>
        Assert.Equal(expected, WindowsOptionalFeatures.ReadInstallState(installState));

    [Theory]
    [InlineData(FeatureState.Absent, TweakState.NotApplicable)]
    [InlineData(FeatureState.Unknown, TweakState.Unknown)]
    public void Optional_feature_reports_an_unreadable_state_separately_from_absence(FeatureState state, TweakState expected)
    {
        var fake = new FakePlatform();
        fake.Features.State["Recall"] = state;
        var engine = new TweakEngine(fake.Context, _journal);
        var tweak = OneOff("t.feature", new OptionalFeatureOp { Name = "Recall", Enabled = false });

        Assert.Equal(expected, engine.Evaluate(tweak).State);
        Assert.Null(engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId);
        Assert.Equal(state, fake.Features.State["Recall"]);
    }

    [Theory]
    [InlineData(FeatureState.Unknown, "Windows did not report whether")]
    [InlineData(FeatureState.Absent, "Feature not present")]
    public void Optional_feature_whose_state_changes_during_capture_is_not_written(FeatureState state, string reason)
    {
        var fake = new FakePlatform();
        var features = new CaptureFeatureState(state);
        var engine = new TweakEngine(fake.Context with { Features = features }, _journal);
        var tweak = OneOff("t.feature", new OptionalFeatureOp { Name = "Recall", Enabled = false });

        var result = engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false });

        Assert.Equal(3, features.Reads); // Preview, final recheck, and snapshot capture.
        Assert.Equal(0, features.Writes);
        Assert.StartsWith(reason, Assert.Single(result.Tweaks).Skipped);
        Assert.NotNull(result.BatchId);
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
    }

    [Fact]
    public void Known_optional_feature_state_is_restored_by_undo()
    {
        var fake = new FakePlatform();
        fake.Features.State["Recall"] = FeatureState.Enabled;
        var engine = new TweakEngine(fake.Context, _journal);
        var tweak = OneOff("t.feature", new OptionalFeatureOp { Name = "Recall", Enabled = false });

        var result = engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false });

        Assert.Equal(FeatureState.Disabled, fake.Features.State["Recall"]);
        var undone = engine.Revert(_journal.Load(result.BatchId!)!);
        Assert.Empty(undone.Errors);
        Assert.Equal(1, undone.Restored);
        Assert.Equal(FeatureState.Enabled, fake.Features.State["Recall"]);
    }

    private sealed class CaptureFeatureState(FeatureState state) : IOptionalFeatures
    {
        public int Reads { get; private set; }
        public int Writes { get; private set; }

        public FeatureState Get(string name) => ++Reads <= 2 ? FeatureState.Enabled : state;
        public void Set(string name, bool enabled) => Writes++;
    }

    [Fact]
    public void Fresh_install_has_every_telemetry_tweak_pending()
    {
        var engine = new TweakEngine(FakePlatform.FreshInstall(Catalog).Context, _journal);

        var states = Catalog.Tweaks.Where(t => t.Category == "telemetry").Select(engine.Evaluate).ToList();

        Assert.All(states, r => Assert.True(r.State is TweakState.NotApplied or TweakState.Partial, $"{r.Tweak.Id} is {r.State}"));
    }

    [Fact]
    public void Batch_ids_sort_by_time_and_have_eight_random_digits()
    {
        var clock = new FakeClock();
        var first = TweakEngine.NewBatchId(clock);
        clock.Advance(TimeSpan.FromSeconds(1));
        var next = TweakEngine.NewBatchId(clock);

        // Eight hex digits: four made two batches of the same second clash 1 time in 65 536.
        Assert.Matches("^20261030-180000-[0-9a-f]{8}$", first);
        Assert.Matches("^20261030-180001-[0-9a-f]{8}$", next);
        Assert.True(string.CompareOrdinal(first, next) < 0);
        // An id an older version made still names a run.
        var engine = new TweakEngine(FakePlatform.FreshInstall(Catalog).Context, _journal);
        var older = engine.Apply([Catalog.Find("telemetry.diagnostic-data")!], new ApplyOptions { CreateRestorePoint = false, BatchId = "20261028-142501-3fa9" });
        Assert.Equal("20261028-142501-3fa9", older.BatchId);
        Assert.Throws<ArgumentException>(() => engine.Apply([], new ApplyOptions { CreateRestorePoint = false, BatchId = "20261028-142501-3fa9c" }));
    }

    [Fact]
    public void Another_account_is_one_whose_SID_isnt_the_sessions_users()
    {
        Assert.Null(OtherAccount.Find("S-1-5-21-1-2-3-1001", @"PC\you", "s-1-5-21-1-2-3-1001", @"PC\you"));
        Assert.Null(OtherAccount.Find("S-1-5-21-1-2-3-1001", @"PC\you", null, null));

        var other = OtherAccount.Find("S-1-5-21-1-2-3-500", @"PC\admin", "S-1-5-21-1-2-3-1001", @"PC\you");

        Assert.Equal(new OtherAccount(@"PC\admin", @"PC\you"), other);
        Assert.Equal(@"Zeroframe runs as PC\admin, not PC\you: your own settings would change in the wrong account.", other!.Message);
        Assert.Equal("S-1-5-21-1-2-3-1001", OtherAccount.Find("S-1-5-21-1-2-3-500", @"PC\admin", "S-1-5-21-1-2-3-1001", null)!.SignedIn);
    }

    [Fact]
    public void An_account_lookup_that_fails_counts_as_no_one_signed_in()
    {
        // Translating the session's user to a SID fails with a broken trust to the domain (ERROR_TRUSTED_RELATIONSHIP_FAILURE),
        // or another Win32 error: the app and the CLI start as before Zeroframe compared the accounts.
        Assert.Null(WindowsAccounts.Find("S-1-5-21-1-2-3-500", @"PC\admin", () => throw new Win32Exception(1789), sid => sid));
        Assert.Null(WindowsAccounts.Find("S-1-5-21-1-2-3-500", @"PC\admin", () => throw new SystemException("A Win32 error code was returned."), sid => sid));
        Assert.Equal(new OtherAccount(@"PC\admin", @"PC\you"),
            WindowsAccounts.Find("S-1-5-21-1-2-3-500", @"PC\admin", () => "S-1-5-21-1-2-3-1001", _ => @"PC\you"));
    }

    /// <summary>The signed-in user's SID in the tests where Zeroframe runs as another account (this test process's).</summary>
    private const string SignedInSid = "S-1-5-21-1-2-3-1001";

    [Fact]
    public void Running_as_another_account_leaves_the_users_own_settings_out_and_makes_the_machines()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var other = new OtherAccount(@"PC\admin", @"PC\you");
        var engine = new TweakEngine(fake.Context, _journal) { OtherAccount = other };
        var user = Catalog.Find("ai.copilot-button")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;

        var result = engine.Apply([user, machine], new ApplyOptions { CreateRestorePoint = false });

        Assert.Equal(other.Message, Assert.Single(result.Tweaks, t => t.TweakId == user.Id).Skipped);
        Assert.Null(Assert.Single(result.Tweaks, t => t.TweakId == machine.Id).Error);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(user).State);
        Assert.Equal(TweakState.Applied, engine.Evaluate(machine).State);

        // A batch the signed-in user made: undone as another account, its per-user change stays as it is, to undo from theirs.
        var mine = new TweakEngine(fake.Context, _journal).Apply([user], new ApplyOptions { CreateRestorePoint = false, UserSid = SignedInSid }).BatchId!;
        var undo = engine.Revert(_journal.Load(mine)!);
        Assert.Equal(0, undo.Restored);
        Assert.Empty(undo.Errors);
        var left = Assert.Single(undo.OtherAccounts);
        Assert.Equal(user.Id, left.TweakId);
        // Both accounts share this test process's name.
        Assert.StartsWith($"It changed {Environment.UserName}'s own settings, and Zeroframe runs as ", left.Why);
        Assert.Equal(TweakState.Applied, engine.Evaluate(user).State);
        // Untouched in the journal: still applied, so DriftGuard keeps it in place and History doesn't count a failed undo.
        var entry = Assert.Single(_journal.Load(mine)!.Entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        Assert.Null(entry.Error);
        Assert.Equal(0, Assert.Single(_journal.List(), b => b.Id == mine).Failed);
        // The machine's change undoes as usual.
        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(machine).State);
    }

    [Fact]
    public void Running_as_another_account_undoes_that_accounts_own_changes()
    {
        // Made as the administrator before Zeroframe told the accounts apart: the change is in their own profile, which is
        // the one this process writes, so undoing it here is right.
        var fake = FakePlatform.FreshInstall(Catalog);
        var user = Catalog.Find("ai.copilot-button")!;
        var theirs = new TweakEngine(fake.Context, _journal).Apply([user], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var engine = new TweakEngine(fake.Context, _journal) { OtherAccount = new OtherAccount(@"PC\admin", @"PC\you") };

        var undo = engine.Revert(_journal.Load(theirs)!);

        Assert.Equal((1, 0, 0), (undo.Restored, undo.Errors.Count, undo.OtherAccounts.Count));
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(user).State);
    }

    [Theory]
    [InlineData(SignedInSid, null)]
    [InlineData(null, "someone-else")]
    public void Another_accounts_own_settings_are_left_for_it_to_undo(string? sid, string? unlinkedUser)
    {
        // Signed in as themselves, one account undoes a batch another made, linked to its SID or, from an older version, named.
        var fake = FakePlatform.FreshInstall(Catalog);
        var user = Catalog.Find("ai.copilot-button")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;
        var engine = new TweakEngine(fake.Context, _journal);
        var id = engine.Apply([user, machine], new ApplyOptions { CreateRestorePoint = false, UserSid = sid }).BatchId!;
        if (unlinkedUser is not null)
            Unlink(id, unlinkedUser);

        var undo = engine.Revert(_journal.Load(id)!);

        Assert.Equal(user.Id, Assert.Single(undo.OtherAccounts).TweakId);
        Assert.Contains($"It changed {unlinkedUser ?? Environment.UserName}'s own settings", undo.OtherAccounts[0].Why);
        Assert.Empty(undo.Errors);
        Assert.Equal((TweakState.Applied, TweakState.NotApplied), (engine.Evaluate(user).State, engine.Evaluate(machine).State));
        // An older batch of this account's own undoes whole.
        Unlink(id, Environment.UserName);
        Assert.Empty(engine.Revert(_journal.Load(id)!).OtherAccounts);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(user).State);
    }

    /// <summary>The batch as an older version wrote it: no SID, only the account's name.</summary>
    private void Unlink(string batchId, string user)
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "UPDATE batch SET user_sid = NULL, user_name = $user WHERE id = $id;";
        command.Parameters.AddWithValue("$user", user);
        command.Parameters.AddWithValue("$id", batchId);
        command.ExecuteNonQuery();
    }

    [Fact]
    public void Running_as_another_account_leaves_an_apps_removal_in_place()
    {
        // Windows would register the app again only for the account Zeroframe runs as, not for the signed-in user.
        var fake = FakePlatform.FreshInstall(Catalog);
        var app = Catalog.Tweaks.First(t => t.Operations.Any(o => o is AppxRemoveOp) && new TweakEngine(fake.Context, _journal).Evaluate(t).State == TweakState.NotApplied);
        var removed = new TweakEngine(fake.Context, _journal).Apply([app], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var other = new OtherAccount(@"PC\admin", @"PC\you");
        var engine = new TweakEngine(fake.Context, _journal) { OtherAccount = other };

        var undo = engine.Revert(_journal.Load(removed)!);

        Assert.All(undo.OtherAccounts, c => Assert.Equal(other.AppMessage, c.Why));
        Assert.NotEmpty(undo.OtherAccounts);
        Assert.Equal(TweakState.Applied, engine.Evaluate(app).State);
        // Undone as the signed-in user, it comes back.
        Assert.Empty(new TweakEngine(fake.Context, _journal).Revert(_journal.Load(removed)!).OtherAccounts);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(app).State);
    }

    [Fact]
    public void Running_as_another_account_says_the_copies_for_new_accounts_are_left_out_too()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var other = new OtherAccount(@"PC\admin", @"PC\you");
        var engine = new TweakEngine(fake.Context, _journal) { OtherAccount = other };
        var user = Catalog.Find("ai.copilot-button")!;
        Assert.Contains(engine.Evaluate(user, newUsers: true).Ops, o => o.ForNewAccounts);
        var before = fake.Dump();

        var result = engine.Apply([user], new ApplyOptions { CreateRestorePoint = false, NewUsers = true });

        Assert.Equal(other.WithNewAccounts, Assert.Single(result.Tweaks).Skipped);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Running_as_another_account_says_nothing_of_a_user_tweak_that_doesnt_apply_here()
    {
        // A user tweak for VALORANT on a PC without it: it doesn't apply, whoever runs Zeroframe.
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Facts.Remove(ValorantModule.Instance.Detection.Fact);
        var user = Catalog.Find("ai.copilot-button")! with { AppliesWhen = [ValorantModule.Instance.Detection.Fact] };
        var engine = new TweakEngine(fake.Context, _journal) { OtherAccount = new OtherAccount(@"PC\admin", @"PC\you") };
        Assert.Equal(TweakState.NotApplicable, engine.Evaluate(user).State);

        var result = engine.Apply([user], new ApplyOptions { CreateRestorePoint = false });

        Assert.Empty(result.Tweaks);
    }

    [Fact]
    public void This_PC_after_setup_has_every_telemetry_tweak_applied()
    {
        // Read from this PC on Oct 29, 2026 with reg query, Get-ScheduledTask and Win32_Service, after Zeroframe's setup ran.
        var fake = new FakePlatform();
        foreach (var (hive, path, name, value) in new (RegHive, string, string, uint)[]
                 {
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "AllowTelemetry", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "DoNotShowFeedbackNotifications", 1),
                     (RegHive.HKLM, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection", "AllowTelemetry", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\AdvertisingInfo", "DisabledByGroupPolicy", 1),
                     (RegHive.HKCU, @"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy", "HasAccepted", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Input\TIPC", "Enabled", 0),
                     (RegHive.HKCU, @"Software\Microsoft\InputPersonalization", "RestrictImplicitInkCollection", 1),
                     (RegHive.HKCU, @"Software\Microsoft\InputPersonalization", "RestrictImplicitTextCollection", 1),
                     (RegHive.HKCU, @"Software\Microsoft\InputPersonalization\TrainedDataStore", "HarvestContacts", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Personalization\Settings", "AcceptedPrivacyPolicy", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Siuf\Rules", "NumberOfSIUFInPeriod", 0),
                     (RegHive.HKCU, @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "Start_TrackProgs", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\System", "PublishUserActivities", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\System", "UploadUserActivities", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\System", "EnableActivityFeed", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Edge", "PersonalizationReportingEnabled", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Edge", "DiagnosticData", 0),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\OOBE", "DisablePrivacyExperience", 1),
                     (RegHive.HKCU, @"Control Panel\International\User Profile", "HttpAcceptLanguageOptOut", 1),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\Device Metadata", "PreventDeviceMetadataFromNetwork", 1),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\LocationAndSensors", "DisableLocation", 1),
                     (RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\FindMyDevice", "AllowFindMyDevice", 0),
                 })
            fake.Registry.Set(hive, path, name, RegValue.Dword(value));
        // Siuf\Rules has no PeriodInNanoSeconds, and NoGenTicket's key doesn't exist.
        foreach (var service in new[] { "DiagTrack", "dmwappushservice", "lfsvc" })
            fake.Services.State[service] = new ServiceState(ServiceStart.Disabled, Running: false);
        fake.Services.State["WerSvc"] = new ServiceState(ServiceStart.Manual, Running: false);
        foreach (var task in new[]
                 {
                     @"Application Experience\Microsoft Compatibility Appraiser Exp", @"Application Experience\StartupAppTask",
                     @"Application Experience\MareBackup", @"Customer Experience Improvement Program\Consolidator",
                     @"Customer Experience Improvement Program\UsbCeip", @"DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector",
                     @"Autochk\Proxy", @"Maps\MapsToastTask", @"Maps\MapsUpdateTask",
                 })
            fake.Tasks.Enabled[@"\Microsoft\Windows\" + task] = false;
        // Microsoft Compatibility Appraiser, ProgramDataUpdater and KernelCeipTask aren't on this build.
        fake.Tasks.Enabled[@"\Microsoft\Windows\Application Experience\PcaPatchDbTask"] = true;
        var engine = new TweakEngine(fake.Context, _journal);

        var states = Catalog.Tweaks.Where(t => t.Category == "telemetry").ToDictionary(t => t.Id, t => engine.Evaluate(t).State);

        // PcaPatchDbTask joined telemetry.tasks after this PC's setup, and setup leaves Moderate NoGenTicket and the
        // DiagTrack firewall rule (which this PC doesn't have) out unless asked.
        Assert.Equal(TweakState.Partial, states["telemetry.tasks"]);
        Assert.Equal(TweakState.NotApplied, states["telemetry.activation-ticket"]);
        Assert.Equal(TweakState.NotApplied, states["telemetry.diagtrack-firewall"]);
        Assert.All(states.Where(s => s.Key is not ("telemetry.tasks" or "telemetry.activation-ticket" or "telemetry.diagtrack-firewall")),
            s => Assert.True(s.Value == TweakState.Applied, $"{s.Key} is {s.Value}"));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Applying_the_whole_catalog_and_reverting_restores_every_value(bool newUsers)
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var before = fake.Dump();
        var options = new ApplyOptions { NewUsers = newUsers, AllowInstalls = true };

        var applied = engine.Apply(Catalog.Tweaks, options);

        Assert.NotNull(applied.BatchId);
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.All(applied.Tweaks, t => Assert.Null(t.Skipped));
        Assert.Single(fake.RestorePoints.Created);
        // The catalog's drivers undo takes back were installed, and the PSP fix, which stays, had no device.
        Assert.Equal(Catalog.Tweaks.SelectMany(t => t.Operations.OfType<DriverUpdateOp>()).Count(d => DriverUpdates.Find(d.Driver)?.Undo == DriverUndo.RollBack),
            fake.WindowsUpdate.Installs);
        Assert.All(Catalog.Tweaks.Select(t => engine.Evaluate(t, newUsers)),
            r => Assert.True(r.State is TweakState.Applied or TweakState.NotApplicable, $"{r.Tweak.Id} is {r.State} after apply"));
        Assert.Null(engine.Apply(Catalog.Tweaks, options).BatchId);
        // The registry values it replaced, in the batch's backup until it is undone.
        Assert.NotNull(engine.BackupFolder(applied.BatchId));

        // Undo from what the database holds, as a later process would.
        var batch = _journal.Load(applied.BatchId);
        Assert.NotNull(batch);
        var reverted = engine.Revert(batch);

        Assert.True(reverted.Errors.Count == 0, string.Join(Environment.NewLine, reverted.Errors));
        Assert.Equal(before, fake.Dump());
        Assert.Equal(0, _journal.List().Single().Active);
        Assert.Equal(0, fake.Registry.DefaultUserHolds);
        Assert.Empty(fake.Backups.Folders);
    }

    [Fact]
    public void New_accounts_get_a_user_tweaks_registry_changes_only_when_asked_and_they_stay_the_tweaks()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var user = Catalog.Find("telemetry.app-launch-tracking")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;
        const string advanced = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

        engine.Apply([user, machine], new ApplyOptions());
        Assert.Null(fake.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs"));
        Assert.Equal(TweakState.Partial, engine.Evaluate(user, newUsers: true).State);
        var second = engine.Apply([user, machine], new ApplyOptions { NewUsers = true });

        // Only what the signed-in account has already, made for new accounts; machine tweaks have nothing to copy.
        var entry = Assert.Single(_journal.Load(second.BatchId!)!.Entries);
        Assert.Equal(user.Id, entry.TweakId);
        Assert.Equal(1, entry.OpIndex);
        Assert.True(fake.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs")?.SameAs(RegValue.Dword(0)));
        Assert.Equal(0, fake.Registry.DefaultUserHolds);
        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([user, machine], [], [], [], []), DesktopFacts));
    }

    [Fact]
    public void New_accounts_get_per_user_classes_and_values_Windows_sets_at_first_sign_in_from_a_RunOnce_command()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        // The user's own visual effects in the Default user's profile: bit 0 and the second four bytes stay as they are.
        fake.Registry.Set(RegHive.DefaultUser, @"Control Panel\Desktop", "UserPreferencesMask", RegValue.Binary(Convert.FromHexString("9F1E078012010000")));
        var engine = new TweakEngine(fake.Context, _journal);
        string[] Replay(string id) => [.. NewUsers.Replay(Catalog.Find(id)!, fake.Registry).Select(engine.Describe)];
        const string runOnce = @"Default user\Software\Microsoft\Windows\CurrentVersion\RunOnce\";

        // Per-user classes live in UsrClass.dat, which the Default user's profile doesn't have: only the command.
        Assert.Equal(
            [runOnce + @"Zeroframe.shell.classic-context-menu = ""reg add HKCU\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32 /ve /t REG_SZ /f"""],
            Replay("shell.classic-context-menu"));
        // Windows sets these at the first sign-in, so the copy is set again, as Win11Debloat's Sysprep files do.
        Assert.Equal(
            [
                @"Default user\Software\Microsoft\Windows\CurrentVersion\Search\SearchboxTaskbarMode = 1 (0x1)",
                runOnce + @"Zeroframe.shell.search-icon = ""reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Search /v SearchboxTaskbarMode /t REG_DWORD /d 1 /f""",
            ],
            Replay("shell.search-icon"));
        // The whole mask, as the Default user's profile has it with only the animation bits cleared.
        Assert.Equal(
            [
                @"Default user\Control Panel\Desktop\UserPreferencesMask: clear 0xC0E",
                @"Default user\Control Panel\Desktop\WindowMetrics\MinAnimate = ""0""",
                @"Default user\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarAnimations = 0 (0x0)",
                @"Default user\Control Panel\Desktop\MenuShowDelay = ""200""",
                runOnce + @"Zeroframe.shell.animations-off = ""reg add ""HKCU\Control Panel\Desktop"" /v UserPreferencesMask /t REG_BINARY /d 9112078012010000 /f""",
            ],
            Replay("shell.animations-off"));
        // A value that sticks is only copied.
        Assert.Equal([@"Default user\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\HideFileExt = 0 (0x0)"], Replay("shell.file-extensions"));

        // The commands are the tweaks' own changes, and undo removes them with the rest.
        var before = fake.Dump();
        Tweak[] tweaks = [Catalog.Find("shell.classic-context-menu")!, Catalog.Find("shell.animations-off")!];
        var applied = engine.Apply(tweaks, new ApplyOptions { NewUsers = true });
        Assert.NotNull(fake.Registry.Get(RegHive.DefaultUser, NewUsers.RunOnceKey, "Zeroframe.shell.animations-off"));
        Assert.Null(fake.Registry.Get(RegHive.DefaultUser, @"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32", ""));
        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection(tweaks, [], [], [], []), DesktopFacts));
        Assert.Empty(engine.Revert(_journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_Default_user_profile_that_cant_be_read_never_holds_back_the_signed_in_accounts_changes()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var user = Catalog.Find("telemetry.app-launch-tracking")!;
        const string advanced = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
        fake.Registry.DefaultUserLocked = true;
        var steps = new Steps();

        var report = engine.Evaluate(user, newUsers: true);
        var result = engine.Apply([user], new ApplyOptions { NewUsers = true, Progress = steps });

        // The copy isn't listed, so the state is the tweak's own, and it's made with a warning instead of skipped.
        Assert.Equal((TweakState.NotApplied, "Needs admin to read"), (report.State, report.NewAccountsProblem));
        Assert.DoesNotContain(report.Ops, o => o.ForNewAccounts);
        var applied = Assert.Single(result.Tweaks);
        Assert.Equal((1, (string?)null, "Not made for new accounts: Needs admin to read."), (applied.Changed, applied.Error, applied.Warning));
        Assert.True(fake.Registry.Get(RegHive.HKCU, advanced, "Start_TrackProgs")?.SameAs(RegValue.Dword(0)));
        Assert.Equal(applied.Warning, steps.Last(TweakStepStatus.Done).Message);
        // In place for the signed-in account now: skipped as done, still with the warning.
        engine.Apply([user], new ApplyOptions { NewUsers = true, Progress = steps });
        Assert.Equal("Already in place. Not made for new accounts: Needs admin to read.", steps.Last(TweakStepStatus.Skipped).Message);
    }

    [Fact]
    public void A_copy_for_new_accounts_that_fails_is_undone_alone_and_the_run_warns()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var user = Catalog.Find("telemetry.app-launch-tracking")!;
        const string advanced = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
        // Readable when the run checks it, then it can't be written.
        fake.Registry.FailDefaultUserWrites = "Another program has the Default user's profile open.";

        var result = engine.Apply([user], new ApplyOptions { NewUsers = true });

        var applied = Assert.Single(result.Tweaks);
        Assert.Equal((1, (string?)null, "Not made for new accounts: Another program has the Default user's profile open."),
            (applied.Changed, applied.Error, applied.Warning));
        Assert.Equal([EntryStatus.Applied, EntryStatus.RolledBack], _journal.Load(result.BatchId!)!.Entries.Select(e => e.Status));
        Assert.True(fake.Registry.Get(RegHive.HKCU, advanced, "Start_TrackProgs")?.SameAs(RegValue.Dword(0)));
        Assert.Null(fake.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs"));
    }

    [Fact]
    public void Copies_for_new_accounts_alone_need_no_restart_and_leave_Explorers_to_the_run()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var animations = Catalog.Find("shell.animations-off")!;
        var extensions = Catalog.Find("shell.file-extensions")!;
        var steps = new Steps();
        var own = engine.Apply([animations], new ApplyOptions { Progress = steps });
        Assert.True(own.RebootNeeded);
        Assert.True(steps.Last(TweakStepStatus.Done, animations.Id).RebootNeeded);

        // Only the Default user's profile changes for the animations, which Windows reads when it creates an account.
        var report = engine.Evaluate(animations, newUsers: true);
        var copies = engine.Apply([animations, extensions], new ApplyOptions { NewUsers = true, Progress = steps });

        Assert.True(report.HasWork);
        Assert.False(report.NeedsRestart);
        Assert.False(copies.RebootNeeded);
        Assert.False(steps.Last(TweakStepStatus.Done, animations.Id).RebootNeeded);
        // So the file extensions the signed-in user sees now get their Explorer restart.
        Assert.True(copies.RestartExplorer);
    }

    private sealed class Steps : IProgress<ApplyStep>
    {
        private readonly List<TweakStep> _steps = [];

        public void Report(ApplyStep value)
        {
            if (value is TweakStep step)
                _steps.Add(step);
        }

        public TweakStep Last(TweakStepStatus status, string? tweakId = null) =>
            _steps.Last(s => s.Status == status && (tweakId is null || s.TweakId == tweakId));
    }

    [Fact]
    public void A_failing_tweak_is_rolled_back_and_the_rest_still_apply()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var tasks = Catalog.Find("telemetry.tasks")!;
        var failing = tasks.Operations.OfType<ScheduledTaskOp>().ElementAt(2).Path;
        fake.Tasks.FailToDisable = failing;
        var engine = new TweakEngine(fake.Context, _journal);
        var others = Catalog.Find("telemetry.diagnostic-data")!;

        var result = engine.Apply([tasks, others], new ApplyOptions());

        var taskResult = result.Tweaks.Single(t => t.TweakId == tasks.Id);
        Assert.NotNull(taskResult.Error);
        Assert.Equal(0, taskResult.Changed);
        Assert.All(tasks.Operations.OfType<ScheduledTaskOp>(), op => Assert.True(fake.Tasks.Enabled[op.Path]));
        Assert.Equal(TweakState.Applied, engine.Evaluate(others).State);
        var entries = _journal.Load(result.BatchId!)!.Entries.Where(e => e.TweakId == tasks.Id).ToList();
        Assert.Equal(3, entries.Count);
        Assert.All(entries, e => Assert.Equal(EntryStatus.RolledBack, e.Status));
        // Only the other tweak's changes count.
        var summary = _journal.List().Single();
        Assert.Equal(_journal.Load(result.BatchId!)!.Entries.Count(e => e.TweakId == others.Id), summary.Entries);
        Assert.Equal(summary.Entries, summary.Active);
    }

    [Fact]
    public void Changes_rolled_back_while_applying_arent_counted_or_undone()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var tasks = Catalog.Find("telemetry.tasks")!;
        fake.Tasks.FailToDisable = tasks.Operations.OfType<ScheduledTaskOp>().ElementAt(2).Path;
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([tasks], new ApplyOptions());

        Assert.All(_journal.Load(result.BatchId!)!.Entries, e => Assert.Equal(EntryStatus.RolledBack, e.Status));
        var summary = _journal.List().Single();
        Assert.Equal(0, summary.Entries);
        Assert.Equal(0, summary.Active);
        var undo = engine.Revert(_journal.Load(result.BatchId!)!);
        Assert.Equal(0, undo.Restored);
        Assert.Empty(undo.Errors);
    }

    [Fact]
    public void Nothing_changes_when_the_restore_point_fails()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.RestorePoints.Failure = "System Protection is off";
        var engine = new TweakEngine(fake.Context, _journal);
        var before = fake.Dump();

        var result = engine.Apply(Catalog.Tweaks, new ApplyOptions());

        Assert.True(result.Aborted);
        Assert.Equal("System Protection is off", result.RestorePointError);
        Assert.Equal(before, fake.Dump());
        Assert.Empty(_journal.List());
    }

    [Fact]
    public void Guarded_operations_are_refused_even_outside_the_catalog()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Services.State["vgc"] = new(ServiceStart.Manual, Running: true);
        var rogue = new Tweak
        {
            Id = "services.rogue", Category = "services", Title = "t", Description = "d",
            Evidence = Evidence.Harmful, Tier = Tier.Expert, Profiles = [], EvidenceNote = "e", UndoNote = "u",
            Operations = [new ServiceOp { Name = "vgc", Start = ServiceStart.Disabled, Stop = true }],
        };
        var engine = new TweakEngine(fake.Context, _journal);

        Assert.Equal(TweakState.NotApplicable, engine.Evaluate(rogue).State);
        Assert.Null(engine.Apply([rogue], new ApplyOptions()).BatchId);
        Assert.Equal(new ServiceState(ServiceStart.Manual, Running: true), fake.Services.State["vgc"]);
    }

    [Fact]
    public void Reverting_part_of_a_batch_leaves_the_rest_applied()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var keep = Catalog.Find("telemetry.diagnostic-data")!;
        var undo = Catalog.Find("gamebar.capture-off")!;
        var result = engine.Apply([keep, undo], new ApplyOptions());

        engine.Revert(_journal.Load(result.BatchId!)!, new HashSet<string> { undo.Id });

        Assert.Equal(TweakState.Applied, engine.Evaluate(keep).State);
        Assert.Equal(TweakState.NotApplied, engine.Evaluate(undo).State);
    }

    [Fact]
    public void An_apply_refused_while_the_game_runs_leaves_nothing_to_undo()
    {
        const string game = "Game-Win64-Shipping";
        var fake = new FakePlatform();
        fake.Processes.Running.Add(game);
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Game") { Apps = { game + ".exe" } });
        fake.Ini.Set(@"%LOCALAPPDATA%\Game\a\Settings.ini", "S", "Mode", "1");
        var engine = new TweakEngine(fake.Context, _journal);
        var before = fake.Dump();

        var result = engine.Apply(
        [
            OneOff("t.nvidia", new NvidiaSettingOp { App = game + ".exe", Setting = "PREFERRED_PSTATE", Value = "PREFER_MAX" }),
            OneOff("t.ini", new IniOp { Path = @"%LOCALAPPDATA%\Game\*\Settings.ini", Section = "S", Key = "Mode", Value = "0", RequiresClosed = [game] }),
        ], new ApplyOptions());

        Assert.Equal(2, result.Tweaks.Count);
        Assert.All(result.Tweaks, t => Assert.StartsWith($"Close {game}", t.Error));
        Assert.Equal(before, fake.Dump());
        Assert.Empty(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(0, _journal.List().Single().Active);
    }

    [Fact]
    public void Nvidia_session_undo_keeps_the_entry_when_the_profile_no_longer_matches()
    {
        const string app = "Game.exe";
        var fake = new FakePlatform();
        var profile = new FakeNvidia.FakeProfile("Game") { Apps = { app } };
        fake.Nvidia.Profiles.Add(profile);
        var engine = new TweakEngine(fake.Context, _journal);
        var tweak = OneOff("t.nvidia", new NvidiaSettingOp { App = app, Setting = "PREFERRED_PSTATE", Value = "PREFER_MAX" });
        var applied = engine.Apply([tweak], new ApplyOptions { Kind = BatchKind.Session, SessionId = "gaming" });
        var batch = _journal.Load(applied.BatchId!)!;
        profile.Apps.Add("Launcher.exe");

        var result = engine.Revert(batch, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Contains("shared with another program", Assert.Single(result.Errors));
        Assert.Equal(EntryStatus.RevertFailed, Assert.Single(_journal.Load(batch.Id)!.Entries).Status);
        Assert.Equal(1u, profile.User[NvidiaSettings.Find("PREFERRED_PSTATE")!.Id]);
    }

    [Fact]
    public void Changes_a_rollback_couldnt_undo_are_counted_and_stay_in_the_journal()
    {
        const string file = @"%LOCALAPPDATA%\Game\a\Settings.ini";
        var fake = new FakePlatform();
        fake.Ini.Set(file, "S", "A", "1");
        fake.Ini.Set(file, "S", "B", "1");
        var before = fake.Dump();
        // The game starts right after the first change and runs until the test closes it.
        var closed = false;
        var engine = new TweakEngine(fake.Context with { Processes = new GameStarts(() => !closed && fake.Ini.Get(file, "S", "A") == "0") }, _journal);
        static IniOp Key(string key) => new() { Path = @"%LOCALAPPDATA%\Game\*\Settings.ini", Section = "S", Key = key, Value = "0", RequiresClosed = ["Game"] };
        var tweak = OneOff("t.ini", Key("A")) with { Operations = [Key("A"), Key("B")] };

        var result = engine.Apply([tweak], new ApplyOptions());

        var failed = result.Tweaks.Single();
        Assert.StartsWith("Close Game", failed.Error);
        // A was changed and couldn't be undone; B, refused before it was journaled, isn't counted.
        Assert.Equal(1, failed.Changed);
        Assert.Equal(1, _journal.List().Single().Active);

        closed = true;
        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Changes_setup_no_longer_makes_are_listed_with_their_batches()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var clock = new Clock();
        var engine = new TweakEngine(fake.Context, _journal, time: clock);
        static RegistryOp Value(string name) => new() { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(1) };
        var selected = Catalog.Find("telemetry.diagnostic-data")!;
        var excluded = Catalog.Find("gamebar.capture-off")!;
        var failedUndo = Catalog.Find("telemetry.activity-history")!;
        var undone = Catalog.Find("telemetry.device-metadata")!;
        // An earlier version of a selected tweak that made one more change.
        var current = Catalog.Find("telemetry.privacy-prompts")!;
        var older = current with { Operations = [.. current.Operations, Value("Dropped")] };
        var fix = OneOff(Scanner.FixPrefix + "rule", Value("Fix"));
        var first = engine.Apply([selected, excluded, failedUndo, undone, older], new ApplyOptions());
        engine.Revert(_journal.Load(first.BatchId!)!, new HashSet<string> { failedUndo.Id, undone.Id });
        // Its undo failed, and a later change was interrupted before it finished: both are still in effect.
        foreach (var entry in _journal.Load(first.BatchId!)!.Entries.Where(e => e.TweakId == failedUndo.Id))
            _journal.SaveEntry(first.BatchId!, Mark(entry, EntryStatus.RevertFailed));
        clock.Now += TimeSpan.FromMinutes(1);
        var second = engine.Apply([OneOff("t.later", Value("Later")), fix], new ApplyOptions { CreateRestorePoint = false });
        _journal.SaveEntry(second.BatchId!, Mark(_journal.Load(second.BatchId!)!.Entries.Single(e => e.TweakId == "t.later"), EntryStatus.Pending));
        var resolved = SelectionResolver.Resolve(Catalog, new Selection { Profiles = ["debloat"], Exclude = [excluded.Id] });

        var applied = _journal.InEffect();
        var left = SelectionResolver.Leftovers(applied, resolved, DesktopFacts);

        Assert.Equal(["t.later", fix.Id, selected.Id, excluded.Id, failedUndo.Id, current.Id], applied.Select(a => a.TweakId));
        Assert.Equal([first.BatchId!], applied.Single(a => a.TweakId == excluded.Id).Batches);
        // Unchanged selected tweaks and the scanner fix aren't listed; a tweak gone from the catalog, an excluded one and the
        // change a selected tweak dropped are.
        Assert.Equal(["t.later", excluded.Id, current.Id], left.Select(l => l.TweakId));
        Assert.Equal([false, false, true], left.Select(l => l.Selected));
        Assert.Equal(excluded.Operations.Length, left[1].Entries.Count);
        Assert.Equal(@"SOFTWARE\Test", Assert.IsType<RegistryOp>(Assert.Single(left[2].Entries).Operation).Path);
    }

    [Fact]
    public void A_selected_tweak_that_no_longer_applies_to_this_pc_is_left_over()
    {
        // A laptop applied the power plan before it became desktop-only; setup now skips it, and the plan stays active.
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        Tweak[] plan = [Catalog.Find("power.plan")!, Catalog.Find("power.plan-always")!];
        Assert.All(engine.Apply(plan, new ApplyOptions()).Tweaks, t => Assert.Null(t.Error));
        fake.Facts.Remove(Facts.Desktop);
        var resolved = SelectionResolver.Resolve(Catalog, new Selection());
        Assert.Contains(resolved.Tweaks, t => t.Id == "power.plan-always");
        Assert.Equal(TweakState.NotApplicable, engine.Evaluate(plan[1]).State);

        var left = SelectionResolver.Leftovers(_journal.InEffect(), resolved, fake.Facts);

        Assert.Equal(["power.plan", "power.plan-always"], left.Select(l => l.TweakId));
        Assert.All(left, l => Assert.False(l.Selected));
        Assert.All(left, l => Assert.True(l.NoLongerApplies));
        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), resolved, DesktopFacts));
    }

    [Fact]
    public void A_change_the_tweak_still_makes_with_another_value_isnt_left_over_and_repeats_count_once()
    {
        var fake = new FakePlatform();
        var clock = new Clock();
        var engine = new TweakEngine(fake.Context, _journal, time: clock);
        static RegistryOp Value(string name, int value) => new() { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(value) };
        static PowerSettingOp Label(string label) => new()
        {
            Scheme = PowerSchemes.Balanced, Subgroup = Guid.Empty, Setting = Guid.Empty, Label = label, Ac = 1,
        };
        // An older version set Kept to 9, worded its power setting differently, and also set Dropped.
        var older = OneOff("t.tuned", Value("Kept", 9)) with { Operations = [Value("Kept", 9), Label("Old wording"), Value("Dropped", 1)] };
        var current = older with { Operations = [Value("Kept", 10), Label("New wording")] };
        fake.Power.AddScheme(PowerSchemes.Balanced);
        engine.Apply([older], new ApplyOptions());
        // Windows reset Dropped, and the old version set it again in a later batch.
        fake.Registry.Delete(RegHive.HKLM, @"SOFTWARE\Test", "Dropped");
        clock.Now += TimeSpan.FromMinutes(1);
        engine.Apply([older], new ApplyOptions { CreateRestorePoint = false });

        var left = Assert.Single(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([current], [], [], [], []), DesktopFacts));

        Assert.True(left.Selected);
        // Both batches' entries stay, for undo; the change is listed once.
        Assert.Equal(2, left.Entries.Count);
        Assert.Equal("Dropped", Assert.IsType<RegistryOp>(Assert.Single(left.Changes).Operation).Name);
    }

    [Fact]
    public void A_power_setting_side_the_tweak_no_longer_sets_is_left_over()
    {
        var fake = new FakePlatform();
        var engine = new TweakEngine(fake.Context, _journal);
        var both = new PowerSettingOp
        {
            Scheme = PowerSchemes.Balanced, Subgroup = PowerSettings.ProcessorSubgroup, Setting = PowerSettings.MinState,
            Label = "Minimum processor state (%)", Ac = 100, Dc = 100,
        };
        var older = OneOff("t.power", both);
        fake.Power.AddScheme(PowerSchemes.Balanced);
        engine.Apply([older], new ApplyOptions());

        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([older], [], [], [], []), DesktopFacts));
        // This version sets it on AC only, so nothing sets the DC value again.
        var current = older with { Operations = [both with { Dc = null }] };
        var left = Assert.Single(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([current], [], [], [], []), DesktopFacts));

        Assert.True(left.Selected);
        Assert.Equal(both, Assert.Single(left.Changes).Operation);
    }

    [Fact]
    public void A_change_a_split_moved_to_another_selected_tweak_isnt_left_over()
    {
        var engine = new TweakEngine(new FakePlatform().Context, _journal);
        static RegistryOp Value(string path, string name) => new() { Hive = RegHive.HKLM, Path = path, Name = name, Value = JsonSerializer.SerializeToElement(1) };
        // An older version made the preference and the policy in one tweak; now each has its own.
        var policy = Value(@"SOFTWARE\Policies\Test", "Policy");
        var preference = Value(@"SOFTWARE\Test", "Preference");
        var older = OneOff("t.split", policy) with { Operations = [policy, preference] };
        engine.Apply([older], new ApplyOptions());

        var kept = OneOff("t.split", policy);
        var moved = OneOff("t.split-preference", preference);

        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([kept, moved], [], [], [], []), DesktopFacts));
        // Left out, the new tweak no longer sets it, so the old tweak's change is left over again.
        var left = Assert.Single(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([kept], [], [], [], []), DesktopFacts));
        Assert.Equal("Preference", Assert.IsType<RegistryOp>(Assert.Single(left.Changes).Operation).Name);
    }

    [Fact]
    public void A_per_user_policy_an_older_version_made_with_the_machines_isnt_left_over_while_its_new_tweak_is_selected()
    {
        var engine = new TweakEngine(FakePlatform.FreshInstall(Catalog).Context, _journal);
        var machine = Catalog.Find("ai.copilot")!;
        var user = Catalog.Find("ai.copilot-user")!;
        // Selection version 2's ai.copilot made both values.
        engine.Apply([machine with { Scope = TweakScope.User, Operations = [.. user.Operations, .. machine.Operations] }], new ApplyOptions());

        Assert.Empty(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([machine, user], [], [], [], []), DesktopFacts));
        var left = Assert.Single(SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([machine], [], [], [], []), DesktopFacts));
        Assert.Equal((machine.Id, RegHive.HKCU), (left.TweakId, Assert.IsType<RegistryOp>(Assert.Single(left.Changes).Operation).Hive));
    }

    [Fact]
    public void A_game_sessions_batch_and_the_pause_tests_are_kept_out_of_history_undo_everything_and_leftovers()
    {
        var engine = new TweakEngine(new FakePlatform().Context, _journal);
        RegistryOp Value(string name) => new() { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(1) };
        var noRestorePoint = new ApplyOptions { CreateRestorePoint = false };

        var tweaks = engine.Apply([OneOff("t.tweak", Value("Tweak"))], noRestorePoint);
        var session = engine.Apply([OneOff("session.valorant.test", Value("Session"))], noRestorePoint with { Kind = BatchKind.Session, SessionId = "s1" });
        var probe = engine.Apply([OneOff("session.probe.test", Value("Probe"))], noRestorePoint with { Kind = BatchKind.Probe });

        var stored = _journal.Load(session.BatchId!)!;
        Assert.Equal((BatchKind.Session, "s1"), (stored.Kind, stored.SessionId));
        Assert.Equal(System.Security.Principal.WindowsIdentity.GetCurrent().User?.Value, stored.UserSid);
        Assert.Equal(BatchKind.Probe, _journal.Load(probe.BatchId!)!.Kind);
        Assert.Equal([tweaks.BatchId!], _journal.List().Select(b => b.Id));
        Assert.Equal(["t.tweak"], _journal.InEffect().Select(a => a.TweakId));
        Assert.Equal(["t.tweak"], SelectionResolver.Leftovers(_journal.InEffect(), new ResolvedSelection([], [], [], [], []), DesktopFacts).Select(l => l.TweakId));
        Assert.Equal([session.BatchId!], _journal.ListOf(BatchKind.Session, "s1").Select(b => b.Id));
    }

    [Fact]
    public void Only_Zeroframes_service_undoes_a_game_sessions_batch()
    {
        var fake = new FakePlatform();
        var engine = new TweakEngine(fake.Context, _journal);
        var op = new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) };
        var session = engine.Apply([OneOff("session.valorant.test", op)], new ApplyOptions { CreateRestorePoint = false, Kind = BatchKind.Session, SessionId = "s1" });
        var probe = engine.Apply([OneOff("session.probe.test", op with { Name = "P" })], new ApplyOptions { CreateRestorePoint = false, Kind = BatchKind.Probe });

        // History's undo and undo everything (which reads List(), where it isn't) are refused.
        Assert.Equal("A game session's changes are undone by Zeroframe's service when the game closes.",
            Assert.Throws<InvalidOperationException>(() => engine.Revert(_journal.Load(session.BatchId!)!)).Message);
        Assert.Throws<InvalidOperationException>(() => engine.Revert(_journal.Load(probe.BatchId!)!, new HashSet<string> { "session.probe.test" }));
        Assert.NotNull(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "V"));

        Assert.Equal(1, engine.Revert(_journal.Load(session.BatchId!)!, new RevertOptions { SessionUndo = true }).Restored);
        Assert.Equal(1, engine.Revert(_journal.Load(probe.BatchId!)!, new RevertOptions { SessionUndo = true }).Restored);
        Assert.Null(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "V"));
    }

    [Fact]
    public void A_change_an_open_game_session_holds_waits_until_the_game_closes()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;
        var always = Catalog.Find("power.plan-always")!;
        // A session that switched the active plan for the game holds it.
        TestSessions.Open(_db.Database, "s1", SessionResources.Keys(new PowerActiveOp { Scheme = PowerSchemes.Balanced }).ToArray());

        var held = engine.Apply([plan, always], new ApplyOptions());

        Assert.Null(held.Tweaks.Single(t => t.TweakId == plan.Id).Skipped);
        Assert.Equal("Close the game first: a game session is using this.", held.Tweaks.Single(t => t.TweakId == always.Id).Skipped);
        Assert.Equal(PowerSchemes.Balanced, fake.Power.Active);
        // Alone, it's a run with nothing to change, which still says why.
        var alone = engine.Apply([always], new ApplyOptions());
        Assert.Null(alone.BatchId);
        Assert.Equal("Close the game first: a game session is using this.", Assert.Single(alone.Tweaks).Skipped);
        // A session's own batch is the holder, so it isn't held.
        Assert.NotNull(engine.Apply([always], new ApplyOptions { CreateRestorePoint = false, Kind = BatchKind.Session, SessionId = "s1" }).BatchId);
    }

    [Fact]
    public void Undoing_a_change_an_open_game_session_holds_fails_until_the_game_closes()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var always = Catalog.Find("power.plan-always")!;
        var applied = engine.Apply([Catalog.Find("power.plan")!, always, Catalog.Find("telemetry.diagnostic-data")!], new ApplyOptions());
        TestSessions.Open(_db.Database, "s1", SessionResources.Keys(always.Operations[0]).ToArray());

        var refused = engine.Revert(_journal.Load(applied.BatchId!)!);

        Assert.Equal($"{engine.Describe(always.Operations[0])}: Close the game first: a game session is using this.", Assert.Single(refused.Errors));
        var entry = _journal.Load(applied.BatchId!)!.Entries.Single(e => e.TweakId == always.Id);
        Assert.Equal(EntryStatus.RevertFailed, entry.Status);
        Assert.True(entry.NeedsUndo);
        // The other changes were undone; once the game closed, the held one is too.
        Assert.Equal([always.Id], _journal.InEffect().Select(a => a.TweakId));
        TestSessions.End(_db.Database, "s1");
        Assert.Empty(engine.Revert(_journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(PowerSchemes.Balanced, fake.Power.Active);
    }

    [Fact]
    public void Only_a_game_sessions_batch_has_a_session_id()
    {
        var engine = new TweakEngine(new FakePlatform().Context, _journal);
        var tweak = OneOff("t.tweak", new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) });

        Assert.Throws<ArgumentException>(() => engine.Apply([tweak], new ApplyOptions { Kind = BatchKind.Session }));
        Assert.Throws<ArgumentException>(() => engine.Apply([tweak], new ApplyOptions { SessionId = "s1" }));
        Assert.Throws<ArgumentException>(() => engine.Apply([tweak], new ApplyOptions { Kind = BatchKind.Probe, SessionId = "s1" }));
        Assert.Empty(_journal.List());
    }

    [Fact]
    public void A_batch_this_version_cant_read_is_skipped_when_listing_whats_in_effect()
    {
        var engine = new TweakEngine(new FakePlatform().Context, _journal);
        var result = engine.Apply([OneOff("t.one", new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) })],
            new ApplyOptions());
        var unreadable = new UnreadableStore(_journal, result.BatchId!);

        var applied = unreadable.InEffect(out var skipped);

        Assert.Empty(applied);
        Assert.Equal([result.BatchId!], skipped);
    }

    /// <summary>A journal whose one batch fails to load, as one written by a newer Zeroframe would.</summary>
    private sealed class UnreadableStore(IJournalStore inner, string unreadable) : IJournalStore
    {
        public void CreateBatch(JournalBatch batch) => inner.CreateBatch(batch);

        public void SaveEntry(string batchId, JournalEntry entry) => inner.SaveEntry(batchId, entry);

        public JournalBatch? Load(string id) =>
            id == unreadable ? throw new JsonException("Read unrecognized type discriminator id 'futureKind'.") : inner.Load(id);

        public IReadOnlyList<BatchSummary> List() => inner.List();
    }

    private static JournalEntry Mark(JournalEntry entry, EntryStatus status)
    {
        entry.Status = status;
        return entry;
    }

    [Fact]
    public void A_change_that_failed_partway_and_whose_rollback_failed_is_counted()
    {
        var fake = new FakePlatform();
        fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.LineBased | PciInterruptSupport.Msi);
        var nic = fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.LineBased | PciInterruptSupport.Msi);
        // Windows refuses to change the NIC: the change fails after switching the GPU, and its rollback fails on the NIC.
        fake.PciDevices.Locked.Add(nic.InstanceId);
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([OneOff("t.msi", new MsiModeOp())], new ApplyOptions());

        var failed = result.Tweaks.Single();
        Assert.StartsWith("Windows refused", failed.Error);
        Assert.Equal(1, failed.Changed);
        Assert.Equal(EntryStatus.RevertFailed, _journal.Load(result.BatchId!)!.Entries.Single().Status);
    }

    private sealed class GameStarts(Func<bool> running) : IProcesses
    {
        public bool IsRunning(string name) => running();
    }

    private sealed class Clock : TimeProvider
    {
        public DateTimeOffset Now { get; set; } = new(2026, 10, 27, 12, 0, 0, TimeSpan.Zero);

        public override DateTimeOffset GetUtcNow() => Now;
    }

    private static Tweak OneOff(string id, Operation op, params string[] dependsOn) => new()
    {
        Id = id, Category = "test", Title = "t", Description = "d", Evidence = Evidence.Recommended, Tier = Tier.Safe,
        Profiles = [], DependsOn = dependsOn, EvidenceNote = "e", UndoNote = "u", Operations = [op],
    };

    [Fact]
    public void The_Default_user_profile_is_changed_and_undone_like_a_hive_and_needs_admin()
    {
        var fake = new FakePlatform();
        const string run = @"Software\Microsoft\Windows\CurrentVersion\Run";
        fake.Registry.Set(RegHive.DefaultUser, run, "OneDriveSetup", RegValue.String("setup"));
        var engine = new TweakEngine(fake.Context, _journal);
        var delete = OneOff("t.default-user", new RegistryOp { Hive = RegHive.DefaultUser, Path = run, Name = "OneDriveSetup", Delete = true });
        var before = fake.Dump();

        var result = engine.Apply([delete], new ApplyOptions());

        Assert.Equal(@"Delete Default user\Software\Microsoft\Windows\CurrentVersion\Run\OneDriveSetup", _journal.Load(result.BatchId!)!.Entries.Single().Description);
        Assert.Null(fake.Registry.Get(RegHive.DefaultUser, run, "OneDriveSetup"));
        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
        // Loading it needs privileges only administrators have.
        fake.Registry.DefaultUserLocked = true;
        var report = engine.Evaluate(delete);
        Assert.Equal(TweakState.Unknown, report.State);
        Assert.Equal("Needs admin to read", report.StateReason);
        // Elevated, but policy took the privilege from administrators: that is what's missing, not admin.
        fake.Registry.DefaultUserLocked = false;
        fake.Registry.DefaultUserPrivilegeRemoved = true;
        Assert.Equal("This account doesn't hold SeBackupPrivilege, which an administrator grants in Local Security Policy",
            engine.Evaluate(delete).StateReason);
    }

    [Fact]
    public void OneDrive_is_uninstalled_only_while_signed_out_and_undo_sets_it_up_at_the_next_sign_in()
    {
        var fake = new FakePlatform();
        fake.OneDrive.Install();
        const string personal = OneDriveHandler.AccountsKey + @"\Personal";
        fake.Registry.Set(RegHive.HKCU, personal, "UserEmail", RegValue.String("someone@example.com"));
        var engine = new TweakEngine(fake.Context, _journal);
        var remove = OneOff("t.onedrive", new OneDriveUninstallOp()) with { Scope = TweakScope.User };

        var refused = engine.Apply([remove], new ApplyOptions());

        Assert.Contains("signed in", refused.Tweaks.Single().Error);
        Assert.Equal(0, fake.OneDrive.Uninstalls);
        Assert.Empty(_journal.Load(refused.BatchId!)!.Entries);

        // Signed out, with a setup from an older install still waiting in Run.
        fake.Registry.Delete(RegHive.HKCU, personal, "UserEmail");
        fake.Registry.Set(RegHive.HKCU, OneDriveHandler.RunKey, OneDriveHandler.SetupValue, RegValue.String("OneDriveSetup.exe /silent"));
        var before = fake.Dump();
        var applied = engine.Apply([remove], new ApplyOptions());

        Assert.Null(applied.Tweaks.Single().Error);
        Assert.Equal(1, fake.OneDrive.Uninstalls);
        Assert.Null(fake.Registry.Get(RegHive.HKCU, OneDriveHandler.RunKey, OneDriveHandler.SetupValue));
        Assert.Equal(TweakState.Applied, engine.Evaluate(remove).State);
        // Without Windows' setup, undo can't install it again and says where to get it; once it's back, undo finishes.
        fake.OneDrive.Present = false;
        Assert.Contains("Reinstall OneDrive from Microsoft", Assert.Single(engine.Revert(_journal.Load(applied.BatchId!)!).Errors));
        fake.OneDrive.Present = true;
        Assert.Empty(engine.Revert(_journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void OneDrive_installed_for_all_users_is_left_alone()
    {
        var fake = new FakePlatform();
        // Microsoft's detection rule for a per-machine install: the 32-bit view's SOFTWARE\Microsoft\OneDrive has a Version.
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\WOW6432Node\Microsoft\OneDrive", "Version", RegValue.String("25.1.0.0"));
        var engine = new TweakEngine(fake.Context, _journal);

        var report = engine.Evaluate(OneOff("t.onedrive", new OneDriveUninstallOp()) with { Scope = TweakScope.User });

        Assert.Equal(TweakState.NotApplicable, report.State);
        Assert.StartsWith("Installed for all users", report.StateReason);
    }

    [Fact]
    public void Explorer_restarts_after_a_run_or_undo_that_changed_what_it_reads_only_at_start()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var extensions = Catalog.Find("shell.file-extensions")!;

        var atStart = engine.Apply([extensions], new ApplyOptions());
        // winutil sets End task's value without restarting Explorer.
        var live = engine.Apply([Catalog.Find("shell.end-task")!], new ApplyOptions());

        Assert.True(atStart.RestartExplorer);
        Assert.False(live.RestartExplorer);
        Assert.True(engine.Revert(_journal.Load(atStart.BatchId!)!).RestartExplorer);
        Assert.False(engine.Revert(_journal.Load(live.BatchId!)!).RestartExplorer);
        // The copy for new accounts doesn't count: they start their own Explorer.
        engine.Apply([extensions], new ApplyOptions());
        Assert.False(engine.Apply([extensions], new ApplyOptions { NewUsers = true }).RestartExplorer);
        // Nor does a run that needs a restart of Windows, which shows the changes too.
        var reboot = OneOff("t.reboot", new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) })
            with { RequiresReboot = true };
        var both = engine.Apply([Catalog.Find("shell.hidden-files")!, reboot], new ApplyOptions());
        Assert.True(both.RebootNeeded);
        Assert.False(both.RestartExplorer);
        // Only ends Explorer when the engine's caller asks.
        Assert.Equal(0, fake.Shell.Restarts);
    }

    [Fact]
    public void Explorer_is_restarted_only_when_Windows_brings_it_back_and_the_result_says_what_to_do()
    {
        var fake = new FakePlatform();
        const string winlogon = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";

        // AutoRestartShell is 1 when absent.
        Assert.Equal(new ExplorerRestartResult(true, "Explorer restarted to show the changes."), ExplorerRestart.Run(fake.Context));
        Assert.Equal(1, fake.Shell.Restarts);
        fake.Registry.Set(RegHive.HKLM, winlogon, "AutoRestartShell", RegValue.Dword(1));
        Assert.True(ExplorerRestart.Run(fake.Context).Restarted);

        // Off, ending Explorer would leave no desktop: nothing is ended, and the user signs out instead.
        fake.Registry.Set(RegHive.HKLM, winlogon, "AutoRestartShell", RegValue.Dword(0));
        Assert.Equal(new ExplorerRestartResult(false, "Sign out and back in to see the Explorer changes."), ExplorerRestart.Run(fake.Context));
        Assert.Equal(2, fake.Shell.Restarts);

        fake.Registry.Delete(RegHive.HKLM, winlogon, "AutoRestartShell");
        fake.Shell.Outcome = ShellRestart.NoExplorer;
        Assert.Equal("Sign out and back in to see the Explorer changes.", ExplorerRestart.Run(fake.Context).Message);
        fake.Shell.Outcome = ShellRestart.NotBack;
        Assert.StartsWith("Explorer didn't start again.", ExplorerRestart.Run(fake.Context).Message);
        fake.Shell.Failure = "Access is denied.";
        Assert.Equal(new ExplorerRestartResult(false, "Explorer wasn't restarted: Access is denied. Sign out and back in to see the Explorer changes."),
            ExplorerRestart.Run(fake.Context));
    }

    [Fact]
    public void Undoing_one_pointer_tweak_keeps_the_other()
    {
        var fake = new FakePlatform();
        fake.Pointer.State = new([6, 10, 1], 12);
        var engine = new TweakEngine(fake.Context, _journal);
        var acceleration = engine.Apply([OneOff("t.acceleration", new PointerOp { Acceleration = false })], new ApplyOptions());
        engine.Apply([OneOff("t.speed", new PointerOp { Speed = 10 })], new ApplyOptions());

        engine.Revert(_journal.Load(acceleration.BatchId!)!);

        Assert.Equal(new[] { 6, 10, 1 }, fake.Pointer.State.Mouse);
        Assert.Equal(10u, fake.Pointer.State.Speed);
    }

    [Fact]
    public void Undoing_flag_edits_keeps_bits_changed_since()
    {
        var fake = new FakePlatform();
        const string path = @"Control Panel\Accessibility\StickyKeys";
        fake.Registry.Set(RegHive.HKCU, path, "Flags", RegValue.String("510"));
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([OneOff("t.flags", new RegistryFlagsOp { Hive = RegHive.HKCU, Path = path, Name = "Flags", Clear = 0x4 })], new ApplyOptions());
        // Later the user turns off another bit (0x8) themselves: 506 -> 498.
        fake.Registry.Set(RegHive.HKCU, path, "Flags", RegValue.String("498"));

        engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Equal("502", fake.Registry.Get(RegHive.HKCU, path, "Flags")?.ToNative());
    }

    [Theory]
    [InlineData(null, 1u)]
    [InlineData(3u, 3u)]
    public void Memory_integrity_only_adds_the_secure_boot_requirement(uint? before, uint expected)
    {
        var fake = new FakePlatform();
        const string path = @"SYSTEM\CurrentControlSet\Control\DeviceGuard";
        fake.Registry.CreateKey(RegHive.HKLM, path);
        if (before is { } value)
            fake.Registry.Set(RegHive.HKLM, path, "RequirePlatformSecurityFeatures", RegValue.Dword(value));
        var op = Catalog.Find("security.memory-integrity")!.Operations.OfType<RegistryFlagsOp>().Single();
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([OneOff("t.vbs", op)], new ApplyOptions());
        Assert.Equal(expected, fake.Registry.Get(RegHive.HKLM, path, "RequirePlatformSecurityFeatures")?.ToNative());
        if (result.BatchId is { } id)
            engine.Revert(_journal.Load(id)!);

        Assert.Equal(before, (uint?)fake.Registry.Get(RegHive.HKLM, path, "RequirePlatformSecurityFeatures")?.ToNative());
    }

    [Fact]
    public void Undoing_a_service_stop_restarts_the_services_it_took_down()
    {
        var fake = new FakePlatform();
        fake.Services.State["WSearch"] = new ServiceState(ServiceStart.AutomaticDelayed, Running: true);
        fake.Services.State["WMPNetworkSvc"] = new ServiceState(ServiceStart.Manual, Running: true);
        fake.Services.Dependents["WSearch"] = ["WMPNetworkSvc"];
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([OneOff("t.search", new ServiceOp { Name = "WSearch", Start = ServiceStart.Disabled, Stop = true })], new ApplyOptions());
        Assert.False(fake.Services.State["WMPNetworkSvc"].Running);

        engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Equal(new ServiceState(ServiceStart.AutomaticDelayed, Running: true), fake.Services.State["WSearch"]);
        Assert.True(fake.Services.State["WMPNetworkSvc"].Running);
    }

    [Fact]
    public void A_tweak_is_skipped_when_a_dependency_failed()
    {
        var fake = new FakePlatform();
        fake.Tasks.Enabled[@"\Test\A"] = true;
        fake.Tasks.FailToDisable = @"\Test\A";
        var engine = new TweakEngine(fake.Context, _journal);
        var first = OneOff("t.first", new ScheduledTaskOp { Path = @"\Test\A" });
        var second = OneOff("t.second", new RegistryOp { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = "V", Value = JsonSerializer.SerializeToElement(1) }, "t.first");

        var result = engine.Apply([first, second], new ApplyOptions());

        Assert.Contains("t.first failed", result.Tweaks.Single(t => t.TweakId == "t.second").Error);
        Assert.Null(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "V"));
    }

    [Fact]
    public void Undoing_an_app_whose_files_are_gone_fails_with_a_store_hint()
    {
        var fake = new FakePlatform();
        fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.BingNews"));
        fake.Registry.CreateKey(RegHive.HKLM, AppxRemoveHandler.DeprovisionedRoot);
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([OneOff("t.app", new AppxRemoveOp { Name = "Microsoft.BingNews" })], new ApplyOptions());
        fake.Appx.FilesDeleted = true;

        var reverted = engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Contains("Microsoft Store", Assert.Single(reverted.Errors));
        Assert.Equal(EntryStatus.RevertFailed, _journal.Load(result.BatchId!)!.Entries.Single().Status);

        // Once the Store has put a newer version back, undoing again succeeds.
        var newer = FakeAppx.Package("Microsoft.BingNews") with { FullName = "Microsoft.BingNews_2.0.0.0_x64__8wekyb3d8bbwe" };
        fake.Appx.Installed.Add(newer);
        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(EntryStatus.Reverted, _journal.Load(result.BatchId!)!.Entries.Single().Status);
    }

    [Fact]
    public void The_power_plan_is_based_on_balanced_when_high_performance_is_missing()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Power.DeleteScheme(PowerSchemes.HighPerformance);
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;

        var result = engine.Apply([plan], new ApplyOptions());

        Assert.Null(Assert.Single(result.Tweaks).Error);
        Assert.Equal(TweakState.Applied, engine.Evaluate(plan).State);
    }

    private Guid ZeroframeScheme => Catalog.Find("power.plan")!.Operations.OfType<PowerPlanOp>().Single().Scheme;

    [Fact]
    public void Setup_on_a_fresh_install_activates_the_plan()
    {
        // The plan op makes the scheme; the always-on op, Pending until then, must still run in the same batch.
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([Catalog.Find("power.plan")!, Catalog.Find("power.plan-always")!], new ApplyOptions());

        Assert.All(result.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal(ZeroframeScheme, fake.Power.Active);
    }

    [Fact]
    public void With_no_plan_to_copy_the_power_plan_is_skipped_not_failed()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var oem = Guid.NewGuid();
        fake.Power.AddScheme(oem);
        fake.Power.Active = oem;
        fake.Power.DeleteScheme(PowerSchemes.HighPerformance);
        fake.Power.DeleteScheme(PowerSchemes.Balanced);
        var before = fake.Dump();
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([Catalog.Find("power.plan")!], new ApplyOptions());

        var tweak = Assert.Single(result.Tweaks);
        Assert.Null(tweak.Error);
        Assert.NotNull(tweak.Skipped);
        Assert.Empty(_journal.Load(result.BatchId!)?.Entries ?? []);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void The_plan_always_on_is_skipped_when_the_plan_was_deleted()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        engine.Apply([Catalog.Find("power.plan")!], new ApplyOptions());
        // Deleted in Control Panel while power.plan's change is still in effect.
        fake.Power.DeleteScheme(ZeroframeScheme);

        var result = engine.Apply([Catalog.Find("power.plan-always")!], new ApplyOptions { CreateRestorePoint = false });

        var tweak = Assert.Single(result.Tweaks);
        Assert.Null(tweak.Error);
        Assert.NotNull(tweak.Skipped);
        Assert.Equal(PowerSchemes.Balanced, fake.Power.Active);
    }

    [Fact]
    public void The_power_plan_is_for_desktops_only()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Facts.Remove(Facts.Desktop);
        fake.Facts.Add(Facts.Laptop);
        var engine = new TweakEngine(fake.Context, _journal);

        Assert.All(new[] { "power.plan", "power.plan-always" }, id => Assert.Equal(TweakState.NotApplicable, engine.Evaluate(Catalog.Find(id)!).State));
    }

    [Fact]
    public void Undoing_the_power_plan_alone_also_undoes_its_always_on_dependent()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Power.Active = PowerSchemes.HighPerformance;
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([Catalog.Find("power.plan")!, Catalog.Find("power.plan-always")!], new ApplyOptions());

        var reverted = engine.Revert(_journal.Load(result.BatchId!)!, new HashSet<string> { "power.plan" });

        Assert.Empty(reverted.Errors);
        Assert.Equal(["power.plan-always"], reverted.SucceededDependents);
        Assert.Empty(reverted.FailedDependents);

        Assert.Equal(PowerSchemes.HighPerformance, fake.Power.Active);
        Assert.False(fake.Power.SchemeExists(ZeroframeScheme));
        Assert.All(_journal.Load(result.BatchId!)!.Entries, entry => Assert.False(entry.NeedsUndo));
        Assert.Equal(0, engine.Revert(_journal.Load(result.BatchId!)!, new HashSet<string> { "power.plan-always" }).Restored);
    }

    [Fact]
    public void Undoing_the_plan_always_on_keeps_a_plan_the_user_picked_since()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([Catalog.Find("power.plan")!, Catalog.Find("power.plan-always")!], new ApplyOptions());
        // Picked in Settings after setup.
        fake.Power.Active = PowerSchemes.HighPerformance;

        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!, new HashSet<string> { "power.plan-always" }).Errors);

        Assert.Equal(PowerSchemes.HighPerformance, fake.Power.Active);
    }

    [Fact]
    public void An_older_journal_without_the_previous_plan_or_a_token_undoes_its_plan_to_balanced()
    {
        // That version's plan: a copy with its source's description, no token.
        var fake = FakePlatform.FreshInstall(Catalog);
        var op = Catalog.Find("power.plan")!.Operations.OfType<PowerPlanOp>().Single();
        fake.Power.DuplicateScheme(PowerSchemes.HighPerformance, op.Scheme, op.Name, description: null);
        fake.Power.Active = op.Scheme;
        IRecordingHandler handler = new PowerPlanHandler(fake.Context);

        var outcome = handler.Restore(op, JsonSerializer.SerializeToNode(new { Existed = false }, ZeroframeJson.Options), default);

        Assert.Null(outcome.Kept);
        Assert.Equal(PowerSchemes.Balanced, fake.Power.Active);
        Assert.False(fake.Power.SchemeExists(op.Scheme));
    }

    [Fact]
    public void An_older_journals_undo_leaves_a_plan_this_version_made()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var op = Catalog.Find("power.plan")!.Operations.OfType<PowerPlanOp>().Single();
        fake.Power.DuplicateScheme(PowerSchemes.HighPerformance, op.Scheme, op.Name, PowerSchemes.Description(PowerSchemes.NewToken()));
        IRecordingHandler handler = new PowerPlanHandler(fake.Context);

        var outcome = handler.Restore(op, JsonSerializer.SerializeToNode(new { Existed = false }, ZeroframeJson.Options), default);

        Assert.Equal(PowerPlanHandler.MadeSince, outcome.Kept);
        Assert.True(fake.Power.SchemeExists(op.Scheme));
    }

    [Fact]
    public void Undoing_an_older_run_leaves_the_plan_a_later_run_made_again()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;
        var first = engine.Apply([plan], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        // Deleted in Control Panel, then made again by setup, whose settings are journaled again in the new plan.
        fake.Power.DeleteScheme(ZeroframeScheme);
        var second = engine.Apply([plan], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        Assert.Contains(_journal.Load(second)!.Entries, e => e.Operation is PowerSettingOp);
        var made = fake.Dump();

        var undo = engine.Revert(_journal.Load(first)!);

        Assert.Empty(undo.Errors);
        Assert.EndsWith(PowerPlanHandler.MadeSince, Assert.Single(undo.Kept));
        // The plan and its settings, as the later run made them.
        Assert.Equal(made, fake.Dump());
        Assert.Empty(engine.Revert(_journal.Load(second)!).Errors);
        Assert.False(fake.Power.SchemeExists(ZeroframeScheme));
    }

    [Fact]
    public void A_plan_no_change_in_the_journal_made_is_noted_and_left_by_undo()
    {
        // Made by a run whose journal is gone, a data folder moved aside say: its token is in no change this journal holds.
        var fake = FakePlatform.FreshInstall(Catalog);
        var plan = Catalog.Find("power.plan")!;
        using var lost = new TempDatabase();
        var theirs = new TweakEngine(fake.Context, new SqliteJournalStore(lost.Database));
        theirs.Apply([plan], new ApplyOptions { CreateRestorePoint = false });
        var engine = new TweakEngine(fake.Context, _journal);
        OpEvaluation PlanOp(TweakEngine e) => e.Evaluate(plan).Ops.Single(o => o.Operation is PowerPlanOp).Evaluation;

        Assert.Equal(TweakState.Applied, engine.Evaluate(plan).State);
        Assert.Equal(TweakEngine.MadeElsewhere, PlanOp(engine).Note);
        Assert.Null(PlanOp(theirs).Note);
        // This journal's change made in that plan undoes, and the plan stays.
        var always = engine.Apply([Catalog.Find("power.plan-always")!], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        Assert.Empty(engine.Revert(_journal.Load(always)!).Errors);
        Assert.True(fake.Power.SchemeExists(ZeroframeScheme));
    }

    private static readonly Guid WirelessSubgroup = new("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1");
    private static readonly Guid WirelessPowerSaving = new("12bbebe6-58d6-4636-95bb-3217ef867c1a");

    [Fact]
    public void A_power_setting_this_pc_lacks_doesnt_stop_the_plan()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Power.Missing.Add((WirelessSubgroup, WirelessPowerSaving));
        var before = fake.Dump();
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;
        var scheme = plan.Operations.OfType<PowerPlanOp>().Single().Scheme;

        var result = engine.Apply([plan, Catalog.Find("power.plan-always")!], new ApplyOptions());

        Assert.All(result.Tweaks, t => Assert.Null(t.Error));
        Assert.True(fake.Power.SchemeExists(scheme));
        Assert.Equal(scheme, fake.Power.Active);
        var report = engine.Evaluate(plan);
        Assert.Equal(TweakState.Applied, report.State);
        Assert.Equal(OpStatus.NotApplicable,
            report.Ops.Single(o => o.Operation is PowerSettingOp { Setting: var s } && s == WirelessPowerSaving).Evaluation.Status);

        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_plan_that_exists_with_a_setting_this_pc_lacks_still_reads_as_applied()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;
        engine.Apply([plan], new ApplyOptions());

        fake.Power.Missing.Add((WirelessSubgroup, WirelessPowerSaving));

        Assert.Equal(TweakState.Applied, engine.Evaluate(plan).State);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void The_plan_gets_full_processor_performance_whatever_plan_it_copies(bool highPerformanceMissing)
    {
        // Another tool capped High performance and lowered Balanced on AC: minimum state 5 % and energy preference 50 (powercfg
        // /qh shows Balanced with 0 and 0 on AC; 5 and 50 are its DC values).
        var fake = FakePlatform.FreshInstall(Catalog);
        var sub = PowerSettings.ProcessorSubgroup;
        fake.Power.Write(PowerSchemes.HighPerformance, sub, PowerSettings.MaxState, ac: true, 80);
        fake.Power.Write(PowerSchemes.Balanced, sub, PowerSettings.MinState, ac: true, 5);
        fake.Power.Write(PowerSchemes.Balanced, sub, PowerSettings.EnergyPreference, ac: true, 50);
        if (highPerformanceMissing)
            fake.Power.DeleteScheme(PowerSchemes.HighPerformance);
        var engine = new TweakEngine(fake.Context, _journal);

        Assert.All(engine.Apply([Catalog.Find("power.plan")!], new ApplyOptions()).Tweaks, t => Assert.Null(t.Error));

        Assert.Equal(100u, fake.Power.Read(ZeroframeScheme, sub, PowerSettings.MinState, ac: true));
        Assert.Equal(100u, fake.Power.Read(ZeroframeScheme, sub, PowerSettings.MaxState, ac: true));
        Assert.Equal(0u, fake.Power.Read(ZeroframeScheme, sub, PowerSettings.EnergyPreference, ac: true));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void The_plan_takes_the_timeouts_of_the_plan_active_when_its_made(bool hibernateMissing)
    {
        // Representative Balanced values (display off, dim, sleep, hibernate; AC then DC), and High
        // performance's never-sleep ones, which the copy would otherwise bring.
        var fake = FakePlatform.FreshInstall(Catalog);
        uint[] balanced = [300, 180, 585, 285, 900, 600, 0, 0];
        uint[] highPerformance = [900, 600, 0, 0, 0, 0, 0, 0];
        var keys = PowerSettings.Timeouts.SelectMany(t => new[] { (t.Subgroup, t.Setting, Ac: true), (t.Subgroup, t.Setting, Ac: false) }).ToArray();
        foreach (var (key, i) in keys.Select((k, i) => (k, i)))
        {
            fake.Power.Write(PowerSchemes.Balanced, key.Subgroup, key.Setting, key.Ac, balanced[i]);
            fake.Power.Write(PowerSchemes.HighPerformance, key.Subgroup, key.Setting, key.Ac, highPerformance[i]);
        }
        var hibernate = PowerSettings.Timeouts[3];
        if (hibernateMissing)
            fake.Power.Missing.Add(hibernate);
        Assert.Equal(PowerSchemes.Balanced, fake.Power.Active);
        var before = fake.Dump();
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([Catalog.Find("power.plan")!, Catalog.Find("power.plan-always")!], new ApplyOptions());

        Assert.All(result.Tweaks, t => Assert.Null(t.Error));
        Assert.Equal(ZeroframeScheme, fake.Power.Active);
        foreach (var (key, i) in keys.Select((k, i) => (k, i)).Where(k => !hibernateMissing || (k.k.Subgroup, k.k.Setting) != hibernate))
        {
            Assert.Equal(balanced[i], fake.Power.Read(ZeroframeScheme, key.Subgroup, key.Setting, key.Ac));
            Assert.Equal(highPerformance[i], fake.Power.Read(PowerSchemes.HighPerformance, key.Subgroup, key.Setting, key.Ac));
        }
        // Not targets: a timeout changed in Settings since leaves the plan applied.
        fake.Power.Write(ZeroframeScheme, keys[0].Subgroup, keys[0].Setting, ac: true, 600);
        Assert.Equal(TweakState.Applied, engine.Evaluate(Catalog.Find("power.plan")!).State);

        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Setup_leaves_boost_on_in_the_always_on_plan_when_another_tool_turned_it_off_in_the_active_plan()
    {
        // Another tool turned boost off in High performance, which is active. Setup scans first, so the scan's fix targets
        // High performance and runs after power.plan copied it and power.plan-always replaced it.
        var fake = FakePlatform.FreshInstall(Catalog);
        var sub = PowerSettings.ProcessorSubgroup;
        foreach (var ac in new[] { true, false })
            fake.Power.Write(PowerSchemes.HighPerformance, sub, PowerSettings.BoostMode, ac, 0);
        fake.Power.Active = PowerSchemes.HighPerformance;
        var selection = new Selection();
        var resolved = SelectionResolver.Resolve(Catalog, selection);
        var fixes = SelectionResolver.SetupFixes(Catalog, selection, resolved, new Scanner(fake.Context, new FakeScanSources()).Run().Fixes);
        var fix = Assert.Single(fixes, f => f.Id == Scanner.FixPrefix + "boost-disabled");
        Assert.All(fix.Operations, op => Assert.Equal(PowerSchemes.HighPerformance, Assert.IsType<PowerSettingOp>(op).Scheme));
        // In setup's order: the selection's tweaks, then the scan's fixes.
        Tweak[] tweaks = [.. resolved.Tweaks.Where(t => t.Category == "power"), fix];
        Assert.Contains(tweaks, t => t.Id == "power.plan-always");
        var engine = new TweakEngine(fake.Context, _journal);

        Assert.All(engine.Apply(tweaks, new ApplyOptions()).Tweaks, t => Assert.Null(t.Error));

        Assert.Equal(ZeroframeScheme, fake.Power.Active);
        Assert.Equal(2u, fake.Power.Read(ZeroframeScheme, sub, PowerSettings.BoostMode, ac: true));
    }

    [Fact]
    public void The_power_plan_journals_only_the_settings_its_copy_lacks_and_undo_deletes_it()
    {
        // As on a real PC, High performance already holds several of the plan's values.
        var fake = FakePlatform.FreshInstall(Catalog);
        var plan = Catalog.Find("power.plan")!;
        var settings = plan.Operations.OfType<PowerSettingOp>().ToList();
        var held = settings.Take(settings.Count / 2).ToList();
        foreach (var op in held)
            fake.Power.Write(PowerSchemes.HighPerformance, op.Subgroup, op.Setting, ac: true, op.Ac!.Value);
        var before = fake.Dump();
        var engine = new TweakEngine(fake.Context, _journal);

        var result = engine.Apply([plan], new ApplyOptions());

        Assert.Null(Assert.Single(result.Tweaks).Error);
        var entries = _journal.Load(result.BatchId!)!.Entries;
        Assert.IsType<PowerPlanOp>(entries[0].Operation);
        Assert.Equal(settings.Except(held), entries.Skip(1).Select(e => Assert.IsType<PowerSettingOp>(e.Operation)));
        Assert.Equal(TweakState.Applied, engine.Evaluate(plan).State);

        Assert.Empty(engine.Revert(_journal.Load(result.BatchId!)!).Errors);
        Assert.False(fake.Power.SchemeExists(settings[0].Scheme));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Undoing_an_adapter_property_that_was_unset_restores_the_driver_default()
    {
        var fake = new FakePlatform();
        fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet", "*EEE", null, ["0", "1"], Default: "1"));
        var engine = new TweakEngine(fake.Context, _journal);
        var result = engine.Apply([OneOff("t.eee", new NetAdapterPropertyOp { Keyword = "*EEE", Value = "0" })], new ApplyOptions());
        Assert.Equal("0", fake.NetAdapters.Get("*EEE").Single().Value);

        var reverted = engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Empty(reverted.Errors);
        Assert.Equal("1", fake.NetAdapters.Get("*EEE").Single().Value);
    }

    [Fact]
    public void A_recording_handler_sees_its_capture_and_its_new_snapshot_is_journaled()
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Test", "V", RegValue.Dword(0));
        var recorder = new Recorder(fake.Context) { RestartOnApply = true, RestartOnRestore = true };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var before = fake.Dump();
        var steps = new Steps();

        var result = engine.Apply([OneOff("t.recorded", TestValue("V"))], new ApplyOptions { Progress = steps });

        // Apply got Capture's snapshot, and the journal holds the one it returned instead.
        var captured = JsonSerializer.SerializeToNode(new RegistrySnapshot(RegValue.Dword(0), null), ZeroframeJson.Options)!.ToJsonString();
        Assert.Equal(captured, Assert.Single(recorder.Applied)!.ToJsonString());
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        Assert.Equal(captured, entry.Snapshot?["captured"]?.ToJsonString());
        Assert.Equal("installed", entry.Snapshot?["made"]?.GetValue<string>());
        // The tweak doesn't say it needs a restart; its change did.
        Assert.True(Assert.Single(result.Tweaks).RebootNeeded);
        Assert.True(result.RebootNeeded);
        Assert.True(steps.Last(TweakStepStatus.Done).RebootNeeded);

        var reverted = engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Equal(entry.Snapshot!.ToJsonString(), Assert.Single(recorder.Restored)!.ToJsonString());
        Assert.Equal((1, true), (reverted.Restored, reverted.RebootNeeded));
        Assert.Empty(reverted.Errors);
        Assert.Empty(reverted.Kept);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_recorded_failure_journals_its_snapshot_before_rolling_back()
    {
        var fake = new FakePlatform();
        var recorder = new Recorder(fake.Context) { FailAfterChange = "Windows Update installed another driver.", RestartOnRestore = true };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var before = fake.Dump();

        var result = engine.Apply([OneOff("t.recorded", TestValue("V"))], new ApplyOptions());

        var failed = Assert.Single(result.Tweaks);
        Assert.Equal(("Windows Update installed another driver.", 0), (failed.Error, failed.Changed));
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.RolledBack, "Windows Update installed another driver."), (entry.Status, entry.Error));
        Assert.Equal("installed", entry.Snapshot?["made"]?.GetValue<string>());
        // The rollback undid the change from what it recorded, and finishing that takes a restart.
        Assert.Equal(entry.Snapshot!.ToJsonString(), Assert.Single(recorder.Restored)!.ToJsonString());
        Assert.Equal(before, fake.Dump());
        Assert.True(failed.RebootNeeded);
        Assert.True(result.RebootNeeded);
    }

    [Fact]
    public void A_change_undo_keeps_on_purpose_is_reported_not_counted()
    {
        var fake = new FakePlatform();
        var recorder = new Recorder(fake.Context) { Keep = op => op.Name == "Kept" ? "it fixes a security flaw" : null };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var result = engine.Apply([OneOff("t.kept", TestValue("Kept")), OneOff("t.undone", TestValue("Undone"))], new ApplyOptions());
        // An earlier undo of it failed; this one keeps it.
        var batch = _journal.Load(result.BatchId!)!;
        var keptEntry = batch.Entries.Single(e => e.TweakId == "t.kept");
        keptEntry.Error = "The device isn't connected.";
        _journal.SaveEntry(batch.Id, Mark(keptEntry, EntryStatus.RevertFailed));

        var reverted = engine.Revert(_journal.Load(result.BatchId!)!);

        Assert.Equal(1, reverted.Restored);
        Assert.Equal([@"HKLM\SOFTWARE\Test\Kept = 1 (0x1): it fixes a security flaw"], reverted.Kept);
        Assert.Empty(reverted.Errors);
        Assert.False(reverted.RebootNeeded);
        Assert.True(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "Kept")?.SameAs(RegValue.Dword(1)));
        Assert.Null(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "Undone"));
        // Nothing is left to undo, and the failure is gone with it.
        var kept = _journal.Load(result.BatchId!)!.Entries.Single(e => e.TweakId == "t.kept");
        Assert.Equal((EntryStatus.Reverted, (string?)null), (kept.Status, kept.Error));
        Assert.Equal(0, _journal.List().Single().Active);
        Assert.Equal(0, engine.Revert(_journal.Load(result.BatchId!)!).Restored);
    }

    [Fact]
    public void A_change_a_rollback_keeps_stays_in_effect_with_the_error_that_stopped_it()
    {
        const string error = "Windows Update couldn't read the install's result.";
        const string kept = @"HKLM\SOFTWARE\Test\Kept = 1 (0x1): it fixes a security flaw";
        var fake = new FakePlatform();
        var recorder = new Recorder(fake.Context) { FailAfterChange = error, Keep = _ => "it fixes a security flaw" };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var steps = new Steps();

        var result = engine.Apply([OneOff("t.kept", TestValue("Kept"))], new ApplyOptions { Progress = steps });

        // In effect, and said so: counted, but nothing is left to undo of it.
        var failed = Assert.Single(result.Tweaks);
        Assert.Equal((error, 1), (failed.Error, failed.Changed));
        Assert.Equal([kept], failed.Kept);
        var step = steps.Last(TweakStepStatus.Failed);
        Assert.Equal((0, $"{error} Kept: {kept}."), (step.Changed, step.Message));
        // Never rolled back, so History lists it, with the error.
        var entry = Assert.Single(_journal.Load(result.BatchId!)!.Entries);
        Assert.Equal((EntryStatus.Reverted, error), (entry.Status, entry.Error));
        var summary = _journal.List().Single();
        Assert.Equal((1, 0), (summary.Entries, summary.Active));
        Assert.True(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", "Kept")?.SameAs(RegValue.Dword(1)));
    }

    [Fact]
    public void A_skipped_tweak_journals_nothing_and_counts_as_failed_for_tweaks_that_need_it()
    {
        const string offline = "Can't reach Windows Update. Connect to the internet and run setup again.";
        var fake = new FakePlatform();
        var recorder = new Recorder(fake.Context) { Skip = op => op.Name is "Skipped" or "Second" ? offline : null };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var steps = new Steps();
        // Skipped once its first change is made, it stops like a failure and rolls that back.
        var partway = OneOff("t.partway", TestValue("First")) with { Operations = [TestValue("First"), TestValue("Second")] };

        var result = engine.Apply(
            [OneOff("t.skipped", TestValue("Skipped")), OneOff("t.needs", TestValue("Needs"), "t.skipped"), OneOff("t.other", TestValue("Other")), partway],
            new ApplyOptions { Progress = steps });

        var skipped = result.Tweaks.Single(t => t.TweakId == "t.skipped");
        Assert.Equal((0, (string?)null, offline), (skipped.Changed, skipped.Error, skipped.Skipped));
        Assert.Equal(offline, steps.Last(TweakStepStatus.Skipped, "t.skipped").Message);
        Assert.Equal("Skipped because t.skipped was skipped.", result.Tweaks.Single(t => t.TweakId == "t.needs").Error);
        Assert.Null(result.Tweaks.Single(t => t.TweakId == "t.other").Error);
        var stopped = result.Tweaks.Single(t => t.TweakId == "t.partway");
        Assert.Equal((offline, (string?)null, 0), (stopped.Error, stopped.Skipped, stopped.Changed));
        Assert.Equal([("t.other", EntryStatus.Applied), ("t.partway", EntryStatus.RolledBack)],
            _journal.Load(result.BatchId!)!.Entries.Select(e => (e.TweakId, e.Status)));
        Assert.Equal(["Other"], new[] { "Skipped", "Needs", "Other", "First", "Second" }.Where(n => fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", n) is not null));
    }

    [Fact]
    public void A_first_change_that_finds_once_journaled_it_cant_be_made_is_skipped_after_its_rollback()
    {
        const string notNewer = "pnputil found the driver isn't newer than the device's; nothing was installed.";
        var fake = new FakePlatform();
        var recorder = new Recorder(fake.Context) { RestartOnRestore = true, SkipOnApply = op => op.Name is "Unmade" or "Second" ? notNewer : null };
        var engine = new TweakEngine(fake.Context, _journal, new HandlerSet([recorder]));
        var steps = new Steps();
        // Its first change made, a skip of the next one stops like a failure.
        var partway = OneOff("t.partway", TestValue("First")) with { Operations = [TestValue("First"), TestValue("Second")] };

        var result = engine.Apply([OneOff("t.unmade", TestValue("Unmade")), OneOff("t.needs", TestValue("Needs"), "t.unmade"), partway],
            new ApplyOptions { Progress = steps });

        var unmade = result.Tweaks.Single(t => t.TweakId == "t.unmade");
        Assert.Equal((0, (string?)null, notNewer, true), (unmade.Changed, unmade.Error, unmade.Skipped, unmade.RebootNeeded));
        Assert.Equal(notNewer, steps.Last(TweakStepStatus.Skipped, "t.unmade").Message);
        Assert.Equal("Skipped because t.unmade was skipped.", result.Tweaks.Single(t => t.TweakId == "t.needs").Error);
        var stopped = result.Tweaks.Single(t => t.TweakId == "t.partway");
        Assert.Equal((notNewer, (string?)null, 0), (stopped.Error, stopped.Skipped, stopped.Changed));
        // Its entry stays, rolled back: nothing is left to undo.
        Assert.Equal([("t.unmade", EntryStatus.RolledBack), ("t.partway", EntryStatus.RolledBack), ("t.partway", EntryStatus.RolledBack)],
            _journal.Load(result.BatchId!)!.Entries.Select(e => (e.TweakId, e.Status)));
        Assert.Equal(3, recorder.Restored.Count);
        Assert.All(new[] { "Unmade", "Needs", "First", "Second" }, n => Assert.Null(fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", n)));
    }

    [Theory]
    [InlineData(EntryStatus.Pending)]
    [InlineData(EntryStatus.Applied)]
    [InlineData(EntryStatus.RevertFailed)]
    public void Older_undo_preserves_active_newer_values_without_changing_its_snapshot(EntryStatus newerStatus)
    {
        var fake = new FakePlatform();
        const string path = @"SOFTWARE\Test";
        fake.Registry.Set(RegHive.HKLM, path, "Shared", RegValue.Dword(1));
        var older = JournaledEarlier(fake, ("t.old", UndoTestValue("Shared", 2)), ("t.unrelated", UndoTestValue("Other", 42)));
        var newer = JournaledEarlier(fake, ("t.new", UndoTestValue("Shared", 3)));
        var newerEntry = Assert.Single(newer.Entries);
        _journal.SaveEntry(newer.Id, Mark(newerEntry, newerStatus));
        var original = older.Entries[0].Snapshot?.ToJsonString();
        var engine = new TweakEngine(fake.Context, _journal);

        var attempt = engine.Revert(older);
        Assert.Equal(1, attempt.Restored);
        Assert.Equal(["t.old"], attempt.BlockedByNewerBatches);
        Assert.Contains(newer.Id, Assert.Single(attempt.Errors));
        Assert.Equal(3u, Assert.IsType<uint>(fake.Registry.Get(RegHive.HKLM, path, "Shared")?.ToNative()));
        Assert.Null(fake.Registry.Get(RegHive.HKLM, path, "Other"));
        var saved = _journal.Load(older.Id)!.Entries[0];
        Assert.Equal(EntryStatus.Applied, saved.Status);
        Assert.Equal(original, saved.Snapshot?.ToJsonString());
        Assert.Null(saved.Error);

        Assert.Empty(engine.Revert(_journal.Load(newer.Id)!).Errors);
        Assert.Equal(2u, Assert.IsType<uint>(fake.Registry.Get(RegHive.HKLM, path, "Shared")?.ToNative()));
        Assert.Empty(engine.Revert(_journal.Load(older.Id)!).Errors);
        Assert.Equal(1u, Assert.IsType<uint>(fake.Registry.Get(RegHive.HKLM, path, "Shared")?.ToNative()));
    }

    [Fact]
    public void Older_undo_fails_closed_when_newer_active_history_cannot_be_read()
    {
        var fake = new FakePlatform();
        var older = JournaledEarlier(fake, ("t.old", UndoTestValue("Shared", 1)));
        var newer = JournaledEarlier(fake, ("t.new", UndoTestValue("Different", 2)));
        var engine = new TweakEngine(fake.Context, new UnreadableStore(_journal, newer.Id));

        var attempt = engine.Revert(older);

        Assert.Equal(0, attempt.Restored);
        Assert.Equal(["t.old"], attempt.BlockedByNewerBatches);
        Assert.Contains(newer.Id, Assert.Single(attempt.Errors));
        Assert.Equal(EntryStatus.Applied, Assert.Single(_journal.Load(older.Id)!.Entries).Status);
    }

    private static RegistryOp UndoTestValue(string name, int value) => new()
    {
        Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(value),
    };

    private const string EdgeUpdatePolicy = @"SOFTWARE\Policies\Microsoft\EdgeUpdate";

    private const string EdgeUninstall = "Uninstall{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}";

    /// <summary>
    /// One batch as an earlier build could have journaled it: each change made on the fake after its handler's Capture, and
    /// applied, by the account the tests run as.
    /// </summary>
    private JournalBatch JournaledEarlier(FakePlatform fake, params (string TweakId, Operation Op)[] changes)
    {
        var handlers = HandlerSet.CreateDefault(fake.Context);
        var batch = new JournalBatch
        {
            Id = TweakEngine.NewBatchId(TimeProvider.System), CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName,
            User = Environment.UserName,
        };
        foreach (var (tweakId, op) in changes)
        {
            var handler = handlers.For(op);
            var snapshot = handler.Capture(op);
            handler.Apply(op);
            batch.Entries.Add(new JournalEntry
            {
                Seq = batch.Entries.Count, TweakId = tweakId, OpIndex = 0, Description = handler.Describe(op), Operation = op,
                Snapshot = snapshot, At = DateTimeOffset.UtcNow, Status = EntryStatus.Applied,
            });
        }
        _journal.CreateBatch(batch);
        return _journal.Load(batch.Id)!;
    }

    [Fact]
    public void Undo_never_writes_Edge_Updates_uninstall_policy_back()
    {
        var fake = new FakePlatform();
        // An administrator's policy: 1 uninstalls Edge at Edge Update's next check, and 2 deletes its data too.
        fake.Registry.Set(RegHive.HKLM, EdgeUpdatePolicy, EdgeUninstall, RegValue.Dword(1));
        fake.Registry.Set(RegHive.HKCU, EdgeUpdatePolicy, EdgeUninstall, RegValue.Dword(2));
        var batch = JournaledEarlier(fake,
            ("t.clear", new RegistryOp { Hive = RegHive.HKLM, Path = EdgeUpdatePolicy, Name = EdgeUninstall, Delete = true }),
            ("t.block", new RegistryOp { Hive = RegHive.HKCU, Path = EdgeUpdatePolicy, Name = EdgeUninstall, Value = JsonSerializer.SerializeToElement(3) }));

        var undo = new TweakEngine(fake.Context, _journal).Revert(batch);

        Assert.Null(fake.Registry.Get(RegHive.HKLM, EdgeUpdatePolicy, EdgeUninstall));
        Assert.Equal(3u, fake.Registry.Get(RegHive.HKCU, EdgeUpdatePolicy, EdgeUninstall)?.ToNative());
        Assert.All(_journal.Load(batch.Id)!.Entries, e => Assert.Equal(EntryStatus.RevertFailed, e.Status));
        Assert.Equal(2, undo.Errors.Count(e => e.EndsWith(": Microsoft Edge stays installed: Zeroframe never sets or clears Edge Update's uninstall policy.",
            StringComparison.Ordinal)));
    }

    [Fact]
    public void Undoing_an_Edge_removal_an_earlier_build_made_registers_Edge_again()
    {
        const string kernel = @"SYSTEM\CurrentControlSet\Control\Session Manager\kernel";
        var fake = new FakePlatform();
        fake.Registry.CreateKey(RegHive.HKLM, AppxRemoveHandler.DeprovisionedRoot);
        fake.Registry.CreateKey(RegHive.HKLM, kernel);
        fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge"));
        // Edge removed by an earlier build, its files still there, and a value Zeroframe only ever deletes, written.
        var batch = JournaledEarlier(fake,
            ("apps.package.Microsoft.MicrosoftEdge.Stable", new AppxRemoveOp { Name = "Microsoft.MicrosoftEdge.Stable" }),
            ("t.mitigations", new RegistryOp { Hive = RegHive.HKLM, Path = kernel, Name = "MitigationOptions", Value = JsonSerializer.SerializeToElement(1) }));
        Assert.Empty(fake.Appx.Installed);

        var undo = new TweakEngine(fake.Context, _journal).Revert(batch);

        // Undo puts back what the removal took, Edge being kept now; the write stays refused.
        Assert.Equal("Microsoft.MicrosoftEdge.Stable", Assert.Single(fake.Appx.Installed).Name);
        Assert.False(fake.Registry.KeyExists(RegHive.HKLM, AppxRemoveHandler.MarkerKey("Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe")));
        Assert.Equal([EntryStatus.Reverted, EntryStatus.RevertFailed], _journal.Load(batch.Id)!.Entries.Select(e => e.Status));
        Assert.Equal(1u, fake.Registry.Get(RegHive.HKLM, kernel, "MitigationOptions")?.ToNative());
        Assert.Contains(undo.Errors, e => e.EndsWith("lowers security or blocks updates; Zeroframe only removes it.", StringComparison.Ordinal));
    }

    private static RegistryOp TestValue(string name) =>
        new() { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(1) };

    /// <summary>
    /// A recording handler over registry values, as a driver install records what it installed: Apply journals Capture's
    /// snapshot with what it made, and undo can keep the change, need a restart, or fail after changing something.
    /// </summary>
    private sealed class Recorder(PlatformContext platform) : IOperationHandler, IRecordingHandler
    {
        private readonly IOperationHandler _registry = new RegistryHandler(platform);

        public List<JsonNode?> Applied { get; } = [];
        public List<JsonNode?> Restored { get; } = [];
        public bool RestartOnApply { get; init; }
        public bool RestartOnRestore { get; init; }
        public string? FailAfterChange { get; init; }
        public Func<RegistryOp, string?> Skip { get; init; } = _ => null;
        /// <summary>Apply finds, before changing anything, that the change can't be made.</summary>
        public Func<RegistryOp, string?> SkipOnApply { get; init; } = _ => null;
        public Func<RegistryOp, string?> Keep { get; init; } = _ => null;

        public Type OperationType => typeof(RegistryOp);

        public string Describe(Operation op) => _registry.Describe(op);

        public OpEvaluation Evaluate(Operation op) => _registry.Evaluate(op);

        public JsonNode? Capture(Operation op) =>
            Skip((RegistryOp)op) is { } why ? throw new OperationSkippedException(why) : _registry.Capture(op);

        void IOperationHandler.Apply(Operation op) => throw new InvalidOperationException("Needs its snapshot.");

        void IOperationHandler.Restore(Operation op, JsonNode? snapshot) => throw new InvalidOperationException("Needs its snapshot.");

        public AppliedChange Apply(Operation op, JsonNode? captured)
        {
            Applied.Add(captured?.DeepClone());
            if (SkipOnApply((RegistryOp)op) is { } why)
                throw new OperationSkippedException(why);
            _registry.Apply(op);
            var made = new JsonObject { ["captured"] = captured?.DeepClone(), ["made"] = "installed" };
            return FailAfterChange is { } message ? throw new RecordedFailureException(message, made) : new AppliedChange(made, RestartOnApply);
        }

        public RestoreOutcome Restore(Operation op, JsonNode? snapshot, RestoreCheckpoint checkpoint)
        {
            Restored.Add(snapshot?.DeepClone());
            if (Keep((RegistryOp)op) is { } why)
                return new RestoreOutcome(Kept: why);
            // An entry journaled before Apply returned holds Capture's snapshot.
            _registry.Restore(op, snapshot?["made"] is null ? snapshot : snapshot["captured"]);
            return new RestoreOutcome(RestartNeeded: RestartOnRestore);
        }
    }
}
