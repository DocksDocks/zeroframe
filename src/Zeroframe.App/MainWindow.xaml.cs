using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using Microsoft.Win32;
using Zeroframe.Core.Storage;
using Zeroframe.Host;
using Zeroframe.Host.Contract;

namespace Zeroframe.App;

/// <summary>
/// The UI in a WebView2, over one <see cref="RpcDispatcher"/>. Messages from the UI's origin go to the dispatcher, and its
/// replies and events go back as web messages; the page can't navigate elsewhere, open windows, launch other apps,
/// download or get permissions. When WebView2 is missing or fails, a plain panel says so and offers to try again.
/// </summary>
public partial class MainWindow : Window
{
    private const string RuntimeDownload = "https://developer.microsoft.com/microsoft-edge/webview2/consumer/";
    private const string RuntimeMissing = "Zeroframe needs the Microsoft Edge WebView2 Runtime.";
    private const string NotLoaded = "Zeroframe's window didn't load.";
    private const string WindowNotStarted = "Zeroframe's window couldn't start.";
    private const string NotStarted = "Zeroframe couldn't start.";
    private const string WmiTimeout =
        "Windows didn't answer Zeroframe's questions about this PC (WMI) within a minute. Try again; if it keeps happening, restart Windows.";
    private const string PersonalizeKey = @"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    /// <summary>
    /// Where a runtime installed for all users keeps its version (pv), on 64-bit Windows and then 32-bit, per Microsoft's
    /// "Distribute your app and the WebView2 Runtime".
    /// </summary>
    private static readonly string[] MachineRuntimeKeys =
    [
        @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        @"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    ];
    /// <summary>Elevated, only a runtime installed for all users counts (see <see cref="RuntimeVersion"/>).</summary>
    private static readonly string RuntimeDetail = (Environment.IsPrivilegedProcess
            ? "Install it for all users: run its installer as administrator, then try again."
            : "Install it, then try again.")
        + " The command-line tool, zeroframe, works without it.";
    private static readonly TimeSpan ServicesWait = TimeSpan.FromSeconds(60);
    /// <summary>WebView2 repeats an unresponsive report every few seconds while the page stays hung; this many is about a minute.</summary>
    private const int UnresponsiveReports = 4;

    // ui/src/index.css's --background (light and dark) and light --foreground, so nothing flashes before the page paints.
    private static readonly Color LightPage = Color.FromRgb(0xFA, 0xF9, 0xF5);
    private static readonly Color DarkPage = Color.FromRgb(0x26, 0x26, 0x24);
    private static readonly Color LightInk = Color.FromRgb(0x14, 0x14, 0x13);
    private static readonly SolidColorBrush LightPageBrush = FrozenBrush(LightPage);
    private static readonly SolidColorBrush DarkPageBrush = FrozenBrush(DarkPage);
    private static readonly SolidColorBrush LightInkBrush = FrozenBrush(LightInk);

    /// <summary>
    /// The account WebView2's processes run as. They never run elevated: for an elevated app, WebView2 starts them through
    /// Explorer, as the user signed in to this session, who needn't be the account Zeroframe was elevated with.
    /// </summary>
    private static readonly SecurityIdentifier BrowserUser = SessionUser();

    /// <summary>
    /// Per user, and never shared with another process. Elevated, it's in Zeroframe's admin-locked data folder, writable
    /// inside by <see cref="BrowserUser"/> only: in %LOCALAPPDATA%, Zeroframe's own admin writes to it (creating it) could
    /// be sent elsewhere through a link.
    /// </summary>
    private static readonly string UserDataFolder = Environment.IsPrivilegedProcess
        ? Path.Combine(SecureDirectory.DefaultDataDirectory, "WebView2", BrowserUser.Value)
        : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Zeroframe", "WebView2");

    private readonly UiSource _source;
    private readonly ChangeWatch _changes = new();
    /// <summary>Cancelled when the window closes, aborting in-flight read-only RPCs without ever cancelling active mutations.</summary>
    private readonly CancellationTokenSource _closing = new();
    /// <summary>Windows' shutdown screen has this window's reason while a change runs.</summary>
    private bool _blockingShutdown;
    /// <summary>After a page loads, checks that the UI started: a missing or blocked script leaves it blank.</summary>
    private readonly DispatcherTimer _startCheck = new() { Interval = TimeSpan.FromSeconds(15) };
    /// <summary>Counts navigations, so a start check that outlived its page is dropped.</summary>
    private int _loads;
    /// <summary>Unresponsive reports in a row.</summary>
    private int _unresponsive;
    /// <summary>This PC's services, read off the UI thread while WebView2 starts: WMI can take seconds.</summary>
    private Task<HostServices>? _services;
    /// <summary>Made once the services are read, before the page loads.</summary>
    private RpcDispatcher? _rpc;
    private WebView2? _web;
    /// <summary>The ready WebView's core; null while there's none, so late replies and events are dropped.</summary>
    private CoreWebView2? _core;
    private bool _dark;
#if DEBUG
    private readonly SmokeRun? _smoke;
#endif

    internal MainWindow(UiSource source)
    {
        InitializeComponent();
        // CenterScreen doesn't clamp: on a work area smaller than the default size, the title bar would open off screen.
        var area = SystemParameters.WorkArea;
        MinWidth = Math.Min(MinWidth, area.Width);
        MinHeight = Math.Min(MinHeight, area.Height);
        Width = Math.Min(Width, area.Width);
        Height = Math.Min(Height, area.Height);
        _source = source;
        _startCheck.Tick += OnStartCheck;
        SourceInitialized += (_, _) => ApplyTheme();
        Loaded += OnLoaded;
        SystemEvents.UserPreferenceChanged += OnUserPreferenceChanged;
    }

#if DEBUG
    /// <summary>With <paramref name="smoke"/>, runs it and exits with its result.</summary>
    internal MainWindow(UiSource source, SmokeRun? smoke) : this(source)
    {
        _smoke = smoke;
    }
#endif

    /// <summary>A change is under way; App holds off the end of the Windows session meanwhile.</summary>
    internal bool Changing => _changes.Busy;

    /// <summary>Stays open while a change runs: closing ends the process, which would cut the run off between journal writes.</summary>
    protected override void OnClosing(CancelEventArgs e)
    {
        if (_changes.Busy)
        {
            e.Cancel = true;
            MessageBox.Show(this, "Zeroframe is still making changes. Close it when they finish.", "Zeroframe",
                MessageBoxButton.OK, MessageBoxImage.Information);
        }
        base.OnClosing(e);
    }

    protected override void OnClosed(EventArgs e)
    {
        _closing.Cancel();
        SystemEvents.UserPreferenceChanged -= OnUserPreferenceChanged;
        _startCheck.Stop();
        _core = null;
        if (_web is { } web)
        {
            _web = null;
            Release(web);
        }
        base.OnClosed(e);
    }

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
#if DEBUG
        if (_smoke is not null)
            _ = FinishSmokeAsync(_smoke);
#endif
        await BuildAsync();
    }

#if DEBUG
    private async Task FinishSmokeAsync(SmokeRun smoke) => Application.Current.Shutdown(await smoke.RunAsync(() => _core));
#endif

