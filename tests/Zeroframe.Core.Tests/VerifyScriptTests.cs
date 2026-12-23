using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;

namespace Zeroframe.Core.Tests;

/// <summary>
/// The verify skill's helpers in .agents/skills/verify/scripts/JobLauncher.ps1, run in Windows PowerShell 5.1 as the
/// skill runs them. Confirm-PageReady, Read-PageBody, Find-InstanceId, Wait-StopAcknowledgement, Read-LogText and
/// Remove-VerifyFolder are called with fixed inputs: Read-PageBody reads a scripted stream that runs a stop, an ended
/// program or a spent budget inside a chosen read, directly and through Test-PageServes answered by a scripted response;
/// the file helpers run with Test-Path and Start-Sleep shadowed and the stop lookup with Find-InstanceId shadowed, so
/// nothing depends on how fast anything runs; Remove-VerifyFolder runs on folders that the test made, one with a file that
/// another handle holds. Test-PageServes, the preview readiness probe, also runs against loopback servers that each
/// answer one request their own way, in cases whose result doesn't depend on timing; every one first checks that its
/// server accepted the probe and sent what the case says.
/// </summary>
public sealed class VerifyScriptTests(VerifyScriptTests.ScriptRun run) : IClassFixture<VerifyScriptTests.ScriptRun>
{
    internal const string Marker = "/verify-test/@vite/client";
    private const string Page = "<!doctype html><html><head><script type=\"module\" src=\"/verify-test/@vite/client\"></script></head><body></body></html>";
    private const string PageWithoutMarker = "<!doctype html><html><head><script type=\"module\" src=\"/somewhere-else/@vite/client\"></script></head><body></body></html>";
    private const string InstanceId = "6f1c8f0d1d3e4b52a3c1b1f2e9a8d7c6";
    private const string RaceText = "the whole log";
    private const int NeverWindowMilliseconds = 120;

    // Confirm-PageReady, the acceptance after a probe's last read, with the page whole and the marker in it unless the
    // case says otherwise.

    [Theory]
    [InlineData("confirm-clear", "True")]
    [InlineData("confirm-no-marker", "False")]
    [InlineData("confirm-short", "False")]
    [InlineData("confirm-stopped", "False")]
    [InlineData("confirm-ended", "False")]
    [InlineData("confirm-deadline", "False")]
    public void Confirm_page_ready(string name, string expected) => Assert.Equal(expected, run.Unit(name));

    // Read-PageBody over a stream that hands out the page in three reads, each result "<ready>|<reads>".

    [Theory]
    [InlineData("body-clear", "True|3")]
    [InlineData("body-stop-final", "False|3")]
    [InlineData("body-end-final", "False|3")]
    [InlineData("body-stop-middle", "False|2")]
    [InlineData("body-end-middle", "False|2")]
    [InlineData("body-limit-middle", "False|2")]
    public void Read_page_body(string name, string expected) => Assert.Equal(expected, run.Unit(name));

    // Test-PageServes answered by a scripted response that hands out the page in three reads: a stop or an ended program
    // inside the final read reaches the reads only through what Test-PageServes passes on. Each result "<ready>|<reads>".

    [Theory]
    [InlineData("serves-clear", "True|3")]
    [InlineData("serves-stop-final", "False|3")]
    [InlineData("serves-end-final", "False|3")]
    public void Scripted_probe_page_serves(string name, string expected) => Assert.Equal(expected, run.Unit(name));

    // Find-InstanceId and Read-LogText: a missing file is absence, retried within the window; other errors surface.

    [Fact]
    public void An_instance_file_written_part_way_through_the_window_is_found()
    {
        // Written during the second pause between reads: the first two reads found nothing, the third finds it.
        Assert.Equal($"{InstanceId}|2", run.Unit("find-late"));
    }

    [Fact]
    public void An_instance_file_never_written_finds_nothing_at_the_end_of_the_window()
    {
        var parts = run.Unit("find-never").Split('|');
        Assert.Equal("", parts[0]);
        Assert.True(long.Parse(parts[1]) >= NeverWindowMilliseconds, run.Output);
    }

    [Fact]
    public void An_instance_path_that_is_a_folder_is_an_error_not_an_absence() =>
        Assert.Equal("error System.UnauthorizedAccessException", run.Unit("find-folder"));

    [Fact]
    public void Reading_a_missing_file_or_a_file_in_a_missing_folder_gives_nothing()
    {
        Assert.Equal("[]", run.Unit("read-missing-file"));
        Assert.Equal("[]", run.Unit("read-missing-folder"));
    }

    // A file deleted between a check and the open: Test-Path is shadowed by one that deletes the file it is asked about
    // and still answers yes. Code that opens without checking never calls it and reads the file; code that checks
    // first then finds the file gone at the open, which must read as absence, not an error. Each result is
    // "<Test-Path calls>|<result>".

    [Fact]
    public void A_log_that_goes_away_between_a_check_and_the_open_reads_as_nothing()
    {
        var (calls, result) = run.Race("race-read");
        Assert.Equal(calls == 0 ? $"[{RaceText}]" : "[]", result);
    }

    [Fact]
    public void An_instance_file_that_goes_away_between_a_check_and_the_open_is_retried_not_an_error()
    {
        var (calls, result) = run.Race("race-find");
        Assert.Equal(calls == 0 ? InstanceId : "", result);
    }

    // Wait-StopAcknowledgement, the lookup and wait of ui-preview.ps1 -Stop, against a supervisor stand-in: its
    // acknowledgement event and an instance file naming it. Each case looks once and waits 0 ms; each result is
    // "<answer>|<stops sent>".

    [Theory]
    [InlineData("stop-finished", "acknowledged|1")]
    [InlineData("stop-stale", "no-instance|0")]
    [InlineData("stop-unanswered", "no-acknowledgement|1")]
    public void Wait_stop_acknowledgement(string name, string expected) => Assert.Equal(expected, run.Unit(name));

    // Test-PageServes against servers that answer each their own way.

    [Theory]
    [InlineData("complete", true, "True")]
    [InlineData("no-marker", false, "False")]
    [InlineData("stall", true, "False")]
    [InlineData("reset", true, "False")]
    [InlineData("early-close", true, "False")]
    [InlineData("no-length", true, "False")]
    public void Loopback_page_serves(string name, bool marker, string expected)
    {
        run.AssertServed(name, marker);
        Assert.Equal(expected, run.Probe(name));
    }

