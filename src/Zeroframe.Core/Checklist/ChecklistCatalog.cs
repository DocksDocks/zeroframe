using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Checklist;

/// <summary>
/// The checklist's text, embedded from Checklist/*.json and each game module's &lt;id&gt;.checklist.json. What the check finds
/// for each item comes from <see cref="ChecklistBuilder"/>.
/// </summary>
public sealed partial class ChecklistCatalog
{
    public const string ResourcePrefix = "Zeroframe.Checklist.";

    private readonly Dictionary<string, ChecklistEntry> _byId;

    public ChecklistCatalog(IReadOnlyList<ChecklistEntry> entries)
    {
        Entries = entries;
        _byId = entries.GroupBy(e => e.Id, StringComparer.Ordinal).ToDictionary(g => g.Key, g => g.First(), StringComparer.Ordinal);
    }

    /// <summary>In file order, the files by resource name, so each section keeps the order its files give.</summary>
    public IReadOnlyList<ChecklistEntry> Entries { get; }

    public ChecklistEntry? Find(string id) => _byId.GetValueOrDefault(id);

    private static readonly Lazy<ChecklistCatalog> Embedded = new(LoadEmbeddedCore);

    /// <summary>
    /// Loads the entries embedded in this assembly. Throws when one fails validation or a game module's id is a core section.
    /// </summary>
    public static ChecklistCatalog LoadEmbedded() => Embedded.Value;

    private static ChecklistCatalog LoadEmbeddedCore()
    {
        var assembly = typeof(ChecklistCatalog).Assembly;
        var entries = assembly.GetManifestResourceNames()
            .Where(n => n.StartsWith(ResourcePrefix, StringComparison.Ordinal) && n.EndsWith(".json", StringComparison.Ordinal))
            .Order(StringComparer.Ordinal)
            .SelectMany(n => Parse(assembly, n))
            .ToArray();
        var catalog = new ChecklistCatalog(entries);
        List<string> errors = [.. ModuleRefusals(GameModules.All), .. catalog.Validate()];
        return errors.Count == 0
            ? catalog
            : throw new InvalidDataException("Checklist is invalid:\n" + string.Join("\n", errors));
    }

    private static ChecklistEntry[] Parse(Assembly assembly, string resource)
    {
        using var stream = assembly.GetManifestResourceStream(resource)
            ?? throw new InvalidDataException($"Missing resource {resource}");
        try
        {
            return JsonSerializer.Deserialize<ChecklistEntry[]>(stream, ZeroframeJson.Options)
                ?? throw new InvalidDataException($"{resource} is empty");
        }
        catch (JsonException e)
        {
            throw new InvalidDataException($"{resource}: {e.Message}", e);
        }
    }

    // The section part is a core section or a game module's id, both lowercase words with dashes.
    [GeneratedRegex(@"^[a-z0-9]+(-[a-z0-9]+)*(\.[a-z0-9]+(-[a-z0-9]+)*)+$")]
    private static partial Regex IdPattern();

    private const string Bios = "bios";
    private const string Monitor = "monitor";
    private const string Nvidia = "nvidia";
    private const string Network = "network";

    /// <summary>The sections every PC can have, whatever games it plays; a game module's id is never one.</summary>
    public static IReadOnlyList<string> CoreSections { get; } = [Bios, Monitor, Nvidia, Network];

    /// <summary>
    /// Every section in the checklist's order: the PC's own (BIOS, monitor, NVIDIA), each game module's in registry order,
    /// then the network.
    /// </summary>
    public static IReadOnlyList<string> Sections(IReadOnlyList<IGameModule> modules) =>
        [Bios, Monitor, Nvidia, .. modules.Select(m => m.Id), Network];

    /// <summary>Why <paramref name="modules"/> can't add their sections to the checklist (<see cref="GameModules.Refusals"/>).</summary>
    public static IReadOnlyList<string> ModuleRefusals(IReadOnlyList<IGameModule> modules) =>
        GameModules.Refusals(modules, CoreSections.ToHashSet(StringComparer.Ordinal));

    /// <summary>Checks every rule an entry must satisfy beside <see cref="GameModules.All"/>. Returns one message per problem.</summary>
    public IReadOnlyList<string> Validate() => Validate(GameModules.All);

    /// <summary>
    /// Checks every rule an entry must satisfy beside <paramref name="modules"/>, whose ids are the game sections and whose
    /// settings facts a row may name. Returns one message per problem.
    /// </summary>
    public IReadOnlyList<string> Validate(IReadOnlyList<IGameModule> modules)
    {
        var sections = Sections(modules);
        HashSet<string> knownFacts = [.. Facts.Known, .. modules.Select(m => m.Settings?.Fact).OfType<string>()];
        var errors = new List<string>();
        foreach (var group in Entries.GroupBy(e => e.Id).Where(g => g.Count() > 1))
            errors.Add($"{group.Key}: duplicate id");

        foreach (var e in Entries)
        {
            void Error(string message) => errors.Add($"{e.Id}: {message}");

            if (!IdPattern().IsMatch(e.Id))
                Error("id must look like section.name-with-dashes");
            if (!sections.Contains(e.Section))
                Error($"unknown section \"{e.Section}\"");
            if (!e.Id.StartsWith(e.Section + ".", StringComparison.Ordinal))
                Error($"id must start with its section \"{e.Section}.\"");
            if (string.IsNullOrWhiteSpace(e.Title) || string.IsNullOrWhiteSpace(e.Why))
                Error("title and why are required");
            if (e.Steps.Length == 0 || e.Steps.Any(string.IsNullOrWhiteSpace))
                Error("needs at least one step, and no empty ones");
            if (e.Sources.Length == 0)
                Error("needs at least one source");
            if (e.Tweak is { } tweak && !IdPattern().IsMatch(tweak))
                Error($"tweak \"{tweak}\" must be a tweak id such as ads.firmware-app-installs");
            foreach (var s in e.Sources.Where(s => string.IsNullOrWhiteSpace(s.Label) || !Uri.TryCreate(s.Url, UriKind.Absolute, out var uri) || uri.Scheme != Uri.UriSchemeHttps && uri.Scheme != Uri.UriSchemeHttp))
                Error($"source \"{s.Label}\" needs a label and a web address");
            if (e.AppliesWhen is not { } conditions)
                Error("appliesWhen is required: the facts the row needs, or [] for every PC");
            else
                foreach (var condition in conditions.Where(c => !knownFacts.Contains(c.TrimStart('!'))))
                    Error($"unknown fact \"{condition}\" in appliesWhen");
        }
        return errors;
    }
}
