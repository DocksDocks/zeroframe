using System.Globalization;
using System.Text.RegularExpressions;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Tests.Fakes;
using static Zeroframe.Core.Tests.ChecklistHistoryFixture;

namespace Zeroframe.Core.Tests;

public class ChecklistHistoryTests
{
    private const string FormerTaskId = "network.port-exhaustion";
    private const string SupportedTaskId = "bios.ftpm";
    private const string NoResults = "No supported checks returned a result.";
    private static readonly ChecklistCatalog Catalog = ChecklistCatalog.LoadEmbedded();

    [Fact]
    public void Recent_port_events_and_a_stale_port_mark_do_not_change_tasks_or_counts()
    {
        using var profile = new TempFolder();
        var sources = new FakeChecklistSources { Now = Now };
        var builder = CreateBuilder(sources, profile.Root);
        var baseline = builder.Build(new HashSet<string> { SupportedTaskId });
        var latest = Now.AddDays(-1);
        sources.Events.AddRange([
            new("Tcpip", 4231, Now.AddDays(-10)),
            new("Tcpip", 4227, latest.ToOffset(TimeSpan.FromHours(-5))),
            new("Tcpip", 4266, Now.AddDays(-7)),
            new("Tcpip", 4266, Now.AddDays(-30)),
            new("Tcpip", 4266, Now.AddDays(-30).AddSeconds(-1)),
            new("Tcpip", 9999, Now),
            new("OtherProvider", 4231, Now),
        ]);

        var report = builder.Build(new HashSet<string> { SupportedTaskId, FormerTaskId });

        AssertHistory(report, recent: 2, month: 4, latest);
        Assert.Equal(baseline.Counts, report.Counts);
        Assert.Equal(baseline.Items.Select(i => (i.Id, i.Status, i.Done)), report.Items.Select(i => (i.Id, i.Status, i.Done)));
        Assert.Equal(SupportedTaskId, Assert.Single(report.Items, i => i.Done).Id);
        var text = RenderWithTasks(report);
        Assert.Matches(WindowCount(count: 2, days: 7), text);
        Assert.Matches(WindowCount(count: 4, days: 30), text);
        Assert.Contains(latest.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture), text);
    }

    [Theory]
    [InlineData(10, 1)]
    [InlineData(31, 0)]
    public void Older_events_count_only_within_the_last_thirty_days(int eventAgeDays, int monthCount)
    {
        using var profile = new TempFolder();
        var sources = new FakeChecklistSources { Now = Now };
        var builder = CreateBuilder(sources, profile.Root);
        var marks = new HashSet<string>();
        var baseline = builder.Build(marks);
        var eventTime = Now.AddDays(-eventAgeDays);
        sources.Events.Add(new("Tcpip", 4231, eventTime));

        var report = builder.Build(marks);

        AssertHistory(report, recent: 0, month: monthCount, latest: monthCount > 0 ? eventTime : null);
        Assert.Equal(baseline.Counts, report.Counts);
        var text = RenderWithTasks(report);
        Assert.Matches(WindowCount(count: 0, days: 7), text);
        Assert.Matches(WindowCount(count: monthCount, days: 30), text);
        if (monthCount > 0)
            Assert.Contains(eventTime.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture), text);
    }

    [Fact]
    public void Unreadable_port_history_is_unavailable_not_zero_and_keeps_supported_checks()
    {
        using var profile = new TempFolder();
        var sources = WithoutCheckReadings();
        sources.Tpm = 2;
        sources.Events.Add(new("Tcpip", 4227, Now.AddDays(-1)));
        sources.Failures[nameof(IChecklistSources.SystemEvents)] = new UnauthorizedAccessException();
        var builder = CreateBuilder(sources, profile.Root);

        var report = builder.Build(new HashSet<string>());

        Assert.Null(report.PortHistory);
        Assert.Equal(ChecklistStatus.Ok, Assert.Single(report.Items).Status);
        var text = RenderWithTasks(report);
        Assert.Contains("unavailable", text, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotMatch(WindowCount(count: 0, days: 7), text);
        Assert.DoesNotMatch(WindowCount(count: 0, days: 30), text);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void No_supported_checks_have_no_task_totals_or_mark_instructions_even_with_history(bool withHistory)
    {
        using var profile = new TempFolder();
        var sources = WithoutCheckReadings();
        var latest = Now.AddDays(-1);
        if (withHistory)
            sources.Events.Add(new("Tcpip", 4266, latest));
        var builder = CreateBuilder(sources, profile.Root);

        var report = builder.Build(new HashSet<string> { FormerTaskId });

        Assert.Empty(report.Items);
        Assert.Empty(report.Games);
        Assert.Equal(new ChecklistCounts(0, 0, 0, 0), report.Counts);
        var count = withHistory ? 1 : 0;
        AssertHistory(report, recent: count, month: count, latest: withHistory ? latest : null);
        var html = ChecklistHtml.Render(report, "Test PC");
        Assert.Contains(NoResults, html);
        Assert.DoesNotContain("fine or done", html);
        Assert.DoesNotContain("to change</li>", html);
        Assert.DoesNotContain("zeroframe checklist --done", html);
        Assert.DoesNotContain(FormerTaskId, html);
        var text = VisibleText(html);
        Assert.Matches(WindowCount(count, days: 7), text);
        Assert.Matches(WindowCount(count, days: 30), text);
    }

    private static ChecklistBuilder CreateBuilder(FakeChecklistSources sources, string profile) =>
        new(new FakePlatform().Context, sources, Catalog, [new(ValorantModule.Instance, profile)], new Clock());

    private static void AssertHistory(ChecklistReport report, int recent, int month, DateTimeOffset? latest)
    {
        var history = report.PortHistory;
        Assert.NotNull(history);
        Assert.Equal(recent, history.RecentCount);
        Assert.Equal(month, history.MonthCount);
        Assert.Equal(latest, history.Latest);
        if (latest is not null)
            Assert.Equal(TimeSpan.Zero, history.Latest?.Offset);
    }

    private static string RenderWithTasks(ChecklistReport report)
    {
        Assert.DoesNotContain(report.Items, i => i.Id == FormerTaskId);
        var html = ChecklistHtml.Render(report, "Test PC");
        Assert.Contains($"<code>{SupportedTaskId}</code>", html);
        Assert.Contains($"<strong>{report.Counts.ToChange}</strong> to change", html);
        Assert.Contains($"<strong>{report.Counts.Fine}</strong> fine or done", html);
        Assert.DoesNotContain(FormerTaskId, html);
        Assert.DoesNotContain(NoResults, html);
        return VisibleText(html);
    }

    private static string VisibleText(string html) => Regex.Replace(html[html.IndexOf("<body>", StringComparison.Ordinal)..], "<[^>]+>", " ");

    private static string WindowCount(int count, int days) =>
        $@"(?i)\b(?:{count}\b(?:\s+\w+){{0,4}}\s+last\s+{days}\s+days\b|last\s+{days}\s+days\s*:\s*{count}\b)";
}

internal static class ChecklistHistoryFixture
{
    public static readonly DateTimeOffset Now = new(2026, 10, 27, 20, 0, 0, TimeSpan.Zero);

    public sealed class Clock : TimeProvider
    {
        public override DateTimeOffset GetUtcNow() => Now;
        public override TimeZoneInfo LocalTimeZone => TimeZoneInfo.Utc;
    }

    public static FakeChecklistSources WithoutCheckReadings()
    {
        var sources = new FakeChecklistSources { Now = Now, Tpm = null, Route = null };
        var unavailable = new UnauthorizedAccessException();
        sources.Failures[nameof(IChecklistSources.Firmware)] = unavailable;
        sources.Failures[nameof(IChecklistSources.BootFirmware)] = unavailable;
        sources.Failures[nameof(IChecklistSources.Processor)] = unavailable;
        sources.Power.Clear();
        sources.Tables.Clear();
        sources.Screens.Clear();
        sources.Installed.Clear();
        return sources;
    }
}
