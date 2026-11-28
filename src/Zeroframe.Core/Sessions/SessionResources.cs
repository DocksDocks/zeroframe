using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Sessions;

/// <summary>
/// What an operation changes, as keys a game session claims while its actions are on: the app's and the CLI's changes to a
/// claimed key wait until the game closes, so a session's undo and the user's change never fight over one value.
/// </summary>
public static class SessionResources
{
    /// <summary>
    /// The keys <paramref name="op"/> changes. Two operations that change one thing share a key, whatever value they set: a
    /// bit edit of a registry value claims the whole value, and a power setting claims each side it sets, AC and DC.
    /// </summary>
    public static IReadOnlySet<string> Keys(Operation op) => Of(op).ToHashSet(StringComparer.Ordinal);

    /// <summary>The keys of every operation of <paramref name="ops"/>.</summary>
    public static IReadOnlySet<string> Keys(IEnumerable<Operation> ops) => ops.SelectMany(Of).ToHashSet(StringComparer.Ordinal);

    private static IEnumerable<string> Of(Operation op) => op switch
    {
        RegistryFlagsOp f => [RegistryValue(f.Hive, f.Path, f.Name)],
        // The policy values it writes, which a registry tweak on them would change too.
        UpdatePauseOp u => [.. UpdatePauseHandler.Values(u).Select(name => RegistryValue(RegHive.HKLM, UpdatePauseHandler.PolicyKey, name))],
        _ => SelectionResolver.Targets(op),
    };

    /// <summary>A registry value's key, the one a <see cref="RegistryOp"/> on it has.</summary>
    internal static string RegistryValue(RegHive hive, string path, string name) =>
        SelectionResolver.Targets(new RegistryOp { Hive = hive, Path = path, Name = name, Delete = true }).Single();
}
