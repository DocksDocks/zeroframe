using System.Text.Json;
using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The game modules: VALORANT is the first, and the fictional <see cref="ExampleGame"/> shows that a second one needs
/// nothing outside its own code and its line in the registry.
/// </summary>
public class GameModuleTests
{
    private const string VanguardService = @"SYSTEM\CurrentControlSet\Services\vgc";

    [Fact]
    public void The_registry_holds_VALORANT()
    {
        var valorant = Assert.Single(GameModules.All, m => m.Id == "valorant");

        Assert.Equal("VALORANT", valorant.Name);
        Assert.Equal("app.valorant", valorant.Detection?.Fact);
        Assert.Equal(["VALORANT-Win64-Shipping", "VALORANT", "Riot Client", "RiotClientServices"], valorant.Processes);
    }

    [Theory]
    [InlineData("r6", "Rainbow Six Siege", "RainbowSix.exe", "RainbowSix")]
    [InlineData("lol", "League of Legends", "League of Legends.exe", "League of Legends")]
    public void A_session_only_game_opens_a_session_and_names_its_process(string id, string name, string exe, string process)
    {
        var game = Assert.Single(GameModules.All, m => m.Id == id);

        Assert.Equal((name, exe), (game.Name, game.Session?.Exe));
        // By name without .exe, as a process snapshot lists it: the core display and driver changes wait for it.
        Assert.Equal([process], game.Processes);
        Assert.Contains(process, GameModules.Processes);
        Assert.Null(game.Detection);
        Assert.Null(game.Settings);
    }

    [Fact]
    public void A_game_cant_take_the_pause_tests_session_key()
    {
        Assert.Equal(["test: a core name, never a game module's id"],
            SessionCatalog.ModuleRefusals([.. GameModules.All, ExampleGame.WithSession("test")]));
        Assert.Empty(SessionCatalog.ModuleRefusals(GameModules.All));
        Assert.Throws<InvalidDataException>(() => SessionCatalog.For([ValorantModule.Instance, ExampleGame.WithSession("test")]));
    }

    [Fact]
    public void VALORANT_is_installed_while_Vanguards_service_is_registered()
    {
        var registry = new FakeRegistry();
        var detection = ValorantModule.Instance.Detection;

        Assert.False(detection.IsInstalled(registry));
        Assert.DoesNotContain("app.valorant", GameModules.InstalledFacts(registry));

        registry.CreateKey(RegHive.HKLM, VanguardService);

        Assert.True(detection.IsInstalled(registry));
        Assert.Contains("app.valorant", GameModules.InstalledFacts(registry));
    }

    [Fact]
    public void Tweaks_and_checks_may_name_each_modules_fact()
    {
        var facts = GameModules.All.Select(m => m.Detection?.Fact).OfType<string>().ToList();

        Assert.Contains("app.valorant", facts);
        Assert.All(facts, fact => Assert.Contains(fact, Facts.Known));
    }

    [Theory]
    [InlineData("example-game")]
    [InlineData("valorant")]
    [InlineData("r6")]
    public void An_id_is_lowercase_words_with_dashes(string id) => Assert.True(GameModules.IsId(id));

    [Theory]
    [InlineData("Example")]
    [InlineData("a--b")]
    [InlineData("a.b")]
    [InlineData("-a")]
    [InlineData("a-")]
    [InlineData("")]
    public void Other_ids_are_refused(string id) => Assert.False(GameModules.IsId(id));

    [Fact]
    public void Refusals_name_each_duplicate_id_bad_id_and_reserved_name()
    {
        IGameModule[] modules =
        [
            ValorantModule.Instance, new ExampleGame("example-game"), new ExampleGame("example-game"), new ExampleGame("help"),
            new ExampleGame("Example"),
        ];

        var refusals = GameModules.Refusals(modules, new HashSet<string>(StringComparer.Ordinal) { "help" });

        Assert.Equal(
        [
            "help: a core name, never a game module's id",
            "Example: a game module's id is lowercase words with dashes",
            "example-game: two game modules have this id",
        ], refusals);
    }

    [Fact]
    public void The_registry_passes_where_nothing_is_reserved() =>
        Assert.Empty(GameModules.Refusals(GameModules.All, new HashSet<string>(StringComparer.Ordinal)));

    [Fact]
    public void A_game_cant_take_a_CLI_verb()
    {
        var verbs = Commands.Verbs.Keys.ToHashSet(StringComparer.Ordinal);

        Assert.Equal(["help: a core name, never a game module's id"], GameModules.Refusals([.. GameModules.All, new ExampleGame("help")], verbs));
        Assert.Empty(GameModules.Refusals(GameModules.All, verbs));
    }

