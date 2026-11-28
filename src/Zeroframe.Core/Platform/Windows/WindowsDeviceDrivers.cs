using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Storage;
using static Zeroframe.Core.Platform.Windows.DevNodes;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// PCI devices' drivers through the configuration manager (cfgmgr32), and the driver store through setupapi. Changes go
/// through Windows' pnputil, whose output is localized and never read: callers read the device and the store again after
/// each call. Its arguments come only from the builders below, which take oemNN.inf names and Zeroframe's own copies of
/// drivers, never a flag, so pnputil never gets /force or /reboot. It never runs from SYSTEM, and gets a copy only while
/// <see cref="DriverFolders"/> holds it and it holds exactly the files Zeroframe hashed when it made it.
/// </summary>
public sealed partial class WindowsDeviceDrivers : IDeviceDrivers
{
    // PnPUtil Return Values: ERROR_NO_MORE_ITEMS is "no devices match the supplied driver or the target device is already
    // using a better or newer driver"; 1641 (a restart started) needs /reboot, which is never passed.
    private const int Success = 0;
    private const int NoMoreItems = 259;
    private const int SuccessRebootRequired = 3010;
    private static readonly TimeSpan PnputilTimeout = TimeSpan.FromMinutes(5);
    private static readonly TimeSpan SettleInterval = TimeSpan.FromMilliseconds(500);
    // SP_INF_INFORMATION starts with two DWORDs. Bound its variable Version data before allocating native memory.
    private const uint InfInformationHeaderBytes = 2 * sizeof(uint);
    private const uint MaxInfInformationBytes = 1024 * 1024;
    private static readonly char[] InvalidFileNameCharacters = Path.GetInvalidFileNameChars();

    /// <summary>Where <see cref="Export"/> keeps Zeroframe's copies of drivers, locked to administrators like the journal.</summary>
    public static string ExportRoot { get; } = Path.Combine(SecureDirectory.DefaultDataDirectory, "drivers");

