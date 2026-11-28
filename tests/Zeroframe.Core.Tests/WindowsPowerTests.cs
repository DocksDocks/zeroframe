using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

/// <summary>
/// A test that changes Windows itself, so it runs only on CI's runner, a throwaway elevated VM (ci.yml sets
/// ZEROFRAME_MACHINE_TESTS), and is skipped everywhere else: a developer's PC is the user's.
/// </summary>
public sealed class MachineFactAttribute : FactAttribute
{
    public MachineFactAttribute()
    {
        if (Environment.GetEnvironmentVariable("GITHUB_ACTIONS") != "true" || Environment.GetEnvironmentVariable("ZEROFRAME_MACHINE_TESTS") != "1")
            Skip = "Changes Windows itself: runs only on CI's runner.";
    }
}

/// <summary>The Windows calls behind the power plan's token, on throwaway copies of Balanced.</summary>
public sealed class WindowsPowerTests
{
    private readonly WindowsPower _power = new(new WindowsRegistry());

    [MachineFact]
    public void A_copys_description_reads_back_as_written()
    {
        var copy = Guid.NewGuid();
        var description = PowerSchemes.Description(PowerSchemes.NewToken());
        _power.DuplicateScheme(PowerSchemes.Balanced, copy, "Zeroframe test", description);
        try
        {
            Assert.Equal(description, _power.ReadDescription(copy));
            Assert.NotNull(PowerSchemes.TokenOf(_power.ReadDescription(copy)));
        }
        finally
        {
            _power.DeleteScheme(copy);
        }
        Assert.Null(_power.ReadDescription(copy));
    }

    [MachineFact]
    public void A_copy_without_a_description_keeps_its_sources()
    {
        var copy = Guid.NewGuid();
        _power.DuplicateScheme(PowerSchemes.Balanced, copy, "Zeroframe test", description: null);
        try
        {
            var source = _power.ReadDescription(PowerSchemes.Balanced);
            Assert.False(string.IsNullOrEmpty(source));
            Assert.Equal(source, _power.ReadDescription(copy));
            Assert.Null(PowerSchemes.TokenOf(source));
        }
        finally
        {
            _power.DeleteScheme(copy);
        }
    }
}
