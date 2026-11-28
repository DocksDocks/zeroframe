using System.Collections.Concurrent;
using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Checklist;

/// <summary>A release that fixed a published security flaw: every older release of its line still has it.</summary>
/// <param name="Flaw">Short, without its CVE, e.g. "the TPM 2.0 out-of-bounds read".</param>
/// <param name="Cve">The flaw's CVE id, e.g. "CVE-2025-2884".</param>
/// <param name="Source">The vendor's security bulletin for the CVE.</param>
public sealed record FirmwareFix(string Version, string Flaw, string Cve, Source Source);

/// <summary>One revision line of a board: its own BIOS files and version scheme, which its other lines don't share.</summary>
/// <param name="Revisions">The board revisions the line serves, e.g. "1.0/1.1/1.2".</param>
/// <param name="Versions">
/// A regular expression for the line's version strings, with the groups "major" (a number or one capital letter) and
/// "minor" (one lowercase letter or nothing).
/// </param>
/// <param name="SupportPage">The maker's page with the line's BIOS files and release notes.</param>
/// <param name="Fixes">Oldest first.</param>
public sealed record FirmwareLine(string Revisions, string Versions, string SupportPage, IReadOnlyList<FirmwareFix> Fixes);

/// <param name="Makers">Win32_BaseBoard.Manufacturer as boards of this product report it.</param>
/// <param name="Product">Win32_BaseBoard.Product.</param>
public sealed record FirmwareBoard(IReadOnlyList<string> Makers, string Product, IReadOnlyList<FirmwareLine> Lines);

/// <summary>
/// BIOS releases that fixed published security flaws, per board and revision line, from Checklist/Firmware/firmware-fixes.json.
/// The board, its line and the fixes its BIOS lacks come from comparing the PC's SMBIOS strings with this data: no code
/// names a board.
/// </summary>
public sealed partial class FirmwareFixes(IReadOnlyList<FirmwareBoard> boards)
{
    public const string Resource = "Zeroframe.Firmware.firmware-fixes.json";

    // The patterns are data: a slow one must not stall a checklist build.
    private static readonly TimeSpan MatchTimeout = TimeSpan.FromMilliseconds(200);

    private static readonly ConcurrentDictionary<string, Regex?> Patterns = new(StringComparer.Ordinal);

    public IReadOnlyList<FirmwareBoard> Boards { get; } = boards;

    /// <summary>Loads the data embedded in this assembly. Throws when it fails validation.</summary>
    public static FirmwareFixes LoadEmbedded()
    {
        using var stream = typeof(FirmwareFixes).Assembly.GetManifestResourceStream(Resource)
            ?? throw new InvalidDataException($"Missing resource {Resource}");
        FirmwareBoard[] boards;
        try
        {
            boards = JsonSerializer.Deserialize<FirmwareBoard[]>(stream, ZeroframeJson.Options)
                ?? throw new InvalidDataException($"{Resource} is empty");
        }
        catch (JsonException e)
        {
            throw new InvalidDataException($"{Resource}: {e.Message}", e);
        }
        var data = new FirmwareFixes(boards);
        var errors = data.Validate();
        return errors.Count == 0
            ? data
            : throw new InvalidDataException("Firmware fixes are invalid:\n" + string.Join("\n", errors));
    }

    /// <summary>
    /// The listed board the PC's SMBIOS strings name, and the line its BIOS version belongs to; null for any other board,
    /// or a version of no listed line.
    /// </summary>
    public (FirmwareBoard Board, FirmwareLine Line)? Find(FirmwareInfo firmware)
    {
        if (firmware.BiosVersion?.Trim() is not { Length: > 0 } version)
            return null;
        var maker = firmware.BoardMaker?.Trim();
        var product = firmware.BoardProduct?.Trim();
        foreach (var board in Boards.Where(b => string.Equals(b.Product, product, StringComparison.OrdinalIgnoreCase)
                     && b.Makers.Any(m => string.Equals(m, maker, StringComparison.OrdinalIgnoreCase))))
        {
            if (board.Lines.FirstOrDefault(l => Parse(l, version) is not null) is { } line)
                return (board, line);
        }
        return null;
    }

