using System.Text;
using Zeroframe.Cli;
using Zeroframe.Core.Sessions;

Console.OutputEncoding = Encoding.UTF8;
try
{
    return Commands.Run(CommandLine.Parse(args));
}
catch (UsageException e)
{
    Console.Error.WriteLine(e.Message);
    Console.Error.WriteLine("See \"zeroframe help\".");
    return 2;
}
catch (NeedsAdminException)
{
    Console.Error.WriteLine("This needs admin rights. Open Terminal as administrator and run:");
    Console.Error.WriteLine("  " + string.Join(' ', args.Prepend(Environment.ProcessPath ?? "zeroframe").Select(CommandLine.Quote)));
    return 1;
}
catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException or ChangeRefusedException)
{
    Console.Error.WriteLine(e.Message);
    return 1;
}
catch (Exception e) when (e is not OutOfMemoryException)
{
    // A damaged database, a WMI failure and the like: say what failed instead of a stack trace.
    Console.Error.WriteLine($"Zeroframe stopped: {e.Message} ({e.GetType().Name})");
    return 1;
}
