using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Sessions;

/// <summary>A run of the app or the CLI that can't start now; the message says why, and what to do.</summary>
/// <param name="sessionOpen">It waits for a game session to end, not for another change.</param>
public sealed class ChangeRefusedException(string message, bool sessionOpen) : Exception(message)
{
    public bool SessionOpen { get; } = sessionOpen;
}

/// <summary>
/// The change lease (<see cref="ChangeLease"/>) a run of the app or the CLI holds while it changes the journal: renewed every
/// <see cref="ChangeLease.RenewEvery"/> until disposed, which releases it. What an open game session claims of the run's
/// changes isn't asked for: the run leaves those changes alone (<see cref="Journal"/>), and <see cref="Explain"/> and
/// <see cref="ExplainUndo"/> name the session's actions that hold them. While a session is open, installs wait too: the game
/// is running, and an install reads Windows Update's policies, which the session's pause sets (M4 design §8.2).
/// </summary>
public sealed class LeaseHold : IDisposable
{
    public const string Busy = "Another Zeroframe change is running; try again when it ends.";

    public const string UndoEverythingWaits = "Close the game first: undo everything waits until the game session ends.";

    public const string InstallsWait = "Close the game first: installs wait until the game session ends.";

    private readonly ChangeLeaseOwner _owner;
    private readonly IReadOnlySet<string> _held;
    private readonly IReadOnlyDictionary<string, string> _why;
    private readonly IReadOnlyDictionary<string, string> _undo;
    private readonly TimeProvider _time;
    private readonly ITimer _timer;
    private readonly Lock _gate = new();
    private DateTimeOffset _lastRenewedUtc;
    private long _lastRenewedTick;
    private bool _disposed;
    private bool _lost;

    private LeaseHold(ChangeLeaseOwner owner, IReadOnlySet<string> held, IReadOnlyDictionary<string, string> why,
        IReadOnlyDictionary<string, string> undo, TimeProvider? time)
    {
        _owner = owner;
        _held = held;
        _why = why;
        _undo = undo;
        _time = time ?? TimeProvider.System;
        _lastRenewedUtc = _time.GetUtcNow();
        _lastRenewedTick = _time.GetTimestamp();
        _timer = _time.CreateTimer(_ => Renew(), null, ChangeLease.RenewEvery, ChangeLease.RenewEvery);
    }

    /// <summary>The immutable name of this acquisition; it is never replaced by reacquisition.</summary>
    public string Holder => _owner.Holder;

