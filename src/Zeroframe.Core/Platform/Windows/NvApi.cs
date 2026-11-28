using System.Runtime.InteropServices;
using System.Text;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The driver settings ("DRS") part of NVIDIA's driver API, plus a few read-only display calls. nvapi64.dll comes
/// with the driver and exports one function, nvapi_QueryInterface, which returns the others by ID. IDs, structs and
/// status codes are from NVIDIA's nvapi headers (github.com/NVIDIA/nvapi: nvapi.h, nvapi_interface.h, nvapi_lite_common.h).
/// </summary>
internal sealed unsafe class NvApi
{
    internal const int Ok = 0;
    private const int EndEnumeration = -7;
    private const int ExecutablePathAmbiguous = -182;
    internal const int InvalidUserPrivilege = -137;
    internal const int SettingNotFound = -160;
    internal const int ProfileNotFound = -163;
    internal const int ExecutableNotFound = -166;

    // NvAPI_UnicodeString is NvU16[2048]; NvAPI_ShortString is char[64].
    internal const int UnicodeStringMax = 2048;
    private const int ShortStringMax = 64;
    private const uint DwordType = 0;
    private const int DisplayNameMax = 32; // CCHDEVICENAME: a GDI name such as \\.\DISPLAY1 fits, NUL included

    /// <summary>NVIDIA doesn't say NVAPI is thread-safe, and the app reads it while a run may be writing, so every use holds this.</summary>
    internal static readonly Lock Gate = new();

    private readonly delegate* unmanaged[Cdecl]<int, byte*, int> _getErrorMessage;
    private readonly delegate* unmanaged[Cdecl]<nint*, int> _createSession;
    private readonly delegate* unmanaged[Cdecl]<nint, int> _destroySession;
    private readonly delegate* unmanaged[Cdecl]<nint, int> _loadSettings;
    private readonly delegate* unmanaged[Cdecl]<nint, int> _saveSettings;
    private readonly delegate* unmanaged[Cdecl]<nint, nint*, int> _getBaseProfile;
    private readonly delegate* unmanaged[Cdecl]<nint, nint*, int> _getCurrentGlobalProfile;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, DrsProfile*, int> _getProfileInfo;
    private readonly delegate* unmanaged[Cdecl]<nint, char*, nint*, int> _findProfileByName;
    private readonly delegate* unmanaged[Cdecl]<nint, char*, nint*, DrsApplication*, int> _findApplicationByName;
    // Missing enumeration only disables certified per-app settings, not read-only detection.
    private readonly delegate* unmanaged[Cdecl]<nint, uint, nint*, int> _enumProfiles;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, uint, uint*, DrsApplication*, int> _enumApplications;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, DrsSetting*, int> _setSetting;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, uint, DrsSetting*, int> _getSetting;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, uint, int> _deleteProfileSetting;
    private readonly delegate* unmanaged[Cdecl]<nint, nint, uint, int> _restoreProfileDefaultSetting;

    // Read-only calls an older driver may lack (GetVRRInfo arrived in R525): null then, so DRS still works without them.
    private readonly delegate* unmanaged[Cdecl]<uint*, byte*, int> _getDriverAndBranchVersion;
    private readonly delegate* unmanaged[Cdecl]<byte*, uint*, int> _getDisplayIdByDisplayName;
    private readonly delegate* unmanaged[Cdecl]<uint, VrrInfo*, int> _getVrrInfo;

