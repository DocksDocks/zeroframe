using System.ComponentModel;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;

namespace Zeroframe.Cli;

internal static class Commands
{
    private const string HelpBeforeGames = """
        Zeroframe: Windows 11 debloat and latency tuning. Every change can be undone.

        Usage: zeroframe <command> [options]

          setup                   Apply your selection and the scan's fixes, after a restore point
            --include a,b         Add tweaks to your selection and save it
            --exclude a,b         Drop tweaks from your selection and save it
            --restart             Restart Windows after, when a change needs it
          plan                    Show what setup would change (works without admin)
            --profile <file>      What applying a profile file would change instead
          apply                   Like setup, but lists every single change
            --profile <file>      Apply a profile file and save it as your selection
            --dry-run             Only show the changes
          list                    All tweaks; * marks your selection
            --tier <tier>         safe, moderate or expert
            --category <name>     apps, telemetry, network, ...
          show <id>               One tweak: evidence, exact changes and live state
          operations              Every change tweaks and the undo history make, as JSON for scripts
          scan                    Find harmful or pointless tweaks left by other tools
            --fix <ids|all>       Fix what it found (can be undone)
          nvidia                  NVIDIA driver settings that affect games (works without admin)
            --nip <file>          Also save the changed profiles as an NVIDIA Profile Inspector file
            --yes                 Replace that file when it exists
          drivers                 Drivers and filters that didn't come with Windows, and interrupts
        """;

    private const string HelpAfterGames = """
          checklist               Show settings that Zeroframe detected on this PC
            --html <file>         Also save it as a web page with the steps and sources
            --done a,b            Mark items you did by hand (--undone a,b unmarks them)
          select                  Show or change your saved selection
            --include a,b  --exclude a,b  --profiles debloat,competitive  --reset
          history                 Batches of changes Zeroframe made
          revert <batch>          Undo a batch (--tweak a,b also undoes dependent tweaks in the same batch)
          revert --all            Undo everything Zeroframe changed
          export-profile <file>   Save your selection to use on another PC
          status                  Admin rights, detected hardware and history

        Another installed app is apps.package.<name>, with its name as Get-AppxPackage shows it.
        --yes skips the question before changing anything. --no-restore-point skips the restore point.
        --new-users (setup, plan, apply) also makes per-user registry changes for accounts created later.
        Driver updates come from Windows Update, or Microsoft's Update Catalog if Windows Update doesn't offer them.
        A security driver stays installed on undo.
        setup, apply, scan --fix, checklist --done, select, history, revert and export-profile need an admin terminal.
        """;

    /// <summary>
    /// The CLI's verbs, each with its command. A game whose settings Zeroframe reads takes its module's id as its verb
    /// (<see cref="Game"/>), which is never one of these: <see cref="Run"/> refuses to run on a clash.
    /// </summary>
    internal static IReadOnlyDictionary<string, Func<CommandLine, Session?, int>> Verbs { get; } =
        new Dictionary<string, Func<CommandLine, Session?, int>>(StringComparer.Ordinal)
        {
            ["help"] = (_, session) => Help(session),
            ["--help"] = (_, session) => Help(session),
            ["-h"] = (_, session) => Help(session),
            ["/?"] = (_, session) => Help(session),
            ["status"] = (line, session) => Status(line, session ?? new Session()),
            ["list"] = (line, session) => List(line, session ?? new Session()),
            ["show"] = (line, session) => Show(line, session ?? new Session()),
            ["operations"] = (line, session) => Operations(line, session ?? new Session()),
            ["plan"] = (line, session) => Plan(line, session ?? new Session()),
            ["scan"] = (line, session) => Scan(line, session ?? new Session()),
            ["drivers"] = (line, session) => Drivers(line, session ?? new Session()),
            ["nvidia"] = (line, session) => Nvidia(line, session ?? new Session()),
            ["checklist"] = (line, session) => Checklist(line, session ?? new Session()),
            ["apply"] = (line, session) => Apply(line, setup: false, session ?? new Session()),
            ["setup"] = (line, session) => Apply(line, setup: true, session ?? new Session()),
            ["select"] = (line, session) => Select(line, session ?? new Session()),
            ["history"] = (line, session) => History(line, session ?? new Session()),
            ["revert"] = (line, session) => Revert(line, session ?? new Session()),
            ["export-profile"] = (line, session) => ExportProfile(line, session ?? new Session()),
        };

    /// <summary>
    /// Runs the command of <paramref name="line"/>. Each command writes through <see cref="PrintableWriter"/>, the output rule
    /// of the CLI, around the console's output and error output; both are as they were when the command ends.
    /// </summary>
    /// <param name="session">
    /// For the commands that change the undo journal or the saved selection, plan, history, export-profile and the games':
    /// tests pass one on a fake PC, with games of their own.
    /// </param>
    /// <exception cref="InvalidDataException">A game's id is one of <see cref="Verbs"/>: no command runs.</exception>
    public static int Run(CommandLine line, Session? session = null)
    {
        var (output, error) = (Console.Out, Console.Error);
        Console.SetOut(new PrintableWriter(output));
        Console.SetError(new PrintableWriter(error));
        try
        {
            return RunCommand(line, session);
        }
        finally
        {
            Console.SetOut(output);
            Console.SetError(error);
        }
    }

    private static int RunCommand(CommandLine line, Session? session)
    {
        var games = Games(session);
        if (GameModules.Refusals([.. games.Select(g => g.Game)], Verbs.Keys.ToHashSet(StringComparer.Ordinal)) is { Count: > 0 } refusals)
            throw new InvalidDataException("A game's commands clash with Zeroframe's:\n" + string.Join("\n", refusals));
        if (Verbs.TryGetValue(line.Verb, out var command))
            return command(line, session);
        if (games.FirstOrDefault(g => g.Game.Id == line.Verb) is { Game.Settings: { } settings } game)
            return Game(line, game.Game, settings, game.Root, session ?? new Session());
        throw new UsageException($"Unknown command \"{line.Verb}\".");
    }

    /// <summary>The games whose settings the CLI reads: the session's, or each module's in this account's profile.</summary>
    private static IReadOnlyList<GameSettingsFolder> Games(Session? session) => session?.GameSettingsFolders ?? GameModules.SettingsFolders();

    private static int Help(Session? session)
    {
        var lines = new List<string> { HelpBeforeGames };
        foreach (var game in Games(session))
            lines.AddRange(GameHelp(game.Game));
        lines.Add(HelpAfterGames);
        Console.WriteLine(string.Join("\n", lines));
        return 0;
    }

    /// <summary>A game's lines in the help: its report, the option that picks an account, then its capture and diff.</summary>
    private static IEnumerable<string> GameHelp(IGameModule game) =>
    [
        $"  {game.Id,-23} Your {game.Name} settings next to the competitive ones",
        "    --account <id>        Another account than the last one signed in",
        $"  {game.Id + " capture",-23} Save the settings files, then change settings in game...",
        $"  {game.Id + " diff",-23} ...and see which keys changed",
    ];

    private static int Status(CommandLine line, Session session)
    {
        line.Allow();
        Console.WriteLine("Zeroframe");
        Console.WriteLine($"  Admin:      {(session.IsElevated ? "yes" : "no")}");
        try
        {
            Console.WriteLine($"  This PC:    {string.Join(", ", session.Platform.Facts.Order(StringComparer.Ordinal))}");
        }
        catch (UnauthorizedAccessException)
        {
            Console.WriteLine("  This PC:    hardware information unavailable (access denied)");
        }
        try
        {
            foreach (var d in session.ScanSources().Displays())
            {
                var hz = d.RefreshHz.ToString("0.00", CultureInfo.InvariantCulture);
                Console.WriteLine($"  Display:    {d.Name}, {d.Width}x{d.Height} at {hz} Hz over {d.Connection} (top rate {d.MaxRefreshHz} Hz)");
            }
        }
        catch (Win32Exception e)
        {
            Console.WriteLine($"  Display:    can't read ({e.Message})");
        }
        Console.WriteLine($"  Catalog:    {session.Catalog.Tweaks.Count} tweaks");
        if (!session.IsElevated)
        {
            Console.WriteLine("  Run as admin to see your saved selection and undo history.");
            return 0;
        }

        Console.WriteLine($"  Data:       {session.Database.FilePath} (schema {ZeroframeDatabase.SchemaVersion})");
        var (selection, source) = session.LoadSelection();
        PrintSelection(selection, source);
        var batches = new SqliteJournalStore(session.Database).List();
        var active = batches.Sum(b => b.Active);
        Console.WriteLine(batches.Count == 0
            ? "  History:    no changes yet"
            : $"  History:    {batches.Count} batches, {active} changes in effect, latest {batches[0].Id}");
        return 0;
    }

