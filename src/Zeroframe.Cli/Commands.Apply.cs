using System.ComponentModel;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Cli;

internal static partial class Commands
{
    private static int Plan(CommandLine line, Session? session)
    {
        line.Allow("profile", "new-users");
        var profileFile = line.Value("profile");
        var s = SessionOrDefault(session);
        var (selection, source) = profileFile is not null ? (ReadProfile(profileFile), profileFile) : s.LoadSelection();
        var resolved = Resolve(s.Catalog, selection);
        PrintSelection(selection, source);
        IReadOnlyList<Tweak> tweaks = resolved.Tweaks;
        if (profileFile is null)
        {
            // What setup would do, so the scan's fixes too; applying a profile file doesn't run them.
            CliOutput.Out.WriteLine("Scanning...");
            tweaks = [.. tweaks, .. SelectionResolver.SetupFixes(s.Catalog, selection, resolved, new Scanner(s.Platform, s.ScanSources()).RunFixes())];
        }
        var reports = Evaluate(s.ReadEngine(), tweaks, line.Has("new-users"));
        PrintPlan(reports, compact: false);
        PrintMemoryIntegrityBlockers(reports, s);
        PrintInstalls(PendingInstalls(s, reports), asking: false);
        PrintNotSelected(s.Catalog, resolved);
        // Against the plan above: with a profile file, what applying it would leave.
        PrintLeftovers(s, resolved, profile: profileFile is not null);
        return 0;
    }

    private static int Apply(CommandLine line, bool setup, Session? session)
    {
        if (setup)
            line.Allow("include", "exclude", "yes", "no-restore-point", "restart", "new-users");
        else
            line.Allow("profile", "yes", "dry-run", "no-restore-point", "new-users");
        var dryRun = line.Has("dry-run");
        var newUsers = line.Has("new-users");
        var profileFile = line.Value("profile");
        var s = SessionOrDefault(session);
        if (!dryRun)
            s.RequireAdmin();

        var (saved, source) = s.LoadSelection();
        var selection = saved;
        var save = false;
        if (setup && (line.Values("include").Count > 0 || line.Values("exclude").Count > 0))
        {
            selection = Modify(selection, line, s);
            source = "your selection with today's changes";
            save = true;
        }
        else if (profileFile is not null)
        {
            selection = ReadProfile(profileFile);
            source = profileFile;
            save = !dryRun;
        }
        if (save)
            PrintDroppedNotes(s.Catalog, saved, selection);

        var resolved = Resolve(s.Catalog, selection);
        PrintSelection(selection, source);
        var engine = s.ReadEngine();
        IReadOnlyList<Tweak> tweaks = resolved.Tweaks;
        if (setup)
        {
            // Setup also puts back the Windows defaults other tools broke, in the same batch; findings with only
            // manual steps stay with zeroframe scan.
            CliOutput.Out.WriteLine("Scanning...");
            tweaks = [.. tweaks, .. SelectionResolver.SetupFixes(s.Catalog, selection, resolved, new Scanner(s.Platform, s.ScanSources()).RunFixes())];
        }
        var all = Evaluate(engine, tweaks, newUsers);
        // As another account, the user's own settings are left out (OtherAccount): the plan and the question count the rest.
        var leftOut = s.OtherAccount is not null ? all.Where(r => r.HasWork && OtherAccount.LeavesOut(r)).ToList() : [];
        var reports = all.Except(leftOut).ToList();
        var changes = PrintPlan(reports, compact: setup);
        if (leftOut.Count > 0)
            CliOutput.Out.WriteLine($"Left out, as your own settings: {string.Join(", ", leftOut.Select(r => r.Tweak.Title))}.");
        PrintMemoryIntegrityBlockers(reports, s);
        // Also in compact mode: the question below accepts them.
        var installs = PendingInstalls(s, reports);
        PrintInstalls(installs, asking: !dryRun && !line.Has("yes"));
        // What this run leaves in effect once its selection is saved; a dry run shows what the real one would.
        PrintLeftovers(s, resolved, profile: profileFile is not null);
        if (setup)
            PrintUnanswered(s, engine, selection);
        if (dryRun)
            return 0;

        var restorePoint = !line.Has("no-restore-point");
        var restart = line.Has("restart");
        var explorer = ExplorerRestart.Needed(reports.SelectMany(r => r.Pending).Select(o => o.Operation), reports.Any(r => r.NeedsRestart));
        if (changes > 0 && !Confirm($"Apply {changes} changes?"
            + (installs.Count > 0 ? $" Installs {installs.Count} driver{(installs.Count == 1 ? "" : "s")} from Windows Update or Microsoft's Update Catalog." : "")
            + (restorePoint ? " A restore point is made first." : "")
            + (restart ? " Windows restarts after, if a change needs it." : "") + (explorer ? " Explorer restarts after." : ""), line))
        {
            CliOutput.Out.WriteLine("Nothing changed.");
            return 0;
        }
        // Before the selection is saved: a refused run changes nothing.
        using var hold = changes > 0 ? LeaseHold.Apply(s.Database, Session.LeaseHolder, tweaks) : null;
        if (save)
        {
            s.SaveSelection(selection);
            CliOutput.Out.WriteLine("Saved as your selection.");
        }
        if (hold is null)
        {
            CliOutput.Out.WriteLine(leftOut.Count > 0
                ? "Nothing to change but your own settings, which are left out."
                : "Nothing to change: everything selected is already in place.");
            return 0;
        }

        CliOutput.Out.WriteLine();
        // setup keeps the log to one line per tweak; apply also shows each change.
        Action<string> log = setup
            ? message => { if (!message.StartsWith("  ", StringComparison.Ordinal) || message.StartsWith("  Failed", StringComparison.Ordinal)) PrintEngineLine(message); }
            : PrintEngineLine;
        // Confirmed above with the plan, which lists each driver install, so they may run.
        var result = s.Engine(hold).Apply(tweaks, new ApplyOptions
        {
            CreateRestorePoint = restorePoint, NewUsers = newUsers, AllowInstalls = true,
            RunKind = setup ? ChangeRunKind.Setup : ChangeRunKind.Apply,
        }, log);
        var code = ReportApply(result, s.Catalog, hold, restart);
        RestartExplorer(s, result.RestartExplorer);
        if (setup && !result.Aborted)
            CliOutput.Out.WriteLine(result.RebootNeeded
                ? "After the restart, run zeroframe checklist to see the settings detected on this PC."
                : "Run zeroframe checklist to see the settings detected on this PC.");
        if (code == 0 && restart && result.RebootNeeded)
            return RestartWindows();
        return code;
    }

