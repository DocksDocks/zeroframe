using System.Diagnostics;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Tests;

/// <summary>
/// Holding and hashing a driver package's folder, on folders in the test's own temp folder that stand for Zeroframe's data
/// folder, its drivers folder and one package; who owns each is the test's to say. Each test deletes what it made, file by
/// file.
/// </summary>
public sealed class DriverFoldersTests : IDisposable
{
    private readonly string _top;
    private readonly string _folder;
    private readonly List<string> _files = [];

    public DriverFoldersTests()
    {
        // Through any link or short name in the temp folder's path, as the held chain resolves it.
        _top = Path.Combine(DriverFolders.FinalPath(Path.GetTempPath()), "zeroframe-tests", Guid.NewGuid().ToString("N"));
        _folder = Path.Combine(_top, "drivers", "20261030-120000-0a1b2c3d-rt640x64.inf_amd64_old");
        Directory.CreateDirectory(Path.Combine(_folder, "files"));
        Write(@"files\rt640x64.inf", "[Version]");
        Write(@"files\rt640x64.sys", "driver");
        Write("rt640x64.cat", "catalog");
    }

    [Fact]
    public void A_held_folder_lists_every_file_with_its_size_and_SHA_256()
    {
        using var held = DriverFolders.Hold(_folder, _top, _ => true);

        Assert.Equal(
            [new(@"files\rt640x64.inf", 9, Sha256("[Version]")), new(@"files\rt640x64.sys", 6, Sha256("driver")), new("rt640x64.cat", 7, Sha256("catalog"))],
            held.Manifest.Files.OrderBy(f => f.Path, StringComparer.Ordinal));
        held.Require(held.Manifest);
    }

    [Fact]
    public void A_file_added_removed_or_changed_since_is_refused()
    {
        PackageManifest made;
        using (var held = DriverFolders.Hold(_folder, _top, _ => true))
            made = held.Manifest;
        var notExactly = $"{_folder} doesn't hold exactly the files Zeroframe checked, so Zeroframe doesn't give it to pnputil.";

        Write(@"files\rt640x64.PNF", "precompiled");
        Assert.Equal(notExactly, Refused(made).Message);
        Delete(@"files\rt640x64.PNF");
        File.Move(Path.Combine(_folder, "rt640x64.cat"), Path.Combine(_folder, "other.cat"));
        Assert.Equal(notExactly, Refused(made).Message);
        File.Move(Path.Combine(_folder, "other.cat"), Path.Combine(_folder, "rt640x64.cat"));
        // The same size, and one byte longer.
        foreach (var text in new[] { "drivex", "driverx" })
        {
            File.WriteAllText(Path.Combine(_folder, @"files\rt640x64.sys"), text);
            Assert.Equal($@"{_folder}\files\rt640x64.sys changed after Zeroframe checked it, so Zeroframe doesn't give it to pnputil.", Refused(made).Message);
        }
        // A manifest naming a path outside the folder, or one file twice, is never one Zeroframe made.
        using var again = DriverFolders.Hold(_folder, _top, _ => true);
        Assert.Throws<ArgumentException>(() => again.Require(new([.. made.Files.Skip(1), made.Files[0] with { Path = @"..\rt640x64.inf" }])));
        Assert.Throws<PackageChangedException>(() => again.Require(new([made.Files[0], made.Files[0], made.Files[2]])));
    }

    [Fact]
    public void While_held_nothing_in_the_chain_can_move_and_no_file_can_be_written()
    {
        var sys = Path.Combine(_folder, @"files\rt640x64.sys");
        using (DriverFolders.Hold(_folder, _top, _ => true))
        {
            Assert.Throws<IOException>(() => Directory.Move(Path.Combine(_top, "drivers"), Path.Combine(_top, "moved")));
            Assert.Throws<IOException>(() => Directory.Move(Path.Combine(_folder, "files"), Path.Combine(_folder, "moved")));
            Assert.Throws<IOException>(() => File.OpenWrite(sys).Dispose());
            Assert.Throws<IOException>(() => File.Move(sys, sys + ".old"));
            // Reading, as pnputil does, still works.
            Assert.Equal("driver", File.ReadAllText(sys));
        }
        File.OpenWrite(sys).Dispose();
    }

    [Fact]
    public void A_handle_another_program_holds_to_write_or_move_refuses_the_hold()
    {
        var sys = Path.Combine(_folder, @"files\rt640x64.sys");
        using (new FileStream(sys, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite))
        {
            var refused = Assert.Throws<IOException>(() => DriverFolders.Hold(_folder, _top, _ => true));
            Assert.Equal($"Another program has {sys} open, so Zeroframe doesn't give it to pnputil. Close it or restart Windows, then try again.", refused.Message);
        }
        var drivers = Path.Combine(_top, "drivers");
        using (var mover = CreateFile(drivers, (uint)FileSystemRights.Delete, FileShareRead | FileShareWrite | FileShareDelete, 0, OpenExisting, FileFlagBackupSemantics, 0))
        {
            Assert.False(mover.IsInvalid);
            var refused = Assert.Throws<IOException>(() => DriverFolders.HoldChain(_folder, _top, _ => true));
            Assert.StartsWith($"Another program has {drivers} open", refused.Message, StringComparison.Ordinal);
        }
    }

