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
    private const int NeverWindowMilliseconds = 300;

    // Confirm-PageReady, the acceptance after a probe's last read, with the page whole and the marker in it unless the
    // case says otherwise.

    [Fact]
    public void A_whole_page_with_the_marker_and_nothing_against_it_is_ready() => Assert.Equal("True", run.Unit("confirm-clear"));

    [Fact]
    public void A_whole_page_without_the_marker_is_not_ready() => Assert.Equal("False", run.Unit("confirm-no-marker"));

    [Fact]
    public void A_page_short_of_its_declared_length_is_not_ready() => Assert.Equal("False", run.Unit("confirm-short"));

    [Fact]
    public void A_stop_already_set_wins_over_a_whole_page() => Assert.Equal("False", run.Unit("confirm-stopped"));

    [Fact]
    public void An_ended_server_program_wins_over_a_whole_page() => Assert.Equal("False", run.Unit("confirm-ended"));

    [Fact]
    public void A_spent_budget_wins_over_a_whole_page() => Assert.Equal("False", run.Unit("confirm-deadline"));

    // Read-PageBody over a stream that hands out the page in three reads, each result "<ready>|<reads>".

    [Fact]
    public void A_body_read_whole_without_interruption_is_ready() => Assert.Equal("True|3", run.Unit("body-clear"));

    [Fact]
    public void A_stop_during_the_read_that_ends_the_body_wins() => Assert.Equal("False|3", run.Unit("body-stop-final"));

    [Fact]
    public void An_ended_server_program_during_the_read_that_ends_the_body_wins() => Assert.Equal("False|3", run.Unit("body-end-final"));

    [Fact]
    public void A_stop_during_a_middle_read_ends_the_body_before_the_next_read() =>
        Assert.Equal("False|2", run.Unit("body-stop-middle"));

    [Fact]
    public void An_ended_server_program_during_a_middle_read_ends_the_body_before_the_next_read() =>
        Assert.Equal("False|2", run.Unit("body-end-middle"));

    [Fact]
    public void A_budget_spent_during_a_middle_read_ends_the_body_before_the_next_read() =>
        Assert.Equal("False|2", run.Unit("body-limit-middle"));

    // Test-PageServes answered by a scripted response that hands out the page in three reads: a stop or an ended program
    // inside the final read reaches the reads only through what Test-PageServes passes on. Each result "<ready>|<reads>".

    [Fact]
    public void A_probe_whose_page_is_read_whole_without_interruption_is_ready() =>
        Assert.Equal("True|3", run.Unit("serves-clear"));

    [Fact]
    public void A_stop_during_the_final_read_of_a_probe_wins() => Assert.Equal("False|3", run.Unit("serves-stop-final"));

    [Fact]
    public void An_ended_server_program_during_the_final_read_of_a_probe_wins() =>
        Assert.Equal("False|3", run.Unit("serves-end-final"));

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

    [Fact]
    public void A_supervisor_that_finishes_between_the_lookup_and_the_wait_still_acknowledges_the_stop() =>
        Assert.Equal("acknowledged|1", run.Unit("stop-finished"));

    [Fact]
    public void An_instance_file_naming_no_live_supervisor_sends_no_stop() =>
        Assert.Equal("no-instance|0", run.Unit("stop-stale"));

    [Fact]
    public void A_supervisor_that_never_acknowledges_leaves_the_stop_unacknowledged() =>
        Assert.Equal("no-acknowledgement|1", run.Unit("stop-unanswered"));

    // Test-PageServes against servers that answer each their own way.

    [Fact]
    public void A_complete_page_with_its_length_and_the_marker_is_ready()
    {
        run.AssertServed("complete");
        Assert.Equal("True", run.Probe("complete"));
    }

    [Fact]
    public void A_complete_page_without_the_marker_is_not_ready()
    {
        run.AssertServed("no-marker", marker: false);
        Assert.Equal("False", run.Probe("no-marker"));
    }

    [Fact]
    public void A_page_that_stalls_after_the_marker_is_not_ready()
    {
        run.AssertServed("stall");
        Assert.Equal("False", run.Probe("stall"));
    }

    [Fact]
    public void A_page_reset_after_the_marker_is_not_ready()
    {
        run.AssertServed("reset");
        Assert.Equal("False", run.Probe("reset"));
    }

    [Fact]
    public void A_page_closed_before_its_declared_length_is_not_ready()
    {
        run.AssertServed("early-close");
        Assert.Equal("False", run.Probe("early-close"));
    }

    [Fact]
    public void A_page_without_a_declared_length_is_not_ready()
    {
        run.AssertServed("no-length");
        Assert.Equal("False", run.Probe("no-length"));
    }

    // Remove-VerifyFolder on the folder of a run, after its job ended the CLI: the count of new files that the CLI wrote
    // first and that are still there, and whether the folder is still there.

    [Fact]
    public void A_new_file_that_the_CLI_left_goes_and_then_its_folder() => Assert.Equal("0|False", run.Unit("folder-staged"));

    [Fact]
    public void A_new_file_that_another_handle_holds_stays_with_its_folder() => Assert.Equal("1|True", run.Unit("folder-held"));

    [Fact]
    public void A_file_that_the_run_does_not_know_stays_with_its_folder() => Assert.Equal("0|True|True", run.Unit("folder-other"));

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

        private readonly TempFolder _files = new();
        private readonly Dictionary<string, PageServer> _servers;
        private readonly Dictionary<string, string> _units = new(StringComparer.Ordinal);
        private readonly Dictionary<string, string> _probes = new(StringComparer.Ordinal);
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
                    Thread.Sleep(200);
                    socket.LingerState = new LingerOption(true, 0);
                    socket.Close();
                }),
                ["early-close"] = new((server, socket) =>
                {
                    server.Send(socket, Headers(1000) + Page);
                    server.Served();
                    Thread.Sleep(200);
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
            }
            // Every server ends its case now (the stalling one too), so each one's own outcome is known.
            foreach (var (name, server) in _servers)
                _outcomes[name] = server.Finish(TimeSpan.FromSeconds(5));
        }

        /// <summary>Everything the PowerShell run printed, for the failure message.</summary>
        public string Output { get; }

        public string Unit(string name) =>
            _units.TryGetValue(name, out var value) ? value : throw new InvalidOperationException($"No result for {name}:\n{Output}");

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
            var launcher = Path.Combine(HostTests.RepoRoot(), ".agents", "skills", "verify", "scripts", "JobLauncher.ps1");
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
            var probes = string.Join(", ", _servers.Select(s => $"@('{s.Key}', '{s.Value.Url}')"));
            var script = $$"""
                $ErrorActionPreference = 'Stop'
                . {{Quote(launcher)}}
                Add-Type -TypeDefinition @'
                {{ScriptedStream}}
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
                Read-Scripted 'limit-middle' 2 { param($Stop, $Ended, $Clock, $LimitMs) [VerifyTestStream]::RunPast($Clock, $LimitMs) } 100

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
                    $ready = Test-PageServes $case[1] '{{Marker}}' ([Diagnostics.Stopwatch]::StartNew()) 30000 (New-Event $false) (New-JobStandIn (New-Event $false))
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
