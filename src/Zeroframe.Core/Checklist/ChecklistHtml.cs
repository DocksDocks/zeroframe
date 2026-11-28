using System.Globalization;
using System.Net;
using System.Text;

namespace Zeroframe.Core.Checklist;

/// <summary>The checklist as one self-contained web page: no scripts, no outside files, light and dark like Windows.</summary>
public static class ChecklistHtml
{
    public static string Render(ChecklistReport report, string machine)
    {
        var html = new StringBuilder();
        var taken = report.Taken.ToString("yyyy-MM-dd HH:mm", CultureInfo.InvariantCulture);
        var accounts = string.Concat(report.Games.Select(g => $" · {Encode(g.Name)} account {Encode(g.Account)}"));

        html.Append($$"""
            <!doctype html>
            <html lang="en">
            <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>Zeroframe checklist</title>
            <style>
            {{Style}}
            </style>
            </head>
            <body>
            <main>
            <header>
            <h1>Checklist for {{Encode(machine)}}</h1>
            <p class="meta">Checked {{taken}}{{accounts}}</p>
            </header>

            """);

        if (report.Items.Count == 0)
        {
            html.Append("<p>No supported checks returned a result.</p>\n");
        }
        else
        {
            AppendTaskSummary(html, report.Counts);
            foreach (var section in report.Items.GroupBy(i => i.Section))
            {
                var id = Encode(section.Key);
                html.Append($"""
                    <section aria-labelledby="s-{id}">
                    <h2 id="s-{id}">{Encode(SectionTitle(section.Key, report.Games))}</h2>

                    """);
                foreach (var item in section)
                    AppendItem(html, item);
                html.Append("</section>\n");
            }
        }
        AppendPortHistory(html, report.PortHistory);
        html.Append("</main>\n</body>\n</html>\n");
        return html.ToString();
    }

    private static void AppendTaskSummary(StringBuilder html, ChecklistCounts counts)
    {
        html.Append($"<ul class=\"summary\">\n<li><strong>{counts.ToChange}</strong> to change</li>\n");
        if (counts.Optional > 0)
            html.Append($"<li><strong>{counts.Optional}</strong> optional to change</li>\n");
        if (counts.Disputed > 0)
            html.Append($"<li><strong>{counts.Disputed}</strong> marked done, but the check still found a value to change</li>\n");
        html.Append($"""
            <li><strong>{counts.Fine}</strong> fine or done</li>
            </ul>
            <p class="meta">Zeroframe read these without changing anything. Record a completed change with <code>zeroframe checklist --done &lt;id&gt;</code>.</p>

            """);
    }

    private static void AppendPortHistory(StringBuilder html, PortHistory? history)
    {
        html.Append("""
            <section aria-labelledby="s-port-history">
            <h2 id="s-port-history">Local network history</h2>

            """);
        if (history is null)
        {
            html.Append("<p>Port exhaustion history is unavailable: Zeroframe couldn't read the Windows System log.</p>\n");
        }
        else
        {
            html.Append($"""
                <p>Port exhaustion events in the Windows System log. Past events alone do not establish a current fault.</p>
                <ul>
                <li>Last 7 days: {history.RecentCount}</li>
                <li>Last 30 days: {history.MonthCount}</li>
                </ul>

                """);
            if (history.Latest is { } latest)
            {
                var isoTime = latest.ToString("O", CultureInfo.InvariantCulture);
                var timestamp = latest.ToString("yyyy-MM-dd HH:mm:ss 'UTC'", CultureInfo.InvariantCulture);
                html.Append($"""<p>Latest event: <time datetime="{isoTime}">{timestamp}</time></p>""").Append('\n');
            }
            else
            {
                html.Append("<p>No port exhaustion events were recorded in the last 30 days.</p>\n");
            }
        }
        html.Append("</section>\n");
    }

    private static void AppendItem(StringBuilder html, ChecklistItem item)
    {
        var needsChange = item.Status == ChecklistStatus.Action;
        var (badge, kind) = needsChange
            ? (item.Done ? "Done?" : "Change", "action")
            : (item.Done ? "Done" : "OK", "ok");
        // Open what the check still finds to change, marked done or not, so the page reads as a to-do list.
        var open = needsChange ? " open" : "";
        var optional = item.Optional ? """ <span class="tag">optional</span>""" : "";
        // "Can": whether setup sets it depends on the selection, and the check says whether it did. Only where it applies.
        var setBy = item.Tweak is not null ? """ <span class="tag">Zeroframe can set this</span>""" : "";
        var detected = item.Detected is { } value ? $"""<span class="detected">{Encode(value)}</span>""" : "";
        html.Append($"""
            <details class="item {kind}"{open}>
            <summary><span class="badge {kind}">{badge}</span><span class="title">{Encode(item.Title)}{optional}{setBy}</span>{detected}</summary>
            <div class="body">

            """);
        if (item.Done && needsChange)
            html.Append("<p class=\"note\">Marked done, but the check still found the value above.</p>\n");
        if (item.Note is { } note)
            html.Append($"<p class=\"note\">{Encode(note)}</p>\n");
        if (item.Why.Length > 0)
            html.Append($"<p>{Encode(item.Why)}</p>\n");
        if (item.Steps.Count > 0)
        {
            html.Append("<ol>\n");
            foreach (var step in item.Steps)
                html.Append($"<li>{Encode(step)}</li>\n");
            html.Append("</ol>\n");
        }
        if (item.Sources.Count > 0)
        {
            html.Append("<ul class=\"sources\">\n");
            foreach (var source in item.Sources)
                html.Append($"<li><a href=\"{Encode(source.Url)}\" rel=\"noreferrer\">{Encode(source.Label)}</a></li>\n");
            html.Append("</ul>\n");
        }
        html.Append($"<p class=\"meta\"><code>{Encode(item.Id)}</code></p>\n</div>\n</details>\n");
    }

