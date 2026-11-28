using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Dependents">Running services that stopping this one also stopped (absent in older journals).</param>
public sealed record ServiceSnapshot(ServiceStart? Start, bool Running, string[]? Dependents = null);

/// <summary>
/// Its start type is its one registry write (<see cref="RegistryWrites.Whole"/>), reported as made and as put back
/// (<see cref="IReportsRegistryWrites"/>): stopping the service, after it, can fail with the start type written.
/// </summary>
public sealed class ServiceHandler(PlatformContext platform) : OperationHandler<ServiceOp, ServiceSnapshot>(platform), IReportsRegistryWrites
{
    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    public override string Describe(ServiceOp op) =>
        $"Service {op.Name}: start {op.Start}" + (op.Stop ? ", stop now" : "");

    public override OpEvaluation Evaluate(ServiceOp op)
    {
        var state = Platform.Services.Get(op.Name);
        if (state is null)
            return OpEvaluation.NotApplicable("Service not installed");
        if (state.Start is null)
            return OpEvaluation.NotApplicable("Boot or system driver");

        var target = op.Start + (op.Stop ? ", stopped" : "");
        var current = state.Start + (state.Running ? ", running" : ", stopped");
        var satisfied = StartSatisfied(state.Start.Value, op.Start) && !(op.Stop && state.Running);
        return OpEvaluation.Of(satisfied, current, target);
    }

    /// <summary>A stricter start type counts as done: Zeroframe never loosens Disabled back to Manual.</summary>
    internal static bool StartSatisfied(ServiceStart current, ServiceStart target) =>
        current == target || (target == ServiceStart.Manual && current == ServiceStart.Disabled);

    /// <summary>Apply writes the start type: the service's isn't the op's already. An op pending only to stop it writes none.</summary>
    internal static bool SetsStart(ServiceState state, ServiceStart target) => state.Start is not { } start || !StartSatisfied(start, target);

    public override ServiceSnapshot Capture(ServiceOp op)
    {
        var state = Platform.Services.Get(op.Name)
            ?? throw new InvalidOperationException($"Service {op.Name} is not installed.");
        var dependents = op.Stop && state.Running ? Platform.Services.RunningDependents(op.Name).ToArray() : [];
        return new ServiceSnapshot(state.Start, state.Running, dependents);
    }

    public override void Apply(ServiceOp op)
    {
        var state = Platform.Services.Get(op.Name)
            ?? throw new InvalidOperationException($"Service {op.Name} is not installed.");
        if (SetsStart(state, op.Start))
        {
            Platform.Services.SetStart(op.Name, op.Start);
            _writes?.Wrote(RegistryWrites.Whole);
        }
        if (op.Stop && state.Running)
            Platform.Services.Stop(op.Name);
    }

    public override void Restore(ServiceOp op, ServiceSnapshot snapshot)
    {
        if (Platform.Services.Get(op.Name) is null)
        {
            // Uninstalled since, with its start type.
            _writes?.Undid(RegistryWrites.Whole);
            return;
        }
        if (snapshot.Start is { } start)
        {
            Platform.Services.SetStart(op.Name, start);
            _writes?.Undid(RegistryWrites.Whole);
        }
        if (!op.Stop || !snapshot.Running)
            return;
        // The service first, then what depends on it.
        foreach (var name in (snapshot.Dependents ?? []).Prepend(op.Name))
        {
            try
            {
                Platform.Services.Start(name);
            }
            catch (InvalidOperationException)
            {
                // The start type is back; trigger-started services come up on their own next time.
            }
        }
    }
}
