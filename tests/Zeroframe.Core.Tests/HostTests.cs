using System.Collections.Concurrent;
using System.ComponentModel;
using System.Security.Principal;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;
using Zeroframe.Host;
using Zeroframe.Host.Contract;

namespace Zeroframe.Core.Tests;

public abstract class HostTestBase
{
    protected static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private sealed class FakeSystem : ISystemReader
    {
        public OsInfo Os() => new("Windows 11 Pro", "26H2", "26300.9711");

        public IReadOnlyList<GpuInfo> Gpus() => [new("NVIDIA GeForce RTX 4070", "32.0.16.1088", FakeChecklistSources.Gpu)];

        public bool? MemoryIntegrityRunning() => true;
    }

    /// <summary>A host on a fake PC, recording the events it publishes.</summary>
    internal sealed class TestHost : IHostEvents, IDisposable
    {
        private readonly ConcurrentQueue<JsonElement> _events = new();
        private readonly ConcurrentDictionary<string, TaskCompletionSource<JsonElement>> _finished = new();
        /// <summary>Calls still being handled, such as an undo, which runs inside its call.</summary>
        private readonly ConcurrentDictionary<Task<string>, byte> _calls = new();
        private int _platforms;

        /// <param name="otherAccount">The account the app runs as when it isn't the signed-in user's.</param>
        /// <param name="games">Games whose settings the host reads beside VALORANT's (<see cref="Valorant"/>).</param>
        /// <param name="catalog">The tweaks the host offers; the embedded catalog when null.</param>
        public TestHost(bool elevated = true, OtherAccount? otherAccount = null, TimeProvider? time = null, IChangeLog? changeLog = null,
            FakePlatform? platform = null, IReadOnlyList<GameSettingsFolder>? games = null, Action<string>? readTiming = null,
            TweakCatalog? catalog = null, RpcObserver? observer = null)
        {
            Catalog = catalog ?? HostTestBase.Catalog;
            Platform = platform ?? FakePlatform.FreshInstall(Catalog);
            Data = elevated ? new TempDatabase() : null;
            Dispatcher = new RpcDispatcher(new HostServices
            {
                Platform = () =>
                {
                    Interlocked.Increment(ref _platforms);
                    PlatformCreating?.Invoke();
                    return Platform.Context;
                },
                Backups = Platform.Backups,
                Facts = Platform.Facts,
                Registry = Platform.Registry,
                Processes = Platform.Processes,
                Catalog = Catalog,
                Checklist = ChecklistCatalog.LoadEmbedded(),
                System = new FakeSystem(),
                ScanSources = () =>
                {
                    var sources = new FakeScanSources();
                    Scan?.Invoke(sources);
                    return sources;
                },
                ChecklistSources = () => ChecklistSources(),
                GameSettingsFolders = [new(ValorantModule.Instance, Valorant.Root), .. games ?? []],
                Elevated = elevated,
                OtherAccount = otherAccount,
                Time = time ?? TimeProvider.System,
                ChangeLog = changeLog,
                Database = () => OpenFailure is { } failure ? throw failure : Data!.Database,
                // Never the real one: a test must not restart the PC it runs on.
                Restart = () =>
                {
                    Restarting?.Invoke();
                    Interlocked.Increment(ref _restarts);
                },
            }, this, readTiming, observer);
        }

        private int _restarts;

        /// <summary>How many times the host asked Windows to restart.</summary>
        public int Restarts => Volatile.Read(ref _restarts);

        /// <summary>Runs when the host asks Windows to restart; throw from it to have Windows refuse.</summary>
        public Action? Restarting { get; set; }

        public FakePlatform Platform { get; }

        public TweakCatalog Catalog { get; }

        /// <summary>How long a test waits for a run to finish. Hosted CI runs the suite several times slower than a desktop.</summary>
        public TimeSpan RunLimit { get; set; } = TimeSpan.FromMinutes(2);

        public TempFolder Valorant { get; } = new();

        /// <summary>How many platform contexts the host has asked for.</summary>
        public int Platforms => Volatile.Read(ref _platforms);

        /// <summary>Runs each time the host asks for a platform context, before it gets one.</summary>
        public Action? PlatformCreating { get; set; }

        public TempDatabase? Data { get; }

        /// <summary>Thrown by opening the database while set.</summary>
        public Exception? OpenFailure { get; set; }

        /// <summary>Changes each fresh set of scan sources before the host reads it.</summary>
        public Action<FakeScanSources>? Scan { get; set; }

        public Func<IChecklistSources> ChecklistSources { get; init; } = static () => new FakeChecklistSources();

        public RpcDispatcher Dispatcher { get; }

        public Action<JsonElement>? Publishing { get; set; }

        public IEnumerable<JsonElement> Events(string name) =>
            _events.Where(e => e.GetProperty("event").GetString() == name).Select(e => e.GetProperty("payload"));

        public void Publish(string json)
        {
            var message = JsonDocument.Parse(json).RootElement.Clone();
            Publishing?.Invoke(message);
            _events.Enqueue(message);
            if (message.GetProperty("event").GetString() == RpcContract.ApplyFinishedEvent)
                Finished(message.GetProperty("payload").GetProperty("batchId").GetString()!).TrySetResult(message.GetProperty("payload"));
        }

        /// <summary>Every run the host started, also one a test never waits for, so that cleanup knows it still runs.</summary>
        private TaskCompletionSource<JsonElement> Finished(string batchId) =>
            _finished.GetOrAdd(batchId, _ => new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously));

        /// <summary>The apply.finished payload of a run.</summary>
        public Task<JsonElement> WhenFinished(string batchId) => Finished(batchId).Task.WaitAsync(RunLimit);

        /// <summary>The whole reply.</summary>
        public async Task<JsonElement> Call(string method, object? parameters = null, CancellationToken cancellationToken = default)
        {
            var request = JsonSerializer.Serialize(new { id = "r1", method, @params = parameters });
            var handling = Dispatcher.HandleAsync(request, cancellationToken);
            _calls.TryAdd(handling, 0);
            string json;
            try
            {
                json = await handling;
            }
            finally
            {
                _calls.TryRemove(handling, out _);
            }
            var reply = JsonDocument.Parse(json).RootElement.Clone();
            Assert.Equal("r1", reply.GetProperty("id").GetString());
            if (reply.TryGetProperty("result", out var result) && result.ValueKind == JsonValueKind.Object
                && result.TryGetProperty("batchId", out var batchId) && batchId.GetString() is { } started)
                Finished(started);
            return reply;
        }

        public async Task<JsonElement> Result(string method, object? parameters = null)
        {
            var reply = await Call(method, parameters);
            Assert.False(reply.TryGetProperty("error", out var error), $"{method} failed: {error}");
            return reply.GetProperty("result");
        }

        public async Task<string> ErrorCode(string method, object? parameters = null)
        {
            var reply = await Call(method, parameters);
            Assert.False(reply.TryGetProperty("result", out _));
            return reply.GetProperty("error").GetProperty("code").GetString()!;
        }

        public Selection? SavedSelection => new SettingsStore(Data!.Database).Get<Selection>(SettingsStore.SelectionKey);

