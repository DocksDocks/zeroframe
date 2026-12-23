using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Catalog;

public sealed partial class TweakCatalog
{
    public const string ResourcePrefix = "Zeroframe.Catalog.";
    public static readonly IReadOnlySet<string> KnownProfiles = new HashSet<string>(StringComparer.Ordinal) { "debloat", "competitive" };

    private static readonly Lazy<TweakCatalog> EmbeddedCatalog = new(LoadEmbeddedCore);

    private readonly Dictionary<string, Tweak> _byId;
    private readonly HashSet<string> _packages;
    private readonly Lazy<IReadOnlyDictionary<string, IReadOnlyList<string>>> _dependents;

    public TweakCatalog(IReadOnlyList<Tweak> tweaks)
    {
        Tweaks = tweaks;
        _byId = tweaks.GroupBy(t => t.Id, StringComparer.Ordinal).ToDictionary(g => g.Key, g => g.First(), StringComparer.Ordinal);
        _packages = tweaks.SelectMany(t => t.Operations).OfType<AppxRemoveOp>().Select(o => o.Name).ToHashSet(StringComparer.OrdinalIgnoreCase);
        _dependents = new Lazy<IReadOnlyDictionary<string, IReadOnlyList<string>>>(BuildDependents);
    }

    public IReadOnlyList<Tweak> Tweaks { get; }

    /// <summary>Direct dependents of each tweak id, built lazily on first lookup.</summary>
    internal IReadOnlyDictionary<string, IReadOnlyList<string>> Dependents => _dependents.Value;

    private IReadOnlyDictionary<string, IReadOnlyList<string>> BuildDependents()
    {
        var dependents = new Dictionary<string, List<string>>(StringComparer.Ordinal);
        foreach (var tweak in Tweaks)
        {
            foreach (var prerequisite in tweak.DependsOn)
            {
                if (!dependents.TryGetValue(prerequisite, out var ids))
                    dependents.Add(prerequisite, ids = []);
                ids.Add(tweak.Id);
            }
        }
        return dependents.ToDictionary(kv => kv.Key, kv => (IReadOnlyList<string>)kv.Value, StringComparer.Ordinal);
    }

    /// <summary>A catalog tweak, or the tweak that removes an installed app package the catalog doesn't (<see cref="AppPackages"/>).</summary>
    public Tweak? Find(string id) => _byId.GetValueOrDefault(id) ?? AppPackages.Tweak(this, id);

    /// <summary>A catalog tweak removes the app package.</summary>
    public bool Removes(string package) => _packages.Contains(package);

    /// <summary>
    /// Loads the catalog embedded in this assembly: the core files and each game module's <c>&lt;id&gt;.tweaks.json</c>.
    /// Throws when it fails validation, a tweak sits in the wrong file, or a game module's id is a core category.
    /// </summary>
    public static TweakCatalog LoadEmbedded() => EmbeddedCatalog.Value;

    private static TweakCatalog LoadEmbeddedCore()
    {
        var files = ReadEmbedded();
        var catalog = new TweakCatalog([.. files.SelectMany(f => IsModuleFile(f.File) ? f.Tweaks : f.Tweaks.Select(WaitForGames))]);
        List<string> errors = [.. ModuleRefusals(GameModules.All), .. FileProblems(files, GameModules.All), .. catalog.Validate()];
        return errors.Count == 0
            ? catalog
            : throw new InvalidDataException("Catalog is invalid:\n" + string.Join("\n", errors));
    }

    /// <summary>Each embedded catalog file by resource name (<c>Zeroframe.Catalog.&lt;name&gt;.json</c>), in name order, as written.</summary>
    internal static IReadOnlyList<(string File, Tweak[] Tweaks)> ReadEmbedded()
    {
        var assembly = typeof(TweakCatalog).Assembly;
        return [.. Resources().Select(n => (n, Parse(assembly, n)))];
    }

    private static IEnumerable<string> Resources() => typeof(TweakCatalog).Assembly.GetManifestResourceNames()
        .Where(n => n.StartsWith(ResourcePrefix, StringComparison.Ordinal) && n.EndsWith(".json", StringComparison.Ordinal))
        .Order(StringComparer.Ordinal);

    /// <summary>A game module's tweaks: <c>&lt;id&gt;.tweaks.json</c> in its folder.</summary>
    private const string ModuleSuffix = ".tweaks";

    /// <summary>"Zeroframe.Catalog.valorant.tweaks.json" → "valorant.tweaks".</summary>
    private static string FileName(string resource) => resource[ResourcePrefix.Length..^".json".Length];

    private static bool IsModuleFile(string resource) => FileName(resource).EndsWith(ModuleSuffix, StringComparison.Ordinal);

