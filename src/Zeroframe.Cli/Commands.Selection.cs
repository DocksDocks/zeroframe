using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;

namespace Zeroframe.Cli;

internal static partial class Commands
{
    private static int Select(CommandLine line, Session? session)
    {
        line.Allow("include", "exclude", "profiles", "reset");
        var s = SessionOrDefault(session);
        var saved = s.SavedSelection() ?? new Selection();
        var changing = line.Has("reset") || line.Values("include").Count + line.Values("exclude").Count + line.Values("profiles").Count > 0;
        var selection = Modify(line.Has("reset") ? new Selection() : saved, line, s);
        PrintDroppedNotes(s.Catalog, saved, selection);
        var resolved = Resolve(s.Catalog, selection);
        if (changing)
        {
            s.SaveSelection(selection);
            CliOutput.Out.WriteLine("Saved.");
        }
        PrintSelection(selection, "saved");
        CliOutput.Out.WriteLine($"  Selected:   {resolved.Tweaks.Count} tweaks"
            + (resolved.AddedDependencies.Count > 0 ? $", including {string.Join(", ", resolved.AddedDependencies)} as dependencies" : ""));
        return 0;
    }

    private static int ExportProfile(CommandLine line, Session? session)
    {
        line.Allow("yes");
        line.ExpectPositional(1, "export-profile <file>");
        var path = NewFile(line.Positional[0], line);
        var s = SessionOrDefault(session);
        // Without admin, LoadSelection falls back to the default selection, which isn't what the user wants to carry over.
        s.RequireAdmin();
        var (selection, _) = s.LoadSelection();
        // The notes say what the file leaves out: what this version has no tweak for, such as an earlier version's pick of Edge.
        Resolve(s.Catalog, selection);
        SaveFile(path, JsonSerializer.SerializeToUtf8Bytes(SelectionEditor.Clean(selection, s.Catalog), ZeroframeJson.Options), overwrite: line.Has("yes"));
        CliOutput.Out.WriteLine(NvidiaAudit.IsPrintable(path)
            ? $"Saved {path}. On another PC: zeroframe apply --profile {CommandLine.Quote(path)}"
            : $"Saved {path}. On another PC, pass this file to: zeroframe apply --profile <file>");
        return 0;
    }

    /// <summary>
    /// A profile file, in this version's terms: an older version's file reads as that version meant it. A file without a
    /// version reads as version 1, as version 1 read it, so excluding ai.recall there still keeps Recall's snapshots.
    /// </summary>
    internal static Selection ReadProfile(string path)
    {
        try
        {
            var json = JsonSerializer.Deserialize<JsonElement>(File.ReadAllText(path), ZeroframeJson.Options);
            var selection = json.Deserialize<Selection>(ZeroframeJson.Options) ?? throw new UsageException($"{path} is empty.");
            // Property names compare without case, as the serializer reads them.
            if (!json.EnumerateObject().Any(p => p.Name.Equals(nameof(Selection.Version), StringComparison.OrdinalIgnoreCase)))
                selection = selection with { Version = 1 };
            return selection.Version is >= 1 and <= Selection.CurrentVersion
                ? SelectionEditor.Upgrade(selection)
                : throw new UsageException($"{path} has profile version {selection.Version}; this Zeroframe reads versions 1 to {Selection.CurrentVersion}.");
        }
        catch (Exception e) when (e is JsonException or IOException or UnauthorizedAccessException)
        {
            throw new UsageException($"Can't read {path}: {e.Message}");
        }
    }

    private static Selection Modify(Selection selection, CommandLine line, Session session) =>
        Modify(selection, line, session.Catalog, () => session.Platform.Appx);

    /// <summary>
    /// The notes for the ids the saved selection holds that this version has no tweak for, such as an earlier version's pick
    /// of Edge, when a command puts <paramref name="saving"/> in its place: an edit (which drops them), a reset or a profile
    /// file. Saved, it drops them for good (<see cref="SelectionEditor.Clean"/>), and resolving <paramref name="saving"/>
    /// notes only its own ids, which aren't printed twice.
    /// </summary>
    private static void PrintDroppedNotes(TweakCatalog catalog, Selection saved, Selection saving)
    {
        foreach (var note in SelectionResolver.Skipped(catalog, saved).Except(SelectionResolver.Skipped(catalog, saving)))
            CliOutput.Out.WriteLine($"  Note:       {note}");
    }

