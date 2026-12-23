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
            CliOutput.Out.WriteLine("No changes yet.");
            return 0;
        }
        foreach (var b in batches)
        {
            CliOutput.Out.WriteLine($"  {b.Id}  {b.CreatedAt.ToLocalTime():yyyy-MM-dd HH:mm}  {b.Entries,4} changes, {b.Active,4} in effect"
                + (b.Failed > 0 ? $", {b.Failed} failed" : "")
                + (b.RestorePoint is null ? "" : "  [restore point]"));
            // What the batch's registry changes replaced, as a .reg file, while the batch is in effect, and after a full undo
            // when it holds what undo couldn't put back exactly; undo never reads it.
            if (s.Backups.Find(b.Id, RegistryBackup.FileName) is { } backup)
                CliOutput.Out.WriteLine($"      Registry backup: {backup}");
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
                CliOutput.Error.WriteLine(refusal);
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
                CliOutput.Out.WriteLine($"  Also undo: {UndoTitle(batch, id, s.Catalog)}");
        }
        PrintUnreadable(unreadable);
        if (targeted.Count == 0)
        {
            CliOutput.Out.WriteLine("Nothing to undo.");
            return unreadable.Count == 0 ? 0 : 3;
        }
        var explorer = targeted.Any(e => ExplorerRestart.ReadAtStart(e.Operation));
        // A security driver the install checked stays: the one before it has the flaw.
        var stays = targeted.Where(DriverUpdateHandler.StaysOnUndo).Select(e => DriverUpdates.Find(((DriverUpdateOp)e.Operation).Driver)!.Name)
            .Distinct(StringComparer.Ordinal);
        CliOutput.Out.WriteLine($"Undo {targeted.Count} changes?" + string.Concat(stays.Select(name => $" The {name} stays installed."))
            + (explorer ? " Explorer restarts after." : ""));
        if (!Confirm("Continue?", line))
        {
            CliOutput.Out.WriteLine("Nothing changed.");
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
                CliOutput.Error.WriteLine(refusal);
                return 1;
            }
            batches.Add(batch);
        }
        if (!batches.Any(b => UndoTargets(b, only, engine.DependentUndoIds(b, only)).Any()))
        {
            PrintUnreadable(unreadable);
            CliOutput.Out.WriteLine("Nothing left to undo: it was undone meanwhile.");
            return unreadable.Count == 0 ? 0 : 3;
        }
        var revertOptions = new RevertOptions { TweakIds = only, RunId = all ? Guid.NewGuid().ToString("N") : null };
        var restored = 0;
        var errors = new List<string>();
        var kept = new List<string>();
        var otherAccounts = new List<string>();
        var succeededDependents = new List<string>();
        var failedDependents = new List<string>();
        var leftOut = new List<LeftOutTweakInfo>();
        var leftOutIds = new HashSet<string>(AppPackages.IdComparer);
        var restartExplorer = false;
        var restartWindows = false;
        var allElsewhere = new HashSet<string>(AppPackages.IdComparer);
        var targetedInBatches = new List<string>();
        var targetedInBatchesSet = new HashSet<string>(AppPackages.IdComparer);
        var combinedEntries = new List<JournalEntry>();
        foreach (var batch in batches)
        {
            CliOutput.Out.WriteLine($"Batch {batch.Id}");
            var undoneBefore = RevertSelection.Undone(batch);
            var result = engine.Revert(batch, revertOptions, PrintEngineLine);
            var elsewhere = RevertSelection.Elsewhere(result);
            var batchTweaks = RevertSelection.BatchTweaks(batch);
            if (only is not null)
            {
                allElsewhere.UnionWith(elsewhere);
                var matchedAny = false;
                foreach (var id in only)
                {
                    if (!batchTweaks.Contains(id))
                        continue;
                    matchedAny = true;
                    if (targetedInBatchesSet.Add(id))
                        targetedInBatches.Add(id);
                }
                if (matchedAny)
                    combinedEntries.AddRange(batch.Entries);
            }
            else
            {
                if (!all && batchTweaks.Count == 1)
                {
                    var toLeaveOut = batchTweaks.Where(id => !elsewhere.Contains(id)).ToList();
                    if (toLeaveOut.Count > 0)
                    {
                        foreach (var item in RevertSelection.LeaveOut(s.Catalog, s.Settings, toLeaveOut, batch))
                        {
                            if (leftOutIds.Add(item.Id))
                                leftOut.Add(item);
                        }
                    }
                }
                RevertSelection.TakeBack(s.Catalog, store, s.Settings, batch, undoneBefore, elsewhere);
            }
            restored += result.Restored;
            errors.AddRange(result.Errors.Select(hold.ExplainUndo));
            kept.AddRange(result.Kept);
            otherAccounts.AddRange(result.OtherAccounts.Select(c => c.Text));
            succeededDependents.AddRange(result.SucceededDependents.Select(id => UndoTitle(batch, id, s.Catalog)));
            failedDependents.AddRange(result.FailedDependents.Select(id => UndoTitle(batch, id, s.Catalog)));
            restartExplorer |= result.RestartExplorer;
            restartWindows |= result.RebootNeeded;
        }
        if (only is not null && batches.Count > 0)
        {
            var toLeaveOut = targetedInBatches.Where(id => !allElsewhere.Contains(id)).ToList();
            if (toLeaveOut.Count > 0)
            {
                var combinedBatch = new JournalBatch
                {
                    Id = batches[0].Id,
                    CreatedAt = batches[0].CreatedAt,
                    Machine = batches[0].Machine,
                    User = batches[0].User,
                    UserSid = batches[0].UserSid,
                    Kind = batches[0].Kind,
                    SessionId = batches[0].SessionId,
                    RestorePoint = batches[0].RestorePoint,
                    Selection = batches[0].Selection,
                    Entries = combinedEntries,
                };
                foreach (var item in RevertSelection.LeaveOut(s.Catalog, s.Settings, toLeaveOut, combinedBatch))
                {
                    if (leftOutIds.Add(item.Id))
                        leftOut.Add(item);
                }
            }
        }
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"Restored {restored} changes.");
        foreach (var title in succeededDependents)
            CliOutput.Out.WriteLine($"  Dependent undo completed: {title}");
        foreach (var title in failedDependents)
            CliOutput.Out.WriteLine($"  Dependent still needs undo: {title}");
        foreach (var item in leftOut)
        {
            CliOutput.Out.WriteLine(item.BackWith is { } backWith
                ? $"  Left out of setup: {item.Title} (comes back with zeroframe select --include {backWith})"
                : $"  Left out of setup: {item.Title} (re-add with zeroframe select --include {item.Id})");
        }
        foreach (var k in kept)
            CliOutput.Out.WriteLine($"  Kept: {k}");
        // Still in effect, for another account to undo: running this again won't help.
        foreach (var change in otherAccounts)
            CliOutput.Out.WriteLine($"  Left: {change}");
        foreach (var error in errors)
            CliOutput.Out.WriteLine($"  Failed: {NvidiaAudit.Printable(error)}");
        PrintUnreadable(unreadable);
        if (errors.Count > 0)
            CliOutput.Out.WriteLine("Run the same command again to retry the failed ones.");
        if (restartWindows)
            CliOutput.Out.WriteLine("Restart Windows to finish.");
        RestartExplorer(s, restartExplorer);
        return errors.Count == 0 && otherAccounts.Count == 0 && unreadable.Count == 0 ? 0 : 3;
    }

    private static int LastEntry(JournalBatch batch) => batch.Entries.Select(e => e.Seq).DefaultIfEmpty(-1).Max();

    private static IEnumerable<JournalEntry> UndoTargets(JournalBatch batch, IReadOnlySet<string>? only, IReadOnlyList<string> dependents) =>
        batch.Entries.Where(e => e.NeedsUndo && (only is null || only.Contains(e.TweakId) || dependents.Contains(e.TweakId)));

    private static string UndoTitle(JournalBatch batch, string id, TweakCatalog catalog) =>
        catalog.Find(id) is { } tweak
            ? RevertSelection.Title(catalog, tweak, batch.Entries)
            : batch.Entries.First(e => e.TweakId == id).Description;

    private static int ChangedUndoScope()
    {
        CliOutput.Error.WriteLine("The undo history changed while confirmation waited. Refresh with \"zeroframe history\" and run the command again.");
        return 1;
    }
}
