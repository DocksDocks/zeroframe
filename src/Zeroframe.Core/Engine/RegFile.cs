using System.Buffers.Binary;
using System.Globalization;
using System.Text;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

/// <summary>
/// Registry Editor's import format, as Microsoft's article on .reg files (KB 310516, "How to add, modify, or delete registry
/// subkeys and values by using a .reg file") gives it: the version line, a blank line, then each key in brackets with its
/// values below it, a blank line between keys and one at the bottom; a hyphen after a value's equals sign deletes the value
/// (the article's hyphen before a key's path, which deletes the key with all it holds, is never written: see
/// <see cref="RegistryBackup"/>). Data takes the forms Registry Editor's own export writes: <c>dword:</c> and eight hex
/// digits, <c>hex(b):</c> for a QWORD, <c>hex(2):</c> for an expandable string, <c>hex(7):</c> for a multi-string and
/// <c>hex:</c> for binary data, as their bytes in lower-case hex (little-endian; strings UTF-16 with their terminating nulls),
/// and a string in quotes, with <c>\\</c> and <c>\"</c> escaped. The file is UTF-16 little-endian with a byte order mark, with
/// CRLF line ends, as Registry Editor writes it.
/// </summary>
public static class RegFile
{
    public const string Version = "Windows Registry Editor Version 5.00";

    public const string NewLine = "\r\n";

    /// <summary>
    /// The key's full path, as Registry Editor names it. The Default user's hive is under HKEY_USERS where the file says to
    /// load it (<see cref="RegistryBackup.DefaultUserMount"/>), not where Zeroframe loads it, which is a new name each run.
    /// </summary>
    public static string KeyPath(RegHive hive, string path)
    {
        var root = hive switch
        {
            RegHive.HKLM => "HKEY_LOCAL_MACHINE",
            RegHive.HKCU => "HKEY_CURRENT_USER",
            RegHive.HKU => "HKEY_USERS",
            RegHive.DefaultUser => $@"HKEY_USERS\{RegistryBackup.DefaultUserMount}",
            _ => throw new ArgumentOutOfRangeException(nameof(hive)),
        };
        return path.Length == 0 ? root : $@"{root}\{path}";
    }

    /// <summary>The line a key's values follow; an import creates the key when it is missing.</summary>
    public static string Key(string keyPath) => $"[{keyPath}]";

    /// <summary>The value's line; <paramref name="value"/> null deletes it. An empty name is the key's default value, <c>@</c>.</summary>
    public static string Value(string name, RegValue? value) =>
        $"{(name.Length == 0 ? "@" : Quoted(name))}={(value is null ? "-" : Data(value))}";

    /// <summary>The text as the file's bytes: UTF-16 little-endian after its byte order mark.</summary>
    public static byte[] Encode(string text) => [.. Encoding.Unicode.Preamble, .. Encoding.Unicode.GetBytes(text)];

    private static string Data(RegValue value) => value.ToNative() switch
    {
        uint dword => $"dword:{dword:x8}",
        ulong qword => Qword(qword),
        string text when value.Kind == RegKind.ExpandString => "hex(2):" + Hex(Terminated(text)),
        // Quotes hold no line break or other control character: those strings go as their bytes, REG_SZ being type 1.
        string text => text.Any(char.IsControl) ? "hex(1):" + Hex(Terminated(text)) : Quoted(text),
        string[] lines => "hex(7):" + Hex([.. lines.SelectMany(Terminated), 0, 0]),
        byte[] bytes => "hex:" + Hex(bytes),
        var other => throw new InvalidOperationException($"Unsupported registry data {other.GetType().Name}"),
    };

    private static string Quoted(string text) =>
        $"\"{text.Replace(@"\", @"\\", StringComparison.Ordinal).Replace("\"", "\\\"", StringComparison.Ordinal)}\"";

    private static string Qword(ulong value)
    {
        Span<byte> bytes = stackalloc byte[sizeof(ulong)];
        BinaryPrimitives.WriteUInt64LittleEndian(bytes, value);
        return "hex(b):" + Hex(bytes);
    }

    /// <summary>The string in UTF-16 little-endian with its terminating null, as the registry stores it.</summary>
    private static byte[] Terminated(string text) => [.. Encoding.Unicode.GetBytes(text), 0, 0];

    /// <summary>Two lower-case hex digits per byte, separated by commas, as Registry Editor's export lists them.</summary>
    private static string Hex(ReadOnlySpan<byte> bytes)
    {
        if (bytes.IsEmpty)
            return "";
        var length = bytes.Length * 3 - 1;
        Span<char> chars = length <= 1024 ? stackalloc char[length] : new char[length];
        for (var i = 0; i < bytes.Length; i++)
        {
            if (i > 0)
                chars[i * 3 - 1] = ',';
            bytes[i].TryFormat(chars[(i * 3)..], out _, "x2", CultureInfo.InvariantCulture);
        }
        return new string(chars);
    }
}
