namespace Zeroframe.Core.Platform;

/// <summary>A DriverVer directive's version and the section it is in.</summary>
public sealed record InfDriverVer(string Section, string? Version);

/// <summary>
/// What Zeroframe checks in a driver package's INF, read by Microsoft's general syntax rules for INF files: names are
/// case-insensitive, sections of one name merge, a semicolon starts a comment outside a "quoted string" or %strkey%
/// token, a backslash ending a line continues it, and commas separate values. Strings aren't substituted: the
/// directives and IDs read here are written out.
/// </summary>
public static class InfFile
{
    /// <summary>Every DriverVer directive's version (mm/dd/yyyy,w.x.y.z), wherever it is; null when one has none.</summary>
    public static IReadOnlyList<InfDriverVer> DriverVersions(string text) =>
        [.. Sections(text).SelectMany(section => section.Value
            .Select(Entry)
            .Where(e => e.Key?.Equals("DriverVer", StringComparison.OrdinalIgnoreCase) == true)
            .Select(e => new InfDriverVer(section.Key, e.Values.ElementAtOrDefault(1) is { Length: > 0 } version ? version : null)))];

    /// <summary>
    /// The hardware and compatible IDs the INF's Models sections list: those [Manufacturer] names, undecorated and with
    /// each TargetOSVersion it gives (Models.NTamd64.10.0). Windows picks one of the decorated sections for the OS; this
    /// takes them all.
    /// </summary>
    public static IReadOnlyList<string> DeviceIds(string text)
    {
        var sections = Sections(text);
        if (!sections.TryGetValue("Manufacturer", out var manufacturers))
            return [];
        var models = manufacturers
            .Select(Entry)
            .Where(e => e.Values.Count > 0 && e.Values[0].Length > 0)
            .SelectMany(e => e.Values.Skip(1).Where(v => v.Length > 0).Select(target => $"{e.Values[0]}.{target}").Prepend(e.Values[0]))
            .Distinct(StringComparer.OrdinalIgnoreCase);
        // device-description = install-section-name[, hw-id][, compatible-id...]
        return [.. models
            .SelectMany(name => sections.GetValueOrDefault(name) ?? [])
            .Select(Entry)
            .Where(e => e.Key is not null)
            .SelectMany(e => e.Values.Skip(1))
            .Where(id => id.Length > 0)
            .Distinct(StringComparer.OrdinalIgnoreCase)];
    }

    /// <summary>Each section's entries, comments taken out and continued lines joined, by name.</summary>
    internal static Dictionary<string, List<string>> Sections(string text)
    {
        var sections = new Dictionary<string, List<string>>(StringComparer.OrdinalIgnoreCase);
        List<string>? current = null;
        string? pending = null;
        foreach (var raw in text.ReplaceLineEndings("\n").Split('\n'))
        {
            var line = WithoutComment(raw).Trim();
            if (pending is not null)
            {
                line = pending + line;
                pending = null;
            }
            if (line.EndsWith('\\'))
            {
                pending = line[..^1];
                continue;
            }
            if (line.Length == 0)
                continue;
            if (line.StartsWith('[') && line.IndexOf(']') is var end and > 0)
            {
                var name = line[1..end].Trim().Trim('"');
                current = sections.TryGetValue(name, out var merged) ? merged : sections[name] = [];
                continue;
            }
            current?.Add(line);
        }
        if (pending is { Length: > 0 } && current is not null)
            current.Add(pending);
        return sections;
    }

    /// <summary>An entry's key, when it has one, and its comma-separated values, trimmed and unquoted.</summary>
    internal static (string? Key, IReadOnlyList<string> Values) Entry(string line)
    {
        var equals = Outside(line, '=');
        var key = equals < 0 ? null : Unquote(line[..equals].Trim());
        var values = equals < 0 ? line : line[(equals + 1)..];
        var fields = new List<string>();
        var start = 0;
        for (int comma; (comma = Outside(values, ',', start)) >= 0; start = comma + 1)
            fields.Add(Unquote(values[start..comma].Trim()));
        fields.Add(Unquote(values[start..].Trim()));
        return (key, fields);
    }

    private static string WithoutComment(string line)
    {
        var at = Outside(line, ';');
        return at < 0 ? line : line[..at];
    }

    /// <summary>The first <paramref name="c"/> at or after <paramref name="start"/> outside a "quoted string" and a %strkey% token; -1 when there is none.</summary>
    private static int Outside(string line, char c, int start = 0)
    {
        bool quoted = false, token = false;
        for (var i = 0; i < line.Length; i++)
        {
            var ch = line[i];
            if (ch == '"')
                quoted = !quoted;
            else if (ch == '%' && !quoted)
                token = !token;
            else if (ch == c && !quoted && !token && i >= start)
                return i;
        }
        return -1;
    }

    private static string Unquote(string value) =>
        value.Length >= 2 && value[0] == '"' && value[^1] == '"' ? value[1..^1].Replace("\"\"", "\"", StringComparison.Ordinal) : value;
}
