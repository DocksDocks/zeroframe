using System.ComponentModel;
using Zeroframe.Cli;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

[Collection(CliConsole.Collection)]
public sealed class CliStatusTests
{
    [Theory]
    [InlineData(false, false)]
    [InlineData(true, false)]
    [InlineData(false, true)]
    [InlineData(true, true)]
    public void Unelevated_status_reports_available_sections_even_if_a_read_is_denied(bool factsDenied, bool displayDenied)
    {
        // ERROR_ACCESS_DENIED from QueryDisplayConfig when the caller cannot access the console session.
        const int accessDenied = 5;
        var platform = FakePlatform.FreshInstall(TweakCatalog.LoadEmbedded());
        var sources = new FakeScanSources();
        var session = new Session(
            () => factsDenied ? throw new UnauthorizedAccessException() : platform.Context,
            false,
            () => throw new InvalidOperationException("Non-admin status must not open the journal."),
            () => displayDenied ? throw new Win32Exception(accessDenied, "Can't read the display configuration.") : sources,
            new FakeBootInfo(),
            () => throw new InvalidOperationException("Status must not inspect another account."))
        {
            GameSettingsFolders = [],
        };

        using var output = new StringWriter();
        var previousOut = Console.Out;
        Console.SetOut(output);
        try
        {
            Assert.Equal(0, Commands.Run(CommandLine.Parse(["status"]), session));
        }
        finally
        {
            Console.SetOut(previousOut);
        }

        var report = output.ToString();
        Assert.Contains("  Admin:      no", report);
        Assert.Contains(factsDenied
            ? "  This PC:    hardware information unavailable (access denied)"
            : $"  This PC:    {string.Join(", ", platform.Context.Facts.Order(StringComparer.Ordinal))}", report);
        Assert.Contains(displayDenied
            ? "  Display:    can't read (Can't read the display configuration.)"
            : "  Display:    LG ULTRAGEAR, 1920x1080 at 240.00 Hz", report);
        Assert.Contains("  Catalog:    ", report);
        Assert.DoesNotContain("  Data:       ", report);
        Assert.DoesNotContain("  History:    ", report);
    }

    [Fact]
    public void Unexpected_platform_failure_is_not_reported_as_access_denied()
    {
        var failure = new InvalidOperationException("Unexpected platform failure.");
        var session = new Session(
            () => throw failure,
            false,
            () => throw new InvalidOperationException("Non-admin status must not open the journal."),
            () => throw new InvalidOperationException("A different platform failure should stop the command."),
            new FakeBootInfo(),
            () => throw new InvalidOperationException("Status must not inspect another account."))
        {
            GameSettingsFolders = [],
        };

        Assert.Same(failure, Assert.Throws<InvalidOperationException>(() => Commands.Run(CommandLine.Parse(["status"]), session)));
    }
}
