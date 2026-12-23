using System.Text;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Cli;

internal static class Program
{
    public static int Main(string[] args)
    {
        Console.OutputEncoding = Encoding.UTF8;
        return Run(args, Console.Error);
    }

    internal static int Run(string[] args, TextWriter errorOutput, Func<CommandLine, int>? execute = null)
    {
        // The errors below, which can quote text from the PC, follow the output rule of the commands.
        var error = new PrintableWriter(errorOutput);
        try
        {
            var line = CommandLine.Parse(args);
            return execute is null ? Commands.Run(line) : execute(line);
        }
        catch (UsageException e)
        {
            error.WriteLine(e.Message);
            error.WriteLine("See \"zeroframe help\".");
            return 2;
        }
        catch (NeedsAdminException)
        {
            error.WriteLine("This needs admin rights. Open Terminal as administrator and run:");
            error.WriteLine("  " + string.Join(' ', args.Prepend(Environment.ProcessPath ?? "zeroframe").Select(CommandLine.Quote)));
            return 1;
        }
        catch (SqliteException e)
        {
            error.WriteLine(SqliteErrorMessage(e));
            return 1;
        }
        catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException or ChangeRefusedException)
        {
            error.WriteLine(e.Message);
            return 1;
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // A WMI failure and the like: say what failed instead of a stack trace.
            error.WriteLine($"Zeroframe stopped: {e.Message} ({e.GetType().Name})");
            return 1;
        }
    }

    /// <summary>A concise, actionable message for a SQLite storage failure without raw SQL or stack traces.</summary>
    internal static string SqliteErrorMessage(SqliteException e) => e.SqliteErrorCode switch
    {
        // SQLITE_BUSY (5), SQLITE_LOCKED (6)
        5 or 6 => "Zeroframe's data file is busy. Close any other Zeroframe window or wait a moment, then try again.",
        // SQLITE_PERM (3), SQLITE_READONLY (8), SQLITE_CANTOPEN (14)
        3 or 8 or 14 => "Can't open Zeroframe's data file. Check permissions on %ProgramData%\\Zeroframe and try again.",
        // SQLITE_FULL (13)
        13 => "Can't write to Zeroframe's data file because the disk is full. Free some space and try again.",
        // SQLITE_CORRUPT (11), SQLITE_NOTADB (26)
        11 or 26 => "Zeroframe's data file is damaged or unreadable. Check %ProgramData%\\Zeroframe\\zeroframe.db before making further changes.",
        _ => $"Can't read or write Zeroframe's data file (storage error {e.SqliteErrorCode}). Check %ProgramData%\\Zeroframe and try again.",
    };
}
