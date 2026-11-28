using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>The operations only game sessions make, each undone when the game closes. Everything here runs on fakes.</summary>
public class SessionOperationTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    [Fact]
    public void A_session_stops_a_running_service_and_its_dependents_without_touching_its_start_type()
    {
        var fake = new FakePlatform();
        fake.Services.State["Tailscale"] = new(ServiceStart.Automatic, Running: true);
        fake.Services.State["TailscaleHelper"] = new(ServiceStart.Manual, Running: true);
        fake.Services.Dependents["Tailscale"] = ["TailscaleHelper"];
        IOperationHandler handler = new ServiceStopHandler(fake.Context);
        var op = new ServiceStopOp { Name = "Tailscale" };
        var before = fake.Dump();

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        var snapshot = handler.Capture(op);
        handler.Apply(op);

        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);
        Assert.False(fake.Services.State["Tailscale"].Running);
        Assert.False(fake.Services.State["TailscaleHelper"].Running);
        handler.Restore(op, snapshot);
        Assert.Equal(before, fake.Dump());
        Assert.Equal(0, fake.Services.SetStartCalls);
    }

    [Fact]
    public void A_stopped_or_missing_service_needs_nothing_and_undo_starts_only_one_that_ran()
    {
        var fake = new FakePlatform();
        IOperationHandler handler = new ServiceStopHandler(fake.Context);
        var op = new ServiceStopOp { Name = "Parsec" };

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(op).Status);
        // Parsec on this PC: disabled and stopped, so the session has nothing to do.
        fake.Services.State["Parsec"] = new(ServiceStart.Disabled, Running: false);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);
        var stopped = handler.Capture(op);
        handler.Restore(op, stopped);
        Assert.False(fake.Services.State["Parsec"].Running);
        // A boot or system driver isn't a service a session stops.
        fake.Services.State["Parsec"] = new(null, Running: true);
        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(op).Status);
        Assert.Equal(0, fake.Services.SetStartCalls);
    }

    [Fact]
    public void Undo_leaves_a_service_the_user_started_again_or_disabled_during_the_session()
    {
        var fake = new FakePlatform();
        fake.Services.State["Tailscale"] = new(ServiceStart.Automatic, Running: true);
        IOperationHandler handler = new ServiceStopHandler(fake.Context);
        var op = new ServiceStopOp { Name = "Tailscale" };
        var snapshot = handler.Capture(op);
        handler.Apply(op);

        // Disabled in Services while the game ran: it can't start, and the user meant it.
        fake.Services.SetStart("Tailscale", ServiceStart.Disabled);
        handler.Restore(op, snapshot);
        Assert.False(fake.Services.State["Tailscale"].Running);

        // Started again by the Tailscale app: nothing to do.
        fake.Services.State["Tailscale"] = new(ServiceStart.Automatic, Running: true);
        handler.Restore(op, snapshot);
        Assert.True(fake.Services.State["Tailscale"].Running);
    }

    private static readonly PnpDeviceOp ParsecDisplay = new() { HardwareId = @"Root\Parsec\VDA", ClassGuid = Guardrails.DisplayClass };

    [Fact]
    public void A_session_turns_off_only_the_devices_that_were_on_and_turns_them_on_again()
    {
        var fake = new FakePlatform();
        // Parsec's virtual display as on this PC, a second one already off, and another display that only shares the class.
        fake.DeviceControl.Add(@"ROOT\DISPLAY\0000", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        fake.DeviceControl.Add(@"ROOT\DISPLAY\0001", Guardrails.DisplayClass, @"Root\Parsec\VDA").Problem = DeviceNodeState.DisabledProblem;
        fake.DeviceControl.Add(@"PCI\VEN_10DE&DEV_2684\4&1", Guardrails.DisplayClass, @"PCI\VEN_10DE&DEV_2684");
        IOperationHandler handler = new PnpDeviceHandler(fake.Context);
        var before = fake.Dump();

        Assert.Equal(OpStatus.Pending, handler.Evaluate(ParsecDisplay).Status);
        var snapshot = handler.Capture(ParsecDisplay);
        handler.Apply(ParsecDisplay);

        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(ParsecDisplay).Status);
        Assert.Equal(1, fake.DeviceControl.Disables);
        Assert.Null(fake.DeviceControl.Devices[2].Problem);
        handler.Restore(ParsecDisplay, snapshot);
        Assert.Equal(before, fake.Dump());
        // The one off before the session stays off.
        Assert.Equal(1, fake.DeviceControl.Enables);
    }

    [Fact]
    public void A_device_Windows_didnt_turn_off_or_on_fails_and_one_turned_on_already_is_left()
    {
        var fake = new FakePlatform();
        IOperationHandler handler = new PnpDeviceHandler(fake.Context);
        Assert.Equal("Not on this PC", handler.Evaluate(ParsecDisplay).Note);

        fake.DeviceControl.Add(@"ROOT\DISPLAY\0000", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        var snapshot = handler.Capture(ParsecDisplay);
        // A driver that vetoes: cfgmgr32 reports success, and the device stays on.
        fake.DeviceControl.Ignore = true;
        Assert.Equal(@"Windows didn't turn off ROOT\DISPLAY\0000.", Assert.Throws<InvalidOperationException>(() => handler.Apply(ParsecDisplay)).Message);
        fake.DeviceControl.Ignore = false;
        handler.Apply(ParsecDisplay);
        fake.DeviceControl.Ignore = true;
        Assert.Equal(@"Windows didn't turn on ROOT\DISPLAY\0000 again.", Assert.Throws<InvalidOperationException>(() => handler.Restore(ParsecDisplay, snapshot)).Message);
        fake.DeviceControl.Ignore = false;

        // Without admin, Windows refuses.
        fake.DeviceControl.Failure = new UnauthorizedAccessException("Windows refused to turn on ROOT\\DISPLAY\\0000: that needs admin.");
        Assert.Throws<UnauthorizedAccessException>(() => handler.Restore(ParsecDisplay, snapshot));
        fake.DeviceControl.Failure = null;
        // Turned on in Device Manager during the session: nothing to do.
        fake.DeviceControl.Devices[0].Problem = null;
        var enables = fake.DeviceControl.Enables;
        handler.Restore(ParsecDisplay, snapshot);
        Assert.Equal(enables, fake.DeviceControl.Enables);
    }

    [Fact]
    public void Session_undo_turns_on_a_device_nobody_touched_when_the_user_turned_another_on()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        // Parsec's virtual display installed twice: the session turns off both.
        fake.DeviceControl.Add(@"ROOT\DISPLAY\0000", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        fake.DeviceControl.Add(@"ROOT\DISPLAY\0001", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal);
        var before = fake.Dump();
        var applied = engine.Apply([SessionTweak(ParsecDisplay)], InSession);
        Assert.All(fake.DeviceControl.Devices, d => Assert.Equal(DeviceNodeState.DisabledProblem, d.Problem));
        // Turned on again in Device Manager during the game.
        fake.DeviceControl.Devices[0].Problem = null;

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Equal((1, 0), (reverted.Restored, reverted.Kept.Count));
        Assert.Equal(before, fake.Dump());
        Assert.Equal(1, fake.DeviceControl.Enables);

        // Once every device the session turned off is on again, nothing is ours to undo.
        applied = engine.Apply([SessionTweak(ParsecDisplay)], InSession);
        foreach (var device in fake.DeviceControl.Devices)
            device.Problem = null;
        reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });
        Assert.Equal((0, 1), (reverted.Restored, reverted.Kept.Count));
    }

    [Fact]
    public void A_session_never_disables_a_device_across_a_restart() =>
        // CM_DISABLE_PERSIST is 0x8; without it Windows enables the device again at the next restart.
        Assert.Equal(0x4u, Platform.Windows.WindowsDeviceControl.DisableFlags);

    private const string WindowsUpdatePolicy = UpdatePauseHandler.PolicyKey;

    /// <summary>The PC's clock at 01:30 UTC on Oct 31, which is still Oct 30 where the user is (UTC-3).</summary>
    private static FakeClock EveningOfOct30() => new(new DateTimeOffset(2026, 10, 31, 1, 30, 0, TimeSpan.Zero))
    {
        Zone = TimeZoneInfo.CreateCustomTimeZone("Test UTC-3", TimeSpan.FromHours(-3), "Test UTC-3", "Test UTC-3"),
    };

    private static Tweak SessionTweak(Operation op) => new()
    {
        Id = "session.valorant.test", Category = "session", Title = "t", Description = "d", Evidence = Evidence.Recommended, Tier = Tier.Safe,
        Scope = TweakScope.Session, Profiles = [], EvidenceNote = "e", UndoNote = "u", Operations = [op],
    };

    private static ApplyOptions InSession => new() { CreateRestorePoint = false, RequireRestorePoint = false, Kind = BatchKind.Session, SessionId = "s1" };

    private static RegValue? Pause(FakePlatform fake, string name) => fake.Registry.Get(RegHive.HKLM, WindowsUpdatePolicy, name);

    /// <summary>The value's text when it is a REG_SZ, as the Policy CSP's date is.</summary>
    private static string? Text(FakePlatform fake, string name) => Pause(fake, name) is { Kind: RegKind.String } value ? (string)value.ToNative() : null;

    [Fact]
    public void A_session_pauses_both_kinds_of_updates_from_todays_local_date_and_undo_takes_both_back()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        fake.Registry.CreateKey(RegHive.HKLM, @"SOFTWARE\Policies\Microsoft");
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: EveningOfOct30());
        var before = fake.Dump();

        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);

        Assert.Equal("2026-10-30", Text(fake, UpdatePauseHandler.QualityValue));
        Assert.Equal("2026-10-30", Text(fake, UpdatePauseHandler.FeatureValue));
        var snapshot = journal.Load(applied.BatchId!)!.Entries.Single().Snapshot.Deserialize<UpdatePauseSnapshot>(ZeroframeJson.Options)!;
        Assert.Equal([new PauseValue(UpdatePauseHandler.QualityValue, false, "2026-10-30", "2026-10-30"),
            new PauseValue(UpdatePauseHandler.FeatureValue, false, "2026-10-30", "2026-10-30")], snapshot.Values);
        Assert.Equal(@"SOFTWARE\Policies\Microsoft", snapshot.Ancestor);
        // Undo deletes the values and the keys the pause made: Windows' own policy key stays.
        Assert.Empty(engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true }).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_pause_someone_else_set_is_never_overwritten_or_removed()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        // The user's own pause of quality updates from Settings' policy, and another Windows Update policy in the key.
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, UpdatePauseHandler.QualityValue, RegValue.String("2026-10-20"));
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, "SetActiveHours", RegValue.Dword(1));
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: EveningOfOct30());
        var before = fake.Dump();

        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);

        Assert.Equal("2026-10-20", Text(fake, UpdatePauseHandler.QualityValue));
        Assert.Equal("2026-10-30", Text(fake, UpdatePauseHandler.FeatureValue));
        Assert.Empty(engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true }).Errors);
        Assert.Equal(before, fake.Dump());
        // Both set by someone else: in place, so a session has nothing to write.
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, UpdatePauseHandler.FeatureValue, RegValue.String("2026-10-21"));
        Assert.Null(engine.Apply([SessionTweak(new UpdatePauseOp())], InSession).BatchId);
    }

    [Fact]
    public void Undo_leaves_a_pause_date_that_changed_during_the_session()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: EveningOfOct30());
        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);
        // An administrator moved the feature pause during the game.
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, UpdatePauseHandler.FeatureValue, RegValue.String("2026-11-02"));

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true });

        Assert.Null(Pause(fake, UpdatePauseHandler.QualityValue));
        Assert.Equal("2026-11-02", Text(fake, UpdatePauseHandler.FeatureValue));
        Assert.EndsWith($"{UpdatePauseHandler.FeatureValue} changed since; left as it is.", Assert.Single(reverted.Kept));
        // The key holds a value now, so it stays.
        Assert.True(fake.Registry.KeyExists(RegHive.HKLM, WindowsUpdatePolicy));
    }

    [Fact]
    public void A_pause_that_outlives_midnight_stays_in_place_and_ours()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var clock = EveningOfOct30();
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: clock);
        var handler = new UpdatePauseHandler(fake.Context, clock);
        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);
        var entry = journal.Load(applied.BatchId!)!.Entries.Single();

        clock.Advance(TimeSpan.FromHours(3));

        // Oct 31 now: the date written yesterday still counts, and a second batch of the session writes nothing.
        Assert.Equal(OpStatus.Satisfied, ((IOperationHandler)handler).Evaluate(entry.Operation).Status);
        Assert.True(handler.IsStillOurs(entry.Operation, entry.Snapshot));
        Assert.Null(engine.Apply([SessionTweak(new UpdatePauseOp())], InSession).BatchId);
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, UpdatePauseHandler.QualityValue, RegValue.Dword(1));
        fake.Registry.Set(RegHive.HKLM, WindowsUpdatePolicy, UpdatePauseHandler.FeatureValue, RegValue.String("2026-10-31"));
        Assert.False(handler.IsStillOurs(entry.Operation, entry.Snapshot));
    }

    [Fact]
    public void Undo_takes_back_a_pause_written_by_an_apply_that_died_before_it_was_journaled()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var clock = EveningOfOct30();
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: clock);
        IOperationHandler handler = new UpdatePauseHandler(fake.Context, clock);
        var before = fake.Dump();
        var captured = handler.Capture(new UpdatePauseOp());
        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);
        // The service was killed after the dates were written and before the entry was saved as Applied: the journal
        // holds Capture's snapshot, Pending.
        var batch = journal.Load(applied.BatchId!)!;
        var entry = batch.Entries.Single();
        entry.Status = EntryStatus.Pending;
        entry.Snapshot = captured;
        journal.SaveEntry(batch.Id, entry);

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Equal((1, 0), (reverted.Restored, reverted.Kept.Count));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_pause_captured_before_midnight_writes_the_date_it_captured()
    {
        var fake = new FakePlatform();
        var clock = EveningOfOct30();
        var handler = new UpdatePauseHandler(fake.Context, clock);
        var captured = ((IOperationHandler)handler).Capture(new UpdatePauseOp());

        clock.Advance(TimeSpan.FromHours(3));
        var made = ((IRecordingHandler)handler).Apply(new UpdatePauseOp(), captured);

        Assert.Equal("2026-10-30", Text(fake, UpdatePauseHandler.QualityValue));
        Assert.Equal("2026-10-30", Text(fake, UpdatePauseHandler.FeatureValue));
        Assert.All(made.Snapshot.Deserialize<UpdatePauseSnapshot>(ZeroframeJson.Options)!.Values, v => Assert.Equal("2026-10-30", v.Written));
    }

    [Fact]
    public void A_session_claims_the_pause_values_a_registry_tweak_would_change()
    {
        var keys = Sessions.SessionResources.Keys(new UpdatePauseOp());
        var tweak = new RegistryOp { Hive = RegHive.HKLM, Path = WindowsUpdatePolicy, Name = UpdatePauseHandler.FeatureValue, Delete = true };

        Assert.Equal(2, keys.Count);
        Assert.True(keys.Overlaps(Sessions.SessionResources.Keys(tweak)));
        Assert.Single(Sessions.SessionResources.Keys(new UpdatePauseOp { Quality = false }));
    }

    [Fact]
    public void A_power_setting_claims_only_the_sides_it_sets()
    {
        var both = new PowerSettingOp
        {
            Scheme = PowerSchemes.Balanced, Subgroup = PowerSettings.ProcessorSubgroup, Setting = PowerSettings.MaxState,
            Label = "Maximum processor state (%)", Ac = 100, Dc = 100,
        };
        var ac = Sessions.SessionResources.Keys(both with { Dc = null });
        var dc = Sessions.SessionResources.Keys(both with { Ac = null });

        Assert.Equal(2, Sessions.SessionResources.Keys(both).Count);
        Assert.False(ac.Overlaps(dc));
        Assert.True(Sessions.SessionResources.Keys(both).IsSupersetOf(ac.Concat(dc)));
    }

    private static RegistryOp TestValue(string name) =>
        new() { Hive = RegHive.HKLM, Path = @"SOFTWARE\Test", Name = name, Value = JsonSerializer.SerializeToElement(1) };

    private static RegValue? Test(FakePlatform fake, string name) => fake.Registry.Get(RegHive.HKLM, @"SOFTWARE\Test", name);

    [Fact]
    public void Session_undo_leaves_a_value_someone_changed_during_the_game_and_puts_back_the_rest()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Test", "A", RegValue.Dword(0));
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Test", "B", RegValue.Dword(0));
        var spy = new Spy(fake.Context);
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, new HandlerSet([spy]));
        var applied = engine.Apply([SessionTweak(TestValue("A")) with { Operations = [TestValue("A"), TestValue("B")] }], InSession);
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Test", "A", RegValue.Dword(7));

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Equal(RegValue.Dword(7).ToNative(), Test(fake, "A")!.ToNative());
        Assert.Equal(RegValue.Dword(0).ToNative(), Test(fake, "B")!.ToNative());
        Assert.Equal(["B"], spy.Restored);
        Assert.Equal(1, reverted.Restored);
        Assert.Empty(reverted.Errors);
        Assert.EndsWith(TweakEngine.ChangedSince, Assert.Single(reverted.Kept));
        var entries = journal.Load(applied.BatchId!)!.Entries;
        Assert.All(entries, e => Assert.Equal(EntryStatus.Reverted, e.Status));
        Assert.Equal(TweakEngine.ChangedSince, entries.Single(e => ((RegistryOp)e.Operation).Name == "A").Error);
        Assert.Null(entries.Single(e => ((RegistryOp)e.Operation).Name == "B").Error);
    }

    [Fact]
    public void Session_undo_puts_back_a_change_whose_state_it_cant_read()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var spy = new Spy(fake.Context);
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, new HandlerSet([spy]));
        var before = fake.Dump();
        var applied = engine.Apply([SessionTweak(TestValue("A"))], InSession);
        spy.Unreadable = true;

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Equal((1, 0), (reverted.Restored, reverted.Kept.Count));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_pause_written_before_midnight_is_still_undone_after_it()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var clock = EveningOfOct30();
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, time: clock);
        var before = fake.Dump();
        var applied = engine.Apply([SessionTweak(new UpdatePauseOp())], InSession);

        clock.Advance(TimeSpan.FromHours(3));
        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Equal((1, 0), (reverted.Restored, reverted.Kept.Count));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Undo_stops_at_its_deadline_and_leaves_the_rest_to_undo_later()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var clock = new FakeClock();
        var spy = new Spy(fake.Context);
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, new HandlerSet([spy]), time: clock);
        var before = fake.Dump();
        var applied = engine.Apply([SessionTweak(TestValue("A")) with { Operations = [TestValue("A"), TestValue("B")] }], InSession);
        var during = fake.Dump();

        var stopped = engine.Revert(journal.Load(applied.BatchId!)!,
            new RevertOptions { SessionUndo = true, SkipChanged = true, Deadline = clock.GetUtcNow() });

        Assert.Equal((0, 2), (stopped.Restored, stopped.NotReached));
        Assert.Empty(spy.Restored);
        Assert.Equal(during, fake.Dump());
        Assert.All(journal.Load(applied.BatchId!)!.Entries, e => Assert.Equal(EntryStatus.Applied, e.Status));

        // The next start's replay finishes it.
        var replayed = engine.Revert(journal.Load(applied.BatchId!)!,
            new RevertOptions { SessionUndo = true, SkipChanged = true, Deadline = clock.GetUtcNow().AddSeconds(12) });
        Assert.Equal((2, 0), (replayed.Restored, replayed.NotReached));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Undoing_the_users_tweaks_still_puts_back_a_value_changed_since()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        var spy = new Spy(fake.Context);
        var journal = new Storage.SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal, new HandlerSet([spy]));
        var before = fake.Dump();
        var applied = engine.Apply([SessionTweak(TestValue("A")) with { Id = "test.a", Category = "test", Scope = TweakScope.Machine }],
            new ApplyOptions { CreateRestorePoint = false, RequireRestorePoint = false });
        fake.Registry.Set(RegHive.HKLM, @"SOFTWARE\Test", "A", RegValue.Dword(7));

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!);

        Assert.Equal((1, 0, 0), (reverted.Restored, reverted.Kept.Count, reverted.NotReached));
        Assert.Equal(before, fake.Dump());
    }

    /// <summary>The registry handler, counting the values it put back; Evaluate can be made to fail to read.</summary>
    private sealed class Spy(PlatformContext platform) : IOperationHandler
    {
        private readonly IOperationHandler _registry = new RegistryHandler(platform);

        public List<string> Restored { get; } = [];
        public bool Unreadable { get; set; }

        public Type OperationType => typeof(RegistryOp);

        public string Describe(Operation op) => _registry.Describe(op);

        public OpEvaluation Evaluate(Operation op) => Unreadable ? OpEvaluation.Unknown("Access is denied.") : _registry.Evaluate(op);

        public System.Text.Json.Nodes.JsonNode? Capture(Operation op) => _registry.Capture(op);

        public void Apply(Operation op) => _registry.Apply(op);

        public void Restore(Operation op, System.Text.Json.Nodes.JsonNode? snapshot)
        {
            Restored.Add(((RegistryOp)op).Name);
            _registry.Restore(op, snapshot);
        }
    }

    [Fact]
    public void Session_operations_are_never_catalog_tweaks()
    {
        var tailscale = new Tweak
        {
            Id = "network.tailscale-off", Category = "network", Title = "Tailscale off while playing", Description = "Stops the VPN",
            Evidence = Evidence.Situational, Tier = Tier.Moderate, Profiles = ["competitive"], EvidenceNote = "e", UndoNote = "u",
            Sources = [new Source("Tailscale", "https://tailscale.com/kb/")], Operations = [new ServiceStopOp { Name = "Tailscale" }],
        };

        Assert.Contains(new TweakCatalog([tailscale]).Validate(), e => e.Contains("only game sessions make this change"));
        Assert.Contains(new TweakCatalog([tailscale with { Id = "session.valorant.tailscale", Category = "session" }]).Validate(),
            e => e.Contains("live in the session catalog"));
        Assert.Contains(new TweakCatalog([tailscale with { Scope = TweakScope.Session }]).Validate(), e => e.Contains("live in the session catalog"));
        Assert.DoesNotContain(Catalog.Tweaks, t => t.Operations.Any(TweakCatalog.SessionOnly));
    }
}