        public void Dispose()
        {
            // A run or a call that a failed test stopped waiting for still has the database open. Let it end first; if it
            // doesn't, leave the files behind, so that the test reports its own failure and not the delete of an open file.
            var running = _finished.Values.Select(f => (Task)f.Task).Concat(_calls.Keys).Where(t => !t.IsCompleted).ToArray();
            if (running.Length == 0 || Task.WaitAll(running, RunLimit))
                Data?.Dispose();
            Valorant.Dispose();
        }
    }

    internal static JsonElement[] ChangeRecords(ChangeLogTestFolder files) =>
        File.Exists(files.Current)
            ? File.ReadAllLines(files.Current).Select(line => JsonDocument.Parse(line).RootElement.Clone()).ToArray()
            : [];

    protected static void AssertChangeRecord(JsonElement record, string batchId, string runKind, string? runId = null)
    {
        Assert.Equal("app", record.GetProperty("process").GetString());
        Assert.Equal("tweaks", record.GetProperty("batchKind").GetString());
        Assert.Equal(batchId, record.GetProperty("batchId").GetString());
        Assert.Equal(runKind, record.GetProperty("runKind").GetString());
        Assert.Equal(runId, record.GetProperty("runId").GetString());
    }

    /// <summary>A moderate tweak without dependencies that a fresh install doesn't have yet.</summary>
    internal static Tweak FreshModerateTweak(TestHost host, string? except = null)
    {
        var engine = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database));
        return Catalog.Tweaks.First(t => t.Tier == Tier.Moderate && t.DependsOn.Length == 0 && t.Category != "apps" && t.Id != except
            && engine.Evaluate(t).State == TweakState.NotApplied);
    }

    internal static int ConfirmedLastEntry(TestHost host, string? batchId)
    {
        var entries = new SqliteJournalStore(host.Data!.Database).Load(batchId!)?.Entries;
        return entries is { Count: > 0 } ? entries.Max(e => e.Seq) : -1;
    }

    internal static async Task<object> ConfirmAll(TestHost host)
    {
        var history = await host.Result("history.list");
        return new
        {
            batches = history.EnumerateArray().Where(b => b.GetProperty("inEffect").GetInt32() > 0)
                .Select(b => new
                {
                    batchId = b.GetProperty("id").GetString(),
                    lastEntry = b.GetProperty("lastEntry").ValueKind == JsonValueKind.Null ? (int?)null : b.GetProperty("lastEntry").GetInt32(),
                }).ToArray(),
        };
    }

    protected sealed class UndoClock : TimeProvider
    {
        public Action? Acquired { get; set; }

        public override ITimer CreateTimer(TimerCallback callback, object? state, TimeSpan dueTime, TimeSpan period)
        {
            Acquired?.Invoke();
            return base.CreateTimer(callback, state, dueTime, period);
        }
    }

    /// <summary>Models an apply already in progress appending to its journaled batch.</summary>
    private sealed class AppendingJournal(SqliteJournalStore store) : IJournalStore
    {
        public void CreateBatch(JournalBatch batch) => batch.Entries.AddRange(store.Load(batch.Id)!.Entries);
        public void SaveEntry(string batchId, JournalEntry entry) => store.SaveEntry(batchId, entry);
        public JournalBatch? Load(string id) => store.Load(id);
        public IReadOnlyList<BatchSummary> List() => store.List();
        public IReadOnlySet<string> SessionClaims() => store.SessionClaims();
    }

    /// <summary>Applies the tweak that needs apps.maps into <paramref name="batchId"/>, as a run still in progress would.</summary>
    internal static void AppendDependent(TestHost host, string batchId)
    {
        var store = new SqliteJournalStore(host.Data!.Database);
        var result = new TweakEngine(host.Platform.Context, new AppendingJournal(store)).Apply([Catalog.Find("services.maps-broker")!],
            new ApplyOptions { CreateRestorePoint = false, BatchId = batchId });
        Assert.True(result.Tweaks.Sum(t => t.Changed) > 0);
    }

    /// <summary>The keys a game session claims to hold every change of <paramref name="tweakId"/>.</summary>
    protected static string[] SessionKeys(string tweakId) => [.. SessionResources.Keys(Catalog.Find(tweakId)!.Operations)];

    internal static string ApplyDirect(TestHost host, Tweak tweak) =>
        new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database))
            .Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;

    internal static string SingleRegistryBatch(TestHost host, string valueName)
    {
        var template = Catalog.Find("shell.end-task")!;
        var fixture = template with
        {
            AppliesWhen = [],
            DependsOn = [],
            Operations =
            [
                new RegistryOp
                {
                    Hive = RegHive.HKCU, Path = @"Software\Zeroframe\HostTests", Name = valueName,
                    Value = JsonSerializer.SerializeToElement(1),
                },
            ],
        };
        var batchId = ApplyDirect(host, fixture);
        var entry = Assert.Single(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries);
        Assert.Equal(0, entry.Seq);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        return batchId;
    }

    internal static void RewriteOperation(TestHost host, string batchId, string operation)
    {
        using var connection = host.Data!.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "UPDATE journal_entry SET operation = $operation WHERE batch_id = $id;";
        command.Parameters.AddWithValue("$operation", operation);
        command.Parameters.AddWithValue("$id", batchId);
        Assert.True(command.ExecuteNonQuery() > 0);
    }

    /// <summary>An applied run to undo, finished: its lease is released by then.</summary>
    internal static async Task<(Tweak Tweak, string BatchId)> Applied(TestHost host)
    {
        var tweak = FreshModerateTweak(host);
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        Assert.True((await host.WhenFinished(batchId)).GetProperty("journaled").GetBoolean());
        return (tweak, batchId);
    }

    protected sealed class ThrowingChangeLog(IChangeLog next) : IChangeLog
    {
        public bool Failing { get; set; } = true;
        public int Attempts { get; private set; }

        public ChangeWriteStatus TryWrite(in ChangeEvent value)
        {
            Attempts++;
            if (Failing)
                throw new IOException("DO_NOT_LOG_SINK");
            return next.TryWrite(in value);
        }
    }

    internal static TweakState State(TestHost host, Tweak tweak) =>
        new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database)).Evaluate(tweak).State;

    /// <summary>The PSP on AMD's 2020 driver, as on this PC, and Windows Update offering the fix. Returns the PSP's instance ID.</summary>
    internal static string AddAmdPsp(TestHost host)
    {
        const string psp = @"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00\4&1fde7688&0&0141";
        var entry = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        var old = host.Platform.Drivers.AddPackage(null, "amdpsp.inf_amd64_old", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "4.13.0.0", new(2020, 3, 6));
        host.Platform.Drivers.AddDevice(psp, old.Store.PublishedName);
        host.Platform.WindowsUpdate.AddOffer("amdpsp.inf_amd64_new", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "5.46.0.0", new(2026, 3, 2));
        return psp;
    }

    /// <summary>The RTL8168 on Realtek's 2022 driver, as on this PC, and Windows Update offering a newer one. Returns its instance ID.</summary>
    internal static string AddRealtek(TestHost host)
    {
        const string nic = @"PCI\VEN_10EC&DEV_8168&SUBSYS_E0001458&REV_16\1";
        var entry = DriverUpdates.Find("realtek-lan")!;
        var old = host.Platform.Drivers.AddPackage(null, "rt640x64.inf_amd64_old", "rt640x64.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "10.56.119.2022", new(2022, 1, 19));
        host.Platform.Drivers.AddDevice(nic, old.Store.PublishedName);
        host.Platform.WindowsUpdate.AddOffer("rt640x64.inf_amd64_new", "rt640x64.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "10.79.50.1003", new(2025, 7, 14));
        return nic;
    }
}

public class HostTests : HostTestBase
{
    internal static string RepoRoot()
    {
        var folder = new DirectoryInfo(AppContext.BaseDirectory);
        while (folder is not null && !File.Exists(Path.Combine(folder.FullName, "Zeroframe.slnx")))
            folder = folder.Parent;
        return folder?.FullName ?? throw new InvalidOperationException("Can't find the repository root.");
    }

    [Fact]
    public void The_UI_contract_is_up_to_date()
    {
        var path = Path.Combine(RepoRoot(), TypeScriptContract.RelativePath);
        var expected = TypeScriptContract.Generate();
        if (Environment.GetEnvironmentVariable("ZEROFRAME_WRITE_CONTRACT") == "1")
            File.WriteAllText(path, expected);

        // A checkout may have turned the file's line breaks into CRLF.
        Assert.True(File.Exists(path) && File.ReadAllText(path).ReplaceLineEndings("\n") == expected,
            $"{TypeScriptContract.RelativePath} is out of date: run the tests with ZEROFRAME_WRITE_CONTRACT=1 to write it again.");
    }

    [Fact]
    public void The_contract_writes_schemas_nulls_and_optional_request_fields()
    {
        var contract = TypeScriptContract.Generate();

        Assert.Contains("import { Schema } from \"effect\"\n", contract);
        Assert.Contains("export const Tier = Schema.Literals([\"safe\", \"moderate\", \"expert\"])\nexport type Tier = typeof Tier.Type\n", contract);
        Assert.Contains("export const TweakState = Schema.Literals([\n  \"applied\",\n  \"notApplied\",\n", contract);
        Assert.Contains("export type TweakState = typeof TweakState.Type\n", contract);
        Assert.Contains("export const SystemInfo = Schema.Struct({\n", contract);
        Assert.Contains("export type SystemInfo = typeof SystemInfo.Type\n", contract);
        Assert.Contains("  stateReason: Schema.NullOr(Schema.String),\n", contract);
        Assert.Contains("  skipRestorePoint: Schema.optionalKey(Schema.Boolean),\n", contract);
        Assert.Contains("  tweakIds: Schema.optionalKey(Schema.NullOr(Schema.Array(Schema.String))),\n", contract);
        Assert.Contains("  appliedAt: Schema.String,\n", contract);
        Assert.Contains("  cores: Schema.Int,\n", contract);
        Assert.Contains("  refreshHz: Schema.Finite,\n", contract);
        Assert.Contains("export const RpcMethods = {\n", contract);
        Assert.Contains("  \"history.revert\": { params: RevertParams, result: RevertSummary },\n", contract);
        Assert.Contains("  \"games.setAction\": { params: SetActionParams, result: Schema.Void },\n", contract);
        Assert.Contains("  \"system.restart\": { params: Schema.Void, result: Schema.Void },\n", contract);
        Assert.Contains("export type RpcMethods = {\n  readonly [M in keyof typeof RpcMethods]: {\n", contract);
        Assert.Contains("    readonly params: (typeof RpcMethods)[M][\"params\"][\"Type\"]\n", contract);
        Assert.Contains("    readonly result: (typeof RpcMethods)[M][\"result\"][\"Type\"]\n", contract);
        Assert.Contains("export const BridgeEvents = {\n", contract);
        Assert.Contains("  \"apply.finished\": ApplyFinished,\n", contract);
        Assert.Contains("export type BridgeEvents = {\n  readonly [E in keyof typeof BridgeEvents]: (typeof BridgeEvents)[E][\"Type\"]\n", contract);
        Assert.DoesNotContain("export interface", contract);
        Assert.Contains("  \"history.revertAll\": { params: RevertAllParams, result: RevertSummary },\n", contract);
        Assert.Contains("  lastEntry: Schema.Int,\n", contract);
        Assert.Contains("  lastEntry: Schema.NullOr(Schema.Int),\n", contract);
        Assert.Contains("  batches: Schema.Array(RevertBatchExtent),\n", contract);
        Assert.Contains("  undoWith: Schema.Array(Schema.String),\n", contract);
        Assert.Contains("  succeededDependents: Schema.Array(RevertDependent),\n", contract);
        Assert.Contains("  failedDependents: Schema.Array(RevertDependent),\n", contract);
        // LF whatever the checkout did to the generator's own line breaks.
        Assert.DoesNotContain('\r', contract);
    }

    [Fact]
    public void The_checklist_contract_sends_games_and_plain_sections()
    {
        var contract = TypeScriptContract.Generate();

        Assert.Contains("export const ChecklistGame = Schema.Struct({\n  id: Schema.String,\n  name: Schema.String,\n  account: Schema.String,\n})\n", contract);
        Assert.Contains("export const ChecklistItem = Schema.Struct({\n  id: Schema.String,\n  section: Schema.String,\n", contract);
        Assert.Contains("  tweak: Schema.NullOr(Schema.String),\n", contract);
        Assert.DoesNotContain("tweak: Schema.optionalKey(", contract);
        Assert.Contains("  games: Schema.Array(ChecklistGame),\n", contract);
        Assert.DoesNotContain("ChecklistSection", contract);
        Assert.DoesNotContain("valorantAccount", contract);
        Assert.DoesNotContain("hardware", contract);
    }

    [Theory]
    [InlineData(typeof(string), "Schema.String")]
    [InlineData(typeof(DateTimeOffset), "Schema.String")]
    [InlineData(typeof(DateTime), "Schema.String")]
    [InlineData(typeof(Guid), "Schema.String")]
    [InlineData(typeof(bool), "Schema.Boolean")]
    [InlineData(typeof(sbyte), "Schema.Int")]
    [InlineData(typeof(byte), "Schema.Int")]
    [InlineData(typeof(short), "Schema.Int")]
    [InlineData(typeof(ushort), "Schema.Int")]
    [InlineData(typeof(int), "Schema.Int")]
    [InlineData(typeof(uint), "Schema.Int")]
    [InlineData(typeof(long), "Schema.Int")]
    [InlineData(typeof(ulong), "Schema.Int")]
    [InlineData(typeof(float), "Schema.Finite")]
    [InlineData(typeof(double), "Schema.Finite")]
    [InlineData(typeof(decimal), "Schema.Finite")]
    [InlineData(typeof(int?), "Schema.NullOr(Schema.Int)")]
    [InlineData(typeof(bool?), "Schema.NullOr(Schema.Boolean)")]
    [InlineData(typeof(string[]), "Schema.Array(Schema.String)")]
    [InlineData(typeof(IReadOnlyList<int>), "Schema.Array(Schema.Int)")]
    [InlineData(typeof(Dictionary<string, double>), "Schema.Record(Schema.String, Schema.Finite)")]
    [InlineData(typeof(IReadOnlyDictionary<string, int?>), "Schema.Record(Schema.String, Schema.NullOr(Schema.Int))")]
    public void The_contract_maps_serialized_values_to_schemas(Type type, string schema)
    {
        var contract = TypeScriptContract.Generate([new("test.method", type, type)], [new("test.event", type)]);

        Assert.Contains($"  \"test.method\": {{ params: {schema}, result: {schema} }},\n", contract);
        Assert.Contains($"  \"test.event\": {schema},\n", contract);
    }

    [Fact]
    public void The_contract_uses_serialized_names_nullability_and_constructor_defaults()
    {
        var contract = TypeScriptContract.Generate([new("test.method", typeof(ContractFields), null)], []);

        Assert.Contains("""
            export const ContractFields = Schema.Struct({
              wireName: Schema.String,
              nullableText: Schema.NullOr(Schema.String),
              nullableNumber: Schema.NullOr(Schema.Int),
              flag: Schema.optionalKey(Schema.Boolean),
              values: Schema.optionalKey(Schema.NullOr(Schema.Array(Schema.String))),
            })
            export type ContractFields = typeof ContractFields.Type
            """, contract);
        Assert.DoesNotContain("  name:", contract);
    }

    [Fact]
    public void The_contract_omits_optionalKey_on_output_only_records_with_defaults()
    {
        const string expected = """
            export const ContractFields = Schema.Struct({
              wireName: Schema.String,
              nullableText: Schema.NullOr(Schema.String),
              nullableNumber: Schema.NullOr(Schema.Int),
              flag: Schema.Boolean,
              values: Schema.NullOr(Schema.Array(Schema.String)),
            })
            export type ContractFields = typeof ContractFields.Type
            """;

        var fromResult = TypeScriptContract.Generate([new("test.method", null, typeof(ContractFields))], []);
        var fromEvent = TypeScriptContract.Generate([], [new("test.event", typeof(ContractFields))]);

        foreach (var contract in new[] { fromResult, fromEvent })
        {
            Assert.Contains(expected, contract);
            Assert.DoesNotContain("Schema.optionalKey(", contract);
        }
    }

    [Fact]
    public void The_contract_refuses_defaults_on_records_used_in_both_requests_and_responses()
    {
        var sameMethod = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate([new("test.method", typeof(ContractFields), typeof(ContractFields))], []));
        var withEvent = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate([new("test.method", typeof(ContractFields), null)], [new("test.event", typeof(ContractFields))]));
        var nested = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate(
                [new("test.method", typeof(IReadOnlyList<ContractFields>), typeof(IReadOnlyDictionary<string, ContractFields>))],
                []));

        foreach (var error in new[] { sameMethod, withEvent, nested })
            Assert.Contains("ContractFields.flag has a default value on a type used in both requests and responses.", error.Message);
    }

    [Fact]
    public void The_contract_omits_optionalKey_for_JsonRequired_properties_with_constructor_defaults()
    {
        const string expected = """
            export const RequiredDefaultFields = Schema.Struct({
              requiredFlag: Schema.Boolean,
              optionalNote: Schema.optionalKey(Schema.NullOr(Schema.String)),
            })
            export type RequiredDefaultFields = typeof RequiredDefaultFields.Type
            """;

        var paramsOnly = TypeScriptContract.Generate([new("test.method", typeof(RequiredDefaultFields), null)], []);
        Assert.Contains(expected, paramsOnly);
        Assert.DoesNotContain("requiredFlag: Schema.optionalKey(", paramsOnly);

        // A shared request+response record whose only default-valued property is [JsonRequired] is valid.
        var shared = TypeScriptContract.Generate([new("test.shared", typeof(RequiredOnlyDefaultFields), typeof(RequiredOnlyDefaultFields))], []);
        Assert.Contains("  requiredFlag: Schema.Boolean,\n", shared);
        Assert.DoesNotContain("Schema.optionalKey(", shared);
    }

    [Fact]
    public void The_contract_escapes_record_property_keys()
    {
        var contract = TypeScriptContract.Generate([new("test.method", typeof(ContractKeys), null)], []);

        Assert.Contains("""
            export const ContractKeys = Schema.Struct({
              normal: Schema.String,
              $valid_1: Schema.String,
              "with-hyphen": Schema.String,
              "with\u0022quote": Schema.String,
              "with space": Schema.String,
              "with\\slash\r\n\t": Schema.String,
              "line\u2028separator": Schema.String,
              "nul\u0000key": Schema.String,
              "1leading": Schema.String,
              "": Schema.String,
              ["__proto__"]: Schema.String,
            })
            export type ContractKeys = typeof ContractKeys.Type
            """, contract);
        Assert.DoesNotContain("  __proto__:", contract);
        Assert.DoesNotContain("  \"__proto__\":", contract);
        Assert.DoesNotContain('\r', contract);
    }

    [Theory]
    [InlineData("normal.name", "\"normal.name\"")]
    [InlineData("$valid_1", "\"$valid_1\"")]
    [InlineData("with-hyphen", "\"with-hyphen\"")]
    [InlineData("with\"quote", "\"with\\u0022quote\"")]
    [InlineData("with space", "\"with space\"")]
    [InlineData("with\\slash\r\n\t", "\"with\\\\slash\\r\\n\\t\"")]
    [InlineData("line\u2028separator", "\"line\\u2028separator\"")]
    [InlineData("nul\0key", "\"nul\\u0000key\"")]
    [InlineData("1leading", "\"1leading\"")]
    [InlineData("", "\"\"")]
    [InlineData("__proto__", "[\"__proto__\"]")]
    public void The_contract_escapes_rpc_and_event_keys(string name, string key)
    {
        var contract = TypeScriptContract.Generate([new(name, null, typeof(string))], [new(name, typeof(string))]);

        Assert.Contains($"  {key}: {{ params: Schema.Void, result: Schema.String }},\n", contract);
        Assert.Contains($"  {key}: Schema.String,\n", contract);
        Assert.DoesNotContain("  \"__proto__\":", contract);
        Assert.DoesNotContain('\r', contract);
    }

    [Fact]
    public void The_contract_declares_children_before_parents_and_reuses_shared_schemas()
    {
        var contract = TypeScriptContract.Generate(
            [new("test.method", typeof(ContractParent), typeof(ContractParent))],
            [new("test.event", typeof(ContractChild))]);

        var choice = contract.IndexOf("export const ContractChoice =", StringComparison.Ordinal);
        var child = contract.IndexOf("export const ContractChild =", StringComparison.Ordinal);
        var parent = contract.IndexOf("export const ContractParent =", StringComparison.Ordinal);
        Assert.True(choice >= 0 && choice < child && child < parent);
        foreach (var name in new[] { "ContractChoice", "ContractChild", "ContractParent" })
            Assert.Single(contract.Split('\n'), line => line.StartsWith($"export const {name} =", StringComparison.Ordinal));
        Assert.Contains("  choice: ContractChoice,\n", contract);
        Assert.Contains("""
            export const ContractParent = Schema.Struct({
              left: ContractChild,
              right: ContractChild,
            })
            export type ContractParent = typeof ContractParent.Type
            """, contract);
    }

    [Theory]
    [InlineData(typeof(char))]
    [InlineData(typeof(IntPtr))]
    [InlineData(typeof(UIntPtr))]
    [InlineData(typeof(TimeSpan))]
    [InlineData(typeof(Uri))]
    [InlineData(typeof(UnsupportedContract))]
    public void The_contract_refuses_unsupported_types(Type type)
    {
        Assert.Throws<NotSupportedException>(() => TypeScriptContract.Generate([new("test.method", type, null)], []));
        Assert.Throws<NotSupportedException>(() => TypeScriptContract.Generate([new("test.method", null, type)], []));
        Assert.Throws<NotSupportedException>(() => TypeScriptContract.Generate([], [new("test.event", type)]));
    }

    [Theory]
    [InlineData(typeof(RecursiveContract))]
    [InlineData(typeof(IndirectRecursiveContract))]
    [InlineData(typeof(CollectionRecursiveContract))]
    public void The_contract_refuses_recursive_records(Type type)
    {
        var methodError = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate([new("test.method", null, type)], []));
        var eventError = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate([], [new("test.event", type)]));

        Assert.Contains("recursive types aren't supported", methodError.Message);
        Assert.Contains("recursive types aren't supported", eventError.Message);
    }

    [Theory]
    [InlineData(typeof(Schema))]
    [InlineData(typeof(RpcMethods))]
    [InlineData(typeof(BridgeEvents))]
    [InlineData(typeof(ReservedContractEnums.Schema))]
    [InlineData(typeof(ReservedContractEnums.RpcMethods))]
    [InlineData(typeof(ReservedContractEnums.BridgeEvents))]
    public void The_contract_refuses_reserved_names(Type type)
    {
        var error = Assert.Throws<InvalidOperationException>(() =>
            TypeScriptContract.Generate([new("test.method", null, type)], []));

        Assert.Contains($"{type.Name} is reserved", error.Message);
    }

    [Theory]
    [InlineData(typeof(SecondContract.Duplicate))]
    [InlineData(typeof(ReservedContractEnums.Duplicate))]
    public void The_contract_refuses_duplicate_type_names(Type secondType)
    {
        var error = Assert.Throws<InvalidOperationException>(() => TypeScriptContract.Generate(
            [new("test.method", null, typeof(FirstContract.Duplicate))],
            [new("test.event", secondType)]));

        Assert.Contains("Two contract types are called Duplicate", error.Message);
    }

    [Fact]
    public void The_contract_refuses_polymorphic_records()
    {
        var error = Assert.Throws<NotSupportedException>(() =>
            TypeScriptContract.Generate([new("test.method", null, typeof(PolymorphicContract))], []));

        Assert.Contains("PolymorphicContract is polymorphic", error.Message);
    }

    private sealed record ContractFields(
        [property: JsonPropertyName("wireName")] string Name,
        string? NullableText,
        int? NullableNumber,
        bool Flag = false,
        IReadOnlyList<string>? Values = null);

    private sealed record RequiredDefaultFields(
        [property: JsonRequired] bool RequiredFlag = false,
        string? OptionalNote = null);

    private sealed record RequiredOnlyDefaultFields(
        [property: JsonRequired] bool RequiredFlag = false);

    private sealed record ContractKeys(
        string Normal,
        [property: JsonPropertyName("$valid_1")] string Identifier,
        [property: JsonPropertyName("with-hyphen")] string Hyphen,
        [property: JsonPropertyName("with\"quote")] string Quote,
        [property: JsonPropertyName("with space")] string Space,
        [property: JsonPropertyName("with\\slash\r\n\t")] string Escapes,
        [property: JsonPropertyName("line\u2028separator")] string LineSeparator,
        [property: JsonPropertyName("nul\0key")] string NullCharacter,
        [property: JsonPropertyName("1leading")] string LeadingDigit,
        [property: JsonPropertyName("")] string Empty,
        [property: JsonPropertyName("__proto__")] string Prototype);

    private enum ContractChoice { FirstChoice, SecondChoice }
    private sealed record ContractChild(ContractChoice Choice);
    private sealed record ContractParent(ContractChild Left, ContractChild Right);
    private sealed record UnsupportedContract(char Value);
    private sealed record RecursiveContract(int Value, RecursiveContract? Next);
    private sealed record IndirectRecursiveContract(IndirectRecursiveChild Child);
    private sealed record IndirectRecursiveChild(IndirectRecursiveContract? Parent);
    private sealed record CollectionRecursiveContract(IReadOnlyList<CollectionRecursiveContract> Children);
    private sealed record Schema(int Value);
    private sealed record RpcMethods(int Value);
    private sealed record BridgeEvents(int Value);

    private static class FirstContract
    {
        public sealed record Duplicate(int Value);
    }

    private static class SecondContract
    {
        public sealed record Duplicate(string Value);
    }

    private static class ReservedContractEnums
    {
        public enum Schema { Value }
        public enum RpcMethods { Value }
        public enum BridgeEvents { Value }
        public enum Duplicate { Value }
    }

    [JsonPolymorphic]
    [JsonDerivedType(typeof(PolymorphicChild), "child")]
    private record PolymorphicContract(string Value);

    private sealed record PolymorphicChild(string Value, bool Enabled) : PolymorphicContract(Value);

    [Fact]
    public void Every_contract_method_has_a_handler()
    {
        using var host = new TestHost();

        Assert.Equal(RpcContract.Methods.Select(m => m.Name).Order(), host.Dispatcher.MethodNames.Order());
    }

    [Fact]
    public async Task Replies_carry_either_a_result_or_an_error()
    {
        using var host = new TestHost();

        var games = await host.Call("games.list");
        Assert.Equal(JsonValueKind.Array, games.GetProperty("result").ValueKind);
        Assert.False(games.TryGetProperty("error", out _));
        var nothing = await host.Call("checklist.setDone", new { id = "bios.ftpm", done = false });
        Assert.Equal(JsonValueKind.Null, nothing.GetProperty("result").ValueKind);

        Assert.Equal("notFound", await host.ErrorCode("tweaks.nope"));
        Assert.Equal("invalidParams", await host.ErrorCode("tweaks.list", new { profile = "everything" }));
        Assert.Equal("invalidParams", await host.ErrorCode("tweaks.get"));
        Assert.Equal("notFound", await host.ErrorCode("tweaks.get", new { id = "no.such-tweak" }));
        Assert.Equal("notImplemented", await host.ErrorCode("games.setAction", new { exe = "x.exe", actionId = "a", enabled = true }));

        var garbage = JsonDocument.Parse(await host.Dispatcher.HandleAsync("{not json")).RootElement;
        Assert.Equal("", garbage.GetProperty("id").GetString());
        Assert.Equal("invalidParams", garbage.GetProperty("error").GetProperty("code").GetString());
        var numbered = JsonDocument.Parse(await host.Dispatcher.HandleAsync("""{"id":"r2","method":5}""")).RootElement;
        Assert.Equal("r2", numbered.GetProperty("id").GetString());
        Assert.Equal("invalidParams", numbered.GetProperty("error").GetProperty("code").GetString());
    }

    [Fact]
    public async Task Smoke_timing_distinguishes_queued_reads_from_work_and_records_shared_inventory_once()
    {
        using var releaseScan = new ManualResetEventSlim();
        var scanEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var lines = new ConcurrentQueue<string>();
        var inventoryQueued = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var host = new TestHost(elevated: false, readTiming: line =>
        {
            lines.Enqueue(line);
            if (line.StartsWith("Core read inventory: queued (", StringComparison.Ordinal))
                inventoryQueued.TrySetResult();
        });
        host.Scan = _ =>
        {
            scanEntered.TrySetResult();
            if (!releaseScan.Wait(host.RunLimit))
                throw new TimeoutException("Scan fixture was not released.");
        };

        var scan = host.Result("scan.run");
        try
        {
            await scanEntered.Task.WaitAsync(host.RunLimit);
            var tweaks = host.Result("tweaks.list", new { profile = "competitive" });
            var apps = host.Result("apps.list");
            await inventoryQueued.Task.WaitAsync(host.RunLimit);
            Assert.DoesNotContain(lines, line => line.StartsWith("Core read inventory: acquired (", StringComparison.Ordinal));
            releaseScan.Set();
            await Task.WhenAll(scan, tweaks, apps).WaitAsync(host.RunLimit);
        }
        finally
        {
            releaseScan.Set();
        }

        var inventory = lines.Where(line => line.StartsWith("Core read inventory: ", StringComparison.Ordinal))
            .Select(line => line["Core read inventory: ".Length..line.IndexOf(" (", StringComparison.Ordinal)]);
        Assert.Equal(new[]
        {
            "queued", "acquired", "worker-start", "platform-start", "platform-end", "journal-start", "journal-end",
            "catalog-start", "catalog-end", "appx-discovery-start", "appx-discovery-end",
            "extra-packages-start", "extra-packages-end", "worker-end",
        }, inventory);
    }

    private sealed class InventoryClock : TimeProvider
    {
        private long _ticks;

        public override long TimestampFrequency => TimeSpan.TicksPerSecond;
        public override long GetTimestamp() => Interlocked.Read(ref _ticks);
        public override DateTimeOffset GetUtcNow() => DateTimeOffset.UnixEpoch.AddTicks(GetTimestamp());

        public void Advance(TimeSpan elapsed) => Interlocked.Add(ref _ticks, elapsed.Ticks);
    }

    [Fact]
    public async Task Inventory_freshness_starts_when_the_worker_observes_Windows()
    {
        var clock = new InventoryClock();
        using var releaseScan = new ManualResetEventSlim();
        var scanEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var inventoryQueued = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var host = new TestHost(elevated: false, time: clock, readTiming: line =>
        {
            if (line.StartsWith("Core read inventory: queued (", StringComparison.Ordinal))
                inventoryQueued.TrySetResult();
        });
        host.Scan = _ =>
        {
            scanEntered.TrySetResult();
            if (!releaseScan.Wait(host.RunLimit))
                throw new TimeoutException("Scan fixture was not released.");
        };

        var scan = host.Result("scan.run");
        try
        {
            await scanEntered.Task.WaitAsync(host.RunLimit);
            var inventory = host.Result("tweaks.list", new { profile = "competitive" });
            await inventoryQueued.Task.WaitAsync(host.RunLimit);
            Assert.Equal(1, host.Platforms); // Only scan has entered its worker.
            clock.Advance(TimeSpan.FromSeconds(31));
            releaseScan.Set();
            await Task.WhenAll(scan, inventory).WaitAsync(host.RunLimit);
        }
        finally
        {
            releaseScan.Set();
        }

        Assert.Equal(2, host.Platforms);
        clock.Advance(TimeSpan.FromSeconds(29));
        await host.Result("apps.list");
        Assert.Equal(2, host.Platforms);

        clock.Advance(TimeSpan.FromSeconds(1));
        await host.Result("apps.list");
        Assert.Equal(3, host.Platforms);
    }

    [Fact]
    public async Task Empty_and_missing_ids_are_refused()
    {
        using var host = new TestHost();

        Assert.Equal("invalidParams", await host.ErrorCode("plan.preview", new { tweakIds = new string?[] { null } }));
        Assert.Equal("invalidParams", await host.ErrorCode("plan.apply", new { tweakIds = new[] { "" } }));
        Assert.Equal("invalidParams", await host.ErrorCode("scan.fix", new { findingIds = new string?[] { null } }));
        // Null undoes the whole batch; an empty list mustn't.
        Assert.Equal("invalidParams", await host.ErrorCode("history.revert", new { batchId = "20261028-142501-3fa9", lastEntry = -1, tweakIds = Array.Empty<string>() }));
        Assert.Equal("notFound", await host.ErrorCode("history.revert", new { batchId = "20261028-142501-3fa9", lastEntry = -1 }));
    }

    [Fact]
    public async Task A_saved_value_this_version_cant_read_is_a_storage_error()
    {
        using var host = new TestHost();
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new[] { 1 });
        new SettingsStore(host.Data.Database).Set(SettingsStore.ChecklistKey, new { done = true });

        Assert.Equal("storage", await host.ErrorCode("setup.preview"));
        Assert.Equal("storage", await host.ErrorCode("apps.list"));
        Assert.Equal("storage", await host.ErrorCode("plan.apply", new { tweakIds = new[] { FreshModerateTweak(host).Id } }));
        Assert.False((await host.Result("checklist.list")).GetProperty("canMark").GetBoolean());
        // Optimize still lists the tweaks, without saying what setup leaves out.
        Assert.All((await host.Result("tweaks.list", new { profile = "debloat" })).EnumerateArray(), t => Assert.False(t.GetProperty("leftOut").GetBoolean()));
    }

    [Fact]
    public async Task A_selection_saved_before_a_split_leaves_out_both_halves()
    {
        using var host = new TestHost();
        // Saved to keep Game Bar's clip recording, when gamebar.capture-off also wrote the policy.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Version = 1, Exclude = ["gamebar.capture-off"] });

        var rows = (await host.Result("tweaks.list", new { profile = "competitive" })).EnumerateArray().ToDictionary(t => t.GetProperty("id").GetString()!);
        var items = (await host.Result("setup.preview")).GetProperty("items").EnumerateArray().Select(i => i.GetProperty("id").GetString()).ToList();

        Assert.True(rows["gamebar.capture-policy"].GetProperty("leftOut").GetBoolean());
        Assert.DoesNotContain("gamebar.capture-policy", items);
        // Saved again, it's this version's: the old tweak's exclude no longer reaches the new one.
        await host.Result("apps.setSelected", new { tweakId = "apps.paint", selected = false });
        Assert.Equal(Selection.CurrentVersion, host.SavedSelection!.Version);
        Assert.Equal(["gamebar.capture-off", "gamebar.capture-policy", "apps.paint"], host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task A_database_that_failed_to_open_is_opened_again_later()
    {
        using var host = new TestHost { OpenFailure = new IOException("The data folder isn't owned by Administrators. Move it to the trash and run again.") };

        Assert.Equal("storage", await host.ErrorCode("history.list"));
        // The checklist still shows, without marks.
        Assert.False((await host.Result("checklist.list")).GetProperty("canMark").GetBoolean());
        host.OpenFailure = new SqliteException("SQLite Error 26: 'file is not a database'.", 26);
        Assert.Equal("storage", await host.ErrorCode("history.list"));

        host.OpenFailure = null;
        Assert.Equal(JsonValueKind.Array, (await host.Result("history.list")).ValueKind);
        Assert.True((await host.Result("checklist.list")).GetProperty("canMark").GetBoolean());
    }

    [Fact]
    public async Task Lists_a_profile_with_every_field_written()
    {
        using var host = new TestHost();

        var tweaks = (await host.Result("tweaks.list", new { profile = "competitive" })).EnumerateArray().ToList();
        var expert = (await host.Result("tweaks.list", new { profile = "expert" })).EnumerateArray().ToList();

        Assert.NotEmpty(tweaks);
        Assert.All(tweaks, t =>
        {
            Assert.NotEqual("expert", t.GetProperty("tier").GetString());
            Assert.Contains("competitive", t.GetProperty("profiles").EnumerateArray().Select(p => p.GetString()));
            Assert.True(t.TryGetProperty("stateReason", out _));
        });
        Assert.All(expert, t => Assert.Equal("expert", t.GetProperty("tier").GetString()));

        var details = await host.Result("tweaks.get", new { id = tweaks[0].GetProperty("id").GetString() });
        Assert.All(details.GetProperty("changes").EnumerateArray(), c => Assert.False(string.IsNullOrEmpty(c.GetProperty("kind").GetString())));
    }

    [Fact]
    public async Task ChangeLog_without_admin_it_reads_but_doesnt_change_anything()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(elevated: false, changeLog: files.Writer());

        Assert.Equal("needsAdmin", await host.ErrorCode("history.list"));
        Assert.Equal("needsAdmin", await host.ErrorCode("plan.apply", new { tweakIds = new[] { Catalog.Tweaks[0].Id } }));
        Assert.Equal("needsAdmin", await host.ErrorCode("checklist.setDone", new { id = "bios.ftpm", done = true }));
        Assert.False((await host.Result("checklist.list")).GetProperty("canMark").GetBoolean());
        Assert.False((await host.Result("system.getInfo")).GetProperty("elevated").GetBoolean());
        var setup = await host.Result("setup.preview");
        Assert.Contains(setup.GetProperty("warnings").EnumerateArray(), w => w.GetString()!.Contains("default selection"));
        // The answers live in the saved selection, which needs admin to read or save.
        Assert.Empty(setup.GetProperty("choices").EnumerateArray());
        Assert.Equal("needsAdmin", await host.ErrorCode("setup.answer", new { remove = new[] { "apps.paint" }, keep = Array.Empty<string>() }));
        Assert.Equal("needsAdmin", await host.ErrorCode("tweaks.select", new { id = "power.fast-startup-off" }));
        // The default selection leaves nothing out.
        Assert.All((await host.Result("tweaks.list", new { profile = "competitive" })).EnumerateArray(), t => Assert.False(t.GetProperty("leftOut").GetBoolean()));
        Assert.Equal("needsAdmin", await host.ErrorCode("system.restart"));
        Assert.Equal(0, host.Restarts);
        Assert.Equal("needsAdmin", await host.ErrorCode("setup.apply"));
        Assert.Equal("needsAdmin", await host.ErrorCode("scan.fix", new { findingIds = new[] { "network-throttling" } }));
        Assert.Equal("needsAdmin", await host.ErrorCode("history.revert", new { batchId = "20261028-142501-3fa9", lastEntry = -1 }));
        Assert.Equal("needsAdmin", await host.ErrorCode("history.revertAll", new { batches = Array.Empty<object>() }));
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
    }

    [Fact]
    public async Task ChangeLog_a_preview_adds_what_the_picks_need_without_writing_diagnostics()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());

        var preview = await host.Result("plan.preview", new { tweakIds = new[] { "gamebar.protocol-popups" } });

        Assert.Equal(["apps.gamebar", "gamebar.protocol-popups"], preview.GetProperty("items").EnumerateArray().Select(i => i.GetProperty("id").GetString()));
        Assert.Equal(["apps.gamebar"], preview.GetProperty("addedDependencies").EnumerateArray().Select(i => i.GetString()));
        Assert.Equal("invalidParams", await host.ErrorCode("plan.preview", new { tweakIds = Array.Empty<string>() }));
        Assert.Empty((await host.Result("history.list")).EnumerateArray());
        await host.Result("setup.preview");
        await host.Result("scan.run");
        var emptyUndo = await host.Result("history.revertAll", await ConfirmAll(host));
        Assert.Equal(0, emptyUndo.GetProperty("restored").GetInt32());
        Assert.Empty(emptyUndo.GetProperty("errors").EnumerateArray());
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
    }

    [Fact]
    public async Task Each_read_sees_the_pc_as_it_is_now()
    {
        // Windows' platform components cache what they read, so a long-running host takes a fresh context per unit of work.
        using var host = new TestHost();

        var before = host.Platforms;
        await host.Result("scan.run");
        await host.Result("scan.run");
        await host.Result("checklist.list");

        Assert.Equal(before + 3, host.Platforms);
    }

    [Fact]
    public void Windows_platform_contexts_dont_share_their_caches()
    {
        var facts = new HashSet<string>();

        var first = WindowsPlatform.Create(facts);
        var second = WindowsPlatform.Create(facts);

        Assert.NotSame(first.Appx, second.Appx);
        Assert.NotSame(first.NetAdapters, second.NetAdapters);
        Assert.Same(facts, second.Facts);
    }

    [Fact]
    public void The_shells_desktop_window_leads_to_this_users_Explorer()
    {
        // Opened for information only: nothing is ended.
        var process = WindowsShell.OpenExplorer(0, out var processId);
        try
        {
            // Without a desktop, as in a service's session, there is no shell to find.
            if (NativeMethods.GetShellWindow() == 0)
                Assert.True(process == 0);
            else
                Assert.True(process != 0 && processId != 0, "The shell isn't this user's explorer.exe.");
        }
        finally
        {
            if (process != 0)
                NativeMethods.CloseHandle(process);
        }
    }

    [Fact]
    public void Each_windows_platform_reads_G_SYNC_again()
    {
        // The facts detected at launch, then the user turns G-SYNC on in the NVIDIA app and off again.
        IReadOnlySet<string> facts = new HashSet<string> { Facts.GpuNvidia, Facts.Desktop };
        var gsync = false;

        Assert.Same(facts, WindowsPlatform.Create(facts, () => gsync).Facts);
        gsync = true;
        var on = WindowsPlatform.Create(facts, () => gsync).Facts;
        Assert.Equal([Facts.Desktop, Facts.GpuNvidia, Facts.NvidiaGsync], on.Order(StringComparer.Ordinal));
        gsync = false;
        Assert.Equal([Facts.Desktop, Facts.GpuNvidia], WindowsPlatform.Create(on, () => gsync).Facts.Order(StringComparer.Ordinal));
        // Without an NVIDIA card there is no G-SYNC to read.
        Assert.DoesNotContain(Facts.NvidiaGsync, WindowsPlatform.Create(new HashSet<string> { Facts.GpuAmd }, () => true).Facts);
    }

    [Fact]
    public void A_driver_that_cant_say_whether_G_SYNC_is_on_keeps_driver_V_Sync_as_it_is()
    {
        // A driver before R525 has no VRR call.
        var valorant = ValorantModule.Instance.Detection.Fact;
        IReadOnlySet<string> facts = new HashSet<string> { Facts.GpuNvidia, valorant };
        var unknown = WindowsPlatform.Create(facts, () => null).Facts;
        var vsync = Catalog.Find("nvidia.valorant-vsync-app")!;

        Assert.Equal([valorant, Facts.GpuNvidia, Facts.NvidiaGsyncUnknown], unknown.Order(StringComparer.Ordinal));
        Assert.False(Facts.Holds(vsync.AppliesWhen, unknown));
        Assert.True(Facts.Holds(vsync.AppliesWhen, WindowsPlatform.Create(unknown, () => false).Facts));
        Assert.Equal([valorant, Facts.GpuNvidia, Facts.NvidiaGsync], WindowsPlatform.Create(unknown, () => true).Facts.Order(StringComparer.Ordinal));
        // Without an NVIDIA card there is nothing to ask.
        Assert.DoesNotContain(Facts.NvidiaGsyncUnknown, WindowsPlatform.Create(new HashSet<string> { Facts.GpuAmd }, () => null).Facts);
    }

    [Fact]
    public void The_spooler_turns_off_only_without_a_printer_that_prints_on_paper()
    {
        const string printers = @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Print\Printers";
        var registry = new FakeRegistry();
        // This PC with the spooler disabled: Print to PDF, and a queue on the NUL port.
        registry.Set(RegHive.HKLM, printers, "DefaultSpoolDirectory", RegValue.String(@"C:\WINDOWS\system32\spool\PRINTERS"));
        registry.Set(RegHive.HKLM, printers + @"\Microsoft Print to PDF", "Port", RegValue.String("PORTPROMPT:"));
        registry.Set(RegHive.HKLM, printers + @"\Test queue", "Port", RegValue.String("nul:"));
        registry.CreateKey(RegHive.HKCU, @"Printers\Connections");
        var spooler = Catalog.Find("services.print-spooler-off")!;

        Assert.False(WindowsPlatform.PrinterInstalled(registry));
        Assert.True(Facts.Holds(spooler.AppliesWhen, new HashSet<string>()));
        Assert.False(Facts.Holds(spooler.AppliesWhen, new HashSet<string> { Facts.PrinterInstalled }));

        // A USB printer while the spooler runs, a shared printer this account connected to, and a printer whose port
        // Zeroframe can't read.
        var usb = new FakeRegistry();
        usb.Set(RegHive.HKLM, @"SYSTEM\CurrentControlSet\Control\Print\Printers\Office", "Port", RegValue.String("USB001"));
        var shared = new FakeRegistry();
        shared.CreateKey(RegHive.HKCU, @"Printers\Connections\,,server,Office");
        var unread = new FakeRegistry();
        unread.CreateKey(RegHive.HKLM, printers + @"\Fax");
        Assert.All(new[] { usb, shared, unread }, r => Assert.True(WindowsPlatform.PrinterInstalled(r)));
    }

    [Fact]
    public async Task System_info_reads_each_part()
    {
        using var host = new TestHost();

        var info = await host.Result("system.getInfo");

        Assert.Equal("Windows 11 Pro", info.GetProperty("os").GetProperty("caption").GetString());
        Assert.Equal("Gigabyte B550M AORUS ELITE", info.GetProperty("board").GetProperty("name").GetString());
        Assert.Equal("NVIDIA GeForce RTX 4070", info.GetProperty("gpus")[0].GetProperty("name").GetString());
        Assert.True(info.GetProperty("vanguard").GetProperty("tpm").GetBoolean());
        Assert.True(info.GetProperty("vanguard").GetProperty("hvci").GetBoolean());
        Assert.True(info.GetProperty("elevated").GetBoolean());
    }

    [Theory]
    [InlineData("ASRock", "B450M-HDV", "ASRock B450M-HDV")]
    [InlineData("To Be Filled By O.E.M.", "B450M-HDV", "B450M-HDV")]
    [InlineData("Default string", " B450M-HDV ", "B450M-HDV")]
    [InlineData("System manufacturer", "System Product Name", null)]
    [InlineData("Gigabyte Technology Co., Ltd.", "default string", null)]
    public void Board_names_leave_out_smbios_placeholders(string maker, string product, string? expected)
    {
        Assert.Equal(expected, HostMethods.Board(new FirmwareInfo("F19", null, maker, product))?.Name);
    }

    [Fact]
    public async Task Listing_history_and_reading_system_info_do_not_construct_a_platform_context()
    {
        using var host = new TestHost();
        var batchId = ApplyDirect(host, Catalog.Find("apps.maps")!);
        AppendDependent(host, batchId);
        var backupBatchId = ApplyDirect(host, Catalog.Find("telemetry.diagnostic-data")!);
        var before = host.Platforms;

        var history = (await host.Result("history.list")).EnumerateArray().ToList();
        var info = await host.Result("system.getInfo");

        Assert.Equal(2, history.Count);
        var maps = history.Single(b => b.GetProperty("id").GetString() == batchId);
        Assert.Equal(["services.maps-broker"],
            maps.GetProperty("tweaks").EnumerateArray().Single(t => t.GetProperty("id").GetString() == "apps.maps")
                .GetProperty("undoWith").EnumerateArray().Select(id => id.GetString()));
        var backup = history.Single(b => b.GetProperty("id").GetString() == backupBatchId);
        Assert.Equal(FakeRegistryBackups.PathOf(backupBatchId), backup.GetProperty("backupFolder").GetString());
        Assert.True(info.GetProperty("vanguard").GetProperty("serviceInstalled").GetBoolean());
        Assert.Equal(before, host.Platforms);
    }

    [Fact]
    public async Task Dispatcher_marks_mutating_methods_notifies_observer_and_only_cancels_read_only_calls()
    {
        var mutating = RpcContract.Methods.Where(m => m.Mutates).Select(m => m.Name).Order(StringComparer.Ordinal).ToArray();
        Assert.Equal(["history.revert", "history.revertAll", "plan.apply", "scan.fix", "setup.apply"], mutating);

        var started = new ConcurrentQueue<string>();
        var ended = new ConcurrentQueue<(string Method, bool Mutates, bool Succeeded, bool HasBatchId)>();
        var events = new ConcurrentQueue<(string Name, Type PayloadType)>();
        var observer = new RpcObserver
        {
            OnRequestStart = info => started.Enqueue(info.Name),
            OnRequestEnd = (info, result, ok) => ended.Enqueue((info.Name, info.Mutates, ok, result is ApplyStarted)),
            OnEvent = (name, payload) => events.Enqueue((name, payload.GetType())),
        };
        using var host = new TestHost(observer: observer);
        var tweak = FreshModerateTweak(host);

        using var preCancelled = new CancellationTokenSource();
        preCancelled.Cancel();

        // A cancelled token rejects read-only calls before touching the handler.
        var cancelledRead = await host.Call("system.getInfo", cancellationToken: preCancelled.Token);
        Assert.Equal("internal", cancelledRead.GetProperty("error").GetProperty("code").GetString());
        Assert.Empty(started);

        // A queued read-only call waiting on the core lane cancels cleanly when its token fires.
        using var releaseScan = new ManualResetEventSlim();
        var scanEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        host.Scan = _ =>
        {
            scanEntered.TrySetResult();
            releaseScan.Wait(host.RunLimit);
        };
        var blockingScan = host.Result("scan.run");
        try
        {
            await scanEntered.Task.WaitAsync(host.RunLimit);
            using var queuedCts = new CancellationTokenSource();
            var queuedRead = host.Call("checklist.list", cancellationToken: queuedCts.Token);
            queuedCts.Cancel();
            var cancelledQueued = await queuedRead.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.Equal("internal", cancelledQueued.GetProperty("error").GetProperty("code").GetString());
        }
        finally
        {
            host.Scan = null;
            releaseScan.Set();
        }
        await blockingScan.WaitAsync(host.RunLimit);

        // A cancelled token never cancels a mutating call, and observer receives typed ApplyStarted / ApplyFinished.
        var apply = await host.Call("plan.apply", new { tweakIds = new[] { tweak.Id }, skipRestorePoint = true }, cancellationToken: preCancelled.Token);
        var batchId = apply.GetProperty("result").GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        Assert.Contains(ended, e => e == ("plan.apply", true, true, true));
        Assert.Contains(events, e => e == (RpcContract.ApplyFinishedEvent, typeof(ApplyFinished)));
    }
}

