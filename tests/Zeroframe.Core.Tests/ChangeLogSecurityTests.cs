using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;
using static Zeroframe.Core.Platform.Windows.NativeMethods;
using static Zeroframe.Core.Tests.ChangeLogWriterTests;

namespace Zeroframe.Core.Tests;

// Every native/ACL case is CI-only and operates exclusively on this test's temporary objects.
public sealed class ChangeLogSecurityTests
{
    private static readonly SecurityIdentifier Administrators = new(WellKnownSidType.BuiltinAdministratorsSid, null);
    private static readonly SecurityIdentifier System = new(WellKnownSidType.LocalSystemSid, null);
    private static readonly SecurityIdentifier Users = new(WellKnownSidType.BuiltinUsersSid, null);
    private const int TestFileCap = 1_024;

    [MachineFact]
    public void ChangeLog_private_directory_current_archive_and_sidecar_deny_a_standard_token_read_write_and_squatting()
    {
        using var folder = new ChangeLogTestFolder();
        _ = PreparePrivateLog(folder);
        AssertPrivate(new DirectoryInfo(folder.LogDirectory));
        foreach (var path in folder.Leaves)
            AssertPrivate(new FileInfo(path));
        var squat = folder.Track(Path.Combine(folder.LogDirectory, "squatted"));
        using var standard = StandardToken();

        WindowsIdentity.RunImpersonated(standard, () =>
        {
            using var identity = WindowsIdentity.GetCurrent();
            Assert.False(new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator));
            Assert.Throws<UnauthorizedAccessException>(() => Directory.GetFiles(folder.LogDirectory));
            foreach (var path in folder.Leaves)
            {
                Assert.Throws<UnauthorizedAccessException>(() => File.OpenRead(path));
                Assert.Throws<UnauthorizedAccessException>(() => File.Open(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None));
            }
            Assert.Throws<UnauthorizedAccessException>(() => File.Open(squat, FileMode.CreateNew, FileAccess.Write, FileShare.None));
        });

