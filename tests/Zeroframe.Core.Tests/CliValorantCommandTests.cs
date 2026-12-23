using Zeroframe.Cli;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// "zeroframe valorant", its capture and its diff, and a second game's by its id, run through the command path on a fake
/// PC. The account's %LOCALAPPDATA% is a temp folder: nothing reads or writes the real profile.
/// </summary>
public sealed class CliValorantCommandTests : IDisposable
{
    private const string Account = @"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini";
    private const string Heading = @"These are the VALORANT settings of PC\admin, the account Zeroframe runs as, not of PC\player.";

    private static readonly OtherAccount Admin = new(@"PC\admin", @"PC\player");

    private readonly TempFolder _localAppData = new();
    private readonly FakePlatform _platform = new();

    /// <summary>
    /// VALORANT's capture file. Tracked, so the temp folder deletes it; an untracked file inside the temp folder makes Dispose throw.
    /// </summary>
    private readonly string _capturePath;

    public CliValorantCommandTests() => _capturePath = _localAppData.Track(@"Zeroframe\valorant-capture.json");

    public void Dispose() => _localAppData.Dispose();

    private string SettingsFolder => Path.Combine(_localAppData.Root, @"VALORANT\Saved\Config");

    private void Settings(string lines) => _localAppData.Write(@"VALORANT\Saved\Config\" + Account, "[Settings]\r\n" + lines + "\r\n");

    private (int Code, string[] Out, string Error) Run(OtherAccount? runsAs, params string[] args) =>
        RunWith([new(ValorantModule.Instance, SettingsFolder)], runsAs, args);

    /// <summary>Runs a command whose session reads the settings of <paramref name="games"/>.</summary>
    private (int Code, string[] Out, string Error) RunWith(IReadOnlyList<GameSettingsFolder> games, OtherAccount? runsAs, params string[] args)
    {
        var session = new Session(() => _platform.Context, elevated: false, () => throw new InvalidOperationException("The game commands need no database."),
            () => new FakeScanSources(), new FakeBootInfo(), () => runsAs)
        {
            GameSettingsFolders = games,
            CaptureFolder = Path.Combine(_localAppData.Root, "Zeroframe"),
        };
        var (code, output, error) = CliConsole.Run((outWriter, errWriter) => Commands.Run(CommandLine.Parse(args), session, outWriter, errWriter));
        return (code, output.Split(Environment.NewLine, StringSplitOptions.RemoveEmptyEntries), error.Trim());
    }

    [Fact]
    public void A_word_neither_a_verb_nor_a_games_id_is_an_unknown_command()
    {
        var unknown = Run(null, "nonsense");

        Assert.Equal((2, "Unknown command \"nonsense\"."), (unknown.Code, unknown.Error));
    }

    [Fact]
    public void VALORANTs_usage_error_names_its_subcommands()
    {
        var wrong = Run(null, "valorant", "export");

        Assert.Equal((2, "Usage: zeroframe valorant [capture|diff] [--account <id>]"), (wrong.Code, wrong.Error));
    }

    [Fact]
    public void A_second_games_id_runs_its_report_capture_and_diff()
    {
        GameSettingsFolder[] games =
        [
            new(ValorantModule.Instance, SettingsFolder),
            new(GameModuleTests.ExampleGame.WithSettings(), Path.Combine(_localAppData.Root, "Example Game")),
        ];
        var capturePath = _localAppData.Track(@"Zeroframe\example-game-capture.json");
        _localAppData.Write(@"Example Game\settings.ini", "[Video]\r\nFrameCap=False\r\n");

        var report = RunWith(games, null, "example-game");
        Assert.Equal(0, report.Code);
        Assert.Equal(["Example Game settings, account player-1", "  !  Frame cap  Off; set On in Video"], report.Out);

        var captured = RunWith(games, null, "example-game", "capture");
        Assert.Equal(0, captured.Code);
        Assert.Equal(["Saved 1 settings files.", "Now change settings in Example Game and run: zeroframe example-game diff"], captured.Out);
        Assert.True(File.Exists(capturePath));
        Assert.False(File.Exists(_capturePath));

        _localAppData.Write(@"Example Game\settings.ini", "[Video]\r\nFrameCap=True\r\n");
        var diff = RunWith(games, null, "example-game", "diff");
        Assert.Equal(0, diff.Code);
        Assert.StartsWith("1 changes since ", diff.Out[0]);
        Assert.Equal(["settings.ini", "  [Video] FrameCap: False -> True"], diff.Out[1..]);
    }

    [Fact]
    public void Help_lists_each_settings_games_commands_where_VALORANTs_were()
    {
        var help = RunWith([new(ValorantModule.Instance, SettingsFolder), new(GameModuleTests.ExampleGame.WithSettings(), _localAppData.Root)], null, "help");
        var lines = help.Out.SelectMany(l => l.Split('\n')).Select(l => l.TrimEnd('\r'));

        Assert.Equal(
        [
            "  valorant                Your VALORANT settings next to the competitive ones",
            "    --account <id>        Another account than the last one signed in",
            "  valorant capture        Save the settings files, then change settings in game...",
            "  valorant diff           ...and see which keys changed",
            "  example-game            Your Example Game settings next to the competitive ones",
            "    --account <id>        Another account than the last one signed in",
            "  example-game capture    Save the settings files, then change settings in game...",
            "  example-game diff       ...and see which keys changed",
        ], lines.SkipWhile(l => !l.StartsWith("  drivers ", StringComparison.Ordinal)).Skip(1)
            .TakeWhile(l => !l.StartsWith("  checklist ", StringComparison.Ordinal)));
    }

    [Fact]
    public void A_game_whose_id_is_a_verb_stops_every_command()
    {
        GameSettingsFolder[] games = [new(GameModuleTests.ExampleGame.WithSettings("help"), _localAppData.Root)];

        var error = Assert.Throws<InvalidDataException>(() => RunWith(games, null, "help"));
        Assert.Contains("help: a core name, never a game module's id", error.Message);
    }

    [Fact]
    public void Capture_and_diff_as_another_account_name_the_profile_they_read()
    {
        var empty = Run(Admin, "valorant", "capture");
        Assert.Equal(2, empty.Code);
        Assert.Equal(@"No VALORANT settings in the profile of PC\admin, the account Zeroframe runs as, not of PC\player. For PC\player's, run zeroframe valorant capture in a terminal that isn't elevated, as PC\player.", empty.Error);
        Assert.False(File.Exists(_capturePath));

        var uncaptured = Run(Admin, "valorant", "diff");
        Assert.Equal(2, uncaptured.Code);
        Assert.Equal([Heading], uncaptured.Out);
        Assert.Equal("Run \"zeroframe valorant capture\" first.", uncaptured.Error);

        Settings("EAresIntSettingName::TextureQuality=1");
        var captured = Run(Admin, "valorant", "capture");
        Assert.Equal(0, captured.Code);
        Assert.Equal([Heading, "Saved 1 settings files.", "Now change settings in VALORANT (it saves them right away) and run: zeroframe valorant diff"], captured.Out);
        Assert.True(File.Exists(_capturePath));

        Settings("EAresIntSettingName::TextureQuality=0");
        var diff = Run(Admin, "valorant", "diff");
        Assert.Equal(0, diff.Code);
        Assert.Equal(Heading, diff.Out[0]);
        Assert.StartsWith("1 changes since ", diff.Out[1]);
        Assert.Equal("  [Settings] EAresIntSettingName::TextureQuality: 1 -> 0", diff.Out[^1]);
    }

    [Fact]
    public void As_the_signed_in_user_capture_and_diff_need_no_heading()
    {
        var empty = Run(null, "valorant", "capture");
        Assert.Equal((2, "No VALORANT settings found. Start VALORANT and sign in once."), (empty.Code, empty.Error));
        Settings("EAresIntSettingName::TextureQuality=1");

        var captured = Run(null, "valorant", "capture");
        var diff = Run(null, "valorant", "diff");

        Assert.Equal((0, "Saved 1 settings files."), (captured.Code, captured.Out[0]));
        Assert.Equal(0, diff.Code);
        Assert.StartsWith("No changes since ", Assert.Single(diff.Out));
        // The capture is the temp profile's, beside its VALORANT folder.
        Assert.True(File.Exists(_capturePath));
    }

    [Fact]
    public void The_report_as_another_account_names_the_profile_on_every_exit()
    {
        var empty = Run(Admin, "valorant");
        Assert.Equal((0, @"No VALORANT settings in the profile of PC\admin, the account Zeroframe runs as, not of PC\player. For PC\player's, run zeroframe valorant in a terminal that isn't elevated, as PC\player."),
            (empty.Code, Assert.Single(empty.Out)));

        Settings("EAresIntSettingName::TextureQuality=1");
        var missing = Run(Admin, "valorant", "--account", "0a1b2c3d");
        Assert.Equal(2, missing.Code);
        Assert.Equal(@"No account ""0a1b2c3d"" in the VALORANT settings of PC\admin, the account Zeroframe runs as, not of PC\player. Accounts there: e5d3f550-br. For PC\player's, run zeroframe valorant in a terminal that isn't elevated, as PC\player.", missing.Error);

        var report = Run(Admin, "valorant", "--account", "e5d3f550");
        Assert.Equal(0, report.Code);
        Assert.Equal(Heading, report.Out[0]);
        Assert.StartsWith("VALORANT settings, account e5d3f550-br", report.Out[1]);
    }
}
