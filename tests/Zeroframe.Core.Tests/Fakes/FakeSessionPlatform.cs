using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Tests.Fakes;

/// <summary>The session platform in memory: tests start and stop games, restart Windows and switch users by hand.</summary>
internal sealed class FakeSessionPlatform
{
    public FakeProcessEvents Processes { get; } = new();
    public FakeBootInfo Boot { get; } = new();
    public FakeConsoleUser Console { get; } = new();

    public SessionPlatform Context => new(Processes, Boot, Console);
}

/// <summary>Running processes the snapshot lists, and traces a test raises.</summary>
internal sealed class FakeProcessEvents : IProcessEvents
{
    public event Action<ProcessEvent>? Started;
    public event Action<ProcessEvent>? Stopped;
    public event Action<Exception>? Faulted;

    /// <summary>What a snapshot finds: image name and pid.</summary>
    public List<RunningProcess> Running { get; } = [];

    /// <summary>The image names being watched; null while not watching.</summary>
    public IReadOnlyList<string>? Watched { get; private set; }

    public int Snapshots { get; private set; }

    public void Watch(IReadOnlyList<string> exes) => Watched = exes;

    public void Unwatch() => Watched = null;

    public IReadOnlyList<RunningProcess> Snapshot(IReadOnlySet<string> exes)
    {
        Snapshots++;
        var wanted = new HashSet<string>(exes, StringComparer.OrdinalIgnoreCase);
        return [.. Running.Where(p => wanted.Contains(p.Name))];
    }

    /// <summary>A process starts: it runs, and the start trace fires (with <paramref name="traceName"/>, when the trace cuts it).</summary>
    public ProcessEvent Start(string exe, uint pid, uint session, DateTimeOffset at, string? traceName = null)
    {
        Running.Add(new RunningProcess(exe, pid));
        var e = new ProcessEvent(traceName ?? exe, pid, session, at);
        Started?.Invoke(e);
        return e;
    }

    /// <summary>A process exits: it no longer runs, and the stop trace fires unless <paramref name="missed"/>.</summary>
    public ProcessEvent Stop(string exe, uint pid, uint session, DateTimeOffset at, bool missed = false)
    {
        Running.RemoveAll(p => p.Pid == pid);
        var e = new ProcessEvent(exe, pid, session, at);
        if (!missed)
            Stopped?.Invoke(e);
        return e;
    }

    public void Fault(Exception e) => Faulted?.Invoke(e);
}

internal sealed class FakeBootInfo : IBootInfo
{
    public DateTimeOffset LastBootUpTime { get; set; } = new(2026, 10, 30, 8, 0, 0, TimeSpan.Zero);
    public OsBuild Build { get; set; } = new(26300, 9711);
    public bool FastStartupEnabled { get; set; }
}

/// <summary>One user signed in at the console (session 1) unless a test says otherwise.</summary>
internal sealed class FakeConsoleUser : IConsoleUser
{
    public const string UserSid = "S-1-5-21-1000-1000-1000-1001";

    public uint? Console { get; set; } = 1;

    /// <summary>Session → the SID of its user.</summary>
    public Dictionary<uint, string> Users { get; } = new() { [1] = UserSid };

    /// <summary>The sessions a user is signed in to, connected or not; the console's by default.</summary>
    public List<uint> SignedIn { get; } = [1];

    public uint? ConsoleSessionId() => Console;

    string? IConsoleUser.UserSid(uint sessionId) => Users.GetValueOrDefault(sessionId);

    public IReadOnlyList<uint> SignedInSessions() => SignedIn;
}