public class HostHistoryAndUndoTests : HostTestBase
{
    private sealed class HistoryReadRace(JournalBatch batch, BatchSummary earlier) : IJournalStore
    {
        public int Loads { get; private set; }
        public void CreateBatch(JournalBatch value) => throw new NotSupportedException();
        public void SaveEntry(string batchId, JournalEntry entry) => throw new NotSupportedException();
        public JournalBatch? Load(string id)
        {
            Loads++;
            return batch;
        }
        public IReadOnlyList<BatchSummary> List() => [earlier];
    }

    [Fact]
    public void History_names_a_batchs_registry_backup_while_it_is_in_effect()
    {
        using var host = new TestHost();
        var store = new SqliteJournalStore(host.Data!.Database);
        var engine = new TweakEngine(host.Platform.Context, store);
        var id = engine.Apply([Catalog.Find("telemetry.diagnostic-data")!], new ApplyOptions { CreateRestorePoint = false }).BatchId!;

        Assert.Equal(FakeRegistryBackups.PathOf(id), Assert.Single(HostMethods.ListHistory(store, Catalog, host.Platform.Context.Backups)).BackupFolder);

        engine.Revert(store.Load(id)!);
        var undone = Assert.Single(HostMethods.ListHistory(store, Catalog, host.Platform.Context.Backups));
        Assert.Equal(HistoryStatus.Reverted, undone.Status);
        Assert.Null(undone.BackupFolder);
    }

