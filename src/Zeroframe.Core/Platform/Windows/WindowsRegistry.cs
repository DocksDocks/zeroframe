using Microsoft.Win32;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

public sealed class WindowsRegistry : IRegistry
{
    public bool KeyExists(RegHive hive, string path)
    {
        using var _ = Use(hive);
        using var key = Open(hive, path, writable: false);
        return key is not null;
    }

    public IReadOnlyList<string> SubKeyNames(RegHive hive, string path)
    {
        using var _ = Use(hive);
        using var key = Open(hive, path, writable: false);
        return key?.GetSubKeyNames() ?? [];
    }

    public RegValue? Get(RegHive hive, string path, string name)
    {
        using var _ = Use(hive);
        using var key = Open(hive, path, writable: false);
        if (key?.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames) is not { } data)
            return null;
        return key.GetValueKind(name) switch
        {
            RegistryValueKind.DWord => RegValue.Dword(unchecked((uint)(int)data)),
            RegistryValueKind.QWord => RegValue.Qword(unchecked((ulong)(long)data)),
            RegistryValueKind.String => RegValue.String((string)data),
            RegistryValueKind.ExpandString => RegValue.ExpandString((string)data),
            RegistryValueKind.MultiString => RegValue.MultiString((string[])data),
            _ => RegValue.Binary(data as byte[] ?? []),
        };
    }

    public void Set(RegHive hive, string path, string name, RegValue value)
    {
        using var _ = Use(hive);
        using var key = BaseKey(hive).CreateSubKey(SubPath(hive, path), writable: true);
        var (data, kind) = value.ToNative() switch
        {
            uint v => ((object)unchecked((int)v), RegistryValueKind.DWord),
            ulong v => (unchecked((long)v), RegistryValueKind.QWord),
            string s => (s, value.Kind == RegKind.ExpandString ? RegistryValueKind.ExpandString : RegistryValueKind.String),
            string[] m => (m, RegistryValueKind.MultiString),
            byte[] b => (b, RegistryValueKind.Binary),
            var other => throw new InvalidOperationException($"Unsupported registry data {other.GetType().Name}"),
        };
        key.SetValue(name, data, kind);
    }

    public void Delete(RegHive hive, string path, string name)
    {
        using var _ = Use(hive);
        using var key = Open(hive, path, writable: true);
        key?.DeleteValue(name, throwOnMissingValue: false);
    }

    public void CreateKey(RegHive hive, string path)
    {
        using var _ = Use(hive);
        using var key = BaseKey(hive).CreateSubKey(SubPath(hive, path), writable: false);
    }

    public bool DeleteKeyIfEmpty(RegHive hive, string path)
    {
        // The hive's root is where it is loaded, never a key to delete.
        if (hive == RegHive.DefaultUser && path.Length == 0)
            return false;
        using var _ = Use(hive);
        using (var key = Open(hive, path, writable: false))
        {
            if (key is null)
                return true;
            if (key.SubKeyCount > 0 || key.ValueCount > 0)
                return false;
        }
        BaseKey(hive).DeleteSubKey(SubPath(hive, path), throwOnMissingSubKey: false);
        return true;
    }

    public IDisposable Hold(RegHive hive) => hive == RegHive.DefaultUser ? DefaultUserHive.Hold() : NoHold.Instance;

    /// <summary>Loads the Default user's hive for one call, unless a hold keeps it loaded; nothing for the other hives.</summary>
    private static IDisposable? Use(RegHive hive) => hive == RegHive.DefaultUser ? DefaultUserHive.Use() : null;

    private static RegistryKey? Open(RegHive hive, string path, bool writable) => BaseKey(hive).OpenSubKey(SubPath(hive, path), writable);

    private static string SubPath(RegHive hive, string path) =>
        hive != RegHive.DefaultUser ? path : path.Length == 0 ? DefaultUserHive.Mount : $@"{DefaultUserHive.Mount}\{path}";

    // Predefined HKEY pseudo-handles live for the process's lifetime and are never disposed.
    private static readonly RegistryKey Hklm64 = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64);
    private static readonly RegistryKey Hkcu64 = RegistryKey.OpenBaseKey(RegistryHive.CurrentUser, RegistryView.Registry64);
    internal static readonly RegistryKey Hku64 = RegistryKey.OpenBaseKey(RegistryHive.Users, RegistryView.Registry64);

    private static RegistryKey BaseKey(RegHive hive) => hive switch
    {
        RegHive.HKLM => Hklm64,
        RegHive.HKCU => Hkcu64,
        RegHive.HKU or RegHive.DefaultUser => Hku64,
        _ => throw new ArgumentOutOfRangeException(nameof(hive)),
    };

    private sealed class NoHold : IDisposable
    {
        public static readonly NoHold Instance = new();

        public void Dispose()
        {
        }
    }
}
