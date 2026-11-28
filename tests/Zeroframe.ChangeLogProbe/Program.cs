using System.Globalization;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;

if (args.Length != 4)
    throw new ArgumentException("Expected isolated test root, frozen UTC time, file byte limit, and lock timeout milliseconds.");
if (!Path.IsPathFullyQualified(args[0]))
    throw new ArgumentException("The isolated test root must be an absolute path.");
var root = Path.GetFullPath(args[0]);
if (!Directory.Exists(root) || root == Path.GetPathRoot(root) || (File.GetAttributes(root) & FileAttributes.ReparsePoint) != 0)
    throw new ArgumentException("The isolated test root must be an existing plain, non-root directory.");
var now = DateTimeOffset.ParseExact(args[1], "O", CultureInfo.InvariantCulture, DateTimeStyles.None);
var limit = int.Parse(args[2], CultureInfo.InvariantCulture);
var timeout = TimeSpan.FromMilliseconds(int.Parse(args[3], CultureInfo.InvariantCulture));
// Every writable path is derived from this fixture-supplied root; the helper never uses the production factory.
var data = Path.Combine(root, "data");
var sidecar = Path.Combine(data, "logs", ".changes-lock");
var log = JsonChangeLog.CreateForTests(data, ChangeProcess.App, new FrozenClock(now), secure: false,
    maxFileBytes: limit, lockTimeout: timeout);
FileStream? held = null;
try
{
    await Reply("ready");
    while (await Console.In.ReadLineAsync() is { } command)
    {
        var parts = command.Split(' ');
        switch (parts[0])
        {
            case "write" when parts.Length == 2:
                Write(parts[1]);
                await Reply("written 1");
                break;
            case "prepare" when parts.Length == 3:
                var count = int.Parse(parts[2], CultureInfo.InvariantCulture);
                if (count is < 1 or > 64)
                    throw new ArgumentException("A probe burst must contain between one and 64 records.");
                if (!await WaitForGo())
                    return;
                for (var index = 0; index < count; index++)
                    Write(parts[1] + "-" + index.ToString("D3", CultureInfo.InvariantCulture));
                await Reply("written " + count.ToString(CultureInfo.InvariantCulture));
                break;
            case "prepare-one" when parts.Length == 2:
                if (!await WaitForGo())
                    return;
                Write(parts[1]);
                await Reply("written 1");
                break;
            case "hold" when parts.Length == 1 && held is null:
                held = File.Open(sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
                await Reply("held");
                break;
            case "unlock" when parts.Length == 1 && held is not null:
                held.Dispose();
                held = null;
                await Reply("unlocked");
                break;
            case "release" when parts.Length == 1:
                return;
            default:
                throw new ArgumentException("Unknown change-log probe command or invalid lock state.");
        }
    }
}
finally
{
    // EOF and release close normally; only the owning fixture's explicit termination simulates process death.
    held?.Dispose();
}

void Write(string batchId)
{
    var value = new ChangeEvent(batchId, BatchKind.Tweaks, ChangeRunKind.Apply, ChangeEventKind.Tweak,
        ChangeOutcome.Succeeded, "tweak-é-漢-\"quoted\"\nnext\\segment", new ChangeDiagnostic(ChangeMessage.Completed), TimeSpan.Zero);
    var status = log.TryWrite(in value);
    if (status != ChangeWriteStatus.Written)
        throw new InvalidOperationException($"The change-log probe could not write its fixture record: {status}.");
}

static async Task<bool> WaitForGo()
{
    await Reply("armed");
    return (await Console.In.ReadLineAsync()) switch
    {
        "go" => true,
        null or "release" => false,
        _ => throw new ArgumentException("An armed probe requires its owning fixture's go command."),
    };
}

static async Task Reply(string value)
{
    await Console.Out.WriteLineAsync(value);
    await Console.Out.FlushAsync();
}

internal sealed class FrozenClock(DateTimeOffset now) : TimeProvider
{
    public override DateTimeOffset GetUtcNow() => now;
}