    [Fact]
    public void Each_folder_and_file_must_be_owned_by_an_account_Zeroframe_trusts()
    {
        var me = WindowsIdentity.GetCurrent().User!;
        Assert.True(DriverFolders.ByAdmins(new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null)));
        Assert.True(DriverFolders.ByAdmins(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null)));
        Assert.False(DriverFolders.ByAdmins(me));
        Assert.False(DriverFolders.ByAdmins(null));

        OwnTopAsTheTestUser();
        var refused = Assert.Throws<IOException>(() => DriverFolders.Hold(_folder, _top, DriverFolders.ByAdmins));
        Assert.Equal($"{_top} isn't owned by Administrators, so Zeroframe doesn't give it to pnputil.", refused.Message);
        Assert.Throws<ArgumentException>(() => DriverFolders.HoldChain(Path.GetTempPath(), _top, _ => true));
    }

    [Fact]
    public void Delete_takes_the_folder_and_all_it_holds_and_leaves_what_a_link_in_it_leads_to()
    {
        // A folder outside the package that a junction in it leads to; mklink /J needs no admin.
        var outside = Path.Combine(_top, "outside");
        Directory.CreateDirectory(outside);
        var kept = Path.Combine(outside, "kept.txt");
        File.WriteAllText(kept, "kept");
        _files.Add(kept);
        Directory.CreateDirectory(Path.Combine(_folder, @"files\x64"));
        Write(@"files\x64\rt640x64.dll", "library");
        var link = Path.Combine(_folder, @"files\link");
        var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "cmd.exe")) { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true };
        foreach (var argument in new[] { "/c", "mklink", "/J", link, outside })
            start.ArgumentList.Add(argument);
        using (var mklink = Process.Start(start)!)
        {
            mklink.StandardOutput.ReadToEnd();
            mklink.WaitForExit();
            Assert.Equal(0, mklink.ExitCode);
        }
        Assert.True(File.GetAttributes(link).HasFlag(FileAttributes.ReparsePoint));

        DriverFolders.Delete(_folder, _top, _ => true);

        Assert.False(Directory.Exists(_folder));
        Assert.True(Directory.Exists(Path.Combine(_top, "drivers")));
        Assert.Equal("kept", File.ReadAllText(kept));
        // Gone already, or its folder gone too: nothing to do.
        DriverFolders.Delete(_folder, _top, _ => true);
        DriverFolders.Delete(Path.Combine(_top, "gone", "package"), _top, _ => true);
        File.Delete(kept);
        Directory.Delete(outside);
    }

    [Fact]
    public void Delete_takes_read_only_files_and_ones_another_program_reads_with_delete_sharing()
    {
        // As an antivirus scan opens a file it was just told about; the classic delete would leave its name, and the folder.
        var sys = Path.Combine(_folder, @"files\rt640x64.sys");
        var cat = Path.Combine(_folder, "rt640x64.cat");
        File.SetAttributes(cat, FileAttributes.ReadOnly);
        using (var scan = new FileStream(sys, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete))
        {
            DriverFolders.Delete(_folder, _top, _ => true);

            Assert.False(Directory.Exists(_folder));
            Assert.Equal("driver", new StreamReader(scan).ReadToEnd());
        }
        Assert.True(Directory.Exists(Path.Combine(_top, "drivers")));
    }

    [Fact]
    public void Delete_leaves_a_file_another_program_has_open_and_refuses_one_outside_the_top()
    {
        var sys = Path.Combine(_folder, @"files\rt640x64.sys");
        using (new FileStream(sys, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            var refused = Assert.Throws<IOException>(() => DriverFolders.Delete(_folder, _top, _ => true));
            Assert.Equal($"Another program has {sys} open, so Zeroframe left it.", refused.Message);
        }
        Assert.True(File.Exists(sys));
        // Only folders whose chain is held: never the top itself or one outside it.
        Assert.Throws<ArgumentException>(() => DriverFolders.Delete(_top, _top, _ => true));
        Assert.Throws<ArgumentException>(() => DriverFolders.Delete(Path.Combine(Path.GetTempPath(), "elsewhere", "package"), _top, _ => true));
        OwnTopAsTheTestUser();
        Assert.Throws<IOException>(() => DriverFolders.Delete(_folder, _top, DriverFolders.ByAdmins));
        Assert.True(File.Exists(sys));
    }

    public void Dispose()
    {
        foreach (var file in _files.Where(File.Exists))
            File.Delete(file);
        foreach (var folder in new[] { Path.Combine(_folder, @"files\x64"), Path.Combine(_folder, "files"), _folder, Path.Combine(_top, "drivers"), _top })
        {
            if (Directory.Exists(folder))
                Directory.Delete(folder);
        }
    }

    /// <summary>
    /// Makes the test's user the owner of the top folder, as it is when the test runs without elevation: elevated, as on
    /// GitHub's runners, Windows makes Administrators the owner of what the test creates.
    /// </summary>
    private void OwnTopAsTheTestUser()
    {
        var top = new DirectoryInfo(_top);
        var security = top.GetAccessControl(AccessControlSections.Owner);
        security.SetOwner(WindowsIdentity.GetCurrent().User!);
        top.SetAccessControl(security);
    }

    private PackageChangedException Refused(PackageManifest made)
    {
        using var held = DriverFolders.Hold(_folder, _top, _ => true);
        return Assert.Throws<PackageChangedException>(() => held.Require(made));
    }

    private void Write(string relative, string text)
    {
        var path = Path.Combine(_folder, relative);
        File.WriteAllText(path, text);
        _files.Add(path);
    }

    private void Delete(string relative) => File.Delete(Path.Combine(_folder, relative));

    private static string Sha256(string text) => Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(text)));
}