    /// <summary>
    /// The tweaks setup asks about once, because each takes a feature away: until the selection includes (remove) or
    /// excludes (keep) one, setup skips it. The app asks in its setup dialog; here the user answers with select. The ones
    /// Zeroframe suggests removing are marked, with the command that removes them, but stay skipped until it runs.
    /// </summary>
    private static void PrintUnanswered(Session session, TweakEngine engine, Selection selection)
    {
        var choices = SelectionResolver.Unanswered(session.Catalog, selection)
            .Select(t => (Tweak: t, State: engine.Evaluate(t).State))
            .Where(c => c.State != TweakState.NotApplicable)
            .ToList();
        if (choices.Count == 0)
            return;
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine("Skipped until you answer, since each takes a feature away:");
        foreach (var (tweak, state) in choices)
            CliOutput.Out.WriteLine($"  {(tweak.SuggestRemove ? "*" : " ")} {tweak.Id,-42} {tweak.Title}. You lose: {tweak.Loses}"
                + (state == TweakState.Applied ? " (gone already: keeping it won't bring it back)" : ""));
        var suggested = choices.Where(c => c.Tweak.SuggestRemove).Select(c => c.Tweak.Id).ToList();
        if (suggested.Count > 0)
            CliOutput.Out.WriteLine($"  * = Zeroframe suggests removing it. To take every suggestion: zeroframe setup --include {string.Join(",", suggested)}");
        CliOutput.Out.WriteLine("  Remove: zeroframe select --include <ids>. Keep: zeroframe select --exclude <ids>.");
        CliOutput.Out.WriteLine("  Setup takes the same --include and --exclude, and skips only what's still unanswered.");
    }

    /// <summary>Restarts Windows after a run that needs it; the run's changes are made either way.</summary>
    private static int RestartWindows()
    {
        try
        {
            WindowsRestart.Now();
            CliOutput.Out.WriteLine("Restarting Windows. Open apps are asked to close first.");
            return 0;
        }
        catch (Win32Exception e)
        {
            CliOutput.Error.WriteLine($"Windows didn't restart: {e.Message} {WindowsRestart.Advice(e)}");
            return 1;
        }
    }

