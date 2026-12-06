using System.Text;
using Zeroframe.Cli;
using Zeroframe.Core.Sessions;

Console.OutputEncoding = Encoding.UTF8;
// The errors below, which can quote text from the PC, follow the output rule of the commands.
var error = new PrintableWriter(Console.Error);
try
{
    return Commands.Run(CommandLine.Parse(args));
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
catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException or ChangeRefusedException)
{
    error.WriteLine(e.Message);
    return 1;
}
catch (Exception e) when (e is not OutOfMemoryException)
{
    // A damaged database, a WMI failure and the like: say what failed instead of a stack trace.
    error.WriteLine($"Zeroframe stopped: {e.Message} ({e.GetType().Name})");
    return 1;
}