    // Remove-VerifyFolder on the folder of a run, after its job ended the CLI: the count of new files that the CLI wrote
    // first and that are still there, and whether the folder is still there.

    [Fact]
    public void A_new_file_that_the_CLI_left_goes_and_then_its_folder() => Assert.Equal("0|False", run.Unit("folder-staged"));

    [Fact]
    public void A_new_file_that_another_handle_holds_stays_with_its_folder() => Assert.Equal("1|True", run.Unit("folder-held"));

    [Fact]
    public void A_file_that_the_run_does_not_know_stays_with_its_folder() => Assert.Equal("0|True|True", run.Unit("folder-other"));

    [Fact]
    public void Get_verify_staged_file_matches_only_eight_lowercase_hex_staged_names() =>
        Assert.Equal(".zeroframe-0123abcd.tmp|.zeroframe-fedcba98.tmp", run.Unit("staged-match"));

    // ConvertTo-PrintableText in JobLauncher.ps1: BMP control/format/separators, supplementary Cf surrogate pairs,
    // unpaired surrogates, and ordinary printable BMP + supplementary characters.

    [Theory]
    [InlineData("printable-plain", "VALORANT Global")]
    [InlineData("printable-bmp", @"a\u0007\u001B\u0009\u000A\u000D\u200E\u200D\u2028\u2029b")]
    [InlineData("printable-supp-cf", @"x\U000E0020y\U0001BCA0z")]
    [InlineData("printable-unpaired-high", @"a\uD800b")]
    [InlineData("printable-unpaired-low", @"a\uDC00b")]
    [InlineData("printable-unpaired-end", @"a\uD800")]
    [InlineData("printable-unpaired-reversed", @"\uDC00\uD800")]
    public void Convert_to_printable_text_escapes_control_format_and_surrogates(string name, string expected) =>
        Assert.Equal(expected, run.Unit(name));

    [Fact]
    public void Convert_to_printable_text_keeps_printable_supplementary_characters() =>
        Assert.Equal("ok\U0001F600!", run.UnitUtf8("printable-supp-normal"));

    // End-to-end Invoke-ChecklistHtml (V2) and Invoke-NvidiaNip (V9) runs against the compiled C# console stub inside
    // real kill-on-close jobs.

