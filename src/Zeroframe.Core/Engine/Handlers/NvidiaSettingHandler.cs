using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="UserValue">The profile's own user value before; null when it had none (NVIDIA's value or an inherited one applied).</param>
public sealed record NvidiaSettingSnapshot(uint? UserValue, NvidiaAppTarget? Target = null, bool NoWrite = false);

/// <summary>
/// One driver setting on an existing, dedicated NVIDIA application profile. A scanner fix (<see cref="NvidiaSettingOp.Replaces"/>)
/// changes only the profile and the user value that its scan saw, and gets its journal entry in the session that writes.
/// </summary>
public sealed class NvidiaSettingHandler(PlatformContext platform)
    : OperationHandler<NvidiaSettingOp, NvidiaSettingSnapshot>(platform), IJournalsInWritingSession, IOwnershipCheck
{
    public override string Describe(NvidiaSettingOp op)
    {
        var (setting, value) = NvidiaSettings.Resolve(op);
        var unless = op.AlsoDone.Length == 0 ? "" : $", unless {string.Join(" or ", AlsoDone(op, setting).Select(setting.Show))}";
        return $"NVIDIA {op.App ?? "global"} profile: {setting.Label} = {setting.Show(value)}{unless}";
    }

    public override OpEvaluation Evaluate(NvidiaSettingOp op)
    {
        if (!Platform.Nvidia.IsAvailable())
            return OpEvaluation.NotApplicable("No NVIDIA driver");
        var (setting, target) = NvidiaSettings.Resolve(op);
        if (op.App is not { } app)
            return OpEvaluation.NotApplicable("Global NVIDIA settings are not changed by Zeroframe.");
        NvidiaAppSetting read;
        try
        {
            read = Platform.Nvidia.ReadApp(app, setting.Id);
        }
        catch (NvidiaProfileRefusedException refused)
        {
            return OpEvaluation.NotApplicable(refused.Message);
        }
        if (op.Replaces is { Target: var certified } && read.Target != certified)
            return OpEvaluation.NotApplicable(NvidiaAppSafety.Refuse(app, WrongProfile).Message);
        var current = read.Effective ?? new(setting.Default, NvidiaSettingSource.Default, UserValue: false);
        var from = current.Source == NvidiaSettingSource.Default ? " (driver default)"
            : current.Source != NvidiaSettingSource.Profile ? " (global)" : "";
        var satisfied = current.Value == target || AlsoDone(op, setting).Contains(current.Value);
        // Once the value is in place on the certified profile the fix is done; until then, it applies only to the user value that its scan saw.
        if (!satisfied && op.Replaces is { Value: var seen } && (setting.Parse(seen) is not { } expected || read.UserValue != expected))
            return OpEvaluation.NotApplicable(NvidiaAppSafety.Refuse(app, WrongValue).Message);
        var note = !satisfied && Running(op) is { } running ? $"Close {running} before applying." : null;
        return OpEvaluation.Of(satisfied, setting.Show(current.Value) + from, setting.Show(target), note);
    }

    private const string WrongProfile = "the profile is not the profile that the scan certified";
    private const string WrongValue = "the profile does not hold the user value that the scan saw";

    private static IEnumerable<uint> AlsoDone(NvidiaSettingOp op, NvidiaSetting setting) => op.AlsoDone.Select(v => setting.Parse(v)!.Value);

    /// <summary>
    /// For a scanner fix, why the profile is not as its scan saw it: another profile identity, or another user value of the
    /// profile itself. Null when it is as the scan saw it, and for an operation that replaces no value.
    /// </summary>
    private static string? Changed(NvidiaSettingOp op, NvidiaSetting setting, NvidiaAppSetting current) => op.Replaces switch
    {
        null => null,
        { Target: var target } when current.Target != target => WrongProfile,
        { Value: var value } when setting.Parse(value) is not { } expected || current.UserValue != expected => WrongValue,
        _ => null,
    };

    public override NvidiaSettingSnapshot Capture(NvidiaSettingOp op)
    {
        RequireClosed(op);
        var app = Application(op);
        var setting = NvidiaSettings.Resolve(op).Setting;
        var current = Platform.Nvidia.ReadApp(app, setting.Id);
        if (Changed(op, setting, current) is { } changed)
            throw NvidiaAppSafety.Refuse(app, changed);
        return new(current.UserValue, current.Target);
    }

    public override void Apply(NvidiaSettingOp op) =>
        throw new InvalidOperationException("Changing the NVIDIA profile needs the journaled application snapshot.");

    bool IJournalsInWritingSession.JournalsInSession(Operation op) => ((NvidiaSettingOp)op).Replaces is not null;

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured) => Write((NvidiaSettingOp)operation, captured, journal: null);

    AppliedChange IJournalsInWritingSession.Apply(Operation operation, JsonNode? captured, Action journal) =>
        Write((NvidiaSettingOp)operation, captured, journal);

    /// <summary>
    /// Changes the captured user value in one writing session. The session checks that the profile and the user value are
    /// what Capture recorded and that the game is closed, then runs <paramref name="journal"/> when there is one and checks
    /// again that the game is closed, and only then writes. A failure before the write, that second check included, writes
    /// nothing, so the entry gets <see cref="NvidiaSettingSnapshot.NoWrite"/> and its rollback writes nothing either.
    /// </summary>
    private AppliedChange Write(NvidiaSettingOp op, JsonNode? captured, Action? journal)
    {
        var snapshot = Read(captured);
        var (setting, value) = NvidiaSettings.Resolve(op);
        var app = Application(op);
        try
        {
            Platform.Nvidia.UpdateApp(app, setting.Id, Target(app, snapshot), snapshot.UserValue, value,
                restoring: false, beforeWrite: () =>
                {
                    RequireClosed(op);
                    if (journal is null)
                        return;
                    journal();
                    try
                    {
                        // The game can start while the journal step saves the entry. Then nothing is written, and the entry
                        // keeps the refusal.
                        if (Running(op) is { } running)
                            throw NvidiaAppSafety.Refuse(app, $"{running} started while Zeroframe saved the undo record; close {running} and run the fix again");
                    }
                    catch (Exception error) when (error is not OutOfMemoryException)
                    {
                        // The entry is saved and nothing is written, also when Windows cannot list the running programs: a
                        // rollback that wrote could take another tool's later change for this write and undo it.
                        throw NoWrite(error.Message, snapshot);
                    }
                });
        }
        catch (NvidiaProfileRefusedException refused)
        {
            // A precondition or staging failure never saved. Do not try to undo a user's concurrent change.
            throw NoWrite(refused.Message, snapshot);
        }
        return new AppliedChange(captured, RestartNeeded: false);
    }

    /// <summary>A failure before the write: the entry keeps the snapshot as one that wrote nothing, so its undo writes nothing.</summary>
    private static RecordedFailureException NoWrite(string message, NvidiaSettingSnapshot snapshot) =>
        new(message, JsonSerializer.SerializeToNode(snapshot with { NoWrite = true }, ZeroframeJson.Options));

    RestoreOutcome IRecordingHandler.Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
    {
        Restore((NvidiaSettingOp)operation, Read(snapshot));
        return new RestoreOutcome();
    }

    bool IOwnershipCheck.IsStillOurs(Operation operation, JsonNode? captured)
    {
        // Session undo must not silently clear an unsafe profile entry based on an unrelated preview.
        var op = (NvidiaSettingOp)operation;
        var snapshot = Read(captured);
        if (snapshot.NoWrite)
            return true;
        var app = Application(op);
        var target = Target(app, snapshot);
        var (setting, value) = NvidiaSettings.Resolve(op);
        _ = NvidiaAppSafety.NeedsWrite(app, Platform.Nvidia.ReadApp(app, setting.Id), target, value, snapshot.UserValue, restoring: true);
        return true; // Restore repeats the check using the actual writing session.
    }

    public override void Restore(NvidiaSettingOp op, NvidiaSettingSnapshot snapshot)
    {
        if (snapshot.NoWrite)
            return;
        var app = Application(op);
        var (setting, value) = NvidiaSettings.Resolve(op);
        Platform.Nvidia.UpdateApp(app, setting.Id, Target(app, snapshot), value, snapshot.UserValue,
            restoring: true, beforeWrite: () => RequireClosed(op));
    }

    private static string Application(NvidiaSettingOp op) => op.App
        ?? throw new InvalidOperationException("Global NVIDIA settings aren't changed. Review Global Settings in NVIDIA Control Panel.");

    private static NvidiaAppTarget Target(string app, NvidiaSettingSnapshot snapshot) =>
        snapshot.Target is { Version: NvidiaAppSafety.BindingIdentityVersion } target && !string.IsNullOrWhiteSpace(target.Bindings)
            ? target
            : throw NvidiaAppSafety.Refuse(app, "this older History entry has no verified profile identity; restore the old setting manually");

    private static NvidiaSettingSnapshot Read(JsonNode? snapshot) =>
        snapshot.Deserialize<NvidiaSettingSnapshot>(ZeroframeJson.Options)
            ?? throw new InvalidOperationException("The NVIDIA setting change has no profile snapshot.");

    private string? Running(NvidiaSettingOp op) => op.App is { } app
        ? NvidiaAppSafety.AllowedBindings(app).FirstOrDefault(executable => Platform.Processes.IsRunning(Path.GetFileNameWithoutExtension(executable)))
        : null;

    // The driver reads a program's profile only when the program starts, so a write while it runs gains
    // nothing; and nothing documents how an anti-cheat sees one, so Zeroframe waits for it to close.
    private void RequireClosed(NvidiaSettingOp op)
    {
        if (Running(op) is { } running)
            throw new InvalidOperationException($"Close {running} first: its driver profile is read when it starts.");
    }
}
