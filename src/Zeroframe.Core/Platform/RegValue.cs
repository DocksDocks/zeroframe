using System.Globalization;
using System.Text.Json;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform;

/// <summary>
/// A registry value in its catalog form: DWORD/QWORD are JSON numbers, strings are JSON strings,
/// multi-strings are JSON string arrays and binary data is a hex string ("90120780").
/// </summary>
public sealed record RegValue(RegKind Kind, JsonElement Data)
{
    public static RegValue Dword(uint value) => new(RegKind.Dword, JsonSerializer.SerializeToElement(value));
    public static RegValue Qword(ulong value) => new(RegKind.Qword, JsonSerializer.SerializeToElement(value));
    public static RegValue String(string value) => new(RegKind.String, JsonSerializer.SerializeToElement(value));
    public static RegValue ExpandString(string value) => new(RegKind.ExpandString, JsonSerializer.SerializeToElement(value));
    public static RegValue MultiString(string[] value) => new(RegKind.MultiString, JsonSerializer.SerializeToElement(value));
    public static RegValue Binary(byte[] value) => new(RegKind.Binary, JsonSerializer.SerializeToElement(Convert.ToHexString(value)));

    /// <summary>Validates that <see cref="Data"/> has the JSON shape <see cref="Kind"/> requires.</summary>
    public bool IsWellFormed()
    {
        try
        {
            _ = ToNative();
            return true;
        }
        catch (Exception e) when (e is InvalidOperationException or FormatException or OverflowException)
        {
            return false;
        }
    }

    /// <summary>Returns the value as uint, ulong, string, string[] or byte[].</summary>
    public object ToNative() => Kind switch
    {
        RegKind.Dword => Data.GetUInt32(),
        RegKind.Qword => Data.GetUInt64(),
        RegKind.String or RegKind.ExpandString => Data.GetString() ?? throw new InvalidOperationException("null string"),
        RegKind.MultiString => Data.EnumerateArray().Select(e => e.GetString() ?? throw new InvalidOperationException("null string")).ToArray(),
        RegKind.Binary => Convert.FromHexString(Data.GetString() ?? throw new InvalidOperationException("null hex")),
        _ => throw new InvalidOperationException($"Unknown registry kind {Kind}"),
    };

    public bool SameAs(RegValue other)
    {
        if (Kind != other.Kind)
            return false;
        return (ToNative(), other.ToNative()) switch
        {
            (uint a, uint b) => a == b,
            (ulong a, ulong b) => a == b,
            (string a, string b) => string.Equals(a, b, StringComparison.Ordinal),
            (string[] a, string[] b) => a.SequenceEqual(b, StringComparer.Ordinal),
            (byte[] a, byte[] b) => a.AsSpan().SequenceEqual(b),
            _ => false,
        };
    }

    public string Display() => ToNative() switch
    {
        uint v => $"{v} (0x{v:X})",
        ulong v => v.ToString(CultureInfo.InvariantCulture),
        string s => $"\"{s}\"",
        string[] m => "[" + string.Join(", ", m.Select(s => $"\"{s}\"")) + "]",
        byte[] b => "hex:" + Convert.ToHexString(b),
        var o => o.ToString() ?? "",
    };
}
