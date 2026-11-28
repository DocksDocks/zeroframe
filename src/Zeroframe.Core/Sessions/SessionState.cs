using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Sessions;

/// <summary>Where the coordinator is: no session; replaying at the service's start; making a session's changes; the game runs;
/// the last game closed and the grace runs; undoing.</summary>
public enum SessionPhase { Idle, Recovering, Applying, Active, Grace, Reverting }

/// <summary>What one action of the open session is doing.</summary>
public enum SessionStepState
{
    Applying,
    /// <summary>Made, or already as the session wants it.</summary>
    Active,
    /// <summary>Nothing to do or can't be made now (the step says why).</summary>
    Skipped,
    Failed,
    /// <summary>Waiting for another change of Zeroframe's that holds what it changes.</summary>
    Deferred,
    /// <summary>Windows, or someone, undid it during the session (after sleep, say); it is never made again.</summary>
    Restored,
    LeftAsIs,
}

public sealed record SessionStep(string ActionId, SessionStepState State, string? Note = null);

/// <summary>The open session as the tray and the app show it.</summary>
public sealed record SessionStatus(string Id, DateTimeOffset StartedAt, SessionPhase Phase, IReadOnlyList<string> Games, IReadOnlyList<SessionStep> Steps);

/// <summary>What the coordinator reads at each session start: the user's switches and what decides availability.</summary>
public interface ISessionInputs
{
    SessionSettings? Settings();
    SessionContext Context();
}

/// <summary>The switches and the test record from the settings store, the build from Windows, and the tweaks in effect from the journal.</summary>
public sealed class StoredSessionInputs(SettingsStore settings, IJournalStore journal, IBootInfo boot) : ISessionInputs
{
    public SessionSettings? Settings() => settings.Get<SessionSettings>(SettingsStore.SessionsKey);

    public SessionContext Context() => new(settings.Get<UpdatePauseTest>(SettingsStore.UpdatePauseTestKey), boot.Build.CurrentBuild,
        journal.InEffect().Select(a => a.TweakId).ToHashSet(StringComparer.Ordinal));
}