    [Fact]
    public void Readable_history_uses_one_loaded_snapshot_for_counts_dependencies_and_extent()
    {
        using var host = new TestHost();
        var store = new SqliteJournalStore(host.Data!.Database);
        var engine = new TweakEngine(host.Platform.Context, store);
        var id = engine.Apply([Catalog.Find("apps.maps")!], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var earlier = Assert.Single(store.List());
        AppendDependent(host, id);
        var batch = store.Load(id)!;
        var template = batch.Entries[0];
        JournalEntry Extra(int seq, EntryStatus status) => new()
        {
            Seq = seq, TweakId = "historical.tweak", OpIndex = 0, Description = "Historical change",
            Operation = template.Operation, Snapshot = template.Snapshot, At = template.At, Status = status,
        };
        batch.Entries.Add(Extra(batch.Entries.Count, EntryStatus.Failed));
        batch.Entries.Add(Extra(batch.Entries.Count, EntryStatus.RevertFailed));
        batch.Entries.Add(Extra(batch.Entries.Count, EntryStatus.RolledBack));
        var race = new HistoryReadRace(batch, earlier);

        var history = Assert.Single(HostMethods.ListHistory(race, Catalog, host.Platform.Context.Backups));

        Assert.Equal(1, race.Loads);
        Assert.Equal(batch.Entries.Max(e => e.Seq), history.LastEntry);
        Assert.Equal(batch.Entries.Count - 1, history.Changes);
        Assert.Equal(batch.Entries.Count(e => e.NeedsUndo), history.InEffect);
        Assert.Equal(2, history.UndoFailed);
        Assert.Equal(HistoryStatus.Partial, history.Status);
        Assert.Equal(["services.maps-broker"], history.Tweaks.Single(t => t.Id == "apps.maps").UndoWith);
        Assert.Equal((2, 1, 1), (history.Tweaks.Single(t => t.Id == "historical.tweak").Changes,
            history.Tweaks.Single(t => t.Id == "historical.tweak").InEffect,
            history.Tweaks.Single(t => t.Id == "historical.tweak").UndoFailed));
    }

    [Theory]
    [InlineData(false, false)]
    [InlineData(false, true)]
    [InlineData(true, false)]
    [InlineData(true, true)]
    public async Task ChangeLog_named_undo_refuses_targeted_or_whole_batch_growth_before_or_during_acquisition(bool targeted, bool duringAcquisition)
    {
        var clock = new UndoClock();
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(time: clock, changeLog: files.Writer());
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.maps" }, skipRestorePoint = true }))
            .GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        var preview = Assert.Single((await host.Result("history.list")).EnumerateArray());
        var logged = File.ReadAllText(files.Current);
        var lastEntry = preview.GetProperty("lastEntry").GetInt32();
        if (duringAcquisition)
            clock.Acquired = () =>
            {
                clock.Acquired = null;
                AppendDependent(host, batchId);
            };
        else
            host.PlatformCreating = () =>
            {
                host.PlatformCreating = null;
                AppendDependent(host, batchId);
            };

        var reply = await host.Call("history.revert", new { batchId, lastEntry, tweakIds = targeted ? new[] { "apps.maps" } : null });

        Assert.Equal("historyChanged", reply.GetProperty("error").GetProperty("code").GetString());
        Assert.Contains("Refresh", reply.GetProperty("error").GetProperty("message").GetString());
        var batch = new SqliteJournalStore(host.Data!.Database).Load(batchId)!;
        Assert.True(batch.Entries.Max(e => e.Seq) > lastEntry);
        Assert.All(batch.Entries, e => Assert.Equal(EntryStatus.Applied, e.Status));
        Assert.Equal(TweakState.Applied, State(host, Catalog.Find("apps.maps")!));
        Assert.Equal(TweakState.Applied, State(host, Catalog.Find("services.maps-broker")!));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        Assert.Equal(logged, File.ReadAllText(files.Current));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ChangeLog_named_undo_refuses_already_stale_extents_before_taking_a_lease(bool targeted)
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.maps" }, skipRestorePoint = true }))
            .GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        var logged = File.ReadAllText(files.Current);
        var lastEntry = ConfirmedLastEntry(host, batchId);
        AppendDependent(host, batchId);
        using var other = Assert.IsType<LeaseResult.Acquired>(new ChangeLease(host.Data!.Database)
            .TryAcquire(new("cli", LeasePurpose.Revert, []))).Owner;

        Assert.Equal("historyChanged", await host.ErrorCode("history.revert",
            new { batchId, lastEntry, tweakIds = targeted ? new[] { "apps.maps" } : null }));
        Assert.All(new SqliteJournalStore(host.Data.Database).Load(batchId)!.Entries, e => Assert.True(e.NeedsUndo));
        Assert.Equal(logged, File.ReadAllText(files.Current));
    }

    [Fact]
    public async Task ChangeLog_targeted_undo_leases_dependent_resources_and_reports_separate_outcomes()
    {
        var clock = new UndoClock();
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(time: clock, changeLog: files.Writer());
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "services.maps-broker" }, skipRestorePoint = true }))
            .GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        var logged = File.ReadAllText(files.Current);
        var store = new SqliteJournalStore(host.Data!.Database);
        IReadOnlySet<string>? leased = null;
        clock.Acquired = () => leased = new ChangeLease(host.Data.Database).Current()!.Resources;
        var expected = SessionResources.Keys(store.Load(batchId)!.Entries.Select(e => e.Operation));

        var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.maps" } });

        Assert.NotNull(leased);
        Assert.Equal(expected.Order(StringComparer.Ordinal), leased.Order(StringComparer.Ordinal));
        var dependent = Assert.Single(summary.GetProperty("succeededDependents").EnumerateArray());
        Assert.Equal(("services.maps-broker", Catalog.Find("services.maps-broker")!.Title),
            (dependent.GetProperty("id").GetString(), dependent.GetProperty("title").GetString()));
        Assert.Empty(summary.GetProperty("failedDependents").EnumerateArray());
        Assert.All(store.Load(batchId)!.Entries, e => Assert.False(e.NeedsUndo));
        var record = Assert.Single(ChangeRecords(files), value => value.GetProperty("event").GetString() == "revert");
        AssertChangeRecord(record, batchId, "revert");
        Assert.Equal("succeeded", record.GetProperty("status").GetString());
        Assert.StartsWith(logged, File.ReadAllText(files.Current), StringComparison.Ordinal);
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Fact]
    public async Task A_session_held_dependent_is_reported_failed_and_keeps_its_prerequisite_undoable()
    {
        using var host = new TestHost();
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "services.maps-broker" }, skipRestorePoint = true }))
            .GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        TestSessions.Open(host.Data!.Database, "s1", SessionKeys("services.maps-broker"));

        var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.maps" } });

        Assert.Empty(summary.GetProperty("succeededDependents").EnumerateArray());
        Assert.Equal("services.maps-broker", Assert.Single(summary.GetProperty("failedDependents").EnumerateArray()).GetProperty("id").GetString());
        Assert.Contains(summary.GetProperty("errors").EnumerateArray(), e => e.GetString()!.Contains("Close the game first", StringComparison.Ordinal));
        Assert.All(new SqliteJournalStore(host.Data.Database).Load(batchId)!.Entries, e => Assert.True(e.NeedsUndo));
        TestSessions.End(host.Data.Database, "s1");
        var retry = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.maps" } });
        Assert.Single(retry.GetProperty("succeededDependents").EnumerateArray());
        Assert.Empty(retry.GetProperty("failedDependents").EnumerateArray());
    }

    [Fact]
    public async Task Undo_requests_require_confirmed_tokens_including_zero_and_explicit_nullable_extents()
    {
        using var host = new TestHost();
        var batchId = SingleRegistryBatch(host, "RequiredToken");
        Assert.Equal(0, ConfirmedLastEntry(host, batchId));

        foreach (var request in new object[]
        {
            new { batchId }, new { lastEntry = 0 }, new { batchId, lastEntry = (int?)null },
            new { batchId, lastEntry = -2 }, new { batchId = " ", lastEntry = 0 },
        })
            Assert.Equal("invalidParams", await host.ErrorCode("history.revert", request));
        Assert.Equal("invalidParams", await host.ErrorCode("history.revertAll"));
        foreach (var request in new object[]
        {
            new { batches = (object?)null }, new { batches = new[] { new { batchId } } },
            new { batches = new[] { new { lastEntry = (int?)null } } },
            new { batches = new object?[] { null } },
            new { batches = new[] { new { batchId, lastEntry = -2 } } },
            new { batches = new[] { new { batchId = "", lastEntry = 0 } } },
            new { batches = new[] { new { batchId, lastEntry = 0 }, new { batchId, lastEntry = 0 } } },
        })
            Assert.Equal("invalidParams", await host.ErrorCode("history.revertAll", request));
        Assert.All(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries, e => Assert.True(e.NeedsUndo));
        Assert.Equal(1, (await host.Result("history.revert", new { batchId, lastEntry = 0 })).GetProperty("restored").GetInt32());
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ChangeLog_undo_everything_refuses_a_new_active_batch_even_when_it_touches_the_same_setting(bool duringAcquisition)
    {
        var clock = new UndoClock();
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(time: clock, changeLog: files.Writer());
        var tweak = Catalog.Find("shell.end-task")!;
        var first = ApplyDirect(host, tweak);
        var confirmed = await ConfirmAll(host);
        string? added = null;
        void ApplyAgain()
        {
            clock.Acquired = null;
            var operation = Assert.IsType<RegistryOp>(Assert.Single(tweak.Operations));
            host.Platform.Registry.Set(operation.Hive, operation.Path, operation.Name, RegValue.Dword(7));
            added = ApplyDirect(host, tweak);
        }
        if (duringAcquisition)
            clock.Acquired = ApplyAgain;
        else
            ApplyAgain();

        Assert.Equal("historyChanged", await host.ErrorCode("history.revertAll", confirmed));

        var store = new SqliteJournalStore(host.Data!.Database);
        Assert.NotNull(added);
        Assert.All(store.Load(first)!.Entries.Concat(store.Load(added!)!.Entries), e => Assert.True(e.NeedsUndo));
        Assert.Equal(TweakState.Applied, State(host, tweak));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
    }

    [Fact]
    public async Task ChangeLog_undo_everything_prevalidates_older_batch_growth_before_restoring_a_newer_valid_batch()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var first = ApplyDirect(host, Catalog.Find("apps.maps")!);
        var second = ApplyDirect(host, FreshModerateTweak(host));
        var confirmed = await ConfirmAll(host);
        AppendDependent(host, first);

        Assert.Equal("historyChanged", await host.ErrorCode("history.revertAll", confirmed));

        var store = new SqliteJournalStore(host.Data!.Database);
        Assert.All(store.Load(first)!.Entries.Concat(store.Load(second)!.Entries), e => Assert.True(e.NeedsUndo));
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
    }

    [Theory]
    [InlineData("becameReadable")]
    [InlineData("becameUnreadable")]
    [InlineData("stillUnreadable")]
    public async Task Undo_everything_preflights_readability_and_preserves_unreadable_batch_errors(string transition)
    {
        using var host = new TestHost();
        var first = SingleRegistryBatch(host, "UnreadableBatch");
        var second = SingleRegistryBatch(host, "ReadableBatch");
        var store = new SqliteJournalStore(host.Data!.Database);
        var operation = JsonSerializer.Serialize(Assert.Single(store.Load(first)!.Entries).Operation, ZeroframeJson.Options);
        if (transition != "becameUnreadable")
            RewriteOperation(host, first, "{}");
        var confirmed = await ConfirmAll(host);
        var preview = (await host.Result("history.list")).EnumerateArray().Single(b => b.GetProperty("id").GetString() == first);
        if (transition != "becameUnreadable")
        {
            Assert.False(preview.GetProperty("readable").GetBoolean());
            Assert.Equal(JsonValueKind.Null, preview.GetProperty("lastEntry").ValueKind);
            Assert.Empty(preview.GetProperty("tweaks").EnumerateArray());
        }
        RewriteOperation(host, first, transition == "becameReadable" ? operation : "{}");

        if (transition == "stillUnreadable")
        {
            var summary = await host.Result("history.revertAll", confirmed);
            Assert.True(summary.GetProperty("restored").GetInt32() > 0);
            Assert.Contains("can't be read", Assert.Single(summary.GetProperty("errors").EnumerateArray()).GetString());
            Assert.All(store.Load(second)!.Entries, e => Assert.False(e.NeedsUndo));
        }
        else
        {
            Assert.Equal("historyChanged", await host.ErrorCode("history.revertAll", confirmed));
            Assert.All(store.Load(second)!.Entries, e => Assert.True(e.NeedsUndo));
        }
        RewriteOperation(host, first, operation);
        Assert.All(store.Load(first)!.Entries, e => Assert.True(e.NeedsUndo));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Undo_everything_allows_only_confirmed_batches_now_undone_or_absent_to_shrink(bool absent)
    {
        using var host = new TestHost();
        var first = ApplyDirect(host, Catalog.Find("apps.maps")!);
        var second = ApplyDirect(host, FreshModerateTweak(host));
        var confirmed = await ConfirmAll(host);
        var store = new SqliteJournalStore(host.Data!.Database);
        new TweakEngine(host.Platform.Context, store).Revert(store.Load(first)!);
        if (absent)
        {
            using var connection = host.Data.Database.Open();
            using var command = connection.CreateCommand();
            command.CommandText = "DELETE FROM batch WHERE id = $id;";
            command.Parameters.AddWithValue("$id", first);
            Assert.Equal(1, command.ExecuteNonQuery());
        }

        var summary = await host.Result("history.revertAll", confirmed);

        Assert.True(summary.GetProperty("restored").GetInt32() > 0);
        Assert.Empty(summary.GetProperty("errors").EnumerateArray());
        Assert.All(store.Load(second)!.Entries, e => Assert.False(e.NeedsUndo));
        if (!absent)
            Assert.All(store.Load(first)!.Entries, e => Assert.False(e.NeedsUndo));
        else
            Assert.Null(store.Load(first));
    }

    [Fact]
    public async Task ChangeLog_undo_everything_restores_its_prevalidated_snapshots_newest_first_with_a_fresh_shared_run_id()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = Catalog.Find("shell.end-task")!;
        var operation = Assert.IsType<RegistryOp>(Assert.Single(tweak.Operations));
        var original = host.Platform.Registry.Get(operation.Hive, operation.Path, operation.Name);
        string? previousRun = null;
        for (var invocation = 0; invocation < 2; invocation++)
        {
            var first = ApplyDirect(host, tweak);
            host.Platform.Registry.Set(operation.Hive, operation.Path, operation.Name, RegValue.Dword(7));
            var second = ApplyDirect(host, tweak);
            var confirmed = await ConfirmAll(host);
            var before = ChangeRecords(files).Length;

            var summary = await host.Result("history.revertAll", confirmed);

            Assert.Equal(2, summary.GetProperty("restored").GetInt32());
            Assert.Empty(summary.GetProperty("errors").EnumerateArray());
            var restored = host.Platform.Registry.Get(operation.Hive, operation.Path, operation.Name);
            if (original is null)
                Assert.Null(restored);
            else
            {
                Assert.NotNull(restored);
                Assert.True(original.SameAs(restored));
            }
            var records = ChangeRecords(files).Skip(before).ToArray();
            Assert.Equal(new[] { second, first }, records.Select(record => record.GetProperty("batchId").GetString()));
            var runId = records[0].GetProperty("runId").GetString();
            Assert.False(string.IsNullOrWhiteSpace(runId));
            Assert.NotEqual(previousRun, runId);
            Assert.NotEqual(first, runId);
            Assert.NotEqual(second, runId);
            Assert.All(records, record =>
            {
                AssertChangeRecord(record, record.GetProperty("batchId").GetString()!, "revert", runId);
                Assert.Equal("revert", record.GetProperty("event").GetString());
                Assert.Equal("succeeded", record.GetProperty("status").GetString());
            });
            var store = new SqliteJournalStore(host.Data!.Database);
            Assert.All(store.Load(first)!.Entries.Concat(store.Load(second)!.Entries), entry => Assert.False(entry.NeedsUndo));
            Assert.Null(new ChangeLease(host.Data.Database).Current());
            var ended = (await host.Result("changes.status")).GetProperty("undo");
            Assert.False(ended.GetProperty("running").GetBoolean());
            Assert.True(JsonElement.DeepEquals(summary, ended.GetProperty("summary")));
            previousRun = runId;
        }
    }

    [Fact]
    public async Task ChangeLog_cancelled_global_lease_acquisition_restores_nothing_and_releases_ownership()
    {
        var clock = new UndoClock();
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(time: clock, changeLog: files.Writer());
        var batchId = ApplyDirect(host, Catalog.Find("apps.maps")!);
        var confirmed = await ConfirmAll(host);
        clock.Acquired = () => throw new OperationCanceledException("Cancelled before undo.");

        Assert.Equal("internal", await host.ErrorCode("history.revertAll", confirmed));

        Assert.All(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries, e => Assert.True(e.NeedsUndo));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
        Assert.False((await host.Result("changes.status")).GetProperty("undo").GetProperty("running").GetBoolean());
        clock.Acquired = null;
        Assert.True((await host.Result("history.revertAll", confirmed)).GetProperty("restored").GetInt32() > 0);
    }

    [Fact]
    public async Task ChangeLog_a_readable_empty_batch_requires_the_minus_one_extent_and_undo_stays_quiet()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var batchId = TweakEngine.NewBatchId(TimeProvider.System);
        new SqliteJournalStore(host.Data!.Database).CreateBatch(new JournalBatch
        {
            Id = batchId, CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName, User = Environment.UserName,
        });

        Assert.Equal("historyChanged", await host.ErrorCode("history.revert", new { batchId, lastEntry = 0 }));
        Assert.Equal(0, (await host.Result("history.revert", new { batchId, lastEntry = -1 })).GetProperty("restored").GetInt32());
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Theory]
    [InlineData(BatchKind.Session)]
    [InlineData(BatchKind.Probe)]
    public async Task Named_undo_never_takes_ownership_of_session_or_probe_batches(BatchKind kind)
    {
        using var host = new TestHost();
        var batchId = TweakEngine.NewBatchId(TimeProvider.System);
        new SqliteJournalStore(host.Data!.Database).CreateBatch(new JournalBatch
        {
            Id = batchId, CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName, User = Environment.UserName,
            Kind = kind, SessionId = "s1",
        });

        Assert.Equal("invalidParams", await host.ErrorCode("history.revert", new { batchId, lastEntry = -1 }));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Fact]
    public async Task Retrying_a_prerequisite_still_leases_and_undoes_its_remaining_dependent()
    {
        var clock = new UndoClock();
        using var host = new TestHost(time: clock);
        var batchId = ApplyDirect(host, Catalog.Find("apps.maps")!);
        AppendDependent(host, batchId);
        var store = new SqliteJournalStore(host.Data!.Database);
        // An older version could leave a dependent behind after undoing just the prerequisite.
        foreach (var entry in store.Load(batchId)!.Entries.Where(e => e.TweakId == "apps.maps"))
        {
            entry.Status = EntryStatus.Reverted;
            store.SaveEntry(batchId, entry);
        }
        IReadOnlySet<string>? leased = null;
        clock.Acquired = () => leased = new ChangeLease(host.Data.Database).Current()!.Resources;
        var expected = SessionResources.Keys(store.Load(batchId)!.Entries.Where(e => e.NeedsUndo).Select(e => e.Operation));

        var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.maps" } });

        Assert.NotNull(leased);
        Assert.Equal(expected.Order(StringComparer.Ordinal), leased.Order(StringComparer.Ordinal));
        Assert.Equal("services.maps-broker", Assert.Single(summary.GetProperty("succeededDependents").EnumerateArray()).GetProperty("id").GetString());
        Assert.Empty(summary.GetProperty("failedDependents").EnumerateArray());
        Assert.All(store.Load(batchId)!.Entries, e => Assert.False(e.NeedsUndo));
    }

    [Fact]
    public async Task The_change_status_reports_a_run_as_it_goes_on_and_once_it_is_over()
    {
        using var host = new TestHost();
        var tweak = FreshModerateTweak(host);
        var none = await host.Result("changes.status");
        Assert.Equal(JsonValueKind.Null, none.GetProperty("run").ValueKind);
        Assert.Equal(JsonValueKind.Null, none.GetProperty("undo").ValueKind);
        using var reached = new ManualResetEventSlim();
        using var gate = new ManualResetEventSlim();
        host.Platform.RestorePoints.Creating = () =>
        {
            reached.Set();
            gate.Wait(TimeSpan.FromSeconds(30));
        };
        var items = new[] { new { id = tweak.Id, title = "As the page shows it", category = tweak.Category, requiresReboot = false, package = (object?)null } };

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id }, items })).GetProperty("batchId").GetString()!;
        Assert.True(reached.Wait(TimeSpan.FromSeconds(30)));
        // The run holds the change lane; the status doesn't wait for it.
        var running = (await host.Result("changes.status").WaitAsync(TimeSpan.FromSeconds(10))).GetProperty("run");
        Assert.Equal("plan.apply", running.GetProperty("method").GetString());
        Assert.Equal(batchId, running.GetProperty("batchId").GetString());
        Assert.Equal([tweak.Id], running.GetProperty("tweakIds").EnumerateArray().Select(i => i.GetString()));
        Assert.Empty(running.GetProperty("findingIds").EnumerateArray());
        Assert.Equal(["As the page shows it"], running.GetProperty("items").EnumerateArray().Select(i => i.GetProperty("title").GetString()));
        Assert.True(running.GetProperty("restorePoint").GetBoolean());
        Assert.Empty(running.GetProperty("progress").EnumerateArray());
        Assert.Equal(JsonValueKind.Null, running.GetProperty("finished").ValueKind);
        gate.Set();
        var finished = await host.WhenFinished(batchId);

        var status = await host.Result("changes.status");
        var over = status.GetProperty("run");
        Assert.True(JsonElement.DeepEquals(finished, over.GetProperty("finished")));
        Assert.Equal(host.Events(RpcContract.ApplyProgressEvent).Select(e => e.ToString()),
            over.GetProperty("progress").EnumerateArray().Select(p => p.ToString()));
        Assert.Equal(JsonValueKind.Null, status.GetProperty("undo").ValueKind);
    }

    [Fact]
    public async Task The_change_status_reports_an_undo_and_its_end_goes_out_as_an_event()
    {
        using var host = new TestHost();
        var (tweak, batchId) = await Applied(host);
        // Without the page's rows, the status lists the tweaks the run applied.
        var run = (await host.Result("changes.status")).GetProperty("run");
        Assert.Equal([tweak.Id], run.GetProperty("items").EnumerateArray().Select(i => i.GetProperty("id").GetString()));
        using var reached = new ManualResetEventSlim();
        using var gate = new ManualResetEventSlim();
        host.PlatformCreating = () =>
        {
            reached.Set();
            gate.Wait(TimeSpan.FromSeconds(30));
        };

        var reply = host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });
        Assert.True(reached.Wait(TimeSpan.FromSeconds(30)));
        var running = (await host.Result("changes.status").WaitAsync(TimeSpan.FromSeconds(10))).GetProperty("undo");
        Assert.Equal(batchId, running.GetProperty("batchId").GetString());
        Assert.Equal(JsonValueKind.Null, running.GetProperty("tweakIds").ValueKind);
        Assert.True(running.GetProperty("running").GetBoolean());
        Assert.Empty(host.Events(RpcContract.UndoFinishedEvent));
        host.PlatformCreating = null;
        gate.Set();
        var summary = await reply;

        var ended = Assert.Single(host.Events(RpcContract.UndoFinishedEvent));
        Assert.False(ended.GetProperty("running").GetBoolean());
        Assert.True(JsonElement.DeepEquals(summary, ended.GetProperty("summary")));
        Assert.Equal(JsonValueKind.Null, ended.GetProperty("error").ValueKind);
        Assert.True(JsonElement.DeepEquals(ended, (await host.Result("changes.status")).GetProperty("undo")));

        // One that fails ends with its reply's error; undoing everything names no batch.
        Assert.Equal("notFound", await host.ErrorCode("history.revert", new { batchId = "20261028-142501-3fa9", lastEntry = -1, tweakIds = new[] { tweak.Id } }));
        var failed = (await host.Result("changes.status")).GetProperty("undo");
        Assert.Equal("notFound", failed.GetProperty("error").GetProperty("code").GetString());
        Assert.Equal([tweak.Id], failed.GetProperty("tweakIds").EnumerateArray().Select(i => i.GetString()));
        Assert.Equal(JsonValueKind.Null, failed.GetProperty("summary").ValueKind);
        await host.Result("history.revertAll", await ConfirmAll(host));
        var all = (await host.Result("changes.status")).GetProperty("undo");
        Assert.Equal(JsonValueKind.Null, all.GetProperty("batchId").ValueKind);
        Assert.Equal(3, host.Events(RpcContract.UndoFinishedEvent).Count());
        // One an open game session holds off ends with that refusal, as the page that asked shows it.
        TestSessions.Open(host.Data!.Database, "s1");
        Assert.Equal("sessionOpen", await host.ErrorCode("history.revertAll", await ConfirmAll(host)));
        Assert.Equal("sessionOpen", (await host.Result("changes.status")).GetProperty("undo").GetProperty("error").GetProperty("code").GetString());
        Assert.Equal(4, host.Events(RpcContract.UndoFinishedEvent).Count());
    }

    [Fact]
    public async Task A_new_run_puts_the_last_undo_away()
    {
        using var host = new TestHost();
        await Applied(host);
        await host.Result("history.revertAll", await ConfirmAll(host));
        Assert.Equal(JsonValueKind.Object, (await host.Result("changes.status")).GetProperty("undo").ValueKind);

        var (_, batchId) = await Applied(host);

        // The page that started the run put the undo away: one that loads again mustn't take it as this run's.
        var status = await host.Result("changes.status");
        Assert.Equal(batchId, status.GetProperty("run").GetProperty("batchId").GetString());
        Assert.Equal(JsonValueKind.Null, status.GetProperty("undo").ValueKind);
    }

    [Fact]
    public async Task ChangeLog_a_change_that_runs_out_of_memory_still_ends_in_the_status_and_releases_ownership()
    {
        // The app keeps running after it (App.OnDispatcherUnhandledException), and a page that loads again waits for its end.
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = FreshModerateTweak(host);
        host.Platform.RestorePoints.Creating = () => throw new OutOfMemoryException();

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;

        var finished = await host.WhenFinished(batchId);
        Assert.False(string.IsNullOrEmpty(finished.GetProperty("error").GetString()));
        Assert.True(JsonElement.DeepEquals(finished, (await host.Result("changes.status")).GetProperty("run").GetProperty("finished")));
        Assert.Null(new ChangeLease(host.Data!.Database).Current());

        host.Platform.RestorePoints.Creating = null;
        var (_, applied) = await Applied(host);
        host.PlatformCreating = () => throw new OutOfMemoryException();
        await Assert.ThrowsAsync<OutOfMemoryException>(() => host.Call("history.revert", new { batchId = applied, lastEntry = ConfirmedLastEntry(host, applied) }));
        host.PlatformCreating = null;

        var undo = (await host.Result("changes.status")).GetProperty("undo");
        Assert.False(undo.GetProperty("running").GetBoolean());
        Assert.Equal("internal", undo.GetProperty("error").GetProperty("code").GetString());
        Assert.True(JsonElement.DeepEquals(undo, Assert.Single(host.Events(RpcContract.UndoFinishedEvent))));
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
        var recovered = await host.Result("history.revert", new { batchId = applied, lastEntry = ConfirmedLastEntry(host, applied) });
        Assert.True(recovered.GetProperty("restored").GetInt32() > 0);
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Fact]
    public async Task ChangeLog_an_ordinary_worker_exception_records_one_safe_failure_and_still_completes_and_releases_ownership()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = FreshModerateTweak(host);
        var before = host.Platform.Dump();
        var original = new IOException(@"DO_NOT_LOG_ACCOUNT C:\Users\DO_NOT_LOG\secret.ini token=DO_NOT_LOG_TOKEN", unchecked((int)0x80070005));
        host.Publishing = message =>
        {
            if (message.GetProperty("event").GetString() != RpcContract.ApplyRestorePointEvent)
                return;
            host.Publishing = null;
            throw original;
        };

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(batchId);

        Assert.Equal(original.Message, finished.GetProperty("error").GetString());
        Assert.False(finished.GetProperty("journaled").GetBoolean());
        Assert.Equal(before, host.Platform.Dump());
        Assert.Null(new SqliteJournalStore(host.Data!.Database).Load(batchId));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        Assert.True(JsonElement.DeepEquals(finished, (await host.Result("changes.status")).GetProperty("run").GetProperty("finished")));
        Assert.True(JsonElement.DeepEquals(finished, Assert.Single(host.Events(RpcContract.ApplyFinishedEvent))));
        var record = Assert.Single(ChangeRecords(files));
        AssertChangeRecord(record, batchId, "apply");
        Assert.Equal("engineException", record.GetProperty("event").GetString());
        Assert.Equal("failed", record.GetProperty("status").GetString());
        Assert.False(string.IsNullOrWhiteSpace(record.GetProperty("message").GetString()));
        Assert.Equal(original.HResult, record.GetProperty("errorCode").GetInt32());
        Assert.DoesNotContain("DO_NOT_LOG", File.ReadAllText(files.Current), StringComparison.Ordinal);

        var retry = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        Assert.True((await host.WhenFinished(retry)).GetProperty("journaled").GetBoolean());
        Assert.Equal(TweakState.Applied, State(host, tweak));
        Assert.All(new SqliteJournalStore(host.Data.Database).Load(retry)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        Assert.Single(ChangeRecords(files), value => value.GetProperty("event").GetString() == "engineException");
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Fact]
    public async Task ChangeLog_a_contended_writer_and_throwing_warning_cannot_change_worker_completion_or_undo()
    {
        using var files = new ChangeLogTestFolder();
        var warnings = new ConcurrentQueue<ChangeWriteStatus>();
        var writer = files.Writer(lockTimeout: TimeSpan.Zero, unavailable: status =>
        {
            warnings.Enqueue(status);
            throw new IOException("DO_NOT_LOG_WARNING");
        });
        using var host = new TestHost(changeLog: writer);
        var (first, firstBatch) = await Applied(host);
        var logged = File.ReadAllText(files.Current);
        var second = FreshModerateTweak(host, first.Id);
        using (File.Open(files.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { second.Id } })).GetProperty("batchId").GetString()!;
            var finished = await host.WhenFinished(batchId);

            Assert.True(finished.GetProperty("journaled").GetBoolean());
            Assert.Equal(JsonValueKind.Null, finished.GetProperty("error").ValueKind);
            Assert.True(JsonElement.DeepEquals(finished, (await host.Result("changes.status")).GetProperty("run").GetProperty("finished")));
            Assert.Equal(TweakState.Applied, State(host, second));
            Assert.All(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
            Assert.Null(new ChangeLease(host.Data.Database).Current());
            Assert.Equal(new[] { ChangeWriteStatus.TimedOut }, warnings);
            Assert.Equal(logged, File.ReadAllText(files.Current));

            var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });

            Assert.True(summary.GetProperty("restored").GetInt32() > 0);
            Assert.Empty(summary.GetProperty("errors").EnumerateArray());
            Assert.Equal(TweakState.NotApplied, State(host, second));
            Assert.All(new SqliteJournalStore(host.Data.Database).Load(batchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
            Assert.Null(new ChangeLease(host.Data.Database).Current());
            var ended = (await host.Result("changes.status")).GetProperty("undo");
            Assert.False(ended.GetProperty("running").GetBoolean());
            Assert.Equal(JsonValueKind.Null, ended.GetProperty("error").ValueKind);
            Assert.True(JsonElement.DeepEquals(summary, ended.GetProperty("summary")));
            Assert.Equal(new[] { ChangeWriteStatus.TimedOut, ChangeWriteStatus.TimedOut }, warnings);
            Assert.Equal(logged, File.ReadAllText(files.Current));
        }

        var restored = await host.Result("history.revert", new { batchId = firstBatch, lastEntry = ConfirmedLastEntry(host, firstBatch) });
        Assert.True(restored.GetProperty("restored").GetInt32() > 0);
        Assert.Empty(restored.GetProperty("errors").EnumerateArray());
        Assert.Equal(TweakState.NotApplied, State(host, first));
        var terminal = ChangeRecords(files).Last();
        AssertChangeRecord(terminal, firstBatch, "revert");
        Assert.Equal("revert", terminal.GetProperty("event").GetString());
        Assert.Equal("succeeded", terminal.GetProperty("status").GetString());
        Assert.Equal(2, warnings.Count);
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
    }

    [Fact]
    public async Task ChangeLog_every_change_is_busy_while_another_Zeroframe_holds_the_lease()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var (tweak, batchId) = await Applied(host);
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
        host.Platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        var next = FreshModerateTweak(host);
        var saved = host.SavedSelection!;
        var logged = File.ReadAllText(files.Current);
        // The CLI, or Zeroframe's service cleaning up after a game session.
        using var other = Assert.IsType<LeaseResult.Acquired>(new ChangeLease(host.Data!.Database).TryAcquire(new("cli", LeasePurpose.Revert, []))).Owner;

        var refused = (await host.Call("plan.apply", new { tweakIds = new[] { next.Id } })).GetProperty("error");
        Assert.Equal(("busy", LeaseHold.Busy), (refused.GetProperty("code").GetString(), refused.GetProperty("message").GetString()));
        Assert.Equal("busy", await host.ErrorCode("setup.apply"));
        Assert.Equal("busy", await host.ErrorCode("scan.fix", new { findingIds = new[] { "network-throttling" } }));
        Assert.Equal("busy", await host.ErrorCode("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) }));
        Assert.Equal("busy", await host.ErrorCode("history.revertAll", await ConfirmAll(host)));

        // Refused before anything changed: the selection, the PC and the journal are as they were.
        Assert.Equal(saved.Include, host.SavedSelection!.Include);
        Assert.Equal(TweakState.NotApplied, State(host, next));
        Assert.Equal(TweakState.Applied, State(host, tweak));
        Assert.Equal(0xFFFFFFFFu, host.Platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        Assert.Single((await host.Result("history.list")).EnumerateArray());
        Assert.Equal(logged, File.ReadAllText(files.Current));
        other.Dispose();
        Assert.Equal(JsonValueKind.Object, (await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) })).ValueKind);
        Assert.Equal(TweakState.NotApplied, State(host, tweak));
    }

    [Fact]
    public async Task ChangeLog_undo_everything_waits_for_an_open_game_session()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var (tweak, _) = await Applied(host);
        var logged = File.ReadAllText(files.Current);
        TestSessions.Open(host.Data!.Database, "s1");

        var refused = (await host.Call("history.revertAll", await ConfirmAll(host))).GetProperty("error");

        Assert.Equal(("sessionOpen", LeaseHold.UndoEverythingWaits), (refused.GetProperty("code").GetString(), refused.GetProperty("message").GetString()));
        Assert.Equal(TweakState.Applied, State(host, tweak));
        Assert.Equal(logged, File.ReadAllText(files.Current));
        TestSessions.End(host.Data!.Database, "s1");
        Assert.Equal(JsonValueKind.Object, (await host.Result("history.revertAll", await ConfirmAll(host))).ValueKind);
        Assert.Equal(TweakState.NotApplied, State(host, tweak));
    }

    [Fact]
    public async Task A_change_a_game_session_holds_waits_and_says_to_close_the_game()
    {
        using var host = new TestHost();
        TestSessions.Open(host.Data!.Database, "s1", SessionKeys("services.maps-broker"));

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "services.maps-broker" }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        var steps = host.Events(RpcContract.ApplyProgressEvent).Where(e => e.GetProperty("batchId").GetString() == batchId).ToList();
        var held = Assert.Single(steps, e => e.GetProperty("tweakId").GetString() == "services.maps-broker");
        // No session action changes this service, so the message names none.
        Assert.Equal(("skipped", "Close the game first: a game session is using this."),
            (held.GetProperty("status").GetString(), held.GetProperty("message").GetString()));
        // Only what the session holds waits: the app removal it needs goes ahead.
        Assert.Contains(steps, e => e.GetProperty("tweakId").GetString() == "apps.maps" && e.GetProperty("status").GetString() == "done");
        Assert.Equal(TweakState.NotApplied, State(host, Catalog.Find("services.maps-broker")!));
    }

    [Fact]
    public async Task Running_as_another_account_says_so_and_changes_only_the_machine()
    {
        var other = new OtherAccount(@"PC\admin", @"PC\you");
        using var host = new TestHost(otherAccount: other);
        var user = Catalog.Find("ai.copilot-button")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;

        Assert.Equal(other.Notice, (await host.Result("system.getInfo")).GetProperty("otherAccount").GetString());
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { user.Id, machine.Id }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        var steps = host.Events(RpcContract.ApplyProgressEvent).Where(e => e.GetProperty("batchId").GetString() == batchId).ToList();
        var skipped = Assert.Single(steps, e => e.GetProperty("tweakId").GetString() == user.Id);
        Assert.Equal(("skipped", other.Message), (skipped.GetProperty("status").GetString(), skipped.GetProperty("message").GetString()));
        Assert.Equal((TweakState.NotApplied, TweakState.Applied), (State(host, user), State(host, machine)));
        using var usual = new TestHost();
        Assert.Equal(JsonValueKind.Null, (await usual.Result("system.getInfo")).GetProperty("otherAccount").ValueKind);
    }

    [Theory]
    [InlineData("tweak")]
    [InlineData("batch")]
    [InlineData("everything")]
    public async Task Running_as_another_account_leaves_the_users_own_settings_for_them_to_undo(string undo)
    {
        using var host = new TestHost(otherAccount: new OtherAccount(@"PC\admin", @"PC\you"));
        var user = Catalog.Find("ai.copilot-button")!;
        // The signed-in user's own run, made from their account, which put the tweak in the saved selection.
        var mine = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database)).Apply([user],
            new ApplyOptions { CreateRestorePoint = false, UserSid = "S-1-5-21-1-2-3-1001", Selection = new SelectionEdit([user.Id], []) }).BatchId!;
        new SettingsStore(host.Data.Database).Set(SettingsStore.SelectionKey, new Selection { Include = [user.Id] });

        var summary = undo switch
        {
            "tweak" => await host.Result("history.revert", new { batchId = mine, lastEntry = ConfirmedLastEntry(host, mine), tweakIds = new[] { user.Id } }),
            "batch" => await host.Result("history.revert", new { batchId = mine, lastEntry = ConfirmedLastEntry(host, mine) }),
            _ => await host.Result("history.revertAll", await ConfirmAll(host)),
        };

        Assert.Contains("own settings", Assert.Single(summary.GetProperty("otherAccounts").EnumerateArray()).GetString());
        Assert.Empty(summary.GetProperty("errors").EnumerateArray());
        // Still in effect, so setup keeps it as it was: undoing it from the user's own account leaves it out then.
        Assert.Empty(summary.GetProperty("leftOut").EnumerateArray());
        Assert.Equal([user.Id], host.SavedSelection!.Include);
        Assert.Equal(TweakState.Applied, State(host, user));
    }

    [Fact]
    public async Task Installs_wait_while_a_game_session_is_open()
    {
        using var host = new TestHost();
        var psp = AddAmdPsp(host);
        TestSessions.Open(host.Data!.Database, "s1");

        var during = (await host.Result("plan.apply", new { tweakIds = new[] { "drivers.amd-psp" }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(during);

        var step = Assert.Single(host.Events(RpcContract.ApplyProgressEvent), e => e.GetProperty("batchId").GetString() == during);
        Assert.Equal(("skipped", LeaseHold.InstallsWait), (step.GetProperty("status").GetString(), step.GetProperty("message").GetString()));
        Assert.Equal((0, "4.13.0.0"), (host.Platform.WindowsUpdate.Installs, host.Platform.Drivers.Devices[psp].Version));

        TestSessions.End(host.Data!.Database, "s1");
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { "drivers.amd-psp" }, skipRestorePoint = true })).GetProperty("batchId").GetString()!);
        Assert.Equal("5.46.0.0", host.Platform.Drivers.Devices[psp].Version);
    }

    [Fact]
    public async Task An_undo_blocked_by_a_newer_registry_change_keeps_the_saved_pick()
    {
        using var host = new TestHost();
        var store = new SqliteJournalStore(host.Data!.Database);
        var hags = Catalog.Find("graphics.hags-on")! with { AppliesWhen = [] };
        var op = Assert.IsType<RegistryOp>(Assert.Single(hags.Operations));
        var engine = new TweakEngine(host.Platform.Context, store);
        var settings = new SettingsStore(host.Data.Database);
        settings.Set(SettingsStore.SelectionKey, new Selection { Include = [hags.Id] });
        host.Platform.Registry.Set(op.Hive, op.Path, op.Name, RegValue.Dword(0));
        var first = engine.Apply([hags], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        host.Platform.Registry.Set(op.Hive, op.Path, op.Name, RegValue.Dword(1));
        var newer = engine.Apply([hags], new ApplyOptions { CreateRestorePoint = false }).BatchId!;

        var undo = await host.Result("history.revert", new { batchId = first, lastEntry = ConfirmedLastEntry(host, first), tweakIds = new[] { hags.Id } });

        Assert.Equal(0, undo.GetProperty("restored").GetInt32());
        Assert.Contains(newer, Assert.Single(undo.GetProperty("errors").EnumerateArray()).GetString()!);
        Assert.Empty(undo.GetProperty("leftOut").EnumerateArray());
        Assert.Equal([hags.Id], host.SavedSelection!.Include);
        Assert.Equal(2u, Assert.IsType<uint>(host.Platform.Registry.Get(op.Hive, op.Path, op.Name)?.ToNative()));
        Assert.Equal(EntryStatus.Applied, Assert.Single(store.Load(first)!.Entries).Status);
    }

    [Fact]
    public async Task An_undo_reads_the_batch_again_once_it_holds_the_lease()
    {
        using var host = new TestHost();
        var (tweak, batchId) = await Applied(host);
        // Between reading the batch and taking the lease, the CLI undoes it and applies the tweak again in a batch of its own.
        host.PlatformCreating = () =>
        {
            host.PlatformCreating = null;
            var engine = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database));
            engine.Revert(engine.Journal.Load(batchId)!);
            engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false });
        };

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });

        // Nothing of the old batch was left to undo, so the newer change stays.
        Assert.Equal(0, undo.GetProperty("restored").GetInt32());
        Assert.Equal(TweakState.Applied, State(host, tweak));
    }

    [Fact]
    public async Task An_undo_a_game_session_holds_waits_and_says_to_close_the_game()
    {
        using var host = new TestHost();
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "services.maps-broker" }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        TestSessions.Open(host.Data!.Database, "s1", SessionKeys("services.maps-broker"));

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "services.maps-broker" } });

        var error = Assert.Single(undo.GetProperty("errors").EnumerateArray()).GetString();
        Assert.EndsWith(": Close the game first: a game session is using this.", error);
        Assert.Equal(TweakState.Applied, State(host, Catalog.Find("services.maps-broker")!));
    }

    [Fact]
    public async Task History_leaves_a_game_session_batch_to_the_service()
    {
        using var host = new TestHost();
        var batch = new JournalBatch
        {
            Id = TweakEngine.NewBatchId(TimeProvider.System), CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName,
            User = Environment.UserName, Kind = BatchKind.Session, SessionId = "s1",
        };
        new SqliteJournalStore(host.Data!.Database).CreateBatch(batch);

        var refused = (await host.Call("history.revert", new { batchId = batch.Id, lastEntry = -1 })).GetProperty("error");

        Assert.Equal(("invalidParams", TweakEngine.RevertRefusal(batch)), (refused.GetProperty("code").GetString(), refused.GetProperty("message").GetString()));
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
    }

    [Fact]
    public async Task Opening_the_database_links_older_batches_to_this_account()
    {
        using var host = new TestHost();
        var store = new SqliteJournalStore(host.Data!.Database);
        var id = TweakEngine.NewBatchId(TimeProvider.System);
        // As versions before game sessions wrote it: the account by name only.
        store.CreateBatch(new JournalBatch { Id = id, CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName, User = Environment.UserName });

        await host.Result("history.list");

        using var identity = WindowsIdentity.GetCurrent();
        Assert.Equal(identity.User!.Value, store.Load(id)!.UserSid);
    }

    [Fact]
    public async Task RevertAll_formats_errors_consistently_with_RevertBatch()
    {
        using var host = new TestHost();
        var batchId = ApplyDirect(host, Catalog.Find("services.maps-broker")!);
        var confirmed = await ConfirmAll(host);
        host.PlatformCreating = () =>
        {
            host.PlatformCreating = null;
            TestSessions.Open(host.Data!.Database, "s1", SessionKeys("services.maps-broker"));
        };

        var revertAll = await host.Result("history.revertAll", confirmed);

        var allError = Assert.Single(revertAll.GetProperty("errors").EnumerateArray()).GetString();
        Assert.EndsWith(": Close the game first: a game session is using this.", allError);
        var revertBatch = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "services.maps-broker" } });
        Assert.Equal(allError, Assert.Single(revertBatch.GetProperty("errors").EnumerateArray()).GetString());
        Assert.Equal(TweakState.Applied, State(host, Catalog.Find("services.maps-broker")!));
    }

    [Fact]
    public async Task Reverting_with_an_unreadable_saved_selection_still_completes_and_returns_summary()
    {
        using var host = new TestHost();
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "shell.file-extensions" }, skipRestorePoint = true }))
            .GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new[] { 1 });

        var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "shell.file-extensions" } });

        Assert.True(summary.GetProperty("restored").GetInt32() > 0);
        Assert.Empty(summary.GetProperty("errors").EnumerateArray());
        Assert.Empty(summary.GetProperty("leftOut").EnumerateArray());
        Assert.True(summary.GetProperty("explorer").GetProperty("restarted").GetBoolean());
        Assert.Equal(TweakState.NotApplied, State(host, Catalog.Find("shell.file-extensions")!));
        Assert.All(new SqliteJournalStore(host.Data.Database).Load(batchId)!.Entries, e => Assert.False(e.NeedsUndo));
    }

    [Fact]
    public async Task Reverting_with_unrelated_tweakIds_absent_from_the_batch_leaves_saved_selection_unchanged()
    {
        using var host = new TestHost();
        var batchId = ApplyDirect(host, Catalog.Find("telemetry.diagnostic-data")!);
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Include = ["apps.camera"] });

        var summary = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.camera" } });

        Assert.Equal(0, summary.GetProperty("restored").GetInt32());
        Assert.Empty(summary.GetProperty("leftOut").EnumerateArray());
        Assert.Equal(["apps.camera"], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
    }
}

