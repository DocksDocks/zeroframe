using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Xml;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Scan;

/// <summary>A customized profile that the file leaves out whole.</summary>
/// <param name="Profile">The name of the profile.</param>
/// <param name="Reason">The first data of the profile that the file cannot hold, e.g. "a FLOAT value (setting 0x10000001)".</param>
public sealed record NvidiaNipLeftOut(string Profile, string Reason);

/// <summary>
/// The customized driver profiles as an NVIDIA Profile Inspector file (.nip), in the XML of Inspector's own export
/// (Common/Import in github.com/Orbmu2k/nvidiaProfileInspector at 2994194): each profile with its program names, the find
/// files of its programs and its user values, exactly, and none of the values that NVIDIA ships. An import of Inspector
/// creates a missing program again from its name and its find file alone, and the format has no FLOAT type, so the file
/// leaves out whole each profile that holds data that the file cannot hold.
/// </summary>
public sealed class NvidiaNip
{
    /// <summary>The characters that XML 1.0 calls white space.</summary>
    private const string XmlWhiteSpace = " \t\r\n";

    private const string ForbiddenCharacter = "a character that XML 1.0 does not allow";

    private NvidiaNip(IReadOnlyList<NvidiaSnapshotProfile> saved, IReadOnlyList<NvidiaNipLeftOut> leftOut)
    {
        Saved = saved;
        LeftOut = leftOut;
    }

    /// <summary>The profiles that the file holds, in the order of the driver.</summary>
    public IReadOnlyList<NvidiaSnapshotProfile> Saved { get; }

    /// <summary>The profiles that the file leaves out, in the order of the driver.</summary>
    public IReadOnlyList<NvidiaNipLeftOut> LeftOut { get; }

    /// <summary>
    /// A saved profile lists a program with a friendly name. The format has no field for it: a friendly name is a label,
    /// which does not change the program that the driver finds.
    /// </summary>
    public bool DropsFriendlyNames => Saved.Any(p => p.Programs.Any(program => program.FriendlyName.Length > 0));

    /// <param name="customized">The customized profiles of a snapshot (<see cref="NvidiaSnapshot.Customized"/>).</param>
    public static NvidiaNip From(IReadOnlyList<NvidiaSnapshotProfile> customized)
    {
        var saved = new List<NvidiaSnapshotProfile>();
        var leftOut = new List<NvidiaNipLeftOut>();
        foreach (var profile in customized)
        {
            if (Unsupported(profile) is { } reason)
                leftOut.Add(new NvidiaNipLeftOut(profile.Name, reason));
            else
                saved.Add(profile);
        }
        return new NvidiaNip(saved, leftOut);
    }

    /// <summary>
    /// The file: UTF-8 with a byte order mark and a declaration that says so, without namespace attributes. Inspector reads
    /// it with File.ReadAllText, which finds the encoding from the byte order mark. As Inspector's ImportExportUitl writes
    /// them, DWORD and QWORD values are decimal and binary values are Base64. Text of only white space has
    /// xml:space="preserve" (<see cref="WriteText"/>).
    /// </summary>
    public byte[] Content()
    {
        var settings = new XmlWriterSettings
        {
            Encoding = new UTF8Encoding(encoderShouldEmitUTF8Identifier: true),
            Indent = true,
            // A carriage return in text, and white space in an attribute, become character references, which the reader of
            // Inspector gives back as they were. Without them, the reader changes the text.
            NewLineHandling = NewLineHandling.Entitize,
        };
        using var stream = new MemoryStream();
        using (var xml = XmlWriter.Create(stream, settings))
        {
            xml.WriteStartDocument();
            xml.WriteStartElement("ArrayOfProfile");
            foreach (var profile in Saved)
                Write(xml, profile);
            xml.WriteEndElement();
        }
        return stream.ToArray();
    }

    /// <summary>One profile, in the element and field order of Inspector's Profile and ProfileSetting classes.</summary>
    private static void Write(XmlWriter xml, NvidiaSnapshotProfile profile)
    {
        xml.WriteStartElement("Profile");
        WriteText(xml, "ProfileName", profile.Name);
        // Inspector's spelling.
        xml.WriteStartElement("Executeables");
        foreach (var program in profile.Programs)
            WriteText(xml, "string", program.Name);
        xml.WriteEndElement();
        xml.WriteStartElement("Settings");
        foreach (var setting in profile.Settings.Where(s => s.UserValue))
        {
            var (value, type) = Text(setting.Value);
            xml.WriteStartElement("ProfileSetting");
            WriteText(xml, "SettingNameInfo", setting.Name);
            xml.WriteElementString("SettingID", setting.Id.ToString(CultureInfo.InvariantCulture));
            WriteText(xml, "SettingValue", value);
            xml.WriteElementString("ValueType", type);
            xml.WriteEndElement();
        }
        xml.WriteEndElement();
        xml.WriteStartElement("ExecutableFindFiles");
        foreach (var program in profile.Programs.Where(p => p.FindFile.Length > 0))
        {
            xml.WriteStartElement("ExecutableFindFile");
            xml.WriteAttributeString("Executable", program.Name);
            xml.WriteAttributeString("FindFile", program.FindFile);
            xml.WriteEndElement();
        }
        xml.WriteEndElement();
        xml.WriteEndElement();
    }