    private NvApi(delegate* unmanaged[Cdecl]<uint, nint> query)
    {
        _getDriverAndBranchVersion = (delegate* unmanaged[Cdecl]<uint*, byte*, int>)query(0x2926AAAD);
        _getDisplayIdByDisplayName = (delegate* unmanaged[Cdecl]<byte*, uint*, int>)query(0xAE457190);
        _getVrrInfo = (delegate* unmanaged[Cdecl]<uint, VrrInfo*, int>)query(0xDF8FDA57);
        _getErrorMessage = (delegate* unmanaged[Cdecl]<int, byte*, int>)Require(query, 0x6C2D048C);
        _createSession = (delegate* unmanaged[Cdecl]<nint*, int>)Require(query, 0x0694D52E);
        _destroySession = (delegate* unmanaged[Cdecl]<nint, int>)Require(query, 0xDAD9CFF8);
        _loadSettings = (delegate* unmanaged[Cdecl]<nint, int>)Require(query, 0x375DBD6B);
        _saveSettings = (delegate* unmanaged[Cdecl]<nint, int>)Require(query, 0xFCBC7E14);
        _getBaseProfile = (delegate* unmanaged[Cdecl]<nint, nint*, int>)Require(query, 0xDA8466A0);
        _getCurrentGlobalProfile = (delegate* unmanaged[Cdecl]<nint, nint*, int>)Require(query, 0x617BFF9F);
        _getProfileInfo = (delegate* unmanaged[Cdecl]<nint, nint, DrsProfile*, int>)Require(query, 0x61CD6FD6);
        _findProfileByName = (delegate* unmanaged[Cdecl]<nint, char*, nint*, int>)Require(query, 0x7E4A9A0B);
        _findApplicationByName = (delegate* unmanaged[Cdecl]<nint, char*, nint*, DrsApplication*, int>)Require(query, 0xEEE566B2);
        _enumProfiles = (delegate* unmanaged[Cdecl]<nint, uint, nint*, int>)query(0xBC371EE0);
        _enumApplications = (delegate* unmanaged[Cdecl]<nint, nint, uint, uint*, DrsApplication*, int>)query(0x7FA2173A);
        _setSetting = (delegate* unmanaged[Cdecl]<nint, nint, DrsSetting*, int>)Require(query, 0x577DD202);
        _getSetting = (delegate* unmanaged[Cdecl]<nint, nint, uint, DrsSetting*, int>)Require(query, 0x73BF8338);
        _deleteProfileSetting = (delegate* unmanaged[Cdecl]<nint, nint, uint, int>)Require(query, 0xE4A26362);
        _restoreProfileDefaultSetting = (delegate* unmanaged[Cdecl]<nint, nint, uint, int>)Require(query, 0x53F0381E);
    }

    /// <summary>Null when the NVIDIA driver isn't installed or finds no NVIDIA GPU.</summary>
    internal static NvApi? Load()
    {
        // System32 only, so a planted copy next to Zeroframe is never loaded.
        if (!NativeLibrary.TryLoad("nvapi64.dll", typeof(NvApi).Assembly, DllImportSearchPath.System32, out var library))
            return null;
        if (!NativeLibrary.TryGetExport(library, "nvapi_QueryInterface", out var export))
            return null;
        var query = (delegate* unmanaged[Cdecl]<uint, nint>)export;
        var initialize = (delegate* unmanaged[Cdecl]<int>)query(0x0150E828);
        return initialize != null && initialize() == Ok ? new NvApi(query) : null;
    }

    private static nint Require(delegate* unmanaged[Cdecl]<uint, nint> query, uint id)
    {
        var function = query(id);
        return function != 0 ? function : throw new InvalidOperationException($"This NVIDIA driver has no NVAPI function 0x{id:X8}.");
    }

    /// <summary>A session holding a copy of the settings database as it is now.</summary>
    internal nint OpenSession()
    {
        nint session;
        Check(_createSession(&session), "Can't open the NVIDIA driver settings");
        try
        {
            Check(_loadSettings(session), "Can't read the NVIDIA driver settings");
            return session;
        }
        catch
        {
            _destroySession(session);
            throw;
        }
    }

    internal void Save(nint session) => Check(_saveSettings(session), "Can't save the NVIDIA driver settings");

    internal void CloseSession(nint session) => _destroySession(session);

    /// <summary>The profile every program starts from.</summary>
    internal nint BaseProfile(nint session)
    {
        nint profile;
        Check(_getBaseProfile(session, &profile), "Can't find the NVIDIA base profile");
        return profile;
    }

    /// <summary>The selected global preset; programs take its values over the base profile's. Usually the base profile itself.</summary>
    internal nint CurrentGlobalProfile(nint session)
    {
        nint profile;
        Check(_getCurrentGlobalProfile(session, &profile), "Can't find the NVIDIA global profile");
        return profile;
    }

    /// <summary>The profile the driver uses for the program; 0 when no profile lists it.</summary>
    internal nint FindApplication(nint session, string app) => FindApplication(session, app, out _);

    private nint FindApplication(nint session, string app, out DrsApplication application)
    {
        var name = stackalloc char[UnicodeStringMax];
        Copy(app, name);
        var result = new DrsApplication { Version = DrsApplication.Version4 };
        nint profile;
        var status = _findApplicationByName(session, name, &profile, &result);
        application = result;
        if (status is ExecutableNotFound or ProfileNotFound)
            return 0;
        if (status == ExecutablePathAmbiguous)
            throw NvidiaAppSafety.Refuse(app, "the driver returned an ambiguous executable");
        Check(status, $"Can't look up {app} in the NVIDIA profiles");
        return profile;
    }