    private static int Scan(CommandLine line, Session? session)
    {
        line.Allow("fix", "yes", "no-restore-point");
        var fixIds = line.Values("fix");
        var s = SessionOrDefault(session);
        // An admin command, so it opens the database first, as apply and setup do: that says when the CLI runs as another
        // account, before the fixes it leaves out.
        if (fixIds.Count > 0)
            _ = s.Database;

        CliOutput.Out.WriteLine("Scanning...");
        // This command prints each finding with its fix, then applies the fixes of this scan alone: so it also gets the fixes
        // that need that, such as the shader cache fix of a game's NVIDIA profile, which setup and the app leave to it.
        var result = new Scanner(s.Platform, s.ScanSources(), appliedAsPrinted: true).Run();
        PrintFindings(result);
        if (fixIds.Count == 0)
        {
            if (result.Findings.Any(f => f.Fix is not null))
                CliOutput.Out.WriteLine("Fix with: zeroframe scan --fix <id> (or --fix all). Each fix can be undone.");
            return 0;
        }

        var fixable = result.Findings.Where(f => f.Fix is not null).ToList();
        var chosen = fixIds.Contains("all", StringComparer.OrdinalIgnoreCase)
            ? fixable
            : fixIds.Select(id => result.Findings.FirstOrDefault(f => f.Id.Equals(id, StringComparison.OrdinalIgnoreCase)) switch
                {
                    null => throw new UsageException($"No finding \"{id}\" on this PC."),
                    { Fix: null } f => throw new UsageException($"\"{f.Id}\" has no automatic fix. Follow its steps above."),
                    var f => f,
                }).Distinct().ToList();
        if (chosen.Count == 0)
        {
            CliOutput.Out.WriteLine("Nothing Zeroframe can fix by itself.");
            return 0;
        }
        // As another account, a fix to the user's own settings is left out (OtherAccount), as apply leaves them: the question
        // counts the rest.
        var reader = s.ReadEngine();
        var leftOut = s.OtherAccount is not null
            ? chosen.Where(f => reader.Evaluate(f.Fix!) is var r && r.HasWork && OtherAccount.LeavesOut(r)).ToList()
            : [];
        if (leftOut.Count > 0)
            CliOutput.Out.WriteLine($"Left out, as your own settings: {string.Join(", ", leftOut.Select(f => f.Fix!.Title))}.");
        if (leftOut.Count == chosen.Count)
        {
            CliOutput.Out.WriteLine("Nothing to fix but your own settings, which are left out.");
            return 0;
        }

        var restorePoint = !line.Has("no-restore-point");
        if (!Confirm($"Fix {chosen.Count - leftOut.Count} findings?" + (restorePoint ? " A restore point is made first." : ""), line))
        {
            CliOutput.Out.WriteLine("Nothing changed.");
            return 0;
        }
        var tweaks = chosen.Select(f => f.Fix!).ToList();
        using var hold = LeaseHold.Apply(s.Database, Session.LeaseHolder, tweaks);
        CliOutput.Out.WriteLine();
        // The engine evaluates each fix again when the run starts, and the PC can change while the question waits.
        var skips = new Skips();
        var applied = s.Engine(hold).Apply(tweaks, new ApplyOptions
        {
            CreateRestorePoint = restorePoint, RunKind = ChangeRunKind.ScanFix, Progress = skips,
        }, PrintEngineLine);
        // A fix that the run skipped without a result of its own had nothing to do, though the scan found work for it: the PC
        // changed after the scan. A fix that was in place when the run skipped it, such as one that another tool made, needs
        // nothing more. The state is the one that the run saw: a read after the run can see another state.
        var unmade = skips.Steps.Where(step => step.State != TweakState.Applied && applied.Tweaks.All(t => t.TweakId != step.TweakId)).ToList();
        var code = ReportApply(applied, s.Catalog, hold, unmade: unmade);
        RestartExplorer(s, applied.RestartExplorer);
        return code;
    }