public class HostSetupAndPlanTests : HostTestBase
{
    [Fact]
    public async Task ChangeLog_applying_replies_at_once_reports_every_tweak_and_can_be_undone()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = FreshModerateTweak(host);

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(batchId);

        Assert.True(finished.GetProperty("journaled").GetBoolean());
        Assert.Equal(JsonValueKind.Null, finished.GetProperty("error").ValueKind);
        Assert.Single(host.Events(RpcContract.ApplyRestorePointEvent));
        Assert.Contains($"Zeroframe {batchId}", host.Platform.RestorePoints.Created);
        var progress = host.Events(RpcContract.ApplyProgressEvent).Where(e => e.GetProperty("batchId").GetString() == batchId).ToList();
        Assert.Equal(["running", "done"], progress.Select(p => p.GetProperty("status").GetString()));
        Assert.All(progress, p => Assert.Equal(1, p.GetProperty("total").GetInt32()));
        // The pick joins the saved selection, so setup won't call it left over.
        Assert.Contains(tweak.Id, host.SavedSelection!.Include);
        var appliedRecords = ChangeRecords(files);
        Assert.Equal(new[] { "restorePoint", "tweak", "apply" }, appliedRecords.Select(record => record.GetProperty("event").GetString()));
        Assert.All(appliedRecords, record =>
        {
            AssertChangeRecord(record, batchId, "apply");
            Assert.Equal("succeeded", record.GetProperty("status").GetString());
        });
        Assert.Equal(tweak.Id, Assert.Single(appliedRecords, record => record.GetProperty("event").GetString() == "tweak").GetProperty("tweakId").GetString());
        var logged = File.ReadAllText(files.Current);
        Assert.Equal("applied", (await host.Result("tweaks.get", new { id = tweak.Id })).GetProperty("state").GetString());

        var batch = (await host.Result("history.list")).EnumerateArray().First();
        Assert.Equal(batchId, batch.GetProperty("id").GetString());
        Assert.Equal("applied", batch.GetProperty("status").GetString());
        Assert.Equal(tweak.Title, batch.GetProperty("tweaks")[0].GetProperty("title").GetString());
        Assert.Equal(logged, File.ReadAllText(files.Current));

        var undo = await host.Result("history.revert", new { batchId, lastEntry = batch.GetProperty("lastEntry").GetInt32() });
        Assert.True(undo.GetProperty("restored").GetInt32() > 0);
        Assert.Empty(undo.GetProperty("errors").EnumerateArray());
        Assert.Equal("notApplied", (await host.Result("tweaks.get", new { id = tweak.Id })).GetProperty("state").GetString());
        Assert.Equal("reverted", (await host.Result("history.list"))[0].GetProperty("status").GetString());
        // A batch of one tweak: undoing it undoes that tweak, so the pick leaves the selection again.
        Assert.Equal([tweak.Title], undo.GetProperty("leftOut").EnumerateArray().Select(t => t.GetProperty("title").GetString()));
        Assert.DoesNotContain(tweak.Id, host.SavedSelection!.Include);
        var revertedRecords = ChangeRecords(files);
        Assert.Equal(appliedRecords.Length + 1, revertedRecords.Length);
        var reverted = Assert.Single(revertedRecords, record => record.GetProperty("event").GetString() == "revert");
        AssertChangeRecord(reverted, batchId, "revert");
        Assert.Equal("succeeded", reverted.GetProperty("status").GetString());
        Assert.All(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
    }

