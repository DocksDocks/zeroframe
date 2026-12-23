using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text.Json;
using Microsoft.Data.Sqlite;
using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// A theory that makes a hard link or sets an access control list in the temporary folder (<see cref="TempFolder"/>), so it
/// runs only where the drive of that folder has them (NTFS or ReFS), and is skipped elsewhere, such as on exFAT.
/// </summary>
internal sealed class NtfsOrRefsTheoryAttribute : TheoryAttribute
{
    public NtfsOrRefsTheoryAttribute()
    {
        if (new DriveInfo(Path.GetTempPath()).DriveFormat is not ("NTFS" or "ReFS"))
            Skip = "Needs hard links or access control lists: runs only where the temporary folder is on NTFS or ReFS.";
    }
}

/// <summary>The CLI's commands that change the undo journal, on a freshly installed fake PC.</summary>
[Collection(CliConsole.Collection)]
public sealed class CliChangeTests : IDisposable
{
    private static readonly TweakCatalog Catalog = TweakCatalog.LoadEmbedded();

    private readonly Lazy<TempDatabase> _dbLazy = new(() => new TempDatabase());
    private readonly Lazy<TempFolder> _folderLazy = new(() => new TempFolder());
    private readonly Lazy<ChangeLogTestFolder> _changeLogLazy = new(() => new ChangeLogTestFolder());
    private readonly Lazy<FakePlatform> _platformLazy = new(() => FakePlatform.FreshInstall(Catalog));

    private TempDatabase _db => _dbLazy.Value;
    private TempFolder _folder => _folderLazy.Value;
    private ChangeLogTestFolder _changeLog => _changeLogLazy.Value;
    private FakePlatform _platform => _platformLazy.Value;

    /// <summary>What the scanner reads, at Windows' defaults until a test breaks one.</summary>
    private readonly FakeScanSources _sources = new();

    /// <summary>The account the CLI runs as when it isn't the signed-in user's; null as usual.</summary>
    private OtherAccount? _otherAccount;
    private bool _elevated = true;

    public void Dispose()
    {
        if (_dbLazy.IsValueCreated)
            _dbLazy.Value.Dispose();
        if (_folderLazy.IsValueCreated)
            _folderLazy.Value.Dispose();
        if (_changeLogLazy.IsValueCreated)
            _changeLogLazy.Value.Dispose();
    }

    private ChangeLease Lease() => new(_db.Database);

    private SqliteJournalStore Journal => new(_db.Database);

    private (int Code, string Out, string Error) Run(params string[] args) => RunOn(() => _platform.Context, args);

    /// <summary>
    /// Runs a command, with what it writes to the console. The console is the <see cref="CliConsole.Collection"/>'s, whose
    /// tests run one at a time.
    /// </summary>
    /// <param name="platform">Called when the command first needs the PC.</param>
    private (int Code, string Out, string Error) RunOn(Func<PlatformContext> platform, params string[] args) => RunOn(platform, null, args);

    private (int Code, string Out, string Error) RunOn(Func<PlatformContext> platform, Action<string>? observe, params string[] args)
    {
        var (output, error) = (new ObservedOutput(observe), new StringWriter());
        var (previousOut, previousError) = (Console.Out, Console.Error);
        Console.SetOut(output);
        Console.SetError(error);
        try
        {
            // The checklist reads fakes too, and no game's settings: nothing reads this PC or its profile.
            var code = Commands.Run(CommandLine.Parse(args),
                new Session(platform, _elevated, () => _db.Database, () => _sources, new FakeBootInfo(), () => _otherAccount,
                    changeLogFactory: unavailable => _changeLog.Writer(ChangeProcess.Cli, lockTimeout: TimeSpan.Zero, unavailable: unavailable))
                {
                    ChecklistSources = () => new FakeChecklistSources(),
                    PciDevices = () => _platform.PciDevices,
                    GameSettingsFolders = [],
                });
            return (code, output.ToString(), error.ToString());
        }
        finally
        {
            Console.SetOut(previousOut);
            Console.SetError(previousError);
        }
    }

    private static readonly string[] HelpAliases = ["--help", "-h", "/?"];

    /// <summary>
    /// One run of each verb on this fake PC and what only its own command prints: a verb mapped to another command fails.
    /// A usage error is exit code 2 with its message, as Program reports it.
    /// </summary>
    private static readonly (string[] Args, int Code, string Shows, string? Lacks)[] VerbRuns =
    [
        (["help"], 0, "Usage: zeroframe <command> [options]", null),
        (["status"], 0, "  Catalog:    ", null),
        (["list", "--category", "input"], 0, "* = in your selection", null),
        (["show", "input.mouse-acceleration-off"], 0, "input.mouse-acceleration-off: Mouse acceleration off", null),
        (["operations"], 0, "\"input.mouse-acceleration-off\"", "Scanning..."),
        (["plan"], 0, "  Selection:  ", null),
        (["scan"], 0, "Scanning...", "  Selection:  "),
        (["drivers"], 0, "Drivers that didn't come with Windows:", null),
        (["nvidia"], 0, "Reading the NVIDIA driver settings (nothing changes)...", null),
        (["checklist"], 0, "Reading the PC (nothing changes)...", null),
        (["apply", "--restart"], 2, "\"apply\" doesn't take --restart.", null),
        (["setup", "--dry-run"], 2, "\"setup\" doesn't take --dry-run.", null),
        (["select"], 0, "  Selected:   ", null),
        (["history"], 0, "No changes yet.", null),
        (["revert"], 2, "Usage: zeroframe revert <batch> [--tweak a,b]", null),
        (["export-profile"], 2, "Usage: zeroframe export-profile <file>", null),
    ];

    public static TheoryData<int> VerbRunIndexes
    {
        get
        {
            var data = new TheoryData<int>();
            for (var i = 0; i < VerbRuns.Length; i++)
                data.Add(i);
            return data;
        }
    }

    [Fact]
    public void Every_verb_has_a_run() => Assert.Equal(Commands.Verbs.Keys.Order(StringComparer.Ordinal),
        VerbRuns.Select(run => run.Args[0]).Concat(HelpAliases).Distinct().Order(StringComparer.Ordinal));

    [Fact]
    public void Help_aliases_print_usage()
    {
        foreach (var alias in HelpAliases)
        {
            var (code, output, error) = CliConsole.Run(() => Commands.Run(CommandLine.Parse([alias]), session: null));
            Assert.Equal((0, ""), (code, error));
            Assert.Contains("Usage: zeroframe <command> [options]", output, StringComparison.Ordinal);
        }
    }

    [Theory]
    [MemberData(nameof(VerbRunIndexes))]
    public void Each_verb_runs_its_own_command(int index)
    {
        var (args, code, shows, lacks) = VerbRuns[index];
        (int Code, string Out, string Error) result;
        try
        {
            result = Run(args);
        }
        catch (UsageException e)
        {
            result = (2, "", e.Message);
        }

        Assert.Equal(code, result.Code);
        Assert.Contains(shows, result.Out + result.Error, StringComparison.Ordinal);
        if (lacks is not null)
            Assert.DoesNotContain(lacks, result.Out, StringComparison.Ordinal);
    }

    [Fact]
    public void A_command_prints_control_and_format_characters_from_the_PC_as_their_codes()
    {
        // A read error of the NVIDIA driver that names a profile, and the signed-in account, each with a terminal command (ESC)
        // and a character that turns the text around (U+202E). The command prints the error to its output and the account to
        // its error output.
        const string injected = "\u001B[2J\u202E";
        _platform.Nvidia.ReadingApp = _ => throw new InvalidOperationException($"Can't look up NVIDIA profile \"VALORANT{injected}\"");
        _otherAccount = new OtherAccount(@"PC\admin", @"PC\you" + injected);

        var (code, output, error) = Run("show", "nvidia.valorant-max-power");

        Assert.Equal(0, code);
        Assert.Contains(Lines(output), l => l.Contains(@"Can't look up NVIDIA profile ""VALORANT\u001B[2J\u202E""", StringComparison.Ordinal));
        Assert.Contains(@"Zeroframe runs as PC\admin, not PC\you\u001B[2J\u202E, so your own settings are left out", error);
        Assert.All(Lines(output).Concat(Lines(error)), NvidiaAuditTests.AssertOneLine);
    }

    [Fact]
    public void The_drivers_report_lists_interrupts_when_the_platforms_facts_fail()
    {
        var (code, output, _) = RunOn(() => throw new InvalidOperationException("WMI didn't answer."), "drivers");

        Assert.Equal(0, code);
        Assert.Contains("Interrupts of PCI devices", output, StringComparison.Ordinal);
        Assert.Contains("use message-signaled interrupts (MSI)", output, StringComparison.Ordinal);
        Assert.DoesNotContain("can't read them", output, StringComparison.Ordinal);
    }

    // Setting IDs from NvApiDriverSettings.h (github.com/NVIDIA/nvapi).
    private const uint PowerMode = 0x1057EB71;
    private const uint MaxFrameRate = 0x10835002;
    private const uint ShaderCache = 0x00198FFF;
    private const string ValorantExe = "VALORANT-Win64-Shipping.exe";

    [Fact]
    public void The_Nvidia_report_prints_values_and_saves_a_nip_file()
    {
        // The report and the file need no admin rights.
        _elevated = false;
        // On a fresh install, the base profile forces V-Sync on, and VALORANT's profile is one that someone made.
        var valorant = _platform.Nvidia.Profiles.Single(p => p.Apps.Contains(ValorantExe));
        valorant.User[MaxFrameRate] = 141;
        valorant.User[ShaderCache] = 0;
        valorant.Programs.Add(new NvidiaProgram("VALORANT.exe", FriendlyName: "VALORANT"));
        _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Tool") { Apps = { "tool.exe" }, User = { [PowerMode] = 1 } });
        _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Float tool")
        {
            Apps = { "float.exe" }, UserTyped = { [0x10000001] = new NvidiaTypedValue.Float(1.5f) },
        });
        _platform.Processes.Running.Add("VALORANT-Win64-Shipping");
        _sources.ServiceList.Add(new ServiceInfo("NVDisplay.ContainerLocalSystem", "NVIDIA Display Container LS", ServiceStart.Automatic));
        var file = _folder.Track("profiles.nip");

        var (code, output, _) = Run("nvidia", "--nip", file);