    /// <summary>
    /// Why a tweak sits in the wrong file: one that needs a game's installed fact (<see cref="GameDetection.Fact"/>) belongs in
    /// that game's <c>&lt;id&gt;.tweaks.json</c>, and every tweak there needs it. Empty when every tweak is where it belongs.
    /// </summary>
    internal static IReadOnlyList<string> FileProblems(IReadOnlyList<(string File, Tweak[] Tweaks)> files, IReadOnlyList<IGameModule> modules)
    {
        var owners = modules.Where(m => m.Detection is not null).ToDictionary(m => m.Detection!.Fact, StringComparer.Ordinal);
        var problems = new List<string>();
        foreach (var (file, tweaks) in files)
        {
            IGameModule? module = null;
            if (IsModuleFile(file))
            {
                var id = FileName(file)[..^ModuleSuffix.Length];
                module = modules.FirstOrDefault(m => m.Id == id);
                if (module is null)
                    problems.Add($"{file}: no game module has the id {id}");
                else if (module.Detection is null)
                    problems.Add($"{file}: Zeroframe can't tell whether {module.Name} is installed, so it has no tweaks");
                if (module?.Detection is null)
                    continue;
            }
            foreach (var t in tweaks)
            {
                foreach (var fact in t.AppliesWhen.Where(c => owners.TryGetValue(c, out var owner) && owner != module))
                    problems.Add($"{t.Id}: it needs {fact}, so it belongs in {owners[fact].Id}{ModuleSuffix}.json");
                if (module?.Detection is { } detection && !t.AppliesWhen.Contains(detection.Fact))
                    problems.Add($"{t.Id}: a tweak in {module.Id}{ModuleSuffix}.json needs {detection.Fact}");
            }
        }
        return problems;
    }

    /// <summary>
    /// The categories a game module's id can't take, since the module's tweaks would share their ids: each core file's,
    /// the scanner's fixes' and the session tweaks'. A module's own category is never one of them.
    /// </summary>
    private static readonly Lazy<IReadOnlySet<string>> CoreCategories = new(() => new HashSet<string>(
        [.. Resources().Where(n => !IsModuleFile(n)).Select(FileName), TweakPrefixes.Scan[..^1], SessionPrefix[..^1]],
        StringComparer.Ordinal));

    /// <summary>Why <paramref name="modules"/> can't add their tweaks to this catalog (<see cref="GameModules.Refusals"/>).</summary>
    internal static IReadOnlyList<string> ModuleRefusals(IReadOnlyList<IGameModule> modules) =>
        GameModules.Refusals(modules, CoreCategories.Value);

    /// <summary>
    /// A core tweak's display and driver changes wait for every game module's processes (<see cref="GameModules.Processes"/>):
    /// the core files name no game.
    /// </summary>
    private static Tweak WaitForGames(Tweak t) => t.Operations.Any(op => op is DisplayRefreshOp or DriverUpdateOp)
        ? t with
        {
            Operations = [.. t.Operations.Select(op => op switch
            {
                DisplayRefreshOp display => display with { RequiresClosed = WithGames(display.RequiresClosed) },
                DriverUpdateOp driver => driver with { RequiresClosed = WithGames(driver.RequiresClosed) },
                _ => op,
            })],
        }
        : t;

    private static string[] WithGames(string[] processes) => [.. processes.Union(GameModules.Processes, StringComparer.OrdinalIgnoreCase)];

    private static Tweak[] Parse(Assembly assembly, string resource)
    {
        using var stream = assembly.GetManifestResourceStream(resource)
            ?? throw new InvalidDataException($"Missing resource {resource}");
        try
        {
            return JsonSerializer.Deserialize<Tweak[]>(stream, ZeroframeJson.Options)
                ?? throw new InvalidDataException($"{resource} is empty");
        }
        catch (JsonException e)
        {
            throw new InvalidDataException($"{resource}: {e.Message}", e);
        }
    }

    // The category part is a core category or a game module's id, both lowercase words with dashes.
    [GeneratedRegex(@"^[a-z0-9]+(-[a-z0-9]+)*(\.[a-z0-9]+(-[a-z0-9]+)*)+$")]
    private static partial Regex IdPattern();

    private const int MinTitleWords = 3;
    private const int MaxTitleWords = 5;
    private const int MaxDescriptionWords = 6;
    private const string PolicyRoot = @"SOFTWARE\Policies";
    private const string DriversCategory = "drivers";

    /// <summary>The ids of game session actions (session.&lt;game&gt;.&lt;action&gt;), which the session catalog makes, never this one.</summary>
    public const string SessionPrefix = TweakPrefixes.Session;

    /// <summary>
    /// A change only a game session makes, for the length of the game: as a tweak it would stay until the user undid it,
    /// and History's undo would fight the session's.
    /// </summary>
    internal static bool SessionOnly(Operation op) => op is ServiceStopOp or PnpDeviceOp or UpdatePauseOp;