    internal (nint Handle, NvidiaAppTarget Target) DedicatedApplication(nint session, string app)
    {
        var handle = FindApplication(session, app, out var binding);
        if (handle == 0)
            throw NvidiaAppSafety.Refuse(app, "no dedicated existing profile was found");
        if (handle == -1 || handle == BaseProfile(session) || handle == CurrentGlobalProfile(session))
            throw NvidiaAppSafety.Refuse(app, "the executable is bound to a global profile");
        var profile = ProfileInfo(session, handle);
        var names = NvidiaAppSafety.AllowedBindings(app);
        if (profile.Programs is < 1 || profile.Programs > names.Count)
            throw NvidiaAppSafety.Refuse(app, "the profile is shared with another program");
        if (!SameName(binding.AppName, app) || !Simple(binding) || FindProfile(session, profile.Name) != handle)
            throw NvidiaAppSafety.Refuse(app, "the requested executable binding is not an unqualified, dedicated program");

        var (bindings, foreignNames) = ScanBindings(session, app, handle, names);
        var target = NvidiaAppSafety.Certify(app, profile, bindings, foreignNames);
        foreach (var listed in bindings)
        {
            var matching = FindApplication(session, listed.Name, out var result);
            if (matching != handle || !SameName(result.AppName, listed.Name) || !Simple(result)
                || (result.IsPredefined != 0) != listed.Predefined)
                throw NvidiaAppSafety.Refuse(app, "an enumerated executable did not resolve to the same binding");
        }
        return (handle, target);
    }

    private (IReadOnlyList<NvidiaAppSafety.Binding> Bindings, IReadOnlySet<string> ForeignNames) ScanBindings(
        nint session, string app, nint selected, IReadOnlyList<string> possibleNames)
    {
        if (_enumProfiles == null || _enumApplications == null)
            throw NvidiaAppSafety.Refuse(app, "the driver cannot verify all executable bindings");

        // NVIDIA only guarantees effective selection for a fully qualified path. Catalog ops name bare executables:
        // inspect the actual profile and competing aliases rather than trusting a successful bare-name lookup alone.
        var bindings = new List<NvidiaAppSafety.Binding>();
        var foreign = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        uint remaining = 200_000;
        for (uint index = 0; index < 32_768; index++)
        {
            nint handle;
            var result = _enumProfiles(session, index, &handle);
            if (result == EndEnumeration)
                return (bindings, foreign);
            Check(result, "Can't verify NVIDIA profile bindings");
            for (uint entry = 0; ; entry++)
            {
                if (remaining-- == 0)
                    throw NvidiaAppSafety.Refuse(app, "the driver returned too many bindings to verify");
                var binding = new DrsApplication { Version = DrsApplication.Version4 };
                uint count = 1;
                result = _enumApplications(session, handle, entry, &count, &binding);
                if (result == EndEnumeration && count == 0)
                    break;
                // Older implementations may leave the input count unchanged when there is no record.
                if (result == EndEnumeration && SameName(binding.AppName, ""))
                    break;
                Check(result, "Can't verify NVIDIA application bindings");
                if (count != 1)
                    throw NvidiaAppSafety.Refuse(app, "the driver returned an incomplete application list");
                if (handle == selected)
                {
                    bindings.Add(new NvidiaAppSafety.Binding(ApplicationName(binding.AppName).ToString(), Simple(binding), binding.IsPredefined != 0));
                    if (bindings.Count > possibleNames.Count)
                        throw NvidiaAppSafety.Refuse(app, "the profile is shared with another program");
                    continue;
                }
                foreach (var name in possibleNames)
                    if (SameFileName(binding.AppName, name))
                        foreign.Add(name);
            }
        }
        throw NvidiaAppSafety.Refuse(app, "the driver did not enumerate all executable bindings");
    }

    private static bool Simple(DrsApplication binding) => binding.Flags == 0 && binding.Launcher[0] == '\0'
        && binding.FileInFolder[0] == '\0' && binding.CommandLine[0] == '\0';

    private static bool SameName(char* name, string app) => ApplicationName(name).Equals(app, StringComparison.OrdinalIgnoreCase);

