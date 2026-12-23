namespace Zeroframe.Cli;

/// <summary>
/// Per-async-flow console streams for CLI commands, wrapped in <see cref="PrintableWriter"/> so commands never mutate
/// process-global <see cref="Console.Out"/> or <see cref="Console.Error"/> and tests can run in parallel.
/// </summary>
internal static class CliOutput
{
    private static readonly AsyncLocal<TextWriter?> CurrentOut = new();
    private static readonly AsyncLocal<TextWriter?> CurrentError = new();

    public static TextWriter Out => CurrentOut.Value ?? Console.Out;

    public static TextWriter Error => CurrentError.Value ?? Console.Error;

    public static IDisposable Scope(TextWriter output, TextWriter error)
    {
        var previousOut = CurrentOut.Value;
        var previousError = CurrentError.Value;
        var wrappedOut = new PrintableWriter(output);
        var wrappedError = new PrintableWriter(error);
        CurrentOut.Value = wrappedOut;
        CurrentError.Value = wrappedError;
        return new Reset(previousOut, previousError, wrappedOut, wrappedError);
    }

    private sealed class Reset(TextWriter? previousOut, TextWriter? previousError, PrintableWriter wrappedOut, PrintableWriter wrappedError) : IDisposable
    {
        private bool _disposed;

        public void Dispose()
        {
            if (_disposed)
                return;
            _disposed = true;
            try
            {
                wrappedOut.Dispose();
            }
            finally
            {
                try
                {
                    wrappedError.Dispose();
                }
                finally
                {
                    CurrentOut.Value = previousOut;
                    CurrentError.Value = previousError;
                }
            }
        }
    }
}
