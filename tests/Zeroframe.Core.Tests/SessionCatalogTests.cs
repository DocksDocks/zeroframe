using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>The session catalog and the switches per game. Everything here runs on fakes.</summary>
public class SessionCatalogTests
{
    private static readonly SessionCatalog Sessions = SessionCatalog.Default;
    private static readonly GameDefinition Valorant = Sessions.Game(ValorantModule.Instance.Id)!;
    private const int Build = 26300;

    private static UpdatePauseTest Tested(UpdatePauseTestResult result, int build = Build) => new(
        new DateTimeOffset(2026, 10, 30, 18, 0, 0, TimeSpan.Zero), build, 7000, "Professional", result,
        new PauseStatusReadings(0, 1, 0), new PauseStatusReadings(0, 1, 0), 40, "REG_SZ");

    private static SessionContext Context(UpdatePauseTest? test = null) => new(test, Build);

    [Fact]
    public void The_session_catalog_passes_validation_and_the_guardrails()
    {
        Assert.Empty(Sessions.Validate());
        Assert.All(Sessions.Actions.SelectMany(a => a.Ops), op => Assert.Null(Guardrails.Check(op)));
        Assert.Subset(Sessions.Games.Select(g => g.Key).ToHashSet(), new HashSet<string> { "valorant", "r6", "lol" });
        Assert.Equal(
            [SessionCatalog.Tailscale, SessionCatalog.ParsecService, SessionCatalog.ParsecDisplay, SessionCatalog.Monitor, SessionCatalog.UpdatePause],
            Sessions.Actions.Select(a => a.Id));
    }

    [Theory]
    [InlineData("valorant", "VALORANT-Win64-Shipping.exe", "VALORANT")]
    [InlineData("r6", "RainbowSix.exe", "Rainbow Six Siege")]
    [InlineData("lol", "League of Legends.exe", "League of Legends")]
    public void The_default_catalog_keeps_each_games_key_exe_and_name(string key, string exe, string name)
    {
        var game = Assert.Single(Sessions.Games, g => g.Key == key);

        Assert.Equal((exe, name), (game.Exe, game.DisplayName));
    }

    [Fact]
    public void VALORANT_keeps_its_launchers_and_defaults_and_the_session_only_games_have_none()
    {
        Assert.Equal(["RiotClientServices.exe", "VALORANT.exe", "vgc.exe", "vgtray.exe"], Valorant.NeverOpen);
        Assert.Equal([SessionCatalog.Tailscale, SessionCatalog.ParsecService], Valorant.DefaultActions);
        Assert.All(new[] { "r6", "lol" }, key =>
        {
            var game = Sessions.Game(key)!;
            Assert.Empty(game.NeverOpen);
            Assert.Empty(game.DefaultActions);
        });
    }

    [Fact]
    public void A_catalog_with_another_module_validates_and_resolves_its_tweaks_defaults_and_choices()
    {
        var catalog = SessionCatalog.For([ValorantModule.Instance, GameModuleTests.ExampleGame.WithSession()]);
        var example = catalog.Game("ExampleGame.exe")!;

        Assert.Empty(catalog.Validate());
        Assert.Equal(("example-game", "Example Game"), (example.Key, example.DisplayName));
        Assert.Equal("session.example-game.parsec-display", catalog.TweakFor("session.example-game.parsec-display")?.Id);
        Assert.Equal([SessionCatalog.ParsecDisplay], SessionPlan.Effective(catalog, example, null, Context()));
        var chosen = new SessionSettings().WithAction(catalog, example, SessionCatalog.Tailscale, true, Context());
        Assert.Equal([SessionCatalog.Tailscale, SessionCatalog.ParsecDisplay], SessionPlan.Effective(catalog, example, chosen, Context()));
    }

    [Fact]
    public void Validation_refuses_a_launcher_a_catalog_change_and_a_tray_action_with_operations()
    {
        var catalog = new SessionCatalog(
            [
                new("valorant", "VALORANT.exe", "VALORANT") { NeverOpen = ["VALORANT.exe"] }, new("copy", "valorant.EXE", "Again"),
                new("test", "test.exe", "Test"), new("Bad_Key", "bad.exe", "Bad"),
            ],
            [
                new("services", "t", "d", SessionActionRunner.Service, 1, [new ServiceOp { Name = "Tailscale", Start = ServiceStart.Disabled }]),
                new("monitor", "t", "d", SessionActionRunner.Tray, 1, [new ServiceStopOp { Name = "Tailscale" }]),
                new("Bad_Id", "t", "d", SessionActionRunner.Service, 2, []),
                new("vanguard", "t", "d", SessionActionRunner.Service, 3, [new ServiceStopOp { Name = "vgc" }]),
            ]);

        var errors = catalog.Validate();

        Assert.Contains(errors, e => e.EndsWith(": two games start on it", StringComparison.Ordinal));
        Assert.Contains(errors, e => e == "valorant: VALORANT.exe is a launcher or anti-cheat process, never a game");
        Assert.Contains(errors, e => e == "test: a core name, never a game module's id");
        Assert.Contains(errors, e => e == "Bad_Key: a game module's id is lowercase words with dashes");
        Assert.Contains(errors, e => e.StartsWith("services: operation 0: a game session makes only its own changes", StringComparison.Ordinal));
        Assert.Contains(errors, e => e == "monitor: the tray's changes aren't operations of the service");
        Assert.Contains(errors, e => e == "order 1: two actions share it");
        Assert.Contains(errors, e => e == "Bad_Id: an action's id is lowercase words with dashes");
        Assert.Contains(errors, e => e == "Bad_Id: the service's action needs an operation");
        Assert.Contains(errors, e => e.StartsWith("vanguard: operation 0: ", StringComparison.Ordinal));
    }

