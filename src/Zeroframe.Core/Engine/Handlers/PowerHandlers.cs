using System.ComponentModel;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

public static partial class PowerSchemes
{
    public static readonly Guid Balanced = new("381b4222-f694-41f0-9685-ff5bb260df2e");
    public static readonly Guid HighPerformance = new("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");

    /// <summary>
    /// Thrown from Capture when the plan to change doesn't exist (no plan to copy it from, or deleted since): a skip, not a
    /// failure, but only while it is the tweak's first change; after the plan's own change was journaled the engine treats
    /// it as a failure. Evaluate stays Pending ("plan missing") so a preview still lists the changes the plan will get.
    /// </summary>
    internal static OperationSkippedException Missing(Guid scheme) => new($"Power plan {scheme} doesn't exist");

    /// <summary>
    /// The description of a plan Zeroframe makes, with the token of the change that made it (<see cref="PowerPlanSnapshot.Token"/>).
    /// The plan's GUID is fixed, so only the token tells one run's plan from another's, or from one made outside the journal.
    /// </summary>
    internal static string Description(string token) => $"Made by Zeroframe ({token}).";

    /// <summary>The token in a plan's description; null when Zeroframe gave it none: an older version's plan, or not Zeroframe's.</summary>
    internal static string? TokenOf(string? description) =>
        description is not null && DescriptionFormat().Match(description) is { Success: true } match ? match.Groups[1].Value : null;

    internal static string NewToken() => RandomNumberGenerator.GetHexString(16, lowercase: true);

    [GeneratedRegex(@"^Made by Zeroframe \(([0-9a-f]{16})\)\.$")]
    private static partial Regex DescriptionFormat();
}

/// <param name="ActiveBefore">The plan active before Zeroframe made this one; null in journals written before it was kept.</param>
/// <param name="Token">
/// The token the plan's description got (<see cref="PowerSchemes.Description"/>). Null in journals written before it was kept:
/// that version gave its plan none, so their undo deletes only a plan without one.
/// </param>
public sealed record PowerPlanSnapshot(bool Existed, Guid? ActiveBefore = null, string? Token = null);

