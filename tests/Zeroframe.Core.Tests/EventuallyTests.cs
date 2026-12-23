using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>When the test helper retries: only on the run's own evidence that another handle held a file it needed.</summary>
public sealed class EventuallyTests : IDisposable
{
    private readonly TempFolder _folder = new();
    private readonly string _lockFile;

    public EventuallyTests() => _lockFile = _folder.Write("owner.lock", "");

    public void Dispose() => _folder.Dispose();

    private FileStream Hold() => new(_lockFile, FileMode.Open, FileAccess.Read, FileShare.None);

    private void OpenExclusively()
    {
        using (File.Open(_lockFile, FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
    }

    [Fact]
    public void A_result_that_wasnt_refused_stands_at_once_even_while_another_handle_holds_the_file()
    {
        using var holder = Hold();
        var calls = 0;

        var result = Eventually.WhileHeld(() => ++calls, held: _ => false);

        // A second call might give another result, but the run wasn't refused: a retry would hide a slow or failed operation.
        Assert.Equal((1, 1), (result, calls));
    }

    [Fact]
    public void An_io_error_other_than_a_holders_refusal_is_thrown_at_once()
    {
        var calls = 0;

        var error = Assert.Throws<IOException>(() => Eventually.WhileHeld<int>(() =>
        {
            calls++;
            throw new IOException("Couldn't open the change ownership file (Access is denied.).", unchecked((int)0x80070005));
        }));

        Assert.Equal(1, calls);
        Assert.StartsWith("Couldn't open the change ownership file", error.Message);
    }

    [Fact]
    public void A_sharing_violation_from_contention_that_starts_and_ends_inside_the_run_runs_it_again()
    {
        var calls = 0;

        var opened = Eventually.WhileHeld(() =>
        {
            calls++;
            // A program takes the file after the run starts and lets go before it ends: the file is free on either side.
            using var scanner = calls == 1 ? Hold() : null;
            OpenExclusively();
            return true;
        }, poll: TimeSpan.FromMilliseconds(5));

        Assert.Equal((true, 2), (opened, calls));
    }

    [Fact]
    public void The_change_leases_refusal_of_a_lock_file_held_without_a_lease_runs_the_check_again()
    {
        using var database = new TempDatabase();
        var lease = new ChangeLease(database.Database);
        // Makes the lock file, with no lease row.
        Assert.Null(lease.Current());
        var calls = 0;

        var current = Eventually.WhileHeld(() =>
        {
            calls++;
            using var scanner = calls == 1 ? new FileStream(database.FilePath + LeaseOwnerFile.Suffix, FileMode.Open, FileAccess.Read, FileShare.None) : null;
            return lease.Current();
        }, poll: TimeSpan.FromMilliseconds(5));

        Assert.Null(current);
        Assert.Equal(2, calls);
    }

    [Fact]
    public void Invalid_lease_metadata_on_a_free_lock_file_is_thrown_at_once()
    {
        using var database = new TempDatabase();
        var lease = new ChangeLease(database.Database);
        Assert.Null(lease.Current());
        using (var connection = database.Database.Open())
        using (var command = connection.CreateCommand())
        {
            command.CommandText = """
                INSERT INTO change_lease (id, holder, purpose, pid, resources, expires_at)
                VALUES (1, 'other', 'apply', 0, '[]', '2026-01-01T00:00:00.0000000+00:00');
                """;
            command.ExecuteNonQuery();
        }
        var calls = 0;

        var error = Assert.Throws<IOException>(() => Eventually.WhileHeld(() =>
        {
            calls++;
            return lease.Current();
        }));

        // The same text as a lock file held without a lease, but nothing holds the file: a retry can't help.
        Assert.StartsWith("The change ownership file is held without valid lease metadata", error.Message);
        Assert.Equal(1, calls);
    }

    [Fact]
    public async Task While_another_handle_refuses_the_run_it_runs_again_until_the_holder_lets_go()
    {
        var holder = Hold();
        var calls = 0;
        var release = Task.Run(async () =>
        {
            await Task.Delay(TimeSpan.FromMilliseconds(25));
            holder.Dispose();
        });
        try
        {
            // Stands in for an operation that reports the holder's refusal in its result, such as a busy lease.
            var free = Eventually.WhileHeld(() =>
            {
                calls++;
                try
                {
                    OpenExclusively();
                    return true;
                }
                catch (IOException)
                {
                    return false;
                }
            }, held: opened => !opened, poll: TimeSpan.FromMilliseconds(5));

            Assert.True(free);
            Assert.True(calls > 1);
            await release;
        }
        finally
        {
            holder.Dispose();
        }
    }

    [Fact]
    public void A_holder_that_never_lets_go_ends_in_a_timeout_with_the_last_refusal()
    {
        using var holder = Hold();
        var limit = TimeSpan.FromMilliseconds(40);
        var poll = TimeSpan.FromMilliseconds(5);

        var busy = Assert.Throws<TimeoutException>(() => Eventually.WhileHeld(() => "busy", held: result => result == "busy", limit, poll));
        var failed = Assert.Throws<TimeoutException>(() => Eventually.WhileHeld(() => { OpenExclusively(); return true; }, limit: limit, poll: poll));

        Assert.Contains("the last result was busy", busy.Message);
        Assert.Contains(_lockFile, failed.Message);
        Assert.IsType<IOException>(failed.InnerException);
    }
}
