using System.Buffers.Binary;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The driver settings ("DRS") part of NVIDIA's driver API, plus a few read-only display calls. nvapi64.dll comes
/// with the driver and exports one function, nvapi_QueryInterface, which returns the others by ID. IDs, structs and
/// status codes are from NVIDIA's nvapi headers (github.com/NVIDIA/nvapi: nvapi.h, nvapi_interface.h, nvapi_lite_common.h).
/// </summary>
internal sealed unsafe class NvApi
{
    internal const int Ok = 0;
    internal const int EndEnumeration = -7;
    private const int ExecutablePathAmbiguous = -182;
    internal const int InvalidUserPrivilege = -137;
    internal const int SettingNotFound = -160;
    internal const int ProfileNotFound = -163;
    internal const int ExecutableNotFound = -166;

    // NvAPI_UnicodeString is NvU16[2048]; NvAPI_ShortString is char[64].
    internal const int UnicodeStringMax = 2048;
    private const int ShortStringMax = 64;
    // NVDRS_SETTING_TYPE
    private const uint DwordType = 0;
    private const uint BinaryType = 1;
    private const uint StringType = 2;
    private const uint WideStringType = 3;
    private const uint QwordType = 4;
    private const uint FloatType = 5;
    private const uint CurrentProfileLocation = 0; // NVDRS_CURRENT_PROFILE_LOCATION
    // Each value union of a setting is an NVDRS_BINARY_SETTING: valueLength, then NVAPI_BINARY_DATA_MAX bytes.
    private const uint BinaryDataMax = 4096;
    private const int ValueSize = 4100;
    private const int SettingMaxValues = 100; // NVAPI_SETTING_MAX_VALUES
    private const int DisplayNameMax = 32; // CCHDEVICENAME: a GDI name such as \\.\DISPLAY1 fits, NUL included
    // The most records that one enumeration call fills: 64 settings are 788 KB, 32 programs are 656 KB. A call asks for fewer
    // when the counts of the profile need fewer (ProfileReader.Batch).
    private const uint SettingBatch = 64;
    private const uint ProgramBatch = 32;
    // More than a settings database holds. A driver can list this many; one that lists more is refused.
    private const uint MaxProfiles = 32_768;
    private const uint MaxEntries = 65_536;

    /// <summary>NVIDIA doesn't say NVAPI is thread-safe, and the app reads it while a run may be writing, so every use holds this.</summary>
    internal static readonly Lock Gate = new();

    /// <summary>
    /// The system ANSI code page (CP_ACP), in which NVIDIA Profile Inspector reads STRING values. The code page provider
    /// has no encoding for UTF-8 (65001), which .NET has built in.
    /// </summary>
    internal static Encoding Ansi { get; } = CodePagesEncodingProvider.Instance.GetEncoding(0) ?? Encoding.UTF8;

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
    // A snapshot also needs these. Without them, the driver can still apply and undo tweaks.
    private readonly delegate* unmanaged[Cdecl]<nint, nint, uint, uint*, DrsSetting*, int> _enumSettings;
    private readonly delegate* unmanaged[Cdecl]<uint, uint*, DrsSettingValues*, int> _enumAvailableSettingValues;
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
        _enumSettings = (delegate* unmanaged[Cdecl]<nint, nint, uint, uint*, DrsSetting*, int>)query(0xAE3039DA);
        _enumAvailableSettingValues = (delegate* unmanaged[Cdecl]<uint, uint*, DrsSettingValues*, int>)query(0x2EC39F90);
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

    /// <summary>
    /// The profile that the lookup of the name in the driver gives, and the program entry that it found; 0 when no profile
    /// lists the name. Refuses an ambiguous name.
    /// </summary>
    private nint FindApplication(nint session, string app, out DrsApplication application)
    {
        var status = FindApplicationByName(session, app, out var profile, out application);
        if (status is ExecutableNotFound or ProfileNotFound)
            return 0;
        if (status == ExecutablePathAmbiguous)
            throw NvidiaAppSafety.Refuse(app, "the driver returned an ambiguous executable");
        Check(status, $"Can't look up {app} in the NVIDIA profiles");
        return profile;
    }

