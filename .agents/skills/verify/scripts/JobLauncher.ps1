# Dot-sourced by the verify scripts: starts every program they run inside its own job object, so closing the job ends
# the program and everything it started, and the scripts never list, open or end a process they did not create.
# Vanguard watches who opens VALORANT's process, so nothing here looks a process up by its id or name.
#
# Start-JobProcess creates the job with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE and creates the program already inside it
# (PROC_THREAD_ATTRIBUTE_JOB_LIST), so no moment exists in which it runs outside the job. The job handle is not
# inheritable and the program inherits only its log handle (PROC_THREAD_ATTRIBUTE_HANDLE_LIST), so this script holds
# the only job handle: when it closes it, or Windows closes it because this script died, the whole tree ends.
# Callers run Stop-JobProcess before they read what the program wrote, and again in finally, and fail when it reports
# that the job's processes did not all end ($Process.Ended). No caller reads a log while its program runs. The job
# list needs Windows 10 or later.

. (Join-Path $PSScriptRoot '..\..\..\..\scripts\tools.ps1')

if (-not ('ZeroframeVerify.JobLauncher' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace ZeroframeVerify
{
    /// <summary>A program started inside its own kill-on-close job, with the job and process handles it owns.</summary>
    public sealed class JobProcess
    {
        private IntPtr _job;
        private IntPtr _process;

        internal JobProcess(IntPtr job, IntPtr process)
        {
            _job = job;
            _process = process;
        }

        public bool Stopped { get { return _job == IntPtr.Zero && _process == IntPtr.Zero; } }

        /// <summary>Set by <see cref="Stop"/>: every process of the job ended, the program included.</summary>
        public bool Ended { get; private set; }

        /// <summary>True when the program ended within the time; false when it still runs.</summary>
        public bool Wait(int milliseconds)
        {
            uint result = Native.WaitForSingleObject(_process, (uint)milliseconds);
            if (result == Native.WAIT_OBJECT_0)
                return true;
            if (result == Native.WAIT_TIMEOUT)
                return false;
            throw Native.Failure("WaitForSingleObject");
        }

        /// <summary>0 when the program ended, 1 when the other handle was set, -1 when the time passed first.</summary>
        public int WaitWith(WaitHandle other, int milliseconds)
        {
            IntPtr[] handles = { _process, other.SafeWaitHandle.DangerousGetHandle() };
            uint result = Native.WaitForMultipleObjects(2, handles, false, (uint)milliseconds);
            GC.KeepAlive(other);
            if (result == Native.WAIT_OBJECT_0)
                return 0;
            if (result == Native.WAIT_OBJECT_0 + 1)
                return 1;
            if (result == Native.WAIT_TIMEOUT)
                return -1;
            throw Native.Failure("WaitForMultipleObjects");
        }

        /// <summary>The exit code of a program that ended.</summary>
        public int ExitCode()
        {
            uint code;
            if (!Native.GetExitCodeProcess(_process, out code))
                throw Native.Failure("GetExitCodeProcess");
            return unchecked((int)code);
        }

        /// <summary>
        /// Ends every process in the job, waits up to 5 s until the job holds none, then closes the job and the program's
        /// handle. True when the whole tree ended, not only the program. Closing the handle alone would also end them
        /// (kill on close), but without a way to tell when they are gone.
        /// </summary>
        public bool Stop()
        {
            bool ended = true;
            if (_job != IntPtr.Zero)
            {
                ended = Native.TerminateJobObject(_job, 1) && WaitUntilEmpty(5000);
                Native.CloseHandle(_job);
                _job = IntPtr.Zero;
            }
            if (_process != IntPtr.Zero)
            {
                ended = Native.WaitForSingleObject(_process, ended ? 1000u : 0u) == Native.WAIT_OBJECT_0 && ended;
                Native.CloseHandle(_process);
                _process = IntPtr.Zero;
            }
            Ended = ended;
            return ended;
        }

        private bool WaitUntilEmpty(int milliseconds)
        {
            var waited = System.Diagnostics.Stopwatch.StartNew();
            while (true)
            {
                Native.JOBOBJECT_BASIC_ACCOUNTING_INFORMATION accounting;
                if (!Native.QueryInformationJobObject(_job, Native.JobObjectBasicAccountingInformation, out accounting,
                        (uint)Marshal.SizeOf(typeof(Native.JOBOBJECT_BASIC_ACCOUNTING_INFORMATION)), IntPtr.Zero))
                    return false;
                if (accounting.ActiveProcesses == 0)
                    return true;
                if (waited.ElapsedMilliseconds >= milliseconds)
                    return false;
                Thread.Sleep(20);
            }
        }
    }

    public static class JobLauncher
    {
        /// <summary>
        /// Starts the program inside a new kill-on-close job, with standard output and error written to a new log
        /// file. A failure closes what it made, so nothing it started keeps running, and names the call.
        /// </summary>
        public static JobProcess Start(string program, string[] arguments, string folder, string logPath)
        {
            IntPtr job = IntPtr.Zero;
            IntPtr log = Native.INVALID_HANDLE_VALUE;
            IntPtr list = IntPtr.Zero;
            IntPtr values = IntPtr.Zero;
            bool listReady = false;
            try
            {
                // 1. The job: a non-inheritable handle (no security attributes) that ends its processes when closed.
                job = Native.CreateJobObjectW(IntPtr.Zero, null);
                if (job == IntPtr.Zero)
                    throw Native.Failure("CreateJobObjectW");
                var limits = new Native.JOBOBJECT_EXTENDED_LIMIT_INFORMATION();
                limits.BasicLimitInformation.LimitFlags = Native.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if (!Native.SetInformationJobObject(job, Native.JobObjectExtendedLimitInformation, ref limits,
                        (uint)Marshal.SizeOf(typeof(Native.JOBOBJECT_EXTENDED_LIMIT_INFORMATION))))
                    throw Native.Failure("SetInformationJobObject");

                // 2. The log, with an inheritable handle; CREATE_NEW never writes through a file that is already there.
                var inheritable = new Native.SECURITY_ATTRIBUTES();
                inheritable.nLength = Marshal.SizeOf(typeof(Native.SECURITY_ATTRIBUTES));
                inheritable.bInheritHandle = 1;
                log = Native.CreateFileW(logPath, Native.GENERIC_WRITE, Native.FILE_SHARE_ALL, ref inheritable,
                    Native.CREATE_NEW, Native.FILE_ATTRIBUTE_NORMAL, IntPtr.Zero);
                if (log == Native.INVALID_HANDLE_VALUE)
                    throw Native.Failure("CreateFileW " + logPath);

                // 3. The attributes: create the process inside the job, and let it inherit the log handle only.
                IntPtr size = IntPtr.Zero;
                Native.InitializeProcThreadAttributeList(IntPtr.Zero, 2, 0, ref size);
                if (size == IntPtr.Zero)
                    throw Native.Failure("InitializeProcThreadAttributeList (size)");
                list = Marshal.AllocHGlobal(size);
                if (!Native.InitializeProcThreadAttributeList(list, 2, 0, ref size))
                    throw Native.Failure("InitializeProcThreadAttributeList");
                listReady = true;
                // The list keeps pointers to the values, so they live in unmanaged memory until it is deleted.
                values = Marshal.AllocHGlobal(IntPtr.Size * 2);
                Marshal.WriteIntPtr(values, 0, job);
                Marshal.WriteIntPtr(values, IntPtr.Size, log);
                if (!Native.UpdateProcThreadAttribute(list, 0, (IntPtr)Native.PROC_THREAD_ATTRIBUTE_JOB_LIST, values,
                        (IntPtr)IntPtr.Size, IntPtr.Zero, IntPtr.Zero))
                    throw Native.Failure("UpdateProcThreadAttribute (job list)");
                if (!Native.UpdateProcThreadAttribute(list, 0, (IntPtr)Native.PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                        IntPtr.Add(values, IntPtr.Size), (IntPtr)IntPtr.Size, IntPtr.Zero, IntPtr.Zero))
                    throw Native.Failure("UpdateProcThreadAttribute (handle list)");

                // 4. The process, inside the job from its first instruction; its children join the job too.
                var startup = new Native.STARTUPINFOEX();
                startup.StartupInfo.cb = Marshal.SizeOf(typeof(Native.STARTUPINFOEX));
                startup.StartupInfo.dwFlags = Native.STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdOutput = log;
                startup.StartupInfo.hStdError = log;
                startup.lpAttributeList = list;
                Native.PROCESS_INFORMATION info;
                if (!Native.CreateProcessW(program, new StringBuilder(CommandLine(program, arguments)), IntPtr.Zero,
                        IntPtr.Zero, true, Native.EXTENDED_STARTUPINFO_PRESENT | Native.CREATE_NO_WINDOW, IntPtr.Zero,
                        folder, ref startup, out info))
                    throw Native.Failure("CreateProcessW " + program);

                // 5. Keep the job and process handles; this script needs neither the thread nor its copy of the log.
                Native.CloseHandle(info.hThread);
                var started = new JobProcess(job, info.hProcess);
                job = IntPtr.Zero;
                return started;
            }
            finally
            {
                if (listReady)
                    Native.DeleteProcThreadAttributeList(list);
                if (list != IntPtr.Zero)
                    Marshal.FreeHGlobal(list);
                if (values != IntPtr.Zero)
                    Marshal.FreeHGlobal(values);
                if (log != Native.INVALID_HANDLE_VALUE)
                    Native.CloseHandle(log);
                // Still set only after a failure: closing it ends whatever the job holds.
                if (job != IntPtr.Zero)
                    Native.CloseHandle(job);
            }
        }

        /// <summary>The command line that the C runtime splits back into exactly these arguments.</summary>
        public static string CommandLine(string program, string[] arguments)
        {
            var line = new StringBuilder();
            Quote(line, program);
            foreach (string argument in arguments ?? new string[0])
            {
                line.Append(' ');
                Quote(line, argument);
            }
            return line.ToString();
        }

        private static void Quote(StringBuilder line, string argument)
        {
            if (argument.Length > 0 && argument.IndexOfAny(new[] { ' ', '\t', '\n', '\v', '"' }) < 0)
            {
                line.Append(argument);
                return;
            }
            line.Append('"');
            int slashes = 0;
            foreach (char c in argument)
            {
                if (c == '\\')
                {
                    slashes++;
                    continue;
                }
                // Backslashes before a quote are doubled, and the quote escaped; elsewhere they stay as they are.
                line.Append('\\', c == '"' ? slashes * 2 + 1 : slashes);
                line.Append(c);
                slashes = 0;
            }
            line.Append('\\', slashes * 2);
            line.Append('"');
        }
    }

    internal static class Native
    {
        public const uint WAIT_OBJECT_0 = 0;
        public const uint WAIT_TIMEOUT = 0x102;
        public const int JobObjectBasicAccountingInformation = 1;
        public const int JobObjectExtendedLimitInformation = 9;
        public const uint JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000;
        public const uint GENERIC_WRITE = 0x40000000;
        public const uint FILE_SHARE_ALL = 0x7;
        public const uint CREATE_NEW = 1;
        public const uint FILE_ATTRIBUTE_NORMAL = 0x80;
        public const int PROC_THREAD_ATTRIBUTE_HANDLE_LIST = 0x00020002;
        public const int PROC_THREAD_ATTRIBUTE_JOB_LIST = 0x0002000D;
        public const int STARTF_USESTDHANDLES = 0x100;
        public const uint EXTENDED_STARTUPINFO_PRESENT = 0x00080000;
        public const uint CREATE_NO_WINDOW = 0x08000000;
        public static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);

        public static Win32Exception Failure(string call)
        {
            int code = Marshal.GetLastWin32Error();
            return new Win32Exception(code, string.Format("{0} failed: Win32 error {1}, {2}", call, code, new Win32Exception(code).Message));
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct JOBOBJECT_BASIC_LIMIT_INFORMATION
        {
            public long PerProcessUserTimeLimit;
            public long PerJobUserTimeLimit;
            public uint LimitFlags;
            public UIntPtr MinimumWorkingSetSize;
            public UIntPtr MaximumWorkingSetSize;
            public uint ActiveProcessLimit;
            public UIntPtr Affinity;
            public uint PriorityClass;
            public uint SchedulingClass;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
        {
            public long TotalUserTime;
            public long TotalKernelTime;
            public long ThisPeriodTotalUserTime;
            public long ThisPeriodTotalKernelTime;
            public uint TotalPageFaultCount;
            public uint TotalProcesses;
            public uint ActiveProcesses;
            public uint TotalTerminatedProcesses;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct IO_COUNTERS
        {
            public ulong ReadOperationCount;
            public ulong WriteOperationCount;
            public ulong OtherOperationCount;
            public ulong ReadTransferCount;
            public ulong WriteTransferCount;
            public ulong OtherTransferCount;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        {
            public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
            public IO_COUNTERS IoInfo;
            public UIntPtr ProcessMemoryLimit;
            public UIntPtr JobMemoryLimit;
            public UIntPtr PeakProcessMemoryUsed;
            public UIntPtr PeakJobMemoryUsed;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct SECURITY_ATTRIBUTES
        {
            public int nLength;
            public IntPtr lpSecurityDescriptor;
            public int bInheritHandle;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct STARTUPINFO
        {
            public int cb;
            public string lpReserved;
            public string lpDesktop;
            public string lpTitle;
            public int dwX;
            public int dwY;
            public int dwXSize;
            public int dwYSize;
            public int dwXCountChars;
            public int dwYCountChars;
            public int dwFillAttribute;
            public int dwFlags;
            public short wShowWindow;
            public short cbReserved2;
            public IntPtr lpReserved2;
            public IntPtr hStdInput;
            public IntPtr hStdOutput;
            public IntPtr hStdError;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct STARTUPINFOEX
        {
            public STARTUPINFO StartupInfo;
            public IntPtr lpAttributeList;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct PROCESS_INFORMATION
        {
            public IntPtr hProcess;
            public IntPtr hThread;
            public int dwProcessId;
            public int dwThreadId;
        }

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        public static extern IntPtr CreateJobObjectW(IntPtr lpJobAttributes, string lpName);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool SetInformationJobObject(IntPtr hJob, int infoClass,
            ref JOBOBJECT_EXTENDED_LIMIT_INFORMATION info, uint length);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool QueryInformationJobObject(IntPtr hJob, int infoClass,
            out JOBOBJECT_BASIC_ACCOUNTING_INFORMATION info, uint length, IntPtr returnLength);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool TerminateJobObject(IntPtr hJob, uint exitCode);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        public static extern IntPtr CreateFileW(string name, uint access, uint share, ref SECURITY_ATTRIBUTES security,
            uint creation, uint flags, IntPtr template);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref IntPtr size);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool UpdateProcThreadAttribute(IntPtr list, uint flags, IntPtr attribute, IntPtr value,
            IntPtr size, IntPtr previousValue, IntPtr returnSize);

        [DllImport("kernel32.dll")]
        public static extern void DeleteProcThreadAttributeList(IntPtr list);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        public static extern bool CreateProcessW(string applicationName, StringBuilder commandLine,
            IntPtr processAttributes, IntPtr threadAttributes, bool inheritHandles, uint creationFlags,
            IntPtr environment, string currentDirectory, ref STARTUPINFOEX startupInfo,
            out PROCESS_INFORMATION processInformation);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern uint WaitForMultipleObjects(uint count, IntPtr[] handles, bool waitAll, uint milliseconds);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool GetExitCodeProcess(IntPtr process, out uint exitCode);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool CloseHandle(IntPtr handle);
    }
}
'@
}

# Starts the program inside its own kill-on-close job, in the folder, with its output in a new log file.
function Start-JobProcess([string]$Program, [string[]]$Arguments, [string]$Folder, [string]$Log) {
    [ZeroframeVerify.JobLauncher]::Start($Program, $Arguments, $Folder, $Log)
}

# True when the program ended within the time, false when it still runs.
function Wait-JobProcess($Process, [int]$Milliseconds) {
    $Process.Wait($Milliseconds)
}

# Ends every process in the job, the program and everything it started, waits until none is left, closes the job, and
# says whether they all ended. $Process.Ended keeps the answer.
function Stop-JobProcess($Process) {
    if ($null -eq $Process -or $Process.Stopped) { return }
    if ($Process.Stop()) {
        Write-Host 'job closed, process ended'
    }
    else {
        Write-Host 'job closed, but its processes did not all end within 5 s'
    }
}

function Assert-NotElevated([string]$Name) {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Write-Host "${Name}: refusing to run elevated; start it from a shell that is not elevated."
        exit 1
    }
}

function Get-RepoRoot {
    [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\..\..'))
}

# This worktree's git folder, read from its .git entry without starting git: a folder in the main checkout, or in a
# linked worktree a file holding "gitdir: <path>" (a relative path counts from the worktree's root). Each worktree keeps
# its own verify state there, as gates.ps1 keeps its trees in the git folder.
function Get-GitFolder([string]$Root) {
    $entry = Join-Path $Root '.git'
    if (Test-Path -LiteralPath $entry -PathType Container) {
        return [IO.Path]::GetFullPath($entry)
    }
    if (Test-Path -LiteralPath $entry -PathType Leaf) {
        foreach ($line in [IO.File]::ReadAllLines($entry)) {
            if ($line -match '^gitdir:\s*(.+?)\s*$') {
                $folder = $Matches[1]
                if (-not [IO.Path]::IsPathRooted($folder)) { $folder = Join-Path $Root $folder }
                $folder = [IO.Path]::GetFullPath($folder)
                if (Test-Path -LiteralPath $folder -PathType Container) { return $folder }
                throw "$entry names the git folder $folder, which doesn't exist."
            }
        }
    }
    throw "$Root isn't a git checkout: it has no .git folder or gitdir file."
}

# The folder for the logs and files the verify scripts write, inside this worktree's git folder.
function Get-VerifyFolder([string]$Root) {
    $folder = Join-Path (Get-GitFolder $Root) 'zeroframe-verify'
    New-Item -ItemType Directory -Force $folder | Out-Null
    $folder
}

# A new, unique file name in the verify folder.
function New-VerifyPath([string]$Root, [string]$Prefix, [string]$Extension) {
    Join-Path (Get-VerifyFolder $Root) ('{0}-{1}{2}' -f $Prefix, [guid]::NewGuid().ToString('N'), $Extension)
}

# At most the first or the last -MaxBytes of a file, so a program that writes without end can't flood the caller.
# Opened with every share mode, so a leftover handle can't block the read. A file that is not there when it is opened
# reads as empty, so a caller that waits for a file retries; other I/O errors stay errors.
function Read-LogText([string]$Path, [int]$MaxBytes = 65536, [switch]$Head) {
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    try {
        $stream = [IO.FileStream]::new($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
    }
    catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] {
        return ''
    }
    try {
        $length = $stream.Length
        $count = [int][Math]::Min($length, $MaxBytes)
        if (-not $Head) { [void]$stream.Seek($length - $count, [IO.SeekOrigin]::Begin) }
        $bytes = New-Object byte[] $count
        $read = 0
        while ($read -lt $count) {
            $n = $stream.Read($bytes, $read, $count - $read)
            if ($n -le 0) { break }
            $read += $n
        }
    }
    finally {
        $stream.Dispose()
    }
    $text = [Text.Encoding]::UTF8.GetString($bytes, 0, $read)
    if (-not $Head -and $length -gt $count) {
        # The cut can fall inside a line: start at the next whole one.
        $text = "(the last $count of $length bytes)`n" + $text.Substring($text.IndexOf("`n") + 1)
    }
    $text
}

# Prints the last -MaxBytes of a log, or only its last -Tail lines. Callers stop the job first, so the log no longer grows.
function Write-LogTail([string]$Path, [int]$Tail = 0, [int]$MaxBytes = 65536) {
    $text = Read-LogText $Path -MaxBytes $MaxBytes
    if (-not $text) { return }
    $lines = $text.TrimEnd() -split "`r?`n"
    if ($Tail -gt 0 -and $lines.Count -gt $Tail) { $lines = $lines[($lines.Count - $Tail)..($lines.Count - 1)] }
    $lines | ForEach-Object { Write-Host $_ }
}

# The id (a GUID without dashes) in the file at $Path, waiting up to $WindowMs for one -Accept takes: a file that is
# not there yet, goes away, holds no id, or names an id -Accept refuses (a stale file) is read again every 50 ms.
# Returns the id, or nothing when the window ends; errors other than a missing file or folder stay errors.
function Find-InstanceId([string]$Path, [int]$WindowMs, [scriptblock]$Accept = { $true }) {
    $window = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $parsed = [guid]::Empty
        if ([guid]::TryParseExact((Read-LogText $Path -MaxBytes 64 -Head).Trim(), 'N', [ref]$parsed)) {
            $id = $parsed.ToString('N')
            if (& $Accept $id) { return $id }
        }
        if ($window.ElapsedMilliseconds -ge $WindowMs) { return }
        Start-Sleep -Milliseconds 50
    }
}

# The stop of ui-preview.ps1 -Stop, sent by $Send, and the wait for the supervisor's acknowledgement. The supervisor
# makes its acknowledgement event, named & $AckName <id>, before it writes its id to $InstanceFile, so an id whose event
# exists is the current supervisor's; a stale file from one that died names an event that no longer exists.
# Find-InstanceId looks for such an id for up to $FindMs. The handle that proved the id current is the one kept for the
# wait: once the event is set it stays set while that handle holds it, so a supervisor that finishes and lets go of its
# own handle after the lookup still counts. $Send runs only when an id was found; then the wait lasts up to $AckMs.
# 'acknowledged', 'no-acknowledgement' when the time passed first, or 'no-instance' when no id named an existing event.
function Wait-StopAcknowledgement([string]$InstanceFile, [scriptblock]$AckName, [scriptblock]$Send, [int]$FindMs,
        [int]$AckMs) {
    $found = @{ Closed = $null }
    [void](Find-InstanceId $InstanceFile $FindMs {
        param($Candidate)
        $ack = $null
        if (-not [Threading.EventWaitHandle]::TryOpenExisting((& $AckName $Candidate), [ref]$ack)) { return $false }
        $found.Closed = $ack
        $true
    })
    $closed = $found.Closed
    if (-not $closed) { return 'no-instance' }
    try {
        [void](& $Send)
        if ($closed.WaitOne($AckMs)) { 'acknowledged' } else { 'no-acknowledgement' }
    }
    finally {
        $closed.Dispose()
    }
}

# The last step of a page probe, after its reads: true only when all of the declared length arrived, the budget is not
# spent, no stop came, the server's program still runs, and the page holds the marker. A stop or an ended server during
# the last read wins over the page.
function Confirm-PageReady([byte[]]$Bytes, [int]$Count, [long]$Length, [string]$Marker, [Diagnostics.Stopwatch]$Clock,
        [int]$LimitMs, [Threading.WaitHandle]$StopOn, $Job) {
    if ($Count -ne $Length) { return $false }
    if ($Clock.ElapsedMilliseconds -ge $LimitMs -or $StopOn.WaitOne(0) -or $Job.Wait(0)) { return $false }
    [Text.Encoding]::UTF8.GetString($Bytes, 0, $Count).Contains($Marker)
}

# Reads a page body of $Length bytes from $Stream and ends with Confirm-PageReady. Before each read it gives up as soon
# as $Clock passes $LimitMs, $StopOn is set or $Job's program ended; a body that ends before $Length is cut off.
function Read-PageBody([IO.Stream]$Stream, [long]$Length, [string]$Marker, [Diagnostics.Stopwatch]$Clock, [int]$LimitMs,
        [Threading.WaitHandle]$StopOn, $Job) {
    $buffer = New-Object byte[] $Length
    $read = 0
    while ($read -lt $Length) {
        if ($Clock.ElapsedMilliseconds -ge $LimitMs -or $StopOn.WaitOne(0) -or $Job.Wait(0)) { return $false }
        $n = $Stream.Read($buffer, $read, $Length - $read)
        if ($n -le 0) { return $false }
        $read += $n
    }
    Confirm-PageReady $buffer $read $Length $Marker $Clock $LimitMs $StopOn $Job
}

# True when the URL answers 200 with a complete page of at most 64 KB that holds the marker. The whole probe, response
# included, ends when $Clock passes $LimitMs, and Read-PageBody gives up as soon as $StopOn is set or $Job's program
# ended. Each wait is at most 1 s for the answer and 500 ms per read, so a server that sends a byte now and then can't
# hold it. Only a declared Content-Length tells a whole page from one cut off: the response stream reports a reset or
# an early close as a plain end. So a page without one, over 64 KB, or that stalls or ends before its length is not
# ready. The Vite dev server declares the length of its HTML. $Send sends the request and returns the response; tests
# pass one that returns a scripted response instead.
function Test-PageServes([string]$Url, [string]$Marker, [Diagnostics.Stopwatch]$Clock, [int]$LimitMs,
        [Threading.WaitHandle]$StopOn, $Job, [scriptblock]$Send = { param($Request) $Request.GetResponse() }) {
    $left = $LimitMs - $Clock.ElapsedMilliseconds
    if ($left -le 0) { return $false }
    $request = [Net.WebRequest]::Create($Url)
    $request.Timeout = [int][Math]::Min(1000, $left)
    $request.ReadWriteTimeout = 500
    $request.KeepAlive = $false
    $request.Proxy = $null
    try {
        $response = & $Send $request
        if ([int]$response.StatusCode -ne 200) { return $false }
        $length = $response.ContentLength
        if ($length -lt 0 -or $length -gt 65536) { return $false }
        Read-PageBody $response.GetResponseStream() $length $Marker $Clock $LimitMs $StopOn $Job
    }
    catch [Net.WebException], [IO.IOException] {
        $false
    }
    finally {
        # Abort ends the connection at once, whatever the server still sends.
        $request.Abort()
    }
}

# Text, such as a path, error message or profile name, as part of one line: each control character, line or paragraph
# separator, format character and unpaired surrogate becomes \uXXXX (BMP) or \UXXXXXXXX (supplementary), as
# NvidiaAudit.Printable writes the names in the CLI's output. So the text cannot end the line, add a line, or send the
# terminal a command.
function ConvertTo-PrintableText([string]$Text) {
    if ($null -eq $Text) { return '' }
    $escaped = @([Globalization.UnicodeCategory]::Control, [Globalization.UnicodeCategory]::Format,
        [Globalization.UnicodeCategory]::LineSeparator, [Globalization.UnicodeCategory]::ParagraphSeparator)
    $printable = New-Object Text.StringBuilder
    for ($i = 0; $i -lt $Text.Length; $i++) {
        if ([char]::IsSurrogatePair($Text, $i)) {
            if ($escaped -contains [Globalization.CharUnicodeInfo]::GetUnicodeCategory($Text, $i)) {
                [void]$printable.AppendFormat('\U{0:X8}', [char]::ConvertToUtf32($Text, $i))
            }
            else {
                [void]$printable.Append($Text[$i])
                [void]$printable.Append($Text[$i + 1])
            }
            $i++
        }
        elseif ([char]::IsSurrogate($Text[$i])) {
            [void]$printable.AppendFormat('\u{0:X4}', [int]$Text[$i])
        }
        elseif ($escaped -contains [Globalization.CharUnicodeInfo]::GetUnicodeCategory($Text[$i])) {
            [void]$printable.AppendFormat('\u{0:X4}', [int]$Text[$i])
        }
        else {
            [void]$printable.Append($Text[$i])
        }
    }
    $printable.ToString()
}

# Removes one file a verify script wrote, and says so when it can't. A file already gone is no failure.
function Remove-VerifyFile([string]$Path) {
    if (-not $Path) { return }
    try {
        Remove-Item -LiteralPath $Path -Force -ErrorAction Stop
    }
    catch [Management.Automation.ItemNotFoundException] {
        # Gone already: nothing to remove.
    }
    catch {
        Write-Host "Couldn't remove $(ConvertTo-PrintableText $Path): $(ConvertTo-PrintableText $_.Exception.Message)"
    }
}

# A new folder of one run's own in the verify folder, for a file that the CLI saves there. The CLI writes a new file in the
# same folder first (.zeroframe-<8 hexadecimal digits>.tmp), then puts it at the file's path, so a CLI that the job ends
# between the two leaves that new file in this folder, where Remove-VerifyFolder finds it.
function New-VerifyFolder([string]$Root, [string]$Prefix) {
    $folder = New-VerifyPath $Root $Prefix ''
    [void](New-Item -ItemType Directory -Path $folder)
    $folder
}

# Each new file that the CLI wrote in $Folder and did not put at the path of the file that it saves.
function Get-VerifyStagedFile([string]$Folder) {
    if ($Folder -and (Test-Path -LiteralPath $Folder -PathType Container)) {
        Get-ChildItem -LiteralPath $Folder -File -Force | Where-Object { $_.Name -cmatch '^\.zeroframe-[0-9a-f]{8}\.tmp$' } | ForEach-Object { $_.FullName }
    }
}

# Removes each new file that the CLI left in $Folder (Get-VerifyStagedFile), then the folder, which holds nothing more
# unless the run left another file there. It never removes a file that it does not know, and it says so for each one
# that it cannot remove, as Remove-VerifyFile does.
function Remove-VerifyFolder([string]$Folder) {
    $stagedFiles = @()
    try {
        $stagedFiles = @(Get-VerifyStagedFile $Folder)
    }
    catch {
        Write-Host "Couldn't list $(ConvertTo-PrintableText $Folder): $(ConvertTo-PrintableText $_.Exception.GetBaseException().Message.Trim())"
    }
    foreach ($staged in $stagedFiles) { Remove-VerifyFile $staged }
    if (-not $Folder -or -not (Test-Path -LiteralPath $Folder -PathType Container)) { return }
    try {
        # Not Remove-Item, which asks before it removes a folder that holds files.
        [IO.Directory]::Delete($Folder)
    }
    catch {
        Write-Host "Couldn't remove $(ConvertTo-PrintableText $Folder): $(ConvertTo-PrintableText $_.Exception.GetBaseException().Message.Trim())"
    }
}