    private void OnGetRuntime(object sender, RoutedEventArgs e) => OpenInBrowser(RuntimeDownload);

    private async void OnTryAgain(object sender, RoutedEventArgs e) => await BuildAsync();

    /// <summary>
    /// Checks for the runtime, then builds a WebView and loads the UI once this PC's services are read; any failure shows
    /// the error panel instead.
    /// </summary>
    private async Task BuildAsync()
    {
        ErrorPanel.Visibility = Visibility.Collapsed;
        StartingText.Visibility = Visibility.Visible;
        if (RuntimeVersion() is not { } version)
        {
            AppLog.Write(Environment.IsPrivilegedProcess
                ? "No WebView2 Runtime is installed for all users; elevated, Zeroframe doesn't use one installed for this user only."
                : "The WebView2 Runtime isn't installed.");
            ShowError(RuntimeMissing, RuntimeDetail, offerRuntime: true);
            return;
        }
        AppLog.Write($"WebView2 Runtime {version}; UI: {_source}.");
        if (_source.StartFile is { } startFile && !File.Exists(startFile))
        {
            AppLog.Write($"{startFile} is missing.");
            ShowError(NotLoaded, _source.Missing, offerRuntime: false);
            return;
        }
        // A read that failed is tried again; one that worked, or is under way, is kept.
        if (_services is null or { IsFaulted: true })
            _services = Task.Run(ReadServices);
        var services = _services;
        var clock = Stopwatch.StartNew();

        // Hidden until the first page has loaded; the background color only applies when set before initialization.
        var web = new WebView2 { Visibility = Visibility.Hidden, AllowExternalDrop = false, DefaultBackgroundColor = ToDrawing(Page) };
        WebHost.Children.Add(web);
        _web = web;
        // What the panel says if the next step fails.
        var failure = WindowNotStarted;
        try
        {
            if (Environment.IsPrivilegedProcess)
            {
                // Each level, top down: Ensure keeps a folder only administrators can change and moves aside a link or a
                // folder anyone else made. WebView2 writes the profile itself, as BrowserUser; nothing elevated reads it.
                SecureDirectory.Ensure(SecureDirectory.DefaultDataDirectory);
                SecureDirectory.Ensure(Path.GetDirectoryName(UserDataFolder)!);
                SecureDirectory.Ensure(UserDataFolder, writer: BrowserUser);
                AppLog.Write($"WebView2 profile: {UserDataFolder}, writable inside by {BrowserUser}.");
            }
#if DEBUG
            if (_smoke is not null)
                AppLog.Write("Smoke: creating the WebView2 environment.");
#endif
            var environment = await CoreWebView2Environment.CreateAsync(null, UserDataFolder,
                new CoreWebView2EnvironmentOptions { ExclusiveUserDataFolderAccess = true });
#if DEBUG
            if (_smoke is not null)
                AppLog.Write("Smoke: initializing the WebView2 control.");
#endif
            await web.EnsureCoreWebView2Async(environment);
            AppLog.Write($"WebView2 started in {clock.Elapsed.TotalSeconds:0.0} s.");
            var core = web.CoreWebView2;
            Harden(core);
            core.NavigationStarting += OnNavigationStarting;
            core.FrameNavigationStarting += (_, args) => args.Cancel = true;
            core.NavigationCompleted += OnNavigationCompleted;
            core.NewWindowRequested += OnNewWindowRequested;
            core.LaunchingExternalUriScheme += (_, args) => args.Cancel = true;
            core.PermissionRequested += (_, args) =>
            {
                args.State = CoreWebView2PermissionState.Deny;
                args.Handled = true;
            };
            core.DownloadStarting += (_, args) =>
            {
                args.Cancel = true;
                args.Handled = true;
            };
            core.ProcessFailed += OnProcessFailed;
            core.WebMessageReceived += OnWebMessageReceived;
            if (_source.Folder is { } folder)
                core.SetVirtualHostNameToFolderMapping(AppOrigin.HostName, folder, CoreWebView2HostResourceAccessKind.DenyCors);
#if DEBUG
            if (_smoke is not null)
                await core.AddScriptToExecuteOnDocumentCreatedAsync(SmokeRun.ListenerScript);
#endif
            failure = NotStarted;
            // WMI has no timeout of its own; a read still going is kept, so Try again waits on it some more.
            _rpc ??= new RpcDispatcher(await services.WaitAsync(ServicesWait), new WebViewEvents(this),
                readTiming: SmokeReadTiming, observer: new RpcObserver
                {
                    OnRequestStart = info => RunOnUi(() =>
                    {
                        if (_changes.Started(info.Name))
                            UpdateShutdownBlock();
                    }),
                    OnRequestEnd = (info, result, _) => RunOnUi(() =>
                    {
                        if (ChangeWatch.IsChange(info.Name))
                        {
                            _changes.Answered(result is ApplyStarted started ? started.BatchId : null);
                            UpdateShutdownBlock();
                        }
                    }),
                    OnEvent = (_, payload) =>
                    {
                        if (payload is ApplyFinished finished)
                            Dispatcher.InvokeAsync(() =>
                            {
                                _changes.Finished(finished.BatchId);
                                UpdateShutdownBlock();
                            }, DispatcherPriority.Normal);
                    },
                });
            if (_web != web)
                return;
            _core = core;
            core.Navigate(_source.Start.AbsoluteUri);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            // Window closed or rebuilt in the meantime: nothing to show.
            if (_web != web)
                return;
            AppLog.Write(failure == NotStarted ? $"Zeroframe couldn't read this PC: {e}" : $"WebView2 didn't start: {e}");
            if (e is WebView2RuntimeNotFoundException)
                ShowError(RuntimeMissing, RuntimeDetail, offerRuntime: true);
            else
                ShowError(failure, failure == NotStarted && e is TimeoutException ? WmiTimeout : e.Message, offerRuntime: false);
        }
    }

