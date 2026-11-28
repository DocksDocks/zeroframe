using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="WasRunning">The service ran when the session stopped it.</param>
/// <param name="Start">Its start type then, for the record: undo never writes it, since the operation never changes it.</param>
/// <param name="Dependents">Running services that stopping it also stopped.</param>
public sealed record ServiceStopSnapshot(bool WasRunning, ServiceStart? Start, string[] Dependents);

/// <summary>
/// Stops a service for a game session and starts it again after, with the services that depend on it. The start type is
/// never written, unlike <see cref="ServiceHandler"/>'s: a restart of Windows during the session brings the service back
/// as the user set it.
/// </summary>
public sealed class ServiceStopHandler(PlatformContext platform) : OperationHandler<ServiceStopOp, ServiceStopSnapshot>(platform)
{
    public override string Describe(ServiceStopOp op) => $"Service {op.Name}: stop for the game session";

    public override OpEvaluation Evaluate(ServiceStopOp op)
    {
        var state = Platform.Services.Get(op.Name);
        if (state is null)
            return OpEvaluation.NotApplicable("Service not installed");
        if (state.Start is null)
            return OpEvaluation.NotApplicable("Boot or system driver");
        return OpEvaluation.Of(!state.Running, state.Running ? "running" : "stopped", "stopped");
    }

    public override ServiceStopSnapshot Capture(ServiceStopOp op)
    {
        var state = Platform.Services.Get(op.Name)
            ?? throw new InvalidOperationException($"Service {op.Name} is not installed.");
        return new ServiceStopSnapshot(state.Running, state.Start, state.Running ? [.. Platform.Services.RunningDependents(op.Name)] : []);
    }

    public override void Apply(ServiceStopOp op)
    {
        if (Platform.Services.Get(op.Name) is not { Running: true })
            return;
        Platform.Services.Stop(op.Name);
    }

    /// <summary>
    /// Starts the service, then what depends on it, only when it ran before and is stopped now: one the user started again
    /// during the session is left as it is, and so is one they disabled, which can't start.
    /// </summary>
    public override void Restore(ServiceStopOp op, ServiceStopSnapshot snapshot)
    {
        if (!snapshot.WasRunning || Platform.Services.Get(op.Name) is not { Running: false, Start: not ServiceStart.Disabled })
            return;
        Platform.Services.Start(op.Name);
        foreach (var name in snapshot.Dependents)
        {
            try
            {
                Platform.Services.Start(name);
            }
            catch (InvalidOperationException)
            {
                // Disabled or gone since; trigger-started services come up on their own next time.
            }
        }
    }
}
