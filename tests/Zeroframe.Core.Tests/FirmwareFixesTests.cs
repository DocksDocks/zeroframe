using Zeroframe.Core.Checklist;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Tests;

public class FirmwareFixesTests
{
    private const string Pattern = @"^C(?<major>[0-9]+)(?<minor>[a-z]?)\z";
    private static readonly Source Bulletin = new("Contoso: security bulletin", "https://example.com/bulletin");

    private static FirmwareFix Fix(string version, string cve = "CVE-2000-0001", Source? source = null) =>
        new(version, "a fictional flaw", cve, source ?? Bulletin);

    /// <summary>A fictional board with one line: C, a number, then an optional letter.</summary>
    private static FirmwareFixes Contoso(IReadOnlyList<FirmwareFix>? fixes = null, string pattern = Pattern,
        string supportPage = "https://example.com/x1/bios") => new(
    [
        new FirmwareBoard(["Contoso", "Contoso Ltd."], "X1 Board",
            [new FirmwareLine("1.0", pattern, supportPage, fixes ?? [Fix("C4"), Fix("C8b", "CVE-2000-0002")])]),
    ]);

    [Fact]
    public void The_embedded_data_validates()
    {
        var data = FirmwareFixes.LoadEmbedded();

        Assert.Empty(data.Validate());
        Assert.NotEmpty(data.Boards);
    }

    [Fact]
    public void A_listed_board_gets_the_fixes_its_version_lacks()
    {
        var data = Contoso();
        var (_, line) = data.Find(new FirmwareInfo("C3", null, "contoso ltd.", "x1 board"))!.Value;

        Assert.Equal(["C4", "C8b"], FirmwareFixes.Missing(line, "C3").Select(f => f.Version));
        Assert.Equal(["C8b"], FirmwareFixes.Missing(line, "C8a").Select(f => f.Version));
        Assert.Empty(FirmwareFixes.Missing(line, "C9"));
    }

    [Fact]
    public void Another_board_or_a_version_of_no_line_finds_nothing()
    {
        var data = Contoso();

        Assert.Null(data.Find(new FirmwareInfo("C3", null, "Fabrikam", "X1 Board")));
        Assert.Null(data.Find(new FirmwareInfo("C3", null, "Contoso", "X2 Board")));
        Assert.Null(data.Find(new FirmwareInfo("Q3", null, "Contoso", "X1 Board")));
        Assert.Null(data.Find(new FirmwareInfo(null, null, "Contoso", "X1 Board")));
    }

    [Theory]
    [InlineData("C9", "C10", -1)]
    [InlineData("C20d", "C20g", -1)]
    [InlineData("C22d", "C22d", 0)]
    [InlineData("C22", "C22a", -1)]
    public void Versions_of_a_line_order_by_number_then_letter(string a, string b, int expected)
    {
        var line = Contoso().Boards[0].Lines[0];

        Assert.Equal(expected, Math.Sign(FirmwareFixes.Compare(line, a, b)!.Value));
        Assert.Null(FirmwareFixes.Compare(line, "CB", "C22d"));
    }

    [Theory]
    [InlineData("order", "ascend")]
    [InlineData("off the line", "isn't a version of its line")]
    [InlineData("cve", "CVE")]
    [InlineData("source", "https")]
    [InlineData("support page", "https")]
    [InlineData("groups", "major")]
    [InlineData("pattern", "pattern")]
    [InlineData("two lines", "more than one line")]
    public void Broken_data_fails_validation(string broken, string message)
    {
        var data = broken switch
        {
            "order" => Contoso([Fix("C8b"), Fix("C4")]),
            "off the line" => Contoso([Fix("Q4")]),
            "cve" => Contoso([Fix("C4", "CVE-12")]),
            "source" => Contoso([Fix("C4", source: new("Contoso", "http://example.com/bulletin"))]),
            "support page" => Contoso(supportPage: "http://example.com/x1/bios"),
            "groups" => Contoso(pattern: "^C[0-9]+$"),
            "pattern" => Contoso(pattern: "^C(?<major>[0-9]+"),
            _ => new FirmwareFixes(
            [
                new FirmwareBoard(["Contoso"], "X1 Board",
                [
                    new FirmwareLine("1.0", Pattern, "https://example.com/x1/bios", [Fix("C4")]),
                    new FirmwareLine("2.0", @"^C(?<major>[0-9]+)(?<minor>[a-z]?)\z", "https://example.com/x1/bios2", [Fix("C5")]),
                ]),
            ]),
        };

        Assert.Contains(data.Validate(), error => error.Contains(message, StringComparison.Ordinal));
    }
}
