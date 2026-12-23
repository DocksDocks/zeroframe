using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using Microsoft.Data.Sqlite;
using Microsoft.Win32.SafeHandles;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public abstract class LeaseLifetimeTestBase : IDisposable
{
    internal readonly TempDatabase _database = new();
    internal readonly FakeClock _clock = new();
    protected ChangeLease Lease() => new(_database.Database, _clock);
    protected static LeaseRequest Request(LeasePurpose purpose = LeasePurpose.Apply, params string[] resources) => new("lifetime", purpose, resources);
    protected string Sidecar => _database.FilePath + LeaseOwnerFile.Suffix;

    public void Dispose() => _database.Dispose();

    /// <summary>The crashed child's lease, busy past its expiry: only a handle on its lock file keeps it so.</summary>
    internal static Func<LeaseResult, bool> BusyPastExpiry(LeaseProcessFixture child) =>
        result => result is LeaseResult.Busy busy && busy.Holder == child.Holder;

    protected void Execute(string sql)
    {
        using var connection = _database.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.ExecuteNonQuery();
    }

    protected object? Scalar(string sql)
    {
        using var connection = _database.Database.Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        return command.ExecuteScalar();
    }
}

public sealed class LeaseLifetimeTests : LeaseLifetimeTestBase
{

    [Theory]
    [InlineData(LeasePurpose.Apply)]
    [InlineData(LeasePurpose.RevertAll)]
    public void An_owner_without_timer_delivery_keeps_its_real_lock_past_expiry(LeasePurpose purpose)
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(purpose, "PowerActiveOp"))).Owner;
        var original = Lease().Current()!;
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromDays(1));
        var independent = new ChangeLease(new ZeroframeDatabase(_database.FilePath, secure: false), _clock);

        var current = independent.Current()!;
        Assert.Equal((original.Holder, original.Purpose, original.Pid, original.ExpiresAt),
            (current.Holder, current.Purpose, current.Pid, current.ExpiresAt));
        Assert.True(original.Resources.SetEquals(current.Resources));
        Assert.Equal(owner.Holder, Assert.IsType<LeaseResult.Busy>(independent.TryAcquire(Request(LeasePurpose.RevertAll))).Holder);
        var locked = Assert.Throws<IOException>(() => File.Open(Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None));
        Assert.Equal(32, locked.HResult & 0xffff);
        Assert.True(owner.Renew());
        Assert.Equal(owner.Holder, independent.Current()?.Holder);
    }

    [Fact]
    public void Session_open_and_claim_still_defer_overlapping_resources_after_expiry()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Apply, "PowerActiveOp"))).Owner;
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));
        var sessions = new SqliteSessionStore(_database.Database, _clock);
        var actions = new Dictionary<string, IReadOnlySet<string>>
        {
            ["power"] = new HashSet<string> { "PowerActiveOp" },
            ["service"] = new HashSet<string> { "service|TAILSCALE" },
        };

        var opening = sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow().AddHours(-1), 1), actions);

        Assert.True(opening.Opened);
        Assert.Equal(["power"], opening.Deferred);
        Assert.Equal(["service|TAILSCALE"], sessions.Load("s1")!.Claims);
        Assert.Equal(["service"], sessions.Claim("s1", actions));
        Assert.Equal(["service|TAILSCALE"], sessions.Load("s1")!.Claims);
    }

    [Fact]
    public void An_expired_global_undo_owner_still_refuses_a_new_session()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.RevertAll))).Owner;
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));
        var sessions = new SqliteSessionStore(_database.Database, _clock);
        var actions = new Dictionary<string, IReadOnlySet<string>> { ["power"] = new HashSet<string> { "PowerActiveOp" } };

        var opening = sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions);

        Assert.False(opening.Opened);
        Assert.Equal(["power"], opening.Deferred);
        Assert.Empty(sessions.OpenSessions());
    }

    [Fact]
    public void A_held_file_with_a_missing_row_refuses_writers_and_all_session_claim_paths()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Apply, "PowerActiveOp"))).Owner;
        var sessions = new SqliteSessionStore(_database.Database, _clock);
        var actions = new Dictionary<string, IReadOnlySet<string>> { ["power"] = new HashSet<string> { "PowerActiveOp" } };
        sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions);
        Execute("DELETE FROM change_lease;");

        Assert.False(owner.Renew());
        Assert.Throws<IOException>(() => Lease().Current());
        Assert.Throws<IOException>(() => Lease().TryAcquire(Request()));
        Assert.Throws<IOException>(() => sessions.Open(new SessionRow("s2", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions));
        Assert.Throws<IOException>(() => sessions.Claim("s1", actions));
        Assert.Empty(sessions.Load("s1")!.Claims);
        Assert.Null(sessions.Load("s2"));
    }

    [Theory]
    [InlineData("UPDATE change_lease SET holder = ''; ")]
    [InlineData("UPDATE change_lease SET pid = 0; ")]
    [InlineData("UPDATE change_lease SET resources = '[null]'; ")]
    [InlineData("UPDATE change_lease SET purpose = 'drift';")]
    [InlineData("UPDATE change_lease SET resources = '[\"PowerActiveOp\"]';")]
    public void Inconsistent_held_metadata_never_becomes_an_available_lease(string corruption)
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
        var sessions = new SqliteSessionStore(_database.Database, _clock);
        var actions = new Dictionary<string, IReadOnlySet<string>> { ["power"] = new HashSet<string> { "PowerActiveOp" } };
        sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions);
        Execute(corruption);
        Assert.Throws<IOException>(() => Lease().Current());
        Assert.Throws<IOException>(() => Lease().TryAcquire(Request()));
        Assert.Throws<IOException>(() => sessions.Open(new SessionRow("s2", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions));
        Assert.Throws<IOException>(() => sessions.Claim("s1", actions));
    }

    [Fact]
    public void Session_and_resource_refusals_close_the_tentative_file_handle()
    {
        TestSessions.Open(_database.Database, "s1", "PowerActiveOp");
        Assert.IsType<LeaseResult.SessionOpen>(Lease().TryAcquire(Request(LeasePurpose.RevertAll)));
        Assert.IsType<LeaseResult.Conflict>(Lease().TryAcquire(Request(LeasePurpose.Apply, "PowerActiveOp")));
        TestSessions.End(_database.Database, "s1");

        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
        Assert.Equal(owner.Holder, Lease().Current()?.Holder);
    }

    [Fact]
    public void A_failed_database_write_rolls_back_and_closes_the_tentative_handle()
    {
        Execute("CREATE TRIGGER refuse_lease BEFORE INSERT ON change_lease BEGIN SELECT RAISE(ABORT, 'owned test failure'); END;");
        Assert.Throws<SqliteException>(() => Lease().TryAcquire(Request()));
        Execute("DROP TRIGGER refuse_lease;");

        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
        Assert.Equal(owner.Holder, Lease().Current()?.Holder);
    }

    [Fact]
    public void A_failed_row_release_still_closes_the_handle_and_disposal_remains_idempotent()
    {
        using var owner = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
        Execute("CREATE TRIGGER refuse_release BEFORE DELETE ON change_lease BEGIN SELECT RAISE(ABORT, 'owned test failure'); END;");

        Assert.Throws<SqliteException>(() => owner.Dispose());

        using (File.Open(Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
        Assert.False(owner.Renew());
        owner.Dispose();
        Execute("DROP TRIGGER refuse_release;");
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));
        using var next = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
    }

    [Fact]
    public void A_nonsharing_access_failure_is_not_converted_to_busy()
    {
        using (Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner) { }
        File.SetAttributes(Sidecar, FileAttributes.ReadOnly);
        try
        {
            var failure = Assert.Throws<IOException>(() => Lease().TryAcquire(Request()));
            Assert.Equal(5, failure.HResult & 0xffff);
            Assert.Throws<IOException>(() => Lease().Current());
        }
        finally
        {
            File.SetAttributes(Sidecar, FileAttributes.Normal);
        }
    }

    [Fact]
    public void Disposing_a_stale_owner_never_deletes_a_different_row_or_releases_a_later_owner()
    {
        using var old = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;
        Execute("UPDATE change_lease SET holder = 'different', expires_at = '2000-01-01T00:00:00.0000000+00:00';");
        Assert.False(old.Renew());
        old.Dispose();
        Assert.Equal("different", Scalar("SELECT holder FROM change_lease;"));
        using var next = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request())).Owner;

        old.Dispose();

        Assert.False(old.Renew());
        Assert.Equal(next.Holder, Lease().Current()?.Holder);
        Assert.IsType<LeaseResult.Busy>(Lease().TryAcquire(Request()));
    }

    [Fact]
    public void Replaying_an_older_internally_valid_row_does_not_relabel_the_current_owners_resources()
    {
        using var previous = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Apply, "PowerActiveOp"))).Owner;
        Execute("CREATE TABLE saved_lease AS SELECT * FROM change_lease;");
        previous.Dispose();
        using var current = Assert.IsType<LeaseResult.Acquired>(Lease().TryAcquire(Request(LeasePurpose.Apply, "service|TAILSCALE"))).Owner;
        var sessions = new SqliteSessionStore(_database.Database, _clock);
        var actions = new Dictionary<string, IReadOnlySet<string>> { ["power"] = new HashSet<string> { "PowerActiveOp" } };
        sessions.Open(new SessionRow("s1", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions);
        Execute("DELETE FROM change_lease; INSERT INTO change_lease SELECT * FROM saved_lease;");

        Assert.Throws<IOException>(() => Lease().Current());
        Assert.Throws<IOException>(() => Lease().TryAcquire(Request()));
        Assert.Throws<IOException>(() => sessions.Open(new SessionRow("s2", _clock.GetUtcNow(), _clock.GetUtcNow(), 1), actions));
        Assert.Throws<IOException>(() => sessions.Claim("s1", actions));
        Assert.False(current.Renew());
        var locked = Assert.Throws<IOException>(() => File.Open(Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None));
        Assert.Equal(32, locked.HResult & 0xffff);
    }

    [Fact]
    public void Failed_connection_initialization_does_not_leave_a_database_handle_outside_the_pool()
    {
        SqliteConnection.ClearAllPools();
        File.WriteAllText(_database.FilePath, "invalid owned test database");

        Assert.Throws<SqliteException>(() => _database.Database.Open());

        SqliteConnection.ClearAllPools();
        using var reopened = File.Open(_database.FilePath, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        Assert.Equal(new FileInfo(_database.FilePath).Length, reopened.Length);
    }

    [Fact]
    public void Access_and_identity_failures_are_not_reported_as_another_live_owner()
    {
        Directory.CreateDirectory(Sidecar);
        try
        {
            Assert.Throws<IOException>(() => Lease().TryAcquire(Request()));
            Assert.Throws<IOException>(() => Lease().Current());
        }
        finally
        {
            Directory.Delete(Sidecar);
        }
    }
}

