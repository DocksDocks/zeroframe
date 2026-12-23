using System.Diagnostics;

namespace Zeroframe.Core.Tests;

/// <summary>
/// Runs an operation again only on its own evidence that another program held a file it needed. After a test's child
/// process exits, a program such as a malware scanner can open a file the child left for a moment, and Zeroframe counts a
/// held lock file as a live owner. Without that evidence the first result stands, so a slow or incomplete recovery still
/// fails the test. Checking the files around the run instead misses a holder that comes and goes while it runs.
/// </summary>
internal static class Eventually
{
    private const int ErrorSharingViolation = unchecked((int)0x80070020);
    private static readonly TimeSpan DefaultLimit = TimeSpan.FromSeconds(20);
    private static readonly TimeSpan Poll = TimeSpan.FromMilliseconds(50);

    /// <summary>
    /// Runs <paramref name="run"/> and returns its result unless <paramref name="held"/> finds in it that another handle
    /// refused the run, or the run threw such a refusal (<see cref="Refused"/>); any other exception is thrown at once. While
    /// refused, runs it again every <paramref name="poll"/> (50 ms by default) for up to <paramref name="limit"/> (20 s by
    /// default), then throws a TimeoutException with the last result or exception. A handle the test's own process leaked
    /// never lets go, so it still fails the test.
    /// </summary>
    public static T WhileHeld<T>(Func<T> run, Func<T, bool>? held = null, TimeSpan? limit = null, TimeSpan? poll = null)
    {
        var deadline = limit ?? DefaultLimit;
        var interval = poll ?? Poll;
        var clock = Stopwatch.StartNew();
        while (true)
        {
            T value = default!;
            IOException? refusal = null;
            try
            {
                value = run();
                if (held?.Invoke(value) != true)
                    return value;
            }
            catch (IOException e) when (Refused(e))
            {
                refusal = e;
            }
            if (clock.Elapsed >= deadline)
            {
                var last = refusal is null ? $"the last result was {value}" : $"the last run failed: {refusal.Message}";
                throw new TimeoutException($"Another handle still refused the operation {deadline.TotalSeconds:0.###} s on; {last}.", refusal);
            }
            Thread.Sleep(interval);
        }
    }

    /// <summary>
    /// Whether <paramref name="failure"/> is another handle's refusal: a sharing violation, which the change lease also
    /// carries when it refuses a lock file held without a lease row.
    /// </summary>
    public static bool Refused(Exception? failure) => failure is IOException { HResult: ErrorSharingViolation };
}
