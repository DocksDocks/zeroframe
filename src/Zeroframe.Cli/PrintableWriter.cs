using System.Buffers;
using System.Globalization;
using System.Text;
using Zeroframe.Core.Scan;

namespace Zeroframe.Cli;

/// <summary>
/// The output rule of the CLI: text from the PC that a command writes, such as a name in an error, cannot end a line, add
/// a line, send the terminal a command, or turn the text around. Each control character (including CR, LF and tab), format
/// character (including supplementary Cf runes), line or paragraph separator, and unpaired surrogate goes to
/// <paramref name="inner"/> as \uXXXX or \UXXXXXXXX (<see cref="NvidiaAudit.Escaped(Rune)"/>). Real line breaks are written
/// only through <see cref="WriteLine()"/> and its overloads.
/// </summary>
internal sealed class PrintableWriter(TextWriter inner) : TextWriter(inner.FormatProvider)
{
    private char? _pendingHighSurrogate;

    public override Encoding Encoding => inner.Encoding;

    public override void Write(char value)
    {
        Span<char> single = [value];
        Write(single);
    }

    public override void Write(string? value)
    {
        if (value is not null)
            Write(value.AsSpan());
    }

    public override void Write(char[] buffer, int index, int count) => Write(buffer.AsSpan(index, count));

    public override void Write(ReadOnlySpan<char> buffer)
    {
        if (buffer.IsEmpty)
            return;

        if (_pendingHighSurrogate is { } pending)
        {
            _pendingHighSurrogate = null;
            if (char.IsLowSurrogate(buffer[0]))
            {
                Span<char> pair = [pending, buffer[0]];
                WriteRune(new Rune(pending, buffer[0]), pair);
                buffer = buffer[1..];
                if (buffer.IsEmpty)
                    return;
            }
            else
            {
                WriteCodeUnit(pending);
            }
        }

        var remaining = buffer;
        var safeLength = 0;
        while (!remaining.IsEmpty)
        {
            var status = Rune.DecodeFromUtf16(remaining, out var rune, out var consumed);
            if (status == OperationStatus.Done && !Escaped(rune))
            {
                safeLength += consumed;
                remaining = remaining[consumed..];
                continue;
            }

            if (safeLength > 0)
            {
                inner.Write(buffer[..safeLength]);
                buffer = remaining;
                safeLength = 0;
            }

            if (status == OperationStatus.Done)
            {
                WriteEscapedRune(rune);
                remaining = remaining[consumed..];
                buffer = remaining;
            }
            else if (status == OperationStatus.NeedMoreData)
            {
                // Lone high surrogate at the end of this chunk: hold it in case the next Write provides its low surrogate.
                _pendingHighSurrogate = remaining[0];
                return;
            }
            else
            {
                // Unpaired surrogate.
                WriteCodeUnit(remaining[0]);
                remaining = remaining[1..];
                buffer = remaining;
            }
        }

        if (safeLength > 0)
            inner.Write(buffer[..safeLength]);
    }

    // A line goes on whole, as one line, and real line breaks bypass Write so CoreNewLine is never escaped.
    public override void WriteLine()
    {
        FlushPending();
        inner.WriteLine();
    }

    public override void WriteLine(string? value)
    {
        if (_pendingHighSurrogate is null)
        {
            inner.WriteLine(value is null ? null : NvidiaAudit.Printable(value));
            return;
        }
        Write(value);
        FlushPending();
        inner.WriteLine();
    }

    public override void WriteLine(char value)
    {
        Write(value);
        FlushPending();
        inner.WriteLine();
    }

    public override void WriteLine(char[] buffer, int index, int count)
    {
        Write(buffer, index, count);
        FlushPending();
        inner.WriteLine();
    }

    public override void WriteLine(ReadOnlySpan<char> buffer)
    {
        Write(buffer);
        FlushPending();
        inner.WriteLine();
    }

    public override void Flush()
    {
        FlushPending();
        inner.Flush();
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
            FlushPending();
        // Never dispose inner: it may be Console.Out, Console.Error, or a caller-owned writer.
        base.Dispose(disposing);
    }

    private void FlushPending()
    {
        if (_pendingHighSurrogate is { } pending)
        {
            _pendingHighSurrogate = null;
            WriteCodeUnit(pending);
        }
    }

    private void WriteRune(Rune rune, ReadOnlySpan<char> utf16)
    {
        if (Escaped(rune))
            WriteEscapedRune(rune);
        else
            inner.Write(utf16);
    }

    private void WriteEscapedRune(Rune rune)
    {
        if (rune.Value <= 0xFFFF)
            inner.Write(string.Create(CultureInfo.InvariantCulture, $"\\u{rune.Value:X4}"));
        else
            inner.Write(string.Create(CultureInfo.InvariantCulture, $"\\U{rune.Value:X8}"));
    }

    private void WriteCodeUnit(char codeUnit) =>
        inner.Write(string.Create(CultureInfo.InvariantCulture, $"\\u{(int)codeUnit:X4}"));

    private static bool Escaped(Rune rune) => rune.Value is '\r' or '\n' || NvidiaAudit.Escaped(rune);
}
