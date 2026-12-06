using System.Globalization;
using System.Text;
using Zeroframe.Core.Scan;

namespace Zeroframe.Cli;

/// <summary>
/// The output rule of the CLI: text from the PC that a command writes, such as a name in an error, cannot send the terminal
/// a command or turn the text around. Each control character other than line feed, carriage return and tab, and each format,
/// line separator and paragraph separator character, goes to <paramref name="inner"/> as \u and its four hexadecimal digits
/// (<see cref="NvidiaAudit.Escaped"/>). The line breaks stay as the command writes them, so a command still prints text from
/// the PC that must stay on its line through <see cref="NvidiaAudit.Printable"/>.
/// </summary>
internal sealed class PrintableWriter(TextWriter inner) : TextWriter(inner.FormatProvider)
{
    public override Encoding Encoding => inner.Encoding;

    public override void Write(char value)
    {
        if (Escaped(value))
            inner.Write(Code(value));
        else
            inner.Write(value);
    }

    public override void Write(string? value) => inner.Write(Printable(value));

    public override void Write(char[] buffer, int index, int count) => Write(buffer.AsSpan(index, count));

    public override void Write(ReadOnlySpan<char> buffer)
    {
        if (IndexOfEscaped(buffer) < 0)
            inner.Write(buffer);
        else
            inner.Write(Printable(buffer.ToString()));
    }

    // A line goes on whole, as one line.
    public override void WriteLine(string? value) => inner.WriteLine(Printable(value));

    public override void WriteLine() => inner.WriteLine();

    public override void Flush() => inner.Flush();

    private static bool Escaped(char c) => c is not ('\n' or '\r' or '\t') && NvidiaAudit.Escaped(c);

    private static string Code(char c) => string.Create(CultureInfo.InvariantCulture, $"\\u{(int)c:X4}");

    private static int IndexOfEscaped(ReadOnlySpan<char> text)
    {
        for (var i = 0; i < text.Length; i++)
        {
            if (Escaped(text[i]))
                return i;
        }
        return -1;
    }

    /// <summary>The text with each escaped character as its code: the same string when it has none.</summary>
    private static string? Printable(string? text)
    {
        var first = IndexOfEscaped(text);
        if (first < 0)
            return text;
        var printable = new StringBuilder(text!.Length + 16).Append(text, 0, first);
        foreach (var c in text.AsSpan(first))
        {
            if (Escaped(c))
                printable.Append(Code(c));
            else
                printable.Append(c);
        }
        return printable.ToString();
    }
}
