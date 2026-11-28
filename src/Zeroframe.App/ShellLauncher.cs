using System.Runtime.InteropServices;

namespace Zeroframe.App;

/// <summary>
/// Opens links as the signed-in user, not elevated: the desktop's Explorer runs the ShellExecute, so the browser doesn't
/// inherit the app's admin token. Raymond Chen's technique, https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643.
/// Call it on the UI thread; it throws when Explorer isn't running or the shell refuses.
/// </summary>
internal static class ShellLauncher
{
    private const int SwcDesktop = 8;
    private const int SwfoNeedDispatch = 1;
    private const uint SvgioBackground = 0;
    private const int SwShowNormal = 1;

    private static readonly Guid ClsidShellWindows = new("9BA05972-F6A8-11CF-A442-00A0C90A8F39");
    private static readonly Guid SidTopLevelBrowser = new("4C96BE40-915C-11CF-99D3-00AA004AE837");
    private static readonly Guid IidShellBrowser = new("000214E2-0000-0000-C000-000000000046");
    private static readonly Guid IidDispatch = new("00020400-0000-0000-C000-000000000046");

    public static void Open(string url)
    {
        dynamic shell = DesktopShellDispatch();
        shell.ShellExecute(url, "", "", "open", SwShowNormal);
    }

    /// <summary>The Shell.Application object (IShellDispatch2) that lives in Explorer.</summary>
    private static dynamic DesktopShellDispatch()
    {
        if (Type.GetTypeFromCLSID(ClsidShellWindows, throwOnError: true) is not { } type
            || Activator.CreateInstance(type) is not IShellWindows windows)
            throw new InvalidOperationException("Windows has no shell windows object.");
        object location = 0; // VT_I4 CSIDL_DESKTOP
        object? root = null; // VT_EMPTY
        var desktop = windows.FindWindowSW(ref location, ref root, SwcDesktop, out _, SwfoNeedDispatch)
            ?? throw new InvalidOperationException("Explorer isn't running.");

        Guid service = SidTopLevelBrowser, browserId = IidShellBrowser, dispatchId = IidDispatch;
        Marshal.ThrowExceptionForHR(((IServiceProvider)desktop).QueryService(ref service, ref browserId, out var browser));
        Marshal.ThrowExceptionForHR(((IShellBrowser)browser).QueryActiveShellView(out var view));
        Marshal.ThrowExceptionForHR(view.GetItemObject(SvgioBackground, ref dispatchId, out var folderView));
        dynamic folder = folderView; // IShellFolderViewDual
        return folder.Application;
    }

    // The underscored members hold the vtable slots before the one that's called.

    [ComImport, Guid("85CB6900-4D95-11CF-960C-0080C7F4EE85"), InterfaceType(ComInterfaceType.InterfaceIsDual)]
    private interface IShellWindows
    {
        void _get_Count(); void _Item(); void _NewEnum(); void _Register(); void _RegisterPending();
        void _Revoke(); void _OnNavigate(); void _OnActivated();
        [return: MarshalAs(UnmanagedType.IDispatch)]
        object? FindWindowSW([In, MarshalAs(UnmanagedType.Struct)] ref object pvarloc,
            [In, MarshalAs(UnmanagedType.Struct)] ref object? pvarlocRoot, int swClass, out int pHWND, int swfwOptions);
    }

    [ComImport, Guid("6D5140C1-7436-11CE-8034-00AA006009FA"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IServiceProvider
    {
        [PreserveSig]
        int QueryService(ref Guid guidService, ref Guid riid, [MarshalAs(UnmanagedType.IUnknown)] out object ppvObject);
    }

    [ComImport, Guid("000214E2-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellBrowser
    {
        void _GetWindow(); void _ContextSensitiveHelp(); void _InsertMenusSB(); void _SetMenuSB();
        void _RemoveMenusSB(); void _SetStatusTextSB(); void _EnableModelessSB(); void _TranslateAcceleratorSB();
        void _BrowseObject(); void _GetViewStateStream(); void _GetControlWindow(); void _SendControlMsg();
        [PreserveSig] int QueryActiveShellView(out IShellView ppshv);
    }

    [ComImport, Guid("000214E3-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellView
    {
        void _GetWindow(); void _ContextSensitiveHelp(); void _TranslateAccelerator(); void _EnableModeless();
        void _UIActivate(); void _Refresh(); void _CreateViewWindow(); void _DestroyViewWindow();
        void _GetCurrentInfo(); void _AddPropertySheetPages(); void _SaveViewState(); void _SelectItem();
        [PreserveSig] int GetItemObject(uint uItem, ref Guid riid, [MarshalAs(UnmanagedType.IUnknown)] out object ppv);
    }
}