    [Fact]
    public void Valorant_stops_tailscale_and_parsec_by_default()
    {
        var states = SessionPlan.Resolve(Sessions, Valorant, null, Context()).ToDictionary(s => s.Id);

        Assert.Equal(new ActionState(SessionCatalog.Tailscale, true, true, null), states[SessionCatalog.Tailscale]);
        Assert.Equal(new ActionState(SessionCatalog.ParsecService, true, true, null), states[SessionCatalog.ParsecService]);
        Assert.Equal(new ActionState(SessionCatalog.ParsecDisplay, false, true, SessionPlan.TryFirst), states[SessionCatalog.ParsecDisplay]);
        Assert.Equal(new ActionState(SessionCatalog.Monitor, false, false, SessionPlan.NoMonitor), states[SessionCatalog.Monitor]);
        Assert.Equal(new ActionState(SessionCatalog.UpdatePause, false, false, SessionPlan.TestFirst), states[SessionCatalog.UpdatePause]);
        Assert.Equal([SessionCatalog.Tailscale, SessionCatalog.ParsecService], SessionPlan.Effective(Sessions, Valorant, null, Context()));
        Assert.Equal(["session.valorant.tailscale", "session.valorant.parsec-service"],
            Sessions.Tweaks(Valorant, SessionPlan.Effective(Sessions, Valorant, null, Context())).Select(t => t.Id));
    }

    [Fact]
    public void Other_games_start_no_session_until_the_user_switches_an_action_on()
    {
        var r6 = Sessions.Game("RainbowSix.exe")!;

        Assert.Empty(SessionPlan.Effective(Sessions, r6, null, Context()));
        Assert.Empty(SessionPlan.Effective(Sessions, Sessions.Game("lol")!, null, Context()));

        var settings = new SessionSettings().WithAction(Sessions, r6, SessionCatalog.Tailscale, true, Context());
        Assert.Equal([SessionCatalog.Tailscale], SessionPlan.Effective(Sessions, r6, settings, Context()));
        // VALORANT keeps its own defaults.
        Assert.Equal([SessionCatalog.Tailscale, SessionCatalog.ParsecService], SessionPlan.Effective(Sessions, Valorant, settings, Context()));
    }

    [Fact]
    public void The_update_pause_switches_on_only_after_a_pass_on_this_windows_build()
    {
        var settings = new SessionSettings();
        foreach (var (test, why) in new (UpdatePauseTest?, string)[]
                 {
                     (null, SessionPlan.TestFirst),
                     (Tested(UpdatePauseTestResult.Fail), SessionPlan.TestFailed),
                     (Tested(UpdatePauseTestResult.Inconclusive), SessionPlan.TestInconclusive),
                     (Tested(UpdatePauseTestResult.Stuck), SessionPlan.TestStuck),
                     (Tested(UpdatePauseTestResult.Pass, build: 26200), SessionPlan.TestAgain),
                 })
        {
            var refused = Assert.Throws<InvalidOperationException>(() => settings.WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, Context(test)));
            Assert.Equal(why, refused.Message);
        }

