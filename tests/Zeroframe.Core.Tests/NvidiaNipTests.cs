using System.Globalization;
using System.Xml.Serialization;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The .nip file as NVIDIA Profile Inspector reads it: its XMLHelper reads the file with File.ReadAllText and deserializes
/// the text through a StringReader with XmlSerializer, into the classes at the end of this file, which have the XML shape
/// of Inspector's Common/Import classes (github.com/Orbmu2k/nvidiaProfileInspector at 2994194).
/// </summary>
public sealed class NvidiaNipTests : IDisposable
{
    // Setting IDs and values from NvApiDriverSettings.h (github.com/NVIDIA/nvapi).
    private const uint Vsync = 0x00A879CF;
    private const uint VsyncForceOff = 0x08416747;
    private const uint PowerMode = 0x1057EB71;
    private const uint PowerPreferMax = 1;
    private const uint MaxFrameRate = 0x10835002;

    private readonly TempFolder _folder = new();

    public void Dispose() => _folder.Dispose();

    [Fact]
    public void The_file_holds_the_customized_profiles()
    {
        var fake = new FakeNvidia();
        // The base profile: a user value, next to a value that NVIDIA ships, which the file leaves out.
        fake.Global.User[Vsync] = VsyncForceOff;
        fake.Global.Shipped[PowerMode] = 2;
        // NVIDIA's profile of a game, with NVIDIA's programs and text that XML must escape.
        var game = new FakeNvidia.FakeProfile("Rock & Roll <Deluxe>", predefined: true)
        {
            Programs =
            {
                new NvidiaProgram("rock.exe", Predefined: true, FriendlyName: "Rock & Roll", FindFile: "data.pak:engine.dll"),
                new NvidiaProgram(@"C:\Games\Rock\rock-dx12.exe", Predefined: true),
            },
            Shipped = { [MaxFrameRate] = 60 },
            User = { [MaxFrameRate] = 141 },
        };
        // A profile that someone made, with a value of each type that the file holds.
        var tool = new FakeNvidia.FakeProfile("My tool")
        {
            Apps = { "tool.exe" },
            User = { [PowerMode] = PowerPreferMax, [Vsync] = uint.MaxValue },
            UserTyped =
            {
                [0x10000001] = new NvidiaTypedValue.Qword(ulong.MaxValue),
                [0x10000002] = new NvidiaTypedValue.Binary([0x00, 0xFF, 0x10]),
                [0x10000003] = new NvidiaTypedValue.AnsiText("Café & bar"),
                [0x10000004] = new NvidiaTypedValue.WideText(" two\r\nlines\r"),
            },
        };
        // NVIDIA's profile with a program that someone added, and an NVIDIA profile as NVIDIA ships it.
        var added = new FakeNvidia.FakeProfile("Added program", predefined: true)
        {
            Programs = { new NvidiaProgram("game.exe", Predefined: true), new NvidiaProgram("game-dx12.exe", FindFile: " ") },
        };
        var untouched = new FakeNvidia.FakeProfile("Untouched", predefined: true)
        {
            Programs = { new NvidiaProgram("other.exe", Predefined: true) },
            Shipped = { [Vsync] = VsyncForceOff },
        };
        fake.Profiles.AddRange([game, tool, added, untouched]);
        var customized = fake.Snapshot([], [], customized: true).Customized;

        var nip = NvidiaNip.From(customized);
        var path = Save(nip);

        Assert.Empty(nip.LeftOut);
        // The format has no field for a friendly name.
        Assert.True(nip.DropsFriendlyNames);
        var read = Read(path);
        Assert.Equal(new[] { "Base Profile", "Rock & Roll <Deluxe>", "My tool", "Added program" }, read.Select(p => p.ProfileName));
        Assert.Equal(customized.Count, read.Count);
        foreach (var (expected, file) in customized.Zip(read))
        {
            Assert.Equal(expected.Programs.Select(p => p.Name), file.Executeables);
            Assert.Equal(expected.Programs.Where(p => p.FindFile.Length > 0).Select(p => (p.Name, p.FindFile)),
                file.ExecutableFindFiles.Select(f => (f.Executable, f.FindFile)));
            // The user values with their types, as Inspector's import converts them back; never a value that NVIDIA ships.
            Assert.Equal(expected.Settings.Where(s => s.UserValue).Select(s => (s.Id, s.Value)), file.Settings.Select(s => (s.SettingId, Imported(s))));
        }
        // UTF-8 with a byte order mark, as the declaration says, and no namespace attributes.
        Assert.Equal(new byte[] { 0xEF, 0xBB, 0xBF }, File.ReadAllBytes(path)[..3]);
        var text = File.ReadAllText(path);
        Assert.StartsWith("<?xml version=\"1.0\" encoding=\"utf-8\"?>", text, StringComparison.Ordinal);
        Assert.DoesNotContain("xmlns", text, StringComparison.Ordinal);
    }

