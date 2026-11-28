#if DEBUG
using System.IO;
using System.Text;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace Zeroframe.App;

/// <summary>
/// "Zeroframe.App.exe --smoke [--dist]", in Debug builds only: loads the UI, shows every route for a few seconds and
/// writes smoke.log next to app.log. The result is 0 when nothing went wrong; 1 when the page reported a CSP violation,
/// script error, unhandled rejection or contract-decode console error, a method failed with anything but needsAdmin or
/// notImplemented, a request went unanswered, or the window failed or closed early; and 2 when the UI sent no request
/// within 30 s. It never calls a method itself: whatever the UI asks goes through the window's dispatcher as usual.
/// All members run on the UI thread.
/// </summary>
internal sealed class SmokeRun
{
    /// <summary>The routes in ui/src/lib/router.ts.</summary>
    private static readonly string[] Routes = ["overview", "optimize", "review", "apps", "game-session", "checklist", "history"];

    private static readonly TimeSpan FirstRequestWait = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan RouteWait = TimeSpan.FromSeconds(3);
    private static readonly TimeSpan ScriptWait = TimeSpan.FromSeconds(5);
    /// <summary>How long requests still out after the last route get to answer and be processed by the page.</summary>
    private static readonly TimeSpan ReplyWait = TimeSpan.FromSeconds(15);
    /// <summary>Past the first request's wait, every route's script and wait, and the reply wait.</summary>
    private static readonly TimeSpan RunWait = TimeSpan.FromMinutes(2);

    /// <summary>Posts {smoke: {...}} for CSP violations, script errors, unhandled rejections and contract-decode errors.</summary>
    public const string ListenerScript = """
        (() => {
          const report = (smoke) => window.chrome.webview.postMessage({ smoke })
          // A port task follows all synchronous message listeners; a microtask can run between them.
          const acknowledgements = new MessageChannel()
          acknowledgements.port1.onmessage = (e) => report({ kind: "replyProcessed", id: e.data })
          window.chrome.webview.addEventListener("message", (e) => {
            let message = e.data
            if (typeof message === "string") {
              try { message = JSON.parse(message) } catch { return }
            }
            if (message && typeof message === "object" && !("event" in message) &&
                typeof message.id === "string")
              acknowledgements.port2.postMessage(message.id)
          })
          const consoleError = console.error
          console.error = function (...args) {
            consoleError.apply(this, args)
            const message = args[0]
            if (typeof message === "string" && message.startsWith("Zeroframe: ") &&
                message.includes("doesn't match the contract."))
              report({ kind: "console.error", message })
          }
          document.addEventListener("securitypolicyviolation", (e) =>
            report({
              kind: "csp", directive: e.violatedDirective, blocked: e.blockedURI,
              source: e.sourceFile, line: e.lineNumber, sample: e.sample,
            }))
          window.addEventListener("error", (e) =>
            report({ kind: "error", message: String(e.message), source: e.filename, line: e.lineno }))
          window.addEventListener("unhandledrejection", (e) =>
            report({ kind: "rejection", message: String(e.reason instanceof Error ? e.reason.stack || e.reason.message : e.reason) }))
        })()
        """;

    private static readonly string LogPath = Path.Combine(AppLog.Folder, "smoke.log");

    private readonly UiSource _source;
    private readonly DateTimeOffset _started = DateTimeOffset.Now;
    private readonly TaskCompletionSource _firstRequest = new();
    /// <summary>Set by <see cref="Problem"/>: with the window failed, the UI never sends a request.</summary>
    private readonly TaskCompletionSource _windowFailed = new();
    private readonly List<string> _problems = [];
    private readonly SortedDictionary<string, SortedDictionary<string, int>> _answers = new(StringComparer.Ordinal);
    private readonly List<string> _shown = [];
    private readonly SmokeReplyTracker _replies = new();
    private int? _result;

    private SmokeRun(UiSource source) => _source = source;

    /// <summary>Starts a run. smoke.log says it's running until it ends, so an earlier run's result never stays behind.</summary>
    public static SmokeRun Start(UiSource source)
    {
        var run = new SmokeRun(source);
        Save(run.Report());
        return run;
    }

    public bool Finished => _result is not null;

    /// <summary>
    /// Looks at a message from the trusted page: true for a {smoke: ...} report, which goes no further; false for a
    /// request, which the window hands to its dispatcher.
    /// </summary>
    public bool TakeReport(string messageJson)
    {
        using var message = JsonDocument.Parse(messageJson);
        if (message.RootElement.ValueKind == JsonValueKind.Object && message.RootElement.TryGetProperty("smoke", out var report))
        {
            // Same-page postMessage calls arrive in order, so decoder diagnostics precede this acknowledgement.
            // https://learn.microsoft.com/dotnet/api/microsoft.web.webview2.core.corewebview2.webmessagereceived
            if (report.ValueKind == JsonValueKind.Object && report.TryGetProperty("kind", out var kind) &&
                kind.ValueKind == JsonValueKind.String && kind.GetString() == "replyProcessed")
            {
                if (!_replies.Acknowledge(report))
                    _problems.Add($"Invalid or unexpected reply-processing acknowledgement: {report.GetRawText()}");
            }
            else
                _problems.Add(report.GetRawText());
            return true;
        }
        _replies.RequestStarted(message.RootElement);
        _firstRequest.TrySetResult();
        return false;
    }

