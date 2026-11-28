using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

public sealed record ScheduledTaskSnapshot(bool? Enabled);

public sealed class ScheduledTaskHandler(PlatformContext platform) : OperationHandler<ScheduledTaskOp, ScheduledTaskSnapshot>(platform)
{
    public override string Describe(ScheduledTaskOp op) =>
        $"Task {op.Path}: {(op.Enabled ? "enabled" : "disabled")}";

    public override OpEvaluation Evaluate(ScheduledTaskOp op)
    {
        var enabled = Platform.Tasks.GetEnabled(op.Path);
        if (enabled is null)
            return OpEvaluation.NotApplicable("Task not found");
        return OpEvaluation.Of(enabled == op.Enabled, Text(enabled.Value), Text(op.Enabled));
    }

    public override ScheduledTaskSnapshot Capture(ScheduledTaskOp op) => new(Platform.Tasks.GetEnabled(op.Path));

    public override void Apply(ScheduledTaskOp op) => Platform.Tasks.SetEnabled(op.Path, op.Enabled);

    public override void Restore(ScheduledTaskOp op, ScheduledTaskSnapshot snapshot)
    {
        if (snapshot.Enabled is { } enabled && Platform.Tasks.GetEnabled(op.Path) is not null)
            Platform.Tasks.SetEnabled(op.Path, enabled);
    }

    private static string Text(bool enabled) => enabled ? "enabled" : "disabled";
}
