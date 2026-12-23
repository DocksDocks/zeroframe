using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Pointer settings through SystemParametersInfo. Writes go to the user profile
/// (SPIF_UPDATEINIFILE) and are broadcast (SPIF_SENDCHANGE), so they take effect at once.
/// </summary>
public sealed unsafe class WindowsPointer : IPointer
{
    public PointerState Get()
    {
        var mouse = new int[3];
        uint speed;
        fixed (int* values = mouse)
        {
            if (!NativeMethods.SystemParametersInfo(NativeMethods.SpiGetMouse, 0, values, 0))
                throw LastError("read mouse acceleration");
        }
        if (!NativeMethods.SystemParametersInfo(NativeMethods.SpiGetMouseSpeed, 0, &speed, 0))
            throw LastError("read pointer speed");
        return new PointerState(mouse, speed);
    }

    public void Set(PointerState state)
    {
        if (state.Mouse.Length != 3)
            throw new ArgumentException("Mouse values must be [threshold1, threshold2, acceleration].", nameof(state));
        if (state.Speed is < 1 or > 20)
            throw new ArgumentOutOfRangeException(nameof(state), "Pointer speed must be 1-20.");

        const uint flags = NativeMethods.SpifUpdateIniFile | NativeMethods.SpifSendChange;
        fixed (int* values = state.Mouse)
        {
            if (!NativeMethods.SystemParametersInfo(NativeMethods.SpiSetMouse, 0, values, flags))
                throw LastError("set mouse acceleration");
        }
        // SPI_SETMOUSESPEED takes the speed itself in pvParam, not a pointer to it.
        if (!NativeMethods.SystemParametersInfo(NativeMethods.SpiSetMouseSpeed, 0, (void*)(nint)state.Speed, flags))
            throw LastError("set pointer speed");
    }

    private static Win32Exception LastError(string action)
    {
        var error = Marshal.GetLastPInvokeError();
        return new Win32Exception(error, $"Couldn't {action}: {new Win32Exception(error).Message}");
    }
}

/// <summary>Local QoS policies through the NetQos cmdlets (default policy store, persists across reboots).</summary>
public sealed class WindowsQosPolicies : IQosPolicies
{
    private sealed record Row(string Name, string AppPath, string Protocol, int Dscp);

    private readonly Dictionary<string, QosPolicy?> _cache = new(StringComparer.OrdinalIgnoreCase);

    public QosPolicy? Get(string name)
    {
        if (_cache.TryGetValue(name, out var cached))
            return cached;
        var policy = Read(name);
        _cache[name] = policy;
        return policy;
    }

    private static QosPolicy? Read(string name)
    {
        var json = PowerShellRunner.Run($$"""
            $p = Get-NetQosPolicy -Name {{PowerShellRunner.Quote(name)}} -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($p) {
              ConvertTo-Json -Compress -InputObject @{ name = $p.Name; appPath = [string]$p.AppPathNameMatchCondition;
                protocol = [string]$p.IPProtocolMatchCondition; dscp = [int]$p.DSCPAction }
            } else { 'null' }
            """).Trim();
        var row = System.Text.Json.JsonSerializer.Deserialize<Row?>(json, ZeroframeJson.Options);
        return row is null ? null : new QosPolicy(row.Name, row.AppPath, ParseProtocol(row.Protocol), (uint)row.Dscp);
    }

    public void Create(QosPolicy policy)
    {
        try
        {
            PowerShellRunner.Run(
                $"New-NetQosPolicy -Name {PowerShellRunner.Quote(policy.Name)} " +
                $"-AppPathNameMatchCondition {PowerShellRunner.Quote(policy.AppPath)} " +
                $"-IPProtocolMatchCondition {policy.Protocol.ToString().ToUpperInvariant()} " +
                $"-DSCPAction {policy.Dscp} -NetworkProfile All | Out-Null");
        }
        finally
        {
            _cache.Clear();
        }
    }

    public void Remove(string name)
    {
        try
        {
            PowerShellRunner.Run($"Remove-NetQosPolicy -Name {PowerShellRunner.Quote(name)} -Confirm:$false");
        }
        finally
        {
            _cache.Clear();
        }
    }

    // The cmdlet reports the protocol as a name or, depending on formatting, as its CIM number.
    private static QosProtocol ParseProtocol(string value) => value.ToUpperInvariant() switch
    {
        "TCP" or "1" => QosProtocol.Tcp,
        "UDP" or "2" => QosProtocol.Udp,
        _ => QosProtocol.Both,
    };
}

public sealed class WindowsMemoryAgent : IMemoryAgent
{
    private bool? _memoryCompression;

    public bool GetMemoryCompression() =>
        _memoryCompression ??= PowerShellRunner.Run("[bool](Get-MMAgent).MemoryCompression").Trim().Equals("True", StringComparison.OrdinalIgnoreCase);

    public void SetMemoryCompression(bool enabled)
    {
        try
        {
            PowerShellRunner.Run(enabled ? "Enable-MMAgent -MemoryCompression" : "Disable-MMAgent -MemoryCompression");
        }
        finally
        {
            _memoryCompression = null;
        }
    }

    // Microsoft: the compression store is "a minimal process whose address space is used to hold data on behalf of the
    // kernel" (build 17063 announcement), and its working set grows as pages are compressed (build 10525, when System's
    // working set held the store). Process takes the working set from NtQuerySystemInformation's process list
    // (SYSTEM_PROCESS_INFORMATION.WorkingSetSize), so neither this process nor any other is opened.
    private const string CompressionProcess = "Memory Compression";

    public ulong? CompressedBytes()
    {
        var processes = Process.GetProcessesByName(CompressionProcess);
        try
        {
            return processes.Length == 0 ? null : (ulong)processes.Sum(p => p.WorkingSet64);
        }
        finally
        {
            foreach (var process in processes)
                process.Dispose();
        }
    }
}