    private static bool SameFileName(char* name, string app)
    {
        var file = ApplicationName(name);
        var slash = Math.Max(file.LastIndexOf('/'), file.LastIndexOf('\\'));
        return file[(slash + 1)..].Equals(app, StringComparison.OrdinalIgnoreCase);
    }

    private static ReadOnlySpan<char> ApplicationName(char* name)
    {
        var buffer = new ReadOnlySpan<char>(name, UnicodeStringMax);
        var end = buffer.IndexOf('\0');
        if (end < 0)
            throw new InvalidOperationException("The NVIDIA driver returned an unterminated application name.");
        return buffer[..end];
    }

    /// <summary>0 when no profile has the name.</summary>
    internal nint FindProfile(nint session, string profileName)
    {
        var name = stackalloc char[UnicodeStringMax];
        Copy(profileName, name);
        nint profile;
        var status = _findProfileByName(session, name, &profile);
        if (status == ProfileNotFound)
            return 0;
        Check(status, $"Can't look up NVIDIA profile {profileName}");
        return profile;
    }

    internal NvidiaProfile ProfileInfo(nint session, nint profile)
    {
        var info = new DrsProfile { Version = DrsProfile.Version1 };
        Check(_getProfileInfo(session, profile, &info), "Can't read an NVIDIA profile");
        return new NvidiaProfile(new string(info.ProfileName), info.IsPredefined != 0, (int)info.NumOfSettings, (int)info.NumOfApps);
    }

    /// <param name="Shipped">NVIDIA ships a value for this setting on the profile itself.</param>
    internal readonly record struct StoredSetting(NvidiaSettingValue Value, bool Shipped);

    /// <summary>Null when no profile in the chain stores the setting, so the driver's built-in default applies.</summary>
    internal StoredSetting? GetSetting(nint session, nint profile, uint id)
    {
        var setting = new DrsSetting { Version = DrsSetting.Version1 };
        var status = _getSetting(session, profile, id, &setting);
        if (status == SettingNotFound)
            return null;
        Check(status, $"Can't read NVIDIA setting 0x{id:X8}");
        if (setting.SettingType != DwordType)
            throw new InvalidOperationException($"NVIDIA setting 0x{id:X8} isn't a number.");
        var source = (NvidiaSettingSource)setting.SettingLocation;
        return new StoredSetting(
            new NvidiaSettingValue(setting.CurrentValue, source, UserValue: setting.IsCurrentPredefined == 0),
            Shipped: source == NvidiaSettingSource.Profile && setting.IsPredefinedValid != 0);
    }

    internal void SetSetting(nint session, nint profile, uint id, uint value)
    {
        // Location 0 (this profile) and the predefined fields stay zero, as Profile Inspector and Special K send them.
        var setting = new DrsSetting { Version = DrsSetting.Version1, SettingId = id, SettingType = DwordType, CurrentValue = value };
        Check(_setSetting(session, profile, &setting), $"Can't set NVIDIA setting 0x{id:X8}");
    }

    /// <summary>Puts back the value NVIDIA ships for the profile (what Profile Inspector's "restore to NVIDIA default" calls).</summary>
    internal void RestoreSetting(nint session, nint profile, uint id) =>
        Check(_restoreProfileDefaultSetting(session, profile, id), $"Can't restore NVIDIA setting 0x{id:X8}");

    /// <summary>Removes the profile's value so the inherited one applies; nothing to do when it stores none.</summary>
    internal void DeleteSetting(nint session, nint profile, uint id)
    {
        var status = _deleteProfileSetting(session, profile, id);
        if (status != SettingNotFound)
            Check(status, $"Can't remove NVIDIA setting 0x{id:X8}");
    }

    /// <summary>The driver version as a number (61088 for 610.88) and its branch ("r610_85"); null when the driver lacks the call.</summary>
    internal (uint Version, string Branch)? DriverVersion()
    {
        if (_getDriverAndBranchVersion == null)
            return null;
        uint version;
        var branch = stackalloc byte[ShortStringMax];
        Check(_getDriverAndBranchVersion(&version, branch), "Can't read the NVIDIA driver version");
        var text = new ReadOnlySpan<byte>(branch, ShortStringMax);
        var end = text.IndexOf((byte)0);
        return (version, Encoding.ASCII.GetString(end >= 0 ? text[..end] : text));
    }

