using System.Globalization;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>The .reg copy of the registry values a batch of the user's tweaks replaces (RegistryBackup, RegFile).</summary>
public sealed class RegistryBackupTests : IDisposable
{
    private const string DataCollection = @"SOFTWARE\Policies\Microsoft\Windows\DataCollection";
    private const string Hklm = "HKEY_LOCAL_MACHINE";
    private const string NewLine = "\r\n";

    private readonly Lazy<TempDatabase> _db = new(() => new TempDatabase());
    private SqliteJournalStore? _journal;
    private readonly FakePlatform _fake = new();

    public RegistryBackupTests() => _fake.Registry.CreateKey(RegHive.HKLM, @"SOFTWARE\Policies\Microsoft");

    private SqliteJournalStore Journal => _journal ??= new SqliteJournalStore(_db.Value.Database);

    public void Dispose()
    {
        if (_db.IsValueCreated)
            _db.Value.Dispose();
    }

    private TweakEngine Engine(PlatformContext? platform = null) => new(platform ?? _fake.Context, Journal);

    private static Tweak Tweak(string id, params Operation[] operations) => new()
    {
        Id = id, Category = "test", Title = $"Title of {id}", Description = "d", Evidence = Evidence.Recommended, Tier = Tier.Safe,
        Profiles = [], EvidenceNote = "e", UndoNote = "u", Operations = operations,
    };

    private static RegistryOp Set(RegHive hive, string path, string name, uint value) =>
        new() { Hive = hive, Path = path, Name = name, Value = JsonSerializer.SerializeToElement(value) };

    /// <summary>A tweak whose every change is still to make, as Evaluate would report it.</summary>
    private static TweakReport Pending(Tweak tweak) =>
        new(tweak, TweakState.NotApplied, [.. tweak.Operations.Select((op, i) => new OpReport(i, op, "change", OpEvaluation.Of(false, "now", "then")))]);

    // ---- The format