    private Action<string>? SmokeReadTiming
    {
        get
        {
#if DEBUG
            if (_smoke is not null)
                return AppLog.Write;
#endif
            return null;
        }
    }

    private HostServices ReadServices()
    {
        var clock = Stopwatch.StartNew();
        var services = HostServices.Create(changeLogUnavailable: static _ => AppLog.Write("Change log unavailable; undo history is separate."),
            readTiming: SmokeReadTiming);
        AppLog.Write($"Read this PC in {clock.Elapsed.TotalSeconds:0.0} s.");
        return services;
    }

    /// <summary>
    /// The runtime's version, or null when it's missing. Elevated, only a runtime installed for all users counts: one
    /// installed for this user alone lives in a folder any of this user's programs can change.
    /// </summary>
    private static string? RuntimeVersion()
    {
        if (Environment.IsPrivilegedProcess
            && !MachineRuntimeKeys.Any(key => Registry.GetValue(key, "pv", null) is string pv && pv.Length > 0 && pv != "0.0.0.0"))
            return null;
        try
        {
            return CoreWebView2Environment.GetAvailableBrowserVersionString(null);
        }
        catch (WebView2RuntimeNotFoundException)
        {
            return null;
        }
    }

    /// <summary>The user signed in to this session, or this process's own account when Windows doesn't say.</summary>
    private static SecurityIdentifier SessionUser()
    {
        if (NativeMethods.SessionUserName() is { } account)
        {
            try
            {
                return (SecurityIdentifier)new NTAccount(account).Translate(typeof(SecurityIdentifier));
            }
            catch (IdentityNotMappedException)
            {
            }
        }
        using var identity = WindowsIdentity.GetCurrent();
        return identity.User!;
    }

