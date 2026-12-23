using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class DefenderExclusionTests
{
    private static readonly DefenderExclusionOp Op = new() { Game = ExcludedGame.Valorant };

    // As the Riot Client writes it on this PC.
    private static FakePlatform Installed(string location = "D:/Riot Games/VALORANT/live")
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKCU, DefenderExclusionHandler.ValorantUninstallKey, "InstallLocation", RegValue.String(location));
        return fake;
    }

    [Fact]
    public void The_Riot_Games_folder_is_excluded_and_undo_removes_only_that()
    {
        var fake = Installed();
        fake.Defender.Paths.Add(@"C:\Builds");
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);

        var before = handler.Evaluate(Op);
        Assert.Equal((OpStatus.Pending, @"D:\Riot Games"), (before.Status, before.Target));
        var snapshot = handler.Capture(Op);
        handler.Apply(Op);

        Assert.Equal([@"C:\Builds", @"D:\Riot Games"], fake.Defender.Paths);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(Op).Status);

        handler.Restore(Op, snapshot);

        Assert.Equal([@"C:\Builds"], fake.Defender.Paths);
    }

    [Fact]
    public void An_exclusion_the_user_had_stays_after_undo()
    {
        var fake = Installed();
        fake.Defender.Paths.Add(@"d:\riot games\");
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);

        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(Op).Status);
        var snapshot = handler.Capture(Op);
        handler.Apply(Op);
        handler.Restore(Op, snapshot);

        Assert.Equal([@"d:\riot games\"], fake.Defender.Paths);
    }

    [Fact]
    public void Undo_finds_the_exclusion_however_Defender_lists_it()
    {
        var fake = Installed();
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);
        var snapshot = handler.Capture(Op);
        handler.Apply(Op);
        fake.Defender.Paths[0] = @"D:\RIOT GAMES\";

        handler.Restore(Op, snapshot);

        Assert.Empty(fake.Defender.Paths);
    }

    [Theory]
    [InlineData(null)]
    [InlineData("E:/Games/VALORANT/live")]
    [InlineData("Riot Games/VALORANT/live")]
    [InlineData("//nas/Riot Games/VALORANT/live")]
    [InlineData("C:/Riot Games*/VALORANT/live")]
    public void Nothing_is_excluded_without_VALORANT_in_a_Riot_Games_folder(string? location)
    {
        var fake = location is null ? new FakePlatform() : Installed(location);
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(Op).Status);
        Assert.Throws<InvalidOperationException>(() => handler.Capture(Op));
        Assert.Throws<InvalidOperationException>(() => handler.Apply(Op));
        Assert.Empty(fake.Defender.Paths);
    }

    [Fact]
    public void Exclusions_tamper_protection_guards_are_left_to_the_organization()
    {
        var fake = Installed();
        fake.Registry.Set(RegHive.HKLM, DefenderExclusionHandler.DefenderFeaturesKey, "TPExclusions", RegValue.Dword(1));
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(Op).Status);
    }

    [Fact]
    public void An_exclusion_Defender_drops_fails_the_apply_and_rolls_back_cleanly()
    {
        var fake = Installed();
        fake.Defender.Keeps = false;
        IOperationHandler handler = new DefenderExclusionHandler(fake.Context);
        var snapshot = handler.Capture(Op);

        Assert.Throws<InvalidOperationException>(() => handler.Apply(Op));
        handler.Restore(Op, snapshot);
        Assert.Empty(fake.Defender.Paths);
    }

    [Fact]
    public void Without_admin_the_state_is_unknown()
    {
        var fake = Installed();
        fake.Defender.Admin = false;
        var engine = new TweakEngine(fake.Context, new ReadOnlyJournal());

        var report = engine.Evaluate(TweakCatalog.LoadEmbedded().Find("services.defender-valorant")!);

        Assert.Equal((TweakState.Unknown, "Needs admin to read"), (report.State, report.Ops.Single().Evaluation.Note));
    }

    private sealed class ReadOnlyJournal : IJournalStore
    {
        public bool CanRead => false;
        public void CreateBatch(JournalBatch batch) => throw new NotSupportedException();
        public void SaveEntry(string batchId, JournalEntry entry) => throw new NotSupportedException();
        public JournalBatch? Load(string id) => null;
        public IReadOnlyList<BatchSummary> List() => [];
    }

    [Theory]
    [InlineData(@"C:\Riot Games", @"C:\Riot Games\VALORANT\live")]
    [InlineData(@"D:\Games\Riot Games", @"D:\Games\Riot Games\VALORANT\live")]
    [InlineData(@"D:\Riot Games", @"D:\Riot Games")]
    public void Only_a_Riot_Games_folder_holding_the_install_may_be_excluded(string folder, string install) =>
        Assert.Null(Guardrails.DefenderExclusionProblem(folder, install));

    [Theory]
    [InlineData(@"C:\", @"C:\Riot Games\VALORANT\live")]
    [InlineData(@"C:\Windows", @"C:\Windows\VALORANT\live")]
    [InlineData(@"C:\Riot Games", @"D:\Riot Games\VALORANT\live")]
    [InlineData(@"C:\Riot Games", @"C:\Riot Games Old\VALORANT\live")]
    [InlineData(@"\\nas\share\Riot Games", @"\\nas\share\Riot Games\VALORANT\live")]
    [InlineData(@"%ProgramFiles%\Riot Games", @"%ProgramFiles%\Riot Games\VALORANT\live")]
    [InlineData(@"C:\*\Riot Games", @"C:\x\Riot Games\VALORANT\live")]
    [InlineData(@"C:\x\..\Riot Games", @"C:\x\..\Riot Games\VALORANT\live")]
    [InlineData(@"C:\Riot Games\:{ScanTrigger:OnDemand}", @"C:\Riot Games\:{ScanTrigger:OnDemand}\VALORANT")]
    [InlineData(@"C:\\Riot Games", @"C:\\Riot Games\VALORANT\live")]
    public void Nothing_else_is_ever_excluded(string folder, string install) =>
        Assert.NotNull(Guardrails.DefenderExclusionProblem(folder, install));
}