    private static int List(CommandLine line, Session session)
    {
        line.Allow("tier", "category");
        var tier = line.Value("tier") is { } t
            ? Enum.TryParse<Tier>(t, ignoreCase: true, out var parsed) ? parsed : throw new UsageException($"Unknown tier \"{t}\".")
            : (Tier?)null;
        var category = line.Value("category");

        var (selection, source) = session.LoadSelection();
        var chosen = SelectionResolver.Resolve(session.Catalog, selection).Tweaks.Select(x => x.Id).ToHashSet(StringComparer.Ordinal);
        var tweaks = session.Catalog.Tweaks
            .Where(x => tier is null || x.Tier == tier)
            .Where(x => category is null || x.Category.Equals(category, StringComparison.OrdinalIgnoreCase))
            .ToList();
        if (tweaks.Count == 0)
            throw new UsageException("No tweaks match.");

        foreach (var group in tweaks.GroupBy(x => x.Category))
        {
            Console.WriteLine(group.Key);
            foreach (var x in group)
            {
                var mark = chosen.Contains(x.Id) ? "*" : " ";
                Console.WriteLine($"  {mark} {x.Id,-42} {Lower(x.Tier),-9}{Lower(x.Evidence),-13}{x.Title}");
            }
        }
        Console.WriteLine();
        Console.WriteLine($"* = in your selection ({source}). Details: zeroframe show <id>");
        return 0;
    }

    private static int Show(CommandLine line, Session session)
    {
        line.Allow();
        line.ExpectPositional(1, "show <id>");
        var tweak = Find(session.Catalog, line.Positional[0]);
        var report = session.Engine(journaled: false).Evaluate(tweak);

        Console.WriteLine($"{tweak.Id}: {tweak.Title}");
        Console.WriteLine($"  {tweak.Description}");
        Console.WriteLine($"  Tier {Lower(tweak.Tier)}, evidence {Lower(tweak.Evidence)}, Vanguard {Lower(tweak.Vanguard)}, scope {Lower(tweak.Scope)}"
            + (tweak.RequiresReboot ? ", needs a restart" : ""));
        if (tweak.Profiles.Length > 0)
            Console.WriteLine($"  Profiles: {string.Join(", ", tweak.Profiles)}");
        if (tweak.AppliesWhen.Length > 0)
            Console.WriteLine($"  Applies when: {string.Join(", ", tweak.AppliesWhen)}");
        if (tweak.DependsOn.Length > 0)
            Console.WriteLine($"  Depends on: {string.Join(", ", tweak.DependsOn)}");
        if (tweak.AskInSetup)
            Console.WriteLine($"  Setup asks first. You lose: {tweak.Loses}");
        Console.WriteLine($"  Evidence: {tweak.EvidenceNote}");
        Console.WriteLine($"  Undo: {tweak.UndoNote}");
        Console.WriteLine();
        Console.WriteLine($"State: {StateText(report.State)}" + (report.Reason is null ? "" : $" ({report.Reason})"));
        foreach (var op in report.Ops)
        {
            var e = op.Evaluation;
            Console.WriteLine($"  [{Lower(e.Status)}] {op.Description}");
            if (e.Status is OpStatus.Pending or OpStatus.Satisfied)
                Console.WriteLine($"      now {e.Current}, target {e.Target}");
            if (e.Note is not null)
                Console.WriteLine($"      {e.Note}");
        }
        IReadOnlyList<LeftInEffect> leftovers = [];
        if (session.IsElevated)
        {
            leftovers = Leftovers(session, session.LoadSelection().Selection, out var unreadable);
            PrintUnreadable(unreadable);
        }
        if (leftovers.FirstOrDefault(l => l.TweakId == tweak.Id) is { } left)
        {
            if (!left.Selected)
                Console.WriteLine($"Zeroframe's changes are still in effect, but {(left.NoLongerApplies ? "this tweak no longer applies to this PC" : "your selection no longer includes this tweak")}. To undo them: zeroframe revert --all --tweak {tweak.Id}");
            else
            {
                var one = left.Changes.Count == 1;
                Console.WriteLine($"Still in effect from an earlier version of this tweak, which no longer makes {(one ? "this change" : "these changes")}:");
                foreach (var e in left.Changes)
                    Console.WriteLine($"  {e.Description}");
                Console.WriteLine($"  To undo {(one ? "it" : "them")}: zeroframe revert --all --tweak {tweak.Id}, then zeroframe setup to make the current changes again.");
            }
            PrintFailedUndo(left, "  ");
        }
        if (tweak.Sources.Length > 0)
        {
            Console.WriteLine();
            Console.WriteLine("Sources:");
            foreach (var s in tweak.Sources)
                Console.WriteLine($"  {s.Label}: {s.Url}");
        }
        return 0;
    }

    /// <summary>
    /// What scripts/undo-check.ps1 reads before and after an undo: every operation of the catalog and, as admin, those
    /// the undo journal holds in effect, which add the scan's fixes and what earlier versions of a tweak changed. Reads
    /// only; notes go to the error stream, so the output stays JSON.
    /// </summary>
    private static int Operations(CommandLine line, Session session)
    {
        line.Allow();
        IReadOnlyList<AppliedTweak> inEffect = [];
        if (session.IsElevated)
        {
            inEffect = new SqliteJournalStore(session.Database).InEffect(out var unreadable);
            foreach (var id in unreadable)
                Console.Error.WriteLine($"Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Its changes aren't listed.");
        }
        else
        {
            Console.Error.WriteLine("Only the catalog's changes: run as admin to add the ones your undo history holds.");
        }
        Console.WriteLine(JsonSerializer.Serialize(OperationRows(session.Catalog, inEffect), ZeroframeJson.Options));
        return 0;
    }

    internal sealed record OperationRow(string Tweak, Operation Operation);

    /// <summary>The catalog's operations, then the journal's, each tweak's identical ones once.</summary>
    internal static IReadOnlyList<OperationRow> OperationRows(TweakCatalog catalog, IReadOnlyList<AppliedTweak> inEffect)
    {
        // By their JSON: a registry value read back from the journal never equals the catalog's JsonElement.
        var seen = new HashSet<string>(StringComparer.Ordinal);
        return catalog.Tweaks.SelectMany(t => t.Operations.Select(op => new OperationRow(t.Id, op)))
            .Concat(inEffect.SelectMany(t => t.Entries.Select(e => new OperationRow(t.TweakId, e.Operation))))
            .Where(row => seen.Add(row.Tweak + " " + JsonSerializer.Serialize(row.Operation, ZeroframeJson.Options)))
            .ToList();
    }

    private static int Plan(CommandLine line, Session session)
    {
        line.Allow("profile", "new-users");
        var (selection, source) = line.Value("profile") is { } file ? (ReadProfile(file), file) : session.LoadSelection();
        var resolved = Resolve(session.Catalog, selection);
        PrintSelection(selection, source);
        IReadOnlyList<Tweak> tweaks = resolved.Tweaks;
        if (line.Value("profile") is null)
        {
            // What setup would do, so the scan's fixes too; applying a profile file doesn't run them.
            Console.WriteLine("Scanning...");
            tweaks = [.. tweaks, .. SelectionResolver.SetupFixes(session.Catalog, selection, resolved, new Scanner(session.Platform, session.ScanSources()).Run().Fixes)];
        }
        var reports = Evaluate(session.Engine(journaled: false), tweaks, line.Has("new-users"));
        PrintPlan(reports, compact: false);
        PrintMemoryIntegrityBlockers(reports, session);
        PrintInstalls(PendingInstalls(session, reports), asking: false);
        PrintNotSelected(session.Catalog, resolved);
        // Against the plan above: with a profile file, what applying it would leave.
        PrintLeftovers(session, selection, profile: line.Value("profile") is not null);
        return 0;
    }