    /// <summary>The line's fixes released after <paramref name="version"/>, oldest first; empty for a version of another line.</summary>
    public static IReadOnlyList<FirmwareFix> Missing(FirmwareLine line, string version) =>
        Parse(line, version) is { } current
            ? [.. line.Fixes.Where(f => Parse(line, f.Version) is { } fixedIn && current.CompareTo(fixedIn) < 0)]
            : [];

    /// <summary>Orders two versions of one line: the major part (number or letter), then the letter after it. Null when either isn't of the line.</summary>
    public static int? Compare(FirmwareLine line, string a, string b) =>
        Parse(line, a) is { } x && Parse(line, b) is { } y ? x.CompareTo(y) : null;

    /// <summary>Checks every rule the data must satisfy. Returns one message per problem.</summary>
    public IReadOnlyList<string> Validate()
    {
        var errors = new List<string>();
        foreach (var board in Boards)
        {
            void BoardError(string message) => errors.Add($"{board.Product}: {message}");

            if (board.Makers.Count == 0 || board.Makers.Any(string.IsNullOrWhiteSpace) || string.IsNullOrWhiteSpace(board.Product))
                BoardError("a board needs its makers and product as SMBIOS reports them");
            if (board.Lines.Count == 0)
                BoardError("a board needs at least one revision line");
            foreach (var line in board.Lines)
            {
                void LineError(string message) => BoardError($"rev {line.Revisions}: {message}");

                if (string.IsNullOrWhiteSpace(line.Revisions))
                    LineError("a line needs its revisions");
                if (!IsHttps(line.SupportPage))
                    LineError("the support page needs an https address");
                if (Pattern(line.Versions) is not { } pattern)
                {
                    LineError($"the version pattern \"{line.Versions}\" isn't a regular expression");
                    continue;
                }
                if (!pattern.GetGroupNames().Contains("major") || !pattern.GetGroupNames().Contains("minor"))
                    LineError("the version pattern needs the groups major and minor");
                if (line.Fixes.Count == 0)
                    LineError("a line needs at least one fix");

                (int, int)? previous = null;
                foreach (var fix in line.Fixes)
                {
                    void FixError(string message) => LineError($"{fix.Version}: {message}");

                    if (Parse(line, fix.Version) is not { } version)
                    {
                        FixError("isn't a version of its line");
                        continue;
                    }
                    if (previous is { } before && version.CompareTo(before) <= 0)
                        FixError("the fixes must ascend, oldest first");
                    previous = version;
                    if (board.Lines.Count(l => Parse(l, fix.Version) is not null) > 1)
                        FixError("matches more than one line of the board");
                    if (string.IsNullOrWhiteSpace(fix.Flaw))
                        FixError("needs the flaw it fixes");
                    if (!CveId().IsMatch(fix.Cve))
                        FixError($"\"{fix.Cve}\" isn't a CVE id such as CVE-2025-2884");
                    if (string.IsNullOrWhiteSpace(fix.Source.Label) || !IsHttps(fix.Source.Url))
                        FixError("needs a source with a label and an https address");
                }
            }
        }
        return errors;
    }

    private static bool IsHttps(string url) => Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps;

    private static Regex? Pattern(string versions) => Patterns.GetOrAdd(versions, static text =>
    {
        try
        {
            return new Regex(text, RegexOptions.CultureInvariant, MatchTimeout);
        }
        catch (ArgumentException)
        {
            return null;
        }
    });

    private static (int Major, int Minor)? Parse(FirmwareLine line, string version)
    {
        if (Pattern(line.Versions) is not { } pattern)
            return null;
        Match match;
        try
        {
            match = pattern.Match(version.Trim());
        }
        catch (RegexMatchTimeoutException)
        {
            return null;
        }
        if (!match.Success)
            return null;
        var major = match.Groups["major"].Value;
        var minor = match.Groups["minor"].Value;
        if (!int.TryParse(major, NumberStyles.None, CultureInfo.InvariantCulture, out var number))
        {
            if (major.Length != 1 || !char.IsAsciiLetterUpper(major[0]))
                return null;
            number = major[0];
        }
        if (minor.Length > 1 || minor.Length == 1 && !char.IsAsciiLetterLower(minor[0]))
            return null;
        return (number, minor.Length == 0 ? 0 : minor[0] - 'a' + 1);
    }

    [GeneratedRegex(@"^CVE-\d{4}-\d{4,}\z")]
    private static partial Regex CveId();
}
