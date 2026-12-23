using System.Collections.Frozen;
using Zeroframe.Host.Contract;

namespace Zeroframe.App;

/// <summary>
/// The changes under way, so the window isn't closed in the middle of one: change requests the dispatcher hasn't
/// answered yet, and apply runs from their ApplyStarted reply to their apply.finished event. UI thread only.
/// </summary>
internal sealed class ChangeWatch
{
    /// <summary>The methods that change the PC, derived from <see cref="RpcContract.Methods"/>; apply methods continue in the background after they reply.</summary>
    private static readonly FrozenSet<string> ChangeMethods =
        RpcContract.Methods.Where(m => m.Mutates).Select(m => m.Name).ToFrozenSet(StringComparer.Ordinal);

    private readonly HashSet<string> _runs = new(StringComparer.Ordinal);
    /// <summary>Runs whose apply.finished arrived before their reply: both reach the UI thread in no set order.</summary>
    private readonly HashSet<string> _finished = new(StringComparer.Ordinal);
    private int _requests;

    public bool Busy => _requests > 0 || _runs.Count > 0;

    /// <summary>Whether <paramref name="methodName"/> is a mutating RPC tracked by this watch.</summary>
    public static bool IsChange(string methodName) => ChangeMethods.Contains(methodName);

    /// <summary>True for a change request; its completion then goes to <see cref="Answered"/>.</summary>
    public bool Started(string methodName)
    {
        if (!ChangeMethods.Contains(methodName))
            return false;
        _requests++;
        return true;
    }

    /// <summary>Notes that a tracked change request finished; non-null <paramref name="batchId"/> tracks its background apply run.</summary>
    public void Answered(string? batchId)
    {
        _requests--;
        if (batchId is not null && !_finished.Remove(batchId))
            _runs.Add(batchId);
    }

    /// <summary>Notes that an apply.finished event arrived for <paramref name="batchId"/>, ending its tracked run.</summary>
    public void Finished(string batchId)
    {
        if (!_runs.Remove(batchId))
            _finished.Add(batchId);
    }
}