public sealed class LeaseProcessTerminationTests : LeaseLifetimeTestBase
{
    [Fact]
    public async Task Terminating_only_the_owned_child_releases_its_handle_but_keeps_the_committed_row()
    {
        await using var child = await LeaseProcessFixture.StartAsync(_database, _clock.GetUtcNow(), Request());
        Assert.Equal(_clock.GetUtcNow() + ChangeLease.Expiry, Lease().Current()?.ExpiresAt);
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));
        Assert.Equal(child.Holder, Lease().Current()?.Holder);
        Assert.IsType<LeaseResult.Busy>(Lease().TryAcquire(Request()));

        // Another test's TempDatabase disposal may evict all idle pooled connections just before this child exits.
        SqliteConnection.ClearAllPools();
        await child.CrashAsync();

        Assert.Equal(child.Holder, Scalar("SELECT holder FROM change_lease;"));
        // Another program may hold the lock file the crashed child left for a moment: the expired lease then still reads as live,
        // and the child's lease as busy. Each check runs again only on that evidence.
        Assert.Null(Eventually.WhileHeld(Lease().Current, current => current?.ExpiresAt <= _clock.GetUtcNow()));
        using var next = Assert.IsType<LeaseResult.Acquired>(Eventually.WhileHeld(() => Lease().TryAcquire(Request()), BusyPastExpiry(child))).Owner;
        Assert.NotEqual(child.Holder, next.Holder);
    }
}

