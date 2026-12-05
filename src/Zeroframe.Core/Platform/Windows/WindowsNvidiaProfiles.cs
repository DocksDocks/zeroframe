using System.Globalization;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// The NVIDIA driver's profile database through NVAPI. NVAPI sessions don't merge: whoever saves last wins.
/// Load fresh and validate the binding and local value in the writing session before saving. NVAPI
/// offers neither a persistent profile ID nor an atomic comparison against external tools' saves.
/// </summary>
public sealed class WindowsNvidiaProfiles : INvidiaProfiles
{
    private readonly Lazy<NvApi?> _api = new(NvApi.Load);

    public bool IsAvailable()
    {
        lock (NvApi.Gate)
            return _api.Value is not null;
    }

    public NvidiaProfile? Find(string? app) => Read(api =>
    {
        if (app is null)
            return api.Api.ProfileInfo(api.Session, Global(api));
        var profile = api.Api.FindApplication(api.Session, app);
        // A program can be listed on the base profile itself; a "program" change there would change every program.
        return profile == 0 || profile == -1 || profile == api.Api.BaseProfile(api.Session) || profile == api.Api.CurrentGlobalProfile(api.Session)
            ? null
            : api.Api.ProfileInfo(api.Session, profile);
    });

    public NvidiaSettingValue? Get(string profile, uint setting) =>
        Read(api => api.Api.GetSetting(api.Session, Require(api, profile), setting)?.Value);

    public NvidiaAppSetting ReadApp(string app, uint setting) => Read(api => ReadApp(api, app, setting).Setting);

    public void UpdateApp(string app, uint setting, NvidiaAppTarget target, uint? expected, uint? value, bool restoring, Action beforeWrite) =>
        Read(api =>
        {
            try
            {
                var (handle, current) = ReadApp(api, app, setting);
                if (!NvidiaAppSafety.NeedsWrite(app, current, target, expected, value, restoring))
                    return false;
                beforeWrite();
                if (value is { } number)
                    api.Api.SetSetting(api.Session, handle, setting, number);
                else if (api.Api.GetSetting(api.Session, handle, setting) is { Shipped: true })
                    api.Api.RestoreSetting(api.Session, handle, setting);
                else
                    api.Api.DeleteSetting(api.Session, handle, setting);
            }
            catch (Exception error) when (error is UnauthorizedAccessException || error is InvalidOperationException and not NvidiaProfileRefusedException)
            {
                // Nothing reached Save. Discard any staged change with this session.
                throw new NvidiaProfileRefusedException(error.Message);
            }

            // A failed Save can be ambiguous; keep the journal's expected/previous values for guarded recovery.
            api.Api.Save(api.Session);
            return true;
        });

    public NvidiaSnapshot Snapshot(IReadOnlyCollection<string> programs, IReadOnlyCollection<uint> settings, bool customized) =>
        Read(api =>
        {
            using var read = new SnapshotRead(api.Api, api.Session);
            return read.Take(programs, settings, customized);
        });

    private static (nint Handle, NvidiaAppSetting Setting) ReadApp(Open api, string app, uint setting)
    {
        var (handle, target) = api.Api.DedicatedApplication(api.Session, app);
        return (handle, new NvidiaAppSetting(target, api.Api.GetSetting(api.Session, handle, setting)?.Value));
    }

    private readonly record struct Open(NvApi Api, nint Session);

    // Programs take the selected global preset's values over the base profile's, so a base profile value
    // would be hidden by another preset. GeForce drivers normally select the base profile itself.
    private static nint Global(Open api)
    {
        var baseProfile = api.Api.BaseProfile(api.Session);
        var selected = api.Api.CurrentGlobalProfile(api.Session);
        if (selected != baseProfile)
        {
            var name = api.Api.ProfileInfo(api.Session, selected).Name;
            if (name != api.Api.ProfileInfo(api.Session, baseProfile).Name)
                throw new InvalidOperationException($"The NVIDIA global preset \"{name}\" is selected; Zeroframe only edits global settings on the base profile.");
        }
        return baseProfile;
    }

    private static nint Require(Open api, string profile)
    {
        var handle = api.Api.FindProfile(api.Session, profile);
        return handle != 0 ? handle : throw new InvalidOperationException($"NVIDIA profile {profile} no longer exists.");
    }