    /// <summary>
    /// The display ID of an active screen such as \\.\DISPLAY1; null when no NVIDIA GPU drives it, or the driver
    /// lacks the call. In clone mode NVIDIA returns the primary display.
    /// </summary>
    internal uint? DisplayId(string device)
    {
        if (_getDisplayIdByDisplayName == null || device.Length >= DisplayNameMax || !Ascii.IsValid(device) || device.Contains('\0'))
            return null;
        var name = stackalloc byte[DisplayNameMax];
        name[Encoding.ASCII.GetBytes(device, new Span<byte>(name, DisplayNameMax))] = 0;
        uint id;
        return _getDisplayIdByDisplayName(name, &id) == Ok ? id : null;
    }

    /// <summary>The display's G-SYNC (VRR) state; null when the driver lacks the call.</summary>
    internal VrrInfo? Vrr(uint displayId)
    {
        if (_getVrrInfo == null)
            return null;
        var info = new VrrInfo { Version = VrrInfo.Version1 };
        Check(_getVrrInfo(displayId, &info), "Can't read the NVIDIA G-SYNC state");
        return info;
    }

    private void Check(int status, string what)
    {
        if (status == Ok)
            return;
        if (status == InvalidUserPrivilege)
            throw new UnauthorizedAccessException($"{what}: the NVIDIA driver asks for admin rights.");
        var message = stackalloc byte[64]; // NvAPI_ShortString
        var text = _getErrorMessage(status, message) == Ok ? new string((sbyte*)message) : "unknown error";
        throw new InvalidOperationException($"{what}: {text} (NVAPI status {status}).");
    }

    private static void Copy(string text, char* destination)
    {
        if (text.Length >= UnicodeStringMax || text.Contains('\0'))
            throw new ArgumentException($"Not a valid NVIDIA profile or program name: {text}", nameof(text));
        text.CopyTo(new Span<char>(destination, UnicodeStringMax));
        destination[text.Length] = '\0';
    }

    /// <summary>NVDRS_SETTING_V1, 12320 bytes (#pragma pack(4)). The two values are unions; DWORD settings use their first 4 bytes.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 12320)]
    internal struct DrsSetting
    {
        internal static uint Version1 => (uint)sizeof(DrsSetting) | 1u << 16;

        [FieldOffset(0)] public uint Version;
        [FieldOffset(4)] public fixed char SettingName[UnicodeStringMax];
        [FieldOffset(4100)] public uint SettingId;
        [FieldOffset(4104)] public uint SettingType;
        [FieldOffset(4108)] public uint SettingLocation;
        [FieldOffset(4112)] public uint IsCurrentPredefined;
        [FieldOffset(4116)] public uint IsPredefinedValid;
        [FieldOffset(4120)] public uint PredefinedValue;
        [FieldOffset(8220)] public uint CurrentValue;
    }

    /// <summary>NVDRS_PROFILE_V1, 4116 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DrsProfile
    {
        internal static uint Version1 => (uint)sizeof(DrsProfile) | 1u << 16;

        public uint Version;
        public fixed char ProfileName[UnicodeStringMax];
        public uint GpuSupport;
        public uint IsPredefined;
        public uint NumOfApps;
        public uint NumOfSettings;
    }

    /// <summary>NVDRS_APPLICATION_V4, 20492 bytes.</summary>
    [StructLayout(LayoutKind.Sequential)]
    internal struct DrsApplication
    {
        internal static uint Version4 => (uint)sizeof(DrsApplication) | 4u << 16;

        public uint Version;
        public uint IsPredefined;
        public fixed char AppName[UnicodeStringMax];
        public fixed char UserFriendlyName[UnicodeStringMax];
        public fixed char Launcher[UnicodeStringMax];
        public fixed char FileInFolder[UnicodeStringMax];
        public uint Flags; // isMetro:1, isCommandLine:1, reserved:30
        public fixed char CommandLine[UnicodeStringMax];
    }

    /// <summary>NV_GET_VRR_INFO_V1, 24 bytes: a version, a bit field and four reserved words.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 24)]
    internal struct VrrInfo
    {
        internal static uint Version1 => (uint)sizeof(VrrInfo) | 1u << 16;

        [FieldOffset(0)] public uint Version;
        [FieldOffset(4)] public uint Flags;

        /// <summary>bIsVRRPossible: the monitor and link can do it.</summary>
        public readonly bool Possible => (Flags & 2) != 0;

        /// <summary>bIsVRRRequested: G-SYNC is turned on for the display.</summary>
        public readonly bool Requested => (Flags & 4) != 0;
    }
}