    /// <summary>
    /// An element with its text. Inspector's reader (XmlSerializer) gives back text of only white space as empty text, except
    /// where xml:space="preserve" applies, so such text gets that attribute; the xml prefix needs no namespace declaration.
    /// Each other element is as XmlWriter.WriteElementString writes it.
    /// </summary>
    private static void WriteText(XmlWriter xml, string name, string text)
    {
        if (text.Length == 0 || text.AsSpan().IndexOfAnyExcept(XmlWhiteSpace) >= 0)
        {
            xml.WriteElementString(name, text);
            return;
        }
        xml.WriteStartElement(name);
        xml.WriteAttributeString("xml", "space", null, "preserve");
        xml.WriteString(text);
        xml.WriteEndElement();
    }

    /// <summary>A user value as Inspector writes it, and the name of its type in Inspector's SettingValueType.</summary>
    private static (string Value, string Type) Text(NvidiaTypedValue value) => value switch
    {
        NvidiaTypedValue.Dword dword => (dword.Value.ToString(CultureInfo.InvariantCulture), "Dword"),
        NvidiaTypedValue.Qword qword => (qword.Value.ToString(CultureInfo.InvariantCulture), "Qword"),
        NvidiaTypedValue.Binary binary => (Convert.ToBase64String(binary.Data.AsSpan()), "Binary"),
        NvidiaTypedValue.AnsiText text => (text.Text, "AnsiString"),
        NvidiaTypedValue.WideText text => (text.Text, "String"),
        _ => throw new UnreachableException($"The file leaves out each profile with the NVIDIA value {value}."),
    };

    /// <summary>The first data of the profile that the file cannot hold; null when the file can hold all of it.</summary>
    private static string? Unsupported(NvidiaSnapshotProfile profile)
    {
        if (!XmlText(profile.Name))
            return $"{ForbiddenCharacter} (the profile name)";
        // An import of Inspector merges program names that are the same when it ignores case (InvariantCultureIgnoreCase).
        var names = new HashSet<string>(StringComparer.InvariantCultureIgnoreCase);
        foreach (var program in profile.Programs)
        {
            if (program.Launcher.Length > 0)
                return $"the program {program.Name} with a launcher";
            if (program.CommandLine.Length > 0 || program.MatchesCommandLine)
                return $"the program {program.Name} with a command line";
            if (program.Metro)
                return $"the program {program.Name} with the Metro flag";
            if (!XmlText(program.Name))
                return $"{ForbiddenCharacter} (a program name)";
            // An attribute keeps white space.
            if (!XmlText(program.FindFile))
                return $"{ForbiddenCharacter} (the find file of {program.Name})";
            if (!names.Add(program.Name))
                return $"the program name {program.Name} more than one time";
        }
        foreach (var setting in profile.Settings.Where(s => s.UserValue))
        {
            var id = $"setting 0x{setting.Id:X8}";
            var fault = setting.Value switch
            {
                NvidiaTypedValue.Float => "a FLOAT value",
                NvidiaTypedValue.AnsiBytes => "ANSI text that does not convert back to the same bytes",
                NvidiaTypedValue.AnsiText { Text: var text } when !XmlText(text) => ForbiddenCharacter,
                NvidiaTypedValue.WideText { Text: var text } when !XmlText(text) => ForbiddenCharacter,
                _ => null,
            };
            if (fault is not null)
                return $"{fault} ({id})";
            // A character that XML forbids breaks the file, also in the name of a setting, which the import does not read.
            if (!XmlText(setting.Name))
                return $"{ForbiddenCharacter} (the name of {id})";
        }
        return null;
    }

    /// <summary>Each character of the text is one that XML 1.0 allows; a surrogate pair counts as one character.</summary>
    private static bool XmlText(string text)
    {
        for (var i = 0; i < text.Length; i++)
        {
            if (XmlConvert.IsXmlChar(text[i]))
                continue;
            if (i + 1 < text.Length && XmlConvert.IsXmlSurrogatePair(text[i + 1], text[i]))
            {
                i++;
                continue;
            }
            return false;
        }
        return true;
    }
}