    private static int Apply(CommandLine line, bool setup, Session session)
    {
        if (setup)
            line.Allow("include", "exclude", "yes", "no-restore-point", "restart", "new-users");
        else
            line.Allow("profile", "yes", "dry-run", "no-restore-point", "new-users");
        var dryRun = line.Has("dry-run");
        var newUsers = line.Has("new-users");
        if (!dryRun)
            session.RequireAdmin();

        var (saved, source) = session.LoadSelection();
        var selection = saved;
        var save = false;
        if (setup && (line.Values("include").Count > 0 || line.Values("exclude").Count > 0))
        {
            selection = Modify(selection, line, session);
            source = "your selection with today's changes";
            save = true;
        }
        else if (line.Value("profile") is { } file)
        {
            selection = ReadProfile(file);
            source = file;
            save = !dryRun;
        }
        if (save)
            PrintDroppedNotes(session.Catalog, saved, selection);

        var resolved = Resolve(session.Catalog, selection);
        PrintSelection(selection, source);
        var engine = session.Engine(journaled: !dryRun);
        IReadOnlyList<Tweak> tweaks = resolved.Tweaks;
        if (setup)
        {
            // Setup also puts back the Windows defaults other tools broke, in the same batch; findings with only
            // manual steps stay with zeroframe scan.
            Console.WriteLine("Scanning...");
            tweaks = [.. tweaks, .. SelectionResolver.SetupFixes(session.Catalog, selection, resolved, new Scanner(session.Platform, session.ScanSources()).Run().Fixes)];
        }
        var all = Evaluate(engine, tweaks, newUsers);
        // As another account, the user's own settings are left out (OtherAccount): the plan and the question count the rest.
        var leftOut = session.OtherAccount is not null ? all.Where(r => r.HasWork && OtherAccount.LeavesOut(r)).ToList() : [];
        var reports = all.Except(leftOut).ToList();
        var changes = PrintPlan(reports, compact: setup);
        if (leftOut.Count > 0)
            Console.WriteLine($"Left out, as your own settings: {string.Join(", ", leftOut.Select(r => r.Tweak.Title))}.");
        PrintMemoryIntegrityBlockers(reports, session);
        // Also in compact mode: the question below accepts them.
        var installs = PendingInstalls(session, reports);
        PrintInstalls(installs, asking: !dryRun && !line.Has("yes"));
        // What this run leaves in effect once its selection is saved; a dry run shows what the real one would.
        PrintLeftovers(session, selection, profile: line.Value("profile") is not null);
        if (setup)
            PrintUnanswered(session, engine, selection);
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
            Console.WriteLine("Nothing changed.");
            return 0;
        }
        // Before the selection is saved: a refused run changes nothing.
        using var hold = changes > 0 ? LeaseHold.Apply(session.Database, Session.LeaseHolder, tweaks) : null;
        if (save)
        {
            session.SaveSelection(selection);
            Console.WriteLine("Saved as your selection.");
        }
        if (hold is null)
        {
            Console.WriteLine(leftOut.Count > 0
                ? "Nothing to change but your own settings, which are left out."
                : "Nothing to change: everything selected is already in place.");
            return 0;
        }

        Console.WriteLine();
        // setup keeps the log to one line per tweak; apply also shows each change.
        Action<string> log = setup
            ? message => { if (!message.StartsWith("  ", StringComparison.Ordinal) || message.StartsWith("  Failed", StringComparison.Ordinal)) PrintEngineLine(message); }
            : PrintEngineLine;
        // Confirmed above with the plan, which lists each driver install, so they may run.
        var result = session.Engine(hold).Apply(tweaks, new ApplyOptions
        {
            CreateRestorePoint = restorePoint, NewUsers = newUsers, AllowInstalls = true,
            RunKind = setup ? ChangeRunKind.Setup : ChangeRunKind.Apply,
        }, log);
        var code = ReportApply(result, session.Catalog, hold, restart);
        RestartExplorer(session, result.RestartExplorer);
        if (setup && !result.Aborted)
            Console.WriteLine(result.RebootNeeded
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
        Console.WriteLine();
        Console.WriteLine("Skipped until you answer, since each takes a feature away:");
        foreach (var (tweak, state) in choices)
            Console.WriteLine($"  {(tweak.SuggestRemove ? "*" : " ")} {tweak.Id,-42} {tweak.Title}. You lose: {tweak.Loses}"
                + (state == TweakState.Applied ? " (gone already: keeping it won't bring it back)" : ""));
        var suggested = choices.Where(c => c.Tweak.SuggestRemove).Select(c => c.Tweak.Id).ToList();
        if (suggested.Count > 0)
            Console.WriteLine($"  * = Zeroframe suggests removing it. To take every suggestion: zeroframe setup --include {string.Join(",", suggested)}");
        Console.WriteLine("  Remove: zeroframe select --include <ids>. Keep: zeroframe select --exclude <ids>.");
        Console.WriteLine("  Setup takes the same --include and --exclude, and skips only what's still unanswered.");
    }

    /// <summary>
    /// Restarts Explorer after a run or undo that changed settings it reads only when it starts, and says how it went. Windows
    /// starts the new Explorer as the user; Zeroframe never starts one as administrator.
    /// </summary>
    private static void RestartExplorer(Session session, bool needed)
    {
        if (!needed)
            return;
        Console.WriteLine("Restarting Explorer...");
        Console.WriteLine(ExplorerRestart.Run(session.Platform).Message);
    }

    /// <summary>Restarts Windows after a run that needs it; the run's changes are made either way.</summary>
    private static int RestartWindows()
    {
        try
        {
            WindowsRestart.Now();
            Console.WriteLine("Restarting Windows. Open apps are asked to close first.");
            return 0;
        }
        catch (Win32Exception e)
        {
            Console.Error.WriteLine($"Windows didn't restart: {e.Message} {WindowsRestart.Advice(e)}");
            return 1;
        }
    }

    private static int Scan(CommandLine line, Session session)
    {
        line.Allow("fix", "yes", "no-restore-point");
        var fixIds = line.Values("fix");
        // An admin command, so it opens the database first, as apply and setup do: that says when the CLI runs as another
        // account, before the fixes it leaves out.
        if (fixIds.Count > 0)
            _ = session.Database;

        Console.WriteLine("Scanning...");
        // This command prints each finding with its fix, then applies the fixes of this scan alone: so it also gets the fixes
        // that need that, such as the shader cache fix of a game's NVIDIA profile, which setup and the app leave to it.
        var result = new Scanner(session.Platform, session.ScanSources(), appliedAsPrinted: true).Run();
        PrintFindings(result);
        if (fixIds.Count == 0)
        {
            if (result.Findings.Any(f => f.Fix is not null))
                Console.WriteLine("Fix with: zeroframe scan --fix <id> (or --fix all). Each fix can be undone.");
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
            Console.WriteLine("Nothing Zeroframe can fix by itself.");
            return 0;
        }
        // As another account, a fix to the user's own settings is left out (OtherAccount), as apply leaves them: the question
        // counts the rest.
        var reader = session.Engine(journaled: false);
        var leftOut = session.OtherAccount is not null
            ? chosen.Where(f => reader.Evaluate(f.Fix!) is var r && r.HasWork && OtherAccount.LeavesOut(r)).ToList()
            : [];
        if (leftOut.Count > 0)
            Console.WriteLine($"Left out, as your own settings: {string.Join(", ", leftOut.Select(f => f.Fix!.Title))}.");
        if (leftOut.Count == chosen.Count)
        {
            Console.WriteLine("Nothing to fix but your own settings, which are left out.");
            return 0;
        }

        var restorePoint = !line.Has("no-restore-point");
        if (!Confirm($"Fix {chosen.Count - leftOut.Count} findings?" + (restorePoint ? " A restore point is made first." : ""), line))
        {
            Console.WriteLine("Nothing changed.");
            return 0;
        }
        var tweaks = chosen.Select(f => f.Fix!).ToList();
        using var hold = LeaseHold.Apply(session.Database, Session.LeaseHolder, tweaks);
        Console.WriteLine();
        // The engine evaluates each fix again when the run starts, and the PC can change while the question waits.
        var skips = new Skips();
        var applied = session.Engine(hold).Apply(tweaks, new ApplyOptions
        {
            CreateRestorePoint = restorePoint, RunKind = ChangeRunKind.ScanFix, Progress = skips,
        }, PrintEngineLine);
        // A fix that the run skipped without a result of its own had nothing to do, though the scan found work for it: the PC
        // changed after the scan. A fix that was in place when the run skipped it, such as one that another tool made, needs
        // nothing more. The state is the one that the run saw: a read after the run can see another state.
        var unmade = skips.Steps.Where(s => s.State != TweakState.Applied && applied.Tweaks.All(t => t.TweakId != s.TweakId)).ToList();
        var code = ReportApply(applied, session.Catalog, hold, unmade: unmade);
        RestartExplorer(session, applied.RestartExplorer);
        return code;
    }

    private static void PrintFindings(ScanResult result)
    {
        Console.WriteLine();
        if (result.Findings.Count == 0)
            Console.WriteLine("No known-bad settings found.");
        foreach (var group in result.Findings.GroupBy(f => f.Severity))
        {
            Console.WriteLine(group.Key switch
            {
                Severity.Harmful => "Harmful",
                Severity.VanguardRisk => "Can stop VALORANT (Vanguard)",
                _ => "Does nothing",
            });
            foreach (var f in group)
            {
                Console.WriteLine($"  ! {f.Id,-28} {f.Title}" + (f.Fix?.RequiresReboot == true ? " (restart)" : ""));
                Console.WriteLine($"      now {f.Current}; expected {f.Expected}");
                if (f.Fix is not null)
                    Console.WriteLine($"      Fix: {f.Fix.Description}.");
                Console.WriteLine($"      {f.Explanation}");
                if (f.Instructions is not null)
                    Console.WriteLine("      To fix: " + f.Instructions.Replace("\n", "\n      "));
                foreach (var s in f.Sources)
                    Console.WriteLine($"      Source: {s.Url}");
            }
            Console.WriteLine();
        }
        if (result.Skipped.Count > 0)
        {
            Console.WriteLine($"Not checked: {string.Join("; ", result.Skipped)}.");
            if (result.Skipped.Any(s => s.EndsWith("needs admin", StringComparison.Ordinal)))
                Console.WriteLine("Run in an admin terminal to check those too.");
        }
    }

