using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace Zeroframe.Core.Platform.Windows;

internal static partial class NativeMethods
{
    // powrprof: functions return the Win32 error code directly (0 = success). RootPowerKey is reserved (null).

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerReadACValueIndex(nint rootPowerKey, in Guid scheme, in Guid subgroup, in Guid setting, out uint value);

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerReadDCValueIndex(nint rootPowerKey, in Guid scheme, in Guid subgroup, in Guid setting, out uint value);

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerWriteACValueIndex(nint rootPowerKey, in Guid scheme, in Guid subgroup, in Guid setting, uint value);

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerWriteDCValueIndex(nint rootPowerKey, in Guid scheme, in Guid subgroup, in Guid setting, uint value);

    /// <summary>The returned GUID pointer must be released with LocalFree.</summary>
    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerGetActiveScheme(nint userRootPowerKey, out nint activePolicyGuid);

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerSetActiveScheme(nint userRootPowerKey, in Guid scheme);

    [LibraryImport("powrprof.dll")]
    internal static partial uint PowerDeleteScheme(nint rootPowerKey, in Guid scheme);

    /// <summary>
    /// The scheme's own description when <paramref name="subgroup"/> and <paramref name="setting"/> are null: a wide string.
    /// With a null buffer, <paramref name="size"/> receives the size the description needs.
    /// </summary>
    [LibraryImport("powrprof.dll")]
    internal static unsafe partial uint PowerReadDescription(nint rootPowerKey, in Guid scheme, Guid* subgroup, Guid* setting, byte* buffer, ref uint size);