    [Fact]
    public async Task Explorer_restarts_after_a_run_or_undo_that_changed_what_it_reads_only_at_start()
    {
        using var host = new TestHost();

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "shell.file-extensions" } })).GetProperty("batchId").GetString()!;
        var explorer = (await host.WhenFinished(batchId)).GetProperty("explorer");

        Assert.True(explorer.GetProperty("restarted").GetBoolean());
        Assert.Equal("Explorer restarted to show the changes.", explorer.GetProperty("message").GetString());
        Assert.Equal(1, host.Platform.Shell.Restarts);
        host.Platform.Shell.Outcome = ShellRestart.NotBack;
        var undone = (await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) })).GetProperty("explorer");
        Assert.False(undone.GetProperty("restarted").GetBoolean());
        Assert.StartsWith("Explorer didn't start again.", undone.GetProperty("message").GetString());

        // winutil sets End task's value without restarting Explorer: no restart, and no word of one.
        var live = (await host.Result("plan.apply", new { tweakIds = new[] { "shell.end-task" } })).GetProperty("batchId").GetString()!;
        Assert.Equal(JsonValueKind.Null, (await host.WhenFinished(live)).GetProperty("explorer").ValueKind);
        Assert.Equal(JsonValueKind.Null, (await host.Result("history.revertAll", await ConfirmAll(host))).GetProperty("explorer").ValueKind);
        Assert.Equal(2, host.Platform.Shell.Restarts);
    }

    [Fact]
    public async Task Undoing_one_tweak_of_a_run_leaves_it_out_of_setup()
    {
        using var host = new TestHost();
        var batchId = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "security.memory-integrity" } });

        var left = Assert.Single(undo.GetProperty("leftOut").EnumerateArray());
        Assert.Equal(Catalog.Find("security.memory-integrity")!.Title, left.GetProperty("title").GetString());
        // Not an app, nor one that comes back with an app, so the notice sends it to Optimize.
        Assert.Equal("security", left.GetProperty("category").GetString());
        Assert.Equal(JsonValueKind.Null, left.GetProperty("backWith").ValueKind);
        Assert.Contains("security.memory-integrity", host.SavedSelection!.Exclude);
        var preview = await host.Result("setup.preview");
        Assert.DoesNotContain(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == "security.memory-integrity");

        // Undoing the rest of the run only rolls it back.
        var rest = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });
        Assert.True(rest.GetProperty("restored").GetInt32() > 0);
        Assert.Empty(rest.GetProperty("leftOut").EnumerateArray());
        Assert.Equal(["security.memory-integrity"], host.SavedSelection!.Exclude);
    }

    [Fact]
    public async Task Setup_makes_user_changes_for_new_accounts_only_when_asked()
    {
        using var host = new TestHost();
        const string advanced = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

        var first = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(first);
        Assert.Null(host.Platform.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs"));
        var second = (await host.Result("setup.apply", new { newUsers = true })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(second);

        Assert.True(host.Platform.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs")?.SameAs(RegValue.Dword(0)));
        var undo = await host.Result("history.revert", new { batchId = second, lastEntry = ConfirmedLastEntry(host, second) });
        Assert.Empty(undo.GetProperty("errors").EnumerateArray());
        Assert.Null(host.Platform.Registry.Get(RegHive.DefaultUser, advanced, "Start_TrackProgs"));
    }

    [Fact]
    public async Task Undoing_an_app_says_which_left_out_tweaks_are_apps()
    {
        using var host = new TestHost();
        var batchId = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { "apps.gamebar" } });

        // Optimize doesn't list apps: the notice sends the app to the Apps screen, and the tweak that needs it comes back with it.
        Assert.Equal([("apps.gamebar", "Remove Game Bar", "apps", null), ("gamebar.protocol-popups", "No Game Bar popups", "gamebar", "apps.gamebar")],
            undo.GetProperty("leftOut").EnumerateArray().Select(t => (t.GetProperty("id").GetString(), t.GetProperty("title").GetString(),
                t.GetProperty("category").GetString(), t.GetProperty("backWith").GetString())));
        Assert.Contains("apps.gamebar", host.SavedSelection!.Exclude);
        Assert.Contains("gamebar.protocol-popups", host.SavedSelection.Exclude);
        var back = await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = true });
        Assert.Equal(["No Game Bar popups"], back.GetProperty("alsoBack").EnumerateArray().Select(t => t.GetString()));
        Assert.Empty(host.SavedSelection!.Exclude);
    }

    [Fact]
    public async Task Applying_a_tweak_again_brings_back_the_tweaks_its_undo_left_out()
    {
        using var host = new TestHost();
        var setup = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(setup);

        var undo = await host.Result("history.revert", new { batchId = setup, lastEntry = ConfirmedLastEntry(host, setup), tweakIds = new[] { "apps.maps" } });

        // The tweak that needs the app is left out with it, and comes back with it.
        Assert.Equal([("apps.maps", null), ("services.maps-broker", "apps.maps")],
            undo.GetProperty("leftOut").EnumerateArray().Select(t => (t.GetProperty("id").GetString(), t.GetProperty("backWith").GetString())));
        Assert.Equal(["apps.maps", "services.maps-broker"], host.SavedSelection!.Exclude.Order(StringComparer.Ordinal));

        var other = FreshModerateTweak(host);
        var again = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.maps", other.Id } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(again);

        Assert.Empty(host.SavedSelection!.Exclude);
        Assert.Contains("services.maps-broker", SelectionResolver.Resolve(Catalog, host.SavedSelection).Tweaks.Select(t => t.Id));
        // The run keeps what came back with it, so undoing the whole run leaves both out again.
        await host.Result("history.revert", new { batchId = again, lastEntry = ConfirmedLastEntry(host, again) });
        Assert.Equal(["apps.maps", "services.maps-broker"], host.SavedSelection!.Exclude.Order(StringComparer.Ordinal));
        Assert.Empty(host.SavedSelection.Include);
    }

    [Fact]
    public async Task Undoing_a_whole_run_of_picks_takes_them_back_out_of_the_selection()
    {
        using var host = new TestHost();
        // Game Bar kept, and nothing answered yet about Mail and Calendar or the print spooler.
        await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = false });
        var before = host.SavedSelection!;
        // The Apps screen saves an app pick when it's ticked, before Review applies it.
        await host.Result("apps.setSelected", new { tweakId = "apps.mail-calendar", selected = true });
        string[] picks = ["apps.mail-calendar", "services.print-spooler-off", "gamebar.protocol-popups"];
        var batchId = (await host.Result("plan.apply", new { tweakIds = picks })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        Assert.All(picks.Append("apps.gamebar"), id => Assert.Contains(id, host.SavedSelection!.Include));

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });

        // The selection is as it was before the run: nothing is left out, and Game Bar is kept again.
        Assert.Empty(undo.GetProperty("leftOut").EnumerateArray());
        Assert.Equal(before.Include, host.SavedSelection!.Include);
        Assert.Equal(before.Exclude.Order(), host.SavedSelection.Exclude.Order());
        var preview = await host.Result("setup.preview");
        var choices = preview.GetProperty("choices").EnumerateArray().Select(c => c.GetProperty("id").GetString()).ToList();
        Assert.Contains("apps.mail-calendar", choices);
        Assert.Contains("services.print-spooler-off", choices);
        Assert.DoesNotContain(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() is "apps.gamebar"
            or "apps.mail-calendar" or "services.print-spooler-off" or "gamebar.protocol-popups");
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Undoing_a_run_from_before_a_split_leaves_the_split_off_tweak_out_too(bool byName)
    {
        using var host = new TestHost();
        // Version 1's ai.recall also wrote ai.recall-user's value. Kept in setup, then applied again from Optimize: the run
        // took it out of the excludes, and the selection was upgraded since.
        var recall = Catalog.Find("ai.recall")!;
        var old = recall with { Operations = [.. recall.Operations, .. Catalog.Find("ai.recall-user")!.Operations] };
        var other = FreshModerateTweak(host);
        var run = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database)).Apply([old, other],
            new ApplyOptions { CreateRestorePoint = false, Selection = new SelectionEdit(["ai.recall", other.Id], ["ai.recall"]) });
        new SettingsStore(host.Data.Database).Set(SettingsStore.SelectionKey, new Selection { Include = ["ai.recall", other.Id] });

        object request = byName ? new { batchId = run.BatchId, lastEntry = ConfirmedLastEntry(host, run.BatchId), tweakIds = new[] { "ai.recall" } }
            : new { batchId = run.BatchId, lastEntry = ConfirmedLastEntry(host, run.BatchId) };
        var undo = await host.Result("history.revert", request);

        // Undoing it undid the per-user value too, so setup doesn't write it again and delete Recall's snapshots.
        Assert.Empty(undo.GetProperty("errors").EnumerateArray());
        Assert.Equal(["ai.recall", "ai.recall-user"], host.SavedSelection!.Exclude.Order(StringComparer.Ordinal));
        string[] included = byName ? [other.Id] : [];
        Assert.Equal(included, host.SavedSelection.Include);
        string[] leftOut = byName ? ["ai.recall", "ai.recall-user"] : [];
        Assert.Equal(leftOut, undo.GetProperty("leftOut").EnumerateArray().Select(t => t.GetProperty("id").GetString()));
    }

    [Fact]
    public async Task Taking_back_a_run_keeps_what_a_later_pick_needs()
    {
        using var host = new TestHost();
        await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = false });
        var first = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.gamebar", "services.print-spooler-off" } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(first);
        // Picked later, and it needs Game Bar gone.
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { "gamebar.protocol-popups" } })).GetProperty("batchId").GetString()!);

        await host.Result("history.revert", new { batchId = first, lastEntry = ConfirmedLastEntry(host, first) });

        Assert.Equal(["gamebar.protocol-popups"], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
        Assert.Empty(SelectionResolver.Resolve(Catalog, host.SavedSelection).Errors);
    }

    [Fact]
    public async Task Undoing_the_rest_of_a_run_keeps_a_pick_applied_again_since()
    {
        using var host = new TestHost();
        const string spooler = "services.print-spooler-off";
        var other = FreshModerateTweak(host, except: spooler);
        var first = (await host.Result("plan.apply", new { tweakIds = new[] { spooler, other.Id } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(first);
        // Undone alone, the spooler is left out; applied again, it's picked again.
        await host.Result("history.revert", new { batchId = first, lastEntry = ConfirmedLastEntry(host, first), tweakIds = new[] { spooler } });
        Assert.Contains(spooler, host.SavedSelection!.Exclude);
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { spooler } })).GetProperty("batchId").GetString()!);

        await host.Result("history.revert", new { batchId = first, lastEntry = ConfirmedLastEntry(host, first) });

        // The first run's undo takes back only what it still had in effect.
        Assert.Equal([spooler], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task ChangeLog_tweaks_already_in_place_are_skipped_with_a_reason_without_adding_records()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = FreshModerateTweak(host);
        var first = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(first);
        var logged = File.ReadAllText(files.Current);

        var again = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(again);

        Assert.False(finished.GetProperty("journaled").GetBoolean());
        var skipped = Assert.Single(host.Events(RpcContract.ApplyProgressEvent), e => e.GetProperty("batchId").GetString() == again);
        Assert.Equal("skipped", skipped.GetProperty("status").GetString());
        Assert.Equal("Already in place.", skipped.GetProperty("message").GetString());
        Assert.Equal(logged, File.ReadAllText(files.Current));
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
        Assert.True(JsonElement.DeepEquals(finished, (await host.Result("changes.status")).GetProperty("run").GetProperty("finished")));
    }

    [Fact]
    public async Task ChangeLog_a_failed_restore_point_records_the_reserved_attempt_id_until_it_is_skipped()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        var tweak = FreshModerateTweak(host);
        host.Platform.RestorePoints.Failure = "System Protection is off.";

        var stopped = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(stopped);

        Assert.False(finished.GetProperty("journaled").GetBoolean());
        Assert.Equal("System Protection is off.", finished.GetProperty("restorePointError").GetString());
        Assert.DoesNotContain(host.Events(RpcContract.ApplyProgressEvent), e => e.GetProperty("batchId").GetString() == stopped);
        // Nothing changed, so the pick didn't join the selection either: none was saved before, and none is now.
        Assert.Null(host.SavedSelection);
        var stoppedRecords = ChangeRecords(files);
        Assert.Equal(new[] { "restorePoint", "apply" }, stoppedRecords.Select(record => record.GetProperty("event").GetString()));
        Assert.All(stoppedRecords, record => AssertChangeRecord(record, stopped, "apply"));
        Assert.Equal(new[] { "failed", "aborted" }, stoppedRecords.Select(record => record.GetProperty("status").GetString()));
        Assert.Null(new SqliteJournalStore(host.Data!.Database).Load(stopped));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = false });
        var saved = host.SavedSelection!;
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!);
        Assert.Equal(saved.Include, host.SavedSelection!.Include);
        Assert.Equal(saved.Exclude, host.SavedSelection!.Exclude);

        var retry = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        Assert.True((await host.WhenFinished(retry)).GetProperty("journaled").GetBoolean());
        Assert.Contains(tweak.Id, host.SavedSelection!.Include);
        var retryRecords = ChangeRecords(files).Where(record => record.GetProperty("batchId").GetString() == retry).ToArray();
        Assert.Equal(new[] { "restorePoint", "tweak", "apply" }, retryRecords.Select(record => record.GetProperty("event").GetString()));
        Assert.All(retryRecords, record => AssertChangeRecord(record, retry, "apply"));
        Assert.Equal(new[] { "skipped", "succeeded", "succeeded" }, retryRecords.Select(record => record.GetProperty("status").GetString()));
    }

    [Fact]
    public async Task A_second_change_while_one_runs_is_busy()
    {
        using var host = new TestHost();
        var tweak = FreshModerateTweak(host);
        using var gate = new ManualResetEventSlim();
        host.Platform.RestorePoints.Creating = () => gate.Wait(TimeSpan.FromSeconds(30));

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { tweak.Id } })).GetProperty("batchId").GetString()!;
        Assert.Equal("busy", await host.ErrorCode("setup.apply"));
        Assert.Equal("busy", await host.ErrorCode("history.revertAll", await ConfirmAll(host)));
        // Saving a choice waits for nothing: it is refused instead of landing when the run ends.
        Assert.Equal("busy", await host.ErrorCode("apps.setSelected", new { tweakId = "apps.gamebar", selected = false }));
        Assert.Equal("busy", await host.ErrorCode("checklist.setDone", new { id = "bios.ftpm", done = false }));
        Assert.Equal("busy", await host.ErrorCode("setup.answer", new { remove = new[] { "apps.paint" }, keep = Array.Empty<string>() }));
        Assert.Equal("busy", await host.ErrorCode("tweaks.select", new { id = "power.fast-startup-off" }));
        // Ending the session now would cut the run off between journal writes.
        Assert.Equal("busy", await host.ErrorCode("system.restart"));
        Assert.Equal(0, host.Restarts);
        // Reads that don't touch the PC's state answer during the run.
        var quick = TimeSpan.FromSeconds(10);
        Assert.Equal(JsonValueKind.Array, (await host.Result("history.list").WaitAsync(quick)).ValueKind);
        Assert.Equal(JsonValueKind.Object, (await host.Result("system.getInfo").WaitAsync(quick)).ValueKind);
        gate.Set();

        Assert.True((await host.WhenFinished(batchId)).GetProperty("journaled").GetBoolean());
        Assert.Equal(JsonValueKind.Object, (await host.Result("history.revertAll", await ConfirmAll(host))).ValueKind);
    }

    [Fact]
    public async Task Setup_asks_once_about_each_feature_it_would_take_away()
    {
        using var host = new TestHost();
        host.Platform.Facts.Add(Facts.PrinterInstalled);

        var choices = (await host.Result("setup.preview")).GetProperty("choices").EnumerateArray().ToList();

        Assert.All(choices, c => Assert.True(Catalog.Find(c.GetProperty("id").GetString()!)!.AskInSetup));
        var snipping = Assert.Single(choices, c => c.GetProperty("id").GetString() == "apps.snipping-tool");
        Assert.Equal("Win+Shift+S screenshots", snipping.GetProperty("loses").GetString());
        Assert.Equal("apps", snipping.GetProperty("category").GetString());
        Assert.Equal("notApplied", snipping.GetProperty("state").GetString());
        // A feature this PC needs isn't worth a question: with a printer installed, the spooler isn't offered.
        Assert.DoesNotContain(choices, c => c.GetProperty("id").GetString() == "services.print-spooler-off");

        var change = await host.Result("setup.answer", new { remove = new[] { "apps.snipping-tool" }, keep = new[] { "apps.camera", "services.print-spooler-off" } });

        Assert.Empty(change.GetProperty("alsoLeftOut").EnumerateArray());
        // In the selection's own terms: included is removed, excluded is kept.
        Assert.Equal(["apps.snipping-tool"], host.SavedSelection!.Include);
        Assert.Equal(["apps.camera", "services.print-spooler-off"], host.SavedSelection.Exclude);
        var after = await host.Result("setup.preview");
        var left = after.GetProperty("choices").EnumerateArray().Select(c => c.GetProperty("id").GetString()).ToList();
        Assert.Equal(choices.Count - 2, left.Count);
        Assert.DoesNotContain("apps.snipping-tool", left);
        var items = after.GetProperty("items").EnumerateArray().Select(i => i.GetProperty("id").GetString()).ToList();
        Assert.Contains("apps.snipping-tool", items);
        Assert.DoesNotContain("apps.camera", items);

        // Only setup's choices, each answered one way.
        Assert.Equal("invalidParams", await host.ErrorCode("setup.answer", new { remove = new[] { "telemetry.diagnostic-data" }, keep = Array.Empty<string>() }));
        Assert.Equal("invalidParams", await host.ErrorCode("setup.answer", new { remove = new[] { "apps.paint" }, keep = new[] { "apps.paint" } }));
        Assert.Equal("invalidParams", await host.ErrorCode("setup.answer", new { remove = Array.Empty<string>(), keep = Array.Empty<string>() }));
        Assert.Equal("notFound", await host.ErrorCode("setup.answer", new { remove = new[] { "apps.no-such-app" }, keep = Array.Empty<string>() }));
    }

    [Fact]
    public async Task Setup_says_which_features_Zeroframe_suggests_removing()
    {
        using var host = new TestHost();

        var preview = await host.Result("setup.preview");

        var choices = preview.GetProperty("choices").EnumerateArray().ToDictionary(c => c.GetProperty("id").GetString()!);
        Assert.True(choices["apps.phone-link"].GetProperty("suggestRemove").GetBoolean());
        Assert.False(choices["apps.paint"].GetProperty("suggestRemove").GetBoolean());
        // Only a suggestion: until it's answered, setup leaves the tweak out.
        Assert.DoesNotContain(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == "apps.phone-link");
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Setup_keeps_VM_features_by_default_and_remembers_explicit_choices(bool remove)
    {
        using var host = new TestHost();
        const string id = "security.unused-virtualization";

        var preview = await host.Result("setup.preview");
        var choice = Assert.Single(preview.GetProperty("choices").EnumerateArray(), c => c.GetProperty("id").GetString() == id);

        Assert.False(choice.GetProperty("suggestRemove").GetBoolean());
        Assert.Equal("WSL 2, Android apps, Sandbox and Hyper-V", choice.GetProperty("loses").GetString());
        Assert.DoesNotContain(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == id);

        await host.Result("setup.answer", new
        {
            remove = remove ? new[] { id } : Array.Empty<string>(),
            keep = remove ? Array.Empty<string>() : new[] { id },
        });

        var after = await host.Result("setup.preview");

        Assert.Equal(remove, after.GetProperty("items").EnumerateArray().Any(i => i.GetProperty("id").GetString() == id));
        Assert.DoesNotContain(after.GetProperty("choices").EnumerateArray(), c => c.GetProperty("id").GetString() == id);
        Assert.Equal(remove, host.SavedSelection!.Include.Contains(id));
        Assert.Equal(!remove, host.SavedSelection!.Exclude.Contains(id));
    }

    [Fact]
    public async Task Setup_names_the_drivers_memory_integrity_may_block_when_it_turns_it_on()
    {
        using var host = new TestHost
        {
            Scan = sources => sources.DriverList.Add(FakeScanSources.Driver("WinRing0_1_2_0", company: "OpenLibSys.org", file: @"C:\Program Files\FanApp\WinRing0x64.sys")),
        };

        var preview = await host.Result("setup.preview");

        Assert.Contains(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == DriverAudit.MemoryIntegrityTweak);
        var blocker = Assert.Single(preview.GetProperty("memoryIntegrityBlockers").EnumerateArray());
        Assert.Equal(("WinRing0x64.sys", "knownHole"), (blocker.GetProperty("file").GetString(), blocker.GetProperty("kind").GetString()));

        // Left out, setup doesn't turn it on, so there's nothing to warn about.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Exclude = [DriverAudit.MemoryIntegrityTweak] });
        Assert.Empty((await host.Result("setup.preview")).GetProperty("memoryIntegrityBlockers").EnumerateArray());
    }

    [Fact]
    public async Task A_preview_names_the_drivers_memory_integrity_may_block_when_it_turns_it_on()
    {
        using var host = new TestHost
        {
            Scan = sources => sources.DriverList.Add(FakeScanSources.Driver("WinRing0_1_2_0", company: "OpenLibSys.org", file: @"C:\Program Files\FanApp\WinRing0x64.sys")),
        };
        var picks = new { tweakIds = new[] { DriverAudit.MemoryIntegrityTweak } };

        // Optimize offers it on its own, so Review warns as setup does.
        var preview = await host.Result("plan.preview", picks);
        var blocker = Assert.Single(preview.GetProperty("memoryIntegrityBlockers").EnumerateArray());
        Assert.Equal(("WinRing0x64.sys", "knownHole"), (blocker.GetProperty("file").GetString(), blocker.GetProperty("kind").GetString()));
        Assert.Empty(preview.GetProperty("warnings").EnumerateArray());
        Assert.Empty((await host.Result("plan.preview", new { tweakIds = new[] { "power.fast-startup-off" } })).GetProperty("memoryIntegrityBlockers").EnumerateArray());

        // Drivers it can't read are said, not taken for none.
        host.Scan = _ => throw new UnauthorizedAccessException("Access is denied.");
        var unread = await host.Result("plan.preview", picks);
        Assert.Empty(unread.GetProperty("memoryIntegrityBlockers").EnumerateArray());
        Assert.Equal("Couldn't check which drivers Memory integrity may block: Access is denied.", Assert.Single(unread.GetProperty("warnings").EnumerateArray()).GetString());

        // Once it's on, applying the plan changes nothing, so there's nothing to warn about.
        host.Scan = sources => sources.DriverList.Add(FakeScanSources.Driver("WinRing0_1_2_0", company: "OpenLibSys.org", file: @"C:\Program Files\FanApp\WinRing0x64.sys"));
        await host.WhenFinished((await host.Result("plan.apply", picks)).GetProperty("batchId").GetString()!);
        Assert.Empty((await host.Result("plan.preview", picks)).GetProperty("memoryIntegrityBlockers").EnumerateArray());
    }

    [Fact]
    public async Task Setup_names_the_defaults_a_selection_leaves_out_and_where_to_bring_them_back()
    {
        // Every default of the catalog that needs another tweak needs an app, so the old power plan pair stands in for one
        // that Optimize brings back.
        using var host = new TestHost(catalog: LegacyPowerTweaks.With(Catalog));
        // Saved by an older version, or by zeroframe select --exclude, which leaves the tweaks that need these to setup.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Exclude = [LegacyPowerTweaks.PlanId, "apps.maps"] });

        var warnings = (await host.Result("setup.preview")).GetProperty("warnings").EnumerateArray().Select(w => w.GetString()!).ToList();

        Assert.Equal(
        [
            "Leaves out Offline maps service off: it needs Remove Maps, which your selection leaves out. To have setup apply both, select Remove Maps on the Apps screen.",
            "Leaves out Zeroframe plan always on: it needs Zeroframe power plan, which your selection leaves out. To have setup apply both, apply Zeroframe power plan from Optimize.",
        ], warnings.Order(StringComparer.Ordinal));

        // Doing what they say brings both back.
        await host.Result("apps.setSelected", new { tweakId = "apps.maps", selected = true });
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { LegacyPowerTweaks.PlanId } })).GetProperty("batchId").GetString()!);
        Assert.Empty((await host.Result("setup.preview")).GetProperty("warnings").EnumerateArray());
        var chosen = SelectionResolver.Resolve(host.Catalog, host.SavedSelection!).Tweaks.Select(t => t.Id).ToList();
        Assert.Contains("services.maps-broker", chosen);
        Assert.Contains(LegacyPowerTweaks.AlwaysId, chosen);
    }

    [Fact]
    public async Task Setup_sends_a_left_out_default_to_Optimize_when_what_it_needs_is_applied()
    {
        // No default of the catalog needs a tweak other than an app, so the old power plan pair stands in for one.
        using var host = new TestHost(catalog: LegacyPowerTweaks.With(Catalog));
        var settings = new SettingsStore(host.Data!.Database);
        await host.WhenFinished((await host.Result("plan.apply", new { tweakIds = new[] { LegacyPowerTweaks.PlanId } })).GetProperty("batchId").GetString()!);
        settings.Set(SettingsStore.SelectionKey, new Selection { Exclude = [LegacyPowerTweaks.PlanId] });

        // Optimize locks Zeroframe power plan, which is applied, and offers to add it to setup instead.
        Assert.Equal(
            "Leaves out Zeroframe plan always on: it needs Zeroframe power plan, which your selection leaves out. To have setup apply both, add Zeroframe power plan to setup from Optimize.",
            Assert.Single((await host.Result("setup.preview")).GetProperty("warnings").EnumerateArray()).GetString());
        var rows = (await host.Result("tweaks.list", new { profile = "competitive" })).EnumerateArray().ToDictionary(t => t.GetProperty("id").GetString()!);
        Assert.True(rows[LegacyPowerTweaks.PlanId].GetProperty("leftOut").GetBoolean());
        Assert.True(rows[LegacyPowerTweaks.AlwaysId].GetProperty("leftOut").GetBoolean());
        Assert.False(rows["power.fast-startup-off"].GetProperty("leftOut").GetBoolean());

        var change = await host.Result("tweaks.select", new { id = LegacyPowerTweaks.PlanId });

        // The default that needs it is back with it, and nothing on the PC changes.
        Assert.Equal(["Zeroframe plan always on"], change.GetProperty("alsoBack").EnumerateArray().Select(t => t.GetString()));
        Assert.Empty(change.GetProperty("alsoLeftOut").EnumerateArray());
        Assert.Empty(host.SavedSelection!.Exclude);
        Assert.Empty((await host.Result("setup.preview")).GetProperty("warnings").EnumerateArray());
        Assert.Single(host.Platform.RestorePoints.Created);
    }

    [Fact]
    public async Task Adding_a_left_out_tweak_to_setup_brings_what_it_needs()
    {
        // No default of the catalog needs a tweak other than an app, so the old power plan pair stands in for one.
        using var host = new TestHost(catalog: LegacyPowerTweaks.With(Catalog));
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Exclude = [LegacyPowerTweaks.PlanId, LegacyPowerTweaks.AlwaysId] });

        var change = await host.Result("tweaks.select", new { id = LegacyPowerTweaks.AlwaysId });

        Assert.Equal(["Zeroframe power plan"], change.GetProperty("alsoBack").EnumerateArray().Select(t => t.GetString()));
        Assert.Empty(host.SavedSelection!.Exclude);
        var chosen = SelectionResolver.Resolve(host.Catalog, host.SavedSelection).Tweaks.Select(t => t.Id).ToList();
        Assert.Contains(LegacyPowerTweaks.PlanId, chosen);
        Assert.Contains(LegacyPowerTweaks.AlwaysId, chosen);

        // A tweak setup applies already is left as it is, and apps are picked on the Apps screen.
        var saved = host.SavedSelection;
        Assert.Empty((await host.Result("tweaks.select", new { id = "power.fast-startup-off" })).GetProperty("alsoBack").EnumerateArray());
        Assert.Equal(saved.Include, host.SavedSelection!.Include);
        Assert.Equal("invalidParams", await host.ErrorCode("tweaks.select", new { id = "apps.gamebar" }));
        Assert.Equal("notFound", await host.ErrorCode("tweaks.select", new { id = "no.such-tweak" }));
    }

    [Fact]
    public async Task ChangeLog_setup_puts_back_the_defaults_the_scan_can_fix_in_the_same_batch()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());
        host.Platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));

        var findings = (await host.Result("scan.run")).GetProperty("findings").EnumerateArray().ToList();
        var preview = await host.Result("setup.preview");

        var fixable = findings.Where(f => f.GetProperty("fixable").GetBoolean()).Select(f => Scanner.FixPrefix + f.GetProperty("id").GetString()).ToList();
        var fixes = preview.GetProperty("items").EnumerateArray()
            .Where(i => i.GetProperty("category").GetString() == "scan").Select(i => i.GetProperty("id").GetString()!).ToList();
        Assert.Contains("scan.network-throttling", fixes);
        Assert.Equal(fixable, fixes);
        // The fake has no page file: a finding for the user's own hands, which setup leaves alone.
        Assert.Contains(findings, f => f.GetProperty("id").GetString() == "page-file-off" && !f.GetProperty("fixable").GetBoolean()
            && f.GetProperty("fixDescription").ValueKind == JsonValueKind.Null);
        // Each fix says what it does, which isn't always a Windows default.
        Assert.Equal("Restores the Windows default",
            findings.Single(f => f.GetProperty("id").GetString() == "network-throttling").GetProperty("fixDescription").GetString());
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));

        var batchId = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(batchId);

        Assert.True(finished.GetProperty("journaled").GetBoolean());
        Assert.Single(host.Platform.RestorePoints.Created);
        Assert.Equal(10u, host.Platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        var done = host.Events(RpcContract.ApplyProgressEvent)
            .Where(e => e.GetProperty("batchId").GetString() == batchId && e.GetProperty("status").GetString() == "done")
            .Select(e => e.GetProperty("tweakId").GetString()).ToList();
        Assert.Contains("scan.network-throttling", done);
        Assert.DoesNotContain(done, id => id!.StartsWith(Scanner.FixPrefix, StringComparison.Ordinal) && !fixable.Contains(id));
        // One batch, so one undo takes the fixes back with the rest.
        var batch = Assert.Single((await host.Result("history.list")).EnumerateArray());
        Assert.Contains(batch.GetProperty("tweaks").EnumerateArray(), t => t.GetProperty("id").GetString() == "scan.network-throttling");
        var records = ChangeRecords(files);
        Assert.NotEmpty(records);
        Assert.All(records, record => AssertChangeRecord(record, batchId, "setup"));
        var tweaks = records.Where(record => record.GetProperty("event").GetString() == "tweak").ToArray();
        Assert.Contains(tweaks, record => record.GetProperty("tweakId").GetString() == "scan.network-throttling"
            && record.GetProperty("status").GetString() == "succeeded");
        Assert.Contains(tweaks, record => !record.GetProperty("tweakId").GetString()!.StartsWith(Scanner.FixPrefix, StringComparison.Ordinal)
            && record.GetProperty("status").GetString() == "succeeded");
        Assert.Equal("succeeded", Assert.Single(records, record => record.GetProperty("event").GetString() == "apply").GetProperty("status").GetString());
        Assert.Contains(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries,
            entry => entry.TweakId == "scan.network-throttling" && entry.Status == EntryStatus.Applied);
        var logged = File.ReadAllText(files.Current);
        await host.Result("history.list");
        await host.Result("setup.preview");
        await host.Result("scan.run");
        Assert.Equal(logged, File.ReadAllText(files.Current));
    }

    [Fact]
    public async Task The_app_scan_shows_the_Nvidia_cache_finding_without_a_fix()
    {
        using var host = new TestHost();
        // Shader Cache Off in VALORANT's profile, which only the game uses: zeroframe scan --fix sets it back, the app gives steps.
        host.Platform.Nvidia.Profiles.Single(p => p.Apps.Contains("VALORANT-Win64-Shipping.exe")).User[NvidiaSettings.Find("PS_SHADERDISKCACHE")!.Id] = 0;
        var before = host.Platform.Dump();

        var findings = (await host.Result("scan.run")).GetProperty("findings").EnumerateArray().ToList();
        var preview = await host.Result("setup.preview");

        var finding = Assert.Single(findings, f => f.GetProperty("id").GetString() == "nvidia-shader-cache-valorant");
        Assert.False(finding.GetProperty("fixable").GetBoolean());
        Assert.Equal(JsonValueKind.Null, finding.GetProperty("fixDescription").ValueKind);
        Assert.Contains("Shader Cache", finding.GetProperty("instructions").GetString());
        Assert.Contains(NvidiaAudit.PerGameStatement, finding.GetProperty("explanation").GetString());
        Assert.DoesNotContain(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == "scan.nvidia-shader-cache-valorant");
        Assert.Equal("invalidParams", await host.ErrorCode("scan.fix", new { findingIds = new[] { "nvidia-shader-cache-valorant" } }));
        Assert.Equal(before, host.Platform.Dump());
    }

    [Fact]
    public async Task Setup_installs_the_PSP_fix_and_no_other_driver()
    {
        using var host = new TestHost();
        var psp = AddAmdPsp(host);
        // Windows Update offers this PC's Realtek adapter a newer driver too, which only an earlier version installed.
        var nic = AddRealtek(host);

        var setup = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(setup);

        Assert.Equal(("5.46.0.0", "10.56.119.2022"), (host.Platform.Drivers.Devices[psp].Version, host.Platform.Drivers.Devices[nic].Version));
        Assert.Equal(1, host.Platform.WindowsUpdate.Installs);
    }

    [Fact]
    public async Task Plan_and_setup_previews_show_what_a_driver_install_puts_on_the_PC()
    {
        using var host = new TestHost();
        AddAmdPsp(host);
        host.Platform.Processes.Running.Add("RiotClientServices");

        var plan = await host.Result("plan.preview", new { tweakIds = new[] { "drivers.amd-psp", "network.realtek-green-ethernet-off" } });
        var setup = await host.Result("setup.preview");

        static Dictionary<string, JsonElement> Packages(JsonElement preview) =>
            preview.GetProperty("items").EnumerateArray().ToDictionary(i => i.GetProperty("id").GetString()!, i => i.GetProperty("package"));
        // Setup installs the security fix by default.
        var items = Packages(setup);
        var psp = items["drivers.amd-psp"];
        Assert.Equal(("AMD PSP driver", "4.13.0.0 (Advanced Micro Devices Inc.)", "5.17.0.0 or newer", true, true),
            (psp.GetProperty("name").GetString(), psp.GetProperty("current").GetString(), psp.GetProperty("target").GetString(),
                psp.GetProperty("restart").GetBoolean(), psp.GetProperty("staysOnUndo").GetBoolean()));
        Assert.Equal("Stays installed on undo: it fixes CVE-2021-26333.", psp.GetProperty("undoNote").GetString());
        Assert.Equal(["RiotClientServices"], psp.GetProperty("closeFirst").EnumerateArray().Select(n => n.GetString()));
        Assert.All(items.Where(i => i.Key != "drivers.amd-psp"), i => Assert.Equal(JsonValueKind.Null, i.Value.ValueKind));
        Assert.Equal(psp.GetRawText(), Packages(plan)["drivers.amd-psp"].GetRawText());
        Assert.Equal(JsonValueKind.Null, Packages(plan)["network.realtek-green-ethernet-off"].ValueKind);
        // Read from Zeroframe's list and the devices: Windows Update and the Update Catalog aren't asked until the install runs.
        Assert.Equal(0, host.Platform.WindowsUpdate.Searches);
        Assert.Empty(host.Platform.DriverCatalog.Calls);
    }

    [Fact]
    public async Task A_saved_selection_with_the_removed_Realtek_driver_previews_setup()
    {
        using var host = new TestHost();
        // Saved by an earlier version, which offered the Realtek driver.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Include = ["drivers.realtek-lan"] });

        var setup = await host.Result("setup.preview");

        Assert.Contains("Skipped \"drivers.realtek-lan\": this version has no tweak with that id.",
            setup.GetProperty("warnings").EnumerateArray().Select(w => w.GetString()));
        Assert.DoesNotContain("drivers.realtek-lan", setup.GetProperty("items").EnumerateArray().Select(i => i.GetProperty("id").GetString()));
        Assert.Equal("notFound", await host.ErrorCode("plan.apply", new { tweakIds = new[] { "drivers.realtek-lan" } }));
    }

    [Fact]
    public async Task Undoing_a_batch_with_the_PSP_fix_reports_it_kept()
    {
        const string kept =
            "Install AMD PSP driver 5.17.0.0 or newer from Windows Update or Microsoft's Update Catalog (stays installed on undo): AMD PSP driver 5.46.0.0 stays "
            + "installed: it fixes CVE-2021-26333.";
        // Undoing the batch, then everything: both say what stayed, and that removing the Realtek driver takes a restart here.
        foreach (var everything in new[] { false, true })
        {
            using var host = new TestHost();
            var psp = AddAmdPsp(host);
            var nic = AddRealtek(host);
            host.Platform.Drivers.DeleteNeedsRestart = true;
            // A batch as a released version journaled it: this version's catalog no longer has the Realtek tweak.
            var batchId = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database))
                .Apply([Catalog.Find("drivers.amd-psp")!, DriverUpdateTests.ReleasedRealtekLan], new ApplyOptions { AllowInstalls = true, CreateRestorePoint = false })
                .BatchId!;
            Assert.Equal("10.79.50.1003", host.Platform.Drivers.Devices[nic].Version);

            var tweaks = (await host.Result("history.list"))[0].GetProperty("tweaks").EnumerateArray()
                .ToDictionary(t => t.GetProperty("id").GetString()!, t => (t.GetProperty("title").GetString(), t.GetProperty("staysOnUndo").GetBoolean()));
            Assert.Equal(new Dictionary<string, (string?, bool)>
            {
                ["drivers.amd-psp"] = ("AMD PSP security fix", true),
                // Titled by its journal entry, as History titles any tweak the catalog lacks.
                ["drivers.realtek-lan"] = ("Install Realtek Ethernet driver 10.79.50.1003 or newer from Windows Update or Microsoft's Update Catalog", false),
            }, tweaks);
            var undo = everything ? await host.Result("history.revertAll", await ConfirmAll(host))
                : await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });

            Assert.Equal(1, undo.GetProperty("restored").GetInt32());
            Assert.Equal([kept], undo.GetProperty("kept").EnumerateArray().Select(k => k.GetString()));
            Assert.True(undo.GetProperty("rebootRequired").GetBoolean());
            Assert.Empty(undo.GetProperty("errors").EnumerateArray());
            Assert.Equal(("5.46.0.0", "10.56.119.2022"), (host.Platform.Drivers.Devices[psp].Version, host.Platform.Drivers.Devices[nic].Version));
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task History_says_kept_installed_only_for_a_driver_undo_kept(bool rolledBackByHand)
    {
        using var host = new TestHost();
        var psp = AddAmdPsp(host);
        var old = host.Platform.Drivers.Devices[psp].PublishedInf!;
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "drivers.amd-psp" } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        // Device Manager's Roll Back Driver: undo then finds the old driver in place, and has nothing to keep.
        if (rolledBackByHand)
            host.Platform.Drivers.Install(psp, old);

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) });
        var tweak = (await host.Result("history.list"))[0].GetProperty("tweaks").EnumerateArray().Single();

        Assert.Equal(rolledBackByHand ? 1 : 0, undo.GetProperty("restored").GetInt32());
        Assert.Equal((0, rolledBackByHand ? 0 : 1), (tweak.GetProperty("inEffect").GetInt32(), tweak.GetProperty("kept").GetInt32()));
    }

    [Fact]
    public async Task History_promises_the_PSP_stays_only_when_undo_keeps_it()
    {
        using var host = new TestHost();
        var psp = AddAmdPsp(host);
        // Windows Update's driver is below the floor, so it comes off; VALORANT starts during the install, so that fails.
        var offers = host.Platform.WindowsUpdate.Offers;
        offers[^1] = offers[^1] with { Package = offers[^1].Package with { Version = "5.16.0.0" } };
        host.Platform.WindowsUpdate.OnInstall = _ => host.Platform.Processes.Running.Add("VALORANT-Win64-Shipping");
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "drivers.amd-psp" } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);
        Assert.Equal("5.16.0.0", host.Platform.Drivers.Devices[psp].Version);

        var tweak = (await host.Result("history.list"))[0].GetProperty("tweaks").EnumerateArray().Single();

        Assert.Equal((1, false), (tweak.GetProperty("undoFailed").GetInt32(), tweak.GetProperty("staysOnUndo").GetBoolean()));
        host.Platform.Processes.Running.Clear();
        Assert.Equal(1, (await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId) })).GetProperty("restored").GetInt32());
        Assert.Equal("4.13.0.0", host.Platform.Drivers.Devices[psp].Version);
    }

    [Fact]
    public async Task A_restart_Windows_refuses_says_so_and_frees_Zeroframe()
    {
        using var host = new TestHost();

        Assert.Equal(JsonValueKind.Null, (await host.Result("system.restart")).ValueKind);
        Assert.Equal(1, host.Restarts);

        // ERROR_SHUTDOWN_USERS_LOGGED_ON.
        host.Restarting = () => throw new Win32Exception(1191);
        var refused = await host.Call("system.restart");

        Assert.Equal("restart", refused.GetProperty("error").GetProperty("code").GetString());
        Assert.Contains("Start menu", refused.GetProperty("error").GetProperty("message").GetString());
        Assert.Equal(1, host.Restarts);
        // ERROR_NOT_ALL_ASSIGNED: without the right to shut down, Start can't restart Windows either.
        host.Restarting = () => throw new Win32Exception(1300, "This account isn't allowed to restart Windows.");
        var notAllowed = (await host.Call("system.restart")).GetProperty("error").GetProperty("message").GetString();
        Assert.Equal("Windows didn't restart: This account isn't allowed to restart Windows. Ask whoever manages this PC to restart it.", notAllowed);
        // The change lane is free again.
        await host.Result("setup.answer", new { remove = Array.Empty<string>(), keep = new[] { "apps.paint" } });
    }
}