    /// <summary>For applying <paramref name="tweaks"/>: the keys of all their operations, and the Windows Update pause's when one installs something.</summary>
    /// <exception cref="ChangeRefusedException">Another change holds the lease.</exception>
    public static LeaseHold Apply(ZeroframeDatabase database, string holder, IReadOnlyList<Tweak> tweaks, TimeProvider? time = null)
    {
        var installs = tweaks.Where(t => t.Operations.Any(o => o is IInstallOperation)).ToList();
        var keys = SessionResources.Keys(tweaks.SelectMany(t => t.Operations)).ToHashSet(StringComparer.Ordinal);
        // A session starting during the run leaves its pause for later, so the install reads the user's own policies.
        if (installs.Count > 0)
            keys.UnionWith(SessionResources.Keys(SessionCatalog.Default.Action(SessionCatalog.UpdatePause)!.Ops));
        var (owner, held) = Take(database, holder, LeasePurpose.Apply, keys, time);
        try
        {
            var why = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var tweak in tweaks)
            {
                if (Named(tweak.Operations, held) is { } message)
                    why[tweak.Id] = message;
            }
            if (installs.Count > 0 && new SqliteSessionStore(database, time).OpenSessions().Count > 0)
            {
                foreach (var install in installs)
                {
                    held.UnionWith(SessionResources.Keys(install.Operations));
                    why[install.Id] = InstallsWait;
                }
            }
            return new LeaseHold(owner, held, why, new Dictionary<string, string>(), time);
        }
        catch
        {
            owner.Dispose();
            throw;
        }
    }

    /// <summary>For undoing <paramref name="entries"/>: the keys of their operations.</summary>
    /// <exception cref="ChangeRefusedException">Another change holds the lease.</exception>
    public static LeaseHold Revert(ZeroframeDatabase database, string holder, IEnumerable<JournalEntry> entries, TimeProvider? time = null)
    {
        var list = entries.ToList();
        var (owner, held) = Take(database, holder, LeasePurpose.Revert, SessionResources.Keys(list.Select(e => e.Operation)), time);
        try
        {
            // The engine's undo error for an entry a session holds, as RestoreEntries words it.
            var undo = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var entry in list)
            {
                if (Named([entry.Operation], held) is { } message)
                    undo.TryAdd($"{entry.Description}: {TweakEngine.SessionHolds}", $"{entry.Description}: {message}");
            }
            return new LeaseHold(owner, held, new Dictionary<string, string>(), undo, time);
        }
        catch
        {
            owner.Dispose();
            throw;
        }
    }

    /// <summary>For undoing everything, which a game session that starts meanwhile waits for (M5).</summary>
    /// <exception cref="ChangeRefusedException">Another change holds the lease, or a game session is open.</exception>
    public static LeaseHold RevertAll(ZeroframeDatabase database, string holder, TimeProvider? time = null)
    {
        var (owner, held) = Take(database, holder, LeasePurpose.RevertAll, new HashSet<string>(), time);
        try
        {
            return new LeaseHold(owner, held, new Dictionary<string, string>(), new Dictionary<string, string>(), time);
        }
        catch
        {
            owner.Dispose();
            throw;
        }
    }

    /// <summary>
    /// <paramref name="store"/>, with what an open session holds of this run's changes among its claims: the engine then leaves
    /// those changes alone, also when the session ended meanwhile, since the lease wasn't asked for them.
    /// </summary>
    public IJournalStore Journal(IJournalStore store)
    {
        EnsureOwned();
        return new HeldJournal(store, _held, this);
    }

    /// <summary>A tweak's step message: for one a game session holds, which of the session's actions hold it, or that installs wait.</summary>
    public string? Explain(string tweakId, string? message) =>
        message == TweakEngine.SessionHolds && _why.TryGetValue(tweakId, out var why) ? why : message;

    /// <summary>An undo error (<see cref="RevertResult.Errors"/>): for a change a game session holds, which of its actions hold it.</summary>
    public string ExplainUndo(string error) => _undo.GetValueOrDefault(error, error);

    public void Dispose()
    {
        _timer.Dispose();
        lock (_gate)
        {
            if (_disposed)
                return;
            _disposed = true;
            try
            {
                _owner.Dispose();
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // The owner closes its handle even if its row cannot be deleted; that row expires normally.
            }
        }
    }

    /// <summary>Renew metadata, never relinquish the continuous file ownership or try to take a replacement lease.</summary>
    internal void Renew()
    {
        lock (_gate)
        {
            if (_disposed || _lost)
                return;
            try
            {
                if (_owner.Renew())
                    MarkRenewed();
                else
                    _lost = true;
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                // No timer exception may end the process. Refuse further journal work instead of continuing unverified.
                _lost = true;
            }
        }
    }

    private void EnsureOwned()
    {
        lock (_gate)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (_lost)
                throw Lost();
            bool owned;
            if (NeedsRenewal())
            {
                owned = _owner.Renew();
                if (owned)
                    MarkRenewed();
            }
            else
            {
                owned = _owner.VerifyOwned();
            }
            if (!owned)
            {
                _lost = true;
                throw Lost();
            }
        }
    }

    private bool NeedsRenewal()
    {
        var utcElapsed = _time.GetUtcNow() - _lastRenewedUtc;
        if (utcElapsed >= ChangeLease.RenewEvery || utcElapsed < TimeSpan.Zero)
            return true;
        return _time.GetElapsedTime(_lastRenewedTick) >= ChangeLease.RenewEvery;
    }

    private void MarkRenewed()
    {
        _lastRenewedUtc = _time.GetUtcNow();
        _lastRenewedTick = _time.GetTimestamp();
    }

    private static IOException Lost() =>
        new("The change lease metadata was lost or changed; refusing further changes. Close this run and try again.");

    /// <summary>Takes the lease for the keys no open session claims; those it does claim come back as held.</summary>
    private static (ChangeLeaseOwner Owner, HashSet<string> Held) Take(ZeroframeDatabase database, string holder,
        LeasePurpose purpose, IReadOnlySet<string> keys, TimeProvider? time)
    {
        var lease = new ChangeLease(database, time);
        var held = new HashSet<string>(StringComparer.Ordinal);
        // Each conflict leaves its keys out of the next ask, so this ends: with no keys asked for, nothing conflicts.
        while (true)
        {
            var request = new LeaseRequest(holder, purpose, [.. keys.Where(k => !held.Contains(k))]);
            var result = lease.TryAcquire(request);
            if (result is LeaseResult.Conflict conflict)
            {
                held.UnionWith(conflict.Keys);
                continue;
            }
            return result switch
            {
                LeaseResult.Acquired acquired => (acquired.Owner, held),
                LeaseResult.SessionOpen => throw new ChangeRefusedException(UndoEverythingWaits, sessionOpen: true),
                _ => throw new ChangeRefusedException(Busy, sessionOpen: false),
            };
        }
    }

    /// <summary>"Close the game first", naming the session's actions on the held keys of <paramref name="ops"/>; null when it holds none.</summary>
    private static string? Named(IEnumerable<Operation> ops, IReadOnlySet<string> held)
    {
        if (held.Count == 0)
            return null;
        var keys = SessionResources.Keys(ops).Where(held.Contains).ToHashSet(StringComparer.Ordinal);
        var actions = SessionCatalog.Default.Actions.Where(a => SessionResources.Keys(a.Ops).Overlaps(keys)).Select(a => a.Title).ToList();
        return actions.Count == 0 ? null : $"Close the game first: a game session is using this ({string.Join(", ", actions)}).";
    }

    private sealed class HeldJournal(IJournalStore store, IReadOnlySet<string> held, LeaseHold owner) : IJournalStore
    {
        public void CreateBatch(JournalBatch batch)
        {
            owner.EnsureOwned();
            store.CreateBatch(batch);
        }

        public void SaveEntry(string batchId, JournalEntry entry)
        {
            owner.EnsureOwned();
            store.SaveEntry(batchId, entry);
        }

        public JournalBatch? Load(string id) => store.Load(id);

        public IReadOnlyList<BatchSummary> List() => store.List();

        public IReadOnlyList<BatchSummary> ListOf(BatchKind kind, string? sessionId = null) => store.ListOf(kind, sessionId);

        public IReadOnlySet<string> SessionClaims()
        {
            owner.EnsureOwned();
            return store.SessionClaims().Union(held).ToHashSet(StringComparer.Ordinal);
        }

        public bool CanRead => store.CanRead;
    }
}