    private static readonly Dictionary<string, string> CoreTitles = new(StringComparer.Ordinal)
    {
        ["bios"] = "BIOS", ["monitor"] = "Monitor", ["nvidia"] = "NVIDIA", ["network"] = "Network",
    };

    /// <summary>A section's heading: a core section's name, the game's name from <paramref name="games"/>, or else the id capitalized.</summary>
    public static string SectionTitle(string section, IReadOnlyList<ChecklistGame> games) =>
        CoreTitles.GetValueOrDefault(section)
        ?? games.FirstOrDefault(g => g.Id == section)?.Name
        ?? (section.Length == 0 ? section : char.ToUpperInvariant(section[0]) + section[1..]);

    private static string Encode(string text) => WebUtility.HtmlEncode(text);

    private const string Style = """
        :root {
          color-scheme: light dark;
          --bg: #faf9f5; --surface: #ffffff; --border: #e6e3d8; --text: #1f1e1c; --muted: #6b6963;
          --ok-bg: #e5f1e3; --ok-fg: #24642d; --action-bg: #fbeadb; --action-fg: #94450d;
          --link: #a5482a;
        }
        @media (prefers-color-scheme: dark) {
          :root {
            --bg: #1f1e1d; --surface: #272624; --border: #3b3a37; --text: #f3f1ea; --muted: #a9a79f;
            --ok-bg: #203524; --ok-fg: #8ecf98; --action-bg: #3f2b1b; --action-fg: #f2b47c;
            --link: #e7997a;
          }
        }
        * { box-sizing: border-box; }
        body { margin: 0; background: var(--bg); color: var(--text); font: 15px/1.5 system-ui, "Segoe UI", sans-serif; }
        main { max-width: 880px; margin: 0 auto; padding: 32px 16px 64px; }
        h1 { font-size: 24px; font-weight: 600; margin: 0 0 4px; }
        h2 { font-size: 13px; font-weight: 600; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); margin: 32px 0 8px; }
        .meta { color: var(--muted); font-size: 13px; margin: 4px 0; }
        .summary { display: flex; flex-wrap: wrap; gap: 8px 24px; list-style: none; padding: 0; margin: 16px 0 8px; }
        .summary strong { font-size: 20px; font-weight: 600; margin-right: 4px; }
        details { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; margin: 6px 0; }
        summary { display: grid; grid-template-columns: auto 1fr auto; gap: 2px 12px; align-items: baseline; padding: 10px 14px; cursor: pointer; list-style: none; }
        summary::-webkit-details-marker { display: none; }
        summary::after { content: "›"; grid-column: 3; grid-row: 1 / span 2; align-self: center; color: var(--muted); font-size: 18px; transition: transform .15s; }
        details[open] > summary::after { transform: rotate(90deg); }
        @media (prefers-reduced-motion: reduce) { summary::after { transition: none; } }
        summary:focus-visible { outline: 2px solid var(--link); outline-offset: 2px; border-radius: 8px; }
        .title { font-weight: 500; }
        .detected { grid-column: 2; color: var(--muted); font-size: 13px; overflow-wrap: anywhere; }
        .badge { grid-row: span 2; font-size: 12px; font-weight: 600; padding: 2px 8px; border-radius: 999px; min-width: 64px; text-align: center; }
        .badge.ok { background: var(--ok-bg); color: var(--ok-fg); }
        .badge.action { background: var(--action-bg); color: var(--action-fg); }
        .tag { font-size: 12px; font-weight: 400; color: var(--muted); border: 1px solid var(--border); border-radius: 4px; padding: 0 4px; margin-left: 4px; }
        .body { padding: 0 14px 12px 14px; border-top: 1px solid var(--border); overflow-wrap: anywhere; }
        .body p, .body ol, .body ul { margin: 10px 0; }
        .body ol { padding-left: 20px; }
        .note { font-weight: 500; }
        .sources { list-style: none; padding: 0; font-size: 13px; }
        a { color: var(--link); overflow-wrap: anywhere; }
        code { font: 12px ui-monospace, Consolas, monospace; }
        /* Printed, every item shows its steps: closed ones too, where the browser supports ::details-content. */
        @media print {
          details::details-content { content-visibility: visible; }
          summary::after { content: none; }
          details { break-inside: avoid; }
        }
        """;
}
