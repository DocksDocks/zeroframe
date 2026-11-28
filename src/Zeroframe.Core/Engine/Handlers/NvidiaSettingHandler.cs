using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="UserValue">The profile's own user value before; null when it had none (NVIDIA's value or an inherited one applied).</param>
public sealed record NvidiaSettingSnapshot(uint? UserValue, NvidiaAppTarget? Target = null, bool NoWrite = false);

/// <summary>One driver setting on an existing, dedicated NVIDIA application profile.</summary>
public sealed class NvidiaSettingHandler(PlatformContext platform) : OperationHandler<NvidiaSettingOp, NvidiaSettingSnapshot>(platform), IRecordingHandler, IOwnershipCheck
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
        NvidiaSettingValue current;
        try
        {
            current = Platform.Nvidia.ReadApp(app, setting.Id).Effective
                ?? new(setting.Default, NvidiaSettingSource.Default, UserValue: false);
        }
        catch (NvidiaProfileRefusedException refused)
        {
            return OpEvaluation.NotApplicable(refused.Message);
        }
        var from = current.Source == NvidiaSettingSource.Default ? " (driver default)"
            : current.Source != NvidiaSettingSource.Profile ? " (global)" : "";
        var satisfied = current.Value == target || AlsoDone(op, setting).Contains(current.Value);
        var note = !satisfied && Running(op) is { } running ? $"Close {running} before applying." : null;
        return OpEvaluation.Of(satisfied, setting.Show(current.Value) + from, setting.Show(target), note);
    }

    private static IEnumerable<uint> AlsoDone(NvidiaSettingOp op, NvidiaSetting setting) => op.AlsoDone.Select(v => setting.Parse(v)!.Value);

    public override NvidiaSettingSnapshot Capture(NvidiaSettingOp op)
    {
        RequireClosed(op);
        var current = Platform.Nvidia.ReadApp(Application(op), NvidiaSettings.Resolve(op).Setting.Id);
        return new(current.UserValue, current.Target);
    }

    public override void Apply(NvidiaSettingOp op) =>
        throw new InvalidOperationException("Changing the NVIDIA profile needs the journaled application snapshot.");

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured)
    {
        var op = (NvidiaSettingOp)operation;
        var snapshot = Read(captured);
        var (setting, value) = NvidiaSettings.Resolve(op);
        var app = Application(op);
        try
        {
            Platform.Nvidia.UpdateApp(app, setting.Id, Target(app, snapshot), snapshot.UserValue, value,
                restoring: false, beforeWrite: () => RequireClosed(op));
        }
        catch (NvidiaProfileRefusedException refused)
        {
            // A precondition or staging failure never saved. Do not try to undo a user's concurrent change.
            throw new RecordedFailureException(refused.Message,
                JsonSerializer.SerializeToNode(snapshot with { NoWrite = true }, ZeroframeJson.Options));
        }
        return new AppliedChange(captured, RestartNeeded: false);
    }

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