    private static int Words(string text) => text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries).Length;

    /// <summary>Under SOFTWARE\Policies, in HKLM or HKCU, where Group Policy keeps its values.</summary>
    private static bool IsPolicy(string path) =>
        path.Equals(PolicyRoot, StringComparison.OrdinalIgnoreCase) || path.StartsWith(PolicyRoot + @"\", StringComparison.OrdinalIgnoreCase);

    /// <summary>Checks every rule a catalog entry must satisfy. Returns one message per problem.</summary>
    public IReadOnlyList<string> Validate()
    {
        var errors = new List<string>();
        foreach (var group in Tweaks.GroupBy(t => t.Id).Where(g => g.Count() > 1))
            errors.Add($"{group.Key}: duplicate id");

        foreach (var t in Tweaks)
        {
            void Error(string message) => errors.Add($"{t.Id}: {message}");

            if (!IdPattern().IsMatch(t.Id))
                Error("id must look like category.name-with-dashes");
            if (!t.Id.StartsWith(t.Category + ".", StringComparison.Ordinal))
                Error($"id must start with its category \"{t.Category}.\"");
            if (t.Id.StartsWith(AppPackages.Prefix, StringComparison.Ordinal))
                Error($"ids starting \"{AppPackages.Prefix}\" name installed app packages");
            if (t.Id.StartsWith(SessionPrefix, StringComparison.Ordinal) || t.Scope == TweakScope.Session)
                Error($"game session actions (\"{SessionPrefix}\" ids, session scope) live in the session catalog");
            if (t.Profiles.Length == 0 && t.Tier != Tier.Expert)
                Error("needs at least one profile");
            foreach (var p in t.Profiles.Where(p => !KnownProfiles.Contains(p)))
                Error($"unknown profile \"{p}\"");
            foreach (var c in t.AppliesWhen.Where(c => !Facts.IsKnownCondition(c)))
                Error($"unknown condition \"{c}\"");
            // Catalog tweaks only: each PC has other app packages.
            foreach (var d in t.DependsOn.Where(d => !_byId.ContainsKey(d)))
                Error($"depends on unknown tweak \"{d}\"");
            if (t.Sources.Length == 0)
                Error("needs sources");
            if (t.Evidence is Evidence.Harmful && t.Tier is Tier.Safe)
                Error("harmful tweaks can't be Safe tier");
            if (t.Vanguard == VanguardStatus.Risk && t.Tier != Tier.Expert)
                Error("Vanguard-risk tweaks must be Expert tier");
            // Safe tweaks apply without asking and Expert ones never join setup on their own.
            if (t.AskInSetup && t.Tier != Tier.Moderate)
                Error("only Moderate tweaks can askInSetup");
            if (t.AskInSetup != !string.IsNullOrWhiteSpace(t.Loses))
                Error("askInSetup and loses go together: say what applying it takes away");
            if (t.SuggestRemove && !t.AskInSetup)
                Error("only askInSetup tweaks can suggestRemove");
            if (string.IsNullOrWhiteSpace(t.EvidenceNote) || string.IsNullOrWhiteSpace(t.UndoNote))
                Error("evidenceNote and undoNote are required");
            // A row shows the title and description on one line each. An app row may be just the app's name.
            var appRow = t.Operations.Length > 0 && t.Operations.All(op => op is AppxRemoveOp);
            if (Words(t.Title) is var titleWords && (titleWords > MaxTitleWords || titleWords < (appRow ? 1 : MinTitleWords)))
                Error($"title must be {(appRow ? 1 : MinTitleWords)}-{MaxTitleWords} words");
            if (Words(t.Description) > MaxDescriptionWords)
                Error($"description must be at most {MaxDescriptionWords} words");
            if (t.Operations.Length == 0)
                Error("has no operations");
            // A policy locks the setting the matching preference only sets, so they're separate tweaks.
            var registryPaths = t.Operations.Select(op => op switch { RegistryOp r => r.Path, RegistryFlagsOp f => f.Path, _ => null }).OfType<string>();
            if (registryPaths.Select(IsPolicy).Distinct().Count() > 1)
                Error(@"registry operations must all be policies (SOFTWARE\Policies) or all preferences: split the tweak");
            if (t.Operations.OfType<DriverUpdateOp>().FirstOrDefault() is { } driverUpdate)
                ValidateDriverUpdate(t, driverUpdate, Error);

            foreach (var (op, index) in t.Operations.Select((op, i) => (op, i)))
            {
                if (Guardrails.Check(op) is { } reason)
                    Error($"operation {index}: {reason}");
                if (SessionOnly(op))
                    Error($"operation {index}: only game sessions make this change, and undo it when the game closes");
                if (op is RegistryOp r)
                    ValidateRegistry(r, index, Error);
                if (op is PowerSettingOp p && PowerSettings.SubgroupProblem(p.Subgroup, p.Setting) is { } subgroup)
                    Error($"operation {index}: {subgroup}");
                if (op is PowerSettingOp { Ac: null, Dc: null })
                    Error($"operation {index}: a power setting needs an AC or DC value, or both");
                if (op is IniOp ini && (ini.Section.Length == 0 || ini.Key.Length == 0 || ini.Key.Contains('=') || (ini.Key + ini.Value + ini.Section).Any(char.IsControl)))
                    Error($"operation {index}: ini section and key must be set, on one line, and the key can't contain \"=\"");
                var perUser = PerUser(op);
                if (perUser && t.Scope != TweakScope.User)
                    Error($"operation {index}: per-user changes need scope \"user\"");
                // Zeroframe's service makes machine changes and the user's own process per-user ones, so one tweak is one or the other.
                if (!perUser && t.Scope == TweakScope.User)
                    Error($"operation {index}: a user tweak makes only per-user changes: split the machine's into a tweak of its own");
                // New accounts copy the Default user's profile, so a change there is the machine's, made with admin.
                if (op is RegistryOp { Hive: RegHive.DefaultUser } or RegistryFlagsOp { Hive: RegHive.DefaultUser } && t.Scope != TweakScope.Machine)
                    Error($"operation {index}: Default user changes need scope \"machine\"");
            }
        }
        return errors;
    }

    /// <summary>
    /// The change writes the profile of the account the process runs as (its HKCU, its %LOCALAPPDATA%, its own display
    /// layout), so only a user tweak makes it; the service, new-user replay and an engine running as another account than
    /// the signed-in user's (<see cref="Engine.OtherAccount"/>) must know.
    /// </summary>
    public static bool PerUser(Operation op) =>
        op is RegistryOp { Hive: RegHive.HKCU } or RegistryFlagsOp { Hive: RegHive.HKCU } or PointerOp or DirectXGlobalSettingOp or IniOp
            or DisplayRefreshOp or OneDriveUninstallOp;

    /// <summary>
    /// A driver install is a tweak of its own in "drivers", and its list entry decides the rest: whether a tweak may install
    /// it at all, which only a fix of a published security flaw can, linked from the tweak's sources; the restart; and
    /// whether setup may make it by default, which only a driver that stays installed on undo can be.
    /// </summary>
    private static void ValidateDriverUpdate(Tweak t, DriverUpdateOp op, Action<string> error)
    {
        if (t.Operations.Length != 1)
            error("a driverUpdate tweak has no other operation");
        if (t.Category != DriversCategory || t.Scope != TweakScope.Machine)
            error($"driverUpdate tweaks need category \"{DriversCategory}\" and scope \"machine\"");
        // Guardrails reports a driver that isn't on the list.
        if (DriverUpdates.Find(op.Driver) is not { } driver)
            return;
        if (DriverUpdates.InstallProblem(driver) is { } problem)
            error(problem);
        // The UI and review show the bulletin with the tweak's other sources.
        else if (driver.Fixes is { } fix && !t.Sources.Any(s => s.Url.Equals(fix.Bulletin, StringComparison.Ordinal)))
            error($"driverUpdate of driver {driver.Id}: its sources must link {fix.Bulletin}, the bulletin of the flaw it fixes ({fix.Cve})");
        if (t.RequiresReboot != (driver.Restart == DriverRestart.Required))
            error($"requiresReboot must be {(driver.Restart == DriverRestart.Required ? "true" : "false")}: driver {driver.Id} restarts {(driver.Restart == DriverRestart.Required ? "always" : "only when Windows asks")}");
        if (driver.Undo == DriverUndo.RollBack && t.Tier == Tier.Safe)
            error("setup never installs an optional driver by default: a driver undo takes back can't be Safe tier");
    }

    private static void ValidateRegistry(RegistryOp r, int index, Action<string> error)
    {
        if (r.Path.Length == 0 || r.Path.StartsWith('\\') || r.Path.EndsWith('\\') || r.Path.Contains('/') || r.Path.Contains(@"\\"))
            error($"operation {index}: malformed registry path \"{r.Path}\"");
        if (r.Path.StartsWith("HKEY_", StringComparison.OrdinalIgnoreCase) || r.Path.StartsWith("HK", StringComparison.Ordinal) && r.Path.Contains(':'))
            error($"operation {index}: path must not include the hive");
        if (r.Delete && r.Value is not null)
            error($"operation {index}: delete must not have a value");
        if (!r.Delete && (r.Value is null || !new RegValue(r.Type, r.Value.Value).IsWellFormed()))
            error($"operation {index}: value doesn't match type {r.Type}");
    }
}
