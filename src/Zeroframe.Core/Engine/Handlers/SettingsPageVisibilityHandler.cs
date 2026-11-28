using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

public sealed record SettingsPageVisibilitySnapshot(bool HadToken, bool ValueExisted);

/// <summary>
/// Adds a page to the Settings app's "hide:" list. The value is one string shared by every
/// tweak that hides a page, so tokens are merged in and undo removes only its own token.
/// </summary>
public sealed class SettingsPageVisibilityHandler(PlatformContext platform) : OperationHandler<SettingsPageVisibilityOp, SettingsPageVisibilitySnapshot>(platform)
{
    internal const string KeyPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    internal const string ValueName = "SettingsPageVisibility";
    private const string HidePrefix = "hide:";

    public override string Describe(SettingsPageVisibilityOp op) => $"Hide Settings page \"{op.Token}\"";

    public override OpEvaluation Evaluate(SettingsPageVisibilityOp op)
    {
        var raw = Read();
        if (raw is not null && !IsHideList(raw))
            return OpEvaluation.NotApplicable("A \"showonly:\" policy is set; left alone");
        var tokens = Parse(raw);
        return OpEvaluation.Of(tokens.Contains(op.Token, StringComparer.OrdinalIgnoreCase), raw ?? "(absent)", $"hide includes {op.Token}");
    }

    public override SettingsPageVisibilitySnapshot Capture(SettingsPageVisibilityOp op)
    {
        var raw = Read();
        return new(Parse(raw).Contains(op.Token, StringComparer.OrdinalIgnoreCase), raw is not null);
    }

    public override void Apply(SettingsPageVisibilityOp op)
    {
        var tokens = Parse(Read());
        if (!tokens.Contains(op.Token, StringComparer.OrdinalIgnoreCase))
            tokens.Add(op.Token);
        Write(tokens);
    }

    public override void Restore(SettingsPageVisibilityOp op, SettingsPageVisibilitySnapshot snapshot)
    {
        if (snapshot.HadToken)
            return;
        var tokens = Parse(Read());
        tokens.RemoveAll(t => string.Equals(t, op.Token, StringComparison.OrdinalIgnoreCase));
        if (tokens.Count == 0 && !snapshot.ValueExisted)
            Platform.Registry.Delete(RegHive.HKLM, KeyPath, ValueName);
        else
            Write(tokens);
    }

    private string? Read() =>
        Platform.Registry.Get(RegHive.HKLM, KeyPath, ValueName) is { Kind: RegKind.String } value
            ? (string)value.ToNative()
            : null;

    private void Write(List<string> tokens) =>
        Platform.Registry.Set(RegHive.HKLM, KeyPath, ValueName, RegValue.String(HidePrefix + string.Join(';', tokens)));

    private static bool IsHideList(string raw) => raw.StartsWith(HidePrefix, StringComparison.OrdinalIgnoreCase);

    private static List<string> Parse(string? raw) =>
        raw is null || !IsHideList(raw)
            ? []
            : raw[HidePrefix.Length..].Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).ToList();
}