    /// <summary>
    /// The profile that the lookup of the name in the driver gives; 0 when no profile lists the name, or when the name is
    /// ambiguous. NVIDIA promises the profile that applies only for a full path.
    /// </summary>
    internal nint LookUp(nint session, string app)
    {
        var status = FindApplicationByName(session, app, out var profile, out _);
        if (status is ExecutableNotFound or ProfileNotFound or ExecutablePathAmbiguous)
            return 0;
        Check(status, $"Cannot look up {app} in the NVIDIA profiles");
        return profile;
    }

    private int FindApplicationByName(nint session, string app, out nint profile, out DrsApplication application)
    {
        var name = stackalloc char[UnicodeStringMax];
        Copy(app, name);
        var result = new DrsApplication { Version = DrsApplication.Version4 };
        nint found;
        var status = _findApplicationByName(session, name, &found, &result);
        profile = found;
        application = result;
        return status;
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
        if (!SameName(binding.AppName, app) || !Simple(&binding) || FindProfile(session, profile.Name) != handle)
            throw NvidiaAppSafety.Refuse(app, "the requested executable binding is not an unqualified, dedicated program");

        var (bindings, foreignNames) = ScanBindings(session, app, handle, names);
        var target = NvidiaAppSafety.Certify(app, profile, bindings, foreignNames);
        foreach (var listed in bindings)
        {
            var matching = FindApplication(session, listed.Name, out var result);
            if (matching != handle || !SameName(result.AppName, listed.Name) || !Simple(&result)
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
        var batch = (DrsApplication*)NativeMemory.Alloc(ProgramBatch, (nuint)sizeof(DrsApplication));
        try
        {
            for (uint index = 0; index < MaxProfiles; index++)
            {
                nint handle;
                var result = _enumProfiles(session, index, &handle);
                if (result == EndEnumeration)
                    return (bindings, foreign);
                Check(result, "Can't verify NVIDIA profile bindings");
                for (uint entry = 0; ; )
                {
                    if (remaining == 0)
                        throw NvidiaAppSafety.Refuse(app, "the driver returned too many bindings to verify");
                    var asked = Math.Min(ProgramBatch, remaining);
                    NativeMemory.Clear(batch, asked * (nuint)sizeof(DrsApplication));
                    for (uint i = 0; i < asked; i++)
                        batch[i].Version = DrsApplication.Version4;
                    var count = asked;
                    result = _enumApplications(session, handle, entry, &count, batch);
                    if (result == EndEnumeration && count == 0)
                        break;
                    // Older implementations may leave the input count unchanged when there is no record.
                    if (result == EndEnumeration && SameName(batch[0].AppName, ""))
                        break;
                    Check(result, "Can't verify NVIDIA application bindings");
                    if (count == 0 || count > asked)
                        throw NvidiaAppSafety.Refuse(app, "the driver returned an incomplete application list");
                    remaining -= count;
                    for (uint i = 0; i < count; i++)
                    {
                        var item = &batch[i];
                        if (handle == selected)
                        {
                            bindings.Add(new NvidiaAppSafety.Binding(UnicodeText(item->AppName).ToString(), Simple(item), item->IsPredefined != 0));
                            if (bindings.Count > possibleNames.Count)
                                throw NvidiaAppSafety.Refuse(app, "the profile is shared with another program");
                            continue;
                        }
                        foreach (var name in possibleNames)
                            if (SameFileName(item->AppName, name))
                                foreign.Add(name);
                    }
                    if (count < asked)
                        break;
                    entry += count;
                }
            }
            throw NvidiaAppSafety.Refuse(app, "the driver did not enumerate all executable bindings");
        }
        finally
        {
            NativeMemory.Free(batch);
        }
    }

    private static bool Simple(DrsApplication* binding) => binding->Flags == 0 && binding->Launcher[0] == '\0'
        && binding->FileInFolder[0] == '\0' && binding->CommandLine[0] == '\0';

    private static bool SameName(char* name, string app) => UnicodeText(name).Equals(app, StringComparison.OrdinalIgnoreCase);

    private static bool SameFileName(char* name, string app)
    {
        var file = UnicodeText(name);
        var slash = Math.Max(file.LastIndexOf('/'), file.LastIndexOf('\\'));
        return file[(slash + 1)..].Equals(app, StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>The text of an NvAPI_UnicodeString field, before its NUL.</summary>
    private static ReadOnlySpan<char> UnicodeText(char* text)
    {
        var buffer = new ReadOnlySpan<char>(text, UnicodeStringMax);
        var end = buffer.IndexOf('\0');
        if (end < 0)
            throw new InvalidOperationException("The NVIDIA driver returned a name without a terminating NUL.");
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
        Check(status, $"Can't look up NVIDIA profile \"{NvidiaAudit.Printable(profileName)}\"");
        return profile;
    }

    internal NvidiaProfile ProfileInfo(nint session, nint profile)
    {
        var info = new DrsProfile { Version = DrsProfile.Version1 };
        Check(_getProfileInfo(session, profile, &info), "Can't read an NVIDIA profile");
        return new NvidiaProfile(new string(info.ProfileName), info.IsPredefined != 0, (int)info.NumOfSettings, (int)info.NumOfApps);
    }

    /// <summary>Each profile in the database of the session, in the order of the driver.</summary>
    internal List<nint> Profiles(nint session)
    {
        if (_enumProfiles == null)
            throw new InvalidOperationException("This NVIDIA driver cannot list its profiles.");
        var profiles = new List<nint>();
        for (uint index = 0; ; index++)
        {
            nint profile;
            var status = _enumProfiles(session, index, &profile);
            if (status == EndEnumeration)
                return profiles;
            Check(status, "Cannot list the NVIDIA profiles");
            // At the cap, the call only checks that the enumeration ended.
            if (index == MaxProfiles)
                throw new InvalidOperationException("The NVIDIA driver listed more profiles than Zeroframe reads.");
            profiles.Add(profile);
        }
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

    /// <summary>Reads the programs, settings and defaults of the session; dispose the reader to free its buffers.</summary>
    internal ProfileReader ReadProfiles(nint session, Encoding ansi) => new(this, session, ansi);

    /// <summary>
    /// Reads profiles for a snapshot, as many as it needs. The reader keeps the native buffers that the enumeration calls
    /// fill, so a read of each profile in the database does not allocate them again.
    /// </summary>
    internal sealed class ProfileReader : IDisposable
    {
        internal delegate int EnumApplicationsCall(nint profile, uint start, ref uint count, Span<DrsApplication> buffer);
        internal delegate int EnumSettingsCall(nint profile, uint start, ref uint count, Span<DrsSetting> buffer);
        internal delegate void StatusCheck(int status, string what);

        private readonly NvApi? _api;
        private readonly Encoding _ansi;
        private readonly EnumApplicationsCall? _enumApplications;
        private readonly EnumSettingsCall? _enumSettings;
        private readonly StatusCheck _check;
        private readonly uint _programBatch;
        private readonly uint _settingBatch;
        private readonly uint _maxEntries;
        private DrsApplication* _programs;
        private DrsSetting* _settings;
        private DrsSettingValues* _values;

        internal ProfileReader(NvApi api, nint session, Encoding ansi)
            : this(
                ansi,
                api._enumApplications == null ? null : new EnumApplicationsCall((nint profile, uint start, ref uint count, Span<DrsApplication> buffer) =>
                {
                    var localCount = count;
                    int status;
                    fixed (DrsApplication* ptr = buffer)
                        status = api._enumApplications(session, profile, start, &localCount, ptr);
                    count = localCount;
                    return status;
                }),
                api._enumSettings == null ? null : new EnumSettingsCall((nint profile, uint start, ref uint count, Span<DrsSetting> buffer) =>
                {
                    var localCount = count;
                    int status;
                    fixed (DrsSetting* ptr = buffer)
                        status = api._enumSettings(session, profile, start, &localCount, ptr);
                    count = localCount;
                    return status;
                }),
                api.Check)
        {
            _api = api;
        }

        internal ProfileReader(Encoding ansi, EnumApplicationsCall? enumApplications, EnumSettingsCall? enumSettings, StatusCheck check,
            uint programBatch = ProgramBatch, uint settingBatch = SettingBatch, uint maxEntries = MaxEntries)
        {
            _ansi = ansi;
            _enumApplications = enumApplications;
            _enumSettings = enumSettings;
            _check = check;
            _programBatch = programBatch;
            _settingBatch = settingBatch;
            _maxEntries = maxEntries;
        }

        /// <summary>The programs that the profile lists, with each field of NVDRS_APPLICATION_V4.</summary>
        /// <param name="listed">How many programs the profile lists, as its NVDRS_PROFILE says (numOfApps).</param>
        internal List<NvidiaProgram> Programs(nint profile, int listed)
        {
            if (_enumApplications is null)
                throw new InvalidOperationException("This NVIDIA driver cannot list the programs of a profile.");
            if (_programs == null)
                _programs = (DrsApplication*)NativeMemory.Alloc(_programBatch, (nuint)sizeof(DrsApplication));
            var programs = new List<NvidiaProgram>();
            for (uint start = 0; ;)
            {
                var asked = (uint)Math.Min(Batch(listed, (int)start, _programBatch), (ulong)_maxEntries - start + 1);
                NativeMemory.Clear(_programs, asked * (nuint)sizeof(DrsApplication));
                for (uint i = 0; i < asked; i++)
                    _programs[i].Version = DrsApplication.Version4;
                var count = asked;
                var status = _enumApplications(profile, start, ref count, new Span<DrsApplication>(_programs, (int)asked));
                if (status == EndEnumeration)
                    return programs;
                _check(status, "Cannot list the programs of an NVIDIA profile");
                if (count == 0)
                    throw new InvalidOperationException("The NVIDIA driver returned no programs before the end of enumeration.");
                if (count > asked)
                    throw new InvalidOperationException("The NVIDIA driver listed more programs than Zeroframe asked for.");
                if ((ulong)start + count > _maxEntries)
                    throw new InvalidOperationException("An NVIDIA profile lists more programs than Zeroframe reads.");
                for (uint i = 0; i < count; i++)
                    programs.Add(Program(&_programs[i]));
                start += count;
            }
        }

        /// <summary>The settings that the profile stores itself, NVIDIA's and the user's.</summary>
        /// <param name="stored">
        /// How many settings the profile stores, as its NVDRS_PROFILE says (numOfSettings). The driver can list fewer: it
        /// leaves out the values of settings that its NVAPI does not know.
        /// </param>
        internal List<NvidiaStoredSetting> Settings(nint profile, int stored)
        {
            if (_enumSettings is null)
                throw new InvalidOperationException("This NVIDIA driver cannot list the settings of a profile.");
            if (_settings == null)
                _settings = (DrsSetting*)NativeMemory.Alloc(_settingBatch, (nuint)sizeof(DrsSetting));
            var settings = new List<NvidiaStoredSetting>();
            for (uint start = 0; ;)
            {
                var asked = (uint)Math.Min(Batch(stored, (int)start, _settingBatch), (ulong)_maxEntries - start + 1);
                NativeMemory.Clear(_settings, asked * (nuint)sizeof(DrsSetting));
                for (uint i = 0; i < asked; i++)
                {
                    _settings[i].Version = DrsSetting.Version1;
                    // nvapi.h: without the buffer size in valueLength, the driver fills in only the length of a binary value.
                    _settings[i].PredefinedValue = BinaryDataMax;
                    _settings[i].CurrentValue = BinaryDataMax;
                }
                var count = asked;
                var status = _enumSettings(profile, start, ref count, new Span<DrsSetting>(_settings, (int)asked));
                if (status == EndEnumeration)
                    return settings;
                _check(status, "Cannot read the settings of an NVIDIA profile");
                if (count == 0)
                    // NvAPI_DRS_EnumSettings returns NVAPI_OK with count 0 (as well as NVAPI_END_ENUMERATION) when no more
                    // readable settings remain, such as after omitting unreadable entries. Non-empty short batches still loop.
                    return settings;
                if (count > asked)
                    throw new InvalidOperationException("The NVIDIA driver returned more settings than Zeroframe asked for.");
                if ((ulong)start + count > _maxEntries)
                    throw new InvalidOperationException("An NVIDIA profile stores more settings than Zeroframe reads.");
                for (uint i = 0; i < count; i++)
                {
                    // A value that the profile inherits is not one of its settings. NVIDIA Profile Inspector also keeps only these.
                    if (_settings[i].SettingLocation == CurrentProfileLocation)
                        settings.Add(ToStored(in _settings[i], _ansi));
                }
                start += count;
            }
        }

        /// <summary>
        /// How many records the next enumeration call asks for: the records that the count of the profile leaves, and one more,
        /// at most a batch. A small profile does not clear a whole batch, and a record past the count still comes back before
        /// the enumeration ends with <see cref="EndEnumeration"/>. Past the count, a whole batch.
        /// </summary>
        /// <param name="counted">The number of records that the profile counts.</param>
        /// <param name="read">The records that the calls before gave.</param>
        internal static uint Batch(int counted, int read, uint batch) =>
            read <= counted ? (uint)Math.Min((long)counted - read + 1, batch) : batch;

        /// <summary>The default of the driver for the setting; null when the driver does not know the setting.</summary>
        internal NvidiaTypedValue? Default(uint setting)
        {
            if (_api is null || _api._enumAvailableSettingValues == null)
                throw new InvalidOperationException("This NVIDIA driver cannot give the defaults of its settings.");
            if (_values == null)
                _values = (DrsSettingValues*)NativeMemory.Alloc((nuint)sizeof(DrsSettingValues));
            NativeMemory.Clear(_values, (nuint)sizeof(DrsSettingValues));
            _values->Version = DrsSettingValues.Version1;
            // As for NVDRS_SETTING, each binary value gets the size of its buffer.
            *(uint*)_values->DefaultValue = BinaryDataMax;
            for (var i = 0; i < SettingMaxValues; i++)
                *(uint*)(_values->SettingValues + i * ValueSize) = BinaryDataMax;
            uint count = SettingMaxValues;
            var status = _api._enumAvailableSettingValues(setting, &count, _values);
            if (status == SettingNotFound)
                return null;
            _check(status, $"Cannot read the default of NVIDIA setting 0x{setting:X8}");
            return Decode(setting, _values->SettingType, new ReadOnlySpan<byte>(_values->DefaultValue, ValueSize), _ansi);
        }

        public void Dispose()
        {
            NativeMemory.Free(_programs);
            NativeMemory.Free(_settings);
            NativeMemory.Free(_values);
            _programs = null;
            _settings = null;
            _values = null;
        }

        private static NvidiaProgram Program(DrsApplication* entry) => new(
            UnicodeText(entry->AppName).ToString(),
            Predefined: entry->IsPredefined != 0,
            FriendlyName: UnicodeText(entry->UserFriendlyName).ToString(),
            FindFile: UnicodeText(entry->FileInFolder).ToString(),
            Launcher: UnicodeText(entry->Launcher).ToString(),
            CommandLine: UnicodeText(entry->CommandLine).ToString(),
            Metro: (entry->Flags & 1) != 0,
            MatchesCommandLine: (entry->Flags & 2) != 0);
    }

    /// <summary>A setting as NvAPI_DRS_EnumSettings fills it in, with typed values. STRING values decode in <paramref name="ansi"/>.</summary>
    internal static NvidiaStoredSetting ToStored(in DrsSetting setting, Encoding ansi)
    {
        fixed (DrsSetting* raw = &Unsafe.AsRef(in setting))
        {
            var id = raw->SettingId;
            var value = Decode(id, raw->SettingType, new ReadOnlySpan<byte>(raw->CurrentBytes, ValueSize), ansi);
            var shipped = raw->IsPredefinedValid != 0
                ? Decode(id, raw->SettingType, new ReadOnlySpan<byte>(raw->PredefinedBytes, ValueSize), ansi)
                : null;
            return new NvidiaStoredSetting(id, UnicodeText(raw->SettingName).ToString(), value, UserValue: raw->IsCurrentPredefined == 0, shipped);
        }
    }

    /// <summary>A value union of a setting (NVDRS_BINARY_SETTING), typed as <paramref name="type"/> says.</summary>
    private static NvidiaTypedValue Decode(uint id, uint type, ReadOnlySpan<byte> value, Encoding ansi) => type switch
    {
        DwordType => new NvidiaTypedValue.Dword(BinaryPrimitives.ReadUInt32LittleEndian(value)),
        BinaryType => new NvidiaTypedValue.Binary([.. value.Slice(sizeof(uint), BinaryLength(id, value))]),
        StringType => AnsiValue(BeforeNul(value), ansi),
        WideStringType => new NvidiaTypedValue.WideText(new string(BeforeNul(MemoryMarshal.Cast<byte, char>(value[..(UnicodeStringMax * sizeof(char))])))),
        QwordType => new NvidiaTypedValue.Qword(BinaryPrimitives.ReadUInt64LittleEndian(value)),
        FloatType => new NvidiaTypedValue.Float(BinaryPrimitives.ReadSingleLittleEndian(value)),
        _ => throw new InvalidOperationException($"NVIDIA setting 0x{id:X8} has value type {type}, which Zeroframe cannot read."),
    };

    private static int BinaryLength(uint id, ReadOnlySpan<byte> value)
    {
        var length = BinaryPrimitives.ReadUInt32LittleEndian(value);
        return length <= BinaryDataMax
            ? (int)length
            : throw new InvalidOperationException($"NVIDIA setting 0x{id:X8} has a binary value of {length} bytes, more than the {BinaryDataMax} that NVAPI allows.");
    }

    // Text stops at its first NUL. Text without a NUL fills its field, as NVIDIA Profile Inspector reads it.
    private static ReadOnlySpan<T> BeforeNul<T>(ReadOnlySpan<T> text) where T : unmanaged, IEquatable<T>
    {
        var end = text.IndexOf(default(T));
        return end >= 0 ? text[..end] : text;
    }

    // The text, when it encodes back to the same bytes; otherwise only the bytes keep the value.
    private static NvidiaTypedValue AnsiValue(ReadOnlySpan<byte> bytes, Encoding ansi)
    {
        var text = ansi.GetString(bytes);
        return ansi.GetBytes(text).AsSpan().SequenceEqual(bytes)
            ? new NvidiaTypedValue.AnsiText(text)
            : new NvidiaTypedValue.AnsiBytes([.. bytes]);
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
            throw new ArgumentException($"Not a valid NVIDIA profile or program name: {NvidiaAudit.Printable(text)}", nameof(text));
        text.CopyTo(new Span<char>(destination, UnicodeStringMax));
        destination[text.Length] = '\0';
    }

    /// <summary>
    /// NVDRS_SETTING_V1, 12320 bytes (#pragma pack(4)). The predefined and the current value are NVDRS_BINARY_SETTING unions
    /// of 4100 bytes; a DWORD uses their first 4 bytes.
    /// </summary>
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
        [FieldOffset(4120)] public fixed byte PredefinedBytes[ValueSize];
        [FieldOffset(8220)] public uint CurrentValue;
        [FieldOffset(8220)] public fixed byte CurrentBytes[ValueSize];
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

    /// <summary>
    /// NVDRS_SETTING_VALUES, 414112 bytes (#pragma pack(4)): the default, then up to 100 values, each an
    /// NVDRS_BINARY_SETTING union of 4100 bytes. The runtime cannot make an array of this struct, so put it in native memory.
    /// </summary>
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    internal struct DrsSettingValues
    {
        internal static uint Version1 => (uint)sizeof(DrsSettingValues) | 1u << 16;

        public uint Version;
        public uint NumSettingValues;
        public uint SettingType;
        public fixed byte DefaultValue[ValueSize];
        public fixed byte SettingValues[SettingMaxValues * ValueSize];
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