    /// <summary>
    /// No browser chrome, autofill, host objects, script dialogs or SmartScreen lookups. DevTools, the default context menu
    /// and browser keys (F5, F12, Ctrl+F) stay on in Debug builds only.
    /// </summary>
    private static void Harden(CoreWebView2 core)
    {
        var settings = core.Settings;
#if !DEBUG
        settings.AreDevToolsEnabled = false;
        settings.AreDefaultContextMenusEnabled = false;
        settings.AreBrowserAcceleratorKeysEnabled = false;
#endif
        settings.IsStatusBarEnabled = false;
        settings.IsZoomControlEnabled = false;
        settings.IsPinchZoomEnabled = false;
        settings.IsSwipeNavigationEnabled = false;
        settings.IsGeneralAutofillEnabled = false;
        settings.IsPasswordAutosaveEnabled = false;
        settings.AreHostObjectsAllowed = false;
        settings.AreDefaultScriptDialogsEnabled = false;
        settings.IsBuiltInErrorPageEnabled = false;
        settings.IsReputationCheckingRequired = false;
        settings.IsWebMessageEnabled = true;
        settings.IsScriptEnabled = true;
        // The UI follows Windows' theme through prefers-color-scheme.
        core.Profile.PreferredColorScheme = CoreWebView2PreferredColorScheme.Auto;
    }