    /// <summary>The tweak an id names; an app package Zeroframe keeps is refused with why, any other id it lacks as unknown.</summary>
    private static Tweak Find(TweakCatalog catalog, string id) =>
        catalog.Find(id) ?? throw new UsageException(AppPackages.Kept(id) ?? $"Unknown tweak \"{id}\". List them with \"zeroframe list\".");

    /// <param name="appx">Windows' app packages, read only when the line picks one.</param>
    internal static Selection Modify(Selection selection, CommandLine line, TweakCatalog catalog, Func<IAppx> appx)
    {
        var exclude = line.Values("exclude");
        var profiles = line.Values("profiles");
        foreach (var id in line.Values("include").Concat(exclude))
            Find(catalog, id);
        // Another app package must be one Windows lists here, and not one Zeroframe keeps; dropping one always works. A pick
        // is saved under Windows' own name, as the Apps screen names it, whatever casing it was typed in.
        string Pick(string package) =>
            AppPackages.Unpickable(appx(), package) is { } reason ? throw new UsageException(reason) : AppPackages.ListedName(appx(), package) ?? package;
        string[] include = [.. line.Values("include").Select(id => AppPackages.Package(id) is { } package ? AppPackages.Id(Pick(package)) : id)];
        foreach (var p in profiles.Where(p => !TweakCatalog.KnownProfiles.Contains(p)))
            throw new UsageException($"Unknown profile \"{p}\". Profiles: {string.Join(", ", TweakCatalog.KnownProfiles)}.");
        return SelectionEditor.Modify(selection, catalog, include, exclude, profiles);
    }

    private static ResolvedSelection Resolve(TweakCatalog catalog, Selection selection)
    {
        var resolved = SelectionResolver.Resolve(catalog, selection);
        foreach (var warning in resolved.Warnings)
            CliOutput.Out.WriteLine($"  Note:       {warning}");
        foreach (var left in resolved.LeftOut)
            CliOutput.Out.WriteLine($"  Note:       {left.Reason} To bring {left.All} back: zeroframe select --include {left.Need.Id}");
        return resolved.Errors.Count == 0
            ? resolved
            : throw new UsageException(string.Join(Environment.NewLine, resolved.Errors), resolved.Errors);
    }

    private static IReadOnlyList<LeftInEffect> Leftovers(Session session, Selection selection, out IReadOnlyList<string> unreadable) =>
        Leftovers(session, SelectionResolver.Resolve(session.Catalog, selection), out unreadable);

    // Leaving a tweak out never undoes it, so a tweak dropped from the defaults stays in effect until it is reverted.
    private static IReadOnlyList<LeftInEffect> Leftovers(Session session, ResolvedSelection resolved, out IReadOnlyList<string> unreadable) =>
        SelectionResolver.Leftovers(new SqliteJournalStore(session.Database).InEffect(out unreadable), resolved, session.Platform.Facts);

    /// <param name="profile">The selection comes from a profile file rather than the saved one setup uses.</param>
    private static void PrintLeftovers(Session session, ResolvedSelection resolved, bool profile = false)
    {
        if (!session.IsElevated)
            return;
        var left = Leftovers(session, resolved, out var unreadable);
        PrintUnreadable(unreadable);
        if (left.Count == 0)
            return;
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine(profile
            ? "Still in effect, but this profile doesn't make these changes (applying it leaves them as they are):"
            : "Still in effect, but setup no longer makes these changes (it leaves them as they are):");
        foreach (var l in left)
        {
            var title = session.Catalog.Find(l.TweakId)?.Title ?? "not in this version's catalog";
            CliOutput.Out.WriteLine($"  {l.TweakId,-42} {title}"
                + (l.Selected ? $": {Changes(l.Changes.Count)} it no longer makes"
                    : l.NoLongerApplies ? ", no longer applies to this PC"
                    : profile ? ", not in this profile" : ", not in your selection"));
            if (l.Selected)
            {
                foreach (var e in l.Changes)
                    CliOutput.Out.WriteLine($"      {e.Description}");
            }
            PrintFailedUndo(l, "      ");
        }
        CliOutput.Out.WriteLine($"  To undo them: zeroframe revert --all --tweak {string.Join(",", left.Select(l => l.TweakId))}");
        if (left.Any(l => l.Selected))
            CliOutput.Out.WriteLine("  Then run zeroframe setup: it makes the changes the selected tweaks still make again.");
    }

    private static string Changes(int count) => count == 1 ? "1 change" : $"{count} changes";
}
