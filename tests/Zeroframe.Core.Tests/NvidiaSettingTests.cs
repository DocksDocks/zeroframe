using System.Buffers.Binary;
using System.ComponentModel;
using System.Globalization;
using System.Management;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// A test that reads the NVIDIA driver of this PC, so it runs only where Windows reports an NVIDIA GPU (the fact gpu.nvidia
/// of <see cref="WindowsPlatform.DetectFacts"/>), and is skipped everywhere else. A skipped test does not pass, so a run that
/// must read the driver can tell that the test did not run.
/// </summary>
internal sealed class NvidiaGpuFactAttribute : FactAttribute
{
    // Matches WindowsPlatform.DetectFacts's NVIDIA rule without running its other WMI queries. A test run checks once.
    private static readonly Lazy<bool> NvidiaGpu = new(HasNvidiaGpu);

    public NvidiaGpuFactAttribute()
    {
        if (!NvidiaGpu.Value)
            Skip = "Reads the NVIDIA driver: runs only on a PC with an NVIDIA GPU.";
    }

    private static bool HasNvidiaGpu()
    {
        using var searcher = new ManagementObjectSearcher(new ManagementScope(@"root\cimv2"), new ObjectQuery("SELECT PNPDeviceID FROM Win32_VideoController"));
        using var results = searcher.Get();
        foreach (var obj in results)
        {
            using var item = (ManagementObject)obj;
            if ((item["PNPDeviceID"] as string ?? "").Contains("VEN_10DE", StringComparison.OrdinalIgnoreCase))
                return true;
        }
        return false;
    }
}

public class NvidiaSettingTests
{
    private const string Game = "Game-Win64-Shipping.exe";
    private const uint PowerMode = 0x1057EB71;
    private const uint TextureQuality = 0x00CE2691;

    private static readonly NvidiaSettingOp MaxPower = new() { App = Game, Setting = "PREFERRED_PSTATE", Value = "PREFER_MAX" };
    private static readonly NvidiaSettingOp FastTextures = new() { App = Game, Setting = "QUALITY_ENHANCEMENTS", Value = "HIGHPERFORMANCE" };

