using System.Management;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Tests;

public class ProcessEventQueryTests
{
    [Theory]
    [InlineData("VALORANT-Win64-Shipping.exe", "VALORANT-Win64-%")]
    [InlineData("League of Legends.exe", "League of Legen%")]
    [InlineData("RainbowSix.exe", "RainbowSix.exe")]
    [InlineData("my_game%[1].exe", "my[_]game[%][[]1].exe")]
    [InlineData("it's.exe", @"it\'s.exe")]
    [InlineData(@"a\b.exe", @"a\\b.exe")]
    public void Process_name_patterns_truncate_at_fifteen_characters_and_escape_like_and_wql_characters(string exe, string expected)
    {
        Assert.Equal(expected, ProcessEventQuery.Pattern(exe));
    }

    [Fact]
    public void The_query_asks_for_every_game_of_the_catalog()
    {
        var query = ProcessEventQuery.Start(SessionCatalog.Default.Games.Select(g => g.Exe));

        Assert.Equal(
            "SELECT * FROM Win32_ProcessStartTrace WHERE ProcessName LIKE 'VALORANT-Win64-%' OR ProcessName LIKE 'RainbowSix.exe' " +
            "OR ProcessName LIKE 'League of Legen%'",
            query);
        Assert.StartsWith("SELECT * FROM Win32_ProcessStopTrace WHERE ", ProcessEventQuery.Stop(["RainbowSix.exe"]));
    }

    [Fact]
    public void A_query_without_names_is_refused()
    {
        Assert.Throws<ArgumentException>(() => ProcessEventQuery.Start([]));
    }
}

/// <summary>When a trace's Stopped is a fault, without arming one: WMI's traces need admin, and these tests run without.</summary>
public class WindowsProcessEventsTests
{
    [Theory]
    [InlineData(ManagementStatus.CallCanceled)]
    [InlineData(ManagementStatus.OperationCanceled)]
    public void Stops_own_cancel_is_never_a_fault(ManagementStatus status)
    {
        var pair = new WindowsProcessEvents.TracePair();

        Assert.False(pair.Fault(status, armed: pair));
    }

    [Fact]
    public void A_late_stop_of_watchers_since_replaced_or_unwatched_is_no_fault()
    {
        var old = new WindowsProcessEvents.TracePair();

        Assert.False(old.Fault(ManagementStatus.Failed, armed: new WindowsProcessEvents.TracePair()));
        Assert.False(old.Fault(ManagementStatus.Failed, armed: null));
    }

    [Fact]
    public void The_armed_pair_faults_once_for_both_its_watchers()
    {
        var pair = new WindowsProcessEvents.TracePair();

        Assert.True(pair.Fault(ManagementStatus.ShuttingDown, armed: pair));
        Assert.False(pair.Fault(ManagementStatus.ShuttingDown, armed: pair));
    }
}

public class WindowsConsoleUserTests
{
    // WTS_CONNECTSTATE_CLASS: WTSActive 0, WTSConnected 1, WTSDisconnected 4, WTSListen 6.
    [Theory]
    [InlineData(2u, 0, "alice", true)]
    // Switched away from (Fast User Switching) or locked out to the lock screen: still signed in.
    [InlineData(2u, 4, "alice", true)]
    [InlineData(2u, 1, "alice", true)]
    // The sign-in screen of a session nobody signed in to yet, and a listener.
    [InlineData(2u, 1, "", false)]
    [InlineData(2u, 1, null, false)]
    [InlineData(65536u, 6, null, false)]
    // Session 0, where services run.
    [InlineData(0u, 0, "SYSTEM", false)]
    public void A_session_counts_as_signed_in_whenever_a_user_is_in_it(uint session, int state, string? user, bool signedIn)
    {
        Assert.Equal(signedIn, WindowsConsoleUser.SignedIn(session, state, user));
    }

    /// <summary>Lists the sessions of this PC, as any user may; never session 0.</summary>
    [Fact]
    public void The_sessions_signed_in_here_are_listed()
    {
        Assert.DoesNotContain(0u, new WindowsConsoleUser().SignedInSessions());
    }
}

/// <summary>Reads this boot of Windows; needs no admin and changes nothing.</summary>
public class WindowsBootInfoTests
{
    [Fact]
    public void Windows_started_in_the_past_and_has_a_build()
    {
        var boot = new WindowsBootInfo(new WindowsRegistry());

        Assert.InRange(boot.LastBootUpTime, DateTimeOffset.UtcNow.AddYears(-5), DateTimeOffset.UtcNow);
        Assert.True(boot.Build.CurrentBuild > 0);
        _ = boot.FastStartupEnabled;
    }
}
