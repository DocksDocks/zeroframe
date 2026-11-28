using System.Diagnostics;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.RegularExpressions;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Storage;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Update Catalog packages in <see cref="WindowsDeviceDrivers.ExportRoot"/>, which pnputil takes INFs from. Downloads go
/// over https to <see cref="DriverUpdates.CatalogHost"/> only, with redirects off and no byte past the pinned size;
/// signatures are WinVerifyTrust's, offline; cabs expand with System32's expand.exe. Every path is checked to be in
/// Zeroframe's folder and free of links, and deletes are of single files and empty folders. Neither a download nor an
/// expand runs from SYSTEM.
/// </summary>
public sealed partial class WindowsDriverCatalog : IDriverCatalog
{
    private static readonly TimeSpan DownloadTimeout = TimeSpan.FromMinutes(5);
    private static readonly TimeSpan ExpandTimeout = TimeSpan.FromMinutes(2);
    private const string Offline = "Can't reach Microsoft's Update Catalog. Connect to the internet and run setup again.";

    public string NewFolder(string name)
    {
        if (!FolderName().IsMatch(name))
            throw new ArgumentException($"\"{name}\" isn't a name for a folder of Zeroframe's.", nameof(name));
        SecureDirectory.Ensure(SecureDirectory.DefaultDataDirectory);
        SecureDirectory.Ensure(WindowsDeviceDrivers.ExportRoot);
        // New and admin-only in one step, under a name no one can guess to make it first.
        var folder = Path.Combine(WindowsDeviceDrivers.ExportRoot, $"{DateTime.UtcNow:yyyyMMdd-HHmmss}-{SecureDirectory.Unguessable()}-catalog-{name}");
        SecureDirectory.CreateNew(folder, SecureDirectory.PackageSecurity());
        return folder;
    }

    public DownloadedFile Download(string url, long maxBytes, string path)
    {
        WindowsUpdateAgent.RefuseSystem();
        var uri = CatalogUri(url);
        var target = WindowsDeviceDrivers.UnderExportRoot(path);
        WindowsDeviceDrivers.RequireNoLinks(Path.GetDirectoryName(target)!);
        using var handler = new SocketsHttpHandler { AllowAutoRedirect = false, UseCookies = false, ConnectTimeout = TimeSpan.FromSeconds(30) };
        // HttpClient's own timeout would end at the headers; this one covers reading the file too.
        using var client = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
        using var limit = new CancellationTokenSource(DownloadTimeout);
        using var request = new HttpRequestMessage(HttpMethod.Get, uri) { Version = HttpVersion.Version11, VersionPolicy = HttpVersionPolicy.RequestVersionExact };
        HttpResponseMessage response;
        try
        {
            response = client.Send(request, HttpCompletionOption.ResponseHeadersRead, limit.Token);
        }
        catch (Exception e) when (e is HttpRequestException or OperationCanceledException)
        {
            throw limit.IsCancellationRequested ? TimedOut(e) : new DriverCatalogUnavailableException(Offline, e);
        }
        using (response)
        {
            // Off, so a redirect comes back here: Zeroframe follows none, even to the same host.
            if ((int)response.StatusCode is >= 300 and < 400)
                throw new InvalidOperationException(
                    $"Microsoft's Update Catalog sent the download elsewhere ({(int)response.StatusCode}); Zeroframe downloads drivers only from {DriverUpdates.CatalogHost}.");
            if (!response.IsSuccessStatusCode)
                throw new DriverCatalogUnavailableException($"Microsoft's Update Catalog answered {(int)response.StatusCode} for the download. Try again later.");
            if (response.Content.Headers.ContentLength > maxBytes)
                throw new InvalidOperationException(TooLarge(maxBytes));
            // A read blocked on the network ends when the response is closed.
            using var abort = limit.Token.Register(response.Dispose);
            var written = false;
            try
            {
                using var file = new FileStream(target, FileMode.CreateNew, FileAccess.Write, FileShare.None);
                written = true;
                using var body = response.Content.ReadAsStream(limit.Token);
                return CopyCapped(body, file, maxBytes, limit.Token);
            }
            catch (Exception e) when (e is IOException or HttpRequestException or OperationCanceledException or ObjectDisposedException or InvalidOperationException)
            {
                if (written)
                    File.Delete(target);
                if (e is InvalidOperationException)
                    throw;
                throw limit.IsCancellationRequested ? TimedOut(e) : new DriverCatalogUnavailableException(Offline, e);
            }
        }
    }

