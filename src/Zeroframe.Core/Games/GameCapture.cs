using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Games;

/// <summary>
/// Every key of every settings file of a game, saved by <c>zeroframe &lt;id&gt; capture</c> for <see cref="Diff"/>: file
/// (relative to the settings folder) → "[section] key" → value.
/// </summary>
public sealed record GameCapture(DateTimeOffset Taken, Dictionary<string, Dictionary<string, string>> Files)
{
    /// <summary>Every key of every .ini file under <paramref name="root"/>, but those in <paramref name="skippedFolders"/>.</summary>
    /// <param name="skippedFolders">Folders directly under <paramref name="root"/> whose files aren't settings.</param>
    public static GameCapture OfIniFiles(string root, params string[] skippedFolders)
    {
        var files = new Dictionary<string, Dictionary<string, string>>(StringComparer.OrdinalIgnoreCase);
        if (!Directory.Exists(root))
            return new(DateTimeOffset.Now, files);
        foreach (var file in Directory.EnumerateFiles(root, "*.ini", SearchOption.AllDirectories))
        {
            var relative = Path.GetRelativePath(root, file);
            if (skippedFolders.Any(folder => relative.StartsWith(folder + @"\", StringComparison.OrdinalIgnoreCase)))
                continue;
            var entries = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (var (section, key, value) in IniDocument.Load(file).Entries())
                entries[$"[{section}] {key}"] = value;
            files[relative] = entries;
        }
        return new(DateTimeOffset.Now, files);
    }

    /// <summary>Keys added, changed or removed between two captures, by file.</summary>
    public static IReadOnlyList<IniChange> Diff(GameCapture before, GameCapture after)
    {
        var changes = new List<IniChange>();
        foreach (var file in before.Files.Keys.Union(after.Files.Keys, StringComparer.OrdinalIgnoreCase).Order(StringComparer.OrdinalIgnoreCase))
        {
            var oldEntries = Entries(before, file);
            var newEntries = Entries(after, file);
            foreach (var entry in oldEntries.Keys.Union(newEntries.Keys, StringComparer.OrdinalIgnoreCase).Order(StringComparer.OrdinalIgnoreCase))
            {
                var oldValue = oldEntries.GetValueOrDefault(entry);
                var newValue = newEntries.GetValueOrDefault(entry);
                if (oldValue != newValue)
                    changes.Add(new(file, entry, oldValue, newValue));
            }
        }
        return changes;
    }

    // A capture read back from JSON has case-sensitive dictionaries.
    private static Dictionary<string, string> Entries(GameCapture capture, string file)
    {
        var entries = capture.Files.FirstOrDefault(f => f.Key.Equals(file, StringComparison.OrdinalIgnoreCase)).Value;
        return entries is null ? new(StringComparer.OrdinalIgnoreCase) : new(entries, StringComparer.OrdinalIgnoreCase);
    }
}
