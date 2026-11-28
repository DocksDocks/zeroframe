using System.Text;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Host.Contract;

namespace Zeroframe.Core.Tests;

public class CatalogFixtureTests
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();
    private const string MetadataDeclaration = "export const catalogTweaks: readonly Omit<TweakDetails, \"state\" | \"stateReason\" | \"changes\">[] = ";
    private const string ChoicesDeclaration = "export const setupChoices: Record<string, string> = ";
    private const string SuggestionsDeclaration = "export const suggestRemove: Set<string> = new Set<string>(";

    [Fact]
    public void The_UI_catalog_fixtures_are_up_to_date()
    {
        var path = Path.Combine(HostTests.RepoRoot(), UiCatalogFixtureWriter.RelativePath);
        var expected = UiCatalogFixtureWriter.Generate();
        if (Environment.GetEnvironmentVariable("ZEROFRAME_WRITE_FIXTURES") == "1")
            File.WriteAllText(path, expected, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));

        // Like contract.ts, a checkout may have changed the generated file's line breaks to CRLF.
        Assert.True(File.Exists(path) && File.ReadAllText(path).ReplaceLineEndings("\n") == expected,
            $"{UiCatalogFixtureWriter.RelativePath} is out of date: run CatalogFixtureTests with ZEROFRAME_WRITE_FIXTURES=1 to write it again.");
        Assert.False(File.ReadAllBytes(path).AsSpan().StartsWith(Encoding.UTF8.Preamble),
            "The generated fixtures must be UTF-8 without a BOM.");
    }

    [Fact]
    public void Every_catalog_tweak_has_exactly_its_contract_metadata()
    {
        var text = UiCatalogFixtureWriter.Generate();
        using var metadata = ReadExport(text, MetadataDeclaration, "\n\n" + ChoicesDeclaration);
        var rows = metadata.RootElement.EnumerateArray().ToArray();
        var ordered = Catalog.Tweaks.OrderBy(t => t.Id, StringComparer.Ordinal).ToArray();
        Assert.Equal(ordered.Select(t => t.Id), rows.Select(t => t.GetProperty("id").GetString()));

        // Derive the required fields from the wire contract, so adding metadata there requires updating this writer too.
        var fields = ZeroframeJson.Options.GetTypeInfo(typeof(TweakDetails)).Properties
            .Select(p => p.Name).Except(["state", "stateReason", "changes"], StringComparer.Ordinal).Order(StringComparer.Ordinal).ToArray();
        for (var i = 0; i < ordered.Length; i++)
        {
            var row = rows[i];
            var catalog = JsonSerializer.SerializeToElement(ordered[i], ZeroframeJson.Options);
            Assert.Equal(fields, row.EnumerateObject().Select(p => p.Name).Order(StringComparer.Ordinal));
            foreach (var field in fields)
                Assert.True(JsonElement.DeepEquals(catalog.GetProperty(field), row.GetProperty(field)),
                    $"{ordered[i].Id}: generated {field} differs from the catalog.");
        }
    }

    [Fact]
    public void Setup_choices_and_suggestions_follow_the_catalog_exactly()
    {
        var text = UiCatalogFixtureWriter.Generate();
        using var choices = ReadExport(text, ChoicesDeclaration, "\n\n" + SuggestionsDeclaration);
        using var suggestions = ReadExport(text, SuggestionsDeclaration, ")\n");
        var expectedChoices = Catalog.Tweaks.Where(t => t.AskInSetup).OrderBy(t => t.Id, StringComparer.Ordinal).ToArray();
        var actualChoices = choices.RootElement.EnumerateObject().ToArray();
        Assert.Equal(expectedChoices.Select(t => t.Id), actualChoices.Select(p => p.Name));
        Assert.Equal(expectedChoices.Select(t => t.Loses), actualChoices.Select(p => p.Value.GetString()));
        Assert.Equal(Catalog.Tweaks.Where(t => t.SuggestRemove).Select(t => t.Id).Order(StringComparer.Ordinal),
            suggestions.RootElement.EnumerateArray().Select(v => v.GetString()));
    }

    [Fact]
    public void Generation_is_stable_regardless_of_catalog_enumeration_order()
    {
        var expected = UiCatalogFixtureWriter.Generate(Catalog);
        var reversed = new TweakCatalog(Catalog.Tweaks.Reverse().ToArray());

        Assert.Equal(expected, UiCatalogFixtureWriter.Generate(reversed));
        Assert.Equal(expected, UiCatalogFixtureWriter.Generate());
        Assert.DoesNotContain('\r', expected);
        Assert.EndsWith("\n", expected);
    }

    [Fact]
    public void The_generator_preserves_text_and_uses_wire_enum_names()
    {
        var tweak = Catalog.Tweaks[0] with
        {
            Title = "A \"quoted\" title \u00e9",
            Description = "A path: C:\\Fictional",
            Evidence = Evidence.Situational,
            Tier = Tier.Expert,
            Vanguard = VanguardStatus.Unknown,
            Scope = TweakScope.User,
            RequiresReboot = true,
            EvidenceNote = "First line\r\nSecond line",
            UndoNote = "Keep <the original> & restore it.",
            Sources = [new Source("A \"fictional\" source", "https://example.com/?a=1&b=2")],
            Profiles = ["competitive"],
            DependsOn = ["fictional.dependency"],
            AskInSetup = true,
            Loses = "A \"fictional\" feature",
            SuggestRemove = true,
        };
        var text = UiCatalogFixtureWriter.Generate(new TweakCatalog([tweak]));
        using var metadata = ReadExport(text, MetadataDeclaration, "\n\n" + ChoicesDeclaration);
        using var choices = ReadExport(text, ChoicesDeclaration, "\n\n" + SuggestionsDeclaration);
        using var suggestions = ReadExport(text, SuggestionsDeclaration, ")\n");
        var row = Assert.Single(metadata.RootElement.EnumerateArray());

        Assert.Equal(tweak.Title, row.GetProperty("title").GetString());
        Assert.Equal(tweak.Description, row.GetProperty("description").GetString());
        Assert.Equal(tweak.EvidenceNote, row.GetProperty("evidenceNote").GetString());
        Assert.Equal(tweak.UndoNote, row.GetProperty("undoNote").GetString());
        Assert.Equal("situational", row.GetProperty("evidence").GetString());
        Assert.Equal("expert", row.GetProperty("tier").GetString());
        Assert.Equal("unknown", row.GetProperty("vanguard").GetString());
        Assert.Equal("user", row.GetProperty("scope").GetString());
        Assert.True(row.GetProperty("requiresReboot").GetBoolean());
        Assert.Equal(tweak.Loses, choices.RootElement.GetProperty(tweak.Id).GetString());
        Assert.Equal(tweak.Id, Assert.Single(suggestions.RootElement.EnumerateArray()).GetString());
        Assert.DoesNotContain('\r', text);
    }

    private static JsonDocument ReadExport(string text, string declaration, string end)
    {
        var start = text.IndexOf(declaration, StringComparison.Ordinal);
        Assert.True(start >= 0, $"Missing TypeScript declaration: {declaration}");
        start += declaration.Length;
        var finish = text.IndexOf(end, start, StringComparison.Ordinal);
        Assert.True(finish >= 0, $"Missing end of TypeScript declaration: {declaration}");
        return JsonDocument.Parse(text[start..finish]);
    }
}
