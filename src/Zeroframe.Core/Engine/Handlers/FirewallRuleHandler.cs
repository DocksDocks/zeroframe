using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Previous">The rule of that name before; null when there was none.</param>
public sealed record FirewallRuleSnapshot(FirewallRule? Previous);

/// <summary>
/// Zeroframe's own rule blocking a service's outbound traffic. A block rule wins over any allow rule for the same traffic,
/// so Windows' own rules stay as they are, and so does the firewall.
/// </summary>
public sealed class FirewallRuleHandler(PlatformContext platform) : OperationHandler<FirewallRuleOp, FirewallRuleSnapshot>(platform)
{
    public override string Describe(FirewallRuleOp op) => $"Firewall rule \"{op.DisplayName}\": block {op.Service} outbound";

    // The display name and description only label the rule, so one renamed or described anew in the firewall console still
    // blocks as Zeroframe's does, and the texts show no difference. Capture keeps both, should the rule be replaced.
    public override OpEvaluation Evaluate(FirewallRuleOp op)
    {
        var current = Platform.Firewall.Get(op.Name);
        var target = Target(op);
        var blocks = current is not null && current with { DisplayName = target.DisplayName, Description = target.Description } == target;
        return OpEvaluation.Of(blocks, current is null ? "none" : Text(current), Text(target));
    }

    // A rule of this name is Zeroframe's (Guardrails), changed since in the firewall console: it's replaced, and undo puts it
    // back. Only when undo can make it again as it was.
    public override FirewallRuleSnapshot Capture(FirewallRuleOp op)
    {
        var previous = Platform.Firewall.Get(op.Name);
        if (previous is { OtherConditions: true })
            throw new InvalidOperationException(
                $"Firewall rule {op.Name} also has conditions such as addresses or ports, which Zeroframe can't put back. " +
                "Delete it in Windows Defender Firewall, then apply again.");
        return new(previous);
    }

    public override void Apply(FirewallRuleOp op)
    {
        if (Platform.Firewall.Get(op.Name) is not null)
            Platform.Firewall.Remove(op.Name);
        Platform.Firewall.Create(Target(op));
    }

    public override void Restore(FirewallRuleOp op, FirewallRuleSnapshot snapshot)
    {
        var current = Platform.Firewall.Get(op.Name);
        if (current == snapshot.Previous)
            return;
        if (current is not null)
            Platform.Firewall.Remove(op.Name);
        if (snapshot.Previous is { } previous)
            Platform.Firewall.Create(previous);
    }

    private static FirewallRule Target(FirewallRuleOp op) => new(op.Name, op.DisplayName, op.Service, Outbound: true, Block: true, Enabled: true);

    private static string Text(FirewallRule r) =>
        $"{(r.Block ? "block" : "allow")} {r.Service} {(r.Outbound ? "outbound" : "inbound")}"
        + (r.Profile == "Any" ? "" : $", on {r.Profile}")
        + (r.OtherConditions ? ", other conditions" : "")
        + (r.Enabled ? "" : ", disabled");
}