        var passed = Context(Tested(UpdatePauseTestResult.Pass));
        settings = settings.WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, passed);
        Assert.Contains(SessionCatalog.UpdatePause, SessionPlan.Effective(Sessions, Valorant, settings, passed));
        // A feature update since: switched on, but left out until the test passes again.
        Assert.DoesNotContain(SessionCatalog.UpdatePause, SessionPlan.Effective(Sessions, Valorant, settings, passed with { CurrentBuild = Build + 100 }));
    }

    [Fact]
    public void An_action_that_isnt_available_cant_be_switched_on_but_always_off()
    {
        var settings = new SessionSettings().WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, Context(Tested(UpdatePauseTestResult.Pass)));

        Assert.Equal(SessionPlan.TestFirst,
            Assert.Throws<InvalidOperationException>(() => settings.WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, Context())).Message);
        Assert.Equal(SessionPlan.NoMonitor,
            Assert.Throws<InvalidOperationException>(() => settings.WithAction(Sessions, Valorant, SessionCatalog.Monitor, true, Context())).Message);
        Assert.Throws<ArgumentException>(() => settings.WithAction(Sessions, Valorant, "timer", true, Context()));

        // The test record is gone: the pause can't run now, but the user can still switch it off.
        settings = settings.WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, false, Context());
        Assert.False(settings.Choice(Valorant, SessionCatalog.UpdatePause));
        settings = (settings with { Monitor = new MonitorChoice("DELA103", "DELL AW2518HF") })
            .WithAction(Sessions, Valorant, SessionCatalog.Monitor, true, Context());
        Assert.Equal([SessionCatalog.Tailscale, SessionCatalog.ParsecService, SessionCatalog.Monitor], SessionPlan.Effective(Sessions, Valorant, settings, Context()));
        // The tray turns the monitor off: no tweak of the service's.
        Assert.Equal(2, Sessions.Tweaks(Valorant, SessionPlan.Effective(Sessions, Valorant, settings, Context())).Count);
    }

    [Fact]
    public void Session_settings_and_the_test_record_round_trip_through_the_settings_store()
    {
        using var db = new TempDatabase();
        var store = new SettingsStore(db.Database);
        var passed = Context(Tested(UpdatePauseTestResult.Pass));
        var settings = new SessionSettings { Monitor = new MonitorChoice("DELA103", "DELL AW2518HF") }
            .WithAction(Sessions, Valorant, SessionCatalog.Tailscale, false, passed)
            .WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, passed);

        store.Set(SettingsStore.SessionsKey, settings);
        store.Set(SettingsStore.UpdatePauseTestKey, passed.Test);
        var read = store.Get<SessionSettings>(SettingsStore.SessionsKey)!;

        Assert.Equal(passed.Test, store.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey));
        Assert.Equal(settings.Monitor, read.Monitor);
        Assert.Equal(SessionPlan.Resolve(Sessions, Valorant, settings, passed), SessionPlan.Resolve(Sessions, Valorant, read, passed));
        Assert.False(read.Choice(Sessions.Game("valorant-win64-shipping.EXE")!, SessionCatalog.Tailscale));
    }

    [Theory]
    [InlineData("VALORANT-Win64-Shipping.exe", "VALORANT-Win64-")]
    [InlineData("RainbowSix.exe", "RainbowSix.exe")]
    [InlineData("League of Legends.exe", "League of Legen")]
    public void Process_traces_match_a_long_name_on_its_first_characters(string exe, string prefix) =>
        Assert.Equal(prefix, SessionCatalog.MatchPrefix(exe));

    [Fact]
    public void A_valorant_session_with_every_action_on_undoes_to_the_pc_it_found()
    {
        using var db = new TempDatabase();
        var fake = new FakePlatform();
        fake.Services.State["Tailscale"] = new(ServiceStart.Automatic, Running: true);
        fake.Services.State["Parsec"] = new(ServiceStart.Disabled, Running: false);
        var display = fake.DeviceControl.Add(@"ROOT\DISPLAY\0000", Guardrails.DisplayClass, @"Root\Parsec\VDA");
        fake.Registry.CreateKey(RegHive.HKLM, @"SOFTWARE\Policies\Microsoft");
        var journal = new SqliteJournalStore(db.Database);
        var engine = new TweakEngine(fake.Context, journal);
        var passed = Context(Tested(UpdatePauseTestResult.Pass));
        var settings = new SessionSettings()
            .WithAction(Sessions, Valorant, SessionCatalog.ParsecDisplay, true, passed)
            .WithAction(Sessions, Valorant, SessionCatalog.UpdatePause, true, passed);
        var tweaks = Sessions.Tweaks(Valorant, SessionPlan.Effective(Sessions, Valorant, settings, passed));
        var before = fake.Dump();

        var applied = engine.Apply(tweaks,
            new ApplyOptions { CreateRestorePoint = false, RequireRestorePoint = false, Kind = BatchKind.Session, SessionId = "s1" });

        Assert.Equal(4, tweaks.Count);
        Assert.All(applied.Tweaks, t => Assert.Null(t.Error));
        Assert.False(fake.Services.State["Tailscale"].Running);
        Assert.Equal(DeviceNodeState.DisabledProblem, display.Problem);
        Assert.NotNull(fake.Registry.Get(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.QualityValue));
        // Parsec's service was off already: nothing to undo of it.
        Assert.Equal(3, journal.Load(applied.BatchId!)!.Entries.Count);

        var reverted = engine.Revert(journal.Load(applied.BatchId!)!, new RevertOptions { SessionUndo = true, SkipChanged = true });

        Assert.Empty(reverted.Errors);
        Assert.Empty(reverted.Kept);
        Assert.Equal(3, reverted.Restored);
        Assert.Equal(before, fake.Dump());
    }
}
