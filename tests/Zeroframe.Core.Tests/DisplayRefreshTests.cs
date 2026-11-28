using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using static Zeroframe.Core.Platform.Windows.NativeMethods;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class DisplayRefreshTests
{
    private static readonly DisplayRefreshOp Op = new();

    [Fact]
    public void Every_monitor_goes_to_its_top_rate_and_undo_puts_the_old_rates_back()
    {
        var fake = new FakePlatform();
        var lg = fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 120, 144, 239, 240]);
        // 239.76 Hz reads 239: the monitor also offers a true 240.
        var dell = fake.Displays.Add("DELL AW2518HF", 1920, 1080, 239, [60, 239, 240]);
        var done = fake.Displays.Add("Samsung", 2560, 1440, 144, [60, 120, 144]);
        var parsec = fake.Displays.Add("ParsecVDA", 1920, 1080, 60, [30, 60, 240], virtualDisplay: true);
        var projector = fake.Displays.Add("Projector", 1280, 720, 1, [60]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var before = fake.Dump();

        var evaluation = handler.Evaluate(Op);
        Assert.Equal(OpStatus.Pending, evaluation.Status);
        Assert.Equal("LG ULTRAGEAR: 60 Hz, DELL AW2518HF: 239 Hz, Samsung: 144 Hz", evaluation.Current);
        Assert.Equal("LG ULTRAGEAR: 240 Hz, DELL AW2518HF: 240 Hz, Samsung: 144 Hz", evaluation.Target);
        Assert.Equal("Left alone at the hardware's default rate: Projector", evaluation.Note);
        var snapshot = Roundtrip(handler.Capture(Op));
        Apply(handler, Op, snapshot);

        Assert.Equal(240u, fake.Displays.Get(lg.Id).Hz);
        Assert.Equal(240u, fake.Displays.Get(dell.Id).Hz);
        Assert.Equal(144u, fake.Displays.Get(done.Id).Hz);
        Assert.Equal(60u, fake.Displays.Get(parsec.Id).Hz);
        Assert.Equal(1u, fake.Displays.Get(projector.Id).Hz);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(Op).Status);
        // Only the monitors it switched are in the snapshot.
        Assert.Equal(2, snapshot!["displays"]!.AsArray().Count);

        handler.Restore(Op, snapshot);

        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Undo_skips_a_monitor_that_is_gone_or_changed_says_which_and_finishes_later()
    {
        var fake = new FakePlatform();
        var lg = fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 144, 240]);
        var dell = fake.Displays.Add("DELL AW2518HF", 1920, 1080, 144, [60, 144, 240]);
        var benq = fake.Displays.Add("BenQ", 1920, 1080, 120, [60, 120, 144]);
        var aoc = fake.Displays.Add("AOC", 1920, 1080, 60, [60, 165]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var before = fake.Dump();
        var snapshot = Roundtrip(handler.Capture(Op));
        Apply(handler, Op, snapshot);

        // The Dell is unplugged, the BenQ is set to another resolution, and the AOC's new cable no longer carries 60 Hz.
        var unplugged = fake.Displays.Get(dell.Id);
        fake.Displays.Screens.Remove(unplugged);
        var benqIndex = fake.Displays.Screens.FindIndex(d => d.Id == benq.Id);
        fake.Displays.Screens[benqIndex] = fake.Displays.Screens[benqIndex] with { Width = 2560, Height = 1440, Rates = [60, 144] };
        var aocIndex = fake.Displays.Screens.FindIndex(d => d.Id == aoc.Id);
        fake.Displays.Screens[aocIndex] = fake.Displays.Screens[aocIndex] with { Rates = [100, 165] };

        var error = Assert.Throws<InvalidOperationException>(() => handler.Restore(Op, snapshot));

        Assert.Equal(60u, fake.Displays.Get(lg.Id).Hz);
        Assert.Contains("DELL AW2518HF isn't connected: connect it and undo again.", error.Message);
        Assert.Contains("BenQ runs at 2560x1440 now, not 1920x1080: switch back and undo again.", error.Message);
        Assert.Contains("AOC doesn't offer 60 Hz at 1920x1080 any more", error.Message);
        Assert.Equal(165u, fake.Displays.Get(aoc.Id).Hz);

        // Back as they were, a later undo finishes the job and leaves the monitor it did already alone.
        fake.Displays.Screens.Insert(1, unplugged);
        benqIndex = fake.Displays.Screens.FindIndex(d => d.Id == benq.Id);
        fake.Displays.Screens[benqIndex] = fake.Displays.Screens[benqIndex] with { Width = 1920, Height = 1080, Rates = [60, 120, 144] };
        aocIndex = fake.Displays.Screens.FindIndex(d => d.Id == aoc.Id);
        fake.Displays.Screens[aocIndex] = fake.Displays.Screens[aocIndex] with { Rates = [60, 165] };
        handler.Restore(Op, snapshot);

        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_monitor_moved_to_another_screen_number_is_still_found_by_its_device_path()
    {
        var fake = new FakePlatform();
        var lg = fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 240]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        Apply(handler, Op, snapshot);

        // After a restart Windows numbers the screens again.
        fake.Displays.Screens[0] = fake.Displays.Screens[0] with { Device = @"\\.\DISPLAY3" };
        handler.Restore(Op, snapshot);

        Assert.Equal(60u, fake.Displays.Get(lg.Id).Hz);
    }

    [Fact]
    public void Without_a_monitor_or_with_only_virtual_ones_nothing_applies()
    {
        var fake = new FakePlatform();
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(Op).Status);

        fake.Displays.Add("ParsecVDA", 1920, 1080, 60, [60, 240], virtualDisplay: true);
        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(Op).Status);
    }

    [Fact]
    public void A_running_game_holds_the_change_and_its_undo_until_it_closes()
    {
        var fake = new FakePlatform();
        var lg = fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 240]);
        var game = Op with { RequiresClosed = ["Game-Win64-Shipping"] };
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        fake.Processes.Running.Add("Game-Win64-Shipping");

        Assert.Equal("Close Game-Win64-Shipping before applying.", handler.Evaluate(game).Note);
        Assert.Contains("Close Game-Win64-Shipping first", Assert.Throws<InvalidOperationException>(() => handler.Capture(game)).Message);
        Assert.Equal(60u, fake.Displays.Get(lg.Id).Hz);

        fake.Processes.Running.Clear();
        var snapshot = Roundtrip(handler.Capture(game));
        Apply(handler, game, snapshot);
        fake.Processes.Running.Add("Game-Win64-Shipping");

        // The engine keeps an entry whose undo throws, so a later undo puts the rate back.
        Assert.Throws<InvalidOperationException>(() => handler.Restore(game, snapshot));
        Assert.Equal(240u, fake.Displays.Get(lg.Id).Hz);
        fake.Processes.Running.Clear();
        handler.Restore(game, snapshot);
        Assert.Equal(60u, fake.Displays.Get(lg.Id).Hz);
    }

    [Fact]
    public void A_running_game_is_said_with_everything_else_that_holds_the_change_back()
    {
        var fake = new FakePlatform();
        var lg = fake.Displays.Add("LG ULTRAGEAR", 1920, 1080, 60, [60, 240]);
        var dell = fake.Displays.Add("DELL AW2518HF", 1920, 1080, 144, [60, 144, 240]);
        fake.Displays.Add("Projector", 1280, 720, 1, [60]);
        var game = Op with { RequiresClosed = ["Game-Win64-Shipping"] };
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var before = fake.Dump();
        fake.Processes.Running.Add("Game-Win64-Shipping");

        Assert.Equal("Left alone at the hardware's default rate: Projector. Close Game-Win64-Shipping before applying.", handler.Evaluate(game).Note);
        fake.Processes.Running.Clear();
        var snapshot = Roundtrip(handler.Capture(game));
        Apply(handler, game, snapshot);

        // The Dell is unplugged and the game is back: one undo says both, and changes nothing under the game.
        var unplugged = fake.Displays.Get(dell.Id);
        fake.Displays.Screens.Remove(unplugged);
        fake.Processes.Running.Add("Game-Win64-Shipping");
        var error = Assert.Throws<InvalidOperationException>(() => handler.Restore(game, snapshot));

        Assert.Equal("Close Game-Win64-Shipping first: the display mode would change under it. DELL AW2518HF isn't connected: connect it and undo again.",
            error.Message);
        Assert.Equal(240u, fake.Displays.Get(lg.Id).Hz);
        fake.Processes.Running.Clear();
        fake.Displays.Screens.Insert(1, unplugged);
        handler.Restore(game, snapshot);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Only_the_captured_monitor_switches_when_another_appears_before_apply()
    {
        var fake = new FakePlatform();
        var first = fake.Displays.Add("First", 1920, 1080, 60, [60, 144]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        var second = fake.Displays.Add("Second", 1920, 1080, 60, [60, 240]);
        fake.Displays.Screens[0] = first with { Rates = [60, 144, 165] };

        var applied = Apply(handler, Op, snapshot);

        Assert.Equal(144u, fake.Displays.Get(first.Id).Hz);
        Assert.Equal(60u, fake.Displays.Get(second.Id).Hz);
        handler.Restore(Op, applied.Snapshot);
        Assert.Equal(60u, fake.Displays.Get(first.Id).Hz);
    }

    [Fact]
    public void Apply_failure_rolls_back_only_the_attempted_writes()
    {
        var fake = new FakePlatform();
        var first = fake.Displays.Add("First", 1920, 1080, 60, [60, 144]);
        var second = fake.Displays.Add("Second", 1920, 1080, 60, [60, 144, 240]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(Op));
        fake.Displays.Screens[1] = second with { Hz = 144 };
        var error = Assert.Throws<RecordedFailureException>(() => Apply(handler, Op, snapshot));
        Assert.Contains("changed before apply", error.Message);

        handler.Restore(Op, error.Snapshot);

        Assert.Equal(60u, fake.Displays.Get(first.Id).Hz);
        Assert.Equal(144u, fake.Displays.Get(second.Id).Hz);
    }

    [Fact]
    public void Older_undo_entries_without_a_target_rate_still_restore_the_previous_rate()
    {
        var fake = new FakePlatform();
        var monitor = fake.Displays.Add("Monitor", 1920, 1080, 144, [60, 144]);
        IOperationHandler handler = new DisplayRefreshHandler(fake.Context);
        var legacy = new JsonObject
        {
            ["displays"] = new JsonArray(new JsonObject
            {
                ["id"] = monitor.Id, ["name"] = monitor.Name, ["width"] = 1920, ["height"] = 1080, ["hz"] = 60
            })
        };

        handler.Restore(Op, legacy);

        Assert.Equal(60u, fake.Displays.Get(monitor.Id).Hz);
    }

    [Theory]
    [InlineData(DispChangeSuccessful, 60u, true)]
    [InlineData(DispChangeSuccessful, 120u, false)]
    [InlineData(DispChangeFailed, 60u, false)]
    public void Success_without_the_requested_rate_requires_a_verified_rollback(int rollbackResult, uint afterRollback, bool verified)
    {
        var before = new WindowsDisplays.Mode(1920, 1080, 32, 60, 0);
        var live = before;
        var writes = new List<uint>();

        var error = Assert.Throws<InvalidOperationException>(() => WindowsDisplayModes.SwitchMode("Monitor", before, 144,
            (mode, flags) =>
            {
                if (flags == CdsTest)
                    return DispChangeSuccessful;
                writes.Add(mode.Hz);
                if (writes.Count == 1)
                    return DispChangeSuccessful; // The driver returns success but leaves the current rate alone.
                live = before with { Hz = afterRollback };
                return rollbackResult;
            },
            () => live, () => true));

        Assert.Equal(new uint[] { 144, 60 }, writes);
        Assert.Contains("did not switch to 144 Hz", error.Message);
        Assert.Contains(verified ? "verified the previous mode was restored" : "could not verify restoration", error.Message);
    }

    [Fact]
    public void Refuses_to_write_when_the_output_is_reassigned_during_the_driver_test()
    {
        var before = new WindowsDisplays.Mode(1920, 1080, 32, 60, 0);
        var sameMonitor = true;

        Assert.Throws<InvalidOperationException>(() => WindowsDisplayModes.SwitchMode("Monitor", before, 144,
            (_, flags) =>
            {
                Assert.Equal(CdsTest, flags);
                sameMonitor = false;
                return DispChangeSuccessful;
            },
            () => before, () => sameMonitor));
    }

    [Fact]
    public void Only_a_rate_the_monitor_lists_is_ever_set()
    {
        var monitor = new ActiveDisplay("id", @"\\.\DISPLAY1", "LG ULTRAGEAR", false, 1920, 1080, 60, [60, 144, 240]);

        Assert.Null(Guardrails.RefreshRateProblem(monitor, 240));
        Assert.Equal("LG ULTRAGEAR doesn't offer 165 Hz at 1920x1080.", Guardrails.RefreshRateProblem(monitor, 165));
        Assert.NotNull(Guardrails.RefreshRateProblem(monitor, 1));
        Assert.NotNull(Guardrails.RefreshRateProblem(monitor with { Virtual = true }, 240));
    }

    [Fact]
    public void The_tweak_runs_in_the_users_session_in_the_competitive_profile()
    {
        var tweak = TweakCatalog.LoadEmbedded().Find("graphics.highest-refresh-rate");

        Assert.NotNull(tweak);
        Assert.Equal((Tier.Safe, TweakScope.User), (tweak.Tier, tweak.Scope));
        Assert.Equal(new[] { "competitive" }, tweak.Profiles);
        var op = Assert.IsType<DisplayRefreshOp>(Assert.Single(tweak.Operations));
        // Every game module's processes: a display mode change reaches a running game.
        Assert.Equal(GameModules.All.SelectMany(m => m.Processes).Distinct(StringComparer.OrdinalIgnoreCase), op.RequiresClosed);
    }

    private static AppliedChange Apply(IOperationHandler handler, DisplayRefreshOp op, JsonNode? snapshot) =>
        ((IRecordingHandler)handler).Apply(op, snapshot);

    private static JsonNode? Roundtrip(JsonNode? snapshot) => snapshot is null ? null : JsonNode.Parse(snapshot.ToJsonString());
}
