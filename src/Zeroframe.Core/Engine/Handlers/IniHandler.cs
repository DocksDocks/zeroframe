using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Previous">File → the key's value before; null when the key was absent.</param>
public sealed record IniSnapshot(Dictionary<string, string?> Previous);

/// <summary>
/// One key in every matching .ini file (a game keeps one config folder per account). No copy of the file is kept: the
/// snapshot holds each file's old value of the key, the only line a change touches, and a copy put back on undo would
/// also wipe what the game wrote to the file since.
/// </summary>
public sealed class IniHandler(PlatformContext platform) : OperationHandler<IniOp, IniSnapshot>(platform)
{
    // The last three path parts tell a shared file (Config\WindowsClient\x.ini) from per-account ones (*\WindowsClient\x.ini).
    public override string Describe(IniOp op) => $"{op.Key}={op.Value} in {string.Join('\\', op.Path.Split('\\').TakeLast(3))}";

    public override OpEvaluation Evaluate(IniOp op)
    {
        var files = Platform.Ini.Find(op.Path);
        if (files.Count == 0)
            return OpEvaluation.NotApplicable("No settings file found");
        var values = files.Select(f => Platform.Ini.Get(f, op.Section, op.Key)).ToList();
        var satisfied = values.All(v => Matches(v, op.Value));
        var current = string.Join(", ", values.Select(v => v ?? "(unset)").Distinct(StringComparer.OrdinalIgnoreCase));
        var note = files.Count > 1 ? $"{files.Count} files" : null;
        if (!satisfied && Running(op) is { } running)
            note = note is null ? $"Close {running} before applying." : $"{note}. Close {running} before applying.";
        return OpEvaluation.Of(satisfied, current, op.Value, note);
    }

    public override IniSnapshot Capture(IniOp op)
    {
        // Refused here, before the engine journals the change, a running game leaves nothing to undo.
        RequireClosed(op);
        return new(Platform.Ini.Find(op.Path).ToDictionary(f => f, f => Platform.Ini.Get(f, op.Section, op.Key)));
    }

    public override void Apply(IniOp op)
    {
        RequireClosed(op);
        foreach (var file in Platform.Ini.Find(op.Path).Where(f => !Matches(Platform.Ini.Get(f, op.Section, op.Key), op.Value)))
            Platform.Ini.Set(file, op.Section, op.Key, op.Value);
    }

    public override void Restore(IniOp op, IniSnapshot snapshot)
    {
        var present = Platform.Ini.Find(op.Path).ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var (file, previous) in snapshot.Previous.Where(p => present.Contains(p.Key)))
        {
            // A file already back as it was needs no write, so it doesn't wait for the game either.
            if (Platform.Ini.Get(file, op.Section, op.Key) != previous)
            {
                RequireClosed(op);
                Platform.Ini.Set(file, op.Section, op.Key, previous);
            }
        }
    }

    private static bool Matches(string? current, string target) => string.Equals(current, target, StringComparison.OrdinalIgnoreCase);

    private string? Running(IniOp op) => op.RequiresClosed.FirstOrDefault(Platform.Processes.IsRunning);

    // A game writes its settings back when it exits, which would undo the change; its launcher is listed too.
    private void RequireClosed(IniOp op)
    {
        if (Running(op) is { } running)
            throw new InvalidOperationException($"Close {running} first: Zeroframe changes this file only while it's closed.");
    }
}