    private static string InfFolder => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "INF");

    public IReadOnlyList<DriverDevice> Find(string device) =>
        PresentDevices("PCI").Where(id => Locate(id) is { } node && Lists(node, device)).Select(Get).OfType<DriverDevice>().ToList();

    /// <summary>
    /// Whether the device lists <paramref name="id"/> among its hardware or compatible IDs: the PCI bus driver reports
    /// PCI\VEN_v&amp;DEV_d for every device, as a hardware ID or, since Windows 10, a compatible one (Microsoft, "Identifiers
    /// for PCI devices").
    /// </summary>
    private static bool Lists(uint node, string id) =>
        ReadStrings(node, HardwareIds).Concat(ReadStrings(node, CompatibleIds)).Contains(id, StringComparer.OrdinalIgnoreCase);

    public DriverDevice? Get(string instanceId)
    {
        // Removed since it was listed.
        if (Locate(instanceId) is not { } node)
            return null;
        return new DriverDevice(
            instanceId,
            ReadStrings(node, HardwareIds),
            ReadStrings(node, CompatibleIds),
            ReadString(node, Class),
            ReadGuid(node, ClassGuid),
            ReadString(node, DriverInfPath),
            ReadString(node, DriverProvider),
            ReadString(node, DriverVersion),
            ReadFileTime(node, DriverDate) is { } date ? DateOnly.FromDateTime(date.UtcDateTime) : null,
            Problem(node));
    }

    public DriverDevice? WaitFor(string instanceId, Func<DriverDevice?, bool> settled, TimeSpan limit)
    {
        var deadline = DateTime.UtcNow + limit;
        var device = Get(instanceId);
        while (!settled(device) && DateTime.UtcNow < deadline)
        {
            Thread.Sleep(SettleInterval);
            device = Get(instanceId);
        }
        return device;
    }

    // GetTickCount64 counts from the start of Windows; sleep doesn't reset it.
    public DateTimeOffset StartedAt => DateTimeOffset.UtcNow - TimeSpan.FromMilliseconds(GetTickCount64());

    public unsafe StorePackage? Package(string inf)
    {
        // Only a name in %windir%\INF: a path could name any INF.
        if (Path.GetFileName(inf) != inf || !inf.EndsWith(".inf", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException($"\"{inf}\" isn't the name of an INF in Windows' INF folder.", nameof(inf));
        var buffer = stackalloc char[MaxPath];
        if (!SetupGetInfDriverStoreLocation(inf, 0, null, buffer, MaxPath, out _))
        {
            // Microsoft documents no error for an INF the store doesn't have, only ERROR_INSUFFICIENT_BUFFER, which a MAX_PATH
            // buffer rules out: any other failure means it isn't there.
            if (Marshal.GetLastPInvokeError() == ErrorInsufficientBuffer)
                throw new InvalidOperationException($"The driver store's path for {inf} is longer than Windows allows.");
            return null;
        }
        var storeInf = new string(buffer);
        return new StorePackage(inf, Path.GetFileName(Path.GetDirectoryName(storeInf)!), Path.GetFileName(storeInf), storeInf);
    }

    public string? CatalogFile(StorePackage package)
    {
        ArgumentNullException.ThrowIfNull(package);
        if (!PlainFileName(package.PublishedName) || !package.PublishedName.EndsWith(".inf", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The package must name an installed INF, not a path.", nameof(package));
        var actual = Package(package.PublishedName);
        if (actual is null
            || !actual.PublishedName.Equals(package.PublishedName, StringComparison.OrdinalIgnoreCase)
            || !actual.PackageId.Equals(package.PackageId, StringComparison.OrdinalIgnoreCase)
            || !actual.OriginalInf.Equals(package.OriginalInf, StringComparison.OrdinalIgnoreCase)
            || !actual.StoreInf.Equals(package.StoreInf, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The package no longer matches Windows' driver store.", nameof(package));
        var inf = LocalInfPath(actual.StoreInf);
        var repository = Path.Combine(Environment.SystemDirectory, "DriverStore", "FileRepository");
        if (!PlainFileName(actual.PackageId) || !PlainFileName(actual.OriginalInf)
            || !Path.GetDirectoryName(inf)!.Equals(Path.Combine(repository, actual.PackageId), StringComparison.OrdinalIgnoreCase)
            || !Path.GetFileName(inf).Equals(actual.OriginalInf, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("Windows' package identity does not name an INF in its driver-store directory.", nameof(package));
        return NativeCatalogFile(inf);
    }

    /// <summary>The same native lookup used for store packages, separated from installed identity checks for synthetic INFs.</summary>
    internal static unsafe string? NativeCatalogFile(string infPath)
    {
        var inf = LocalInfPath(infPath);
        RequireUnredirectedCatalogPath(inf, mayBeMissing: false);
        if (!SetupGetInfInformation(inf, InfInfoInfNameIsAbsolute, null, 0, out var required))
            throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Couldn't read driver INF information from {inf}.");
        if (required < InfInformationHeaderBytes || required > MaxInfInformationBytes)
            throw new IOException($"Driver INF information for {inf} has an unsupported size ({required} bytes).");
        var information = NativeMemory.Alloc(required);
        try
        {
            if (!SetupGetInfInformation(inf, InfInfoInfNameIsAbsolute, information, required, out _))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Couldn't read driver INF information from {inf}.");
            OriginalInfFileInfo original = default;
            original.Size = (uint)sizeof(OriginalInfFileInfo);
            if (!SetupQueryInfOriginalFileInformation(information, 0, 0, &original))
                throw new Win32Exception(Marshal.GetLastPInvokeError(), $"Couldn't query the native catalog declared by {inf}.");
            var name = new ReadOnlySpan<char>(original.OriginalCatalogName, MaxPath);
            var end = name.IndexOf('\0');
            if (end < 0)
                throw new IOException($"Windows returned an unterminated catalog filename for {inf}.");
            if (end == 0)
                return null;
            var catalog = CatalogPath(inf, new string(name[..end]));
            // Locating a declaration does not require the CAT to exist, but an existing link must never reach Signer.
            RequireUnredirectedCatalogPath(catalog, mayBeMissing: true);
            return catalog;
        }
        finally
        {
            NativeMemory.Free(information);
        }
    }

    /// <summary>Only a plain CAT filename in the exact INF directory, never a path or a Windows-normalized alias.</summary>
    internal static string CatalogPath(string infPath, string catalogName)
    {
        var inf = LocalInfPath(infPath);
        if (!PlainFileName(catalogName) || catalogName.Length <= ".cat".Length
            || !catalogName.EndsWith(".cat", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The catalog declaration must be one plain .cat filename.", nameof(catalogName));
        var directory = Path.GetDirectoryName(inf)!;
        var catalog = Path.GetFullPath(Path.Combine(directory, catalogName));
        if (!Path.GetDirectoryName(catalog)!.Equals(directory, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The catalog must be beside its INF in the exact package directory.", nameof(catalogName));
        return catalog;
    }

    private static string LocalInfPath(string infPath)
    {
        if (string.IsNullOrEmpty(infPath) || infPath.Length < 3 || !char.IsAsciiLetter(infPath[0]) || infPath[1] != ':'
            || (infPath[2] != Path.DirectorySeparatorChar && infPath[2] != Path.AltDirectorySeparatorChar)
            || !Path.IsPathFullyQualified(infPath) || infPath.IndexOf(':', 2) >= 0)
            throw new ArgumentException("The INF must have a fully qualified local drive path.", nameof(infPath));
        // GetFullPath can erase trailing dots/spaces and dot segments, so refuse raw aliases before normalization.
        for (var start = 3; start < infPath.Length;)
        {
            var remaining = infPath.AsSpan(start);
            var separator = remaining.IndexOfAny(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            var component = separator < 0 ? remaining : remaining[..separator];
            if (!PlainFileName(component))
                throw new ArgumentException("The INF path contains an unsafe filename or directory.", nameof(infPath));
            start += component.Length + 1;
        }
        var full = Path.GetFullPath(infPath);
        for (var start = 3; start < full.Length;)
        {
            var end = full.IndexOf(Path.DirectorySeparatorChar, start);
            if (end < 0)
                end = full.Length;
            if (!PlainFileName(full.AsSpan(start, end - start)))
                throw new ArgumentException("The INF path contains an unsafe filename or directory.", nameof(infPath));
            start = end + 1;
        }
        if (Path.GetFileName(full).Length <= ".inf".Length || !full.EndsWith(".inf", StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("The package path must name an .inf file.", nameof(infPath));
        return full;
    }

    private static bool PlainFileName(ReadOnlySpan<char> name)
    {
        if (name.IsEmpty || name.IndexOfAny(InvalidFileNameCharacters) >= 0 || name[^1] is ' ' or '.')
            return false;
        var dot = name.IndexOf('.');
        var stem = (dot < 0 ? name : name[..dot]).TrimEnd(' ');
        if (stem.Equals("CON", StringComparison.OrdinalIgnoreCase) || stem.Equals("PRN", StringComparison.OrdinalIgnoreCase)
            || stem.Equals("AUX", StringComparison.OrdinalIgnoreCase) || stem.Equals("NUL", StringComparison.OrdinalIgnoreCase))
            return false;
        return !(stem.Length == 4
            && (stem[..3].Equals("COM", StringComparison.OrdinalIgnoreCase) || stem[..3].Equals("LPT", StringComparison.OrdinalIgnoreCase))
            && stem[3] is >= '1' and <= '9' or '¹' or '²' or '³');
    }

    private static void RequireUnredirectedCatalogPath(string path, bool mayBeMissing)
    {
        for (string? current = path; current is not null; current = Path.GetDirectoryName(current))
        {
            FileAttributes attributes;
            try
            {
                attributes = File.GetAttributes(current);
            }
            catch (FileNotFoundException) when (mayBeMissing && current == path)
            {
                continue;
            }
            if (attributes.HasFlag(FileAttributes.ReparsePoint))
                throw new IOException($"{current} is a link; driver catalogs must stay in their package.");
            if (attributes.HasFlag(FileAttributes.Directory) != (current != path))
                throw new IOException($"{current} is not the expected driver-package {(current == path ? "file" : "directory")}.");
        }
    }

    public IReadOnlyList<StorePackage> Store() =>
        Directory.EnumerateFiles(InfFolder, "oem*.inf")
            .Select(path => Path.GetFileName(path))
            .Where(name => OemInf().IsMatch(name))
            .Select(Package)
            .OfType<StorePackage>()
            .ToList();

    public ExportedDriver Export(string publishedName)
    {
        var package = Package(OemName(publishedName)) ?? throw new InvalidOperationException($"{publishedName} isn't in Windows' driver store.");
        SecureDirectory.Ensure(SecureDirectory.DefaultDataDirectory);
        SecureDirectory.Ensure(ExportRoot);
        // New and admin-only in one step, under a name no one can guess to make it first.
        var folder = Path.Combine(ExportRoot, $"{DateTime.UtcNow:yyyyMMdd-HHmmss}-{SecureDirectory.Unguessable()}-{package.PackageId}");
        SecureDirectory.CreateNew(folder, SecureDirectory.PackageSecurity());
        try
        {
            // Hashed before anything can change it: the chain stays held from pnputil's write to the last hash.
            using (DriverFolders.HoldChain(folder, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins))
            {
                Pnputil(ExportArguments(publishedName, folder), held: null, Success);
                using var held = DriverFolders.Hold(folder, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
                // pnputil's layout for an export isn't documented: the package's INF must be in the folder exactly once.
                var infs = held.Manifest.Files.Where(f => Path.GetFileName(f.Path).Equals(package.OriginalInf, StringComparison.OrdinalIgnoreCase)).ToList();
                return infs.Count == 1
                    ? new ExportedDriver(Path.Combine(folder, infs[0].Path), held.Manifest)
                    : throw new InvalidOperationException($"pnputil's copy of {publishedName} holds {infs.Count} {package.OriginalInf} files, not one.");
            }
        }
        // A copy that failed is no use to undo, so it goes with the holds released; one pnputil still writes is left to it.
        catch (Exception e) when (e is not (TimeoutException or OutOfMemoryException))
        {
            try
            {
                DriverFolders.Delete(folder, SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
            }
            catch (Exception left) when (left is IOException or UnauthorizedAccessException)
            {
                // Left in Zeroframe's locked folder: the export's own error is the one to report.
            }
            throw;
        }
    }

    public int Stage(string exportedInf, PackageManifest manifest)
    {
        var arguments = StageArguments(exportedInf);
        RequireNoLinks(exportedInf);
        // Staged either way: no device matches it, or the devices run a better driver.
        return Pnputil(arguments, Held(exportedInf, manifest), Success, SuccessRebootRequired, NoMoreItems);
    }

    public int StageAndInstall(string exportedInf, PackageManifest manifest)
    {
        var arguments = InstallArguments(exportedInf);
        RequireNoLinks(exportedInf);
        return Pnputil(arguments, Held(exportedInf, manifest), Success, SuccessRebootRequired, NoMoreItems);
    }

    public int Delete(string publishedName) => Pnputil(DeleteArguments(publishedName), held: null, Success, SuccessRebootRequired);

    public void RemoveExport(string exportedInf) =>
        DriverFolders.Delete(ExportFolder(exportedInf), SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);

    internal static string[] DeleteArguments(string publishedName) => ["/delete-driver", OemName(publishedName), "/uninstall"];

    internal static string[] ExportArguments(string publishedName, string folder) => ["/export-driver", OemName(publishedName), UnderExportRoot(folder)];

    internal static string[] StageArguments(string exportedInf) => ["/add-driver", ExportedInf(exportedInf)];

    internal static string[] InstallArguments(string exportedInf) => ["/add-driver", ExportedInf(exportedInf), "/install"];

    /// <summary>The folder directly under <see cref="ExportRoot"/> that holds a copy <see cref="Export"/> made.</summary>
    internal static string ExportFolder(string exportedInf) =>
        Path.Combine(ExportRoot, Path.GetRelativePath(ExportRoot, ExportedInf(exportedInf)).Split(Path.DirectorySeparatorChar)[0]);

    /// <summary>A third party's package by its published name, e.g. oem16.inf: never an inbox INF, a path, a wildcard or a flag.</summary>
    private static string OemName(string publishedName) =>
        OemInf().IsMatch(publishedName)
            ? publishedName
            : throw new ArgumentException($"\"{publishedName}\" isn't a third party's driver package (oemNN.inf).", nameof(publishedName));

    /// <summary>An INF in a folder under <see cref="ExportRoot"/>, the only kind Zeroframe adds to the store.</summary>
    private static string ExportedInf(string path)
    {
        var full = UnderExportRoot(path);
        return full.EndsWith(".inf", StringComparison.OrdinalIgnoreCase) && Path.GetDirectoryName(full)!.Length > ExportRoot.Length
            ? full
            : throw new ArgumentException($"{path} isn't one of Zeroframe's copies of a driver.", nameof(path));
    }

    /// <summary>A full path under <see cref="ExportRoot"/>, without wildcards or alternate data streams.</summary>
    internal static string UnderExportRoot(string path)
    {
        var full = Path.IsPathFullyQualified(path) ? Path.GetFullPath(path) : "";
        return full.StartsWith(ExportRoot + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase)
            && full.IndexOfAny(['*', '?']) < 0 && full.IndexOf(':', 2) < 0
            ? full
            : throw new ArgumentException($"{path} isn't in Zeroframe's folder for copies of drivers.", nameof(path));
    }

    /// <summary>Refuses a path through a link, which could lead pnputil or a delete out of Zeroframe's folder.</summary>
    internal static void RequireNoLinks(string path)
    {
        for (var current = Path.GetFullPath(path); current.StartsWith(SecureDirectory.DefaultDataDirectory, StringComparison.OrdinalIgnoreCase);
             current = Path.GetDirectoryName(current) ?? "")
        {
            if ((File.Exists(current) || Directory.Exists(current)) && File.GetAttributes(current).HasFlag(FileAttributes.ReparsePoint))
                throw new IOException($"{current} is a link; Zeroframe uses only its own copies of drivers.");
        }
    }

    /// <summary>
    /// Holds the package's folder, each folder above it in Zeroframe's and every file in it, all owned by SYSTEM or
    /// Administrators, and refuses it unless it holds exactly the manifest's files: what pnputil reads is what Zeroframe
    /// hashed when it made the folder, however long ago.
    /// </summary>
    private static HeldFolder Held(string exportedInf, PackageManifest manifest)
    {
        var held = DriverFolders.Hold(ExportFolder(exportedInf), SecureDirectory.DefaultDataDirectory, DriverFolders.ByAdmins);
        try
        {
            held.Require(manifest);
            return held;
        }
        catch
        {
            held.Dispose();
            throw;
        }
    }

    /// <summary>Everything in the folder, refusing a link anywhere in it.</summary>
    internal static List<FileSystemInfo> Entries(string folder)
    {
        var entries = new DirectoryInfo(folder).EnumerateFileSystemInfos("*", new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = 0 }).ToList();
        return entries.FirstOrDefault(e => e.Attributes.HasFlag(FileAttributes.ReparsePoint)) is { } link
            ? throw new IOException($"{link.FullName} is a link; Zeroframe uses only its own copies of drivers.")
            : entries;
    }

    /// <summary>
    /// Runs System32's pnputil and returns its exit code when it is one of <paramref name="accepted"/>. Owns
    /// <paramref name="held"/>, the package pnputil reads, and releases it once pnputil exits, even after Zeroframe stops
    /// waiting for it.
    /// </summary>
    private static int Pnputil(string[] arguments, HeldFolder? held, params int[] accepted)
    {
        Process? process = null;
        try
        {
            WindowsUpdateAgent.RefuseSystem();
            // A 32-bit process would be sent to SysWOW64, which has no pnputil.
            if (!Environment.Is64BitProcess)
                throw new PlatformNotSupportedException("Zeroframe changes drivers only as a 64-bit process.");
            var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "pnputil.exe"))
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            foreach (var argument in arguments)
                start.ArgumentList.Add(argument);
            process = Process.Start(start) ?? throw new InvalidOperationException("Couldn't start pnputil.");
            // Drained so pnputil never waits on a full pipe.
            _ = process.StandardOutput.ReadToEndAsync();
            _ = process.StandardError.ReadToEndAsync();
            // Stopping it halfway could leave a device without a driver, so it is left to finish, still reading the package:
            // the holds stay until it exits, or until Zeroframe does.
            if (!process.WaitForExit(PnputilTimeout))
            {
                var running = process;
                var package = held;
                (process, held) = (null, null);
                _ = Task.Run(() =>
                {
                    using (running)
                    using (package)
                        running.WaitForExit();
                });
                throw new TimeoutException($"pnputil {arguments[0]} is still running after 5 minutes; Zeroframe left it to finish. Try again once it has.");
            }
            process.WaitForExit();
            return accepted.Contains(process.ExitCode)
                ? process.ExitCode
                : throw new InvalidOperationException($"pnputil {arguments[0]} failed ({process.ExitCode}).");
        }
        finally
        {
            process?.Dispose();
            held?.Dispose();
        }
    }

    [GeneratedRegex(@"^oem\d{1,5}\.inf$", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex OemInf();
}
