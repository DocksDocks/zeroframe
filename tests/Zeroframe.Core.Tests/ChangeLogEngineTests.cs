using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ChangeLogEngineTests
{
    private const string BatchId = "20261115-180000-a1b2c3d4";
    private const string SecondBatchId = "20261115-180001-b1c2d3e4";
    private const string RegistryPath = @"SOFTWARE\Test\ChangeLog";
    private const int FailureCode = unchecked((int)0x80070005);
    private const string PrivateDetail = "DO_NOT_LOG_ACCOUNT S-1-5-21-987-654-321-1001 C:\\Users\\DO_NOT_LOG\\secret.ini token=DO_NOT_LOG_TOKEN private@example.invalid\nexternal stdout: DO_NOT_LOG_OUTPUT";
    private static readonly ApplyOptions Options = new() { BatchId = BatchId, CreateRestorePoint = false };

    [Fact]
    public void ChangeLog_apply_emits_one_terminal_tweak_per_tweak_not_per_operation_without_a_progress_observer()
    {
        using var rig = new Rig();
        var first = Tweak("first", Value("First"), Value("Second"));
        var second = Tweak("second", Value("Third"));

        var applied = rig.Engine(rig.Log).Apply([first, second], Options);

        Assert.Equal(BatchId, applied.BatchId);
        Assert.All(applied.Tweaks, result => Assert.Null(result.Error));
        Assert.Equal(new[] { "restorePoint", "tweak", "tweak", "apply" }, rig.Records.Select(record => Text(record, "event")));
        Assert.Equal(new[] { first.Id, second.Id }, rig.Records.Where(record => Text(record, "event") == "tweak").Select(record => Text(record, "tweakId")));
        Assert.All(rig.Records.Where(record => Text(record, "event") != "restorePoint"), record => Assert.Equal("succeeded", Text(record, "status")));
        Assert.All(rig.Records, record => Assert.Equal(BatchId, Text(record, "batchId")));
        Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        Assert.Equal(3, rig.Journal.Load(BatchId)!.Entries.Count);
    }

    [Fact]
    public void ChangeLog_terminal_success_is_observed_only_after_all_tweak_changes_are_physically_applied_and_journaled()
    {
        using var rig = new Rig();
        var tweak = Tweak("complete", Value("First"), Value("Second"));
        EntryStatus[]? journalAtTerminal = null;
        string? platformAtTerminal = null;
        var sink = new RecordingLog(rig.Log)
        {
            Observe = value =>
            {
                if (value.Event != ChangeEventKind.Tweak)
                    return;
                journalAtTerminal = rig.Journal.Load(BatchId)!.Entries.Select(entry => entry.Status).ToArray();
                platformAtTerminal = rig.Fake.Dump();
            },
        };
        var progress = new Steps();

        var applied = rig.Engine(sink).Apply([tweak], Options with { CreateRestorePoint = true, Progress = progress });

        Assert.Null(Assert.Single(applied.Tweaks).Error);
        Assert.Equal(new[] { EntryStatus.Applied, EntryStatus.Applied }, journalAtTerminal);
        Assert.Equal(rig.Fake.Dump(), platformAtTerminal);
        Assert.IsType<RestorePointStep>(progress.Values[0]);
        Assert.Equal(new[] { TweakStepStatus.Running, TweakStepStatus.Done }, progress.Values.OfType<TweakStep>().Select(step => step.Status));
        Assert.All(progress.Values.OfType<TweakStep>(), step => Assert.Equal((BatchId, 0, 1, tweak.Id), (step.BatchId, step.Index, step.Total, step.TweakId)));
        Assert.Equal(2, progress.Values.OfType<TweakStep>().Last().Changed);
        Assert.Equal("succeeded", Text(Only(rig, "tweak", tweak.Id), "status"));
    }

    [Fact]
    public void ChangeLog_mixed_applied_satisfied_and_not_applicable_tweaks_have_honest_terminal_statuses()
    {
        using var rig = new Rig();
        rig.Fake.Registry.Set(RegHive.HKLM, RegistryPath, "Satisfied", RegValue.Dword(1));
        var pending = Tweak("pending", Value("Pending"));
        var satisfied = Tweak("satisfied", Value("Satisfied"));
        var absent = Tweak("absent", Value("Absent")) with { AppliesWhen = ["test.absent-on-this-fake"] };
        var progress = new Steps();

        var applied = rig.Engine(rig.Log).Apply([satisfied, absent, pending], Options with { Progress = progress });

        Assert.Equal(pending.Id, Assert.Single(applied.Tweaks).TweakId);
        Assert.Equal("skipped", Text(Only(rig, "tweak", satisfied.Id), "status"));
        Assert.Equal("skipped", Text(Only(rig, "tweak", absent.Id), "status"));
        Assert.Equal("succeeded", Text(Only(rig, "tweak", pending.Id), "status"));
        Assert.Equal("succeeded", Text(Only(rig, "apply"), "status"));
        Assert.Equal(new[] { TweakStepStatus.Skipped, TweakStepStatus.Skipped, TweakStepStatus.Running, TweakStepStatus.Done },
            progress.Values.OfType<TweakStep>().Select(step => step.Status));
        Assert.Null(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Absent"));
    }

    [Fact]
    public void ChangeLog_a_failed_dependency_is_failed_but_its_unattempted_dependent_is_skipped()
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context) { FailApply = "First" };
        var first = Tweak("first", Value("First"));
        var dependent = Tweak("dependent", Value("Dependent")) with { DependsOn = [first.Id] };
        var independent = Tweak("independent", Value("Independent"));

        var result = rig.Engine(rig.Log, recorder: recorder).Apply([first, dependent, independent], Options);

        Assert.NotNull(result.Tweaks.Single(value => value.TweakId == first.Id).Error);
        Assert.Contains(first.Id, result.Tweaks.Single(value => value.TweakId == dependent.Id).Error!, StringComparison.Ordinal);
        Assert.Equal("failed", Text(Only(rig, "tweak", first.Id), "status"));
        Assert.Equal("skipped", Text(Only(rig, "tweak", dependent.Id), "status"));
        Assert.Equal("succeeded", Text(Only(rig, "tweak", independent.Id), "status"));
        Assert.Equal("partial", Text(Only(rig, "apply"), "status"));
        Assert.DoesNotContain("Dependent", recorder.Applied);
        Assert.Null(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Dependent"));
    }

    [Fact]
    public void ChangeLog_apply_is_partial_when_a_session_held_prerequisite_blocks_a_dependent()
    {
        using var rig = new Rig();
        var prerequisite = Tweak("prerequisite", Value("Prerequisite"));
        var dependent = Tweak("dependent", Value("Dependent")) with { DependsOn = [prerequisite.Id] };
        var independent = Tweak("independent", Value("Independent"));
        TestSessions.Open(rig.Database, "session-holder", SessionResources.Keys(prerequisite.Operations[0]).ToArray());

        rig.Engine(rig.Log).Apply([prerequisite, dependent, independent], Options);

        Assert.Equal("partial", Text(Only(rig, "apply"), "status"));
    }

    [Fact]
    public void ChangeLog_a_failure_before_capture_records_the_original_numeric_code_without_an_entry_or_raw_error_text()
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context) { FailCapture = "Value" };
        var before = rig.Fake.Dump();
        var tweak = Tweak("capture-failure", Value("Value"));

        var result = rig.Engine(rig.Log, recorder: recorder).Apply([tweak], Options);

        var failed = Assert.Single(result.Tweaks);
        Assert.Equal(PrivateDetail, failed.Error);
        Assert.Equal(new TweakApplyResult(tweak.Id, 0, PrivateDetail) { Kept = failed.Kept }, failed);
        Assert.Equal(0, failed.Changed);
        Assert.Empty(rig.Journal.Load(BatchId)!.Entries);
        Assert.Equal(before, rig.Fake.Dump());
        var record = Only(rig, "tweak", tweak.Id);
        Assert.Equal("failed", Text(record, "status"));
        Assert.Equal(FailureCode, record.GetProperty("errorCode").GetInt32());
        AssertPrivate(rig);
    }

    [Theory]
    [InlineData("restored", 0, EntryStatus.RolledBack)]
    [InlineData("restoreFailed", 1, EntryStatus.RevertFailed)]
    [InlineData("kept", 1, EntryStatus.Reverted)]
    public void ChangeLog_recorded_failure_is_terminal_only_after_rollback_has_restored_failed_or_intentionally_kept_the_change(
        string rollback, int changed, EntryStatus expectedEntry)
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context) { FailApply = "Value" };
        if (rollback == "restoreFailed")
            recorder.FailRestore = "Value";
        if (rollback == "kept")
            recorder.Keep.Add("Value");
        EntryStatus? atTerminal = null;
        string? platformAtTerminal = null;
        var sink = new RecordingLog(rig.Log)
        {
            Observe = value =>
            {
                if (value.Event != ChangeEventKind.Tweak)
                    return;
                atTerminal = rig.Journal.Load(BatchId)!.Entries.Single().Status;
                platformAtTerminal = rig.Fake.Dump();
            },
        };
        var before = rig.Fake.Dump();
        var tweak = Tweak("recorded-failure", Value("Value"));

        var result = rig.Engine(sink, recorder: recorder).Apply([tweak], Options);

        var failed = Assert.Single(result.Tweaks);
        Assert.Equal(PrivateDetail, failed.Error);
        Assert.Equal(changed, failed.Changed);
        Assert.Equal(rollback == "kept" ? 1 : 0, failed.Kept.Count);
        Assert.Equal(expectedEntry, atTerminal);
        Assert.Equal(expectedEntry, rig.Journal.Load(BatchId)!.Entries.Single().Status);
        Assert.Equal(rig.Fake.Dump(), platformAtTerminal);
        var record = Only(rig, "tweak", tweak.Id);
        Assert.Equal("failed", Text(record, "status"));
        Assert.NotNull(recorder.LastApplyFailure);
        Assert.Equal(recorder.LastApplyFailure.HResult, record.GetProperty("errorCode").GetInt32());
        Assert.Equal("partial", Text(Only(rig, "apply"), "status"));
        Assert.DoesNotContain(rig.Records, value => Text(value, "event") == "tweak" && Text(value, "status") == "succeeded");
        if (rollback == "restored")
            Assert.Equal(before, rig.Fake.Dump());
        else
            Assert.True(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Value")!.SameAs(RegValue.Dword(1)));
        AssertPrivate(rig);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_a_first_operation_skipped_before_or_after_pending_journaling_never_claims_a_successful_change(bool onceJournaled)
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context)
        {
            SkipCapture = onceJournaled ? null : "Value",
            SkipApply = onceJournaled ? "Value" : null,
        };
        var before = rig.Fake.Dump();
        var tweak = Tweak("unmade", Value("Value"));

        var result = rig.Engine(rig.Log, recorder: recorder).Apply([tweak], Options);

        var skipped = Assert.Single(result.Tweaks);
        Assert.Equal(PrivateDetail, skipped.Skipped);
        Assert.Null(skipped.Error);
        Assert.Equal(0, skipped.Changed);
        Assert.Equal(before, rig.Fake.Dump());
        Assert.Equal(onceJournaled ? 1 : 0, rig.Journal.Load(BatchId)!.Entries.Count);
        Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.Equal(EntryStatus.RolledBack, entry.Status));
        var record = Only(rig, "tweak", tweak.Id);
        Assert.Equal("skipped", Text(record, "status"));
        AssertPrivate(rig);
    }

    [Fact]
    public void ChangeLog_an_unconfirmed_install_is_skipped_without_update_searches_or_a_success_claim()
    {
        var catalog = TweakCatalog.LoadEmbedded();
        using var rig = new Rig(FakePlatform.FreshInstall(catalog));
        var driver = catalog.Find("drivers.amd-psp")!;
        // The PSP on AMD's 2020 driver, and Windows Update offering the fix.
        var entry = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        var old = rig.Fake.Drivers.AddPackage(null, "amdpsp.inf_amd64_old", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "4.13.0.0", new(2020, 3, 6));
        rig.Fake.Drivers.AddDevice(@"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00\4&1fde7688&0&0141", old.Store.PublishedName);
        rig.Fake.WindowsUpdate.AddOffer("amdpsp.inf_amd64_new", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "5.46.0.0", new(2026, 3, 2));
        var change = Tweak("ordinary", Value("Ordinary"));

        var result = rig.Engine(rig.Log).Apply([driver, change], Options);

        Assert.NotNull(result.Tweaks.Single(value => value.TweakId == driver.Id).Skipped);
        Assert.Equal("skipped", Text(Only(rig, "tweak", driver.Id), "status"));
        Assert.Equal("succeeded", Text(Only(rig, "tweak", change.Id), "status"));
        Assert.DoesNotContain(rig.Journal.Load(BatchId)!.Entries, entry => entry.TweakId == driver.Id);
        Assert.Equal(0, rig.Fake.WindowsUpdate.Searches);
        Assert.Empty(rig.Fake.Drivers.CatalogFileCalls);
        Assert.Empty(rig.Fake.DriverCatalog.Calls);
    }

    [Fact]
    public void ChangeLog_session_held_and_other_account_tweaks_are_skipped_without_exporting_the_presentation_reason()
    {
        using var rig = new Rig();
        var held = Tweak("held", Value("Held"));
        var user = Tweak("user", Value("User", RegHive.HKCU)) with { Scope = TweakScope.User };
        var machine = Tweak("machine", Value("Machine"));
        TestSessions.Open(rig.Database, "session-holder", SessionResources.Keys(held.Operations[0]).ToArray());
        var engine = new TweakEngine(rig.Fake.Context, rig.Journal, time: rig.Clock, changeLog: rig.Log)
        {
            OtherAccount = new OtherAccount("DO_NOT_LOG_ACCOUNT", "DO_NOT_LOG_SIGNED_IN"),
        };

        var result = engine.Apply([held, user, machine], Options);

        Assert.NotNull(result.Tweaks.Single(value => value.TweakId == held.Id).Skipped);
        Assert.Contains("DO_NOT_LOG_ACCOUNT", result.Tweaks.Single(value => value.TweakId == user.Id).Skipped!, StringComparison.Ordinal);
        Assert.Equal("skipped", Text(Only(rig, "tweak", held.Id), "status"));
        Assert.Equal("skipped", Text(Only(rig, "tweak", user.Id), "status"));
        Assert.Equal("succeeded", Text(Only(rig, "tweak", machine.Id), "status"));
        Assert.Null(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Held"));
        Assert.Null(rig.Fake.Registry.Get(RegHive.HKCU, RegistryPath, "User"));
        Assert.DoesNotContain("DO_NOT_LOG_", File.ReadAllText(rig.Files.Current), StringComparison.Ordinal);
    }

    [Fact]
    public void ChangeLog_failed_new_account_copies_warn_without_turning_the_users_success_into_a_failure_or_leaking_details()
    {
        using var rig = new Rig();
        rig.Fake.Registry.FailDefaultUserWrites = PrivateDetail;
        var user = Tweak("user-copy", Value("User", RegHive.HKCU)) with { Scope = TweakScope.User };

        var result = rig.Engine(rig.Log).Apply([user], Options with { NewUsers = true });

        var applied = Assert.Single(result.Tweaks);
        Assert.Null(applied.Error);
        Assert.Contains(PrivateDetail, applied.Warning!, StringComparison.Ordinal);
        Assert.Equal(1, applied.Changed);
        Assert.Equal(new[] { EntryStatus.Applied, EntryStatus.RolledBack }, rig.Journal.Load(BatchId)!.Entries.Select(entry => entry.Status));
        var record = Only(rig, "tweak", user.Id);
        Assert.Equal("succeeded", Text(record, "status"));
        Assert.Equal("The tweak completed, but some new-account changes were not made; see History for details.", Text(record, "message"));
        Assert.Equal("succeeded", Text(Only(rig, "apply"), "status"));
        AssertPrivate(rig);
    }

    [Theory]
    [InlineData(true, false, true, "succeeded", false)]
    [InlineData(false, false, true, "skipped", false)]
    [InlineData(true, true, false, "failed", false)]
    [InlineData(true, true, true, "failed", true)]
    public void ChangeLog_restore_point_outcomes_are_explicit_and_required_failure_aborts_before_journal_or_setting_changes(
        bool create, bool fail, bool require, string expectedStatus, bool aborted)
    {
        using var rig = new Rig();
        var failure = new IOException(PrivateDetail, FailureCode);
        var attempts = 0;
        rig.Fake.RestorePoints.Creating = () =>
        {
            attempts++;
            if (fail)
                throw failure;
        };
        var before = rig.Fake.Dump();
        var tweak = Tweak("restore-point", Value("Value"));

        var result = rig.Engine(rig.Log).Apply([tweak], Options with { CreateRestorePoint = create, RequireRestorePoint = require });

        Assert.Equal(create ? 1 : 0, attempts);
        Assert.Equal(aborted, result.Aborted);
        Assert.Equal(create && fail ? PrivateDetail : null, result.RestorePointError);
        var restorePoint = Only(rig, "restorePoint");
        Assert.Equal(expectedStatus, Text(restorePoint, "status"));
        Assert.Equal(BatchId, Text(restorePoint, "batchId"));
        Assert.Equal(create && fail ? FailureCode : (int?)null, Code(restorePoint));
        Assert.Equal(expectedStatus switch
        {
            "succeeded" => "The restore point was created.",
            "failed" => "The restore point could not be created.",
            _ => "A restore point was not requested.",
        }, Text(restorePoint, "message"));
        Assert.Equal("restorePoint", Text(rig.Records[0], "event"));
        Assert.Equal(aborted ? "aborted" : "succeeded", Text(Only(rig, "apply"), "status"));
        if (aborted)
        {
            Assert.Null(result.BatchId);
            Assert.Empty(rig.Journal.List());
            Assert.Equal(before, rig.Fake.Dump());
            Assert.Equal(new[] { "restorePoint", "apply" }, rig.Records.Select(record => Text(record, "event")));
            Assert.Equal("The apply stopped because the required restore point could not be created.", Text(Only(rig, "apply"), "message"));
        }
        else
        {
            Assert.Equal(BatchId, result.BatchId);
            Assert.Equal(create && !fail ? "Zeroframe " + BatchId : null, rig.Journal.Load(BatchId)!.RestorePoint);
            Assert.Equal("succeeded", Text(Only(rig, "tweak", tweak.Id), "status"));
        }
        AssertPrivate(rig);
    }

    [Fact]
    public void ChangeLog_revert_emits_one_batch_outcome_after_all_entries_are_restored_and_journaled()
    {
        using var rig = new Rig();
        var tweak = Tweak("undo", Value("First"), Value("Second"));
        var before = rig.Fake.Dump();
        rig.Engine(null).Apply([tweak], Options);
        var progress = new List<string>();

        var result = rig.Engine(rig.Log).Revert(rig.Journal.Load(BatchId)!, log: progress.Add);

        Assert.Equal(2, result.Restored);
        Assert.Empty(result.Errors);
        Assert.Equal(before, rig.Fake.Dump());
        Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.Equal(EntryStatus.Reverted, entry.Status));
        var record = Assert.Single(rig.Records);
        Assert.Equal("revert", Text(record, "event"));
        Assert.Equal("revert", Text(record, "runKind"));
        Assert.Equal("succeeded", Text(record, "status"));
        Assert.Equal(BatchId, Text(record, "batchId"));
        Assert.Equal(2, progress.Count);
    }

    [Fact]
    public void ChangeLog_failed_revert_is_partial_and_a_retry_logs_its_own_terminal_result_without_replaying_tweak_events()
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context);
        var engine = rig.Engine(rig.Log, recorder: recorder);
        rig.Engine(null, recorder: recorder).Apply([Tweak("retry", Value("First"), Value("Second"))], Options);
        recorder.FailRestore = "Second";

        var partial = engine.Revert(rig.Journal.Load(BatchId)!, new RevertOptions { RunId = "undo-first" });
        recorder.FailRestore = null;
        var retried = engine.Revert(rig.Journal.Load(BatchId)!, new RevertOptions { RunId = "undo-retry" });

        Assert.Equal(1, partial.Restored);
        Assert.Single(partial.Errors);
        Assert.Equal(1, retried.Restored);
        Assert.Empty(retried.Errors);
        Assert.Equal(new[] { "partial", "succeeded" }, rig.Records.Select(record => Text(record, "status")));
        Assert.Equal(new[] { "undo-first", "undo-retry" }, rig.Records.Select(record => Text(record, "runId")));
        Assert.All(rig.Records, record => Assert.Equal("revert", Text(record, "event")));
        Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
        AssertPrivate(rig);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_intentional_keeps_are_not_reported_as_restored_even_when_other_entries_were_restored(bool restoreAnother)
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context);
        recorder.Keep.Add("Kept");
        var tweak = restoreAnother ? Tweak("kept", Value("Kept"), Value("Restored")) : Tweak("kept", Value("Kept"));
        rig.Engine(null, recorder: recorder).Apply([tweak], Options);

        var result = rig.Engine(rig.Log, recorder: recorder).Revert(rig.Journal.Load(BatchId)!);

        Assert.Equal(restoreAnother ? 1 : 0, result.Restored);
        Assert.Single(result.Kept);
        Assert.Empty(result.Errors);
        Assert.True(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Kept")!.SameAs(RegValue.Dword(1)));
        Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
        var record = Assert.Single(rig.Records);
        Assert.Equal(restoreAnother ? "succeeded" : "kept", Text(record, "status"));
        Assert.Equal(restoreAnother
            ? "Undo completed; some changes were intentionally kept. See History for details."
            : "Changes were intentionally kept; see History for details.", Text(record, "message"));
        AssertPrivate(rig);
    }

    [Fact]
    public void ChangeLog_skip_changed_keeps_the_new_value_and_reports_kept_not_restored()
    {
        using var rig = new Rig();
        var tweak = Tweak("changed", Value("Value"));
        rig.Engine(null).Apply([tweak], Options);
        rig.Fake.Registry.Set(RegHive.HKLM, RegistryPath, "Value", RegValue.Dword(2));

        var result = rig.Engine(rig.Log).Revert(rig.Journal.Load(BatchId)!, new RevertOptions { SkipChanged = true });

        Assert.Equal(0, result.Restored);
        Assert.Single(result.Kept);
        Assert.Empty(result.Errors);
        Assert.True(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Value")!.SameAs(RegValue.Dword(2)));
        Assert.False(rig.Journal.Load(BatchId)!.Entries.Single().NeedsUndo);
        Assert.Equal("kept", Text(Assert.Single(rig.Records), "status"));
    }

    [Fact]
    public void ChangeLog_a_revert_deadline_is_partial_without_claiming_unreached_entries_were_restored()
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context)
        {
            AfterRestore = () => rig.Clock.Advance(TimeSpan.FromSeconds(1)),
        };
        rig.Engine(null, recorder: recorder).Apply([Tweak("deadline", Value("First"), Value("Second"))], Options);

        var result = rig.Engine(rig.Log, recorder: recorder).Revert(rig.Journal.Load(BatchId)!,
            new RevertOptions { Deadline = rig.Clock.GetUtcNow() + TimeSpan.FromSeconds(1) });

        Assert.Equal((1, 1), (result.Restored, result.NotReached));
        Assert.Empty(result.Errors);
        Assert.Equal(EntryStatus.Applied, rig.Journal.Load(BatchId)!.Entries[0].Status);
        Assert.Equal(EntryStatus.Reverted, rig.Journal.Load(BatchId)!.Entries[1].Status);
        var record = Assert.Single(rig.Records);
        Assert.Equal("partial", Text(record, "status"));
        Assert.Equal("Some changes still need undo; see History for details.", Text(record, "message"));
    }

    [Fact]
    public void ChangeLog_other_account_revert_is_partial_while_machine_changes_restore_and_profile_changes_remain_undoable()
    {
        using var rig = new Rig();
        var user = Tweak("user", Value("User", RegHive.HKCU)) with { Scope = TweakScope.User };
        var machine = Tweak("machine", Value("Machine"));
        rig.Engine(null).Apply([user, machine], Options with { UserSid = "S-1-5-21-1-2-3-1001" });
        var engine = new TweakEngine(rig.Fake.Context, rig.Journal, time: rig.Clock, changeLog: rig.Log)
        {
            ProfileSid = "S-1-5-21-1-2-3-500",
        };

        var result = engine.Revert(rig.Journal.Load(BatchId)!);

        Assert.Equal(1, result.Restored);
        Assert.Empty(result.Errors);
        Assert.Equal(user.Id, Assert.Single(result.OtherAccounts).TweakId);
        Assert.True(rig.Journal.Load(BatchId)!.Entries.Single(entry => entry.TweakId == user.Id).NeedsUndo);
        Assert.Equal("partial", Text(Assert.Single(rig.Records), "status"));
        Assert.DoesNotContain("S-1-5-21-", File.ReadAllText(rig.Files.Current), StringComparison.Ordinal);
    }

    [Fact]
    public void ChangeLog_session_held_revert_is_partial_and_preserves_the_failed_entry_for_later_undo()
    {
        using var rig = new Rig();
        var tweak = Tweak("held-undo", Value("Value"));
        rig.Engine(null).Apply([tweak], Options);
        TestSessions.Open(rig.Database, "session-holder", SessionResources.Keys(tweak.Operations[0]).ToArray());

        var result = rig.Engine(rig.Log).Revert(rig.Journal.Load(BatchId)!);

        Assert.Equal(0, result.Restored);
        Assert.Single(result.Errors);
        var entry = Assert.Single(rig.Journal.Load(BatchId)!.Entries);
        Assert.Equal(EntryStatus.RevertFailed, entry.Status);
        Assert.True(entry.NeedsUndo);
        Assert.Equal("partial", Text(Assert.Single(rig.Records), "status"));
    }

    [Fact]
    public void ChangeLog_targeted_undo_preserves_dependent_order_and_emits_only_the_batch_terminal_result()
    {
        using var rig = new Rig();
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent")) with { DependsOn = [root.Id] };
        var recorder = new RegistryRecorder(rig.Fake.Context);
        var catalog = new TweakCatalog([root, dependent]);
        var before = rig.Fake.Dump();
        var seed = new TweakEngine(rig.Fake.Context, rig.Journal, new HandlerSet([recorder]), rig.Clock, catalog);
        seed.Apply([root, dependent], Options);
        var engine = new TweakEngine(rig.Fake.Context, rig.Journal, new HandlerSet([recorder]), rig.Clock, catalog, changeLog: rig.Log);

        var result = engine.Revert(rig.Journal.Load(BatchId)!, new RevertOptions { TweakIds = new HashSet<string> { root.Id } });

        Assert.Equal(new[] { "Dependent", "Root" }, recorder.Restored);
        Assert.Equal(new[] { dependent.Id }, result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal(2, result.Restored);
        Assert.Equal(before, rig.Fake.Dump());
        Assert.Equal("revert", Text(Assert.Single(rig.Records), "event"));
        Assert.Equal("succeeded", Text(rig.Records.Single(), "status"));
    }

    [Fact]
    public void ChangeLog_a_CreateBatch_exception_is_logged_once_and_the_original_exception_escapes_without_mutating_settings()
    {
        using var rig = new Rig();
        var original = new IOException(PrivateDetail, FailureCode);
        var journal = new ThrowingJournal(rig.Journal) { CreateFailure = original };
        var before = rig.Fake.Dump();

        var escaped = Assert.Throws<IOException>(() => rig.Engine(rig.Log, journal).Apply([Tweak("create-failure", Value("Value"))], Options));

        Assert.Same(original, escaped);
        Assert.Equal(before, rig.Fake.Dump());
        Assert.Empty(rig.Journal.List());
        AssertEngineException(rig, "apply");
        Assert.DoesNotContain(rig.Records, record => Text(record, "event") is "tweak" or "apply");
    }

    [Fact]
    public void ChangeLog_an_apply_journal_failure_after_the_handler_changed_state_never_claims_nothing_changed_or_emits_success()
    {
        using var rig = new Rig();
        var original = new IOException(PrivateDetail, FailureCode);
        var journal = new ThrowingJournal(rig.Journal) { SaveFailure = original, FailStatus = EntryStatus.Applied };
        var tweak = Tweak("save-failure", Value("Value"));

        var escaped = Assert.Throws<IOException>(() => rig.Engine(rig.Log, journal).Apply([tweak], Options));

        Assert.Same(original, escaped);
        Assert.True(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Value")!.SameAs(RegValue.Dword(1)));
        Assert.Equal(EntryStatus.Pending, Assert.Single(rig.Journal.Load(BatchId)!.Entries).Status);
        AssertEngineException(rig, "apply");
        Assert.DoesNotContain(rig.Records, record => Text(record, "event") is "tweak" or "apply");
    }

    [Fact]
    public void ChangeLog_a_revert_journal_failure_after_physical_restoration_preserves_the_original_exception_and_partial_state_warning()
    {
        using var rig = new Rig();
        var before = rig.Fake.Dump();
        rig.Engine(null).Apply([Tweak("restore-save-failure", Value("Value"))], Options);
        var original = new IOException(PrivateDetail, FailureCode);
        var journal = new ThrowingJournal(rig.Journal) { SaveFailure = original, FailStatus = EntryStatus.Reverted };

        var escaped = Assert.Throws<IOException>(() => rig.Engine(rig.Log, journal).Revert(rig.Journal.Load(BatchId)!));

        Assert.Same(original, escaped);
        Assert.Equal(before, rig.Fake.Dump());
        Assert.Equal(EntryStatus.Applied, Assert.Single(rig.Journal.Load(BatchId)!.Entries).Status);
        AssertEngineException(rig, "revert");
        Assert.Equal("engineException", Text(Assert.Single(rig.Records), "event"));
    }

    [Fact]
    public void ChangeLog_failed_tweak_privacy_keeps_raw_error_and_snapshot_details_in_History_but_not_JSONL()
    {
        using var rig = new Rig();
        var recorder = new RegistryRecorder(rig.Fake.Context) { FailApply = "Value" };
        var tweak = Tweak("privacy", Value("Value")) with { Title = PrivateDetail, Description = PrivateDetail };

        var result = rig.Engine(rig.Log, recorder: recorder).Apply([tweak], Options);

        Assert.Equal(PrivateDetail, Assert.Single(result.Tweaks).Error);
        var entry = Assert.Single(rig.Journal.Load(BatchId)!.Entries);
        Assert.Equal(PrivateDetail, entry.Error);
        Assert.Equal(PrivateDetail, entry.Snapshot!["made"]!.GetValue<string>());
        var record = Only(rig, "tweak", tweak.Id);
        Assert.False(string.IsNullOrWhiteSpace(Text(record, "message")));
        Assert.Equal(recorder.LastApplyFailure!.HResult, Code(record));
        AssertPrivate(rig);
    }

    [Fact]
    public void ChangeLog_evaluation_and_no_work_apply_keep_progress_semantics_but_never_touch_the_log_or_restore_points()
    {
        using var rig = new Rig();
        var satisfied = Tweak("satisfied", Value("Satisfied"));
        rig.Fake.Registry.Set(RegHive.HKLM, RegistryPath, "Satisfied", RegValue.Dword(1));
        var absent = Tweak("absent", Value("Absent")) with { AppliesWhen = ["test.absent-on-this-fake"] };
        var progress = new Steps();
        var sink = new RecordingLog(rig.Log) { Failure = new IOException(PrivateDetail) };
        var engine = rig.Engine(sink);

        Assert.Equal(TweakState.Applied, engine.Evaluate(satisfied).State);
        Assert.Equal(TweakState.NotApplicable, engine.Evaluate(absent).State);
        var result = engine.Apply([satisfied, absent], Options with { CreateRestorePoint = true, Progress = progress });

        Assert.Null(result.BatchId);
        Assert.Equal(0, sink.Attempts);
        Assert.False(Directory.Exists(rig.Files.DataDirectory));
        Assert.Empty(rig.Fake.RestorePoints.Created);
        Assert.Empty(rig.Journal.List());
        Assert.Equal(new[] { TweakStepStatus.Skipped, TweakStepStatus.Skipped }, progress.Values.OfType<TweakStep>().Select(step => step.Status));
    }

    [Fact]
    public void ChangeLog_revert_with_no_matching_undo_entries_is_silent_and_does_not_create_a_log()
    {
        using var rig = new Rig();
        rig.Engine(null).Apply([Tweak("other", Value("Value"))], Options);
        var sink = new RecordingLog(rig.Log) { Failure = new IOException(PrivateDetail) };

        var result = rig.Engine(sink).Revert(rig.Journal.Load(BatchId)!, new RevertOptions { TweakIds = new HashSet<string> { "test.unselected" } });

        Assert.Equal(0, result.Restored);
        Assert.Empty(result.Errors);
        Assert.True(rig.Journal.Load(BatchId)!.Entries.Single().NeedsUndo);
        Assert.Equal(0, sink.Attempts);
        Assert.False(Directory.Exists(rig.Files.DataDirectory));
    }

    [Theory]
    [InlineData(BatchKind.Session)]
    [InlineData(BatchKind.Probe)]
    public void ChangeLog_session_and_probe_revert_refusal_happens_before_diagnostic_work(BatchKind kind)
    {
        using var rig = new Rig();
        rig.Engine(null).Apply([Tweak("owned", Value("Value"))], Options with { Kind = kind, SessionId = kind == BatchKind.Session ? "session-owner" : null });
        var sink = new RecordingLog(rig.Log) { Failure = new IOException(PrivateDetail) };
        var before = rig.Fake.Dump();

        Assert.Throws<InvalidOperationException>(() => rig.Engine(sink).Revert(rig.Journal.Load(BatchId)!));

        Assert.Equal(before, rig.Fake.Dump());
        Assert.True(rig.Journal.Load(BatchId)!.Entries.Single().NeedsUndo);
        Assert.Equal(0, sink.Attempts);
        Assert.False(Directory.Exists(rig.Files.DataDirectory));
    }

    [Fact]
    public void ChangeLog_invalid_apply_context_is_refused_without_serializing_rejected_identifiers()
    {
        using var rig = new Rig();
        var engine = rig.Engine(rig.Log);
        var tweak = Tweak("invalid-context", Value("Value"));

        Assert.Throws<ArgumentException>(() => engine.Apply([tweak], Options with { BatchId = PrivateDetail }));
        Assert.Throws<ArgumentException>(() => engine.Apply([tweak], Options with { Kind = BatchKind.Session }));

        Assert.Empty(rig.Journal.List());
        Assert.False(Directory.Exists(rig.Files.DataDirectory));
    }

    [Theory]
    [InlineData(ChangeWriteStatus.Unavailable, false)]
    [InlineData(ChangeWriteStatus.UnsafePath, false)]
    [InlineData(ChangeWriteStatus.TimedOut, false)]
    [InlineData(ChangeWriteStatus.Unavailable, true)]
    public void ChangeLog_a_failed_sink_is_attempted_once_per_mutation_and_cannot_change_apply_revert_progress_or_journal_results(
        ChangeWriteStatus failure, bool throws)
    {
        using var baseline = new Rig();
        using var logged = new Rig();
        var tweaks = new[] { Tweak("first", Value("First")), Tweak("second", Value("Second")) };
        var baselineSteps = new Steps();
        var loggedSteps = new Steps();
        var sink = new RecordingLog { Status = failure, Failure = throws ? new IOException(PrivateDetail) : null };
        var expectedApply = baseline.Engine(null).Apply(tweaks, Options with { CreateRestorePoint = true, Progress = baselineSteps });

        var engine = logged.Engine(sink);
        var actualApply = engine.Apply(tweaks, Options with { CreateRestorePoint = true, Progress = loggedSteps });

        Assert.Equal(1, sink.Attempts);
        Assert.Equal(PublicJson(expectedApply), PublicJson(actualApply));
        Assert.Equal(baseline.Fake.Dump(), logged.Fake.Dump());
        Assert.Equal(PublicJson(baseline.Journal.Load(BatchId)), PublicJson(logged.Journal.Load(BatchId)));
        Assert.Equal(baselineSteps.Values, loggedSteps.Values);
        sink.Status = ChangeWriteStatus.Written;
        sink.Failure = null;
        var expectedRevert = baseline.Engine(null).Revert(baseline.Journal.Load(BatchId)!);
        var actualRevert = engine.Revert(logged.Journal.Load(BatchId)!);
        Assert.Equal(2, sink.Attempts);
        Assert.Equal(ChangeEventKind.Revert, sink.Values.Last().Event);
        Assert.Equal(PublicJson(expectedRevert), PublicJson(actualRevert));
        Assert.Equal(baseline.Fake.Dump(), logged.Fake.Dump());
        Assert.Equal(PublicJson(baseline.Journal.Load(BatchId)), PublicJson(logged.Journal.Load(BatchId)));
    }

    [Fact]
    public void ChangeLog_suppression_resets_for_a_second_apply_on_the_same_engine_instance()
    {
        using var rig = new Rig();
        var sink = new RecordingLog { Status = ChangeWriteStatus.TimedOut };
        var engine = rig.Engine(sink);
        engine.Apply([Tweak("first", Value("First")), Tweak("second", Value("Second"))], Options);
        Assert.Equal(1, sink.Attempts);
        sink.Status = ChangeWriteStatus.Written;

        var next = engine.Apply([Tweak("third", Value("Third"))], Options with { BatchId = SecondBatchId });

        Assert.Equal(SecondBatchId, next.BatchId);
        Assert.Equal(4, sink.Attempts);
        Assert.Equal(new[] { ChangeEventKind.RestorePoint, ChangeEventKind.Tweak, ChangeEventKind.Apply }, sink.Values.Skip(1).Select(value => value.Event));
        Assert.All(sink.Values.Skip(1), value => Assert.Equal(SecondBatchId, value.BatchId));
    }

    [Fact]
    public void ChangeLog_a_real_contended_writer_warns_once_while_apply_finishes_and_the_next_mutation_can_write_again()
    {
        using var rig = new Rig();
        var warnings = new List<ChangeWriteStatus>();
        var log = rig.Files.Writer(ChangeProcess.Cli, rig.Clock, lockTimeout: TimeSpan.Zero, unavailable: warnings.Add);
        Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(ChangeLogWriterTests.Completed("seed")));
        var engine = rig.Engine(log);
        using (File.Open(rig.Files.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var applied = engine.Apply([Tweak("first", Value("First")), Tweak("second", Value("Second"))], Options with { CreateRestorePoint = true });
            Assert.All(applied.Tweaks, value => Assert.Null(value.Error));
            Assert.Equal(new[] { ChangeWriteStatus.TimedOut }, warnings);
            Assert.All(rig.Journal.Load(BatchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        }

        var reverted = engine.Revert(rig.Journal.Load(BatchId)!);

        Assert.Equal(2, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.Equal(new[] { "tweak", "revert" }, rig.Records.Select(record => Text(record, "event")));
        Assert.Equal(new[] { "seed", BatchId }, rig.Records.Select(record => Text(record, "batchId")));
        Assert.Single(warnings);
    }

    [Fact]
    public void ChangeLog_an_injected_logger_exception_cannot_mask_the_original_engine_exception_or_trigger_recursive_logging()
    {
        using var rig = new Rig();
        var original = new IOException("Original journal failure: " + PrivateDetail, FailureCode);
        var journal = new ThrowingJournal(rig.Journal) { CreateFailure = original };
        var sink = new RecordingLog { Failure = new IOException("Logger failure: " + PrivateDetail) };

        var escaped = Assert.Throws<IOException>(() => rig.Engine(sink, journal).Apply([Tweak("exception", Value("Value"))], Options));

        Assert.Same(original, escaped);
        Assert.Equal(1, sink.Attempts);
        Assert.Empty(rig.Journal.List());
        Assert.Null(rig.Fake.Registry.Get(RegHive.HKLM, RegistryPath, "Value"));
    }

    [Fact]
    public void ChangeLog_restore_point_tweak_apply_and_revert_durations_use_monotonic_time_despite_UTC_moving_backwards()
    {
        using var rig = new Rig();
        var utcBefore = rig.Clock.GetUtcNow();
        rig.Fake.RestorePoints.Creating = () => rig.Clock.Advance(TimeSpan.FromMilliseconds(7));
        var recorder = new RegistryRecorder(rig.Fake.Context)
        {
            AfterApply = () =>
            {
                rig.Clock.Advance(TimeSpan.FromMilliseconds(2));
                rig.Clock.Now -= TimeSpan.FromHours(1);
            },
            AfterRestore = () => rig.Clock.Advance(TimeSpan.FromMilliseconds(5)),
        };
        var tweaks = new[] { Tweak("first", Value("First")), Tweak("second", Value("Second")) };
        var engine = rig.Engine(rig.Log, recorder: recorder);

        engine.Apply(tweaks, Options with { CreateRestorePoint = true });
        engine.Revert(rig.Journal.Load(BatchId)!);

        Assert.True(rig.Clock.GetUtcNow() < utcBefore);
        Assert.Equal(7, Only(rig, "restorePoint").GetProperty("durationMs").GetDouble());
        Assert.All(rig.Records.Where(record => Text(record, "event") == "tweak"), record => Assert.Equal(2, record.GetProperty("durationMs").GetDouble()));
        Assert.Equal(11, Only(rig, "apply").GetProperty("durationMs").GetDouble());
        Assert.Equal(10, Only(rig, "revert").GetProperty("durationMs").GetDouble());
    }

    [Theory]
    [InlineData(BatchKind.Tweaks, ChangeRunKind.Apply, "apply", "tweaks", null)]
    [InlineData(BatchKind.Tweaks, ChangeRunKind.Setup, "setup", "tweaks", null)]
    [InlineData(BatchKind.Tweaks, ChangeRunKind.ScanFix, "scanFix", "tweaks", null)]
    [InlineData(BatchKind.Session, ChangeRunKind.SessionStart, "sessionStart", "session", "owned-session")]
    [InlineData(BatchKind.Probe, ChangeRunKind.Probe, "probe", "probe", null)]
    public void ChangeLog_engine_context_preserves_reserved_batch_identity_kind_and_existing_session_or_global_undo_correlation(
        BatchKind kind, ChangeRunKind runKind, string wireRunKind, string wireBatchKind, string? sessionId)
    {
        using var rig = new Rig();
        var engine = rig.Engine(rig.Log);

        var applied = engine.Apply([Tweak("context", Value("Value"))], Options with { Kind = kind, RunKind = runKind, SessionId = sessionId });

        Assert.Equal(BatchId, applied.BatchId);
        Assert.All(rig.Records, record =>
        {
            Assert.Equal(BatchId, Text(record, "batchId"));
            Assert.Equal(wireBatchKind, Text(record, "batchKind"));
            Assert.Equal(wireRunKind, Text(record, "runKind"));
            Assert.Equal(sessionId, Text(record, "runId"));
        });
        var undoRun = sessionId ?? (kind == BatchKind.Tweaks ? "one-global-undo" : null);
        var undone = engine.Revert(rig.Journal.Load(BatchId)!, new RevertOptions
        {
            SessionUndo = kind != BatchKind.Tweaks,
            RunKind = kind == BatchKind.Tweaks ? ChangeRunKind.Revert : ChangeRunKind.SessionEnd,
            RunId = undoRun,
        });
        Assert.Equal(1, undone.Restored);
        var record = Only(rig, "revert");
        Assert.Equal(BatchId, Text(record, "batchId"));
        Assert.Equal(wireBatchKind, Text(record, "batchKind"));
        Assert.Equal(kind == BatchKind.Tweaks ? "revert" : "sessionEnd", Text(record, "runKind"));
        Assert.Equal(undoRun, Text(record, "runId"));
    }

    private static void AssertEngineException(Rig rig, string runKind)
    {
        var record = Only(rig, "engineException");
        Assert.Equal(BatchId, Text(record, "batchId"));
        Assert.Equal(runKind, Text(record, "runKind"));
        Assert.Equal("failed", Text(record, "status"));
        Assert.False(string.IsNullOrWhiteSpace(Text(record, "message")));
        Assert.Equal(FailureCode, Code(record));
        AssertPrivate(rig);
    }

    private static void AssertPrivate(Rig rig)
    {
        var text = File.ReadAllText(rig.Files.Current);
        foreach (var secret in new[] { "DO_NOT_LOG", "S-1-5-21-987", "secret.ini", "token=", "private@example.invalid", "external stdout" })
            Assert.DoesNotContain(secret, text, StringComparison.Ordinal);
    }

    private static JsonElement Only(Rig rig, string kind, string? tweakId = null) =>
        Assert.Single(rig.Records, record => Text(record, "event") == kind && (tweakId is null || Text(record, "tweakId") == tweakId));

    private static string? Text(JsonElement record, string field) => record.GetProperty(field).GetString();
    private static int? Code(JsonElement record) => record.GetProperty("errorCode").ValueKind == JsonValueKind.Null ? null : record.GetProperty("errorCode").GetInt32();
    private static string PublicJson<T>(T value) => JsonSerializer.Serialize(value, ZeroframeJson.Options);

    private static RegistryOp Value(string name, RegHive hive = RegHive.HKLM) => new()
    {
        Hive = hive, Path = RegistryPath, Name = name, Value = JsonSerializer.SerializeToElement(1),
    };

    private static Tweak Tweak(string name, params Operation[] operations) => new()
    {
        Id = "test." + name, Category = "test", Title = "Change log engine test", Description = "Tests terminal diagnostic outcomes",
        Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = [], EvidenceNote = "Tests fake changes only.",
        UndoNote = "Restores the captured snapshot.", Operations = operations,
    };

    private sealed class Rig : IDisposable
    {
        private readonly TempDatabase _database = new();
        internal Rig(FakePlatform? fake = null)
        {
            Fake = fake ?? new FakePlatform();
            Journal = new SqliteJournalStore(_database.Database);
            Log = Files.Writer(ChangeProcess.Cli, Clock);
        }
        internal ZeroframeDatabase Database => _database.Database;
        internal FakePlatform Fake { get; }
        internal MonotonicClock Clock { get; } = new();
        internal ChangeLogTestFolder Files { get; } = new();
        internal SqliteJournalStore Journal { get; }
        internal JsonChangeLog Log { get; }
        internal JsonElement[] Records => File.Exists(Files.Current) ? ChangeLogWriterTests.ReadRecords(Files.Current) : [];
        internal TweakEngine Engine(IChangeLog? log, IJournalStore? journal = null, RegistryRecorder? recorder = null) =>
            new(Fake.Context, journal ?? Journal, recorder is null ? null : new HandlerSet([recorder]), Clock, changeLog: log);
        public void Dispose()
        {
            try
            {
                Files.Dispose();
            }
            finally
            {
                _database.Dispose();
            }
        }
    }

    private sealed class MonotonicClock : TimeProvider
    {
        private long _timestamp;
        internal DateTimeOffset Now { get; set; } = new(2026, 11, 15, 18, 0, 0, TimeSpan.Zero);
        public override DateTimeOffset GetUtcNow() => Now;
        public override long TimestampFrequency => TimeSpan.TicksPerSecond;
        public override long GetTimestamp() => _timestamp;
        internal void Advance(TimeSpan elapsed)
        {
            _timestamp += elapsed.Ticks;
            Now += elapsed;
        }
    }

    private sealed class Steps : IProgress<ApplyStep>
    {
        internal List<ApplyStep> Values { get; } = [];
        public void Report(ApplyStep value) => Values.Add(value);
    }

    private sealed class RecordingLog(IChangeLog? inner = null) : IChangeLog
    {
        internal int Attempts { get; private set; }
        internal List<ChangeEvent> Values { get; } = [];
        internal ChangeWriteStatus Status { get; set; } = ChangeWriteStatus.Written;
        internal Exception? Failure { get; set; }
        internal Action<ChangeEvent>? Observe { get; init; }
        public ChangeWriteStatus TryWrite(in ChangeEvent value)
        {
            Attempts++;
            Values.Add(value);
            Observe?.Invoke(value);
            if (Failure is { } failure)
                throw failure;
            return inner is null ? Status : inner.TryWrite(in value);
        }
    }

    private sealed class ThrowingJournal(IJournalStore inner) : IJournalStore
    {
        internal IOException? CreateFailure { get; init; }
        internal IOException? SaveFailure { get; init; }
        internal EntryStatus? FailStatus { get; init; }
        public void CreateBatch(JournalBatch batch)
        {
            if (CreateFailure is { } failure)
                throw failure;
            inner.CreateBatch(batch);
        }
        public void SaveEntry(string batchId, JournalEntry entry)
        {
            if (SaveFailure is { } failure && entry.Status == FailStatus)
                throw failure;
            inner.SaveEntry(batchId, entry);
        }
        public JournalBatch? Load(string id) => inner.Load(id);
        public IReadOnlyList<BatchSummary> List() => inner.List();
        public IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null) => inner.ListOf(kind, sessionId);
        public IReadOnlySet<string> SessionClaims() => inner.SessionClaims();
        public bool CanRead => inner.CanRead;
    }

    private sealed class RegistryRecorder(PlatformContext platform) : IOperationHandler, IRecordingHandler
    {
        private readonly IOperationHandler _registry = new RegistryHandler(platform);
        private readonly IOException _failure = new(PrivateDetail, FailureCode);
        internal string? FailCapture { get; init; }
        internal string? FailApply { get; init; }
        internal string? FailRestore { get; set; }
        internal string? SkipCapture { get; init; }
        internal string? SkipApply { get; init; }
        internal HashSet<string> Keep { get; } = new(StringComparer.Ordinal);
        internal List<string> Applied { get; } = [];
        internal List<string> Restored { get; } = [];
        internal Exception? LastApplyFailure { get; private set; }
        internal Action? AfterApply { get; init; }
        internal Action? AfterRestore { get; init; }
        public Type OperationType => typeof(RegistryOp);
        public string Describe(Operation operation) => _registry.Describe(operation);
        public OpEvaluation Evaluate(Operation operation) => _registry.Evaluate(operation);
        public JsonNode? Capture(Operation operation)
        {
            var name = ((RegistryOp)operation).Name;
            if (name == SkipCapture)
                throw new OperationSkippedException(PrivateDetail);
            if (name == FailCapture)
                throw _failure;
            return _registry.Capture(operation);
        }
        void IOperationHandler.Apply(Operation operation) => _registry.Apply(operation);
        void IOperationHandler.Restore(Operation operation, JsonNode? snapshot) => _registry.Restore(operation, snapshot);
        public AppliedChange Apply(Operation operation, JsonNode? captured)
        {
            var name = ((RegistryOp)operation).Name;
            if (name == SkipApply)
                throw new OperationSkippedException(PrivateDetail);
            _registry.Apply(operation);
            Applied.Add(name);
            AfterApply?.Invoke();
            var made = new JsonObject { ["captured"] = captured?.DeepClone(), ["made"] = PrivateDetail };
            if (name == FailApply)
            {
                LastApplyFailure = new RecordedFailureException(PrivateDetail, made);
                throw LastApplyFailure;
            }
            return new AppliedChange(made, false);
        }
        public RestoreOutcome Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
        {
            var name = ((RegistryOp)operation).Name;
            Restored.Add(name);
            if (name == FailRestore)
                throw _failure;
            if (Keep.Contains(name))
                return new RestoreOutcome(Kept: PrivateDetail);
            _registry.Restore(operation, snapshot?["made"] is null ? snapshot : snapshot["captured"]);
            AfterRestore?.Invoke();
            return new RestoreOutcome();
        }
    }
}