    [Fact]
    public void Checklist_html_succeeds_and_removes_artifacts_for_valid_page()
    {
        var result = run.Case("v2-ok");
        Assert.Equal("0", result.Code);
        Assert.Contains("job closed, process ended", result.Text, StringComparison.Ordinal);
        Assert.Contains("checklist html: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Checklist_html_fails_on_bad_html_and_cleans_up_staged_file()
    {
        var result = run.Case("v2-bad-staged");
        Assert.Equal("1", result.Code);
        Assert.Contains("checklist html: the page's first line is not <!doctype html>:", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("checklist html: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Checklist_html_leaves_unrelated_zeroframe_tmp_file_and_fails_cleanup()
    {
        var result = run.Case("v2-unrelated-tmp");
        Assert.Equal("1", result.Code);
        Assert.DoesNotContain("checklist html: ok", result.Text, StringComparison.Ordinal);
        Assert.Contains("checklist html: could not remove", result.Text, StringComparison.Ordinal);
        Assert.Contains(result.Left, item => item.EndsWith(@"\.zeroframe-notes.tmp", StringComparison.Ordinal));
        Assert.DoesNotContain(result.Left, item => item.EndsWith(".log", StringComparison.OrdinalIgnoreCase));
        Assert.DoesNotContain(result.Left, item => item.EndsWith("checklist.html", StringComparison.OrdinalIgnoreCase));
    }

    [Fact]
    public void Checklist_html_removes_log_and_fails_when_listing_staged_files_throws()
    {
        var result = run.Case("v2-list-error");
        Assert.Equal("1", result.Code);
        Assert.Contains("Couldn't list", result.Text, StringComparison.Ordinal);
        Assert.Contains("checklist html: could not list", result.Text, StringComparison.Ordinal);
        Assert.Contains("simulated list failure", result.Text, StringComparison.Ordinal);
        Assert.Contains("checklist html: could not remove", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("checklist html: ok", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain(result.Left, item => item.EndsWith(".log", StringComparison.OrdinalIgnoreCase));
        Assert.DoesNotContain(result.Left, item => item.EndsWith("checklist.html", StringComparison.OrdinalIgnoreCase));
        Assert.Contains(result.Left, item => item.EndsWith(@"\.zeroframe-deadbeef.tmp", StringComparison.Ordinal));
    }

    [Fact]
    public void Nvidia_nip_succeeds_without_expect_profile_and_removes_artifacts()
    {
        var result = run.Case("v9-ok");
        Assert.Equal("0", result.Code);
        Assert.Contains("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_succeeds_with_matching_expect_profile_and_removes_artifacts()
    {
        var result = run.Case("v9-ok-expect");
        Assert.Equal("0", result.Code);
        Assert.Contains("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_fails_on_bad_xml_and_removes_artifacts()
    {
        var result = run.Case("v9-bad-xml");
        Assert.Equal("1", result.Code);
        Assert.Contains("nvidia nip: the file is not XML:", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_escapes_control_and_supplementary_format_characters_in_profile_names()
    {
        var result = run.Case("v9-spoofed-profile");
        Assert.Equal("1", result.Code);
        var failureLine = Assert.Single(result.Lines, line => line.StartsWith("nvidia nip: the file holds no Profile", StringComparison.Ordinal));
        Assert.Contains(@"Fake\u0009\u000A\u202E\U000E0020\U0001BCA0Profile", failureLine, StringComparison.Ordinal);
        Assert.DoesNotContain("\t", failureLine, StringComparison.Ordinal);
        Assert.DoesNotContain("\u202E", failureLine, StringComparison.Ordinal);
        Assert.DoesNotContain("\U000E0020", failureLine, StringComparison.Ordinal);
        Assert.DoesNotContain("\U0001BCA0", failureLine, StringComparison.Ordinal);
        Assert.DoesNotContain("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Theory]
    [InlineData("v9-nothing")]
    [InlineData("v9-nothing-indented")]
    public void Nvidia_nip_accepts_terminal_nothing_to_save_line(string name)
    {
        var result = run.Case(name);
        Assert.Equal("0", result.Code);
        Assert.Contains("There is nothing to save, so Zeroframe did not write ", result.Text, StringComparison.Ordinal);
        Assert.Contains("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_rejects_spoofed_earlier_nothing_to_save_line()
    {
        var result = run.Case("v9-nothing-spoofed");
        Assert.Equal("1", result.Code);
        Assert.Contains("the last line of its output is not", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_matches_escaped_path_with_format_character_in_nothing_to_save_line()
    {
        var result = run.Case("v9-nothing-bidi-path");
        Assert.Equal("0", result.Code);
        Assert.Contains(@"\u200E", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("\u200E", result.Text, StringComparison.Ordinal);
        Assert.Contains("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_cleans_up_staged_file_on_failure()
    {
        var result = run.Case("v9-staged-cleanup");
        Assert.Equal("1", result.Code);
        Assert.Contains("nvidia nip: the file is not XML:", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.Empty(result.Left);
    }

    [Fact]
    public void Nvidia_nip_removes_log_and_fails_when_listing_staged_files_throws()
    {
        var result = run.Case("v9-list-error");
        Assert.Equal("1", result.Code);
        Assert.Contains("Couldn't list", result.Text, StringComparison.Ordinal);
        var listLine = Assert.Single(result.Lines, line => line.StartsWith("nvidia nip: could not list", StringComparison.Ordinal));
        Assert.Contains(@"list\u200Efail", listLine, StringComparison.Ordinal);
        Assert.DoesNotContain("\u200E", result.Text, StringComparison.Ordinal);
        Assert.Contains("nvidia nip: could not remove", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain("nvidia nip: ok", result.Text, StringComparison.Ordinal);
        Assert.DoesNotContain(result.Left, item => item.EndsWith(".log", StringComparison.OrdinalIgnoreCase));
        Assert.DoesNotContain(result.Left, item => item.EndsWith("nvidia.nip", StringComparison.OrdinalIgnoreCase));
        Assert.Contains(result.Left, item => item.EndsWith(@"\.zeroframe-beef0123.tmp", StringComparison.Ordinal));
    }

    /// <summary>One PowerShell run for every case, which compiles the launcher once.</summary>
    public sealed class ScriptRun : IDisposable
    {
        /// <summary>
        /// A stream that hands out a page in equal parts, one per read, and runs an action inside the chosen read, after
        /// that read's bytes are in the caller's buffer. It counts the reads. C# 5, for Windows PowerShell's Add-Type.
        /// </summary>
        private const string ScriptedStream = """
            using System;
            using System.Diagnostics;
            using System.IO;
            using System.Threading;

            public sealed class VerifyTestStream : Stream
            {
                private readonly byte[] _page;
                private readonly int _parts;
                private readonly int _actionAt;
                private readonly Action _action;
                private int _offset;
                public int Reads;

                public VerifyTestStream(byte[] page, int parts, int actionAt, Action action)
                {
                    _page = page;
                    _parts = parts;
                    _actionAt = actionAt;
                    _action = action;
                }

                public static Action SetEvent(EventWaitHandle handle) { return delegate { handle.Set(); }; }

                // Starts a clock nothing started yet and returns once it passed the limit.
                public static Action RunPast(Stopwatch clock, long milliseconds)
                {
                    return delegate
                    {
                        clock.Start();
                        while (clock.ElapsedMilliseconds < milliseconds) Thread.Sleep(10);
                    };
                }

                public override int Read(byte[] buffer, int offset, int count)
                {
                    Reads++;
                    if (_offset >= _page.Length) return 0;
                    int part = (_page.Length + _parts - 1) / _parts;
                    int n = Math.Min(Math.Min(part, _page.Length - _offset), count);
                    Array.Copy(_page, _offset, buffer, offset, n);
                    _offset += n;
                    if (Reads == _actionAt && _action != null) _action();
                    return n;
                }

                public override bool CanRead { get { return true; } }
                public override bool CanSeek { get { return false; } }
                public override bool CanWrite { get { return false; } }
                public override long Length { get { throw new NotSupportedException(); } }
                public override long Position { get { throw new NotSupportedException(); } set { throw new NotSupportedException(); } }
                public override void Flush() { }
                public override long Seek(long offset, SeekOrigin origin) { throw new NotSupportedException(); }
                public override void SetLength(long value) { throw new NotSupportedException(); }
                public override void Write(byte[] buffer, int offset, int count) { throw new NotSupportedException(); }
            }
            """;

        /// <summary>
        /// Tiny C# 5 console stub compiled once via Add-Type -OutputType ConsoleApplication for end-to-end
        /// Invoke-ChecklistHtml and Invoke-NvidiaNip tests inside real kill-on-close jobs.
        /// </summary>
        private const string CliStub = """
            using System;
            using System.Globalization;
            using System.IO;
            using System.Text;

            public static class VerifyCliStub
            {
                public static int Main(string[] args)
                {
                    Console.OutputEncoding = new UTF8Encoding(false);
                    string mode = Environment.GetEnvironmentVariable("ZEROFRAME_TEST_MODE") ?? "";
                    string stage = Environment.GetEnvironmentVariable("ZEROFRAME_TEST_STAGE") ?? "";
                    string exitText = Environment.GetEnvironmentVariable("ZEROFRAME_TEST_EXIT") ?? "0";
                    string outputPath = args.Length >= 3 ? args[2] : "";
                    if (stage.Length > 0 && outputPath.Length > 0)
                    {
                        string folder = Path.GetDirectoryName(outputPath);
                        if (!string.IsNullOrEmpty(folder))
                            File.WriteAllText(Path.Combine(folder, stage), "staged", new UTF8Encoding(false));
                    }
                    if (mode == "checklist-ok")
                    {
                        File.WriteAllText(outputPath, "<!doctype html>\n<html><head>\n<title>Zeroframe checklist</title>\n</head><body>ok</body></html>\n", new UTF8Encoding(false));
                    }
                    else if (mode == "checklist-bad-html")
                    {
                        Console.WriteLine("stub checklist bad html");
                        File.WriteAllText(outputPath, "<html><body>bad</body></html>\n", new UTF8Encoding(false));
                    }
                    else if (mode == "nip-ok")
                    {
                        File.WriteAllText(outputPath, "<ArrayOfProfile><Profile><ProfileName>VALORANT</ProfileName><Settings><ProfileSetting><SettingID>1</SettingID><SettingValue>2</SettingValue></ProfileSetting></Settings></Profile></ArrayOfProfile>", new UTF8Encoding(false));
                    }
                    else if (mode == "nip-bad-xml")
                    {
                        Console.WriteLine("stub bad xml");
                        File.WriteAllText(outputPath, "<ArrayOfProfile><Profile>", new UTF8Encoding(false));
                    }
                    else if (mode == "nip-spoofed-profile")
                    {
                        File.WriteAllText(outputPath, "<ArrayOfProfile><Profile><ProfileName>Fake&#x9;&#xA;&#x202E;&#xE0020;&#x1BCA0;Profile</ProfileName><Settings><ProfileSetting><SettingID>1</SettingID><SettingValue>2</SettingValue></ProfileSetting></Settings></Profile></ArrayOfProfile>", new UTF8Encoding(false));
                    }
                    else if (mode == "nip-nothing")
                    {
                        Console.WriteLine("Reading NVIDIA profiles...");
                        Console.WriteLine("There is nothing to save, so Zeroframe did not write " + Printable(outputPath) + ".");
                        Console.WriteLine("");
                        Console.WriteLine("");
                    }
                    else if (mode == "nip-nothing-indented")
                    {
                        Console.WriteLine("Reading NVIDIA profiles...");
                        Console.WriteLine("  There is nothing to save, so Zeroframe did not write " + Printable(outputPath) + ".");
                        Console.WriteLine("");
                    }
                    else if (mode == "nip-nothing-spoofed")
                    {
                        Console.WriteLine("There is nothing to save, so Zeroframe did not write " + Printable(outputPath) + ".");
                        Console.WriteLine("Spoofed trailing line");
                    }
                    int code;
                    return int.TryParse(exitText, out code) ? code : 0;
                }

                private static bool IsEscaped(UnicodeCategory category)
                {
                    return category == UnicodeCategory.Control
                        || category == UnicodeCategory.Format
                        || category == UnicodeCategory.LineSeparator
                        || category == UnicodeCategory.ParagraphSeparator;
                }

                private static string Printable(string text)
                {
                    var printable = new StringBuilder();
                    for (int i = 0; i < text.Length; i++)
                    {
                        if (char.IsSurrogatePair(text, i))
                        {
                            if (IsEscaped(CharUnicodeInfo.GetUnicodeCategory(text, i)))
                                printable.AppendFormat("\\U{0:X8}", char.ConvertToUtf32(text, i));
                            else
                            {
                                printable.Append(text[i]);
                                printable.Append(text[i + 1]);
                            }
                            i++;
                        }
                        else if (char.IsSurrogate(text[i]))
                        {
                            printable.AppendFormat("\\u{0:X4}", (int)text[i]);
                        }
                        else if (IsEscaped(CharUnicodeInfo.GetUnicodeCategory(text[i])))
                        {
                            printable.AppendFormat("\\u{0:X4}", (int)text[i]);
                        }
                        else
                        {
                            printable.Append(text[i]);
                        }
                    }
                    return printable.ToString();
                }
            }
            """;

        public sealed record CaseOutcome(string Code, string[] Left, string Text)
        {
            public string[] Lines => Text.Length == 0 ? [] : Text.Split('\n');
        }

        private readonly TempFolder _files = new();
        private readonly Dictionary<string, PageServer> _servers;
        private readonly Dictionary<string, string> _units = new(StringComparer.Ordinal);
        private readonly Dictionary<string, string> _probes = new(StringComparer.Ordinal);
        private readonly Dictionary<string, CaseOutcome> _cases = new(StringComparer.Ordinal);
        private readonly Dictionary<string, PageServer.Outcome> _outcomes = new(StringComparer.Ordinal);

        public ScriptRun()
        {
            _servers = new(StringComparer.Ordinal)
            {
                ["complete"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(Page.Length) + Page);
                    server.Served();
                    ShutdownQuietly(socket);
                }),
                ["no-marker"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(PageWithoutMarker.Length) + PageWithoutMarker);
                    server.Served();
                    ShutdownQuietly(socket);
                }),
                ["stall"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(1000) + Page);
                    server.Served();
                    server.Released.Wait();
                }),
                ["reset"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(1000) + Page);
                    server.Served();
                    Thread.Sleep(25);
                    socket.LingerState = new LingerOption(true, 0);
                    socket.Close();
                }),
                ["early-close"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(1000) + Page);
                    server.Served();
                    Thread.Sleep(25);
                    ShutdownQuietly(socket);
                }),
                ["no-length"] = new((server, socket) =>
                {
                    server.Send(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n" + Page);
                    server.Served();
                    ShutdownQuietly(socket);
                }),
            };
            Output = RunScript();
            foreach (var line in Output.Split('\n', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries))
            {
                var equals = line.IndexOf('=');
                if (line.StartsWith("unit:", StringComparison.Ordinal) && equals > 5)
                    _units[line[5..equals]] = line[(equals + 1)..];
                if (line.StartsWith("probe:", StringComparison.Ordinal) && equals > 6)
                    _probes[line[6..equals]] = line[(equals + 1)..];
                if (line.StartsWith("case:", StringComparison.Ordinal) && equals > 5)
                {
                    var parts = line[(equals + 1)..].Split('|', 3);
                    if (parts.Length == 3)
                    {
                        var leftText = Encoding.UTF8.GetString(Convert.FromBase64String(parts[1]));
                        var left = leftText.Length == 0 ? [] : leftText.Split('\n', StringSplitOptions.RemoveEmptyEntries);
                        var text = Encoding.UTF8.GetString(Convert.FromBase64String(parts[2]));
                        _cases[line[5..equals]] = new CaseOutcome(parts[0], left, text);
                    }
                }
            }
            // Every server ends its case now (the stalling one too), so each one's own outcome is known.
            foreach (var (name, server) in _servers)
                _outcomes[name] = server.Finish(TimeSpan.FromSeconds(5));
        }

        /// <summary>Everything the PowerShell run printed, for the failure message.</summary>
        public string Output { get; }

        public string Unit(string name) =>
            _units.TryGetValue(name, out var value) ? value : throw new InvalidOperationException($"No result for {name}:\n{Output}");

        public string UnitUtf8(string name) => Encoding.UTF8.GetString(Convert.FromBase64String(Unit(name)));

        public CaseOutcome Case(string name) =>
            _cases.TryGetValue(name, out var value) ? value : throw new InvalidOperationException($"No result for {name}:\n{Output}");

        /// <summary>A race case: how often the shadowed Test-Path ran, and what the helper gave.</summary>
        public (int Calls, string Result) Race(string name)
        {
            var value = Unit(name);
            var bar = value.IndexOf('|');
            return (int.Parse(value[..bar]), value[(bar + 1)..]);
        }

        public string Probe(string name) =>
            _probes.TryGetValue(name, out var result) ? result : throw new InvalidOperationException($"No result for {name}:\n{Output}");

        /// <summary>
        /// The case's server accepted the probe, sent all its case sends, failed nowhere, and sent the marker exactly when
        /// <paramref name="marker"/> says.
        /// </summary>
        public void AssertServed(string name, bool marker = true)
        {
            var outcome = _outcomes[name];
            Assert.True(outcome.Problem is null, $"The {name} server didn't serve its case: {outcome.Problem}\n{Output}");
            Assert.True(outcome.MarkerSent == marker, $"The {name} server {(outcome.MarkerSent ? "sent" : "never sent")} the marker.\n{Output}");
        }

        private string RunScript()
        {
            var scriptsDir = Path.Combine(HostTests.RepoRoot(), ".agents", "skills", "verify", "scripts");
            var launcher = Path.Combine(scriptsDir, "JobLauncher.ps1");
            var checklistScript = Path.Combine(scriptsDir, "checklist-html.ps1");
            var nvidiaNipScript = Path.Combine(scriptsDir, "nvidia-nip.ps1");
            var late = _files.Track("late.instance");
            var never = Path.Combine(_files.Root, "never.instance");
            var folder = Path.Combine(_files.Root, "folder.instance");
            Directory.CreateDirectory(folder);
            var missingFolder = Path.Combine(_files.Root, "missing", "file.txt");
            var raceRead = _files.Write("race-read.txt", RaceText);
            var raceFind = _files.Write("race-find.instance", InstanceId);
            var stopFinished = _files.Track("stop-finished.instance");
            var stopStale = _files.Track("stop-stale.instance");
            var stopUnanswered = _files.Track("stop-unanswered.instance");
            _files.Write(@"folder-staged\.zeroframe-0123abcd.tmp", "staged");
            _files.Write(@"folder-held\.zeroframe-4567cdef.tmp", "staged");
            _files.Write(@"folder-other\.zeroframe-89ab0123.tmp", "staged");
            _files.Write(@"folder-other\kept.txt", "kept");
            _files.Write(@"staged-match\.zeroframe-0123abcd.tmp", "match1");
            _files.Write(@"staged-match\.zeroframe-fedcba98.tmp", "match2");
            _files.Write(@"staged-match\.zeroframe-notes.tmp", "ignore-notes");
            _files.Write(@"staged-match\.zeroframe-1234567890.tmp", "ignore-10hex");
            _files.Write(@"staged-match\.zeroframe-ABCDEF12.tmp", "ignore-upper");
            _files.Write(@"staged-match\.zeroframe-1234567.tmp", "ignore-7hex");
            _files.Write(@"staged-match\kept.txt", "ignore-other");
            var cliStub = _files.Track("cli-stub.exe");
            var fakeRepo = Path.Combine(_files.Root, "fake-repo");
            Directory.CreateDirectory(Path.Combine(fakeRepo, ".git"));
            var bidiRepo = Path.Combine(_files.Root, "repo-\u200E-bidi");
            Directory.CreateDirectory(Path.Combine(bidiRepo, ".git"));
            var probes = string.Join(", ", _servers.Select(s => $"@('{s.Key}', '{s.Value.Url}')"));
            var script = $$"""
                $ErrorActionPreference = 'Stop'
                . {{Quote(launcher)}}
                . {{Quote(checklistScript)}}
                . {{Quote(nvidiaNipScript)}}
                Add-Type -TypeDefinition @'
                {{ScriptedStream}}
                '@
                $cliStub = {{Quote(cliStub)}}
                Add-Type -OutputAssembly $cliStub -OutputType ConsoleApplication -TypeDefinition @'
                {{CliStub}}
                '@
                function New-JobStandIn($Ended) {
                    $job = [pscustomobject]@{ Ended = $Ended }
                    $job | Add-Member -MemberType ScriptMethod -Name Wait -Value { param($Milliseconds) $this.Ended.WaitOne($Milliseconds) }
                    $job
                }
                function New-Event([bool]$Set) { [Threading.EventWaitHandle]::new($Set, [Threading.EventResetMode]::ManualReset) }
                # A clock nothing starts reads 0 ms, so a budget only passes where a case spends it.
                function New-Clock { [Diagnostics.Stopwatch]::new() }

                # Confirm-PageReady: a whole page holds the marker unless the case says otherwise.
                $page = [Text.Encoding]::ASCII.GetBytes('{{Page}}')
                $other = [Text.Encoding]::ASCII.GetBytes('{{PageWithoutMarker}}')
                "unit:confirm-clear=$(Confirm-PageReady $page $page.Length $page.Length '{{Marker}}' (New-Clock) 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
                "unit:confirm-no-marker=$(Confirm-PageReady $other $other.Length $other.Length '{{Marker}}' (New-Clock) 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
                "unit:confirm-short=$(Confirm-PageReady $page ($page.Length - 1) $page.Length '{{Marker}}' (New-Clock) 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
                "unit:confirm-stopped=$(Confirm-PageReady $page $page.Length $page.Length '{{Marker}}' (New-Clock) 60000 (New-Event $true) (New-JobStandIn (New-Event $false)))"
                "unit:confirm-ended=$(Confirm-PageReady $page $page.Length $page.Length '{{Marker}}' (New-Clock) 60000 (New-Event $false) (New-JobStandIn (New-Event $true)))"
                "unit:confirm-deadline=$(Confirm-PageReady $page $page.Length $page.Length '{{Marker}}' (New-Clock) 0 (New-Event $false) (New-JobStandIn (New-Event $false)))"

                # Read-PageBody: the page in three reads, and inside read $At the action $MakeAction builds from the
                # case's stop event, the event that ends its program, its clock and its budget.
                function Read-Scripted([string]$Case, [int]$At, [scriptblock]$MakeAction, [int]$LimitMs = 60000) {
                    $stop = New-Event $false
                    $ended = New-Event $false
                    $clock = New-Clock
                    $stream = [VerifyTestStream]::new($page, 3, $At, (& $MakeAction $stop $ended $clock $LimitMs))
                    $ready = Read-PageBody $stream $page.Length '{{Marker}}' $clock $LimitMs $stop (New-JobStandIn $ended)
                    "unit:body-$Case=$ready|$($stream.Reads)"
                }
                Read-Scripted 'clear' 0 { $null }
                Read-Scripted 'stop-final' 3 { param($Stop) [VerifyTestStream]::SetEvent($Stop) }
                Read-Scripted 'end-final' 3 { param($Stop, $Ended) [VerifyTestStream]::SetEvent($Ended) }
                Read-Scripted 'stop-middle' 2 { param($Stop) [VerifyTestStream]::SetEvent($Stop) }
                Read-Scripted 'end-middle' 2 { param($Stop, $Ended) [VerifyTestStream]::SetEvent($Ended) }
                Read-Scripted 'limit-middle' 2 { param($Stop, $Ended, $Clock, $LimitMs) [VerifyTestStream]::RunPast($Clock, $LimitMs) } 40

                # Test-PageServes with its request answered by a scripted response: 200, the page's length and the page
                # in three reads, with the action inside read $At. The request never goes out; the case's stop event and
                # the event that ends its program reach the reads only through Test-PageServes.
                function Probe-Scripted([string]$Case, [int]$At, [scriptblock]$MakeAction) {
                    $stop = New-Event $false
                    $ended = New-Event $false
                    $stream = [VerifyTestStream]::new($page, 3, $At, (& $MakeAction $stop $ended))
                    $response = [pscustomobject]@{ StatusCode = 200; ContentLength = [long]$page.Length; Stream = $stream }
                    $response | Add-Member -MemberType ScriptMethod -Name GetResponseStream -Value { $this.Stream }
                    $send = { $response }.GetNewClosure()
                    $ready = Test-PageServes 'http://127.0.0.1/verify-test/' '{{Marker}}' (New-Clock) 60000 $stop (New-JobStandIn $ended) $send
                    "unit:serves-$Case=$ready|$($stream.Reads)"
                }
                Probe-Scripted 'clear' 0 { $null }
                Probe-Scripted 'stop-final' 3 { param($Stop) [VerifyTestStream]::SetEvent($Stop) }
                Probe-Scripted 'end-final' 3 { param($Stop, $Ended) [VerifyTestStream]::SetEvent($Ended) }

                # Find-InstanceId and Read-LogText. Start-Sleep, shadowed here, writes the file in the second pause.
                & {
                    $pauses = @{ Seen = 0 }
                    function Start-Sleep([int]$Milliseconds) {
                        $pauses.Seen++
                        if ($pauses.Seen -eq 2) { [IO.File]::WriteAllText({{Quote(late)}}, '{{InstanceId}}') }
                    }
                    $id = Find-InstanceId {{Quote(late)}} 10000
                    "unit:find-late=$id|$($pauses.Seen)"
                }
                $watch = [Diagnostics.Stopwatch]::StartNew()
                $id = Find-InstanceId {{Quote(never)}} {{NeverWindowMilliseconds}}
                "unit:find-never=$id|$($watch.ElapsedMilliseconds)"
                try { [void](Find-InstanceId {{Quote(folder)}} 100); 'unit:find-folder=no error' }
                catch { "unit:find-folder=error $($_.Exception.GetBaseException().GetType().FullName)" }
                "unit:read-missing-file=[$(Read-LogText {{Quote(never)}})]"
                "unit:read-missing-folder=[$(Read-LogText {{Quote(missingFolder)}})]"

                # The file race: Test-Path, shadowed here, deletes the file it is asked about and answers yes.
                & {
                    $checks = @{ Seen = 0 }
                    function Test-Path([Parameter(Position = 0)][string]$Path, [string]$LiteralPath, [string]$PathType) {
                        $checks.Seen++
                        $target = if ($LiteralPath) { $LiteralPath } else { $Path }
                        [IO.File]::Delete($target)
                        $true
                    }
                    try { $text = Read-LogText {{Quote(raceRead)}}; "unit:race-read=$($checks.Seen)|[$text]" }
                    catch { "unit:race-read=$($checks.Seen)|error $($_.Exception.GetBaseException().GetType().FullName)" }
                    $checks.Seen = 0
                    try { $id = Find-InstanceId {{Quote(raceFind)}} 100; "unit:race-find=$($checks.Seen)|$id" }
                    catch { "unit:race-find=$($checks.Seen)|error $($_.Exception.GetBaseException().GetType().FullName)" }
                }

                # Wait-StopAcknowledgement against a supervisor stand-in: an acknowledgement event under a name of this
                # run, and an instance file naming it. The lookup reads once and the wait lasts 0 ms.
                $ackPrefix = 'Local\Zeroframe-verify-test-' + [guid]::NewGuid().ToString('N') + '-closed-'
                function Get-TestAckName([string]$Id) { $ackPrefix + $Id }
                function New-Supervisor([string]$File) {
                    $id = [guid]::NewGuid().ToString('N')
                    $ack = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset, (Get-TestAckName $id))
                    [IO.File]::WriteAllText($File, $id)
                    $ack
                }
                function Stop-Scripted([string]$Case, [string]$File) {
                    $sends = @{ Seen = 0 }
                    $answer = Wait-StopAcknowledgement $File ${function:Get-TestAckName} { $sends.Seen++ } 0 0
                    "unit:stop-$Case=$answer|$($sends.Seen)"
                }
                # The supervisor finishes right after the lookup found it, before the stop goes out and the wait starts:
                # Find-InstanceId, shadowed here, has it acknowledge, let go of its event and remove its file.
                & {
                    $supervisorAck = New-Supervisor {{Quote(stopFinished)}}
                    $realFind = ${function:Find-InstanceId}
                    function Find-InstanceId {
                        $lookup = & $realFind @args
                        [void]$supervisorAck.Set()
                        $supervisorAck.Dispose()
                        [IO.File]::Delete({{Quote(stopFinished)}})
                        $lookup
                    }
                    Stop-Scripted 'finished' {{Quote(stopFinished)}}
                }
                # A file left by a supervisor that died: its id names no event.
                [IO.File]::WriteAllText({{Quote(stopStale)}}, [guid]::NewGuid().ToString('N'))
                Stop-Scripted 'stale' {{Quote(stopStale)}}
                # A supervisor that runs on and never acknowledges.
                $silentAck = New-Supervisor {{Quote(stopUnanswered)}}
                Stop-Scripted 'unanswered' {{Quote(stopUnanswered)}}
                $silentAck.Dispose()

                # Test-PageServes against each loopback server, with nothing to stop it early.
                foreach ($case in @({{probes}})) {
                    $ready = if ($case[0] -eq 'stall') {
                        Test-PageServes $case[1] '{{Marker}}' ([Diagnostics.Stopwatch]::StartNew()) 30000 (New-Event $false) (New-JobStandIn (New-Event $false)) { param($Request) $Request.ReadWriteTimeout = 200; $Request.GetResponse() }
                    } else {
                        Test-PageServes $case[1] '{{Marker}}' ([Diagnostics.Stopwatch]::StartNew()) 30000 (New-Event $false) (New-JobStandIn (New-Event $false))
                    }
                    "probe:$($case[0])=$ready"
                }

                # Remove-VerifyFolder: a new file that a handle holds without delete sharing stays, and so does a file that
                # the run does not know, each with its folder.
                $folders = {{Quote(_files.Root)}}
                function Remove-Scripted([string]$Name) {
                    $f = Join-Path $folders $Name
                    Remove-VerifyFolder $f
                    "$(@(Get-VerifyStagedFile $f).Count)|$(Test-Path -LiteralPath $f)"
                }
                "unit:folder-staged=$(Remove-Scripted 'folder-staged')"
                $holder = [IO.File]::Open((Join-Path $folders 'folder-held\.zeroframe-4567cdef.tmp'), 'Open', 'Read', 'Read')
                try { "unit:folder-held=$(Remove-Scripted 'folder-held')" } finally { $holder.Dispose() }
                [void](Remove-Scripted 'folder-held')
                "unit:folder-other=$(Remove-Scripted 'folder-other')|$(Test-Path -LiteralPath (Join-Path $folders 'folder-other\kept.txt'))"

                # Get-VerifyStagedFile matches only .zeroframe-<8 lowercase hex>.tmp.
                $stagedMatch = @(Get-VerifyStagedFile (Join-Path $folders 'staged-match') | ForEach-Object { [IO.Path]::GetFileName($_) } | Sort-Object)
                "unit:staged-match=$($stagedMatch -join '|')"

                # ConvertTo-PrintableText: BMP control/format/separators, supplementary Cf, unpaired surrogates, printable text.
                "unit:printable-plain=$(ConvertTo-PrintableText 'VALORANT Global')"
                "unit:printable-bmp=$(ConvertTo-PrintableText "a$([char]0x0007)$([char]0x001B)$([char]0x0009)$([char]0x000A)$([char]0x000D)$([char]0x200E)$([char]0x200D)$([char]0x2028)$([char]0x2029)b")"
                "unit:printable-supp-cf=$(ConvertTo-PrintableText "x$([char]::ConvertFromUtf32(0xE0020))y$([char]::ConvertFromUtf32(0x1BCA0))z")"
                "unit:printable-supp-normal=$([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((ConvertTo-PrintableText "ok$([char]::ConvertFromUtf32(0x1F600))!"))))"
                "unit:printable-unpaired-high=$(ConvertTo-PrintableText "a$([char]0xD800)b")"
                "unit:printable-unpaired-low=$(ConvertTo-PrintableText "a$([char]0xDC00)b")"
                "unit:printable-unpaired-end=$(ConvertTo-PrintableText "a$([char]0xD800)")"
                "unit:printable-unpaired-reversed=$(ConvertTo-PrintableText "$([char]0xDC00)$([char]0xD800)")"

                # End-to-end Invoke-ChecklistHtml and Invoke-NvidiaNip runs against the compiled C# stub.
                $fakeRepo = {{Quote(fakeRepo)}}
                $bidiRepo = {{Quote(bidiRepo)}}
                function Invoke-VerifyCase([string]$Name, [string]$Repo, [string]$Mode, [string]$Stage, [string]$ExitCode, [scriptblock]$Run) {
                    $verifyDir = Join-Path (Join-Path $Repo '.git') 'zeroframe-verify'
                    $env:ZEROFRAME_TEST_MODE = $Mode
                    $env:ZEROFRAME_TEST_STAGE = $Stage
                    $env:ZEROFRAME_TEST_EXIT = $ExitCode
                    try {
                        $all = @(& $Run 6>&1)
                        $info = @($all | Where-Object { $_ -is [Management.Automation.InformationRecord] } | ForEach-Object {
                            if ($_.MessageData -is [Management.Automation.HostInformationMessage]) { $_.MessageData.Message } else { "$($_.MessageData)" }
                        })
                        $out = @($all | Where-Object { $_ -isnot [Management.Automation.InformationRecord] })
                        $code = if ($out.Count -eq 1) { "$($out[0])" } else { "unexpected($($out.Count)):$($out -join ',')" }
                        $leftItems = @()
                        if (Test-Path -LiteralPath $verifyDir -PathType Container) {
                            $leftItems = @(Get-ChildItem -LiteralPath $verifyDir -Recurse -Force | ForEach-Object {
                                $rel = $_.FullName.Substring($verifyDir.Length + 1)
                                if ($_.PSIsContainer) { "dir:$rel" } else { "file:$rel" }
                            } | Sort-Object)
                        }
                        $textB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(($info -join "`n")))
                        $leftB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(($leftItems -join "`n")))
                        "case:$Name=$code|$leftB64|$textB64"
                    }
                    finally {
                        Remove-Item Env:ZEROFRAME_TEST_MODE -ErrorAction SilentlyContinue
                        Remove-Item Env:ZEROFRAME_TEST_STAGE -ErrorAction SilentlyContinue
                        Remove-Item Env:ZEROFRAME_TEST_EXIT -ErrorAction SilentlyContinue
                        if (Test-Path -LiteralPath $verifyDir -PathType Container) {
                            Get-ChildItem -LiteralPath $verifyDir -Recurse -File -Force | Remove-Item -Force
                            Get-ChildItem -LiteralPath $verifyDir -Recurse -Directory -Force | Sort-Object { $_.FullName.Length } -Descending | ForEach-Object { [IO.Directory]::Delete($_.FullName) }
                        }
                    }
                }

                Invoke-VerifyCase 'v2-ok' $fakeRepo 'checklist-ok' '' '0' { Invoke-ChecklistHtml $fakeRepo $cliStub }
                Invoke-VerifyCase 'v2-bad-staged' $fakeRepo 'checklist-bad-html' '.zeroframe-0123abcd.tmp' '0' { Invoke-ChecklistHtml $fakeRepo $cliStub }
                Invoke-VerifyCase 'v2-unrelated-tmp' $fakeRepo 'checklist-ok' '.zeroframe-notes.tmp' '0' { Invoke-ChecklistHtml $fakeRepo $cliStub }
                Invoke-VerifyCase 'v2-list-error' $fakeRepo 'checklist-ok' '.zeroframe-deadbeef.tmp' '0' {
                    function Get-VerifyStagedFile([string]$Folder) { throw [IO.IOException]::new('simulated list failure') }
                    Invoke-ChecklistHtml $fakeRepo $cliStub
                }

                Invoke-VerifyCase 'v9-ok' $fakeRepo 'nip-ok' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-ok-expect' $fakeRepo 'nip-ok' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub 'VALORANT' }
                Invoke-VerifyCase 'v9-bad-xml' $fakeRepo 'nip-bad-xml' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-spoofed-profile' $fakeRepo 'nip-spoofed-profile' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub 'VALORANT' }
                Invoke-VerifyCase 'v9-nothing' $fakeRepo 'nip-nothing' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-nothing-indented' $fakeRepo 'nip-nothing-indented' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-nothing-spoofed' $fakeRepo 'nip-nothing-spoofed' '' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-nothing-bidi-path' $bidiRepo 'nip-nothing' '' '0' { Invoke-NvidiaNip $bidiRepo $cliStub '' }
                Invoke-VerifyCase 'v9-staged-cleanup' $fakeRepo 'nip-bad-xml' '.zeroframe-89abcdef.tmp' '0' { Invoke-NvidiaNip $fakeRepo $cliStub '' }
                Invoke-VerifyCase 'v9-list-error' $fakeRepo 'nip-ok' '.zeroframe-beef0123.tmp' '0' {
                    function Get-VerifyStagedFile([string]$Folder) { throw [IO.IOException]::new("list$([char]0x200E)fail") }
                    Invoke-NvidiaNip $fakeRepo $cliStub ''
                }
                """;
            var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "WindowsPowerShell", "v1.0", "powershell.exe"))
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            // A file, as the skill runs its scripts: a command line holds at most 32,767 characters, which an encoded command
            // of all the cases passes. UTF-8 with a byte order mark, which Windows PowerShell reads as UTF-8.
            var units = _files.Write("units.ps1", script, new UTF8Encoding(encoderShouldEmitUTF8Identifier: true));
            foreach (var argument in new[] { "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", units })
                start.ArgumentList.Add(argument);
            using var powershell = Process.Start(start)!;
            var standardError = powershell.StandardError.ReadToEndAsync();
            var standardOutput = powershell.StandardOutput.ReadToEndAsync();
            if (!powershell.WaitForExit(180_000))
            {
                powershell.Kill();
                throw new TimeoutException("The PowerShell run took longer than 180 s.");
            }
            return standardOutput.Result + standardError.Result;
        }

        private static string Quote(string text) => "'" + text.Replace("'", "''") + "'";

        private static string Headers(int length) =>
            $"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {length}\r\n\r\n";

        /// <summary>Ends the server's side once the page is out; the probe may already have hung up, which is no fault.</summary>
        private static void ShutdownQuietly(Socket socket)
        {
            try
            {
                socket.Shutdown(SocketShutdown.Send);
            }
            catch (SocketException)
            {
                // The probe went away first.
            }
        }

        public void Dispose()
        {
            foreach (var server in _servers.Values)
                server.Dispose();
            _files.Dispose();
        }
    }

    /// <summary>
    /// A loopback server for one request, on a thread of its own so a busy thread pool can't hold its answer: it reads the
    /// request, then answers it as the case says. It records whether it accepted the probe, sent the marker and finished
    /// its case, and keeps whatever failed on its thread.
    /// </summary>
    internal sealed class PageServer : IDisposable
    {
        internal sealed record Outcome(string? Problem, bool MarkerSent);

        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly Thread _thread;
        private volatile bool _accepted;
        private volatile bool _markerSent;
        private volatile bool _served;
        private volatile bool _finishing;
        private Exception? _failure;

        public PageServer(Action<PageServer, Socket> answer)
        {
            _listener.Start();
            Url = $"http://127.0.0.1:{((IPEndPoint)_listener.LocalEndpoint).Port}/verify-test/";
            _thread = new Thread(() =>
            {
                try
                {
                    using var socket = _listener.AcceptSocket();
                    _accepted = true;
                    socket.ReceiveTimeout = 10_000;
                    ReadRequest(socket);
                    answer(this, socket);
                }
                catch (Exception failure)
                {
                    // A server no probe came to ends when Finish stops its listener: no failure of its own.
                    if (_accepted || !_finishing)
                        _failure = failure;
                }
            })
            {
                IsBackground = true,
                Name = "VerifyScriptTests page server",
            };
            _thread.Start();
        }

        public string Url { get; }

        /// <summary>Set by <see cref="Finish"/>, when the probes are over.</summary>
        public ManualResetEventSlim Released { get; } = new();

        /// <summary>The case sent everything it is about.</summary>
        public void Served() => _served = true;

        /// <summary>Sends all of the text, and records it when it carried the marker.</summary>
        public void Send(Socket socket, string text)
        {
            var bytes = Encoding.ASCII.GetBytes(text);
            for (var sent = 0; sent < bytes.Length;)
                sent += socket.Send(bytes, sent, bytes.Length - sent, SocketFlags.None);
            if (text.Contains(Marker, StringComparison.Ordinal))
                _markerSent = true;
        }

        /// <summary>Ends the case (the probes are over) and says what went wrong, if anything.</summary>
        public Outcome Finish(TimeSpan wait)
        {
            _finishing = true;
            Released.Set();
            _listener.Stop();
            string? problem = !_thread.Join(wait) ? $"its thread did not end within {wait.TotalSeconds:0} s (accepted: {_accepted}, served: {_served})"
                : !_accepted ? "it never accepted the probe"
                : _failure is not null ? $"its thread failed (served: {_served}): {_failure}"
                : _served ? null : "it accepted the probe but never sent all its case sends";
            return new(problem, _markerSent);
        }

        private static void ReadRequest(Socket socket)
        {
            var request = new StringBuilder();
            var buffer = new byte[4096];
            while (!request.ToString().Contains("\r\n\r\n", StringComparison.Ordinal))
            {
                var read = socket.Receive(buffer);
                if (read == 0)
                    return;
                request.Append(Encoding.ASCII.GetString(buffer, 0, read));
            }
        }

        public void Dispose()
        {
            _finishing = true;
            Released.Set();
            _listener.Stop();
            _thread.Join(TimeSpan.FromSeconds(2));
            Released.Dispose();
        }
    }
}
