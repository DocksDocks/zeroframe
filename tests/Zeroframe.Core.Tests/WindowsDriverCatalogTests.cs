using System.Text;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The Update Catalog adapter's checks that need neither the network nor admin: which links it downloads, how far it
/// reads, and what expand gets. Nothing here downloads, expands or deletes a file.
/// </summary>
public sealed class WindowsDriverCatalogTests
{
    private static readonly string Folder = Path.Combine(WindowsDeviceDrivers.ExportRoot, "20261030-120000-catalog-amdpsp");

    [Fact]
    public void Only_the_pinned_kind_of_link_is_downloaded()
    {
        Assert.All(DriverUpdates.All.SelectMany(d => d.Catalog), pin => Assert.Equal(DriverUpdates.CatalogHost, WindowsDriverCatalog.CatalogUri(pin.Url).Host));
        foreach (var url in GuardrailTests.NotCatalogLinks)
            Assert.Throws<ArgumentException>(() => WindowsDriverCatalog.CatalogUri(url));
    }

    [Fact]
    public void A_download_is_hashed_as_it_is_copied()
    {
        using var target = new MemoryStream();

        var written = WindowsDriverCatalog.CopyCapped(new MemoryStream(Encoding.ASCII.GetBytes("abc")), target, 3, CancellationToken.None);

        // SHA-256 of "abc", FIPS 180-2's example.
        Assert.Equal(new DownloadedFile(3, "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"), written);
        Assert.Equal("abc", Encoding.ASCII.GetString(target.ToArray()));
    }

    [Fact]
    public void A_download_past_the_pinned_size_stops_one_byte_after_it()
    {
        var source = new Counting(new MemoryStream(new byte[200_000]));

        var refused = Assert.Throws<InvalidOperationException>(() => WindowsDriverCatalog.CopyCapped(source, Stream.Null, 100_000, CancellationToken.None));

        Assert.StartsWith("The download is larger than the 100000 bytes Zeroframe expects; it stopped reading", refused.Message, StringComparison.Ordinal);
        Assert.Equal(100_001, source.BytesRead);
    }

    [Fact]
    public void Expand_gets_one_cab_and_one_folder_of_Zeroframe_s_and_takes_every_file()
    {
        var cab = Path.Combine(Folder, "package.cab");
        var files = Path.Combine(Folder, "files");

        Assert.Equal([cab, "-F:*", files], WindowsDriverCatalog.ExpandArguments(cab, files));
        foreach (var (source, destination) in new[]
                 {
                     (@"C:\Temp\package.cab", files), (cab, @"C:\Temp\files"), (Path.Combine(Folder, "package.inf"), files),
                     ("-r", files), (cab, "-d"), (Path.Combine(Folder, "*.cab"), files), (cab + ":stream.cab", files),
                     (Path.Combine(WindowsDeviceDrivers.ExportRoot, @"..\package.cab"), files),
                 })
            Assert.Throws<ArgumentException>(() => WindowsDriverCatalog.ExpandArguments(source, destination));
    }

    [Fact]
    public void Expand_unpacks_only_into_a_folder_it_just_made()
    {
        // Read as source: a folder that exists already, whoever made it, fails CreateNew before expand starts.
        var adapter = File.ReadAllText(Path.Combine(HostTests.RepoRoot(), "src", "Zeroframe.Core", "Platform", "Windows", "WindowsDriverCatalog.cs"));
        var expand = adapter[adapter.IndexOf("public ExpandedPackage Expand(", StringComparison.Ordinal)..adapter.IndexOf("public string ReadText(", StringComparison.Ordinal)];

        var made = expand.IndexOf("SecureDirectory.CreateNew(arguments[2], SecureDirectory.PackageSecurity());", StringComparison.Ordinal);

        Assert.InRange(made, 0, expand.IndexOf("Process.Start(", StringComparison.Ordinal));
        Assert.DoesNotContain("SecureDirectory.Ensure(", expand, StringComparison.Ordinal);
        // Each package's folder too, under a name with 8 random hex digits.
        var newFolder = adapter[adapter.IndexOf("public string NewFolder(", StringComparison.Ordinal)..adapter.IndexOf("public DownloadedFile Download(", StringComparison.Ordinal)];
        Assert.Contains("-{SecureDirectory.Unguessable()}-catalog-{name}", newFolder, StringComparison.Ordinal);
        Assert.Contains("SecureDirectory.CreateNew(folder, SecureDirectory.PackageSecurity());", newFolder, StringComparison.Ordinal);
        Assert.DoesNotContain("Directory.Exists(", newFolder, StringComparison.Ordinal);
        var drivers = File.ReadAllText(Path.Combine(HostTests.RepoRoot(), "src", "Zeroframe.Core", "Platform", "Windows", "WindowsDeviceDrivers.cs"));
        var export = drivers[drivers.IndexOf("public ExportedDriver Export(", StringComparison.Ordinal)..drivers.IndexOf("public int Stage(", StringComparison.Ordinal)];
        Assert.Contains("-{SecureDirectory.Unguessable()}-{package.PackageId}", export, StringComparison.Ordinal);
        Assert.InRange(export.IndexOf("SecureDirectory.CreateNew(folder, SecureDirectory.PackageSecurity());", StringComparison.Ordinal), 0,
            export.IndexOf("Pnputil(", StringComparison.Ordinal));
        // A copy that failed goes, unless pnputil may still be writing it; and no delete anywhere follows a path recursively.
        var cleanup = export.IndexOf("catch (Exception e) when (e is not (TimeoutException or OutOfMemoryException))", StringComparison.Ordinal);
        Assert.InRange(cleanup, export.IndexOf("Pnputil(", StringComparison.Ordinal), export.IndexOf("DriverFolders.Delete(folder,", StringComparison.Ordinal));
        foreach (var source in new[] { adapter, drivers })
            Assert.DoesNotContain("recursive: true", source, StringComparison.Ordinal);
    }

    [Fact]
    public void Only_the_catalog_adapter_downloads_and_it_follows_no_redirect()
    {
        // Read as source: a test never makes a request.
        var src = Path.Combine(HostTests.RepoRoot(), "src");
        var adapter = File.ReadAllText(Path.Combine(src, "Zeroframe.Core", "Platform", "Windows", "WindowsDriverCatalog.cs"));
        Assert.Contains("AllowAutoRedirect = false", adapter, StringComparison.Ordinal);
        Assert.DoesNotContain("AllowAutoRedirect = true", adapter, StringComparison.Ordinal);
        // The link is checked before the request is made from it.
        Assert.True(adapter.IndexOf("var uri = CatalogUri(url);", StringComparison.Ordinal) < adapter.IndexOf("client.Send(", StringComparison.Ordinal));
        Assert.Equal(["WindowsDriverCatalog.cs"], Directory.EnumerateFiles(src, "*.cs", SearchOption.AllDirectories)
            .Where(f => File.ReadAllText(f) is var text && (text.Contains("HttpClient", StringComparison.Ordinal) || text.Contains("WebClient", StringComparison.Ordinal)))
            .Select(f => Path.GetFileName(f)));
    }

    /// <summary>A stream that counts the bytes read from it.</summary>
    private sealed class Counting(Stream inner) : Stream
    {
        public long BytesRead { get; private set; }

        public override int Read(byte[] buffer, int offset, int count)
        {
            var read = inner.Read(buffer, offset, count);
            BytesRead += read;
            return read;
        }

        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
        public override void Flush() { }
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
