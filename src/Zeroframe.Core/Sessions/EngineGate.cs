namespace Zeroframe.Core.Sessions;

/// <summary>
/// One engine run at a time inside Zeroframe's service: the game session coordinator and DriftGuard never change the machine
/// together (critique M4). DriftGuard holds it yielding: a game starting cancels its token, which it checks between changes,
/// so the session waits only for the change under way.
/// </summary>
public sealed class EngineGate
{
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly Lock _sync = new();
    private CancellationTokenSource? _yielding;

    /// <summary>Waits for the gate, making a yielding holder give it up.</summary>
    public IDisposable Enter()
    {
        Preempt();
        // A yielding holder may come in between: ask again until the gate is free.
        while (!_gate.Wait(TimeSpan.FromMilliseconds(50)))
            Preempt();
        return new Held(this, null);
    }

    /// <summary>Waits for the gate and holds it until released or until <paramref name="yield"/> says a game started.</summary>
    public IDisposable EnterYielding(CancellationToken cancellation, out CancellationToken yield)
    {
        _gate.Wait(cancellation);
        var source = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        lock (_sync)
            _yielding = source;
        yield = source.Token;
        return new Held(this, source);
    }

    /// <summary>Tells a yielding holder to stop at its next check.</summary>
    public void Preempt()
    {
        lock (_sync)
            _yielding?.Cancel();
    }

    private void Release(CancellationTokenSource? source)
    {
        if (source is not null)
        {
            lock (_sync)
            {
                if (_yielding == source)
                    _yielding = null;
            }
            source.Dispose();
        }
        _gate.Release();
    }

    private sealed class Held(EngineGate gate, CancellationTokenSource? source) : IDisposable
    {
        private int _released;

        public void Dispose()
        {
            if (Interlocked.Exchange(ref _released, 1) == 0)
                gate.Release(source);
        }
    }
}