    private static int Drivers(CommandLine line, Session session)
    {
        line.Allow();
        Console.WriteLine("Reading drivers...");
        var report = DriverAudit.Run(session.ScanSources());
        var loaded = report.Drivers.Where(d => d.Origin != DriverOrigin.Leftover && d.Driver.Running).ToList();
        var idle = report.Drivers.Where(d => d.Origin != DriverOrigin.Leftover && !d.Driver.Running).ToList();
        var leftovers = report.Drivers.Where(d => d.Origin == DriverOrigin.Leftover).ToList();

        Console.WriteLine();
        Console.WriteLine($"Drivers that didn't come with Windows: {loaded.Count} loaded, {idle.Count} installed but not loaded, {leftovers.Count} left behind.");
        PrintDrivers("Loaded", loaded);
        PrintDrivers("Installed, not loaded (no matching device, or started on demand)", idle);
        PrintDrivers("Left behind", leftovers);

        Console.WriteLine();
        Console.WriteLine("Filters on mouse, keyboard and USB devices");
        if (report.InputFilters.Count == 0)
            Console.WriteLine("  none from outside Windows");
        foreach (var f in report.InputFilters)
        {
            var state = f.Driver is null ? "its driver is missing, so the device can't start" : f.Driver.Driver.Running ? "loaded" : "not loaded";
            var company = f.Driver?.Driver.Company is { } c ? $" ({c})" : "";
            Console.WriteLine($"  {f.Filter.Service}{company}: {(f.Filter.Upper ? "upper" : "lower")} filter on {f.Filter.Device}, {state}");
        }

        PrintNetwork(session);
        PrintInterrupts(session);
        return 0;
    }

    private static void PrintNetwork(Session session)
    {
        Console.WriteLine();
        NetworkReport network;
        try
        {
            network = DriverAudit.Network(session.ScanSources());
        }
        catch (Exception e) when (e is UnauthorizedAccessException or InvalidOperationException or TimeoutException)
        {
            Console.WriteLine("Network filters and protocols");
            Console.WriteLine($"  can't read them: {e.Message}");
            return;
        }
        if (network.Adapter is not { } adapter)
        {
            Console.WriteLine("Network filters and protocols");
            Console.WriteLine("  no adapter carries internet traffic");
            return;
        }
        Console.WriteLine($"Network filters and protocols on {adapter.Name} ({adapter.Description}), which carries internet traffic");
        if (network.Bindings.Count == 0)
            Console.WriteLine("  none from outside Windows");
        foreach (var b in network.Bindings)
        {
            var kind = b.Binding.Kind == "Transport" ? "protocol" : b.Binding.Kind.ToLowerInvariant();
            var origin = b.Component is { Inf: { } inf } ? $", {inf}" : ", not among the installed components";
            Console.WriteLine($"  {b.Binding.DisplayName} ({b.Binding.ComponentId}, {kind}{origin}){(b.Binding.Enabled ? "" : ", turned off")}");
        }
    }

    private static void PrintInterrupts(Session session)
    {
        Console.WriteLine();
        Console.WriteLine("Interrupts of PCI devices");
        IReadOnlyList<AuditedInterrupt> devices;
        try
        {
            devices = InterruptAudit.Run(session.PciDevices().List());
        }
        catch (Exception e) when (e is UnauthorizedAccessException or InvalidOperationException)
        {
            Console.WriteLine($"  can't read them: {e.Message}");
            return;
        }
        var lineBased = devices.Count(a => a.Device.Lines.Length > 0);
        Console.WriteLine($"  {devices.Count(a => a.Device.Messages > 0)} use message-signaled interrupts (MSI), {lineBased} a line-based one.");
        foreach (var a in devices.Where(a => a.Device.Lines.Length > 0 || a.Device.Problem is not null || a.Status == MsiStatus.Switchable))
        {
            var now = a.Device.Lines.Length > 0 ? "line " + string.Join(",", a.Device.Lines) : a.Device.Messages > 0 ? "MSI" : "no interrupt";
            var shared = a.SharesLineWith.Count > 0 ? $", shared with {string.Join(", ", a.SharesLineWith)}" : "";
            Console.WriteLine($"  {a.Device.Name} ({now}{shared})");
            Console.WriteLine($"      {InterruptAudit.Verdict(a)}");
        }
        if (!devices.Any(a => a.Status == MsiStatus.Switchable))
            Console.WriteLine("  Nothing for Zeroframe to switch.");
        // The saved selection needs admin; it may leave the tweak out because a device stopped working with MSI.
        else if (!session.IsElevated)
            Console.WriteLine("  devices.msi-mode switches them. Run zeroframe drivers as admin to see whether your selection leaves it out.");
        // Left out, say after a device stopped working with MSI: including it again would switch that device again.
        else if (session.LoadSelection().Selection.Exclude.Contains("devices.msi-mode", StringComparer.Ordinal))
            Console.WriteLine("  devices.msi-mode is left out of your selection, so setup leaves them as they are.");
        else
        {
            Console.WriteLine("  To switch them: zeroframe setup --include devices.msi-mode, then restart. Not if one stopped working with MSI before.");
            Console.WriteLine("  Then run zeroframe drivers again: a device whose driver can't handle MSI shows up here as not working.");
        }
    }

    private static void PrintDrivers(string title, IReadOnlyList<AuditedDriver> drivers)
    {
        if (drivers.Count == 0)
            return;
        Console.WriteLine();
        Console.WriteLine(title);
        foreach (var a in drivers)
        {
            var d = a.Driver;
            var origin = a.Origin switch
            {
                DriverOrigin.Package => a.Why ?? "package " + string.Join(", ", d.Owners.Where(o => o.Installed).Select(o => o.Inf)),
                DriverOrigin.App => "installed by a program",
                _ => a.Why,
            };
            Console.WriteLine($"  {d.Name,-22} {d.Company ?? "no company name",-31} {d.Version ?? "",-16} {origin}");
            if (a.Known is { } known)
            {
                Console.WriteLine($"      ! {known.Issue}");
                Console.WriteLine($"      To fix: {known.FixFor(d)}");
                foreach (var s in known.Sources)
                    Console.WriteLine($"      Source: {s.Url}");
            }
            else if (a.Origin == DriverOrigin.Leftover)
            {
                Console.WriteLine(d.Owners.Any(o => o.Installed)
                    ? $"      Reinstall or uninstall the software it belongs to ({string.Join(", ", d.Owners.Select(o => o.Inf))})."
                    : $"      To remove: in an admin terminal run sc.exe delete {d.Name}, then restart" + (d.FileExists ? $" and delete {d.File}." : "."));
            }
        }
    }

    /// <summary>
    /// "zeroframe nvidia": the NVIDIA driver settings that change latency, frame times and what a player sees, from one read
    /// of the driver settings database, which changes nothing and needs no admin rights. With --nip, it also saves the
    /// customized profiles as an NVIDIA Profile Inspector file.
    /// </summary>
    private static int Nvidia(CommandLine line, Session session)
    {
        line.Allow("nip", "yes");
        line.ExpectPositional(0, "nvidia [--nip <file> [--yes]]");
        // As export-profile does, it refuses an existing file before it reads anything.
        var nip = line.Value("nip") is { } file ? NewFile(file, line) : null;
        Console.WriteLine("Reading the NVIDIA driver settings (nothing changes)...");
        var nvidia = session.Platform.Nvidia;
        if (!nvidia.IsAvailable())
        {
            Console.WriteLine("No NVIDIA driver answered on this PC.");
            if (nip is not null)
                Console.WriteLine(NothingToSave(nip));
            return 0;
        }

        var snapshot = NvidiaAudit.Read(nvidia, customized: true);
        // The services are a side note of the report: when this account cannot read their list, as when a policy refuses it,
        // they are unknown, and the report and the file go on.
        IReadOnlyList<ServiceInfo> services = [];
        string? servicesUnread = null;
        try
        {
            services = session.ScanSources().Services();
        }
        catch (Exception e) when (e is InvalidOperationException or Win32Exception or UnauthorizedAccessException)
        {
            servicesUnread = e.Message;
        }
        var report = NvidiaAudit.Report(snapshot, session.Platform.Facts, services, session.Catalog.Tweaks,
            EngineEvaluation(session.Engine(journaled: false), session.Catalog.Tweaks));
        // Names and text values from the driver and from Windows stay on their line and send the terminal no command.
        foreach (var text in NvidiaLines(report, servicesUnread))
            Console.WriteLine(NvidiaAudit.Printable(text));
        if (nip is not null)
            SaveNip(NvidiaNip.From(snapshot.Customized), nip, overwrite: line.Has("yes"));
        return 0;
    }

