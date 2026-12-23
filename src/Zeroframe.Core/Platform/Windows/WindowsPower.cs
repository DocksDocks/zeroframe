using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

public sealed class WindowsPower(IRegistry registry) : IPower
{
    private const string SchemesKey = @"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
    private const uint ErrorFileNotFound = 2;
    private const uint ErrorMoreData = 234;

    public bool SchemeExists(Guid scheme) => registry.KeyExists(RegHive.HKLM, $@"{SchemesKey}\{scheme:D}");

    // powercfg documents the destination GUID argument; PowerDuplicateScheme's docs only cover a NULL destination. /changename
    // takes the description as an optional last argument.
    public void DuplicateScheme(Guid source, Guid destination, string name, string? description)
    {
        Powercfg("/duplicatescheme", source.ToString("D"), destination.ToString("D"));
        if (description is null)
            Powercfg("/changename", destination.ToString("D"), name);
        else
            Powercfg("/changename", destination.ToString("D"), name, description);
    }

    public unsafe string? ReadDescription(Guid scheme)
    {
        if (!SchemeExists(scheme))
            return null;
        const string reading = "read the power plan's description";
        uint size = 0;
        Check(NativeMethods.PowerReadDescription(0, scheme, null, null, null, ref size), reading);
        // The buffer is bytes (PUCHAR). Learn's page says both that a buffer too small returns ERROR_MORE_DATA and that it
        // returns success with the size needed: either way, read once more with that size.
        for (var attempt = 0; ; attempt++)
        {
            var buffer = new byte[size];
            var needed = size;
            uint error;
            fixed (byte* bytes = buffer)
                error = NativeMethods.PowerReadDescription(0, scheme, null, null, bytes, ref needed);
            if (attempt == 0 && (error == ErrorMoreData || (error == 0 && needed > buffer.Length)))
            {
                size = needed;
                continue;
            }
            Check(error, reading);
            return Encoding.Unicode.GetString(buffer, 0, (int)Math.Min(needed, (uint)buffer.Length)).TrimEnd('\0');
        }
    }

    public void DeleteScheme(Guid scheme) => Check(NativeMethods.PowerDeleteScheme(0, scheme), "delete power plan");

    public Guid GetActive()
    {
        Check(NativeMethods.PowerGetActiveScheme(0, out var pointer), "read the active power plan");
        try
        {
            return Marshal.PtrToStructure<Guid>(pointer);
        }
        finally
        {
            NativeMethods.LocalFree(pointer);
        }
    }

    public void SetActive(Guid scheme) => Check(NativeMethods.PowerSetActiveScheme(0, scheme), "activate power plan");

    public uint? Read(Guid scheme, Guid subgroup, Guid setting, bool ac)
    {
        if (!SchemeExists(scheme))
            return null;
        var error = ac
            ? NativeMethods.PowerReadACValueIndex(0, scheme, subgroup, setting, out var value)
            : NativeMethods.PowerReadDCValueIndex(0, scheme, subgroup, setting, out value);
        // The plan exists, so "file not found" means this PC has no such setting (a subgroup or setting no driver registered).
        if (error == ErrorFileNotFound)
            throw new PowerSettingMissingException(subgroup, setting);
        Check(error, "read power setting");
        return value;
    }

    public void Write(Guid scheme, Guid subgroup, Guid setting, bool ac, uint value)
    {
        var error = ac
            ? NativeMethods.PowerWriteACValueIndex(0, scheme, subgroup, setting, value)
            : NativeMethods.PowerWriteDCValueIndex(0, scheme, subgroup, setting, value);
        Check(error, "write power setting");
    }

    // Microsoft documents the HiberFilePresent capability and powercfg /hibernate, not the registry values behind them.
    public bool HibernationEnabled() =>
        NativeMethods.GetPwrCapabilities(out var capabilities)
            ? capabilities.HiberFilePresent != 0
            : throw new Win32Exception(Marshal.GetLastPInvokeError(), "Couldn't read the power capabilities.");

    public void SetHibernation(bool enabled) => Powercfg("/hibernate", enabled ? "on" : "off");

    private static void Check(uint error, string action)
    {
        if (error == 5)
            throw new UnauthorizedAccessException($"Couldn't {action}: access denied.");
        if (error != 0)
            throw new Win32Exception((int)error, $"Couldn't {action}: {new Win32Exception((int)error).Message}");
    }

    private static void Powercfg(params string[] args)
    {
        var start = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "powercfg.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        foreach (var arg in args)
            start.ArgumentList.Add(arg);
        using var process = Process.Start(start) ?? throw new InvalidOperationException("Couldn't start powercfg.");
        var stdout = process.StandardOutput.ReadToEndAsync();
        var stderr = process.StandardError.ReadToEndAsync();
        Task.WhenAll(stdout, stderr).GetAwaiter().GetResult();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"powercfg {args[0]} failed ({process.ExitCode}): {stderr.Result.Trim()}");
    }
}
