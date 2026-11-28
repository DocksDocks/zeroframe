using System.Text;

namespace Zeroframe.Core.Tests;

/// <summary>
/// A temp folder for file tests. Dispose deletes only files registered through <see cref="Write"/> or <see cref="Track"/>
/// and then empty folders; anything else left in it makes Dispose throw instead of deleting it.
/// </summary>
internal sealed class TempFolder : IDisposable
{
    private readonly List<string> _files = [];

    public TempFolder() => Directory.CreateDirectory(Root);

    public string Root { get; } = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));

    /// <summary>Writes UTF-8 without BOM unless told otherwise. Returns the full path.</summary>
    public string Write(string relativePath, string text, Encoding? encoding = null)
    {
        var path = Track(relativePath);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, text, encoding ?? new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
        return path;
    }

    /// <summary>Registers an exact file the code under test may create, without creating it.</summary>
    public string Track(string relativePath)
    {
        var path = Path.GetFullPath(Path.Combine(Root, relativePath));
        if (!path.StartsWith(Root + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("A tracked file must be inside this test's folder.", nameof(relativePath));
        _files.Add(path);
        return path;
    }

    public void Dispose()
    {
        foreach (var file in _files)
        {
            try
            {
                File.Delete(file);
            }
            catch (DirectoryNotFoundException)
            {
                // Tracked paths can remain absent when the tested operation refuses to write.
            }
        }
        foreach (var folder in Directory.EnumerateDirectories(Root, "*", SearchOption.AllDirectories).OrderByDescending(f => f.Length))
            Directory.Delete(folder);
        Directory.Delete(Root);
    }
}
