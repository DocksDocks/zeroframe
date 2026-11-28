using System.Text.Json;
using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Tests;

/// <summary>"zeroframe operations", which scripts/undo-check.ps1 reads.</summary>
public class CliOperationsTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private static AppliedTweak InEffect(string tweakId, params Operation[] operations) =>
        new(tweakId, ["b1"], operations.Select((op, i) => new JournalEntry
        {
            Seq = i, TweakId = tweakId, OpIndex = i, Description = "d", Operation = op, At = DateTimeOffset.UnixEpoch,
            Status = EntryStatus.Applied,
        }).ToList());

    [Fact]
    public void Every_catalog_operation_is_listed_with_its_tweak()
    {
        var rows = Commands.OperationRows(Catalog, []);

        Assert.Equal(Catalog.Tweaks.Sum(t => t.Operations.Length), rows.Count);
        Assert.All(Catalog.Tweaks, t => Assert.Equal(t.Operations, rows.Where(r => r.Tweak == t.Id).Select(r => r.Operation)));
    }

    [Fact]
    public void The_journal_adds_what_the_catalog_lacks_and_not_what_it_has()
    {
        var tweak = Catalog.Tweaks.First(t => t.Operations.Any(op => op is RegistryOp));
        var catalogOp = tweak.Operations.First(op => op is RegistryOp);
        // As the journal loads it: the same operation, read back from JSON.
        var reloaded = JsonSerializer.Deserialize<Operation>(JsonSerializer.Serialize(catalogOp, ZeroframeJson.Options), ZeroframeJson.Options)!;
        var fix = new RegistryOp
        {
            Hive = RegHive.HKLM, Path = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile",
            Name = "SystemResponsiveness", Value = JsonSerializer.SerializeToElement(20),
        };

        var rows = Commands.OperationRows(Catalog, [InEffect(tweak.Id, reloaded), InEffect("scan.system-responsiveness", fix)]);

        Assert.Equal(Catalog.Tweaks.Sum(t => t.Operations.Length) + 1, rows.Count);
        Assert.Equal(new Commands.OperationRow("scan.system-responsiveness", fix), rows[^1]);
    }

    [Fact]
    public void An_operation_two_tweaks_share_is_listed_for_each()
    {
        var op = new ServiceOp { Name = "DiagTrack", Start = ServiceStart.Disabled };

        var rows = Commands.OperationRows(Catalog, [InEffect("a.one", op), InEffect("a.two", op)]);

        Assert.Equal(["a.one", "a.two"], rows.Where(r => r.Operation == op).Select(r => r.Tweak));
    }

    [Fact]
    public void The_json_names_each_operation_kind()
    {
        var json = JsonSerializer.Serialize(Commands.OperationRows(Catalog, []), ZeroframeJson.Options);

        using var document = JsonDocument.Parse(json);
        var kinds = document.RootElement.EnumerateArray().Select(r => r.GetProperty("operation").GetProperty("kind").GetString()).ToHashSet();
        Assert.Contains("registry", kinds);
        Assert.Contains("service", kinds);
        Assert.Contains("appxRemove", kinds);
        Assert.Equal(Catalog.Tweaks[0].Id, document.RootElement[0].GetProperty("tweak").GetString());
    }
}