    /// <summary>
    /// An import re-creates a missing program from its name and find file alone, and the format has no FLOAT type, so the
    /// file leaves out whole, and names, a profile with data that it cannot hold.
    /// </summary>
    [Theory]
    [InlineData("a FLOAT value")]
    [InlineData("ANSI text that does not round-trip")]
    [InlineData("a program with a command line")]
    [InlineData("a program that the driver finds by its command line")]
    [InlineData("an NVIDIA program with a launcher")]
    [InlineData("a Metro program")]
    [InlineData("a repeated program name")]
    [InlineData("a character that XML 1.0 forbids")]
    public void Unsupported_profiles_are_left_out(string state)
    {
        var fake = new FakeNvidia();
        fake.Global.User[Vsync] = VsyncForceOff;
        // NVIDIA's profile, which a user value makes a customized one.
        var odd = new FakeNvidia.FakeProfile("Odd", predefined: true) { User = { [PowerMode] = PowerPreferMax } };
        string named;
        switch (state)
        {
            case "a FLOAT value":
                odd.UserTyped[0x10000001] = new NvidiaTypedValue.Float(1.5f);
                named = "0x10000001";
                break;
            case "ANSI text that does not round-trip":
                odd.UserTyped[0x10000002] = new NvidiaTypedValue.AnsiBytes([0x81, 0x8D]);
                named = "0x10000002";
                break;
            case "a program with a command line":
                odd.Programs.Add(new NvidiaProgram("odd.exe", CommandLine: "-dx11"));
                named = "odd.exe";
                break;
            case "a program that the driver finds by its command line":
                odd.Programs.Add(new NvidiaProgram("odd.exe", MatchesCommandLine: true));
                named = "odd.exe";
                break;
            case "an NVIDIA program with a launcher":
                odd.Programs.Add(new NvidiaProgram("odd.exe", Predefined: true, Launcher: "launcher.exe"));
                named = "odd.exe";
                break;
            case "a Metro program":
                odd.Programs.Add(new NvidiaProgram("odd.exe", Metro: true));
                named = "odd.exe";
                break;
            case "a repeated program name":
                // Inspector's import collapses names that differ only in case.
                odd.Programs.Add(new NvidiaProgram("odd.exe", FindFile: "first.dat"));
                odd.Programs.Add(new NvidiaProgram("ODD.EXE", FindFile: "second.dat"));
                named = "odd.exe";
                break;
            case "a character that XML 1.0 forbids":
                odd.UserTyped[0x10000003] = new NvidiaTypedValue.WideText("bell\u0007");
                named = "0x10000003";
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(state));
        }
        var kept = new FakeNvidia.FakeProfile("Kept") { Apps = { "kept.exe" }, User = { [PowerMode] = PowerPreferMax } };
        fake.Profiles.AddRange([odd, kept]);

        var nip = NvidiaNip.From(fake.Snapshot([], [], customized: true).Customized);

