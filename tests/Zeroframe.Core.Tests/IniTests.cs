using System.Text;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class IniTests
{
    private const string AccountA = @"%LOCALAPPDATA%\Game\a\Settings.ini";
    private const string AccountB = @"%LOCALAPPDATA%\Game\b\Settings.ini";

    private static readonly IniOp Op = new()
    {
        Path = @"%LOCALAPPDATA%\Game\*\Settings.ini", Section = "S", Key = "Mode", Value = "0", RequiresClosed = ["Game"],
    };

    [Fact]
    public void Set_changes_one_line_and_keeps_everything_else()
    {
        using var temp = new TempFolder();
        var file = temp.Write("a.ini", "; comment\r\n[S]\r\nA=1\r\nb = 2\r\n\r\n[T]\r\nC=3\r\n", new UTF8Encoding(encoderShouldEmitUTF8Identifier: true));

        var document = IniDocument.Load(file);
        document.Set("s", "B", "5");
        document.Set("S", "New", "x");
        document.Save(file);

        var bytes = File.ReadAllBytes(file);
        Assert.Equal(new byte[] { 0xEF, 0xBB, 0xBF }, bytes[..3]);
        Assert.Equal("; comment\r\n[S]\r\nA=1\r\nb=5\r\nNew=x\r\n\r\n[T]\r\nC=3\r\n", Encoding.UTF8.GetString(bytes[3..]));
        Assert.False(File.Exists(file + ".zeroframe-tmp"));
    }

    [Fact]
    public void Null_removes_a_key_and_a_missing_section_is_appended()
    {
        using var temp = new TempFolder();
        var file = temp.Write("a.ini", "[S]\nA=1\nB=2");

        var document = IniDocument.Load(file);
        document.Set("S", "A", null);
        document.Set("New", "K", "v");
        document.Save(file);

        Assert.Equal("[S]\nB=2\n\n[New]\nK=v", File.ReadAllText(file));
        Assert.Equal("v", IniDocument.Load(file).Get("new", "k"));
        Assert.Null(IniDocument.Load(file).Get("S", "A"));
    }

    [Fact]
    public void An_empty_file_gets_its_first_section_on_the_first_line()
    {
        using var temp = new TempFolder();
        var file = temp.Write("a.ini", "");

        var document = IniDocument.Load(file);
        document.Set("S", "K", "v");
        document.Save(file);

        Assert.Equal("[S]\r\nK=v\r\n", File.ReadAllText(file));
    }

    [Fact]
    public void A_file_in_another_code_page_is_refused_not_rewritten()
    {
        using var temp = new TempFolder();
        var file = temp.Write("a.ini", "[S]\r\nName=José\r\n", Encoding.Latin1);

        Assert.Throws<InvalidDataException>(() => IniDocument.Load(file));
    }

    [Fact]
    public void Find_expands_variables_and_matches_one_folder_per_star()
    {
        using var temp = new TempFolder();
        var a = temp.Write(@"acc1\Client\x.ini", "");
        var b = temp.Write(@"acc2\Client\x.ini", "");
        temp.Write(@"acc3\Other\x.ini", "");
        temp.Write(@"Client\x.ini", "");
        const string variable = "ZEROFRAME_TEST_INI_ROOT";
        Environment.SetEnvironmentVariable(variable, temp.Root);
        try
        {
            var files = new FileIniFiles();

            Assert.Equal(new[] { a, b }, files.Find(temp.Root + @"\*\Client\x.ini"));
            Assert.Equal(new[] { a, b }, files.Find($@"%{variable}%\*\Client\x.ini"));
            Assert.Empty(files.Find(@"%ZEROFRAME_TEST_UNSET_VARIABLE%\*\Client\x.ini"));
        }
        finally
        {
            Environment.SetEnvironmentVariable(variable, null);
        }
    }

    [Fact]
    public void Ini_op_sets_every_matching_file_and_undo_restores_each()
    {
        var fake = new FakePlatform();
        fake.Ini.Set(AccountA, "S", "Mode", "1");
        fake.Ini.AddFile(AccountB);
        IOperationHandler handler = new IniHandler(fake.Context);

        Assert.Equal(OpStatus.Pending, handler.Evaluate(Op).Status);
        var snapshot = handler.Capture(Op);
        handler.Apply(Op);

        Assert.Equal("0", fake.Ini.Get(AccountA, "S", "Mode"));
        Assert.Equal("0", fake.Ini.Get(AccountB, "S", "Mode"));
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(Op).Status);

        // Through JSON, as the journal stores it.
        handler.Restore(Op, JsonNode.Parse(snapshot!.ToJsonString()));

        Assert.Equal("1", fake.Ini.Get(AccountA, "S", "Mode"));
        Assert.Null(fake.Ini.Get(AccountB, "S", "Mode"));
    }

    [Fact]
    public void Ini_op_refuses_while_the_game_runs()
    {
        var fake = new FakePlatform();
        fake.Ini.Set(AccountA, "S", "Mode", "1");
        fake.Processes.Running.Add("Game");
        IOperationHandler handler = new IniHandler(fake.Context);

        Assert.Contains("Close Game", handler.Evaluate(Op).Note);
        Assert.Contains("Close Game", Assert.Throws<InvalidOperationException>(() => handler.Capture(Op)).Message);
        var error = Assert.Throws<InvalidOperationException>(() => handler.Apply(Op));
        Assert.Contains("Close Game", error.Message);
        Assert.Equal("1", fake.Ini.Get(AccountA, "S", "Mode"));
    }

    [Fact]
    public void Ini_note_keeps_the_file_count_while_the_game_runs()
    {
        var fake = new FakePlatform();
        fake.Ini.Set(AccountA, "S", "Mode", "1");
        fake.Ini.AddFile(AccountB);
        fake.Processes.Running.Add("Game");
        IOperationHandler handler = new IniHandler(fake.Context);

        Assert.Equal("2 files. Close Game before applying.", handler.Evaluate(Op).Note);
    }

    [Fact]
    public void VALORANT_settings_wait_for_the_Riot_Client_too()
    {
        var catalog = TweakCatalog.LoadEmbedded();
        var ops = catalog.Tweaks.Where(t => t.Category == "valorant").SelectMany(t => t.Operations).OfType<IniOp>().ToList();
        var fake = FakePlatform.FreshInstall(catalog);
        fake.Processes.Running.Add("Riot Client");
        IOperationHandler handler = new IniHandler(fake.Context);

        Assert.NotEmpty(ops);
        Assert.All(ops, op => Assert.Equal(["VALORANT-Win64-Shipping", "VALORANT", "Riot Client", "RiotClientServices"], op.RequiresClosed));
        Assert.Equal("Close Riot Client first: Zeroframe changes this file only while it's closed.",
            Assert.Throws<InvalidOperationException>(() => handler.Apply(ops[0])).Message);
    }

    [Fact]
    public void Ini_undo_waits_for_the_game_only_when_a_file_changed()
    {
        var fake = new FakePlatform();
        fake.Ini.Set(AccountA, "S", "Mode", "1");
        IOperationHandler handler = new IniHandler(fake.Context);
        var snapshot = JsonNode.Parse(handler.Capture(Op)!.ToJsonString());
        fake.Processes.Running.Add("Game");

        // As after an apply refused before it wrote anything.
        handler.Restore(Op, snapshot);

        fake.Processes.Running.Clear();
        handler.Apply(Op);
        fake.Processes.Running.Add("Game");
        Assert.Contains("Close Game", Assert.Throws<InvalidOperationException>(() => handler.Restore(Op, snapshot)).Message);
        Assert.Equal("0", fake.Ini.Get(AccountA, "S", "Mode"));
    }

    [Fact]
    public void Ini_op_without_a_settings_file_does_not_apply()
    {
        IOperationHandler handler = new IniHandler(new FakePlatform().Context);

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(Op).Status);
    }

    [Theory]
    [InlineData(@"C:\Windows\system.ini")]
    [InlineData(@"%WINDIR%\system.ini")]
    [InlineData(@"%LOCALAPPDATA%\..\..\x.ini")]
    [InlineData(@"%LOCALAPPDATA%\Game/../../x.ini")]
    [InlineData(@"%LOCALAPPDATA%\%WINDIR%\x.ini")]
    [InlineData(@"%LOCALAPPDATA%\Game\x.txt")]
    public void Ini_files_outside_the_users_app_data_are_refused(string path)
    {
        Assert.NotNull(Guardrails.Check(Op with { Path = path }));
    }

    [Fact]
    public void Ini_files_in_the_users_app_data_are_allowed()
    {
        Assert.Null(Guardrails.Check(Op));
        Assert.Null(Guardrails.Check(Op with { Path = @"%APPDATA%\Game\Settings.ini" }));
    }

    [Fact]
    public void Toolhelp_finds_this_process_by_image_name()
    {
        var processes = new WindowsProcesses();

        Assert.True(processes.IsRunning(Path.GetFileNameWithoutExtension(Environment.ProcessPath!)));
        Assert.False(processes.IsRunning("zeroframe-no-such-process-" + Guid.NewGuid().ToString("N")));
    }
}
