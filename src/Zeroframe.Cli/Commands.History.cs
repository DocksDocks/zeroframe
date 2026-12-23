using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Cli;

internal static partial class Commands
{
    private static int History(CommandLine line, Session? session)
    {
        line.Allow();
        var s = SessionOrDefault(session);
        var batches = new SqliteJournalStore(s.Database).List();
        if (batches.Count == 0)
        {
            Console.WriteLine("No changes yet.");
            return 0;
        }
        foreach (var b in batches)
        {
            Console.WriteLine($"  {b.Id}  {b.CreatedAt.ToLocalTime():yyyy-MM-dd HH:mm}  {b.Entries,4} changes, {b.Active,4} in effect"
                + (b.Failed > 0 ? $", {b.Failed} failed" : "")
                + (b.RestorePoint is null ? "" : "  [restore point]"));
            // What the batch's registry changes replaced, as a .reg file, while the batch is in effect, and after a full undo
            // when it holds what undo couldn't put back exactly; undo never reads it.
            if (s.Backups.Find(b.Id, RegistryBackup.FileName) is { } backup)
                Console.WriteLine($"      Registry backup: {backup}");
        }
        return 0;
    }

    private static int Revert(CommandLine line, Session? session)
    {
        line.Allow("all", "tweak", "yes");
        var all = line.Has("all");
        if (all)
            line.ExpectPositional(0, "revert --all [--tweak a,b]");
        else
            line.ExpectPositional(1, "revert <batch> [--tweak a,b]");
        var s = SessionOrDefault(session);
        var store = new SqliteJournalStore(s.Database);
        var only = line.Values("tweak") is { Count: > 0 } tweaks ? tweaks.ToHashSet(StringComparer.Ordinal) : null;

        // Retain the complete active set, including unreadable batches, before asking the user.
        var ids = all ? store.List().Where(b => b.Active > 0).Select(b => b.Id).ToList() : [line.Positional[0]];
        var confirmed = new Dictionary<string, int?>(StringComparer.Ordinal);
        var batches = new List<JournalBatch>();
        var unreadable = new List<string>();
        foreach (var id in ids)
        {
            JournalBatch? batch;
            try
            {
                batch = store.Load(id);
            }
            catch (Exception e) when (all && e is JsonException or NotSupportedException or InvalidDataException)
            {
                confirmed.Add(id, null);
                unreadable.Add(id);
                continue;
            }
            if (batch is null)
            {
                if (!all)
                    throw new UsageException($"No batch \"{id}\". See \"zeroframe history\".");
                continue;
            }
            // A game session's batch or the pause test's, named by hand: they undo themselves.
            if (TweakEngine.RevertRefusal(batch) is { } refusal)
            {
                Console.Error.WriteLine(refusal);
                return 1;
            }
            var lastEntry = LastEntry(batch);
            if (lastEntry < -1)
                throw new UsageException($"Batch \"{id}\" has an invalid journal extent. Nothing changed.");
            confirmed.Add(id, lastEntry);
            batches.Add(batch);
        }
        var targeted = new List<JournalEntry>();
        foreach (var batch in batches)
        {
            IReadOnlyList<string> dependents = only is null ? [] : TweakEngine.DependentUndoIds(s.Catalog, batch, only);
            targeted.AddRange(UndoTargets(batch, only, dependents));
            foreach (var id in dependents)
                Console.WriteLine($"  Also undo: {UndoTitle(batch, id, s.Catalog)}");
        }
        PrintUnreadable(unreadable);
        if (targeted.Count == 0)
        {
            Console.WriteLine("Nothing to undo.");
            return unreadable.Count == 0 ? 0 : 3;
        }
        var explorer = targeted.Any(e => ExplorerRestart.ReadAtStart(e.Operation));
        // A security driver the install checked stays: the one before it has the flaw.
        var stays = targeted.Where(DriverUpdateHandler.StaysOnUndo).Select(e => DriverUpdates.Find(((DriverUpdateOp)e.Operation).Driver)!.Name)
            .Distinct(StringComparer.Ordinal);
        Console.WriteLine($"Undo {targeted.Count} changes?" + string.Concat(stays.Select(name => $" The {name} stays installed."))
            + (explorer ? " Explorer restarts after." : ""));
        if (!Confirm("Continue?", line))
        {
            Console.WriteLine("Nothing changed.");
            return 0;
        }

        using var hold = all
            ? LeaseHold.RevertAll(s.Database, Session.LeaseHolder)
            : LeaseHold.Revert(s.Database, Session.LeaseHolder, targeted);
        var engine = s.Engine(hold);
        // Validate every current batch before the first restore. In --all, checking only the earlier IDs could restore an
        // old snapshot over a newer, unconfirmed batch. Already-undone or absent batches safely shrink the target.
        var currentIds = all ? store.List().Where(b => b.Active > 0).Select(b => b.Id).ToList() : ids;
        batches.Clear();
        unreadable.Clear();
        foreach (var id in currentIds)
        {
            if (!confirmed.TryGetValue(id, out var lastEntry))
                return ChangedUndoScope();
            JournalBatch? batch;
            try
            {
                batch = store.Load(id);
            }
            catch (Exception e) when (e is JsonException or NotSupportedException or InvalidDataException)
            {
                if (lastEntry is not null)
                    return ChangedUndoScope();
                unreadable.Add(id);
                continue;
            }
            if (batch is null)
                continue;
            if (lastEntry is null || LastEntry(batch) != lastEntry)
                return ChangedUndoScope();
            if (TweakEngine.RevertRefusal(batch) is { } refusal)
            {
                Console.Error.WriteLine(refusal);
                return 1;
            }
            batches.Add(batch);
        }
        if (!batches.Any(b => UndoTargets(b, only, engine.DependentUndoIds(b, only)).Any()))
        {
            PrintUnreadable(unreadable);
            Console.WriteLine("Nothing left to undo: it was undone meanwhile.");
            return unreadable.Count == 0 ? 0 : 3;
        }
        var revertOptions = new RevertOptions { TweakIds = only, RunId = all ? Guid.NewGuid().ToString("N") : null };
        var restored = 0;
        var errors = new List<string>();
        var kept = new List<string>();
        var otherAccounts = new List<string>();
        var succeededDependents = new List<string>();
        var failedDependents = new List<string>();
        var restartExplorer = false;
        var restartWindows = false;
        foreach (var batch in batches)
        {
            Console.WriteLine($"Batch {batch.Id}");
            var result = engine.Revert(batch, revertOptions, PrintEngineLine);
            restored += result.Restored;
            errors.AddRange(result.Errors.Select(hold.ExplainUndo));
            kept.AddRange(result.Kept);
            otherAccounts.AddRange(result.OtherAccounts.Select(c => c.Text));
            succeededDependents.AddRange(result.SucceededDependents.Select(id => UndoTitle(batch, id, s.Catalog)));
            failedDependents.AddRange(result.FailedDependents.Select(id => UndoTitle(batch, id, s.Catalog)));
            restartExplorer |= result.RestartExplorer;
            restartWindows |= result.RebootNeeded;
        }
        Console.WriteLine();
        Console.WriteLine($"Restored {restored} changes.");
        foreach (var title in succeededDependents)
            Console.WriteLine($"  Dependent undo completed: {title}");
        foreach (var title in failedDependents)
            Console.WriteLine($"  Dependent still needs undo: {title}");
        foreach (var k in kept)
            Console.WriteLine($"  Kept: {k}");
        // Still in effect, for another account to undo: running this again won't help.
        foreach (var change in otherAccounts)
            Console.WriteLine($"  Left: {change}");
        foreach (var error in errors)
            Console.WriteLine($"  Failed: {NvidiaAudit.Printable(error)}");
        PrintUnreadable(unreadable);
        if (errors.Count > 0)
            Console.WriteLine("Run the same command again to retry the failed ones.");
        if (restartWindows)
            Console.WriteLine("Restart Windows to finish.");
        RestartExplorer(s, restartExplorer);
        return errors.Count == 0 && otherAccounts.Count == 0 && unreadable.Count == 0 ? 0 : 3;
    }

    private static int LastEntry(JournalBatch batch) => batch.Entries.Select(e => e.Seq).DefaultIfEmpty(-1).Max();

    private static IEnumerable<JournalEntry> UndoTargets(JournalBatch batch, IReadOnlySet<string>? only, IReadOnlyList<string> dependents) =>
        batch.Entries.Where(e => e.NeedsUndo && (only is null || only.Contains(e.TweakId) || dependents.Contains(e.TweakId)));

    private static string UndoTitle(JournalBatch batch, string id, TweakCatalog catalog) =>
        catalog.Find(id) is { } tweak
            ? AppPackages.Named(tweak, batch.Entries.Where(e => e.TweakId == id).Select(AppPackages.RemovedName).FirstOrDefault(n => n is not null)).Title
            : batch.Entries.First(e => e.TweakId == id).Description;

    private static int ChangedUndoScope()
    {
        Console.Error.WriteLine("The undo history changed while confirmation waited. Refresh with \"zeroframe history\" and run the command again.");
        return 1;
    }
}
