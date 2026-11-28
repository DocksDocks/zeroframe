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

public sealed class DependentUndoTests : IDisposable
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();
    private static readonly ApplyOptions NoRestorePoint = new() { CreateRestorePoint = false };
    private const string RegistryPath = @"SOFTWARE\DependentUndoTests";
    private readonly TempDatabase _database = new();
    private readonly SqliteJournalStore _journal;

    public DependentUndoTests() => _journal = new SqliteJournalStore(_database.Database);

    public void Dispose() => _database.Dispose();

    [Theory]
    [InlineData("apps.maps", "services.maps-broker")]
    [InlineData("apps.gamebar", "gamebar.protocol-popups")]
    [InlineData("apps.onedrive-new-users", "apps.onedrive-app")]
    [InlineData("power.plan", "power.plan-always")]
    [InlineData("power.fast-startup-off", "power.hibernation-off")]
    public void Targeted_undo_restores_each_real_catalog_pair_dependent_first(string prerequisiteId, string dependentId)
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        var beforeApply = fake.Dump();
        var engine = new TweakEngine(fake.Context, _journal);
        var prerequisite = Catalog.Find(prerequisiteId)!;
        var dependent = Catalog.Find(dependentId)!;
        Assert.Contains(prerequisiteId, dependent.DependsOn);
        var applied = engine.Apply([prerequisite, dependent], NoRestorePoint);
        Assert.All(applied.Tweaks, tweak => Assert.Null(tweak.Error));
        var batch = _journal.Load(applied.BatchId!)!;
        Assert.Contains(batch.Entries, entry => entry.TweakId == prerequisiteId && entry.NeedsUndo);
        Assert.Contains(batch.Entries, entry => entry.TweakId == dependentId && entry.NeedsUndo);
        var requested = Ids(prerequisiteId);
        var beforePreview = fake.Dump();

        Assert.Equal([dependentId], engine.DependentUndoIds(batch, requested));
        Assert.Equal(beforePreview, fake.Dump());
        Assert.Equal([prerequisiteId], requested);
        var messages = new List<string>();
        var result = engine.Revert(batch, requested, messages.Add);

        Assert.Empty(result.Errors);
        Assert.Equal([dependentId], result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal(batch.Entries.Count, result.Restored);
        Assert.All(_journal.Load(batch.Id)!.Entries, entry => Assert.Equal(EntryStatus.Reverted, entry.Status));
        Assert.Equal(batch.Entries.AsEnumerable().Reverse().Select(entry => "  Undo " + entry.Description),
            messages.Where(message => message.StartsWith("  Undo ", StringComparison.Ordinal)));
        Assert.Equal(beforeApply, fake.Dump());
        if (dependentId == "apps.onedrive-app")
        {
            // The fake completes the next sign-in immediately, restoring the captured installation and startup entries.
            Assert.Equal(1, fake.OneDrive.Uninstalls);
            Assert.Equal(TweakState.NotApplied, engine.Evaluate(dependent).State);
        }
    }

    [Fact]
    public void Transitive_dependents_are_found_through_catalog_nodes_with_no_journal_entry()
    {
        var root = Tweak("root", Value("Root"));
        var middle = Tweak("middle", Value("Middle"), root.Id);
        var leaf = Tweak("leaf", Value("Leaf"), middle.Id);
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, RegistryPath, "Middle", RegValue.Dword(1));
        var engine = Engine(fake, [root, middle, leaf]);
        var batch = Apply(engine, [root, middle, leaf]);
        Assert.DoesNotContain(batch.Entries, entry => entry.TweakId == middle.Id);

        Assert.Equal([leaf.Id], engine.DependentUndoIds(batch, Ids(root.Id)));
        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Empty(result.Errors);
        Assert.Equal([leaf.Id], result.SucceededDependents);
        Assert.Null(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Leaf"));
        Assert.Null(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Root"));
        Assert.True(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Middle")!.SameAs(RegValue.Dword(1)));
    }

    [Fact]
    public void Targeted_undo_orders_dependents_before_prerequisites_even_when_journal_order_differs()
    {
        var root = Tweak("root", Value("Root"));
        var middle = Tweak("middle", Value("Middle"), root.Id);
        var leaf = Tweak("leaf", Value("Leaf"), middle.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        var engine = Engine(fake, [root, middle, leaf], handler);
        // A prerequisite can gain an entry after a dependent when an existing batch is extended.
        var batch = Apply(engine, [leaf, middle, root]);

        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Empty(result.Errors);
        Assert.Equal(["Leaf", "Middle", "Root"], handler.Attempts);
        Assert.Equal(new[] { leaf.Id, middle.Id }.Order(StringComparer.Ordinal), result.SucceededDependents.Order(StringComparer.Ordinal));
        Assert.All(batch.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Fact]
    public void Preview_returns_only_auto_added_pending_ids_once_and_does_not_mutate_the_batch()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("First"), root.Id) with { Operations = [Value("First"), Value("Second")] };
        var unrelated = Tweak("unrelated", Value("Unrelated"));
        var fake = new FakePlatform();
        var engine = Engine(fake, [root, dependent, unrelated]);
        var batch = Apply(engine, [root, dependent, unrelated]);
        var entries = batch.Entries.Where(entry => entry.TweakId == dependent.Id).ToArray();
        entries[0].Status = EntryStatus.Pending;
        entries[1].Status = EntryStatus.RevertFailed;
        var statuses = batch.Entries.Select(entry => entry.Status).ToArray();

        Assert.Equal([dependent.Id], engine.DependentUndoIds(batch, Ids(root.Id)));
        Assert.Empty(engine.DependentUndoIds(batch, Ids(root.Id, dependent.Id)));
        Assert.Empty(engine.DependentUndoIds(batch, Ids(dependent.Id)));
        Assert.Empty(engine.DependentUndoIds(batch, Ids("test.unknown")));
        Assert.Empty(engine.DependentUndoIds(batch, Ids()));
        Assert.Equal(statuses, batch.Entries.Select(entry => entry.Status));
    }

    [Theory]
    [InlineData(EntryStatus.Reverted)]
    [InlineData(EntryStatus.RolledBack)]
    [InlineData(EntryStatus.Failed)]
    public void Completed_or_unmade_dependent_entries_are_not_added(EntryStatus status)
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var engine = Engine(fake, [root, dependent]);
        var batch = Apply(engine, [root, dependent]);
        var entry = batch.Entries.Single(entry => entry.TweakId == dependent.Id);
        entry.Status = status;
        _journal.SaveEntry(batch.Id, entry);

        Assert.Empty(engine.DependentUndoIds(batch, Ids(root.Id)));
        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Empty(result.Errors);
        Assert.Equal(1, result.Restored);
        Assert.Empty(result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal(status, _journal.Load(batch.Id)!.Entries.Single(entry => entry.TweakId == dependent.Id).Status);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void A_failed_or_partially_restored_dependent_blocks_its_prerequisite_and_can_be_retried(bool partial)
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("First"), root.Id) with { Operations = [Value("First"), Value("Second")] };
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, RegistryPath, "Root", RegValue.Dword(37));
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("First");
        if (!partial)
            handler.Failures.Add("Second");
        var engine = Engine(fake, [root, dependent], handler);
        var batch = Apply(engine, [root, dependent]);
        var rootEntry = batch.Entries.Single(entry => entry.TweakId == root.Id);
        var captured = rootEntry.Snapshot!.ToJsonString();

        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Empty(result.SucceededDependents);
        Assert.Equal([dependent.Id], result.FailedDependents);
        Assert.Equal(partial ? 1 : 0, result.Restored);
        Assert.Equal(partial ? 2 : 3, result.Errors.Count);
        Assert.Contains(result.Errors, error => error.Contains(dependent.Id, StringComparison.Ordinal) && error.Contains("still need undo", StringComparison.Ordinal));
        Assert.Equal(["Second", "First"], handler.Attempts);
        Assert.True(rootEntry.NeedsUndo);
        Assert.Equal(captured, _journal.Load(batch.Id)!.Entries.Single(entry => entry.TweakId == root.Id).Snapshot!.ToJsonString());
        Assert.True(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Root")!.SameAs(RegValue.Dword(1)));
        handler.Failures.Clear();
        handler.Attempts.Clear();

        var retry = engine.Revert(_journal.Load(batch.Id)!, Ids(root.Id));

        Assert.Empty(retry.Errors);
        Assert.Equal([dependent.Id], retry.SucceededDependents);
        Assert.Empty(retry.FailedDependents);
        Assert.Equal(partial ? new[] { "First", "Root" } : ["Second", "First", "Root"], handler.Attempts);
        Assert.True(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Root")!.SameAs(RegValue.Dword(37)));
        Assert.All(_journal.Load(batch.Id)!.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Fact]
    public void A_transitive_failure_blocks_prerequisites_even_through_an_absent_intermediate_entry()
    {
        var root = Tweak("root", Value("Root"));
        var middle = Tweak("middle", Value("Middle"), root.Id);
        var leaf = Tweak("leaf", Value("Leaf"), middle.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("Leaf");
        var engine = Engine(fake, [root, middle, leaf], handler);
        var batch = Apply(engine, [root, leaf]);

        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Equal([leaf.Id], result.FailedDependents);
        Assert.Empty(result.SucceededDependents);
        Assert.Equal(["Leaf"], handler.Attempts);
        Assert.All(batch.Entries, entry => Assert.Equal(EntryStatus.RevertFailed, entry.Status));
        Assert.Equal(2, result.Errors.Count);
    }

    [Fact]
    public void Successful_and_failed_dependents_are_reported_separately()
    {
        var root = Tweak("root", Value("Root"));
        var success = Tweak("success", Value("Success"), root.Id);
        var failure = Tweak("failure", Value("Failure"), root.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("Failure");
        var engine = Engine(fake, [root, success, failure], handler);
        var batch = Apply(engine, [root, success, failure]);

        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Equal([success.Id], result.SucceededDependents);
        Assert.Equal([failure.Id], result.FailedDependents);
        Assert.Equal(1, result.Restored);
        Assert.True(batch.Entries.Single(entry => entry.TweakId == root.Id).NeedsUndo);
        Assert.False(batch.Entries.Single(entry => entry.TweakId == success.Id).NeedsUndo);
    }

    [Fact]
    public void Explicitly_selected_dependents_still_protect_prerequisites_but_are_not_reported_as_auto_added()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("Dependent");
        var engine = Engine(fake, [root, dependent], handler);
        var batch = Apply(engine, [root, dependent]);

        var result = engine.Revert(batch, Ids(root.Id, dependent.Id));

        Assert.Equal(0, result.Restored);
        Assert.Equal(2, result.Errors.Count);
        Assert.Empty(result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal(["Dependent"], handler.Attempts);
    }

    [Fact]
    public void A_dependent_left_for_another_account_blocks_the_machine_prerequisite()
    {
        const string ownerSid = "S-1-5-21-1-2-3-1001";
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent") with { Hive = RegHive.HKCU }, root.Id) with { Scope = TweakScope.User };
        var fake = new FakePlatform();
        var catalog = new TweakCatalog([root, dependent]);
        var owner = new TweakEngine(fake.Context, _journal, catalog: catalog) { ProfileSid = ownerSid };
        var applied = owner.Apply([root, dependent], NoRestorePoint with { UserSid = ownerSid });
        var other = new TweakEngine(fake.Context, _journal, catalog: catalog) { ProfileSid = "S-1-5-21-1-2-3-500" };

        var result = other.Revert(_journal.Load(applied.BatchId!)!, Ids(root.Id));

        Assert.Equal([dependent.Id], result.FailedDependents);
        Assert.Empty(result.SucceededDependents);
        Assert.Equal(dependent.Id, Assert.Single(result.OtherAccounts).TweakId);
        Assert.Single(result.Errors);
        Assert.Equal(0, result.Restored);
        Assert.All(_journal.Load(applied.BatchId!)!.Entries, entry => Assert.True(entry.NeedsUndo));
        var retry = owner.Revert(_journal.Load(applied.BatchId!)!, Ids(root.Id));
        Assert.Empty(retry.Errors);
        Assert.Empty(retry.OtherAccounts);
        Assert.Equal([dependent.Id], retry.SucceededDependents);
        Assert.Equal(2, retry.Restored);
    }

    [Fact]
    public void A_session_held_power_dependent_keeps_the_plan_until_the_game_closes()
    {
        var fake = FakePlatform.FreshInstall(Catalog);
        fake.Power.Active = PowerSchemes.HighPerformance;
        var engine = new TweakEngine(fake.Context, _journal);
        var plan = Catalog.Find("power.plan")!;
        var always = Catalog.Find("power.plan-always")!;
        var batch = Apply(engine, [plan, always]);
        var scheme = Assert.IsType<PowerActiveOp>(always.Operations[0]).Scheme;
        TestSessions.Open(_database.Database, "dependent-held", SessionResources.Keys(always.Operations[0]).ToArray());

        var result = engine.Revert(batch, Ids(plan.Id));

        Assert.Equal([always.Id], result.FailedDependents);
        Assert.Empty(result.SucceededDependents);
        Assert.Equal(0, result.Restored);
        Assert.Contains(result.Errors, error => error.Contains("Close the game first", StringComparison.Ordinal));
        Assert.Equal(scheme, fake.Power.Active);
        Assert.True(fake.Power.SchemeExists(scheme));
        Assert.All(_journal.Load(batch.Id)!.Entries, entry => Assert.True(entry.NeedsUndo));
        TestSessions.End(_database.Database, "dependent-held");

        var retry = engine.Revert(_journal.Load(batch.Id)!, Ids(plan.Id));

        Assert.Empty(retry.Errors);
        Assert.Equal([always.Id], retry.SucceededDependents);
        Assert.Equal(PowerSchemes.HighPerformance, fake.Power.Active);
        Assert.False(fake.Power.SchemeExists(scheme));
    }

    [Fact]
    public void A_kept_dependent_is_completed_without_claiming_its_snapshot_was_restored()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Keep.Add("Dependent");
        var engine = Engine(fake, [root, dependent], handler);
        var batch = Apply(engine, [root, dependent]);

        var result = engine.Revert(batch, Ids(root.Id));

        Assert.Equal([dependent.Id], result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Empty(result.Errors);
        Assert.Equal(1, result.Restored);
        Assert.Contains("Kept by the handler", Assert.Single(result.Kept));
        Assert.True(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Dependent")!.SameAs(RegValue.Dword(1)));
        Assert.All(batch.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Fact]
    public void A_deadline_reports_a_partially_finished_dependent_as_failed_without_touching_the_prerequisite()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("First"), root.Id) with { Operations = [Value("First"), Value("Second")] };
        var fake = new FakePlatform();
        var clock = new FakeClock();
        var handler = new UndoHandler(fake.Context) { AfterRestore = () => clock.Advance(TimeSpan.FromSeconds(1)) };
        var engine = Engine(fake, [root, dependent], handler, clock);
        var batch = Apply(engine, [root, dependent]);

        var result = engine.Revert(batch, new RevertOptions { TweakIds = Ids(root.Id), Deadline = clock.GetUtcNow() + TimeSpan.FromSeconds(1) });

        Assert.Empty(result.Errors);
        Assert.Empty(result.SucceededDependents);
        Assert.Equal([dependent.Id], result.FailedDependents);
        Assert.Equal((1, 2), (result.Restored, result.NotReached));
        Assert.Equal(["Second"], handler.Attempts);
        Assert.Equal(EntryStatus.Applied, batch.Entries.Single(entry => entry.TweakId == root.Id).Status);
        var retry = engine.Revert(_journal.Load(batch.Id)!, Ids(root.Id));
        Assert.Empty(retry.Errors);
        Assert.Equal([dependent.Id], retry.SucceededDependents);
    }

    [Fact]
    public void A_completed_dependent_stays_successful_when_the_deadline_prevents_its_prerequisite()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var clock = new FakeClock();
        var handler = new UndoHandler(fake.Context) { AfterRestore = () => clock.Advance(TimeSpan.FromSeconds(1)) };
        var engine = Engine(fake, [root, dependent], handler, clock);
        var batch = Apply(engine, [root, dependent]);

        var result = engine.Revert(batch, new RevertOptions { TweakIds = Ids(root.Id), Deadline = clock.GetUtcNow() + TimeSpan.FromSeconds(1) });

        Assert.Equal([dependent.Id], result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal((1, 1), (result.Restored, result.NotReached));
        Assert.True(batch.Entries.Single(entry => entry.TweakId == root.Id).NeedsUndo);
    }

    [Fact]
    public void Requesting_an_already_undone_prerequisite_retries_the_only_remaining_dependent()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("Dependent");
        var engine = Engine(fake, [root, dependent], handler);
        var batch = Apply(engine, [root, dependent]);
        // A whole-batch undo retains its old behavior: a failed dependent doesn't hold back the prerequisite.
        var first = engine.Revert(batch);
        Assert.Equal(1, first.Restored);
        Assert.True(_journal.Load(batch.Id)!.Entries.Single(entry => entry.TweakId == dependent.Id).NeedsUndo);
        handler.Failures.Clear();
        handler.Attempts.Clear();
        var retryBatch = _journal.Load(batch.Id)!;

        Assert.Equal([dependent.Id], engine.DependentUndoIds(retryBatch, Ids(root.Id)));
        var retry = engine.Revert(retryBatch, Ids(root.Id));

        Assert.Empty(retry.Errors);
        Assert.Equal([dependent.Id], retry.SucceededDependents);
        Assert.Equal(["Dependent"], handler.Attempts);
        Assert.All(_journal.Load(batch.Id)!.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Fact]
    public void Targeted_undo_never_touches_dependents_from_another_batch_or_unrelated_tweaks()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var unrelated = Tweak("unrelated", Value("Unrelated"));
        var fake = new FakePlatform();
        var engine = Engine(fake, [root, dependent, unrelated]);
        var first = Apply(engine, [dependent]);
        var second = Apply(engine, [root, unrelated]);

        Assert.Empty(engine.DependentUndoIds(second, Ids(root.Id)));
        var result = engine.Revert(second, Ids(root.Id));

        Assert.Empty(result.Errors);
        Assert.Empty(result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.True(Assert.Single(_journal.Load(first.Id)!.Entries).NeedsUndo);
        Assert.True(_journal.Load(second.Id)!.Entries.Single(entry => entry.TweakId == unrelated.Id).NeedsUndo);
        Assert.NotNull(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Dependent"));
        Assert.NotNull(fake.Registry.Get(RegHive.HKLM, RegistryPath, "Unrelated"));
    }

    [Theory]
    [InlineData(BatchKind.Session)]
    [InlineData(BatchKind.Probe)]
    public void Session_and_probe_targeted_undo_never_expand_or_guard_dependencies(BatchKind kind)
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var engine = Engine(fake, [root, dependent]);
        var applied = engine.Apply([root, dependent], NoRestorePoint with { Kind = kind, SessionId = kind == BatchKind.Session ? "owned-session" : null });
        var batch = _journal.Load(applied.BatchId!)!;

        Assert.Empty(engine.DependentUndoIds(batch, Ids(root.Id)));
        Assert.Throws<InvalidOperationException>(() => engine.Revert(batch, Ids(root.Id)));
        var result = engine.Revert(batch, new RevertOptions { TweakIds = Ids(root.Id), SessionUndo = true });

        Assert.Empty(result.Errors);
        Assert.Empty(result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.Equal(1, result.Restored);
        Assert.True(batch.Entries.Single(entry => entry.TweakId == dependent.Id).NeedsUndo);
    }

    [Fact]
    public void Whole_batch_undo_preserves_reverse_journal_order_and_does_not_report_auto_added_ids()
    {
        var root = Tweak("root", Value("Root"));
        var dependent = Tweak("dependent", Value("Dependent"), root.Id);
        var fake = new FakePlatform();
        var handler = new UndoHandler(fake.Context);
        handler.Failures.Add("Dependent");
        var engine = Engine(fake, [root, dependent], handler);
        var batch = Apply(engine, [dependent, root]);

        Assert.Empty(engine.DependentUndoIds(batch, null));
        var result = engine.Revert(batch);

        Assert.Equal(["Root", "Dependent"], handler.Attempts);
        Assert.Equal(1, result.Restored);
        Assert.Single(result.Errors);
        Assert.Empty(result.SucceededDependents);
        Assert.Empty(result.FailedDependents);
        Assert.False(batch.Entries.Single(entry => entry.TweakId == root.Id).NeedsUndo);
        Assert.True(batch.Entries.Single(entry => entry.TweakId == dependent.Id).NeedsUndo);
    }

    private TweakEngine Engine(FakePlatform fake, IReadOnlyList<Tweak> tweaks, UndoHandler? handler = null, TimeProvider? time = null) =>
        new(fake.Context, _journal, handler is null ? null : new HandlerSet([handler]), time, new TweakCatalog(tweaks));

    private JournalBatch Apply(TweakEngine engine, IReadOnlyList<Tweak> tweaks)
    {
        var applied = engine.Apply(tweaks, NoRestorePoint);
        Assert.All(applied.Tweaks, tweak => Assert.Null(tweak.Error));
        return _journal.Load(applied.BatchId!)!;
    }

    private static HashSet<string> Ids(params string[] ids) => new(ids, StringComparer.Ordinal);

    private static RegistryOp Value(string name) => new()
    {
        Hive = RegHive.HKLM, Path = RegistryPath, Name = name, Value = JsonSerializer.SerializeToElement(1),
    };

    private static Tweak Tweak(string name, Operation operation, params string[] dependsOn) => new()
    {
        Id = "test." + name, Category = "test", Title = "Dependent undo test", Description = "Tests snapshot undo",
        Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = [], DependsOn = dependsOn,
        EvidenceNote = "Tests dependency ordering.", UndoNote = "Restores its snapshot.", Operations = [operation],
    };

    private sealed class UndoHandler(PlatformContext platform) : IOperationHandler, IRecordingHandler
    {
        private readonly IOperationHandler _registry = new RegistryHandler(platform);

        public HashSet<string> Failures { get; } = new(StringComparer.Ordinal);
        public HashSet<string> Keep { get; } = new(StringComparer.Ordinal);
        public List<string> Attempts { get; } = [];
        public Action? AfterRestore { get; init; }
        public Type OperationType => typeof(RegistryOp);

        public string Describe(Operation op) => _registry.Describe(op);
        public OpEvaluation Evaluate(Operation op) => _registry.Evaluate(op);
        public JsonNode? Capture(Operation op) => _registry.Capture(op);
        public void Apply(Operation op) => _registry.Apply(op);
        public void Restore(Operation op, JsonNode? snapshot) => _registry.Restore(op, snapshot);
        public AppliedChange Apply(Operation op, JsonNode? captured)
        {
            _registry.Apply(op);
            return new AppliedChange(captured, false);
        }

        RestoreOutcome IRecordingHandler.Restore(Operation op, JsonNode? snapshot, RestoreCheckpoint checkpoint)
        {
            var name = ((RegistryOp)op).Name;
            Attempts.Add(name);
            if (Failures.Contains(name))
                throw new IOException("The device could not restore " + name + ".");
            if (Keep.Contains(name))
                return new RestoreOutcome(Kept: "Kept by the handler");
            _registry.Restore(op, snapshot);
            AfterRestore?.Invoke();
            return new RestoreOutcome();
        }
    }
}