    /// <summary>Shows the error panel over the WebView and releases it; Try again builds a new one.</summary>
    private void ShowError(string title, string detail, bool offerRuntime)
    {
#if DEBUG
        _smoke?.Problem($"The error panel showed: {title} {detail}");
#endif
        _startCheck.Stop();
        StartingText.Visibility = Visibility.Collapsed;
        ErrorTitle.Text = title;
        ErrorDetail.Text = detail;
        GetRuntimeButton.Visibility = offerRuntime ? Visibility.Visible : Visibility.Collapsed;
        ErrorPanel.Visibility = Visibility.Visible;
        if (_web is not { } web)
            return;
        web.Visibility = Visibility.Collapsed;
        _core = null;
        _web = null;
        // Disposed after the WebView2 event that may have called this returns.
        _ = Dispatcher.InvokeAsync(() => Release(web));
    }

    private void Release(WebView2 web)
    {
        WebHost.Children.Remove(web);
        web.Dispose();
    }

    private async void OnWebMessageReceived(object? sender, CoreWebView2WebMessageReceivedEventArgs e)
    {
        try
        {
            if (_rpc is not { } rpc || !AppOrigin.IsTrusted(_source.Start, e.Source))
                return;
            _unresponsive = 0;
            var core = _core;
            // Always the JSON: TryGetWebMessageAsString throws for the objects the UI posts.
            var request = e.WebMessageAsJson;
#if DEBUG
            if (_smoke is not null && _smoke.TakeReport(request))
                return;
#endif
            var reply = await rpc.HandleAsync(request, _closing.Token);
#if DEBUG
            _smoke?.Answered(request, reply);
#endif
            Post(core, reply);
        }
        catch (Exception ex) when (ex is not OutOfMemoryException)
        {
            AppLog.Write($"Unhandled error while handling a web message: {ex}");
        }
    }

    private void RunOnUi(Action action)
    {
        if (Dispatcher.CheckAccess())
            action();
        else
            _ = Dispatcher.InvokeAsync(action, DispatcherPriority.Normal);
    }

    /// <summary>Posts to the page, on the UI thread; dropped when <paramref name="core"/> is gone or no longer shows the UI.</summary>
    private void Post(CoreWebView2? core, string json)
    {
        if (core is null || core != _core)
            return;
        try
        {
            if (AppOrigin.IsTrusted(_source.Start, core.Source))
                core.PostWebMessageAsJson(json);
        }
        catch (Exception e) when (e is InvalidOperationException or COMException)
        {
            AppLog.Write($"A message to the page was dropped: {e.Message}");
        }
    }

    /// <summary>An event from the dispatcher, forwarded to the page on the UI thread.</summary>
    private void Deliver(string eventJson) => Post(_core, eventJson);

    /// <summary>
    /// While a change runs, Windows' "apps are preventing shutdown" screen says why; App.OnSessionEnding does the
    /// holding. Called after anything that may change <see cref="_changes"/>.
    /// </summary>
    private void UpdateShutdownBlock()
    {
        if (_changes.Busy == _blockingShutdown)
            return;
        _blockingShutdown = _changes.Busy;
        var window = new WindowInteropHelper(this).Handle;
        _ = _blockingShutdown
            ? NativeMethods.ShutdownBlockReasonCreate(window, "Zeroframe is making changes")
            : NativeMethods.ShutdownBlockReasonDestroy(window);
    }

