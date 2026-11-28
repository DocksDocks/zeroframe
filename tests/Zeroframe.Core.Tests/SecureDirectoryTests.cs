using System.Security.AccessControl;
using System.Security.Principal;
using Zeroframe.Core.Storage;

namespace Zeroframe.Core.Tests;

/// <summary>
/// Zeroframe's folders and who may change them. Folders are made only in the test's own temp folder, owned by the test's
/// user; nothing here changes C:\ProgramData or needs admin.
/// </summary>
public sealed class SecureDirectoryTests
{
    private static readonly SecurityIdentifier System = new(WellKnownSidType.LocalSystemSid, null);
    private static readonly SecurityIdentifier Administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);
    private const InheritanceFlags Inherit = InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit;

    [Fact]
    public void A_driver_package_s_folder_is_for_SYSTEM_and_Administrators_only()
    {
        var security = SecureDirectory.PackageSecurity();

        Assert.True(security.AreAccessRulesProtected);
        Assert.Equal(Administrators, security.GetOwner(typeof(SecurityIdentifier)));
        Assert.Equal([(System, FileSystemRights.FullControl, Inherit), (Administrators, FileSystemRights.FullControl, Inherit)],
            Rules(security).Select(r => ((SecurityIdentifier)r.IdentityReference, r.FileSystemRights, r.InheritanceFlags)));
        Assert.Matches("^[0-9a-f]{8}$", SecureDirectory.Unguessable());
    }

    [Fact]
    public void A_new_folder_gets_its_descriptor_in_one_step_and_a_name_that_exists_is_never_adopted()
    {
        var me = WindowsIdentity.GetCurrent().User!;
        var parent = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));
        var folder = Path.Combine(parent, "new");
        Directory.CreateDirectory(parent);
        // The test's user in place of Administrators, who only an elevated process can name as owner.
        var security = new DirectorySecurity();
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.SetOwner(me);
        security.AddAccessRule(new FileSystemAccessRule(me, FileSystemRights.FullControl, Inherit, PropagationFlags.None, AccessControlType.Allow));
        try
        {
            SecureDirectory.CreateNew(folder, security);

            // Nothing inherited from the temp folder, which lets more in.
            var made = new DirectoryInfo(folder).GetAccessControl();
            Assert.True(made.AreAccessRulesProtected);
            Assert.Equal(me, made.GetOwner(typeof(SecurityIdentifier)));
            var rule = Assert.Single(Rules(made));
            Assert.Equal((me, FileSystemRights.FullControl, false), ((SecurityIdentifier)rule.IdentityReference, rule.FileSystemRights, rule.IsInherited));

            var taken = Assert.Throws<IOException>(() => SecureDirectory.CreateNew(folder, security));
            Assert.Equal($"{folder} exists already.", taken.Message);
            var nowhere = Path.Combine(parent, "missing", "new");
            var refused = Assert.Throws<IOException>(() => SecureDirectory.CreateNew(nowhere, security));
            Assert.StartsWith($"Couldn't make {nowhere} (", refused.Message, StringComparison.Ordinal);
            Assert.False(Directory.Exists(Path.GetDirectoryName(nowhere)));
        }
        finally
        {
            if (Directory.Exists(folder))
                Directory.Delete(folder);
            Directory.Delete(parent);
        }
    }

    private const string Writer = "S-1-5-21-1-2-3-1001";
    /// <summary>
    /// C:\ProgramData\Zeroframe, its logs and WebView2 folders on this PC as an older build locked them (read with Get-Acl,
    /// changed by nothing here). The WebView2 profile folder adds the writer's two entries of the fourth row.
    /// </summary>
    private const string DataFolder = "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

    [Theory]
    [InlineData(DataFolder, false, true)]
    [InlineData("O:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", false, true)]
    [InlineData(DataFolder + "(D;OICI;FA;;;WD)", false, true)]
    [InlineData(DataFolder + "(A;;0x1201bf;;;" + Writer + ")(A;OICIIO;0x1301bf;;;" + Writer + ")", true, true)]
    // Owned by a user, who can change the DACL whenever they like.
    [InlineData("O:" + Writer + "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", false, false)]
    // Inheriting from ProgramData, which lets Users make files and folders.
    [InlineData("O:BAD:AI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", false, false)]
    [InlineData("O:BAD:NO_ACCESS_CONTROL", false, false)]
    [InlineData(DataFolder + "(A;OICI;0x1301bf;;;BU)", false, false)]
    [InlineData(DataFolder + "(A;OICIIO;0x2;;;BU)", false, false)]
    [InlineData(DataFolder + "(A;OICIIO;FA;;;CO)", false, false)]
    [InlineData(DataFolder + "(A;OICI;GA;;;BU)", false, false)]
    [InlineData(DataFolder + "(A;;0x40000;;;BU)", false, false)]
    // The writer's entries only for the writer Zeroframe named, and only as Ensure makes them.
    [InlineData(DataFolder + "(A;;0x1201bf;;;" + Writer + ")(A;OICIIO;0x1301bf;;;" + Writer + ")", false, false)]
    [InlineData(DataFolder + "(A;OICI;0x1301bf;;;" + Writer + ")", true, false)]
    public void Only_a_folder_SYSTEM_or_Administrators_own_and_alone_can_change_is_locked(string sddl, bool withWriter, bool locked)
    {
        Assert.Equal(locked, SecureDirectory.IsLocked(new RawSecurityDescriptor(sddl), withWriter ? new SecurityIdentifier(Writer) : null));
    }

    [Fact]
    public void What_Ensure_makes_is_locked()
    {
        foreach (var writer in new[] { null, new SecurityIdentifier(Writer) })
        {
            var made = new RawSecurityDescriptor(SecureDirectory.EnsureSecurity(writer).GetSecurityDescriptorBinaryForm(), 0);
            Assert.True(SecureDirectory.IsLocked(made, writer));
        }
        Assert.True(SecureDirectory.IsLocked(new RawSecurityDescriptor(SecureDirectory.PackageSecurity().GetSecurityDescriptorBinaryForm(), 0), null));
    }

    [Fact]
    public void Ensure_keeps_a_locked_folder_and_moves_aside_one_anyone_else_made()
    {
        var me = WindowsIdentity.GetCurrent().User!;
        var parent = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));
        var folder = Path.Combine(parent, "data");
        var kept = Path.Combine(folder, "kept.txt");
        var planted = Path.Combine(folder, "planted.txt");
        Directory.CreateDirectory(parent);
        var security = new DirectorySecurity();
        security.SetAccessRuleProtection(isProtected: true, preserveInheritance: false);
        security.SetOwner(me);
        security.AddAccessRule(new FileSystemAccessRule(me, FileSystemRights.FullControl, Inherit, PropagationFlags.None, AccessControlType.Allow));
        // As IsLocked, with the test's user in place of Administrators: a protected DACL it owns.
        Func<RawSecurityDescriptor, bool> locked = d => d.Owner == me && d.ControlFlags.HasFlag(ControlFlags.DiscretionaryAclProtected);
        string? aside = null;
        try
        {
            SecureDirectory.Ensure(folder, security, locked, elevated: true);
            Assert.True(new DirectoryInfo(folder).GetAccessControl().AreAccessRulesProtected);
            File.WriteAllText(kept, "");
            SecureDirectory.Ensure(folder, security, locked, elevated: true);
            Assert.True(File.Exists(kept));
            File.Delete(kept);
            Directory.Delete(folder);

            // Made first by "another account": a plain folder that inherits the temp folder's ACL.
            Directory.CreateDirectory(folder);
            File.WriteAllText(planted, "");
            var refused = Assert.Throws<IOException>(() => SecureDirectory.Ensure(folder, security, locked, elevated: false));
            Assert.Equal($"{folder} was made by another account. Run Zeroframe as administrator, which moves it aside.", refused.Message);
            using (File.OpenRead(planted))
            {
                // Its maker still has a file in it open.
                var busy = Assert.Throws<IOException>(() => SecureDirectory.Ensure(folder, security, locked, elevated: true));
                Assert.Equal($"{folder} was made by another account and is in use. Restart Windows, then run Zeroframe again.", busy.Message);
                Assert.True(File.Exists(planted));
            }

            SecureDirectory.Ensure(folder, security, locked, elevated: true);

            aside = Assert.Single(Directory.GetDirectories(parent, "data.untrusted-*"));
            Assert.Matches(@"\\data\.untrusted-\d{8}-\d{6}-[0-9a-f]{8}$", aside);
            Assert.True(File.Exists(Path.Combine(aside, "planted.txt")));
            Assert.Empty(Directory.EnumerateFileSystemEntries(folder));
            Assert.True(new DirectoryInfo(folder).GetAccessControl().AreAccessRulesProtected);
        }
        finally
        {
            if (aside is not null)
            {
                File.Delete(Path.Combine(aside, "planted.txt"));
                Directory.Delete(aside);
            }
            if (File.Exists(planted))
                File.Delete(planted);
            if (Directory.Exists(folder))
                Directory.Delete(folder);
            Directory.Delete(parent);
        }
    }

    /// <summary>C:\ProgramData\Zeroframe\zeroframe.db and logs\app.log on this PC (read with Get-Acl): inherited from the folder.</summary>
    private const string Journal = "O:BAG:" + Writer + "D:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)";

    [Theory]
    [InlineData(Journal, true)]
    [InlineData("O:" + Writer + "D:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)", false)]
    [InlineData(Journal + "(A;ID;0x1301bf;;;BU)", false)]
    [InlineData(Journal + "(A;;0x2;;;" + Writer + ")", false)]
    [InlineData("O:BAD:NO_ACCESS_CONTROL", false)]
    public void Only_a_file_SYSTEM_or_Administrators_own_and_alone_can_change_is_locked(string sddl, bool locked)
    {
        Assert.Equal(locked, SecureDirectory.IsLockedFile(new RawSecurityDescriptor(sddl)));
    }

    [Fact]
    public void A_journal_file_anyone_else_could_change_is_moved_aside_before_it_is_read()
    {
        var folder = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));
        var wal = Path.Combine(folder, "zeroframe.db-wal");
        Directory.CreateDirectory(folder);
        File.WriteAllText(wal, "planted");
        string? aside = null;
        try
        {
            SecureDirectory.SetAsideUntrusted(Path.Combine(folder, "zeroframe.db-shm"), _ => false);
            SecureDirectory.SetAsideUntrusted(wal, _ => true);
            Assert.True(File.Exists(wal));
            using (new FileStream(wal, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                var busy = Assert.Throws<IOException>(() => SecureDirectory.SetAsideUntrusted(wal, _ => false));
                Assert.Equal($"{wal} can be changed by another account and is in use. Restart Windows, then run Zeroframe again.", busy.Message);
            }

            SecureDirectory.SetAsideUntrusted(wal, _ => false);

            Assert.False(File.Exists(wal));
            aside = Assert.Single(Directory.GetFiles(folder));
            Assert.Matches(@"\\zeroframe\.db-wal\.untrusted-\d{8}-\d{6}-[0-9a-f]{8}$", aside);
            Assert.Equal("planted", File.ReadAllText(aside));
        }
        finally
        {
            if (aside is not null)
                File.Delete(aside);
            if (File.Exists(wal))
                File.Delete(wal);
            Directory.Delete(folder);
        }
        // And the journal's own files are checked before SQLite first opens it.
        var database = File.ReadAllText(Path.Combine(HostTests.RepoRoot(), "src", "Zeroframe.Core", "Storage", "ZeroframeDatabase.cs"));
        Assert.Equal(["-wal", "-shm", "-journal"], ZeroframeDatabase.SideFiles);
        Assert.InRange(database.IndexOf("SecureDirectory.SetAsideUntrusted(path + side);", StringComparison.Ordinal), 0,
            database.IndexOf("Migrate();", StringComparison.Ordinal));
    }

    [Fact]
    public void A_file_is_trusted_only_through_a_handle_to_itself()
    {
        var folder = Path.Combine(Path.GetTempPath(), "zeroframe-tests", Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(folder);
        try
        {
            // Missing: nothing to distrust yet. A folder where a file belongs isn't one. The test's user isn't Administrators.
            Assert.True(SecureDirectory.IsTrustedFile(Path.Combine(folder, "app.log")));
            Assert.False(SecureDirectory.IsTrustedFile(folder));
            File.WriteAllText(Path.Combine(folder, "app.log"), "");
            Assert.False(SecureDirectory.IsTrustedFile(Path.Combine(folder, "app.log")));
        }
        finally
        {
            File.Delete(Path.Combine(folder, "app.log"));
            Directory.Delete(folder);
        }
    }

    private static IEnumerable<FileSystemAccessRule> Rules(FileSystemSecurity security) =>
        security.GetAccessRules(includeExplicit: true, includeInherited: true, typeof(SecurityIdentifier)).Cast<FileSystemAccessRule>();
}
