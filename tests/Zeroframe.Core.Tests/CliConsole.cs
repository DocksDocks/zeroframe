using Zeroframe.Cli;

namespace Zeroframe.Core.Tests;

/// <summary>Captures CLI command output through per-call writers without touching process-global console streams.</summary>
internal static class CliConsole
{
    /// <summary>Runs a command with isolated output and error writers; a usage error ends it as Program does, with exit code 2.</summary>
    public static (int Code, string Out, string Error) Run(Func<TextWriter, TextWriter, int> command)
    {
        using var output = new StringWriter();
        using var error = new StringWriter();
        int code;
        try
        {
            code = command(output, error);
        }
        catch (UsageException e)
        {
            using var errorWriter = new PrintableWriter(error);
            if (e.Lines is { Count: > 0 } lines)
            {
                foreach (var line in lines)
                    errorWriter.WriteLine(line);
            }
            else
            {
                errorWriter.WriteLine(e.Message);
            }
            code = 2;
        }
        return (code, output.ToString(), error.ToString());
    }
}