    /// <summary>
    /// The state of an operation of a catalog tweak, as the engine evaluates it for plan: the guardrails, then the handler,
    /// and a read that fails gives Unknown with the reason.
    /// </summary>
    private static Func<NvidiaSettingOp, OpEvaluation> EngineEvaluation(TweakEngine engine, IReadOnlyList<Tweak> tweaks) => op =>
    {
        var tweak = tweaks.First(t => t.Operations.Any(o => ReferenceEquals(o, op)));
        return engine.Evaluate(tweak).Ops.First(o => ReferenceEquals(o.Operation, op)).Evaluation;
    };

    /// <summary>
    /// The NVIDIA report as the console shows it: the driver line, then each section, whose heading comes before its values.
    /// The verify flows look for the driver line and for the headings that start "Global profile" and "Game".
    /// </summary>
    /// <param name="servicesUnread">Why the list of services could not be read; null when it was read.</param>
    private static List<string> NvidiaLines(NvidiaReport report, string? servicesUnread)
    {
        var lines = new List<string>
        {
            "",
            report.DriverVersion is { } version ? $"NVIDIA driver {version}" : "NVIDIA driver (the driver does not give its version)",
            $"  G-SYNC on the fastest display: {report.Gsync}",
        };
        if (servicesUnread is not null)
        {
            lines.Add($"  NVIDIA services that this account can see: unknown ({servicesUnread})");
        }
        else if (report.Services.Count == 0)
        {
            lines.Add("  NVIDIA services that this account can see: none");
        }
        else
        {
            lines.Add("  NVIDIA services that this account can see:");
            lines.AddRange(report.Services.Select(s => $"    {s.DisplayName} ({s.Name}): {s.Start}"));
        }

        lines.Add("");
        lines.Add($"Global profile: {report.Global.Name}" + (report.Base is null ? "" : " (a global preset)"));
        AddValues(lines, report.Global, "  ");
        if (report.Base is { } baseProfile)
        {
            lines.Add("");
            lines.Add($"Base profile under the global preset: {baseProfile.Name}");
            AddValues(lines, baseProfile, "  ");
        }

        foreach (var game in report.Games)
        {
            lines.Add("");
            lines.Add($"Game: {game.Game.Name} ({game.Game.Program})");
            AddGameProfile(lines, game);
            // A value that the chain of a candidate profile gives is the game's only when the driver applies that profile.
            lines.Add(game.Profile is { Candidate: true }
                ? "  Settings that matter in a competitive game, if the driver applies the candidate profile:"
                : "  Settings that matter in a competitive game:");
            foreach (var key in game.KeySettings)
            {
                lines.Add($"    {key.Setting}: {EffectiveText(key.Effective, game)}");
                foreach (var tweak in key.Tweaks)
                {
                    lines.Add($"      Zeroframe tweak {tweak.Tweak.Id} sets {tweak.Sets}: {tweak.StateText}");
                    if (tweak.Step is { } step)
                        lines.Add($"        First: {step}");
                    if (tweak.Reason is { } reason)
                        lines.Add($"        {reason}");
                }
            }
        }

        // Each game has the same settings, with the same pages, so each page shows one time.
        if (report.Games is [var first, ..])
        {
            var keys = first.KeySettings;
            lines.Add("");
            lines.Add("NVIDIA pages on these settings");
            foreach (var page in keys.SelectMany(k => k.Links.Select(link => (Link: link, k.Setting))).GroupBy(p => p.Link))
            {
                var settings = page.Select(p => p.Setting).ToList();
                lines.Add($"  {page.Key.Label}, for {(settings.Count == keys.Count ? "each setting" : string.Join(", ", settings))}");
                lines.Add($"    {page.Key.Url}");
            }
        }

        lines.Add("");
        lines.Add("Other profiles with user values");
        if (report.Others.Count == 0)
            lines.Add("  none");
        foreach (var other in report.Others)
        {
            lines.Add($"  {other.Name}");
            AddValues(lines, other, "    ");
        }

        lines.Add("");
        lines.Add("Shader cache problems");
        if (report.Problems.Count == 0)
            lines.Add("  none");
        foreach (var profile in report.Problems)
        {
            lines.Add(profile.Role switch
            {
                NvidiaProfileRole.Global => $"  The global profile \"{profile.Profile}\"",
                NvidiaProfileRole.Base => $"  The base profile \"{profile.Profile}\", under the global preset",
                _ => $"  The profile \"{profile.Profile}\" of {string.Join(", ", profile.Games.Select(g => g.Name))}",
            });
            foreach (var value in profile.Problems)
            {
                lines.Add($"    {value.Setting} = {value.ValueText}" + (value.DefaultText is { } fallback ? $" (driver default: {fallback})" : ""));
                lines.Add($"      {value.Why}");
            }
            if (profile.Statement is { } statement)
                lines.Add($"    {statement}");
        }
        return lines;
    }

    private static void AddValues(List<string> lines, NvidiaProfileValues profile, string indent)
    {
        if (profile.Values.Count == 0)
            lines.Add($"{indent}no user values");
        lines.AddRange(profile.Values.Select(v => $"{indent}{v.Setting} = {v.Value}"));
    }

    /// <summary>The profile that the driver applies to the game, as far as the database establishes it, and its user values.</summary>
    private static void AddGameProfile(List<string> lines, NvidiaGame game)
    {
        var program = game.Game.Program;
        if (game.Lookup is NvidiaLookup.Unlisted)
        {
            lines.Add($"  No profile lists {program}, so the global profile applies.");
            return;
        }
        if (game.Profile is { Candidate: false } established)
        {
            lines.Add($"  Profile: {established.Name}");
            AddValues(lines, established, "    ");
            return;
        }
        // The program entries do not establish a profile: a candidate, or none.
        lines.Add(game.Profile is { } candidate
            ? $"  Candidate profile: {candidate.Name}. The database does not establish that the driver applies it to {program}."
            : $"  The database gives no profile for {program}.");
        foreach (var binding in game.Lookup.Bindings)
            lines.Add($"    Entry in \"{binding.ProfileName}\": {binding.Program.Name}" + (binding.Program.Simple ? "" : ", with a condition"));
        if (game.Profile is { } values)
            AddValues(lines, values, "    ");
    }

    /// <summary>The value that the driver applies to the game, and the profile that supplies it.</summary>
    private static string EffectiveText(NvidiaEffectiveValue? value, NvidiaGame game)
    {
        if (value is null)
            return game.Lookup is NvidiaLookup.Ambiguous
                ? "unknown (the database gives no profile for the game)"
                : "unknown (no profile stores it, and the driver does not know the setting)";
        var kind = value.UserValue ? "a user value" : "the NVIDIA value";
        return value.Source switch
        {
            NvidiaSettingSource.Default => $"{value.Value} (the driver default)",
            NvidiaSettingSource.Profile => $"{value.Value} ({kind} in the {(game.Profile is { Candidate: true } ? "candidate profile" : "profile")} \"{value.Profile}\")",
            NvidiaSettingSource.Global => $"{value.Value} ({kind} in the global profile \"{value.Profile}\")",
            _ => $"{value.Value} ({kind} in the base profile \"{value.Profile}\")",
        };
    }

    /// <summary>Saves the customized profiles as an NVIDIA Profile Inspector file, or says why it saves nothing.</summary>
    /// <param name="overwrite">--yes: the file replaces an existing one. Without it, the save refuses a file that came after the check.</param>
    private static void SaveNip(NvidiaNip nip, string path, bool overwrite)
    {
        Console.WriteLine();
        Console.WriteLine("NVIDIA Profile Inspector file");
        if (nip.LeftOut.Count > 0)
        {
            Console.WriteLine("  The file does not hold these profiles, because it cannot hold all of their data:");
            foreach (var left in nip.LeftOut)
                Console.WriteLine($"    {NvidiaAudit.Printable(left.Profile)}: {NvidiaAudit.Printable(left.Reason)}");
        }
        if (nip.Saved.Count == 0)
        {
            if (nip.LeftOut.Count == 0)
                Console.WriteLine("  No profile has a user value, and a user added no profile or program.");
            Console.WriteLine("  " + NothingToSave(path));
            return;
        }

        SaveFile(path, nip.Content(), overwrite);
        Console.WriteLine($"  Saved {path} with {(nip.Saved.Count == 1 ? "1 profile" : $"{nip.Saved.Count} profiles")}:");
        foreach (var profile in nip.Saved)
            Console.WriteLine($"    {NvidiaAudit.Printable(profile.Name)}");
        if (nip.DropsFriendlyNames)
            Console.WriteLine("  The file does not keep the friendly names of programs. A friendly name is only a label: it does not change the program that the driver finds.");
        Console.WriteLine("  The result of an import depends on NVIDIA Profile Inspector and on the driver that gets the file. Examples:");
        Console.WriteLine("    A program that the profile lists already keeps its own find file.");
        Console.WriteLine("    A value that is the same as the NVIDIA value comes back as the NVIDIA value.");
        Console.WriteLine("    The driver skips a setting that it does not know.");
    }