        Assert.Equal(0, code);
        var lines = Lines(output);
        Assert.Equal("Reading the NVIDIA driver settings (nothing changes)...", lines[0]);
        // The verify flows look for the driver line and for the headings, which come before their values.
        Assert.Equal(new[]
        {
            "NVIDIA driver 610.88", "Global profile: Base Profile", "Game: VALORANT (VALORANT-Win64-Shipping.exe)",
            "Game: Rainbow Six Siege (RainbowSix.exe)", "Game: League of Legends (League of Legends.exe)",
        }, lines.Where(l => l.StartsWith("NVIDIA driver ", StringComparison.Ordinal) || l.StartsWith("Global profile", StringComparison.Ordinal)
            || l.StartsWith("Game", StringComparison.Ordinal)));
        AssertFollow(lines,
            "NVIDIA driver 610.88",
            "  G-SYNC on the fastest display: not reported as on",
            "  NVIDIA services that this account can see:",
            "    NVIDIA Display Container LS (NVDisplay.ContainerLocalSystem): Automatic");
        AssertFollow(lines, "Global profile: Base Profile", "  Vertical Sync = On");
        // The engine evaluates the tweaks: pending, with the step first.
        AssertFollow(lines,
            "Game: VALORANT (VALORANT-Win64-Shipping.exe)",
            "  Profile: VALORANT-Win64-Shipping.exe",
            "    Shader Cache = Off",
            "    Max Frame Rate = 141 FPS",
            "  Settings that matter in a competitive game:",
            "    Vertical Sync: On (a user value in the global profile \"Base Profile\")",
            "      Zeroframe tweak nvidia.valorant-vsync-app sets Use the application setting: pending",
            "        First: Close VALORANT-Win64-Shipping.exe before applying.");
        Assert.Contains("    Max Frame Rate: 141 FPS (a user value in the profile \"VALORANT-Win64-Shipping.exe\")", lines);
        Assert.Contains("    Shader disk cache maximum size: 16 GB (the driver default)", lines);
        AssertFollow(lines, "Game: Rainbow Six Siege (RainbowSix.exe)", "  No profile lists RainbowSix.exe, so the global profile applies.");
        AssertFollow(lines,
            "Other profiles with user values",
            "  Tool",
            "    Power management mode = Prefer maximum performance",
            "  Float tool",
            "    0x10000001 = 1.5");
        AssertFollow(lines,
            "Shader cache problems",
            "  The profile \"VALORANT-Win64-Shipping.exe\" of VALORANT",
            "    Shader Cache = Off (driver default: On)");
        Assert.Contains("    " + NvidiaAudit.PerGameStatement, lines);
        // The file leaves out the profile with a FLOAT value, and names it.
        AssertFollow(lines,
            "NVIDIA Profile Inspector file",
            "  The file does not hold these profiles, because it cannot hold all of their data:",
            "    Float tool: a FLOAT value (setting 0x10000001)",
            $"  Saved {file} with 3 profiles:",
            "    Base Profile",
            "    VALORANT-Win64-Shipping.exe",
            "    Tool",
            "  The file does not keep the friendly names of programs. A friendly name is only a label: it does not change the program that the driver finds.",
            "  The result of an import depends on NVIDIA Profile Inspector and on the driver that gets the file. Examples:",
            "    A program that the profile lists already keeps its own find file.",
            "    A value that is the same as the NVIDIA value comes back as the NVIDIA value.",
            "    The driver skips a setting that it does not know.");
        Assert.Equal(new[] { "Base Profile", ValorantExe, "Tool" }, NvidiaNipTests.Read(file).Select(p => p.ProfileName));
    }

    [Fact]
    public void The_Nvidia_nip_file_is_not_overwritten_without_yes()
    {
        var file = _folder.Write("profiles.nip", "kept");

        var refused = Assert.Throws<UsageException>(() => Run("nvidia", "--nip", file));

        Assert.Equal($"{file} already exists. Pass --yes to overwrite it.", refused.Message);
        Assert.Equal("kept", File.ReadAllText(file));

        var (code, output, _) = Run("nvidia", "--nip", file, "--yes");

        Assert.Equal(0, code);
        Assert.Contains($"  Saved {file} with 2 profiles:", Lines(output));
        Assert.Equal(new[] { "Base Profile", ValorantExe }, NvidiaNipTests.Read(file).Select(p => p.ProfileName));
    }

    [Fact]
    public void A_nip_file_that_comes_after_the_check_stays_and_the_save_leaves_no_file()
    {
        var file = _folder.Track("profiles.nip");
        // Another program saves a file at the path while the CLI reads the driver settings, after the CLI found no file there.
        _platform.Nvidia.ReadingApp = _ =>
        {
            if (!File.Exists(file))
                File.WriteAllText(file, "kept");
        };

        var refused = Assert.Throws<UsageException>(() => Run("nvidia", "--nip", file));

        Assert.Equal($"{file} already exists. Pass --yes to overwrite it.", refused.Message);
        Assert.Equal("kept", File.ReadAllText(file));
        // The new file that the save wrote first is gone too.
        Assert.Equal(new[] { file }, Directory.GetFiles(_folder.Root));
    }

    /// <summary>
    /// A command that replaces a file puts a new file at the path: another name of the old file keeps the old data, as the file
    /// that a symbolic link points to does.
    /// </summary>
    [NtfsOrRefsTheory]
    [InlineData("nvidia")]
    [InlineData("export-profile")]
    [InlineData("checklist")]
    public void A_replaced_file_leaves_another_name_of_the_old_file_as_it_was(string verb)
    {
        var other = _folder.Write("other.txt", "kept");
        var file = _folder.Track("saved.txt");
        if (!CreateHardLink(file, other, 0))
            throw new Win32Exception(Marshal.GetLastWin32Error());

        var (code, _, _) = Run(Replacing(verb, file));

        Assert.Equal(0, code);
        Assert.Equal("kept", File.ReadAllText(other));
        Assert.NotEqual("kept", File.ReadAllText(file));
        Assert.Equal(new[] { file, other }.Order(), Directory.GetFiles(_folder.Root).Order());
    }

    /// <summary>
    /// A command that replaces a file keeps the access control list of the old file, such as one that lets only its owner in:
    /// the new file does not get the list that the folder gives a new file.
    /// </summary>
    [NtfsOrRefsTheory]
    [InlineData("nvidia")]
    [InlineData("export-profile")]
    [InlineData("checklist")]
    public void A_replaced_file_keeps_the_access_control_list_of_the_old_file(string verb)
    {
        var file = _folder.Write("saved.txt", "kept");
        var security = new FileSecurity();
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User!, FileSystemRights.FullControl, AccessControlType.Allow));
        new FileInfo(file).SetAccessControl(security);
        var before = new FileInfo(file).GetAccessControl().GetSecurityDescriptorSddlForm(AccessControlSections.Access);

        var (code, _, _) = Run(Replacing(verb, file));

        Assert.Equal(0, code);
        Assert.NotEqual("kept", File.ReadAllText(file));
        Assert.Equal(before, new FileInfo(file).GetAccessControl().GetSecurityDescriptorSddlForm(AccessControlSections.Access));
        Assert.Equal(new[] { file }, Directory.GetFiles(_folder.Root));
    }

    /// <summary>The arguments of a run of <paramref name="verb"/> that may replace <paramref name="file"/>.</summary>
    private static string[] Replacing(string verb, string file) => verb switch
    {
        "nvidia" => ["nvidia", "--nip", file, "--yes"],
        "export-profile" => ["export-profile", file, "--yes"],
        _ => ["checklist", "--html", file],
    };

    [Fact]
    public void A_file_with_a_long_name_is_saved_and_replaced()
    {
        // 250 characters, near the 255 that a name in a folder can have.
        var file = _folder.Track(new string('p', 245) + ".json");

        var saved = Run("export-profile", file);
        var replaced = Run("export-profile", file, "--yes");

        Assert.Equal((0, 0), (saved.Code, replaced.Code));
        Assert.Equal(new[] { file }, Directory.GetFiles(_folder.Root));
    }

    [Fact]
    public void The_Nvidia_report_refuses_a_file_without_nip()
    {
        var file = _folder.Track("backup.nip");

        // A usage error, which the CLI reports with exit code 2.
        var refused = Assert.Throws<UsageException>(() => Run("nvidia", file));

        Assert.Equal("Usage: zeroframe nvidia [--nip <file> [--yes]]", refused.Message);
        Assert.False(File.Exists(file));
    }

    [Fact]
    public void The_Nvidia_report_without_a_driver_saves_nothing()
    {
        var file = _folder.Track("profiles.nip");
        // With a driver but no profile that someone changed, there is nothing to save either.
        _platform.Nvidia.Global.User.Clear();
        _platform.Nvidia.Profiles.RemoveAll(p => !p.Predefined);

        var unchanged = Run("nvidia", "--nip", file);

        Assert.Equal(0, unchanged.Code);
        AssertFollow(Lines(unchanged.Out),
            "NVIDIA Profile Inspector file",
            "  No profile has a user value, and a user added no profile or program.",
            $"  There is nothing to save, so Zeroframe did not write {file}.");
        Assert.False(File.Exists(file));

        _platform.Nvidia.Available = false;
        var (code, output, _) = Run("nvidia", "--nip", file);

        Assert.Equal(0, code);
        Assert.Equal(new[]
        {
            "Reading the NVIDIA driver settings (nothing changes)...", "No NVIDIA driver answered on this PC.",
            $"There is nothing to save, so Zeroframe did not write {file}.", "",
        }, Lines(output));
        Assert.False(File.Exists(file));
    }

    /// <summary>
    /// The services are a side note of the report: a list that this account cannot read, as when a policy refuses it, makes
    /// them unknown, and the report and the file go on.
    /// </summary>
    [Theory]
    [InlineData(nameof(InvalidOperationException))]
    [InlineData(nameof(Win32Exception))]
    [InlineData(nameof(UnauthorizedAccessException))]
    public void The_Nvidia_report_goes_on_when_the_service_list_cannot_be_read(string error)
    {
        _sources.ServicesFailure = error switch
        {
            nameof(InvalidOperationException) => new InvalidOperationException("Cannot open Service Control Manager on computer '.'."),
            nameof(Win32Exception) => new Win32Exception(5, "Access is denied."),
            _ => new UnauthorizedAccessException("Access to the service list is denied."),
        };
        var file = _folder.Track("profiles.nip");

        var (code, output, _) = Run("nvidia", "--nip", file);

        Assert.Equal(0, code);
        var lines = Lines(output);
        AssertFollow(lines,
            "  G-SYNC on the fastest display: not reported as on",
            $"  NVIDIA services that this account can see: unknown ({_sources.ServicesFailure.Message})",
            "",
            "Global profile: Base Profile");
        Assert.Contains($"  Saved {file} with 2 profiles:", lines);
        Assert.Equal(new[] { "Base Profile", ValorantExe }, NvidiaNipTests.Read(file).Select(p => p.ProfileName));
    }

    [Fact]
    public void The_Nvidia_report_marks_the_values_of_a_candidate_profile()
    {
        // The only program entry of VALORANT has a condition, so the database does not establish its profile.
        _platform.Nvidia.Profiles.Single(p => p.Apps.Contains(ValorantExe)).Qualified = true;

        var lines = Lines(Run("nvidia").Out);

        // A value from the global profile is the game's only when the driver applies the candidate profile.
        var heading = lines.IndexOf("  Settings that matter in a competitive game, if the driver applies the candidate profile:");
        Assert.True(heading > lines.IndexOf("Game: VALORANT (VALORANT-Win64-Shipping.exe)"), "No mark on the settings of VALORANT.");
        Assert.Equal("    Vertical Sync: On (a user value in the global profile \"Base Profile\")", lines[heading + 1]);
        Assert.Equal(2, lines.Count(l => l == "  Settings that matter in a competitive game:"));
    }

    [Fact]
    public void The_Nvidia_report_prints_driver_text_on_its_own_lines()
    {
        // Names from the driver and from Windows, each with a terminal command (ESC) or a format character, and a line feed.
        const string injected = "\u001B[2J\nInjected";
        const string shown = "\\u001B[2J\\u000AInjected";
        _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Siege" + injected) { Apps = { "RainbowSix.exe" }, User = { [ShaderCache] = 0 } });
        // XML 1.0 allows these characters, so the file holds this profile and the report names it.
        _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Tool\u202E\u0085\nInjected") { Apps = { "tool.exe" }, User = { [PowerMode] = 1 } });
        // The file leaves out this profile, for a program that the reason names.
        _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Launched")
        {
            Programs = { new NvidiaProgram("game" + injected + ".exe", Launcher: "launcher.exe") },
        });
        _sources.ServiceList.Add(new ServiceInfo("NvFake", "NVIDIA" + injected, ServiceStart.Manual));
        var file = _folder.Track("profiles.nip");

        var (code, output, _) = Run("nvidia", "--nip", file);

        Assert.Equal(0, code);
        var lines = Lines(output);
        Assert.All(lines, NvidiaAuditTests.AssertOneLine);
        // The text after a line feed starts no line of its own.
        Assert.DoesNotContain(lines, l => l.StartsWith("Injected", StringComparison.Ordinal));
        Assert.Contains($"    NVIDIA{shown} (NvFake): Manual", lines);
        AssertFollow(lines, "Game: Rainbow Six Siege (RainbowSix.exe)", $"  Profile: Siege{shown}", "    Shader Cache = Off");
        Assert.Contains($"  The profile \"Siege{shown}\" of Rainbow Six Siege", lines);
        Assert.Contains($"    Siege{shown}: a character that XML 1.0 does not allow (the profile name)", lines);
        Assert.Contains($"    Launched: the program game{shown}.exe with a launcher", lines);
        Assert.Contains("    Tool\\u202E\\u0085\\u000AInjected", lines);
    }

    /// <summary>VALORANT's profile on the fresh install, which only the game uses, with Shader Cache Off.</summary>
    private FakeNvidia.FakeProfile ValorantCacheOff()
    {
        var valorant = _platform.Nvidia.Profiles.Single(p => p.Apps.Contains(ValorantExe));
        valorant.User[ShaderCache] = 0;
        return valorant;
    }

    [Fact]
    public void The_Nvidia_cache_fix_runs_from_scan_and_revert_restores_it()
    {
        var valorant = ValorantCacheOff();
        var before = _platform.Dump();

        // zeroframe scan --fix prints the finding with its fix before the driver session writes.
        var printed = new List<string>();
        List<string>? beforeWrite = null;
        _platform.Nvidia.Writing = () => beforeWrite ??= [.. printed];

        var (code, _, _) = RunOn(() => _platform.Context, text => printed.AddRange(text.Split('\n').Select(l => l.TrimEnd('\r'))),
            "scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(0, code);
        Assert.NotNull(beforeWrite);
        var at = beforeWrite.FindIndex(l => l.StartsWith("  ! nvidia-shader-cache-valorant ", StringComparison.Ordinal));
        Assert.True(at >= 0, "zeroframe scan --fix wrote before it printed the finding.");
        Assert.StartsWith("      Fix: ", beforeWrite[at + 2]);

        Assert.Equal(1u, valorant.User[ShaderCache]);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        var entry = Assert.Single(batch.Entries);
        Assert.Equal(("scan.nvidia-shader-cache-valorant", EntryStatus.Applied), (entry.TweakId, entry.Status));
        // The journal keeps the profile and the value that the printed scan saw.
        Assert.Equal(new NvidiaReplacedValue(_platform.Nvidia.ReadApp(ValorantExe, ShaderCache).Target, "OFF"),
            Assert.IsType<NvidiaSettingOp>(entry.Operation).Replaces);
        AssertChangeRun(ChangeRecords, batch.Id, "scanFix", "succeeded");
        Assert.DoesNotContain("nvidia-shader-cache-valorant", Run("scan").Out);

        var reverted = Run("revert", batch.Id, "--yes");

        Assert.Equal(0, reverted.Code);
        Assert.Equal(before, _platform.Dump());
        Assert.Contains("  ! nvidia-shader-cache-valorant ", Run("scan").Out);
    }

    [Fact]
    public void A_scan_fix_whose_profile_changed_at_the_confirmation_is_skipped_with_its_reason()
    {
        var scanned = ValorantCacheOff();
        // Another tool puts a new profile for the game in place of the one that the scan certified, also with Shader Cache Off.
        var replacement = new FakeNvidia.FakeProfile("VALORANT") { Apps = { ValorantExe }, User = { [ShaderCache] = 0 } };

        var (code, output, _) = RunAtConfirmation("  ! nvidia-shader-cache-valorant ", () =>
        {
            _platform.Nvidia.Profiles.Remove(scanned);
            _platform.Nvidia.Profiles.Add(replacement);
        }, "scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(1, code);
        AssertFollow(Lines(output),
            "Nothing changed.",
            $"  Skipped scan.nvidia-shader-cache-valorant: NVIDIA profile for {ValorantExe}: the profile is not the profile that the scan certified. Review Program Settings in NVIDIA Control Panel and try again.",
            "    The PC is not as the scan found it, so this fix does not apply any more. Run zeroframe scan again.");
        Assert.Empty(Journal.List());
        AssertNoChangeLog();
        Assert.Equal(0u, replacement.User[ShaderCache]);
    }

    [Fact]
    public void A_scan_fix_that_another_tool_made_at_the_confirmation_needs_nothing_more()
    {
        var valorant = ValorantCacheOff();

        var (code, output, _) = RunAtConfirmation("  ! nvidia-shader-cache-valorant ", () => valorant.User[ShaderCache] = 1,
            "scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(0, code);
        var lines = Lines(output);
        Assert.Contains("Nothing to change.", lines);
        Assert.DoesNotContain(lines, l => l.Contains("Run zeroframe scan again", StringComparison.Ordinal));
        Assert.Empty(Journal.List());
    }

    [Fact]
    public void A_scan_fix_in_place_when_the_run_starts_needs_nothing_more_whatever_a_later_read_gives()
    {
        var valorant = ValorantCacheOff();
        var reads = 0;

        // Another tool makes the fix at the confirmation. The first check of the run reads it in place; each later read fails.
        var (code, output, _) = RunAtConfirmation("  ! nvidia-shader-cache-valorant ", () =>
        {
            valorant.User[ShaderCache] = 1;
            _platform.Nvidia.ReadingApp = _ =>
            {
                if (++reads > 1)
                    throw new InvalidOperationException("The NVIDIA driver did not answer.");
            };
        }, "scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(0, code);
        var lines = Lines(output);
        Assert.Contains("Nothing to change.", lines);
        Assert.DoesNotContain(lines, l => l.Contains("Run zeroframe scan again", StringComparison.Ordinal));
        Assert.Empty(Journal.List());
    }

    [Fact]
    public void A_scan_fix_that_the_run_skips_as_changed_is_reported_whatever_a_later_read_gives()
    {
        var scanned = ValorantCacheOff();
        var replacement = new FakeNvidia.FakeProfile("VALORANT") { Apps = { ValorantExe }, User = { [ShaderCache] = 0 } };
        var reads = 0;

        // At the confirmation, another tool puts a new profile for the game in place of the one that the scan certified. After
        // the first check of the run, which skips the fix, the tool turns Shader Cache on in the new profile.
        var (code, output, _) = RunAtConfirmation("  ! nvidia-shader-cache-valorant ", () =>
        {
            _platform.Nvidia.Profiles.Remove(scanned);
            _platform.Nvidia.Profiles.Add(replacement);
            _platform.Nvidia.ReadingApp = _ =>
            {
                if (++reads > 1)
                    replacement.User[ShaderCache] = 1;
            };
        }, "scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(1, code);
        AssertFollow(Lines(output),
            "Nothing changed.",
            $"  Skipped scan.nvidia-shader-cache-valorant: NVIDIA profile for {ValorantExe}: the profile is not the profile that the scan certified. Review Program Settings in NVIDIA Control Panel and try again.",
            "    The PC is not as the scan found it, so this fix does not apply any more. Run zeroframe scan again.");
        Assert.Empty(Journal.List());
    }

    [Fact]
    public void A_scan_fix_whose_profile_changed_while_the_restore_point_was_made_fails_with_its_reason()
    {
        var scanned = ValorantCacheOff();
        var replacement = new FakeNvidia.FakeProfile("VALORANT") { Apps = { ValorantExe }, User = { [ShaderCache] = 0 } };
        // After the run's first check, another tool puts a new profile for the game in place of the one that the scan certified.
        _platform.RestorePoints.Creating = () =>
        {
            _platform.Nvidia.Profiles.Remove(scanned);
            _platform.Nvidia.Profiles.Add(replacement);
        };

        var (code, output, _) = Run("scan", "--fix", "nvidia-shader-cache-valorant", "--yes");

        Assert.Equal(3, code);
        Assert.Contains(Lines(output), l => l.StartsWith(
            $"  Failed scan.nvidia-shader-cache-valorant: NVIDIA profile for {ValorantExe}: the profile is not the profile that the scan certified.",
            StringComparison.Ordinal));
        Assert.Empty(Journal.List().SelectMany(b => Journal.Load(b.Id)!.Entries));
        Assert.Equal(0u, replacement.User[ShaderCache]);
    }

    [Fact]
    public void A_refusal_that_names_a_profile_of_the_driver_stays_on_its_line()
    {
        _platform.Nvidia.Profiles.Remove(_platform.Nvidia.Profiles.Single(p => p.Apps.Contains(ValorantExe)));
        var named = new FakeNvidia.FakeProfile("VALORANT\u001B[2J\nDone: 9 changes in batch x.") { Apps = { ValorantExe }, User = { [ShaderCache] = 0 } };
        _platform.Nvidia.Profiles.Add(named);
        // In the session that writes, the game's entry has moved to another profile, so the write refuses and names the recorded one.
        _platform.Nvidia.SessionOpening = () =>
        {
            named.Apps.Remove(ValorantExe);
            _platform.Nvidia.Profiles.Add(new FakeNvidia.FakeProfile("Other") { Apps = { ValorantExe } });
        };

        var (code, output, _) = Run("scan", "--fix", "nvidia-shader-cache-valorant", "--yes", "--no-restore-point");

        Assert.Equal(3, code);
        var lines = Lines(output);
        Assert.DoesNotContain(lines, l => l.Any(char.IsControl));
        Assert.DoesNotContain(lines, l => l.StartsWith("Done: 9 changes", StringComparison.Ordinal));
        Assert.Contains(lines, l => l.StartsWith("  Failed scan.nvidia-shader-cache-valorant: ", StringComparison.Ordinal)
            && l.Contains("\\u001B[2J\\u000ADone: 9 changes in batch x.", StringComparison.Ordinal));
        Assert.Equal(0u, named.User[ShaderCache]);
    }

    [Fact]
    public void Setup_leaves_the_Nvidia_cache_fix_to_scan()
    {
        var valorant = ValorantCacheOff();
        // A finding whose fix setup makes.
        _platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));

        var plan = Run("plan");
        var (code, _, _) = Run("setup", "--yes", "--no-restore-point");

        Assert.Equal(0, code);
        Assert.Contains("scan.network-throttling", plan.Out);
        Assert.DoesNotContain("scan.nvidia-shader-cache", plan.Out);
        Assert.Equal(10u, _platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        Assert.Equal(0u, valorant.User[ShaderCache]);
        var tweakIds = Journal.List().SelectMany(b => Journal.Load(b.Id)!.Entries).Select(e => e.TweakId).ToList();
        Assert.Contains("scan.network-throttling", tweakIds);
        Assert.DoesNotContain(tweakIds, id => id.StartsWith("scan.nvidia", StringComparison.Ordinal));
        // zeroframe scan still offers the fix.
        Assert.Contains("  ! nvidia-shader-cache-valorant ", Run("scan").Out);
    }

    [Fact]
    public void The_checklist_command_shows_the_Nvidia_cache_row()
    {
        ValorantCacheOff();

        var (code, output, _) = Run("checklist");

        Assert.Equal(0, code);
        var lines = Lines(output);
        var row = Assert.Single(lines, l => l.Contains("Check the shader cache", StringComparison.Ordinal));
        Assert.StartsWith("  !", row);
        Assert.EndsWith("Profile \"VALORANT-Win64-Shipping.exe\" of VALORANT: Shader Cache = Off (driver default: On)", row);
        Assert.Contains(lines, l => l.Contains(NvidiaAudit.PerGameStatement, StringComparison.Ordinal));
        Assert.Contains("          [nvidia.shader-cache]", lines);
    }

    private static List<string> Lines(string output) => [.. output.Split('\n').Select(line => line.TrimEnd('\r'))];

    /// <summary>The lines hold <paramref name="block"/>, one line after another, from the first line that is its first line.</summary>
    private static void AssertFollow(List<string> lines, params string[] block)
    {
        var start = lines.IndexOf(block[0]);
        Assert.True(start >= 0, $"No line \"{block[0]}\".");
        Assert.Equal(block, lines.Skip(start).Take(block.Length));
    }

    private JsonElement[] ChangeRecords => _changeLogLazy.IsValueCreated && File.Exists(_changeLogLazy.Value.Current)
        ? ChangeLogWriterTests.ReadRecords(_changeLogLazy.Value.Current)
        : [];

    private byte[] ChangeLogBytes => _changeLogLazy.IsValueCreated && File.Exists(_changeLogLazy.Value.Current)
        ? File.ReadAllBytes(_changeLogLazy.Value.Current)
        : [];

    private void AssertNoChangeLog()
    {
        if (_changeLogLazy.IsValueCreated)
            Assert.All(_changeLogLazy.Value.Leaves, path => Assert.False(File.Exists(path)));
    }

    private static string? Text(JsonElement record, string field) => record.GetProperty(field).GetString();

    private static void AssertChangeRun(JsonElement[] records, string batchId, string runKind, string status, string? runId = null)
    {
        Assert.NotEmpty(records);
        Assert.All(records, record =>
        {
            Assert.Equal("cli", Text(record, "process"));
            Assert.Equal(batchId, Text(record, "batchId"));
            Assert.Equal("tweaks", Text(record, "batchKind"));
            Assert.Equal(runKind, Text(record, "runKind"));
            Assert.Equal(runId, Text(record, "runId"));
        });
        var terminal = Assert.Single(records, record => Text(record, "event") == (runKind == "revert" ? "revert" : "apply"));
        Assert.Equal(status, Text(terminal, "status"));
    }

    private (int Code, string Out, string Error) RunAtConfirmation(Action confirming, params string[] args) =>
        RunAtConfirmation("Undo ", confirming, args);

    /// <summary>
    /// Runs a command and calls <paramref name="confirming"/> at its question: when it prints the first line that starts with
    /// <paramref name="shown"/>, one of the lines that it prints before the question.
    /// </summary>
    private (int Code, string Out, string Error) RunAtConfirmation(string shown, Action confirming, params string[] args)
    {
        var called = false;
        var result = RunOn(() => _platform.Context, text =>
        {
            if (called || !text.StartsWith(shown, StringComparison.Ordinal))
                return;
            called = true;
            Assert.Null(Lease().Current());
            confirming();
        }, args);
        Assert.True(called);
        return result;
    }

    private sealed class ObservedOutput(Action<string>? observe) : StringWriter
    {
        public override void WriteLine(string? value)
        {
            base.WriteLine(value);
            if (value is not null)
                observe?.Invoke(value);
        }
    }

    /// <summary>A live dependency pair: the offline maps service tweak needs the Maps app tweak, so undoing the app undoes both.</summary>
    private const string MapsApp = "apps.maps", MapsService = "services.maps-broker";

    private void AppendMapsServiceDependent(string batchId, EntryStatus status = EntryStatus.Applied)
    {
        var batch = Journal.Load(batchId)!;
        var tweak = Catalog.Find(MapsService)!;
        var op = Assert.Single(tweak.Operations);
        var handler = HandlerSet.CreateDefault(_platform.Context).For(op);
        var entry = new JournalEntry
        {
            Seq = batch.Entries.Max(e => e.Seq) + 1, TweakId = tweak.Id, OpIndex = 0,
            Description = handler.Describe(op), Operation = op, Snapshot = handler.Capture(op),
            At = DateTimeOffset.UtcNow, Status = EntryStatus.Pending,
        };
        Journal.SaveEntry(batchId, entry);
        if (status == EntryStatus.Applied)
            handler.Apply(op);
        entry.Status = status;
        Journal.SaveEntry(batchId, entry);
    }

    private void SetOperation(string batchId, int seq, string operation)
    {
        using var connection = _db.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = "UPDATE journal_entry SET operation = $operation WHERE batch_id = $batch AND seq = $seq;";
        command.Parameters.AddWithValue("$operation", operation);
        command.Parameters.AddWithValue("$batch", batchId);
        command.Parameters.AddWithValue("$seq", seq);
        Assert.Equal(1, command.ExecuteNonQuery());
    }

    /// <summary>A profile file that selects only <paramref name="ids"/>.</summary>
    private string Profile(params string[] ids) =>
        _folder.Write("profile.json", JsonSerializer.Serialize(new Selection { Profiles = [], Include = ids }, ZeroframeJson.Options));

    private (int Code, string Out, string Error) Apply(params string[] ids) => Run("apply", "--profile", Profile(ids), "--yes", "--no-restore-point");

    private TweakState State(Tweak tweak) => new TweakEngine(_platform.Context, Journal).Evaluate(tweak).State;

    /// <summary>A moderate tweak without dependencies that the fake doesn't have yet.</summary>
    private Tweak Fresh() => Catalog.Tweaks.First(t => t.Tier == Tier.Moderate && t.DependsOn.Length == 0 && t.Category != "apps"
        && State(t) == TweakState.NotApplied);

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ChangeLog_read_only_and_dry_run_commands_leave_the_fake_PC_and_log_untouched(bool elevated)
    {
        var tweak = Fresh();
        var profile = Profile(tweak.Id);
        var before = _platform.Dump();
        _elevated = elevated;
        string[][] commands =
        [
            ["plan", "--profile", profile],
            ["plan"],
            ["apply", "--profile", profile, "--dry-run"],
            ["scan"],
        ];

        foreach (var command in commands)
        {
            var result = Run(command);
            Assert.Equal(0, result.Code);
            Assert.Equal("", result.Error);
        }
        if (elevated)
            Assert.Equal(0, Run("history").Code);

        Assert.Equal(before, _platform.Dump());
        Assert.Empty(Journal.List());
        Assert.Null(new SettingsStore(_db.Database).Get<Selection>(SettingsStore.SelectionKey));
        Assert.Null(Lease().Current());
        AssertNoChangeLog();
    }

    [Fact]
    public void ChangeLog_every_mutation_requires_elevation_before_it_can_log_or_change_anything()
    {
        var tweak = Fresh();
        var batchId = new TweakEngine(_platform.Context, Journal).Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var before = _platform.Dump();
        _elevated = false;
        string[][] commands =
        [
            ["apply", "--profile", Profile(Fresh().Id), "--yes", "--no-restore-point"],
            ["setup", "--yes", "--no-restore-point"],
            ["scan", "--fix", "all", "--yes", "--no-restore-point"],
            ["revert", batchId, "--yes"],
            ["revert", "--all", "--yes"],
        ];

        foreach (var command in commands)
            Assert.Throws<NeedsAdminException>(() => Run(command));

        Assert.Equal(before, _platform.Dump());
        Assert.Equal(batchId, Assert.Single(Journal.List()).Id);
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        Assert.Null(Lease().Current());
        AssertNoChangeLog();
    }

    [Fact]
    public void ChangeLog_no_work_apply_and_undo_do_not_start_a_diagnostic_run()
    {
        var tweak = Fresh();
        var before = _platform.Dump();
        Assert.Equal(0, Run("revert", "--all", "--yes").Code);
        AssertNoChangeLog();
        var engine = new TweakEngine(_platform.Context, Journal);
        var batchId = engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;

        var applied = Apply(tweak.Id);

        Assert.Equal(0, applied.Code);
        Assert.Contains("Nothing to change: everything selected is already in place.", applied.Out);
        Assert.Equal(TweakState.Applied, State(tweak));
        Assert.Equal(batchId, Assert.Single(Journal.List()).Id);
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        AssertNoChangeLog();
        Assert.Empty(engine.Revert(Journal.Load(batchId)!).Errors);
        Assert.Equal(0, Run("revert", batchId, "--yes").Code);
        Assert.Equal(0, Run("revert", "--all", "--yes").Code);
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
        Assert.Null(Lease().Current());
        AssertNoChangeLog();
    }

    [Theory]
    [InlineData("apply")]
    [InlineData("setup")]
    [InlineData("scan")]
    [InlineData("revert")]
    [InlineData("all")]
    public void ChangeLog_sink_failure_warns_only_on_stderr_preserves_the_mutation_and_recovers(string command)
    {
        const string warning = "Change log unavailable; undo history is separate.";
        var seed = Catalog.Find("telemetry.diagnostic-data")!;
        Assert.Equal(0, Apply(seed.Id).Code);
        var seedId = Assert.Single(Journal.List()).Id;
        var next = Catalog.Find(MapsApp)!;
        if (command == "scan")
            _platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        var beforeLog = ChangeLogBytes;
        string[] args = command switch
        {
            "apply" => ["apply", "--profile", Profile(next.Id), "--yes", "--no-restore-point"],
            "setup" => ["setup", "--include", next.Id, "--yes", "--no-restore-point"],
            "scan" => ["scan", "--fix", "network-throttling", "--yes", "--no-restore-point"],
            "revert" => ["revert", seedId, "--yes"],
            "all" => ["revert", "--all", "--yes"],
            _ => throw new ArgumentOutOfRangeException(nameof(command)),
        };

        using (File.Open(_changeLog.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var result = Run(args);

            Assert.Equal(0, result.Code);
            Assert.Equal(warning + Environment.NewLine, result.Error);
            Assert.DoesNotContain(warning, result.Out);
            Assert.Equal(beforeLog, ChangeLogBytes);
        }

        Assert.Null(Lease().Current());
        if (command is "apply" or "setup")
            Assert.Equal(TweakState.Applied, State(next));
        if (command == "scan")
            Assert.Equal(10u, _platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        if (command is "revert" or "all")
        {
            Assert.Equal(TweakState.NotApplied, State(seed));
            Assert.All(Journal.Load(seedId)!.Entries, entry => Assert.False(entry.NeedsUndo));
        }
        else
        {
            Assert.All(Journal.List(), batch => Assert.True(batch.Active > 0));
            Assert.All(Journal.List().SelectMany(batch => Journal.Load(batch.Id)!.Entries), entry => Assert.Equal(EntryStatus.Applied, entry.Status));
        }

        var beforeRecovery = ChangeRecords.Length;
        var recovery = command is "revert" or "all" ? Apply(seed.Id) : Run("revert", seedId, "--yes");

        Assert.Equal(0, recovery.Code);
        Assert.Equal("", recovery.Error);
        var recoveredId = command is "revert" or "all" ? Journal.List()[0].Id : seedId;
        AssertChangeRun(ChangeRecords.Skip(beforeRecovery).ToArray(), recoveredId, command is "revert" or "all" ? "apply" : "revert", "succeeded");
        Assert.Equal(command is "revert" or "all" ? TweakState.Applied : TweakState.NotApplied, State(seed));
        Assert.Null(Lease().Current());
    }

    [Fact]
    public void Running_as_another_account_says_so_and_changes_only_the_machine()
    {
        var user = Catalog.Find("ai.copilot-button")!;
        var other = Catalog.Find("ai.recall-user")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;
        // The signed-in user's own run, made from their account.
        var mine = new TweakEngine(_platform.Context, Journal).Apply([user], new ApplyOptions { CreateRestorePoint = false, UserSid = "S-1-5-21-1-2-3-1001" }).BatchId!;
        var machineChanges = new TweakEngine(_platform.Context, Journal).Evaluate(machine).Pending.Count();
        _otherAccount = new OtherAccount(@"PC\admin", @"PC\you");

        var (code, output, error) = Apply(other.Id, machine.Id);

        Assert.Equal(0, code);
        Assert.Contains(_otherAccount.Notice, error);
        // The plan and the question count only what is made.
        Assert.Contains($"{machineChanges} changes in 1 tweaks:", output);
        Assert.Contains($"Left out, as your own settings: {other.Title}.", output);
        Assert.Contains($"Skipped {other.Id}: {_otherAccount.Message}", output);
        Assert.Equal((TweakState.Applied, TweakState.NotApplied), (State(machine), State(other)));
        var applied = Assert.Single(Journal.List(), batch => batch.Id != mine);
        AssertChangeRun(ChangeRecords, applied.Id, "apply", "succeeded");
        Assert.Equal("succeeded", Text(Assert.Single(ChangeRecords, record => Text(record, "event") == "tweak" && Text(record, "tweakId") == machine.Id), "status"));
        var afterApply = ChangeLogBytes;
        var nothing = Apply(other.Id);
        Assert.Equal(0, nothing.Code);
        Assert.Contains("Nothing to change but your own settings, which are left out.", nothing.Out);
        Assert.Equal(afterApply, ChangeLogBytes);
        var beforeUndo = ChangeRecords.Length;
        // Undo leaves the signed-in user's own change, for their account to undo: running it again here can't help.
        var undo = Run("revert", mine, "--yes");
        Assert.Equal(3, undo.Code);
        Assert.Contains("  Left: ", undo.Out);
        Assert.Contains("own settings", undo.Out);
        Assert.DoesNotContain("Run the same command again", undo.Out);
        Assert.Equal(TweakState.Applied, State(user));
        AssertChangeRun(ChangeRecords.Skip(beforeUndo).ToArray(), mine, "revert", "partial");
        var beforeAll = ChangeRecords.Length;
        // So does undoing everything, which undoes this account's run as usual.
        var all = Run("revert", "--all", "--yes");
        Assert.Equal(3, all.Code);
        Assert.Contains("  Left: ", all.Out);
        Assert.Equal((TweakState.Applied, TweakState.NotApplied), (State(user), State(machine)));
        var allRecords = ChangeRecords.Skip(beforeAll).ToArray();
        Assert.Equal(new[] { applied.Id, mine }, allRecords.Select(record => Text(record, "batchId")));
        var runId = Assert.IsType<string>(Text(allRecords[0], "runId"));
        Assert.False(string.IsNullOrWhiteSpace(runId));
        Assert.DoesNotContain(runId, new[] { applied.Id, mine });
        AssertChangeRun([allRecords[0]], applied.Id, "revert", "succeeded", runId);
        AssertChangeRun([allRecords[1]], mine, "revert", "partial", runId);
    }

    [Fact]
    public void Running_as_another_account_setup_makes_only_the_machines_changes()
    {
        var user = Catalog.Find("ai.copilot-button")!;
        var machine = Catalog.Find("telemetry.diagnostic-data")!;
        _otherAccount = new OtherAccount(@"PC\admin", @"PC\you");

        var (code, output, error) = Run("setup", "--yes", "--no-restore-point");

        Assert.Equal(0, code);
        // Once, however often setup reads the database.
        Assert.Single(error.Split('\n'), l => l.TrimEnd('\r') == _otherAccount.Notice);
        Assert.Contains(user.Title, Assert.Single(output.Split('\n'), l => l.StartsWith("Left out, as your own settings: ", StringComparison.Ordinal)));
        Assert.Equal((TweakState.NotApplied, TweakState.Applied), (State(user), State(machine)));
        AssertChangeRun(ChangeRecords, Assert.Single(Journal.List()).Id, "setup", "succeeded");
    }

    [Fact]
    public void Running_as_another_account_scan_leaves_a_fix_to_the_users_own_settings_out()
    {
        // The monitor's rate is saved to the user's own profile; network throttling is the machine's.
        _sources.Screens[0] = _sources.Screens[0] with { RefreshHz = 60.0 };
        _platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        _otherAccount = new OtherAccount(@"PC\admin", @"PC\you");
        const string leftOut = "Left out, as your own settings: Every monitor at its top refresh rate.";

        var only = Run("scan", "--fix", "refresh-below-max", "--yes", "--no-restore-point");

        Assert.Equal(0, only.Code);
        Assert.Contains(_otherAccount.Notice, only.Error);
        Assert.Contains(leftOut, only.Out);
        Assert.Contains("Nothing to fix but your own settings, which are left out.", only.Out);
        Assert.Empty(Journal.List());
        AssertNoChangeLog();
        var both = Run("scan", "--fix", "refresh-below-max,network-throttling", "--yes", "--no-restore-point");
        Assert.Equal(0, both.Code);
        Assert.Contains(leftOut, both.Out);
        Assert.Equal(10u, _platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        Assert.Equal(60u, Assert.Single(_platform.Displays.Screens, d => d.Name == "LG ULTRAGEAR").Hz);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        AssertChangeRun(ChangeRecords, batch.Id, "scanFix", "succeeded");
        Assert.Equal(Assert.Single(batch.Entries.Select(entry => entry.TweakId).Distinct(StringComparer.Ordinal)),
            Text(Assert.Single(ChangeRecords, record => Text(record, "event") == "tweak" && Text(record, "status") == "succeeded"), "tweakId"));
    }

    [Fact]
    public void Every_change_refuses_while_another_Zeroframe_holds_the_lease()
    {
        var tweak = Fresh();
        Assert.Equal(0, Apply(tweak.Id).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        Assert.Null(Lease().Current());
        _platform.Registry.Set(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex", RegValue.Dword(0xFFFFFFFF));
        var next = Fresh();
        var profile = Profile(next.Id);
        var saved = new SettingsStore(_db.Database).Get<Selection>(SettingsStore.SelectionKey)!;
        var beforeLog = ChangeLogBytes;
        // The app, or Zeroframe's service cleaning up after a game session.
        using var held = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(new("app", LeasePurpose.Apply, []))).Owner;

        string[][] commands =
        [
            ["apply", "--profile", profile, "--yes", "--no-restore-point"],
            ["setup", "--yes", "--no-restore-point"],
            ["scan", "--fix", "all", "--yes", "--no-restore-point"],
            ["revert", batchId, "--yes"],
            ["revert", "--all", "--yes"],
        ];
        foreach (var command in commands)
        {
            var refused = Assert.Throws<ChangeRefusedException>(() => Run(command));
            Assert.Equal((LeaseHold.Busy, false), (refused.Message, refused.SessionOpen));
        }

        // Refused before anything changed: the selection, the PC and the journal are as they were.
        Assert.Equal(saved.Include, new SettingsStore(_db.Database).Get<Selection>(SettingsStore.SelectionKey)!.Include);
        Assert.Equal((TweakState.NotApplied, TweakState.Applied), (State(next), State(tweak)));
        Assert.Equal(0xFFFFFFFFu, _platform.Registry.Get(RegHive.HKLM, Scanner.Mmcss, "NetworkThrottlingIndex")!.ToNative());
        Assert.Single(Journal.List());
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void Undo_everything_waits_for_an_open_game_session()
    {
        var tweak = Fresh();
        Apply(tweak.Id);
        TestSessions.Open(_db.Database, "s1");
        var beforeLog = ChangeLogBytes;

        var refused = Assert.Throws<ChangeRefusedException>(() => Run("revert", "--all", "--yes"));

        Assert.Equal((LeaseHold.UndoEverythingWaits, true), (refused.Message, refused.SessionOpen));
        Assert.Equal(TweakState.Applied, State(tweak));
        Assert.Equal(beforeLog, ChangeLogBytes);
        TestSessions.End(_db.Database, "s1");
        Assert.Equal(0, Run("revert", "--all", "--yes").Code);
        Assert.Equal(TweakState.NotApplied, State(tweak));
    }

    [Fact]
    public void A_change_a_game_session_holds_is_skipped_and_what_it_needs_still_applies()
    {
        TestSessions.Open(_db.Database, "s1", SessionResources.Keys(Catalog.Find(MapsService)!.Operations).ToArray());

        var (code, output, _) = Apply(MapsService);

        Assert.Equal(0, code);
        // No session action changes the service, so the message names none.
        Assert.Contains($"Skipped {MapsService}: Close the game first: a game session is using this.{Environment.NewLine}", output);
        Assert.Equal((TweakState.Applied, TweakState.NotApplied), (State(Catalog.Find(MapsApp)!), State(Catalog.Find(MapsService)!)));
    }

    [Fact]
    public void Installs_wait_while_a_game_session_is_open()
    {
        const string psp = @"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00\4&1fde7688&0&0141";
        var entry = DriverUpdates.Find(DriverUpdates.AmdPsp)!;
        var old = _platform.Drivers.AddPackage(null, "amdpsp.inf_amd64_old", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "4.13.0.0", new(2020, 3, 6));
        _platform.Drivers.AddDevice(psp, old.Store.PublishedName);
        _platform.WindowsUpdate.AddOffer("amdpsp.inf_amd64_new", "amdpsp.inf", entry.HardwareId, entry.ClassName, entry.ClassGuid,
            entry.Providers[0], "5.46.0.0", new(2026, 3, 2));
        TestSessions.Open(_db.Database, "s1");

        var (code, output, _) = Apply("drivers.amd-psp");

        Assert.Equal(0, code);
        Assert.Contains($"Skipped drivers.amd-psp: {LeaseHold.InstallsWait}", output);
        Assert.Equal((0, "4.13.0.0"), (_platform.WindowsUpdate.Installs, _platform.Drivers.Devices[psp].Version));
        TestSessions.End(_db.Database, "s1");
        Apply("drivers.amd-psp");
        Assert.Equal("5.46.0.0", _platform.Drivers.Devices[psp].Version);
    }

    [Fact]
    public void Plan_with_a_saved_selection_naming_the_removed_Realtek_driver_notes_it_and_installs_nothing()
    {
        // Saved by an earlier version, which offered the Realtek driver.
        new SettingsStore(_db.Database).Set(SettingsStore.SelectionKey, new Selection { Include = ["drivers.realtek-lan"] });
        var before = _platform.Dump();

        var (code, output, error) = Run("plan");

        Assert.Equal((0, ""), (code, error));
        Assert.Contains("  Note:       Skipped \"drivers.realtek-lan\": this version has no tweak with that id.", output);
        Assert.DoesNotContain("Realtek Ethernet driver", output);
        Assert.Equal(before, _platform.Dump());
        Assert.Equal(0, _platform.WindowsUpdate.Installs);
    }

    [Fact]
    public void An_undo_reads_the_batches_again_once_it_holds_the_lease()
    {
        var tweak = Fresh();
        Apply(tweak.Id);
        var batchId = Assert.Single(Journal.List()).Id;
        var beforeLog = ChangeLogBytes;

        // While the question waited, the app undid the batch and applied the tweak again in a batch of its own. The revert
        // first needs the PC once it holds the lease.
        var (code, output, _) = RunOn(() =>
        {
            var engine = new TweakEngine(_platform.Context, Journal);
            engine.Revert(Journal.Load(batchId)!);
            engine.Apply([tweak], new ApplyOptions { CreateRestorePoint = false });
            return _platform.Context;
        }, "revert", batchId, "--yes");

        Assert.Equal(0, code);
        Assert.Contains("Nothing left to undo", output);
        Assert.Equal(TweakState.Applied, State(tweak));
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void An_undo_a_game_session_holds_waits_and_says_to_close_the_game()
    {
        Apply(MapsService);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        var held = Assert.Single(batch.Entries, e => e.TweakId == MapsService);
        TestSessions.Open(_db.Database, "s1", SessionResources.Keys(held.Operation).ToArray());

        var (code, output, _) = Run("revert", batch.Id, "--tweak", MapsService, "--yes");

        Assert.Equal(3, code);
        Assert.Contains($"{held.Description}: Close the game first: a game session is using this.", output);
        Assert.Equal(TweakState.Applied, State(Catalog.Find(MapsService)!));
    }

    [Fact]
    public void Revert_leaves_a_game_session_batch_to_the_service()
    {
        var batch = new JournalBatch
        {
            Id = TweakEngine.NewBatchId(TimeProvider.System), CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName,
            User = Environment.UserName, Kind = BatchKind.Session, SessionId = "s1",
        };
        Journal.CreateBatch(batch);

        var (code, _, error) = Run("revert", batch.Id, "--yes");

        Assert.Equal(1, code);
        Assert.Equal(TweakEngine.RevertRefusal(batch), error.Trim());
        AssertNoChangeLog();
    }

    [Fact]
    public void Targeted_undo_names_same_batch_dependents_and_leases_their_resources()
    {
        var before = _platform.Dump();
        Assert.Equal(0, Apply(MapsService).Code);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        var dependent = Catalog.Find(MapsService)!;
        LeaseInfo? held = null;
        var beforeUndo = ChangeRecords.Length;

        var result = RunOn(() => _platform.Context, text =>
        {
            if (text == $"Batch {batch.Id}")
                held = Lease().Current();
        }, "revert", batch.Id, "--tweak", MapsApp, "--yes");

        Assert.Equal(0, result.Code);
        Assert.Contains($"  Also undo: {dependent.Title}", result.Out);
        Assert.True(result.Out.IndexOf($"Also undo: {dependent.Title}", StringComparison.Ordinal)
            < result.Out.IndexOf($"Undo {batch.Entries.Count} changes?", StringComparison.Ordinal));
        Assert.Contains($"  Dependent undo completed: {dependent.Title}", result.Out);
        Assert.DoesNotContain("Dependent still needs undo", result.Out);
        Assert.NotNull(held);
        Assert.Equal(LeasePurpose.Revert, held.Purpose);
        Assert.Equal(SessionResources.Keys(batch.Entries.Select(e => e.Operation)).Order(StringComparer.Ordinal),
            held.Resources.Order(StringComparer.Ordinal));
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.Load(batch.Id)!.Entries, entry => Assert.False(entry.NeedsUndo));
        AssertChangeRun(ChangeRecords.Skip(beforeUndo).ToArray(), batch.Id, "revert", "succeeded");
    }

    [Fact]
    public void A_held_dependent_is_reported_as_still_needing_undo_and_the_same_command_retries_it()
    {
        Assert.Equal(0, Apply(MapsService).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        var dependent = Catalog.Find(MapsService)!;
        var held = Assert.Single(Journal.Load(batchId)!.Entries, e => e.TweakId == MapsService);
        TestSessions.Open(_db.Database, "dependent-held", SessionResources.Keys(dependent.Operations).ToArray());
        var before = _platform.Dump();

        var result = Run("revert", batchId, "--tweak", MapsApp, "--yes");

        Assert.Equal(3, result.Code);
        Assert.Contains($"  Also undo: {dependent.Title}", result.Out);
        Assert.Contains($"  Dependent still needs undo: {dependent.Title}", result.Out);
        Assert.DoesNotContain("Dependent undo completed", result.Out);
        Assert.Contains($"{held.Description}: Close the game first: a game session is using this.", result.Out);
        Assert.Contains("Run the same command again", result.Out);
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.True(entry.NeedsUndo));
        TestSessions.End(_db.Database, "dependent-held");

        var retry = Run("revert", batchId, "--tweak", MapsApp, "--yes");

        Assert.Equal(0, retry.Code);
        Assert.Contains($"  Dependent undo completed: {dependent.Title}", retry.Out);
        Assert.DoesNotContain("Dependent still needs undo", retry.Out);
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Fact]
    public void Targeted_undo_retries_when_only_a_dependent_still_needs_undo()
    {
        Assert.Equal(0, Apply(MapsService).Code);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        // A batch left by the old prerequisite-only undo behavior.
        var handlers = HandlerSet.CreateDefault(_platform.Context);
        foreach (var entry in batch.Entries.Where(e => e.TweakId == MapsApp).Reverse())
        {
            var handler = handlers.For(entry.Operation);
            if (handler is IRecordingHandler recording)
                recording.Restore(entry.Operation, entry.Snapshot, default);
            else
                handler.Restore(entry.Operation, entry.Snapshot);
            entry.Status = EntryStatus.Reverted;
            Journal.SaveEntry(batch.Id, entry);
        }
        var pending = batch.Entries.Count(e => e.NeedsUndo);
        Assert.True(pending > 0);

        var result = Run("revert", batch.Id, "--tweak", MapsApp, "--yes");

        Assert.Equal(0, result.Code);
        Assert.Contains($"Undo {pending} changes?", result.Out);
        Assert.Contains($"  Also undo: {Catalog.Find(MapsService)!.Title}", result.Out);
        Assert.Contains("Dependent undo completed", result.Out);
        Assert.DoesNotContain("Nothing to undo", result.Out);
        Assert.All(Journal.Load(batch.Id)!.Entries, entry => Assert.False(entry.NeedsUndo));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void A_named_undo_refuses_an_appended_dependent_after_confirmation(bool targeted)
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        var beforeLog = ChangeLogBytes;
        string? afterAppend = null;
        var command = targeted
            ? new[] { "revert", batchId, "--tweak", MapsApp, "--yes" }
            : ["revert", batchId, "--yes"];

        var result = RunAtConfirmation(() =>
        {
            AppendMapsServiceDependent(batchId);
            afterAppend = _platform.Dump();
        }, command);

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.Contains("Refresh", result.Error);
        Assert.DoesNotContain($"Batch {batchId}", result.Out);
        Assert.Equal(afterAppend, _platform.Dump());
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.True(entry.NeedsUndo));
        Assert.Null(Lease().Current());
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void The_confirmed_extent_includes_entries_that_no_longer_need_undo(bool all)
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        var before = _platform.Dump();
        var beforeLog = ChangeLogBytes;
        var command = all ? new[] { "revert", "--all", "--yes" } : ["revert", batchId, "--yes"];

        var result = RunAtConfirmation(() => AppendMapsServiceDependent(batchId, EntryStatus.RolledBack), command);

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.Equal(before, _platform.Dump());
        Assert.Contains(Journal.Load(batchId)!.Entries, entry => entry.NeedsUndo);
        Assert.DoesNotContain("Restored ", result.Out);
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Undo_everything_rejects_a_newer_batch_on_the_same_setting_before_restoring_any_snapshot(bool targeted)
    {
        var tweak = Catalog.Find("telemetry.diagnostic-data")!;
        var op = tweak.Operations.OfType<RegistryOp>().First();
        Assert.Equal(0, Apply(tweak.Id).Code);
        var oldId = Assert.Single(Journal.List()).Id;
        var beforeLog = ChangeLogBytes;
        string? afterApply = null;

        var command = targeted
            ? new[] { "revert", "--all", "--tweak", tweak.Id, "--yes" }
            : ["revert", "--all", "--yes"];
        var result = RunAtConfirmation(() =>
        {
            _platform.Registry.Set(op.Hive, op.Path, op.Name, RegValue.Dword(77));
            var applied = new TweakEngine(_platform.Context, Journal).Apply([tweak], new ApplyOptions { CreateRestorePoint = false });
            Assert.NotNull(applied.BatchId);
            Assert.NotEqual(oldId, applied.BatchId);
            afterApply = _platform.Dump();
        }, command);

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.DoesNotContain("Batch ", result.Out);
        Assert.DoesNotContain("Restored ", result.Out);
        Assert.Equal(afterApply, _platform.Dump());
        Assert.Equal(2, Journal.List().Count);
        Assert.All(Journal.List(), summary => Assert.True(summary.Active > 0));
        Assert.Null(Lease().Current());
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void Undo_everything_validates_older_extents_before_it_restores_a_newer_batch()
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        var olderId = Assert.Single(Journal.List()).Id;
        Assert.Equal(0, Apply("telemetry.diagnostic-data").Code);
        Assert.Equal(olderId, Journal.List()[^1].Id);
        var beforeLog = ChangeLogBytes;
        string? afterAppend = null;

        var result = RunAtConfirmation(() =>
        {
            AppendMapsServiceDependent(olderId);
            afterAppend = _platform.Dump();
        }, "revert", "--all", "--yes");

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.DoesNotContain("Batch ", result.Out);
        Assert.Equal(afterAppend, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.True(summary.Active > 0));
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Undo_everything_allows_an_already_undone_or_missing_batch_to_shrink_the_confirmation(bool remove)
    {
        var before = _platform.Dump();
        Assert.Equal(0, Apply(MapsApp).Code);
        Assert.Equal(0, Apply("telemetry.diagnostic-data").Code);
        var id = Journal.List()[0].Id;

        var result = RunAtConfirmation(() =>
        {
            Assert.Empty(new TweakEngine(_platform.Context, Journal).Revert(Journal.Load(id)!).Errors);
            if (remove)
            {
                using var connection = _db.Database.Open();
                using var command = connection.CreateCommand();
                command.CommandText = "DELETE FROM batch WHERE id = $id;";
                command.Parameters.AddWithValue("$id", id);
                Assert.Equal(1, command.ExecuteNonQuery());
            }
        }, "revert", "--all", "--yes");

        Assert.Equal(0, result.Code);
        Assert.Equal("", result.Error);
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.Equal(0, summary.Active));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Undo_everything_rejects_readability_changes_before_any_restore(bool unreadableAtConfirmation)
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        Assert.Equal(0, Apply("telemetry.diagnostic-data").Code);
        var oldest = Journal.Load(Journal.List()[^1].Id)!;
        var entry = oldest.Entries[0];
        var operation = JsonSerializer.Serialize(entry.Operation, ZeroframeJson.Options);
        const string unreadable = """{"kind":"futureOperation"}""";
        if (unreadableAtConfirmation)
            SetOperation(oldest.Id, entry.Seq, unreadable);
        var before = _platform.Dump();
        var beforeLog = ChangeLogBytes;

        var result = RunAtConfirmation(() => SetOperation(oldest.Id, entry.Seq, unreadableAtConfirmation ? operation : unreadable),
            "revert", "--all", "--yes");

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.DoesNotContain("Batch ", result.Out);
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.True(summary.Active > 0));
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void Undo_everything_skips_a_batch_that_stays_unreadable()
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        var unreadable = Journal.Load(Assert.Single(Journal.List()).Id)!;
        SetOperation(unreadable.Id, unreadable.Entries[0].Seq, """{"kind":"futureOperation"}""");
        Assert.Equal(0, Apply("telemetry.diagnostic-data").Code);
        var beforeUndo = ChangeRecords.Length;
        var readableId = Journal.List()[0].Id;

        var result = Run("revert", "--all", "--yes");

        Assert.Equal(3, result.Code);
        Assert.Contains($"Can't read batch {unreadable.Id}", result.Out);
        Assert.DoesNotContain($"Batch {unreadable.Id}", result.Out);
        Assert.True(Journal.List().Single(b => b.Id == unreadable.Id).Active > 0);
        Assert.Equal(TweakState.NotApplied, State(Catalog.Find("telemetry.diagnostic-data")!));
        var records = ChangeRecords.Skip(beforeUndo).ToArray();
        var runId = Assert.IsType<string>(Text(Assert.Single(records), "runId"));
        AssertChangeRun(records, readableId, "revert", "succeeded", runId);
        var afterUndo = ChangeLogBytes;
        Assert.Equal(3, Run("revert", "--all", "--yes").Code);
        Assert.Equal(afterUndo, ChangeLogBytes);
    }

    [Fact]
    public void Undo_everything_restores_its_validated_batches_newest_first()
    {
        var tweak = Catalog.Find("telemetry.diagnostic-data")!;
        var op = tweak.Operations.OfType<RegistryOp>().First();
        var before = _platform.Dump();
        Assert.Equal(0, Apply(tweak.Id).Code);
        var oldId = Assert.Single(Journal.List()).Id;
        _platform.Registry.Set(op.Hive, op.Path, op.Name, RegValue.Dword(77));
        var newer = new TweakEngine(_platform.Context, Journal).Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var beforeUndo = ChangeRecords.Length;

        var result = Run("revert", "--all", "--yes");

        Assert.Equal(0, result.Code);
        Assert.True(result.Out.IndexOf($"Batch {newer}", StringComparison.Ordinal) < result.Out.IndexOf($"Batch {oldId}", StringComparison.Ordinal));
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.Equal(0, summary.Active));
        var records = ChangeRecords.Skip(beforeUndo).ToArray();
        Assert.Equal(new[] { newer, oldId }, records.Select(record => Text(record, "batchId")));
        var runId = Assert.IsType<string>(Text(records[0], "runId"));
        Assert.False(string.IsNullOrWhiteSpace(runId));
        Assert.DoesNotContain(runId, new[] { newer, oldId });
        AssertChangeRun([records[0]], newer, "revert", "succeeded", runId);
        AssertChangeRun([records[1]], oldId, "revert", "succeeded", runId);

        Assert.Equal(0, Apply(tweak.Id).Code);
        var nextOld = Journal.List()[0].Id;
        _platform.Registry.Set(op.Hive, op.Path, op.Name, RegValue.Dword(77));
        var nextNew = new TweakEngine(_platform.Context, Journal).Apply([tweak], new ApplyOptions { CreateRestorePoint = false }).BatchId!;
        var beforeNextUndo = ChangeRecords.Length;

        Assert.Equal(0, Run("revert", "--all", "--yes").Code);

        var nextRecords = ChangeRecords.Skip(beforeNextUndo).ToArray();
        Assert.Equal(new[] { nextNew, nextOld }, nextRecords.Select(record => Text(record, "batchId")));
        var nextRunId = Assert.IsType<string>(Text(nextRecords[0], "runId"));
        Assert.False(string.IsNullOrWhiteSpace(nextRunId));
        Assert.NotEqual(runId, nextRunId);
        Assert.DoesNotContain(nextRunId, new[] { nextNew, nextOld });
        AssertChangeRun([nextRecords[0]], nextNew, "revert", "succeeded", nextRunId);
        AssertChangeRun([nextRecords[1]], nextOld, "revert", "succeeded", nextRunId);
        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.Equal(0, summary.Active));
        var afterUndo = ChangeLogBytes;
        Assert.Equal(0, Run("revert", "--all", "--yes").Code);
        Assert.Equal(afterUndo, ChangeLogBytes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void A_named_undo_rejects_a_batch_that_becomes_unreadable_during_confirmation(bool targeted)
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        var batch = Journal.Load(Assert.Single(Journal.List()).Id)!;
        var before = _platform.Dump();
        var beforeLog = ChangeLogBytes;
        var command = targeted
            ? new[] { "revert", batch.Id, "--tweak", MapsApp, "--yes" }
            : ["revert", batch.Id, "--yes"];

        var result = RunAtConfirmation(() => SetOperation(batch.Id, batch.Entries[0].Seq, """{"kind":"futureOperation"}"""), command);

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.DoesNotContain("Batch ", result.Out);
        Assert.Equal(before, _platform.Dump());
        Assert.True(Assert.Single(Journal.List()).Active > 0);
        Assert.Null(Lease().Current());
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void Undo_everything_checks_the_complete_active_set_even_for_an_unselected_tweak()
    {
        Assert.Equal(0, Apply(MapsApp).Code);
        string? afterApply = null;
        var beforeLog = ChangeLogBytes;

        var result = RunAtConfirmation(() =>
        {
            var applied = new TweakEngine(_platform.Context, Journal).Apply([Catalog.Find("telemetry.diagnostic-data")!],
                new ApplyOptions { CreateRestorePoint = false });
            Assert.NotNull(applied.BatchId);
            afterApply = _platform.Dump();
        }, "revert", "--all", "--tweak", MapsApp, "--yes");

        Assert.Equal(1, result.Code);
        Assert.Contains("undo history changed", result.Error);
        Assert.DoesNotContain("Batch ", result.Out);
        Assert.Equal(afterApply, _platform.Dump());
        Assert.All(Journal.List(), summary => Assert.True(summary.Active > 0));
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Cancellation_during_undo_confirmation_leases_and_restores_nothing(bool all)
    {
        Assert.Equal(0, Apply(MapsService).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        var before = _platform.Dump();
        var beforeLog = ChangeLogBytes;
        var command = all
            ? new[] { "revert", "--all", "--yes" }
            : ["revert", batchId, "--tweak", MapsApp, "--yes"];

        Assert.Throws<OperationCanceledException>(() => RunOn(() => _platform.Context, text =>
        {
            if (text.StartsWith("Undo ", StringComparison.Ordinal))
                throw new OperationCanceledException();
        }, command));

        Assert.Equal(before, _platform.Dump());
        Assert.All(Journal.Load(batchId)!.Entries, entry => Assert.True(entry.NeedsUndo));
        Assert.Null(Lease().Current());
        Assert.Equal(beforeLog, ChangeLogBytes);
    }

    [Fact]
    public void History_shows_a_batchs_registry_backup_while_it_is_in_effect()
    {
        var engine = new TweakEngine(_platform.Context, Journal);
        var id = engine.Apply([Catalog.Find("telemetry.diagnostic-data")!], new ApplyOptions { CreateRestorePoint = false }).BatchId!;

        var (code, output, _) = Run("history");

        Assert.Equal(0, code);
        Assert.Contains($"{id}  ", output, StringComparison.Ordinal);
        Assert.Contains($"{Environment.NewLine}      Registry backup: {FakeRegistryBackups.PathOf(id)}{Environment.NewLine}", output, StringComparison.Ordinal);
        engine.Revert(Journal.Load(id)!);
        Assert.DoesNotContain("Registry backup", Run("history").Out, StringComparison.Ordinal);
        AssertNoChangeLog();
    }

    [Fact]
    public void An_admin_command_links_older_batches_to_this_account()
    {
        var id = TweakEngine.NewBatchId(TimeProvider.System);
        // As versions before game sessions wrote it: the account by name only.
        Journal.CreateBatch(new JournalBatch { Id = id, CreatedAt = DateTimeOffset.UtcNow, Machine = Environment.MachineName, User = Environment.UserName });

        Assert.Equal(0, Run("history").Code);

        using var identity = WindowsIdentity.GetCurrent();
        Assert.Equal(identity.User!.Value, Journal.Load(id)!.UserSid);
        AssertNoChangeLog();
    }

    [Fact]
    public void An_admin_command_says_how_to_undo_what_a_game_session_left_on()
    {
        TestSessions.Open(_db.Database, "s1");

        var (_, _, error) = Run("history");
        Assert.Contains("sc start Zeroframe", error);

        // A running service undoes it by itself.
        _platform.Services.State[SessionLeftovers.ServiceName] = new ServiceState(ServiceStart.Automatic, Running: true);
        Assert.Equal("", Run("history").Error);
        AssertNoChangeLog();
    }

    private const string EdgePick = "apps.package.Microsoft.MicrosoftEdge.Stable";

    /// <summary>The notes for what an earlier version saved for Edge: a pick of its package and the catalog's block of its reinstall.</summary>
    private static readonly string[] EdgeNotes =
    [
        $"Note:       Skipped \"{EdgePick}\": Zeroframe doesn't remove Microsoft.MicrosoftEdge.Stable. Widgets and web apps need it.",
        "Note:       Skipped \"apps.edge\": this version has no tweak with that id.",
    ];

    /// <summary>Each note for what an earlier version saved for Edge is printed, once.</summary>
    private static void AssertEdgeNotedOnce(string output) =>
        Assert.All(EdgeNotes, note => Assert.Single(output.Split('\n'), line => line.Trim() == note));

    /// <summary>
    /// Edge on the fake as Windows lists it, Developer-signed and removable, and a profile file that holds what an earlier
    /// version saved for it, with OneDrive's removal.
    /// </summary>
    private string EdgeProfile()
    {
        _platform.Appx.Installed.Add(FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge"));
        return Profile(EdgePick, "apps.edge", "apps.onedrive");
    }

    private bool EdgeInstalled => _platform.Appx.Installed.Any(p => p.Name == "Microsoft.MicrosoftEdge.Stable");

    [Fact]
    public void Planning_or_applying_a_profile_with_Edge_notes_it_and_leaves_Edge_installed()
    {
        var profile = EdgeProfile();

        var plan = Run("plan", "--profile", profile);
        var applied = Run("apply", "--profile", profile, "--yes", "--no-restore-point");

        Assert.Equal((0, 0), (plan.Code, applied.Code));
        AssertEdgeNotedOnce(plan.Out);
        Assert.DoesNotContain("Remove app Microsoft.MicrosoftEdge", plan.Out);
        AssertEdgeNotedOnce(applied.Out);
        Assert.True(EdgeInstalled);
    }

    private Selection? SavedSelection => new SettingsStore(_db.Database).Get<Selection>(SettingsStore.SelectionKey);

    /// <summary>A selection saved as an earlier version saved it, with a pick of Edge and the block of its reinstall.</summary>
    private void SaveEdgeSelection()
    {
        _platform.Appx.Installed.Add(FakeAppx.Package("Microsoft.MicrosoftEdge.Stable", displayName: "Microsoft Edge"));
        new SettingsStore(_db.Database).Set(SettingsStore.SelectionKey, new Selection { Profiles = [], Include = [EdgePick, "apps.edge", "apps.onedrive"] });
    }

    /// <summary>The selection keeps OneDrive's removal, and neither of the ids an earlier version saved for Edge.</summary>
    private static void AssertWithoutEdge(Selection? selection)
    {
        Assert.NotNull(selection);
        Assert.Contains("apps.onedrive", selection.Include);
        Assert.DoesNotContain(selection.Include.Concat(selection.Exclude), id => id is EdgePick or "apps.edge");
    }

    [Fact]
    public void Applying_a_profile_with_Edge_saves_the_selection_without_Edge()
    {
        var applied = Run("apply", "--profile", EdgeProfile(), "--yes", "--no-restore-point");

        Assert.Equal(0, applied.Code);
        AssertEdgeNotedOnce(applied.Out);
        AssertWithoutEdge(SavedSelection);
    }

    [Fact]
    public void Exporting_a_selection_saved_with_Edge_notes_it_and_writes_the_file_without_Edge()
    {
        SaveEdgeSelection();
        var file = _folder.Track("exported.json");

        var exported = Run("export-profile", file, "--yes");

        Assert.Equal(0, exported.Code);
        AssertEdgeNotedOnce(exported.Out);
        AssertWithoutEdge(Commands.ReadProfile(file));
    }

    /// <summary>
    /// The CLI's other saves go through SelectionEditor.Modify, which drops them: the notes come from the selection as it
    /// was saved, before the edit.
    /// </summary>
    [Theory]
    [InlineData("setup", "--include", "apps.camera", "--yes", "--no-restore-point")]
    [InlineData("setup", "--exclude", "apps.camera", "--yes", "--no-restore-point")]
    [InlineData("select", "--include", "apps.camera")]
    [InlineData("select", "--exclude", "apps.camera")]
    [InlineData("select", "--profiles", "debloat")]
    public void Saving_an_edit_of_a_selection_saved_with_Edge_notes_Edge_and_drops_it(params string[] command)
    {
        SaveEdgeSelection();

        var saved = Run(command);

        Assert.Equal(0, saved.Code);
        AssertEdgeNotedOnce(saved.Out);
        AssertWithoutEdge(SavedSelection);
        // And the edit itself was saved.
        var edited = SavedSelection!;
        Assert.Contains(command[2], command[1] switch { "--include" => edited.Include, "--exclude" => edited.Exclude, _ => edited.Profiles });
        Assert.True(EdgeInstalled);
    }

    /// <summary>A reset writes the default over the saved selection, so the notes come from that before it goes.</summary>
    [Theory]
    [InlineData("select", "--reset")]
    [InlineData("select", "--reset", "--include", "apps.camera")]
    public void Resetting_a_selection_saved_with_Edge_notes_Edge_first(params string[] command)
    {
        SaveEdgeSelection();

        var reset = Run(command);

        Assert.Equal(0, reset.Code);
        AssertEdgeNotedOnce(reset.Out);
        Assert.DoesNotContain(SavedSelection!.Include, id => id is EdgePick or "apps.edge" or "apps.onedrive");
    }

    /// <summary>
    /// A profile file applied replaces the saved selection: its notes come first, each once when the file names the same ids.
    /// </summary>
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void Applying_a_profile_over_a_selection_saved_with_Edge_notes_Edge_once(bool fileHasEdge)
    {
        SaveEdgeSelection();
        var profile = fileHasEdge ? Profile(EdgePick, "apps.edge", "apps.camera") : Profile("apps.camera");

        var applied = Run("apply", "--profile", profile, "--yes", "--no-restore-point");

        Assert.Equal(0, applied.Code);
        AssertEdgeNotedOnce(applied.Out);
        Assert.Equal(["apps.camera"], SavedSelection!.Include);
    }

    [Fact]
    public void Showing_a_selection_saved_with_Edge_notes_Edge_and_saves_nothing()
    {
        SaveEdgeSelection();

        var shown = Run("select");

        Assert.Equal(0, shown.Code);
        AssertEdgeNotedOnce(shown.Out);
        // Nothing changed, so nothing was saved, and the notes show again next time.
        Assert.Contains(EdgePick, SavedSelection!.Include);
    }

    [Theory]
    [InlineData(5, "busy")]
    [InlineData(14, "Check permissions")]
    [InlineData(13, "disk is full")]
    [InlineData(11, "damaged or unreadable")]
    [InlineData(1, "storage error 1")]
    public void Sqlite_errors_are_reported_cleanly_without_raw_SQL_or_stack_traces(int sqliteErrorCode, string expectedSnippet)
    {
        using var error = new StringWriter();

        var code = Program.Run(["history"], error, _ =>
            throw new SqliteException("SQLite Error 1: 'near \"SELECT * FROM batch\": syntax error'", sqliteErrorCode));

        var message = error.ToString();
        Assert.Equal(1, code);
        Assert.Contains("Zeroframe's data file", message, StringComparison.Ordinal);
        Assert.Contains(expectedSnippet, message, StringComparison.Ordinal);
        Assert.DoesNotContain("Zeroframe stopped:", message, StringComparison.Ordinal);
        Assert.DoesNotContain("SqliteException", message, StringComparison.Ordinal);
        Assert.DoesNotContain("SELECT * FROM batch", message, StringComparison.Ordinal);
    }

    [Fact]
    public void Targeted_undo_preview_does_not_initialize_platform_before_confirmation()
    {
        Assert.Equal(0, Apply(MapsService).Code);
        var batchId = Assert.Single(Journal.List()).Id;
        var platformAccessed = false;
        var sawDependent = false;

        Assert.Throws<OperationCanceledException>(() => RunOn(() =>
        {
            platformAccessed = true;
            return _platform.Context;
        }, text =>
        {
            if (text.StartsWith("  Also undo: ", StringComparison.Ordinal))
                sawDependent = true;
            if (text.StartsWith("Undo ", StringComparison.Ordinal))
                throw new OperationCanceledException();
        }, "revert", batchId, "--tweak", MapsApp, "--yes"));

        Assert.True(sawDependent);
        Assert.False(platformAccessed);
    }

    [Fact]
    public void Nvidia_without_driver_does_not_initialize_platform_when_nvidia_is_supplied()
    {
        var nvidia = new FakeNvidia { Available = false };
        var session = new Session(
            () => throw new InvalidOperationException("Platform should not be initialized when no NVIDIA driver is available."),
            elevated: false,
            () => throw new InvalidOperationException("Nvidia needs no database."),
            () => _sources,
            new FakeBootInfo(),
            () => null,
            nvidia: nvidia)
        {
            GameSettingsFolders = [],
        };

        var (code, output, error) = CliConsole.Run(() => Commands.Run(CommandLine.Parse(["nvidia"]), session));

        Assert.Equal(0, code);
        Assert.Equal("", error);
        Assert.Contains("No NVIDIA driver answered on this PC.", output, StringComparison.Ordinal);
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateHardLinkW", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLink(string fileName, string existingFile, nint security);
}