public sealed class LeaseProcessExpiryTests : LeaseLifetimeTestBase
{
    [Fact]
    public async Task A_dead_process_leaves_its_row_busy_until_timestamp_expiry_and_busy_checks_do_not_leak_a_handle()
    {
        await using var child = await LeaseProcessFixture.StartAsync(_database, _clock.GetUtcNow(), Request());
        await child.CrashAsync();
        Assert.Equal(child.Holder, Assert.IsType<LeaseResult.Busy>(Lease().TryAcquire(Request())).Holder);
        // No handle of ours is left on the file. One of another program's runs this again until it lets go; one of ours never does.
        Eventually.WhileHeld(() => File.Open(Sidecar, FileMode.Open, FileAccess.ReadWrite, FileShare.None)).Dispose();
        _clock.Advance(ChangeLease.Expiry + TimeSpan.FromSeconds(1));

        using var next = Assert.IsType<LeaseResult.Acquired>(Eventually.WhileHeld(() => Lease().TryAcquire(Request()), BusyPastExpiry(child))).Owner;
        Assert.Equal(next.Holder, Lease().Current()?.Holder);
    }
}

public sealed class LeaseProcessDisposalTests : LeaseLifetimeTestBase
{
    [Fact]
    public async Task Normal_child_disposal_releases_ownership_without_waiting_for_expiry()
    {
        await using (var child = await LeaseProcessFixture.StartAsync(_database, _clock.GetUtcNow(), Request()))
            Assert.Equal(child.Holder, Lease().Current()?.Holder);
        Assert.Null(Scalar("SELECT holder FROM change_lease;"));
        // The child has exited and its row is gone, so a handle left on its file is another program's: the lease refuses a lock
        // file held without a lease row, and the acquisition runs again while it does.
        using var next = Assert.IsType<LeaseResult.Acquired>(Eventually.WhileHeld(() => Lease().TryAcquire(Request()))).Owner;
    }
}