    [Fact]
    public void A_program_without_a_profile_does_not_create_or_replace_one()
    {
        var fake = new FakePlatform();
        fake.Nvidia.Global.User[PowerMode] = 5;
        fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Game-Win64-Shipping (Zeroframe)"));
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var before = fake.Dump();

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(MaxPower).Status);
        Assert.Contains("no dedicated existing profile", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(MaxPower)).Message);
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Undo_restores_the_previous_owner_value_or_predefined_default(bool userValue)
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake, predefined: true);
        profile.Shipped[PowerMode] = 2;
        if (userValue)
            profile.User[PowerMode] = 0;
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var before = fake.Dump();

        Assert.Equal(OpStatus.Pending, handler.Evaluate(MaxPower).Status);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        Apply(handler, MaxPower, snapshot);
        Assert.Equal(1u, profile.User[PowerMode]);
        handler.Restore(MaxPower, snapshot);

        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Undo_only_touches_its_own_setting_even_when_the_profile_has_another_override()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var power = Roundtrip(handler.Capture(MaxPower));
        Apply(handler, MaxPower, power);
        var textures = Roundtrip(handler.Capture(FastTextures));
        Apply(handler, FastTextures, textures);

        handler.Restore(MaxPower, power);
        Assert.Equal(0x14u, profile.User[TextureQuality]);

        handler.Restore(FastTextures, textures);
        Assert.Empty(profile.User);
        Assert.Contains(profile, fake.Nvidia.Profiles);
    }

    [Theory]
    [InlineData("base")]
    [InlineData("selected global")]
    [InlineData("shared")]
    [InlineData("ambiguous")]
    [InlineData("qualified")]
    public void Unsupported_bindings_are_not_written(string reason)
    {
        var fake = new FakePlatform();
        var profile = reason == "base" ? fake.Nvidia.Global : AddGame(fake);
        profile.Apps.Add(Game);
        if (reason == "selected global")
            profile.IsSelectedGlobal = true;
        if (reason == "shared")
            profile.Apps.Add("Launcher.exe");
        if (reason == "ambiguous")
            fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Different install") { Apps = { @"C:\Games\" + Game } });
        if (reason == "qualified")
            profile.Qualified = true;
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var before = fake.Dump();

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(MaxPower).Status);
        Assert.Contains("NVIDIA Control Panel", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(MaxPower)).Message);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Explicit_global_operations_dont_modify_the_base_profile()
    {
        var fake = new FakePlatform();
        var op = MaxPower with { App = null };
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var before = fake.Dump();

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(op).Status);
        Assert.Throws<InvalidOperationException>(() => handler.Capture(op));
        Assert.Throws<InvalidOperationException>(() => handler.Restore(op, new JsonObject { ["userValue"] = null }));
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_setting_no_profile_stores_shows_the_driver_default()
    {
        var fake = new FakePlatform();
        AddGame(fake);
        var evaluation = new NvidiaSettingHandler(fake.Context).Evaluate(MaxPower);

        Assert.Equal("Optimal power (driver default)", evaluation.Current);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Reassignment_after_capture_does_not_write_or_undo_a_successor_profile(bool changeAtUndo)
    {
        var fake = new FakePlatform();
        var original = AddGame(fake);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        if (changeAtUndo)
            Apply(handler, MaxPower, snapshot);
        original.Apps.Clear();
        var successor = AddGame(fake, "Different profile");
        if (changeAtUndo)
            successor.User[PowerMode] = 1; // Even an exact value match in the wrong profile does not authorize a write.
        var before = fake.Dump();

        if (changeAtUndo)
            Assert.Contains("no longer matches the recorded profile", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(MaxPower, snapshot)).Message);
        else
        {
            var failure = Assert.Throws<RecordedFailureException>(() => Apply(handler, MaxPower, snapshot));
            Assert.Contains("no longer matches the recorded profile", failure.Message);
            handler.Restore(MaxPower, failure.Snapshot); // Known pre-save failure leaves nothing to undo.
        }

        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void A_refusal_keeps_the_raw_recorded_profile_name()
    {
        var fake = new FakePlatform();
        // Display escaping lives at the CLI/UI boundary (tested in CliChangeTests), not in NvidiaAppSafety's domain exception.
        const string profileName = "Game\u001B[2J\nInjected";
        var original = AddGame(fake, profileName);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        Apply(handler, MaxPower, snapshot);
        // The entry of the game moves to another profile, so undo refuses and names the recorded profile.
        original.Apps.Clear();
        AddGame(fake, "Different profile");

        var refusal = Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(MaxPower, snapshot)).Message;

        Assert.Contains($"the recorded profile \"{profileName}\"", refusal);
    }

    [Fact]
    public void Apply_refuses_to_overwrite_a_local_setting_changed_since_capture()
    {
        var fake = new FakePlatform();
        var original = AddGame(fake);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        original.User[PowerMode] = 5;

        var failure = Assert.Throws<RecordedFailureException>(() => Apply(handler, MaxPower, snapshot));
        Assert.Contains("saved override no longer matches", failure.Message);
        handler.Restore(MaxPower, failure.Snapshot);
        Assert.Equal(5u, original.User[PowerMode]);
    }

    [Theory]
    [InlineData("shared")]
    [InlineData("changed value")]
    [InlineData("changed application")]
    [InlineData("unbound")]
    public void Undo_refuses_changed_profiles_including_others_changes(string reason)
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        Apply(handler, MaxPower, snapshot);
        if (reason == "shared")
            profile.Apps.Add("Launcher.exe");
        if (reason == "changed value")
            profile.User[PowerMode] = 5;
        if (reason == "changed application")
            profile.ApplicationPredefined = true;
        if (reason == "unbound")
            profile.Apps.Clear();
        var before = fake.Dump();

        Assert.Contains("NVIDIA Control Panel", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(MaxPower, snapshot)).Message);
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Verified_VALORANT_binding_accepts_its_game_alone_or_the_exact_vendor_pair(bool includeStub)
    {
        var fake = new FakePlatform();
        var profile = AddValorant(fake, includeStub);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var op = MaxPower with { App = NvidiaAppSafety.ValorantGame };
        var before = fake.Dump();
        var snapshot = Roundtrip(handler.Capture(op));

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        Apply(handler, op, snapshot);
        Assert.Equal(1u, profile.User[PowerMode]);
        handler.Restore(op, snapshot);

        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData("foreign app")]
    [InlineData("foreign with pair")]
    [InlineData("second shipping binding")]
    [InlineData("second stub binding")]
    [InlineData("qualified stub")]
    public void Other_apps_or_ambiguous_executables_block_the_VALORANT_write(string reason)
    {
        var fake = new FakePlatform();
        var profile = AddValorant(fake, includeStub: reason != "foreign app" && reason != "qualified stub");
        if (reason is "foreign app" or "foreign with pair")
            profile.Apps.Add("RiotClientServices.exe");
        if (reason == "qualified stub")
            profile.Apps.Add(@"C:\Games\" + NvidiaAppSafety.ValorantStub);
        if (reason is "second shipping binding" or "second stub binding")
        {
            var app = reason == "second shipping binding" ? NvidiaAppSafety.ValorantGame : NvidiaAppSafety.ValorantStub;
            fake.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Different install") { Apps = { @"C:\Games\" + app } });
        }

        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var op = MaxPower with { App = NvidiaAppSafety.ValorantGame };
        var before = fake.Dump();
        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(op).Status);
        Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(op));
        Assert.Equal(before, fake.Dump());
    }

    [Theory]
    [InlineData(false, false)]
    [InlineData(true, false)]
    [InlineData(true, true)]
    public void Changing_the_VALORANT_binding_set_or_its_flags_refuses_undo(bool initialPair, bool changeFlags)
    {
        var fake = new FakePlatform();
        var profile = AddValorant(fake, initialPair);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var op = MaxPower with { App = NvidiaAppSafety.ValorantGame };
        var snapshot = Roundtrip(handler.Capture(op));
        Apply(handler, op, snapshot);

        if (changeFlags)
            profile.PredefinedApplications.Remove(NvidiaAppSafety.ValorantStub);
        else if (initialPair)
            profile.Apps.Remove(NvidiaAppSafety.ValorantStub);
        else
            profile.Apps.Add(NvidiaAppSafety.ValorantStub);
        var before = fake.Dump();

        Assert.Contains("no longer matches the recorded profile", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(op, snapshot)).Message);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void VALORANT_stub_starting_after_capture_blocks_any_write_and_while_running_blocks_undo()
    {
        var fake = new FakePlatform();
        var profile = AddValorant(fake, includeStub: true);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var op = MaxPower with { App = NvidiaAppSafety.ValorantGame };
        var snapshot = Roundtrip(handler.Capture(op));
        fake.Processes.Running.Add("VALORANT");

        Assert.Contains("Close VALORANT.exe first", Assert.Throws<RecordedFailureException>(() => Apply(handler, op, snapshot)).Message);
        Assert.Empty(profile.User);
        fake.Processes.Running.Clear();
        Apply(handler, op, snapshot);
        fake.Processes.Running.Add("VALORANT");

        Assert.Contains("Close VALORANT.exe first", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(op, snapshot)).Message);
        Assert.Equal(1u, profile.User[PowerMode]);
    }

    [Fact]
    public void An_unknown_binding_identity_version_leaves_current_values_unchanged()
    {
        var fake = new FakePlatform();
        var profile = AddValorant(fake, includeStub: true);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var op = MaxPower with { App = NvidiaAppSafety.ValorantGame };
        var snapshot = Roundtrip(handler.Capture(op));
        Apply(handler, op, snapshot);
        snapshot!["target"]!["version"] = 99;

        Assert.Contains("no verified profile identity", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(op, snapshot)).Message);
        Assert.Equal(1u, profile.User[PowerMode]);
    }

    private static FakeNvidia.FakeProfile AddValorant(FakePlatform fake, bool includeStub)
    {
        var profile = new FakeNvidia.FakeProfile("Valorant", predefined: true) { Apps = { NvidiaAppSafety.ValorantGame } };
        if (includeStub)
            profile.Apps.Add(NvidiaAppSafety.ValorantStub);
        profile.PredefinedApplications.UnionWith(profile.Apps);
        fake.Nvidia.Profiles.Add(profile);
        return profile;
    }

    [Fact]
    public void Legacy_undo_without_an_identity_is_not_guessed()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        profile.User[PowerMode] = 1;
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);

        var error = Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(MaxPower, new JsonObject { ["userValue"] = null }));
        Assert.Contains("older History entry", error.Message);
        Assert.Equal(1u, profile.User[PowerMode]);
    }

    [Fact]
    public void The_game_must_be_closed_for_writes_but_not_for_an_already_restored_value()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        var snapshot = Roundtrip(handler.Capture(MaxPower));
        fake.Processes.Running.Add("Game-Win64-Shipping");

        Assert.Equal($"Close {Game} before applying.", handler.Evaluate(MaxPower).Note);
        Assert.Contains($"Close {Game} first", Assert.Throws<InvalidOperationException>(() => handler.Capture(MaxPower)).Message);
        Assert.Contains($"Close {Game} first", Assert.Throws<RecordedFailureException>(() => Apply(handler, MaxPower, snapshot)).Message);
        handler.Restore(MaxPower, snapshot); // No write needed.
        Assert.Empty(profile.User);

        fake.Processes.Running.Clear();
        Apply(handler, MaxPower, snapshot);
        fake.Processes.Running.Add("Game-Win64-Shipping");
        Assert.Contains($"Close {Game} first", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Restore(MaxPower, snapshot)).Message);
        Assert.Equal(1u, profile.User[PowerMode]);
    }

    private static FakeNvidia.FakeProfile AddGame(FakePlatform fake, string name = "Game", bool predefined = false)
    {
        var profile = new FakeNvidia.FakeProfile(name, predefined) { Apps = { Game } };
        fake.Nvidia.Profiles.Add(profile);
        return profile;
    }

    private static AppliedChange Apply(IOperationHandler handler, NvidiaSettingOp op, JsonNode? snapshot) =>
        ((IRecordingHandler)handler).Apply(op, snapshot);

    // Shader Cache in NvApiDriverSettings.h: PS_SHADERDISKCACHE 0x00198FFF, OFF 0, ON 1.
    private const uint ShaderCache = 0x00198FFF;
    private const uint CacheOff = 0;
    private const uint CacheOn = 1;

    /// <summary>
    /// The fix of a scan: Shader Cache back to On in the profile that the scan certified, only while that profile holds the
    /// user value Off that the scan saw. The engine makes it as zeroframe scan --fix does.
    /// </summary>
    [Theory]
    [InlineData("own user value Off")]
    [InlineData("inherited Off")]
    [InlineData("Off that NVIDIA ships")]
    [InlineData("removed before capture")]
    [InlineData("profile changed before capture")]
    [InlineData("profile changed after evaluation")]
    [InlineData("changed in the writing session")]
    public void Replaces_limits_the_write(string state)
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        profile.User[ShaderCache] = CacheOff;
        // What the scan saw: the profile that the driver certified for the game alone, and its own user value.
        var scanned = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "OFF");
        var op = new NvidiaSettingOp { App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON", Replaces = scanned };
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);
        Assert.Null(Guardrails.Check(op));
        switch (state)
        {
            case "own user value Off":
                // Only a program profile with a verified identity, and only values of the setting.
                Assert.NotNull(Guardrails.Check(op with { App = null }));
                Assert.NotNull(Guardrails.Check(op with { Replaces = scanned with { Value = "SOMETIMES" } }));
                Assert.NotNull(Guardrails.Check(op with { Replaces = scanned with { Target = new NvidiaAppTarget("Game", ProfilePredefined: false) } }));
                break;
            case "inherited Off":
                // The game's profile has no value of its own, so the Off of the global profile applies to the game.
                profile.User.Remove(ShaderCache);
                fake.Nvidia.Global.User[ShaderCache] = CacheOff;
                break;
            case "Off that NVIDIA ships":
                profile.User.Remove(ShaderCache);
                profile.Shipped[ShaderCache] = CacheOff;
                break;
            case "removed before capture":
                profile.User.Remove(ShaderCache);
                break;
            case "profile changed before capture":
                // The same name, program and value, in a profile that NVIDIA ships.
                fake.Nvidia.Profiles.Remove(profile);
                AddGame(fake, predefined: true).User[ShaderCache] = CacheOff;
                break;
            case "profile changed after evaluation":
                Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
                // The program entry becomes NVIDIA's. The value stays Off.
                profile.ApplicationPredefined = true;
                break;
            case "changed in the writing session":
                // Another tool removes the value after Capture read the profile, before the session that writes reads it.
                fake.Nvidia.SessionOpening = () => profile.User.Remove(ShaderCache);
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }
        if (state is not ("own user value Off" or "changed in the writing session"))
        {
            Assert.NotEqual(OpStatus.Pending, handler.Evaluate(op).Status);
            Assert.Contains("NVIDIA Control Panel", Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(op)).Message);
        }
        using var database = new TempDatabase();
        var journal = new SqliteJournalStore(database.Database);
        var engine = new TweakEngine(fake.Context, journal);
        IReadOnlyList<AppliedTweak>? atWrite = null;
        fake.Nvidia.Writing = () => atWrite ??= journal.InEffect();
        var before = fake.Dump();

        var applied = engine.Apply([ScanFix(op)], new ApplyOptions());

        var entries = applied.BatchId is { } batchId ? journal.Load(batchId)!.Entries : [];
        if (state != "own user value Off")
        {
            // Nothing written, and nothing for undo.
            Assert.Null(atWrite);
            Assert.Empty(entries);
            if (state == "changed in the writing session")
            {
                Assert.Contains("no longer matches", Assert.Single(applied.Tweaks).Error);
                Assert.False(profile.User.ContainsKey(ShaderCache));
            }
            else
            {
                Assert.Equal(before, fake.Dump());
            }
            return;
        }
        // The session saved the entry after its check, before the write.
        Assert.NotNull(atWrite);
        Assert.Equal(EntryStatus.Pending, Assert.Single(Assert.Single(atWrite).Entries).Status);
        Assert.Equal(CacheOn, profile.User[ShaderCache]);
        var entry = Assert.Single(entries);
        Assert.Equal(EntryStatus.Applied, entry.Status);
        Assert.Equal(scanned, Assert.IsType<NvidiaSettingOp>(entry.Operation).Replaces);
        Assert.Empty(engine.Revert(journal.Load(applied.BatchId!)!).Errors);
        Assert.Equal(before, fake.Dump());
    }

    [Fact]
    public void Replaces_checks_the_certified_profile_even_when_the_target_value_is_in_place()
    {
        var fake = new FakePlatform();
        var original = AddGame(fake);
        original.User[ShaderCache] = CacheOff;
        var op = new NvidiaSettingOp
        {
            App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "OFF"),
        };
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);

        // On the same certified profile, On is already satisfied; Capture still refuses because the user value is no longer Off.
        original.User[ShaderCache] = CacheOn;
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);
        Assert.Contains("does not hold the user value that the scan saw",
            Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(op)).Message);

        // Swapping to a different profile that also has On is not applicable, and Capture refuses it too.
        original.Apps.Clear();
        var other = AddGame(fake, "Different profile");
        other.User[ShaderCache] = CacheOn;
        var swapped = handler.Evaluate(op);
        Assert.Equal(OpStatus.NotApplicable, swapped.Status);
        Assert.Contains("not the profile that the scan certified", swapped.Note);
        Assert.Contains("not the profile that the scan certified",
            Assert.Throws<NvidiaProfileRefusedException>(() => handler.Capture(op)).Message);
    }

    [Fact]
    public void Replaces_with_an_unparseable_value_refuses_even_when_profile_has_no_user_value()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        // The profile holds no user value (UserValue == null); the global override keeps the setting unsatisfied.
        fake.Nvidia.Global.User[ShaderCache] = CacheOff;
        var op = new NvidiaSettingOp
        {
            App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "NOT_A_VALID_VALUE"),
        };
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);

        Assert.Contains("NOT_A_VALID_VALUE", Assert.Throws<InvalidOperationException>(() => handler.Evaluate(op)).Message);
        Assert.Contains("NOT_A_VALID_VALUE", Assert.Throws<InvalidOperationException>(() => handler.Capture(op)).Message);
        Assert.Empty(profile.User);
    }

    /// <summary>
    /// The fix of a scan whose journal entry cannot be saved in the writing session: nothing is written, and the run keeps no
    /// entry, so its rollback cannot take a later change of another tool for the fix and undo it.
    /// </summary>
    [Fact]
    public void A_failed_save_in_the_writing_session_leaves_nothing_to_undo()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        profile.User[ShaderCache] = CacheOff;
        var op = new NvidiaSettingOp
        {
            App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "OFF"),
        };
        using var database = new TempDatabase();
        var journal = new ObservedJournal(new SqliteJournalStore(database.Database));
        var failed = false;
        journal.Saving = _ =>
        {
            if (failed)
                return;
            failed = true;
            // Another tool sets the value of the fix while the save of the entry fails.
            profile.User[ShaderCache] = CacheOn;
            throw new IOException("The disk is full.");
        };
        var writes = 0;
        fake.Nvidia.Writing = () => writes++;

        var applied = new TweakEngine(fake.Context, journal).Apply([ScanFix(op)], new ApplyOptions());

        Assert.Equal("The disk is full.", Assert.Single(applied.Tweaks).Error);
        Assert.Empty(journal.Load(applied.BatchId!)!.Entries);
        // No write, also no undo of the other tool's value.
        Assert.Equal(0, writes);
        Assert.Equal(CacheOn, profile.User[ShaderCache]);
    }

    /// <summary>
    /// The fix of a scan when the game starts while the writing session saves the journal entry: the session checks the
    /// game again after the save, so it writes nothing, and the entry keeps the refusal with nothing to undo.
    /// </summary>
    [Fact]
    public void A_game_that_starts_while_the_entry_is_saved_stops_the_write()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        profile.User[ShaderCache] = CacheOff;
        var op = new NvidiaSettingOp
        {
            App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "OFF"),
        };
        using var database = new TempDatabase();
        var journal = new ObservedJournal(new SqliteJournalStore(database.Database));
        journal.Saving = _ => fake.Processes.Running.Add("Game-Win64-Shipping");
        var writes = 0;
        fake.Nvidia.Writing = () => writes++;

        var applied = new TweakEngine(fake.Context, journal).Apply([ScanFix(op)], new ApplyOptions());

        var error = Assert.Single(applied.Tweaks).Error;
        Assert.Contains($"close {Game} and run the fix again", error);
        var entry = Assert.Single(journal.Load(applied.BatchId!)!.Entries);
        Assert.Equal(error, entry.Error);
        Assert.True(entry.Snapshot.Deserialize<NvidiaSettingSnapshot>(ZeroframeJson.Options)!.NoWrite);
        // Neither the fix nor its rollback wrote.
        Assert.Equal(0, writes);
        Assert.Equal(CacheOff, profile.User[ShaderCache]);
    }

    /// <summary>
    /// The fix of a scan when the check of the running programs fails after the writing session saved the journal entry:
    /// nothing is written, and the entry keeps the error as one that wrote nothing, so its rollback does not take a later
    /// change of another tool for the fix and undo it.
    /// </summary>
    [Fact]
    public void A_failed_process_check_after_the_entry_is_saved_stops_the_write()
    {
        var fake = new FakePlatform();
        var profile = AddGame(fake);
        profile.User[ShaderCache] = CacheOff;
        var op = new NvidiaSettingOp
        {
            App = Game, Setting = "PS_SHADERDISKCACHE", Value = "ON",
            Replaces = new NvidiaReplacedValue(fake.Nvidia.ReadApp(Game, ShaderCache).Target, "OFF"),
        };
        using var database = new TempDatabase();
        var journal = new ObservedJournal(new SqliteJournalStore(database.Database));
        var saves = 0;
        journal.Saving = _ =>
        {
            saves++;
            if (saves == 1)
            {
                // The writing session saves the entry. Then Windows cannot list the running programs.
                fake.Processes.Failure = new Win32Exception(5, "Can't list running programs.");
            }
            else if (saves == 2)
            {
                // The run saves the error on the entry. Windows lists the programs again, and another tool sets the value of the fix.
                fake.Processes.Failure = null;
                profile.User[ShaderCache] = CacheOn;
            }
        };
        var writes = 0;
        fake.Nvidia.Writing = () => writes++;

        var applied = new TweakEngine(fake.Context, journal).Apply([ScanFix(op)], new ApplyOptions());

        var error = Assert.Single(applied.Tweaks).Error;
        Assert.Equal("Can't list running programs.", error);
        var entry = Assert.Single(journal.Load(applied.BatchId!)!.Entries);
        Assert.Equal(error, entry.Error);
        Assert.True(entry.Snapshot.Deserialize<NvidiaSettingSnapshot>(ZeroframeJson.Options)!.NoWrite);
        // Neither the fix nor its rollback wrote, so the value of the other tool stays.
        Assert.Equal(0, writes);
        Assert.Equal(CacheOn, profile.User[ShaderCache]);
    }

    /// <summary>A journal that runs <see cref="Saving"/> before it saves an entry: something that happens while Zeroframe saves.</summary>
    private sealed class ObservedJournal(IJournalStore inner) : IJournalStore
    {
        public Action<JournalEntry>? Saving { get; set; }

        public void CreateBatch(JournalBatch batch) => inner.CreateBatch(batch);

        public void SaveEntry(string batchId, JournalEntry entry)
        {
            Saving?.Invoke(entry);
            inner.SaveEntry(batchId, entry);
        }

        public JournalBatch? Load(string id) => inner.Load(id);

        public IReadOnlyList<BatchSummary> List() => inner.List();
    }

    /// <summary>A scanner fix with this one operation.</summary>
    private static Tweak ScanFix(Operation op) => new()
    {
        Id = "scan.nvidia-shader-cache-game", Category = "scan", Title = "Shader Cache back to On", Description = "Sets the NVIDIA default",
        Evidence = Evidence.Recommended, Tier = Tier.Safe, Profiles = [], EvidenceNote = "A test fix.", UndoNote = "Puts back the old value.",
        Operations = [op],
    };

    [Theory]
    [InlineData("FORCEOFF", OpStatus.Satisfied)]
    [InlineData("VIRTUAL", OpStatus.Satisfied)]
    [InlineData("FORCEON", OpStatus.Pending)]
    public void Values_that_also_count_as_done_are_left_as_they_are(string global, OpStatus status)
    {
        var fake = new FakePlatform();
        AddGame(fake);
        var vsync = NvidiaSettings.Find("VSYNCMODE")!;
        fake.Nvidia.Global.User[vsync.Id] = vsync.Parse(global)!.Value;
        var op = new NvidiaSettingOp { App = Game, Setting = "VSYNCMODE", Value = "PASSIVE", AlsoDone = ["FORCEOFF", "VIRTUAL"] };
        IOperationHandler handler = new NvidiaSettingHandler(fake.Context);

        Assert.Equal(status, handler.Evaluate(op).Status);
        Assert.EndsWith("Vertical Sync = Use the application setting, unless Off or Fast", handler.Describe(op));
        Assert.NotNull(Guardrails.Check(op with { AlsoDone = ["SOMETIMES"] }));
    }

    [Fact]
    public void Driver_V_Sync_stays_while_G_SYNC_is_on()
    {
        // G-SYNC with driver V-Sync On is NVIDIA's tear-free setup.
        var tweak = TweakCatalog.LoadEmbedded().Find("nvidia.valorant-vsync-app")!;
        var facts = new FakePlatform().Facts;

        Assert.True(Facts.Holds(tweak.AppliesWhen, facts));
        facts.Add(Facts.NvidiaGsync);
        Assert.False(Facts.Holds(tweak.AppliesWhen, facts));
    }

    [Fact]
    public void Without_an_nvidia_driver_nothing_applies()
    {
        var fake = new FakePlatform();
        fake.Nvidia.Available = false;

        Assert.Equal(OpStatus.NotApplicable, new NvidiaSettingHandler(fake.Context).Evaluate(MaxPower).Status);
    }

    [Theory]
    [InlineData("NO_SUCH_SETTING", "1", Game)]
    [InlineData("PREFERRED_PSTATE", "TURBO", Game)]
    [InlineData("PREFERRED_PSTATE", "1", Game)]
    [InlineData("PRERENDERLIMIT", "256", Game)]
    [InlineData("PS_SHADERDISKCACHE_MAX_SIZE", "65536", Game)]
    [InlineData("PREFERRED_PSTATE", "PREFER_MAX", @"C:\Games\Game.exe")]
    [InlineData("PREFERRED_PSTATE", "PREFER_MAX", "Game")]
    public void Unknown_settings_values_and_program_names_are_refused(string setting, string value, string app)
    {
        Assert.NotNull(Guardrails.Check(new NvidiaSettingOp { App = app, Setting = setting, Value = value }));
    }

    [Theory]
    [InlineData("PREFERRED_PSTATE", "PREFER_MAX")]
    [InlineData("PRERENDERLIMIT", "1")]
    [InlineData("PS_SHADERDISKCACHE_MAX_SIZE", "MAX")]
    [InlineData("VSYNCMODE", "PASSIVE")]
    public void Known_settings_and_values_are_allowed(string setting, string value)
    {
        Assert.Null(Guardrails.Check(new NvidiaSettingOp { App = Game, Setting = setting, Value = value }));
        Assert.Null(Guardrails.Check(new NvidiaSettingOp { Setting = setting, Value = value }));
    }

    [Theory]
    [InlineData(0x00638E8Fu)] // AUTO_LODBIASADJUST
    [InlineData(0x00738E8Fu)] // LODBIASADJUST
    [InlineData(0x0019BB68u)] // PS_TEXFILTER_NO_NEG_LODBIAS
    public void Level_of_detail_settings_are_never_on_the_list(uint id)
    {
        Assert.DoesNotContain(NvidiaSettings.All, s => s.Id == id);
    }

    [Fact]
    public void Nvapi_structs_match_nvidias_headers()
    {
        Assert.Equal(12320, Marshal.SizeOf<NvApi.DrsSetting>());
        Assert.Equal(4116, Marshal.SizeOf<NvApi.DrsProfile>());
        Assert.Equal(20492, Marshal.SizeOf<NvApi.DrsApplication>());
        Assert.Equal(414112, Marshal.SizeOf<NvApi.DrsSettingValues>());
        // MAKE_NVAPI_VERSION(type, ver) = sizeof(type) | ver << 16
        Assert.Equal(0x13020u, NvApi.DrsSetting.Version1);
        Assert.Equal(0x11014u, NvApi.DrsProfile.Version1);
        Assert.Equal(0x4500Cu, NvApi.DrsApplication.Version4);
        // NVDRS_SETTING_VALUES has more than 0xFFFF bytes, so its size and the version use the same bits: 0x651A0 | 0x10000.
        Assert.Equal(0x751A0u, NvApi.DrsSettingValues.Version1);
        Assert.Equal(4100, (int)Marshal.OffsetOf<NvApi.DrsProfile>(nameof(NvApi.DrsProfile.GpuSupport)));
        Assert.Equal(16392, (int)Marshal.OffsetOf<NvApi.DrsApplication>(nameof(NvApi.DrsApplication.Flags)));
        // The default and each of the 100 values is an NVDRS_BINARY_SETTING union of 4100 bytes (#pragma pack(4)).
        Assert.Equal(8, (int)Marshal.OffsetOf<NvApi.DrsSettingValues>(nameof(NvApi.DrsSettingValues.SettingType)));
        Assert.Equal(12, (int)Marshal.OffsetOf<NvApi.DrsSettingValues>(nameof(NvApi.DrsSettingValues.DefaultValue)));
        Assert.Equal(4112, (int)Marshal.OffsetOf<NvApi.DrsSettingValues>(nameof(NvApi.DrsSettingValues.SettingValues)));
    }

    [Fact]
    public void Values_decode_by_type()
    {
        const uint id = 0x00AC8497;
        const string name = "Shader disk cache maximum size";
        // NVIDIA Profile Inspector reads STRING values in the system ANSI code page (Encoding.Default on .NET Framework).
        var systemCodePage = (string)new WindowsRegistry().Get(RegHive.HKLM, @"SYSTEM\CurrentControlSet\Control\Nls\CodePage", "ACP")!.ToNative();
        Assert.Equal(systemCodePage, NvApi.Ansi.CodePage.ToString(CultureInfo.InvariantCulture));
        // In Shift-JIS, a lead byte without its second byte becomes a character that encodes to other bytes.
        var shiftJis = CodePagesEncodingProvider.Instance.GetEncoding(932)!;
        (uint Type, byte[] Current, Encoding Ansi, NvidiaTypedValue Expected)[] userValues =
        [
            (0, [0x00, 0x40, 0x00, 0x00], NvApi.Ansi, new NvidiaTypedValue.Dword(0x4000)),
            (1, [0x03, 0x00, 0x00, 0x00, 0x01, 0xFE, 0x00, 0x7F], NvApi.Ansi, new NvidiaTypedValue.Binary([0x01, 0xFE, 0x00])),
            (2, "Zeroframe\0x"u8.ToArray(), NvApi.Ansi, new NvidiaTypedValue.AnsiText("Zeroframe")),
            (2, [0x81, 0x00], shiftJis, new NvidiaTypedValue.AnsiBytes([0x81])),
            (3, Encoding.Unicode.GetBytes("Grüße ✓\0x"), NvApi.Ansi, new NvidiaTypedValue.WideText("Grüße ✓")),
            (4, BitConverter.GetBytes(0x0123456789ABCDEFUL), NvApi.Ansi, new NvidiaTypedValue.Qword(0x0123456789ABCDEF)),
            (5, BitConverter.GetBytes(1.5f), NvApi.Ansi, new NvidiaTypedValue.Float(1.5f)),
        ];

        foreach (var (type, current, ansi, expected) in userValues)
            Assert.Equal(new NvidiaStoredSetting(id, name, expected, UserValue: true, Shipped: null),
                NvApi.ToStored(RawSetting(id, name, type, current, userValue: true, shipped: null), ansi));
        // NVIDIA's value comes from the predefined union, also under a user value.
        byte[] size = [0x00, 0x40, 0x00, 0x00];
        Assert.Equal(new NvidiaStoredSetting(id, name, new NvidiaTypedValue.Dword(0x4000), UserValue: false, Shipped: new NvidiaTypedValue.Dword(0x4000)),
            NvApi.ToStored(RawSetting(id, name, 0, size, userValue: false, shipped: size), NvApi.Ansi));
        Assert.Equal(new NvidiaStoredSetting(id, name, new NvidiaTypedValue.Dword(0), UserValue: true, Shipped: new NvidiaTypedValue.Dword(0x4000)),
            NvApi.ToStored(RawSetting(id, name, 0, [0x00, 0x00, 0x00, 0x00], userValue: true, shipped: size), NvApi.Ansi));
        // A type that nvapi.h does not define is not read as another type.
        var unknown = Assert.Throws<InvalidOperationException>(() => NvApi.ToStored(RawSetting(id, name, 6, size, userValue: true, shipped: null), NvApi.Ansi));
        Assert.Contains("0x00AC8497", unknown.Message);
    }

    /// <summary>
    /// A call of the snapshot asks for the records that the count of the profile leaves, and one more: then a short answer
    /// ends the enumeration, a record past the count still comes back for the count check, and a profile with few records
    /// does not get a whole batch to clear.
    /// </summary>
    [Theory]
    [InlineData(0, 0, 32u, 1u)] // A profile without programs: only the call that shows the end.
    [InlineData(2, 0, 32u, 3u)]
    [InlineData(14, 0, 64u, 15u)] // VALORANT's profile on driver 610.88 counts 14 settings, and NVAPI lists 13.
    [InlineData(100, 0, 32u, 32u)] // At most a batch.
    [InlineData(100, 96, 32u, 5u)]
    [InlineData(64, 64, 64u, 1u)] // After a full batch, the call that shows the end.
    [InlineData(1, 2, 32u, 32u)] // The driver listed more than the count: whole batches until the end.
    public void Enumeration_calls_ask_for_the_counted_records_and_one_more(int counted, int read, uint batch, uint asked) =>
        Assert.Equal(asked, NvApi.ProfileReader.Batch(counted, read, batch));

    [Theory]
    [InlineData(4, 4, 2u, 2u)] // exact multiple
    [InlineData(3, 3, 2u, 2u)] // partial final batch
    [InlineData(1, 4, 2u, 2u)] // counted < actual
    [InlineData(6, 2, 2u, 2u)] // counted > actual
    [InlineData(4, 4, 3u, 1u)] // short batches (0 < count < asked) continue until EndEnumeration
    public void ProfileReader_programs_paginates_across_batches_and_short_batches(int listed, int total, uint batch, uint maxPerCall)
    {
        var all = Enumerable.Range(0, total).Select(i => $"app{i}.exe").ToArray();
        using var reader = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: (nint _, uint start, ref uint count, Span<NvApi.DrsApplication> buffer) =>
            {
                Assert.Equal((int)count, buffer.Length);
                for (var i = 0; i < buffer.Length; i++)
                    Assert.Equal(NvApi.DrsApplication.Version4, buffer[i].Version);
                if (start >= (uint)all.Length)
                    return NvApi.EndEnumeration;
                var take = (uint)Math.Min(Math.Min(count, maxPerCall), (uint)all.Length - start);
                for (uint i = 0; i < take; i++)
                    buffer[(int)i] = RawApplication(all[start + i]);
                count = take;
                return NvApi.Ok;
            },
            enumSettings: null,
            ThrowOnError,
            programBatch: batch,
            maxEntries: 10);

        var programs = reader.Programs(profile: 1, listed);

        Assert.Equal(all, programs.Select(p => p.Name));
    }

    [Theory]
    [InlineData(4, 4, 2u, 2u)] // exact multiple
    [InlineData(3, 3, 2u, 2u)] // partial final batch
    [InlineData(1, 4, 2u, 2u)] // counted < actual
    [InlineData(6, 2, 2u, 2u)] // counted > actual
    [InlineData(4, 4, 3u, 1u)] // short batches (0 < count < asked) continue until EndEnumeration
    public void ProfileReader_settings_paginates_across_batches_and_short_batches(int stored, int total, uint batch, uint maxPerCall)
    {
        var all = Enumerable.Range(0, total).Select(i => 0x1000u + (uint)i).ToArray();
        using var reader = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: null,
            enumSettings: (nint _, uint start, ref uint count, Span<NvApi.DrsSetting> buffer) =>
            {
                Assert.Equal((int)count, buffer.Length);
                for (var i = 0; i < buffer.Length; i++)
                {
                    Assert.Equal(NvApi.DrsSetting.Version1, buffer[i].Version);
                    Assert.Equal(4096u, buffer[i].PredefinedValue);
                    Assert.Equal(4096u, buffer[i].CurrentValue);
                }
                if (start >= (uint)all.Length)
                    return NvApi.EndEnumeration;
                var take = (uint)Math.Min(Math.Min(count, maxPerCall), (uint)all.Length - start);
                for (uint i = 0; i < take; i++)
                    buffer[(int)i] = RawSetting(all[start + i], "", 0, BitConverter.GetBytes(i), userValue: true, shipped: null);
                count = take;
                return NvApi.Ok;
            },
            ThrowOnError,
            settingBatch: batch,
            maxEntries: 10);

        var settings = reader.Settings(profile: 1, stored);

        Assert.Equal(all, settings.Select(s => s.Id));
    }

    [Fact]
    public void ProfileReader_settings_filters_inherited_locations_while_advancing_start_by_count()
    {
        (uint Id, uint Location)[] raw =
        [
            (0x1001u, 0u), // current profile
            (0x1002u, 1u), // global profile (filtered out)
            (0x1003u, 2u), // base profile (filtered out)
            (0x1004u, 0u), // current profile
            (0x1005u, 0u), // current profile
        ];
        var starts = new List<uint>();
        using var reader = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: null,
            enumSettings: (nint _, uint start, ref uint count, Span<NvApi.DrsSetting> buffer) =>
            {
                starts.Add(start);
                if (start >= (uint)raw.Length)
                    return NvApi.EndEnumeration;
                var take = (uint)Math.Min(count, (uint)raw.Length - start);
                for (uint i = 0; i < take; i++)
                {
                    var item = RawSetting(raw[start + i].Id, "", 0, BitConverter.GetBytes(1u), userValue: true, shipped: null);
                    item.SettingLocation = raw[start + i].Location;
                    buffer[(int)i] = item;
                }
                count = take;
                return NvApi.Ok;
            },
            ThrowOnError,
            settingBatch: 2,
            maxEntries: 10);

        var settings = reader.Settings(profile: 1, stored: raw.Length);

        Assert.Equal(new[] { 0u, 2u, 4u, 5u }, starts);
        Assert.Equal(new[] { 0x1001u, 0x1004u, 0x1005u }, settings.Select(s => s.Id));
    }

    [Theory]
    [InlineData(5, false)] // exact cap succeeds after 1-entry EndEnumeration probe
    [InlineData(6, true)]  // 1 past cap throws overflow on the 1-entry probe
    public void ProfileReader_enforces_cap_with_a_single_entry_probe(int total, bool overflows)
    {
        const uint maxEntries = 5;
        const uint batch = 3;
        var appCalls = new List<(uint Start, uint Asked)>();
        var settingCalls = new List<(uint Start, uint Asked)>();
        using var reader = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: (nint _, uint start, ref uint count, Span<NvApi.DrsApplication> buffer) =>
            {
                appCalls.Add((start, count));
                if (start >= (uint)total)
                    return NvApi.EndEnumeration;
                // First batch returns 3, second returns 2 (reaching exact cap 5), third probes 1 past the cap.
                var limit = start == 3 ? 2u : count;
                var take = (uint)Math.Min(limit, (uint)total - start);
                for (uint i = 0; i < take; i++)
                    buffer[(int)i] = RawApplication($"app{start + i}.exe");
                count = take;
                return NvApi.Ok;
            },
            enumSettings: (nint _, uint start, ref uint count, Span<NvApi.DrsSetting> buffer) =>
            {
                settingCalls.Add((start, count));
                if (start >= (uint)total)
                    return NvApi.EndEnumeration;
                var limit = start == 3 ? 2u : count;
                var take = (uint)Math.Min(limit, (uint)total - start);
                for (uint i = 0; i < take; i++)
                    buffer[(int)i] = RawSetting(0x2000u + start + i, "", 0, BitConverter.GetBytes(1u), userValue: true, shipped: null);
                count = take;
                return NvApi.Ok;
            },
            ThrowOnError,
            programBatch: batch,
            settingBatch: batch,
            maxEntries: maxEntries);

        if (overflows)
        {
            Assert.Contains("more programs", Assert.Throws<InvalidOperationException>(() => reader.Programs(profile: 1, listed: 10)).Message);
            Assert.Contains("more settings", Assert.Throws<InvalidOperationException>(() => reader.Settings(profile: 1, stored: 10)).Message);
        }
        else
        {
            Assert.Equal(5, reader.Programs(profile: 1, listed: 10).Count);
            Assert.Equal(5, reader.Settings(profile: 1, stored: 10).Count);
        }

        Assert.Equal(new (uint, uint)[] { (0u, 3u), (3u, 3u), (5u, 1u) }, appCalls);
        Assert.Equal(new (uint, uint)[] { (0u, 3u), (3u, 3u), (5u, 1u) }, settingCalls);
    }

    [Fact]
    public void ProfileReader_rejects_bad_counts_null_delegates_and_non_ok_status()
    {
        // Null delegates throw.
        using (var missing = new NvApi.ProfileReader(NvApi.Ansi, enumApplications: null, enumSettings: null, ThrowOnError))
        {
            Assert.Throws<InvalidOperationException>(() => missing.Programs(profile: 1, listed: 1));
            Assert.Throws<InvalidOperationException>(() => missing.Settings(profile: 1, stored: 1));
        }

        // count == 0 on Ok throws for Programs, while Settings ends cleanly both at start 0 and after a short batch.
        var settingsAfterShortCalls = new List<(uint Start, uint Asked)>();
        using (var zero = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: (nint _, uint _, ref uint count, Span<NvApi.DrsApplication> _) => { count = 0; return NvApi.Ok; },
            enumSettings: (nint _, uint _, ref uint count, Span<NvApi.DrsSetting> _) => { count = 0; return NvApi.Ok; },
            ThrowOnError,
            programBatch: 2,
            settingBatch: 2))
        {
            Assert.Throws<InvalidOperationException>(() => zero.Programs(profile: 1, listed: 1));
            Assert.Empty(zero.Settings(profile: 1, stored: 1));
        }
        using (var shortThenZero = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: null,
            enumSettings: (nint _, uint start, ref uint count, Span<NvApi.DrsSetting> buffer) =>
            {
                settingsAfterShortCalls.Add((start, count));
                if (start == 0)
                {
                    buffer[0] = RawSetting(0x10, "SettingA", 0, [1, 0, 0, 0], userValue: true, shipped: null);
                    count = 1;
                    return NvApi.Ok;
                }
                count = 0;
                return NvApi.Ok;
            },
            ThrowOnError,
            settingBatch: 3))
        {
            var settings = shortThenZero.Settings(profile: 1, stored: 3);
            Assert.Single(settings);
            Assert.Equal(0x10u, settings[0].Id);
            Assert.Equal(new[] { (0u, 3u), (1u, 3u) }, settingsAfterShortCalls);
        }

        // count > asked on Ok throws.
        using (var tooMany = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: (nint _, uint _, ref uint count, Span<NvApi.DrsApplication> _) => { count++; return NvApi.Ok; },
            enumSettings: (nint _, uint _, ref uint count, Span<NvApi.DrsSetting> _) => { count++; return NvApi.Ok; },
            ThrowOnError,
            programBatch: 2,
            settingBatch: 2))
        {
            Assert.Throws<InvalidOperationException>(() => tooMany.Programs(profile: 1, listed: 1));
            Assert.Throws<InvalidOperationException>(() => tooMany.Settings(profile: 1, stored: 1));
        }

        // Non-OK status invokes StatusCheck.
        var checkedCalls = new List<(int Status, string What)>();
        using (var failing = new NvApi.ProfileReader(
            NvApi.Ansi,
            enumApplications: (nint p, uint s, ref uint c, Span<NvApi.DrsApplication> b) => -42,
            enumSettings: (nint p, uint s, ref uint c, Span<NvApi.DrsSetting> b) => -43,
            check: (status, what) =>
            {
                checkedCalls.Add((status, what));
                ThrowOnError(status, what);
            },
            programBatch: 2,
            settingBatch: 2))
        {
            Assert.Throws<InvalidOperationException>(() => failing.Programs(profile: 1, listed: 1));
            Assert.Throws<InvalidOperationException>(() => failing.Settings(profile: 1, stored: 1));
        }
        Assert.Equal(2, checkedCalls.Count);
        Assert.Equal(-42, checkedCalls[0].Status);
        Assert.Equal(-43, checkedCalls[1].Status);
        Assert.All(checkedCalls, c => Assert.False(string.IsNullOrWhiteSpace(c.What)));
    }

    private static void ThrowOnError(int status, string what)
    {
        if (status != NvApi.Ok)
            throw new InvalidOperationException($"{what}: status {status}");
    }

    // NVDRS_APPLICATION_V4 offsets: version 0, isPredefined 4, appName 8.
    private static NvApi.DrsApplication RawApplication(string appName, bool predefined = false)
    {
        var app = new NvApi.DrsApplication
        {
            Version = NvApi.DrsApplication.Version4,
            IsPredefined = predefined ? 1u : 0u,
        };
        var bytes = MemoryMarshal.AsBytes(MemoryMarshal.CreateSpan(ref app, 1));
        Encoding.Unicode.GetBytes(appName).CopyTo(bytes[8..]);
        return app;
    }

    // NVDRS_SETTING_V1 at the offsets of nvapi.h (#pragma pack(4)): settingName 4, settingId 4100, settingType 4104,
    // isCurrentPredefined 4112, isPredefinedValid 4116, the predefined value 4120 and the current value 8220.
    private static NvApi.DrsSetting RawSetting(uint id, string name, uint type, byte[] current, bool userValue, byte[]? shipped)
    {
        var setting = new NvApi.DrsSetting();
        var bytes = MemoryMarshal.AsBytes(MemoryMarshal.CreateSpan(ref setting, 1));
        Encoding.Unicode.GetBytes(name).CopyTo(bytes[4..]);
        BinaryPrimitives.WriteUInt32LittleEndian(bytes[4100..], id);
        BinaryPrimitives.WriteUInt32LittleEndian(bytes[4104..], type);
        BinaryPrimitives.WriteUInt32LittleEndian(bytes[4112..], userValue ? 0u : 1u);
        BinaryPrimitives.WriteUInt32LittleEndian(bytes[4116..], shipped is null ? 0u : 1u);
        shipped?.CopyTo(bytes[4120..]);
        current.CopyTo(bytes[8220..]);
        return setting;
    }

    /// <summary>Reads the real driver database; never writes it.</summary>
    [NvidiaGpuFact]
    public void The_driver_snapshot_is_read()
    {
        var nvidia = new WindowsNvidiaProfiles();
        var unlisted = "zeroframe-no-such-program-" + Guid.NewGuid().ToString("N") + ".exe";
        var vsync = NvidiaSettings.Find("VSYNCMODE")!;
        const uint invalidSetting = 0xFFFFFFFF; // INVALID_SETTING_ID in NvApiDriverSettings.h

        Assert.True(nvidia.IsAvailable());
        var snapshot = nvidia.Snapshot([unlisted, NvidiaAppSafety.ValorantGame], [.. NvidiaSettings.All.Select(s => s.Id), invalidSetting], customized: true);

        Assert.Matches(@"^\d+\.\d\d$", snapshot.DriverVersion);
        Assert.False(string.IsNullOrWhiteSpace(snapshot.Base.Name));
        Assert.False(string.IsNullOrWhiteSpace(snapshot.Global.Name));
        // From R495 on, which brought the size limit of the shader cache, the driver knows each setting on Zeroframe's list.
        // Its V-Sync default is the one in NVIDIA's header.
        if (int.Parse(snapshot.DriverVersion!.Split('.')[0], CultureInfo.InvariantCulture) >= 495)
            Assert.All(NvidiaSettings.All, s => Assert.IsType<NvidiaTypedValue.Dword>(snapshot.Defaults[s.Id]));
        Assert.Equal(new NvidiaTypedValue.Dword(vsync.Default), snapshot.Defaults[vsync.Id]);
        Assert.False(snapshot.Defaults.ContainsKey(invalidSetting));
        // No profile lists a new name, so the global profile applies to it.
        Assert.Equal(new[] { unlisted, NvidiaAppSafety.ValorantGame }, snapshot.Lookups.Select(l => l.Program));
        Assert.IsType<NvidiaLookup.Unlisted>(snapshot.Lookups[0]);
        var valorant = snapshot.Lookups[1];
        Assert.All(valorant.Bindings, b => Assert.Equal(NvidiaAppSafety.ValorantGame, Path.GetFileName(b.Program.Name), ignoreCase: true));
        if (valorant is NvidiaLookup.Established established)
            Assert.Equal(established.Profile.Name, Assert.Single(valorant.Bindings).ProfileName);
        // NVIDIA's own values read the same from the current and the predefined union.
        var read = new[] { snapshot.Base, snapshot.Global }.Concat(snapshot.Customized).ToList();
        Assert.All(read.SelectMany(p => p.Settings).Where(s => !s.UserValue && s.Shipped is not null), s => Assert.Equal(s.Shipped, s.Value));
        Assert.All(snapshot.Customized, p => Assert.True(NvidiaProfileRead.IsCustomized(p), p.Name));
        Assert.Equal(NvidiaProfileRead.IsCustomized(snapshot.Base), snapshot.Customized.Any(p => p.Name == snapshot.Base.Name));
        Assert.Empty(nvidia.Snapshot([], [], customized: false).Customized);
    }

    // Through JSON, as the journal stores it.
    private static JsonNode? Roundtrip(JsonNode? snapshot) => snapshot is null ? null : JsonNode.Parse(snapshot.ToJsonString());
}