    /// <summary>One snapshot. It reads each profile once, and only when a part of the snapshot needs that profile.</summary>
    private sealed class SnapshotRead(NvApi api, nint session) : IDisposable
    {
        private readonly NvApi.ProfileReader _reader = api.ReadProfiles(session, NvApi.Ansi);
        private readonly Dictionary<nint, NvidiaProfile> _infos = [];
        private readonly Dictionary<nint, IReadOnlyList<NvidiaProgram>> _programs = [];
        private readonly Dictionary<nint, NvidiaSnapshotProfile> _profiles = [];

        public NvidiaSnapshot Take(IReadOnlyCollection<string> programs, IReadOnlyCollection<uint> settings, bool customized)
        {
            // 61088 is 610.88.
            var version = api.DriverVersion() is { } driver
                ? string.Create(CultureInfo.InvariantCulture, $"{driver.Version / 100}.{driver.Version % 100:D2}")
                : null;
            var defaults = new Dictionary<uint, NvidiaTypedValue>();
            foreach (var setting in settings)
            {
                if (!defaults.ContainsKey(setting) && _reader.Default(setting) is { } value)
                    defaults[setting] = value;
            }

            var baseProfile = Profile(api.BaseProfile(session));
            var globalHandle = api.CurrentGlobalProfile(session);
            var global = Profile(globalHandle);
            if (global.Name == baseProfile.Name)
                global = baseProfile;
            var all = programs.Count > 0 || customized ? api.Profiles(session) : [];
            var lookups = programs.Select(program => Lookup(program, all, globalHandle)).ToList();
            IReadOnlyList<NvidiaSnapshotProfile> changed = customized ? [.. all.Select(Profile).Where(NvidiaProfileRead.IsCustomized)] : [];
            return new NvidiaSnapshot(version, baseProfile, global, lookups, defaults, changed);
        }

        public void Dispose() => _reader.Dispose();

        private NvidiaLookup Lookup(string program, IReadOnlyList<nint> all, nint globalHandle)
        {
            var found = new List<(nint Handle, NvidiaBinding Binding)>();
            foreach (var handle in all)
            {
                foreach (var entry in Programs(handle))
                {
                    if (NvidiaProfileRead.Binds(entry, program))
                        found.Add((handle, new NvidiaBinding(Info(handle).Name, entry)));
                }
            }
            return NvidiaProfileRead.Lookup(program, [.. found.Select(f => f.Binding)],
                binding => Profile(found.First(f => ReferenceEquals(f.Binding, binding)).Handle),
                () => api.LookUp(session, program) switch
                {
                    0 => null,
                    -1 => Profile(globalHandle), // NVAPI_DRS_GLOBAL_PROFILE
                    var handle => Profile(handle),
                });
        }

        private NvidiaProfile Info(nint handle)
        {
            if (!_infos.TryGetValue(handle, out var info))
                _infos[handle] = info = api.ProfileInfo(session, handle);
            return info;
        }

        // A lookup that misses a program could call the global profile established, so an incomplete list stops the read.
        private IReadOnlyList<NvidiaProgram> Programs(nint handle)
        {
            if (_programs.TryGetValue(handle, out var programs))
                return programs;
            var info = Info(handle);
            programs = _reader.Programs(handle);
            if (programs.Count != info.Programs)
                throw new InvalidOperationException(
                    $"The NVIDIA driver listed {programs.Count} programs of the {info.Programs} in profile \"{info.Name}\".");
            return _programs[handle] = programs;
        }

        private NvidiaSnapshotProfile Profile(nint handle)
        {
            if (!_profiles.TryGetValue(handle, out var profile))
            {
                var info = Info(handle);
                _profiles[handle] = profile = new NvidiaSnapshotProfile(info.Name, info.Predefined, Programs(handle), _reader.Settings(handle));
            }
            return profile;
        }
    }

    private T Read<T>(Func<Open, T> work)
    {
        lock (NvApi.Gate)
        {
            var api = _api.Value ?? throw new InvalidOperationException("No NVIDIA driver.");
            var session = api.OpenSession();
            try
            {
                return work(new Open(api, session));
            }
            finally
            {
                api.CloseSession(session);
            }
        }
    }
}