    private static void PrintFindings(ScanResult result)
    {
        CliOutput.Out.WriteLine();
        if (result.Findings.Count == 0)
            CliOutput.Out.WriteLine("No known-bad settings found.");
        foreach (var group in result.Findings.GroupBy(f => f.Severity))
        {
            CliOutput.Out.WriteLine(group.Key switch
            {
                Severity.Harmful => "Harmful",
                Severity.VanguardRisk => "Can stop VALORANT (Vanguard)",
                _ => "Does nothing",
            });
            foreach (var f in group)
            {
                CliOutput.Out.WriteLine($"  ! {f.Id,-28} {f.Title}" + (f.Fix?.RequiresReboot == true ? " (restart)" : ""));
                CliOutput.Out.WriteLine($"      now {f.Current}; expected {f.Expected}");
                if (f.Fix is not null)
                    CliOutput.Out.WriteLine($"      Fix: {f.Fix.Description}.");
                CliOutput.Out.WriteLine($"      {f.Explanation}");
                if (f.Instructions is not null)
                {
                    var instructionLines = f.Instructions.Split('\n');
                    for (var i = 0; i < instructionLines.Length; i++)
                        CliOutput.Out.WriteLine((i == 0 ? "      To fix: " : "      ") + instructionLines[i].TrimEnd('\r'));
                }
                foreach (var src in f.Sources)
                    CliOutput.Out.WriteLine($"      Source: {src.Url}");
            }
            CliOutput.Out.WriteLine();
        }
        if (result.Skipped.Count > 0)
        {
            CliOutput.Out.WriteLine($"Not checked: {string.Join("; ", result.Skipped)}.");
            if (result.Skipped.Any(s => s.EndsWith("needs admin", StringComparison.Ordinal)))
                CliOutput.Out.WriteLine("Run in an admin terminal to check those too.");
        }
    }