    private void OnNavigationStarting(object? sender, CoreWebView2NavigationStartingEventArgs e)
    {
        if (AppOrigin.IsTrusted(_source.Start, e.Uri))
        {
            _startCheck.Stop();
            _loads++;
            return;
        }
        e.Cancel = true;
        AppLog.Write($"Blocked a navigation to {e.Uri}.");
        if (e.IsUserInitiated)
            OpenLink(e.Uri);
    }

    private void OnNavigationCompleted(object? sender, CoreWebView2NavigationCompletedEventArgs e)
    {
        if (e.IsSuccess)
        {
            _unresponsive = 0;
            StartingText.Visibility = Visibility.Collapsed;
            if (_web is { } web)
                web.Visibility = Visibility.Visible;
            _startCheck.Stop();
            _startCheck.Start();
            return;
        }
        // A navigation the guard above cancelled: the page stays.
        if (e.WebErrorStatus == CoreWebView2WebErrorStatus.OperationCanceled)
            return;
        AppLog.Write($"The UI didn't load from {_source}: {e.WebErrorStatus}, HTTP {e.HttpStatusCode}.");
        ShowError(NotLoaded, _source.Missing, offerRuntime: false);
    }

    /// <summary>The page loaded a while ago: shows the error panel if React never rendered into #root.</summary>
    private async void OnStartCheck(object? sender, EventArgs e)
    {
        _startCheck.Stop();
        if (_core is not { } core)
            return;
        var load = _loads;
        string children;
        try
        {
            children = await core.ExecuteScriptAsync("document.getElementById('root')?.childElementCount ?? 0");
        }
        catch (Exception failure) when (failure is InvalidOperationException or COMException)
        {
            AppLog.Write($"Couldn't check that the UI started: {failure.Message}");
            return;
        }
        if (core != _core || load != _loads)
            return;
        if (children != "0")
        {
#if !DEBUG
            // The hosted startup check launches the real Release package. Report only its PID, not machine or user data.
            if (int.TryParse(children, out var count) && count > 0)
                AppLog.Write($"Packaged UI ready (process {Environment.ProcessId}).");
#endif
            return;
        }
        AppLog.Write($"The UI didn't start from {_source}: its page loaded, but nothing showed within {_startCheck.Interval.TotalSeconds:0} s.");
        ShowError(NotLoaded, _source.Missing, offerRuntime: false);
    }

    /// <summary>
    /// No popups. A link to one of the UI's own routes (a Ctrl+click or middle-click in the sidebar) opens that route
    /// here; other links go to the browser.
    /// </summary>
    private void OnNewWindowRequested(object? sender, CoreWebView2NewWindowRequestedEventArgs e)
    {
        e.Handled = true;
        if (!AppOrigin.IsTrusted(_source.Start, e.Uri))
        {
            OpenLink(e.Uri);
            return;
        }
        var route = new Uri(e.Uri).Fragment;
        var core = _core;
        if (route.Length > 1)
            _ = Dispatcher.InvokeAsync(() => ShowRoute(core, route));
    }

    /// <summary>Sets the page's hash route; serialized as JSON, the route stays a string literal.</summary>
    private async void ShowRoute(CoreWebView2? core, string route)
    {
        if (core is null || core != _core)
            return;
        try
        {
            await core.ExecuteScriptAsync($"location.hash = {JsonSerializer.Serialize(route)}");
        }
        catch (Exception e) when (e is InvalidOperationException or COMException)
        {
            AppLog.Write($"Couldn't show {route}: {e.Message}");
        }
    }

