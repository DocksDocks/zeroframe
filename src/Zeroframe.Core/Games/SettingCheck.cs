namespace Zeroframe.Core.Games;

public enum CheckStatus { Good, Change, Info, Unknown }

/// <summary>A game setting read from its files, against the competitive value.</summary>
/// <param name="Where">The in-game menu that holds the setting.</param>
/// <param name="Tweak">The catalog tweak that sets it, when Zeroframe can.</param>
public sealed record SettingCheck(string Setting, CheckStatus Status, string Current, string Recommended, string Where, string? Tweak = null, string? Note = null)
{
    /// <summary>Evidence for the checklist: a supported value read from the file, not an inferred default.</summary>
    internal bool HasRecognizedValue { get; init; }

    /// <summary>The facts the setting needs, in a tweak's <c>appliesWhen</c> language; empty for every PC.</summary>
    public string[] AppliesWhen { get; init; } = [];
}

/// <summary>A key of a game's settings file added, changed or removed between two captures.</summary>
public sealed record IniChange(string File, string Entry, string? Before, string? After);
