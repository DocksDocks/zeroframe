using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Drift;

/// <summary>
/// The registry as one signed-in user sees it, for Zeroframe's service: HKCU goes to that user's loaded profile under
/// <c>HKEY_USERS\&lt;sid&gt;</c>, since a service must not use HKEY_CURRENT_USER
/// (https://learn.microsoft.com/en-us/windows/win32/services/services-and-the-registry). The other hives pass through.
/// It never loads a profile: <see cref="IsLoaded"/> says whether the user's is there.
/// </summary>
public sealed class UserHiveRegistry(IRegistry inner, string sid) : IRegistry
{
    public string Sid { get; } = sid;

    /// <summary>The user's profile is loaded, as it is while they are signed in.</summary>
    public bool IsLoaded => inner.KeyExists(RegHive.HKU, Sid);

    private (RegHive Hive, string Path) Map(RegHive hive, string path) =>
        hive == RegHive.HKCU ? (RegHive.HKU, path.Length == 0 ? Sid : $@"{Sid}\{path}") : (hive, path);

    public bool KeyExists(RegHive hive, string path)
    {
        var (h, p) = Map(hive, path);
        return inner.KeyExists(h, p);
    }

    public IReadOnlyList<string> SubKeyNames(RegHive hive, string path)
    {
        var (h, p) = Map(hive, path);
        return inner.SubKeyNames(h, p);
    }

    public RegValue? Get(RegHive hive, string path, string name)
    {
        var (h, p) = Map(hive, path);
        return inner.Get(h, p, name);
    }

    public void Set(RegHive hive, string path, string name, RegValue value)
    {
        var (h, p) = Map(hive, path);
        inner.Set(h, p, name, value);
    }

    public void Delete(RegHive hive, string path, string name)
    {
        var (h, p) = Map(hive, path);
        inner.Delete(h, p, name);
    }

    public void CreateKey(RegHive hive, string path)
    {
        var (h, p) = Map(hive, path);
        inner.CreateKey(h, p);
    }

    public bool DeleteKeyIfEmpty(RegHive hive, string path)
    {
        // The user's profile root is never deleted, as HKCU's root never is.
        if (hive == RegHive.HKCU && path.Length == 0)
            return false;
        var (h, p) = Map(hive, path);
        return inner.DeleteKeyIfEmpty(h, p);
    }

    public IDisposable Hold(RegHive hive) => inner.Hold(hive);
}