/// <summary>
/// Makes the Zeroframe plan, a copy of High performance or Balanced with a fixed GUID, whose description carries a token the
/// journal keeps. Undo deletes only the plan its own change made: not one a later run made again after the first was deleted,
/// nor one made outside the journal (TweakEngine notes that one, <see cref="TweakEngine.MadeElsewhere"/>).
/// </summary>
public sealed class PowerPlanHandler(PlatformContext platform)
    : OperationHandler<PowerPlanOp, PowerPlanSnapshot>(platform), IRecordingHandler, IReplayableHandler
{
    private const string NeedsSnapshot = "The power plan needs its snapshot: the engine makes and undoes it as a recording handler.";

    /// <summary>Why undo leaves a plan its change didn't make.</summary>
    internal const string MadeSince = "Made again since, by a later run or outside Zeroframe; left as it is.";

    public override string Describe(PowerPlanOp op) => $"Power plan \"{op.Name}\" ({op.Scheme}), based on {op.BaseScheme}"
        + (op.KeepTimeouts ? ", with the active plan's screen and sleep timeouts" : "");

    public override OpEvaluation Evaluate(PowerPlanOp op)
    {
        if (Platform.Power.SchemeExists(op.Scheme))
            return OpEvaluation.Of(true, "exists", "exists");
        if (Base(op) is not { } source)
            return OpEvaluation.NotApplicable("Base plan is missing");
        return OpEvaluation.Of(false, "missing", "exists", source == op.BaseScheme ? null : "Based on Balanced; this PC has no High Performance plan");
    }

    /// <summary>The token is chosen here, journaled before the plan is made with it.</summary>
    public override PowerPlanSnapshot Capture(PowerPlanOp op) =>
        new(Platform.Power.SchemeExists(op.Scheme), Platform.Power.GetActive(), PowerSchemes.NewToken());

    public override void Apply(PowerPlanOp op) => throw new InvalidOperationException(NeedsSnapshot);

    public override void Restore(PowerPlanOp op, PowerPlanSnapshot snapshot) => throw new InvalidOperationException(NeedsSnapshot);

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured)
    {
        Make((PowerPlanOp)operation, Read(captured).Token);
        return new AppliedChange(captured, RestartNeeded: false);
    }

    /// <summary>DriftGuard makes a deleted plan again with the token of the change in effect, whose undo then deletes it.</summary>
    void IReplayableHandler.Replay(Operation operation, JsonNode? snapshot) => Make((PowerPlanOp)operation, Read(snapshot).Token);

    /// <param name="token">Null for a change journaled before tokens, made again as that version made it.</param>
    private void Make(PowerPlanOp op, string? token)
    {
        var active = Platform.Power.GetActive();
        Platform.Power.DuplicateScheme(Base(op) ?? throw new InvalidOperationException("Base plan is missing."), op.Scheme, op.Name,
            token is null ? null : PowerSchemes.Description(token));
        if (op.KeepTimeouts)
            KeepTimeouts(active, op.Scheme);
    }

    // High performance never sleeps on AC, so a copy of it would change when the PC sleeps and the screen turns off, not
    // only how it performs. The timeouts aren't targets: nothing checks them again, and the user changes them in Settings.
    // A plan made from scratch isn't active yet, so no reactivation is needed.
    private void KeepTimeouts(Guid from, Guid to)
    {
        foreach (var (subgroup, setting) in PowerSettings.Timeouts)
        {
            foreach (var ac in new[] { true, false })
            {
                try
                {
                    if (Platform.Power.Read(from, subgroup, setting, ac) is { } value)
                        Platform.Power.Write(to, subgroup, setting, ac, value);
                }
                catch (PowerSettingMissingException)
                {
                    // Hibernate after, say, on a PC without hibernation: the copy keeps its base's value.
                }
            }
        }
    }

    // Many laptops (Modern Standby) only have Balanced; the tweak's own settings still apply on top of it.
    private Guid? Base(PowerPlanOp op) =>
        Platform.Power.SchemeExists(op.BaseScheme) ? op.BaseScheme
        : Platform.Power.SchemeExists(PowerSchemes.Balanced) ? PowerSchemes.Balanced
        : null;

    RestoreOutcome IRecordingHandler.Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
    {
        var op = (PowerPlanOp)operation;
        var s = Read(snapshot);
        if (s.Existed || !Platform.Power.SchemeExists(op.Scheme))
            return new RestoreOutcome();
        // The plan there now isn't the one this change made: that one was deleted, and another run (whose undo deletes this
        // one) or something outside Zeroframe made it again.
        if (PowerSchemes.TokenOf(Platform.Power.ReadDescription(op.Scheme)) != s.Token)
            return new RestoreOutcome(Kept: MadeSince);
        // Windows refuses to delete the active plan: back to the one the user had (High performance or an OEM plan, say),
        // or Balanced when that is gone or the journal is older than ActiveBefore.
        if (Platform.Power.GetActive() == op.Scheme)
            Platform.Power.SetActive(s.ActiveBefore is { } before && before != op.Scheme && Platform.Power.SchemeExists(before)
                ? before
                : PowerSchemes.Balanced);
        Platform.Power.DeleteScheme(op.Scheme);
        return new RestoreOutcome();
    }

    private static PowerPlanSnapshot Read(JsonNode? snapshot) =>
        snapshot.Deserialize<PowerPlanSnapshot>(ZeroframeJson.Options)
        ?? throw new InvalidOperationException("The power plan's journal entry has no snapshot.");
}

/// <param name="Ac">The AC value before, captured only when the operation sets AC.</param>
/// <param name="Dc">The DC value before, captured only when the operation sets DC (journals before one-sided operations hold it either way).</param>
/// <param name="Plan">
/// The token of the plan the change was made in (<see cref="PowerSchemes.TokenOf"/>); null for a plan without one, and in
/// journals written before it was kept, whose changes were all made in such a plan.
/// </param>
public sealed record PowerSettingSnapshot(uint? Ac, uint? Dc, string? Plan = null);

public sealed class PowerSettingHandler(PlatformContext platform) : OperationHandler<PowerSettingOp, PowerSettingSnapshot>(platform)
{
    public override string Describe(PowerSettingOp op) => $"Power setting {op.Label}: {Text(op.Ac, op.Dc)}";

    // A setting the PC lacks leaves the rest of the plan to apply. Only Evaluate maps it: the engine evaluates each change
    // again right before making it, and a skip from Capture after the plan's own change was journaled would be a failure
    // that rolls the plan back.
    public override OpEvaluation Evaluate(PowerSettingOp op)
    {
        try
        {
            var ac = op.Ac is null ? null : Platform.Power.Read(op.Scheme, op.Subgroup, op.Setting, ac: true);
            var dc = op.Dc is null ? null : Platform.Power.Read(op.Scheme, op.Subgroup, op.Setting, ac: false);
            if (op.Ac is not null && ac is null || op.Dc is not null && dc is null)
                return OpEvaluation.Of(false, "plan missing", Text(op.Ac, op.Dc));
            return OpEvaluation.Of(ac == op.Ac && dc == op.Dc, Text(ac, dc), Text(op.Ac, op.Dc));
        }
        catch (PowerSettingMissingException)
        {
            return OpEvaluation.NotApplicable("This PC doesn't have this setting");
        }
    }