    private void OnProcessFailed(object? sender, CoreWebView2ProcessFailedEventArgs e)
    {
        AppLog.Write($"WebView2 process failure: {e.ProcessFailedKind}, {e.Reason}, exit code {e.ExitCode}.");
        if (e.ProcessFailedKind == CoreWebView2ProcessFailedKind.RenderProcessExited)
        {
            var core = _core;
            _ = Dispatcher.InvokeAsync(() => Reload(core));
        }
        else if (e.ProcessFailedKind == CoreWebView2ProcessFailedKind.RenderProcessUnresponsive)
        {
            // A busy PC stalls the page too, often while a change runs: reload only once it stays hung, and never during a
            // change, since the reloaded page loses the run.
            if (++_unresponsive >= UnresponsiveReports && !_changes.Busy)
            {
                _unresponsive = 0;
                var core = _core;
                _ = Dispatcher.InvokeAsync(() => Reload(core));
            }
        }
        else if (e.ProcessFailedKind == CoreWebView2ProcessFailedKind.BrowserProcessExited)
        {
            // The WebView is closed for good; Try again builds a new one.
            ShowError("Zeroframe's window stopped working.", "Its WebView2 browser process exited.", offerRuntime: false);
        }
    }

    private void Reload(CoreWebView2? core)
    {
        if (core is null || core != _core)
            return;
        try
        {
            core.Reload();
        }
        catch (Exception e) when (e is InvalidOperationException or COMException)
        {
            AppLog.Write($"Couldn't reload the page: {e.Message}");
        }
    }

    /// <summary>Opens an http or https link in the browser, after the WebView2 event that asked for it returns.</summary>
    private void OpenLink(string uri)
    {
        if (Uri.TryCreate(uri, UriKind.Absolute, out var link) && (link.Scheme == Uri.UriSchemeHttps || link.Scheme == Uri.UriSchemeHttp))
            _ = Dispatcher.InvokeAsync(() => OpenInBrowser(link.AbsoluteUri));
    }

    /// <summary>Opens a URL unelevated; when that fails, copies it to the clipboard instead.</summary>
    private void OpenInBrowser(string url)
    {
        try
        {
            ShellLauncher.Open(url);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            AppLog.Write($"Couldn't open {url}: {e.Message}");
            var message = TryCopy(url) ? "Couldn't open the link. It's copied to the clipboard." : $"Couldn't open the link: {url}";
            MessageBox.Show(this, message, "Zeroframe", MessageBoxButton.OK, MessageBoxImage.Warning);
        }
    }

    private static bool TryCopy(string text)
    {
        try
        {
            Clipboard.SetText(text);
            return true;
        }
        catch (ExternalException)
        {
            return false;
        }
    }

    private Color Page => _dark ? DarkPage : LightPage;

    private static SolidColorBrush FrozenBrush(Color color)
    {
        var brush = new SolidColorBrush(color);
        brush.Freeze();
        return brush;
    }

    /// <summary>Follows Windows' app theme: the title bar, the window behind the WebView and the WebView's own background.</summary>
    private void ApplyTheme()
    {
        _dark = Registry.GetValue(PersonalizeKey, "AppsUseLightTheme", 1) is 0;
        var dark = _dark ? 1 : 0;
        _ = NativeMethods.DwmSetWindowAttribute(new WindowInteropHelper(this).Handle, NativeMethods.DwmwaUseImmersiveDarkMode, dark, sizeof(int));
        Background = _dark ? DarkPageBrush : LightPageBrush;
        Foreground = _dark ? LightPageBrush : LightInkBrush;
        if (_web is { } web)
            web.DefaultBackgroundColor = ToDrawing(Page);
    }

    private void OnUserPreferenceChanged(object sender, UserPreferenceChangedEventArgs e)
    {
        if (e.Category == UserPreferenceCategory.General)
            _ = Dispatcher.InvokeAsync(ApplyTheme);
    }

    private static System.Drawing.Color ToDrawing(Color color) => System.Drawing.Color.FromArgb(255, color.R, color.G, color.B);

    /// <summary>
    /// Pushes the dispatcher's events from the thread pool to the page. One priority for all keeps them in the order they
    /// were published; once the WebView is gone they're dropped.
    /// </summary>
    private sealed class WebViewEvents(MainWindow window) : IHostEvents
    {
        public void Publish(string json) => _ = window.Dispatcher.InvokeAsync(() => window.Deliver(json), DispatcherPriority.Normal);
    }
}