public sealed class ProtectedLeaseFileTests
{
    [MachineFact]
    public void A_standard_token_cannot_open_or_squat_the_production_sidecar()
    {
        Assert.True(Environment.IsPrivilegedProcess);
        using var database = new TempDatabase(secure: true);
        var lease = new ChangeLease(database.Database);
        using (Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("protected", LeasePurpose.Apply, []))).Owner) { }
        var path = database.FilePath + LeaseOwnerFile.Suffix;
        var security = new FileInfo(path).GetAccessControl(AccessControlSections.Owner | AccessControlSections.Access);
        Assert.True(security.AreAccessRulesProtected);
        Assert.Equal(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null), security.GetOwner(typeof(SecurityIdentifier)));
        using var standard = StandardToken();

        WindowsIdentity.RunImpersonated(standard, () =>
        {
            using var identity = WindowsIdentity.GetCurrent();
            Assert.False(new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator));
            Assert.Throws<UnauthorizedAccessException>(() => File.Open(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None));
            Assert.Throws<UnauthorizedAccessException>(() => File.OpenRead(path));
        });

        using var owner = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("after-denial", LeasePurpose.Apply, []))).Owner;
        Assert.Equal(owner.Holder, lease.Current()?.Holder);
    }

    [MachineFact]
    public void An_existing_readable_sidecar_is_rejected_not_relocked_in_place()
    {
        using var database = new TempDatabase(secure: true);
        var path = database.FilePath + LeaseOwnerFile.Suffix;
        File.WriteAllText(path, "untrusted existing sidecar");
        var before = new FileInfo(path).GetAccessControl().GetSecurityDescriptorBinaryForm();

        Assert.Throws<IOException>(() => new ChangeLease(database.Database).TryAcquire(new("protected", LeasePurpose.Apply, [])));

        Assert.Equal(before, new FileInfo(path).GetAccessControl().GetSecurityDescriptorBinaryForm());
        Assert.Equal("untrusted existing sidecar", File.ReadAllText(path));
    }

    [MachineFact]
    public void A_redirected_sidecar_is_rejected_even_when_its_target_has_a_trusted_descriptor()
    {
        using var database = new TempDatabase(secure: true);
        var lease = new ChangeLease(database.Database);
        using (Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("protected", LeasePurpose.Apply, []))).Owner) { }
        var path = database.FilePath + LeaseOwnerFile.Suffix;
        var target = Path.Combine(database.Folder, "original-owner");
        File.Move(path, target);
        try
        {
            File.CreateSymbolicLink(path, target);
            Assert.Throws<IOException>(() => lease.TryAcquire(new("redirected", LeasePurpose.Apply, [])));
            Assert.Throws<IOException>(() => lease.Current());
        }
        finally
        {
            File.Delete(target);
        }
    }

    [MachineFact]
    public void A_sidecar_with_another_hardlink_is_rejected_without_changing_either_name()
    {
        using var database = new TempDatabase(secure: true);
        var lease = new ChangeLease(database.Database);
        using (Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("protected", LeasePurpose.Apply, []))).Owner) { }
        var path = database.FilePath + LeaseOwnerFile.Suffix;
        var other = Path.Combine(database.Folder, "other-owner-name");
        if (!CreateHardLink(other, path, 0))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        try
        {
            Assert.Throws<IOException>(() => lease.TryAcquire(new("aliased", LeasePurpose.Apply, [])));
            Assert.True(File.Exists(path));
            Assert.True(File.Exists(other));
        }
        finally
        {
            File.Delete(other);
        }
        using var owner = Assert.IsType<LeaseResult.Acquired>(lease.TryAcquire(new("single-name", LeasePurpose.Apply, []))).Owner;
    }

    private static SafeAccessTokenHandle StandardToken()
    {
        using var identity = WindowsIdentity.GetCurrent(TokenAccessLevels.Query | TokenAccessLevels.Duplicate | TokenAccessLevels.Impersonate);
        var administrators = new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null);
        var bytes = new byte[administrators.BinaryLength];
        administrators.GetBinaryForm(bytes, 0);
        var pin = GCHandle.Alloc(bytes, GCHandleType.Pinned);
        try
        {
            // DISABLE_MAX_PRIVILEGE plus a deny-only Administrators SID models an unelevated token. The sidecar is
            // administrator-owned, so the account's own SID cannot acquire READ_CONTROL through owner privileges.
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

    [StructLayout(LayoutKind.Sequential)]
    private struct SidAndAttributes
    {
        public nint Sid;
        public uint Attributes;
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateHardLinkW", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLink(string fileName, string existingFile, nint security);

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateRestrictedToken(SafeAccessTokenHandle existing, uint flags, uint disableCount,
        [In] SidAndAttributes[] disable, uint deletePrivilegeCount, nint deletePrivileges, uint restrictCount, nint restrict,
        out SafeAccessTokenHandle token);
}
