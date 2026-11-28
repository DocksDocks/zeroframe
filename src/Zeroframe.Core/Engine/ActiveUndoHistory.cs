using System.Text.Json;
using Zeroframe.Core.Model;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Engine;

/// <summary>Still-active changes newer than the target, read while the caller holds the change lease.</summary>
internal sealed class ActiveUndoHistory
{
    private const string Unavailable = "Undo history could not be verified; refresh History before undoing this batch.";
    private readonly Dictionary<string, string> _byResource = new(StringComparer.Ordinal);
    private string? _unavailable;

    public static ActiveUndoHistory Read(IJournalStore journal, string batchId)
    {
        var history = new ActiveUndoHistory();
        foreach (var summary in journal.List())
        {
            if (summary.Id == batchId)
                return history;
            if (summary.Active == 0)
                continue;
            JournalBatch? batch;
            try
            {
                batch = journal.Load(summary.Id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                batch = null;
            }
            if (batch is null)
            {
                history._unavailable = $"Newer batch {summary.Id} could not be read; undo it first with a version that can read it.";
                return history;
            }
            foreach (var entry in batch.Entries.Where(entry => entry.NeedsUndo))
            {
                if (Resource(entry.Operation) is { } key)
                    history._byResource.TryAdd(key, batch.Id);
            }
        }
        history._unavailable = Unavailable;
        return history;
    }

    public string? Blocker(Operation operation)
    {
        if (_unavailable is not null)
            return _unavailable;
        var batch = Resource(operation) is { } key ? _byResource.GetValueOrDefault(key) : null;
        return batch is null ? null : $"Newer batch {batch} may affect the same setting. Undo its change first.";
    }

    // This first guard covers fixed registry writes. A flag edit claims the whole value, since a plain
    // registry restore could overwrite any bit. Dynamic providers need their own resource model; this
    // guard does not infer equivalence (or safe independence) from their serialized operation.
    private static string? Resource(Operation op) => op switch
    {
        RegistryOp r => RegistryResource(r.Hive, r.Path, r.Name),
        RegistryFlagsOp r => RegistryResource(r.Hive, r.Path, r.Name),
        _ => null,
    };

    private static string? RegistryResource(RegHive hive, string path, string name)
    {
        if (hive is not (RegHive.HKLM or RegHive.HKCU) || path.Contains('|') || name.Contains('|'))
            return null;
        var parts = path.Split('\\');
        if (parts.Length < 2 || parts.Any(part => part.Length == 0 ||
            part.Equals("Wow6432Node", StringComparison.OrdinalIgnoreCase)))
            return null;
        if (parts[0].Equals("SOFTWARE", StringComparison.OrdinalIgnoreCase))
            return SessionResources.RegistryValue(hive, path, name);
        if (hive == RegHive.HKLM && parts.Length >= 3 && parts[0].Equals("SYSTEM", StringComparison.OrdinalIgnoreCase) &&
            (parts[1].Equals("CurrentControlSet", StringComparison.OrdinalIgnoreCase) ||
             (parts[1].Length == 13 && parts[1].StartsWith("ControlSet", StringComparison.OrdinalIgnoreCase) &&
              parts[1][10..].All(char.IsAsciiDigit))))
        {
            // CurrentControlSet can refer to a numbered control set. Group the same setting across sets
            // rather than resolving the live alias and assuming it has not changed since either apply.
            parts[1] = "CurrentControlSet";
            return SessionResources.RegistryValue(hive, string.Join("\\", parts), name);
        }
        return null;
    }
}
