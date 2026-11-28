using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Id">The monitor's stable identity (<see cref="ActiveDisplay.Id"/>).</param>
/// <param name="Width">The resolution the rate went with.</param>
/// <param name="Hz">The rate before the change, in whole hertz.</param>
/// <param name="TargetHz">The rate chosen at capture, or zero in undo entries from before it was recorded.</param>
public sealed record DisplayRefreshState(string Id, string Name, uint Width, uint Height, uint Hz, uint TargetHz = 0);

/// <param name="Displays">The monitors the change switched.</param>
public sealed record DisplayRefreshSnapshot(DisplayRefreshState[] Displays);

/// <summary>
/// Every monitor on the desktop at the highest rate its driver lists at its current resolution. Virtual displays and
/// mirrored outputs and monitors at the hardware's default rate are left alone.
/// </summary>
public sealed class DisplayRefreshHandler(PlatformContext platform) : OperationHandler<DisplayRefreshOp, DisplayRefreshSnapshot>(platform), IRecordingHandler
{
    private const string SettingsPath = "Settings > System > Display > Advanced display";

    public override string Describe(DisplayRefreshOp op) => "Every independent monitor at the highest refresh rate it offers at its resolution";

    public override OpEvaluation Evaluate(DisplayRefreshOp op)
    {
        var monitors = Platform.Displays.List().Where(d => !d.Virtual).ToList();
        var defaults = monitors.Where(d => d.Hz <= 1).Select(d => d.Name).ToList();
        var note = defaults.Count == 0 ? null : $"Left alone at the hardware's default rate: {string.Join(", ", defaults)}";
        var rated = monitors.Where(d => d.Hz > 1).ToList();
        if (rated.Count == 0)
            return OpEvaluation.NotApplicable(note ?? "No monitor on the desktop");
        var current = string.Join(", ", rated.Select(d => $"{d.Name}: {d.Hz} Hz"));
        var target = string.Join(", ", rated.Select(d => $"{d.Name}: {Math.Max(Top(d), d.Hz)} Hz"));
        var satisfied = rated.All(d => Top(d) <= d.Hz);
        if (!satisfied && Running(op) is { } running)
            note = note is null ? $"Close {running} before applying." : $"{note}. Close {running} before applying.";
        return OpEvaluation.Of(satisfied, current, target, note);
    }

    public override DisplayRefreshSnapshot Capture(DisplayRefreshOp op)
    {
        // Refused here, before the engine journals the change, a running game leaves nothing to undo.
        RequireClosed(op);
        return new(Targets().Select(d => new DisplayRefreshState(d.Id, d.Name, d.Width, d.Height, d.Hz, Top(d))).ToArray());
    }

    public override void Apply(DisplayRefreshOp op) =>
        throw new InvalidOperationException("Changing refresh rates needs the journaled display snapshot.");

    AppliedChange IRecordingHandler.Apply(Operation operation, JsonNode? captured)
    {
        var op = (DisplayRefreshOp)operation;
        var snapshot = Read(captured);
        var attempted = new List<DisplayRefreshState>();
        try
        {
            RequireClosed(op);
            foreach (var state in snapshot.Displays)
            {
                // Find the captured monitor again right before its write: a GDI name may have been reassigned.
                var display = Platform.Displays.List().SingleOrDefault(d => d.Id.Equals(state.Id, StringComparison.OrdinalIgnoreCase));
                if (display is null || display.Virtual || display.Width != state.Width || display.Height != state.Height || display.Hz != state.Hz)
                    throw new InvalidOperationException($"{state.Name}'s display mode changed before apply. Check the current mode and retry.");
                if (Guardrails.RefreshRateProblem(display, state.Hz) is not null)
                    throw new InvalidOperationException($"{state.Name}'s previous rate cannot be restored. Check the current mode and retry.");
                if (Guardrails.RefreshRateProblem(display, state.TargetHz) is { } problem)
                    throw new InvalidOperationException(problem);
                RequireClosed(op);
                attempted.Add(state);
                Platform.Displays.SetRefreshRate(display, state.TargetHz);
            }
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            // A failed write might have changed the display. Don't undo targets we didn't get to.
            throw new RecordedFailureException(error.Message,
                JsonSerializer.SerializeToNode(new DisplayRefreshSnapshot(attempted.ToArray()), ZeroframeJson.Options));
        }
        return new AppliedChange(captured, RestartNeeded: false);
    }

    RestoreOutcome IRecordingHandler.Restore(Operation operation, JsonNode? snapshot, RestoreCheckpoint checkpoint)
    {
        Restore((DisplayRefreshOp)operation, Read(snapshot));
        return new RestoreOutcome();
    }

    private static DisplayRefreshSnapshot Read(JsonNode? snapshot) =>
        snapshot.Deserialize<DisplayRefreshSnapshot>(ZeroframeJson.Options)
            ?? throw new InvalidOperationException("The refresh rate change has no display snapshot.");

    public override void Restore(DisplayRefreshOp op, DisplayRefreshSnapshot snapshot)
    {
        var skipped = new List<string>();
        string? closeFirst = null;
        foreach (var state in snapshot.Displays)
        {
            // The old rate goes back only with the resolution it went with, and only when the driver still lists it.
            var display = Platform.Displays.List().FirstOrDefault(d => d.Id.Equals(state.Id, StringComparison.OrdinalIgnoreCase));
            if (display is null || display.Virtual)
                skipped.Add($"{state.Name} isn't connected: connect it and undo again.");
            else if (display.Width != state.Width || display.Height != state.Height)
                skipped.Add($"{state.Name} runs at {display.Width}x{display.Height} now, not {state.Width}x{state.Height}: switch back and undo again.");
            // A monitor already back at its rate needs no mode change, so it doesn't wait for the game either.
            else if (display.Hz == state.Hz)
                continue;
            else if (Guardrails.RefreshRateProblem(display, state.Hz) is not null)
                skipped.Add($"{state.Name} doesn't offer {state.Hz} Hz at {state.Width}x{state.Height} any more: pick a rate in {SettingsPath}.");
            // Said once, with what the other monitors need, so one undo tells the user everything.
            else if (Running(op) is { } running)
                closeFirst ??= CloseFirst(running);
            else
            {
                try
                {
                    Platform.Displays.SetRefreshRate(display, state.Hz);
                }
                catch (Exception error) when (error is not OutOfMemoryException)
                {
                    skipped.Add(error.Message);
                }
            }
        }
        if (closeFirst is not null)
            skipped.Insert(0, closeFirst);
        // The others are back; the engine keeps this change for a later undo.
        if (skipped.Count > 0)
            throw new InvalidOperationException(string.Join(" ", skipped));
    }

    private string? Running(DisplayRefreshOp op) => op.RequiresClosed.FirstOrDefault(Platform.Processes.IsRunning);

    private void RequireClosed(DisplayRefreshOp op)
    {
        if (Running(op) is { } running)
            throw new InvalidOperationException(CloseFirst(running));
    }

    private static string CloseFirst(string running) => $"Close {running} first: the display mode would change under it.";

    private static uint Top(ActiveDisplay display) => display.Rates.Count == 0 ? display.Hz : display.Rates.Max();

    private List<ActiveDisplay> Targets() =>
        Platform.Displays.List().Where(d => !d.Virtual && d.Hz > 1 && Top(d) > d.Hz).ToList();
}