public class HostChecklistAndAppsTests : HostTestBase
{
    [Fact]
    public async Task Leaving_an_app_installed_leaves_out_the_tweaks_that_need_it_gone()
    {
        using var host = new TestHost();

        var change = await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = false });

        Assert.Equal([Catalog.Find("gamebar.protocol-popups")!.Title], change.GetProperty("alsoLeftOut").EnumerateArray().Select(t => t.GetString()));
        Assert.Contains("gamebar.protocol-popups", host.SavedSelection!.Exclude);
        await host.Result("setup.preview");
        var row = (await host.Result("apps.list")).EnumerateArray().Single(a => a.GetProperty("tweakId").GetString() == "apps.gamebar");
        Assert.False(row.GetProperty("selected").GetBoolean());

        var back = await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = true });
        Assert.DoesNotContain("apps.gamebar", host.SavedSelection!.Exclude);
        // What leaving it out left out comes back with it.
        Assert.DoesNotContain("gamebar.protocol-popups", host.SavedSelection!.Exclude);
        Assert.Equal([Catalog.Find("gamebar.protocol-popups")!.Title], back.GetProperty("alsoBack").EnumerateArray().Select(t => t.GetString()));
        Assert.Empty(back.GetProperty("alsoLeftOut").EnumerateArray());
        Assert.Equal("invalidParams", await host.ErrorCode("apps.setSelected", new { tweakId = "gamebar.protocol-popups", selected = true }));
    }

    [Fact]
    public async Task Picking_what_a_kept_feature_needs_leaves_the_feature_kept()
    {
        using var host = new TestHost();
        var app = Catalog.Find("apps.onedrive-app")!.Title;
        await host.Result("setup.answer", new { remove = Array.Empty<string>(), keep = new[] { "apps.onedrive-app" } });

        var change = await host.Result("apps.setSelected", new { tweakId = "apps.onedrive-new-users", selected = true });

        Assert.Empty(change.GetProperty("alsoBack").EnumerateArray());
        Assert.Equal(["apps.onedrive-new-users"], host.SavedSelection!.Include);
        Assert.Equal(["apps.onedrive-app"], host.SavedSelection.Exclude);
        Assert.DoesNotContain((await host.Result("setup.preview")).GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == "apps.onedrive-app");

        // Removed as answered, then left out only because what it needs was: that one brings it back.
        await host.Result("setup.answer", new { remove = new[] { "apps.onedrive-app" }, keep = Array.Empty<string>() });
        var left = await host.Result("apps.setSelected", new { tweakId = "apps.onedrive-new-users", selected = false });
        Assert.Equal([app], left.GetProperty("alsoLeftOut").EnumerateArray().Select(t => t.GetString()));
        var back = await host.Result("apps.setSelected", new { tweakId = "apps.onedrive-new-users", selected = true });
        Assert.Equal([app], back.GetProperty("alsoBack").EnumerateArray().Select(t => t.GetString()));
        Assert.Equal(["apps.onedrive-new-users", "apps.onedrive-app"], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task Applying_a_tweak_again_leaves_out_what_was_undone_or_kept_on_its_own()
    {
        using var host = new TestHost();
        await host.Result("setup.answer", new { remove = Array.Empty<string>(), keep = new[] { "power.hibernation-off" } });
        var setup = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(setup);
        // One at a time, so neither undo leaves the other out.
        await host.Result("history.revert", new { batchId = setup, lastEntry = ConfirmedLastEntry(host, setup), tweakIds = new[] { "services.maps-broker" } });
        var undo = await host.Result("history.revert", new { batchId = setup, lastEntry = ConfirmedLastEntry(host, setup), tweakIds = new[] { "apps.maps", "power.fast-startup-off" } });
        Assert.All(undo.GetProperty("leftOut").EnumerateArray(), t => Assert.Equal(JsonValueKind.Null, t.GetProperty("backWith").ValueKind));

        var again = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.maps", "power.fast-startup-off" } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(again);

        Assert.Equal(["power.hibernation-off", "services.maps-broker"], host.SavedSelection!.Exclude.Order(StringComparer.Ordinal));
        var chosen = SelectionResolver.Resolve(Catalog, host.SavedSelection).Tweaks.Select(t => t.Id).ToList();
        Assert.Contains("apps.maps", chosen);
        Assert.DoesNotContain("services.maps-broker", chosen);
        Assert.DoesNotContain("power.hibernation-off", chosen);
    }

    [Fact]
    public async Task Undoing_by_name_a_tweak_another_undo_left_out_keeps_it_out()
    {
        using var host = new TestHost();
        var setup = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(setup);
        // Undoing the app's removal leaves out the tweak that needs it, until the app is removed again.
        var app = await host.Result("history.revert", new { batchId = setup, lastEntry = ConfirmedLastEntry(host, setup), tweakIds = new[] { "apps.maps" } });
        Assert.Contains(app.GetProperty("leftOut").EnumerateArray(),
            t => t.GetProperty("id").GetString() == "services.maps-broker" && t.GetProperty("backWith").GetString() == "apps.maps");
        // Undone by name too, it stays out whatever brings the app back. It was out already, so it needs no notice.
        var service = await host.Result("history.revert", new { batchId = setup, lastEntry = ConfirmedLastEntry(host, setup), tweakIds = new[] { "services.maps-broker" } });
        Assert.Empty(service.GetProperty("leftOut").EnumerateArray());

        var again = (await host.Result("plan.apply", new { tweakIds = new[] { "apps.maps" } })).GetProperty("batchId").GetString()!;
        await host.WhenFinished(again);

        Assert.Equal(["services.maps-broker"], host.SavedSelection!.Exclude);
        var chosen = SelectionResolver.Resolve(Catalog, host.SavedSelection).Tweaks.Select(t => t.Id).ToList();
        Assert.Contains("apps.maps", chosen);
        Assert.DoesNotContain("services.maps-broker", chosen);
    }

    [Fact]
    public async Task Applying_a_tweak_brings_the_app_it_needs_back_into_the_selection()
    {
        using var host = new TestHost();
        await host.Result("apps.setSelected", new { tweakId = "apps.gamebar", selected = false });

        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { "gamebar.protocol-popups" } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(batchId);

        Assert.Equal(JsonValueKind.Null, finished.GetProperty("error").ValueKind);
        Assert.Empty(host.SavedSelection!.Exclude);
        var chosen = SelectionResolver.Resolve(Catalog, host.SavedSelection).Tweaks.Select(t => t.Id).ToList();
        Assert.Contains("apps.gamebar", chosen);
        Assert.Contains("gamebar.protocol-popups", chosen);
    }

    [Fact]
    public async Task ChangeLog_a_throwing_sink_does_not_change_tweak_rollback_or_History_and_later_runs_can_log()
    {
        using var files = new ChangeLogTestFolder();
        var sink = new ThrowingChangeLog(files.Writer());
        using var host = new TestHost(changeLog: sink);
        var tasks = Catalog.Find("telemetry.tasks")!;
        host.Platform.Tasks.FailToDisable = tasks.Operations.OfType<ScheduledTaskOp>().ElementAt(2).Path;
        var before = host.Platform.Dump();

        var failed = (await host.Result("plan.apply", new { tweakIds = new[] { tasks.Id } })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(failed);

        // Its first changes were made and rolled back: nothing to undo, so Review offers none.
        Assert.False(finished.GetProperty("journaled").GetBoolean());
        Assert.Equal("failed", host.Events(RpcContract.ApplyProgressEvent).Last(e => e.GetProperty("batchId").GetString() == failed).GetProperty("status").GetString());
        Assert.Empty((await host.Result("history.list")).EnumerateArray());
        Assert.Equal(before, host.Platform.Dump());
        Assert.Equal(1, sink.Attempts);
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));
        var entries = new SqliteJournalStore(host.Data!.Database).Load(failed)!.Entries;
        Assert.NotEmpty(entries);
        Assert.All(entries, entry => Assert.False(entry.NeedsUndo));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        sink.Failing = false;

        var mixed = (await host.Result("plan.apply", new { tweakIds = new[] { "telemetry.diagnostic-data", tasks.Id } })).GetProperty("batchId").GetString()!;
        Assert.True((await host.WhenFinished(mixed)).GetProperty("journaled").GetBoolean());
        var batch = Assert.Single((await host.Result("history.list")).EnumerateArray());
        Assert.Equal("applied", batch.GetProperty("status").GetString());
        Assert.Equal("telemetry.diagnostic-data", Assert.Single(batch.GetProperty("tweaks").EnumerateArray()).GetProperty("id").GetString());
        Assert.Equal(batch.GetProperty("changes").GetInt32(), batch.GetProperty("inEffect").GetInt32());
        Assert.True(sink.Attempts > 1);
        Assert.All(ChangeRecords(files), record => AssertChangeRecord(record, mixed, "apply"));
        Assert.Equal("partial", Assert.Single(ChangeRecords(files), record => record.GetProperty("event").GetString() == "apply").GetProperty("status").GetString());
        Assert.Null(new ChangeLease(host.Data!.Database).Current());
    }

    [Fact]
    public async Task The_apps_list_ends_with_the_keep_list()
    {
        using var host = new TestHost();

        var apps = (await host.Result("apps.list")).EnumerateArray().ToList();

        var kept = apps.Where(a => a.GetProperty("guarded").GetBoolean()).ToList();
        Assert.Equal(Guardrails.KeptApps.Select(k => k.Title), kept.Select(a => a.GetProperty("title").GetString()));
        Assert.All(kept, a => Assert.Equal(JsonValueKind.Null, a.GetProperty("tweakId").ValueKind));
        Assert.Contains(apps, a => a.GetProperty("packages").EnumerateArray().Any());
    }

    private const string EdgePick = "apps.package.Microsoft.MicrosoftEdge.Stable";

    private const string EdgeKept = "Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.";

    /// <summary>A host on a fake PC with Edge as Windows lists it: Developer-signed and removable, so only the keep list keeps it.</summary>
    private static TestHost EdgeHost()
    {
        var host = new TestHost();
        host.Platform.Appx.Installed.Add(FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge"));
        return host;
    }

    private static bool EdgeInstalled(TestHost host) => host.Platform.Appx.Installed.Any(p => p.Name == "Microsoft.MicrosoftEdge.Stable");

    /// <summary>The error a call fails with, as code and message.</summary>
    private static async Task<(string Code, string Message)> Refusal(TestHost host, string method, object parameters)
    {
        var reply = await host.Call(method, parameters);
        Assert.True(reply.TryGetProperty("error", out var error), $"{method} succeeded: {reply}");
        return (error.GetProperty("code").GetString()!, error.GetProperty("message").GetString()!);
    }

    [Fact]
    public async Task The_apps_list_shows_Edge_only_as_the_guarded_Microsoft_Edge_row()
    {
        using var host = EdgeHost();

        var apps = (await host.Result("apps.list")).EnumerateArray().ToList();

        var edge = Assert.Single(apps, a => a.GetProperty("packages").EnumerateArray()
            .Any(p => p.GetString()!.StartsWith("Microsoft.MicrosoftEdge", StringComparison.OrdinalIgnoreCase)));
        Assert.Equal("Microsoft Edge", edge.GetProperty("title").GetString());
        Assert.True(edge.GetProperty("guarded").GetBoolean());
        Assert.Equal(JsonValueKind.Null, edge.GetProperty("tweakId").ValueKind);
        Assert.Equal("Widgets and web apps need it", edge.GetProperty("reason").GetString());
        Assert.Equal(["Microsoft.MicrosoftEdge"], edge.GetProperty("packages").EnumerateArray().Select(p => p.GetString()));
    }

    [Fact]
    public async Task Every_way_to_pick_Edge_is_refused_with_why_Zeroframe_keeps_it()
    {
        using var host = EdgeHost();
        const string retired = "Zeroframe has no tweak \"apps.edge\".";

        Assert.Equal(("notFound", EdgeKept), await Refusal(host, "apps.setSelected", new { tweakId = EdgePick, selected = true }));
        Assert.Equal(("notFound", EdgeKept), await Refusal(host, "setup.answer", new { remove = new[] { EdgePick }, keep = Array.Empty<string>() }));
        Assert.Equal(("notFound", retired), await Refusal(host, "setup.answer", new { remove = new[] { "apps.edge" }, keep = Array.Empty<string>() }));
        Assert.Equal(("notFound", EdgeKept), await Refusal(host, "plan.preview", new { tweakIds = new[] { EdgePick } }));
        Assert.Equal(("notFound", retired), await Refusal(host, "plan.preview", new { tweakIds = new[] { "apps.edge" } }));
        Assert.Equal(("notFound", EdgeKept), await Refusal(host, "plan.apply", new { tweakIds = new[] { EdgePick } }));
        Assert.Equal(("notFound", EdgeKept), await Refusal(host, "tweaks.get", new { id = EdgePick }));
        Assert.Null(host.SavedSelection);
        Assert.True(EdgeInstalled(host));
    }

    [Fact]
    public async Task Setup_of_a_selection_saved_with_Edge_notes_it_and_leaves_Edge_installed()
    {
        using var host = EdgeHost();
        // As an earlier version saved them: a pick of Edge's package and the catalog's block of Edge's reinstall.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey,
            new Selection { Profiles = [], Include = [EdgePick, "apps.edge", "apps.onedrive"] });

        var preview = await host.Result("setup.preview");
        var batchId = (await host.Result("setup.apply")).GetProperty("batchId").GetString()!;
        await host.WhenFinished(batchId);

        var warnings = preview.GetProperty("warnings").EnumerateArray().Select(w => w.GetString()).ToList();
        Assert.Contains($"Skipped \"{EdgePick}\": {EdgeKept}", warnings);
        Assert.Contains("Skipped \"apps.edge\": this version has no tweak with that id.", warnings);
        Assert.Contains(preview.GetProperty("items").EnumerateArray(), i => i.GetProperty("id").GetString() == "apps.onedrive");
        Assert.True(EdgeInstalled(host));
    }

    /// <summary>A selection saved as an earlier version saved it, with a pick of Edge and the block of its reinstall.</summary>
    private static void SaveEdgeSelection(TestHost host, params string[] also) =>
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey,
            new Selection { Profiles = [], Include = [EdgePick, "apps.edge", "apps.onedrive", .. also] });

    /// <summary>The selection keeps OneDrive's removal, and neither of the ids an earlier version saved for Edge.</summary>
    private static void AssertWithoutEdge(Selection? selection)
    {
        Assert.NotNull(selection);
        Assert.Contains("apps.onedrive", selection.Include);
        Assert.DoesNotContain(selection.Include.Concat(selection.Exclude), id => id is EdgePick or "apps.edge");
    }

    [Fact]
    public async Task A_run_the_restore_point_stopped_saves_the_selection_back_without_Edge()
    {
        using var host = EdgeHost();
        SaveEdgeSelection(host);
        host.Platform.RestorePoints.Failure = "System Protection is off.";

        var stopped = (await host.Result("plan.apply", new { tweakIds = new[] { FreshModerateTweak(host).Id } })).GetProperty("batchId").GetString()!;

        Assert.False((await host.WhenFinished(stopped)).GetProperty("journaled").GetBoolean());
        AssertWithoutEdge(host.SavedSelection);
    }

    [Fact]
    public async Task Undoing_a_run_of_picks_saves_the_selection_back_without_Edge()
    {
        using var host = EdgeHost();
        // Two picks: undoing a run of one tweak would also leave that tweak out of setup, which saves through Modify.
        var first = FreshModerateTweak(host);
        var second = FreshModerateTweak(host, except: first.Id);
        var run = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database)).Apply([first, second],
            new ApplyOptions { CreateRestorePoint = false, Selection = new SelectionEdit([first.Id, second.Id], []) });
        // Saved since by an earlier version, with the ids it saved for Edge.
        SaveEdgeSelection(host, first.Id, second.Id);

        await host.Result("history.revert", new { batchId = run.BatchId, lastEntry = ConfirmedLastEntry(host, run.BatchId) });

        AssertWithoutEdge(host.SavedSelection);
        Assert.DoesNotContain(host.SavedSelection!.Include, id => id == first.Id || id == second.Id);
    }

    /// <summary>The host's other saves drop them already, through SelectionEditor.Modify.</summary>
    [Theory]
    [InlineData("setup.answer")]
    [InlineData("apps.setSelected")]
    [InlineData("tweaks.select")]
    [InlineData("plan.apply")]
    public async Task Every_other_save_of_a_selection_with_Edge_drops_Edge(string method)
    {
        using var host = EdgeHost();
        SaveEdgeSelection(host);
        var tweak = FreshModerateTweak(host).Id;

        switch (method)
        {
            case "setup.answer":
                await host.Result(method, new { remove = new[] { "apps.camera" }, keep = Array.Empty<string>() });
                break;
            case "apps.setSelected":
                await host.Result(method, new { tweakId = "apps.camera", selected = true });
                break;
            case "tweaks.select":
                await host.Result(method, new { id = tweak });
                break;
            default:
                await host.WhenFinished((await host.Result(method, new { tweakIds = new[] { tweak } })).GetProperty("batchId").GetString()!);
                break;
        }

        AssertWithoutEdge(host.SavedSelection);
        Assert.True(EdgeInstalled(host));
    }

    [Fact]
    public async Task The_apps_list_offers_every_other_package_and_locks_those_Zeroframe_keeps()
    {
        using var host = new TestHost();
        host.Platform.Appx.Installed.AddRange(
        [
            FakeAppx.Package("SpotifyAB.SpotifyMusic", displayName: "Spotify Music"),
            FakeAppx.Package("Contoso.Notes", displayName: "Contoso Notes"),
            FakeAppx.Package("Contoso.Runtime", framework: true),
            FakeAppx.Package("Contoso.Shell", displayName: "Contoso Shell", systemSigned: true),
            FakeAppx.Package("Microsoft.LanguageExperiencePacken-US", displayName: "English (United States) Local Experience Pack"),
            FakeAppx.Package("Microsoft.WindowsStore", displayName: "Microsoft Store"),
        ]);
        host.Platform.Appx.Provisioned.Add(FakeAppx.Provisioning("Contoso.Trial"));

        var apps = (await host.Result("apps.list")).EnumerateArray().ToList();
        JsonElement Row(string package) => apps.Single(a => a.GetProperty("package").GetBoolean()
            && a.GetProperty("packages").EnumerateArray().Single().GetString() == package);

        var spotify = Row("SpotifyAB.SpotifyMusic");
        Assert.Equal("apps.package.SpotifyAB.SpotifyMusic", spotify.GetProperty("tweakId").GetString());
        Assert.Equal("Remove Spotify", spotify.GetProperty("title").GetString());
        Assert.Equal("safe", spotify.GetProperty("rating").GetString());
        Assert.Equal("notApplied", spotify.GetProperty("state").GetString());
        Assert.False(spotify.GetProperty("selected").GetBoolean());
        Assert.Equal("Remove Contoso Notes", Row("Contoso.Notes").GetProperty("title").GetString());
        Assert.Equal(JsonValueKind.Null, Row("Contoso.Notes").GetProperty("rating").ValueKind);
        Assert.Equal("Only in the Windows image", Row("Contoso.Trial").GetProperty("description").GetString());
        Assert.Equal(["Other apps run on it", "Part of Windows", "Windows' display language"],
            new[] { "Contoso.Runtime", "Contoso.Shell", "Microsoft.LanguageExperiencePacken-US" }.Select(p => Row(p).GetProperty("reason").GetString()));
        Assert.All(apps.Where(a => a.GetProperty("guarded").GetBoolean()), a => Assert.Equal(JsonValueKind.Null, a.GetProperty("tweakId").ValueKind));
        Assert.Equal("Contoso Shell", Row("Contoso.Shell").GetProperty("title").GetString());
        // The Store is one of the keep list's apps, which has its own row.
        Assert.DoesNotContain(apps, a => a.GetProperty("package").GetBoolean()
            && a.GetProperty("packages").EnumerateArray().Any(p => p.GetString() == "Microsoft.WindowsStore"));

        await host.Result("apps.setSelected", new { tweakId = "apps.package.SpotifyAB.SpotifyMusic", selected = true });
        Assert.Contains("apps.package.SpotifyAB.SpotifyMusic", host.SavedSelection!.Include);
        Assert.Equal("invalidParams", await host.ErrorCode("apps.setSelected", new { tweakId = "apps.package.Contoso.Runtime", selected = true }));
        Assert.Equal("notFound", await host.ErrorCode("apps.setSelected", new { tweakId = "apps.package.Contoso.Missing", selected = true }));
        Assert.Equal("notFound", await host.ErrorCode("apps.setSelected", new { tweakId = "apps.package.Microsoft.WindowsStore", selected = true }));
    }

    [Fact]
    public async Task A_package_pick_saved_in_another_casing_shows_on_the_Apps_screen_and_can_be_dropped()
    {
        using var host = new TestHost();
        host.Platform.Appx.Installed.Add(FakeAppx.Package("SpotifyAB.SpotifyMusic", displayName: "Spotify Music"));
        const string id = "apps.package.SpotifyAB.SpotifyMusic", typed = "apps.package.spotifyab.spotifymusic";
        // As zeroframe select --include saved it before picks took Windows' casing.
        new SettingsStore(host.Data!.Database).Set(SettingsStore.SelectionKey, new Selection { Include = [typed] });
        async Task<List<JsonElement>> Spotify() =>
            [.. (await host.Result("apps.list")).EnumerateArray().Where(a => a.GetProperty("tweakId").GetString() is id or typed)];

        Assert.True(Assert.Single(await Spotify()).GetProperty("selected").GetBoolean());

        await host.Result("apps.setSelected", new { tweakId = id, selected = false });
        Assert.Empty(host.SavedSelection!.Include);
        Assert.False(Assert.Single(await Spotify()).GetProperty("selected").GetBoolean());
        // Picked in another casing, it's saved as Windows names it.
        await host.Result("apps.setSelected", new { tweakId = typed, selected = true });
        Assert.Equal([id], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task Undoing_by_name_a_package_removal_journaled_in_another_casing_leaves_the_pick_out()
    {
        using var host = new TestHost();
        host.Platform.Appx.Installed.Add(FakeAppx.Package("SpotifyAB.SpotifyMusic", displayName: "Spotify Music"));
        const string id = "apps.package.SpotifyAB.SpotifyMusic", typed = "apps.package.spotifyab.spotifymusic";
        // Removed by an older version under the id as typed; the pick has Windows' casing since.
        var run = new TweakEngine(host.Platform.Context, new SqliteJournalStore(host.Data!.Database))
            .Apply([Catalog.Find(typed)!], new ApplyOptions { CreateRestorePoint = false });
        new SettingsStore(host.Data.Database).Set(SettingsStore.SelectionKey, new Selection { Include = [id] });

        var undo = await host.Result("history.revert", new { batchId = run.BatchId, lastEntry = ConfirmedLastEntry(host, run.BatchId), tweakIds = new[] { typed } });

        Assert.Equal([typed], undo.GetProperty("leftOut").EnumerateArray().Select(t => t.GetProperty("id").GetString()));
        Assert.Empty(host.SavedSelection!.Include);
        Assert.Equal([typed], host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task Undoing_a_batch_takes_back_package_picks_case_insensitively()
    {
        using var host = new TestHost();
        host.Platform.Appx.Installed.Add(FakeAppx.Package("SpotifyAB.SpotifyMusic", displayName: "Spotify Music"));
        const string id = "apps.package.SpotifyAB.SpotifyMusic", typed = "apps.package.spotifyab.spotifymusic";
        var store = new SqliteJournalStore(host.Data!.Database);
        var engine = new TweakEngine(host.Platform.Context, store);
        var settings = new SettingsStore(host.Data.Database);
        var other = FreshModerateTweak(host);

        // Batch 1 journaled the package in lowercase while batch.Selection recorded Windows' casing.
        var first = engine.Apply([Catalog.Find(typed)!, other], new ApplyOptions
        {
            CreateRestorePoint = false, Selection = new SelectionEdit([id, other.Id], []),
        }).BatchId!;
        settings.Set(SettingsStore.SelectionKey, new Selection { Include = [id, other.Id] });

        // Undo the package from Batch 1, then re-apply it in Batch 2 under lowercase.
        Assert.Empty(engine.Revert(store.Load(first)!, new RevertOptions { TweakIds = new HashSet<string>([typed], StringComparer.Ordinal) }).Errors);
        var second = engine.Apply([Catalog.Find(typed)!], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        Assert.NotEqual(first, second);

        // Reverting Batch 1 runs TakeBack: `typed` was undone before and applied since, so `id` stays while `other` is taken back.
        await host.Result("history.revert", new { batchId = first, lastEntry = ConfirmedLastEntry(host, first) });

        Assert.Equal([id], host.SavedSelection!.Include);
        Assert.Empty(host.SavedSelection.Exclude);
    }

    [Fact]
    public async Task A_removed_package_keeps_the_name_Windows_gave_it_through_History_and_undo()
    {
        using var host = new TestHost();
        host.Platform.Appx.Installed.Add(FakeAppx.Package("Contoso.Notes", displayName: "Contoso Notes"));
        host.Platform.Appx.Provisioned.Add(FakeAppx.Provisioning("Contoso.Notes"));
        const string id = "apps.package.Contoso.Notes";
        await host.Result("apps.setSelected", new { tweakId = id, selected = true });

        var item = Assert.Single((await host.Result("plan.preview", new { tweakIds = new[] { id } })).GetProperty("items").EnumerateArray());
        Assert.Equal("Remove Contoso Notes", item.GetProperty("title").GetString());
        Assert.Contains((await host.Result("setup.preview")).GetProperty("items").EnumerateArray(),
            i => i.GetProperty("id").GetString() == id && i.GetProperty("title").GetString() == "Remove Contoso Notes");
        var batchId = (await host.Result("plan.apply", new { tweakIds = new[] { id } })).GetProperty("batchId").GetString()!;
        Assert.Equal(JsonValueKind.Null, (await host.WhenFinished(batchId)).GetProperty("error").ValueKind);

        Assert.DoesNotContain(host.Platform.Appx.Installed, p => p.Name == "Contoso.Notes");
        Assert.DoesNotContain(host.Platform.Appx.Provisioned, p => p.DisplayName == "Contoso.Notes");
        var removed = Assert.Single(Assert.Single((await host.Result("history.list")).EnumerateArray()).GetProperty("tweaks").EnumerateArray());
        Assert.Equal("Remove Contoso Notes", removed.GetProperty("title").GetString());
        // Gone from Windows' list, the pick stays on the Apps screen, in place.
        var row = (await host.Result("apps.list")).EnumerateArray().Single(a => a.GetProperty("tweakId").GetString() == id);
        Assert.Equal(("applied", "Remove Contoso Notes"), (row.GetProperty("state").GetString(), row.GetProperty("title").GetString()));
        Assert.Equal("applied", (await host.Result("tweaks.get", new { id })).GetProperty("state").GetString());

        var undo = await host.Result("history.revert", new { batchId, lastEntry = ConfirmedLastEntry(host, batchId), tweakIds = new[] { id } });
        Assert.Contains(host.Platform.Appx.Installed, p => p.Name == "Contoso.Notes");
        Assert.Equal("Remove Contoso Notes", Assert.Single(undo.GetProperty("leftOut").EnumerateArray()).GetProperty("title").GetString());
        Assert.Contains(id, host.SavedSelection!.Exclude);
    }

    [Theory]
    [InlineData(1, 10, 1, 2)]
    [InlineData(10, 31, 0, 1)]
    [InlineData(31, null, 0, 0)]
    [InlineData(null, null, 0, 0)]
    public async Task Checklist_serializes_readable_port_history_separately_from_tasks(
        int? latestAgeDays, int? olderAgeDays, int recent, int month)
    {
        var sources = ChecklistHistoryFixture.WithoutCheckReadings();
        sources.Tpm = 1;
        DateTimeOffset? latest = latestAgeDays is { } days ? sources.Now.AddDays(-days) : null;
        if (olderAgeDays is { } older)
            sources.Events.Add(new("Tcpip", 4231, sources.Now.AddDays(-older)));
        if (latest is { } time)
            sources.Events.Add(new("Tcpip", 4227, time.ToOffset(TimeSpan.FromHours(-5))));
        using var host = ChecklistHost(sources);

        var report = await host.Result("checklist.list");

        AssertPortHistory(report, recent, month, month > 0 ? latest : null);
        var item = Assert.Single(report.GetProperty("items").EnumerateArray());
        Assert.Equal("bios.ftpm", item.GetProperty("id").GetString());
        Assert.Equal("action", item.GetProperty("status").GetString());
        Assert.False(item.GetProperty("done").GetBoolean());
        AssertChecklistCounts(report, toChange: 1, fine: 0);
    }

    [Fact]
    public async Task Checklist_serializes_an_unreadable_event_log_as_null_without_losing_supported_checks()
    {
        var sources = ChecklistHistoryFixture.WithoutCheckReadings();
        sources.Tpm = 2;
        sources.Events.Add(new("Tcpip", 4227, sources.Now.AddDays(-1)));
        sources.Failures[nameof(IChecklistSources.SystemEvents)] = new UnauthorizedAccessException();
        using var host = ChecklistHost(sources);

        var report = await host.Result("checklist.list");

        Assert.Equal(JsonValueKind.Null, report.GetProperty("portHistory").ValueKind);
        var item = Assert.Single(report.GetProperty("items").EnumerateArray());
        Assert.Equal("bios.ftpm", item.GetProperty("id").GetString());
        Assert.Equal("ok", item.GetProperty("status").GetString());
        AssertChecklistCounts(report, toChange: 0, fine: 1);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Checklist_with_no_supported_checks_has_no_items_or_task_counts(bool withHistory)
    {
        var sources = ChecklistHistoryFixture.WithoutCheckReadings();
        var latest = sources.Now.AddDays(-1);
        if (withHistory)
            sources.Events.Add(new("Tcpip", 4266, latest));
        using var host = ChecklistHost(sources);

        var report = await host.Result("checklist.list");

        Assert.Empty(report.GetProperty("items").EnumerateArray());
        Assert.Empty(report.GetProperty("games").EnumerateArray());
        AssertChecklistCounts(report, toChange: 0, fine: 0);
        var count = withHistory ? 1 : 0;
        AssertPortHistory(report, count, count, withHistory ? latest : null);
    }

    [Fact]
    public async Task Checklist_names_a_game_only_when_it_sends_the_games_rows()
    {
        using var host = ChecklistHost(ChecklistHistoryFixture.WithoutCheckReadings());
        const string syncedSettings = @"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini";
        host.Valorant.Write(syncedSettings, "[Settings]\r\n");

        var defaultsOnly = await host.Result("checklist.list");

        Assert.Empty(defaultsOnly.GetProperty("items").EnumerateArray());
        Assert.Empty(defaultsOnly.GetProperty("games").EnumerateArray());
        Assert.False(defaultsOnly.TryGetProperty("valorantAccount", out _));

        host.Valorant.Write(syncedSettings, "[Settings]\r\nEAresIntSettingName::TextureQuality=0\r\n");
        var recorded = await host.Result("checklist.list");

        var item = Assert.Single(recorded.GetProperty("items").EnumerateArray());
        Assert.Equal("valorant.texture-quality", item.GetProperty("id").GetString());
        Assert.Equal("valorant", item.GetProperty("section").GetString());
        Assert.False(item.TryGetProperty("hardware", out _));
        var game = Assert.Single(recorded.GetProperty("games").EnumerateArray());
        Assert.Equal(("valorant", "VALORANT", "e5d3f550-br"),
            (game.GetProperty("id").GetString(), game.GetProperty("name").GetString(), game.GetProperty("account").GetString()));
    }

    [Fact]
    public async Task Checklist_sends_a_second_games_row_and_account_beside_VALORANTs()
    {
        using var example = new TempFolder();
        example.Write("settings.ini", "[Video]\r\nFrameCap=False\r\n");
        using var host = new TestHost(time: new ChecklistHistoryFixture.Clock(), platform: new FakePlatform(),
            games: [new(GameModuleTests.ExampleGame.WithSettings(), example.Root)])
        {
            ChecklistSources = () => ChecklistHistoryFixture.WithoutCheckReadings(),
        };
        host.Valorant.Write(@"e5d3f550-ae5f-5dc7-a1fa-6e5b477dc420-br\Windows\RiotUserSettings.ini",
            "[Settings]\r\nEAresIntSettingName::TextureQuality=0\r\n");

        var report = await host.Result("checklist.list");

        Assert.Equal([("valorant.texture-quality", "valorant"), ("example-game.frame-cap", "example-game")],
            report.GetProperty("items").EnumerateArray().Select(i => (i.GetProperty("id").GetString()!, i.GetProperty("section").GetString()!)));
        Assert.Equal([("valorant", "VALORANT", "e5d3f550-br"), ("example-game", "Example Game", "player-1")],
            report.GetProperty("games").EnumerateArray()
                .Select(g => (g.GetProperty("id").GetString()!, g.GetProperty("name").GetString()!, g.GetProperty("account").GetString()!)));
    }

    private static TestHost ChecklistHost(FakeChecklistSources sources) =>
        new(time: new ChecklistHistoryFixture.Clock(), platform: new FakePlatform()) { ChecklistSources = () => sources };

    private static void AssertPortHistory(JsonElement report, int recent, int month, DateTimeOffset? latest)
    {
        var history = report.GetProperty("portHistory");
        Assert.Equal(JsonValueKind.Object, history.ValueKind);
        Assert.Equal(new[] { "latest", "monthCount", "recentCount" },
            history.EnumerateObject().Select(p => p.Name).Order(StringComparer.Ordinal));
        Assert.Equal(recent, history.GetProperty("recentCount").GetInt32());
        Assert.Equal(month, history.GetProperty("monthCount").GetInt32());
        var timestamp = history.GetProperty("latest");
        if (latest is { } expected)
        {
            var actual = timestamp.GetDateTimeOffset();
            Assert.Equal(expected, actual);
            Assert.Equal(TimeSpan.Zero, actual.Offset);
        }
        else
        {
            Assert.Equal(JsonValueKind.Null, timestamp.ValueKind);
        }
    }

    private static void AssertChecklistCounts(JsonElement report, int toChange, int fine)
    {
        var counts = report.GetProperty("counts");
        Assert.Equal(new[] { "disputed", "fine", "optional", "toChange" },
            counts.EnumerateObject().Select(p => p.Name).Order(StringComparer.Ordinal));
        Assert.Equal(toChange, counts.GetProperty("toChange").GetInt32());
        Assert.Equal(fine, counts.GetProperty("fine").GetInt32());
        Assert.Equal(0, counts.GetProperty("optional").GetInt32());
        Assert.Equal(0, counts.GetProperty("disputed").GetInt32());
    }

    [Fact]
    public async Task Checklist_marks_are_saved_for_items_it_shows()
    {
        using var host = new TestHost();
        const string formerTask = "network.port-exhaustion";
        Assert.NotNull(host.Data);
        var settings = new SettingsStore(host.Data.Database);
        settings.Set(SettingsStore.ChecklistKey, new[] { formerTask });

        var report = await host.Result("checklist.list");
        Assert.True(report.GetProperty("canMark").GetBoolean());
        Assert.Contains(report.GetProperty("items").EnumerateArray(), i => i.GetProperty("section").GetString() == "network");
        const string detected = "bios.ftpm";

        await host.Result("checklist.setDone", new { id = detected, done = true });
        var after = await host.Result("checklist.list");

        Assert.True(after.GetProperty("items").EnumerateArray().Single(i => i.GetProperty("id").GetString() == detected).GetProperty("done").GetBoolean());
        Assert.Equal("notFound", await host.ErrorCode("checklist.setDone", new { id = "drivers.chipset", done = true }));
        Assert.Equal("notFound", await host.ErrorCode("checklist.setDone", new { id = formerTask, done = true }));
        await host.Result("checklist.setDone", new { id = formerTask, done = false });
        Assert.Equal(new[] { detected }, settings.Get<string[]>(SettingsStore.ChecklistKey));
    }

    [Fact]
    public async Task ChangeLog_scans_and_refuses_to_fix_what_it_didnt_find_then_records_the_actual_fix()
    {
        using var files = new ChangeLogTestFolder();
        using var host = new TestHost(changeLog: files.Writer());

        var scan = await host.Result("scan.run");

        Assert.Equal(JsonValueKind.Array, scan.GetProperty("findings").ValueKind);
        Assert.Equal(JsonValueKind.Array, scan.GetProperty("skipped").ValueKind);
        Assert.Equal("notFound", await host.ErrorCode("scan.fix", new { findingIds = new[] { "no-such-finding" } }));
        Assert.All(files.Leaves, path => Assert.False(File.Exists(path)));

        host.Platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        var batchId = (await host.Result("scan.fix", new { findingIds = new[] { "network-throttling" }, skipRestorePoint = true })).GetProperty("batchId").GetString()!;
        var finished = await host.WhenFinished(batchId);

        Assert.True(finished.GetProperty("journaled").GetBoolean());
        Assert.Equal(JsonValueKind.Null, finished.GetProperty("error").ValueKind);
        Assert.Equal(10u, host.Platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        var records = ChangeRecords(files);
        Assert.Equal(new[] { "restorePoint", "tweak", "apply" }, records.Select(record => record.GetProperty("event").GetString()));
        Assert.All(records, record => AssertChangeRecord(record, batchId, "scanFix"));
        Assert.Equal("scan.network-throttling", Assert.Single(records, record => record.GetProperty("event").GetString() == "tweak").GetProperty("tweakId").GetString());
        Assert.Equal("succeeded", Assert.Single(records, record => record.GetProperty("event").GetString() == "apply").GetProperty("status").GetString());
        Assert.All(new SqliteJournalStore(host.Data!.Database).Load(batchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        Assert.Null(new ChangeLease(host.Data.Database).Current());
        var logged = File.ReadAllText(files.Current);
        var after = await host.Result("scan.run");
        Assert.DoesNotContain(after.GetProperty("findings").EnumerateArray(), finding => finding.GetProperty("id").GetString() == "network-throttling");
        Assert.Equal(logged, File.ReadAllText(files.Current));
    }
}
