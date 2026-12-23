using System.Security.Cryptography;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Scan;

namespace Zeroframe.Cli;

internal static partial class Commands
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
            ["status"] = Status,
            ["list"] = List,
            ["show"] = Show,
            ["operations"] = Operations,
            ["plan"] = Plan,
            ["scan"] = Scan,
            ["drivers"] = Drivers,
            ["nvidia"] = Nvidia,
            ["checklist"] = Checklist,
            ["apply"] = (line, session) => Apply(line, setup: false, session),
            ["setup"] = (line, session) => Apply(line, setup: true, session),
            ["select"] = Select,
            ["history"] = History,
            ["revert"] = Revert,
            ["export-profile"] = ExportProfile,
        };

    private static readonly HashSet<string> VerbKeys = Verbs.Keys.ToHashSet(StringComparer.Ordinal);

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
        IReadOnlyList<IGameModule> modules = session is not null
            ? [.. session.GameSettingsFolders.Select(g => g.Game)]
            : GameModules.All;
        if (GameModules.Refusals(modules, VerbKeys) is { Count: > 0 } refusals)
            throw new InvalidDataException("A game's commands clash with Zeroframe's:\n" + string.Join("\n", refusals));
        if (Verbs.TryGetValue(line.Verb, out var command))
            return command(line, session);
        if (Games(session).FirstOrDefault(g => g.Game.Id == line.Verb) is { Game.Settings: { } settings } game)
            return Game(line, game.Game, settings, game.Root, session);
        throw new UsageException($"Unknown command \"{line.Verb}\".");
    }

    /// <summary>The games whose settings the CLI reads: the session's, or each module's in this account's profile.</summary>
    private static IReadOnlyList<GameSettingsFolder> Games(Session? session) => session?.GameSettingsFolders ?? GameModules.SettingsFolders();

    private static Session SessionOrDefault(Session? session) => session ?? new Session();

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

    /// <summary>
    /// Prints a line of the engine's log. A line can hold an error that names a profile or a program of the PC, which stays on
    /// its line (<see cref="NvidiaAudit.Printable"/>).
    /// </summary>
    private static void PrintEngineLine(string line) => Console.WriteLine(NvidiaAudit.Printable(line));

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