    /// <param name="catalog">Names the tweaks a new driver may have reset.</param>
    /// <param name="hold">Names what a game session holds of a skipped tweak.</param>
    /// <param name="restart">Windows restarts after the run when it needs to and nothing failed.</param>
    /// <param name="unmade">
    /// The fixes of scan --fix that the run skipped with nothing to do and not in place, each with the engine's reason. The scan
    /// found work for each, so the PC changed after the scan: a run that changed nothing else did not do what the command
    /// asked, and exits 1.
    /// </param>
    private static int ReportApply(ApplyResult result, TweakCatalog catalog, LeaseHold hold, bool restart = false, IReadOnlyList<TweakStep>? unmade = null)
    {
        unmade ??= [];
        if (result.Aborted)
        {
            CliOutput.Error.WriteLine($"Couldn't make a restore point: {result.RestorePointError}");
            CliOutput.Error.WriteLine("Nothing changed. Turn on System Protection for drive C: (search \"Create a restore point\"), or run again with --no-restore-point.");
            return 1;
        }
        if (result.BatchId is null)
        {
            // Any tweak listed waits for a game session to end.
            CliOutput.Out.WriteLine(result.Tweaks.Count == 0 && unmade.Count == 0 ? "Nothing to change." : "Nothing changed.");
            PrintSkipped(result, hold, unmade);
            return unmade.Count == 0 ? 0 : 1;
        }

        var failed = result.Tweaks.Where(t => t.Error is not null).ToList();
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"Done: {result.Tweaks.Sum(t => t.Changed)} changes in batch {result.BatchId}.");
        foreach (var f in failed)
        {
            // What its rollback kept on purpose is in effect, but there's nothing to undo of it.
            var left = f.Changed - f.Kept.Count;
            CliOutput.Out.WriteLine(left == 0
                ? $"  Failed {f.TweakId}: {NvidiaAudit.Printable(f.Error!)}{(f.Kept.Count == 0 ? " Its other changes were undone." : "")}"
                : $"  Failed {f.TweakId}: {NvidiaAudit.Printable(f.Error!)} {left} of its changes couldn't be undone yet: zeroframe revert {result.BatchId} --tweak {f.TweakId}");
            foreach (var k in f.Kept)
                CliOutput.Out.WriteLine($"    Kept: {k}");
        }
        PrintSkipped(result, hold, unmade);
        // In effect from an earlier run, which this one didn't make again after the driver changed.
        foreach (var id in result.Recheck)
            CliOutput.Out.WriteLine($"  Check again: {catalog.Find(id)?.Title ?? id} (the new driver may have reset it). Run zeroframe setup to set it again.");
        foreach (var warning in result.Tweaks.Where(t => t.Warning is not null).GroupBy(t => t.Warning!))
        {
            var ids = warning.Select(t => t.TweakId).ToList();
            CliOutput.Out.WriteLine($"  {warning.Key} ({string.Join(", ", ids.Take(3))}{(ids.Count > 3 ? $", +{ids.Count - 3} more" : "")})");
        }
        // A run whose every tweak failed and rolled back, or kept on purpose, has nothing left to undo.
        if (result.Tweaks.Any(t => t.Changed > t.Kept.Count))
            CliOutput.Out.WriteLine($"Undo with: zeroframe revert {result.BatchId}");
        if (result.RebootNeeded && !(restart && failed.Count == 0))
            CliOutput.Out.WriteLine(restart
                ? "Restart Windows to finish. Not restarting now, so you can read what failed first."
                : "Restart Windows to finish.");
        else if (restart && !result.RebootNeeded)
            CliOutput.Out.WriteLine("No restart needed.");
        return failed.Count > 0 ? 3 : unmade.Count > 0 && result.Tweaks.All(t => t.Changed == 0) ? 1 : 0;
    }

    /// <summary>
    /// Tweaks left alone for a reason outside Zeroframe, such as no connection or a game session; the next run tries again,
    /// so they aren't failures. Then each fix in <paramref name="unmade"/>, with what to do.
    /// </summary>
    private static void PrintSkipped(ApplyResult result, LeaseHold hold, IReadOnlyList<TweakStep> unmade)
    {
        // A reason can name a profile or a program of the PC, which stays on its line.
        foreach (var s in result.Tweaks.Where(t => t.Skipped is not null))
            CliOutput.Out.WriteLine($"  Skipped {s.TweakId}: {NvidiaAudit.Printable(hold.Explain(s.TweakId, s.Skipped)!)}");
        foreach (var s in unmade)
        {
            CliOutput.Out.WriteLine($"  Skipped {s.TweakId}: {NvidiaAudit.Printable(s.Message!)}");
            CliOutput.Out.WriteLine("    The PC is not as the scan found it, so this fix does not apply any more. Run zeroframe scan again.");
        }
    }

    /// <summary>Keeps each step that skips a tweak, on the applying thread, so the steps are known when Apply returns.</summary>
    private sealed class Skips : IProgress<ApplyStep>
    {
        public List<TweakStep> Steps { get; } = [];

        public void Report(ApplyStep value)
        {
            if (value is TweakStep { Status: TweakStepStatus.Skipped } step)
                Steps.Add(step);
        }
    }

    /// <param name="newUsers">Also the changes for accounts created later (--new-users).</param>
    private static List<TweakReport> Evaluate(TweakEngine engine, IReadOnlyList<Tweak> tweaks, bool newUsers)
    {
        CliOutput.Out.WriteLine($"Checking {tweaks.Count} tweaks...");
        return tweaks.Select(t => engine.Evaluate(t, newUsers)).ToList();
    }

    /// <summary>Prints the pending changes and returns how many there are.</summary>
    private static int PrintPlan(IReadOnlyList<TweakReport> reports, bool compact)
    {
        var pending = reports.Where(r => r.HasWork).ToList();
        var changes = pending.Sum(r => r.Pending.Count());
        CliOutput.Out.WriteLine();
        if (pending.Count > 0)
            CliOutput.Out.WriteLine($"{changes} changes in {pending.Count} tweaks:");

        foreach (var group in pending.GroupBy(r => r.Tweak.Category))
        {
            if (compact)
            {
                var titles = group.Select(r => r.Tweak.Title).ToList();
                var shown = string.Join(", ", titles.Take(3)) + (titles.Count > 3 ? $", +{titles.Count - 3} more" : "");
                CliOutput.Out.WriteLine($"  {group.Key,-10} {shown}");
                continue;
            }
            CliOutput.Out.WriteLine();
            CliOutput.Out.WriteLine(group.Key);
            foreach (var r in group)
            {
                CliOutput.Out.WriteLine($"  + {r.Tweak.Id,-42} {r.Tweak.Title}" + (r.NeedsRestart ? " (restart)" : ""));
                foreach (var op in r.Pending)
                    CliOutput.Out.WriteLine($"      {op.Description}  (now {op.Evaluation.Current})");
            }
        }

        var unknown = reports.Where(r => r.State == TweakState.Unknown).ToList();
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"Already in place: {reports.Count(r => r.State == TweakState.Applied)}. "
            + $"Doesn't apply here: {reports.Count(r => r.State == TweakState.NotApplicable)}. "
            + $"Can't check: {unknown.Count}.");
        foreach (var r in unknown)
            CliOutput.Out.WriteLine($"  ? {r.Tweak.Id,-42} {r.StateReason}");
        // --new-users: the signed-in account's changes are made either way.
        foreach (var problem in reports.Where(r => r.NewAccountsProblem is not null).GroupBy(r => r.NewAccountsProblem!))
            CliOutput.Out.WriteLine($"Not made for new accounts ({problem.Count()} tweaks): {problem.Key.TrimEnd('.')}.");
        var restart = pending.Where(r => r.NeedsRestart).Select(r => r.Tweak.Title).ToList();
        if (restart.Count > 0)
            CliOutput.Out.WriteLine($"Needs a restart: {string.Join(", ", restart)}.");
        return changes;
    }

    /// <summary>When the plan turns Memory integrity on: the installed drivers it may keep from loading after the restart.</summary>
    private static void PrintMemoryIntegrityBlockers(IReadOnlyList<TweakReport> reports, Session session)
    {
        if (!reports.Any(r => r.HasWork && r.Tweak.Id == DriverAudit.MemoryIntegrityTweak))
            return;
        IReadOnlyList<MemoryIntegrityBlocker> blockers;
        try
        {
            blockers = DriverAudit.MemoryIntegrityBlockers(session.ScanSources());
        }
        catch (Exception e) when (e is UnauthorizedAccessException or InvalidOperationException or TimeoutException or JsonException)
        {
            CliOutput.Out.WriteLine();
            CliOutput.Out.WriteLine($"Can't check which drivers Memory integrity may block: {e.Message}");
            return;
        }
        if (blockers.Count == 0)
            return;
        var one = blockers.Count == 1;
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"After the restart, Memory integrity may block {(one ? "this driver" : "these drivers")}, and what uses {(one ? "it" : "them")} can stop working. "
            + "Core isolation in Windows Security names any it finds incompatible.");
        foreach (var b in blockers)
            CliOutput.Out.WriteLine($"  {b.File}: " + (b.Kind == BlockerKind.KnownHole ? $"known security hole, {b.What}" : $"filter on {b.What}"));
    }

    /// <summary>The plan's pending driver installs, read from Zeroframe's list and the evaluation; never from Windows Update or the Update Catalog.</summary>
    private static IReadOnlyList<PackagePreview> PendingInstalls(Session session, IReadOnlyList<TweakReport> reports) =>
        reports.Any(r => Installs.Any(r.Tweak))
            ? [.. reports.Select(r => Installs.Preview(r, session.Catalog, session.Platform.Processes)).OfType<PackagePreview>()]
            : [];

    private static void PrintInstalls(IReadOnlyList<PackagePreview> installs, bool asking)
    {
        var lines = InstallLines(installs, asking);
        if (lines.Count == 0)
            return;
        CliOutput.Out.WriteLine();
        foreach (var text in lines)
            CliOutput.Out.WriteLine(text);
    }

    /// <summary>What each install puts on the PC, listed before the question that accepts them.</summary>
    /// <param name="asking">A question follows; with --yes or a dry run, none does.</param>
    internal static IReadOnlyList<string> InstallLines(IReadOnlyList<PackagePreview> installs, bool asking)
    {
        if (installs.Count == 0)
            return [];
        List<string> lines = [asking ? "Driver installs (the question below accepts them):" : "Driver installs:"];
        lines.AddRange(installs.Select(p => "  " + Installs.Line(p)));
        lines.Add("  " + Installs.Licence);
        if (installs.SelectMany(p => p.CloseFirst).Distinct(StringComparer.OrdinalIgnoreCase).ToList() is { Count: > 0 } running)
            lines.Add($"  Close {string.Join(", ", running)} before applying: installing a driver restarts the device.");
        if (installs.SelectMany(p => p.Recheck).Distinct(StringComparer.Ordinal).ToList() is { Count: > 0 } reset)
            lines.Add($"  Checked again after the new driver, which can reset {(reset.Count == 1 ? "it" : "them")}: {string.Join(", ", reset)}.");
        return lines;
    }

    private static void PrintNotSelected(TweakCatalog catalog, ResolvedSelection resolved)
    {
        var chosen = resolved.Tweaks.Select(t => t.Id).ToHashSet(StringComparer.Ordinal);
        var counts = catalog.Tweaks.Where(t => !chosen.Contains(t.Id)).GroupBy(t => t.Tier).ToDictionary(g => g.Key, g => g.Count());
        CliOutput.Out.WriteLine($"Not selected: {counts.GetValueOrDefault(Tier.Moderate)} moderate, {counts.GetValueOrDefault(Tier.Expert)} expert. "
            + "See them with \"zeroframe list --tier moderate\".");
    }
}
