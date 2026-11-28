using System.Text;

namespace Zeroframe.Core.Platform;

/// <summary>
/// Line-level .ini editing that leaves every line it doesn't change as it was: comments, order, blank
/// lines, line endings and encoding (UTF-8 with or without BOM, or UTF-16). Section and key names
/// compare case-insensitively, like Unreal's config reader.
/// </summary>
public sealed class IniDocument
{
    private readonly List<string> _lines;
    private readonly string _newline;
    private readonly bool _endsWithNewline;
    private readonly Encoding _encoding;

    private IniDocument(List<string> lines, string newline, bool endsWithNewline, Encoding encoding)
    {
        _lines = lines;
        _newline = newline;
        _endsWithNewline = endsWithNewline;
        _encoding = encoding;
    }

    public static IniDocument Load(string path)
    {
        var bytes = File.ReadAllBytes(path);
        // Strict decoders: a file in another code page would come back with replacement characters.
        Encoding encoding = bytes switch
        {
            [0xEF, 0xBB, 0xBF, ..] => new UTF8Encoding(encoderShouldEmitUTF8Identifier: true, throwOnInvalidBytes: true),
            [0xFF, 0xFE, ..] => new UnicodeEncoding(bigEndian: false, byteOrderMark: true, throwOnInvalidBytes: true),
            [0xFE, 0xFF, ..] => new UnicodeEncoding(bigEndian: true, byteOrderMark: true, throwOnInvalidBytes: true),
            _ => new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true),
        };
        var preamble = encoding.GetPreamble().Length;
        string text;
        try
        {
            text = encoding.GetString(bytes, preamble, bytes.Length - preamble);
        }
        catch (DecoderFallbackException e)
        {
            throw new InvalidDataException($"{path} isn't UTF-8 or UTF-16 text, so Zeroframe won't edit it.", e);
        }

        if (text.Length == 0)
            return new IniDocument([], "\r\n", endsWithNewline: true, encoding);
        var lines = text.Split('\n').Select(l => l.TrimEnd('\r')).ToList();
        var endsWithNewline = text.EndsWith('\n');
        if (endsWithNewline)
            lines.RemoveAt(lines.Count - 1);
        return new IniDocument(lines, text.Contains("\r\n", StringComparison.Ordinal) ? "\r\n" : "\n", endsWithNewline, encoding);
    }

    public string? Get(string section, string key) =>
        Find(section, key) is { } index ? Value(_lines[index]) : null;

    /// <summary>Every key of every section, in file order (later duplicates win in lookups).</summary>
    public IEnumerable<(string Section, string Key, string Value)> Entries()
    {
        string? section = null;
        foreach (var line in _lines)
        {
            if (SectionName(line) is { } name)
                section = name;
            else if (section is not null && KeyName(line) is { } key)
                yield return (section, key, Value(line));
        }
    }

    /// <summary>Sets the key, or removes it when <paramref name="value"/> is null.</summary>
    public void Set(string section, string key, string? value)
    {
        if (Find(section, key) is { } index)
        {
            if (value is null)
                _lines.RemoveAt(index);
            else
                _lines[index] = $"{KeyName(_lines[index])}={value}";
            return;
        }
        if (value is null)
            return;

        if (SectionRange(section) is (var start, var end))
        {
            // After the section's last non-blank line, so the blank line before the next section stays.
            var at = end;
            while (at > start + 1 && string.IsNullOrWhiteSpace(_lines[at - 1]))
                at--;
            _lines.Insert(at, $"{key}={value}");
            return;
        }
        if (_lines.Count > 0 && !string.IsNullOrWhiteSpace(_lines[^1]))
            _lines.Add("");
        _lines.Add($"[{section}]");
        _lines.Add($"{key}={value}");
    }

    /// <summary>Writes to a temporary file first and swaps it in, so a crash can't leave half a file.</summary>
    public void Save(string path)
    {
        var text = string.Join(_newline, _lines) + (_endsWithNewline ? _newline : "");
        var temp = path + ".zeroframe-tmp";
        File.WriteAllText(temp, text, _encoding);
        try
        {
            File.Move(temp, path, overwrite: true);
        }
        catch
        {
            File.Delete(temp);
            throw;
        }
    }

    private int? Find(string section, string key)
    {
        if (SectionRange(section) is not (var start, var end))
            return null;
        for (var i = start + 1; i < end; i++)
        {
            if (string.Equals(KeyName(_lines[i]), key, StringComparison.OrdinalIgnoreCase))
                return i;
        }
        return null;
    }

    /// <summary>The header's index and the index where the section ends (the next header or the end).</summary>
    private (int Start, int End)? SectionRange(string section)
    {
        var start = _lines.FindIndex(l => string.Equals(SectionName(l), section, StringComparison.OrdinalIgnoreCase));
        if (start < 0)
            return null;
        var end = _lines.FindIndex(start + 1, l => SectionName(l) is not null);
        return (start, end < 0 ? _lines.Count : end);
    }

    private static string? SectionName(string line)
    {
        var trimmed = line.Trim();
        return trimmed.Length >= 2 && trimmed[0] == '[' && trimmed[^1] == ']' ? trimmed[1..^1] : null;
    }

    private static string? KeyName(string line)
    {
        var trimmed = line.TrimStart();
        if (trimmed.Length == 0 || trimmed[0] is ';' or '#')
            return null;
        var equals = trimmed.IndexOf('=');
        return equals > 0 ? trimmed[..equals].TrimEnd() : null;
    }

    private static string Value(string line) => line[(line.IndexOf('=') + 1)..].Trim();
}

/// <summary>.ini files on disk. Patterns expand environment variables; "*" stands for one folder level.</summary>
public sealed class FileIniFiles : IIniFiles
{
    public IReadOnlyList<string> Find(string pattern)
    {
        var parts = Environment.ExpandEnvironmentVariables(pattern).Split('\\');
        if (parts.Length < 2 || parts.Any(p => p.Contains('%')))
            return [];
        IEnumerable<string> folders = [parts[0] + @"\"];
        foreach (var part in parts[1..^1])
        {
            folders = part == "*"
                ? folders.Where(Directory.Exists).SelectMany(Directory.EnumerateDirectories)
                : folders.Select(f => Path.Combine(f, part)).Where(Directory.Exists);
        }
        return folders.Select(f => Path.Combine(f, parts[^1])).Where(File.Exists).Order(StringComparer.OrdinalIgnoreCase).ToList();
    }

    public string? Get(string path, string section, string key) => IniDocument.Load(path).Get(section, key);

    public void Set(string path, string section, string key, string? value)
    {
        var document = IniDocument.Load(path);
        document.Set(section, key, value);
        document.Save(path);
    }
}