    private static string NothingToSave(string path) => $"There is nothing to save, so Zeroframe did not write {path}.";

    /// <summary>
    /// "zeroframe &lt;id&gt;": the game's settings report, or with "capture" and "diff" the keys its settings files change.
    /// </summary>
    /// <param name="root">The game's settings folder in the profile of the account the CLI runs as; tests pass their own.</param>
    /// <param name="session">Its capture file is the account's the CLI runs as; tests pass their own.</param>
    private static int Game(CommandLine line, IGameModule game, GameSettings settings, string root, Session session)
    {
        line.Allow("account");
        var report = settings.Report;
        var command = $"zeroframe {game.Id}";
        var capturePath = session.CaptureFile(game);

        // As another account, the settings and the capture are that account's, so each command names whose they are.
        switch (line.Positional)
        {
            case []:
                IReadOnlyList<string> lines;
                try
                {
                    lines = report.Lines(root, line.Value("account"), session.Platform.Facts, session.Catalog, session.OtherAccount);
                }
                catch (UnknownAccountException e)
                {
                    throw new UsageException(e.Message);
                }
                foreach (var text in lines)
                    Console.WriteLine(text);
                return 0;
            case ["capture"]:
                var capture = report.Capture(root);
                if (capture.Files.Count == 0)
                    throw new UsageException(report.NoSettings(session.OtherAccount, $"{command} capture"));
                if (session.OtherAccount is { } capturedAs)
                    Console.WriteLine(capturedAs.GameSettingsHeading(game.Name));
                Directory.CreateDirectory(Path.GetDirectoryName(capturePath)!);
                File.WriteAllText(capturePath, JsonSerializer.Serialize(capture, ZeroframeJson.Options));
                Console.WriteLine($"Saved {capture.Files.Count} settings files.");
                Console.WriteLine(report.AfterCapture($"{command} diff"));
                return 0;
            case ["diff"]:
                if (session.OtherAccount is { } diffedAs)
                    Console.WriteLine(diffedAs.GameSettingsHeading(game.Name));
                if (!File.Exists(capturePath))
                    throw new UsageException($"Run \"{command} capture\" first.");
                var before = JsonSerializer.Deserialize<GameCapture>(File.ReadAllText(capturePath), ZeroframeJson.Options)
                    ?? throw new UsageException($"{capturePath} is empty. Run \"{command} capture\" again.");
                var changes = GameCapture.Diff(before, report.Capture(root));
                var since = before.Taken.ToLocalTime().ToString("yyyy-MM-dd HH:mm", CultureInfo.InvariantCulture);
                Console.WriteLine(changes.Count == 0 ? $"No changes since {since}." : $"{changes.Count} changes since {since}:");
                foreach (var group in changes.GroupBy(c => c.File))
                {
                    Console.WriteLine(group.Key);
                    foreach (var c in group)
                        Console.WriteLine($"  {c.Entry}: {c.Before ?? "(none)"} -> {c.After ?? "(removed)"}");
                }
                return 0;
            default:
                throw new UsageException($"Usage: {command} [capture|diff] [--account <id>]");
        }
    }

    private static int Checklist(CommandLine line, Session session)
    {
        line.Allow("html", "done", "undone");
        var marking = line.Values("done").Count + line.Values("undone").Count > 0;
        if (marking)
            session.RequireAdmin();
        // The marks live in the admin-only database.
        var saved = session.IsElevated ? session.Settings.Get<string[]>(SettingsStore.ChecklistKey) : null;
        var done = new HashSet<string>(saved ?? [], StringComparer.Ordinal);

        Console.WriteLine("Reading the PC (nothing changes)...");
        // As another account, Setup leaves the user's own settings out, and the game settings here aren't the player's.
        var report = new ChecklistBuilder(session.Platform, session.ChecklistSources(), ChecklistCatalog.LoadEmbedded(),
            session.GameSettingsFolders) { OtherAccount = session.OtherAccount }.Build(done);
        if (marking)
        {
            var ids = report.Items.Select(i => i.Id).ToHashSet(StringComparer.Ordinal);
            if (line.Values("done").FirstOrDefault(id => !ids.Contains(id)) is { } unknown)
                throw new UsageException($"No checklist item \"{unknown}\". The ids are in brackets in zeroframe checklist, and on every item of its --html page.");
            // A saved mark can go even when its item isn't in this run, such as a VALORANT one without the game's settings.
            if (line.Values("undone").FirstOrDefault(id => !done.Contains(id)) is { } unmarked)
                throw new UsageException($"\"{unmarked}\" isn't marked done.");
            done.UnionWith(line.Values("done"));
            done.ExceptWith(line.Values("undone"));
            session.Settings.Set(SettingsStore.ChecklistKey, done.Order(StringComparer.Ordinal).ToArray());
            report = report with { Items = report.Items.Select(i => i with { Done = done.Contains(i.Id) }).ToList() };
        }

        foreach (var text in ChecklistLines(report, Environment.MachineName, session.IsElevated))
            Console.WriteLine(text);
        if (line.Value("html") is { } html)
        {
            var path = Path.GetFullPath(html);
            SaveFile(path, Encoding.UTF8.GetBytes(ChecklistHtml.Render(report, Environment.MachineName)), overwrite: true);
            Console.WriteLine($"Saved {path}.");
        }
        else
        {
            Console.WriteLine("Steps, menu paths and sources for every item: zeroframe checklist --html checklist.html");
        }
        return 0;
    }

    /// <summary>The checklist as the console shows it, from its heading to the port history.</summary>
    internal static IReadOnlyList<string> ChecklistLines(ChecklistReport report, string machine, bool elevated)
    {
        var lines = new List<string>();
        var counts = report.Counts;
        var accounts = string.Concat(report.Games.Select(g => $", {g.Name} account {g.Account}"));
        lines.Add("");
        lines.Add($"Checklist for {machine}, {report.Taken:yyyy-MM-dd HH:mm}{accounts}");
        if (report.Items.Count == 0)
            lines.Add("No supported checks returned a result.");
        else
            lines.Add($"  {counts.ToChange} to change{(counts.Optional > 0 ? $" (and {counts.Optional} optional)" : "")}, {counts.Fine} fine or done");
        if (counts.Disputed > 0)
            lines.Add($"  {counts.Disputed} marked done, but the check still found a value to change");
        static string Label(ChecklistItem item) => item.Optional ? item.Title + " (optional)" : item.Title;
        var width = report.Items.Count == 0 ? 0 : report.Items.Max(i => Label(i).Length) + 2;
        foreach (var section in report.Items.GroupBy(i => i.Section))
        {
            lines.Add("");
            lines.Add(ChecklistHtml.SectionTitle(section.Key, report.Games));
            foreach (var item in section)
            {
                var mark = item switch
                {
                    { Done: true, Status: ChecklistStatus.Action } => "done!",
                    { Done: true } => "done",
                    { Status: ChecklistStatus.Ok } => "ok",
                    _ => "!",
                };
                lines.Add($"  {mark,-6}{Label(item).PadRight(width)}{item.Detected}".TrimEnd());
                if (item is { Done: false, Status: ChecklistStatus.Ok })
                    continue;
                // Done rows keep their id, so the mark can be taken back with --undone.
                if (item.Done)
                {
                    if (item.Status == ChecklistStatus.Action)
                        lines.Add("          Marked done, but the check still found the value above.");
                    lines.Add($"          [{item.Id}]");
                    continue;
                }
                if (item.Note is not null)
                    lines.Add($"          {item.Note}");
                if (item.Status == ChecklistStatus.Action)
                    for (var i = 0; i < item.Steps.Count; i++)
                        lines.Add($"          {i + 1}. {item.Steps[i]}");
                lines.Add($"          [{item.Id}]");
            }
        }

        lines.Add("");
        if (report.Items.Count > 0)
        {
            lines.Add("! The check found something to change or review: the note under it says what and when.");
            if (counts.Disputed > 0)
                lines.Add("done! You marked it done, but the check still found a value to change.");
            lines.Add(elevated
                ? "Mark a checklist item: zeroframe checklist --done <id>,<id>"
                : "Run as admin to see and change what you marked done (zeroframe checklist --done <id>).");
        }
        lines.Add("");
        lines.Add("Port exhaustion history");
        if (report.PortHistory is { } history)
        {
            lines.Add($"  {history.RecentCount} in the last 7 days; {history.MonthCount} in the last 30 days.");
            if (history.Latest is { } latest)
                lines.Add($"  Latest event: {latest.ToLocalTime():yyyy-MM-dd HH:mm zzz}.");
        }
        else
        {
            lines.Add("  The Windows event log is unavailable.");
        }
        return lines;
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
            Console.Error.WriteLine($"Couldn't make a restore point: {result.RestorePointError}");
            Console.Error.WriteLine("Nothing changed. Turn on System Protection for drive C: (search \"Create a restore point\"), or run again with --no-restore-point.");
            return 1;
        }
        if (result.BatchId is null)
        {
            // Any tweak listed waits for a game session to end.
            Console.WriteLine(result.Tweaks.Count == 0 && unmade.Count == 0 ? "Nothing to change." : "Nothing changed.");
            PrintSkipped(result, hold, unmade);
            return unmade.Count == 0 ? 0 : 1;
        }

