using System.Globalization;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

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

    public NvidiaAppSetting ReadApp(string app, uint setting) =>
        Read(api => ReadApp(api, app, setting).Setting);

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
            var bindingsByFile = programs.Count > 0 ? IndexBindings(all, programs) : null;
            var lookups = programs.Select(program => Lookup(program, bindingsByFile!, globalHandle)).ToList();
            IReadOnlyList<NvidiaSnapshotProfile> changed = customized ? [.. all.Select(Profile).Where(NvidiaProfileRead.IsCustomized)] : [];
            return new NvidiaSnapshot(version, baseProfile, global, lookups, defaults, changed);
        }

        public void Dispose() => _reader.Dispose();

        private Dictionary<string, List<(nint Handle, NvidiaBinding Binding)>> IndexBindings(
            IReadOnlyList<nint> all, IReadOnlyCollection<string> programs)
        {
            var index = new Dictionary<string, List<(nint Handle, NvidiaBinding Binding)>>(StringComparer.OrdinalIgnoreCase);
            foreach (var program in programs)
                index.TryAdd(program, []);
            var lookup = index.GetAlternateLookup<ReadOnlySpan<char>>();
            foreach (var handle in all)
            {
                var profileName = Info(handle).Name;
                foreach (var entry in Programs(handle))
                {
                    var name = entry.Name.AsSpan();
                    var file = name[(name.LastIndexOfAny('/', '\\') + 1)..];
                    if (lookup.TryGetValue(file, out var list))
                        list.Add((handle, new NvidiaBinding(profileName, entry)));
                }
            }
            return index;
        }

        private NvidiaLookup Lookup(string program, Dictionary<string, List<(nint Handle, NvidiaBinding Binding)>> bindingsByFile, nint globalHandle)
        {
            var found = bindingsByFile[program];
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
            programs = _reader.Programs(handle, info.Programs);
            if (programs.Count != info.Programs)
                throw new InvalidOperationException(
                    $"The NVIDIA driver listed {programs.Count} programs of the {info.Programs} in profile \"{NvidiaAudit.Printable(info.Name)}\".");
            return _programs[handle] = programs;
        }

        private NvidiaSnapshotProfile Profile(nint handle)
        {
            if (!_profiles.TryGetValue(handle, out var profile))
            {
                var info = Info(handle);
                _profiles[handle] = profile = new NvidiaSnapshotProfile(info.Name, info.Predefined, Programs(handle), _reader.Settings(handle, info.Settings));
            }
            return profile;
        }
    }

    private T Read<T>(Func<Open, T> work)
    {
        lock (NvApi.Gate)
            return ReadLocked(work);
    }

    private T ReadLocked<T>(Func<Open, T> work)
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
