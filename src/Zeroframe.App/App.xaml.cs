using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Threading;

namespace Zeroframe.App;

/// <summary>
/// One Zeroframe window per session, with every failure logged. Debug builds take "--dist" (load the repository's
/// ui/dist instead of the dev server) and "--smoke" (see SmokeRun).
/// </summary>
public partial class App : Application
{
    private const string InstanceName = @"Local\Zeroframe.App";
    /// <summary>Set by a second launch, so the open window comes forward.</summary>
    private const string ShowName = @"Local\Zeroframe.App.Show";

    private Mutex? _instance;
    private EventWaitHandle? _show;
    private RegisteredWaitHandle? _showWait;
#if DEBUG
    /// <summary>A smoke run ends with exit code 1 on a failure instead of showing a message.</summary>
    private SmokeRun? _smoke;
#endif

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);
        DispatcherUnhandledException += OnDispatcherUnhandledException;
        TaskScheduler.UnobservedTaskException += (_, failure) =>
        {
            AppLog.Write($"Unobserved task exception: {failure.Exception}");
            failure.SetObserved();
        };
        AppDomain.CurrentDomain.UnhandledException += (_, failure) => AppLog.Write($"Unhandled exception: {failure.ExceptionObject}");
        AppLog.Write($"Starting: elevated {Environment.IsPrivilegedProcess}, .NET {Environment.Version}, arguments \"{string.Join(' ', e.Args)}\".");

#if DEBUG
        var flags = new HashSet<string>(e.Args, StringComparer.OrdinalIgnoreCase);
        var source = flags.Contains("--dist") ? UiSource.RepoDist() : UiSource.DevServer();
        if (flags.Contains("--smoke"))
            _smoke = SmokeRun.Start(source);
        // Any program on this PC can listen on the dev server's port, and whatever page it serves gets the admin methods.
        if (Environment.IsPrivilegedProcess && !flags.Contains("--dist"))
        {
            AppLog.Write("Elevated without --dist; refusing the dev server.");
            Quit("A Debug build running as administrator loads only the built UI: build it with bun run --cwd ui build, then start the app with --dist.",
                MessageBoxImage.Information);
            return;
        }
#else
        var source = UiSource.Packaged();
