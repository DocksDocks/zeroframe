namespace Zeroframe.Core.Drift;

/// <summary>What started a DriftGuard run.</summary>
public enum DriftTrigger
{
    /// <summary>A while after the service started.</summary>
    Boot,
    /// <summary>The boot run after Windows' build or monthly revision changed: an update may have reset settings.</summary>
    WindowsUpdate,
    Timer,
    /// <summary>"Check now" in the app or <c>zeroframe drift</c>.</summary>
    Manual,
}

/// <summary>What DriftGuard did about a change of Zeroframe's that it found changed back.</summary>
public enum DriftAction
{
    /// <summary>Made again, with the journal's entry and its original snapshot kept as they were.</summary>
    Reapplied,
    /// <summary>Only reported: a kind DriftGuard never makes by itself (a preference, an app, an install), or one it can't check.</summary>
    Reported,
    /// <summary>Making it again failed; reported, and tried at the next run.</summary>
    Failed,
    /// <summary>Changed back again within a week of DriftGuard making it again: no longer kept (<see cref="HoldReason.Contested"/>).</summary>
    Contested,
    /// <summary>The user said to stop keeping this tweak.</summary>
    KeptByUser,
    /// <summary>Not read where DriftGuard runs (the Default user's profile in the service).</summary>
    NotChecked,
}

/// <summary>Why DriftGuard no longer keeps a tweak.</summary>
public enum HoldReason
{
    /// <summary>The user's "Stop keeping" in the app.</summary>
    User,
    /// <summary>Something keeps changing it back, the user, Windows or another tool: a tug of war helps no one.</summary>
    Contested,
}

/// <summary>One change of a batch DriftGuard looked at, and what it found.</summary>
/// <param name="Found">What the change reads now, as the engine shows it.</param>
public sealed record DriftFinding(DriftTrigger Trigger, string TweakId, string BatchId, int Seq, int OpIndex, string Found, DriftAction Action,
    string? Detail = null);

/// <param name="Count">How many runs found it so; one row covers a finding that repeats.</param>
public sealed record DriftEvent(long Id, DateTimeOffset FirstAt, DateTimeOffset LastAt, int Count, DriftTrigger Trigger, string TweakId,
    string BatchId, int Seq, int OpIndex, string Found, DriftAction Action, string? Detail);

public sealed record DriftHold(string TweakId, HoldReason Reason, DateTimeOffset Since);

/// <summary>DriftGuard's findings and holds, read only: what the app and the pipe's status show.</summary>
public interface IDriftView
{
    /// <summary>The findings seen last, newest first.</summary>
    IReadOnlyList<DriftEvent> Recent(int count = 50);

    IReadOnlyList<DriftHold> Holds();
}

public interface IDriftStore : IDriftView
{
    /// <summary>
    /// Keeps a finding: when the newest row for the same change says the same (action, what was found, detail), that row's
    /// count and last time go up instead, so a finding reported every run stays one row.
    /// </summary>
    void Record(DriftFinding finding, DateTimeOffset at);

    /// <summary>Deletes findings last seen before <paramref name="before"/>; returns how many.</summary>
    int Prune(DateTimeOffset before);

    void Hold(string tweakId, HoldReason reason, DateTimeOffset since);

    void Release(string tweakId);

    /// <summary>DriftGuard made this change again at or after <paramref name="since"/>.</summary>
    bool ReappliedSince(string batchId, int seq, DateTimeOffset since);
}
