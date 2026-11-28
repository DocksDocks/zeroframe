using Zeroframe.Cli;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The console the CLI's command tests capture. It is one per process, so every class that redirects it joins
/// <see cref="Collection"/>, whose tests run one at a time.
/// </summary>
internal static class CliConsole
{
    public const string Collection = "CLI console";

    /// <summary>Runs a command with what it writes to the console; a usage error ends it as Program does, with exit code 2.</summary>
    public static (int Code, string Out, string Error) Run(Func<int> command)
    {
        var (output, error) = (new StringWriter(), new StringWriter());
        var (previousOut, previousError) = (Console.Out, Console.Error);
        Console.SetOut(output);
        Console.SetError(error);
        try
        {
            int code;
            try
            {
                code = command();
            }
            catch (UsageException e)
            {
                Console.Error.WriteLine(e.Message);
                code = 2;
            }
            return (code, output.ToString(), error.ToString());
        }
        finally
        {
            Console.SetOut(previousOut);
            Console.SetError(previousError);
        }
    }
}
