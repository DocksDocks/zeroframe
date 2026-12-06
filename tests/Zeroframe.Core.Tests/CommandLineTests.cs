using Zeroframe.Cli;

namespace Zeroframe.Core.Tests;

/// <summary>Parsing only: Commands.Run is never called, since an elevated test run would change the PC.</summary>
public class CommandLineTests
{
    [Fact]
    public void No_arguments_mean_help()
    {
        var line = CommandLine.Parse([]);

        Assert.Equal("help", line.Verb);
        Assert.Empty(line.Positional);
    }

    [Fact]
    public void The_verb_is_lowercased_and_the_rest_kept_in_order()
    {
        var line = CommandLine.Parse(["REVERT", "20260101-120000", "extra"]);

        Assert.Equal("revert", line.Verb);
        Assert.Equal(["20260101-120000", "extra"], line.Positional);
    }

    [Fact]
    public void The_dispatch_lists_its_own_verbs_and_no_game()
    {
        string[] verbs =
        [
            "help", "--help", "-h", "/?", "status", "list", "show", "operations", "plan", "scan", "drivers", "nvidia", "checklist",
            "apply", "setup", "select", "history", "revert", "export-profile",
        ];

        Assert.Equal(verbs.Order(StringComparer.Ordinal), Commands.Verbs.Keys.Order(StringComparer.Ordinal));
        Assert.DoesNotContain("valorant", Commands.Verbs.Keys);
    }

    [Theory]
    [InlineData("restart")]
    [InlineData("yes")]
    [InlineData("dry-run")]
    [InlineData("no-restore-point")]
    [InlineData("all")]
    [InlineData("reset")]
    public void Flags_are_set_by_name_alone(string flag)
    {
        string[] flags = ["restart", "yes", "dry-run", "no-restore-point", "all", "reset"];

        var line = CommandLine.Parse(["setup", "--" + flag]);

        Assert.Equal([flag], flags.Where(line.Has));
        Assert.Empty(line.Positional);
    }

    [Fact]
    public void Restart_comes_with_the_other_options_of_setup()
    {
        var line = CommandLine.Parse(["setup", "--include", "apps.maps", "--restart", "--yes"]);

        Assert.True(line.Has("restart"));
        Assert.True(line.Has("yes"));
        Assert.Equal(["apps.maps"], line.Values("include"));
    }

    [Fact]
    public void A_flag_given_a_value_is_refused()
    {
        var e = Assert.Throws<UsageException>(() => CommandLine.Parse(["setup", "--restart=yes"]));

        Assert.Equal("Unknown option --restart.", e.Message);
    }

    [Fact]
    public void A_value_follows_its_option_or_an_equals_sign()
    {
        var spaced = CommandLine.Parse(["apply", "--profile", "my pc.json"]);
        var joined = CommandLine.Parse(["apply", "--profile=my pc.json"]);

        Assert.Equal("my pc.json", spaced.Value("profile"));
        Assert.Equal("my pc.json", joined.Value("profile"));
        Assert.Empty(spaced.Positional);
    }

    [Fact]
    public void An_option_left_out_has_no_value()
    {
        var line = CommandLine.Parse(["list"]);

        Assert.Null(line.Value("tier"));
        Assert.Empty(line.Values("include"));
        Assert.False(line.Has("yes"));
    }

    [Fact]
    public void A_value_option_at_the_end_needs_its_value()
    {
        var e = Assert.Throws<UsageException>(() => CommandLine.Parse(["list", "--tier"]));

        Assert.Equal("--tier needs a value.", e.Message);
    }

    [Fact]
    public void Commas_and_repeats_add_up_to_one_list()
    {
        var line = CommandLine.Parse(["select", "--include", "apps.maps,apps.xbox-app", "--include=apps.onedrive"]);

        Assert.Equal(["apps.maps", "apps.xbox-app", "apps.onedrive"], line.Values("include"));
    }

    [Fact]
    public void File_options_keep_a_comma_in_the_path()
    {
        var nip = CommandLine.Parse(["nvidia", "--nip", @"C:\Saves, old\profiles.nip"]);
        var html = CommandLine.Parse(["checklist", @"--html=C:\Pages\a,b.html"]);
        var profile = CommandLine.Parse(["plan", "--profile", " home,office.json"]);

        Assert.Equal(@"C:\Saves, old\profiles.nip", nip.Value("nip"));
        Assert.Equal(@"C:\Pages\a,b.html", html.Value("html"));
        Assert.Equal(" home,office.json", profile.Value("profile"));
    }

    [Theory]
    [InlineData("nvidia", "nip")]
    [InlineData("checklist", "html")]
    [InlineData("plan", "profile")]
    public void A_file_option_followed_by_another_option_has_no_value(string verb, string option)
    {
        var e = Assert.Throws<UsageException>(() => CommandLine.Parse([verb, "--" + option, "--yes"]));

        Assert.Equal($"--{option} needs a value.", e.Message);
        // After an equals sign, the same text names a file.
        Assert.Equal("--yes", CommandLine.Parse([verb, $"--{option}=--yes"]).Value(option));
    }

    [Fact]
    public void Blanks_around_and_between_commas_are_dropped()
    {
        var line = CommandLine.Parse(["select", "--exclude", " apps.maps , ,apps.onedrive,"]);

        Assert.Equal(["apps.maps", "apps.onedrive"], line.Values("exclude"));
    }

    [Fact]
    public void A_single_value_option_refuses_two()
    {
        var line = CommandLine.Parse(["list", "--tier", "safe,expert"]);

        var e = Assert.Throws<UsageException>(() => line.Value("tier"));
        Assert.Equal("--tier takes one value.", e.Message);
    }

    [Fact]
    public void Unknown_options_are_refused_whatever_the_verb()
    {
        var e = Assert.Throws<UsageException>(() => CommandLine.Parse(["status", "--verbose"]));

        Assert.Equal("Unknown option --verbose.", e.Message);
    }

    [Fact]
    public void Allow_passes_the_options_a_verb_takes()
    {
        var line = CommandLine.Parse(["setup", "--include", "apps.maps", "--yes", "--restart"]);

        Assert.Null(Record.Exception(() => line.Allow("include", "exclude", "yes", "no-restore-point", "restart")));
    }

    [Fact]
    public void Allow_names_a_flag_the_verb_doesnt_take()
    {
        var line = CommandLine.Parse(["apply", "--restart"]);

        var e = Assert.Throws<UsageException>(() => line.Allow("profile", "yes", "dry-run", "no-restore-point"));
        Assert.Equal("\"apply\" doesn't take --restart.", e.Message);
    }

    [Fact]
    public void Allow_names_a_value_option_the_verb_doesnt_take()
    {
        var line = CommandLine.Parse(["status", "--tier", "safe"]);

        var e = Assert.Throws<UsageException>(() => line.Allow());
        Assert.Equal("\"status\" doesn't take --tier.", e.Message);
    }

    [Fact]
    public void The_positional_count_is_checked_with_the_usage()
    {
        var line = CommandLine.Parse(["show"]);

        var e = Assert.Throws<UsageException>(() => line.ExpectPositional(1, "show <id>"));
        Assert.Equal("Usage: zeroframe show <id>", e.Message);
    }

    [Theory]
    [InlineData("setup", "setup")]
    [InlineData(@"C:\My Files\a.json", @"""C:\My Files\a.json""")]
    public void Arguments_with_spaces_are_quoted_for_the_command_to_copy(string arg, string quoted)
    {
        Assert.Equal(quoted, CommandLine.Quote(arg));
    }
}
