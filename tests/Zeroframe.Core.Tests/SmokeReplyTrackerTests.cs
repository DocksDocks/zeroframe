#if DEBUG
using System.Text.Json;
using Zeroframe.App;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class SmokeReplyTrackerTests
{
    private static JsonElement Message(string json)
    {
        using var document = JsonDocument.Parse(json);
        return document.RootElement.Clone();
    }

    private static JsonElement Request(string id = "last", string method = "tweaks.list") =>
        JsonSerializer.SerializeToElement(new { id, method });

    [Fact]
    public async Task Answering_the_final_request_does_not_finish_until_the_page_acknowledges_it()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request());
        var drained = replies.Drained;

        Assert.True(replies.Answered(Request(), Message("""{"id":"last","result":{}}""")));
        Assert.Equal(0, replies.Unanswered);
        Assert.Equal(1, replies.Unprocessed);
        Assert.False(drained.IsCompleted);

        Assert.True(replies.Acknowledge(Message("""{"id":"last"}""")));
        await drained;
        Assert.Equal(0, replies.Unprocessed);
    }

    [Fact]
    public async Task A_new_request_before_the_final_acknowledgement_keeps_the_barrier_open()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request("first"));
        Assert.True(replies.Answered(Request("first"), Message("""{"id":"first"}""")));
        var drained = replies.Drained;
        replies.RequestStarted(Request("second"));
        Assert.True(replies.Acknowledge(Message("""{"id":"first"}""")));
        Assert.False(drained.IsCompleted);
        Assert.True(replies.Answered(Request("second"), Message("""{"id":"second"}""")));
        Assert.False(drained.IsCompleted);
        Assert.True(replies.Acknowledge(Message("""{"id":"second"}""")));
        await drained;

        replies.RequestStarted(Request("third"));
        Assert.False(replies.Drained.IsCompleted);
    }

    [Theory]
    [InlineData("null")]
    [InlineData("{}")]
    [InlineData("{\"id\":null}")]
    [InlineData("{\"id\":42}")]
    [InlineData("{\"id\":\"\"}")]
    [InlineData("{\"id\":\"unknown\"}")]
    public void A_malformed_or_unexpected_acknowledgement_does_not_release_the_barrier(string json)
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request());
        Assert.True(replies.Answered(Request(), Message("""{"id":"last"}""")));

        Assert.False(replies.Acknowledge(Message(json)));
        Assert.False(replies.Drained.IsCompleted);
        Assert.Equal(1, replies.Unprocessed);
    }

    [Fact]
    public async Task A_missing_acknowledgement_times_out_without_claiming_the_reply_was_processed()
    {
        var clock = new FakeClock();
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request());
        Assert.True(replies.Answered(Request(), Message("""{"id":"last"}""")));
        var wait = replies.Drained.WaitAsync(TimeSpan.FromSeconds(15), clock);

        clock.Advance(TimeSpan.FromSeconds(15));

        await Assert.ThrowsAsync<TimeoutException>(() => wait);
        Assert.False(replies.Drained.IsCompleted);
        Assert.Equal(1, replies.Unprocessed);
    }

    [Fact]
    public void An_early_exit_preserves_both_unanswered_and_unprocessed_counts()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request());
        replies.RequestStarted(Request("second"));
        Assert.True(replies.Answered(Request(), Message("""{"id":"last"}""")));

        Assert.Equal(1, replies.Unanswered);
        Assert.Equal(1, replies.Unprocessed);
        Assert.False(replies.Drained.IsCompleted);
    }

    [Fact]
    public void A_malformed_reply_cannot_be_tracked_as_an_acknowledgeable_reply()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request());

        Assert.False(replies.Answered(Request(), Message("""{"id":null}""")));
        Assert.Equal(0, replies.Unanswered);
        Assert.Equal(0, replies.Unprocessed);
    }

    [Fact]
    public void The_report_identifies_pending_host_and_page_work_without_request_payloads()
    {
        var clock = new FakeClock();
        var replies = new SmokeReplyTracker(clock);
        replies.RequestStarted(Message("""{"id":"slow","method":"checklist.list","params":{"secret":"private-payload"}}"""));
        replies.RequestStarted(Request("fast", "games.list"));
        clock.Advance(TimeSpan.FromMilliseconds(500));
        Assert.True(replies.Answered(Request("fast", "games.list"), Message("""{"id":"fast"}""")));
        clock.Advance(TimeSpan.FromMilliseconds(750));
        var report = new System.Text.StringBuilder();

        replies.AppendReport(report);

        Assert.Contains("id=slow method=checklist.list host=1250ms status=waiting for host", report.ToString());
        Assert.Contains("id=fast method=games.list host=500ms status=waiting for page", report.ToString());
        Assert.DoesNotContain("private-payload", report.ToString());
        Assert.Equal(1, replies.Unanswered);
        Assert.Equal(1, replies.Unprocessed);
    }

    [Fact]
    public void Completed_request_durations_stay_fixed_after_page_processing_and_later_reads()
    {
        var clock = new FakeClock();
        var replies = new SmokeReplyTracker(clock);
        replies.RequestStarted(Request("done", "games.list"));
        clock.Advance(TimeSpan.FromMilliseconds(125));
        Assert.True(replies.Answered(Request("done", "games.list"), Message("""{"id":"done"}""")));
        clock.Advance(TimeSpan.FromSeconds(2));
        Assert.True(replies.Acknowledge(Message("""{"id":"done"}""")));
        replies.RequestStarted(Request("later", "apps.list"));
        clock.Advance(TimeSpan.FromSeconds(3));
        var report = new System.Text.StringBuilder();

        replies.AppendReport(report);

        Assert.Contains("id=done method=games.list host=125ms status=processed", report.ToString());
        Assert.Contains("id=later method=apps.list host=3000ms status=waiting for host", report.ToString());
        Assert.False(replies.Drained.IsCompleted);
    }

    /// <summary>An Apps screen reply as the host sends it: the keep list's rows are guarded, a package Zeroframe may remove isn't.</summary>
    private static JsonElement AppsReply(string id) => Message($$"""
        {"id":"{{id}}","result":[
          {"tweakId":"apps.package.Contoso.Notes","title":"Contoso Notes","packages":["Contoso.Notes"],"guarded":false},
          {"tweakId":null,"title":"WebView2 Runtime","packages":[],"guarded":true},
          {"tweakId":null,"title":"Microsoft Edge","packages":["Microsoft.MicrosoftEdge"],"guarded":true}
        ]}
        """);

    private static string Report(SmokeReplyTracker replies)
    {
        var report = new System.Text.StringBuilder();
        replies.AppendReport(report);
        return report.ToString();
    }

    [Fact]
    public void Protected_apps_show_once_the_page_has_processed_the_apps_list_reply()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request("apps", "apps.list"));
        Assert.True(replies.Answered(Request("apps", "apps.list"), AppsReply("apps")));

        Assert.Contains("Protected apps: none" + Environment.NewLine, Report(replies));

        Assert.True(replies.Acknowledge(Message("""{"id":"apps"}""")));
        Assert.Contains("Protected apps: Microsoft Edge, WebView2 Runtime" + Environment.NewLine, Report(replies));
    }

    [Fact]
    public void A_run_without_an_apps_list_reply_or_with_an_error_reply_protects_none()
    {
        var replies = new SmokeReplyTracker();
        replies.RequestStarted(Request("games", "games.list"));
        Assert.True(replies.Answered(Request("games", "games.list"), Message("""{"id":"games","result":[]}""")));
        Assert.True(replies.Acknowledge(Message("""{"id":"games"}""")));

        Assert.Contains("Protected apps: none" + Environment.NewLine, Report(replies));

        replies.RequestStarted(Request("apps", "apps.list"));
        Assert.True(replies.Answered(Request("apps", "apps.list"), Message("""{"id":"apps","error":{"code":"storage","message":"Can't read it."}}""")));
        Assert.True(replies.Acknowledge(Message("""{"id":"apps"}""")));
        Assert.Contains("Protected apps: none" + Environment.NewLine, Report(replies));
    }
}
#endif