    public unsafe FileSigner? Signer(string path)
    {
        if (!Path.IsPathFullyQualified(path))
            throw new ArgumentException($"{path} isn't a full path.", nameof(path));
        var action = GenericVerifyV2;
        fixed (char* name = Path.GetFullPath(path))
        {
            var file = new WintrustFileInfo { Size = (uint)sizeof(WintrustFileInfo), FilePath = name };
            var data = new WintrustData
            {
                Size = (uint)sizeof(WintrustData),
                UiChoice = WtdUiNone,
                RevocationChecks = WtdRevokeNone,
                UnionChoice = WtdChoiceFile,
                File = &file,
                StateAction = WtdStateActionVerify,
                ProvFlags = WtdCacheOnlyUrlRetrieval,
            };
            var trusted = WinVerifyTrust(NoInteractiveUser, &action, &data) == 0;
            try
            {
                var provider = trusted ? WTHelperProvDataFromStateData(data.StateData) : 0;
                if (provider == 0)
                    return null;
                var signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if (signer is null || signer->Size < sizeof(CryptProviderSigner) || signer->ChainContext == 0)
                    return null;
                // A copy of the chain WinVerifyTrust built: first the signer, last the root.
                using var chain = new X509Chain(signer->ChainContext);
                var elements = chain.ChainElements;
                try
                {
                    return elements.Count < 2 ? null : new FileSigner(elements[0].Certificate.GetNameInfo(X509NameType.SimpleName, false), elements[^1].Certificate.Thumbprint);
                }
                finally
                {
                    foreach (var element in elements)
                        element.Certificate.Dispose();
                }
            }
            finally
            {
                data.StateAction = WtdStateActionClose;
                WinVerifyTrust(NoInteractiveUser, &action, &data);
            }
        }
    }

