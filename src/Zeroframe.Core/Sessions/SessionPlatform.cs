namespace Zeroframe.Core.Sessions;

/// <summary>A process start or stop the kernel's process traces reported.</summary>
/// <param name="Name">The image name the trace gave, which can be cut short (<see cref="SessionCatalog.MatchLength"/>).</param>
/// <param name="SessionId">The Windows session the process runs in.</param>
/// <param name="At">When the trace was raised (its TIME_CREATED): for a start, the process's start, which with the pid names it.</param>
public sealed record ProcessEvent(string Name, uint Pid, uint SessionId, DateTimeOffset At);

/// <summary>A process a snapshot listed, by its full image name.</summary>
public sealed record RunningProcess(string Name, uint Pid);

/// <summary>
/// Game processes starting and stopping, read passively: the kernel's process start and stop traces, and process snapshots by
/// image name. Never a handle to a process: Vanguard watches who opens VALORANT.
/// </summary>
public interface IProcessEvents
{
    event Action<ProcessEvent>? Started;
    event Action<ProcessEvent>? Stopped;
    /// <summary>The traces stopped by themselves (WMI went away); <see cref="Watch"/> arms them again.</summary>
    event Action<Exception>? Faulted;

    /// <summary>Starts watching the traces for these image names, replacing what was watched.</summary>
    void Watch(IReadOnlyList<string> exes);

    void Unwatch();

    /// <summary>The running processes whose image name is one of <paramref name="exes"/>, ignoring case.</summary>
    IReadOnlyList<RunningProcess> Snapshot(IReadOnlySet<string> exes);
}

/// <summary>Windows' CurrentBuild and its monthly revision (UBR).</summary>
public sealed record OsBuild(int CurrentBuild, int Ubr);

/// <summary>What a session's replay and DriftGuard read about this boot of Windows. Each read is live.</summary>
public interface IBootInfo
{
    /// <summary>When Windows last started (Win32_OperatingSystem.LastBootUpTime).</summary>
    DateTimeOffset LastBootUpTime { get; }

    OsBuild Build { get; }

    /// <summary>
    /// Fast Startup is on: a shutdown hibernates the kernel's session, so a service stop or a device turned off for the session
    /// would outlast it.
    /// </summary>
    bool FastStartupEnabled { get; }
}

/// <summary>Who sits at the PC: the session attached to the physical console, and its user.</summary>
public interface IConsoleUser
{
    /// <summary>The console's session; null while one attaches or detaches.</summary>
    uint? ConsoleSessionId();

    /// <summary>The SID of the user signed in to the session; null when nobody is, or Windows doesn't say.</summary>
    string? UserSid(uint sessionId);

    /// <summary>
    /// The sessions a user is signed in to now, connected or not: one switched away from (Fast User Switching) still runs
    /// that user's games.
    /// </summary>
    IReadOnlyList<uint> SignedInSessions();
}

/// <summary>
/// What Zeroframe's service reads to run game sessions, apart from <see cref="Platform.PlatformContext"/>: the app never needs
/// it.
/// </summary>
public sealed record SessionPlatform(IProcessEvents Processes, IBootInfo Boot, IConsoleUser Console);