    /// <summary>
    /// Records a method the dispatcher answered: "ok", or the error code. Any code but the two an unelevated Debug run
    /// expects is a problem: the UI catches failed requests, so the page reports nothing.
    /// </summary>
    public void Answered(string requestJson, string replyJson)
    {
        using var request = JsonDocument.Parse(requestJson);
        using var reply = JsonDocument.Parse(replyJson);
        if (!_replies.Answered(request.RootElement, reply.RootElement))
            _problems.Add($"The host reply has no trackable unique id: {replyJson}");
        var method = request.RootElement.ValueKind == JsonValueKind.Object && request.RootElement.TryGetProperty("method", out var m)
            ? m.ToString()
            : "(no method)";
        var outcome = reply.RootElement.TryGetProperty("error", out var error) ? error.GetProperty("code").GetString() ?? "error" : "ok";
        if (!_answers.TryGetValue(method, out var outcomes))
            _answers[method] = outcomes = new(StringComparer.Ordinal);
        outcomes[outcome] = outcomes.GetValueOrDefault(outcome) + 1;
        if (outcome is not ("ok" or "needsAdmin" or "notImplemented"))
            _problems.Add($"{method} answered {outcome}: {(error.TryGetProperty("message", out var message) ? message.ToString() : "")}");
    }

    /// <summary>Something the window showed or met instead of the page, such as its error panel; the run ends with 1.</summary>
    public void Problem(string text)
    {
        _problems.Add(text);
        _windowFailed.TrySetResult();
    }

    /// <summary>Runs to the end within a bound time, saves smoke.log and returns the exit code. Never throws.</summary>
    public async Task<int> RunAsync(Func<CoreWebView2?> webView)
    {
        int result;
        try
        {
            result = await VisitAsync(webView).WaitAsync(RunWait);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            _problems.Add($"The run stopped: {e.Message}");
            result = 1;
        }
        return _result ?? End(result);
    }

    /// <summary>Ends a run that can't go on, with exit code 1; nothing happens once the run has ended.</summary>
    public void Stop(string reason)
    {
        if (Finished)
            return;
        _problems.Add(reason);
        End(1);
    }

    private async Task<int> VisitAsync(Func<CoreWebView2?> webView)
    {
        var first = await Task.WhenAny(_firstRequest.Task, _windowFailed.Task, Task.Delay(FirstRequestWait));
        if (first != _firstRequest.Task)
            return _problems.Count == 0 ? 2 : 1;
        await Task.Delay(RouteWait);
        foreach (var route in Routes)
        {
            await ShowAsync(webView(), route);
            await Task.Delay(RouteWait);
        }
        var deadline = DateTimeOffset.Now + ReplyWait;
        while (_replies.Unanswered > 0 || _replies.Unprocessed > 0)
        {
            var remaining = deadline - DateTimeOffset.Now;
            if (remaining <= TimeSpan.Zero)
                break;
            try
            {
                await _replies.Drained.WaitAsync(remaining);
            }
            catch (TimeoutException)
            {
                break;
            }
        }
        if (_replies.Unanswered > 0)
            _problems.Add($"{_replies.Unanswered} requests got no answer within {ReplyWait.TotalSeconds:0} s of the last route.");
        if (_replies.Unprocessed > 0)
            _problems.Add($"{_replies.Unprocessed} replies were not acknowledged as processed by the page within {ReplyWait.TotalSeconds:0} s of the last route.");
        return _problems.Count == 0 ? 0 : 1;
    }

    private async Task ShowAsync(CoreWebView2? core, string route)
    {
        if (core is null)
        {
            _problems.Add($"No page to show #/{route} on.");
            return;
        }
        try
        {
            await core.ExecuteScriptAsync($"location.hash = '#/{route}'").WaitAsync(ScriptWait);
            _shown.Add(route);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            _problems.Add($"Couldn't show #/{route}: {e.Message}");
        }
    }

    private int End(int result)
    {
        if (result == 0 && (_replies.Unanswered > 0 || _replies.Unprocessed > 0))
        {
            _problems.Add("The run ended before all replies were processed by the page.");
            result = 1;
        }
        _result = result;
        Save(Report());
        return result;
    }

    private string Report()
    {
        var report = new StringBuilder()
            .AppendLine($"Zeroframe smoke run, {_started:yyyy-MM-dd HH:mm:ss zzz}, {(DateTimeOffset.Now - _started).TotalSeconds:0} s")
            .AppendLine($"UI: {_source}")
            .AppendLine($"Elevated: {Environment.IsPrivilegedProcess}")
            .AppendLine($"Routes shown: {(_shown.Count == 0 ? "none" : string.Join(", ", _shown))}")
            .AppendLine($"Methods answered: {(_answers.Count == 0 ? "none" : "")}");
        foreach (var (method, outcomes) in _answers)
            report.AppendLine($"  {method}: {string.Join(", ", outcomes.Select(o => $"{o.Key} x{o.Value}"))}");
        _replies.AppendReport(report);
        if (_replies.Unanswered > 0)
            report.AppendLine($"Requests still unanswered: {_replies.Unanswered}");
        if (_replies.Unprocessed > 0)
            report.AppendLine($"Replies not acknowledged as processed by the page: {_replies.Unprocessed}");
        report.AppendLine($"Problems: {(_problems.Count == 0 ? "none" : "")}");
        foreach (var problem in _problems)
            report.AppendLine("  " + problem);
        var verdict = _result switch
        {
            null => "running (still going, or killed before it ended)",
            0 => "0 (passed)",
            1 => "1 (problems, listed above)",
            _ => $"{_result} (the UI sent no request within 30 s)",
        };
        return report.AppendLine($"Result: {verdict}").ToString();
    }

    private static void Save(string text)
    {
        try
        {
            if (AppLog.CanWrite(LogPath))
                File.WriteAllText(LogPath, text);
            else
                AppLog.Write($"Didn't write {LogPath}: it's a link, or someone other than Administrators owns it.");
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            AppLog.Write($"Couldn't write {LogPath}: {e.Message}");
        }
    }
}
#endif
