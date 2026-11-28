using System.Globalization;
using System.Text.Json;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

/// <summary>
/// Accounts created later. Windows copies the Default user's profile for each new account, so a user tweak's registry
/// changes made there too are in place at the account's first sign-in. Other existing accounts are never touched. As
/// Win11Debloat's Sysprep files do (Regfiles/Sysprep at d2cb97a), a value the copy can't carry is set again by a command
/// the Default user's RunOnce key runs once, in each new account, at its first sign-in.
/// </summary>
public static class NewUsers
{
    /// <summary>The Default user's RunOnce key, which each new account starts with and runs at its first sign-in.</summary>
    internal const string RunOnceKey = @"Software\Microsoft\Windows\CurrentVersion\RunOnce";

    /// <summary>
    /// The per-user classes. Windows keeps them in their own hive (UsrClass.dat), not in NTUSER.DAT, and the Default user's
    /// profile has none, so a copy there never reaches a new account: Win11Debloat's
    /// Disable_Show_More_Options_Context_Menu.reg sets the classic menu's key from RunOnce (L3-L4).
    /// </summary>
    private const string Classes = @"Software\Classes\";

    // Windows writes these at a new account's first sign-in over the Default user's copy, so Win11Debloat sets them again
    // from RunOnce: Show_Search_Icon.reg (L3-L4) and Disable_Animations.reg (L6-L7). Values that stick, such as
    // HideFileExt, get no command there.
    private static readonly (string Path, string Name)[] SetAtFirstSignIn =
    [
        (@"Software\Microsoft\Windows\CurrentVersion\Search", "SearchboxTaskbarMode"),
        (@"Control Panel\Desktop", "UserPreferencesMask"),
    ];

    /// <summary>
    /// The HKCU registry and flag changes of a user tweak for accounts created later; none for other tweaks. Each goes into
    /// the Default user's profile, except per-user classes, which instead get a RunOnce value whose command sets them in the
    /// new account; values Windows sets at the first sign-in get both, after the tweak's copies. Only registry values are
    /// copied: pointer, display and .ini changes go through Windows calls or files, and the DirectX settings string isn't
    /// copied yet. A change no command line can hold, such as a deletion under the classes, isn't made for new accounts.
    /// </summary>
    /// <param name="registry">Where the Default user's values are read: a flag change's command carries the whole value, as
    /// the Default user's profile has it with only the change's bits set or cleared.</param>
    public static IReadOnlyList<Operation> Replay(Tweak tweak, IRegistry registry) =>
        Replay(tweak, f => registry.Get(RegHive.DefaultUser, f.Path, f.Name));

    /// <param name="defaultValue">The Default user's value a flag change starts from.</param>
    internal static IReadOnlyList<Operation> Replay(Tweak tweak, Func<RegistryFlagsOp, RegValue?> defaultValue)
    {
        if (tweak.Scope != TweakScope.User)
            return [];
        var copies = new List<Operation>();
        var commands = new List<string>();
        foreach (var op in tweak.Operations)
        {
            switch (op)
            {
                case RegistryOp { Hive: RegHive.HKCU } r when InClasses(r.Path):
                    if (!r.Delete && RegAdd(r.Path, r.Name, RegistryHandler.Target(r)) is { } classes)
                        commands.Add(classes);
                    break;
                case RegistryOp { Hive: RegHive.HKCU } r:
                    copies.Add(r with { Hive = RegHive.DefaultUser });
                    if (!r.Delete && IsSetAtFirstSignIn(r.Path, r.Name) && RegAdd(r.Path, r.Name, RegistryHandler.Target(r)) is { } value)
                        commands.Add(value);
                    break;
                case RegistryFlagsOp { Hive: RegHive.HKCU } f when !InClasses(f.Path):
                    var copy = f with { Hive = RegHive.DefaultUser };
                    copies.Add(copy);
                    if (IsSetAtFirstSignIn(f.Path, f.Name) && RegistryFlagsHandler.Result(copy, defaultValue(copy)) is { } whole
                        && RegAdd(f.Path, f.Name, whole) is { } flags)
                        commands.Add(flags);
                    break;
            }
        }
        return [.. copies, .. commands.Select((command, i) => (Operation)new RegistryOp
        {
            Hive = RegHive.DefaultUser,
            Path = RunOnceKey,
            Name = $"Zeroframe.{tweak.Id}" + (commands.Count > 1 ? $".{i + 1}" : ""),
            Type = RegKind.String,
            Value = JsonSerializer.SerializeToElement(command),
        })];
    }

    private static bool InClasses(string path) =>
        path.StartsWith(Classes, StringComparison.OrdinalIgnoreCase) || path.Equals(Classes.TrimEnd('\\'), StringComparison.OrdinalIgnoreCase);

    private static bool IsSetAtFirstSignIn(string path, string name) =>
        SetAtFirstSignIn.Any(v => v.Path.Equals(path, StringComparison.OrdinalIgnoreCase) && v.Name.Equals(name, StringComparison.OrdinalIgnoreCase));

    /// <summary>
    /// The reg add command that sets the value in the account that runs it (Microsoft's reg add reference; REG_SZ is its
    /// default type). An empty string has no /d: /ve alone writes the empty default value, as Win11Debloat's command for the
    /// classic menu does. Null for a value one command line can't hold: a RunOnce value is at most 260 characters
    /// (Microsoft's Run and RunOnce page), and Zeroframe writes only DWORDs, plain strings and binary data, never a quote or
    /// a % that the line could read differently.
    /// </summary>
    internal static string? RegAdd(string path, string name, RegValue value)
    {
        var (type, data) = value.ToNative() switch
        {
            uint dword => ("REG_DWORD", dword.ToString(CultureInfo.InvariantCulture)),
            byte[] bytes => ("REG_BINARY", Convert.ToHexString(bytes)),
            string text when value.Kind == RegKind.String => ("REG_SZ", text),
            _ => (null, ""),
        };
        if (type is null || Argument(@"HKCU\" + path) is not { } key || Argument(name) is not { } valueName || Argument(data) is not { } argument)
            return null;
        var command = $"reg add {key} {(name.Length == 0 ? "/ve" : "/v " + valueName)} /t {type}{(data.Length == 0 ? "" : " /d " + argument)} /f";
        return command.Length <= 260 ? command : null;
    }

    /// <summary>One command-line argument, quoted when it has a space, as Win11Debloat writes them; null when it can't be one.</summary>
    private static string? Argument(string text) =>
        text.Any(c => c is '"' or '%' || char.IsControl(c)) ? null
        : !text.Contains(' ') ? text
        : text.EndsWith('\\') ? null
        : $"\"{text}\"";
}