#endif

        if (!ClaimInstance())
        {
            if (AnotherInstanceRuns())
            {
                if (ShowOtherInstance())
                {
                    AppLog.Write("Another Zeroframe window is open; brought it forward and exiting.");
                    Shutdown();
                    return;
                }
                AppLog.Write("Another Zeroframe window is open; exiting.");
                Quit("Zeroframe is already open.", MessageBoxImage.Information);
                return;
            }
            AppLog.Write("Another program holds Zeroframe's instance name, but no other Zeroframe runs here; starting without it.");
        }
        ListenForShow();

        try
        {
#if DEBUG
            var window = new MainWindow(source, _smoke);
#else
            var window = new MainWindow(source);
#endif
            MainWindow = window;
            window.Show();
        }
        catch (Exception failure) when (failure is not OutOfMemoryException)
        {
            AppLog.Write($"The window didn't open: {failure}");
            Quit($"Zeroframe couldn't open its window: {failure.Message}", MessageBoxImage.Error);
        }
    }

    /// <summary>Holds off a sign-out, restart or shutdown while a change runs: ending now would cut it off between journal writes.</summary>
    protected override void OnSessionEnding(SessionEndingCancelEventArgs e)
    {
        if (MainWindow is MainWindow { Changing: true })
        {
            e.Cancel = true;
            AppLog.Write($"Windows asked to end the session ({e.ReasonSessionEnding}) while changes were running; refused.");
        }
        base.OnSessionEnding(e);
    }

    protected override void OnExit(ExitEventArgs e)
    {
#if DEBUG
        // Closed early, by hand or by a failure: the run still leaves its smoke.log, and fails.
        if (_smoke is { Finished: false } smoke)
        {
            smoke.Stop("Zeroframe exited before the run finished.");
            e.ApplicationExitCode = 1;
        }
#endif
        _showWait?.Unregister(null);
        _show?.Dispose();
        _instance?.ReleaseMutex();
        _instance?.Dispose();
        AppLog.Write($"Exiting with code {e.ApplicationExitCode}.");
        base.OnExit(e);
    }

    /// <summary>
    /// Takes the session's Zeroframe mutex. False when another process has the name: a Zeroframe, maybe at another
    /// privilege level with an ACL this one can't open, or any other program, which can create it first.
    /// </summary>
    private bool ClaimInstance()
    {
        try
        {
            var mutex = new Mutex(initiallyOwned: true, InstanceName, out var createdNew);
            if (createdNew)
            {
                _instance = mutex;
                return true;
            }
            mutex.Dispose();
            return false;
        }
        catch (Exception e) when (e is UnauthorizedAccessException or WaitHandleCannotBeOpenedException)
        {
            return false;
        }
    }

    /// <summary>
    /// Another Zeroframe.App in this session, wherever it was started from: copies in two folders still share the
    /// WebView2 profile, which only one of them can open.
    /// </summary>
    private static bool AnotherInstanceRuns()
    {
        using var self = Process.GetCurrentProcess();
        foreach (var process in Process.GetProcessesByName(self.ProcessName))
        {
            using (process)
            {
                try
                {
                    if (process.Id != self.Id && process.SessionId == self.SessionId)
                        return true;
                }
                catch (InvalidOperationException)
                {
                    // Exited since the list was taken.
                }
            }
        }
        return false;
    }

    /// <summary>Asks the open window to come forward; false when its signal can't be reached.</summary>
    private static bool ShowOtherInstance()
    {
        try
        {
            if (!EventWaitHandle.TryOpenExisting(ShowName, out var show))
                return false;
            using (show)
            {
                // This launch may take the foreground; the open window may not, unless this lets it.
                _ = NativeMethods.AllowSetForegroundWindow(NativeMethods.AsfwAny);
                show.Set();
            }
            return true;
        }
        catch (Exception e) when (e is UnauthorizedAccessException or IOException)
        {
            return false;
        }
    }

    /// <summary>Brings the window forward each time a second launch sets <see cref="ShowName"/>.</summary>
    private void ListenForShow()
    {
        try
        {
            _show = new EventWaitHandle(false, EventResetMode.AutoReset, ShowName);
            _showWait = ThreadPool.RegisterWaitForSingleObject(_show, (_, _) => Dispatcher.InvokeAsync(ShowWindow), null,
                Timeout.Infinite, executeOnlyOnce: false);
        }
        catch (Exception e) when (e is UnauthorizedAccessException or WaitHandleCannotBeOpenedException or IOException)
        {
            AppLog.Write($"A second launch can't bring this window forward: {e.Message}");
        }
    }

    private void ShowWindow()
    {
        if (MainWindow is not { } window)
            return;
        if (window.WindowState == WindowState.Minimized)
            window.WindowState = WindowState.Normal;
        window.Activate();
    }

    /// <summary>Says why Zeroframe can't go on, or ends the smoke run with it, and exits with code 1.</summary>
    private void Quit(string message, MessageBoxImage image)
    {
#if DEBUG
        if (_smoke is not null)
        {
            _smoke.Stop(message);
            Shutdown(1);
            return;
        }
#endif
        MessageBox.Show(message, "Zeroframe", MessageBoxButton.OK, image);
        Shutdown(1);
    }

    /// <summary>Logs the failure and says so; the app keeps running once its window is up, and exits otherwise.</summary>
    private void OnDispatcherUnhandledException(object sender, DispatcherUnhandledExceptionEventArgs e)
    {
        AppLog.Write($"Unhandled exception on the UI thread: {e.Exception}");
        e.Handled = true;
        var details = $"{Environment.NewLine}{Environment.NewLine}The details are in {AppLog.FilePath}.";
#if DEBUG
        if (_smoke is not null)
        {
            Quit($"Unhandled exception: {e.Exception.Message}", MessageBoxImage.Error);
            return;
        }
#endif
        if (MainWindow is not { IsLoaded: true })
        {
            Quit($"Zeroframe couldn't start: {e.Exception.Message}{details}", MessageBoxImage.Error);
            return;
        }
        MessageBox.Show($"Something went wrong: {e.Exception.Message}{details} Zeroframe keeps running.",
            "Zeroframe", MessageBoxButton.OK, MessageBoxImage.Error);
    }
}
