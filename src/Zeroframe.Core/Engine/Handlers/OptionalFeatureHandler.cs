using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

public sealed record OptionalFeatureSnapshot(FeatureState State);

public sealed class OptionalFeatureHandler(PlatformContext platform) : OperationHandler<OptionalFeatureOp, OptionalFeatureSnapshot>(platform)
{
    public override string Describe(OptionalFeatureOp op) =>
        $"Windows feature {op.Name}: {(op.Enabled ? "on" : "off")}";

    private const string Absent = "Feature not present in this edition";
    private const string Unreadable = "Windows did not report whether the feature is enabled or disabled";

    public override OpEvaluation Evaluate(OptionalFeatureOp op)
    {
        var state = Platform.Features.Get(op.Name);
        var target = op.Enabled ? FeatureState.Enabled : FeatureState.Disabled;
        return state switch
        {
            FeatureState.Absent => OpEvaluation.NotApplicable(Absent),
            FeatureState.Enabled or FeatureState.Disabled => OpEvaluation.Of(state == target, state.ToString(), target.ToString()),
            _ => OpEvaluation.Unknown(Unreadable),
        };
    }

    public override OptionalFeatureSnapshot Capture(OptionalFeatureOp op) => Platform.Features.Get(op.Name) switch
    {
        FeatureState.Enabled => new(FeatureState.Enabled),
        FeatureState.Disabled => new(FeatureState.Disabled),
        FeatureState.Absent => throw new OperationSkippedException(Absent),
        _ => throw new OperationSkippedException(Unreadable),
    };

    public override void Apply(OptionalFeatureOp op) => Platform.Features.Set(op.Name, op.Enabled);

    public override void Restore(OptionalFeatureOp op, OptionalFeatureSnapshot snapshot)
    {
        switch (snapshot.State)
        {
            case FeatureState.Absent: // Older journals can contain this snapshot; there is no value to restore.
                return;
            case FeatureState.Enabled:
            case FeatureState.Disabled:
                Platform.Features.Set(op.Name, snapshot.State == FeatureState.Enabled);
                return;
            default:
                throw new InvalidOperationException("The previous Windows feature state is unknown; Undo cannot restore it.");
        }
    }
}
