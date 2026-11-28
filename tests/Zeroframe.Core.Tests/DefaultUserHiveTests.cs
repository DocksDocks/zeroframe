using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

public sealed class DefaultUserHiveTests
{
    [Fact]
    public void Only_mounts_whose_process_has_ended_are_unloaded_never_another_running_ones()
    {
        var running = $"Zeroframe.DefaultUser.{Guid.NewGuid():N}";
        var ended = $"Zeroframe.DefaultUser.{Guid.NewGuid():N}";
        string[] keys = [".DEFAULT", "S-1-5-21-1-2-3-1001", "S-1-5-21-1-2-3-1001_Classes", "Zeroframe.DefaultUser", running, ended, DefaultUserHive.Mount];

        // Another Zeroframe process marks its mount as it loads it, as Load does.
        using (new EventWaitHandle(false, EventResetMode.ManualReset, DefaultUserHive.InUseName(running)))
        {
            // The name older versions used has no process to ask, and this process's own mount is its own to unload.
            Assert.Equal(["Zeroframe.DefaultUser", ended], DefaultUserHive.Stale(keys, DefaultUserHive.Running));
        }

        Assert.Equal(["Zeroframe.DefaultUser", running, ended], DefaultUserHive.Stale(keys, DefaultUserHive.Running));
    }
}