    public static TheoryData<string, RegValue?, string> Values() => new()
    {
        { "Start", RegValue.Dword(4), "\"Start\"=dword:00000004" },
        { "Mask", RegValue.Dword(0xFFFFFFFF), "\"Mask\"=dword:ffffffff" },
        { "Big", RegValue.Qword(0x0102030405060708), "\"Big\"=hex(b):08,07,06,05,04,03,02,01" },
        { "Path", RegValue.String(@"C:\Tools\""x"""), @"""Path""=""C:\\Tools\\\""x\""""" },
        { "Empty", RegValue.String(""), "\"Empty\"=\"\"" },
        { "", RegValue.String("on"), "@=\"on\"" },
        { "Expand", RegValue.ExpandString("%A%"), "\"Expand\"=hex(2):25,00,41,00,25,00,00,00" },
        { "Multi", RegValue.MultiString(["a", "bc"]), "\"Multi\"=hex(7):61,00,00,00,62,00,63,00,00,00,00,00" },
        { "NoLines", RegValue.MultiString([]), "\"NoLines\"=hex(7):00,00" },
        { "Mask", RegValue.Binary(Convert.FromHexString("9E1E0780")), "\"Mask\"=hex:9e,1e,07,80" },
        { "Nothing", RegValue.Binary([]), "\"Nothing\"=hex:" },
        // Quotes can't hold a line break: the string's bytes instead, as REG_SZ (type 1).
        { "Lines", RegValue.String("a\r\nb"), "\"Lines\"=hex(1):61,00,0d,00,0a,00,62,00,00,00" },
        { "Gone", null, "\"Gone\"=-" },
        { @"a""b\c", null, @"""a\""b\\c""=-" },
    };

    [Theory]
    [MemberData(nameof(Values))]
    public void Each_value_type_is_written_as_Registry_Editor_writes_it_and_reads_back_the_same(string name, RegValue? value, string line)
    {
        Assert.Equal(line, RegFile.Value(name, value));

        var (readName, readValue) = Parse(line);
        Assert.Equal(name, readName);
        if (value is null)
            Assert.Null(readValue);
        else
            Assert.True(value.SameAs(readValue!), $"{line} reads back as {readValue?.Display()}");
    }

    [Fact]
    public void Keys_are_named_by_their_hive()
    {
        Assert.Equal(@"[HKEY_LOCAL_MACHINE\SOFTWARE\Zeroframe]", RegFile.Key(RegFile.KeyPath(RegHive.HKLM, @"SOFTWARE\Zeroframe")));
        Assert.Equal(@"HKEY_CURRENT_USER\Control Panel\Desktop", RegFile.KeyPath(RegHive.HKCU, @"Control Panel\Desktop"));
        Assert.Equal(@"HKEY_USERS\S-1-5-18\Software", RegFile.KeyPath(RegHive.HKU, @"S-1-5-18\Software"));
        // Where the file asks for the Default user's profile to be loaded before an import.
        Assert.Equal($@"HKEY_USERS\{RegistryBackup.DefaultUserMount}\Control Panel\Desktop", RegFile.KeyPath(RegHive.DefaultUser, @"Control Panel\Desktop"));
        Assert.Equal("ZeroframeDefaultUser", RegistryBackup.DefaultUserMount);
        // UTF-16 little-endian with its byte order mark, as Registry Editor's export.
        Assert.Equal([0xFF, 0xFE, (byte)'A', 0x00, (byte)'\r', 0x00, (byte)'\n', 0x00], RegFile.Encode("A\r\n"));
    }

    // ---- What a batch writes

    [Fact]
    public void A_registry_tweaks_batch_writes_its_prior_value_before_its_first_change()
    {
        _fake.Registry.Set(RegHive.HKLM, DataCollection, "AllowTelemetry", RegValue.Dword(3));

        var id = Engine().Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))], new ApplyOptions()).BatchId!;

        Assert.True(_fake.Registry.Get(RegHive.HKLM, DataCollection, "AllowTelemetry")!.SameAs(RegValue.Dword(0)));
        var file = Assert.Single(_fake.Backups.Folders[id].Files);
        Assert.Equal(RegistryBackup.FileName, file.Key);
        Assert.Equal([0xFF, 0xFE], file.Value[..2]);
        var text = _fake.Backups.Text(id);
        Assert.StartsWith($"{RegFile.Version}{NewLine}{NewLine}; Zeroframe batch {id}", text, StringComparison.Ordinal);
        Assert.Contains($"{NewLine}; test.telemetry: Title of test.telemetry{NewLine}[{Hklm}\\{DataCollection}]{NewLine}\"AllowTelemetry\"=dword:00000003{NewLine}",
            text, StringComparison.Ordinal);
        Assert.Contains("; Zeroframe never imports this file", text, StringComparison.Ordinal);
        // Microsoft's article: a blank line at the bottom.
        Assert.EndsWith($"{NewLine}{NewLine}", text, StringComparison.Ordinal);
        Assert.Equal(FakeRegistryBackups.PathOf(id), Engine().BackupFolder(id));
    }

    [Fact]
    public void An_absent_value_is_written_as_a_deletion()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);

        var id = Engine().Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))], new ApplyOptions()).BatchId!;

        Assert.Contains($"[{Hklm}\\{DataCollection}]{NewLine}\"AllowTelemetry\"=-{NewLine}", _fake.Backups.Text(id), StringComparison.Ordinal);
    }

    [Fact]
    public void A_value_in_a_key_the_change_makes_is_deleted_alone_and_each_key_made_is_noted_never_deleted()
    {
        // SOFTWARE\Policies\Microsoft exists; Windows below it doesn't.
        var id = Engine().Apply([
            Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0), Set(RegHive.HKLM, DataCollection, "MaxTelemetryAllowed", 0)),
            Tweak("test.feeds", Set(RegHive.HKLM, @"SOFTWARE\Policies\Microsoft\Windows\Windows Feeds", "EnableFeeds", 0)),
        ], new ApplyOptions()).BatchId!;

        var text = _fake.Backups.Text(id);
        const string windows = $@"{Hklm}\SOFTWARE\Policies\Microsoft\Windows";
        // An import deletes only the values the batch made; a key someone filled since stays, for the user to judge.
        Assert.Contains(string.Join(NewLine, "; test.telemetry: Title of test.telemetry", Created(windows), Created($@"{Hklm}\{DataCollection}"),
            $@"[{Hklm}\{DataCollection}]", "\"AllowTelemetry\"=-", "\"MaxTelemetryAllowed\"=-", ""), text, StringComparison.Ordinal);
        Assert.Contains(string.Join(NewLine, "; test.feeds: Title of test.feeds", Created($@"{windows}\Windows Feeds"), $@"[{windows}\Windows Feeds]",
            "\"EnableFeeds\"=-", ""), text, StringComparison.Ordinal);
        Assert.Single(text.Split(NewLine), line => line == Created(windows));
        AssertDeletesNoKey(text);
        Assert.Contains("; \"name\"=- deletes a value that wasn't there. The file deletes no key: one Zeroframe created that is still there is named",
            text, StringComparison.Ordinal);
    }

    private static string Created(string key) => $"; Zeroframe created {key}; delete it by hand if nothing else uses it.";

    private static void AssertDeletesNoKey(string text) =>
        Assert.DoesNotContain(text.Split(NewLine), line => line.StartsWith("[-", StringComparison.Ordinal));

    [Fact]
    public void The_folder_is_made_with_SecureDirectorys_descriptor_for_SYSTEM_and_Administrators_only()
    {
        var id = Engine().Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))], new ApplyOptions()).BatchId!;

        var security = _fake.Backups.Folders[id].Security;
        var system = new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null);
        var administrators = new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null);
        Assert.Equal(administrators, security.Owner);
        Assert.True(security.ControlFlags.HasFlag(ControlFlags.DiscretionaryAclProtected));
        Assert.Equal([system, administrators], security.DiscretionaryAcl!.Cast<CommonAce>()
            .Select(ace => ace.SecurityIdentifier).Order().ToArray());
        Assert.All(security.DiscretionaryAcl!.Cast<CommonAce>(), ace => Assert.Equal(AceQualifier.AccessAllowed, ace.AceQualifier));
        Assert.True(SecureFile.IsProtected(security));
        // The Windows adapter's descriptor is SecureDirectory's for folders nothing unelevated reads.
        Assert.Equal(SecureDirectory.PackageSecurity().GetSecurityDescriptorBinaryForm(), WindowsRegistryBackups.Security().GetSecurityDescriptorBinaryForm());
    }

    [Fact]
    public void Game_session_and_pause_test_batches_write_no_backup()
    {
        var noRestorePoint = new ApplyOptions { CreateRestorePoint = false };

        var session = Engine().Apply([Tweak("session.valorant.test", Set(RegHive.HKLM, DataCollection, "Session", 1))],
            noRestorePoint with { Kind = BatchKind.Session, SessionId = "s1" });
        var probe = Engine().Apply([Tweak("session.probe.test", Set(RegHive.HKLM, DataCollection, "Probe", 1))], noRestorePoint with { Kind = BatchKind.Probe });

        Assert.NotNull(session.BatchId);
        Assert.NotNull(probe.BatchId);
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void Without_admin_or_with_nothing_in_the_registry_to_change_no_backup_is_written()
    {
        Engine(_fake.Context with { IsElevated = false }).Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))],
            new ApplyOptions());
        _fake.Tasks.Enabled[@"\Microsoft\Windows\Test"] = true;
        Engine().Apply([Tweak("test.task", new ScheduledTaskOp { Path = @"\Microsoft\Windows\Test", Enabled = false })], new ApplyOptions());

        Assert.True(_fake.Registry.Get(RegHive.HKLM, DataCollection, "AllowTelemetry")!.SameAs(RegValue.Dword(0)));
        Assert.False(_fake.Tasks.Enabled[@"\Microsoft\Windows\Test"]);
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void A_run_that_stops_at_the_restore_point_writes_no_backup()
    {
        _fake.RestorePoints.Failure = "System Protection is off";

        var result = Engine().Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))], new ApplyOptions());

        Assert.True(result.Aborted);
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void A_backup_that_cant_be_written_doesnt_stop_the_run_and_says_why()
    {
        _fake.Backups.Failure = new IOException("There is not enough space on the disk.");
        var log = new List<string>();

        var result = Engine().Apply([Tweak("test.telemetry", Set(RegHive.HKLM, DataCollection, "AllowTelemetry", 0))], new ApplyOptions(), log.Add);

        Assert.Equal(1, Assert.Single(result.Tweaks).Changed);
        Assert.Contains("Couldn't write the registry backup, so this run has none: There is not enough space on the disk. Undo works from the undo history as usual.",
            log);
        Assert.Null(Engine().BackupFolder(result.BatchId!));
        // A write that fails partway leaves neither the file nor its folder.
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void A_full_undo_removes_the_folder_and_only_the_file_Zeroframe_wrote()
    {
        var engine = Engine();
        var tweaks = new[]
        {
            Tweak("test.a", Set(RegHive.HKLM, DataCollection, "A", 1)),
            Tweak("test.b", Set(RegHive.HKLM, DataCollection, "B", 1)),
        };
        var log = new List<string>();
        var first = engine.Apply(tweaks, new ApplyOptions(), log.Add).BatchId!;
        Assert.Contains($"Registry backup: {FakeRegistryBackups.PathOf(first)}", log);

        engine.Revert(Journal.Load(first)!, new HashSet<string>(["test.a"], StringComparer.Ordinal));
        Assert.Equal(FakeRegistryBackups.PathOf(first), engine.BackupFolder(first));
        engine.Revert(Journal.Load(first)!);
        Assert.Null(engine.BackupFolder(first));

        // Something someone else put in the folder stays, and the folder with it, but it is no backup.
        var second = engine.Apply(tweaks, new ApplyOptions()).BatchId!;
        _fake.Backups.Folders[second].Files["notes.txt"] = [1];
        engine.Revert(Journal.Load(second)!);
        Assert.Equal(["notes.txt"], _fake.Backups.Folders[second].Files.Keys);
        Assert.Null(engine.BackupFolder(second));

        // What a write that died left, as after a power cut: no backup to show, and a full undo deletes it.
        var third = engine.Apply(tweaks, new ApplyOptions()).BatchId!;
        var files = _fake.Backups.Folders[third].Files;
        files[RegistryBackup.FileName + WindowsRegistryBackups.PartialSuffix] = files[RegistryBackup.FileName][..4];
        files.Remove(RegistryBackup.FileName);
        Assert.Null(engine.BackupFolder(third));
        engine.Revert(Journal.Load(third)!);
        Assert.False(_fake.Backups.Folders.ContainsKey(third));
    }

    [Fact]
    public void A_run_whose_every_change_was_rolled_back_keeps_no_backup()
    {
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";
        var tweak = Tweak("test.both", Set(RegHive.HKLM, DataCollection, "A", 1), Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1));

        var result = Engine().Apply([tweak], new ApplyOptions());

        Assert.NotNull(Assert.Single(result.Tweaks).Error);
        Assert.Null(_fake.Registry.Get(RegHive.HKLM, DataCollection, "A"));
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void The_Default_users_values_are_written_where_the_file_says_to_load_its_profile()
    {
        var user = Tweak("test.user", Set(RegHive.HKCU, @"Software\Test", "V", 1)) with { Scope = TweakScope.User };
        _fake.Registry.CreateKey(RegHive.HKCU, "Software");
        _fake.Registry.Set(RegHive.DefaultUser, @"Software\Test", "V", RegValue.Dword(7));

        var id = Engine().Apply([user], new ApplyOptions { NewUsers = true }).BatchId!;

        var text = _fake.Backups.Text(id);
        Assert.Contains(string.Join(NewLine, Created(@"HKEY_CURRENT_USER\Software\Test"), @"[HKEY_CURRENT_USER\Software\Test]", "\"V\"=-", ""), text,
            StringComparison.Ordinal);
        Assert.Contains($"[HKEY_USERS\\ZeroframeDefaultUser\\Software\\Test]{NewLine}\"V\"=dword:00000007{NewLine}", text, StringComparison.Ordinal);
        Assert.Contains(@"reg load HKU\ZeroframeDefaultUser", text, StringComparison.Ordinal);
        Assert.Contains(@"reg unload HKU\ZeroframeDefaultUser", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_key_at_the_top_of_a_hive_is_never_deleted()
    {
        var text = RegistryBackup.Text("20261119-120000-1a2b3c4d",
            [Pending(Tweak("test.top", Set(RegHive.HKU, @"S-1-5-20\Software\Test", "V", 1)))], _fake.Context)!;

        Assert.Contains(@"; Not in this file: HKEY_USERS\S-1-5-20\Software\Test ""V"": HKEY_USERS\S-1-5-20 isn't there, and a key at the top of a hive is never deleted.",
            text, StringComparison.Ordinal);
        Assert.DoesNotContain(text.Split(NewLine), line => line.StartsWith('['));
    }

    [Fact]
    public void The_Default_users_values_are_left_out_with_a_note_when_its_profile_cant_be_loaded()
    {
        _fake.Registry.DefaultUserLocked = true;

        var text = RegistryBackup.Text("20261119-120000-1a2b3c4d",
            [Pending(Tweak("test.both", Set(RegHive.HKLM, DataCollection, "A", 1), Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1)))], _fake.Context)!;

        Assert.Contains(string.Join(NewLine, Created($@"{Hklm}\SOFTWARE\Policies\Microsoft\Windows"), Created($@"{Hklm}\{DataCollection}"),
            $@"[{Hklm}\{DataCollection}]", "\"A\"=-", ""), text, StringComparison.Ordinal);
        AssertDeletesNoKey(text);
        Assert.Contains(@"; Not in this file: the Default user's Control Panel\Desktop ""B"": its profile couldn't be loaded (Loading the Default user's profile needs admin).",
            text, StringComparison.Ordinal);
        Assert.DoesNotContain(@"[HKEY_USERS", text, StringComparison.Ordinal);
        Assert.DoesNotContain("reg load", text, StringComparison.Ordinal);
    }

    [Fact]
    public void Every_kind_of_registry_change_writes_the_values_it_touches()
    {
        const string services = @"SYSTEM\CurrentControlSet\Services";
        _fake.Registry.Set(RegHive.HKLM, SettingsPageVisibilityHandler.KeyPath, SettingsPageVisibilityHandler.ValueName, RegValue.String("hide:about"));
        _fake.Registry.Set(RegHive.HKCU, DirectXGlobalSettingHandler.KeyPath, DirectXGlobalSettingHandler.ValueName, RegValue.String("VRROptimizeEnable=0;"));
        _fake.Registry.Set(RegHive.HKCU, @"Control Panel\Desktop", "UserPreferencesMask", RegValue.Binary(Convert.FromHexString("9E1E078012000000")));
        _fake.Registry.Set(RegHive.HKLM, $@"{services}\DiagTrack", "Start", RegValue.Dword(2));
        _fake.Registry.Set(RegHive.HKLM, $@"{services}\Fax", "Start", RegValue.Dword(3));
        _fake.Registry.CreateKey(RegHive.HKLM, UpdatePauseHandler.PolicyKey);
        _fake.Registry.Set(RegHive.HKLM, UpdatePauseHandler.PolicyKey, UpdatePauseHandler.FeatureValue, RegValue.String("2026-11-01"));
        _fake.Services.State["DiagTrack"] = new ServiceState(ServiceStart.Automatic, Running: true);
        _fake.Services.State["Fax"] = new ServiceState(ServiceStart.Manual, Running: false);
        _fake.Services.State["Unread"] = new ServiceState(ServiceStart.Automatic, Running: false);
        // Switched: one with only its hardware key, one with Interrupt Management, one with the properties key but no value.
        _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi, keys: MsiKeys.InterruptManagement);
        _fake.PciDevices.Add("USB", 0x0C03, PciInterruptSupport.Msi, keys: MsiKeys.Properties);
        // Left alone: a driver set MSISupported, and storage.
        _fake.PciDevices.Add("Audio", 0x0403, PciInterruptSupport.Msi, msiSupported: 0, keys: MsiKeys.Properties);
        _fake.PciDevices.Add("NVMe", 0x0108, PciInterruptSupport.Msi);

        var text = RegistryBackup.Text("20261119-120000-1a2b3c4d", [
            Pending(Tweak("test.settings", new SettingsPageVisibilityOp { Token = "privacy" })),
            Pending(Tweak("test.directx", new DirectXGlobalSettingOp { Name = "SwapEffectUpgradeEnable", Value = "1" })),
            Pending(Tweak("test.flags", new RegistryFlagsOp { Hive = RegHive.HKCU, Path = @"Control Panel\Desktop", Name = "UserPreferencesMask", Clear = 0x200 })),
            Pending(Tweak("test.services", new ServiceOp { Name = "DiagTrack", Start = ServiceStart.Disabled },
                new ServiceOp { Name = "Fax", Start = ServiceStart.AutomaticDelayed }, new ServiceOp { Name = "Unread", Start = ServiceStart.Manual })),
            Pending(Tweak("test.msi", new MsiModeOp())),
            Pending(Tweak("test.pause", new UpdatePauseOp())),
        ], _fake.Context)!;

        string Block(string key, params string[] values) => string.Join(NewLine, [$"[{key}]", .. values]) + NewLine;
        Assert.Contains(Block($@"{Hklm}\{SettingsPageVisibilityHandler.KeyPath}", "\"SettingsPageVisibility\"=\"hide:about\""), text, StringComparison.Ordinal);
        Assert.Contains(Block($@"HKEY_CURRENT_USER\{DirectXGlobalSettingHandler.KeyPath}", "\"DirectXUserGlobalSettings\"=\"VRROptimizeEnable=0;\""), text, StringComparison.Ordinal);
        Assert.Contains(Block(@"HKEY_CURRENT_USER\Control Panel\Desktop", "\"UserPreferencesMask\"=hex:9e,1e,07,80,12,00,00,00"), text, StringComparison.Ordinal);
        Assert.Contains(Block($@"{Hklm}\{services}\DiagTrack", "\"Start\"=dword:00000002"), text, StringComparison.Ordinal);
        // An automatic start type is also whether it is delayed.
        Assert.Contains(Block($@"{Hklm}\{services}\Fax", "\"Start\"=dword:00000003", "\"DelayedAutostart\"=-"), text, StringComparison.Ordinal);
        // A start type that can't be read is never written as absent: an import would delete it.
        Assert.Contains($@"; Not in this file: {Hklm}\{services}\Unread ""Start"", which couldn't be read.", text, StringComparison.Ordinal);
        Assert.DoesNotContain("Unread]", text, StringComparison.Ordinal);
        const string enumKey = @"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\PCI";
        // The keys the switch makes are noted, never deleted: an import deletes only MSISupported.
        Assert.Contains(string.Join(NewLine, Created($@"{enumKey}\VEN_GPU\1\Device Parameters\Interrupt Management"),
            Created($@"{enumKey}\VEN_GPU\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties"),
            Block($@"{enumKey}\VEN_GPU\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties", "\"MSISupported\"=-")),
            text, StringComparison.Ordinal);
        Assert.Contains(string.Join(NewLine, Created($@"{enumKey}\VEN_NIC\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties"),
            Block($@"{enumKey}\VEN_NIC\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties", "\"MSISupported\"=-")),
            text, StringComparison.Ordinal);
        AssertDeletesNoKey(text);
        Assert.Contains(Block($@"{enumKey}\VEN_USB\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties", "\"MSISupported\"=-"), text, StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_Audio", text, StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_NVMe", text, StringComparison.Ordinal);
        // The pause writes only a date that isn't there: one that is stays as it is, and out of the file.
        Assert.Contains(Block($@"{Hklm}\{UpdatePauseHandler.PolicyKey}", "\"PauseQualityUpdatesStartTime\"=-"), text, StringComparison.Ordinal);
        Assert.DoesNotContain("PauseFeatureUpdatesStartTime", text, StringComparison.Ordinal);
        // What an import can't do that undo does.
        Assert.Contains("; What a .reg file can't hold", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_OneDrive_uninstall_writes_the_Run_and_RunOnce_values_it_deletes()
    {
        const string setup = @"C:\Windows\System32\OneDriveSetup.exe /thfirstsetup";
        // Not installed, but waiting to install at the next sign-in: the run only deletes registry values.
        _fake.Registry.Set(RegHive.HKCU, OneDriveHandler.RunKey, OneDriveHandler.SetupValue, RegValue.String(setup));
        _fake.Registry.CreateKey(RegHive.HKCU, OneDriveHandler.RunOnceKey);

        var id = Engine().Apply([Tweak("test.onedrive", new OneDriveUninstallOp()) with { Scope = TweakScope.User }], new ApplyOptions()).BatchId!;

        Assert.Null(_fake.Registry.Get(RegHive.HKCU, OneDriveHandler.RunKey, OneDriveHandler.SetupValue));
        var text = _fake.Backups.Text(id);
        Assert.Contains($@"[HKEY_CURRENT_USER\{OneDriveHandler.RunKey}]{NewLine}""OneDriveSetup""=""C:\\Windows\\System32\\OneDriveSetup.exe /thfirstsetup""{NewLine}",
            text, StringComparison.Ordinal);
        // RunOnce has no OneDriveSetup: the run doesn't touch it, so the file has nothing an import would delete there.
        Assert.DoesNotContain("RunOnce", text, StringComparison.Ordinal);

        // A deletion makes no key: a RunOnce key that isn't there gets no line, never its deletion.
        var fresh = new FakePlatform();
        fresh.Registry.Set(RegHive.HKCU, OneDriveHandler.RunKey, OneDriveHandler.SetupValue, RegValue.String(setup));
        var only = RegistryBackup.Text("20261119-120000-1a2b3c4d", [Pending(Tweak("test.onedrive", new OneDriveUninstallOp()))], fresh.Context)!;
        Assert.DoesNotContain("RunOnce", only, StringComparison.Ordinal);
        Assert.Contains("\"OneDriveSetup\"=\"", only, StringComparison.Ordinal);

        // A later change of the batch that sets the value does write its absence, under its own heading.
        fresh.Registry.CreateKey(RegHive.HKCU, OneDriveHandler.RunOnceKey);
        var setsIt = new RegistryOp
        {
            Hive = RegHive.HKCU, Path = OneDriveHandler.RunOnceKey, Name = OneDriveHandler.SetupValue, Type = RegKind.String,
            Value = JsonSerializer.SerializeToElement("x"),
        };
        var both = RegistryBackup.Text("20261119-120000-1a2b3c4d",
            [Pending(Tweak("test.onedrive", new OneDriveUninstallOp())), Pending(Tweak("test.runonce", setsIt))], fresh.Context)!;
        Assert.Contains($@"; test.runonce: Title of test.runonce{NewLine}[HKEY_CURRENT_USER\{OneDriveHandler.RunOnceKey}]{NewLine}""OneDriveSetup""=-{NewLine}",
            both, StringComparison.Ordinal);
    }

    [Fact]
    public void An_app_removal_notes_each_Deprovisioned_marker_it_makes_and_deletes_none()
    {
        _fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.BingNews"));
        _fake.Appx.Provisioned.Add(FakeAppx.Provisioning("Microsoft.BingNews"));
        _fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.ZuneMusic"));
        // An earlier removal's marker, which this run leaves as it is.
        _fake.Registry.CreateKey(RegHive.HKLM, AppxRemoveHandler.MarkerKey("Microsoft.ZuneMusic_8wekyb3d8bbwe"));

        var id = Engine().Apply([
            Tweak("test.news", new AppxRemoveOp { Name = "Microsoft.BingNews" }),
            Tweak("test.music", new AppxRemoveOp { Name = "Microsoft.ZuneMusic" }),
        ], new ApplyOptions()).BatchId!;

        var text = _fake.Backups.Text(id);
        // A marker holds no value: the file only names it, and an import leaves every marker as it is.
        Assert.Contains(string.Join(NewLine, "; test.news: Title of test.news", Created($@"{Hklm}\{AppxRemoveHandler.MarkerKey("Microsoft.BingNews_8wekyb3d8bbwe")}"), ""),
            text, StringComparison.Ordinal);
        Assert.DoesNotContain(text.Split(NewLine), line => line.StartsWith('['));
        Assert.DoesNotContain("ZuneMusic", text, StringComparison.Ordinal);
    }

    [Fact]
    public void An_app_removal_notes_every_key_it_makes_and_never_one_at_the_top_of_a_hive()
    {
        // AppxAllUserStore is there, Deprovisioned isn't: the removal makes both it and each marker under it.
        _fake.Registry.CreateKey(RegHive.HKLM, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore");
        _fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.BingNews"));
        _fake.Appx.Installed.Add(FakeAppx.Package("Microsoft.ZuneMusic"));

        var id = Engine().Apply([
            Tweak("test.news", new AppxRemoveOp { Name = "Microsoft.BingNews" }),
            Tweak("test.music", new AppxRemoveOp { Name = "Microsoft.ZuneMusic" }),
        ], new ApplyOptions()).BatchId!;

        var text = _fake.Backups.Text(id);
        Assert.Contains(string.Join(NewLine, "; test.news: Title of test.news", Created($@"{Hklm}\{AppxRemoveHandler.DeprovisionedRoot}"),
            Created($@"{Hklm}\{AppxRemoveHandler.MarkerKey("Microsoft.BingNews_8wekyb3d8bbwe")}"), ""), text, StringComparison.Ordinal);
        Assert.Contains(string.Join(NewLine, "; test.music: Title of test.music", Created($@"{Hklm}\{AppxRemoveHandler.MarkerKey("Microsoft.ZuneMusic_8wekyb3d8bbwe")}"), ""),
            text, StringComparison.Ordinal);
        Assert.Single(text.Split(NewLine), line => line == Created($@"{Hklm}\{AppxRemoveHandler.DeprovisionedRoot}"));
        Assert.DoesNotContain(text.Split(NewLine), line => line.StartsWith('['));

        // A registry that reads as having no SOFTWARE gets a note, never one that names a key at the top of the hive as Zeroframe's.
        var empty = new FakePlatform();
        empty.Appx.Installed.Add(FakeAppx.Package("Microsoft.BingNews"));
        var note = RegistryBackup.Text("20261119-120000-1a2b3c4d", [Pending(Tweak("test.news", new AppxRemoveOp { Name = "Microsoft.BingNews" }))], empty.Context)!;
        Assert.Contains($@"; Not in this file: {Hklm}\{AppxRemoveHandler.MarkerKey("Microsoft.BingNews_8wekyb3d8bbwe")}: {Hklm}\SOFTWARE isn't there, and a key at the top of a hive is never deleted.",
            note, StringComparison.Ordinal);
        Assert.DoesNotContain(note.Split(NewLine), line => line.StartsWith('[') || line.StartsWith("; Zeroframe created", StringComparison.Ordinal));
    }

    [Fact]
    public void A_service_whose_start_type_is_already_the_ops_writes_no_start_type()
    {
        const string services = @"SYSTEM\CurrentControlSet\Services";
        // Pending only because each must stop: Apply stops them and writes no start type (Disabled counts as Manual).
        _fake.Services.State["Spooler"] = new ServiceState(ServiceStart.Manual, Running: true);
        _fake.Services.State["Fax"] = new ServiceState(ServiceStart.Disabled, Running: true);
        _fake.Registry.Set(RegHive.HKLM, $@"{services}\Spooler", "Start", RegValue.Dword(3));
        _fake.Registry.Set(RegHive.HKLM, $@"{services}\Fax", "Start", RegValue.Dword(4));
        var stops = Tweak("test.stops", new ServiceOp { Name = "Spooler", Start = ServiceStart.Manual, Stop = true },
            new ServiceOp { Name = "Fax", Start = ServiceStart.Manual, Stop = true });

        Assert.Null(RegistryBackup.Text("20261119-120000-1a2b3c4d", [Pending(stops)], _fake.Context));
        var result = Engine().Apply([stops], new ApplyOptions());

        Assert.Equal(2, Assert.Single(result.Tweaks).Changed);
        Assert.False(_fake.Services.State["Spooler"].Running);
        Assert.Equal(0, _fake.Services.SetStartCalls);
        Assert.Empty(_fake.Backups.Folders);
    }

    [Fact]
    public void The_file_appears_only_when_the_run_is_over_and_a_run_that_dies_leaves_none()
    {
        Tweak[] tweaks = [Tweak("test.a", Set(RegHive.HKLM, DataCollection, "A", 1)), Tweak("test.b", Set(RegHive.HKLM, DataCollection, "B", 1))];
        var folders = new List<int>();

        // The engine logs each change just before it makes it.
        var id = Engine().Apply(tweaks, new ApplyOptions(), line =>
        {
            if (line.StartsWith("  ", StringComparison.Ordinal))
                folders.Add(_fake.Backups.Folders.Count);
        }).BatchId!;

        Assert.Equal([0, 0], folders);
        Assert.Equal(FakeRegistryBackups.PathOf(id), Engine().BackupFolder(id));

        // A run that dies between changes (here its journal) leaves no file: the journal and the restore point cover it.
        Engine().Revert(Journal.Load(id)!);
        Assert.Empty(_fake.Backups.Folders);
        var dying = new TweakEngine(_fake.Context, new DyingJournal(Journal));
        Assert.Throws<IOException>(() => dying.Apply(tweaks, new ApplyOptions()));
        Assert.Empty(_fake.Backups.Folders);
    }

    /// <summary>A journal whose disk goes away when the run journals its second change.</summary>
    private sealed class DyingJournal(IJournalStore journal) : IJournalStore
    {
        public void CreateBatch(JournalBatch batch) => journal.CreateBatch(batch);

        public void SaveEntry(string batchId, JournalEntry entry)
        {
            if (entry.Seq == 1)
                throw new IOException("The disk is gone.");
            journal.SaveEntry(batchId, entry);
        }

        public JournalBatch? Load(string id) => journal.Load(id);

        public IReadOnlyList<BatchSummary> List() => journal.List();
    }

    [Fact]
    public void A_write_whose_undo_failed_stays_in_and_a_target_never_written_is_left_out()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);
        // The switch sets the GPU, then Windows refuses the NIC and from then on the GPU too: the rollback can't put it back.
        _fake.PciDevices.Locked.Add(nic.InstanceId);
        _fake.PciDevices.Setting = id =>
        {
            if (id == nic.InstanceId)
                _fake.PciDevices.Locked.Add(gpu.InstanceId);
        };

        var result = Engine().Apply([Tweak("test.made", Set(RegHive.HKLM, DataCollection, "Made", 1)), Tweak("test.msi", new MsiModeOp())], new ApplyOptions());

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(result.BatchId!)!.Entries.Single(e => e.TweakId == "test.msi").Status);
        Assert.Equal(1u, _fake.PciDevices.Get(gpu.InstanceId).MsiSupported);
        var text = _fake.Backups.Text(result.BatchId!);
        Assert.Contains($@"[{Hklm}\{DataCollection}]{NewLine}""Made""=-{NewLine}", text, StringComparison.Ordinal);
        // The GPU's 1 is still in effect, so its absence is in the file; the NIC was never written, so nothing of it is.
        Assert.Contains($@"\VEN_GPU\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties]{NewLine}""MSISupported""=-{NewLine}", text,
            StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_NIC", text, StringComparison.Ordinal);
        Assert.Contains("; Each value Zeroframe wrote and hasn't put back is here, also when its change failed partway or its undo failed;", text,
            StringComparison.Ordinal);
    }

    [Fact]
    public void A_target_the_change_left_alone_when_it_ran_is_left_out()
    {
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);

        // Between the backup's read and the switch, the NIC's driver is updated and sets MSISupported=0: the switch leaves it.
        var id = Engine().Apply([Tweak("test.msi", new MsiModeOp())], new ApplyOptions(), line =>
        {
            if (line.StartsWith("  ", StringComparison.Ordinal))
                _fake.PciDevices.InstallDriver(nic.InstanceId, "netdriver.inf 2.0", DateTimeOffset.UtcNow, msiSupported: 0);
        }).BatchId!;

        Assert.Equal(1u, _fake.PciDevices.Get(gpu.InstanceId).MsiSupported);
        Assert.Equal(0u, _fake.PciDevices.Get(nic.InstanceId).MsiSupported);
        var text = _fake.Backups.Text(id);
        Assert.Contains("VEN_GPU", text, StringComparison.Ordinal);
        // An import would delete the driver's 0.
        Assert.DoesNotContain("VEN_NIC", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_rollback_that_puts_back_some_targets_leaves_only_the_others()
    {
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);
        var usb = _fake.PciDevices.Add("USB", 0x0C03, PciInterruptSupport.Msi);
        // The switch sets the GPU and the NIC, then Windows refuses USB and from then on the NIC: the rollback puts back the
        // GPU and stops at the NIC.
        _fake.PciDevices.Locked.Add(usb.InstanceId);
        _fake.PciDevices.Setting = id =>
        {
            if (id == usb.InstanceId)
                _fake.PciDevices.Locked.Add(nic.InstanceId);
        };

        var result = Engine().Apply([Tweak("test.msi", new MsiModeOp())], new ApplyOptions());

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(result.BatchId!)!.Entries.Single().Status);
        Assert.Null(_fake.PciDevices.Get(gpu.InstanceId).MsiSupported);
        Assert.Equal(1u, _fake.PciDevices.Get(nic.InstanceId).MsiSupported);
        var text = _fake.Backups.Text(result.BatchId!);
        Assert.Contains("VEN_NIC", text, StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_GPU", text, StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_USB", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_value_the_rollback_removed_is_left_out_and_the_keys_it_couldnt_delete_stay_noted()
    {
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);
        // The switch sets the GPU and Windows refuses the NIC; the rollback deletes the GPU's value, then Windows refuses to
        // delete the keys the switch made.
        _fake.PciDevices.Locked.Add(nic.InstanceId);
        _fake.PciDevices.Pruning = id => _fake.PciDevices.Locked.Add(id);

        var result = Engine().Apply([Tweak("test.msi", new MsiModeOp())], new ApplyOptions());

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(result.BatchId!)!.Entries.Single().Status);
        Assert.Null(_fake.PciDevices.Get(gpu.InstanceId).MsiSupported);
        var text = _fake.Backups.Text(result.BatchId!);
        // The value is gone: an import has nothing of it to put back.
        Assert.DoesNotContain("MSISupported", text, StringComparison.Ordinal);
        var management = $@"{Hklm}\SYSTEM\CurrentControlSet\Enum\{gpu.InstanceId}\Device Parameters\Interrupt Management";
        Assert.Contains($"; Zeroframe created {management}; delete it by hand if nothing else uses it.", text, StringComparison.Ordinal);
        Assert.Contains($@"; Zeroframe created {management}\MessageSignaledInterruptProperties; delete it by hand if nothing else uses it.", text,
            StringComparison.Ordinal);
        Assert.DoesNotContain("VEN_NIC", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_value_the_rollback_deleted_is_left_out_and_the_key_it_couldnt_delete_stays_noted()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";
        _fake.Registry.Undeletable.Add($@"{DataCollection}\New");
        // Fails at its second change; the rollback deletes the value the first one made, then can't delete its key.
        var tweak = Tweak("test.new", Set(RegHive.HKLM, $@"{DataCollection}\New", "Made", 1), Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1));

        var id = Engine().Apply([tweak], new ApplyOptions()).BatchId!;

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(id)!.Entries.Single(e => e.OpIndex == 0).Status);
        Assert.Null(_fake.Registry.Get(RegHive.HKLM, $@"{DataCollection}\New", "Made"));
        var text = _fake.Backups.Text(id);
        Assert.DoesNotContain("\"Made\"", text, StringComparison.Ordinal);
        Assert.Contains($@"; Zeroframe created {Hklm}\{DataCollection}\New; delete it by hand if nothing else uses it.", text, StringComparison.Ordinal);
    }

    private const string NicClass = "{4d36e972-e325-11ce-bfc1-08002be10318}";
    private const string NicKey = @"SYSTEM\CurrentControlSet\Control\Class\" + NicClass;
    private const string Unresolved = "; Undo can't put this back exactly; this file keeps it.";

    /// <summary>A marked block: the tweak's heading, the mark, the change and target it is for, then its lines.</summary>
    private static string Marked(string tweak, int op, string target, params string[] lines)
    {
        string[] block = [$"; {tweak}: Title of {tweak}", Unresolved, $"; Zeroframe change: {{\"Tweak\":\"{tweak}\",\"Op\":{op},\"Target\":\"{target}\"}}", .. lines, ""];
        return string.Join(NewLine, block);
    }

    /// <summary>Ethernet, whose *EEE is set to 1, and Ethernet 3, where it is unset and its driver's default, 1, applies.</summary>
    private void AddAdapters()
    {
        string[] valid = ["0", "1"];
        _fake.NetAdapters.Properties.AddRange([
            new NetAdapterProperty("Ethernet", "*EEE", "1", valid, DriverKey: $@"{NicClass}\0001"),
            new NetAdapterProperty("Ethernet 3", "*EEE", null, valid, Default: "1", DriverKey: $@"{NicClass}\0003"),
        ]);
        _fake.Registry.Set(RegHive.HKLM, $@"{NicKey}\0001", "*EEE", RegValue.String("1"));
        _fake.Registry.CreateKey(RegHive.HKLM, $@"{NicKey}\0003");
    }

    private static Tweak Eee(params Operation[] more) => Tweak("test.eee", [new NetAdapterPropertyOp { Keyword = "*EEE", Value = "0" }, .. more]);

    [Fact]
    public void A_rollback_that_writes_an_adapters_default_where_it_had_no_value_keeps_its_line()
    {
        AddAdapters();
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";

        // Fails at its second change: the rollback puts Ethernet's 1 back, and writes the driver's default where Ethernet 3
        // had no value.
        var id = Engine().Apply([Eee(Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1))], new ApplyOptions()).BatchId!;

        Assert.Equal("1", _fake.NetAdapters.Properties.Single(p => p.Adapter == "Ethernet 3").Value);
        var text = _fake.Backups.Text(id);
        // Not the absence it replaced: an import deletes it, and the driver's default applies again.
        Assert.Contains(Marked("test.eee", 0, "Ethernet 3", $@"[{Hklm}\{NicKey}\0003]", "\"*EEE\"=-"), text, StringComparison.Ordinal);
        Assert.DoesNotContain(@"\0001", text, StringComparison.Ordinal);
    }

    /// <summary>A batch with test.made applied and test.eee rolled back to the driver's default where Ethernet 3 had no value.</summary>
    private string AppliedAndRolledBack(TweakEngine engine)
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        AddAdapters();
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";
        return engine.Apply([Tweak("test.made", Set(RegHive.HKLM, DataCollection, "Made", 1)), Eee(Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1))],
            new ApplyOptions()).BatchId!;
    }

    /// <summary>Ethernet 3's block, marked: what a full undo keeps of the file.</summary>
    private static readonly string Ethernet3 = NewLine + NewLine + Marked("test.eee", 0, "Ethernet 3", $@"[{Hklm}\{NicKey}\0003]", "\"*EEE\"=-") + NewLine;

    [Fact]
    public void A_full_undo_keeps_only_what_a_rollback_left_of_the_file()
    {
        var engine = Engine();
        var id = AppliedAndRolledBack(engine);
        Assert.Contains("; test.made: Title of test.made", _fake.Backups.Text(id), StringComparison.Ordinal);

        // Undoes test.made; test.eee's rollback left nothing to undo, but the driver's default where Ethernet 3 had no value.
        var log = new List<string>();
        engine.Revert(Journal.Load(id)!, log: log.Add);

        Assert.DoesNotContain(Journal.Load(id)!.Entries, e => e.NeedsUndo);
        Assert.Null(_fake.Registry.Get(RegHive.HKLM, DataCollection, "Made"));
        Assert.Equal(FakeRegistryBackups.PathOf(id), engine.BackupFolder(id));
        var text = _fake.Backups.Text(id);
        Assert.StartsWith($"{RegFile.Version}{NewLine}{NewLine}; Zeroframe batch {id}: ", text, StringComparison.Ordinal);
        Assert.EndsWith(Ethernet3, text, StringComparison.Ordinal);
        // Put back by the undo: an import would overwrite a value made since.
        Assert.DoesNotContain("test.made", text, StringComparison.Ordinal);
        Assert.DoesNotContain("\"Made\"", text, StringComparison.Ordinal);
        Assert.Single(_fake.Backups.Folders[id].Files);
        Assert.Contains(log, line => line.Contains($"Kept the registry backup of batch {id}", StringComparison.Ordinal));
    }

    [Fact]
    public void A_full_undo_that_cant_cut_the_file_down_deletes_it()
    {
        var engine = Engine();
        var id = AppliedAndRolledBack(engine);
        _fake.Backups.ReplaceFailure = new IOException("There is not enough space on the disk.");

        var log = new List<string>();
        engine.Revert(Journal.Load(id)!, log: log.Add);

        // No file with lines an import mustn't apply stays.
        Assert.Null(engine.BackupFolder(id));
        Assert.False(_fake.Backups.Folders.ContainsKey(id));
        Assert.Contains(log, line => line.Contains($"Couldn't cut the registry backup of batch {id} down", StringComparison.Ordinal)
            && line.Contains("There is not enough space on the disk.", StringComparison.Ordinal));
    }

    [Fact]
    public void A_full_undo_keeps_the_file_when_it_writes_an_adapters_default_where_it_had_no_value()
    {
        AddAdapters();
        var engine = Engine();
        var id = engine.Apply([Eee()], new ApplyOptions()).BatchId!;
        // Undo puts Ethernet's 1 back; Ethernet 3's absence it can't, as Windows' adapter settings only set a value.
        Assert.Contains(string.Join(NewLine, "; test.eee: Title of test.eee", $@"[{Hklm}\{NicKey}\0001]", "\"*EEE\"=\"1\"") + Ethernet3,
            _fake.Backups.Text(id), StringComparison.Ordinal);

        engine.Revert(Journal.Load(id)!);

        Assert.Equal("1", _fake.NetAdapters.Properties.Single(p => p.Adapter == "Ethernet 3").Value);
        Assert.Equal(FakeRegistryBackups.PathOf(id), engine.BackupFolder(id));
        var text = _fake.Backups.Text(id);
        Assert.EndsWith(Ethernet3, text, StringComparison.Ordinal);
        Assert.DoesNotContain(@"\0001", text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_full_undo_removes_a_file_with_nothing_undo_cant_put_back()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        AddAdapters();
        _fake.NetAdapters.Properties.RemoveAll(p => p.Adapter == "Ethernet 3");
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";
        // Rolled back whole, so nothing of it is in the file.
        var failed = Tweak("test.failed", Set(RegHive.HKLM, DataCollection, "RolledBack", 1), Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1));
        var engine = Engine();
        var id = engine.Apply([Tweak("test.made", Set(RegHive.HKLM, DataCollection, "Made", 1)), Eee(), failed], new ApplyOptions()).BatchId!;
        var text = _fake.Backups.Text(id);
        Assert.Contains($@"[{Hklm}\{NicKey}\0001]", text, StringComparison.Ordinal);
        Assert.DoesNotContain(Unresolved, text, StringComparison.Ordinal);

        engine.Revert(Journal.Load(id)!);

        Assert.Null(engine.BackupFolder(id));
        Assert.False(_fake.Backups.Folders.ContainsKey(id));
    }

    [Fact]
    public void A_full_undo_keeps_each_adapter_whose_missing_value_undo_cant_put_back()
    {
        AddAdapters();
        _fake.NetAdapters.Properties.Add(new NetAdapterProperty("Ethernet 4", "*EEE", null, ["0", "1"], Default: "1", DriverKey: $@"{NicClass}\0004"));
        _fake.Registry.CreateKey(RegHive.HKLM, $@"{NicKey}\0004");
        var engine = Engine();
        var id = engine.Apply([Eee()], new ApplyOptions()).BatchId!;

        engine.Revert(Journal.Load(id)!);

        // Two blocks in a row, each in its adapter's key: each stands alone, marked.
        Assert.EndsWith(Ethernet3 + Marked("test.eee", 0, "Ethernet 4", $@"[{Hklm}\{NicKey}\0004]", "\"*EEE\"=-") + NewLine, _fake.Backups.Text(id),
            StringComparison.Ordinal);
    }

    /// <summary>A batch whose test.msi switched the GPU, then failed, and whose rollback Windows refused: marked in the file.</summary>
    private string MsiRollbackFailed(TweakEngine engine, params Tweak[] before)
    {
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);
        _fake.PciDevices.Locked.Add(nic.InstanceId);
        _fake.PciDevices.Setting = id =>
        {
            if (id == nic.InstanceId)
                _fake.PciDevices.Locked.Add(gpu.InstanceId);
        };
        var batch = engine.Apply([.. before, Tweak("test.msi", new MsiModeOp())], new ApplyOptions()).BatchId!;
        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(batch)!.Entries.Single(e => e.TweakId == "test.msi").Status);
        Assert.Contains($"{Unresolved}{NewLine}; Zeroframe change: {{\"Tweak\":\"test.msi\"", _fake.Backups.Text(batch), StringComparison.Ordinal);
        // Windows lets go: the next undo puts the GPU back.
        _fake.PciDevices.Locked.Clear();
        _fake.PciDevices.Setting = null;
        return batch;
    }

    [Fact]
    public void A_full_undo_that_puts_back_what_a_failed_rollback_left_takes_its_block_out()
    {
        var engine = Engine();
        var id = MsiRollbackFailed(engine);

        engine.Revert(Journal.Load(id)!);

        Assert.Null(_fake.PciDevices.Get(@"PCI\VEN_GPU\1").MsiSupported);
        // Nothing is left that undo couldn't put back: the file goes.
        Assert.Null(engine.BackupFolder(id));
        Assert.False(_fake.Backups.Folders.ContainsKey(id));
    }

    [Fact]
    public void An_undo_of_one_tweak_that_puts_back_what_a_failed_rollback_left_takes_its_block_out()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        var engine = Engine();
        var id = MsiRollbackFailed(engine, Tweak("test.made", Set(RegHive.HKLM, DataCollection, "Made", 1)));

        engine.Revert(Journal.Load(id)!, new HashSet<string>(["test.msi"], StringComparer.Ordinal));

        var text = _fake.Backups.Text(id);
        Assert.DoesNotContain("test.msi", text, StringComparison.Ordinal);
        Assert.Contains($@"[{Hklm}\{DataCollection}]{NewLine}""Made""=-{NewLine}", text, StringComparison.Ordinal);
        engine.Revert(Journal.Load(id)!);
        Assert.False(_fake.Backups.Folders.ContainsKey(id));
    }

    /// <summary>The kept file's note that Zeroframe created a device's MSI key, under the mark.</summary>
    private static string MsiKeyNote(string device) =>
        $@"; Zeroframe created {Hklm}\SYSTEM\CurrentControlSet\Enum\PCI\VEN_{device}\1\Device Parameters\Interrupt Management; delete it by hand if nothing else uses it.";

    [Fact]
    public void A_retry_that_puts_back_one_device_and_fails_on_the_next_takes_out_only_the_first()
    {
        var gpu = _fake.PciDevices.Add("GPU", 0x0300, PciInterruptSupport.Msi);
        var nic = _fake.PciDevices.Add("NIC", 0x0200, PciInterruptSupport.Msi);
        var usb = _fake.PciDevices.Add("USB", 0x0C03, PciInterruptSupport.Msi);
        // The switch sets the GPU and the NIC, then Windows refuses USB and from then on both: the rollback puts back neither.
        _fake.PciDevices.Locked.Add(usb.InstanceId);
        _fake.PciDevices.Setting = id =>
        {
            if (id == usb.InstanceId)
                _fake.PciDevices.Locked.UnionWith([gpu.InstanceId, nic.InstanceId]);
        };
        var engine = Engine();
        var id = engine.Apply([Tweak("test.msi", new MsiModeOp())], new ApplyOptions()).BatchId!;
        Assert.Contains("VEN_GPU", _fake.Backups.Text(id), StringComparison.Ordinal);
        _fake.PciDevices.Setting = null;
        _fake.PciDevices.Locked.Remove(gpu.InstanceId);

        // The retry puts the GPU back, then Windows still refuses the NIC.
        engine.Revert(Journal.Load(id)!);

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(id)!.Entries.Single().Status);
        Assert.Null(_fake.PciDevices.Get(gpu.InstanceId).MsiSupported);
        var text = _fake.Backups.Text(id);
        Assert.DoesNotContain("VEN_GPU", text, StringComparison.Ordinal);
        Assert.Contains($@"\VEN_NIC\1\Device Parameters\Interrupt Management\MessageSignaledInterruptProperties]{NewLine}""MSISupported""=-", text,
            StringComparison.Ordinal);
        Assert.Contains(MsiKeyNote("NIC"), text, StringComparison.Ordinal);
    }

    [Fact]
    public void A_retry_that_puts_a_value_back_but_cant_delete_its_keys_keeps_their_note()
    {
        var engine = Engine();
        var id = MsiRollbackFailed(engine);
        // The retry deletes the GPU's value, then Windows refuses to delete the keys the switch made.
        _fake.PciDevices.Pruning = device => _fake.PciDevices.Locked.Add(device);

        engine.Revert(Journal.Load(id)!);

        Assert.Equal(EntryStatus.RevertFailed, Journal.Load(id)!.Entries.Single().Status);
        Assert.Null(_fake.PciDevices.Get(@"PCI\VEN_GPU\1").MsiSupported);
        var text = _fake.Backups.Text(id);
        // The value is back, so its line goes; the keys are still there, so their notes stay.
        Assert.DoesNotContain("MSISupported\"", text, StringComparison.Ordinal);
        Assert.Contains($"{Unresolved}{NewLine}", text, StringComparison.Ordinal);
        Assert.Contains(MsiKeyNote("GPU"), text, StringComparison.Ordinal);
    }

    [Fact]
    public void After_the_run_the_file_keeps_only_what_the_changes_in_effect_replaced()
    {
        _fake.Registry.CreateKey(RegHive.HKLM, DataCollection);
        _fake.Registry.FailDefaultUserWrites = "The Default user's profile is in use.";
        var made = Tweak("test.made", Set(RegHive.HKLM, DataCollection, "Made", 1));
        // Fails at its second change, and its first is rolled back: the run changed nothing of it.
        var failed = Tweak("test.failed", Set(RegHive.HKLM, DataCollection, "RolledBack", 1), Set(RegHive.DefaultUser, @"Control Panel\Desktop", "B", 1));
        // Skipped, since the tweak it needs failed: never changed.
        var skipped = Tweak("test.skipped", Set(RegHive.HKLM, DataCollection, "Skipped", 1)) with { DependsOn = ["test.failed"] };

        var result = Engine().Apply([made, failed, skipped], new ApplyOptions());

        Assert.Equal(1, result.Tweaks.Single(t => t.TweakId == "test.made").Changed);
        var text = _fake.Backups.Text(result.BatchId!);
        Assert.Contains($@"[{Hklm}\{DataCollection}]{NewLine}""Made""=-{NewLine}", text, StringComparison.Ordinal);
        // An import of these would overwrite values the batch never changed, or changed and put back.
        Assert.DoesNotContain("RolledBack", text, StringComparison.Ordinal);
        Assert.DoesNotContain("Skipped", text, StringComparison.Ordinal);
        Assert.DoesNotContain("test.failed", text, StringComparison.Ordinal);
        Assert.DoesNotContain("Control Panel", text, StringComparison.Ordinal);
        Assert.Single(_fake.Backups.Folders[result.BatchId!].Files);
    }

    [Fact]
    public void A_network_adapter_property_writes_the_value_in_each_changed_adapters_driver_key()
    {
        const string nic = "{4d36e972-e325-11ce-bfc1-08002be10318}";
        const string classKey = @"SYSTEM\CurrentControlSet\Control\Class\" + nic;
        string[] valid = ["0", "1"];
        _fake.NetAdapters.Properties.AddRange([
            new NetAdapterProperty("Ethernet", "*EEE", "1", valid, DriverKey: $@"{nic}\0001"),
            new NetAdapterProperty("Ethernet 2", "*EEE", "0", valid, DriverKey: $@"{nic}\0002"),
            new NetAdapterProperty("Ethernet 3", "*EEE", null, valid, Default: "1", DriverKey: $@"{nic}\0003"),
            new NetAdapterProperty("Ethernet 4", "*EEE", "1", valid),
            new NetAdapterProperty("Ethernet 5", "*EEE", "1", valid, DriverKey: $@"{nic}\0005"),
        ]);
        _fake.Registry.Set(RegHive.HKLM, $@"{classKey}\0001", "*EEE", RegValue.String("1"));
        _fake.Registry.Set(RegHive.HKLM, $@"{classKey}\0002", "*EEE", RegValue.String("0"));
        _fake.Registry.CreateKey(RegHive.HKLM, $@"{classKey}\0003");

        var id = Engine().Apply([Tweak("test.eee", new NetAdapterPropertyOp { Keyword = "*EEE", Value = "0" })], new ApplyOptions()).BatchId!;

        var text = _fake.Backups.Text(id);
        Assert.Contains($@"[{Hklm}\{classKey}\0001]{NewLine}""*EEE""=""1""{NewLine}", text, StringComparison.Ordinal);
        // Unset: the driver's default, which an import gets back by deleting the value.
        Assert.Contains($@"[{Hklm}\{classKey}\0003]{NewLine}""*EEE""=-{NewLine}", text, StringComparison.Ordinal);
        // Already at the target: the run doesn't change it.
        Assert.DoesNotContain(@"\0002", text, StringComparison.Ordinal);
        Assert.Contains("; Not in this file: the *EEE property of Ethernet 4, whose driver key Windows doesn't name.", text, StringComparison.Ordinal);
        // A driver's key is Windows' to make: one missing is noted, never deleted.
        Assert.Contains($@"; Not in this file: {Hklm}\{classKey}\0005 ""*EEE"": the key isn't there.", text, StringComparison.Ordinal);
        Assert.DoesNotContain(text.Split(NewLine), line => line.StartsWith("[-", StringComparison.Ordinal));
        Assert.Contains("a network adapter's property when the adapter restarts", text, StringComparison.Ordinal);
    }

    /// <summary>The Windows adapter on CI's elevated runner: the folders' descriptor, the file's bytes, and what removal leaves.</summary>
    [MachineFact]
    public void Windows_writes_the_backup_into_a_new_admin_only_folder_and_removes_only_its_file()
    {
        using var temp = new TempFolder();
        var data = Path.Combine(temp.Root, "data");
        var backups = new WindowsRegistryBackups(data);
        const string id = "20261119-120000-1a2b3c4d";
        var file = temp.Track(Path.Combine("data", "backups", id, RegistryBackup.FileName));
        var other = temp.Track(Path.Combine("data", "backups", id, "notes.txt"));

        var folder = backups.Write(id, RegistryBackup.FileName, RegFile.Encode("A"));

        Assert.Equal(Path.GetDirectoryName(file), folder);
        Assert.Equal(folder, backups.Find(id, RegistryBackup.FileName));
        Assert.Equal([0xFF, 0xFE, (byte)'A', 0], File.ReadAllBytes(file));
        Assert.Equal(RegFile.Encode("A"), backups.Read(id, RegistryBackup.FileName));
        Assert.Equal([RegistryBackup.FileName], Directory.GetFiles(folder).Select(Path.GetFileName));
        foreach (var made in new[] { folder, Path.GetDirectoryName(folder)! })
        {
            var security = new RawSecurityDescriptor(new DirectoryInfo(made).GetAccessControl().GetSecurityDescriptorBinaryForm(), 0);
            Assert.True(SecureFile.IsProtected(security), made);
        }
        Assert.Throws<IOException>(() => backups.Write(id, RegistryBackup.FileName, []));
        // A full undo that keeps the file cuts it down in place: the new one whole, under the same name, nothing beside it.
        backups.Replace(id, RegistryBackup.FileName, RegFile.Encode("B"));
        Assert.Equal(RegFile.Encode("B"), backups.Read(id, RegistryBackup.FileName));
        Assert.Equal([RegistryBackup.FileName], Directory.GetFiles(folder).Select(Path.GetFileName));

        File.WriteAllText(other, "someone's");
        backups.Remove(id, RegistryBackup.FileName);
        Assert.False(File.Exists(file));
        Assert.True(File.Exists(other));
        // The folder stays with what someone else put there, but holds no backup.
        Assert.Null(backups.Find(id, RegistryBackup.FileName));
        Assert.Null(backups.Read(id, RegistryBackup.FileName));
        File.Delete(other);
        backups.Remove(id, RegistryBackup.FileName);
        Assert.False(Directory.Exists(folder));
    }

    /// <summary>
    /// On CI's elevated runner: a write that fails partway, as on a full disk, leaves no file and no folder; a replacement
    /// that fails leaves the file as it was.
    /// </summary>
    [MachineFact]
    public void Windows_a_write_that_fails_partway_leaves_neither_the_file_nor_its_folder()
    {
        using var temp = new TempFolder();
        var data = Path.Combine(temp.Root, "data");
        const string id = "20261119-120000-1a2b3c4d";
        var backups = new WindowsRegistryBackups(data, (stream, bytes) =>
        {
            stream.Write(bytes, 0, 2);
            throw new IOException("There is not enough space on the disk.");
        });

        var failed = Assert.Throws<IOException>(() => backups.Write(id, RegistryBackup.FileName, RegFile.Encode("A")));

        Assert.Equal("There is not enough space on the disk.", failed.Message);
        Assert.False(Directory.Exists(Path.Combine(data, "backups", id)));
        Assert.Null(backups.Find(id, RegistryBackup.FileName));
        // The next run's batch gets its backup as usual.
        var next = new WindowsRegistryBackups(data);
        temp.Track(Path.Combine("data", "backups", "20261119-120001-1a2b3c4d", RegistryBackup.FileName));
        Assert.NotNull(next.Write("20261119-120001-1a2b3c4d", RegistryBackup.FileName, RegFile.Encode("A")));
        // A replacement that fails partway leaves the file as it was, and nothing beside it.
        Assert.Throws<IOException>(() => backups.Replace("20261119-120001-1a2b3c4d", RegistryBackup.FileName, RegFile.Encode("B")));
        Assert.Equal(RegFile.Encode("A"), next.Read("20261119-120001-1a2b3c4d", RegistryBackup.FileName));
        Assert.Equal([RegistryBackup.FileName], Directory.GetFiles(Path.Combine(data, "backups", "20261119-120001-1a2b3c4d")).Select(Path.GetFileName));
    }

    /// <summary>Reads one value line back, as Registry Editor's import would: the round trip for the format test.</summary>
    private static (string Name, RegValue? Value) Parse(string line)
    {
        var (name, at) = line[0] == '@' ? ("", 1) : Quoted(line, 0);
        Assert.Equal('=', line[at]);
        var data = line[(at + 1)..];
        if (data == "-")
            return (name, null);
        if (data[0] == '"')
        {
            var (text, end) = Quoted(data, 0);
            Assert.Equal(data.Length, end);
            return (name, RegValue.String(text));
        }
        if (data.StartsWith("dword:", StringComparison.Ordinal))
            return (name, RegValue.Dword(uint.Parse(data[6..], NumberStyles.HexNumber, CultureInfo.InvariantCulture)));
        var colon = data.IndexOf(':', StringComparison.Ordinal);
        var hex = data[(colon + 1)..];
        Assert.Equal(hex.ToLowerInvariant(), hex);
        byte[] bytes = hex.Length == 0 ? [] : [.. hex.Split(',').Select(h => byte.Parse(h, NumberStyles.HexNumber, CultureInfo.InvariantCulture))];
        return (name, data[..colon] switch
        {
            "hex" => RegValue.Binary(bytes),
            "hex(b)" => RegValue.Qword(BitConverter.ToUInt64(bytes)),
            "hex(1)" => RegValue.String(Terminated(bytes)),
            "hex(2)" => RegValue.ExpandString(Terminated(bytes)),
            "hex(7)" => RegValue.MultiString(Terminated(bytes) is { Length: > 0 } lines ? lines.Split('\0')[..^1] : []),
            var type => throw new InvalidDataException($"Unknown type {type}"),
        });
    }

    /// <summary>A quoted name or string from <paramref name="start"/>, with \\ and \" escapes; and the index after its closing quote.</summary>
    private static (string Text, int End) Quoted(string line, int start)
    {
        Assert.Equal('"', line[start]);
        var text = new StringBuilder();
        for (var i = start + 1; i < line.Length; i++)
        {
            if (line[i] == '\\')
                text.Append(line[++i]);
            else if (line[i] == '"')
                return (text.ToString(), i + 1);
            else
                text.Append(line[i]);
        }
        throw new InvalidDataException($"No closing quote in {line}");
    }

    /// <summary>UTF-16 little-endian text ending in a null character, which isn't part of it.</summary>
    private static string Terminated(byte[] bytes)
    {
        Assert.Equal([0, 0], bytes[^2..]);
        return Encoding.Unicode.GetString(bytes[..^2]);
    }
}

public sealed class RegistryBackupIntegrationTests
{
    /// <summary>Reads this PC: each adapter's keyword value is where the backup reads it, in the driver key Windows names.</summary>
    [Fact]
    public void Windows_names_the_driver_key_that_holds_each_adapters_keyword_values()
    {
        var registry = new WindowsRegistry();
        var adapters = new WindowsNetAdapters();
        foreach (var keyword in new[] { "*EEE", "*FlowControl", "*InterruptModeration", "*SpeedDuplex" })
        {
            foreach (var property in adapters.Get(keyword).Where(p => p.Value is not null))
            {
                Assert.NotNull(property.DriverKey);
                Assert.Matches(@"^\{[0-9a-fA-F-]{36}\}\\\d{4}$", property.DriverKey);
                if (registry.Get(RegHive.HKLM, $@"SYSTEM\CurrentControlSet\Control\Class\{property.DriverKey}", keyword) is { Kind: RegKind.String } stored)
                    Assert.Equal(property.Value, (string)stored.ToNative());
            }
        }
    }
}