        var leftOut = Assert.Single(nip.LeftOut);
        Assert.Equal("Odd", leftOut.Profile);
        Assert.Contains(named, leftOut.Reason, StringComparison.OrdinalIgnoreCase);
        Assert.Equal(new[] { "Base Profile", "Kept" }, Read(Save(nip)).Select(p => p.ProfileName));
    }

    /// <summary>
    /// Text of only white space comes back exactly through the reader of Inspector, which gives such text back as empty text
    /// unless xml:space="preserve" applies: in the profile name, a program name, and a text value of each type.
    /// </summary>
    [Fact]
    public void Text_of_only_white_space_comes_back_exactly()
    {
        var fake = new FakeNvidia();
        fake.Profiles.Add(new FakeNvidia.FakeProfile(" \t")
        {
            Programs = { new NvidiaProgram("\t \t"), new NvidiaProgram("tool.exe") },
            UserTyped =
            {
                [0x10000004] = new NvidiaTypedValue.WideText(" \t\r\n"),
                [0x10000005] = new NvidiaTypedValue.AnsiText("  "),
            },
        });
        var expected = Assert.Single(fake.Snapshot([], [], customized: true).Customized);

        var nip = NvidiaNip.From([expected]);

        Assert.Empty(nip.LeftOut);
        var path = Save(nip);
        var read = Assert.Single(Read(path));
        Assert.Equal(expected.Name, read.ProfileName);
        Assert.Equal(expected.Programs.Select(p => p.Name), read.Executeables);
        Assert.Equal(expected.Settings.Select(s => (s.Id, s.Value)), read.Settings.Select(s => (s.SettingId, Imported(s))));
        // The xml prefix needs no namespace declaration, so the file still has no namespace attributes.
        Assert.DoesNotContain("xmlns", File.ReadAllText(path), StringComparison.Ordinal);
    }

    /// <summary>Reads a file as Profile Inspector's XMLHelper does: File.ReadAllText, then XmlSerializer through a StringReader.</summary>
    internal static Profiles Read(string path) =>
        (Profiles)new XmlSerializer(typeof(Profiles)).Deserialize(new StringReader(File.ReadAllText(path)))!;

    private string Save(NvidiaNip nip)
    {
        var path = _folder.Track("profiles.nip");
        File.WriteAllBytes(path, nip.Content());
        return path;
    }

    /// <summary>The value that Profile Inspector stores from a setting of the file (ImportExportUitl.ConvertStringToSettingUnion).</summary>
    private static NvidiaTypedValue Imported(ProfileSetting setting) => setting.ValueType switch
    {
        SettingValueType.Dword => new NvidiaTypedValue.Dword(uint.Parse(setting.SettingValue, CultureInfo.InvariantCulture)),
        SettingValueType.Qword => new NvidiaTypedValue.Qword(ulong.Parse(setting.SettingValue, CultureInfo.InvariantCulture)),
        SettingValueType.AnsiString => new NvidiaTypedValue.AnsiText(setting.SettingValue),
        SettingValueType.String => new NvidiaTypedValue.WideText(setting.SettingValue),
        SettingValueType.Binary => new NvidiaTypedValue.Binary([.. Convert.FromBase64String(setting.SettingValue)]),
        _ => throw new ArgumentOutOfRangeException(nameof(setting)),
    };

    // The XML shape of Profile Inspector's Common/Import classes: Profiles.cs, Profile.cs, ProfileSetting.cs and
    // SettingValueType.cs. XmlSerializer needs public types.

    public sealed class Profiles : List<Profile>
    {
    }

    public sealed class Profile
    {
        public string ProfileName = "";
        public List<string> Executeables = [];
        public List<ProfileSetting> Settings = [];
        public List<ExecutableFindFile> ExecutableFindFiles = [];
    }

    public sealed class ExecutableFindFile
    {
        [XmlAttribute]
        public string Executable = "";

        [XmlAttribute]
        public string FindFile = "";
    }

    public sealed class ProfileSetting
    {
        public string SettingNameInfo = "";

        [XmlElement(ElementName = "SettingID")]
        public uint SettingId;

        public string SettingValue = "0";

        public SettingValueType ValueType = SettingValueType.Dword;
    }

    public enum SettingValueType
    {
        Dword,
        AnsiString,
        String,
        Binary,
        Qword,
    }
}
