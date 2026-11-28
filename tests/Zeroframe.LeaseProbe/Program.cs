using System.Globalization;
using System.Text.Json;
using Zeroframe.Core.Storage;

if (args.Length != 3)
    throw new ArgumentException("Expected database path, frozen UTC time, and lease request JSON.");

var database = new ZeroframeDatabase(args[0], secure: false);
var now = DateTimeOffset.ParseExact(args[1], "O", CultureInfo.InvariantCulture, DateTimeStyles.None);
var request = JsonSerializer.Deserialize<LeaseRequest>(args[2]) ?? throw new ArgumentException("Missing lease request.");
var result = new ChangeLease(database, new FrozenClock(now)).TryAcquire(request);
if (result is not LeaseResult.Acquired acquired)
    throw new InvalidOperationException($"The lease probe could not acquire ownership: {result}.");
using var owner = acquired.Owner;
Console.WriteLine(owner.Holder);
await Console.Out.FlushAsync();
// EOF also releases normally. Only termination by the owning fixture simulates a crash and retains the row.
var command = await Console.In.ReadLineAsync();
if (command is not null and not "release")
    throw new ArgumentException("Unknown lease probe command.");

internal sealed class FrozenClock(DateTimeOffset now) : TimeProvider
{
    public override DateTimeOffset GetUtcNow() => now;
}