    public ExpandedPackage Expand(string cab, string folder)
    {
        WindowsUpdateAgent.RefuseSystem();
        var arguments = ExpandArguments(cab, folder);
        WindowsDeviceDrivers.RequireNoLinks(arguments[0]);
        WindowsDeviceDrivers.RequireNoLinks(arguments[2]);
        // The package's folder, which holds the cab and the folder it expands to, directly under Zeroframe's for drivers.
        var package = Path.GetDirectoryName(arguments[0])!;
        if (!package.Equals(Path.GetDirectoryName(arguments[2]), StringComparison.OrdinalIgnoreCase)
            || !Path.GetDirectoryName(package)!.Equals(WindowsDeviceDrivers.ExportRoot, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException($"{folder} isn't beside {cab} in a package's folder of Zeroframe's.", nameof(folder));
        // Hashed before anything can change it: the chain stays held from expand's write to the last hash.
        using var chain = DriverFolders.HoldChain(package, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
        // Made here, new and locked as its parent is: one that exists already isn't used.
        SecureDirectory.CreateNew(arguments[2], SecureDirectory.PackageSecurity());
        // A 32-bit process would be sent to SysWOW64.
        if (!Environment.Is64BitProcess)
            throw new PlatformNotSupportedException("Zeroframe changes drivers only as a 64-bit process.");
        var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "expand.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        foreach (var argument in arguments)
            start.ArgumentList.Add(argument);
        using (var process = Process.Start(start) ?? throw new InvalidOperationException("Couldn't start expand."))
        {
            // Drained so expand never waits on a full pipe; its output is localized and never read.
            _ = process.StandardOutput.ReadToEndAsync();
            _ = process.StandardError.ReadToEndAsync();
            if (!process.WaitForExit(ExpandTimeout))
            {
                // It only writes into Zeroframe's folder, so stopping it changes nothing else.
                process.Kill(entireProcessTree: true);
                throw new TimeoutException("expand is still running after 2 minutes; nothing was installed.");
            }
            process.WaitForExit();
            // expand copies a file that isn't a cab as it is and exits with 0 (tried on this PC): what the folder holds after
            // it is what the caller checks.
            if (process.ExitCode != 0)
                throw new InvalidOperationException($"expand couldn't unpack the driver's cab ({process.ExitCode}); nothing was installed.");
        }
        // The cab too, hashed again from the file itself: the download's hash was taken from the network as it arrived.
        using var held = DriverFolders.Hold(package, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
        return new ExpandedPackage([.. WindowsDeviceDrivers.Entries(arguments[2])
            .Select(e => Path.GetRelativePath(arguments[2], e.FullName) + (e is DirectoryInfo ? Path.DirectorySeparatorChar.ToString() : ""))], held.Manifest);
    }

    public string ReadText(string path)
    {
        var full = WindowsDeviceDrivers.UnderExportRoot(path);
        WindowsDeviceDrivers.RequireNoLinks(full);
        // INFs are UTF-16 with a byte order mark or ANSI, whose directives and IDs are ASCII either way.
        using var reader = new StreamReader(full, Encoding.UTF8, detectEncodingFromByteOrderMarks: true);
        return reader.ReadToEnd();
    }

    public void Remove(string folder)
    {
        var full = WindowsDeviceDrivers.UnderExportRoot(folder);
        // Never a copy of a driver from before, which undo may still need.
        if (!Path.GetDirectoryName(full)!.Equals(WindowsDeviceDrivers.ExportRoot, StringComparison.OrdinalIgnoreCase)
            || !Path.GetFileName(full).Contains("-catalog-", StringComparison.Ordinal))
            throw new ArgumentException($"{folder} isn't a folder of Zeroframe's for an Update Catalog package.", nameof(folder));
        DriverFolders.Delete(full, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
    }

    /// <summary>The link as a URI, when it is one Zeroframe downloads a driver from (<see cref="DriverUpdates.IsCatalogUrl"/>).</summary>
    internal static Uri CatalogUri(string url) =>
        DriverUpdates.IsCatalogUrl(url)
            ? new Uri(url)
            : throw new ArgumentException($"{url} isn't an https link on {DriverUpdates.CatalogHost}; Zeroframe downloads drivers only from there.", nameof(url));

    /// <summary>expand's arguments for every file of a cab into a folder, both Zeroframe's own: never a flag from outside.</summary>
    internal static string[] ExpandArguments(string cab, string folder)
    {
        var source = WindowsDeviceDrivers.UnderExportRoot(cab);
        var destination = WindowsDeviceDrivers.UnderExportRoot(folder);
        return source.EndsWith(".cab", StringComparison.OrdinalIgnoreCase)
            ? [source, "-F:*", destination]
            : throw new ArgumentException($"{cab} isn't a cab.", nameof(cab));
    }

    /// <summary>
    /// Copies the stream, hashing it, and stops at the first byte past <paramref name="maxBytes"/>: it never reads more than
    /// one byte beyond.
    /// </summary>
    internal static DownloadedFile CopyCapped(Stream source, Stream target, long maxBytes, CancellationToken cancel)
    {
        using var sha256 = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        var buffer = new byte[81920];
        long total = 0;
        int read;
        while ((read = source.Read(buffer, 0, (int)Math.Min(buffer.Length, maxBytes + 1 - total))) > 0)
        {
            cancel.ThrowIfCancellationRequested();
            total += read;
            if (total > maxBytes)
                throw new InvalidOperationException(TooLarge(maxBytes));
            sha256.AppendData(buffer, 0, read);
            target.Write(buffer, 0, read);
        }
        return new DownloadedFile(total, Convert.ToHexString(sha256.GetHashAndReset()));
    }

    private static string TooLarge(long maxBytes) =>
        $"The download is larger than the {maxBytes} bytes Zeroframe expects; it stopped reading, and nothing was installed.";

    private static DriverCatalogUnavailableException TimedOut(Exception e) =>
        new("Microsoft's Update Catalog didn't finish the download in 5 minutes; nothing was installed. Try again later.", e);

    [GeneratedRegex("^[A-Za-z0-9_.-]{1,64}$")]
    private static partial Regex FolderName();
}
