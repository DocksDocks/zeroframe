using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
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
          host --stdio            Run the NDJSON RPC host over standard I/O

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
            ["host"] = (line, _) => HostStdioCommand.Run(line),
        };

    private static readonly HashSet<string> VerbKeys = Verbs.Keys.ToHashSet(StringComparer.Ordinal);

    /// <summary>
    /// Runs the command of <paramref name="line"/>. Each command writes through <see cref="CliOutput"/> wrapped in
    /// <see cref="PrintableWriter"/>, the output rule of the CLI, without mutating process-global console streams.
    /// </summary>
    /// <param name="session">
    /// For the commands that change the undo journal or the saved selection, plan, history, export-profile and the games':
    /// tests pass one on a fake PC, with games of their own.
    /// </param>
    /// <exception cref="InvalidDataException">A game's id is one of <see cref="Verbs"/>: no command runs.</exception>
    public static int Run(CommandLine line, Session? session = null, TextWriter? output = null, TextWriter? error = null)
    {
        using var _ = CliOutput.Scope(output ?? Console.Out, error ?? Console.Error);
        return RunCommand(line, session);
    }

    private static int RunCommand(CommandLine line, Session? session)
    {
        IReadOnlyList<IGameModule> modules = session is not null
            ? [.. session.GameSettingsFolders.Select(g => g.Game)]
            : GameModules.All;
        if (GameModules.Refusals(modules, VerbKeys) is { Count: > 0 } refusals)
            throw new InvalidDataException("A game's commands clash with Zeroframe's: " + string.Join("; ", refusals));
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
        foreach (var text in HelpBeforeGames.Split('\n'))
            CliOutput.Out.WriteLine(text.TrimEnd('\r'));
        foreach (var game in Games(session))
            foreach (var text in GameHelp(game.Game))
                CliOutput.Out.WriteLine(text);
        foreach (var text in HelpAfterGames.Split('\n'))
            CliOutput.Out.WriteLine(text.TrimEnd('\r'));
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
        CliOutput.Out.WriteLine("Restarting Explorer...");
        CliOutput.Out.WriteLine(ExplorerRestart.Run(session.Platform).Message);
    }

    /// <summary>
    /// Prints a line of the engine's log. A line can hold an error that names a profile or a program of the PC, which stays on
    /// its line (<see cref="NvidiaAudit.Printable"/>).
    /// </summary>
    private static void PrintEngineLine(string line) => CliOutput.Out.WriteLine(NvidiaAudit.Printable(line));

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
    /// the same folder, .zeroframe-&lt;8 hexadecimal digits&gt;.tmp, protected with a current-user-only DACL while staged: a name
    /// made from the path's name could pass the 255 characters that a name can have. Then it puts that file at the path, so a
    /// write that fails leaves an existing file as it was. A regular file at the path is replaced with File.Replace and a
    /// temporary backup (recovering the backup on Win32 1176/1177), which gives the new file the old file's access control list
    /// and attributes; a new file or replaced reparse point restores inherited destination-folder permissions best-effort after
    /// the move, and a reparse point at the path is replaced as a name, not the target that it points to. When the write or the
    /// replacement fails, it cleans up the temporary file best-effort without masking the original error. A process that ends
    /// before that leaves the new file: the verify scripts remove it by its name (Remove-VerifyFolder in
    /// .agents/skills/verify/scripts/JobLauncher.ps1).
    /// </summary>
    /// <param name="overwrite">
    /// The command may replace an existing file. Without it, a file that came after the check of <see cref="NewFile"/> stays,
    /// and the save gets the refusal of that check.
    /// </param>
    /// <param name="replace">Test seam for replacing an existing regular file; defaults to <see cref="File.Replace(string, string, string?)"/>.</param>
    internal static void SaveFile(string path, byte[] content, bool overwrite, Action<string, string, string>? replace = null)
    {
        var directory = Path.GetDirectoryName(path)!;
        var temporary = TempPath(directory);
        // CreateNew with a protected current-user DACL, before cleanup starts: cleanup deletes only a file that this save made.
        var file = new FileInfo(temporary).Create(FileMode.CreateNew, FileSystemRights.Write, FileShare.None, 4096,
            FileOptions.None, CurrentUserSecurity());
        try
        {
            using (file)
                file.Write(content);
            if (!overwrite)
            {
                File.Move(temporary, path, overwrite: false);
                RestoreInheritedAccess(path);
                return;
            }
            if (!File.Exists(path))
            {
                try
                {
                    File.Move(temporary, path, overwrite: false);
                    RestoreInheritedAccess(path);
                    return;
                }
                catch (IOException) when (File.Exists(path))
                {
                    // Another writer created path after the check; fall through to replace it.
                }
            }
            FileAttributes attributes;
            try
            {
                attributes = File.GetAttributes(path);
            }
            catch (FileNotFoundException)
            {
                File.Move(temporary, path, overwrite: false);
                RestoreInheritedAccess(path);
                return;
            }
            if ((attributes & FileAttributes.ReparsePoint) != 0)
            {
                File.Move(temporary, path, overwrite: true);
                RestoreInheritedAccess(path);
                return;
            }
            var backup = TempPath(directory);
            while (backup.Equals(temporary, StringComparison.OrdinalIgnoreCase))
                backup = TempPath(directory);
            replace ??= static (src, dst, bak) => File.Replace(src, dst, bak);
            // ReplaceFileW has an inherent narrow window in untrusted shared folders where a concurrent writer could swap
            // path with a symlink between the reparse-point check and replacement.
            try
            {
                replace(temporary, path, backup);
            }
            catch (FileNotFoundException) when (!File.Exists(path) && File.Exists(temporary))
            {
                TryDelete(backup);
                File.Move(temporary, path, overwrite: false);
                RestoreInheritedAccess(path);
                return;
            }
            catch (IOException e) when (e.HResult is unchecked((int)0x80070498) or unchecked((int)0x80070499))
            {
                // ERROR_UNABLE_TO_MOVE_REPLACEMENT (1176) / ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 (1177):
                // the original file may have moved to backup before replacement failed, so put it back before rethrowing.
                if (!File.Exists(path) && File.Exists(backup))
                {
                    try
                    {
                        File.Move(backup, path, overwrite: false);
                    }
                    catch (Exception restoreError) when (restoreError is IOException or UnauthorizedAccessException)
                    {
                        throw new IOException($"Couldn't replace {path} or restore the original file from {backup}: {restoreError.Message}", e);
                    }
                }
                else if (File.Exists(path) && File.Exists(backup))
                {
                    TryDelete(backup);
                }
                throw;
            }
            catch
            {
                if (File.Exists(path) && File.Exists(backup))
                    TryDelete(backup);
                throw;
            }
            TryDelete(backup);
        }
        catch (IOException) when (!overwrite && File.Exists(path))
        {
            TryDelete(temporary);
            throw Exists(path);
        }
        catch
        {
            TryDelete(temporary);
            throw;
        }
    }

    private static FileSecurity CurrentUserSecurity()
    {
        using var identity = WindowsIdentity.GetCurrent();
        var security = new FileSecurity();
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.AddAccessRule(new FileSystemAccessRule(identity.User!, FileSystemRights.FullControl, AccessControlType.Allow));
        return security;
    }

    private static void RestoreInheritedAccess(string path)
    {
        try
        {
            using var identity = WindowsIdentity.GetCurrent();
            var info = new FileInfo(path);
            var security = info.GetAccessControl(AccessControlSections.Access);
            security.RemoveAccessRule(new FileSystemAccessRule(identity.User!, FileSystemRights.FullControl, AccessControlType.Allow));
            security.SetAccessRuleProtection(isProtected: false, preserveInheritance: false);
            info.SetAccessControl(security);
        }
        catch (Exception e) when (e is UnauthorizedAccessException or IOException or InvalidOperationException or PlatformNotSupportedException)
        {
            // Best-effort so filesystems without NTFS ACLs (e.g. FAT/exFAT) or restricted folders still commit cleanly.
        }
    }

    private static string TempPath(string directory) =>
        Path.Combine(directory, $".zeroframe-{RandomNumberGenerator.GetHexString(8, lowercase: true)}.tmp");

    private static void TryDelete(string path)
    {
        try
        {
            if (File.Exists(path))
                File.Delete(path);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // Best-effort cleanup so a secondary delete error never masks the primary failure.
        }
    }

    private static void PrintUnreadable(IReadOnlyList<string> batches)
    {
        foreach (var id in batches)
            CliOutput.Out.WriteLine($"Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Skipped it here.");
    }

    /// <summary>Changes whose last undo failed, with the reason, so retrying isn't a guess.</summary>
    private static void PrintFailedUndo(LeftInEffect left, string indent)
    {
        foreach (var e in left.Changes.Where(e => e.Status == EntryStatus.RevertFailed))
            CliOutput.Out.WriteLine($"{indent}Last undo of \"{NvidiaAudit.Printable(e.Description)}\" failed: {NvidiaAudit.Printable(e.Error ?? "")}");
    }

    private static void PrintSelection(Selection selection, string source)
    {
        CliOutput.Out.WriteLine($"  Selection:  {source}; profiles {string.Join(", ", selection.Profiles)}");
        if (selection.Include.Length > 0)
            CliOutput.Out.WriteLine($"  Added:      {string.Join(", ", selection.Include)}");
        if (selection.Exclude.Length > 0)
            CliOutput.Out.WriteLine($"  Left out:   {string.Join(", ", selection.Exclude)}");
    }

    private static bool Confirm(string question, CommandLine line)
    {
        if (line.Has("yes"))
            return true;
        if (Console.IsInputRedirected)
            throw new UsageException("Can't ask for confirmation because input is redirected. Pass --yes.");
        CliOutput.Out.Write($"{question} [y/N] ");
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