    [Fact]
    public void A_second_games_settings_give_its_checklist_rows_beside_VALORANTs()
    {
        using var valorant = new TempFolder();
        using var example = new TempFolder();
        valorant.Write(@"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini",
            "[Settings]\r\nEAresIntSettingName::TextureQuality=1\r\n");
        var game = ExampleGame.WithSettings();
        var embedded = ChecklistCatalog.LoadEmbedded();
        var written = embedded.Find("valorant.network-buffering")! with
        {
            Id = "example-game.frame-cap", Section = "example-game", Title = "Cap the frame rate", AppliesWhen = ["game.example-game.settings"],
        };
        var catalog = new ChecklistCatalog([.. embedded.Entries, written]);
        var platform = new FakePlatform();
        var sources = new FakeChecklistSources();
        ChecklistReport Build(params GameSettingsFolder[] games) =>
            new ChecklistBuilder(platform.Context, sources, catalog, games).Build(new HashSet<string>());
        GameSettingsFolder[] both = [new(ValorantModule.Instance, valorant.Root), new(game, example.Root)];

        // The module's row names its settings fact, which only a build that read its settings holds.
        Assert.Equal("game.example-game.settings", game.Settings!.Fact);
        Assert.Empty(catalog.Validate([ValorantModule.Instance, game]));
        var unread = Build(both);
        Assert.DoesNotContain(unread.Items, i => i.Section == "example-game");
        Assert.Equal(["valorant"], unread.Games.Select(g => g.Id));

        example.Write("settings.ini", "[Video]\r\nFrameCap=False\r\n");
        var alone = Build(both[0]);
        var report = Build(both);

        var row = Assert.Single(report.Items, i => i.Section == "example-game");
        Assert.Equal(("example-game.frame-cap", "Cap the frame rate", ChecklistStatus.Action, "Off", "Set it to On."),
            (row.Id, row.Title, row.Status, row.Detected, row.Note));
        Assert.Equal(["valorant", "example-game", "network"], report.Items.Select(i => i.Section).Distinct().SkipWhile(s => s != "valorant"));
        Assert.Equal([new ChecklistGame("valorant", "VALORANT", "e5d3f550-br"), new ChecklistGame("example-game", "Example Game", "player-1")],
            report.Games);
        // VALORANT's rows and every core row read as without the second game.
        Assert.Contains(alone.Items, i => i.Id == "valorant.texture-quality");
        Assert.Equal(JsonSerializer.Serialize(alone.Items, ZeroframeJson.Options),
            JsonSerializer.Serialize(report.Items.Where(i => i.Section != "example-game"), ZeroframeJson.Options));
    }

    [Fact]
    public void A_games_setting_without_written_text_gets_steps_in_the_games_menu()
    {
        using var example = new TempFolder();
        example.Write("settings.ini", "[Video]\r\nFrameCap=False\r\n");
        var report = new ChecklistBuilder(new FakePlatform().Context, new FakeChecklistSources(), ChecklistCatalog.LoadEmbedded(),
            [new(ExampleGame.WithSettings(), example.Root)]).Build(new HashSet<string>());

        var row = Assert.Single(report.Items, i => i.Section == "example-game");
        Assert.Equal(("example-game.frame-cap", "Frame cap"), (row.Id, row.Title));
        Assert.Equal(["In Example Game: Settings > Video > Frame cap > On."], row.Steps);
    }

    /// <summary>A game Zeroframe can't detect, with no processes, and settings or a session only when given.</summary>
    internal sealed class ExampleGame(string id, GameSettings? settings = null, GameSession? session = null) : IGameModule
    {
        public string Id => id;
        public string Name => "Example Game";
        public GameDetection? Detection => null;
        public IReadOnlyList<string> Processes => [];
        public GameSettings? Settings => settings;
        public GameSession? Session => session;

        /// <summary>A game with <see cref="ExampleChecklist"/>'s row and <see cref="ExampleReport"/>'s report.</summary>
        public static ExampleGame WithSettings(string id = "example-game") =>
            new(id, new GameSettings(id, @"%LOCALAPPDATA%\Example Game", new ExampleChecklist(), new ExampleReport()));

        /// <summary>
        /// A game whose session opens on <c>ExampleGame.exe</c>, never on its launcher, and turns off Parsec's virtual display
        /// unless the user says otherwise.
        /// </summary>
        public static ExampleGame WithSession(string id = "example-game") => new(id, session: new GameSession("ExampleGame.exe")
        {
            NeverOpen = ["ExampleLauncher.exe"],
            DefaultActions = [SessionCatalog.ParsecDisplay],
        });
    }

    /// <summary>
    /// The example game's one checked setting: <c>settings.ini</c> in its folder, for the account <c>player-1</c>, with the
    /// frame cap off where Zeroframe recommends it on.
    /// </summary>
    private sealed class ExampleChecklist : IGameChecklist
    {
        public IReadOnlyCollection<string> Ids => ["example-game.frame-cap"];

        public GameRows? Read(string root, GameReadings readings) => File.Exists(Path.Combine(root, "settings.ini"))
            ? new GameRows("player-1", [new(new SettingCheck("Frame cap", CheckStatus.Change, "Off", "On", "Video"))],
                new Dictionary<string, Func<ChecklistFinding?>>())
            : null;
    }

    /// <summary>The example game's report on <c>settings.ini</c>, and its capture of the folder's .ini files.</summary>
    private sealed class ExampleReport : IGameReport
    {
        public IReadOnlyList<string> Lines(string root, string? account, IReadOnlySet<string> facts, TweakCatalog catalog, OtherAccount? otherAccount) =>
            File.Exists(Path.Combine(root, "settings.ini"))
                ? ["Example Game settings, account player-1", "  !  Frame cap  Off; set On in Video"]
                : [NoSettings(otherAccount, "zeroframe example-game")];

        public string NoSettings(OtherAccount? otherAccount, string command) => "No Example Game settings found.";

        public string AfterCapture(string diff) => $"Now change settings in Example Game and run: {diff}";

        public GameCapture Capture(string root) => GameCapture.OfIniFiles(root);
    }
}