    public override PowerSettingSnapshot Capture(PowerSettingOp op) => !Platform.Power.SchemeExists(op.Scheme)
        ? throw PowerSchemes.Missing(op.Scheme)
        : new(op.Ac is null ? null : Platform.Power.Read(op.Scheme, op.Subgroup, op.Setting, ac: true),
            op.Dc is null ? null : Platform.Power.Read(op.Scheme, op.Subgroup, op.Setting, ac: false), PlanToken(op.Scheme));

    public override void Apply(PowerSettingOp op)
    {
        if (op.Ac is { } ac)
            Platform.Power.Write(op.Scheme, op.Subgroup, op.Setting, ac: true, ac);
        if (op.Dc is { } dc)
            Platform.Power.Write(op.Scheme, op.Subgroup, op.Setting, ac: false, dc);
        Reactivate(op.Scheme);
    }

    // Only the sides the operation set: the other may have changed since, and isn't this change's to put back.
    public override void Restore(PowerSettingOp op, PowerSettingSnapshot snapshot)
    {
        // Made in a plan deleted since: the one there now is another run's, which keeps its own values.
        if (!Platform.Power.SchemeExists(op.Scheme) || PlanToken(op.Scheme) != snapshot.Plan)
            return;
        if (op.Ac is not null && snapshot.Ac is { } ac)
            Platform.Power.Write(op.Scheme, op.Subgroup, op.Setting, ac: true, ac);
        if (op.Dc is not null && snapshot.Dc is { } dc)
            Platform.Power.Write(op.Scheme, op.Subgroup, op.Setting, ac: false, dc);
        Reactivate(op.Scheme);
    }

    // A description Windows won't read counts as none, as before tokens: the setting still changes and undoes.
    private string? PlanToken(Guid scheme)
    {
        try
        {
            return PowerSchemes.TokenOf(Platform.Power.ReadDescription(scheme));
        }
        catch (Exception e) when (e is Win32Exception or UnauthorizedAccessException)
        {
            return null;
        }
    }

    // Writes to the active scheme take effect only after it is set active again.
    private void Reactivate(Guid scheme)
    {
        if (Platform.Power.GetActive() == scheme)
            Platform.Power.SetActive(scheme);
    }

    private static string Text(uint? ac, uint? dc) =>
        string.Join(", ", new[] { ("AC", ac), ("DC", dc) }.Where(v => v.Item2 is not null).Select(v => $"{v.Item1} {v.Item2}"));
}

public sealed record PowerActiveSnapshot(Guid Previous);

public sealed class PowerActiveHandler(PlatformContext platform) : OperationHandler<PowerActiveOp, PowerActiveSnapshot>(platform)
{
    public override string Describe(PowerActiveOp op) => $"Active power plan: {op.Scheme}";

    public override OpEvaluation Evaluate(PowerActiveOp op)
    {
        var active = Platform.Power.GetActive();
        return OpEvaluation.Of(active == op.Scheme, active.ToString(), op.Scheme.ToString());
    }

    public override PowerActiveSnapshot Capture(PowerActiveOp op) =>
        Platform.Power.SchemeExists(op.Scheme) ? new(Platform.Power.GetActive()) : throw PowerSchemes.Missing(op.Scheme);

    public override void Apply(PowerActiveOp op) => Platform.Power.SetActive(op.Scheme);

    // Only while the plan is still active: a plan the user picked since is their choice, not Zeroframe's to undo.
    public override void Restore(PowerActiveOp op, PowerActiveSnapshot snapshot)
    {
        if (Platform.Power.GetActive() != op.Scheme)
            return;
        if (Platform.Power.SchemeExists(snapshot.Previous))
            Platform.Power.SetActive(snapshot.Previous);
        else
            Platform.Power.SetActive(PowerSchemes.Balanced);
    }
}

public sealed record HibernationSnapshot(bool Enabled);

public sealed class HibernationHandler(PlatformContext platform) : OperationHandler<HibernationOp, HibernationSnapshot>(platform)
{
    public override string Describe(HibernationOp op) => $"Hibernation {OnOff(op.Enabled)}";

    public override OpEvaluation Evaluate(HibernationOp op)
    {
        var enabled = Platform.Power.HibernationEnabled();
        return OpEvaluation.Of(enabled == op.Enabled, OnOff(enabled), OnOff(op.Enabled));
    }

    public override HibernationSnapshot Capture(HibernationOp op) => new(Platform.Power.HibernationEnabled());

    public override void Apply(HibernationOp op) => Platform.Power.SetHibernation(op.Enabled);

    // Already as it was needs no powercfg run, which would recreate or delete the hibernation file again.
    public override void Restore(HibernationOp op, HibernationSnapshot snapshot)
    {
        if (Platform.Power.HibernationEnabled() != snapshot.Enabled)
            Platform.Power.SetHibernation(snapshot.Enabled);
    }

    private static string OnOff(bool enabled) => enabled ? "on" : "off";
}
