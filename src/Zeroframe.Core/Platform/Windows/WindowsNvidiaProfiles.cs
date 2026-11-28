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