        var failed = result.Tweaks.Where(t => t.Error is not null).ToList();
        Console.WriteLine();
        Console.WriteLine($"Done: {result.Tweaks.Sum(t => t.Changed)} changes in batch {result.BatchId}.");
        foreach (var f in failed)
        {
            // What its rollback kept on purpose is in effect, but there's nothing to undo of it.
            var left = f.Changed - f.Kept.Count;
            Console.WriteLine(left == 0
                ? $"  Failed {f.TweakId}: {NvidiaAudit.Printable(f.Error!)}{(f.Kept.Count == 0 ? " Its other changes were undone." : "")}"
                : $"  Failed {f.TweakId}: {NvidiaAudit.Printable(f.Error!)} {left} of its changes couldn't be undone yet: zeroframe revert {result.BatchId} --tweak {f.TweakId}");
            foreach (var k in f.Kept)
                Console.WriteLine($"    Kept: {k}");
        }
        PrintSkipped(result, hold, unmade);
        // In effect from an earlier run, which this one didn't make again after the driver changed.
        foreach (var id in result.Recheck)
            Console.WriteLine($"  Check again: {catalog.Find(id)?.Title ?? id} (the new driver may have reset it). Run zeroframe setup to set it again.");
        foreach (var warning in result.Tweaks.Where(t => t.Warning is not null).GroupBy(t => t.Warning!))
        {
            var ids = warning.Select(t => t.TweakId).ToList();
            Console.WriteLine($"  {warning.Key} ({string.Join(", ", ids.Take(3))}{(ids.Count > 3 ? $", +{ids.Count - 3} more" : "")})");
        }
        // A run whose every tweak failed and rolled back, or kept on purpose, has nothing left to undo.
        if (result.Tweaks.Any(t => t.Changed > t.Kept.Count))
            Console.WriteLine($"Undo with: zeroframe revert {result.BatchId}");
        if (result.RebootNeeded && !(restart && failed.Count == 0))
            Console.WriteLine(restart
                ? "Restart Windows to finish. Not restarting now, so you can read what failed first."
                : "Restart Windows to finish.");
        else if (restart && !result.RebootNeeded)
            Console.WriteLine("No restart needed.");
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
            Console.WriteLine($"  Skipped {s.TweakId}: {NvidiaAudit.Printable(hold.Explain(s.TweakId, s.Skipped)!)}");
        foreach (var s in unmade)
        {
            Console.WriteLine($"  Skipped {s.TweakId}: {NvidiaAudit.Printable(s.Message!)}");
            Console.WriteLine("    The PC is not as the scan found it, so this fix does not apply any more. Run zeroframe scan again.");
        }
    }

    /// <summary>
    /// Prints a line of the engine's log. A line can hold an error that names a profile or a program of the PC, which stays on
    /// its line (<see cref="NvidiaAudit.Printable"/>).
    /// </summary>
    private static void PrintEngineLine(string line) => Console.WriteLine(NvidiaAudit.Printable(line));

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

    private static int Select(CommandLine line, Session session)
    {
        line.Allow("include", "exclude", "profiles", "reset");
        var saved = session.SavedSelection() ?? new Selection();
        var changing = line.Has("reset") || line.Values("include").Count + line.Values("exclude").Count + line.Values("profiles").Count > 0;
        var selection = Modify(line.Has("reset") ? new Selection() : saved, line, session);
        PrintDroppedNotes(session.Catalog, saved, selection);
        var resolved = Resolve(session.Catalog, selection);
        if (changing)
        {
            session.SaveSelection(selection);
            Console.WriteLine("Saved.");
        }
        PrintSelection(selection, "saved");
        Console.WriteLine($"  Selected:   {resolved.Tweaks.Count} tweaks"
            + (resolved.AddedDependencies.Count > 0 ? $", including {string.Join(", ", resolved.AddedDependencies)} as dependencies" : ""));
        return 0;
    }

    private static int History(CommandLine line, Session session)
    {
        line.Allow();
        var batches = new SqliteJournalStore(session.Database).List();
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
            if (session.Backups.Find(b.Id, RegistryBackup.FileName) is { } backup)
                Console.WriteLine($"      Registry backup: {backup}");
        }
        return 0;
    }

    private static int Revert(CommandLine line, Session session)
    {
        line.Allow("all", "tweak", "yes");
        var all = line.Has("all");
        if (all)
            line.ExpectPositional(0, "revert --all [--tweak a,b]");
        else
            line.ExpectPositional(1, "revert <batch> [--tweak a,b]");
        var store = new SqliteJournalStore(session.Database);
        var only = line.Values("tweak") is { Count: > 0 } tweaks ? tweaks.ToHashSet(StringComparer.Ordinal) : null;
        var previewEngine = only is null ? null : session.Engine(journaled: true);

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
            var dependents = previewEngine?.DependentUndoIds(batch, only) ?? [];
            targeted.AddRange(UndoTargets(batch, only, dependents));
            foreach (var id in dependents)
                Console.WriteLine($"  Also undo: {UndoTitle(batch, id, session.Catalog)}");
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
            ? LeaseHold.RevertAll(session.Database, Session.LeaseHolder)
            : LeaseHold.Revert(session.Database, Session.LeaseHolder, targeted);
        var engine = session.Engine(hold);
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
            succeededDependents.AddRange(result.SucceededDependents.Select(id => UndoTitle(batch, id, session.Catalog)));
            failedDependents.AddRange(result.FailedDependents.Select(id => UndoTitle(batch, id, session.Catalog)));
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
        RestartExplorer(session, restartExplorer);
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

    private static int ExportProfile(CommandLine line, Session session)
    {
        line.Allow("yes");
        line.ExpectPositional(1, "export-profile <file>");
        var path = NewFile(line.Positional[0], line);
        // Without admin, LoadSelection falls back to the default selection, which isn't what the user wants to carry over.
        session.RequireAdmin();
        var (selection, _) = session.LoadSelection();
        // The notes say what the file leaves out: what this version has no tweak for, such as an earlier version's pick of Edge.
        Resolve(session.Catalog, selection);
        SaveFile(path, JsonSerializer.SerializeToUtf8Bytes(SelectionEditor.Clean(selection, session.Catalog), ZeroframeJson.Options), overwrite: line.Has("yes"));
        Console.WriteLine($"Saved {path}. On another PC: zeroframe apply --profile {CommandLine.Quote(path)}");
        return 0;
    }

    /// <summary>The full path of a file that a command saves. An existing file is refused, unless --yes lets the command replace it.</summary>
    private static string NewFile(string file, CommandLine line)
    {
        var path = Path.GetFullPath(file);
        if (File.Exists(path) && !line.Has("yes"))
            throw Exists(path);
        return path;
    }

    private static UsageException Exists(string path) => new($"{path} already exists. Pass --yes to overwrite it.");

    /// <summary>
    /// Saves <paramref name="content"/> as <paramref name="path"/>. It writes a new file with a short random name of its own in
    /// the same folder, .zeroframe-&lt;8 hexadecimal digits&gt;.tmp: a name made from the path's name could pass the 255
    /// characters that a name can have. Then it puts that file at the path, so a write that fails leaves an existing file as
    /// it was. A file at the path is replaced with File.Replace, which gives the new file the old file's access control list
    /// and attributes; a link at the path is replaced as a name, not the file that it points to. When the write or the
    /// replacement fails, it deletes the new file. A process that ends before that leaves the new file: the verify scripts
    /// remove it by its name (Remove-VerifyFolder in .agents/skills/verify/scripts/JobLauncher.ps1).
    /// </summary>
    /// <param name="overwrite">
    /// The command may replace an existing file. Without it, a file that came after the check of <see cref="NewFile"/> stays,
    /// and the save gets the refusal of that check.
    /// </param>
    private static void SaveFile(string path, byte[] content, bool overwrite)
    {
        var temporary = Path.Combine(Path.GetDirectoryName(path)!, $".zeroframe-{RandomNumberGenerator.GetHexString(8, lowercase: true)}.tmp");
        // CreateNew, before the cleanup starts: the cleanup deletes only a file that this save made.
        var file = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None);
        try
        {
            using (file)
                file.Write(content);
            var existing = new FileInfo(path);
            if (!overwrite || !existing.Exists)
                File.Move(temporary, path, overwrite: false);
            else if (existing.LinkTarget is null)
                // When the new file cannot get the old file's list or attributes, the save fails.
                File.Replace(temporary, path, destinationBackupFileName: null);
            else
                File.Move(temporary, path, overwrite: true);
        }
        catch (IOException) when (!overwrite && File.Exists(path))
        {
            File.Delete(temporary);
            throw Exists(path);
        }
        catch
        {
            File.Delete(temporary);
            throw;
        }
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
            Console.WriteLine($"  Note:       {note}");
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
            Console.WriteLine($"  Note:       {warning}");
        foreach (var left in resolved.LeftOut)
            Console.WriteLine($"  Note:       {left.Reason} To bring {left.All} back: zeroframe select --include {left.Need.Id}");
        return resolved.Errors.Count == 0 ? resolved : throw new UsageException(string.Join(Environment.NewLine, resolved.Errors));
    }

    /// <param name="newUsers">Also the changes for accounts created later (--new-users).</param>
    private static List<TweakReport> Evaluate(TweakEngine engine, IReadOnlyList<Tweak> tweaks, bool newUsers)
    {
        Console.WriteLine($"Checking {tweaks.Count} tweaks...");
        return tweaks.Select(t => engine.Evaluate(t, newUsers)).ToList();
    }

    /// <summary>Prints the pending changes and returns how many there are.</summary>
    private static int PrintPlan(IReadOnlyList<TweakReport> reports, bool compact)
    {
        var pending = reports.Where(r => r.HasWork).ToList();
        var changes = pending.Sum(r => r.Pending.Count());
        Console.WriteLine();
        if (pending.Count > 0)
            Console.WriteLine($"{changes} changes in {pending.Count} tweaks:");

        foreach (var group in pending.GroupBy(r => r.Tweak.Category))
        {
            if (compact)
            {
                var titles = group.Select(r => r.Tweak.Title).ToList();
                var shown = string.Join(", ", titles.Take(3)) + (titles.Count > 3 ? $", +{titles.Count - 3} more" : "");
                Console.WriteLine($"  {group.Key,-10} {shown}");
                continue;
            }
            Console.WriteLine();
            Console.WriteLine(group.Key);
            foreach (var r in group)
            {
                Console.WriteLine($"  + {r.Tweak.Id,-42} {r.Tweak.Title}" + (r.NeedsRestart ? " (restart)" : ""));
                foreach (var op in r.Pending)
                    Console.WriteLine($"      {op.Description}  (now {op.Evaluation.Current})");
            }
        }

        var unknown = reports.Where(r => r.State == TweakState.Unknown).ToList();
        Console.WriteLine();
        Console.WriteLine($"Already in place: {reports.Count(r => r.State == TweakState.Applied)}. "
            + $"Doesn't apply here: {reports.Count(r => r.State == TweakState.NotApplicable)}. "
            + $"Can't check: {unknown.Count}.");
        foreach (var r in unknown)
            Console.WriteLine($"  ? {r.Tweak.Id,-42} {r.StateReason}");
        // --new-users: the signed-in account's changes are made either way.
        foreach (var problem in reports.Where(r => r.NewAccountsProblem is not null).GroupBy(r => r.NewAccountsProblem!))
            Console.WriteLine($"Not made for new accounts ({problem.Count()} tweaks): {problem.Key.TrimEnd('.')}.");
        var restart = pending.Where(r => r.NeedsRestart).Select(r => r.Tweak.Title).ToList();
        if (restart.Count > 0)
            Console.WriteLine($"Needs a restart: {string.Join(", ", restart)}.");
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
            Console.WriteLine();
            Console.WriteLine($"Can't check which drivers Memory integrity may block: {e.Message}");
            return;
        }
        if (blockers.Count == 0)
            return;
        var one = blockers.Count == 1;
        Console.WriteLine();
        Console.WriteLine($"After the restart, Memory integrity may block {(one ? "this driver" : "these drivers")}, and what uses {(one ? "it" : "them")} can stop working. "
            + "Core isolation in Windows Security names any it finds incompatible.");
        foreach (var b in blockers)
            Console.WriteLine($"  {b.File}: " + (b.Kind == BlockerKind.KnownHole ? $"known security hole, {b.What}" : $"filter on {b.What}"));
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
        Console.WriteLine();
        foreach (var text in lines)
            Console.WriteLine(text);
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
        Console.WriteLine($"Not selected: {counts.GetValueOrDefault(Tier.Moderate)} moderate, {counts.GetValueOrDefault(Tier.Expert)} expert. "
            + "See them with \"zeroframe list --tier moderate\".");
    }

    // Leaving a tweak out never undoes it, so a tweak dropped from the defaults stays in effect until it is reverted.
    private static IReadOnlyList<LeftInEffect> Leftovers(Session session, Selection selection, out IReadOnlyList<string> unreadable) =>
        SelectionResolver.Leftovers(new SqliteJournalStore(session.Database).InEffect(out unreadable), SelectionResolver.Resolve(session.Catalog, selection),
            session.Platform.Facts);

    /// <param name="profile">The selection comes from a profile file rather than the saved one setup uses.</param>
    private static void PrintLeftovers(Session session, Selection selection, bool profile = false)
    {
        if (!session.IsElevated)
            return;
        var left = Leftovers(session, selection, out var unreadable);
        PrintUnreadable(unreadable);
        if (left.Count == 0)
            return;
        Console.WriteLine();
        Console.WriteLine(profile
            ? "Still in effect, but this profile doesn't make these changes (applying it leaves them as they are):"
            : "Still in effect, but setup no longer makes these changes (it leaves them as they are):");
        foreach (var l in left)
        {
            var title = session.Catalog.Find(l.TweakId)?.Title ?? "not in this version's catalog";
            Console.WriteLine($"  {l.TweakId,-42} {title}"
                + (l.Selected ? $": {Changes(l.Changes.Count)} it no longer makes"
                    : l.NoLongerApplies ? ", no longer applies to this PC"
                    : profile ? ", not in this profile" : ", not in your selection"));
            if (l.Selected)
            {
                foreach (var e in l.Changes)
                    Console.WriteLine($"      {e.Description}");
            }
            PrintFailedUndo(l, "      ");
        }
        Console.WriteLine($"  To undo them: zeroframe revert --all --tweak {string.Join(",", left.Select(l => l.TweakId))}");
        if (left.Any(l => l.Selected))
            Console.WriteLine("  Then run zeroframe setup: it makes the changes the selected tweaks still make again.");
    }

    private static void PrintUnreadable(IReadOnlyList<string> batches)
    {
        foreach (var id in batches)
            Console.WriteLine($"Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Skipped it here.");
    }

    /// <summary>Changes whose last undo failed, with the reason, so retrying isn't a guess.</summary>
    private static void PrintFailedUndo(LeftInEffect left, string indent)
    {
        foreach (var e in left.Changes.Where(e => e.Status == EntryStatus.RevertFailed))
            Console.WriteLine($"{indent}Last undo of \"{e.Description}\" failed: {e.Error}");
    }

    private static string Changes(int count) => count == 1 ? "1 change" : $"{count} changes";

    private static void PrintSelection(Selection selection, string source)
    {
        Console.WriteLine($"  Selection:  {source}; profiles {string.Join(", ", selection.Profiles)}");
        if (selection.Include.Length > 0)
            Console.WriteLine($"  Added:      {string.Join(", ", selection.Include)}");
        if (selection.Exclude.Length > 0)
            Console.WriteLine($"  Left out:   {string.Join(", ", selection.Exclude)}");
    }

    private static bool Confirm(string question, CommandLine line)
    {
        if (line.Has("yes"))
            return true;
        if (Console.IsInputRedirected)
            throw new UsageException("Can't ask for confirmation because input is redirected. Pass --yes.");
        Console.Write($"{question} [y/N] ");
        return Console.ReadLine()?.Trim().ToLowerInvariant() is "y" or "yes";
    }

    private static string StateText(TweakState state) => state switch
    {
        TweakState.Applied => "in place",
        TweakState.NotApplied => "not applied",
        TweakState.Partial => "partly applied",
        TweakState.NotApplicable => "doesn't apply here",
        _ => "can't check",
    };

    private static string Lower<T>(T value) where T : struct, Enum => value.ToString().ToLowerInvariant();
}
