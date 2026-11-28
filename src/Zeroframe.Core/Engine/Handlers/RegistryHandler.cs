using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Previous">The value before the change; null when it was absent.</param>
/// <param name="ExistingAncestor">
/// When the key itself didn't exist, the deepest ancestor that did ("" for the hive root),
/// so undo can remove the keys the change created. Null when the key existed.
/// </param>
public sealed record RegistrySnapshot(RegValue? Previous, string? ExistingAncestor);

/// <summary>
/// Its value is its one registry write (<see cref="RegistryWrites.Whole"/>), reported as made and as put back
/// (<see cref="IReportsRegistryWrites"/>): the undo deletes the keys the change made after it puts the value back, and that
/// can fail with the value already back.
/// </summary>
public sealed class RegistryHandler(PlatformContext platform) : OperationHandler<RegistryOp, RegistrySnapshot>(platform), IReportsRegistryWrites
{
    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    private IRegistry Registry => Platform.Registry;

    public static string FullPath(RegHive hive, string path, string name) =>
        $@"{(hive == RegHive.DefaultUser ? "Default user" : hive)}\{path}\{(name.Length == 0 ? "(Default)" : name)}";

    public override string Describe(RegistryOp op) =>
        op.Delete
            ? $"Delete {FullPath(op.Hive, op.Path, op.Name)}"
            : $"{FullPath(op.Hive, op.Path, op.Name)} = {Target(op).Display()}";

    public override OpEvaluation Evaluate(RegistryOp op)
    {
        var current = Registry.Get(op.Hive, op.Path, op.Name);
        var currentText = current?.Display() ?? "(absent)";
        if (op.Delete)
            return OpEvaluation.Of(current is null, currentText, "(absent)");

        var target = Target(op);
        return OpEvaluation.Of(current is not null && current.SameAs(target), currentText, target.Display());
    }

    public override RegistrySnapshot Capture(RegistryOp op) => new(
        Registry.Get(op.Hive, op.Path, op.Name),
        Registry.KeyExists(op.Hive, op.Path) ? null : DeepestExistingAncestor(op.Hive, op.Path));

    public override void Apply(RegistryOp op)
    {
        if (op.Delete)
            Registry.Delete(op.Hive, op.Path, op.Name);
        else
            Registry.Set(op.Hive, op.Path, op.Name, Target(op));
        _writes?.Wrote(RegistryWrites.Whole);
    }

    public override void Restore(RegistryOp op, RegistrySnapshot snapshot)
    {
        if (snapshot.Previous is not null)
        {
            Registry.Set(op.Hive, op.Path, op.Name, snapshot.Previous);
            _writes?.Undid(RegistryWrites.Whole);
            return;
        }

        Registry.Delete(op.Hive, op.Path, op.Name);
        _writes?.Undid(RegistryWrites.Whole);
        // The keys the change made: taken back once they are deleted, or left to what else they hold.
        if (snapshot.ExistingAncestor is { } ancestor)
            PruneCreatedKeys(Registry, op.Hive, op.Path, ancestor);
        _writes?.Undid(RegistryWrites.KeysOf(RegistryWrites.Whole));
    }

    internal static RegValue Target(RegistryOp op) =>
        op.Value is { } value
            ? new RegValue(op.Type, value)
            : throw new InvalidOperationException($"Registry operation {FullPath(op.Hive, op.Path, op.Name)} has no value.");

    internal string DeepestExistingAncestor(RegHive hive, string path)
    {
        for (var current = Parent(path); current.Length > 0; current = Parent(current))
        {
            if (Registry.KeyExists(hive, current))
                return current;
        }
        return "";
    }

    /// <summary>Deletes empty keys from <paramref name="path"/> upward, stopping at <paramref name="ancestor"/>.</summary>
    internal static void PruneCreatedKeys(IRegistry registry, RegHive hive, string path, string ancestor)
    {
        for (var current = path; current.Length > ancestor.Length; current = Parent(current))
        {
            if (!registry.DeleteKeyIfEmpty(hive, current))
                return;
        }
    }

    private static string Parent(string path)
    {
        var index = path.LastIndexOf('\\');
        return index < 0 ? "" : path[..index];
    }
}