    [LibraryImport("powrprof.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.U1)]
    internal static partial bool GetPwrCapabilities(out SystemPowerCapabilities capabilities);

    [LibraryImport("kernel32.dll")]
    internal static partial nint LocalFree(nint memory);

    // advapi32 service control manager

    internal const uint ScManagerConnect = 0x0001;
    internal const uint ServiceQueryConfig = 0x0001;
    internal const uint ServiceChangeConfig = 0x0002;
    internal const uint ServiceNoChange = 0xFFFFFFFF;
    internal const uint ServiceConfigDelayedAutoStartInfo = 3;

    [LibraryImport("advapi32.dll", EntryPoint = "OpenSCManagerW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    internal static partial nint OpenSCManager(string? machineName, string? databaseName, uint desiredAccess);

    [LibraryImport("advapi32.dll", EntryPoint = "OpenServiceW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    internal static partial nint OpenService(nint scManager, string serviceName, uint desiredAccess);

    [LibraryImport("advapi32.dll", EntryPoint = "ChangeServiceConfigW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool ChangeServiceConfig(
        nint service, uint serviceType, uint startType, uint errorControl,
        string? binaryPathName, string? loadOrderGroup, nint tagId, string? dependencies,
        string? serviceStartName, string? password, string? displayName);

    [LibraryImport("advapi32.dll", EntryPoint = "ChangeServiceConfig2W", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool ChangeServiceConfig2(nint service, uint infoLevel, ref ServiceDelayedAutoStartInfo info);

    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool CloseServiceHandle(nint handle);

    // advapi32 shutdown. InitiateShutdownW returns the Win32 error code directly (0 = success).

    internal const uint ShutdownRestart = 0x00000004;
    // SHTDN_REASON_MAJOR_OPERATINGSYSTEM | SHTDN_REASON_MINOR_RECONFIG | SHTDN_REASON_FLAG_PLANNED, which the Shutdown
    // Event Tracker shows as "Operating System: Reconfiguration (Planned)".
    internal const uint ReasonPlannedReconfiguration = 0x00020000u | 0x00000004u | 0x80000000u;
    internal const string ShutdownPrivilege = "SeShutdownPrivilege";
    internal const uint PrivilegeEnabled = 0x00000002;
    internal const int ErrorNotAllAssigned = 1300;

    [LibraryImport("advapi32.dll", EntryPoint = "InitiateShutdownW", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial uint InitiateShutdown(string? machineName, string? message, uint gracePeriod, uint flags, uint reason);

    [LibraryImport("advapi32.dll", EntryPoint = "LookupPrivilegeValueW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool LookupPrivilegeValue(string? systemName, string name, out Luid luid);

    /// <summary>Succeeds with ERROR_NOT_ALL_ASSIGNED (GetLastError) when the token lacks the privilege.</summary>
    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool AdjustTokenPrivileges(
        nint token, [MarshalAs(UnmanagedType.Bool)] bool disableAll, in OnePrivilege newState, uint bufferLength, nint previousState, nint returnLength);

    // user32 SystemParametersInfo

    internal const uint SpiGetMouse = 0x0003;
    internal const uint SpiSetMouse = 0x0004;
    internal const uint SpiGetMouseSpeed = 0x0070;
    internal const uint SpiSetMouseSpeed = 0x0071;
    internal const uint SpifUpdateIniFile = 0x0001;
    internal const uint SpifSendChange = 0x0002;

    [LibraryImport("user32.dll", EntryPoint = "SystemParametersInfoW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool SystemParametersInfo(uint action, uint uiParam, void* pvParam, uint winIni);

    // kernel32 Toolhelp: lists processes from a snapshot, without opening a handle to any of them.

    internal const uint Th32csSnapProcess = 0x00000002;
    internal const nint InvalidHandleValue = -1;

    [LibraryImport("kernel32.dll", SetLastError = true)]
    internal static partial nint CreateToolhelp32Snapshot(uint flags, uint processId);

    [LibraryImport("kernel32.dll", EntryPoint = "Process32FirstW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool Process32First(nint snapshot, ProcessEntry32* entry);

    [LibraryImport("kernel32.dll", EntryPoint = "Process32NextW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool Process32Next(nint snapshot, ProcessEntry32* entry);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool CloseHandle(nint handle);

    // kernel32 and wtsapi32 sessions: who sits at the console. Buffers wtsapi32 returns are freed with WTSFreeMemory.

    /// <summary>Returned while no session is attached to the console (one attaching or detaching).</summary>
    internal const uint NoConsoleSession = 0xFFFFFFFF;
    /// <summary>WTS_CURRENT_SERVER_HANDLE: this PC.</summary>
    internal const nint WtsCurrentServer = 0;
    // WTS_INFO_CLASS values.
    internal const int WtsUserName = 5;
    internal const int WtsDomainName = 7;
    /// <summary>WTS_CONNECTSTATE_CLASS.WTSListen: a listener session, which never has a user.</summary>
    internal const int WtsListen = 6;

    [LibraryImport("kernel32.dll")]
    internal static partial uint WTSGetActiveConsoleSessionId();

    [LibraryImport("wtsapi32.dll", EntryPoint = "WTSQuerySessionInformationW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool WTSQuerySessionInformation(nint server, uint sessionId, int infoClass, out nint buffer, out uint bytes);

    /// <summary>Reserved must be 0 and version 1; the array is freed with WTSFreeMemory.</summary>
    [LibraryImport("wtsapi32.dll", EntryPoint = "WTSEnumerateSessionsW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool WTSEnumerateSessions(nint server, uint reserved, uint version, out nint sessions, out uint count);

    [LibraryImport("wtsapi32.dll")]
    internal static partial void WTSFreeMemory(nint memory);

    // kernel32 and advapi32 named pipes: who the client is, read on the server's end of the pipe.

    /// <summary>TOKEN_QUERY and TOKEN_DUPLICATE: read the client's token, and check its groups.</summary>
    internal const uint TokenQueryDuplicate = 0x0008 | 0x0002;

    /// <summary>The handle is the server's end (CreateNamedPipe).</summary>
    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool GetNamedPipeClientSessionId(SafePipeHandle pipe, out uint sessionId);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool GetNamedPipeClientProcessId(SafePipeHandle pipe, out uint processId);

    /// <summary>A pseudo handle for the calling thread; never closed.</summary>
    [LibraryImport("kernel32.dll")]
    internal static partial nint GetCurrentThread();

    /// <summary>
    /// OpenAsSelf true: the check is made against the process, so a thread that impersonates at Identification level can open
    /// its own token. Fails with ERROR_NO_TOKEN when the thread isn't impersonating.
    /// </summary>
    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool OpenThreadToken(nint thread, uint desiredAccess, [MarshalAs(UnmanagedType.Bool)] bool openAsSelf,
        out SafeAccessTokenHandle token);

    // user32, kernel32 and advapi32: the Explorer that owns the shell's desktop window, which WindowsShell ends.

    internal const uint ProcessTerminate = 0x0001;
    internal const uint ProcessQueryLimitedInformation = 0x1000;
    internal const uint Synchronize = 0x00100000;

    /// <summary>The desktop window of the shell on this desktop; 0 when no shell is running.</summary>
    [LibraryImport("user32.dll")]
    internal static partial nint GetShellWindow();

    /// <summary>Returns the id of the thread that created the window, 0 when the handle is invalid.</summary>
    [LibraryImport("user32.dll")]
    internal static partial uint GetWindowThreadProcessId(nint window, out uint processId);

    /// <summary>Returns 0 on failure.</summary>
    [LibraryImport("kernel32.dll", SetLastError = true)]
    internal static partial nint OpenProcess(uint desiredAccess, [MarshalAs(UnmanagedType.Bool)] bool inheritHandle, uint processId);

    /// <summary>Flags 0 is the Win32 path format; size is in characters, the buffer's on input, the path's without its NUL on output.</summary>
    [LibraryImport("kernel32.dll", EntryPoint = "QueryFullProcessImageNameW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool QueryFullProcessImageName(nint process, uint flags, char* exeName, ref uint size);

    [LibraryImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool OpenProcessToken(nint process, uint desiredAccess, out nint token);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool TerminateProcess(nint process, uint exitCode);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    internal static partial uint WaitForSingleObject(nint handle, uint milliseconds);

    // user32 display configuration (CCD). Functions return a Win32 error code (0 = success).

    internal const uint QdcOnlyActivePaths = 0x00000002;
    internal const uint QdcVirtualModeAware = 0x00000010;
    internal const uint DisplayPathActive = 0x00000001;
    internal const uint DisplayPathSupportsVirtualMode = 0x00000008;
    internal const int ErrorInsufficientBuffer = 122;
    internal const uint ModeIdxInvalid = 0xFFFFFFFF;
    internal const uint ModeInfoTypeSource = 1;
    internal const uint ModeInfoTypeTarget = 2;
    internal const uint DeviceInfoGetSourceName = 1;
    internal const uint DeviceInfoGetTargetName = 2;
    internal const uint DeviceInfoGetTargetPreferredMode = 3;
    // DISPLAYCONFIG_ROTATION: a quarter turn either way swaps the desktop's width and height against the panel's.
    internal const uint Rotate90 = 2;
    internal const uint Rotate270 = 4;
    internal const uint EnumCurrentSettings = 0xFFFFFFFF;

    [LibraryImport("user32.dll")]
    internal static partial int GetDisplayConfigBufferSizes(uint flags, out uint numPathArrayElements, out uint numModeInfoArrayElements);

    /// <summary><paramref name="currentTopologyId"/> must be null unless QDC_DATABASE_CURRENT is passed.</summary>
    [LibraryImport("user32.dll")]
    internal static unsafe partial int QueryDisplayConfig(
        uint flags, ref uint numPathArrayElements, DisplayConfigPathInfo* pathArray,
        ref uint numModeInfoArrayElements, DisplayConfigModeInfo* modeInfoArray, nint currentTopologyId);

    [LibraryImport("user32.dll")]
    internal static unsafe partial int DisplayConfigGetDeviceInfo(DisplayConfigDeviceInfoHeader* requestPacket);

    [LibraryImport("user32.dll", EntryPoint = "EnumDisplaySettingsW", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool EnumDisplaySettings(string deviceName, uint modeNum, DevMode* devMode);

    [LibraryImport("user32.dll", EntryPoint = "EnumDisplaySettingsExW", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool EnumDisplaySettingsEx(string deviceName, uint modeNum, DevMode* devMode, uint flags);

    // DEVMODE dmFields and dmDisplayFlags bits (wingdi.h); ChangeDisplaySettingsEx flags and results (winuser.h). Values
    // from Microsoft's windows-rs bindings of the SDK headers.
    internal const uint DmBitsPerPel = 0x00040000;
    internal const uint DmPelsWidth = 0x00080000;
    internal const uint DmPelsHeight = 0x00100000;
    internal const uint DmDisplayFlags = 0x00200000;
    internal const uint DmDisplayFrequency = 0x00400000;
    internal const uint DmInterlaced = 0x00000002;
    internal const uint CdsUpdateRegistry = 0x00000001;
    internal const uint CdsTest = 0x00000002;
    internal const int DispChangeSuccessful = 0;
    internal const int DispChangeRestart = 1;
    internal const int DispChangeFailed = -1;
    internal const int DispChangeBadMode = -2;
    internal const int DispChangeNotUpdated = -3;

    /// <summary>
    /// <paramref name="hwnd"/> is reserved and <paramref name="lParam"/> must be 0 without CDS_VIDEOPARAMETERS. Returns a
    /// DISP_CHANGE_* code. With CDS_UPDATEREGISTRY the mode is also saved to the user's profile.
    /// </summary>
    [LibraryImport("user32.dll", EntryPoint = "ChangeDisplaySettingsExW", StringMarshalling = StringMarshalling.Utf16)]
    internal static unsafe partial int ChangeDisplaySettingsEx(string deviceName, DevMode* devMode, nint hwnd, uint flags, nint lParam);

    // wintrust Authenticode: WinVerifyTrust returns 0 only when the subject is signed and trusted. Values from WINTRUST_DATA's
    // documentation; WINTRUST_ACTION_GENERIC_VERIFY_V2 from softpub.h.
    internal static readonly Guid GenericVerifyV2 = new("00AAC56B-CD44-11D0-8CC2-00C04FC295EE");
    internal const uint WtdUiNone = 2;
    internal const uint WtdRevokeNone = 0;
    internal const uint WtdChoiceFile = 1;
    internal const uint WtdStateActionVerify = 1;
    internal const uint WtdStateActionClose = 2;
    // Revocation checks use only what Windows has cached: no network.
    internal const uint WtdCacheOnlyUrlRetrieval = 0x1000;
    // INVALID_HANDLE_VALUE as the window: no interactive user, so no UI.
    internal const nint NoInteractiveUser = -1;

    [LibraryImport("wintrust.dll")]
    internal static unsafe partial int WinVerifyTrust(nint hwnd, Guid* actionId, WintrustData* data);

    [LibraryImport("wintrust.dll")]
    internal static partial nint WTHelperProvDataFromStateData(nint stateData);

    [LibraryImport("wintrust.dll")]
    internal static unsafe partial CryptProviderSigner* WTHelperGetProvSignerFromChain(nint providerData, uint signerIndex, int counterSigner,
        uint counterSignerIndex);

    // cfgmgr32 configuration manager: functions return a CONFIGRET (CR_SUCCESS = 0). Values from cfgmgr32.h and devpropdef.h.

    internal const uint CrSuccess = 0x00;
    internal const uint CrNoSuchDevNode = 0x0D;
    internal const uint CrNoMoreLogConf = 0x0E;
    internal const uint CrNoMoreResDes = 0x0F;
    internal const uint CrBufferSmall = 0x1A;
    internal const uint CrNoSuchValue = 0x25;
    internal const uint CrNoSuchRegistryKey = 0x2E;
    internal const uint CrAccessDenied = 0x33;
    internal const uint CmGetIdListFilterEnumerator = 0x00000001;
    internal const uint CmGetIdListFilterPresent = 0x00000100;
    internal const uint CmGetIdListFilterClass = 0x00000200; // pszFilter is a setup class GUID, "{...}"
    internal const uint CmDisableUiNotOk = 0x00000004; // CM_DISABLE_PERSIST (0x8) is never passed: a disable ends at the next restart
    internal const uint CmLocateDevNodeNormal = 0;
    internal const uint CmLocateDevNodePhantom = 1;
    internal const uint DnHasProblem = 0x00000400; // cfg.h
    internal const uint CmProbNeedRestart = 14; // Device Manager's Code 14: works after a restart of Windows
    internal const uint CmRegistryHardware = 0;
    internal const uint RegDispositionOpenExisting = 1;
    internal const uint AllocLogConf = 2;
    internal const uint ResTypeIrq = 4;
    internal const uint KeyRead = 0x20019;
    internal const uint KeyWrite = 0x20006;
    internal const uint DevPropTypeUint32 = 0x07;
    internal const uint DevPropTypeGuid = 0x0D; // as Get-PnpDeviceProperty reports DEVPKEY_Device_ClassGuid's type
    internal const uint DevPropTypeFileTime = 0x10;
    internal const uint DevPropTypeString = 0x12;
    internal const uint DevPropTypeStringList = 0x2012; // DEVPROP_TYPEMOD_LIST | DEVPROP_TYPE_STRING

    /// <summary>The buffer size, in characters, for <see cref="CM_Get_Device_ID_List"/>.</summary>
    [LibraryImport("cfgmgr32.dll", EntryPoint = "CM_Get_Device_ID_List_SizeW", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial uint CM_Get_Device_ID_List_Size(out uint length, string? filter, uint flags);

    /// <summary>Fills <paramref name="buffer"/> with NUL-separated device instance IDs.</summary>
    [LibraryImport("cfgmgr32.dll", EntryPoint = "CM_Get_Device_ID_ListW", StringMarshalling = StringMarshalling.Utf16)]
    internal static unsafe partial uint CM_Get_Device_ID_List(string? filter, char* buffer, uint length, uint flags);

    /// <summary>With CM_LOCATE_DEVNODE_NORMAL, fails with CR_NO_SUCH_DEVNODE for a device that isn't present.</summary>
    [LibraryImport("cfgmgr32.dll", EntryPoint = "CM_Locate_DevNodeW", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial uint CM_Locate_DevNode(out uint devInst, string deviceId, uint flags);

    /// <summary>DN_* status flags, and the CM_PROB_* problem code when DN_HAS_PROBLEM is set. Fails with CR_NO_SUCH_DEVNODE for an unplugged device.</summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Get_DevNode_Status(out uint status, out uint problem, uint devInst, uint flags);

    /// <summary>With a null buffer, returns CR_BUFFER_SMALL and the size the value needs.</summary>
    [LibraryImport("cfgmgr32.dll", EntryPoint = "CM_Get_DevNode_PropertyW")]
    internal static unsafe partial uint CM_Get_DevNode_Property(uint devInst, in DevPropKey key, out uint type, byte* buffer, ref uint size, uint flags);

    /// <summary>The returned key must be closed (RegCloseKey).</summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Open_DevNode_Key(uint devInst, uint samDesired, uint hardwareProfile, uint disposition, out nint key, uint flags);

    /// <summary>The returned handle must be released with <see cref="CM_Free_Log_Conf_Handle"/>.</summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Get_First_Log_Conf(out nuint logConf, uint devInst, uint flags);

    /// <summary><paramref name="current"/> is a log conf or a resource descriptor; the returned one must be released with <see cref="CM_Free_Res_Des_Handle"/>.</summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Get_Next_Res_Des(out nuint resDes, nuint current, uint forResource, nint resourceId, uint flags);

    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Get_Res_Des_Data_Size(out uint size, nuint resDes, uint flags);

    [LibraryImport("cfgmgr32.dll")]
    internal static unsafe partial uint CM_Get_Res_Des_Data(nuint resDes, byte* buffer, uint length, uint flags);

    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Free_Res_Des_Handle(nuint resDes);

    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Free_Log_Conf_Handle(nuint logConf);

    /// <summary>
    /// Disables the device. Without CM_DISABLE_PERSIST the device is enabled again after a restart (Learn: "By default,
    /// CM_Disable_DevNode disables a device at one time, but after reboot the device is enabled again").
    /// </summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Disable_DevNode(uint devInst, uint flags);

    /// <summary><paramref name="flags"/> is reserved and must be zero.</summary>
    [LibraryImport("cfgmgr32.dll")]
    internal static partial uint CM_Enable_DevNode(uint devInst, uint flags);

    // setupapi driver store.

    internal const int MaxPath = 260;
    internal const uint InfInfoInfNameIsAbsolute = 2;

    /// <summary>SP_ORIGINAL_FILE_INFO_W: a DWORD size followed by two inline WCHAR[MAX_PATH] arrays.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct OriginalInfFileInfo
    {
        public uint Size;
        public fixed char OriginalInfName[MaxPath];
        public fixed char OriginalCatalogName[MaxPath];
    }

    /// <summary>
    /// The full path of the driver store's copy of an INF, given as its published name (OEMnnn.inf), its path in %windir%\INF
    /// or its store path. The platform and locale are reserved (null); <paramref name="size"/> is in characters, and a store
    /// path is at most MAX_PATH long. FALSE when the store doesn't have it (GetLastError).
    /// </summary>
    [LibraryImport("setupapi.dll", EntryPoint = "SetupGetInfDriverStoreLocationW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool SetupGetInfDriverStoreLocation(string fileName, nint alternatePlatformInfo, string? localeName,
        char* returnBuffer, uint size, out uint requiredSize);

    /// <summary>
    /// With INFINFO_INF_NAME_IS_ABSOLUTE, reads only the supplied INF. A null buffer and zero size return the required
    /// byte count; a second call fills the variable-sized SP_INF_INFORMATION.
    /// </summary>
    [LibraryImport("setupapi.dll", EntryPoint = "SetupGetInfInformationW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool SetupGetInfInformation(string infSpec, uint searchControl, void* returnBuffer,
        uint returnBufferSize, out uint requiredSize);

    /// <summary>Returns the INF's original names, including its native-platform catalog when alternatePlatformInfo is null.</summary>
    [LibraryImport("setupapi.dll", EntryPoint = "SetupQueryInfOriginalFileInformationW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool SetupQueryInfOriginalFileInformation(void* infInformation, uint infIndex,
        nint alternatePlatformInfo, OriginalInfFileInfo* originalFileInfo);

    // MDM enrollment and Microsoft Entra join, both HRESULTs, and domain join.

    /// <summary>
    /// Whether the PC is enrolled in an MDM. With <paramref name="upn"/> null (and <paramref name="upnLength"/> 0) only the
    /// BOOL is filled, and it returns ERROR_SUCCESS; the user's name is never asked for.
    /// </summary>
    [LibraryImport("mdmregistration.dll")]
    internal static partial int IsDeviceRegisteredWithManagement([MarshalAs(UnmanagedType.Bool)] out bool registered, uint upnLength, nint upn);

    /// <summary>
    /// The default join with a null tenant: the PC's own when it is joined to Microsoft Entra, otherwise a work account the
    /// user added; <paramref name="joinInfo"/> is null with neither. Free it with <see cref="NetFreeAadJoinInformation"/>.
    /// </summary>
    [LibraryImport("netapi32.dll", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial int NetGetAadJoinInformation(string? tenantId, out nint joinInfo);

    [LibraryImport("netapi32.dll")]
    internal static partial void NetFreeAadJoinInformation(nint joinInfo);

    /// <summary>DSREG_JOIN_TYPE's DSREG_DEVICE_JOIN, the first field of DSREG_JOIN_INFO: the PC is joined to Microsoft Entra.</summary>
    internal const int DeviceJoin = 1;

    /// <summary>
    /// The local PC's workgroup or domain with <paramref name="server"/> null; needs no group membership. Returns a
    /// NET_API_STATUS, 0 on success. Free <paramref name="name"/> with <see cref="NetApiBufferFree"/>.
    /// </summary>
    [LibraryImport("netapi32.dll", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial uint NetGetJoinInformation(string? server, out nint name, out int status);

    [LibraryImport("netapi32.dll")]
    internal static partial uint NetApiBufferFree(nint buffer);

    /// <summary>NETSETUP_JOIN_STATUS's NetSetupDomainName: the PC is joined to a domain.</summary>
    internal const int DomainJoin = 3;

    // kernel32 firmware tables. Provider and table IDs are C multi-character constants: the provider 'ACPI' is
    // 0x41435049, and a table ID is its signature's bytes as a little-endian DWORD (Microsoft's docs: "use 'PCAF'
    // to specify the FACP table"), which is also how EnumSystemFirmwareTables lists them.

    internal const uint AcpiTableProvider = 0x41435049; // 'ACPI'

    /// <summary>
    /// Fills <paramref name="buffer"/> with one DWORD table ID per table. Returns the bytes written, the size needed
    /// when that is larger than <paramref name="size"/>, or 0 on failure.
    /// </summary>
    [LibraryImport("kernel32.dll", SetLastError = true)]
    internal static unsafe partial uint EnumSystemFirmwareTables(uint provider, byte* buffer, uint size);

    /// <summary>Same return convention as <see cref="EnumSystemFirmwareTables"/>. Of several tables with one signature, returns the first.</summary>
    [LibraryImport("kernel32.dll", SetLastError = true)]
    internal static unsafe partial uint GetSystemFirmwareTable(uint provider, uint tableId, byte* buffer, uint size);

    // FIRMWARE_TYPE from winnt.h.
    internal const int FirmwareTypeBios = 1;
    internal const int FirmwareTypeUefi = 2;

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static partial bool GetFirmwareType(out int firmwareType);

    /// <summary>Logical processors in one processor group, or in all of them with <see cref="AllProcessorGroups"/>; 0 on failure.</summary>
    [LibraryImport("kernel32.dll")]
    internal static partial uint GetActiveProcessorCount(ushort group);

    internal const ushort AllProcessorGroups = 0xFFFF;

    /// <summary>
    /// Milliseconds since Windows started, time asleep or hibernating included. Environment.TickCount64 leaves that time
    /// out from .NET 11 on, where it reads QueryUnbiasedInterruptTime (Microsoft's .NET 11 breaking change "Environment.TickCount
    /// made consistent with Windows timeout behavior").
    /// </summary>
    [LibraryImport("kernel32.dll")]
    internal static partial ulong GetTickCount64();

    /// <summary>
    /// iphlpapi: the index of the interface with the best route to <paramref name="destination"/>, a sockaddr_in or
    /// sockaddr_in6. Looks up the routing table only; nothing is sent. Returns a Win32 error code.
    /// </summary>
    [LibraryImport("iphlpapi.dll")]
    internal static unsafe partial uint GetBestInterfaceEx(byte* destination, out uint bestIfIndex);

    // tbs (TPM Base Services): TBS_RESULT codes and TPM_VERSION_* from tbs.h and Microsoft's Tbsi_GetDeviceInfo page.

    internal const uint TbsSuccess = 0;
    internal const uint TbsTpmNotFound = 0x8028400F; // TBS_E_TPM_NOT_FOUND
    internal const uint TpmVersion12 = 1;
    internal const uint TpmVersion20 = 2;

    [LibraryImport("tbs.dll")]
    internal static partial uint Tbsi_GetDeviceInfo(uint size, ref TpmDeviceInfo info);

    // dxgi: CreateDXGIFactory1, then IDXGIFactory1::EnumAdapters1 and IDXGIAdapter1::GetDesc1 called through their
    // vtables (dxgi.h order: IUnknown 0-2, IDXGIObject 3-6, IDXGIFactory 7-11 and IDXGIAdapter 7-9 before their DXGI 1.1
    // methods). HRESULTs from Microsoft's DXGI_ERROR page and DXGI_ADAPTER_FLAG.

    internal static readonly Guid IidDxgiFactory1 = new("770aae78-f26f-4dba-a829-253c83d1b387");
    internal const int ComRelease = 2;
    internal const int DxgiFactory1EnumAdapters1 = 12;
    internal const int DxgiAdapter1GetDesc1 = 10;
    internal const int DxgiErrorNotFound = unchecked((int)0x887A0002);
    internal const uint DxgiAdapterFlagSoftware = 2;

    [LibraryImport("dxgi.dll")]
    internal static unsafe partial int CreateDXGIFactory1(Guid* riid, nint* factory);

    /// <summary>
    /// advapi32: only the last write time (a FILETIME) is asked for; every other pointer is optional and passed as 0.
    /// Returns a Win32 error code.
    /// </summary>
    [LibraryImport("advapi32.dll", EntryPoint = "RegQueryInfoKeyW")]
    internal static partial int RegQueryInfoKey(
        nint key, nint className, nint classLength, nint reserved, nint subKeys, nint maxSubKeyLength, nint maxClassLength,
        nint values, nint maxValueNameLength, nint maxValueLength, nint securityDescriptor, out long lastWriteTime);

    // advapi32 hive loading: both calls need SE_BACKUP_NAME and SE_RESTORE_NAME enabled (Privilege Constants), and return
    // a Win32 error code.

    internal const string BackupPrivilege = "SeBackupPrivilege";
    internal const string RestorePrivilege = "SeRestorePrivilege";
    internal const int ErrorAccessDenied = 5;
    internal const int ErrorSharingViolation = 32;
    internal const int ErrorPrivilegeNotHeld = 1314;

    /// <summary>
    /// Loads a hive file as <paramref name="subKey"/> of HKEY_USERS or HKEY_LOCAL_MACHINE. Creates the file when it doesn't
    /// exist, so callers check first.
    /// </summary>
    [LibraryImport("advapi32.dll", EntryPoint = "RegLoadKeyW", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial int RegLoadKey(SafeRegistryHandle key, string subKey, string file);

    /// <summary>Unloads a hive <see cref="RegLoadKey"/> loaded; the file keeps what was written to the hive.</summary>
    [LibraryImport("advapi32.dll", EntryPoint = "RegUnLoadKeyW", StringMarshalling = StringMarshalling.Utf16)]
    internal static partial int RegUnLoadKey(SafeRegistryHandle key, string subKey);

    /// <summary>
    /// userenv: the Default user's profile folder, e.g. C:\Users\Default. <paramref name="size"/> is in characters with the
    /// terminating NUL; with a null buffer the call fails and returns the size needed.
    /// </summary>
    [LibraryImport("userenv.dll", EntryPoint = "GetDefaultUserProfileDirectoryW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool GetDefaultUserProfileDirectory(char* profileDir, ref uint size);

    // kernel32 folders for Zeroframe's data (SecureDirectory).

    internal const int ErrorFileNotFound = 2;
    internal const int ErrorPathNotFound = 3;
    internal const int ErrorAlreadyExists = 183;

    /// <summary>
    /// Makes one folder with the descriptor in <paramref name="securityAttributes"/>, whose parent must exist. FALSE with
    /// ERROR_ALREADY_EXISTS when the name exists, and then nothing about it changes.
    /// </summary>
    [LibraryImport("kernel32.dll", EntryPoint = "CreateDirectoryW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool CreateDirectory(string path, SecurityAttributes* securityAttributes);

    // CreateFileW's share modes, disposition and flags. Access rights are FileSystemRights values, which are Windows' own.
    internal const uint FileShareRead = 0x1;
    internal const uint FileShareWrite = 0x2;
    internal const uint FileShareDelete = 0x4;
    internal const uint OpenExisting = 3;
    /// <summary>Needed to open a folder.</summary>
    internal const uint FileFlagBackupSemantics = 0x02000000;
    /// <summary>A link is opened itself, never what it points to.</summary>
    internal const uint FileFlagOpenReparsePoint = 0x00200000;
    internal const uint FileFlagSequentialScan = 0x08000000;
    /// <summary>FILE_INFO_BY_HANDLE_CLASS's FileRenameInfo: the buffer is a FILE_RENAME_INFO.</summary>
    internal const int FileRenameInfo = 3;
    /// <summary>FileDispositionInfo: the buffer is a FILE_DISPOSITION_INFO, one BOOLEAN that deletes what the handle is open on.</summary>
    internal const int FileDispositionInfo = 4;
    /// <summary>FileDispositionInfoEx: the buffer is a FILE_DISPOSITION_INFO_EX, one DWORD of FILE_DISPOSITION_FLAG_* flags.</summary>
    internal const int FileDispositionInfoEx = 21;
    internal const uint FileDispositionFlagDelete = 0x1;
    /// <summary>The name goes when this handle closes; handles other programs hold keep reading the data until they close.</summary>
    internal const uint FileDispositionFlagPosixSemantics = 0x2;
    internal const uint FileDispositionFlagIgnoreReadOnly = 0x10;
    /// <summary>What SetFileInformationByHandle's FileDispositionInfoEx fails with where Windows or the file system lacks it.</summary>
    internal const int ErrorInvalidFunction = 1;
    internal const int ErrorNotSupported = 50;
    internal const int ErrorInvalidParameter = 87;

    /// <summary>An invalid handle on failure (GetLastError); access is checked once, here, and the handle keeps what it got.</summary>
    [LibraryImport("kernel32.dll", EntryPoint = "CreateFileW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    internal static partial SafeFileHandle CreateFile(string path, uint access, uint share, nint securityAttributes, uint disposition, uint flags,
        nint template);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static unsafe partial bool SetFileInformationByHandle(SafeFileHandle file, int informationClass, void* information, uint size);

    /// <summary>
    /// The path the handle's file or folder resolves to, with every link followed: with flags 0 (FILE_NAME_NORMALIZED,
    /// VOLUME_NAME_DOS) as \\?\C:\.... Returns its length without the NUL; the length needed with it when
    /// <paramref name="length"/> is too small; 0 on failure (GetLastError).
    /// </summary>
    [LibraryImport("kernel32.dll", EntryPoint = "GetFinalPathNameByHandleW", SetLastError = true)]
    internal static unsafe partial uint GetFinalPathNameByHandle(SafeFileHandle file, char* path, uint length, uint flags);

    /// <summary>
    /// advapi32: the parts of a handle's security descriptor <paramref name="securityInfo"/> names (SecurityInfos values),
    /// as one self-relative descriptor to free with LocalFree. The handle needs READ_CONTROL. Returns a Win32 error code.
    /// </summary>
    [LibraryImport("advapi32.dll")]
    internal static partial uint GetSecurityInfo(SafeFileHandle handle, int objectType, uint securityInfo, nint owner, nint group, nint dacl,
        nint sacl, out nint securityDescriptor);

    [LibraryImport("advapi32.dll")]
    internal static partial uint GetSecurityDescriptorLength(nint securityDescriptor);

    [StructLayout(LayoutKind.Sequential)]
    internal struct Luid
    {
        public uint LowPart;
        public int HighPart;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigRational
    {
        public uint Numerator;
        public uint Denominator;
    }

    /// <summary>DISPLAYCONFIG_PATH_SOURCE_INFO. ModeInfoIdx is a plain index without QDC_VIRTUAL_MODE_AWARE.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigPathSourceInfo
    {
        public Luid AdapterId;
        public uint Id;
        public uint ModeInfoIdx;
        public uint StatusFlags;
    }

    /// <summary>DISPLAYCONFIG_PATH_TARGET_INFO. RefreshRate here is the desktop's (virtual) rate, not the signal's.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigPathTargetInfo
    {
        public Luid AdapterId;
        public uint Id;
        public uint ModeInfoIdx;
        public uint OutputTechnology;
        public uint Rotation;
        public uint Scaling;
        public DisplayConfigRational RefreshRate;
        public uint ScanLineOrdering;
        public int TargetAvailable; // Win32 BOOL
        public uint StatusFlags;
    }

    /// <summary>DISPLAYCONFIG_PATH_INFO, 72 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigPathInfo
    {
        public DisplayConfigPathSourceInfo SourceInfo;
        public DisplayConfigPathTargetInfo TargetInfo;
        public uint Flags;
    }

    /// <summary>DISPLAYCONFIG_VIDEO_SIGNAL_INFO, 48 bytes; VSyncFreq is the rate the monitor actually runs at.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigVideoSignalInfo
    {
        public ulong PixelRate;
        public DisplayConfigRational HSyncFreq;
        public DisplayConfigRational VSyncFreq;
        public uint ActiveWidth;
        public uint ActiveHeight;
        public uint TotalWidth;
        public uint TotalHeight;
        public uint VideoStandard;
        public uint ScanLineOrdering;
    }

    /// <summary>DISPLAYCONFIG_SOURCE_MODE.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigSourceMode
    {
        public uint Width;
        public uint Height;
        public uint PixelFormat;
        public int PositionX;
        public int PositionY;
    }

    /// <summary>DISPLAYCONFIG_MODE_INFO, 64 bytes: the union holds a target mode or a source mode, by InfoType.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 64)]
    internal struct DisplayConfigModeInfo
    {
        [FieldOffset(0)] public uint InfoType;
        [FieldOffset(4)] public uint Id;
        [FieldOffset(8)] public Luid AdapterId;
        [FieldOffset(16)] public DisplayConfigVideoSignalInfo TargetMode;
        [FieldOffset(16)] public DisplayConfigSourceMode SourceMode;
    }

    /// <summary>DISPLAYCONFIG_DEVICE_INFO_HEADER, 20 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigDeviceInfoHeader
    {
        public uint Type;
        public uint Size;
        public Luid AdapterId;
        public uint Id;
    }

    /// <summary>DISPLAYCONFIG_TARGET_DEVICE_NAME, 420 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct DisplayConfigTargetDeviceName
    {
        public DisplayConfigDeviceInfoHeader Header;
        public uint Flags;
        public uint OutputTechnology;
        public ushort EdidManufactureId;
        public ushort EdidProductCodeId;
        public uint ConnectorInstance;
        public fixed char MonitorFriendlyDeviceName[64];
        public fixed char MonitorDevicePath[128];
    }

    /// <summary>DISPLAYCONFIG_TARGET_PREFERRED_MODE, 80 bytes: the monitor's preferred (native) mode, in the panel's own orientation.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DisplayConfigTargetPreferredMode
    {
        public DisplayConfigDeviceInfoHeader Header;
        public uint Width;
        public uint Height;
        public DisplayConfigVideoSignalInfo TargetMode;
    }

    /// <summary>DISPLAYCONFIG_SOURCE_DEVICE_NAME: the GDI name (\\.\DISPLAY1) EnumDisplaySettings takes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct DisplayConfigSourceDeviceName
    {
        public DisplayConfigDeviceInfoHeader Header;
        public fixed char ViewGdiDeviceName[32]; // CCHDEVICENAME
    }

    /// <summary>DEVMODEW, 220 bytes. Only the display fields Zeroframe uses are declared.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 220)]
    internal struct DevMode
    {
        [FieldOffset(68)] public ushort Size;
        [FieldOffset(70)] public ushort DriverExtra;
        [FieldOffset(72)] public uint Fields;
        [FieldOffset(168)] public uint BitsPerPel;
        [FieldOffset(172)] public uint PelsWidth;
        [FieldOffset(176)] public uint PelsHeight;
        [FieldOffset(180)] public uint DisplayFlags;
        [FieldOffset(184)] public uint DisplayFrequency;
    }

    /// <summary>DEVPROPKEY, 20 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DevPropKey
    {
        public Guid FmtId;
        public uint Pid;
    }

    /// <summary>IRQ_DES_64 with processor groups, 24 bytes: cfgmgr32.h packs its structs to 1 byte.</summary>
    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    internal struct IrqDes64
    {
        public uint Count;
        public uint Type;
        public ushort Flags;
        public ushort Group;
        public uint AllocNum;
        public ulong Affinity;
    }

    /// <summary>TPM_DEVICE_INFO, 16 bytes. Windows fills in StructVersion (1) itself.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct TpmDeviceInfo
    {
        public uint StructVersion;
        public uint TpmVersion;
        public uint TpmInterfaceType;
        public uint TpmImpRevision;
    }

    /// <summary>DXGI_ADAPTER_DESC1, 312 bytes on x64.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct DxgiAdapterDesc1
    {
        public fixed char Description[128];
        public uint VendorId;
        public uint DeviceId;
        public uint SubSysId;
        public uint Revision;
        public nuint DedicatedVideoMemory;
        public nuint DedicatedSystemMemory;
        public nuint SharedSystemMemory;
        public Luid AdapterLuid;
        public uint Flags;
    }

    /// <summary>SYSTEM_POWER_CAPABILITIES, 76 bytes. Only the field Zeroframe reads is declared.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 76)]
    internal struct SystemPowerCapabilities
    {
        [FieldOffset(8)] public byte HiberFilePresent; // BOOLEAN
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct ServiceDelayedAutoStartInfo
    {
        public int DelayedAutostart; // Win32 BOOL
    }

    /// <summary>TOKEN_PRIVILEGES holding one LUID_AND_ATTRIBUTES.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct OnePrivilege
    {
        public uint PrivilegeCount;
        public Luid Luid;
        public uint Attributes;
    }

    /// <summary>WINTRUST_FILE_INFO.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct WintrustFileInfo
    {
        public uint Size;
        public char* FilePath;
        public nint File;
        public Guid* KnownSubject;
    }

    /// <summary>WINTRUST_DATA, its union as the one member Zeroframe uses: pFile.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct WintrustData
    {
        public uint Size;
        public nint PolicyCallbackData;
        public nint SipClientData;
        public uint UiChoice;
        public uint RevocationChecks;
        public uint UnionChoice;
        public WintrustFileInfo* File;
        public uint StateAction;
        public nint StateData;
        public char* UrlReference;
        public uint ProvFlags;
        public uint UiContext;
        public nint SignatureSettings;
    }

    /// <summary>CRYPT_PROVIDER_SGNR; sftVerifyAsOf is a FILETIME, two DWORDs. pChainContext is the chain WinVerifyTrust built.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct CryptProviderSigner
    {
        public uint Size;
        public uint VerifyAsOfLow;
        public uint VerifyAsOfHigh;
        public uint CertChainCount;
        public nint CertChain;
        public uint SignerType;
        public nint Signer;
        public uint Error;
        public uint CounterSignerCount;
        public nint CounterSigners;
        public nint ChainContext;
    }

    /// <summary>SECURITY_ATTRIBUTES: the descriptor a new object gets; handles are never inherited.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct SecurityAttributes
    {
        public uint Length;
        public void* SecurityDescriptor;
        public int InheritHandle; // Win32 BOOL
    }

    /// <summary>WTS_SESSION_INFOW.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct WtsSessionInfo
    {
        public uint SessionId;
        public nint WinStationName;
        public int State; // WTS_CONNECTSTATE_CLASS
    }

    /// <summary>PROCESSENTRY32W.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct ProcessEntry32
    {
        public uint Size;
        public uint Usage;
        public uint ProcessId;
        public nuint DefaultHeapId;
        public uint ModuleId;
        public uint Threads;
        public uint ParentProcessId;
        public int PriorityClassBase;
        public uint Flags;
        public fixed char ExeFile[260];
    }
}