        Assert.False(File.Exists(squat));
    }

    [MachineFact]
    public void ChangeLog_user_owned_current_archive_or_sidecar_is_refused_without_relocking_or_overwriting_it()
    {
        using var identity = WindowsIdentity.GetCurrent();
        AssertUnsafeLeafSecurityIsUntouched(file =>
        {
            var security = file.GetAccessControl();
            security.SetOwner(identity.User!);
            file.SetAccessControl(security);
        });
    }

    [MachineFact]
    public void ChangeLog_even_read_only_Users_access_on_any_existing_leaf_is_refused_because_the_log_is_private()
    {
        foreach (var rights in new[] { FileSystemRights.Read, FileSystemRights.Modify })
        {
            AssertUnsafeLeafSecurityIsUntouched(file =>
            {
                var security = file.GetAccessControl();
                security.AddAccessRule(new FileSystemAccessRule(Users, rights, AccessControlType.Allow));
                file.SetAccessControl(security);
            });
        }
    }

    [MachineFact]
    public void ChangeLog_an_unprotected_leaf_DACL_is_not_adopted_even_when_its_inherited_rules_are_private()
    {
        AssertUnsafeLeafSecurityIsUntouched(file =>
        {
            var security = file.GetAccessControl();
            security.SetAccessRuleProtection(isProtected: false, preserveInheritance: true);
            file.SetAccessControl(security);
        });
    }

    [MachineFact]
    public void ChangeLog_a_directory_at_any_file_leaf_is_refused_without_changing_other_generations()
    {
        for (var leaf = 0; leaf < 3; leaf++)
        {
            using var folder = new ChangeLogTestFolder();
            var log = PreparePrivateLog(folder);
            var path = folder.Leaves[leaf];
            var original = folder.Track(Path.Combine(folder.DataDirectory, "original-leaf"));
            var before = folder.Leaves.Select(File.ReadAllBytes).ToArray();
            File.Move(path, original);
            Directory.CreateDirectory(path);
            try
            {
                Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed("refused")));
                Assert.True(Directory.Exists(path));
                Assert.Equal(before[leaf], File.ReadAllBytes(original));
                for (var other = 0; other < folder.Leaves.Length; other++)
                    if (other != leaf)
                        Assert.Equal(before[other], File.ReadAllBytes(folder.Leaves[other]));
            }
            finally
            {
                Directory.Delete(path);
                File.Move(original, path);
            }
        }
    }

    [MachineFact]
    public void ChangeLog_reparse_leaves_are_refused_even_when_their_targets_have_the_trusted_private_descriptor()
    {
        for (var leaf = 0; leaf < 3; leaf++)
        {
            using var folder = new ChangeLogTestFolder();
            var log = PreparePrivateLog(folder);
            var path = folder.Leaves[leaf];
            var target = folder.Track(Path.Combine(folder.DataDirectory, "trusted-target"));
            var before = folder.Leaves.Select(File.ReadAllBytes).ToArray();
            File.Move(path, target);
            try
            {
                File.CreateSymbolicLink(path, target);
                AssertPrivate(new FileInfo(target));

                Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed("refused")));

                Assert.True(File.GetAttributes(path).HasFlag(FileAttributes.ReparsePoint));
                Assert.Equal(before[leaf], File.ReadAllBytes(target));
                for (var other = 0; other < folder.Leaves.Length; other++)
                    if (other != leaf)
                        Assert.Equal(before[other], File.ReadAllBytes(folder.Leaves[other]));
            }
            finally
            {
                File.Delete(path);
                File.Move(target, path);
            }
        }
    }

    [MachineFact]
    public void ChangeLog_hardlinked_current_archive_or_sidecar_is_refused_without_deleting_either_name_and_can_retry_after_removal()
    {
        for (var leaf = 0; leaf < 3; leaf++)
        {
            using var folder = new ChangeLogTestFolder();
            var log = PreparePrivateLog(folder);
            var path = folder.Leaves[leaf];
            var alias = folder.Track(Path.Combine(folder.DataDirectory, "other-name"));
            var before = folder.Leaves.Select(File.ReadAllBytes).ToArray();
            if (!CreateHardLink(alias, path, 0))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            try
            {
                Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed("refused")));

                Assert.True(File.Exists(path));
                Assert.True(File.Exists(alias));
                Assert.Equal(before[leaf], File.ReadAllBytes(alias));
                for (var other = 0; other < folder.Leaves.Length; other++)
                    Assert.Equal(before[other], File.ReadAllBytes(folder.Leaves[other]));
            }
            finally
            {
                File.Delete(alias);
            }

            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("recovered")));
        }
    }

    [MachineFact]
    public void ChangeLog_an_untrusted_data_directory_is_moved_aside_without_relocking_its_contents()
    {
        using var folder = new ChangeLogTestFolder();
        Directory.CreateDirectory(folder.DataDirectory);
        var planted = folder.Track(Path.Combine(folder.DataDirectory, "planted.txt"));
        File.WriteAllText(planted, "private content belonging to the old directory", Encoding.UTF8);
        MakeUserOwned(new DirectoryInfo(folder.DataDirectory));
        var before = new DirectoryInfo(folder.DataDirectory).GetAccessControl().GetSecurityDescriptorBinaryForm();
        try
        {
            Assert.Equal(ChangeWriteStatus.Written, folder.Writer(secure: true).TryWrite(Completed()));

            var aside = Assert.Single(Directory.GetDirectories(folder.Root, "data.untrusted-*"));
            Assert.Equal(before, new DirectoryInfo(aside).GetAccessControl().GetSecurityDescriptorBinaryForm());
            Assert.Equal("private content belonging to the old directory", File.ReadAllText(Path.Combine(aside, "planted.txt")));
            Assert.False(File.Exists(planted));
            AssertPrivate(new DirectoryInfo(folder.LogDirectory));
            Assert.Single(ReadRecords(folder.Current));
        }
        finally
        {
            foreach (var aside in Directory.GetDirectories(folder.Root, "data.untrusted-*"))
                folder.Track(Path.Combine(aside, "planted.txt"));
        }
    }

    [MachineFact]
    public void ChangeLog_a_Users_readable_logs_parent_is_moved_aside_not_relocked_in_place()
    {
        using var folder = new ChangeLogTestFolder();
        SecureDirectory.Ensure(folder.DataDirectory);
        SecureDirectory.CreateNew(folder.LogDirectory, SecureDirectory.EnsureSecurity(null));
        var planted = folder.Track(Path.Combine(folder.LogDirectory, "planted.txt"));
        File.WriteAllText(planted, "old readable log", Encoding.UTF8);
        var before = new DirectoryInfo(folder.LogDirectory).GetAccessControl().GetSecurityDescriptorBinaryForm();
        try
        {
            Assert.Equal(ChangeWriteStatus.Written, folder.Writer(secure: true).TryWrite(Completed()));

            var aside = Assert.Single(Directory.GetDirectories(folder.DataDirectory, "logs.untrusted-*"));
            Assert.Equal(before, new DirectoryInfo(aside).GetAccessControl().GetSecurityDescriptorBinaryForm());
            Assert.Equal("old readable log", File.ReadAllText(Path.Combine(aside, "planted.txt")));
            Assert.False(File.Exists(planted));
            AssertPrivate(new DirectoryInfo(folder.LogDirectory));
        }
        finally
        {
            foreach (var aside in Directory.GetDirectories(folder.DataDirectory, "logs.untrusted-*"))
                folder.Track(Path.Combine(aside, "planted.txt"));
        }
    }

    [MachineFact]
    public void ChangeLog_an_unsafe_parent_that_cannot_move_aside_is_refused_without_using_or_relocking_it()
    {
        using var folder = new ChangeLogTestFolder();
        SecureDirectory.Ensure(folder.DataDirectory);
        SecureDirectory.CreateNew(folder.LogDirectory, SecureDirectory.EnsureSecurity(null));
        var planted = folder.Track(Path.Combine(folder.LogDirectory, "planted.txt"));
        File.WriteAllText(planted, "still owned by the old directory", Encoding.UTF8);
        var descriptor = new DirectoryInfo(folder.LogDirectory).GetAccessControl().GetSecurityDescriptorBinaryForm();
        using (File.Open(planted, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            var status = folder.Writer(secure: true, lockTimeout: TimeSpan.Zero).TryWrite(Completed());
            Assert.Contains(status, new[] { ChangeWriteStatus.UnsafePath, ChangeWriteStatus.Unavailable });
        }

        Assert.Equal(descriptor, new DirectoryInfo(folder.LogDirectory).GetAccessControl().GetSecurityDescriptorBinaryForm());
        Assert.Equal("still owned by the old directory", File.ReadAllText(planted));
        Assert.False(File.Exists(folder.Current));
        Assert.False(File.Exists(folder.Sidecar));
        Assert.Empty(Directory.GetDirectories(folder.DataDirectory, "logs.untrusted-*"));
    }

    [MachineFact]
    public void ChangeLog_a_redirected_logs_parent_is_moved_aside_as_a_link_and_never_writes_to_its_trusted_target()
    {
        using var folder = new ChangeLogTestFolder();
        SecureDirectory.Ensure(folder.DataDirectory);
        var target = Path.Combine(folder.Root, "trusted-target");
        SecureDirectory.CreateNew(target, SecureDirectory.PackageSecurity());
        var marker = folder.Track(Path.Combine(target, "marker.txt"));
        File.WriteAllText(marker, "leave this target alone", Encoding.UTF8);
        Directory.CreateSymbolicLink(folder.LogDirectory, target);
        var descriptor = new DirectoryInfo(target).GetAccessControl().GetSecurityDescriptorBinaryForm();
        try
        {
            Assert.Equal(ChangeWriteStatus.Written, folder.Writer(secure: true).TryWrite(Completed()));

            var aside = Assert.Single(Directory.GetDirectories(folder.DataDirectory, "logs.untrusted-*"));
            Assert.True(File.GetAttributes(aside).HasFlag(FileAttributes.ReparsePoint));
            Assert.False(File.GetAttributes(folder.LogDirectory).HasFlag(FileAttributes.ReparsePoint));
            Assert.Equal(new[] { "marker.txt" }, Directory.GetFiles(target).Select(Path.GetFileName));
            Assert.Equal("leave this target alone", File.ReadAllText(marker));
            Assert.Equal(descriptor, new DirectoryInfo(target).GetAccessControl().GetSecurityDescriptorBinaryForm());
            AssertPrivate(new DirectoryInfo(folder.LogDirectory));
        }
        finally
        {
            // Remove only the test's link, never traverse it during TempFolder's empty-directory cleanup.
            foreach (var aside in Directory.GetDirectories(folder.DataDirectory, "logs.untrusted-*"))
                if (File.GetAttributes(aside).HasFlag(FileAttributes.ReparsePoint))
                    Directory.Delete(aside);
            if (Directory.Exists(folder.LogDirectory) && File.GetAttributes(folder.LogDirectory).HasFlag(FileAttributes.ReparsePoint))
                Directory.Delete(folder.LogDirectory);
        }
    }

    [MachineFact]
    public void ChangeLog_an_ancestor_alias_is_refused_before_creating_files_through_the_redirected_path()
    {
        using var folder = new ChangeLogTestFolder();
        SecureDirectory.Ensure(folder.DataDirectory);
        var nested = Path.Combine(folder.DataDirectory, "nested");
        SecureDirectory.CreateNew(nested, SecureDirectory.PackageSecurity());
        var nestedLogs = Path.Combine(nested, "logs");
        SecureDirectory.CreateNew(nestedLogs, SecureDirectory.PackageSecurity());
        foreach (var name in new[] { "changes.jsonl", "changes.jsonl.1", ".changes-lock" })
            folder.Track(Path.Combine(nestedLogs, name));
        var marker = folder.Track(Path.Combine(nestedLogs, "marker.txt"));
        File.WriteAllText(marker, "must not create a sidecar here", Encoding.UTF8);
        var alias = Path.Combine(folder.Root, "ancestor-alias");
        Directory.CreateSymbolicLink(alias, folder.DataDirectory);
        try
        {
            var log = JsonChangeLog.CreateForTests(Path.Combine(alias, "nested"), ChangeProcess.Cli, secure: true);

            Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed()));

            Assert.Equal(new[] { "marker.txt" }, Directory.GetFiles(nestedLogs).Select(Path.GetFileName));
            Assert.Equal("must not create a sidecar here", File.ReadAllText(marker));
        }
        finally
        {
            Directory.Delete(alias);
        }
    }

    [MachineFact]
    public void ChangeLog_directory_pins_refuse_an_existing_delete_capable_handle_and_release_after_failure()
    {
        for (var parent = 0; parent < 2; parent++)
        {
            using var folder = new ChangeLogTestFolder();
            var log = PreparePrivateLog(folder);
            var paths = new[] { folder.DataDirectory, folder.LogDirectory };
            var before = folder.Leaves.Select(File.ReadAllBytes).ToArray();
            using (var mover = CreateFile(paths[parent], (uint)FileSystemRights.Delete, FileShareRead | FileShareWrite | FileShareDelete,
                0, OpenExisting, FileFlagBackupSemantics | FileFlagOpenReparsePoint, 0))
            {
                Assert.False(mover.IsInvalid);
                Assert.Equal(ChangeWriteStatus.Unavailable, log.TryWrite(Completed("refused")));
                for (var leaf = 0; leaf < folder.Leaves.Length; leaf++)
                    Assert.Equal(before[leaf], File.ReadAllBytes(folder.Leaves[leaf]));
            }

            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed("after-pin-release")));
        }
    }

    [MachineFact]
    public void ChangeLog_the_exclusive_sidecar_keeps_its_file_identity_across_release_rotation_and_independent_writers()
    {
        using var folder = new ChangeLogTestFolder();
        var first = PreparePrivateLog(folder);
        var identity = Identity(folder.Sidecar);
        var second = folder.Writer(secure: true, maxFileBytes: TestFileCap, lockTimeout: TimeSpan.Zero);
        for (var index = 0; index < 12; index++)
        {
            Assert.Equal(ChangeWriteStatus.Written, (index % 2 == 0 ? first : second).TryWrite(Completed($"rotation-{index:00}")));
            Assert.Equal(identity, Identity(folder.Sidecar));
            AssertPrivate(new FileInfo(folder.Sidecar));
        }
        using (File.Open(folder.Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            Assert.Equal(ChangeWriteStatus.TimedOut, second.TryWrite(Completed("contested")));
        Assert.Equal(identity, Identity(folder.Sidecar));
    }

    [MachineFact]
    public void ChangeLog_rotation_neither_replaces_nor_releases_an_existing_protected_change_lease()
    {
        using var database = new TempDatabase(secure: true);
        using var folder = new ChangeLogTestFolder();
        var lease = new ChangeLease(database.Database);
        using (var owner = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("log-test", LeasePurpose.Apply, []))).Owner)
        {
            _ = PreparePrivateLog(folder);

            Assert.Equal(owner.Holder, lease.Current()?.Holder);
            Assert.Equal(owner.Holder, Assert.IsType<LeaseResult.Busy>(new ChangeLease(database.Database)
                .TryAcquire(new("independent", LeasePurpose.RevertAll, []))).Holder);
        }
        using var next = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("after-log-test", LeasePurpose.RevertAll, []))).Owner;
    }

    [MachineFact]
    public void ChangeLog_the_unsecured_test_factory_relaxes_ACLs_not_leaf_identity_or_link_refusal()
    {
        foreach (var symbolic in new[] { false, true })
        {
            for (var leaf = 0; leaf < 3; leaf++)
            {
                using var folder = new ChangeLogTestFolder();
                var log = folder.Writer(maxFileBytes: TestFileCap);
                for (var index = 0; index < 12; index++)
                    Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed($"batch-{index:00}")));
                var path = folder.Leaves[leaf];
                var alias = folder.Track(Path.Combine(folder.DataDirectory, "other-name"));
                var before = File.ReadAllBytes(path);
                if (symbolic)
                    File.Move(path, alias);
                else if (!CreateHardLink(alias, path, 0))
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                try
                {
                    if (symbolic)
                        File.CreateSymbolicLink(path, alias);

                    Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed("refused")));
                    Assert.Equal(before, File.ReadAllBytes(alias));
                    Assert.True(File.Exists(path));
                }
                finally
                {
                    if (symbolic)
                    {
                        File.Delete(path);
                        File.Move(alias, path);
                    }
                    else
                    {
                        File.Delete(alias);
                    }
                }
            }
        }
    }

    private static JsonChangeLog PreparePrivateLog(ChangeLogTestFolder folder)
    {
        Assert.True(Environment.IsPrivilegedProcess);
        var log = folder.Writer(clock: new FakeClock(), secure: true, maxFileBytes: TestFileCap);
        for (var index = 0; index < 12; index++)
            Assert.Equal(ChangeWriteStatus.Written, log.TryWrite(Completed($"batch-{index:00}")));
        Assert.All(folder.Leaves, path => Assert.True(File.Exists(path)));
        return log;
    }

    private static void AssertUnsafeLeafSecurityIsUntouched(Action<FileInfo> makeUnsafe)
    {
        for (var leaf = 0; leaf < 3; leaf++)
        {
            using var folder = new ChangeLogTestFolder();
            var log = PreparePrivateLog(folder);
            var file = new FileInfo(folder.Leaves[leaf]);
            makeUnsafe(file);
            var before = folder.Leaves.Select(File.ReadAllBytes).ToArray();
            var descriptor = file.GetAccessControl().GetSecurityDescriptorBinaryForm();

            Assert.Equal(ChangeWriteStatus.UnsafePath, log.TryWrite(Completed("refused")));

            Assert.Equal(descriptor, file.GetAccessControl().GetSecurityDescriptorBinaryForm());
            for (var other = 0; other < folder.Leaves.Length; other++)
                Assert.Equal(before[other], File.ReadAllBytes(folder.Leaves[other]));
        }
    }

    private static void AssertPrivate(FileSystemInfo entry)
    {
        FileSystemSecurity security = entry is DirectoryInfo directory ? directory.GetAccessControl() : ((FileInfo)entry).GetAccessControl();
        Assert.Equal(Administrators, security.GetOwner(typeof(SecurityIdentifier)));
        Assert.True(security.AreAccessRulesProtected);
        var allowed = security.GetAccessRules(includeExplicit: true, includeInherited: true, typeof(SecurityIdentifier))
            .Cast<FileSystemAccessRule>().Where(rule => rule.AccessControlType == AccessControlType.Allow).ToArray();
        Assert.Equal(new[] { Administrators.Value, System.Value }.Order(StringComparer.Ordinal),
            allowed.Select(rule => rule.IdentityReference.Value).Order(StringComparer.Ordinal));
        Assert.All(allowed, rule => Assert.Equal(FileSystemRights.FullControl, rule.FileSystemRights));
    }

    private static void MakeUserOwned(DirectoryInfo directory)
    {
        using var identity = WindowsIdentity.GetCurrent();
        var security = directory.GetAccessControl();
        security.SetOwner(identity.User!);
        directory.SetAccessControl(security);
    }

    private static FileIdentity Identity(string path)
    {
        using var stream = File.Open(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        if (!GetFileInformationByHandle(stream.SafeFileHandle, out var information))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return new FileIdentity(information.Volume, information.IndexHigh, information.IndexLow);
    }

    private static SafeAccessTokenHandle StandardToken()
    {
        using var identity = WindowsIdentity.GetCurrent(TokenAccessLevels.Query | TokenAccessLevels.Duplicate | TokenAccessLevels.Impersonate);
        var bytes = new byte[Administrators.BinaryLength];
        Administrators.GetBinaryForm(bytes, 0);
        var pin = GCHandle.Alloc(bytes, GCHandleType.Pinned);
        try
        {
            // A deny-only Administrators SID prevents the account's normal admin grant from bypassing the private ACL.
            var disabled = new[] { new SidAndAttributes { Sid = pin.AddrOfPinnedObject(), Attributes = 0 } };
            if (!CreateRestrictedToken(identity.AccessToken, 1, 1, disabled, 0, 0, 0, 0, out var token))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            return token;
        }
        finally
        {
            pin.Free();
        }
    }

    private readonly record struct FileIdentity(uint Volume, uint High, uint Low);

    [StructLayout(LayoutKind.Sequential)]
    private struct SidAndAttributes
    {
        public nint Sid;
        public uint Attributes;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct FileInformation
    {
        public uint Attributes;
        public uint CreationTimeLow;
        public uint CreationTimeHigh;
        public uint LastAccessTimeLow;
        public uint LastAccessTimeHigh;
        public uint LastWriteTimeLow;
        public uint LastWriteTimeHigh;
        public uint Volume;
        public uint SizeHigh;
        public uint SizeLow;
        public uint Links;
        public uint IndexHigh;
        public uint IndexLow;
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateHardLinkW", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLink(string fileName, string existingFile, nint security);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandle(SafeFileHandle file, out FileInformation information);

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateRestrictedToken(SafeAccessTokenHandle existing, uint flags, uint disableCount,
        [In] SidAndAttributes[] disable, uint deletePrivilegeCount, nint deletePrivileges, uint restrictCount, nint restrict,
        out SafeAccessTokenHandle token);
}
