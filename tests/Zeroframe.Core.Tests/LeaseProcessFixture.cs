using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>Owns precisely one test child; CrashAsync closes its handle without running the acquisition's disposal.</summary>
internal sealed class LeaseProcessFixture : IAsyncDisposable
{
    private static readonly TimeSpan Deadline = TimeSpan.FromSeconds(20);
    private readonly SqliteConnection _connection;
    private readonly Process _process;
    private readonly Task<string> _errors;
    private bool _disposed;

    private LeaseProcessFixture(SqliteConnection connection, Process process, Task<string> errors, string holder)
    {
        _connection = connection;
        _process = process;
        _errors = errors;
        Holder = holder;
    }

    public string Holder { get; }

    public static async Task<LeaseProcessFixture> StartAsync(TempDatabase database, DateTimeOffset now, LeaseRequest request)
    {
        var start = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "LeaseProbe", "Zeroframe.LeaseProbe.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        start.ArgumentList.Add(database.FilePath);
        start.ArgumentList.Add(now.ToUniversalTime().ToString("O", CultureInfo.InvariantCulture));
        start.ArgumentList.Add(JsonSerializer.Serialize(request));
        var child = new Process { StartInfo = start };
        SqliteConnection? connection = null;
        Task<string>? errors = null;
        var started = false;
        try
        {
            connection = database.Database.Open();
            // Other tests clear every pool during TempDatabase cleanup. Keep a borrowed connection with its WAL
            // shared-memory lock initialized, so the killed child is never the last owner of that mapping.
            using (var command = connection.CreateCommand())
            {
                command.CommandText = "SELECT COUNT(*) FROM change_lease;";
                command.ExecuteScalar();
            }
            if (!(started = child.Start()))
                throw new IOException("The owned lease probe did not start.");
            errors = child.StandardError.ReadToEndAsync();
            var holder = await child.StandardOutput.ReadLineAsync().WaitAsync(Deadline);
            if (string.IsNullOrWhiteSpace(holder))
            {
                await child.WaitForExitAsync().WaitAsync(Deadline);
                throw new IOException($"The owned lease probe exited without acquiring: {await errors}");
            }
            return new LeaseProcessFixture(connection, child, errors, holder);
        }
        catch
        {
            try
            {
                if (started)
                {
                    if (!child.HasExited)
                        child.Kill(entireProcessTree: false);
                    await child.WaitForExitAsync();
                    if (errors is not null)
                        await errors;
                }
            }
            finally
            {
                try
                {
                    child.Dispose();
                }
                finally
                {
                    connection?.Dispose();
                }
            }
            throw;
        }
    }

    /// <summary>
    /// Ends the child without its disposal. Another program, such as a malware scanner, can still open its lock file for a
    /// moment after it exits, so a test that expects the holder gone retries that operation (<see cref="Eventually"/>).
    /// </summary>
    public async Task CrashAsync()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (!_process.HasExited)
            _process.Kill(entireProcessTree: false);
        await _process.WaitForExitAsync().WaitAsync(Deadline);
        await _errors;
    }

    public async ValueTask DisposeAsync()
    {
        if (_disposed)
            return;
        _disposed = true;
        try
        {
            if (!_process.HasExited)
            {
                try
                {
                    await _process.StandardInput.WriteLineAsync("release").WaitAsync(Deadline);
                    await _process.StandardInput.FlushAsync().WaitAsync(Deadline);
                    await _process.WaitForExitAsync().WaitAsync(Deadline);
                }
                catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException)
                {
                    if (!_process.HasExited)
                        _process.Kill(entireProcessTree: false);
                    await _process.WaitForExitAsync();
                }
            }
            await _errors;
        }
        finally
        {
            try
            {
                _process.Dispose();
                // A killed child leaves its committed row for the test. Cleanup never removes a replacement owner's row.
                using var command = _connection.CreateCommand();
                command.CommandText = "DELETE FROM change_lease WHERE holder = $holder;";
                command.Parameters.AddWithValue("$holder", Holder);
                command.ExecuteNonQuery();
            }
            finally
            {
                _connection.Dispose();
            }
        }
    }
}
